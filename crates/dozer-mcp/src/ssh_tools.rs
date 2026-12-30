//! `ssh_*` 的工具路由(spec `2026-12-22-ssh-agent-tools-design.md` §5)。
//!
//! 名字、描述、参数 schema 来自 `dozer-panel-ssh` 的声明。这些工具都走通用
//! 能力总线问 GUI(helper / daemon profile 下不提供)。与 `git_log_selection`
//! 不同,这里的路由用 `ToolRoute::new_dyn` 拿 `RequestContext.ct`:rmcp 只通过
//! 它通知"调用被取消",必须把它传到守护进程,否则 agent 一按 Esc,确认框还开着、
//! 批准后命令照跑(审批设计 §5.4)。

use crate::capability_routes::tool;
use crate::server::DozerMcpServer;
use dozer_capability::CapabilityToolSpec;
use dozer_core::protocol::{
    CapabilityConcurrency, CapabilityErrorClass, CapabilityRequest, CapabilityStatus,
};
use rmcp::ErrorData as McpError;
use rmcp::handler::server::router::tool::ToolRoute;
use rmcp::model::{CallToolResult, JsonObject};
use serde::de::DeserializeOwned;
use std::future::Future;

dozer_core::scope!(LOG, module, "ssh_tools");

/// 错误类别在给 agent 的消息里的前缀名(与线上 snake_case 一致)。
pub(crate) fn class_prefix(class: CapabilityErrorClass) -> &'static str {
    match class {
        CapabilityErrorClass::ProviderUnavailable => "provider_unavailable",
        CapabilityErrorClass::ProjectUnavailable => "project_unavailable",
        CapabilityErrorClass::Timeout => "timeout",
        CapabilityErrorClass::UnknownAfterDispatch => "unknown_after_dispatch",
        CapabilityErrorClass::Cancelled => "cancelled",
        CapabilityErrorClass::InvalidParams => "invalid_params",
        CapabilityErrorClass::Internal => "internal",
        CapabilityErrorClass::Denied => "denied",
        CapabilityErrorClass::ApprovalTimeout => "approval_timeout",
    }
}

/// `[<class>] <message>`:让 agent 能区分被拒绝、审批超时、GUI 不在等类别。
pub(crate) fn failure_message(class: CapabilityErrorClass, message: &str) -> String {
    format!("[{}] {message}", class_prefix(class))
}

/// [`race_cancel`] 的结果。
pub(crate) enum Raced<T> {
    Done(T),
    Cancelled,
}

/// 把请求与"调用被取消"信号竞速;取消时先跑 `cancel`(发给守护进程)再返回。先查
/// 取消:已经取消的调用一次都不轮询 `run`,请求不会发出。
/// 拆成纯函数是为了能用注入的取消信号单测,不需要假 `Client`。
pub(crate) async fn race_cancel<T, CF>(
    run: impl Future<Output = T>,
    cancelled: impl Future<Output = ()>,
    cancel: impl FnOnce() -> CF,
) -> Raced<T>
where
    CF: Future<Output = ()>,
{
    tokio::select! {
        biased;
        () = cancelled => {
            cancel().await;
            Raced::Cancelled
        }
        result = run => Raced::Done(result),
    }
}

/// 经能力总线执行一条 `ssh_*` 请求。`cancelled` 在 rmcp 取消本次调用时完成。
pub(crate) async fn run_ssh_capability(
    server: &DozerMcpServer,
    spec: &CapabilityToolSpec,
    args: serde_json::Value,
    mutating: bool,
    cancelled: impl Future<Output = ()>,
) -> Result<CallToolResult, McpError> {
    let (project_id, actor) = server
        .resolve_project_and_actor()
        .await
        .map_err(|error| McpError::internal_error(error.to_string(), None))?;
    let request_id = format!("ssh-{}", uuid::Uuid::new_v4());
    let request = CapabilityRequest {
        request_id: request_id.clone(),
        project_id,
        capability: spec.decl.name.into(),
        args,
        deadline_ms: dozer_core::browser_use::now_ms() + dozer_panel_ssh::SSH_BUS_TIMEOUT_MS,
        concurrency: CapabilityConcurrency::Parallel,
        mutating,
        actor: Some(actor),
        session_id: server.asking_session(),
    };
    let client = server.client();
    let raced = race_cancel(client.run_capability(request), cancelled, || async {
        if let Err(error) = client.cancel_capability(project_id, &request_id).await {
            dozer_core::plain_warn!(
                dozer_core::log::Component::Mcp,
                LOG,
                "取消 ssh 能力请求失败: {error}"
            );
        }
    })
    .await;
    let result = match raced {
        Raced::Cancelled => {
            return Err(McpError::internal_error(
                failure_message(CapabilityErrorClass::Cancelled, "调用已取消"),
                None,
            ));
        }
        Raced::Done(result) => {
            result.map_err(|error| McpError::internal_error(error.to_string(), None))?
        }
    };
    match result.status {
        CapabilityStatus::Ok => {
            let value = result
                .value
                .ok_or_else(|| McpError::internal_error("能力请求没有返回内容", None))?;
            Ok(CallToolResult::structured(value))
        }
        _ => {
            let (class, message) = result.error.map_or_else(
                || (CapabilityErrorClass::Internal, "能力请求失败".to_string()),
                |error| (error.class, error.message),
            );
            Err(McpError::internal_error(
                failure_message(class, &message),
                None,
            ))
        }
    }
}

/// 一个无参数、只读的 `ssh_*` 路由。
fn route_no_args(spec: &'static CapabilityToolSpec) -> ToolRoute<DozerMcpServer> {
    ToolRoute::new_dyn(tool(spec), move |ctx| {
        Box::pin(async move {
            let ct = ctx.request_context.ct.clone();
            run_ssh_capability(
                ctx.service,
                spec,
                serde_json::json!({}),
                false,
                async move { ct.cancelled().await },
            )
            .await
            .map(Into::into)
        })
    })
}

/// 一个带参数的 `ssh_*` 路由:先按 `P` 校验再原样转给 GUI。
fn route_with_args<P: DeserializeOwned + 'static>(
    spec: &'static CapabilityToolSpec,
    mutating: bool,
) -> ToolRoute<DozerMcpServer> {
    ToolRoute::new_dyn(tool(spec), move |ctx| {
        Box::pin(async move {
            let args = checked_args::<P>(ctx.arguments)?;
            let ct = ctx.request_context.ct.clone();
            run_ssh_capability(ctx.service, spec, args, mutating, async move {
                ct.cancelled().await
            })
            .await
            .map(Into::into)
        })
    })
}

/// 参数不合 `P` 就在这里失败,不惊动 GUI 与用户。
fn checked_args<P: DeserializeOwned>(
    arguments: Option<JsonObject>,
) -> Result<serde_json::Value, McpError> {
    let args = serde_json::Value::Object(arguments.unwrap_or_default());
    P::deserialize(&args).map_err(|error| {
        McpError::invalid_params(
            failure_message(
                CapabilityErrorClass::InvalidParams,
                &format!("参数无法解析: {error}"),
            ),
            None,
        )
    })?;
    Ok(args)
}

/// 全部 `ssh_*` 路由。
pub fn routes() -> Vec<ToolRoute<DozerMcpServer>> {
    vec![
        route_no_args(&dozer_panel_ssh::LIST_HOSTS),
        route_with_args::<dozer_panel_ssh::ExecParams>(&dozer_panel_ssh::EXEC, true),
        route_with_args::<dozer_panel_ssh::TerminalWaitParams>(
            &dozer_panel_ssh::TERMINAL_WAIT,
            false,
        ),
        route_with_args::<dozer_panel_ssh::SftpListParams>(&dozer_panel_ssh::SFTP_LIST, false),
        route_with_args::<dozer_panel_ssh::SftpRevealParams>(&dozer_panel_ssh::SFTP_REVEAL, false),
        route_with_args::<dozer_panel_ssh::SftpReadParams>(&dozer_panel_ssh::SFTP_READ, false),
        route_with_args::<dozer_panel_ssh::SftpWriteParams>(&dozer_panel_ssh::SFTP_WRITE, true),
        route_with_args::<dozer_panel_ssh::SftpRemoveParams>(&dozer_panel_ssh::SFTP_REMOVE, true),
        route_with_args::<dozer_panel_ssh::SftpTransferParams>(&dozer_panel_ssh::SFTP_UPLOAD, true),
        route_with_args::<dozer_panel_ssh::SftpTransferParams>(
            &dozer_panel_ssh::SFTP_DOWNLOAD,
            true,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::protocol::CapabilityErrorClass as C;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn run_ssh_capability_prefixes_failures_with_the_class() {
        let all = [
            (C::ProviderUnavailable, "provider_unavailable"),
            (C::ProjectUnavailable, "project_unavailable"),
            (C::Timeout, "timeout"),
            (C::UnknownAfterDispatch, "unknown_after_dispatch"),
            (C::Cancelled, "cancelled"),
            (C::InvalidParams, "invalid_params"),
            (C::Internal, "internal"),
            (C::Denied, "denied"),
            (C::ApprovalTimeout, "approval_timeout"),
        ];
        for (class, name) in all {
            assert_eq!(class_prefix(class), name);
            assert_eq!(
                failure_message(class, "用户拒绝了这次操作"),
                format!("[{name}] 用户拒绝了这次操作")
            );
        }
    }

    #[test]
    fn exec_args_are_checked_before_reaching_the_gui() {
        let object = |value: serde_json::Value| match value {
            serde_json::Value::Object(map) => Some(map),
            _ => None,
        };
        let good = serde_json::json!({"host": "web", "command": "ls", "timeout_secs": 5});
        assert_eq!(
            checked_args::<dozer_panel_ssh::ExecParams>(object(good.clone())).unwrap(),
            good
        );
        for bad in [None, object(serde_json::json!({"host": "web"}))] {
            let error = checked_args::<dozer_panel_ssh::ExecParams>(bad).unwrap_err();
            assert!(error.message.starts_with("[invalid_params] "), "{error:?}");
        }
    }

    #[tokio::test]
    async fn run_ssh_capability_cancels_the_daemon_request_when_the_call_is_cancelled() {
        let sent = AtomicUsize::new(0);
        let raced = race_cancel(
            std::future::pending::<u8>(),
            std::future::ready(()),
            || async {
                sent.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await;
        assert!(matches!(raced, Raced::Cancelled));
        assert_eq!(sent.load(Ordering::SeqCst), 1);

        let done = race_cancel(
            std::future::ready(7u8),
            std::future::pending::<()>(),
            || async {
                sent.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await;
        assert!(matches!(done, Raced::Done(7)));
        assert_eq!(
            sent.load(Ordering::SeqCst),
            1,
            "finished call sends no cancel"
        );
    }

    #[tokio::test]
    async fn an_already_cancelled_call_is_never_sent() {
        // 不固定顺序时 select! 随机挑先查哪个分支,所以多跑几次。
        for _ in 0..64 {
            let raced = race_cancel(
                async { panic!("a cancelled call must not be sent") },
                std::future::ready(()),
                || async {},
            )
            .await;
            assert!(matches!(raced, Raced::<()>::Cancelled));
        }
    }
}
