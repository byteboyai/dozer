//! hook 到 dozerd 的 UDS 往返:单向上报 `Request::HookEvent`,以及会话开始时
//! 取开工简报。上报部分供 `main.rs` 的 `forward()` 与 `aider_launcher` 复用,
//! 避免 launcher 与普通 forward 各写一套 UDS 代码(见 spec 2026-09-22)。

use dozer_core::protocol::{AgentKind, PROTOCOL_VERSION, Reply, Request, decode_line, encode_line};
use serde_json::Value;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

dozer_core::scope!(LOG, module, "hook_forward");

/// 握手应答的总时限。
const HELLO_TIMEOUT: Duration = Duration::from_millis(200);
/// 取开工简报(握手加应答)的总时限。
const BRIEFING_TIMEOUT: Duration = Duration::from_millis(500);
/// 应答行的字节上限;简报正文远小于它。
const MAX_REPLY_BYTES: usize = 64 * 1024;

/// 连本产品的 dozerd;不在就是 `None`。
pub fn connect() -> Option<UnixStream> {
    UnixStream::connect(dozer_core::paths::socket_path()).ok()
}

/// 把一次 HookEvent 单向发送给 dozerd。恒静默、恒成功——dozerd 不在、socket
/// 不存在、写入失败/超时、协议版本不一致一律吞掉(版本不符时写一条日志,
/// 不写 stderr、退出码 0),绝不因为上报失败拖慢或阻塞 agent(与
/// `main.rs::forward` 的既有哲学一致,见 spec P1e)。
pub fn send_hook_event(agent: AgentKind, session_id: &str, event: &str, ts_ms: u64, data: &Value) {
    if let Some(mut stream) = connect() {
        send_hook_event_via(&mut stream, agent, session_id, event, ts_ms, data);
    }
}

/// 向 dozerd 要开工简报正文。旧 daemon、超时、超长、解码失败一律 `None`;
/// 整个过程不超过 `BRIEFING_TIMEOUT`,对端逐字节慢回也一样。
pub fn fetch_session_briefing(stream: &mut UnixStream, session_id: &str) -> Option<String> {
    let deadline = Instant::now() + BRIEFING_TIMEOUT;
    let _ = stream.set_write_timeout(Some(BRIEFING_TIMEOUT));
    if !hello_handshake_ok(stream, deadline) {
        return None;
    }
    let request = Request::SessionBriefing {
        session_id: session_id.to_string(),
    };
    stream.write_all(encode_line(&request).as_bytes()).ok()?;
    match decode_line::<Reply>(&read_reply_line(stream, deadline)?) {
        Ok(Reply::SessionBriefing { text }) => Some(text),
        _ => None,
    }
}

/// 读一行应答(不含换行)。过了 `deadline`、超过 `MAX_REPLY_BYTES`、连接关闭
/// 前没读到换行、非 UTF-8 都是 `None`。只读到换行为止:守护进程保持连接开着,
/// 等 EOF 会卡死。
fn read_reply_line(stream: &mut UnixStream, deadline: Instant) -> Option<String> {
    let mut line = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())?;
        // 对端已关闭时 macOS 报 EINVAL;此时 `read` 不会阻塞,缓冲里可能还有应答。
        let _ = stream.set_read_timeout(Some(remaining));
        let n = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => n,
        };
        let end = chunk[..n].iter().position(|b| *b == b'\n');
        line.extend_from_slice(&chunk[..end.unwrap_or(n)]);
        if line.len() > MAX_REPLY_BYTES {
            return None;
        }
        if end.is_some() {
            return String::from_utf8(line).ok();
        }
    }
}

/// send_hook_event 的可测试内核:连接由调用方传入(socketpair 即可扮演
/// 守护进程)。握手失败静默放弃,成功则发出 HookEvent(单向,不读应答)。
pub fn send_hook_event_via(
    stream: &mut UnixStream,
    agent: AgentKind,
    session_id: &str,
    event: &str,
    ts_ms: u64,
    data: &Value,
) {
    let _ = stream.set_write_timeout(Some(HELLO_TIMEOUT));
    if !hello_handshake_ok(stream, Instant::now() + HELLO_TIMEOUT) {
        return; // 版本不一致或守护进程过旧:静默放弃本次上报
    }
    let req = Request::HookEvent {
        session_id: session_id.to_string(),
        agent,
        event: event.to_string(),
        ts_ms,
        data: data.clone(),
    };
    let _ = stream.write_all(encode_line(&req).as_bytes());
    // HookEvent 之后仍是单向语义：不读应答，发完即走
}

/// 发 Hello 并核对回帧。守护进程版本一致返回 true;回帧不是 Hello
/// (过旧)、版本不一致、读失败都返回 false——hook 对协议分歧的全部
/// 反应只是静默放弃 + 写日志(P1e:绝不往 stderr 塞东西)。
fn hello_handshake_ok(stream: &mut UnixStream, deadline: Instant) -> bool {
    let hello = Request::Hello {
        protocol: PROTOCOL_VERSION,
    };
    if stream.write_all(encode_line(&hello).as_bytes()).is_err() {
        return false;
    }
    let Some(line) = read_reply_line(stream, deadline) else {
        dozer_core::plain_warn!(
            dozer_core::log::Component::Hook,
            LOG,
            "守护进程对协议握手无应答,放弃本次 hook 上报"
        );
        return false;
    };
    match decode_line::<Reply>(&line) {
        Ok(Reply::Hello { protocol, .. }) if protocol == PROTOCOL_VERSION => true,
        Ok(Reply::Hello { protocol, .. }) => {
            dozer_core::plain_warn!(
                dozer_core::log::Component::Hook,
                LOG,
                "守护进程协议版本不一致(hook={PROTOCOL_VERSION}, daemon={protocol}),放弃本次 hook 上报;请把产品与守护进程升级到同一版本"
            );
            false
        }
        _ => {
            dozer_core::plain_warn!(
                dozer_core::log::Component::Hook,
                LOG,
                "守护进程不认识协议握手(版本过旧),放弃本次 hook 上报"
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// macOS 上对端关闭后 `set_read_timeout` 报 `EINVAL`,但缓冲里的应答还在。
    #[test]
    fn a_reply_buffered_before_the_peer_closed_is_still_read() {
        let (mut hook_side, mut daemon_side) = UnixStream::pair().unwrap();
        let line = "x".repeat(6000);
        daemon_side
            .write_all(format!("{line}\n").as_bytes())
            .unwrap();
        drop(daemon_side);
        let deadline = Instant::now() + HELLO_TIMEOUT;
        assert_eq!(read_reply_line(&mut hook_side, deadline), Some(line));
        assert_eq!(read_reply_line(&mut hook_side, deadline), None);
    }
}
