//! Browser Use schema v2.
//!
//! This is the product wire/contract. It is deliberately self-contained: Dozer
//! cannot consume `bytehost-browser-core` until Bytehost publishes a tag, so
//! these types mirror that neutral contract and can be mapped 1:1 when the tag
//! lands. No wry/CEF/NSView type appears here.

use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 2;

pub const READ_TIMEOUT_MS: u64 = 10_000;
pub const INPUT_TIMEOUT_MS: u64 = 10_000;
pub const NAVIGATION_TIMEOUT_MS: u64 = 30_000;
pub const MAX_COMMAND_TIMEOUT_MS: u64 = 60_000;
/// A full-page capture resizes the widget and waits on a compositor readback,
/// which is materially slower than an observation.
pub const CAPTURE_TIMEOUT_MS: u64 = 20_000;

pub const OBSERVATION_CHARS: usize = 32 * 1024;
pub const OBSERVATION_ELEMENTS: usize = 200;
pub const SCREENSHOT_BYTES: usize = 8 * 1024 * 1024;

/// Site-data scope. `Global` is the home browser and is never addressable by a
/// project MCP call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Scope {
    Global,
    Project { project: ProjectKey },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProjectKey(String);

impl ProjectKey {
    pub fn new(value: impl Into<String>) -> Result<Self, SchemaError> {
        let value = value.into();
        if value.is_empty() || value.chars().count() > 96 {
            return Err(SchemaError::Invalid(
                "project key must be 1..=96 characters".into(),
            ));
        }
        if !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(SchemaError::Invalid(
                "project key may only contain ASCII alphanumerics, - and _".into(),
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ProjectKey {
    type Error = SchemaError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<ProjectKey> for String {
    fn from(value: ProjectKey) -> Self {
        value.0
    }
}

/// Single mapping from Dozer project identity to browser scope.
pub fn scope_for_home() -> Scope {
    Scope::Global
}

pub fn scope_for_project(project_id: i64) -> Scope {
    Scope::Project {
        project: ProjectKey(format!("p{project_id}")),
    }
}

impl Scope {
    /// Relative path segment under the browser data root. Always a descendant.
    ///
    /// Project scopes stay on a single level because CEF only creates a
    /// persistent profile for the user-data root itself or a direct child of
    /// it; a nested `projects/<key>` silently becomes off-the-record.
    pub fn storage_segment(&self) -> String {
        match self {
            Self::Global => "global".into(),
            Self::Project { project } => format!("project-{}", project.as_str()),
        }
    }
}

/// Product data segment for the embedded engine. The engine root is a stable
/// descendant of the product data dir, never a temp dir, bundle or source tree,
/// and never contains an app version.
pub const CEF_DATA_SEGMENT: &str = "browser/cef";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilePaths {
    /// `root_cache_path` handed to CEF. One GUI instance owns it.
    pub scope_root: std::path::PathBuf,
    /// `cache_path`; must be a string descendant of `scope_root`.
    pub cache: std::path::PathBuf,
}

/// Paths for one scope under the product data dir.
///
/// Layout (stable identifiers only):
/// `browser/cef/profiles/global`, `browser/cef/profiles/project-<opaque-id>`.
/// Each scope root must be a direct child of `profiles/` (the CEF user-data
/// root); deeper nesting is rejected by Chromium and loses persistence.
pub fn profile_paths(data_root: &std::path::Path, scope: &Scope) -> ProfilePaths {
    let scope_root = data_root
        .join(CEF_DATA_SEGMENT)
        .join("profiles")
        .join(scope.storage_segment());
    let cache = scope_root.join("cache");
    ProfilePaths { scope_root, cache }
}

/// Root that may hold downloads, screenshots and other bounded browser artifacts.
pub fn artifacts_root(data_root: &std::path::Path) -> std::path::PathBuf {
    data_root.join(CEF_DATA_SEGMENT).join("artifacts")
}

pub fn downloads_root(data_root: &std::path::Path) -> std::path::PathBuf {
    artifacts_root(data_root).join("downloads")
}

/// Bounded screenshot artifact area. Relative ids on the wire resolve against
/// this root; consumers must open them through a sandboxed root, never by
/// joining onto an absolute path taken from the wire.
pub fn screenshots_root(data_root: &std::path::Path) -> std::path::PathBuf {
    artifacts_root(data_root).join("screenshots")
}

/// Single-instance marker for the whole CEF data root (not per profile).
pub fn instance_lock_path(data_root: &std::path::Path) -> std::path::PathBuf {
    data_root.join(CEF_DATA_SEGMENT).join(".instance-lock")
}

/// Marker for profile schema/migration bookkeeping; never used as a profile root.
pub fn migration_marker_path(data_root: &std::path::Path) -> std::path::PathBuf {
    data_root.join(CEF_DATA_SEGMENT).join("profile-schema.json")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaError {
    Invalid(String),
}

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for SchemaError {}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RequestId(String);

impl RequestId {
    pub fn new(value: impl Into<String>) -> Result<Self, SchemaError> {
        let value = value.into();
        if value.is_empty() || value.chars().count() > 128 {
            return Err(SchemaError::Invalid(
                "request_id must be 1..=128 characters".into(),
            ));
        }
        Ok(Self(value))
    }
}

impl TryFrom<String> for RequestId {
    type Error = SchemaError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<RequestId> for String {
    fn from(value: RequestId) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TargetRef {
    pub target_id: String,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ElementRefV2 {
    pub target: TargetRef,
    pub frame_id: String,
    pub document_id: String,
    pub snapshot_id: String,
    pub node_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefMismatch {
    Target,
    Generation,
    Frame,
    Document,
}

impl std::fmt::Display for RefMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Target => "target",
            Self::Generation => "generation",
            Self::Frame => "frame",
            Self::Document => "document",
        })
    }
}

impl ElementRefV2 {
    pub fn validate_for(
        &self,
        target: &TargetRef,
        frame_id: &str,
        document_id: &str,
    ) -> Result<(), RefMismatch> {
        if self.target.target_id != target.target_id {
            return Err(RefMismatch::Target);
        }
        if self.target.generation != target.generation {
            return Err(RefMismatch::Generation);
        }
        if self.frame_id != frame_id {
            return Err(RefMismatch::Frame);
        }
        if self.document_id != document_id {
            return Err(RefMismatch::Document);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocatorV2 {
    ElementRef {
        element: ElementRefV2,
    },
    RoleName {
        role: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default)]
        exact: bool,
    },
    Label {
        text: String,
        #[serde(default)]
        exact: bool,
    },
    Text {
        text: String,
        #[serde(default)]
        exact: bool,
    },
    Css {
        selector: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionTargetV2 {
    /// `main` or an explicit frame id.
    pub frame: String,
    pub locator: LocatorV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum NavigationWait {
    Commit,
    DomContentLoaded,
    Load,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitConditionV2 {
    ElementVisible {
        target: ActionTargetV2,
    },
    ElementHidden {
        target: ActionTargetV2,
    },
    TextContains {
        target: ActionTargetV2,
        text: String,
    },
    UrlMatches {
        pattern: String,
    },
    DocumentReady {
        state: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum CaptureKindV2 {
    Viewport,
    FullPage,
    Element,
}

/// Wire image encoding for a capture. PNG is the default: JPEG ringing degrades
/// small page text, which is what an agent reads a screenshot for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum CaptureFormatV2 {
    #[default]
    Png,
    Jpeg,
}

impl CaptureFormatV2 {
    /// Value for CDP `Page.captureScreenshot.format`.
    pub const fn cdp(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }

    /// MIME type for an MCP `image` content block.
    pub const fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    /// Artifact file extension, and the only one valid for that artifact.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionV2 {
    Navigate {
        url: String,
        #[serde(default)]
        wait: Option<NavigationWait>,
    },
    Back,
    Forward,
    Reload,
    Stop,
    TabList,
    TabNew {
        url: String,
    },
    TabActivate {
        tab_id: String,
    },
    TabClose {
        tab_id: String,
    },
    Observe {
        #[serde(default)]
        all_frames: bool,
        #[serde(default)]
        include_shadow_dom: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<u32>,
        /// Return only elements a person can see. Absent keeps the historical
        /// behaviour (every matching element); the MCP entry point sends true.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        visible_only: Option<bool>,
        /// Cap on returned elements, in document order. Dropped elements are
        /// reported through `truncated`, never silently.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_elements: Option<u32>,
        /// Also fetch the engine's accessibility tree. Absent means yes, which
        /// keeps older clients byte-identical.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_accessibility: Option<bool>,
        /// Cap on the page-text excerpt, in characters. It can only lower the
        /// wire cap (`OBSERVATION_CHARS`); the shortfall is reported through
        /// `truncated`. Absent keeps the historical full excerpt.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_text_chars: Option<u32>,
    },
    FrameList,
    Click {
        target: ActionTargetV2,
        #[serde(default = "default_click_count")]
        click_count: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        button: Option<String>,
        /// Held modifier keys: `alt`, `ctrl`, `meta`, `shift`. Absent means none;
        /// see [`modifier_mask`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        modifiers: Vec<String>,
    },
    Hover {
        target: ActionTargetV2,
    },
    Drag {
        from: ActionTargetV2,
        to: ActionTargetV2,
    },
    Fill {
        target: ActionTargetV2,
        text: String,
        #[serde(default = "default_true")]
        replace: bool,
    },
    Type {
        target: ActionTargetV2,
        text: String,
        #[serde(default)]
        submit: bool,
    },
    PressKey {
        keys: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<ActionTargetV2>,
    },
    Check {
        target: ActionTargetV2,
        checked: bool,
    },
    SelectOption {
        target: ActionTargetV2,
        values: Vec<String>,
    },
    Scroll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<ActionTargetV2>,
        x: i32,
        y: i32,
    },
    Wait {
        condition: WaitConditionV2,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },
    Screenshot {
        capture: CaptureKindV2,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<ActionTargetV2>,
        /// Omitted means PNG.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<CaptureFormatV2>,
        /// JPEG only, 1..=100. Rejected for PNG rather than silently ignored.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quality: Option<u8>,
    },
    DialogList,
    DialogHandle {
        dialog_id: String,
        accept: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_text: Option<String>,
    },
    Upload {
        target: ActionTargetV2,
        files: Vec<String>,
    },
    DownloadList,
    DownloadCancel {
        download_id: String,
    },
    Diagnostics {
        #[serde(default)]
        filter: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<u32>,
        /// Keep entries recorded at or after this time (ms since the Unix epoch,
        /// the clock of `DiagnosticV2::at_ms`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since_ms: Option<u64>,
        /// Keep entries recorded strictly before this time; with `since_ms` the
        /// window is closed-open, `[since_ms, until_ms)`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<u64>,
    },
    ClearScopeStorage {
        scope: Scope,
    },
}

const fn default_click_count() -> u8 {
    1
}

/// CDP `Input.dispatchMouseEvent.modifiers` bits: Alt=1, Ctrl=2, Meta=4, Shift=8.
/// A repeated key counts once; an unknown name is an error naming it.
pub fn modifier_mask(modifiers: &[String]) -> Result<u8, String> {
    let mut mask = 0;
    for modifier in modifiers {
        mask |= match modifier.as_str() {
            "alt" => 1,
            "ctrl" => 2,
            "meta" => 4,
            "shift" => 8,
            other => {
                return Err(format!(
                    "unknown modifier {other}; use alt, ctrl, meta or shift"
                ));
            }
        };
    }
    Ok(mask)
}
const fn default_true() -> bool {
    true
}

impl ActionV2 {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Navigate { .. } => "navigate",
            Self::Back => "back",
            Self::Forward => "forward",
            Self::Reload => "reload",
            Self::Stop => "stop",
            Self::TabList => "tab_list",
            Self::TabNew { .. } => "tab_new",
            Self::TabActivate { .. } => "tab_activate",
            Self::TabClose { .. } => "tab_close",
            Self::Observe { .. } => "observe",
            Self::FrameList => "frame_list",
            Self::Click { .. } => "click",
            Self::Hover { .. } => "hover",
            Self::Drag { .. } => "drag",
            Self::Fill { .. } => "fill",
            Self::Type { .. } => "type",
            Self::PressKey { .. } => "press_key",
            Self::Check { .. } => "check",
            Self::SelectOption { .. } => "select_option",
            Self::Scroll { .. } => "scroll",
            Self::Wait { .. } => "wait",
            Self::Screenshot { .. } => "screenshot",
            Self::DialogList => "dialog_list",
            Self::DialogHandle { .. } => "dialog_handle",
            Self::Upload { .. } => "upload",
            Self::DownloadList => "download_list",
            Self::DownloadCancel { .. } => "download_cancel",
            Self::Diagnostics { .. } => "diagnostics",
            Self::ClearScopeStorage { .. } => "clear_scope_storage",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsV2 {
    pub observation_chars: usize,
    pub observation_elements: usize,
    pub screenshot_bytes: usize,
}

impl Default for LimitsV2 {
    fn default() -> Self {
        Self {
            observation_chars: OBSERVATION_CHARS,
            observation_elements: OBSERVATION_ELEMENTS,
            screenshot_bytes: SCREENSHOT_BYTES,
        }
    }
}

impl LimitsV2 {
    pub fn clamped(self) -> Self {
        Self {
            observation_chars: self.observation_chars.clamp(1, OBSERVATION_CHARS),
            observation_elements: self.observation_elements.clamp(1, OBSERVATION_ELEMENTS),
            screenshot_bytes: self.screenshot_bytes.clamp(1, SCREENSHOT_BYTES),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserRequestV2 {
    pub schema_version: u32,
    pub request_id: RequestId,
    pub scope: Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetRef>,
    pub action: ActionV2,
    pub deadline_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_document: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<LimitsV2>,
}

impl BrowserRequestV2 {
    pub fn validate(&self, now_ms: u64) -> Result<(), BrowserErrorV2> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(BrowserErrorV2::new(
                ErrorClassV2::InvalidParams,
                format!("unsupported schema_version {}", self.schema_version),
            ));
        }
        if self.deadline_ms <= now_ms {
            return Err(BrowserErrorV2::new(
                ErrorClassV2::Timeout,
                "command expired before execution",
            ));
        }
        let needs_target = !matches!(
            &self.action,
            ActionV2::TabList
                | ActionV2::TabNew { .. }
                | ActionV2::DialogList
                | ActionV2::DialogHandle { .. }
                | ActionV2::DownloadList
                | ActionV2::DownloadCancel { .. }
                | ActionV2::ClearScopeStorage { .. }
        );
        if needs_target && self.target.is_none() {
            return Err(BrowserErrorV2::new(
                ErrorClassV2::InvalidParams,
                "action requires an explicit target",
            ));
        }
        if !needs_target && self.target.is_some() {
            return Err(BrowserErrorV2::new(
                ErrorClassV2::InvalidParams,
                "action must omit target",
            ));
        }
        if let ActionV2::Diagnostics {
            since_ms: Some(since),
            until_ms: Some(until),
            ..
        } = &self.action
            && since >= until
        {
            return Err(BrowserErrorV2::new(
                ErrorClassV2::InvalidParams,
                "since_ms must be earlier than until_ms",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClassV2 {
    InvalidParams,
    UnsupportedCapability,
    ProjectUnavailable,
    TargetUnavailable,
    ProviderUnavailable,
    StaleDocument,
    StaleElement,
    AmbiguousTarget,
    PageNotReady,
    NotInteractable,
    Timeout,
    Cancelled,
    UserInterrupted,
    UnknownAfterDispatch,
    RequestExpired,
    NavigationDenied,
    Internal,
    /// A locator resolved to nothing: the page is fine, the selector is not.
    /// Kept apart from [`Self::TargetUnavailable`] so an agent does not retry a
    /// missing element as if the panel or tab were broken.
    ElementNotFound,
}

impl ErrorClassV2 {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidParams => "invalid_params",
            Self::UnsupportedCapability => "unsupported_capability",
            Self::ProjectUnavailable => "project_unavailable",
            Self::TargetUnavailable => "target_unavailable",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::StaleDocument => "stale_document",
            Self::StaleElement => "stale_element",
            Self::AmbiguousTarget => "ambiguous_target",
            Self::PageNotReady => "page_not_ready",
            Self::NotInteractable => "not_interactable",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::UserInterrupted => "user_interrupted",
            Self::UnknownAfterDispatch => "unknown_after_dispatch",
            Self::RequestExpired => "request_expired",
            Self::NavigationDenied => "navigation_denied",
            Self::Internal => "internal",
            Self::ElementNotFound => "element_not_found",
        }
    }

    pub const fn retry_policy(self) -> RetryPolicyV2 {
        match self {
            Self::Timeout | Self::TargetUnavailable | Self::PageNotReady => RetryPolicyV2::Safe,
            Self::StaleDocument
            | Self::StaleElement
            | Self::AmbiguousTarget
            | Self::ElementNotFound
            | Self::UnknownAfterDispatch
            | Self::UserInterrupted => RetryPolicyV2::ObserveFirst,
            _ => RetryPolicyV2::Never,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryPolicyV2 {
    Safe,
    ObserveFirst,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserErrorV2 {
    pub class: ErrorClassV2,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<serde_json::Value>,
}

impl std::fmt::Display for BrowserErrorV2 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.class.code(), self.message)
    }
}

impl std::error::Error for BrowserErrorV2 {}

impl BrowserErrorV2 {
    pub fn new(class: ErrorClassV2, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
            detail: None,
        }
    }

    pub fn from_ref_mismatch(mismatch: RefMismatch) -> Self {
        let class = match mismatch {
            RefMismatch::Document => ErrorClassV2::StaleDocument,
            _ => ErrorClassV2::StaleElement,
        };
        Self::new(
            class,
            format!("element reference no longer matches this {mismatch}; observe again"),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationStateV2 {
    Accepted,
    Running,
    AwaitingUser,
    Completed,
    Failed,
    Cancelled,
    UnknownAfterDispatch,
    Expired,
}

impl OperationStateV2 {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed
                | Self::Failed
                | Self::Cancelled
                | Self::UnknownAfterDispatch
                | Self::Expired
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationV2 {
    pub target: TargetRef,
    pub frame_id: String,
    pub document_id: String,
    pub snapshot_id: String,
    pub url: String,
    pub title: String,
    pub loading: bool,
    /// Pixel viewport at snapshot time. Optional so older results still parse.
    #[serde(default, skip_serializing_if = "ViewportV2::is_default")]
    pub viewport: ViewportV2,
    #[serde(default)]
    pub frames: Vec<FrameInfoV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextExcerptV2>,
    #[serde(default)]
    pub elements: Vec<ElementInfoV2>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub truncated: Vec<TruncationV2>,
    /// Bounded CEF/CDP accessibility nodes captured with the observation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accessibility: Vec<AxNodeV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_page: Option<u32>,
}

/// Stable tab identity for the native v2 wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabInfoV2 {
    pub tab_id: String,
    pub target: TargetRef,
    pub url: String,
    pub title: String,
    pub active: bool,
    /// `idle`/`agent_operating`/`awaiting_user`/`user_taking_over`.
    #[serde(default = "default_takeover_state")]
    pub state: String,
    /// The tab whose `target=_blank` / `window.open` opened this one. Absent for
    /// tabs the person or the agent opened directly. Survives the opener closing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opener: Option<TargetRef>,
}

fn default_takeover_state() -> String {
    crate::takeover::TakeoverState::Idle.code().to_owned()
}

/// One node from `Accessibility.getFullAXTree`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AxNodeV2 {
    pub role: String,
    pub name: String,
    pub ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_dom_node_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
}

/// CSS-pixel viewport captured with an observation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewportV2 {
    pub width: u32,
    pub height: u32,
    pub scroll_x: i32,
    pub scroll_y: i32,
}

impl ViewportV2 {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameInfoV2 {
    pub frame_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub url: String,
    pub is_main: bool,
    pub cross_origin: bool,
    pub oopif: bool,
    /// `loaded`, or `unavailable` plus a reason.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextExcerptV2 {
    pub text: String,
    pub total_chars: usize,
    pub returned_chars: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementInfoV2 {
    pub element: ElementRefV2,
    pub role: String,
    pub name: String,
    pub tag: String,
    pub visible: bool,
    pub enabled: bool,
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TruncationV2 {
    pub kind: String,
    pub total: usize,
    pub returned: usize,
    pub reason: String,
}

/// One captured image. The pixels never travel on this wire: `artifact` is a
/// path relative to [`screenshots_root`] and the consumer opens it through a
/// sandboxed root.
///
/// `width`/`height` are device pixels read from the image header, not CSS
/// pixels. They are deliberately not accompanied by a CSS size here so a
/// consumer cannot mistake one for the other; the CSS viewport lives in
/// [`ObservationV2::viewport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureV2 {
    /// What was asked for, echoed back so a cached result stays self-describing.
    pub kind: CaptureKindV2,
    pub format: CaptureFormatV2,
    /// `format.mime()`, stored so an older reader need not know the mapping.
    pub mime: String,
    /// Decoded image length in bytes. Always `<= LimitsV2::screenshot_bytes`.
    pub bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Relative artifact id, e.g.
    /// `screenshots/20261124T093012Z-project-p7-viewport-3f9a1c2b.png`.
    /// Never absolute, never contains `..`, never contains a URL or page text.
    pub artifact: String,
    /// Frame the pixels came from. `main` for viewport/full-page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    /// Only ever set when a capture was cropped. Over-budget captures are
    /// rejected instead, so this stays `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<TruncationV2>,
}

/// One frame in the tab's frame tree. Cross-origin frames are read through an
/// isolated world; `elements` use frame-local CSS coordinates and `offset` is
/// the owner iframe's content-box origin in its parent frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameV2 {
    pub frame_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub depth: u32,
    pub url: String,
    pub origin: String,
    /// `loaded` / `unavailable`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub elements: Vec<FrameElementV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<ViewportV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<PointV2>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameElementV2 {
    pub role: String,
    pub name: String,
    pub tag: String,
    /// Frame-local CSS pixels, rounded to integers so the wire stays `Eq`.
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub visible: bool,
    pub enabled: bool,
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointV2 {
    pub x: i32,
    pub y: i32,
}

/// One JS dialog blocking a renderer, awaiting a product answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogV2 {
    pub dialog_id: String,
    pub target: TargetRef,
    /// `alert` / `confirm` / `prompt` / `before_unload`.
    pub kind: String,
    pub message: String,
    /// Only set for prompts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_prompt: Option<String>,
    /// `before_unload` only: the unload was a reload rather than a navigation.
    #[serde(default)]
    pub is_reload: bool,
    pub opened_at_ms: u64,
}

/// One popup/new-window attempt that was blocked and recorded. Popups are never
/// opened as untracked browsers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PopupV2 {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opener: Option<TargetRef>,
    pub at_ms: u64,
}

/// One console message, page error or failed request. Bodies, headers and
/// credential-bearing query values are never included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticV2 {
    pub at_ms: u64,
    /// `console` / `page_error` / `request_failed` / `request_slow`.
    pub kind: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// HTTP status of a request record, when the server answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// How long a request record ran, request start to finish or failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// The engine's resource type of a request record, e.g. `Document`, `Fetch`, `Image`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
}

/// One browser download. The file always lives under the product downloads
/// root; the product decides whether/how to surface it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadV2 {
    pub download_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetRef>,
    pub url: String,
    pub suggested_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `in_progress` / `completed` / `canceled` / `interrupted`.
    pub state: String,
    pub received_bytes: u64,
    pub total_bytes: u64,
    pub percent: i32,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt_reason: Option<String>,
}

/// Paginated diagnostics for one target, newest entries first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsV2 {
    pub entries: Vec<DiagnosticV2>,
    /// Entries evicted from the bounded ring since the target was created.
    pub dropped: u64,
    /// More matching entries exist after this page.
    pub truncated: bool,
    /// Requests observed on the target (a summary count, not a log of each).
    pub requests: u64,
}

/// Page size used by both the GUI and the MCP tool.
pub const DIAGNOSTICS_PAGE_SIZE: usize = 50;

/// Result envelope. `unknown_after_dispatch` is a terminal state: the caller must
/// observe again, never replay the write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserResultV2 {
    pub schema_version: u32,
    pub request_id: RequestId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub status: OperationStateV2,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<ObservationV2>,
    /// `Screenshot` results carry the capture reference here. The image itself is
    /// an artifact on disk, never inline. Optional so older results still parse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<CaptureV2>,
    /// `TabList` results carry the stable tab/target list here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tabs: Option<Vec<TabInfoV2>>,
    /// `DialogList` / `DialogHandle` results: dialogs still blocking a renderer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialogs: Option<Vec<DialogV2>>,
    /// `DialogList` results: popup attempts blocked and recorded (newest kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popups: Option<Vec<PopupV2>>,
    /// `Diagnostics` results: paginated console/error/network entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<DiagnosticsV2>,
    /// `DownloadList` / `DownloadCancel` results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloads: Option<Vec<DownloadV2>>,
    /// `FrameList` results: full frame tree with cross-origin content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<FrameV2>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<BrowserErrorV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
}

impl BrowserResultV2 {
    /// Terminal failure result for a request that never produced an observation.
    pub fn failure(
        request: &BrowserRequestV2,
        status: OperationStateV2,
        error: BrowserErrorV2,
    ) -> Self {
        let operation_id: String = request.request_id.clone().into();
        Self {
            schema_version: SCHEMA_VERSION,
            request_id: request.request_id.clone(),
            operation_id: Some(operation_id),
            status,
            target: request.target.clone(),
            document_id: None,
            observation: None,
            capture: None,
            tabs: None,
            dialogs: None,
            popups: None,
            diagnostics: None,
            downloads: None,
            frames: None,
            error: Some(error),
            finished_at_ms: Some(crate::legacy::now_ms()),
        }
    }
}

/// Why a legacy request cannot be safely converted to v2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationError {
    /// The legacy action has no explicit target/document; it must be re-issued
    /// with a v2 target and snapshot ref.
    MissingTarget,
    /// Synthetic DOM `click()`/value writes are not engine input. Converting
    /// them silently would change semantics and could double-submit.
    SyntheticDomNotConvertible,
    /// The legacy action has no v2 equivalent at all.
    NoEquivalent,
}

impl std::fmt::Display for MigrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::MissingTarget => {
                "legacy request has no explicit v2 target; re-observe and re-issue"
            }
            Self::SyntheticDomNotConvertible => {
                "legacy synthetic DOM action cannot be converted to engine input"
            }
            Self::NoEquivalent => "legacy action has no v2 equivalent",
        })
    }
}

/// Convert only the parts of the legacy wire that are semantically identical.
/// Anything touching page input or implicit targets returns a migration error.
pub fn migrate_legacy(
    action: &crate::legacy::BrowserAction,
    tab_id: Option<usize>,
) -> Result<ActionV2, MigrationError> {
    use crate::legacy::BrowserAction as L;
    let tab = || {
        tab_id
            .map(|id| format!("tab-{id}"))
            .ok_or(MigrationError::MissingTarget)
    };
    match action {
        L::ListTabs => Ok(ActionV2::TabList),
        L::OpenTab { url } => Ok(ActionV2::TabNew { url: url.clone() }),
        L::SelectTab => Ok(ActionV2::TabActivate { tab_id: tab()? }),
        L::CloseTab => Ok(ActionV2::TabClose { tab_id: tab()? }),
        L::Navigate { url } => Ok(ActionV2::Navigate {
            url: url.clone(),
            wait: None,
        }),
        L::Back => Ok(ActionV2::Back),
        L::Forward => Ok(ActionV2::Forward),
        L::Reload => Ok(ActionV2::Reload),
        L::Observe | L::ObserveV2 => Err(MigrationError::MissingTarget),
        L::Click { .. } | L::Fill { .. } | L::Scroll { .. } => {
            Err(MigrationError::SyntheticDomNotConvertible)
        }
        L::ClickRef { .. } | L::FillRef { .. } => Err(MigrationError::MissingTarget),
    }
}

#[cfg(test)]
mod modifier_tests {
    use super::*;

    #[test]
    fn click_modifiers_roundtrip_and_default_to_empty() {
        // A click written before the field existed still parses, with no keys.
        let old: ActionV2 = serde_json::from_str(
            r##"{"kind":"click","target":{"frame":"main","locator":{"kind":"css","selector":"#a"}}}"##,
        )
        .unwrap();
        let ActionV2::Click {
            modifiers,
            click_count,
            ..
        } = &old
        else {
            panic!("expected a click, got {old:?}");
        };
        assert!(modifiers.is_empty());
        assert_eq!(*click_count, 1);
        // Empty modifiers stay off the wire so existing goldens are unchanged.
        let text = serde_json::to_string(&old).unwrap();
        assert!(!text.contains("modifiers"), "{text}");
        // A click with keys round-trips them in order.
        let with: ActionV2 = serde_json::from_str(
            r##"{"kind":"click","target":{"frame":"main","locator":{"kind":"css","selector":"#a"}},"modifiers":["shift","meta"]}"##,
        )
        .unwrap();
        let again: ActionV2 = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(with, again);
        let ActionV2::Click { modifiers, .. } = with else {
            unreachable!()
        };
        assert_eq!(modifiers, vec!["shift".to_owned(), "meta".to_owned()]);
    }

    #[test]
    fn modifier_bits_follow_cdp_mask() {
        let mask = |names: &[&str]| {
            modifier_mask(
                &names
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(mask(&[]), Ok(0));
        assert_eq!(mask(&["alt"]), Ok(1));
        assert_eq!(mask(&["ctrl"]), Ok(2));
        assert_eq!(mask(&["meta"]), Ok(4));
        assert_eq!(mask(&["shift"]), Ok(8));
        assert_eq!(mask(&["shift", "ctrl"]), Ok(10));
        assert_eq!(mask(&["alt", "ctrl", "meta", "shift"]), Ok(15));
        // A repeated key does not add its bit twice.
        assert_eq!(mask(&["shift", "shift"]), Ok(8));
        assert!(mask(&["hyper"]).unwrap_err().contains("hyper"));
    }
}
