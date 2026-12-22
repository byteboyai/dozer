//! 一次调用具体做什么:从请求参数解析出 [`Action`],并在已连接的会话上执行它。

use std::future::Future;

use dozer_core::protocol::CapabilityRequest;
use dozer_panel_ssh::{
    ExecParams, SFTP_READ_DEFAULT_BYTES, SFTP_READ_MAX_BYTES, SFTP_WRITE_MAX_BYTES, SftpListParams,
    SftpReadParams, SftpWriteParams,
};
use russh::client::{Handle, Handler};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::dispatch::{CONNECT_TIMEOUT, JobError};
use super::exec::{clamp_timeout_secs, run_exec};
use crate::extensions::ssh::SshError;
use crate::extensions::ssh::sftp::{open_raw_sftp_on, open_sftp_on};
use crate::extensions::ssh::sftp_ops::{WriteLimits, list_dir, read_text, write_text};

/// 参数已校验、数值已收进上下限的动作。含命令全文或文件内容,故不实现 `Debug`。
#[derive(Clone)]
pub(crate) enum Action {
    Exec {
        command: String,
        timeout_secs: u32,
    },
    List {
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
}

/// 请求里的 `host` 参数与要做的动作。`Err` 只说明需要什么,不回显参数内容。
pub(super) fn parse(request: &CapabilityRequest) -> Result<(String, Action), String> {
    match request.capability.as_str() {
        "ssh_exec" => {
            let p: ExecParams = params(
                request,
                "ssh_exec 参数无法解析:需要字符串 host 与 command,可选整数 timeout_secs",
            )?;
            let action = Action::Exec {
                command: p.command,
                timeout_secs: clamp_timeout_secs(p.timeout_secs),
            };
            Ok((p.host, action))
        }
        "ssh_sftp_list" => {
            let p: SftpListParams = params(
                request,
                "ssh_sftp_list 参数无法解析:需要字符串 host 与 path",
            )?;
            let path = remote_path(p.path)?;
            Ok((p.host, Action::List { path }))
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

/// 在已连接的会话上执行;返回值就是工具的返回值。
pub(super) async fn run_action<H: Handler>(
    handle: &Handle<H>,
    action: Action,
) -> Result<serde_json::Value, JobError> {
    match action {
        Action::Exec {
            command,
            timeout_secs,
        } => run_exec(handle, &command, timeout_secs)
            .await
            .map(to_value)
            .map_err(JobError::Ssh),
        Action::List { path } => {
            let (sftp, _) = open_within_limit(open_raw_sftp_on(handle)).await?;
            sftp_result(list_dir(&sftp, &path).await)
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
    }
}

/// 打开子系统仍算「连接」:不回应的服务端不能无限占住名额。
async fn open_within_limit<T>(
    open: impl Future<Output = Result<T, SshError>>,
) -> Result<T, JobError> {
    tokio::time::timeout(CONNECT_TIMEOUT, open)
        .await
        .map_err(|_| JobError::ConnectTimeout)?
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
        match parse(&sftp_request("ssh_sftp_read", args)) {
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
            ("ssh_unheard_of", json!({ "path": "/MARK" })),
        ] {
            match parse(&sftp_request(capability, args)) {
                Err(message) => assert!(!message.contains("MARK"), "{message}"),
                Ok(_) => panic!("{capability} accepted bad arguments"),
            }
        }
        let largest = json!({ "path": "/a", "content": "x".repeat(SFTP_WRITE_MAX_BYTES) });
        assert!(parse(&sftp_request("ssh_sftp_write", largest)).is_ok());
    }

    /// 三个工具从请求参数到返回值走一遍真实的 SFTP 会话。
    #[tokio::test]
    async fn the_sftp_tools_work_end_to_end() {
        let (_port, handle) = start_and_connect().await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        let call = async |capability: &str, args: serde_json::Value| {
            let (_, action) = parse(&sftp_request(capability, args)).expect("parses");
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
    }
}
