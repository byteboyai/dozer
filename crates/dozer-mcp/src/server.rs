//! `get_preview_context` MCP tool 的实现。会话→项目的解析每次 tool call
//! 现连 `dozerd`(daemon 可能重启,本进程是长驻的,不维护长连接;见设计
//! 文档"session → project 解析"一节)。

use crate::capability_routes::route;
use crate::features::McpFeatures;
use dozer_client::Client;
use dozer_core::protocol::{
    CapabilityConcurrency, CapabilityErrorClass, CapabilityRequest, CapabilityStatus,
    PreviewCommand, PreviewCommandAction, PreviewCommandTarget, PreviewContext,
};
use rmcp::handler::server::ServerHandler;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{ErrorData as McpError, ServiceExt, tool, tool_handler, tool_router, transport::stdio};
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
}

pub use dozer_capability::NoParams;
pub use dozer_panel_conversations::capabilities::SubmitSessionSummaryParams;
pub use dozer_panel_project::capabilities::{GetMemoryParams, WriteMemoryParams};
pub use dozer_panel_todo::capabilities::{AddTodoParams, EditTodoTextParams, ToggleTodoParams};

const SUMMARY_TITLE_MAX_CHARS: usize = 200;
const SUMMARY_TEXT_MAX_CHARS: usize = 200;

fn truncate_chars(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        s
    } else {
        s.chars().take(max).collect()
    }
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct LocateInFileParams {
    pub path: String,
    pub query: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ApplyPreciseEditParams {
    pub path: String,
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub expected_text: String,
    pub new_text: String,
    pub summary: String,
}

/// T13:`preview_navigate` 参数。给 `path` + 起止(只给 line/column 是 reveal,
/// 再给 end_line/end_column 就是 select,均 1-based)。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct PreviewNavigateParams {
    pub path: String,
    pub line: u32,
    pub column: u32,
    #[serde(default)]
    pub end_line: Option<u32>,
    #[serde(default)]
    pub end_column: Option<u32>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2ClickParams {
    /// CSS selector. Exactly one of `css`, `element`, `role`, `label` or `locator_text`.
    #[serde(default)]
    pub css: Option<String>,
    /// Element ref copied verbatim from `browser_observe` (`elements[].element`).
    /// It already carries target/frame/document/snapshot; a new observation
    /// invalidates the old snapshot.
    #[serde(default)]
    pub element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    /// ARIA role, e.g. `button`; combine with `name` and `exact`. Search is
    /// limited to interactive candidates (links, buttons, form controls,
    /// `[role]`, contenteditable), not arbitrary page text.
    #[serde(default)]
    pub role: Option<String>,
    /// Accessible name for `role`; exact match when `exact` is true.
    #[serde(default)]
    pub name: Option<String>,
    /// Visible label text (form labels).
    #[serde(default)]
    pub label: Option<String>,
    /// Visible text content; named `locator_text` so it cannot be confused with
    /// the fill value. Search is limited to interactive candidates, so plain
    /// text in `<p>`/`<td>`/a bare `<div>` returns not_found.
    #[serde(default)]
    pub locator_text: Option<String>,
    /// Exact (case-sensitive) match for `name`/`label`/`locator_text`; both
    /// sides are trimmed and whitespace runs (including full-width spaces) fold to one space first.
    /// Rejected with `css`/`element`, which do not use text matching.
    #[serde(default)]
    pub exact: bool,
    /// Number of clicks (1..=3); 2 is a double click.
    #[serde(default)]
    pub click_count: Option<u8>,
    /// `left` (default), `right` or `middle`.
    #[serde(default)]
    pub button: Option<String>,
    /// Modifier keys held during the click: any of `alt`, `ctrl`, `meta`,
    /// `shift` (e.g. `["shift"]` for a range select). Omit for none.
    #[serde(default)]
    pub modifiers: Option<Vec<String>>,
    /// Frame id from `browser_frames`; omit for the main frame. An element
    /// ref carries its own frame, so omit this for refs.
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2FillParams {
    /// CSS selector. Exactly one of `css`, `element`, `role`, `label` or `locator_text`.
    #[serde(default)]
    pub css: Option<String>,
    /// Element ref copied verbatim from `browser_observe` (`elements[].element`).
    #[serde(default)]
    pub element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    /// ARIA role, e.g. `textbox`; combine with `name` and `exact`. Search is
    /// limited to interactive candidates (links, buttons, form controls,
    /// `[role]`, contenteditable), not arbitrary page text.
    #[serde(default)]
    pub role: Option<String>,
    /// Accessible name for `role`; exact match when `exact` is true.
    #[serde(default)]
    pub name: Option<String>,
    /// Visible label text (form labels).
    #[serde(default)]
    pub label: Option<String>,
    /// Visible text content; named `locator_text` so it cannot be confused with
    /// the value in `text`. Search is limited to interactive candidates, so
    /// plain text in `<p>`/`<td>`/a bare `<div>` returns not_found.
    #[serde(default)]
    pub locator_text: Option<String>,
    /// Exact (case-sensitive) match for `name`/`label`/`locator_text`; both
    /// sides are trimmed and whitespace runs (including full-width spaces) fold to one space first.
    /// Rejected with `css`/`element`, which do not use text matching.
    #[serde(default)]
    pub exact: bool,
    /// Text written into the field (engine `Input.insertText`).
    pub text: String,
    /// Frame id from `browser_frames`; omit for the main frame. An element
    /// ref carries its own frame, so omit this for refs.
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2HoverParams {
    /// CSS selector. Exactly one of `css`, `element`, `role`, `label` or `locator_text`.
    #[serde(default)]
    pub css: Option<String>,
    /// Element ref from `browser_observe`.
    #[serde(default)]
    pub element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    /// ARIA role, e.g. `button`; combine with `name` and `exact`.
    #[serde(default)]
    pub role: Option<String>,
    /// Accessible name for `role`.
    #[serde(default)]
    pub name: Option<String>,
    /// Visible label text (form labels).
    #[serde(default)]
    pub label: Option<String>,
    /// Visible text content of an interactive candidate.
    #[serde(default)]
    pub locator_text: Option<String>,
    /// Exact match for `name`/`label`/`locator_text`.
    #[serde(default)]
    pub exact: bool,
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2TypeParams {
    /// CSS selector. Exactly one of `css`, `element`, `role`, `label` or `locator_text`.
    #[serde(default)]
    pub css: Option<String>,
    /// Element ref from `browser_observe`.
    #[serde(default)]
    pub element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    /// ARIA role, e.g. `textbox`; combine with `name` and `exact`.
    #[serde(default)]
    pub role: Option<String>,
    /// Accessible name for `role`.
    #[serde(default)]
    pub name: Option<String>,
    /// Visible label text (form labels).
    #[serde(default)]
    pub label: Option<String>,
    /// Visible text content of an interactive candidate.
    #[serde(default)]
    pub locator_text: Option<String>,
    /// Exact match for `name`/`label`/`locator_text`.
    #[serde(default)]
    pub exact: bool,
    /// Text appended at the caret (engine `Input.insertText`); unlike fill it
    /// does not select or clear existing content.
    pub text: String,
    /// Press Enter after typing.
    #[serde(default)]
    pub submit: bool,
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2PressKeyParams {
    /// Key chord, e.g. `Enter`, `Tab`, `Escape`, `ArrowDown`, `Meta+A`.
    pub keys: String,
    /// Optional element to focus first. Exactly one of `css`, `element`, `role`,
    /// `label` or `locator_text` when focusing; omit all to press on the page.
    #[serde(default)]
    pub css: Option<String>,
    #[serde(default)]
    pub element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub locator_text: Option<String>,
    #[serde(default)]
    pub exact: bool,
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2CheckParams {
    /// CSS selector. Exactly one of `css`, `element`, `role`, `label` or `locator_text`.
    #[serde(default)]
    pub css: Option<String>,
    #[serde(default)]
    pub element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub locator_text: Option<String>,
    #[serde(default)]
    pub exact: bool,
    /// Target checked state. A checkbox is clicked only when it differs; a radio
    /// cannot be unchecked (`false` is rejected).
    pub checked: bool,
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2SelectParams {
    /// CSS selector. Exactly one of `css`, `element`, `role`, `label` or `locator_text`.
    #[serde(default)]
    pub css: Option<String>,
    #[serde(default)]
    pub element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub locator_text: Option<String>,
    #[serde(default)]
    pub exact: bool,
    /// Option values to select. A single-select needs exactly one.
    pub values: Vec<String>,
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2ScrollParams {
    /// Optional element to route the wheel at (scrolls its container). Exactly
    /// one of `css`, `element`, `role`, `label` or `locator_text` when present.
    #[serde(default)]
    pub css: Option<String>,
    #[serde(default)]
    pub element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub locator_text: Option<String>,
    #[serde(default)]
    pub exact: bool,
    /// Horizontal wheel delta in CSS pixels (positive scrolls right).
    #[serde(default)]
    pub x: i32,
    /// Vertical wheel delta in CSS pixels (positive scrolls down).
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2WaitParams {
    /// `element_visible`, `element_hidden`, `text_contains`, `url_matches` or
    /// `document_ready`.
    pub condition: String,
    /// CSS selector for the element conditions. Exactly one of `css`, `role`,
    /// `label` or `locator_text`; element refs are rejected because a wait has to
    /// re-query the page after a DOM replacement.
    #[serde(default)]
    pub css: Option<String>,
    #[serde(default)]
    pub element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub locator_text: Option<String>,
    #[serde(default)]
    pub exact: bool,
    /// Text the located element must contain (`text_contains` only).
    #[serde(default)]
    pub text: Option<String>,
    /// Substring or `*` glob the current URL must match (`url_matches` only).
    #[serde(default)]
    pub pattern: Option<String>,
    /// `interactive` or `complete` (`document_ready` only).
    #[serde(default)]
    pub state: Option<String>,
    /// Condition timeout in milliseconds (default 10000, at most 60000).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Frame id from `browser_frames` for the element conditions.
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2DragParams {
    /// Source locator: exactly one of `from_css`, `from_element`, `from_role`,
    /// `from_label` or `from_locator_text`.
    #[serde(default)]
    pub from_css: Option<String>,
    #[serde(default)]
    pub from_element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    #[serde(default)]
    pub from_role: Option<String>,
    #[serde(default)]
    pub from_name: Option<String>,
    #[serde(default)]
    pub from_label: Option<String>,
    #[serde(default)]
    pub from_locator_text: Option<String>,
    #[serde(default)]
    pub from_exact: bool,
    /// Destination locator: exactly one of `to_css`, `to_element`, `to_role`,
    /// `to_label` or `to_locator_text`.
    #[serde(default)]
    pub to_css: Option<String>,
    #[serde(default)]
    pub to_element: Option<dozer_core::browser_use::v2::ElementRefV2>,
    #[serde(default)]
    pub to_role: Option<String>,
    #[serde(default)]
    pub to_name: Option<String>,
    #[serde(default)]
    pub to_label: Option<String>,
    #[serde(default)]
    pub to_locator_text: Option<String>,
    #[serde(default)]
    pub to_exact: bool,
    /// Frame id from `browser_frames`; applies to both ends. Omit for main.
    #[serde(default)]
    pub frame: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2OperationParams {
    pub operation_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2TargetParams {
    /// Target from browser_targets; omit to use the active tab.
    pub target_id: Option<String>,
    pub generation: Option<u64>,
}

/// The observation is the tool an agent reads, so its MCP defaults are the
/// cheap ones: only what a person can see, at most 120 elements, no AX tree.
/// The wire keeps its historical defaults for older clients.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2ObserveParams {
    /// Target from browser_targets; omit to use the active tab.
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
    /// Only elements a person can see. Defaults to true.
    #[serde(default)]
    pub visible_only: Option<bool>,
    /// Cap on returned elements, in document order. Defaults to 120; the result
    /// reports `truncated` with the page total when the cap bites.
    #[serde(default)]
    pub max_elements: Option<u32>,
    /// Also return the engine accessibility tree. Defaults to false; set true
    /// only when the role/name list is not enough.
    #[serde(default)]
    pub include_accessibility: Option<bool>,
    /// Cap on the page-text excerpt, in characters. Defaults to 8000; when the
    /// page has more, `truncated` reports the page total so a larger value can
    /// be asked for, up to 32768 (the wire cap; beyond it `truncated` says
    /// `observation_chars`). 0 returns no text (structure only).
    #[serde(default)]
    pub max_text_chars: Option<u32>,
}

/// Navigate a v2 tab. The result means the engine accepted the navigation; the
/// page itself is verified with `browser_wait` / `browser_observe`. There
/// is deliberately no `wait` here: the call returns at dispatch, and a parameter
/// that is accepted but not honoured would read as "blocks until loaded".
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2NavigateParams {
    /// Absolute URL (http/https) the browser may open.
    pub url: String,
    /// Target from browser_targets; omit to use the active tab.
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

/// MCP-side observation defaults; kept in one place so the description and the
/// request cannot drift.
pub const OBSERVE_VISIBLE_ONLY: bool = true;
pub const OBSERVE_MAX_ELEMENTS: u32 = 120;
pub const OBSERVE_INCLUDE_ACCESSIBILITY: bool = false;
/// Page-text excerpt an agent gets by default; the wire cap is 32 KB. The result
/// says how much more there is (`truncated`), and `max_text_chars` asks for it.
pub const OBSERVE_MAX_TEXT_CHARS: u32 = 8_000;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2ScreenshotParams {
    /// Target from browser_targets; omit to use the active tab.
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
    /// `viewport` (default), `full_page`, or `element` (requires `css`).
    #[serde(default)]
    pub capture: Option<dozer_core::browser_use::v2::CaptureKindV2>,
    /// CSS selector for `capture=element` in the main frame.
    #[serde(default)]
    pub css: Option<String>,
    /// Frame id from `browser_frames` for an element inside a same-process frame.
    #[serde(default)]
    pub frame: Option<String>,
    /// `png` (default; best for reading page text) or `jpeg`.
    #[serde(default)]
    pub format: Option<dozer_core::browser_use::v2::CaptureFormatV2>,
    /// JPEG only, 1..=100. Rejected for PNG rather than silently ignored.
    #[serde(default)]
    pub quality: Option<u8>,
    /// Lower the 8 MiB product cap for this call. `clamped()` means it can never
    /// raise it, so a small-context agent can ask for a cheaper capture.
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2DialogParams {
    /// Dialog id from `browser_dialogs`.
    pub dialog_id: String,
    /// `true` accepts (OK / leave the page on beforeunload); `false` cancels.
    pub accept: bool,
    /// Prompt input; ignored by alert/confirm/beforeunload.
    #[serde(default)]
    pub prompt_text: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2DiagnosticsParams {
    /// Target from `browser_targets`; omit to use the active tab.
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
    /// `console`, `page_error`, `request_failed`, `request_slow`, or `network` (both request kinds); omit for all.
    #[serde(default)]
    pub kind: Option<String>,
    /// Zero-based page of 50 entries, newest first.
    #[serde(default)]
    pub page: Option<u32>,
    /// Only entries recorded at or after this time (ms since the Unix epoch, the
    /// clock of each entry's `at_ms`).
    #[serde(default)]
    pub since_ms: Option<u64>,
    /// Only entries recorded strictly before this time; with `since_ms` the window
    /// is `[since_ms, until_ms)` and `since_ms` must be smaller.
    #[serde(default)]
    pub until_ms: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2UploadParams {
    /// CSS selector for an `<input type="file">` in the main frame.
    pub css: String,
    /// Absolute paths inside this project. Canonicalized; symlink escapes and
    /// non-files are rejected.
    pub files: Vec<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2DownloadCancelParams {
    pub download_id: String,
}

/// A new tab needs only its URL: the engine target does not exist until the
/// panel syncs the page, so the wire forbids one here.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2TabNewParams {
    /// Absolute URL (http/https) the browser may open in the new tab.
    pub url: String,
}

/// `TabActivate`/`TabClose` name the tab by its stable id (`tab-3`); the target
/// the wire requires is resolved from the live listing, never guessed.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserV2TabIdParams {
    /// Stable tab id from `browser_targets`, e.g. `tab-3`.
    pub tab_id: String,
}

impl DozerMcpServer {
    /// 全部能力路由(声明驱动,P6):宏路由(迁移中的工具)+ 面板库声明的路由。
    ///
    /// `with_profile` 在这份完整清单上按开关/profile 裁剪;`macro_router` 是
    /// `#[tool]` 宏生成的那部分(迁移完可以删掉)。
    pub fn tool_router() -> ToolRouter<Self> {
        let mut router = Self::macro_router();
        for r in crate::git_log_tools::routes() {
            router.add_route(r);
        }
        {
            use dozer_panel_todo::capabilities as todo;
            router.add_route(route!(
                todo::LIST_TODOS,
                list_todos,
                dozer_capability::NoParams
            ));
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
        router
    }
}

#[tool_router(router = macro_router)]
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
        let hide_session_tools =
            profile == crate::profile::McpProfile::Daemon && session_id.is_none();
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
            // 同名 add_route 覆盖宏路由;开关关掉的组不补。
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
        }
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

    #[tool(
        description = "原生 v2 tab/target 列表（BrowserResultV2.tabs）：stable tab id、target ref、URL/标题/active；另有 project（id/name/path）说明这些 target 属于哪个项目，可用来核对自己操作的是不是预期的项目。"
    )]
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

    #[tool(
        description = "原生 v2 新建页签：在面板里开一个新页签并导航到 url（受浏览器导航策略约束），返回 BrowserResultV2（target 为空：新页签的引擎 target 要等面板同步后才有，本调用返回时可能还没有）。拿到 target 用 browser_targets；页签打开后通常直接就是激活页签。"
    )]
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

    #[tool(
        description = "原生 v2 切换页签：把 tab_id（browser_targets 的 tab-<n>）设为激活页签，返回 BrowserResultV2。页签必须已在本项目里有引擎 target；刚建的后台页签要等项目显示出来才能切。"
    )]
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

    #[tool(
        description = "原生 v2 关闭页签：关掉 tab_id（browser_targets 的 tab-<n>）指定的页签，返回 BrowserResultV2。关闭后该页签的 target 立即失效，不要再拿它发请求；页签清单用 browser_targets 重新取。"
    )]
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

    #[tool(
        description = "原生 v2 后退：让指定标签在浏览历史里后退一步，返回 BrowserResultV2（target）。可传 browser_targets 的 target；省略时用当前激活页签。只表示引擎已接受，落地地址由页面自己决定，之后用 browser_wait / browser_observe 确认。"
    )]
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

    #[tool(
        description = "原生 v2 前进：与 browser_back 相对，在浏览历史里向前一步，返回 BrowserResultV2（target）。省略 target 时用当前激活页签。"
    )]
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

    #[tool(
        description = "原生 v2 重新加载：重新加载指定标签的当前地址，返回 BrowserResultV2（target）；页面卡住时用它，不必先 navigate。省略 target 时用当前激活页签。"
    )]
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

    #[tool(
        description = "原生 v2 观察（BrowserRequestV2/BrowserResultV2）：返回 status/operation_id/target/document_id/observation/accessibility。可传 browser_targets 的 target；省略时使用当前 active tab。默认只看可见元素、最多 120 个、正文最多 8000 字、不取 AX 树（visible_only=true / max_elements=120 / max_text_chars=8000 / include_accessibility=false），被裁掉时 observation.truncated 会给出 total 与 returned（kind=text 时是正文，需要更多就调大 max_text_chars，最多 32768；超过的部分要滚动页面后再 observe；只要结构就设 0）；老客户端不传这些字段时行为不变。需要角色树时才设 include_accessibility=true，元素太多时调小 max_elements。同源 iframe 内的元素带 frame_id != main 的 ref，可直接用于输入工具的 element 参数（frame 重载后旧 ref 为 stale_element）；跨源 frame 内容见 browser_frames。"
    )]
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

    #[tool(
        description = "原生 v2 导航：把指定标签导航到 url，返回 BrowserResultV2（status/target；document_id 为空，因为文档变了）。先 browser_targets 确认标签，导航后 browser_wait（如 document_ready / url_matches）或 browser_observe 验证，不要假设立即可用。浏览器面板不在屏幕上时引擎仍会导航（后台渲染），只有标签根本没有引擎目标时才明确报错。"
    )]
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

    #[tool(
        description = "查询原生 v2 operation：返回缓存的 BrowserResultV2（completed/failed/cancelled/running），跨重连可用。"
    )]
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

    #[tool(
        description = "取消原生 v2 operation：在飞请求返回 cancelled；已完成请求返回缓存的终态结果。"
    )]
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

    #[tool(
        description = "原生 v2 单击：返回 BrowserResultV2；操作完成不代表页面副作用，请随后 observe。click_count=2 为双击，button 支持 left/right/middle，modifiers 可含 alt/ctrl/meta/shift（点击期间按住）。定位方式任选其一：css；element（浏览器 v2 observe 返回的 elements[].element，含 target/document/snapshot，重新 observe 后旧 element 失效）；role（可加 name/exact）；label；locator_text。element 自带 frame（同源 iframe 内的元素也可用其 ref）。未给 target_id/generation 时，element 自带 target，其他定位用 active tab。"
    )]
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

    #[tool(
        description = "原生 v2 填充（replace=true）：把 text 写入字段（引擎 Input.insertText），随后 observe 验证。定位方式任选其一：css；element（浏览器 v2 observe 返回的 elements[].element，含 target/document/snapshot，重新 observe 后旧 element 失效）；role（可加 name/exact）；label；locator_text。element 自带 frame（同源 iframe 内的元素也可用其 ref）。未给 target_id/generation 时，element 自带 target，其他定位用 active tab。"
    )]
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

    #[tool(
        description = "原生 v2 悬停：把引擎指针移到元素中心，不按下按钮；随后 observe 验证 hover 态。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。element 自带 frame（同源 iframe 内的元素也可用其 ref）。"
    )]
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

    #[tool(
        description = "原生 v2 键入：把 text 追加到字段当前光标处（引擎 Input.insertText，不先清空；清空后重写用 browser_fill），可选 submit=true 键入后按 Enter。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。element 自带 frame（同源 iframe 内的元素也可用其 ref）。"
    )]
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

    #[tool(
        description = "原生 v2 按键：keys 为单键或组合键（Enter/Tab/Escape/ArrowDown/Home/PageDown/单字符/Meta+A 等），通过引擎 Input.dispatchKeyEvent 发送 keyDown+keyUp。可给定位参数先把焦点移到元素（css/element/role+name/label/locator_text 任选其一），省略则对当前页面发送。"
    )]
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

    #[tool(
        description = "原生 v2 勾选：把 checkbox/radio 设为 checked（已是目标状态则不点击，避免翻转；radio 不能取消）。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。"
    )]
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

    #[tool(
        description = "原生 v2 选择：设置 <select> 的 option values（单选恰一个，多选可多个），按控件自身的 selected/input/change 语义生效；不存在或单选多值会失败。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。"
    )]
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

    #[tool(
        description = "原生 v2 滚动：通过引擎 mouseWheel 发送 x/y 像素增量（正 y 向下）；可选定位参数把滚轮指向元素容器，省略则滚页面。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。"
    )]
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

    #[tool(
        description = "原生 v2 条件等待（只读，不会触发页面写操作）：轮询直到条件成立或超时（默认 10 秒，上限 60 秒；超时返回 timeout 且不重试）。condition：element_visible / element_hidden（需 css 或 role/label/locator_text，每次轮询重新查询，所以 DOM 被整体替换后仍能等到新节点；不接受 element 引用）、text_contains（定位元素 + text）、url_matches（pattern：子串或带 * 的通配）、document_ready（state=interactive|complete）。SPA 业务结果用它等，不要假设点击后立即成功。用户接管页面时返回 user_interrupted。"
    )]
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

    #[tool(
        description = "原生 v2 拖拽：用引擎真实鼠标事件（mouseMoved、mousePressed、多步插值移动、mouseReleased）把 from 元素拖到 to 元素中心；两端都解析成功且可见后才开始派发，任一端缺失/不可交互则不发任何鼠标事件。已派发后不会自动重放；超时报 unknown_after_dispatch，请随后 observe。from 与 to 各自从 *_css / *_element / *_role(+*_name) / *_label / *_locator_text 中任选其一；frame 对两端生效。HTML5 draggable 原生 DnD 取决于引擎支持。"
    )]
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

    #[tool(
        description = "原生 v2 截图：返回标准 MCP image content（PNG 默认，适合读页面文字；JPEG 可选带 quality）加 structured metadata（kind/format/mime/bytes/width/height/target/document_id/artifact）。图片以 artifact 文件传递、不进 UDS 文本帧；超过 screenshot_bytes 预算时明确拒绝（不裁剪、不降采样），改用 capture=viewport 或 format=jpeg，必要时用 max_bytes 下调预算。capture 支持 viewport/full_page/element；element 需带 css（可加 browser_frames 的 frame，用于同进程跨源 iframe）。截图是只读操作，不会因用户接管被拒。"
    )]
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

    #[tool(
        description = "列出原生 v2 待处理对话框（alert/confirm/prompt/beforeunload）与被拦截的 popup 尝试。对话框会阻塞其 renderer 的后续观察/输入；30 秒内未处理会被自动取消。用 browser_dialog 处理。"
    )]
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

    #[tool(
        description = "处理原生 v2 待处理对话框：accept=true 确认/确定（prompt 用 prompt_text 作为输入），false 取消；beforeunload 的 false 表示留在当前页，true 表示允许离开。dialog_id 来自 browser_dialogs。"
    )]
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

    #[tool(
        description = "读取原生 v2 目标的有界诊断：console、page_error、失败请求（request_failed，含 HTTP >=400）与慢请求（request_slow，成功但 >=1 s）。请求记录带 status/duration_ms/resource_type。新条目在前，每页 50 条；kind 过滤可选（network = 两类请求）；since_ms/until_ms 按记录时间 [since, until) 过滤；URL 的 userinfo 与敏感 query 值已脱敏，不返回请求头/body。"
    )]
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

    #[tool(
        description = "列出原生 v2 的 frame 树（同进程的同源/跨源 frame，含嵌套）：每个 frame 的 url/origin/depth、文本、交互元素（frame 内坐标）、viewport 与 owner iframe 偏移。跨源 frame 用 CDP isolated world 读取，其内元素没有 ref，用各输入工具的 css/role/label 定位加 frame 参数操作。真正的 OOPIF（跨进程的跨站 iframe）不支持：CEF 会立即 detach，读不到其内容。"
    )]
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

    #[tool(
        description = "上传项目内文件到页面的 <input type=\"file\">（CSS selector，主 frame）。文件经 canonicalize：必须是项目根内的普通文件，符号链接逃逸/非文件会被拒绝；最多 8 个、单个 ≤64 MiB、总计 ≤128 MiB。上传后请 observe 确认页面收到的文件名。"
    )]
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

    #[tool(
        description = "列出原生 v2 浏览器下载（有界历史）：state/received/total/percent/path。文件落在产品的 downloads 目录，不会自动打开或执行。"
    )]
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

    #[tool(description = "取消一个进行中的 v2 下载；已完成、已取消或不存在时返回 invalid_params。")]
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

    #[tool(
        description = "返回用户当前在 Dozer 预览面板里看的文件路径和光标/选中范围;想知道用户正在看哪段代码时调用。"
    )]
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

    #[tool(
        description = "让 Dozer 预览滚动/选中到指定文件的某段代码(只读导航,不写入)。line/column 为 1-based;再给 end_line/end_column 则选中范围。"
    )]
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
        let request_id = format!(
            "nav-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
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
                    CapabilityErrorClass::InvalidParams | CapabilityErrorClass::Internal => {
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
        Parameters(NoParams {}): Parameters<NoParams>,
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
        let value = json!(
            todos
                .into_iter()
                .map(|t| json!({ "id": t.id, "text": t.text, "done": t.done }))
                .collect::<Vec<_>>()
        );
        Ok(CallToolResult::structured(json!({ "todos": value })))
    }

    pub async fn add_todo(
        &self,
        Parameters(AddTodoParams { text }): Parameters<AddTodoParams>,
    ) -> Result<CallToolResult, McpError> {
        require_text(&text)?;
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let todo = self
            .client
            .add_todo(project_id, &text)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(
            json!({ "id": todo.id, "text": todo.text, "done": todo.done }),
        ))
    }

    pub async fn toggle_todo(
        &self,
        Parameters(ToggleTodoParams { id, done }): Parameters<ToggleTodoParams>,
    ) -> Result<CallToolResult, McpError> {
        self.require_own_todo(id).await?;
        let todo = self
            .client
            .toggle_todo(id, done)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(
            json!({ "id": todo.id, "text": todo.text, "done": todo.done }),
        ))
    }

    pub async fn edit_todo_text(
        &self,
        Parameters(EditTodoTextParams { id, text }): Parameters<EditTodoTextParams>,
    ) -> Result<CallToolResult, McpError> {
        require_text(&text)?;
        self.require_own_todo(id).await?;
        let todo = self
            .client
            .edit_todo_text(id, &text)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(
            json!({ "id": todo.id, "text": todo.text, "done": todo.done }),
        ))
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
            .write_memory(project_id, &title, &kind, &description, &body, &actor)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(json!({
            "id": detail.id,
            "title": detail.title,
            "kind": detail.kind,
            "description": detail.description,
            "updated_by": detail.updated_by,
        })))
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
            .list_memories(project_id)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let value = json!(
            memories
                .into_iter()
                .map(|m| json!({
                    "id": m.id,
                    "title": m.title,
                    "kind": m.kind,
                    "description": m.description,
                    "updated_by": m.updated_by,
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
        let id = if let Ok(id) = title_or_id.parse::<i64>() {
            id
        } else {
            let memories = self
                .client
                .list_memories(project_id)
                .await
                .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
            memories
                .into_iter()
                .find(|m| m.title == title_or_id)
                .ok_or_else(|| {
                    McpError::internal_error(format!("未找到标题为 {title_or_id} 的记忆"), None)
                })?
                .id
        };
        let detail = self
            .client
            .get_memory(project_id, id)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        Ok(CallToolResult::structured(json!({
            "id": detail.id,
            "title": detail.title,
            "kind": detail.kind,
            "description": detail.description,
            "body": detail.body,
            "updated_by": detail.updated_by,
            "history": detail.history.iter().map(|h| json!({
                "changed_ms": h.changed_ms,
                "changed_by": h.changed_by,
                "change_kind": h.change_kind,
            })).collect::<Vec<_>>(),
        })))
    }

    #[tool(
        description = "在项目内某个文本文件里搜索一段文字,返回精确坐标(1-based 行列)。唯一匹配才算定位成功;多处匹配会把候选全部列出,重新传更长/更具体的 query 缩小范围。调用 apply_precise_edit 前应该先用这个工具拿到准确坐标,不要自己数行号。"
    )]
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

    #[tool(
        description = "精确替换项目内某文本文件 [start_line,start_col]~[end_line,end_col] 区间(1-based,半开区间 [start,end),end 是最后一个替换字符之后的位置)的内容。expected_text 必须是这段区间当前的原样内容(用 locate_in_file 拿到坐标后紧跟着读到的那段文字),不一致会返回 conflict 并附带磁盘上的真实内容,不会写入;整篇重写就把区间设成整个文件。summary 必填,一句话说明这次改了什么。"
    )]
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
        let has_browser_tools = self
            .tool_router
            .list_all()
            .iter()
            .any(|tool| tool.name.starts_with("browser_"));
        if self.features.browser && has_browser_tools {
            // The per-tool descriptions cannot explain the workflow between the
            // tools; the playbook is only shipped when the browser tools are.
            info.instructions = Some(crate::instructions::BROWSER_PLAYBOOK.into());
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
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let own = self
            .client
            .list_todos(project_id)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        if own.iter().any(|t| t.id == id) {
            Ok(())
        } else {
            Err(McpError::invalid_params(
                format!("任务 {id} 不属于当前项目(或不存在);先用 list_todos 查看本项目的任务 id"),
                None,
            ))
        }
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
    async fn resolve_project_and_actor(&self) -> anyhow::Result<(i64, String)> {
        let scope = self.resolve_scope().await?;
        let actor = if scope.channel == crate::scope::Channel::External {
            "external".to_string()
        } else {
            scope.agent.label().to_string()
        };
        Ok((scope.project_id, actor))
    }

    /// 环境变量会话 + 工作目录 → 本次调用的归属(规则见 [`crate::scope`])。
    ///
    /// `daemon` 且没有会话时按工作目录解析项目;别的 profile 缺会话仍是旧报错。
    async fn resolve_scope(&self) -> anyhow::Result<crate::scope::Scope> {
        let Some(session_id) = self.session_id.as_deref() else {
            if self.profile == crate::profile::McpProfile::Daemon {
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
    let (session_id, features) = match profile {
        // helper 不读会话变量,也不做"别家产品会话在"的安静模式判断。
        crate::profile::McpProfile::Helper => (None, features),
        // daemon 是给外部 agent 的:自己的会话变量有就带上,没有也不报错,
        // 也不判断"别家产品会话在"(外部 agent 本来就不在 Dozer 里)。
        crate::profile::McpProfile::Daemon => {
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

/// `serve` 子命令的参数:`[--profile helper|daemon|full]`,缺省 `full`。拼错的
/// 参数一律报错——`--prefile helper` 之类的笔误不能静默回落到 full。
fn serve_profile_from_args(
    bin: &str,
    args: impl Iterator<Item = String>,
) -> Result<crate::profile::McpProfile, String> {
    let usage = format!("用法: {bin} serve [--profile helper|daemon|full]");
    let args: Vec<String> = args.collect();
    let mut profile = crate::profile::McpProfile::Full;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--profile" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("--profile 缺少取值\n{usage}"))?;
                profile = crate::profile::McpProfile::parse(value)
                    .map_err(|message| format!("{message}\n{usage}"))?;
                index += 2;
            }
            other => return Err(format!("未知参数 \"{other}\"\n{usage}")),
        }
    }
    Ok(profile)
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
            let profile =
                match serve_profile_from_args(&product.mcp_bin(), std::env::args().skip(2)) {
                    Ok(profile) => profile,
                    Err(message) => {
                        eprintln!("{message}");
                        std::process::exit(2);
                    }
                };
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("build tokio runtime");
            if let Err(e) = rt.block_on(run_for_profile(&product, features, profile)) {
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
                "用法: {} <serve|install|uninstall> [agent] [--profile helper|daemon|full]",
                product.mcp_bin()
            );
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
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
}
