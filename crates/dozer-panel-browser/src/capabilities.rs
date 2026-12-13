//! Browser 面板的 29 个能力声明(P6:搬自 `dozer-mcp` 的 `#[tool]`)。
//!
//! 只有"是什么"(名字、说明、参数 schema、策略、执行位置);处理器仍在
//! `dozer-mcp`,由 `browser_native` 在 GUI 里执行。参数类型的字段文档就是
//! schema 里的 `description`,逐字搬移。

use dozer_browser_use::v2::READ_TIMEOUT_MS;
use dozer_capability::{
    CapabilityDecl, CapabilityPolicy, CapabilityToolSpec, Concurrency, ExecLocation, GuiExec,
};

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
    pub element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub from_element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub to_element: Option<dozer_browser_use::v2::ElementRefV2>,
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
    pub capture: Option<dozer_browser_use::v2::CaptureKindV2>,
    /// CSS selector for `capture=element` in the main frame.
    #[serde(default)]
    pub css: Option<String>,
    /// Frame id from `browser_frames` for an element inside a same-process frame.
    #[serde(default)]
    pub frame: Option<String>,
    /// `png` (default; best for reading page text) or `jpeg`.
    #[serde(default)]
    pub format: Option<dozer_browser_use::v2::CaptureFormatV2>,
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
const fn browser(mutating: bool) -> ExecLocation {
    ExecLocation::Gui(GuiExec {
        concurrency: Concurrency::SerialPerProject,
        timeout_ms: READ_TIMEOUT_MS,
        mutating,
        cancellable: true,
    })
}

/// `policy` 与 `mutating` 相互独立,别从一个推另一个:前者给策略/审批用,后者决定
/// 超时记 `expired` 还是 `unknown_after_dispatch`。整表由 `dozer-mcp` 的
/// `tests/registry.rs` 钉住。
const fn decl(name: &'static str, policy: CapabilityPolicy, mutating: bool) -> CapabilityDecl {
    CapabilityDecl {
        name,
        panel: "browser",
        group: "browser",
        policy,
        exec: browser(mutating),
        requires_session: false,
    }
}

fn no_params_schema() -> serde_json::Value {
    dozer_capability::empty_schema()
}

/// `browser_targets`.
pub const BROWSER_TARGETS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_targets", CapabilityPolicy::ReadOnly, false),
    description: "原生 v2 tab/target 列表（BrowserResultV2.tabs）：stable tab id、target ref、URL/标题/active；另有 project（id/name/path）说明这些 target 属于哪个项目，可用来核对自己操作的是不是预期的项目。",
    params_schema: no_params_schema,
};

fn browser_tab_new_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2TabNewParams>()
}

/// `browser_tab_new`.
pub const BROWSER_TAB_NEW: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_tab_new", CapabilityPolicy::Write, true),
    description: "原生 v2 新建页签：在面板里开一个新页签并导航到 url（受浏览器导航策略约束），返回 BrowserResultV2（target 为空：新页签的引擎 target 要等面板同步后才有，本调用返回时可能还没有）。拿到 target 用 browser_targets；页签打开后通常直接就是激活页签。",
    params_schema: browser_tab_new_schema,
};

fn browser_tab_activate_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2TabIdParams>()
}

/// `browser_tab_activate`.
pub const BROWSER_TAB_ACTIVATE: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_tab_activate", CapabilityPolicy::Write, true),
    description: "原生 v2 切换页签：把 tab_id（browser_targets 的 tab-<n>）设为激活页签，返回 BrowserResultV2。页签必须已在本项目里有引擎 target；刚建的后台页签要等项目显示出来才能切。",
    params_schema: browser_tab_activate_schema,
};

fn browser_tab_close_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2TabIdParams>()
}

/// `browser_tab_close`.
pub const BROWSER_TAB_CLOSE: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_tab_close", CapabilityPolicy::Write, true),
    description: "原生 v2 关闭页签：关掉 tab_id（browser_targets 的 tab-<n>）指定的页签，返回 BrowserResultV2。关闭后该页签的 target 立即失效，不要再拿它发请求；页签清单用 browser_targets 重新取。",
    params_schema: browser_tab_close_schema,
};

fn browser_back_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2TargetParams>()
}

/// `browser_back`.
pub const BROWSER_BACK: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_back", CapabilityPolicy::Write, true),
    description: "原生 v2 后退：让指定标签在浏览历史里后退一步，返回 BrowserResultV2（target）。可传 browser_targets 的 target；省略时用当前激活页签。只表示引擎已接受，落地地址由页面自己决定，之后用 browser_wait / browser_observe 确认。",
    params_schema: browser_back_schema,
};

fn browser_forward_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2TargetParams>()
}

/// `browser_forward`.
pub const BROWSER_FORWARD: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_forward", CapabilityPolicy::Write, true),
    description: "原生 v2 前进：与 browser_back 相对，在浏览历史里向前一步，返回 BrowserResultV2（target）。省略 target 时用当前激活页签。",
    params_schema: browser_forward_schema,
};

fn browser_reload_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2TargetParams>()
}

/// `browser_reload`.
pub const BROWSER_RELOAD: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_reload", CapabilityPolicy::Write, true),
    description: "原生 v2 重新加载：重新加载指定标签的当前地址，返回 BrowserResultV2（target）；页面卡住时用它，不必先 navigate。省略 target 时用当前激活页签。",
    params_schema: browser_reload_schema,
};

fn browser_observe_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2ObserveParams>()
}

/// `browser_observe`.
pub const BROWSER_OBSERVE: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_observe", CapabilityPolicy::ReadOnly, false),
    description: "原生 v2 观察（BrowserRequestV2/BrowserResultV2）：返回 status/operation_id/target/document_id/observation/accessibility。可传 browser_targets 的 target；省略时使用当前 active tab。默认只看可见元素、最多 120 个、正文最多 8000 字、不取 AX 树（visible_only=true / max_elements=120 / max_text_chars=8000 / include_accessibility=false），被裁掉时 observation.truncated 会给出 total 与 returned（kind=text 时是正文，需要更多就调大 max_text_chars，最多 32768；超过的部分要滚动页面后再 observe；只要结构就设 0）；老客户端不传这些字段时行为不变。需要角色树时才设 include_accessibility=true，元素太多时调小 max_elements。同源 iframe 内的元素带 frame_id != main 的 ref，可直接用于输入工具的 element 参数（frame 重载后旧 ref 为 stale_element）；跨源 frame 内容见 browser_frames。",
    params_schema: browser_observe_schema,
};

fn browser_navigate_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2NavigateParams>()
}

/// `browser_navigate`.
pub const BROWSER_NAVIGATE: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_navigate", CapabilityPolicy::Write, true),
    description: "原生 v2 导航：把指定标签导航到 url，返回 BrowserResultV2（status/target；document_id 为空，因为文档变了）。先 browser_targets 确认标签，导航后 browser_wait（如 document_ready / url_matches）或 browser_observe 验证，不要假设立即可用。浏览器面板不在屏幕上时引擎仍会导航（后台渲染），只有标签根本没有引擎目标时才明确报错。",
    params_schema: browser_navigate_schema,
};

fn browser_operation_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2OperationParams>()
}

/// `browser_operation`.
pub const BROWSER_OPERATION: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_operation", CapabilityPolicy::ReadOnly, true),
    description: "查询原生 v2 operation：返回缓存的 BrowserResultV2（completed/failed/cancelled/running），跨重连可用。",
    params_schema: browser_operation_schema,
};

fn browser_cancel_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2OperationParams>()
}

/// `browser_cancel`.
pub const BROWSER_CANCEL: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_cancel", CapabilityPolicy::Write, true),
    description: "取消原生 v2 operation：在飞请求返回 cancelled；已完成请求返回缓存的终态结果。",
    params_schema: browser_cancel_schema,
};

fn browser_click_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2ClickParams>()
}

/// `browser_click`.
pub const BROWSER_CLICK: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_click", CapabilityPolicy::Write, true),
    description: "原生 v2 单击：返回 BrowserResultV2；操作完成不代表页面副作用，请随后 observe。click_count=2 为双击，button 支持 left/right/middle，modifiers 可含 alt/ctrl/meta/shift（点击期间按住）。定位方式任选其一：css；element（浏览器 v2 observe 返回的 elements[].element，含 target/document/snapshot，重新 observe 后旧 element 失效）；role（可加 name/exact）；label；locator_text。element 自带 frame（同源 iframe 内的元素也可用其 ref）。未给 target_id/generation 时，element 自带 target，其他定位用 active tab。",
    params_schema: browser_click_schema,
};

fn browser_fill_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2FillParams>()
}

/// `browser_fill`.
pub const BROWSER_FILL: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_fill", CapabilityPolicy::Write, true),
    description: "原生 v2 填充（replace=true）：把 text 写入字段（引擎 Input.insertText），随后 observe 验证。定位方式任选其一：css；element（浏览器 v2 observe 返回的 elements[].element，含 target/document/snapshot，重新 observe 后旧 element 失效）；role（可加 name/exact）；label；locator_text。element 自带 frame（同源 iframe 内的元素也可用其 ref）。未给 target_id/generation 时，element 自带 target，其他定位用 active tab。",
    params_schema: browser_fill_schema,
};

fn browser_hover_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2HoverParams>()
}

/// `browser_hover`.
pub const BROWSER_HOVER: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_hover", CapabilityPolicy::Write, true),
    description: "原生 v2 悬停：把引擎指针移到元素中心，不按下按钮；随后 observe 验证 hover 态。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。element 自带 frame（同源 iframe 内的元素也可用其 ref）。",
    params_schema: browser_hover_schema,
};

fn browser_type_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2TypeParams>()
}

/// `browser_type`.
pub const BROWSER_TYPE: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_type", CapabilityPolicy::Write, true),
    description: "原生 v2 键入：把 text 追加到字段当前光标处（引擎 Input.insertText，不先清空；清空后重写用 browser_fill），可选 submit=true 键入后按 Enter。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。element 自带 frame（同源 iframe 内的元素也可用其 ref）。",
    params_schema: browser_type_schema,
};

fn browser_press_key_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2PressKeyParams>()
}

/// `browser_press_key`.
pub const BROWSER_PRESS_KEY: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_press_key", CapabilityPolicy::Write, true),
    description: "原生 v2 按键：keys 为单键或组合键（Enter/Tab/Escape/ArrowDown/Home/PageDown/单字符/Meta+A 等），通过引擎 Input.dispatchKeyEvent 发送 keyDown+keyUp。可给定位参数先把焦点移到元素（css/element/role+name/label/locator_text 任选其一），省略则对当前页面发送。",
    params_schema: browser_press_key_schema,
};

fn browser_check_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2CheckParams>()
}

/// `browser_check`.
pub const BROWSER_CHECK: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_check", CapabilityPolicy::Write, true),
    description: "原生 v2 勾选：把 checkbox/radio 设为 checked（已是目标状态则不点击，避免翻转；radio 不能取消）。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。",
    params_schema: browser_check_schema,
};

fn browser_select_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2SelectParams>()
}

/// `browser_select`.
pub const BROWSER_SELECT: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_select", CapabilityPolicy::Write, true),
    description: "原生 v2 选择：设置 <select> 的 option values（单选恰一个，多选可多个），按控件自身的 selected/input/change 语义生效；不存在或单选多值会失败。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。",
    params_schema: browser_select_schema,
};

fn browser_scroll_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2ScrollParams>()
}

/// `browser_scroll`.
pub const BROWSER_SCROLL: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_scroll", CapabilityPolicy::Write, true),
    description: "原生 v2 滚动：通过引擎 mouseWheel 发送 x/y 像素增量（正 y 向下）；可选定位参数把滚轮指向元素容器，省略则滚页面。定位方式任选其一：css；element；role（可加 name/exact）；label；locator_text。",
    params_schema: browser_scroll_schema,
};

fn browser_wait_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2WaitParams>()
}

/// `browser_wait`.
pub const BROWSER_WAIT: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_wait", CapabilityPolicy::Write, false),
    description: "原生 v2 条件等待（只读，不会触发页面写操作）：轮询直到条件成立或超时（默认 10 秒，上限 60 秒；超时返回 timeout 且不重试）。condition：element_visible / element_hidden（需 css 或 role/label/locator_text，每次轮询重新查询，所以 DOM 被整体替换后仍能等到新节点；不接受 element 引用）、text_contains（定位元素 + text）、url_matches（pattern：子串或带 * 的通配）、document_ready（state=interactive|complete）。SPA 业务结果用它等，不要假设点击后立即成功。用户接管页面时返回 user_interrupted。",
    params_schema: browser_wait_schema,
};

fn browser_drag_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2DragParams>()
}

/// `browser_drag`.
pub const BROWSER_DRAG: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_drag", CapabilityPolicy::Write, true),
    description: "原生 v2 拖拽：用引擎真实鼠标事件（mouseMoved、mousePressed、多步插值移动、mouseReleased）把 from 元素拖到 to 元素中心；两端都解析成功且可见后才开始派发，任一端缺失/不可交互则不发任何鼠标事件。已派发后不会自动重放；超时报 unknown_after_dispatch，请随后 observe。from 与 to 各自从 *_css / *_element / *_role(+*_name) / *_label / *_locator_text 中任选其一；frame 对两端生效。HTML5 draggable 原生 DnD 取决于引擎支持。",
    params_schema: browser_drag_schema,
};

fn browser_screenshot_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2ScreenshotParams>()
}

/// `browser_screenshot`.
pub const BROWSER_SCREENSHOT: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_screenshot", CapabilityPolicy::ReadOnly, false),
    description: "原生 v2 截图：返回标准 MCP image content（PNG 默认，适合读页面文字；JPEG 可选带 quality）加 structured metadata（kind/format/mime/bytes/width/height/target/document_id/artifact）。图片以 artifact 文件传递、不进 UDS 文本帧；超过 screenshot_bytes 预算时明确拒绝（不裁剪、不降采样），改用 capture=viewport 或 format=jpeg，必要时用 max_bytes 下调预算。capture 支持 viewport/full_page/element；element 需带 css（可加 browser_frames 的 frame，用于同进程跨源 iframe）。截图是只读操作，不会因用户接管被拒。",
    params_schema: browser_screenshot_schema,
};

/// `browser_dialogs`.
pub const BROWSER_DIALOGS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_dialogs", CapabilityPolicy::ReadOnly, true),
    description: "列出原生 v2 待处理对话框（alert/confirm/prompt/beforeunload）与被拦截的 popup 尝试。对话框会阻塞其 renderer 的后续观察/输入；30 秒内未处理会被自动取消。用 browser_dialog 处理。",
    params_schema: no_params_schema,
};

fn browser_dialog_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2DialogParams>()
}

/// `browser_dialog`.
pub const BROWSER_DIALOG: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_dialog", CapabilityPolicy::Write, true),
    description: "处理原生 v2 待处理对话框：accept=true 确认/确定（prompt 用 prompt_text 作为输入），false 取消；beforeunload 的 false 表示留在当前页，true 表示允许离开。dialog_id 来自 browser_dialogs。",
    params_schema: browser_dialog_schema,
};

fn browser_diagnostics_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2DiagnosticsParams>()
}

/// `browser_diagnostics`.
pub const BROWSER_DIAGNOSTICS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_diagnostics", CapabilityPolicy::ReadOnly, true),
    description: "读取原生 v2 目标的有界诊断：console、page_error、失败请求（request_failed，含 HTTP >=400）与慢请求（request_slow，成功但 >=1 s）。请求记录带 status/duration_ms/resource_type。新条目在前，每页 50 条；kind 过滤可选（network = 两类请求）；since_ms/until_ms 按记录时间 [since, until) 过滤；URL 的 userinfo 与敏感 query 值已脱敏，不返回请求头/body。",
    params_schema: browser_diagnostics_schema,
};

fn browser_frames_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2TargetParams>()
}

/// `browser_frames`.
pub const BROWSER_FRAMES: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_frames", CapabilityPolicy::ReadOnly, true),
    description: "列出原生 v2 的 frame 树（同进程的同源/跨源 frame，含嵌套）：每个 frame 的 url/origin/depth、文本、交互元素（frame 内坐标）、viewport 与 owner iframe 偏移。跨源 frame 用 CDP isolated world 读取，其内元素没有 ref，用各输入工具的 css/role/label 定位加 frame 参数操作。真正的 OOPIF（跨进程的跨站 iframe）不支持：CEF 会立即 detach，读不到其内容。",
    params_schema: browser_frames_schema,
};

fn browser_upload_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2UploadParams>()
}

/// `browser_upload`.
pub const BROWSER_UPLOAD: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_upload", CapabilityPolicy::Write, true),
    description: "上传项目内文件到页面的 <input type=\"file\">（CSS selector，主 frame）。文件经 canonicalize：必须是项目根内的普通文件，符号链接逃逸/非文件会被拒绝；最多 8 个、单个 ≤64 MiB、总计 ≤128 MiB。上传后请 observe 确认页面收到的文件名。",
    params_schema: browser_upload_schema,
};

/// `browser_downloads`.
pub const BROWSER_DOWNLOADS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_downloads", CapabilityPolicy::ReadOnly, true),
    description: "列出原生 v2 浏览器下载（有界历史）：state/received/total/percent/path。文件落在产品的 downloads 目录，不会自动打开或执行。",
    params_schema: no_params_schema,
};

fn browser_cancel_download_schema() -> serde_json::Value {
    dozer_capability::schema_of::<BrowserV2DownloadCancelParams>()
}

/// `browser_cancel_download`.
pub const BROWSER_CANCEL_DOWNLOAD: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("browser_cancel_download", CapabilityPolicy::Write, true),
    description: "取消一个进行中的 v2 下载；已完成、已取消或不存在时返回 invalid_params。",
    params_schema: browser_cancel_download_schema,
};

/// 本面板全部声明(顺序即 `McpFeatures::browser` 组的工具顺序)。
pub const SPECS: &[&CapabilityToolSpec] = &[
    &BROWSER_TARGETS,
    &BROWSER_TAB_NEW,
    &BROWSER_TAB_ACTIVATE,
    &BROWSER_TAB_CLOSE,
    &BROWSER_BACK,
    &BROWSER_FORWARD,
    &BROWSER_RELOAD,
    &BROWSER_OBSERVE,
    &BROWSER_NAVIGATE,
    &BROWSER_OPERATION,
    &BROWSER_CANCEL,
    &BROWSER_CLICK,
    &BROWSER_FILL,
    &BROWSER_HOVER,
    &BROWSER_TYPE,
    &BROWSER_PRESS_KEY,
    &BROWSER_CHECK,
    &BROWSER_SELECT,
    &BROWSER_SCROLL,
    &BROWSER_WAIT,
    &BROWSER_DRAG,
    &BROWSER_SCREENSHOT,
    &BROWSER_DIALOGS,
    &BROWSER_DIALOG,
    &BROWSER_DIAGNOSTICS,
    &BROWSER_FRAMES,
    &BROWSER_UPLOAD,
    &BROWSER_DOWNLOADS,
    &BROWSER_CANCEL_DOWNLOAD,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_name_this_panels_tools() {
        let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
        assert_eq!(names.len(), 29);
        for (spec, expected) in SPECS.iter().zip([
            "browser_targets",
            "browser_tab_new",
            "browser_tab_activate",
            "browser_tab_close",
            "browser_back",
            "browser_forward",
            "browser_reload",
            "browser_observe",
            "browser_navigate",
            "browser_operation",
            "browser_cancel",
            "browser_click",
            "browser_fill",
            "browser_hover",
            "browser_type",
            "browser_press_key",
            "browser_check",
            "browser_select",
            "browser_scroll",
            "browser_wait",
            "browser_drag",
            "browser_screenshot",
            "browser_dialogs",
            "browser_dialog",
            "browser_diagnostics",
            "browser_frames",
            "browser_upload",
            "browser_downloads",
            "browser_cancel_download",
        ]) {
            assert_eq!(spec.decl.name, expected);
            assert_eq!((spec.decl.panel, spec.decl.group), ("browser", "browser"));
            assert_eq!((spec.params_schema)()["type"], "object");
        }
    }

    #[test]
    fn only_the_four_read_actions_are_non_mutating() {
        for spec in SPECS {
            let ExecLocation::Gui(exec) = spec.decl.exec else {
                panic!("{} must be a Gui capability", spec.decl.name);
            };
            assert_eq!(exec.concurrency, Concurrency::SerialPerProject);
            assert!(exec.cancellable);
            let read_only = matches!(
                spec.decl.name,
                "browser_targets" | "browser_observe" | "browser_screenshot" | "browser_wait"
            );
            assert_eq!(exec.mutating, !read_only, "{}", spec.decl.name);
        }
    }
}
