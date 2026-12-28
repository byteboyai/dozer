//! 外部 agent 操作 SSH 主机:参数([`action`])、主机查找([`lookup`])、审批门禁([`gate`])、执行调度
//! ([`dispatch`]:存活核对、同主机限流、连接超时),在已连接的会话上执行命令([`exec`]),以及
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

#[cfg(test)]
pub(super) use action::Action;
pub(crate) use dispatch::{
    CONNECT_TIMEOUT, Job, connect_and_run, host_limiter, note_config_changed, prepare_job, run_job,
};
#[cfg(test)]
pub(super) use dispatch::{JobError, job_result};
#[cfg(test)]
pub(super) use gate::decide_for;
pub(crate) use gate::{auto_run_notice, decide};
pub(crate) use local::LocalScope;
pub(super) use local::{Destination, PartialFile};
pub(crate) use lookup::request_host_id;
