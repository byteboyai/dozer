//! 一次调用具体做什么:从请求参数解析出 [`Action`],并在已连接的会话上执行它。

use std::future::Future;
use std::path::Path;

use dozer_model::CapabilityRequest;
use dozer_panel_ssh::{
    ExecParams, SFTP_READ_DEFAULT_BYTES, SFTP_READ_MAX_BYTES, SFTP_WRITE_MAX_BYTES, SftpListParams,
    SftpReadParams, SftpRemoveParams, SftpRevealParams, SftpTransferParams, SftpWriteParams,
    TerminalWaitParams,
};
use russh::client::{Handle, Handler};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::dispatch::{JobError, OPEN_TIMEOUT};
use super::exec::clamp_timeout_secs;
use super::local::{LocalScope, ResolvedDestination, ResolvedSource};
use super::lookup::{LOCAL_CHANGED, split_bound};
use super::terminal_guard::check_command;
use crate::extensions::ssh::SshError;
use crate::extensions::ssh::sftp::{open_raw_sftp_on, open_sftp_on};
use crate::extensions::ssh::sftp_ops::{
    TransferLimits, WriteLimits, download_file, list_dir, read_text, remove_path, resolve_dir,
    upload_file, write_text,
};

/// 参数已校验、数值已收进上下限的动作。含命令全文或文件内容,故不实现 `Debug`。
#[derive(Clone)]
pub(crate) enum Action {
    Exec {
        command: String,
        timeout_secs: u32,
    },
    /// 继续等同一条命令,不发送任何字节。
    Wait {
        timeout_secs: u32,
    },
    List {
        path: String,
    },
    /// 读通这个目录后让用户的文件树显示它。
    Reveal {
        path: String,
    },
    Read {
        path: String,
        offset: u64,
        max_bytes: u32,
    },
    Write {
        path: String,
        content: String,
        overwrite: bool,
    },
    Remove {
        path: String,
    },
    Upload {
        local: ResolvedSource,
        remote_path: String,
    },
    Download {
        remote_path: String,
        local: ResolvedDestination,
    },
}

impl Action {
    /// 本机一端那个文件的身份;没有这一端的动作为 `None`。
    pub(super) fn local_binding(&self) -> Option<String> {
        match self {
            Action::Upload { local, .. } => Some(local.binding()),
            Action::Download { local, .. } => Some(local.binding()),
            _ => None,
        }
    }
}

/// [`parse`],并要求本地文件仍是审批绑定 `bound` 里的那个;`bound` 为 `None` 时没有问过
/// 用户,不比较。
pub(super) fn parse_bound(
    request: &CapabilityRequest,
    scope: &LocalScope,
    bound: Option<&str>,
) -> Result<(String, Action), String> {
    let Some((_, approved)) = bound.map(split_bound) else {
        return parse(request, scope);
    };
    match parse(request, scope) {
        Ok(parsed) if parsed.1.local_binding().as_deref() == approved => Ok(parsed),
        // 同样的参数在询问之前解析成功过,现在的失败只能来自本地文件。
        Err(message) if approved.is_none() => Err(message),
        _ => Err(LOCAL_CHANGED.to_string()),
    }
}

/// 请求里的 `host` 参数与要做的动作。`Err` 只说明需要什么,不回显参数内容。
///
/// 本地路径在这里解析成确定的文件,不合格就失败;动作里不再有 agent 给的字符串。
fn parse(request: &CapabilityRequest, scope: &LocalScope) -> Result<(String, Action), String> {
    match request.capability.as_str() {
        "ssh_exec" => {
            let p: ExecParams = params(
                request,
                "ssh_exec 参数无法解析:需要字符串 host 与 command,可选整数 timeout_secs",
            )?;
            check_command(&p.command)?;
            let action = Action::Exec {
                command: p.command,
                timeout_secs: clamp_timeout_secs(p.timeout_secs),
            };
            Ok((p.host, action))
        }
        "ssh_terminal_wait" => {
            let p: TerminalWaitParams = params(
                request,
                "ssh_terminal_wait 参数无法解析:需要字符串 host,可选整数 timeout_secs",
            )?;
            let timeout_secs = clamp_timeout_secs(p.timeout_secs);
            Ok((p.host, Action::Wait { timeout_secs }))
        }
        "ssh_sftp_list" => {
            let p: SftpListParams = params(
                request,
                "ssh_sftp_list 参数无法解析:需要字符串 host 与 path",
            )?;
            let path = remote_path(p.path)?;
            Ok((p.host, Action::List { path }))
        }
        "ssh_sftp_reveal" => {
            let p: SftpRevealParams = params(
                request,
                "ssh_sftp_reveal 参数无法解析:需要字符串 host 与 path",
            )?;
            let path = remote_path(p.path)?;
            Ok((p.host, Action::Reveal { path }))
        }
        "ssh_sftp_read" => {
            let p: SftpReadParams = params(
                request,
                "ssh_sftp_read 参数无法解析:需要字符串 host 与 path,可选非负整数 offset 与 max_bytes",
            )?;
            let action = Action::Read {
                path: remote_path(p.path)?,
                offset: p.offset.unwrap_or(0),
                max_bytes: p
                    .max_bytes
                    .unwrap_or(SFTP_READ_DEFAULT_BYTES)
                    .clamp(1, SFTP_READ_MAX_BYTES),
            };
            Ok((p.host, action))
        }
        "ssh_sftp_write" => {
            let p: SftpWriteParams = params(
                request,
                "ssh_sftp_write 参数无法解析:需要字符串 host、path 与 content,可选布尔 overwrite",
            )?;
            if p.content.len() > SFTP_WRITE_MAX_BYTES {
                return Err(format!(
                    "content 太大:最多 {SFTP_WRITE_MAX_BYTES} 字节,没有写入"
                ));
            }
            let action = Action::Write {
                path: remote_path(p.path)?,
                content: p.content,
                overwrite: p.overwrite.unwrap_or(false),
            };
            Ok((p.host, action))
        }
        "ssh_sftp_remove" => {
            let p: SftpRemoveParams = params(
                request,
                "ssh_sftp_remove 参数无法解析:需要字符串 host 与 path",
            )?;
            let path = removable_path(p.path)?;
            Ok((p.host, Action::Remove { path }))
        }
        "ssh_sftp_upload" | "ssh_sftp_download" => {
            let p: SftpTransferParams = params(
                request,
                "上传/下载参数无法解析:需要字符串 host、local_path 与 remote_path",
            )?;
            let remote_path = remote_path(p.remote_path)?;
            let requested = Path::new(&p.local_path);
            let action = if request.capability == "ssh_sftp_upload" {
                let local = scope.resolve_source(requested)?;
                Action::Upload { local, remote_path }
            } else {
                let local = scope.resolve_destination(requested)?;
                Action::Download { remote_path, local }
            };
            Ok((p.host, action))
        }
        _ => Err("不支持的 ssh 能力".to_string()),
    }
}

fn params<P: DeserializeOwned>(request: &CapabilityRequest, expected: &str) -> Result<P, String> {
    P::deserialize(&request.args).map_err(|_| expected.to_string())
}

/// 只挡住根本不是路径的值;能不能访问由远端的权限决定。
fn remote_path(path: String) -> Result<String, String> {
    if path.is_empty() || path.contains('\0') {
        return Err("远端路径不能为空,也不能含 NUL 字节".to_string());
    }
    Ok(path)
}

/// 删除的目标必须有名字:`/`、`.`、`..` 以及以它们结尾的路径一律拒绝。去掉结尾的 `/`,
/// 否则 `link/` 指的是链接指向的目录,而不是链接本身。
fn removable_path(path: String) -> Result<String, String> {
    let path = remote_path(path)?;
    let trimmed = path.trim_end_matches('/');
    match trimmed.rsplit('/').next() {
        None | Some("" | "." | "..") => {
            Err("不能删除根目录,也不能删除以 . 或 .. 结尾的路径".to_string())
        }
        Some(_) => Ok(trimmed.to_string()),
    }
}

/// 在已连接的会话上执行;返回值就是工具的返回值。
pub(crate) async fn run_action<H: Handler>(
    handle: &Handle<H>,
    action: Action,
) -> Result<serde_json::Value, JobError> {
    match action {
        Action::Exec { .. } | Action::Wait { .. } => {
            Err(JobError::Sftp("这个动作只能在终端里执行".to_string()))
        }
        Action::List { path } => {
            let (sftp, _) = open_within_limit(open_raw_sftp_on(handle)).await?;
            sftp_result(list_dir(&sftp, &path).await)
        }
        Action::Reveal { path } => {
            let (sftp, _) = open_within_limit(open_raw_sftp_on(handle)).await?;
            sftp_result(resolve_dir(&sftp, &path).await)
        }
        Action::Read {
            path,
            offset,
            max_bytes,
        } => {
            let (sftp, _) = open_within_limit(open_raw_sftp_on(handle)).await?;
            sftp_result(read_text(&sftp, &path, offset, max_bytes).await)
        }
        Action::Write {
            path,
            content,
            overwrite,
        } => {
            let sftp = open_within_limit(open_sftp_on(handle)).await?;
            let limits = WriteLimits::default();
            sftp_result(write_text(handle, &sftp, &path, &content, overwrite, limits).await)
        }
        Action::Remove { path } => {
            let (sftp, _) = open_within_limit(open_raw_sftp_on(handle)).await?;
            let removed = remove_path(&sftp, &path).await;
            sftp_result(removed.map(|()| serde_json::json!({ "removed": true })))
        }
        // 本机一端先就位:审批之后它可能已经变了,那样就不必惊动远端。
        Action::Upload { local, remote_path } => {
            let source = open_local(move || local.open()).await?;
            let sftp = open_within_limit(open_sftp_on(handle)).await?;
            let limits = TransferLimits::default();
            sftp_result(upload_file(&sftp, source, &remote_path, limits).await)
        }
        Action::Download { remote_path, local } => {
            let target = open_local(move || local.open()).await?;
            let (sftp, _) = open_within_limit(open_raw_sftp_on(handle)).await?;
            let limits = TransferLimits::default();
            sftp_result(download_file(&sftp, &remote_path, target, limits).await)
        }
    }
}

/// 在阻塞线程上打开本地文件;卡住的磁盘(如断开的网络卷)不能无限占住名额。
async fn open_local<T: Send + 'static>(
    open: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, JobError> {
    match tokio::time::timeout(OPEN_TIMEOUT, tokio::task::spawn_blocking(open)).await {
        Ok(Ok(opened)) => opened.map_err(JobError::Sftp),
        Ok(Err(_)) => Err(JobError::Panicked),
        Err(_) => Err(JobError::Sftp("本地磁盘没有响应".to_string())),
    }
}

/// 打开子系统仍算「连接」:不回应的服务端不能无限占住名额。
async fn open_within_limit<T>(
    open: impl Future<Output = Result<T, SshError>>,
) -> Result<T, JobError> {
    tokio::time::timeout(OPEN_TIMEOUT, open)
        .await
        .map_err(|_| JobError::OpenTimeout)?
        .map_err(|_| JobError::Sftp("无法打开 SFTP:这台主机可能没有启用 SFTP 子系统".to_string()))
}

fn sftp_result(outcome: Result<impl Serialize, String>) -> Result<serde_json::Value, JobError> {
    outcome.map(to_value).map_err(JobError::Sftp)
}

fn to_value(outcome: impl Serialize) -> serde_json::Value {
    serde_json::to_value(outcome).expect("工具返回值总能序列化")
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use crate::extensions::ssh::test_server::start_and_connect;
    use serde_json::json;

    fn read_bounds(mut args: serde_json::Value) -> (u64, u32) {
        args["path"] = "/a".into();
        match parse(&sftp_request("ssh_sftp_read", args), &LocalScope::default()) {
            Ok((
                _,
                Action::Read {
                    offset, max_bytes, ..
                },
            )) => (offset, max_bytes),
            _ => panic!("expected a read"),
        }
    }

    #[test]
    fn read_bounds_have_defaults_and_limits() {
        assert_eq!(read_bounds(json!({})), (0, 262_144));
        assert_eq!(read_bounds(json!({ "offset": 7, "max_bytes": 0 })), (7, 1));
        assert_eq!(
            read_bounds(json!({ "max_bytes": 9_999_999 })),
            (0, 1_048_576)
        );
    }

    #[test]
    fn bad_sftp_arguments_are_refused_without_echoing_them() {
        for (capability, args) in [
            ("ssh_sftp_list", json!({ "path": "" })),
            ("ssh_sftp_list", json!({ "path": "/a\0MARK" })),
            ("ssh_sftp_read", json!({ "path": "/a\0MARK" })),
            ("ssh_sftp_read", json!({ "path": "/MARK", "offset": -1 })),
            ("ssh_sftp_write", json!({ "path": "", "content": "MARK" })),
            ("ssh_sftp_write", json!({ "path": "/MARK" })),
            (
                "ssh_sftp_write",
                json!({ "path": "/a", "content": "MARK", "overwrite": "yes" }),
            ),
            (
                "ssh_sftp_write",
                json!({ "path": "/a", "content": "MARK".repeat(SFTP_WRITE_MAX_BYTES / 4) + "x" }),
            ),
            ("ssh_sftp_remove", json!({ "path": "/a\0MARK" })),
            ("ssh_sftp_remove", json!({ "remote_path": "/MARK" })),
            ("ssh_sftp_upload", json!({ "local_path": "MARK" })),
            (
                "ssh_sftp_upload",
                json!({ "local_path": "MARK", "remote_path": "" }),
            ),
            (
                "ssh_sftp_download",
                json!({ "local_path": "MARK", "remote_path": "a\0b" }),
            ),
            ("ssh_unheard_of", json!({ "path": "/MARK" })),
        ] {
            match parse(&sftp_request(capability, args), &LocalScope::default()) {
                Err(message) => assert!(!message.contains("MARK"), "{message}"),
                Ok(_) => panic!("{capability} accepted bad arguments"),
            }
        }
        let largest = json!({ "path": "/a", "content": "x".repeat(SFTP_WRITE_MAX_BYTES) });
        assert!(
            parse(
                &sftp_request("ssh_sftp_write", largest),
                &LocalScope::default()
            )
            .is_ok()
        );
    }

    #[test]
    fn remove_refuses_the_root_and_empty_paths() {
        let path = |path: &str| {
            let request = sftp_request("ssh_sftp_remove", json!({ "path": path }));
            match parse(&request, &LocalScope::default()) {
                Ok((_, Action::Remove { path })) => Some(path),
                Ok(_) => panic!("expected a removal"),
                Err(_) => None,
            }
        };
        for refused in ["", "/", "//", ".", "..", "/.", "/tmp/..", "/tmp/../", "a\0"] {
            assert_eq!(path(refused), None, "{refused:?}");
        }
        assert_eq!(path("/srv/link//").as_deref(), Some("/srv/link"));
        assert_eq!(path("..a").as_deref(), Some("..a"));
    }

    /// 每个工具从请求参数到返回值走一遍真实的 SFTP 会话。
    #[tokio::test]
    async fn the_sftp_tools_work_end_to_end() {
        let (_port, handle) = start_and_connect().await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        let project = Project::new();
        let call = async |capability: &str, args: serde_json::Value| {
            let request = sftp_request(capability, args);
            let (_, action) = parse(&request, &project.scope).map_err(JobError::Sftp)?;
            run_action(&handle, action).await
        };
        let write = json!({ "path": file, "content": "hello" });
        assert_eq!(
            call("ssh_sftp_write", write.clone()).await.unwrap(),
            json!({ "bytes_written": 5 })
        );
        assert!(matches!(
            call("ssh_sftp_write", write).await,
            Err(JobError::Sftp(_))
        ));
        let read = json!({ "path": file, "offset": 1, "max_bytes": 3 });
        assert_eq!(
            call("ssh_sftp_read", read).await.unwrap(),
            json!({ "text": "ell", "offset": 1, "bytes_read": 3, "eof": false })
        );
        let list = call("ssh_sftp_list", json!({ "path": dir.path() }))
            .await
            .unwrap();
        assert_eq!(
            (&list["total"], &list["truncated"]),
            (&json!(1), &json!(false))
        );
        let entry = &list["entries"][0];
        assert_eq!(
            (&entry["name"], &entry["kind"], &entry["size"]),
            (&json!("a.txt"), &json!("file"), &json!(5))
        );
        assert!(entry["modified_unix"].is_i64());

        let get = json!({ "local_path": "copy", "remote_path": file });
        let got = call("ssh_sftp_download", get.clone()).await.unwrap();
        assert_eq!(got, json!({ "bytes": 5 }));
        let copy = project.root().join("copy");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "hello");
        assert!(call("ssh_sftp_download", get).await.is_err());

        let back = dir.path().join("back");
        let put = json!({ "local_path": "copy", "remote_path": back });
        let sent = call("ssh_sftp_upload", put.clone()).await.unwrap();
        assert_eq!(sent, json!({ "bytes": 5 }));
        assert!(call("ssh_sftp_upload", put).await.is_err());

        let remove = json!({ "path": back });
        let removed = call("ssh_sftp_remove", remove.clone()).await.unwrap();
        assert_eq!(removed, json!({ "removed": true }));
        assert!(call("ssh_sftp_remove", remove).await.is_err());
        assert!(file.exists() && !back.exists());
    }
}
