//! `get_preview_context` MCP tool 的实现。会话→项目的解析每次 tool call
//! 现连 `dozerd`(daemon 可能重启,本进程是长驻的,不维护长连接;见设计
//! 文档"session → project 解析"一节)。

use crate::capability_routes::route;
use crate::features::McpFeatures;
use dozer_client::Client;
use dozer_core::protocol::{
    CapabilityConcurrency, CapabilityErrorClass, CapabilityRequest, CapabilityStatus,
    PreviewCommand, PreviewCommandAction, PreviewCommandTarget, PreviewContext, TodoStoredStatus,
    TodoWorkState,
};
use rmcp::handler::server::ServerHandler;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{ErrorData as McpError, ServiceExt, tool_handler, transport::stdio};
use serde_json::json;

#[derive(Clone)]
pub struct DozerMcpServer {
    client: Client,
    session_id: Option<String>,
    features: McpFeatures,
    tool_router: ToolRouter<Self>,
    server_name: String,
    /// 发行 profile。`with_options` 恒为 `Full`;`daemon` 在没有会话时改按
    /// 工作目录解析项目(spec §7.6)。
    profile: crate::profile::McpProfile,
    /// 本进程的工作目录(已规整)。agent 常驻服务替各窗口拉起 MCP 时环境变量会过期,
    /// 项目归属以它为准,见 [`crate::scope`]。
    cwd: Option<std::path::PathBuf>,
    /// `group-chat` profile 的当前群范围(由 dozerd 经启动参数传入)。
    group_scope: Option<crate::group_tools::GroupScope>,
}

pub use dozer_capability::NoParams;
pub use dozer_panel_browser::capabilities::{
    BrowserV2CheckParams, BrowserV2ClickParams, BrowserV2DiagnosticsParams, BrowserV2DialogParams,
    BrowserV2DownloadCancelParams, BrowserV2DragParams, BrowserV2FillParams, BrowserV2HoverParams,
    BrowserV2NavigateParams, BrowserV2ObserveParams, BrowserV2OperationParams,
    BrowserV2PressKeyParams, BrowserV2ScreenshotParams, BrowserV2ScrollParams,
    BrowserV2SelectParams, BrowserV2TabIdParams, BrowserV2TabNewParams, BrowserV2TargetParams,
    BrowserV2TypeParams, BrowserV2UploadParams, BrowserV2WaitParams,
};
pub use dozer_panel_conversations::capabilities::SubmitSessionSummaryParams;
pub use dozer_panel_files::capabilities::{
    ApplyPreciseEditParams, LocateInFileParams, PreviewNavigateParams,
};
pub use dozer_panel_project::capabilities::{GetMemoryParams, WriteMemoryParams};
pub use dozer_panel_todo::capabilities::{
    AddTodoCategoryParams, AddTodoParams, AgentTodoStatus, CommitReviewInput, EditTodoTextParams,
    GetTodoCommitsParams, RequirementItemInput, SetTodoCategoryParams, SetTodoStatusParams,
    SubmitTodoCommitReviewParams, SubmitTodoRequirementReviewParams, ToggleTodoParams,
    VerdictInput,
};

const SUMMARY_TITLE_MAX_CHARS: usize = 200;
const SUMMARY_TEXT_MAX_CHARS: usize = 200;

fn truncate_chars(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        s
    } else {
        s.chars().take(max).collect()
    }
}

/// MCP-side observation defaults; kept in one place so the description and the
/// request cannot drift.
pub const OBSERVE_VISIBLE_ONLY: bool = true;
pub const OBSERVE_MAX_ELEMENTS: u32 = 120;
pub const OBSERVE_INCLUDE_ACCESSIBILITY: bool = false;
/// Page-text excerpt an agent gets by default; the wire cap is 32 KB. The result
/// says how much more there is (`truncated`), and `max_text_chars` asks for it.
pub const OBSERVE_MAX_TEXT_CHARS: u32 = 8_000;

fn todo_json(todo: &dozer_core::protocol::TodoInfo) -> serde_json::Value {
    json!({
        "id": todo.id,
        "text": todo.text,
        "done": todo.done,
        "suggested": todo.paused && !todo.done,
        "category_id": todo.category_id,
        "created_by": todo.created_by,
        "updated_by": todo.updated_by,
        "state": todo_state(todo),
        "plan_date": todo.plan_date,
        "note": todo.note,
    })
}

/// 一次最多写回多少条复核结论。
const MAX_REVIEWS: usize = 50;

/// 旧 dozerd 不认识复核请求,回"协议错误":换成让用户能处理的说法。
fn review_daemon_error(error: anyhow::Error) -> McpError {
    let text = format!("{error}");
    if text.contains("协议错误") {
        McpError::internal_error(
            "dozerd 版本较旧,没有保存任何内容;请让用户重启 dozerd".to_string(),
            None,
        )
    } else {
        McpError::invalid_params(text, None)
    }
}

/// 受阻必须说明卡在哪里。dozerd 也会拒绝;这里先拦,旧 dozerd 同样挡得住。
fn require_note(status: TodoStoredStatus, note: Option<&str>) -> Result<(), McpError> {
    if status == TodoStoredStatus::Blocked && note.is_none() {
        return Err(McpError::invalid_params(
            "设为受阻必须用 note 写明卡在哪里".to_string(),
            None,
        ));
    }
    Ok(())
}

/// 应答里的 `note` 是否就是传进去的那条(只有待验收和受阻会保存)。
fn note_was_saved(status: TodoStoredStatus, sent: Option<&str>, returned: Option<&str>) -> bool {
    match (status, sent) {
        (TodoStoredStatus::Review | TodoStoredStatus::Blocked, Some(sent)) => {
            returned == Some(sent)
        }
        _ => true,
    }
}

/// 写操作的简短应答:不回显整段正文。
fn todo_ack(todo: &dozer_core::protocol::TodoInfo) -> serde_json::Value {
    json!({ "id": todo.id, "state": todo_state(todo) })
}

/// 列表条目:简略模式只给首行标题;完整模式带分类名。
fn todo_entry(
    todo: &dozer_core::protocol::TodoInfo,
    categories: &[dozer_core::protocol::CategoryInfo],
    brief: bool,
) -> serde_json::Value {
    if brief {
        let title = todo
            .text
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        return json!({ "id": todo.id, "title": title, "state": todo_state(todo) });
    }
    let mut value = todo_json(todo);
    value["category_name"] = json!(
        categories
            .iter()
            .find(|c| Some(c.id) == todo.category_id)
            .map(|c| c.name.as_str())
    );
    value
}

/// 给 agent 看的状态名。派发会话是否存活只有界面知道,这里只看保存下来的值。
fn todo_state(todo: &dozer_core::protocol::TodoInfo) -> &'static str {
    match todo.work_state {
        _ if todo.done => "done",
        _ if todo.paused => "suggested",
        Some(state) => state.as_str(),
        None => "pending",
    }
}

/// `list_todos` 默认与上限条数。
const LIST_TODOS_DEFAULT_LIMIT: usize = 50;
const LIST_TODOS_MAX_LIMIT: usize = 200;

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (days_from_civil(ny, nm, 1) - days_from_civil(y, m, 1)) as u32
}

fn parse_plan_date_parts(s: &str) -> Option<(i64, u32, u32)> {
    let mut parts = s.trim().split('-');
    let yy = parts.next()?;
    let mm = parts.next()?;
    let dd = parts.next()?;
    if parts.next().is_some() || yy.len() != 4 {
        return None;
    }
    let y: i64 = yy.parse().ok()?;
    let m: u32 = mm.parse().ok()?;
    let d: u32 = dd.parse().ok()?;
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

fn current_year_utc() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    civil_from_days((secs / 86_400) as i64).0
}

/// 接受完整 `YYYY-MM-DD` 或 `MM-DD`(后者指今年),规范化为存储格式。
fn normalize_plan_date_filter(raw: &str) -> Option<String> {
    let s = raw.trim();
    if let Some((y, m, d)) = parse_plan_date_parts(s) {
        return Some(format!("{y:04}-{m:02}-{d:02}"));
    }
    let mut parts = s.split('-');
    let mm = parts.next()?;
    let dd = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let m: u32 = mm.parse().ok()?;
    let d: u32 = dd.parse().ok()?;
    let y = current_year_utc();
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

/// 按参数筛选任务,返回 (本次返回的任务, 符合条件的总数)。纯函数,便于单测。
/// 顺序沿用 dozerd 的展示顺序(未完成在前、按 rank);只有 `done` 筛选改成
/// 最近完成的在前,因为这时关心的是"最近做完了什么"。
fn select_todos<'a>(
    todos: &'a [dozer_core::protocol::TodoInfo],
    params: &dozer_panel_todo::capabilities::ListTodosParams,
) -> (Vec<&'a dozer_core::protocol::TodoInfo>, usize) {
    use dozer_panel_todo::capabilities::TodoStatusFilter as F;
    // 点名要某几条时,连已完成的一起给,免得看起来像"不存在"。
    let status = params.status.unwrap_or(if params.ids.is_some() {
        F::All
    } else {
        F::Open
    });
    let mut matched: Vec<_> = todos
        .iter()
        .filter(|t| match status {
            F::Open => !t.done,
            F::Pending => !t.done && !t.paused && t.work_state.is_none(),
            F::InProgress => {
                !t.done && !t.paused && t.work_state == Some(TodoWorkState::InProgress)
            }
            F::Review => !t.done && !t.paused && t.work_state == Some(TodoWorkState::Review),
            F::Blocked => !t.done && !t.paused && t.work_state == Some(TodoWorkState::Blocked),
            F::Suggested => !t.done && t.paused,
            F::Done => t.done,
            F::All => true,
        })
        .filter(|t| {
            params
                .created_by
                .as_deref()
                .is_none_or(|who| t.created_by.as_deref() == Some(who))
        })
        .filter(|t| {
            params
                .query
                .as_deref()
                .is_none_or(|q| t.text.to_lowercase().contains(&q.to_lowercase()))
        })
        .filter(|t| match params.plan_date.as_deref() {
            None => true,
            Some(day) => normalize_plan_date_filter(day)
                .is_some_and(|want| t.plan_date.as_deref() == Some(want.as_str())),
        })
        .filter(|t| params.ids.as_ref().is_none_or(|ids| ids.contains(&t.id)))
        .collect();
    if status == F::Done {
        matched.sort_by_key(|t| std::cmp::Reverse(t.completed_at_ms));
    }
    let total = matched.len();
    let limit = params
        .limit
        .map_or(LIST_TODOS_DEFAULT_LIMIT, |n| n as usize)
        .clamp(1, LIST_TODOS_MAX_LIMIT);
    matched.truncate(limit);
    (matched, total)
}

fn category_json(category: &dozer_core::protocol::CategoryInfo) -> serde_json::Value {
    json!({
        "id": category.id,
        "parent_id": category.parent_id,
        "name": category.name,
    })
}

impl DozerMcpServer {
    /// 全部能力路由(声明驱动,P6):五个面板库的 45 个工具 + `git_log` 的 3 个。
    ///
    /// `with_profile` 在这份完整清单上按开关/profile 裁剪。
    pub fn tool_router() -> ToolRouter<Self> {
        let mut router = ToolRouter::new();
        for r in crate::git_log_tools::routes() {
            router.add_route(r);
        }
        for r in crate::ssh_tools::routes() {
            router.add_route(r);
        }
        {
            use dozer_panel_todo::capabilities as todo;
            router.add_route(route!(todo::LIST_TODOS, list_todos, todo::ListTodosParams));
            router.add_route(route!(todo::ADD_TODO, add_todo, todo::AddTodoParams));
            router.add_route(route!(
                todo::TOGGLE_TODO,
                toggle_todo,
                todo::ToggleTodoParams
            ));
            router.add_route(route!(
                todo::EDIT_TODO_TEXT,
                edit_todo_text,
                todo::EditTodoTextParams
            ));
            router.add_route(route!(
                todo::LIST_TODO_CATEGORIES,
                list_todo_categories,
                dozer_capability::NoParams
            ));
            router.add_route(route!(
                todo::ADD_TODO_CATEGORY,
                add_todo_category,
                todo::AddTodoCategoryParams
            ));
            router.add_route(route!(
                todo::SET_TODO_CATEGORY,
                set_todo_category,
                todo::SetTodoCategoryParams
            ));
            router.add_route(route!(
                todo::SET_TODO_STATUS,
                set_todo_status,
                todo::SetTodoStatusParams
            ));
            router.add_route(route!(
                todo::GET_TODO_COMMITS,
                get_todo_commits,
                todo::GetTodoCommitsParams
            ));
            router.add_route(route!(
                todo::SUBMIT_TODO_COMMIT_REVIEW,
                submit_todo_commit_review,
                todo::SubmitTodoCommitReviewParams
            ));
            router.add_route(route!(
                todo::SUBMIT_TODO_REQUIREMENT_REVIEW,
                submit_todo_requirement_review,
                todo::SubmitTodoRequirementReviewParams
            ));
        }
        {
            use dozer_panel_project::capabilities as project;
            router.add_route(route!(
                project::WRITE_MEMORY,
                write_memory,
                project::WriteMemoryParams
            ));
            router.add_route(route!(
                project::LIST_MEMORIES,
                list_memories,
                dozer_capability::NoParams
            ));
            router.add_route(route!(
                project::GET_MEMORY,
                get_memory,
                project::GetMemoryParams
            ));
        }
        {
            use dozer_panel_conversations::capabilities as conversations;
            router.add_route(route!(
                conversations::SUBMIT_SESSION_SUMMARY,
                submit_session_summary,
                conversations::SubmitSessionSummaryParams
            ));
        }
        {
            use dozer_panel_files::capabilities as files;
            router.add_route(route!(
                files::GET_PREVIEW_CONTEXT,
                get_preview_context,
                dozer_capability::NoParams
            ));
            router.add_route(route!(
                files::PREVIEW_NAVIGATE,
                preview_navigate,
                files::PreviewNavigateParams
            ));
            router.add_route(route!(
                files::LOCATE_IN_FILE,
                locate_in_file,
                files::LocateInFileParams
            ));
            router.add_route(route!(
                files::APPLY_PRECISE_EDIT,
                apply_precise_edit,
                files::ApplyPreciseEditParams
            ));
        }
        {
            use dozer_panel_browser::capabilities as browser;
            router.add_route(route!(browser::BROWSER_TARGETS, browser_targets));
            router.add_route(route!(
                browser::BROWSER_TAB_NEW,
                browser_tab_new,
                browser::BrowserV2TabNewParams
            ));
            router.add_route(route!(
                browser::BROWSER_TAB_ACTIVATE,
                browser_tab_activate,
                browser::BrowserV2TabIdParams
            ));
            router.add_route(route!(
                browser::BROWSER_TAB_CLOSE,
                browser_tab_close,
                browser::BrowserV2TabIdParams
            ));
            router.add_route(route!(
                browser::BROWSER_BACK,
                browser_back,
                browser::BrowserV2TargetParams
            ));
            router.add_route(route!(
                browser::BROWSER_FORWARD,
                browser_forward,
                browser::BrowserV2TargetParams
            ));
            router.add_route(route!(
                browser::BROWSER_RELOAD,
                browser_reload,
                browser::BrowserV2TargetParams
            ));
            router.add_route(route!(
                browser::BROWSER_OBSERVE,
                browser_observe,
                browser::BrowserV2ObserveParams
            ));
            router.add_route(route!(
                browser::BROWSER_NAVIGATE,
                browser_navigate,
                browser::BrowserV2NavigateParams
            ));
            router.add_route(route!(
                browser::BROWSER_OPERATION,
                browser_operation,
                browser::BrowserV2OperationParams
            ));
            router.add_route(route!(
                browser::BROWSER_CANCEL,
                browser_cancel,
                browser::BrowserV2OperationParams
            ));
            router.add_route(route!(
                browser::BROWSER_CLICK,
                browser_click,
                browser::BrowserV2ClickParams
            ));
            router.add_route(route!(
                browser::BROWSER_FILL,
                browser_fill,
                browser::BrowserV2FillParams
            ));
            router.add_route(route!(
                browser::BROWSER_HOVER,
                browser_hover,
                browser::BrowserV2HoverParams
            ));
            router.add_route(route!(
                browser::BROWSER_TYPE,
                browser_type,
                browser::BrowserV2TypeParams
            ));
            router.add_route(route!(
                browser::BROWSER_PRESS_KEY,
                browser_press_key,
                browser::BrowserV2PressKeyParams
            ));
            router.add_route(route!(
                browser::BROWSER_CHECK,
                browser_check,
                browser::BrowserV2CheckParams
            ));
            router.add_route(route!(
                browser::BROWSER_SELECT,
                browser_select,
                browser::BrowserV2SelectParams
            ));
            router.add_route(route!(
                browser::BROWSER_SCROLL,
                browser_scroll,
                browser::BrowserV2ScrollParams
            ));
            router.add_route(route!(
                browser::BROWSER_WAIT,
                browser_wait,
                browser::BrowserV2WaitParams
            ));
            router.add_route(route!(
                browser::BROWSER_DRAG,
                browser_drag,
                browser::BrowserV2DragParams
            ));
            router.add_route(route!(
                browser::BROWSER_SCREENSHOT,
                browser_screenshot,
                browser::BrowserV2ScreenshotParams
            ));
            router.add_route(route!(browser::BROWSER_DIALOGS, browser_dialogs));
            router.add_route(route!(
                browser::BROWSER_DIALOG,
                browser_dialog,
                browser::BrowserV2DialogParams
            ));
            router.add_route(route!(
                browser::BROWSER_DIAGNOSTICS,
                browser_diagnostics,
                browser::BrowserV2DiagnosticsParams
            ));
            router.add_route(route!(
                browser::BROWSER_FRAMES,
                browser_frames,
                browser::BrowserV2TargetParams
            ));
            router.add_route(route!(
                browser::BROWSER_UPLOAD,
                browser_upload,
                browser::BrowserV2UploadParams
            ));
            router.add_route(route!(browser::BROWSER_DOWNLOADS, browser_downloads));
            router.add_route(route!(
                browser::BROWSER_CANCEL_DOWNLOAD,
                browser_cancel_download,
                browser::BrowserV2DownloadCancelParams
            ));
        }
        router
    }
}

impl DozerMcpServer {
    /// 兼容旧调用点:全部工具、默认服务器名(`rmcp`,与抽库前 initialize
    /// 应答逐字一致)。
    pub fn new(client: Client, session_id: String) -> Self {
        Self::with_options(client, Some(session_id), McpFeatures::all(), "rmcp".into())
    }

    /// 按特性裁剪路由;`server_name` 只影响 `initialize` 的 serverInfo.name。
    /// 等价于 full profile(保持既有调用点与 Digger 的签名不变)。
    pub fn with_options(
        client: Client,
        session_id: Option<String>,
        features: McpFeatures,
        server_name: String,
    ) -> Self {
        Self::with_profile(
            client,
            session_id,
            features,
            server_name,
            crate::profile::McpProfile::Full,
        )
    }

    /// 按 profile 构造:工具集合 = `features` ∩ `profile.allows`。`daemon` 在
    /// 没有会话时再去掉 `requires_session` 的工具(现为
    /// `submit_session_summary`)。非 `full` 的 profile 下 `locate_in_file` /
    /// `apply_precise_edit` 换成进程内实现(见 [`crate::local_tools`])。
    pub fn with_profile(
        client: Client,
        session_id: Option<String>,
        features: McpFeatures,
        server_name: String,
        profile: crate::profile::McpProfile,
    ) -> Self {
        let hide_session_tools = matches!(
            profile,
            crate::profile::McpProfile::Daemon | crate::profile::McpProfile::GroupChat
        ) && session_id.is_none();
        let enabled: std::collections::HashSet<&str> = features
            .tool_names()
            .into_iter()
            .filter(|name| profile.allows(name))
            .filter(|name| !(hide_session_tools && crate::registry::requires_session(name)))
            .collect();
        let mut tool_router = Self::tool_router();
        for tool in Self::tool_router().list_all() {
            if !enabled.contains(tool.name.as_ref()) {
                tool_router.remove_route(tool.name.as_ref());
            }
        }
        if profile != crate::profile::McpProfile::Full {
            // 同名 add_route 覆盖走 dozerd 的那条;开关关掉的组不补。
            for route in crate::local_tools::local_routes() {
                if enabled.contains(route.name()) {
                    tool_router.add_route(route);
                }
            }
        }
        Self {
            client,
            session_id,
            features,
            tool_router,
            server_name,
            profile,
            cwd: std::env::current_dir()
                .ok()
                .map(|cwd| crate::scope::normalize(&cwd)),
            group_scope: None,
        }
    }

    /// 给 `group-chat` profile 挂上当前群范围并注册 `read_group_messages`;
    /// 其他 profile 原样返回(不注册工具)。
    pub fn with_group_scope(mut self, scope: crate::group_tools::GroupScope) -> Self {
        if self.profile == crate::profile::McpProfile::GroupChat {
            self.group_scope = Some(scope);
            for route in crate::group_tools::routes() {
                self.tool_router.add_route(route);
            }
        }
        self
    }

    pub(crate) fn group_scope(&self) -> Option<crate::group_tools::GroupScope> {
        self.group_scope
    }

    /// 覆盖用于判定项目归属的工作目录(测试用;生产取进程工作目录)。
    pub fn with_cwd(mut self, cwd: Option<std::path::PathBuf>) -> Self {
        self.cwd = cwd.map(|cwd| crate::scope::normalize(&cwd));
        self
    }

    /// 本进程的工作目录(helper 的项目根从它推)。
    pub(crate) fn cwd(&self) -> Option<&std::path::Path> {
        self.cwd.as_deref()
    }

    /// 进程内动态工具(P5 的 `git_log_selection`)发能力请求用。
    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// 当前实例注册的工具(按名字排序),测试与 profile 断言用。
    pub fn registered_tools(&self) -> Vec<rmcp::model::Tool> {
        self.tool_router.list_all()
    }

    /// 测试/进程内查询:给定特性下是否注册了某个工具。
    pub fn has_tool(features: McpFeatures, name: &str) -> bool {
        let server = Self::with_options(
            Client::new(std::path::PathBuf::from("/nonexistent/dozerd.sock")),
            None,
            features,
            "rmcp".into(),
        );
        server.tool_router.get(name).is_some()
    }

    pub async fn browser_targets(&self) -> Result<CallToolResult, McpError> {
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let request = v2_request(
            project_id,
            dozer_core::browser_use::v2::ActionV2::TabList,
            None,
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let mut value = serde_json::to_value(result)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        // The listing says which project these targets belong to, so an agent
        // can check it is driving the project it thinks it is. A project the
        // daemon no longer lists is simply left out.
        let projects = self.client.list_projects().await.unwrap_or_default();
        if let (Some(p), Some(map)) = (
            projects.iter().find(|p| p.id == project_id),
            value.as_object_mut(),
        ) {
            map.insert(
                "project".into(),
                json!({"id": p.id, "name": p.name, "path": p.path}),
            );
        }
        Ok(CallToolResult::structured(value))
    }

    pub async fn browser_tab_new(
        &self,
        Parameters(p): Parameters<BrowserV2TabNewParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let request = v2_request(project_id, ActionV2::TabNew { url: p.url }, None)?;
        self.run_v2_result(request).await
    }

    pub async fn browser_tab_activate(
        &self,
        Parameters(p): Parameters<BrowserV2TabIdParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let target = self.resolve_v2_tab_target(project_id, &p.tab_id).await?;
        let request = v2_request(
            project_id,
            ActionV2::TabActivate { tab_id: p.tab_id },
            Some(target),
        )?;
        self.run_v2_result(request).await
    }

    pub async fn browser_tab_close(
        &self,
        Parameters(p): Parameters<BrowserV2TabIdParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let target = self.resolve_v2_tab_target(project_id, &p.tab_id).await?;
        let request = v2_request(
            project_id,
            ActionV2::TabClose { tab_id: p.tab_id },
            Some(target),
        )?;
        self.run_v2_result(request).await
    }

    pub async fn browser_back(
        &self,
        Parameters(p): Parameters<BrowserV2TargetParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let target = self
            .resolve_v2_target(project_id, p.target_id, p.generation)
            .await?;
        let request = v2_request(project_id, ActionV2::Back, Some(target))?;
        self.run_v2_result(request).await
    }

    pub async fn browser_forward(
        &self,
        Parameters(p): Parameters<BrowserV2TargetParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let target = self
            .resolve_v2_target(project_id, p.target_id, p.generation)
            .await?;
        let request = v2_request(project_id, ActionV2::Forward, Some(target))?;
        self.run_v2_result(request).await
    }

    pub async fn browser_reload(
        &self,
        Parameters(p): Parameters<BrowserV2TargetParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let target = self
            .resolve_v2_target(project_id, p.target_id, p.generation)
            .await?;
        let request = v2_request(project_id, ActionV2::Reload, Some(target))?;
        self.run_v2_result(request).await
    }

    pub async fn browser_observe(
        &self,
        Parameters(p): Parameters<BrowserV2ObserveParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let target = self
            .resolve_v2_target(project_id, p.target_id, p.generation)
            .await?;
        let request = v2_request(
            project_id,
            ActionV2::Observe {
                all_frames: true,
                include_shadow_dom: true,
                page: None,
                visible_only: Some(p.visible_only.unwrap_or(OBSERVE_VISIBLE_ONLY)),
                max_elements: Some(p.max_elements.unwrap_or(OBSERVE_MAX_ELEMENTS)),
                include_accessibility: Some(
                    p.include_accessibility
                        .unwrap_or(OBSERVE_INCLUDE_ACCESSIBILITY),
                ),
                max_text_chars: Some(p.max_text_chars.unwrap_or(OBSERVE_MAX_TEXT_CHARS)),
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_navigate(
        &self,
        Parameters(p): Parameters<BrowserV2NavigateParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let target = self
            .resolve_v2_target(project_id, p.target_id, p.generation)
            .await?;
        let request = v2_request(
            project_id,
            ActionV2::Navigate {
                url: p.url,
                wait: None,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        // A typed browser failure stays a structured result, but it must read as
        // a failed call: a navigation that did not happen is not a success.
        let failed = result.error.is_some();
        let mut out = CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        );
        if failed {
            out.is_error = Some(true);
        }
        Ok(out)
    }

    pub async fn browser_operation(
        &self,
        Parameters(p): Parameters<BrowserV2OperationParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let result = self
            .client
            .query_capability(project_id, &p.operation_id)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let result = dozer_core::browser_capability::from_capability(&result);
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_cancel(
        &self,
        Parameters(p): Parameters<BrowserV2OperationParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let result = self
            .client
            .cancel_capability(project_id, &p.operation_id)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let result = dozer_core::browser_capability::from_capability(&result);
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_click(
        &self,
        Parameters(p): Parameters<BrowserV2ClickParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let locator = input_locator(
            p.css,
            p.element,
            p.role,
            p.name,
            p.label,
            p.locator_text,
            p.exact,
        )?;
        let click_count = p.click_count.unwrap_or(1);
        if !(1..=3).contains(&click_count) {
            return Err(McpError::invalid_params(
                "click_count must be between 1 and 3",
                None,
            ));
        }
        let button = p.button.unwrap_or_else(|| "left".into());
        if !matches!(button.as_str(), "left" | "right" | "middle") {
            return Err(McpError::invalid_params(
                "button must be left, right or middle",
                None,
            ));
        }
        let modifiers = p.modifiers.unwrap_or_default();
        dozer_core::browser_use::v2::modifier_mask(&modifiers)
            .map_err(|message| McpError::invalid_params(message, None))?;
        let (target, frame) = input_target(
            self,
            project_id,
            &locator,
            p.frame,
            p.target_id,
            p.generation,
        )
        .await?;
        let request = v2_request(
            project_id,
            ActionV2::Click {
                target: ActionTargetV2 { frame, locator },
                click_count,
                button: Some(button),
                modifiers,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_fill(
        &self,
        Parameters(p): Parameters<BrowserV2FillParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let locator = input_locator(
            p.css,
            p.element,
            p.role,
            p.name,
            p.label,
            p.locator_text,
            p.exact,
        )?;
        let (target, frame) = input_target(
            self,
            project_id,
            &locator,
            p.frame,
            p.target_id,
            p.generation,
        )
        .await?;
        let request = v2_request(
            project_id,
            ActionV2::Fill {
                target: ActionTargetV2 { frame, locator },
                text: p.text,
                replace: true,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_hover(
        &self,
        Parameters(p): Parameters<BrowserV2HoverParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let locator = input_locator(
            p.css,
            p.element,
            p.role,
            p.name,
            p.label,
            p.locator_text,
            p.exact,
        )?;
        let (target, frame) = input_target(
            self,
            project_id,
            &locator,
            p.frame,
            p.target_id,
            p.generation,
        )
        .await?;
        let request = v2_request(
            project_id,
            ActionV2::Hover {
                target: ActionTargetV2 { frame, locator },
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_type(
        &self,
        Parameters(p): Parameters<BrowserV2TypeParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let locator = input_locator(
            p.css,
            p.element,
            p.role,
            p.name,
            p.label,
            p.locator_text,
            p.exact,
        )?;
        let (target, frame) = input_target(
            self,
            project_id,
            &locator,
            p.frame,
            p.target_id,
            p.generation,
        )
        .await?;
        let request = v2_request(
            project_id,
            ActionV2::Type {
                target: ActionTargetV2 { frame, locator },
                text: p.text,
                submit: p.submit,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_press_key(
        &self,
        Parameters(p): Parameters<BrowserV2PressKeyParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        if p.keys.trim().is_empty() {
            return Err(McpError::invalid_params("keys must not be empty", None));
        }
        let locator = optional_input_locator(
            p.css,
            p.element,
            p.role,
            p.name,
            p.label,
            p.locator_text,
            p.exact,
        )?;
        let (target, action_target) = match locator {
            Some(locator) => {
                let (target, frame) = input_target(
                    self,
                    project_id,
                    &locator,
                    p.frame,
                    p.target_id,
                    p.generation,
                )
                .await?;
                (target, Some(ActionTargetV2 { frame, locator }))
            }
            None => {
                if p.frame.is_some() {
                    return Err(McpError::invalid_params(
                        "frame requires a locator; omit both to press on the page",
                        None,
                    ));
                }
                let target = self
                    .resolve_v2_target(project_id, p.target_id, p.generation)
                    .await?;
                (target, None)
            }
        };
        let request = v2_request(
            project_id,
            ActionV2::PressKey {
                keys: p.keys,
                target: action_target,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_check(
        &self,
        Parameters(p): Parameters<BrowserV2CheckParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let locator = input_locator(
            p.css,
            p.element,
            p.role,
            p.name,
            p.label,
            p.locator_text,
            p.exact,
        )?;
        let (target, frame) = input_target(
            self,
            project_id,
            &locator,
            p.frame,
            p.target_id,
            p.generation,
        )
        .await?;
        let request = v2_request(
            project_id,
            ActionV2::Check {
                target: ActionTargetV2 { frame, locator },
                checked: p.checked,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_select(
        &self,
        Parameters(p): Parameters<BrowserV2SelectParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        if p.values.is_empty() || p.values.iter().any(|value| value.is_empty()) {
            return Err(McpError::invalid_params(
                "values must contain at least one non-empty option value",
                None,
            ));
        }
        let locator = input_locator(
            p.css,
            p.element,
            p.role,
            p.name,
            p.label,
            p.locator_text,
            p.exact,
        )?;
        let (target, frame) = input_target(
            self,
            project_id,
            &locator,
            p.frame,
            p.target_id,
            p.generation,
        )
        .await?;
        let request = v2_request(
            project_id,
            ActionV2::SelectOption {
                target: ActionTargetV2 { frame, locator },
                values: p.values,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_scroll(
        &self,
        Parameters(p): Parameters<BrowserV2ScrollParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        if p.x == 0 && p.y == 0 {
            return Err(McpError::invalid_params(
                "scroll needs a non-zero x or y delta",
                None,
            ));
        }
        let locator = optional_input_locator(
            p.css,
            p.element,
            p.role,
            p.name,
            p.label,
            p.locator_text,
            p.exact,
        )?;
        let (target, action_target) = match locator {
            Some(locator) => {
                let (target, frame) = input_target(
                    self,
                    project_id,
                    &locator,
                    p.frame,
                    p.target_id,
                    p.generation,
                )
                .await?;
                (target, Some(ActionTargetV2 { frame, locator }))
            }
            None => {
                if p.frame.is_some() {
                    return Err(McpError::invalid_params(
                        "frame requires a locator; omit both to scroll the page",
                        None,
                    ));
                }
                let target = self
                    .resolve_v2_target(project_id, p.target_id, p.generation)
                    .await?;
                (target, None)
            }
        };
        let request = v2_request(
            project_id,
            ActionV2::Scroll {
                target: action_target,
                x: p.x,
                y: p.y,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_wait(
        &self,
        Parameters(p): Parameters<BrowserV2WaitParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{
            ActionTargetV2, ActionV2, MAX_COMMAND_TIMEOUT_MS, READ_TIMEOUT_MS, WaitConditionV2,
        };
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let has_locator = p.css.is_some()
            || p.element.is_some()
            || p.role.is_some()
            || p.name.is_some()
            || p.label.is_some()
            || p.locator_text.is_some()
            || p.exact;
        let element_condition = matches!(
            p.condition.as_str(),
            "element_visible" | "element_hidden" | "text_contains"
        );
        match p.condition.as_str() {
            "element_visible" | "element_hidden" | "text_contains" | "url_matches"
            | "document_ready" => {}
            other => {
                return Err(McpError::invalid_params(
                    format!(
                        "unknown condition {other}; use element_visible, element_hidden, text_contains, url_matches or document_ready"
                    ),
                    None,
                ));
            }
        }
        if !element_condition && (has_locator || p.frame.is_some()) {
            return Err(McpError::invalid_params(
                "locator fields and frame only apply to element_visible, element_hidden and text_contains",
                None,
            ));
        }
        if p.condition != "text_contains" && p.text.is_some() {
            return Err(McpError::invalid_params(
                "text only applies to text_contains",
                None,
            ));
        }
        if p.condition != "url_matches" && p.pattern.is_some() {
            return Err(McpError::invalid_params(
                "pattern only applies to url_matches",
                None,
            ));
        }
        if p.condition != "document_ready" && p.state.is_some() {
            return Err(McpError::invalid_params(
                "state only applies to document_ready",
                None,
            ));
        }
        let timeout_ms = p.timeout_ms.unwrap_or(READ_TIMEOUT_MS);
        if timeout_ms == 0 || timeout_ms > MAX_COMMAND_TIMEOUT_MS {
            return Err(McpError::invalid_params(
                format!("timeout_ms must be between 1 and {MAX_COMMAND_TIMEOUT_MS}"),
                None,
            ));
        }
        let (target, condition) = if element_condition {
            if p.element.is_some() {
                return Err(McpError::invalid_params(
                    "wait re-queries the page, so it takes css, role, label or locator_text, not an element ref",
                    None,
                ));
            }
            if !has_locator {
                return Err(McpError::invalid_params(
                    format!(
                        "{} needs a locator (css, role, label or locator_text)",
                        p.condition
                    ),
                    None,
                ));
            }
            let locator = input_locator(
                p.css,
                None,
                p.role,
                p.name,
                p.label,
                p.locator_text,
                p.exact,
            )?;
            let (target, frame) = input_target(
                self,
                project_id,
                &locator,
                p.frame,
                p.target_id,
                p.generation,
            )
            .await?;
            let target_spec = ActionTargetV2 { frame, locator };
            let condition = match p.condition.as_str() {
                "element_visible" => WaitConditionV2::ElementVisible {
                    target: target_spec,
                },
                "element_hidden" => WaitConditionV2::ElementHidden {
                    target: target_spec,
                },
                _ => {
                    let Some(text) = p.text else {
                        return Err(McpError::invalid_params("text_contains needs text", None));
                    };
                    require_locator_text("text", &Some(text.clone()))?;
                    WaitConditionV2::TextContains {
                        target: target_spec,
                        text,
                    }
                }
            };
            (target, condition)
        } else {
            let target = self
                .resolve_v2_target(project_id, p.target_id, p.generation)
                .await?;
            let condition = if p.condition == "url_matches" {
                let Some(pattern) = p.pattern else {
                    return Err(McpError::invalid_params("url_matches needs pattern", None));
                };
                require_locator_text("pattern", &Some(pattern.clone()))?;
                WaitConditionV2::UrlMatches { pattern }
            } else {
                match p.state.as_deref() {
                    Some(state @ ("interactive" | "complete")) => WaitConditionV2::DocumentReady {
                        state: state.into(),
                    },
                    _ => {
                        return Err(McpError::invalid_params(
                            "document_ready needs state interactive or complete",
                            None,
                        ));
                    }
                }
            };
            (target, condition)
        };
        // The condition budget is `timeout_ms`; the request deadline leaves the
        // GUI a little slack to report `timeout` before the daemon expires it.
        let request = v2_request_with(
            project_id,
            ActionV2::Wait {
                condition,
                timeout_ms: Some(timeout_ms),
            },
            Some(target),
            timeout_ms + WAIT_REPLY_SLACK_MS,
            None,
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_drag(
        &self,
        Parameters(p): Parameters<BrowserV2DragParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2, INPUT_TIMEOUT_MS};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let from_locator = input_locator(
            p.from_css,
            p.from_element,
            p.from_role,
            p.from_name,
            p.from_label,
            p.from_locator_text,
            p.from_exact,
        )
        .map_err(|e| McpError::invalid_params(format!("from: {}", e.message), None))?;
        let to_locator = input_locator(
            p.to_css,
            p.to_element,
            p.to_role,
            p.to_name,
            p.to_label,
            p.to_locator_text,
            p.to_exact,
        )
        .map_err(|e| McpError::invalid_params(format!("to: {}", e.message), None))?;
        let (target, frame) = input_target(
            self,
            project_id,
            &from_locator,
            p.frame.clone(),
            p.target_id,
            p.generation,
        )
        .await?;
        // Pin the destination to the same target and frame; an element ref on the
        // other end must agree with them rather than retarget the drag.
        let (to_target, to_frame) = input_target(
            self,
            project_id,
            &to_locator,
            p.frame,
            Some(target.target_id.clone()),
            Some(target.generation),
        )
        .await?;
        if to_target != target || to_frame != frame {
            return Err(McpError::invalid_params(
                "from and to must be in the same target and frame",
                None,
            ));
        }
        let request = v2_request_with(
            project_id,
            ActionV2::Drag {
                from: ActionTargetV2 {
                    frame: frame.clone(),
                    locator: from_locator,
                },
                to: ActionTargetV2 {
                    frame,
                    locator: to_locator,
                },
            },
            Some(target),
            INPUT_TIMEOUT_MS,
            None,
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_screenshot(
        &self,
        Parameters(p): Parameters<BrowserV2ScreenshotParams>,
    ) -> Result<CallToolResult, McpError> {
        use base64::Engine as _;
        use dozer_core::browser_use::v2::{
            ActionV2, CAPTURE_TIMEOUT_MS, CaptureFormatV2, CaptureKindV2, LimitsV2,
            OperationStateV2, READ_TIMEOUT_MS,
        };
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        // `validate` refuses a Screenshot without a target ref, so this is not
        // optional: it is what keeps the capture pinned to a known tab.
        let target = self
            .resolve_v2_target(project_id, p.target_id, p.generation)
            .await?;

        let capture = p.capture.unwrap_or(CaptureKindV2::Viewport);
        let format = p.format.unwrap_or_default();
        let action_target = if capture == CaptureKindV2::Element {
            let Some(css) = p.css.clone() else {
                return Err(McpError::invalid_params(
                    "element capture requires a css selector",
                    None,
                ));
            };
            Some(dozer_core::browser_use::v2::ActionTargetV2 {
                frame: p.frame.clone().unwrap_or_else(|| "main".into()),
                locator: dozer_core::browser_use::v2::LocatorV2::Css { selector: css },
            })
        } else {
            if p.css.is_some() || p.frame.is_some() {
                return Err(McpError::invalid_params(
                    "css/frame only apply to capture=element",
                    None,
                ));
            }
            None
        };
        if format == CaptureFormatV2::Png && p.quality.is_some() {
            return Err(McpError::invalid_params(
                "quality applies to jpeg captures only",
                None,
            ));
        }
        // A full-page capture resizes the widget and waits on a compositor
        // readback, which the read timeout is too tight for.
        let timeout_ms = match capture {
            CaptureKindV2::FullPage => CAPTURE_TIMEOUT_MS,
            _ => READ_TIMEOUT_MS,
        };
        let limits = p.max_bytes.map(|max_bytes| {
            LimitsV2 {
                screenshot_bytes: max_bytes,
                ..LimitsV2::default()
            }
            .clamped()
        });
        let request = v2_request_with(
            project_id,
            ActionV2::Screenshot {
                capture,
                target: action_target,
                format: p.format,
                quality: p.quality,
            },
            Some(target),
            timeout_ms,
            limits,
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        let metadata = serde_json::to_value(&result)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        // A tool-level browser failure (over budget, page not ready, tab closed)
        // stays a successful MCP call carrying the typed error, so the agent can
        // read `error.class` and react. Only transport faults become -32603.
        let Some(captured) = result.capture.clone() else {
            let mut out = CallToolResult::structured(metadata);
            out.is_error = Some(true);
            return Ok(out);
        };
        if result.status != OperationStateV2::Completed {
            let mut out = CallToolResult::structured(metadata);
            out.is_error = Some(true);
            return Ok(out);
        }

        let root = dozer_core::browser_use::v2::artifacts_root(&dozer_core::paths::state_dir());
        let bytes = read_capture_artifact(&root, &captured.artifact, captured.bytes)?;
        let image = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let dimensions = match (captured.width, captured.height) {
            (Some(width), Some(height)) => format!("{width}x{height} "),
            _ => String::new(),
        };
        let summary = format!(
            "Captured {:?} {}{} {} bytes (artifact {})",
            captured.kind,
            dimensions,
            captured.mime,
            bytes.len(),
            captured.artifact
        );
        let mut out = CallToolResult::structured(metadata);
        // `structured()` seeds content[0] with the metadata JSON as a text block.
        // Replace it rather than appending: clients render content in order and
        // some only ever look at content[0], which would show the agent a JSON
        // blob where it expected the picture.
        out.content = vec![
            rmcp::model::ContentBlock::text(summary),
            rmcp::model::ContentBlock::image(image, captured.mime.clone()),
        ];
        Ok(out)
    }

    pub async fn browser_dialogs(&self) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let request = v2_request(project_id, ActionV2::DialogList, None)?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_dialog(
        &self,
        Parameters(p): Parameters<BrowserV2DialogParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let request = v2_request(
            project_id,
            ActionV2::DialogHandle {
                dialog_id: p.dialog_id,
                accept: p.accept,
                prompt_text: p.prompt_text,
            },
            None,
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_diagnostics(
        &self,
        Parameters(p): Parameters<BrowserV2DiagnosticsParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let target = self
            .resolve_v2_target(project_id, p.target_id, p.generation)
            .await?;
        let request = v2_request(
            project_id,
            ActionV2::Diagnostics {
                filter: p.kind,
                page: p.page,
                since_ms: p.since_ms,
                until_ms: p.until_ms,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_frames(
        &self,
        Parameters(p): Parameters<BrowserV2TargetParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let target = self
            .resolve_v2_target(project_id, p.target_id, p.generation)
            .await?;
        let request = v2_request(project_id, ActionV2::FrameList, Some(target))?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_upload(
        &self,
        Parameters(p): Parameters<BrowserV2UploadParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::{ActionTargetV2, ActionV2, LocatorV2};
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let files = self
            .validate_upload_files(project_id, &p.files)
            .await
            .map_err(|message| McpError::invalid_params(message, None))?;
        let target = self
            .resolve_v2_target(project_id, p.target_id, p.generation)
            .await?;
        let request = v2_request(
            project_id,
            ActionV2::Upload {
                target: ActionTargetV2 {
                    frame: "main".into(),
                    locator: LocatorV2::Css { selector: p.css },
                },
                files,
            },
            Some(target),
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_downloads(&self) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let request = v2_request(project_id, ActionV2::DownloadList, None)?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    pub async fn browser_cancel_download(
        &self,
        Parameters(p): Parameters<BrowserV2DownloadCancelParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let (project_id, _) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let request = v2_request(
            project_id,
            ActionV2::DownloadCancel {
                download_id: p.download_id,
            },
            None,
        )?;
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        ))
    }

    /// Upload paths are agent input that becomes a file read by the renderer.
    /// Canonicalize first so `..` and symlink escapes cannot leave the project.
    async fn validate_upload_files(
        &self,
        project_id: i64,
        files: &[String],
    ) -> Result<Vec<String>, String> {
        if files.is_empty() {
            return Err("No files were supplied".into());
        }
        if files.len() > 8 {
            return Err("At most 8 files can be uploaded at once".into());
        }
        let projects = self
            .client
            .list_projects()
            .await
            .map_err(|error| error.to_string())?;
        let root = projects
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| project.path.clone())
            .ok_or_else(|| "The project is not available".to_owned())?;
        let root = std::fs::canonicalize(&root)
            .map_err(|error| format!("Cannot resolve the project root: {error}"))?;
        let mut total = 0u64;
        let mut validated = Vec::with_capacity(files.len());
        for file in files {
            if file.is_empty() || file.len() > 4096 {
                return Err("A file path is empty or too long".into());
            }
            let path = std::path::PathBuf::from(file);
            if !path.is_absolute() {
                return Err(format!("{file} is not an absolute path"));
            }
            let canonical =
                std::fs::canonicalize(&path).map_err(|error| format!("{file}: {error}"))?;
            if !canonical.starts_with(&root) {
                return Err(format!("{file} is outside the project"));
            }
            let metadata =
                std::fs::metadata(&canonical).map_err(|error| format!("{file}: {error}"))?;
            if !metadata.is_file() {
                return Err(format!("{file} is not a regular file"));
            }
            if metadata.len() > 64 * 1024 * 1024 {
                return Err(format!("{file} is larger than 64 MiB"));
            }
            total += metadata.len();
            if total > 128 * 1024 * 1024 {
                return Err("Uploads exceed 128 MiB in total".into());
            }
            validated.push(canonical.to_string_lossy().into_owned());
        }
        Ok(validated)
    }

    async fn resolve_v2_target(
        &self,
        project_id: i64,
        target_id: Option<String>,
        generation: Option<u64>,
    ) -> Result<dozer_core::browser_use::v2::TargetRef, McpError> {
        use dozer_core::browser_use::v2::{ActionV2, TargetRef};
        if target_id.is_some() != generation.is_some() {
            return Err(McpError::invalid_params(
                "pass both target_id and generation, or neither",
                None,
            ));
        }
        if let (Some(target_id), Some(generation)) = (target_id, generation) {
            return Ok(TargetRef {
                target_id,
                generation,
            });
        }
        let list = v2_request(project_id, ActionV2::TabList, None)?;
        let listed = self
            .run_v2(list)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let mut tabs = listed.tabs.unwrap_or_default();
        let active = tabs.iter().position(|tab| tab.active).unwrap_or(0);
        if tabs.is_empty() {
            return Err(McpError::internal_error(
                "No browser target exists in this project",
                None,
            ));
        }
        Ok(tabs.remove(active).target)
    }

    /// The engine target behind a `tab-<n>` id, taken from the live listing.
    ///
    /// `TabActivate`/`TabClose` require a target on the wire, so resolving it
    /// from the same listing the agent read means a stale id fails here instead
    /// of the GUI acting on whichever tab happens to sit at that index.
    async fn resolve_v2_tab_target(
        &self,
        project_id: i64,
        tab_id: &str,
    ) -> Result<dozer_core::browser_use::v2::TargetRef, McpError> {
        use dozer_core::browser_use::v2::ActionV2;
        let list = v2_request(project_id, ActionV2::TabList, None)?;
        let listed = self
            .run_v2(list)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let tabs = listed.tabs.unwrap_or_default();
        match tabs.iter().find(|tab| tab.tab_id == tab_id) {
            Some(tab) => Ok(tab.target.clone()),
            None => {
                let known = tabs
                    .iter()
                    .map(|tab| tab.tab_id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(McpError::invalid_params(
                    format!(
                        "unknown tab_id {tab_id}; live tabs in this project: [{}]",
                        if known.is_empty() { "none" } else { &known }
                    ),
                    None,
                ))
            }
        }
    }

    /// Fire one v2 request through the generic capability wire and return the
    /// engine's typed answer.
    ///
    /// The local `validate` keeps the old fast failure (a malformed or already
    /// expired request never touches dozerd); a typed browser failure is still
    /// an `Ok` result, exactly like the old `Client::run_browser_v2`.
    async fn run_v2(
        &self,
        request: dozer_core::browser_use::v2::BrowserRequestV2,
    ) -> anyhow::Result<dozer_core::browser_use::v2::BrowserResultV2> {
        use dozer_core::browser_use::v2::{
            BrowserErrorV2, BrowserResultV2, ErrorClassV2, OperationStateV2,
        };
        let now = dozer_core::browser_use::now_ms();
        if let Err(error) = request.validate(now) {
            return Ok(BrowserResultV2::failure(
                &request,
                OperationStateV2::Failed,
                error,
            ));
        }
        let Some(project_id) = dozer_core::browser_capability::project_id(&request) else {
            return Ok(BrowserResultV2::failure(
                &request,
                OperationStateV2::Failed,
                BrowserErrorV2::new(
                    ErrorClassV2::ProjectUnavailable,
                    "Global browser scope is not addressable from a project session",
                ),
            ));
        };
        let capability =
            dozer_core::browser_capability::to_capability_request(&request, project_id);
        let result = self.client.run_capability(capability).await?;
        Ok(dozer_core::browser_capability::browser_result(
            &result, &request,
        ))
    }

    /// Fire one v2 request and report the engine's answer as this tool call's
    /// result. A typed browser failure still carries the structured result but
    /// reads as a failed call: a tab that was not switched is not a success.
    async fn run_v2_result(
        &self,
        request: dozer_core::browser_use::v2::BrowserRequestV2,
    ) -> Result<CallToolResult, McpError> {
        let result = self
            .run_v2(request)
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let failed = result.error.is_some();
        let mut out = CallToolResult::structured(
            serde_json::to_value(result)
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        );
        if failed {
            out.is_error = Some(true);
        }
        Ok(out)
    }

    fn session_id(&self) -> Result<&str, McpError> {
        self.session_id.as_deref().ok_or_else(|| {
            McpError::internal_error("当前会话没有 session id(安静模式不应调用工具)", None)
        })
    }

    /// `pub` 是为了让 `tests/*.rs`(外部 crate)能直接调真正的 tool 方法、
    /// 断言它拼出来的 JSON 形状,而不是只测绕开 JSON 的
    /// `fetch_context_for_test`。
    pub async fn get_preview_context(
        &self,
        Parameters(NoParams {}): Parameters<NoParams>,
    ) -> Result<CallToolResult, McpError> {
        match self.fetch_context().await {
            Ok(context) => {
                let value = match context {
                    Some(ctx) => json!({
                        "path": ctx.path,
                        "start_line": ctx.start_line,
                        "start_col": ctx.start_col,
                        "end_line": ctx.end_line,
                        "end_col": ctx.end_col,
                        "has_selection": ctx.has_selection,
                        // 新鲜度:这份上下文是什么时候推上来的(Unix 毫秒)。
                        // dozerd 可能比 GUI 活得久,调用方得能自己判断陈旧。
                        "updated_at_ms": ctx.updated_at_ms,
                        // Phase B 扩展:revision/mode/只读/选区文本(有上限)与
                        // 可见行范围;后端不提供时为 null。
                        "revision": ctx.revision,
                        "mode": ctx.mode,
                        "read_only": ctx.read_only,
                        "selected_text": ctx.selected_text,
                        "visible_start_line": ctx.visible_start_line,
                        "visible_end_line": ctx.visible_end_line,
                        "tabular": ctx.tabular,
                        "reason": null,
                    }),
                    None => json!({
                        "path": null,
                        "start_line": null,
                        "start_col": null,
                        "end_line": null,
                        "end_col": null,
                        "has_selection": null,
                        "updated_at_ms": null,
                        "revision": null,
                        "mode": null,
                        "read_only": null,
                        "selected_text": null,
                        "visible_start_line": null,
                        "visible_end_line": null,
                        "tabular": null,
                        "reason": "no_active_preview",
                    }),
                };
                Ok(CallToolResult::structured(value))
            }
            Err(e) => Err(McpError::internal_error(format!("{e}"), None)),
        }
    }

    pub async fn preview_navigate(
        &self,
        Parameters(p): Parameters<PreviewNavigateParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let action = match (p.end_line, p.end_column) {
            (Some(end_line), Some(end_column)) => PreviewCommandAction::Select {
                start_line: p.line,
                start_column: p.column,
                end_line,
                end_column,
            },
            _ => PreviewCommandAction::Reveal {
                line: p.line,
                column: p.column,
            },
        };
        let request_id = format!("nav-{}", uuid::Uuid::new_v4());
        let command = PreviewCommand {
            request_id,
            project_id,
            target: PreviewCommandTarget::Path { path: p.path },
            action,
            expected_revision: None,
        };
        // P3: the capability bus carries this command; the daemon routes it to
        // a GUI provider. The reply JSON is the same `PreviewCommandOutcome`
        // shape as before (including the `timeout` fallback).
        let request = CapabilityRequest {
            request_id: command.request_id.clone(),
            project_id,
            capability: "preview_navigate".into(),
            args: serde_json::to_value(&command)
                .map_err(|e| McpError::internal_error(format!("{e}"), None))?,
            deadline_ms: dozer_core::browser_use::now_ms()
                .saturating_add(dozer_core::protocol::PREVIEW_COMMAND_TIMEOUT_MS),
            concurrency: CapabilityConcurrency::Parallel,
            mutating: false,
            actor: None,
        };
        let result = self
            .client
            .run_capability(request)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let value = match result.status {
            CapabilityStatus::Ok => result
                .value
                .ok_or_else(|| McpError::internal_error("预览命令结果缺少内容", None))?,
            CapabilityStatus::Failed => {
                let (class, message) = match result.error {
                    Some(error) => (error.class, error.message),
                    None => (
                        CapabilityErrorClass::Internal,
                        "预览命令失败(无错误详情)".into(),
                    ),
                };
                match class {
                    // O1/P3: a provider that is offline, the project not open,
                    // a timeout or a lost provider all keep the old timeout
                    // shape; `provider_unavailable` as a new class is left for
                    // the browser migration (P4).
                    CapabilityErrorClass::ProviderUnavailable
                    | CapabilityErrorClass::ProjectUnavailable
                    | CapabilityErrorClass::Timeout
                    | CapabilityErrorClass::UnknownAfterDispatch
                    | CapabilityErrorClass::Cancelled => json!({
                        "status": "timeout",
                        "request_id": command.request_id,
                    }),
                    CapabilityErrorClass::InvalidParams
                    | CapabilityErrorClass::Internal
                    | CapabilityErrorClass::Denied
                    | CapabilityErrorClass::ApprovalTimeout => {
                        return Err(McpError::internal_error(message, None));
                    }
                }
            }
            CapabilityStatus::Running => {
                return Err(McpError::internal_error(
                    format!("重复的 request_id: {}", command.request_id),
                    None,
                ));
            }
        };
        Ok(CallToolResult::structured(value))
    }

    pub async fn submit_session_summary(
        &self,
        Parameters(SubmitSessionSummaryParams { title, summary }): Parameters<
            SubmitSessionSummaryParams,
        >,
    ) -> Result<CallToolResult, McpError> {
        let title = truncate_chars(title, SUMMARY_TITLE_MAX_CHARS);
        let summary = truncate_chars(summary, SUMMARY_TEXT_MAX_CHARS);
        self.session_id()?;
        let scope = self
            .resolve_scope()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        // 工作目录改判了项目又找不到该目录下的会话时,宁可不记,也不记到别的会话头上。
        let session_id = scope.session_id.ok_or_else(|| {
            McpError::internal_error(
                "找不到本 agent 所在的 Dozer 会话(它的工作目录属于另一个项目);请在该项目的 Dozer 终端里重新启动 agent",
                None,
            )
        })?;
        self.client
            .record_session_summary(&session_id, &title, &summary)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(json!({ "recorded": true })))
    }

    pub async fn list_todos(
        &self,
        Parameters(params): Parameters<dozer_panel_todo::capabilities::ListTodosParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let todos = self
            .client
            .list_todos(project_id)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let (selected, total) = select_todos(&todos, &params);
        let returned = selected.len();
        let categories = if params.brief {
            Vec::new()
        } else {
            self.client
                .list_categories(project_id)
                .await
                .map_err(|e| McpError::internal_error(format!("{e}"), None))?
        };
        let value = json!(
            selected
                .into_iter()
                .map(|t| todo_entry(t, &categories, params.brief))
                .collect::<Vec<_>>()
        );
        Ok(CallToolResult::structured(json!({
            "todos": value,
            "total": total,
            "truncated": returned < total,
        })))
    }

    pub async fn add_todo(
        &self,
        Parameters(AddTodoParams {
            text,
            category_id,
            user_requested,
        }): Parameters<AddTodoParams>,
    ) -> Result<CallToolResult, McpError> {
        require_text(&text)?;
        let (project_id, actor) = self
            .resolve_project_and_actor()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        // daemon 不校验分类归属,在这里挡掉。
        if let Some(category) = category_id {
            let own = self
                .client
                .list_categories(project_id)
                .await
                .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
            if !own.iter().any(|c| c.id == category) {
                return Err(McpError::invalid_params(
                    format!(
                        "分类 {category} 不属于当前项目(或不存在);先用 list_todo_categories 查看"
                    ),
                    None,
                ));
            }
        }
        let todo = self
            .client
            .add_todo_from_agent(project_id, &text, &actor, category_id, user_requested)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(todo_json(&todo)))
    }

    pub async fn list_todo_categories(
        &self,
        Parameters(NoParams {}): Parameters<NoParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let categories = self
            .client
            .list_categories(project_id)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let value = json!(categories.iter().map(category_json).collect::<Vec<_>>());
        Ok(CallToolResult::structured(json!({ "categories": value })))
    }

    pub async fn add_todo_category(
        &self,
        Parameters(AddTodoCategoryParams { name, parent_id }): Parameters<AddTodoCategoryParams>,
    ) -> Result<CallToolResult, McpError> {
        require_text(&name)?;
        let name = name.trim();
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        // daemon 不校验父节点归属与重名,在这里挡掉。
        let existing = self
            .client
            .list_categories(project_id)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        if let Some(parent) = parent_id.filter(|p| !existing.iter().any(|c| c.id == *p)) {
            return Err(McpError::invalid_params(
                format!("父分类 {parent} 不属于当前项目(或不存在);先用 list_todo_categories 查看"),
                None,
            ));
        }
        if let Some(same) = existing
            .iter()
            .find(|c| c.parent_id == parent_id && c.name == name)
        {
            return Err(McpError::invalid_params(
                format!("同级分类「{name}」已存在(id {})", same.id),
                None,
            ));
        }
        let category = self
            .client
            .add_category(project_id, parent_id, name)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(category_json(&category)))
    }

    pub async fn set_todo_category(
        &self,
        Parameters(SetTodoCategoryParams { id, category_id }): Parameters<SetTodoCategoryParams>,
    ) -> Result<CallToolResult, McpError> {
        self.require_own_todo(id).await?;
        // 分类是否属于任务所在项目由 daemon 校验。
        let todo = self
            .client
            .set_todo_category(id, category_id)
            .await
            .map_err(|e| McpError::invalid_params(format!("{e}"), None))?;
        Ok(CallToolResult::structured(todo_json(&todo)))
    }

    pub async fn set_todo_status(
        &self,
        Parameters(SetTodoStatusParams { id, status, note }): Parameters<SetTodoStatusParams>,
    ) -> Result<CallToolResult, McpError> {
        self.require_own_todo(id).await?;
        let (_, actor) = self
            .resolve_project_and_actor()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let status = match status {
            AgentTodoStatus::InProgress => TodoStoredStatus::InProgress,
            AgentTodoStatus::Review => TodoStoredStatus::Review,
            AgentTodoStatus::Blocked => TodoStoredStatus::Blocked,
        };
        let note = note.as_deref().map(str::trim).filter(|n| !n.is_empty());
        require_note(status, note)?;
        // 记不到会话只是少了工作时段里的会话信息,不挡状态修改。
        let session_id = self.session_for_record().await;
        let todo = self
            .client
            .set_todo_status_noted(id, status, &actor, note, session_id.as_deref())
            .await
            .map_err(|e| McpError::invalid_params(format!("{e}"), None))?;
        // 旧 dozerd 会忽略 note 字段:说清楚,免得结果悄悄丢掉。
        if !note_was_saved(status, note, todo.note.as_deref()) {
            return Err(McpError::internal_error(
                "状态已改,但 note 没有写入:dozerd 版本较旧,请让用户重启 dozerd".to_string(),
                None,
            ));
        }
        let mut ack = todo_ack(&todo);
        if status == TodoStoredStatus::InProgress && note.is_some() {
            ack["note_saved"] = json!(false);
            ack["message"] = json!("进行中不保存 note;受阻或待验收时再写");
        }
        Ok(CallToolResult::structured(ack))
    }

    pub async fn toggle_todo(
        &self,
        Parameters(ToggleTodoParams { id, done }): Parameters<ToggleTodoParams>,
    ) -> Result<CallToolResult, McpError> {
        self.require_own_todo(id).await?;
        let (_, actor) = self
            .resolve_project_and_actor()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let todo = self
            .client
            .toggle_todo_as(id, done, &actor)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(todo_json(&todo)))
    }

    pub async fn edit_todo_text(
        &self,
        Parameters(EditTodoTextParams { id, text }): Parameters<EditTodoTextParams>,
    ) -> Result<CallToolResult, McpError> {
        require_text(&text)?;
        self.require_own_todo(id).await?;
        let (_, actor) = self
            .resolve_project_and_actor()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let todo = self
            .client
            .edit_todo_text_as(id, &text, &actor)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(todo_ack(&todo)))
    }

    pub async fn write_memory(
        &self,
        Parameters(WriteMemoryParams {
            title,
            body,
            kind,
            description,
        }): Parameters<WriteMemoryParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, actor) = self
            .resolve_project_and_actor()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let detail = self
            .client
            .write_memory(
                project_id,
                dozer_model::MemoryWrite {
                    title,
                    kind: kind.clone(),
                    description: description.clone(),
                    body: body.clone(),
                    actor,
                    expected_ms: None,
                },
            )
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        // 改已确认条目时正文不动,提交的内容落在待审修订里。只看有没有修订
        // 不够:本次若与现正文相同,挂着的是更早那次的修订。
        let proposed = detail
            .revision
            .as_ref()
            .is_some_and(|r| r.kind == kind && r.description == description && r.body == body);
        let mut value = json!({
            "id": detail.id,
            "title": detail.title,
            "kind": detail.kind,
            "description": detail.description,
            "updated_by": detail.updated_by,
            "review_state": detail.review_state,
        });
        if proposed {
            value["note"] = json!("该条目已确认,本次修改作为修订提交,待用户确认");
        }
        Ok(CallToolResult::structured(value))
    }

    pub async fn list_memories(
        &self,
        Parameters(NoParams {}): Parameters<NoParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let memories = self
            .client
            .list_memories(project_id, false)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let value = json!(
            memories
                .into_iter()
                .filter(|m| m.visible_to_agents())
                .map(|m| json!({
                    "id": m.id,
                    "title": m.title,
                    "kind": m.kind,
                    "description": m.description,
                    "updated_by": m.updated_by,
                    "review_state": m.review_state,
                }))
                .collect::<Vec<_>>()
        );
        Ok(CallToolResult::structured(json!({ "memories": value })))
    }

    pub async fn get_memory(
        &self,
        Parameters(GetMemoryParams { title_or_id }): Parameters<GetMemoryParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        // id 和标题都只在可见条目里找:不可见的条目与不存在的得到同一个错误。
        let numeric = title_or_id.parse::<i64>().ok();
        let not_found = || {
            let message = match numeric {
                Some(id) => format!("记忆不存在: id={id}"),
                None => format!("未找到标题为 {title_or_id} 的记忆"),
            };
            McpError::internal_error(message, None)
        };
        let id = self
            .client
            .list_memories(project_id, false)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?
            .into_iter()
            .filter(|m| m.visible_to_agents())
            .find(|m| match numeric {
                Some(id) => m.id == id,
                None => m.title == title_or_id,
            })
            .ok_or_else(not_found)?
            .id;
        let detail = self
            .client
            .get_memory(project_id, id, false)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        // 列出与读取之间状态可能变了。
        if !dozer_model::visible_to_agents(detail.review_state, detail.source) {
            return Err(not_found());
        }
        Ok(CallToolResult::structured(json!({
            "id": detail.id,
            "title": detail.title,
            "kind": detail.kind,
            "description": detail.description,
            "body": detail.body,
            "updated_by": detail.updated_by,
            "review_state": detail.review_state,
            "history": detail.history.iter().map(|h| json!({
                "changed_ms": h.changed_ms,
                "changed_by": h.changed_by,
                "change_kind": h.change_kind,
            })).collect::<Vec<_>>(),
        })))
    }

    pub async fn locate_in_file(
        &self,
        Parameters(LocateInFileParams { path, query }): Parameters<LocateInFileParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let (matches, complete, limit_reason, revision) = match self
            .client
            .locate_in_file_v2(project_id, &path, &query)
            .await
        {
            Ok(report) => (
                report.matches,
                report.complete,
                report.limit_reason,
                report.revision,
            ),
            Err(_) => {
                // 旧 daemon 不认识 V2:退回旧接口,并明确按“完整列表”处理。
                let matches = self
                    .client
                    .locate_in_file(project_id, &path, &query)
                    .await
                    .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
                (matches, true, None, None)
            }
        };
        let value = json!(
            matches
                .into_iter()
                .map(|m| json!({
                    "start_line": m.start_line,
                    "start_col": m.start_col,
                    "end_line": m.end_line,
                    "end_col": m.end_col,
                    "context": m.context,
                }))
                .collect::<Vec<_>>()
        );
        Ok(CallToolResult::structured(json!({
            "matches": value,
            "complete": complete,
            "limit_reason": limit_reason,
            "revision": revision,
        })))
    }

    pub async fn apply_precise_edit(
        &self,
        Parameters(ApplyPreciseEditParams {
            path,
            start_line,
            start_col,
            end_line,
            end_col,
            expected_text,
            new_text,
            summary,
        }): Parameters<ApplyPreciseEditParams>,
    ) -> Result<CallToolResult, McpError> {
        self.session_id()?;
        let scope = self
            .resolve_scope()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let (project_id, agent) = (scope.project_id, scope.agent);
        let outcome = self
            .client
            .apply_precise_edit(&dozer_client::PreciseEditRequest {
                project_id,
                path: &path,
                start_line,
                start_col,
                end_line,
                end_col,
                expected_text: &expected_text,
                new_text: &new_text,
                summary: &summary,
                actor: agent.label(),
                session_id: scope.session_id.as_deref().unwrap_or(""),
            })
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let value = match outcome {
            dozer_core::protocol::MutationOutcome::Applied {
                new_start_line,
                new_start_col,
                new_end_line,
                new_end_col,
                history_id,
            } => json!({
                "kind": "applied",
                "new_start_line": new_start_line,
                "new_start_col": new_start_col,
                "new_end_line": new_end_line,
                "new_end_col": new_end_col,
                "history_id": history_id,
            }),
            dozer_core::protocol::MutationOutcome::Conflict { actual_text } => json!({
                "kind": "conflict",
                "actual_text": actual_text,
            }),
            dozer_core::protocol::MutationOutcome::NotFound => json!({ "kind": "not_found" }),
            dozer_core::protocol::MutationOutcome::PathOutOfBounds => {
                json!({ "kind": "path_out_of_bounds" })
            }
            dozer_core::protocol::MutationOutcome::Unwritable { reason } => json!({
                "kind": "unwritable",
                "reason": reason,
            }),
        };
        Ok(CallToolResult::structured(value))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DozerMcpServer {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        let mut info = rmcp::model::ServerConfig::new(
            rmcp::model::ServerCapabilities::builder()
                .enable_tools()
                .build(),
        );
        info.server_info.name = self.server_name.clone();
        // 看实际注册的工具,而不只看特性开关:`helper`/`daemon` 开着 browser
        // 特性也没有这些工具,不能给 agent 一份指向不存在工具的指引。
        let tool_names: Vec<_> = self
            .tool_router
            .list_all()
            .iter()
            .map(|tool| tool.name.to_string())
            .collect();
        let has_browser_tools = tool_names.iter().any(|name| name.starts_with("browser_"));
        let has_todo_tools = tool_names.iter().any(|name| name == "add_todo");
        let mut sections: Vec<&str> = Vec::new();
        if has_todo_tools {
            sections.push(crate::instructions::TODO_PLAYBOOK);
        }
        if tool_names.iter().any(|name| name == "write_memory") {
            sections.push(crate::instructions::MEMORY_PLAYBOOK);
        }
        if self.features.browser && has_browser_tools {
            // The per-tool descriptions cannot explain the workflow between the
            // tools; the playbook is only shipped when the browser tools are.
            sections.push(crate::instructions::BROWSER_PLAYBOOK);
        }
        if tool_names.iter().any(|name| name == "ssh_list_hosts") {
            sections.push(crate::instructions::SSH_PLAYBOOK);
        }
        if !sections.is_empty() {
            info.instructions = Some(sections.join("\n"));
        }
        info
    }
}

impl DozerMcpServer {
    /// 会话/项目解析 + 查询预览上下文的裸逻辑,不依赖任何 MCP 类型,供
    /// `#[tool]` 方法体和测试共用,避免同一段逻辑写两份。
    async fn fetch_context(&self) -> anyhow::Result<Option<PreviewContext>> {
        let scope = self.resolve_scope().await?;
        self.client
            .get_preview_context(scope.project_id)
            .await
            .map_err(|e| anyhow::anyhow!("查询预览上下文失败: {e}"))
    }

    /// 任务必须属于本会话所在的项目:agent 只能改自己项目的待办,
    /// 用别的项目(或不存在)的 id 一律拒绝,什么都不写。
    async fn require_own_todo(&self, id: i64) -> Result<(), McpError> {
        self.own_todo(id).await.map(|_| ())
    }

    /// 本项目里的这条任务,连同项目 id。
    async fn own_todo(&self, id: i64) -> Result<(i64, dozer_core::protocol::TodoInfo), McpError> {
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let own = self
            .client
            .list_todos(project_id)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        own.into_iter()
            .find(|t| t.id == id)
            .map(|todo| (project_id, todo))
            .ok_or_else(|| {
                McpError::invalid_params(
                    format!(
                        "任务 {id} 不属于当前项目(或不存在);先用 list_todos 查看本项目的任务 id"
                    ),
                    None,
                )
            })
    }

    /// 写记录时记哪个会话。面板派发的执行不在会话列表里,按工作目录归属会借到
    /// 同目录的另一个会话:直接用它自己的 id。
    async fn session_for_record(&self) -> Option<String> {
        match self.session_id.as_deref() {
            Some(id) if dozer_core::protocol::is_dispatch_session(id) => Some(id.to_string()),
            _ => self.resolve_scope().await.ok().and_then(|s| s.session_id),
        }
    }

    async fn project_dir(&self, project_id: i64) -> Result<std::path::PathBuf, McpError> {
        self.client
            .list_projects()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?
            .into_iter()
            .find(|p| p.id == project_id)
            .map(|p| p.path.into())
            .ok_or_else(|| McpError::internal_error("找不到任务所在的项目".to_string(), None))
    }

    /// 认定一条任务相关提交所需的数据。
    async fn task_commits(
        &self,
        project_id: i64,
        todo: dozer_core::protocol::TodoInfo,
    ) -> Result<crate::todo_review::TaskCommits, McpError> {
        let id = todo.id;
        Ok(crate::todo_review::TaskCommits {
            todo_id: id,
            created_ms: todo.created_ms,
            text: todo.text,
            intervals: self
                .client
                .list_todo_work_intervals(id)
                .await
                .map_err(review_daemon_error)?,
            reviews: self
                .client
                .list_commit_reviews(project_id, Some(id))
                .await
                .map_err(review_daemon_error)?,
            now_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
        })
    }

    pub async fn get_todo_commits(
        &self,
        Parameters(dozer_panel_todo::capabilities::GetTodoCommitsParams { id }): Parameters<
            dozer_panel_todo::capabilities::GetTodoCommitsParams,
        >,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, todo) = self.own_todo(id).await?;
        let dir = self.project_dir(project_id).await?;
        let task = self.task_commits(project_id, todo).await?;
        let value = tokio::task::spawn_blocking(move || crate::todo_review::read(&dir, task))
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?
            .map_err(|e| McpError::internal_error(e, None))?;
        Ok(CallToolResult::structured(value))
    }

    pub async fn submit_todo_commit_review(
        &self,
        Parameters(dozer_panel_todo::capabilities::SubmitTodoCommitReviewParams { id, reviews }): Parameters<dozer_panel_todo::capabilities::SubmitTodoCommitReviewParams>,
    ) -> Result<CallToolResult, McpError> {
        let (project_id, todo) = self.own_todo(id).await?;
        if reviews.is_empty() || reviews.len() > MAX_REVIEWS {
            return Err(McpError::invalid_params(
                format!("reviews 要有 1 到 {MAX_REVIEWS} 条"),
                None,
            ));
        }
        let dir = self.project_dir(project_id).await?;
        let created_ms = todo.created_ms;
        let candidates =
            tokio::task::spawn_blocking(move || crate::todo_review::candidates(&dir, created_ms))
                .await
                .map_err(|e| McpError::internal_error(format!("{e}"), None))?
                .map_err(|e| McpError::internal_error(e, None))?;
        let mut verdicts = Vec::with_capacity(reviews.len());
        for review in reviews {
            let sha = review.commit.to_ascii_lowercase();
            if !candidates.iter().any(|c| c.sha == sha) {
                return Err(McpError::invalid_params(
                    format!(
                        "提交 {} 不在可复核范围内:要给 40 位完整提交号,且是本地分支上任务创建之后的非合并提交(rebase 过的请重新读取)。整批未保存。",
                        review.commit
                    ),
                    None,
                ));
            }
            verdicts.push(dozer_model::CommitVerdict {
                sha,
                belongs: review.belongs,
                reason: review.reason,
            });
        }
        let (_, actor) = self
            .resolve_project_and_actor()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let session_id = self.session_for_record().await;
        let saved = self
            .client
            .save_commit_reviews(id, verdicts, &actor, session_id.as_deref())
            .await
            .map_err(review_daemon_error)?;
        Ok(CallToolResult::structured(json!({ "saved": saved.len() })))
    }

    pub async fn submit_todo_requirement_review(
        &self,
        Parameters(dozer_panel_todo::capabilities::SubmitTodoRequirementReviewParams {
            id,
            items,
        }): Parameters<dozer_panel_todo::capabilities::SubmitTodoRequirementReviewParams>,
    ) -> Result<CallToolResult, McpError> {
        use dozer_model::RequirementVerdict;
        use dozer_panel_todo::capabilities::VerdictInput;
        let (project_id, todo) = self.own_todo(id).await?;
        let items: Vec<_> = items
            .into_iter()
            .map(|item| dozer_model::RequirementItem {
                requirement: item.requirement,
                verdict: match item.verdict {
                    VerdictInput::Met => RequirementVerdict::Met,
                    VerdictInput::Unmet => RequirementVerdict::Unmet,
                    VerdictInput::Unclear => RequirementVerdict::Unclear,
                },
                reason: item.reason,
            })
            .collect();
        let count = items.len();
        let dir = self.project_dir(project_id).await?;
        let task = self.task_commits(project_id, todo).await?;
        let commits =
            tokio::task::spawn_blocking(move || crate::todo_review::owned_commits(&dir, task))
                .await
                .map_err(|e| McpError::internal_error(format!("{e}"), None))?
                .map_err(|e| McpError::internal_error(e, None))?;
        let (_, actor) = self
            .resolve_project_and_actor()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let session_id = self.session_for_record().await;
        let saved = self
            .client
            .save_requirement_review(id, items, commits, &actor, session_id.as_deref())
            .await
            .map_err(review_daemon_error)?;
        let self_review = saved.first().is_some_and(|r| r.self_review);
        Ok(CallToolResult::structured(
            json!({ "saved": count, "self_review": self_review }),
        ))
    }

    /// session_id → (project_id, agent) 的解析逻辑。`agent` 用于
    /// `write_memory` 的 `actor` 归属;`list_todos`/`add_todo` 等既有
    /// 调用方不需要 `agent`,解构时用 `_` 丢弃即可。
    pub(crate) async fn resolve_project_and_agent(
        &self,
    ) -> anyhow::Result<(i64, dozer_core::protocol::AgentKind)> {
        let scope = self.resolve_scope().await?;
        Ok((scope.project_id, scope.agent))
    }

    /// session_id → (project_id, 写入的 actor)。外部渠道(进程里没有会话)
    /// 标成 `"external"`,内部渠道与今天一致(spec §7.6)。
    pub(crate) async fn resolve_project_and_actor(&self) -> anyhow::Result<(i64, String)> {
        let scope = self.resolve_scope().await?;
        let dispatched = self
            .session_id
            .as_deref()
            .filter(|id| dozer_core::protocol::is_dispatch_session(id));
        let actor = if let Some(id) = dispatched {
            self.dispatch_actor(id).await
        } else if scope.channel == crate::scope::Channel::External {
            "external".to_string()
        } else {
            scope.agent.label().to_string()
        };
        Ok((scope.project_id, actor))
    }

    /// 派发执行的 agent 名:按工作目录归属会借到别的会话的,只认派发时记在
    /// 那条任务工作时段上的;查不到记 `unknown`。
    async fn dispatch_actor(&self, session_id: &str) -> String {
        let intervals = match dozer_core::protocol::dispatch_todo_id(session_id) {
            Some(todo_id) => self.client.list_todo_work_intervals(todo_id).await,
            None => Ok(Vec::new()),
        };
        intervals
            .unwrap_or_default()
            .into_iter()
            .rev()
            .filter(|i| i.session_id.as_deref() == Some(session_id))
            .find_map(|i| i.agent)
            .unwrap_or_else(|| "unknown".into())
    }

    /// 环境变量会话 + 工作目录 → 本次调用的归属(规则见 [`crate::scope`])。
    ///
    /// `daemon` 且没有会话时按工作目录解析项目;别的 profile 缺会话仍是旧报错。
    async fn resolve_scope(&self) -> anyhow::Result<crate::scope::Scope> {
        let Some(session_id) = self.session_id.as_deref() else {
            if matches!(
                self.profile,
                crate::profile::McpProfile::Daemon | crate::profile::McpProfile::GroupChat
            ) {
                let projects = self
                    .client
                    .list_projects()
                    .await
                    .map_err(|e| self.scope_connection_error(e))?;
                return crate::scope::resolve_external(&projects, self.cwd.as_deref());
            }
            return Err(anyhow::anyhow!("当前会话没有 session id"));
        };
        let sessions = self
            .client
            .list()
            .await
            .map_err(|e| self.scope_connection_error(e))?;
        let projects = self.client.list_projects().await.unwrap_or_default();
        let env_session = sessions.iter().find(|s| s.id == session_id);
        crate::scope::resolve(env_session, &sessions, &projects, self.cwd.as_deref())
    }

    /// 连 dozerd 失败的统一文案:确实连不上(没在跑)时说清怎么处理,
    /// 其余错误保留原文。所有经 `resolve_scope` 的工具都走这一处。
    fn scope_connection_error(&self, error: anyhow::Error) -> anyhow::Error {
        if is_daemon_down(&error) {
            daemon_down_message(self.client.socket_path())
        } else {
            anyhow::anyhow!("连接 dozerd 失败: {error}")
        }
    }

    /// 测试专用入口：绕开 MCP `Parameters`/`CallToolResult` 包装，直接跑
    /// 会话解析 + 查询逻辑。`#[cfg(test)]` 在这里不适用——`tests/*.rs`
    /// 作为外部 crate 链接 lib target 时不会带 `cfg(test)`，加了反而会
    /// 让集成测试看不到这个方法，所以保持普通 `pub`。
    pub async fn fetch_context_for_test(&self) -> anyhow::Result<Option<PreviewContext>> {
        self.fetch_context().await
    }
}

/// 任务文字不能为空,也不能只有空白;有内容的文字原样保存,不替 agent 改写。
fn require_text(text: &str) -> Result<(), McpError> {
    if text.trim().is_empty() {
        Err(McpError::invalid_params("任务文字不能为空", None))
    } else {
        Ok(())
    }
}

/// Empty strings are not a "missing" locator: the page script treats `""` as a
/// match-all for text, drops the name check, and can click or fill an element
/// the caller never named. Reject them before dispatch.
/// Extra request budget over a wait's own `timeout_ms`, so the GUI reports
/// `timeout` before the daemon's expiry path does.
const WAIT_REPLY_SLACK_MS: u64 = 2_000;

fn require_locator_text(field: &str, value: &Option<String>) -> Result<(), McpError> {
    if value
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        Err(McpError::invalid_params(
            format!("{field} must not be empty or whitespace"),
            None,
        ))
    } else {
        Ok(())
    }
}

/// Map the MCP flat locator fields onto the single v2 locator. Exactly one
/// selector form is allowed; `name` only refines `role`.
fn input_locator(
    css: Option<String>,
    element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    role: Option<String>,
    name: Option<String>,
    label: Option<String>,
    locator_text: Option<String>,
    exact: bool,
) -> Result<dozer_core::browser_use::v2::LocatorV2, McpError> {
    use dozer_core::browser_use::v2::LocatorV2;
    require_locator_text("css", &css)?;
    require_locator_text("role", &role)?;
    require_locator_text("name", &name)?;
    require_locator_text("label", &label)?;
    require_locator_text("locator_text", &locator_text)?;
    if name.is_some() && role.is_none() {
        return Err(McpError::invalid_params(
            "name requires role; use label or locator_text for text matching",
            None,
        ));
    }
    let chosen = [
        css.is_some(),
        element.is_some(),
        role.is_some(),
        label.is_some(),
        locator_text.is_some(),
    ]
    .into_iter()
    .filter(|chosen| *chosen)
    .count();
    if chosen != 1 {
        return Err(McpError::invalid_params(
            "provide exactly one locator: css, element, role, label or locator_text",
            None,
        ));
    }
    if exact && (css.is_some() || element.is_some()) {
        return Err(McpError::invalid_params(
            "exact only applies to name, label or locator_text",
            None,
        ));
    }
    Ok(match (css, element, role, label, locator_text) {
        (Some(selector), None, None, None, None) => LocatorV2::Css { selector },
        (None, Some(element), None, None, None) => LocatorV2::ElementRef { element },
        (None, None, Some(role), None, None) => LocatorV2::RoleName { role, name, exact },
        (None, None, None, Some(text), None) => LocatorV2::Label { text, exact },
        (None, None, None, None, Some(text)) => LocatorV2::Text { text, exact },
        _ => unreachable!("locator exclusivity was checked above"),
    })
}

/// Locator for actions where it is optional (page-level press_key/scroll). No
/// locator fields at all means "act on the page"; a partial locator (name or
/// exact without a base field) is still a caller error.
fn optional_input_locator(
    css: Option<String>,
    element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    role: Option<String>,
    name: Option<String>,
    label: Option<String>,
    locator_text: Option<String>,
    exact: bool,
) -> Result<Option<dozer_core::browser_use::v2::LocatorV2>, McpError> {
    let any = css.is_some()
        || element.is_some()
        || role.is_some()
        || label.is_some()
        || locator_text.is_some();
    if !any {
        if name.is_some() || exact {
            return Err(McpError::invalid_params(
                "name requires role and exact requires a text locator",
                None,
            ));
        }
        return Ok(None);
    }
    input_locator(css, element, role, name, label, locator_text, exact).map(Some)
}

/// Resolve the v2 action target and frame. An element ref is self-describing:
/// it supplies its own target and its own frame (`main` or the same-origin
/// frame id observe stamped on it). A caller-supplied target or frame must
/// match it rather than silently retargeting the ref.
async fn input_target(
    server: &DozerMcpServer,
    project_id: i64,
    locator: &dozer_core::browser_use::v2::LocatorV2,
    frame: Option<String>,
    target_id: Option<String>,
    generation: Option<u64>,
) -> Result<(dozer_core::browser_use::v2::TargetRef, String), McpError> {
    use dozer_core::browser_use::v2::LocatorV2;
    if let LocatorV2::ElementRef { element } = locator {
        if frame
            .as_deref()
            .is_some_and(|frame| frame != element.frame_id)
        {
            return Err(McpError::invalid_params(
                format!(
                    "element belongs to frame {}; omit frame or pass that exact id",
                    element.frame_id
                ),
                None,
            ));
        }
        match (target_id, generation) {
            (None, None) => Ok((element.target.clone(), element.frame_id.clone())),
            (Some(target_id), Some(generation)) => {
                if target_id != element.target.target_id || generation != element.target.generation
                {
                    return Err(McpError::invalid_params(
                        format!(
                            "element belongs to {} generation {}; omit target_id/generation or pass that exact pair",
                            element.target.target_id, element.target.generation
                        ),
                        None,
                    ));
                }
                Ok((element.target.clone(), element.frame_id.clone()))
            }
            _ => Err(McpError::invalid_params(
                "pass both target_id and generation, or neither; element refs carry their own target",
                None,
            )),
        }
    } else {
        let target = server
            .resolve_v2_target(project_id, target_id, generation)
            .await?;
        Ok((target, frame.unwrap_or_else(|| "main".into())))
    }
}

fn v2_request(
    project_id: i64,
    action: dozer_core::browser_use::v2::ActionV2,
    target: Option<dozer_core::browser_use::v2::TargetRef>,
) -> Result<dozer_core::browser_use::v2::BrowserRequestV2, McpError> {
    use dozer_core::browser_use::v2::READ_TIMEOUT_MS;
    v2_request_with(project_id, action, target, READ_TIMEOUT_MS, None)
}

/// [`v2_request`] with an explicit deadline and budget. A caller that needs a
/// longer deadline than a read (a full-page capture) or a tighter byte budget
/// than the product cap uses this; `limits` is clamped downstream, so it can
/// only ever lower a cap.
fn v2_request_with(
    project_id: i64,
    action: dozer_core::browser_use::v2::ActionV2,
    target: Option<dozer_core::browser_use::v2::TargetRef>,
    timeout_ms: u64,
    limits: Option<dozer_core::browser_use::v2::LimitsV2>,
) -> Result<dozer_core::browser_use::v2::BrowserRequestV2, McpError> {
    use dozer_core::browser_use::v2::{
        BrowserRequestV2, ProjectKey, RequestId, SCHEMA_VERSION, Scope,
    };
    Ok(BrowserRequestV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new(uuid::Uuid::new_v4().to_string())
            .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        scope: Scope::Project {
            project: ProjectKey::new(format!("p{project_id}"))
                .map_err(|e| McpError::internal_error(e.to_string(), None))?,
        },
        target,
        action,
        deadline_ms: dozer_core::browser_use::now_ms() + timeout_ms,
        expected_document: None,
        limits,
    })
}

/// Read a capture artifact by its wire-relative id (e.g. `screenshots/x.png`).
///
/// The root is derived here from the product state dir, never taken from the
/// wire, and the id is opened through a sandboxed root: absolute paths, `..` and
/// symlinked components are all refused, and a FIFO cannot block this process.
/// `max_bytes` is the length the GUI reported, so a file that grew or was
/// swapped on disk is caught before it is base64-encoded.
///
/// `pub` for the same reason as [`DozerMcpServer::fetch_context_for_test`]:
/// `tests/*.rs` links the lib target without `cfg(test)`, so a private or
/// test-only item would be invisible to the integration tests that pin the
/// rejection cases below.
pub fn read_capture_artifact(
    root: &std::path::Path,
    id: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, McpError> {
    use dozer_file_io::{FileError, ProjectRoot};
    let over_budget = |error: FileError| match error {
        FileError::Limit(_) => McpError::internal_error(
            "Capture artifact exceeds the byte budget; capture again",
            None,
        ),
        other => McpError::internal_error(other.to_string(), None),
    };
    let opened = ProjectRoot::open(root)
        .and_then(|root| root.open_file(id))
        .map_err(|error| match error {
            FileError::NotFound => McpError::internal_error(
                "Capture artifact is no longer available (it may have been swept); capture again",
                None,
            ),
            FileError::PathEscape | FileError::SymlinkRejected | FileError::UnsupportedFile(_) => {
                McpError::invalid_params("Rejected capture artifact reference", None)
            }
            other => over_budget(other),
        })?;
    opened.read_limited(max_bytes).map_err(over_budget)
}

/// 按产品运行 `serve`(full profile,签名保持给 Digger 用)。
/// `session_id` 缺失且存在别的已知产品的会话变量时进入安静模式:零工具、
/// 不写 stderr、不连接守护进程。
pub async fn run_for(
    product: &dozer_core::paths::ProductId,
    features: McpFeatures,
) -> anyhow::Result<()> {
    run_for_profile(product, features, crate::profile::McpProfile::Full).await
}

/// 按 profile 运行 `serve`。`helper` 不看会话变量、不要求 dozerd:它是给
/// 没有集成进 Dozer 的外部 agent 用的(spec §7.5 的 L1)。`daemon` 是外部
/// agent 操作 Dozer 的 L1 + L2:自己的会话变量有就带上、没有也不报错,
/// 启动时不连接 dozerd;L2 工具调用时才连。
pub async fn run_for_profile(
    product: &dozer_core::paths::ProductId,
    features: McpFeatures,
    profile: crate::profile::McpProfile,
) -> anyhow::Result<()> {
    run_for_profile_with_scope(product, features, profile, None).await
}

async fn run_for_profile_with_scope(
    product: &dozer_core::paths::ProductId,
    features: McpFeatures,
    profile: crate::profile::McpProfile,
    group_scope: Option<crate::group_tools::GroupScope>,
) -> anyhow::Result<()> {
    let (session_id, features) = match profile {
        // helper 不读会话变量,也不做"别家产品会话在"的安静模式判断。
        crate::profile::McpProfile::Helper => (None, features),
        // daemon 是给外部 agent 的:自己的会话变量有就带上,没有也不报错,
        // 也不判断"别家产品会话在"(外部 agent 本来就不在 Dozer 里)。
        crate::profile::McpProfile::Daemon | crate::profile::McpProfile::GroupChat => {
            let own = std::env::var(product.session_env)
                .ok()
                .filter(|v| !v.is_empty());
            (own, features)
        }
        crate::profile::McpProfile::Full => {
            let own = std::env::var(product.session_env)
                .ok()
                .filter(|v| !v.is_empty());
            match own {
                Some(id) => (Some(id), features),
                None => {
                    let other = dozer_core::paths::other_known_session_env_present(
                        product.session_env,
                        &|name| std::env::var(name).ok(),
                    );
                    if other {
                        (None, McpFeatures::none())
                    } else {
                        return Err(anyhow::anyhow!(missing_session_message(product)));
                    }
                }
            }
        }
    };
    let server_name = if product.name == "dozer" {
        // 与抽库前的 `initialize` 应答逐字一致。
        "rmcp".to_string()
    } else {
        product.mcp_bin()
    };
    let client = Client::new(product.socket_path());
    let server = DozerMcpServer::with_profile(client, session_id, features, server_name, profile);
    let server = match group_scope {
        Some(scope) => server.with_group_scope(scope),
        None => server,
    };
    let service = server.serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}

/// 缺会话变量时的报错文案(默认产品逐字保留旧文案)。
pub fn missing_session_message(product: &dozer_core::paths::ProductId) -> String {
    format!(
        "缺少 {}：{} 只能在 {} 拉起的会话里跑",
        product.session_env,
        product.mcp_bin(),
        product.name
    )
}

/// dozerd 连不上时的文案(spec §10 O9):不自动拉起,点出 socket 让用户
/// 知道该启动谁。
fn daemon_down_message(socket: &std::path::Path) -> anyhow::Error {
    anyhow::anyhow!(
        "dozerd 未运行(连接 {} 失败);请先启动 Dozer,dozer-mcp 不会自动拉起它",
        socket.display()
    )
}

/// 错误是否就是"连不上 dozerd"(socket 不存在或拒绝连接)。
///
/// 直接连 socket 的路径把 `io::Error` 留在错误链上;握手会把失败折成
/// `ClientErrorKind::Unreachable(msg)`,那时 io kind 只留在文案里。
fn is_daemon_down(error: &anyhow::Error) -> bool {
    use dozer_client::{ClientError, ClientErrorKind};
    for cause in error.chain() {
        if let Some(io) = cause.downcast_ref::<std::io::Error>()
            && matches!(
                io.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            )
        {
            return true;
        }
        if let Some(client_error) = cause.downcast_ref::<ClientError>()
            && let ClientErrorKind::Unreachable(message) = &client_error.kind
            && (message.contains("No such file or directory")
                || message.contains("Connection refused")
                || message.contains("os error 2")
                || message.contains("os error 61"))
        {
            return true;
        }
    }
    false
}

/// `serve` 子命令的参数:`[--profile helper|daemon|full|group-chat]`
/// (`group-chat` 另需 `--group <i64> --before-seq <i64>`),缺省 `full`。拼错的
/// 参数一律报错——`--prefile helper` 之类的笔误不能静默回落到 full。
pub(crate) fn serve_profile_from_args(
    bin: &str,
    args: impl Iterator<Item = String>,
) -> Result<
    (
        crate::profile::McpProfile,
        Option<crate::group_tools::GroupScope>,
    ),
    String,
> {
    let usage = format!(
        "用法: {bin} serve [--profile helper|daemon|full|group-chat] [--group <id> --before-seq <seq>]"
    );
    let args: Vec<String> = args.collect();
    let mut profile = crate::profile::McpProfile::Full;
    let mut group: Option<i64> = None;
    let mut before_seq: Option<i64> = None;
    let mut index = 0;
    while index < args.len() {
        let take_value = |flag: &str, index: &mut usize| -> Result<String, String> {
            let value = args
                .get(*index + 1)
                .ok_or_else(|| format!("{flag} 缺少取值\n{usage}"))?;
            *index += 2;
            Ok(value.clone())
        };
        match args[index].as_str() {
            "--profile" => {
                let value = take_value("--profile", &mut index)?;
                profile = crate::profile::McpProfile::parse(&value)
                    .map_err(|message| format!("{message}\n{usage}"))?;
            }
            "--group" => {
                let value = take_value("--group", &mut index)?;
                group = Some(
                    value
                        .parse::<i64>()
                        .map_err(|_| format!("--group 必须是整数,收到 \"{value}\"\n{usage}"))?,
                );
            }
            "--before-seq" => {
                let value = take_value("--before-seq", &mut index)?;
                before_seq =
                    Some(value.parse::<i64>().map_err(|_| {
                        format!("--before-seq 必须是整数,收到 \"{value}\"\n{usage}")
                    })?);
            }
            other => return Err(format!("未知参数 \"{other}\"\n{usage}")),
        }
    }
    let scope = match (group, before_seq) {
        (None, None) => None,
        (Some(group_id), Some(before_seq)) => Some(crate::group_tools::GroupScope {
            group_id,
            before_seq,
        }),
        _ => {
            return Err(format!("--group 与 --before-seq 必须同时提供\n{usage}"));
        }
    };
    if scope.is_some() && profile != crate::profile::McpProfile::GroupChat {
        return Err(format!(
            "--group/--before-seq 只能用于 --profile group-chat\n{usage}"
        ));
    }
    Ok((profile, scope))
}

/// 产品入口:子命令与产品/特性注入(替代写死的 `main`)。
pub fn run_main(product: dozer_core::paths::ProductId, features: McpFeatures) -> ! {
    if let Err(e) = dozer_core::paths::install(product.clone()) {
        eprintln!("{e}");
        std::process::exit(1);
    }
    let arg1 = std::env::args().nth(1);
    match arg1.as_deref() {
        Some("serve") => {
            let (profile, group_scope) =
                match serve_profile_from_args(&product.mcp_bin(), std::env::args().skip(2)) {
                    Ok(parsed) => parsed,
                    Err(message) => {
                        eprintln!("{message}");
                        std::process::exit(2);
                    }
                };
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("build tokio runtime");
            if let Err(e) = rt.block_on(run_for_profile_with_scope(
                &product,
                features,
                profile,
                group_scope,
            )) {
                eprintln!("{e}");
                std::process::exit(1);
            }
            std::process::exit(0);
        }
        Some("install") => {
            let agent = std::env::args().nth(2).unwrap_or_else(|| "claude".into());
            std::process::exit(crate::install::run_for(&product, &agent, true));
        }
        Some("uninstall") => {
            let agent = std::env::args().nth(2).unwrap_or_else(|| "claude".into());
            std::process::exit(crate::install::run_for(&product, &agent, false));
        }
        _ => {
            eprintln!(
                "用法: {} <serve|install|uninstall> [agent] [--profile helper|daemon|full|group-chat]",
                product.mcp_bin()
            );
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use dozer_panel_todo::capabilities::{ListTodosParams, TodoStatusFilter};

    fn todo(
        id: i64,
        done: bool,
        paused: bool,
        by: Option<&str>,
        completed: Option<u64>,
    ) -> dozer_core::protocol::TodoInfo {
        dozer_core::protocol::TodoInfo {
            id,
            project_id: 1,
            text: format!("t{id}"),
            done,
            paused,
            rank: id,
            created_ms: 0,
            completed_at_ms: completed,
            plan_date: None,
            dispatch_session_id: None,
            dispatch_at_ms: None,
            category_id: None,
            assigned_agent: None,
            created_by: by.map(str::to_string),
            updated_by: None,
            work_state: None,
            note: None,
        }
    }

    fn ids(
        params: &ListTodosParams,
        todos: &[dozer_core::protocol::TodoInfo],
    ) -> (Vec<i64>, usize) {
        let (selected, total) = super::select_todos(todos, params);
        (selected.iter().map(|t| t.id).collect(), total)
    }

    #[test]
    fn list_todos_defaults_to_open_tasks_only() {
        let todos = vec![
            todo(1, false, false, Some("user"), None),
            todo(2, false, true, Some("claude"), None),
            todo(3, true, false, Some("user"), Some(10)),
        ];
        assert_eq!(ids(&ListTodosParams::default(), &todos), (vec![1, 2], 2));
    }

    #[test]
    fn list_todos_status_filters() {
        let todos = vec![
            todo(1, false, false, None, None),
            todo(2, false, true, None, None),
            todo(3, true, false, None, Some(10)),
            todo(4, true, false, None, Some(20)),
        ];
        let with = |status| ListTodosParams {
            status: Some(status),
            ..ListTodosParams::default()
        };
        assert_eq!(ids(&with(TodoStatusFilter::Pending), &todos).0, vec![1]);
        assert_eq!(ids(&with(TodoStatusFilter::Suggested), &todos).0, vec![2]);
        assert_eq!(
            ids(&with(TodoStatusFilter::Done), &todos).0,
            vec![4, 3],
            "done 按最近完成在前"
        );
        assert_eq!(
            ids(&with(TodoStatusFilter::All), &todos).0,
            vec![1, 2, 3, 4]
        );
    }

    #[test]
    fn list_todos_filters_by_keyword_and_brief_keeps_only_the_title() {
        let todo = |id: i64, text: &str| dozer_core::protocol::TodoInfo {
            id,
            project_id: 1,
            text: text.into(),
            done: false,
            paused: false,
            rank: id,
            created_ms: 0,
            completed_at_ms: None,
            plan_date: None,
            dispatch_session_id: None,
            dispatch_at_ms: None,
            category_id: Some(3),
            assigned_agent: None,
            created_by: None,
            updated_by: None,
            work_state: None,
            note: None,
        };
        let todos = vec![todo(1, "搜索 Loading\n正文"), todo(2, "别的")];
        let params: dozer_panel_todo::capabilities::ListTodosParams =
            serde_json::from_value(serde_json::json!({ "query": "loading", "brief": true }))
                .unwrap();
        let (found, total) = select_todos(&todos, &params);
        assert_eq!(total, 1);
        assert_eq!(
            todo_entry(found[0], &[], true),
            serde_json::json!({ "id": 1, "title": "搜索 Loading", "state": "pending" })
        );
        assert_eq!(
            todo_entry(found[0], &[], false)["category_name"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn list_todos_returns_the_note_except_in_brief_mode() {
        let mut t = todo(1, false, false, None, None);
        t.note = Some("缺权限".into());
        assert_eq!(todo_entry(&t, &[], false)["note"], "缺权限");
        assert!(todo_entry(&t, &[], true).get("note").is_none());
    }

    #[test]
    fn blocked_needs_a_note_before_the_daemon_is_asked() {
        let stale = review_daemon_error(anyhow::anyhow!("协议错误: unknown variant"));
        assert!(stale.message.contains("重启 dozerd"), "{}", stale.message);
        let err = require_note(TodoStoredStatus::Blocked, None).unwrap_err();
        assert!(err.message.contains("卡在哪里"), "{}", err.message);
        require_note(TodoStoredStatus::Blocked, Some("缺权限")).unwrap();
        require_note(TodoStoredStatus::Review, None).unwrap();
    }

    /// 旧 dozerd 把 note 追加到正文、不回 `note` 字段:要说清楚,不能当成写成功。
    #[test]
    fn a_stale_daemon_is_recognised_by_the_missing_note() {
        use TodoStoredStatus::{Blocked, InProgress, Review};
        assert!(note_was_saved(Review, Some("结果"), Some("结果")));
        assert!(!note_was_saved(Review, Some("结果"), None));
        assert!(!note_was_saved(Blocked, Some("卡住"), Some("别的")));
        // 进行中本来就不保存 note;没传 note 也无从核对。
        assert!(note_was_saved(InProgress, Some("x"), None));
        assert!(note_was_saved(Review, None, None));
    }

    #[test]
    fn list_todos_filters_by_work_state_plan_date_and_ids() {
        use dozer_core::protocol::TodoWorkState;
        let mut todos = vec![
            todo(1, false, false, None, None),
            todo(2, false, false, None, None),
            todo(3, false, false, None, None),
            todo(4, true, false, None, Some(1)),
        ];
        todos[1].work_state = Some(TodoWorkState::InProgress);
        todos[2].work_state = Some(TodoWorkState::Review);
        todos[2].plan_date = Some("2026-12-23".into());
        let with = |status| ListTodosParams {
            status: Some(status),
            ..ListTodosParams::default()
        };
        assert_eq!(ids(&with(TodoStatusFilter::Pending), &todos).0, [1]);
        assert_eq!(ids(&with(TodoStatusFilter::InProgress), &todos).0, [2]);
        assert_eq!(ids(&with(TodoStatusFilter::Review), &todos).0, [3]);
        let by_day = ListTodosParams {
            plan_date: Some("2026-12-23".into()),
            ..ListTodosParams::default()
        };
        assert_eq!(ids(&by_day, &todos).0, [3]);
        let current_year = current_year_utc();
        todos[2].plan_date = Some(format!("{current_year:04}-12-23"));
        let by_month_day = ListTodosParams {
            plan_date: Some("12-23".into()),
            ..ListTodosParams::default()
        };
        assert_eq!(ids(&by_month_day, &todos).0, [3]);
        let other_year = ListTodosParams {
            plan_date: Some(format!("{}-12-23", current_year + 1)),
            ..ListTodosParams::default()
        };
        assert!(ids(&other_year, &todos).0.is_empty());
        let json = todo_json(&todos[2]);
        assert_eq!(json["plan_date"], format!("{current_year:04}-12-23"));
        let by_ids = ListTodosParams {
            ids: Some(vec![4, 2]),
            ..ListTodosParams::default()
        };
        assert_eq!(ids(&by_ids, &todos).0, [2, 4]);
    }

    #[test]
    fn list_todos_filters_by_creator_and_limits_with_the_true_total() {
        let todos: Vec<_> = (1..=5)
            .map(|i| {
                todo(
                    i,
                    false,
                    false,
                    Some(if i % 2 == 1 { "claude" } else { "user" }),
                    None,
                )
            })
            .collect();
        let params = ListTodosParams {
            created_by: Some("claude".into()),
            limit: Some(2),
            ..ListTodosParams::default()
        };
        assert_eq!(
            ids(&params, &todos),
            (vec![1, 3], 3),
            "total 是截断前的数量"
        );
        let zero = ListTodosParams {
            limit: Some(0),
            ..ListTodosParams::default()
        };
        assert_eq!(ids(&zero, &todos).0.len(), 1, "limit 至少为 1");
        let huge = ListTodosParams {
            limit: Some(u32::MAX),
            ..ListTodosParams::default()
        };
        assert_eq!(ids(&huge, &todos).0.len(), 5, "上限只是封顶,不会凭空多出来");
    }
    use super::*;

    #[test]
    fn a_missing_socket_is_daemon_down() {
        let error = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert!(is_daemon_down(&error));
        let refused =
            anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));
        assert!(is_daemon_down(&refused));
    }

    #[test]
    fn an_unrelated_error_is_not_daemon_down() {
        let error = anyhow::anyhow!("换行符不合法");
        assert!(!is_daemon_down(&error));
        let io = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(!is_daemon_down(&io));
    }

    #[test]
    fn the_down_message_names_the_socket_and_never_pulls_it_up() {
        let message = daemon_down_message(std::path::Path::new("/tmp/x.sock")).to_string();
        assert!(message.starts_with("dozerd 未运行"));
        assert!(message.contains("/tmp/x.sock"));
        assert!(message.contains("不会自动拉起"));
    }

    #[test]
    fn serve_args_require_both_group_flags_and_the_group_chat_profile() {
        let parse = |args: &[&str]| {
            serve_profile_from_args("dozer-mcp", args.iter().map(|s| s.to_string()))
        };
        assert!(parse(&["--profile", "group-chat", "--group", "7"]).is_err());
        assert!(parse(&["--profile", "group-chat", "--before-seq", "42"]).is_err());
        assert!(
            parse(&[
                "--profile",
                "group-chat",
                "--group",
                "seven",
                "--before-seq",
                "42"
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--profile",
                "group-chat",
                "--group",
                "7",
                "--before-seq",
                "x"
            ])
            .is_err()
        );
        assert!(
            parse(&["--profile", "full", "--group", "7", "--before-seq", "42"]).is_err(),
            "非 group-chat profile 不接受群范围"
        );
        assert!(parse(&["--profile", "daemon", "--group", "7", "--before-seq", "42"]).is_err());
        let (profile, scope) = parse(&[
            "--profile",
            "group-chat",
            "--group",
            "7",
            "--before-seq",
            "42",
        ])
        .unwrap();
        assert_eq!(profile, crate::profile::McpProfile::GroupChat);
        assert_eq!(
            scope,
            Some(crate::group_tools::GroupScope {
                group_id: 7,
                before_seq: 42
            })
        );
        let (profile, scope) = parse(&["--profile", "group-chat"]).unwrap();
        assert_eq!(profile, crate::profile::McpProfile::GroupChat);
        assert_eq!(scope, None);
    }
}
