//! 一次调用具体做什么:从请求参数解析出 [`Action`],并在已连接的会话上执行它。

use dozer_core::protocol::CapabilityRequest;
use dozer_panel_ssh::ExecParams;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::dispatch::JobError;
use super::exec::{clamp_timeout_secs, run_exec};

/// 参数已校验、数值已收进上下限的动作。含命令全文,故不实现 `Debug`。
#[derive(Clone)]
pub(crate) enum Action {
    Exec { command: String, timeout_secs: u32 },
}

/// 请求里的 `host` 参数与要做的动作。`Err` 只说明需要什么,不回显参数内容。
pub(super) fn parse(request: &CapabilityRequest) -> Result<(String, Action), String> {
    match request.capability.as_str() {
        "ssh_exec" => {
            let params: ExecParams = params(
                request,
                "ssh_exec 参数无法解析:需要字符串 host 与 command,可选整数 timeout_secs",
            )?;
            let action = Action::Exec {
                command: params.command,
                timeout_secs: clamp_timeout_secs(params.timeout_secs),
            };
            Ok((params.host, action))
        }
        _ => Err("不支持的 ssh 能力".to_string()),
    }
}

fn params<P: DeserializeOwned>(request: &CapabilityRequest, expected: &str) -> Result<P, String> {
    P::deserialize(&request.args).map_err(|_| expected.to_string())
}

/// 在已连接的会话上执行;返回值就是工具的返回值。
pub(super) async fn run_action<H: russh::client::Handler>(
    handle: &russh::client::Handle<H>,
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
    }
}

fn to_value(outcome: impl Serialize) -> serde_json::Value {
    serde_json::to_value(outcome).expect("工具返回值总能序列化")
}
