//! agent 往用户终端里敲命令前的整体判定,以及在途命令的登记。

use std::sync::Arc;

use super::terminal_guard::is_shell_prompt;
use super::terminal_run::{RunSink, TerminalRun};

/// 一台主机上最近一条 agent 命令。丢弃即让等待中的调用收到"已关闭"。
pub(crate) struct ActiveRun {
    pub events: RunSink,
    /// 只收这个页签的输出。
    pub tab_id: usize,
    /// 同一时刻只有一个调用在收集;锁被拿着就是"还在等"。
    pub run: Arc<tokio::sync::Mutex<TerminalRun>>,
    /// 敲进的是哪一个终端页签实例。
    pub instance: u64,
    /// 用户接管过(或命令结束后用户已经在用终端):不再为这条命令锁终端。
    pub released: bool,
    /// 用户正在回答命令的提问,还没提交。回显会改掉提问那一行,不能靠屏幕判断。
    pub answering: bool,
    /// 终端最近一次输出,用来区分"回到提示符"和输出中途像提示符的一行。
    pub last_output: std::time::Instant,
}

/// 敲命令那一刻的终端状态。
pub(crate) struct TypeCheck {
    pub alive: bool,
    pub alt: bool,
    pub dirty: bool,
    /// 光标行:(光标前, 光标起)。
    pub screen: (String, String),
    pub awaited: bool,
    /// 回车或命令发出去了,终端还没有任何反应。
    pub pending: bool,
}

/// 任一条件不满足就拒绝,不排队重试。
pub(crate) fn may_type(check: &TypeCheck) -> Result<(), String> {
    let refused = if !check.alive {
        "终端已断开"
    } else if check.awaited {
        "这个终端还有一条 agent 命令在进行,用 ssh_terminal_wait 等它结束"
    } else if check.pending {
        "终端还没有对上一次回车作出回应,稍后再试"
    } else if check.alt {
        "终端正在运行全屏程序(如 vim、top、less),请让用户退出后再试"
    } else if check.dirty {
        "用户的当前行有还没提交的输入,请让用户回车或按 Ctrl-U 清掉后再试"
    } else if !is_shell_prompt(&check.screen.0, &check.screen.1) {
        "光标所在行不像 shell 提示符(可能有命令在运行或在等输入),没有发送"
    } else {
        return Ok(());
    };
    Err(format!("[terminal_busy] {refused}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> TypeCheck {
        TypeCheck {
            alive: true,
            alt: false,
            dirty: false,
            screen: ("h$ ".into(), String::new()),
            awaited: false,
            pending: false,
        }
    }

    type Case = (fn(&mut TypeCheck), &'static str);

    #[test]
    fn may_type_refuses_each_condition() {
        assert_eq!(may_type(&ready()), Ok(()));
        let cases: [Case; 6] = [
            (|c| c.alive = false, "断开"),
            (|c| c.alt = true, "全屏"),
            (|c| c.dirty = true, "Ctrl-U"),
            (|c| c.screen.0 = "Password: ".into(), "提示符"),
            (|c| c.awaited = true, "ssh_terminal_wait"),
            (|c| c.pending = true, "回车"),
        ];
        for (break_it, says) in cases {
            let mut check = ready();
            break_it(&mut check);
            let error = may_type(&check).unwrap_err();
            assert!(error.starts_with("[terminal_busy] "), "{error}");
            assert!(error.contains(says), "{error}");
        }
    }
}
