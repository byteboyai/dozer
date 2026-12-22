//! T13 预览命令在通用能力总线上的适配层。
//!
//! 旧的线上请求(`RunPreviewCommand` / `TakePendingPreviewCommands` /
//! `ReportPreviewCommandOutcome`)保留原形状,因为 Digger 自己就是预览命令的
//! GUI 提供方(它的 `PreviewBridge` 轮询旧请求)。dozerd 内部不再维护第二套
//! 队列/waiter/超时:预览命令只是 `CapabilityBus` 上 `capability =
//! "preview_navigate"` 的一类请求,args 就是 `PreviewCommand` 的 JSON。
use crate::capability_bus::{CapabilityBus, Enqueue, run_capability};
use dozer_core::protocol::{
    CapabilityConcurrency, CapabilityErrorClass, CapabilityRequest, CapabilityResult,
    PREVIEW_COMMAND_TIMEOUT_MS, PreviewCommand, PreviewCommandAction, PreviewCommandOutcome,
};
use std::sync::Arc;

dozer_core::scope!(LOG, module, "server");

/// 预览命令在总线上的能力名(= MCP 工具名)。
pub const PREVIEW_CAPABILITY: &str = "preview_navigate";

/// 预览命令 → 能力请求。`preview_navigate` 的 args 就是 `PreviewCommand`。
pub fn to_request(command: &PreviewCommand) -> CapabilityRequest {
    CapabilityRequest {
        request_id: command.request_id.clone(),
        project_id: command.project_id,
        capability: PREVIEW_CAPABILITY.into(),
        // 序列化不会失败:全是纯数据枚举/结构体。
        args: serde_json::to_value(command).unwrap_or(serde_json::Value::Null),
        deadline_ms: dozer_core::browser_use::now_ms().saturating_add(PREVIEW_COMMAND_TIMEOUT_MS),
        concurrency: CapabilityConcurrency::Parallel,
        mutating: matches!(command.action, PreviewCommandAction::Replace { .. }),
        actor: None,
    }
}

/// 提交一条预览命令并等待终态(GUI 处理或超时)。
pub async fn run(bus: Arc<CapabilityBus>, command: PreviewCommand) -> PreviewCommandOutcome {
    let result = run_capability(bus, to_request(&command)).await;
    outcome_from_result(&command.request_id, result)
}

/// app 取走某项目待处理的预览命令。args 解不出的请求用 `invalid_params`
/// 结束(不留一个永远等不到结果的 waiter)并记一条 warn。
pub fn take(bus: &CapabilityBus, project_id: i64) -> Vec<PreviewCommand> {
    let mut commands = Vec::new();
    for request in bus.take(project_id, None, Some(&[PREVIEW_CAPABILITY])) {
        match serde_json::from_value::<PreviewCommand>(request.args) {
            Ok(command) => commands.push(command),
            Err(error) => {
                dozer_core::log_warn!(
                    LOG,
                    request_id = %request.request_id,
                    %error,
                    "丢弃无法解析为预览命令的能力请求"
                );
                bus.report(
                    CapabilityResult::failed(
                        &request.request_id,
                        CapabilityErrorClass::InvalidParams,
                        format!("预览命令参数无法解析: {error}"),
                    ),
                    None,
                );
            }
        }
    }
    commands
}

/// app 回报某条预览命令的终态。返回是否投递成功(调用方已超时则 false)。
pub fn report(bus: &CapabilityBus, outcome: PreviewCommandOutcome) -> bool {
    let request_id = outcome.request_id().to_owned();
    let value = serde_json::to_value(&outcome).unwrap_or(serde_json::Value::Null);
    bus.report(CapabilityResult::ok(request_id, value), None)
}

/// 入队但不等待终态(best-effort 命令)。
pub fn enqueue_without_waiting(bus: &CapabilityBus, command: PreviewCommand) {
    match bus.enqueue(to_request(&command)) {
        Ok(Enqueue::Wait(_)) => {}
        Ok(Enqueue::Completed(_)) => {
            dozer_core::log_debug!(LOG, request_id = %command.request_id, "重复的预览命令已完成,忽略");
        }
        Err(error) => {
            dozer_core::log_warn!(
                LOG,
                request_id = %command.request_id,
                %error,
                "预览命令入队失败"
            );
        }
    }
}

/// 能力结果 → 旧的 `PreviewCommandOutcome`。失败类别收敛成旧枚举的两种:
/// 重复 id / 内部错误;其余(提供方不在线、项目没开、超时、下发后失联)一律
/// `Timeout`——旧枚举的语义就是"app 不在线 / 处理超时"。
fn outcome_from_result(request_id: &str, result: CapabilityResult) -> PreviewCommandOutcome {
    use CapabilityErrorClass as Class;
    let request_id = request_id.to_owned();
    match result.status {
        dozer_core::protocol::CapabilityStatus::Ok => match result.value {
            Some(value) => match serde_json::from_value::<PreviewCommandOutcome>(value) {
                Ok(outcome) => outcome,
                Err(error) => PreviewCommandOutcome::InternalError {
                    request_id,
                    detail: format!("无法解析预览命令结果: {error}"),
                },
            },
            None => PreviewCommandOutcome::InternalError {
                request_id,
                detail: "预览命令结果缺少内容".into(),
            },
        },
        // run_capability 对"仍在途的同 id"返回运行中结果,即重复的 request_id。
        dozer_core::protocol::CapabilityStatus::Running => PreviewCommandOutcome::InternalError {
            detail: format!("重复的 request_id: {request_id}"),
            request_id,
        },
        dozer_core::protocol::CapabilityStatus::Failed => {
            let (class, message) = match result.error {
                Some(error) => (error.class, error.message),
                None => (Class::Internal, "预览命令失败(无错误详情)".into()),
            };
            match class {
                // 入队被拒(队列满 / 参数非法):与旧行为的内部错误一致。
                Class::InvalidParams | Class::Internal | Class::Denied | Class::ApprovalTimeout => {
                    PreviewCommandOutcome::InternalError {
                        request_id,
                        detail: message,
                    }
                }
                Class::ProviderUnavailable
                | Class::ProjectUnavailable
                | Class::Timeout
                | Class::UnknownAfterDispatch
                | Class::Cancelled => PreviewCommandOutcome::Timeout { request_id },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::protocol::{PreviewCommand, PreviewCommandAction, PreviewCommandTarget};

    fn cmd(id: &str, project: i64) -> PreviewCommand {
        PreviewCommand {
            request_id: id.into(),
            project_id: project,
            target: PreviewCommandTarget::Path {
                path: "/p/a.rs".into(),
            },
            action: PreviewCommandAction::Reveal { line: 1, column: 1 },
            expected_revision: None,
        }
    }

    #[test]
    fn enqueue_take_and_report_round_trip() {
        let bus = CapabilityBus::default();
        let mut rx = match bus.enqueue(to_request(&cmd("r1", 7))).unwrap() {
            Enqueue::Wait(rx) => rx,
            Enqueue::Completed(_) => panic!("first enqueue cannot be completed"),
        };
        let taken = take(&bus, 7);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].request_id, "r1");
        assert!(take(&bus, 7).is_empty(), "取走后队列清空");
        assert!(report(
            &bus,
            PreviewCommandOutcome::Accepted {
                request_id: "r1".into()
            }
        ));
        let received = rx.try_recv().expect("waiter is notified");
        assert_eq!(
            received.value.unwrap(),
            serde_json::to_value(PreviewCommandOutcome::Accepted {
                request_id: "r1".into()
            })
            .unwrap()
        );
    }

    #[test]
    fn queues_are_per_project() {
        let bus = CapabilityBus::default();
        let _a = bus.enqueue(to_request(&cmd("a", 1))).unwrap();
        let _b = bus.enqueue(to_request(&cmd("b", 2))).unwrap();
        assert_eq!(take(&bus, 1).len(), 1);
        assert_eq!(take(&bus, 2).len(), 1);
    }

    #[test]
    fn forget_removes_waiter_and_queued_command() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(to_request(&cmd("r", 3))).unwrap();
        bus.forget("r");
        assert!(take(&bus, 3).is_empty(), "已忘掉的命令不应再被 app 取到");
        assert!(!report(
            &bus,
            PreviewCommandOutcome::Timeout {
                request_id: "r".into()
            }
        ));
    }

    #[test]
    fn report_without_waiter_is_false() {
        let bus = CapabilityBus::default();
        assert!(!report(
            &bus,
            PreviewCommandOutcome::Timeout {
                request_id: "nope".into()
            }
        ));
    }

    #[test]
    fn duplicate_request_id_is_rejected() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(to_request(&cmd("dup", 1))).unwrap();
        assert!(
            bus.enqueue(to_request(&cmd("dup", 1))).is_err(),
            "重复 id 必须拒绝"
        );
    }

    #[test]
    fn to_request_marks_only_replace_as_mutating() {
        let mut command = cmd("nav", 1);
        let request = to_request(&command);
        assert_eq!(request.capability, PREVIEW_CAPABILITY);
        assert_eq!(request.concurrency, CapabilityConcurrency::Parallel);
        assert!(!request.mutating);
        assert_eq!(request.args, serde_json::to_value(&command).unwrap());

        command.action = PreviewCommandAction::Replace {
            start_line: 1,
            start_column: 1,
            end_line: 1,
            end_column: 2,
            text: "x".into(),
        };
        assert!(to_request(&command).mutating);
    }

    #[tokio::test]
    async fn provider_unavailable_maps_to_the_old_timeout_shape() {
        let bus = Arc::new(crate::capability_bus::CapabilityBus::with_startup_grace(
            std::time::Duration::ZERO,
        ));
        let mut request = to_request(&cmd("nav", 1));
        // 让 deadline 立刻过期:没被下发 → Timeout。
        request.deadline_ms = 0;
        let outcome = outcome_from_result(
            "nav",
            crate::capability_bus::run_capability(bus, request).await,
        );
        assert_eq!(
            outcome,
            PreviewCommandOutcome::Timeout {
                request_id: "nav".into()
            }
        );
    }

    #[tokio::test]
    async fn duplicate_in_flight_id_maps_to_internal_error() {
        let bus = Arc::new(CapabilityBus::default());
        let first = cmd("dup", 1);
        let _rx = bus.enqueue(to_request(&first)).unwrap();
        let mut duplicate = to_request(&first);
        duplicate.deadline_ms = 0;
        let result = crate::capability_bus::run_capability(bus, duplicate).await;
        let outcome = outcome_from_result("dup", result);
        match outcome {
            PreviewCommandOutcome::InternalError { detail, .. } => {
                assert!(detail.contains("重复的 request_id"), "{detail}");
            }
            other => panic!("expected InternalError, got {other:?}"),
        }
    }
}
