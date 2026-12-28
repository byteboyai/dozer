//! 在已连接的会话上执行一条命令,并截断输出。

use std::time::{Duration, Instant};

use dozer_panel_ssh::{
    EXEC_TIMEOUT_DEFAULT_SECS, EXEC_TIMEOUT_MAX_SECS, OUTPUT_CAP_BYTES, OUTPUT_HEAD_BYTES,
};
use russh::ChannelMsg;
use serde::Serialize;

use super::dispatch::JobError;

/// `exec` 超时秒数:缺省 60,限制在 1..=600。
pub(crate) fn clamp_timeout_secs(requested: Option<u32>) -> u32 {
    requested
        .unwrap_or(EXEC_TIMEOUT_DEFAULT_SECS)
        .clamp(1, EXEC_TIMEOUT_MAX_SECS)
}

#[derive(Debug, PartialEq, Eq)]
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
#[cfg(test)]
fn cap_output(bytes: &[u8]) -> CappedOutput {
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
pub(super) struct StreamBuffer {
    bytes: Vec<u8>,
    dropped: usize,
}

impl StreamBuffer {
    pub(super) fn push(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
        if self.bytes.len() > STREAM_BUFFER_MAX_BYTES {
            // 头尾各留 `OUTPUT_CAP_BYTES`,都比 `cap_output` 最终要的多,因此它的
            // 切点总落在连续的真实数据里,字符边界判断不受拼接影响。
            let cut = OUTPUT_CAP_BYTES..self.bytes.len() - OUTPUT_CAP_BYTES;
            self.dropped += cut.len();
            self.bytes.drain(cut);
        }
    }

    pub(super) fn finish(&self) -> CappedOutput {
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

/// 把收到的退出信息归一成 agent 看到的组合:`exit_code` 与 `signal` 至多一个有值,
/// 两个都是 `None` 表示"不知道"(超时、或服务器没有上报状态就关了 channel)。
/// 超时时两者都丢掉:那是我们自己关的 channel,此后收到的任何状态都不是命令的结果。
fn settle_status(
    exit_code: Option<u32>,
    signal: Option<String>,
    timed_out: bool,
) -> (Option<u32>, Option<String>) {
    if timed_out {
        return (None, None);
    }
    match signal {
        Some(signal) => (None, Some(signal)),
        None => (exit_code, None),
    }
}

/// 在已连接的会话上执行一条命令:不申请 PTY,stdin 立即 EOF。
///
/// `timeout_secs` 覆盖开 channel 到命令结束的全过程;到期只关闭 channel(连接留给
/// 调用方),返回已收到的输出与 `timed_out: true`。服务端拒绝执行、或连接在命令结束前
/// 断开时返回 `Err`,不伪装成正常结束;命令可能已经发出时是 [`JobError::AfterExec`]。
pub(crate) async fn run_exec<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
    command: &str,
    timeout_secs: u32,
) -> Result<ExecOutcome, JobError> {
    let start = Instant::now();
    let mut stdout = StreamBuffer::default();
    let mut stderr = StreamBuffer::default();
    let mut exit_code = None;
    let mut signal = None;
    let mut sent = false;
    // 放在计时块外面,超时后才能关闭它。
    let mut opened = None;

    let run = async {
        let channel = opened.insert(handle.channel_open_session().await?);
        sent = true;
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
        result.map_err(|error| {
            if sent {
                JobError::AfterExec(error.into())
            } else {
                JobError::Ssh(error.into())
            }
        })?;
    }

    let (stdout, stderr) = (stdout.finish(), stderr.finish());
    let (exit_code, signal) = settle_status(exit_code, signal, timed_out);
    Ok(ExecOutcome {
        exit_code,
        signal,
        truncated: stdout.truncated || stderr.truncated,
        stdout: stdout.text,
        stderr: stderr.text,
        timed_out,
        duration_ms: start.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::ssh::SshError;
    use crate::extensions::ssh::test_server::start_and_connect;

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
    fn cap_output_at_the_edges_of_the_cap() {
        let empty = cap_output(b"");
        assert_eq!((empty.text.as_str(), empty.truncated), ("", false));
        let mut bytes = vec![b'a'; 16_384];
        bytes.push(b'm');
        bytes.extend(vec![b'z'; 49_152]);
        assert_eq!(bytes.len(), 65_536 + 1);
        let out = cap_output(&bytes);
        assert!(out.truncated);
        assert_eq!(out.omitted_bytes, 1);
        let (head, tail) = out.text.split_once("\n…省略 1 字节…\n").expect("marker");
        assert_eq!((head.len(), tail.len()), (16_384, 49_152));
        assert!(!head.contains('m') && !tail.contains('m'));
    }

    #[test]
    fn cap_output_moves_a_tail_start_inside_a_character_forward() {
        // 开头的切点正好在边界上,结尾的切点落在一个 3 字节字符的第二个字节。
        let text = format!("{}{}x", "a".repeat(16_384), "中".repeat(20_000));
        let out = cap_output(text.as_bytes());
        assert!(!out.text.contains('\u{FFFD}'));
        let (head, rest) = out.text.split_once("\n…").expect("marker");
        let (_, tail) = rest.split_once("…\n").expect("marker end");
        assert_eq!(head, "a".repeat(16_384));
        assert_eq!(tail.len(), 49_152 - 2);
        assert!(text.ends_with(tail));
        assert_eq!(out.omitted_bytes, text.len() - head.len() - tail.len());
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

    #[test]
    fn settle_status_never_reports_a_code_and_a_signal_together() {
        let sig = || Some("KILL".to_string());
        assert_eq!(settle_status(Some(0), None, false), (Some(0), None));
        assert_eq!(settle_status(None, sig(), false), (None, sig()));
        // 同时收到两种:信号说明命令不是正常退出,退出码不可信。
        assert_eq!(settle_status(Some(0), sig(), false), (None, sig()));
        assert_eq!(settle_status(None, None, false), (None, None));
    }

    #[test]
    fn settle_status_drops_everything_after_a_timeout() {
        let sig = || Some("TERM".to_string());
        assert_eq!(settle_status(Some(0), sig(), true), (None, None));
        assert_eq!(settle_status(Some(7), None, true), (None, None));
        assert_eq!(settle_status(None, sig(), true), (None, None));
    }

    #[tokio::test]
    async fn run_exec_with_a_close_but_no_status_reports_unknown_not_success() {
        let (_port, handle) = start_and_connect().await;
        let out = run_exec(&handle, "nostatus", 5).await.unwrap();
        assert_eq!(out.stdout, "quiet\n");
        assert_eq!((out.exit_code, out.signal.clone()), (None, None));
        assert!(!out.timed_out);
    }

    #[tokio::test]
    async fn run_exec_errors_when_refused_or_disconnected() {
        // 这两种情况都不能伪装成"正常结束、没有输出"。
        for command in ["refuse", "drop"] {
            let (_port, handle) = start_and_connect().await;
            let res = run_exec(&handle, command, 5).await;
            assert!(
                matches!(res, Err(JobError::AfterExec(SshError::Russh(_)))),
                "{command}: {res:?}"
            );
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
