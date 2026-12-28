//! 收集一条敲进用户终端的命令的输出,判断它什么时候算完。不向远端注入任何标记,
//! 只看"输出静默且光标行回到提示符形态",所以是推断,不是事实。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dozer_core::sync::LockRecover;
use tokio::sync::Notify;
use tokio::time::{Instant, timeout_at};

use super::exec::StreamBuffer;
use super::terminal_guard::{is_shell_prompt, is_waiting_for_input};

/// 输出静默这么久之后才判断命令是否结束。
const QUIET: Duration = Duration::from_secs(1);

/// 喂完一块输出后的屏幕状态:光标行(光标前、光标起)与是否在备用屏幕。
pub(crate) struct Screen {
    pub before: String,
    pub after: String,
    pub alt: bool,
}

pub(crate) enum RunEvent {
    Output {
        bytes: Vec<u8>,
        screen: Screen,
    },
    /// `submits`:这串字节以回车或 Ctrl-C 结尾。
    UserInput {
        submits: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RunReport {
    pub completed: bool,
    pub waiting_for_input: bool,
    pub user_interfered: bool,
    pub output: String,
    pub truncated: bool,
}

/// 发送端已丢弃:页签没了或换了连接。
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RunClosed;

#[derive(Default)]
struct Shared {
    buffer: StreamBuffer,
    screen: Option<Screen>,
    /// 出现过换行:回显之外有了东西,提示符形态才算数。
    saw_newline: bool,
    interfered: bool,
    closed: bool,
    /// 用户接手了终端:之后的输出不属于这条命令,不再收。
    sealed: bool,
    /// 命令在提问时用户开始回答,到回车为止。
    answering: bool,
    last_event: Option<Instant>,
}

#[derive(Default)]
struct Channel {
    shared: Mutex<Shared>,
    changed: Notify,
}

impl Channel {
    fn update(&self, change: impl FnOnce(&mut Shared)) {
        change(&mut self.shared.lock_recover("ssh.terminal_run"));
        self.changed.notify_one();
    }
}

/// 页签一侧:把输出推进有界缓冲(没人在收的时候也不会无限增长)。丢弃即表示结束。
pub(crate) struct RunSink(Arc<Channel>);

impl RunSink {
    pub(crate) fn send(&self, event: RunEvent) {
        self.0.update(|shared| {
            match event {
                // 只有回答命令的提问不算接手。认不出的提示符、全屏程序、抢在提示符
                // 之前敲的字都按接手处理:宁可少收,不能读到用户自己的操作。
                RunEvent::UserInput { submits } => {
                    shared.interfered = true;
                    shared.answering |=
                        matches!(quiet_state(shared), State::WaitingForInput) && !shared.sealed;
                    shared.sealed |= !shared.answering;
                    shared.answering &= !submits;
                }
                RunEvent::Output { .. } if shared.sealed => {}
                RunEvent::Output { bytes, screen } => {
                    shared.saw_newline |= bytes.contains(&b'\n');
                    shared.buffer.push(&bytes);
                    shared.screen = Some(screen);
                    shared.last_event = Some(Instant::now());
                }
            };
        });
    }
}

impl Drop for RunSink {
    fn drop(&mut self) {
        self.0.update(|shared| shared.closed = true);
    }
}

/// 等待一侧。
pub(crate) struct TerminalRun {
    channel: Arc<Channel>,
    finished: bool,
}

pub(crate) fn run_channel() -> (RunSink, TerminalRun) {
    let channel = Arc::new(Channel::default());
    let run = TerminalRun {
        channel: channel.clone(),
        finished: false,
    };
    (RunSink(channel), run)
}

enum State {
    Running,
    Completed,
    WaitingForInput,
}

fn quiet_state(shared: &Shared) -> State {
    let Some(screen) = shared
        .screen
        .as_ref()
        .filter(|s| shared.saw_newline && !s.alt)
    else {
        return State::Running;
    };
    if is_shell_prompt(&screen.before, &screen.after) {
        State::Completed
    } else if is_waiting_for_input(&screen.before) {
        State::WaitingForInput
    } else {
        State::Running
    }
}

impl TerminalRun {
    /// 这条命令已经回到提示符。
    pub(crate) fn finished(&self) -> bool {
        self.finished
    }

    /// 等到命令看起来结束、在要输入、或超时;返回上次收集之后的新输出。
    pub(crate) async fn collect(&mut self, timeout: Duration) -> Result<RunReport, RunClosed> {
        let deadline = Instant::now() + timeout;
        let state = loop {
            let wake = {
                let shared = self.channel.shared.lock_recover("ssh.terminal_run");
                if shared.closed {
                    return Err(RunClosed);
                }
                if shared.sealed {
                    break quiet_state(&shared);
                }
                let quiet_at = shared.last_event.map(|at| at + QUIET);
                match quiet_at {
                    Some(at) if at <= Instant::now() => match quiet_state(&shared) {
                        State::Running => deadline,
                        done => break done,
                    },
                    Some(at) => at.min(deadline),
                    None => deadline,
                }
            };
            if Instant::now() >= deadline {
                break State::Running;
            }
            let _ = timeout_at(wake, self.channel.changed.notified()).await;
        };
        let mut shared = self.channel.shared.lock_recover("ssh.terminal_run");
        let capped = std::mem::take(&mut shared.buffer).finish();
        let completed = matches!(state, State::Completed);
        self.finished |= completed || shared.sealed;
        Ok(RunReport {
            completed,
            waiting_for_input: matches!(state, State::WaitingForInput),
            user_interfered: shared.interfered,
            output: strip_control(capped.text.as_bytes()),
            truncated: capped.truncated,
        })
    }
}

/// 去掉控制序列与控制字符(保留换行和 Tab);退格删掉前一个字符,单独的回车之后
/// 写的内容盖掉这一行(进度条)。
pub(crate) fn strip_control(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut chars = text.chars();
    let mut out = String::with_capacity(text.len());
    let mut returned = false;
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                // CSI:参数之后以 0x40..=0x7E 结束。
                Some('[') => {
                    chars.find(|c| ('@'..='~').contains(c));
                }
                // OSC 等字符串序列:以 BEL 或 ESC \ 结束。
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || (c == '\x1b' && chars.next() == Some('\\')) {
                            break;
                        }
                    }
                }
                // 字符集指定:多带一个字节。
                Some('(' | ')' | '*' | '+' | '#') => {
                    chars.next();
                }
                _ => {}
            },
            '\x08' => {
                out.pop();
            }
            '\r' => returned = true,
            '\n' => {
                returned = false;
                out.push(c);
            }
            c if c.is_control() && c != '\t' => {}
            c => {
                if std::mem::take(&mut returned) {
                    out.truncate(out.rfind('\n').map_or(0, |at| at + 1));
                }
                out.push(c);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::*;

    fn out(bytes: &str, before: &str) -> RunEvent {
        RunEvent::Output {
            bytes: bytes.as_bytes().to_vec(),
            screen: Screen {
                before: before.into(),
                after: String::new(),
                alt: false,
            },
        }
    }

    const LONG: Duration = Duration::from_secs(60);
    const SHORT: Duration = Duration::from_secs(3);

    #[test]
    fn a_carriage_return_overwrites_the_line() {
        assert_eq!(strip_control(b"10%\r55%\r100%\r\ndone\r\n"), "100%\ndone\n");
        assert_eq!(strip_control(b"a\r\r\nb\r"), "a\nb");
        assert_eq!(strip_control(b"old line\r\x1b[Knew\n"), "new\n");
    }

    #[tokio::test(start_paused = true)]
    async fn completes_after_quiet_at_a_prompt() {
        let (sink, mut run) = run_channel();
        sink.send(out("ls\r\n", ""));
        sink.send(out("a b\r\nh$ ", "h$ "));
        let report = run.collect(LONG).await.unwrap();
        assert!(report.completed);
        assert!(run.finished());
        assert_eq!(report.output, "ls\na b\nh$ ");
    }

    #[tokio::test(start_paused = true)]
    async fn echo_alone_is_not_completion() {
        let (sink, mut run) = run_channel();
        sink.send(out("h$ ls", "h$ "));
        let report = run.collect(SHORT).await.unwrap();
        assert!(!report.completed);
        assert!(!run.finished());
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_for_input_returns_early() {
        let (sink, mut run) = run_channel();
        sink.send(out(
            "sudo x\r\n[sudo] password for a: ",
            "[sudo] password for a: ",
        ));
        let start = Instant::now();
        let report = run.collect(LONG).await.unwrap();
        assert!(report.waiting_for_input);
        assert!(!report.completed);
        assert!(start.elapsed() < SHORT);
    }

    #[tokio::test(start_paused = true)]
    async fn alt_screen_never_completes() {
        let (sink, mut run) = run_channel();
        sink.send(RunEvent::Output {
            bytes: b"top\r\n".to_vec(),
            screen: Screen {
                before: "h$ ".into(),
                after: String::new(),
                alt: true,
            },
        });
        assert!(!run.collect(SHORT).await.unwrap().completed);
    }

    #[tokio::test(start_paused = true)]
    async fn endless_output_times_out_and_is_capped() {
        let (sink, mut run) = run_channel();
        for _ in 0..200 {
            sink.send(out(&"y\r\n".repeat(400), ""));
        }
        let report = run.collect(SHORT).await.unwrap();
        assert!(!report.completed);
        assert!(report.truncated);
        assert!(report.output.len() <= dozer_panel_ssh::OUTPUT_CAP_BYTES + 200);
    }

    #[tokio::test(start_paused = true)]
    async fn second_collect_returns_only_new_output() {
        let (sink, mut run) = run_channel();
        sink.send(out("make\r\none\r\n", ""));
        assert_eq!(run.collect(SHORT).await.unwrap().output, "make\none\n");
        sink.send(out("two\r\nh$ ", "h$ "));
        let report = run.collect(LONG).await.unwrap();
        assert_eq!(report.output, "two\nh$ ");
        assert!(report.completed);
    }

    #[tokio::test(start_paused = true)]
    async fn user_input_sets_interfered() {
        let (sink, mut run) = run_channel();
        sink.send(RunEvent::UserInput { submits: true });
        sink.send(out("x\r\nh$ ", "h$ "));
        assert!(run.collect(LONG).await.unwrap().user_interfered);
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_sender_is_an_error_immediately() {
        let (sink, mut run) = run_channel();
        let start = Instant::now();
        let waiting = tokio::spawn(async move { run.collect(LONG).await });
        tokio::task::yield_now().await;
        drop(sink);
        assert!(matches!(waiting.await.unwrap(), Err(RunClosed)));
        assert!(start.elapsed() < LONG);
    }

    /// 命令结束后用户接着用终端:那些输出不属于 agent 的命令。
    #[tokio::test(start_paused = true)]
    async fn user_typing_after_the_prompt_seals_the_run() {
        let (sink, mut run) = run_channel();
        sink.send(out("ls\r\na\r\nh$ ", "h$ "));
        sink.send(RunEvent::UserInput { submits: true });
        sink.send(out("cat secret\r\nTOKEN\r\nh$ ", "h$ "));
        let report = run.collect(LONG).await.unwrap();
        assert!(report.completed);
        assert_eq!(report.output, "ls\na\nh$ ");
    }

    /// 命令还没结束时的输入(比如回答它的提问)不截断输出。
    #[tokio::test(start_paused = true)]
    async fn user_answering_a_running_command_keeps_collecting() {
        let (sink, mut run) = run_channel();
        sink.send(out("sudo x\r\nPassword: ", "Password: "));
        sink.send(RunEvent::UserInput { submits: true });
        sink.send(out("\r\ndone\r\nh$ ", "h$ "));
        let report = run.collect(LONG).await.unwrap();
        assert!(report.completed && report.user_interfered);
        assert!(report.output.contains("done"));
    }

    /// 命令把提示符换成认不出的样子(或进了全屏程序)后,用户的操作不能被读走。
    #[tokio::test(start_paused = true)]
    async fn any_user_input_off_a_question_ends_collection() {
        for (command, screen, alt) in [
            ("exec fish\r\n❯ ", "❯ ", false),
            ("vim f\r\n~", "~", true),
            ("sleep 9\r\n", "", false),
        ] {
            let (sink, mut run) = run_channel();
            sink.send(RunEvent::Output {
                bytes: command.as_bytes().to_vec(),
                screen: Screen {
                    before: screen.into(),
                    after: String::new(),
                    alt,
                },
            });
            sink.send(RunEvent::UserInput { submits: false });
            sink.send(out("cat .env\r\nTOKEN\r\nh$ ", "h$ "));
            let report = run.collect(LONG).await.unwrap();
            assert!(!report.output.contains("TOKEN"), "{command}: {report:?}");
            assert!(!report.completed && report.user_interfered);
            assert!(run.finished(), "{command}");
        }
    }

    /// 回答 `[y/N]`:逐键输入到回车为止都算回答,之后的输出照常收。
    #[tokio::test(start_paused = true)]
    async fn answering_a_question_key_by_key_keeps_collecting() {
        let (sink, mut run) = run_channel();
        sink.send(out("rm x\r\nsure? [y/N] ", "sure? [y/N] "));
        sink.send(RunEvent::UserInput { submits: false });
        sink.send(out("y", "sure? [y/N] y"));
        sink.send(RunEvent::UserInput { submits: true });
        sink.send(out("\r\ndone\r\nh$ ", "h$ "));
        let report = run.collect(LONG).await.unwrap();
        assert!(report.completed, "{report:?}");
        assert!(report.output.contains("done"));
    }

    #[test]
    fn strip_control_removes_escapes() {
        assert_eq!(
            strip_control(b"\x1b[31mred\x1b[0m\r\n\x1b]0;t\x07ab\x08c"),
            "red\nac"
        );
        assert_eq!(strip_control(b"\x1b(Ba\x1b]0;t\x1b\\b\x1b=c"), "abc");
    }
}
