//! 外部 agent 操作 SSH 主机的辅助:主机查找、输出截断、本地路径校验,以及在已连接的
//! 会话上执行一条命令。不依赖 GUI;命令文本与凭据一律不写日志。
//!
//! 这些函数目前还没有调用点,各项上的 `#[allow(dead_code)]` 注明由哪个任务接入,
//! 接入后删除。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dozer_panel_ssh::{
    EXEC_TIMEOUT_DEFAULT_SECS, EXEC_TIMEOUT_MAX_SECS, OUTPUT_CAP_BYTES, OUTPUT_HEAD_BYTES,
};
use russh::ChannelMsg;
use serde::Serialize;

use super::{SshError, SshHost, handshake};

/// 主机查找失败。候选是 `(id, name)`,方便 agent 改用 id 重试。
#[derive(Debug, PartialEq, Eq)]
#[allow(dead_code)] // wired in by Task 5(MCP 工具处理)
pub(crate) enum HostLookupError {
    /// 没有匹配;候选为该项目的全部主机。
    NotFound { candidates: Vec<(String, String)> },
    /// 多台主机同名;候选只含重名的那几台。
    Ambiguous { candidates: Vec<(String, String)> },
}

#[allow(dead_code)] // wired in by Task 5
impl HostLookupError {
    /// 给 agent 看的中文说明,列出候选(id + 名称)。
    pub(crate) fn message(&self) -> String {
        let (head, candidates) = match self {
            HostLookupError::NotFound { candidates } => ("找不到这台主机。可用主机", candidates),
            HostLookupError::Ambiguous { candidates } => {
                ("有多台主机重名,请改用 id 指定。候选", candidates)
            }
        };
        let list = candidates
            .iter()
            .map(|(id, name)| format!("id={id} 名称={name}"))
            .collect::<Vec<_>>()
            .join("; ");
        if list.is_empty() {
            format!("{head}:(该项目没有配置任何 SSH 主机)")
        } else {
            format!("{head}:{list}")
        }
    }
}

/// 先按 `id` 精确匹配;否则按 `name` 精确匹配,唯一才返回。
#[allow(dead_code)] // wired in by Task 5
pub(crate) fn resolve_host<'a>(
    hosts: &'a [SshHost],
    key: &str,
) -> Result<&'a SshHost, HostLookupError> {
    if let Some(h) = hosts.iter().find(|h| h.id == key) {
        return Ok(h);
    }
    let pair = |h: &SshHost| (h.id.clone(), h.name.clone());
    let named: Vec<&SshHost> = hosts.iter().filter(|h| h.name == key).collect();
    match named.as_slice() {
        [one] => Ok(one),
        [] => Err(HostLookupError::NotFound {
            candidates: hosts.iter().map(pair).collect(),
        }),
        many => Err(HostLookupError::Ambiguous {
            candidates: many.iter().map(|h| pair(h)).collect(),
        }),
    }
}

/// `exec` 超时秒数:缺省 60,限制在 1..=600。
#[allow(dead_code)] // wired in by Task 5
pub(crate) fn clamp_timeout_secs(requested: Option<u32>) -> u32 {
    requested
        .unwrap_or(EXEC_TIMEOUT_DEFAULT_SECS)
        .clamp(1, EXEC_TIMEOUT_MAX_SECS)
}

#[derive(Debug, PartialEq, Eq)]
#[allow(dead_code)] // wired in by Task 5
pub(crate) struct CappedOutput {
    pub(crate) text: String,
    pub(crate) truncated: bool,
    pub(crate) omitted_bytes: usize,
}

fn is_utf8_continuation(b: u8) -> bool {
    b & 0b1100_0000 == 0b1000_0000
}

/// 超过 `OUTPUT_CAP_BYTES` 时保留开头 `OUTPUT_HEAD_BYTES` 与结尾
/// `OUTPUT_CAP_BYTES - OUTPUT_HEAD_BYTES` 字节,中间换成一行省略标记。
///
/// 切点向内移到 UTF-8 字符边界,所以不会劈开多字节字符;`omitted_bytes` 是实际
/// 省略的字节数(`>= len - OUTPUT_CAP_BYTES`,纯 ASCII 时恰好相等)。解码为有损
/// 转换,非法 UTF-8 变成 U+FFFD,不会 panic。
#[allow(dead_code)] // wired in by Task 5
pub(crate) fn cap_output(bytes: &[u8]) -> CappedOutput {
    cap_output_with_dropped(bytes, 0)
}

/// 同 [`cap_output`],但收集阶段已从 `bytes` 中间(保留的头尾之间)丢掉了
/// `already_dropped` 字节,一并计入省略数。
fn cap_output_with_dropped(bytes: &[u8], already_dropped: usize) -> CappedOutput {
    if bytes.len() <= OUTPUT_CAP_BYTES {
        return CappedOutput {
            text: String::from_utf8_lossy(bytes).into_owned(),
            truncated: false,
            omitted_bytes: 0,
        };
    }
    let mut head_end = OUTPUT_HEAD_BYTES;
    while head_end > 0 && is_utf8_continuation(bytes[head_end]) {
        head_end -= 1;
    }
    let mut tail_start = bytes.len() - (OUTPUT_CAP_BYTES - OUTPUT_HEAD_BYTES);
    while tail_start < bytes.len() && is_utf8_continuation(bytes[tail_start]) {
        tail_start += 1;
    }
    let omitted_bytes = tail_start - head_end + already_dropped;
    let text = format!(
        "{}\n…省略 {} 字节…\n{}",
        String::from_utf8_lossy(&bytes[..head_end]),
        omitted_bytes,
        String::from_utf8_lossy(&bytes[tail_start..]),
    );
    CappedOutput {
        text,
        truncated: true,
        omitted_bytes,
    }
}

/// 单路输出在内存里的上限。
const STREAM_BUFFER_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 收集一路输出,内存有界。超过上限时丢弃中间部分而不是停止收集——日志类输出的结尾
/// 往往更重要,所以头尾都必须是真实的头尾,省略字节数也保持精确。
#[derive(Default)]
struct StreamBuffer {
    bytes: Vec<u8>,
    dropped: usize,
}

impl StreamBuffer {
    fn push(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
        if self.bytes.len() > STREAM_BUFFER_MAX_BYTES {
            // 头尾各留 `OUTPUT_CAP_BYTES`,都比 `cap_output` 最终要的多,因此它的
            // 切点总落在连续的真实数据里,字符边界判断不受拼接影响。
            let cut = OUTPUT_CAP_BYTES..self.bytes.len() - OUTPUT_CAP_BYTES;
            self.dropped += cut.len();
            self.bytes.drain(cut);
        }
    }

    fn finish(&self) -> CappedOutput {
        cap_output_with_dropped(&self.bytes, self.dropped)
    }
}

/// 一次远端命令执行的结果;序列化后就是 `ssh_exec` 工具的返回值。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ExecOutcome {
    /// 超时、被信号终止或服务端没有上报时为 `None`。
    pub(crate) exit_code: Option<u32>,
    /// 终止命令的信号名,不带 `SIG` 前缀(如 `KILL`)。
    pub(crate) signal: Option<String>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    /// 任一路输出被截断即为真。
    pub(crate) truncated: bool,
    pub(crate) timed_out: bool,
    pub(crate) duration_ms: u64,
}

/// 在已连接的会话上执行一条命令:不申请 PTY,stdin 立即 EOF。
///
/// `timeout_secs` 覆盖开 channel 到命令结束的全过程;到期只关闭 channel(连接留给
/// 调用方),返回已收到的输出与 `timed_out: true`。服务端拒绝执行、或连接在命令结束前
/// 断开时返回 `Err`,不伪装成正常结束。
#[allow(dead_code)] // wired in by Task 6
pub(crate) async fn run_exec<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    command: &str,
    timeout_secs: u32,
) -> Result<ExecOutcome, SshError> {
    let start = Instant::now();
    let mut stdout = StreamBuffer::default();
    let mut stderr = StreamBuffer::default();
    let mut exit_code = None;
    let mut signal = None;
    // 放在计时块外面,超时后才能关闭它。
    let mut opened = None;

    let run = async {
        let channel = opened.insert(handle.channel_open_session().await?);
        channel.exec(true, command).await?;
        channel.eof().await?;
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Data { data }) => stdout.push(&data),
                Some(ChannelMsg::ExtendedData { data, ext: 1 }) => stderr.push(&data),
                Some(ChannelMsg::ExitStatus { exit_status }) => exit_code = Some(exit_status),
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                    signal = Some(match signal_name {
                        russh::Sig::Custom(name) => name,
                        known => format!("{known:?}"),
                    });
                }
                Some(ChannelMsg::Failure) => return Err(russh::Error::RequestDenied),
                Some(ChannelMsg::Close) => return Ok(()),
                // 没有 Close 就断流 = 连接断了;已拿到退出结果的话仍算执行完。
                None if exit_code.is_some() || signal.is_some() => return Ok(()),
                None => return Err(russh::Error::Disconnect),
                Some(_) => {}
            }
        }
    };
    let finished = tokio::time::timeout(Duration::from_secs(timeout_secs.into()), run).await;

    let timed_out = finished.is_err();
    // 正常收到 Close 时 russh 已回应关闭;超时与被拒绝都要主动关,否则远端 channel 会留着。
    if !matches!(finished, Ok(Ok(())))
        && let Some(channel) = &opened
    {
        // 会话任务可能正堵在往本 channel 投递数据上,关闭请求不能无限等。
        let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
    }
    if let Ok(result) = finished {
        result?;
    }

    let (stdout, stderr) = (stdout.finish(), stderr.finish());
    Ok(ExecOutcome {
        exit_code: if timed_out { None } else { exit_code },
        signal,
        truncated: stdout.truncated || stderr.truncated,
        stdout: stdout.text,
        stderr: stderr.text,
        timed_out,
        duration_ms: start.elapsed().as_millis() as u64,
    })
}

/// 握手(含主机密钥校验与认证)后执行一条命令;连接随返回关闭。
#[allow(dead_code)] // wired in by Task 6
pub(crate) async fn ssh_exec_once(
    host: SshHost,
    password: Option<String>,
    command: String,
    timeout_secs: u32,
) -> Result<ExecOutcome, SshError> {
    let handle = handshake(&host, password).await?;
    run_exec(&handle, &command, timeout_secs).await
}

/// 校验 agent 给的本地路径:相对路径按项目根解析;符号链接与 `..` 解析后必须仍在
/// 项目根内,且是已存在的普通文件(首版只传单个文件)。返回规范化后的路径。
#[allow(dead_code)] // wired in by Task 7(SFTP 上传/下载)
pub(crate) fn check_local_path(project_root: &Path, local_path: &Path) -> Result<PathBuf, String> {
    let root = project_root
        .canonicalize()
        .map_err(|_| "项目目录不可用".to_string())?;
    let joined = if local_path.is_absolute() {
        local_path.to_path_buf()
    } else {
        root.join(local_path)
    };
    let canon = joined
        .canonicalize()
        .map_err(|_| "本地路径不存在或无法访问".to_string())?;
    if !canon.starts_with(&root) {
        return Err("本地路径必须在项目目录内".to_string());
    }
    if !canon.is_file() {
        return Err("本地路径必须是文件(暂不支持目录)".to_string());
    }
    Ok(canon)
}

/// 主机密钥未确认/已变更时给 agent 的固定文案(带机器可读前缀);其余错误返回 `None`。
#[allow(dead_code)] // wired in by Task 5
pub(crate) fn host_key_message(err: &SshError) -> Option<String> {
    match err {
        SshError::UnknownHostKey { fingerprint, .. } => Some(format!(
            "host_key_unverified: 这台主机的密钥尚未被用户确认(指纹 {fingerprint})。\
             agent 不能自行接受主机密钥;请让用户先在 Dozer 的 SSH 面板里手动连接一次并确认指纹,然后重试。"
        )),
        SshError::KeyChanged { fingerprint } => Some(format!(
            "host_key_changed: 这台主机的密钥与已记录的不一致(当前指纹 {fingerprint}),可能存在中间人风险。\
             agent 不能自行接受主机密钥;请让用户先在 Dozer 的 SSH 面板里手动连接一次并核对、确认指纹,然后重试。"
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::ssh::{AuthMethod, SshError, SshHost};
    use std::path::Path;

    fn host(id: &str, name: &str) -> SshHost {
        SshHost {
            id: id.into(),
            name: name.into(),
            host: "h".into(),
            port: 22,
            username: "u".into(),
            auth: AuthMethod::Password,
            agent_auto_approve: false,
        }
    }

    #[test]
    fn resolve_by_id_wins_over_name() {
        let hosts = vec![host("a1", "web"), host("b2", "db")];
        assert_eq!(resolve_host(&hosts, "b2").unwrap().name, "db");
    }

    #[test]
    fn resolve_by_exact_name() {
        let hosts = vec![host("a1", "web"), host("b2", "db")];
        assert_eq!(resolve_host(&hosts, "web").unwrap().id, "a1");
    }

    #[test]
    fn duplicate_names_are_ambiguous_and_list_both() {
        let hosts = vec![host("a1", "web"), host("b2", "web"), host("c3", "db")];
        let err = resolve_host(&hosts, "web").unwrap_err();
        match &err {
            HostLookupError::Ambiguous { candidates } => assert_eq!(
                candidates,
                &vec![
                    ("a1".to_string(), "web".to_string()),
                    ("b2".into(), "web".into())
                ]
            ),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
        let msg = err.message();
        assert!(msg.contains("a1") && msg.contains("b2"));
    }

    #[test]
    fn name_equal_to_another_hosts_id_resolves_by_id() {
        let hosts = vec![host("x", "other"), host("y", "x")];
        assert_eq!(resolve_host(&hosts, "x").unwrap().id, "x");
    }

    #[test]
    fn missing_host_lists_candidates() {
        let hosts = vec![host("a1", "web"), host("b2", "db")];
        let err = resolve_host(&hosts, "nope").unwrap_err();
        match &err {
            HostLookupError::NotFound { candidates } => assert_eq!(candidates.len(), 2),
            other => panic!("expected NotFound, got {other:?}"),
        }
        let msg = err.message();
        assert!(msg.contains("a1") && msg.contains("db"));
    }

    #[test]
    fn clamp_timeout_defaults_and_bounds() {
        assert_eq!(clamp_timeout_secs(None), 60);
        assert_eq!(clamp_timeout_secs(Some(0)), 1);
        assert_eq!(clamp_timeout_secs(Some(30)), 30);
        assert_eq!(clamp_timeout_secs(Some(9999)), 600);
    }

    #[test]
    fn cap_output_keeps_head_and_tail_and_marks_the_gap() {
        let mut bytes = vec![b'a'; 16_384];
        bytes.extend(vec![b'm'; 70_000 - 16_384 - 49_152]);
        bytes.extend(vec![b'z'; 49_152]);
        assert_eq!(bytes.len(), 70_000);
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert_eq!(out.omitted_bytes, 70_000 - 65_536);
        let marker = format!("\n…省略 {} 字节…\n", 70_000 - 65_536);
        let (head, tail) = out.text.split_once(&marker).expect("marker present once");
        assert_eq!(head.len(), 16_384);
        assert!(head.bytes().all(|b| b == b'a'));
        assert_eq!(tail.len(), 65_536 - 16_384);
        assert!(tail.bytes().all(|b| b == b'z'));
    }

    #[test]
    fn cap_output_small_input_is_untouched() {
        let out = cap_output("hello 世界".as_bytes());
        assert_eq!(out.text, "hello 世界");
        assert!(!out.truncated);
        assert_eq!(out.omitted_bytes, 0);
        let exact = vec![b'x'; 65_536];
        assert!(!cap_output(&exact).truncated);
    }

    #[test]
    fn cap_output_never_splits_a_multibyte_char() {
        // 3 字节字符,两个切点都不会落在字符边界上。
        let s = "中".repeat(40_000);
        let out = cap_output(s.as_bytes());
        assert!(out.truncated);
        assert!(!out.text.contains('\u{FFFD}'));
        assert!(out.omitted_bytes >= s.len() - 65_536);
        assert!(out.omitted_bytes < s.len());
    }

    #[test]
    fn cap_output_replaces_invalid_utf8() {
        let mut bytes = vec![0xFF, 0xFE, b'a'];
        let out = cap_output(&bytes);
        assert!(out.text.contains('\u{FFFD}'));
        bytes = vec![0xFF; 200_000];
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert!(out.text.contains('\u{FFFD}'));
    }

    fn root_with_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.txt"), "x").unwrap();
        (dir, root)
    }

    #[test]
    fn local_path_inside_root_is_ok() {
        let (_d, root) = root_with_file();
        let canon = root.canonicalize().unwrap().join("sub/a.txt");
        assert_eq!(
            check_local_path(&root, Path::new("sub/a.txt")).unwrap(),
            canon
        );
        assert_eq!(
            check_local_path(&root, &root.join("sub/a.txt")).unwrap(),
            canon
        );
    }

    #[test]
    fn local_path_with_dotdot_escaping_root_is_rejected() {
        let (d, root) = root_with_file();
        std::fs::write(d.path().join("secret.txt"), "s").unwrap();
        assert!(check_local_path(&root, Path::new("../secret.txt")).is_err());
        assert!(check_local_path(&root, Path::new("sub/../../secret.txt")).is_err());
    }

    #[test]
    fn local_path_symlink_escaping_root_is_rejected() {
        let (d, root) = root_with_file();
        let secret = d.path().join("secret.txt");
        std::fs::write(&secret, "s").unwrap();
        std::os::unix::fs::symlink(&secret, root.join("link.txt")).unwrap();
        assert!(check_local_path(&root, Path::new("link.txt")).is_err());
    }

    #[test]
    fn local_path_directory_is_rejected() {
        let (_d, root) = root_with_file();
        assert!(check_local_path(&root, Path::new("sub")).is_err());
    }

    #[test]
    fn local_path_nonexistent_is_rejected() {
        let (_d, root) = root_with_file();
        assert!(check_local_path(&root, Path::new("sub/missing.txt")).is_err());
    }

    #[test]
    fn host_key_messages_have_the_expected_prefixes() {
        let unknown = SshError::UnknownHostKey {
            fingerprint: "SHA256:abc".into(),
            key_bytes: vec![1, 2, 3],
        };
        let m = host_key_message(&unknown).unwrap();
        assert!(m.starts_with("host_key_unverified: "));
        assert!(m.contains("SHA256:abc"));
        let changed = SshError::KeyChanged {
            fingerprint: "SHA256:def".into(),
        };
        assert!(
            host_key_message(&changed)
                .unwrap()
                .starts_with("host_key_changed: ")
        );
        assert!(host_key_message(&SshError::AuthFailed).is_none());
    }

    use crate::extensions::ssh::test_server::start_and_connect;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn run_exec_returns_stdout_stderr_and_exit_code() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "echo hi", 5).await.unwrap();
        assert_eq!(out.stdout, "hi\n");
        assert_eq!(out.stderr, "");
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(out.signal, None);
        assert!(!out.truncated && !out.timed_out);

        // 同一条连接上再执行一次:两路输出不能混在一起。
        let out = run_exec(&handle, "both", 5).await.unwrap();
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "err\n");
        assert_eq!(out.exit_code, Some(0));
    }

    #[tokio::test]
    async fn run_exec_reports_nonzero_exit_code() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "fail", 5).await.unwrap();
        assert_eq!(out.exit_code, Some(3));
        assert_eq!(out.stdout, "");
        assert_eq!(out.stderr, "boom\n");
    }

    #[tokio::test]
    async fn run_exec_closes_stdin_so_a_cat_does_not_hang() {
        let (_port, handle) = start_and_connect().await;
        let start = Instant::now();
        let out = run_exec(&handle, "cat", 30).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(out.exit_code, Some(0));
        assert!(!out.timed_out);
    }

    #[tokio::test]
    async fn run_exec_times_out_and_marks_timed_out() {
        let (_port, handle) = start_and_connect().await;
        let start = Instant::now();
        let out = run_exec(&handle, "sleep", 1).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(out.timed_out);
        assert_eq!(out.exit_code, None);
        assert!(out.duration_ms >= 1_000);
        // 超时只关 channel,连接仍可用。
        let again = run_exec(&handle, "echo hi", 5).await.unwrap();
        assert_eq!(again.stdout, "hi\n");
    }

    #[tokio::test]
    async fn run_exec_timeout_keeps_the_output_so_far() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "partial", 1).await.unwrap();
        assert!(out.timed_out);
        assert_eq!(out.stdout, "so far\n");
        assert_eq!(out.exit_code, None);
    }

    #[tokio::test]
    async fn run_exec_caps_huge_output_and_marks_truncated() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "big", 5).await.unwrap();
        assert!(out.truncated);
        assert_eq!(out.exit_code, Some(0));
        let marker = format!("\n…省略 {} 字节…\n", 200_000 - OUTPUT_CAP_BYTES);
        assert!(out.stdout.contains(&marker));
        assert_eq!(out.stdout.len(), OUTPUT_CAP_BYTES + marker.len());
    }

    #[tokio::test]
    async fn run_exec_survives_invalid_utf8_output() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "badutf8", 5).await.unwrap();
        assert_eq!(out.stdout, "fo\u{FFFD}\u{FFFD}o");
        assert_eq!(out.exit_code, Some(0));
    }

    #[tokio::test]
    async fn run_exec_reports_the_signal_that_killed_the_command() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "killed", 5).await.unwrap();
        assert_eq!(out.signal.as_deref(), Some("KILL"));
        assert_eq!(out.exit_code, None);
    }

    #[tokio::test]
    async fn run_exec_errors_when_refused_or_disconnected() {
        // 这两种情况都不能伪装成"正常结束、没有输出"。
        for command in ["refuse", "drop"] {
            let (_port, handle) = start_and_connect().await;
            let res = run_exec(&handle, command, 5).await;
            assert!(matches!(res, Err(SshError::Russh(_))), "{command}: {res:?}");
        }
    }

    #[test]
    fn exec_outcome_serializes_with_the_agent_facing_field_names() {
        let out = ExecOutcome {
            exit_code: Some(0),
            signal: None,
            stdout: "o".into(),
            stderr: "e".into(),
            truncated: false,
            timed_out: false,
            duration_ms: 7,
        };
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            serde_json::json!({
                "exit_code": 0, "signal": null, "stdout": "o", "stderr": "e",
                "truncated": false, "timed_out": false, "duration_ms": 7
            })
        );
    }

    #[test]
    fn stream_buffer_is_bounded_and_keeps_the_real_head_and_tail() {
        let chunk = vec![b'm'; 32_768];
        let mut buf = StreamBuffer::default();
        buf.push(b"HEAD");
        let mut total = 4;
        for _ in 0..400 {
            buf.push(&chunk);
            total += chunk.len();
            assert!(buf.bytes.len() <= STREAM_BUFFER_MAX_BYTES);
        }
        buf.push(b"TAIL");
        total += 4;
        assert!(total > 2 * STREAM_BUFFER_MAX_BYTES);
        let out = buf.finish();
        assert!(out.truncated);
        assert!(out.text.starts_with("HEAD") && out.text.ends_with("TAIL"));
        assert_eq!(out.omitted_bytes, total - OUTPUT_CAP_BYTES);
        assert!(
            out.text
                .contains(&format!("…省略 {} 字节…", out.omitted_bytes))
        );
    }

    #[test]
    fn stream_buffer_never_splits_a_multibyte_char_when_dropping() {
        let mut buf = StreamBuffer::default();
        let chunk = "中".repeat(10_000);
        for _ in 0..200 {
            buf.push(chunk.as_bytes());
        }
        assert!(buf.dropped > 0);
        assert!(!buf.finish().text.contains('\u{FFFD}'));
    }
}
