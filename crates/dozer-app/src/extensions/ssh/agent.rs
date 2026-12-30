//! 外部 agent 操作 SSH 主机:参数([`action`])、主机查找([`lookup`])、审批门禁([`gate`])、执行调度
//! ([`dispatch`]:借用用户已建立的连接、存活核对、同主机限流),在已连接的会话上执行命令([`exec`]),以及
//! 上传下载在本机一端的文件([`local`])。
//!
//! 命令全文只出现在审批框的 `detail` 里;命令与凭据一律不进日志、Toast、错误消息。

mod action;
mod dispatch;
mod exec;
mod gate;
mod local;
#[cfg(test)]
mod local_swap_tests;
mod lookup;
mod terminal_guard;
mod terminal_run;
#[cfg(test)]
mod test_support;
mod typing;

pub(crate) use action::run_action;
pub(crate) use dispatch::{
    Job, OPEN_TIMEOUT, TerminalJob, host_limiter, note_config_changed, prepare_job, run_job,
};
pub(crate) use dispatch::{NOT_CONNECTED, check_liveness, collect_terminal, config_changed};
#[cfg(test)]
pub(super) use gate::decide_for;
pub(crate) use gate::{auto_run_notice, decide};
pub(crate) use local::LocalScope;
pub(super) use local::{Destination, PartialFile};
pub(crate) use lookup::request_host_id;
pub(crate) use terminal_guard::{is_shell_prompt, is_waiting_for_input, line_dirty_after};
pub(crate) use terminal_run::{RunEvent, Screen, TerminalRun, run_channel};
pub(crate) use typing::{ActiveRun, TypeCheck, may_type};
