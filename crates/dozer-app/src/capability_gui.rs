//! GUI side of the generic capability bus (spec 2026-12-11 §5, P3/P4).
//!
//! The daemon routes requests here; this module owns the handler table and the
//! dispatch of polled requests. `plan` is the pure routing decision (testable
//! without an `App`); [`App::capability_requests_fetched`] executes it.
//!
//! `HANDLED` and `ANSWERED_BY_BUS` together must cover exactly the
//! `ExecLocation::Gui` declarations in `dozer_mcp::registry::DECLS` — a new Gui
//! capability that is neither handled nor explicitly answered by the bus fails
//! the consistency test instead of silently timing out at runtime.
//!
//! Browser actions are handed back to the existing `BrowserV2RequestsFetched`
//! path: the CEF/native layer lives on `Runner`, not on `App`, and that path
//! already owns `browser_native.run_v2` and the navigation mirroring.

use crate::app::{App, MaximizedPane, Message, PanelKind, WorkspaceSlot, loaded_workspace_mut};
use crate::approval::{
    APPROVAL_TIMEOUT, ApprovalAsk, ApprovalChoice, ApprovalOutcome, Decision, Enqueued, GATES,
    Gate, GateContext, Next, Resolved, newly_auto, next_step,
};
use crate::extensions::ssh::{self, AuthMethod, SshHost};
use crate::extensions::toast::Level;
use crate::workspace::ShellIo;
use dozer_client::Client;
use dozer_core::browser_use::v2::BrowserRequestV2;
use dozer_core::protocol::{
    CapabilityErrorClass, CapabilityRequest, CapabilityResult, CapabilityStatus, PreviewCommand,
    PreviewCommandOutcome,
};
use serde_json::json;
use std::time::Instant;

dozer_core::scope!(LOG, module, "preview");
dozer_core::scope!(pub(crate) APPROVAL_LOG, module, "approval");

/// GUI capabilities this build executes.
pub const HANDLED: &[&str] = &[
    "preview_navigate",
    "git_log_selection",
    "ssh_list_hosts",
    "ssh_exec",
    "ssh_terminal_wait",
    "ssh_sftp_list",
    "ssh_sftp_reveal",
    "ssh_sftp_read",
    "ssh_sftp_write",
    "ssh_sftp_remove",
    "ssh_sftp_upload",
    "ssh_sftp_download",
    // Every browser action, including the two without an MCP tool
    // (`browser_stop` / `browser_clear_scope_storage`) that only ride the
    // legacy wire. `handled_covers_every_browser_action` keeps this in sync
    // with `BROWSER_CAPABILITY_NAMES`.
    "browser_targets",
    "browser_tab_new",
    "browser_tab_activate",
    "browser_tab_close",
    "browser_back",
    "browser_forward",
    "browser_reload",
    "browser_stop",
    "browser_observe",
    "browser_frames",
    "browser_click",
    "browser_hover",
    "browser_drag",
    "browser_fill",
    "browser_type",
    "browser_press_key",
    "browser_check",
    "browser_select",
    "browser_scroll",
    "browser_wait",
    "browser_screenshot",
    "browser_dialogs",
    "browser_dialog",
    "browser_upload",
    "browser_downloads",
    "browser_cancel_download",
    "browser_diagnostics",
    "browser_navigate",
    "browser_clear_scope_storage",
];

/// Declared as `Gui` (L3, same group and `tools/list` as the rest) but answered
/// by the daemon bus itself: they are query/cancel over in-flight requests, not
/// GUI work.
pub const ANSWERED_BY_BUS: &[&str] = &["browser_operation", "browser_cancel"];

/// What the GUI should do with one polled request.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Plan {
    /// Execute a preview command on the project's workspace.
    Preview(PreviewCommand),
    /// Answer which commit the Git Log panel has selected for this project.
    GitLogSelection,
    /// An `ssh_*` capability, served from the project's loaded SSH hosts.
    Ssh,
    /// Hand a browser request to the native browser layer (needs `Runner`).
    /// Boxed: the request is the largest thing this short-lived enum carries.
    Browser(Box<BrowserRequestV2>),
    /// Report this value as a successful result (the project is known but not
    /// loaded, e.g. a `Stub` tab).
    ReportOk(serde_json::Value),
    /// Report a typed failure.
    Fail(CapabilityErrorClass, String),
}

/// Pure routing: capability name + project load state → what to do.
///
/// Unknown capabilities are reported, never silently dropped: a caller waiting
/// on them must learn that this build cannot serve them.
pub(crate) fn plan(request: &CapabilityRequest, project_loaded: bool) -> Plan {
    if ANSWERED_BY_BUS.contains(&request.capability.as_str()) {
        // The daemon answers these before any GUI sees them; reaching here
        // means a misrouted request — say so instead of executing anything.
        return Plan::Fail(
            CapabilityErrorClass::Internal,
            format!(
                "capability {} is answered by the daemon bus, not by the GUI",
                request.capability
            ),
        );
    }
    if !HANDLED.contains(&request.capability.as_str()) {
        return Plan::Fail(
            CapabilityErrorClass::Internal,
            format!("unsupported capability: {}", request.capability),
        );
    }
    match request.capability.as_str() {
        "preview_navigate" => {
            let command = match serde_json::from_value::<PreviewCommand>(request.args.clone()) {
                Ok(command) => command,
                Err(error) => {
                    return Plan::Fail(
                        CapabilityErrorClass::InvalidParams,
                        format!("预览命令参数无法解析: {error}"),
                    );
                }
            };
            if project_loaded {
                Plan::Preview(command)
            } else {
                Plan::ReportOk(json!(PreviewCommandOutcome::NotFound {
                    request_id: command.request_id,
                    detail: "项目尚未载入".into(),
                }))
            }
        }
        "git_log_selection" => {
            if project_loaded {
                Plan::GitLogSelection
            } else {
                Plan::ReportOk(json!(dozer_git_log::Selection {
                    selected: None,
                    selected_file: None,
                    reason: Some("项目尚未载入".into()),
                }))
            }
        }
        "ssh_list_hosts" | "ssh_exec" | "ssh_terminal_wait" | "ssh_sftp_list"
        | "ssh_sftp_reveal" | "ssh_sftp_read" | "ssh_sftp_write" | "ssh_sftp_remove"
        | "ssh_sftp_upload" | "ssh_sftp_download" => {
            if project_loaded {
                Plan::Ssh
            } else {
                Plan::Fail(
                    CapabilityErrorClass::ProjectUnavailable,
                    "项目尚未载入".into(),
                )
            }
        }
        // Browser state is independent of the project's `Workspace`: a
        // `Stub` tab still has its engine/browser panel state, so no
        // `project_loaded` gate here.
        _ => match dozer_core::browser_capability::request_from_args(&request.args) {
            Ok(browser) => Plan::Browser(Box::new(browser)),
            Err(error) => Plan::Fail(
                CapabilityErrorClass::InvalidParams,
                format!("浏览器请求参数无法解析: {error}"),
            ),
        },
    }
}

/// Whether the Git Log panel is on screen: shown on a side that is neither
/// collapsed nor covered by the other side being maximized, and the user is not
/// on the Home page. `App::git_log_panel_active` is not enough here — it stays
/// true for a collapsed side, and reporting that selection would tell the agent
/// the user is looking at a commit they cannot see.
fn git_log_on_screen(
    on_home: bool,
    left: (PanelKind, bool),
    right: (PanelKind, bool),
    maximized: Option<MaximizedPane>,
) -> bool {
    let shows = |(view, collapsed): (PanelKind, bool)| view == PanelKind::GitLog && !collapsed;
    let visible = match maximized {
        Some(MaximizedPane::Left) => shows(left),
        Some(MaximizedPane::Right) => shows(right),
        None => shows(left) || shows(right),
    };
    !on_home && visible
}

/// The capability result a GUI reports for a finished browser request.
///
/// One helper for the synchronous path and the asynchronous CEF path, so an
/// async action (screenshot, download) can never be reported on the old wire.
pub(crate) fn browser_result_report(
    result: &dozer_core::browser_use::v2::BrowserResultV2,
) -> CapabilityResult {
    CapabilityResult::ok(
        String::from(result.request_id.clone()),
        serde_json::to_value(result).unwrap_or(serde_json::Value::Null),
    )
}

/// The `ssh_list_hosts` result: what an agent may know about the configured
/// hosts. Deliberately a whitelist of fields — never the key path, a password
/// or anything from the keychain.
pub(crate) fn list_hosts_value<H: ssh::live::Closable>(
    hosts: &[SshHost],
    live: &ssh::live::LiveConns<H>,
) -> serde_json::Value {
    let hosts: Vec<_> = hosts
        .iter()
        .map(|host| {
            let fingerprint = ssh::trust::host_fingerprint(host);
            json!({
                "id": host.id,
                "name": host.name,
                "host": host.host,
                "port": host.port,
                "username": host.username,
                "auth": match host.auth {
                    AuthMethod::Password => "password",
                    AuthMethod::PrivateKey { .. } => "private_key",
                },
                "agent_auto_approve": host.agent_auto_approve,
                "connected": live.connection(&host.id, &fingerprint).is_some(),
                "has_terminal": live.terminal_instance(&host.id, &fingerprint).is_some(),
            })
        })
        .collect();
    json!({ "hosts": hosts })
}

/// The approval gate's decision, `None` when the capability is ungated.
pub(crate) fn gate_decision(ctx: &GateContext<'_>) -> Option<Decision> {
    gate_decision_in(GATES, ctx)
}

/// [`gate_decision`] over an explicit gate table (tests pass their own).
fn gate_decision_in(gates: &[Gate], ctx: &GateContext<'_>) -> Option<Decision> {
    let gate = gates
        .iter()
        .find(|gate| gate.capability == ctx.request.capability)?;
    Some((gate.decide)(ctx))
}

/// The panel owning a gated capability, for the audit log. Only `ssh_*` is
/// gated today.
fn gated_panel(capability: &str) -> Option<&'static str> {
    dozer_panel_ssh::SPECS
        .iter()
        .find(|spec| spec.decl.name == capability)
        .map(|spec| spec.decl.panel)
}

/// What the gate says to do with a polled request.
pub(crate) enum GateAction {
    /// Ungated (no gate registered for the capability): run it now.
    Run,
    /// The gate auto-approved it: run it now, and tell the user it happened.
    RunAuto,
    /// Fail it without running.
    Report(CapabilityErrorClass, String),
    /// Hold it in the approval queue; it must not run until approved.
    Queue(Box<ApprovalAsk>),
}

pub(crate) fn gate_action(decision: Option<Decision>) -> GateAction {
    match decision {
        None => GateAction::Run,
        Some(Decision::Auto) => GateAction::RunAuto,
        Some(Decision::Fail(class, message)) => GateAction::Report(class, message),
        Some(Decision::Ask(ask)) => GateAction::Queue(ask),
    }
}

/// Message for a request refused because its project already has
/// `MAX_PENDING_PER_PROJECT` approvals waiting.
const TOO_MANY_PENDING: &str = "待审批的请求过多,请先处理确认框";

/// What to report right away for an `enqueue` result: only `TooMany` fails the
/// request (a duplicate is answered by the original entry).
pub(crate) fn enqueue_failure(request_id: &str, enqueued: Enqueued) -> Option<CapabilityResult> {
    match enqueued {
        Enqueued::TooMany => Some(CapabilityResult::failed(
            request_id,
            CapabilityErrorClass::InvalidParams,
            TOO_MANY_PENDING,
        )),
        Enqueued::Queued(_) | Enqueued::Duplicate => None,
    }
}

/// One thing to do after an approval resolved, in order.
pub(crate) enum ResolutionStep {
    /// Run a message through the normal update path (the "remember" offer).
    Dispatch(Message),
    /// Run the request on what the user was shown (`ApprovalAsk::bound`).
    Execute {
        request: CapabilityRequest,
        bound: Option<String>,
    },
    Report(CapabilityResult),
}

/// Whether `request_id` belongs to the debug-only demo approvals
/// (`DOZER_APPROVAL_DEMO=1`, see `App::advance_approvals`). Always false
/// in release builds, so a real daemon request can never be mistaken for a
/// demo one there; in debug builds a daemon request that happens to start
/// with `demo-` is treated as a demo (nothing runs, nothing is reported).
pub(crate) fn is_demo_request(request_id: &str) -> bool {
    cfg!(debug_assertions) && request_id.starts_with("demo-")
}

/// The ordered steps for a resolved approval: the remember offer (only when
/// the user chose approve-and-remember) goes before the request executes.
pub(crate) fn resolution_steps(resolved: Resolved) -> Vec<ResolutionStep> {
    let Resolved { pending, outcome } = resolved;
    if is_demo_request(&pending.request.request_id) {
        // No real request stands behind a demo: keep the "remember" dispatch
        // (so that button can be exercised) but never execute or report.
        return match (outcome, pending.ask.remember) {
            (ApprovalOutcome::Approved { remember: true }, Some(offer)) => {
                vec![ResolutionStep::Dispatch(offer.on_remember)]
            }
            _ => Vec::new(),
        };
    }
    match next_step(&pending.request.request_id, &outcome) {
        Next::Execute => {
            let mut steps = Vec::new();
            if matches!(outcome, ApprovalOutcome::Approved { remember: true })
                && let Some(offer) = pending.ask.remember
            {
                steps.push(ResolutionStep::Dispatch(offer.on_remember));
            }
            steps.push(ResolutionStep::Execute {
                request: pending.request,
                bound: pending.ask.bound,
            });
            steps
        }
        Next::Report(result) => vec![ResolutionStep::Report(result)],
        Next::Drop => Vec::new(),
    }
}

/// Whether the daemon's answer to `query_capability` says the request is over
/// (finished, failed, or unknown) so a waiting approval is moot. A failed
/// query says nothing about the request and keeps the entry.
pub(crate) fn request_is_gone<E>(answer: &Result<CapabilityResult, E>) -> bool {
    matches!(answer, Ok(result) if result.status != CapabilityStatus::Running)
}

/// What to re-send when reporting `result` failed: a still-running older
/// dozerd cannot deserialize the newer `denied` / `approval_timeout` error
/// classes, so the report errors and the waiting agent would sit until the bus
/// deadline. The same message under `cancelled` (which every daemon knows)
/// gets the answer through. `None` for every other result.
pub(crate) fn fallback_for_unreported(result: &CapabilityResult) -> Option<CapabilityResult> {
    let error = result.error.as_ref()?;
    if !matches!(
        error.class,
        CapabilityErrorClass::Denied | CapabilityErrorClass::ApprovalTimeout
    ) {
        return None;
    }
    Some(CapabilityResult::failed(
        &result.request_id,
        CapabilityErrorClass::Cancelled,
        &error.message,
    ))
}

/// Send `result` through `report`; if that errors and a fallback applies,
/// send the fallback once (never a third attempt).
async fn report_with_fallback<E, F, Fut>(result: CapabilityResult, mut report: F)
where
    E: std::fmt::Display,
    F: FnMut(CapabilityResult) -> Fut,
    Fut: std::future::Future<Output = Result<(), E>>,
{
    let fallback = fallback_for_unreported(&result);
    let Err(error) = report(result).await else {
        return;
    };
    dozer_core::log_warn!(LOG, %error, "回报能力结果失败");
    let Some(fallback) = fallback else {
        return;
    };
    // Only the capability-independent facts are logged: no message text.
    dozer_core::log_warn!(
        APPROVAL_LOG,
        request_id = fallback.request_id.as_str(),
        "守护进程不认识审批结果类别,改以 cancelled 重报一次"
    );
    if let Err(error) = report(fallback).await {
        dozer_core::log_warn!(LOG, %error, "回报能力结果失败(重报)");
    }
}

/// Report one terminal result to dozerd.
fn report_capability(io: &ShellIo, result: CapabilityResult) {
    io.handle.spawn(send_report(io.client.clone(), result));
}

async fn send_report(client: Client, result: CapabilityResult) {
    report_with_fallback(result, |result| {
        let client = client.clone();
        async move {
            client
                .report_capability_result(result, Some(crate::workspace::gui_instance_id()))
                .await
        }
    })
    .await;
}

/// 在后台收集终端里那条命令的输出,结束后回报。
fn spawn_terminal_collect(
    io: &ShellIo,
    project_id: i64,
    call: ssh::agent::TerminalJob,
    run: tokio::sync::OwnedMutexGuard<ssh::agent::TerminalRun>,
) {
    let client = io.client.clone();
    io.handle.spawn(async move {
        let result =
            ssh::agent::collect_terminal(&call.request_id, call.closed, run, call.timeout, || {
                client.query_capability(project_id, &call.request_id)
            })
            .await;
        if let Some(result) = result {
            send_report(client.clone(), result).await;
        }
    });
}

/// 一条等着敲进终端的命令:先问守护进程调用方还在不在,回到界面线程再敲。
#[derive(Debug, Clone)]
pub(crate) struct PendingType {
    pub project_id: i64,
    pub request: CapabilityRequest,
    pub bound: Option<String>,
    /// 放行那一刻的配置与信任版本。
    pub epoch: u64,
}

/// 用户点批准时 agent 可能刚取消(确认框最多 2 秒后才撤掉),所以敲之前再查一次。
fn spawn_type_confirmation(io: &ShellIo, pending: PendingType) {
    let client = io.client.clone();
    let proxy = io.proxy.clone();
    io.handle.spawn(async move {
        let request_id = pending.request.request_id.clone();
        let answer = client
            .query_capability(pending.project_id, &request_id)
            .await;
        match ssh::agent::check_liveness(&request_id, answer) {
            std::ops::ControlFlow::Continue(()) => {
                let _ = proxy.send_event(Message::SshTypeConfirmed(Box::new(pending)));
            }
            std::ops::ControlFlow::Break(Some(result)) => send_report(client, result).await,
            std::ops::ControlFlow::Break(None) => dozer_core::log_info!(
                APPROVAL_LOG,
                panel = "ssh",
                request_id = request_id.as_str(),
                "请求已不在等待,命令没有发进终端"
            ),
        }
    });
}

/// Run a cleared `ssh_*` call in the background; the task reports its own result,
/// or nothing when the caller stopped waiting before the work started.
fn spawn_ssh_job(io: &ShellIo, project_id: i64, job: ssh::agent::Job) {
    let client = io.client.clone();
    let proxy = io.proxy.clone();
    io.handle.spawn(async move {
        let request_id = job.request_id().to_string();
        let capability = job.capability().to_string();
        let host_id = job.host_id().to_string();
        let result = ssh::agent::run_job(
            job,
            ssh::agent::host_limiter(),
            || client.query_capability(project_id, &request_id),
            |handle, action| async move { ssh::agent::run_action(&handle, action).await },
        )
        .await;
        match result {
            Some(result) => {
                // 目录在远端读通了,才让界面换过去。
                if capability == "ssh_sftp_reveal"
                    && let Some(path) = result
                        .value
                        .as_ref()
                        .and_then(|v| v.get("path"))
                        .and_then(|p| p.as_str())
                {
                    let _ = proxy.send_event(Message::Ssh(ssh::Message::SftpEvent(
                        project_id,
                        ssh::sftp::Message::Reveal(host_id.clone(), path.to_string()),
                    )));
                }
                send_report(client, result).await
            }
            None => dozer_core::log_info!(
                APPROVAL_LOG,
                capability,
                panel = "ssh",
                host_id = host_id.as_str(),
                "请求已不在等待,放弃执行"
            ),
        }
    });
}

impl App {
    /// Execute the capability requests polled for one open project and report
    /// each terminal result to dozerd. Gated capabilities are queued for the
    /// user instead and run (or fail) when the approval resolves.
    pub(crate) fn capability_requests_fetched(
        &mut self,
        project_id: i64,
        requests: Vec<CapabilityRequest>,
    ) {
        let io = self.shell_io();
        let mut browser_requests = Vec::new();
        for request in requests {
            self.refresh_ssh_authorization(project_id, &request);
            let decision = {
                let workspace = match self.projects.get(&project_id) {
                    Some(WorkspaceSlot::Loaded(ws)) => Some(&**ws),
                    _ => None,
                };
                gate_decision(&GateContext {
                    request: &request,
                    workspace,
                    locale: self.locale.active_locale(),
                    bound: None,
                })
            };
            match gate_action(decision) {
                GateAction::Run => {}
                GateAction::RunAuto => self.note_auto_run(project_id, &request, None),
                GateAction::Report(class, message) => {
                    dozer_core::log_info!(
                        APPROVAL_LOG,
                        capability = request.capability.as_str(),
                        panel = gated_panel(&request.capability),
                        host_id = self.ssh_host_id(project_id, &request),
                        class = ?class,
                        "门禁拒绝了能力请求"
                    );
                    report_capability(
                        &io,
                        CapabilityResult::failed(&request.request_id, class, message),
                    );
                    continue;
                }
                GateAction::Queue(ask) => {
                    let capability = request.capability.clone();
                    let panel = ask.panel;
                    let request_id = request.request_id.clone();
                    let enqueued =
                        self.approvals
                            .enqueue(Instant::now(), project_id, request, *ask);
                    let queued = matches!(enqueued, Enqueued::Queued(_));
                    if let Some(result) = enqueue_failure(&request_id, enqueued) {
                        report_capability(&io, result);
                    }
                    dozer_core::log_info!(
                        APPROVAL_LOG,
                        capability,
                        panel,
                        queued,
                        "能力请求等待审批"
                    );
                    continue;
                }
            }
            if let Some(result) =
                self.run_capability_request(&io, project_id, request, None, &mut browser_requests)
            {
                report_capability(&io, result);
            }
        }
        send_browser_requests(&io, project_id, browser_requests);
    }

    /// The project's configured SSH hosts; empty when it is not loaded.
    fn ssh_hosts(&self, project_id: i64) -> &[SshHost] {
        match self.projects.get(&project_id) {
            Some(WorkspaceSlot::Loaded(ws)) => ws.ssh.hosts(),
            _ => &[],
        }
    }

    /// The host a gated request resolves to, for the audit log. `None` when it
    /// does not resolve: the raw argument is agent text and is not logged.
    fn ssh_host_id(&self, project_id: i64, request: &CapabilityRequest) -> Option<String> {
        ssh::agent::request_host_id(request, self.ssh_hosts(project_id))
    }

    /// Leave a trace of a call that ran without asking: a log line, and a toast
    /// merged per host. Neither contains the
    /// command, a path or file content.
    fn note_auto_run(&mut self, project_id: i64, request: &CapabilityRequest, bound: Option<&str>) {
        let notice = ssh::agent::auto_run_notice(
            request,
            self.ssh_hosts(project_id),
            self.locale.active_locale(),
            bound,
        );
        dozer_core::log_info!(
            APPROVAL_LOG,
            capability = request.capability.as_str(),
            panel = gated_panel(&request.capability),
            host_id = notice.as_ref().map(|notice| notice.host_id.as_str()),
            "能力请求已自动放行"
        );
        if let Some(notice) = notice {
            self.push_toast_keyed(APPROVAL_LOG, Level::Info, notice.text, &notice.key);
        }
    }

    /// Run one (already cleared) request. `None` when there is nothing to
    /// report yet: a browser request goes into `browser` and is reported by
    /// the native layer, an SSH call reports from its own task. `bound` is
    /// the approved `ApprovalAsk::bound`, `None` when nothing was asked.
    pub(crate) fn run_capability_request(
        &mut self,
        io: &ShellIo,
        project_id: i64,
        request: CapabilityRequest,
        bound: Option<&str>,
        browser: &mut Vec<(BrowserRequestV2, Option<String>)>,
    ) -> Option<CapabilityResult> {
        let loaded = matches!(
            self.projects.get(&project_id),
            Some(WorkspaceSlot::Loaded(_))
        );
        let asking = request.session_id.clone();
        let result = match plan(&request, loaded) {
            Plan::Preview(command) => {
                let outcome = loaded_workspace_mut(&mut self.projects, project_id)
                    .map(|ws| ws.apply_preview_command(&command, io));
                let outcome = outcome.unwrap_or_else(|| PreviewCommandOutcome::NotFound {
                    request_id: command.request_id.clone(),
                    detail: "项目尚未载入".into(),
                });
                CapabilityResult::ok(&request.request_id, json!(outcome))
            }
            Plan::GitLogSelection => {
                let project = loaded_workspace_mut(&mut self.projects, project_id)
                    .and_then(|ws| ws.active_project_path());
                let on_screen = git_log_on_screen(
                    self.is_home(),
                    (self.left_view, self.left_collapsed),
                    (self.right_view, self.right_collapsed),
                    self.maximized,
                );
                let selection = match project {
                    Some(project) => self.git_log.selection(&project, on_screen),
                    None => dozer_git_log::Selection {
                        selected: None,
                        selected_file: None,
                        reason: Some("项目尚未载入".into()),
                    },
                };
                CapabilityResult::ok(&request.request_id, json!(selection))
            }
            Plan::Ssh => return self.run_ssh_capability(io, project_id, &request, bound, None),
            Plan::Browser(request) => {
                browser.push((*request, asking));
                return None;
            }
            Plan::ReportOk(value) => CapabilityResult::ok(&request.request_id, value),
            Plan::Fail(class, message) => {
                CapabilityResult::failed(&request.request_id, class, message)
            }
        };
        Some(result)
    }

    /// 门禁看的是内存里的主机与信任状态;手工改了 `ssh_hosts.json` 或信任库
    /// (撤销、删主机)要在这里读回来,否则要等切进 SSH 面板才生效。读文件有界
    /// (见 `ssh::read_hosts_file`),真有变窄时会让排队中的调用作废。
    fn refresh_ssh_authorization(&mut self, project_id: i64, request: &CapabilityRequest) {
        if gated_panel(&request.capability) != Some("ssh") {
            return;
        }
        if let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id)
            && let Some(project) = ws.project.as_ref()
        {
            let (path, id) = (std::path::PathBuf::from(&project.path), project.id);
            ssh::reload_from_disk(&mut ws.ssh, &path, id);
        }
    }

    /// 调用方还在等:重新核对一遍再敲。
    pub(crate) fn ssh_type_confirmed(&mut self, pending: PendingType) {
        let io = self.shell_io();
        if let Some(result) = self.run_ssh_capability(
            &io,
            pending.project_id,
            &pending.request,
            pending.bound.as_deref(),
            Some(pending.epoch),
        ) {
            report_capability(&io, result);
        }
    }

    /// Serve one `ssh_*` capability from the project's loaded workspace.
    /// `None` when a spawned task will report the result. `confirmed`: the
    /// config epoch of the first pass, once the caller was seen still waiting.
    fn run_ssh_capability(
        &mut self,
        io: &ShellIo,
        project_id: i64,
        request: &CapabilityRequest,
        bound: Option<&str>,
        confirmed: Option<u64>,
    ) -> Option<CapabilityResult> {
        // 经审批等了一会儿再执行的请求,也要对着磁盘上最新的主机与信任来核对。
        self.refresh_ssh_authorization(project_id, request);
        let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
            return Some(CapabilityResult::failed(
                &request.request_id,
                CapabilityErrorClass::ProjectUnavailable,
                "项目尚未载入",
            ));
        };
        match request.capability.as_str() {
            "ssh_list_hosts" => Some(CapabilityResult::ok(
                &request.request_id,
                list_hosts_value(ws.ssh.hosts(), &ws.ssh_live),
            )),
            "ssh_exec" | "ssh_terminal_wait" | "ssh_sftp_list" | "ssh_sftp_reveal"
            | "ssh_sftp_read" | "ssh_sftp_write" | "ssh_sftp_remove" | "ssh_sftp_upload"
            | "ssh_sftp_download" => {
                let (hosts, scope) = (ws.ssh.hosts(), ws.ssh.local_scope());
                // 授权是对此刻的主机配置与信任给的:先记版本再取快照(同在 UI 线程),
                // 之后任何等待里它们变了,job 都不会执行。
                let epoch = ssh::agent::host_limiter().config_epoch();
                let live = &ws.ssh_live;
                match ssh::agent::prepare_job(request, hosts, scope, bound, epoch, live) {
                    Ok(job) => match job.into_terminal() {
                        Ok(call) => {
                            if call.command.is_some() {
                                match confirmed {
                                    None => {
                                        spawn_type_confirmation(
                                            io,
                                            PendingType {
                                                project_id,
                                                request: request.clone(),
                                                bound: bound.map(str::to_owned),
                                                epoch,
                                            },
                                        );
                                        return None;
                                    }
                                    Some(granted) if granted != epoch => {
                                        return Some(ssh::agent::config_changed(
                                            &request.request_id,
                                        ));
                                    }
                                    Some(_) => {}
                                }
                            }
                            // 检查与写入都在这一次调用里,不让出 GUI 线程。
                            let instance = ws.ssh_terminal_instance(&call.host_id);
                            let run = match &call.command {
                                Some(command) => ws.ssh_agent_type(
                                    &call.host_id,
                                    instance,
                                    call.approved_prompt.as_deref(),
                                    command,
                                ),
                                None => ws.ssh_agent_wait(&call.host_id, instance),
                            };
                            match run {
                                Ok(run) => {
                                    spawn_terminal_collect(io, project_id, call, run);
                                    None
                                }
                                Err(message) => Some(CapabilityResult::failed(
                                    &request.request_id,
                                    CapabilityErrorClass::InvalidParams,
                                    message,
                                )),
                            }
                        }
                        Err(job) => {
                            spawn_ssh_job(io, project_id, *job);
                            None
                        }
                    },
                    Err(message) => Some(CapabilityResult::failed(
                        &request.request_id,
                        CapabilityErrorClass::InvalidParams,
                        message,
                    )),
                }
            }
            other => Some(CapabilityResult::failed(
                &request.request_id,
                CapabilityErrorClass::Internal,
                format!("unsupported ssh capability: {other}"),
            )),
        }
    }

    /// Act on a resolved approval: execute or report the request, after
    /// dispatching the "remember" offer the user accepted (so the rule is in
    /// place before the action runs).
    pub(crate) fn approval_resolved(&mut self, resolved: Resolved) {
        let Resolved { pending, outcome } = resolved;
        let elapsed_ms = (pending.expires_at - APPROVAL_TIMEOUT)
            .elapsed()
            .as_millis() as u64;
        // Never log `detail` or command content: only what and how it ended.
        dozer_core::log_info!(
            APPROVAL_LOG,
            capability = %pending.request.capability,
            panel = pending.ask.panel,
            outcome = ?outcome,
            elapsed_ms,
            "审批已处理"
        );
        let io = self.shell_io();
        let project_id = pending.project_id;
        let mut remembered = false;
        for step in resolution_steps(Resolved { pending, outcome }) {
            match step {
                ResolutionStep::Dispatch(message) => {
                    self.update(message);
                    remembered = true;
                }
                ResolutionStep::Execute { request, bound } => {
                    let mut browser = Vec::new();
                    if let Some(result) = self.run_capability_request(
                        &io,
                        project_id,
                        request,
                        bound.as_deref(),
                        &mut browser,
                    ) {
                        report_capability(&io, result);
                    }
                    send_browser_requests(&io, project_id, browser);
                }
                ResolutionStep::Report(result) => report_capability(&io, result),
            }
        }
        if remembered {
            self.release_newly_auto_approvals();
        }
    }

    /// After a "remember": waiting requests the new rule covers run now, or the
    /// user would be asked again about what they just allowed. They run like
    /// any auto-approved call, trace included. Does not recurse: these resolve
    /// without a "remember".
    fn release_newly_auto_approvals(&mut self) {
        let released = newly_auto(self.approvals.iter(), |pending| {
            let workspace = match self.projects.get(&pending.project_id) {
                Some(WorkspaceSlot::Loaded(ws)) => Some(&**ws),
                _ => None,
            };
            gate_decision(&GateContext {
                request: &pending.request,
                workspace,
                locale: self.locale.active_locale(),
                bound: pending.ask.bound.as_deref(),
            })
        });
        for id in released {
            let Some(resolved) = self.approvals.resolve(
                Instant::now(),
                dozer_core::browser_use::now_ms(),
                id,
                ApprovalChoice::Approve,
            ) else {
                continue;
            };
            // A lapsed entry resolves to TimedOut/Cancelled and does not run.
            if matches!(resolved.outcome, ApprovalOutcome::Approved { .. }) {
                self.note_auto_run(
                    resolved.pending.project_id,
                    &resolved.pending.request,
                    resolved.pending.ask.bound.as_deref(),
                );
            }
            self.approval_resolved(resolved);
        }
    }
}

/// Hand browser requests to the native layer, which lives on `Runner`: go
/// through the existing message so `browser_native.run_v2` and the navigation
/// mirroring stay in one place.
fn send_browser_requests(
    io: &ShellIo,
    project_id: i64,
    requests: Vec<(BrowserRequestV2, Option<String>)>,
) {
    if !requests.is_empty() {
        let _ = io
            .proxy
            .send_event(Message::BrowserV2RequestsFetched(project_id, requests));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::protocol::{CapabilityConcurrency, PreviewCommandAction, PreviewCommandTarget};

    fn preview_request(id: &str) -> CapabilityRequest {
        CapabilityRequest {
            request_id: id.into(),
            project_id: 1,
            capability: "preview_navigate".into(),
            args: json!({
                "request_id": id,
                "project_id": 1,
                "target": {"by": "path", "path": "a.rs"},
                "action": {"kind": "reveal", "line": 1, "column": 1},
            }),
            deadline_ms: 10_000,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: false,
            actor: None,
            session_id: None,
        }
    }

    fn browser_request(id: &str) -> CapabilityRequest {
        let request = dozer_core::browser_use::v2::BrowserRequestV2 {
            schema_version: dozer_core::browser_use::v2::SCHEMA_VERSION,
            request_id: dozer_core::browser_use::v2::RequestId::new(id).unwrap(),
            scope: dozer_core::browser_use::v2::Scope::Project {
                project: dozer_core::browser_use::v2::ProjectKey::new("p1").unwrap(),
            },
            target: Some(dozer_core::browser_use::v2::TargetRef {
                target_id: "target-1".into(),
                generation: 1,
            }),
            action: dozer_core::browser_use::v2::ActionV2::TabList,
            deadline_ms: 10_000,
            expected_document: None,
            limits: None,
        };
        dozer_core::browser_capability::to_capability_request(&request, 1)
    }

    #[test]
    fn preview_navigate_args_that_are_not_a_preview_command_report_invalid_params() {
        let mut request = preview_request("r1");
        request.args = json!({"not": "a command"});
        match plan(&request, true) {
            Plan::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(message.contains("预览命令"), "{message}")
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    #[test]
    fn unknown_capability_reports_internal_not_silence() {
        let mut request = preview_request("r1");
        request.capability = "browser_teleport".into();
        match plan(&request, true) {
            Plan::Fail(CapabilityErrorClass::Internal, message) => {
                assert!(message.contains("unsupported capability"), "{message}")
            }
            other => panic!("expected Internal failure, got {other:?}"),
        }
    }

    #[test]
    fn browser_capability_args_that_are_not_a_browser_request_report_invalid_params() {
        let mut request = browser_request("b1");
        request.args = json!({"not": "a browser request"});
        match plan(&request, true) {
            Plan::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(message.contains("浏览器请求"), "{message}")
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    #[test]
    fn browser_actions_plan_to_the_parsed_request() {
        let request = browser_request("b1");
        assert_eq!(request.capability, "browser_targets");
        match plan(&request, false) {
            Plan::Browser(parsed) => {
                assert_eq!(String::from(parsed.request_id.clone()), "b1");
            }
            other => panic!("expected a browser request, got {other:?}"),
        }
    }

    #[test]
    fn a_stub_project_reports_not_found_for_preview_but_still_browsers() {
        match plan(&preview_request("r1"), false) {
            Plan::ReportOk(value) => {
                assert_eq!(value["status"], "not_found");
                assert_eq!(value["detail"], "项目尚未载入");
            }
            other => panic!("expected a NotFound report, got {other:?}"),
        }
        assert!(matches!(
            plan(&browser_request("b1"), false),
            Plan::Browser(_)
        ));
    }

    #[test]
    fn a_loaded_project_plans_the_parsed_command() {
        match plan(&preview_request("r1"), true) {
            Plan::Preview(command) => {
                assert_eq!(
                    command.target,
                    PreviewCommandTarget::Path {
                        path: "a.rs".into()
                    }
                );
                assert_eq!(
                    command.action,
                    PreviewCommandAction::Reveal { line: 1, column: 1 }
                );
            }
            other => panic!("expected the parsed command, got {other:?}"),
        }
    }

    /// P5: `git_log_selection` routes to the panel query on a loaded project,
    /// and answers `selected: null` (with a reason) when the tab is a `Stub`.
    #[test]
    fn git_log_selection_routes_on_a_loaded_project_and_answers_null_on_a_stub() {
        let request = CapabilityRequest {
            request_id: "g1".into(),
            project_id: 1,
            capability: "git_log_selection".into(),
            args: json!({}),
            deadline_ms: 10_000,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: false,
            actor: None,
            session_id: None,
        };
        assert_eq!(plan(&request, true), Plan::GitLogSelection);
        match plan(&request, false) {
            Plan::ReportOk(value) => {
                assert!(value["selected"].is_null(), "{value}");
                assert!(value["selected_file"].is_null(), "{value}");
                assert_eq!(value["reason"], "项目尚未载入");
            }
            other => panic!("expected a null selection report, got {other:?}"),
        }
    }

    /// "Open" means on screen: a second click on the rail icon only collapses
    /// the side, and leaves its view set.
    #[test]
    fn git_log_is_on_screen_only_when_its_side_shows_it() {
        use PanelKind::{Agent, Files, GitLog};
        let left = |collapsed| (GitLog, collapsed);
        let other = (Agent, false);
        assert!(git_log_on_screen(false, left(false), other, None));
        assert!(git_log_on_screen(
            false,
            (Files, false),
            (GitLog, false),
            None
        ));
        assert!(!git_log_on_screen(false, left(true), other, None));
        assert!(!git_log_on_screen(
            false,
            (Files, false),
            (GitLog, true),
            None
        ));
        assert!(!git_log_on_screen(false, (Files, false), other, None));
        assert!(!git_log_on_screen(true, left(false), other, None));
        // The other side maximized covers it.
        assert!(!git_log_on_screen(
            false,
            left(false),
            other,
            Some(MaximizedPane::Right)
        ));
        assert!(git_log_on_screen(
            false,
            left(false),
            other,
            Some(MaximizedPane::Left)
        ));
    }

    fn host(id: &str, auth: AuthMethod, auto: bool) -> SshHost {
        SshHost {
            id: id.into(),
            name: format!("name-{id}"),
            host: "example.com".into(),
            port: 2222,
            username: "deploy".into(),
            auth,
            agent_auto_approve: auto,
            resolved_key: None,
        }
    }

    #[test]
    fn list_hosts_value_has_no_credentials_or_key_path() {
        let hosts = [
            host(
                "a",
                AuthMethod::PrivateKey {
                    key_path: "/home/me/.ssh/id_secret".into(),
                },
                false,
            ),
            host("b", AuthMethod::Password, true),
        ];
        let text = serde_json::to_string(&list_hosts_value(
            &hosts,
            &ssh::live::LiveConns::<()>::default(),
        ))
        .unwrap();
        assert!(!text.contains("key_path"), "{text}");
        assert!(!text.contains("id_secret"), "{text}");
        assert!(!text.contains("password\":"), "{text}");
    }

    #[test]
    fn list_hosts_reports_connection_state() {
        let host = host("a1", AuthMethod::Password, false);
        let mut live = ssh::live::LiveConns::<()>::default();
        let state = |live: &ssh::live::LiveConns<()>| {
            let value = list_hosts_value(std::slice::from_ref(&host), live);
            (
                value["hosts"][0]["connected"].clone(),
                value["hosts"][0]["has_terminal"].clone(),
                value.to_string(),
            )
        };
        assert_eq!(state(&live).0, false);
        let writer = live.open(
            "a1",
            ssh::SshTabKind::Terminal,
            ssh::trust::host_fingerprint(&host),
        );
        let handle = std::sync::Arc::new(());
        writer.connected(&handle);
        let (connected, has_terminal, text) = state(&live);
        assert_eq!((connected, has_terminal), (true.into(), true.into()));
        assert!(!text.contains("key_path") && !text.contains("\"password\":"));
    }

    #[test]
    fn list_hosts_value_reports_auth_kind_and_flag() {
        let hosts = [
            host(
                "a",
                AuthMethod::PrivateKey {
                    key_path: "/k".into(),
                },
                false,
            ),
            host("b", AuthMethod::Password, true),
        ];
        let value = list_hosts_value(&hosts, &ssh::live::LiveConns::<()>::default());
        assert_eq!(
            value,
            json!({"hosts": [
                {"id": "a", "name": "name-a", "host": "example.com", "port": 2222,
                 "username": "deploy", "auth": "private_key", "agent_auto_approve": false,
                 "connected": false, "has_terminal": false},
                {"id": "b", "name": "name-b", "host": "example.com", "port": 2222,
                 "username": "deploy", "auth": "password", "agent_auto_approve": true,
                 "connected": false, "has_terminal": false},
            ]})
        );
    }

    #[test]
    fn handled_covers_ssh_list_hosts() {
        assert!(HANDLED.contains(&"ssh_list_hosts"));
        let request = CapabilityRequest {
            capability: "ssh_list_hosts".into(),
            args: json!({}),
            ..preview_request("s1")
        };
        assert_eq!(plan(&request, true), Plan::Ssh);
        assert_eq!(
            plan(&request, false),
            Plan::Fail(
                CapabilityErrorClass::ProjectUnavailable,
                "项目尚未载入".into()
            )
        );
    }

    /// Every gated capability takes the SSH path, never the browser fallback.
    #[test]
    fn gated_ssh_capabilities_plan_as_ssh() {
        for gate in GATES {
            let request = CapabilityRequest {
                capability: gate.capability.into(),
                args: json!({}),
                ..preview_request("s1")
            };
            assert_eq!(plan(&request, true), Plan::Ssh, "{}", gate.capability);
            assert!(matches!(
                plan(&request, false),
                Plan::Fail(CapabilityErrorClass::ProjectUnavailable, _)
            ));
        }
    }

    #[test]
    fn handled_covers_every_browser_action() {
        let mut expected: Vec<&str> = vec![
            "preview_navigate",
            "git_log_selection",
            "ssh_list_hosts",
            "ssh_exec",
            "ssh_terminal_wait",
            "ssh_sftp_list",
            "ssh_sftp_reveal",
            "ssh_sftp_read",
            "ssh_sftp_write",
            "ssh_sftp_remove",
            "ssh_sftp_upload",
            "ssh_sftp_download",
        ];
        expected.extend_from_slice(dozer_core::browser_capability::BROWSER_CAPABILITY_NAMES);
        expected.sort_unstable();
        let mut handled = HANDLED.to_vec();
        handled.sort_unstable();
        assert_eq!(handled, expected, "HANDLED drifted from the action map");
    }

    /// Review Focus 2: the async CEF path must report through the capability
    /// wire too; a leftover legacy call would make screenshots/downloads time
    /// out. A source scan catches both reporting sites at once.
    #[test]
    fn the_gui_never_uses_the_legacy_browser_report() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/platform/window_events.rs"
        ))
        .expect("window_events.rs");
        assert!(
            !source.contains("report_browser_v2_result_as"),
            "the GUI must report browser results through the capability bus"
        );
        assert!(source.contains("report_capability_result"));
    }

    #[test]
    fn a_browser_result_report_keeps_the_payload() {
        let result = dozer_core::browser_use::v2::BrowserResultV2 {
            schema_version: dozer_core::browser_use::v2::SCHEMA_VERSION,
            request_id: dozer_core::browser_use::v2::RequestId::new("b1").unwrap(),
            operation_id: Some("b1".into()),
            status: dozer_core::browser_use::v2::OperationStateV2::Completed,
            target: None,
            document_id: Some("doc-1".into()),
            observation: None,
            capture: None,
            tabs: None,
            dialogs: None,
            popups: None,
            diagnostics: None,
            downloads: None,
            frames: None,
            error: None,
            finished_at_ms: None,
        };
        let reported = browser_result_report(&result);
        assert_eq!(reported.request_id, "b1");
        assert_eq!(
            serde_json::from_value::<dozer_core::browser_use::v2::BrowserResultV2>(
                reported.value.unwrap()
            )
            .unwrap(),
            result
        );
    }

    /// spec §9: every declared GUI capability must have a handler, or be
    /// explicitly answered by the bus. `PENDING_MIGRATION` is gone: P4 migrated
    /// the browser tools.
    #[test]
    fn every_gui_declaration_has_a_handler_or_is_answered_by_the_bus() {
        use dozer_mcp::registry::ExecLocation;
        let gui: Vec<&str> = dozer_mcp::registry::DECLS
            .iter()
            .filter(|decl| matches!(decl.exec, ExecLocation::Gui(_)))
            .map(|decl| decl.name)
            .collect();
        for name in &gui {
            let handled = HANDLED.contains(name);
            let by_bus = ANSWERED_BY_BUS.contains(name);
            assert!(
                handled ^ by_bus,
                "{name} must be exactly one of HANDLED / ANSWERED_BY_BUS"
            );
        }
        for name in HANDLED.iter().chain(ANSWERED_BY_BUS) {
            assert!(
                gui.contains(name)
                    || dozer_core::browser_capability::BROWSER_CAPABILITY_NAMES.contains(name),
                "{name} is neither a Gui capability in the registry nor a browser action"
            );
        }
        assert!(
            HANDLED.iter().all(|name| !ANSWERED_BY_BUS.contains(name)),
            "HANDLED and ANSWERED_BY_BUS must not overlap"
        );
    }
    fn test_gate(_: &crate::approval::GateContext<'_>) -> crate::approval::Decision {
        crate::approval::Decision::Fail(CapabilityErrorClass::Denied, "no".into())
    }

    fn ctx(request: &CapabilityRequest) -> GateContext<'_> {
        GateContext {
            request,
            workspace: None,
            locale: "en",
            bound: None,
        }
    }

    #[test]
    fn gate_decision_is_none_for_ungated_capabilities() {
        assert!(gate_decision(&ctx(&preview_request("r1"))).is_none());
        assert!(gate_decision_in(&[], &ctx(&preview_request("r1"))).is_none());
    }

    #[test]
    fn gate_decision_uses_the_registered_gate() {
        use crate::approval::{Decision, Gate};
        let gates = [Gate {
            capability: "test_gated",
            decide: test_gate,
        }];
        let mut request = preview_request("r1");
        assert!(gate_decision_in(&gates, &ctx(&request)).is_none());
        request.capability = "test_gated".into();
        match gate_decision_in(&gates, &ctx(&request)) {
            Some(Decision::Fail(CapabilityErrorClass::Denied, message)) => {
                assert_eq!(message, "no")
            }
            other => panic!("expected the registered gate's decision, got {other:?}"),
        }
    }

    /// Every GUI capability declared `NeedsApproval` must have a gate, or the
    /// policy would be a label with nothing behind it.
    #[test]
    fn every_needs_approval_gui_capability_has_a_gate() {
        use dozer_mcp::registry::{CapabilityPolicy, ExecLocation};
        for decl in dozer_mcp::registry::DECLS.iter().filter(|decl| {
            decl.policy == CapabilityPolicy::NeedsApproval
                && matches!(decl.exec, ExecLocation::Gui(_))
        }) {
            assert!(
                crate::approval::gate_for(decl.name).is_some(),
                "{} is NeedsApproval but has no gate in approval::GATES",
                decl.name
            );
        }
    }

    /// Reverse direction: a gate for a capability whose declaration does not
    /// say `NeedsApproval` would scatter the policy over two places.
    #[test]
    fn every_gate_names_a_needs_approval_capability() {
        use dozer_mcp::registry::{CapabilityPolicy, ExecLocation};
        for gate in crate::approval::GATES {
            let decl = dozer_mcp::registry::DECLS
                .iter()
                .find(|decl| decl.name == gate.capability)
                .unwrap_or_else(|| panic!("gate {} names no declared capability", gate.capability));
            assert_eq!(
                decl.policy,
                CapabilityPolicy::NeedsApproval,
                "{} has a gate but is not NeedsApproval",
                gate.capability
            );
            assert!(matches!(decl.exec, ExecLocation::Gui(_)));
        }
    }

    /// Review Focus 4: an approval for a project that was closed meanwhile
    /// re-plans like any request for an unloaded project: no panic, a report.
    #[test]
    fn approved_after_project_closed_reports_like_any_unloaded_project() {
        assert!(matches!(
            plan(&preview_request("r1"), false),
            Plan::ReportOk(_)
        ));
        let mut git = preview_request("r2");
        git.capability = "git_log_selection".into();
        git.args = json!({});
        assert!(matches!(plan(&git, false), Plan::ReportOk(_)));
    }

    /// Review Focus 5: only a definite answer that the request is no longer
    /// running removes the entry; a failed query (transport) keeps it.
    #[test]
    fn reconcile_removes_the_entry_only_when_the_request_is_not_running() {
        let running: Result<CapabilityResult, &str> = Ok(CapabilityResult {
            request_id: "r".into(),
            status: dozer_core::protocol::CapabilityStatus::Running,
            value: None,
            error: None,
        });
        assert!(!request_is_gone(&running));
        let unknown: Result<CapabilityResult, &str> = Ok(CapabilityResult::failed(
            "r",
            CapabilityErrorClass::InvalidParams,
            "unknown capability request id",
        ));
        assert!(request_is_gone(&unknown));
        let finished: Result<CapabilityResult, &str> = Ok(CapabilityResult::ok("r", json!({})));
        assert!(request_is_gone(&finished));
        assert!(!request_is_gone(&Err::<CapabilityResult, &str>(
            "daemon 断开"
        )));
    }

    // ---- pure enforcement decisions ----

    fn pending(
        remember: Option<crate::approval::RememberOffer>,
    ) -> crate::approval::PendingApproval {
        let now = Instant::now();
        crate::approval::PendingApproval {
            id: 1,
            project_id: 1,
            request: preview_request("r1"),
            ask: crate::approval::ApprovalAsk {
                panel: "ssh",
                summary: crate::approval::ApprovalSummary {
                    title: "t".into(),
                    fields: vec![],
                    detail: None,
                },
                remember,
                bound: None,
            },
            expires_at: now + APPROVAL_TIMEOUT,
            last_reconciled: now,
        }
    }

    fn offer() -> crate::approval::RememberOffer {
        crate::approval::RememberOffer {
            label: "remember".into(),
            on_remember: Message::ZoomIn,
        }
    }

    fn steps(
        remember: Option<crate::approval::RememberOffer>,
        outcome: ApprovalOutcome,
    ) -> Vec<ResolutionStep> {
        resolution_steps(Resolved {
            pending: pending(remember),
            outcome,
        })
    }

    fn demo_steps(
        remember: Option<crate::approval::RememberOffer>,
        outcome: ApprovalOutcome,
    ) -> Vec<ResolutionStep> {
        let mut pending = pending(remember);
        pending.request.request_id = "demo-1".into();
        resolution_steps(Resolved { pending, outcome })
    }

    #[test]
    #[cfg(debug_assertions)]
    fn is_demo_request_matches_only_the_demo_prefix() {
        assert!(is_demo_request("demo-1"));
        assert!(!is_demo_request("r1"));
        assert!(!is_demo_request("a-demo-1"));
        assert!(!is_demo_request(""));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn demo_requests_are_never_reported_to_the_daemon() {
        for outcome in [
            ApprovalOutcome::Denied,
            ApprovalOutcome::TimedOut,
            ApprovalOutcome::Cancelled,
            ApprovalOutcome::Approved { remember: false },
            ApprovalOutcome::Approved { remember: true },
        ] {
            let steps = demo_steps(None, outcome);
            assert!(
                steps.is_empty(),
                "a demo must neither execute nor report: {outcome:?}"
            );
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_demo_remember_offer_is_still_dispatched_but_nothing_runs() {
        let steps = demo_steps(Some(offer()), ApprovalOutcome::Approved { remember: true });
        assert_eq!(steps.len(), 1);
        assert!(matches!(
            steps[0],
            ResolutionStep::Dispatch(Message::ZoomIn)
        ));
        let once = demo_steps(Some(offer()), ApprovalOutcome::Approved { remember: false });
        assert!(once.is_empty());
    }

    #[test]
    fn remember_offer_is_dispatched_before_execute() {
        let steps = steps(Some(offer()), ApprovalOutcome::Approved { remember: true });
        assert_eq!(steps.len(), 2);
        assert!(matches!(
            steps[0],
            ResolutionStep::Dispatch(Message::ZoomIn)
        ));
        assert!(matches!(
            &steps[1],
            ResolutionStep::Execute { request, .. } if request.request_id == "r1"
        ));
    }

    /// What the gate bound the ask to (the host shown in the dialog) must reach
    /// the executor, or an approval could act on something else.
    #[test]
    fn execute_carries_what_the_ask_was_bound_to() {
        let mut pending = pending(None);
        pending.ask.bound = Some("fingerprint".into());
        let steps = resolution_steps(Resolved {
            pending,
            outcome: ApprovalOutcome::Approved { remember: false },
        });
        assert_eq!(steps.len(), 1);
        assert!(matches!(
            &steps[0],
            ResolutionStep::Execute { bound: Some(bound), .. } if bound == "fingerprint"
        ));
    }

    #[test]
    fn remember_without_an_offer_just_executes() {
        let steps = steps(None, ApprovalOutcome::Approved { remember: true });
        assert_eq!(steps.len(), 1);
        assert!(matches!(steps[0], ResolutionStep::Execute { .. }));
    }

    #[test]
    fn approve_once_does_not_dispatch_the_offer() {
        let steps = steps(Some(offer()), ApprovalOutcome::Approved { remember: false });
        assert_eq!(steps.len(), 1);
        assert!(matches!(steps[0], ResolutionStep::Execute { .. }));
    }

    #[test]
    fn denied_reports_and_never_executes() {
        let steps = steps(Some(offer()), ApprovalOutcome::Denied);
        assert_eq!(steps.len(), 1);
        let ResolutionStep::Report(result) = &steps[0] else {
            panic!("denied must report")
        };
        assert_eq!(result.request_id, "r1");
        assert_eq!(
            result.error.as_ref().unwrap().class,
            CapabilityErrorClass::Denied
        );
        assert_eq!(result.error.as_ref().unwrap().message, "用户拒绝了这次操作");
    }

    #[test]
    fn timed_out_reports_and_never_executes() {
        let steps = steps(Some(offer()), ApprovalOutcome::TimedOut);
        assert_eq!(steps.len(), 1);
        let ResolutionStep::Report(result) = &steps[0] else {
            panic!("timeout must report")
        };
        assert_eq!(
            result.error.as_ref().unwrap().class,
            CapabilityErrorClass::ApprovalTimeout
        );
        assert_eq!(
            result.error.as_ref().unwrap().message,
            "超过 5 分钟无人审批,已按拒绝处理"
        );
    }

    #[test]
    fn cancelled_does_nothing() {
        assert!(steps(Some(offer()), ApprovalOutcome::Cancelled).is_empty());
    }

    fn ask() -> Box<crate::approval::ApprovalAsk> {
        Box::new(pending(None).ask)
    }

    /// The feature's main guarantee: an `Ask` decision queues the request and
    /// never lets it run.
    #[test]
    fn ask_never_runs_the_request() {
        assert!(matches!(
            gate_action(Some(Decision::Ask(ask()))),
            GateAction::Queue(_)
        ));
    }

    fn denied_result() -> CapabilityResult {
        CapabilityResult::failed("r1", CapabilityErrorClass::Denied, "用户拒绝了这次操作")
    }

    /// Run `report_with_fallback` against a fake reporter that answers
    /// `answers` in order (`true` = Ok); returns what it was sent.
    fn run_fake_report(result: CapabilityResult, answers: &[bool]) -> Vec<CapabilityResult> {
        let sent = std::cell::RefCell::new(Vec::new());
        futures::executor::block_on(report_with_fallback(result, |result| {
            let mut sent = sent.borrow_mut();
            let ok = answers.get(sent.len()).copied().unwrap_or(false);
            sent.push(result);
            async move { if ok { Ok(()) } else { Err("decode failed") } }
        }));
        sent.into_inner()
    }

    #[test]
    fn report_falls_back_to_cancelled_with_the_same_message_when_the_daemon_rejects_the_new_class()
    {
        let sent = run_fake_report(denied_result(), &[false, true]);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0], denied_result());
        let error = sent[1].error.as_ref().expect("error");
        assert_eq!(sent[1].request_id, "r1");
        assert_eq!(error.class, CapabilityErrorClass::Cancelled);
        assert_eq!(error.message, "用户拒绝了这次操作");
        // approval_timeout is covered too.
        let timeout = CapabilityResult::failed("r2", CapabilityErrorClass::ApprovalTimeout, "m");
        let sent = run_fake_report(timeout, &[false, true]);
        assert_eq!(sent.len(), 2);
        assert_eq!(
            sent[1].error.as_ref().unwrap().class,
            CapabilityErrorClass::Cancelled
        );
    }

    #[test]
    fn a_successful_report_sends_no_fallback() {
        assert_eq!(run_fake_report(denied_result(), &[true]).len(), 1);
    }

    #[test]
    fn a_failing_fallback_is_not_retried() {
        assert_eq!(
            run_fake_report(denied_result(), &[false, false, true]).len(),
            2
        );
    }

    #[test]
    fn other_classes_and_ok_results_have_no_fallback() {
        let internal = CapabilityResult::failed("r", CapabilityErrorClass::Internal, "m");
        assert!(fallback_for_unreported(&internal).is_none());
        assert_eq!(run_fake_report(internal, &[false]).len(), 1);
        let ok = CapabilityResult::ok("r", serde_json::json!(1));
        assert!(fallback_for_unreported(&ok).is_none());
    }

    #[test]
    fn auto_decision_is_distinguishable_from_an_ungated_run() {
        assert!(matches!(gate_action(None), GateAction::Run));
        assert!(matches!(
            gate_action(Some(Decision::Auto)),
            GateAction::RunAuto
        ));
    }

    #[test]
    fn too_many_pending_fails_with_invalid_params_and_the_others_do_not() {
        let result = enqueue_failure("r1", Enqueued::TooMany).expect("fails");
        assert_eq!(result.request_id, "r1");
        let error = result.error.expect("error");
        assert_eq!(error.class, CapabilityErrorClass::InvalidParams);
        assert_eq!(error.message, "待审批的请求过多,请先处理确认框");
        assert!(enqueue_failure("r1", Enqueued::Duplicate).is_none());
        assert!(enqueue_failure("r1", Enqueued::Queued(1)).is_none());
    }

    #[test]
    fn fail_reports_without_running() {
        match gate_action(Some(Decision::Fail(
            CapabilityErrorClass::Denied,
            "m".into(),
        ))) {
            GateAction::Report(CapabilityErrorClass::Denied, message) => assert_eq!(message, "m"),
            _ => panic!("Fail must report"),
        }
    }
}
