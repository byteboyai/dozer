//! 现有 41 个 MCP 工具的能力声明(spec `2026-12-11-panel-capability-mcp-design.md`
//! §4、§7、§7.5)。注册表是**唯一**的工具清单:`McpFeatures` 的开关分组从这里
//! 派生,helper profile 的层次判定也从这里读。
//!
//! 声明顺序就是 `McpFeatures::tool_names()` 的输出顺序(组按 memory、summary、
//! todos、preview、file_edit、browser 排,组内顺序与此前手写的清单逐字一致),
//! 现有测试与 `tests/fixtures/tools_list_golden.json` 兜住这一点。

pub use dozer_capability::ExecLocation;
use dozer_capability::{CapabilityDecl, CapabilityPolicy, Concurrency, GuiExec, Layer};

const PREVIEW_TIMEOUT_MS: u64 = dozer_core::protocol::PREVIEW_COMMAND_TIMEOUT_MS;
/// 单个浏览器动作的等待上限;各工具真实 deadline 另按自身参数下发,这里只声明默认。
const BROWSER_TIMEOUT_MS: u64 = dozer_core::browser_use::v2::READ_TIMEOUT_MS;

const fn decl(
    name: &'static str,
    panel: &'static str,
    group: &'static str,
    policy: CapabilityPolicy,
    exec: ExecLocation,
) -> CapabilityDecl {
    CapabilityDecl {
        name,
        panel,
        group,
        policy,
        exec,
        requires_session: false,
    }
}

/// 浏览器 v2 的动作一律走 GUI、每项目串行;`mutating` 与
/// `browser_capability::is_read_only` 一致(四个只读动作),`cancellable`
/// 全开(总线支持 query/cancel)。
const fn browser_use(mutating: bool) -> ExecLocation {
    ExecLocation::Gui(GuiExec {
        concurrency: Concurrency::SerialPerProject,
        timeout_ms: BROWSER_TIMEOUT_MS,
        mutating,
        cancellable: true,
    })
}

/// A write (or otherwise state-changing) browser action.
const fn browser(name: &'static str, policy: CapabilityPolicy) -> CapabilityDecl {
    decl(name, "browser", "browser", policy, browser_use(true))
}

/// A read-only browser action (`targets`/`observe`/`screenshot`/`wait`); an
/// expiry is `expired`, never `unknown_after_dispatch`.
const fn browser_read(name: &'static str, policy: CapabilityPolicy) -> CapabilityDecl {
    decl(name, "browser", "browser", policy, browser_use(false))
}

/// 逐条声明。`names_in_group` 只按这张表过滤,不再另有一份名单。
pub const DECLS: &[CapabilityDecl] = &[
    // memory:项目里的长期记忆(daemon 直接读写)。
    decl(
        "write_memory",
        "project",
        "memory",
        CapabilityPolicy::Write,
        ExecLocation::Daemon,
    ),
    decl(
        "list_memories",
        "project",
        "memory",
        CapabilityPolicy::ReadOnly,
        ExecLocation::Daemon,
    ),
    decl(
        "get_memory",
        "project",
        "memory",
        CapabilityPolicy::ReadOnly,
        ExecLocation::Daemon,
    ),
    // summary:会话摘要,必须与会话绑定,没有会话时不列出(spec §7.4)。
    CapabilityDecl {
        requires_session: true,
        ..decl(
            "submit_session_summary",
            "conversations",
            "summary",
            CapabilityPolicy::Write,
            ExecLocation::Daemon,
        )
    },
    // todos
    decl(
        "list_todos",
        "todo",
        "todos",
        CapabilityPolicy::ReadOnly,
        ExecLocation::Daemon,
    ),
    decl(
        "add_todo",
        "todo",
        "todos",
        CapabilityPolicy::Write,
        ExecLocation::Daemon,
    ),
    decl(
        "toggle_todo",
        "todo",
        "todos",
        CapabilityPolicy::Write,
        ExecLocation::Daemon,
    ),
    decl(
        "edit_todo_text",
        "todo",
        "todos",
        CapabilityPolicy::Write,
        ExecLocation::Daemon,
    ),
    // preview:缓存读在 dozerd,GUI 动作转给界面;locate 已在 L1。
    decl(
        "get_preview_context",
        "files",
        "preview",
        CapabilityPolicy::ReadOnly,
        ExecLocation::Cached,
    ),
    decl(
        "preview_navigate",
        "files",
        "preview",
        CapabilityPolicy::ReadOnly,
        ExecLocation::Gui(GuiExec {
            // P3: preview navigation is a one-shot command; a burst (agent
            // navigating several locations) must not queue behind one another.
            concurrency: Concurrency::Parallel,
            timeout_ms: PREVIEW_TIMEOUT_MS,
            mutating: false,
            cancellable: false,
        }),
    ),
    decl(
        "locate_in_file",
        "files",
        "preview",
        CapabilityPolicy::ReadOnly,
        ExecLocation::Local,
    ),
    // file_edit:进程内精确编辑。helper 不记编辑历史(O8)。
    decl(
        "apply_precise_edit",
        "files",
        "file_edit",
        CapabilityPolicy::Write,
        ExecLocation::Local,
    ),
    // browser:29 个工具,全部转 GUI 执行(读类只读,其余按写)。
    browser_read("browser_targets", CapabilityPolicy::ReadOnly),
    browser("browser_tab_new", CapabilityPolicy::Write),
    browser("browser_tab_activate", CapabilityPolicy::Write),
    browser("browser_tab_close", CapabilityPolicy::Write),
    browser("browser_back", CapabilityPolicy::Write),
    browser("browser_forward", CapabilityPolicy::Write),
    browser("browser_reload", CapabilityPolicy::Write),
    browser_read("browser_observe", CapabilityPolicy::ReadOnly),
    browser("browser_navigate", CapabilityPolicy::Write),
    browser("browser_operation", CapabilityPolicy::ReadOnly),
    browser("browser_cancel", CapabilityPolicy::Write),
    browser("browser_click", CapabilityPolicy::Write),
    browser("browser_fill", CapabilityPolicy::Write),
    browser("browser_hover", CapabilityPolicy::Write),
    browser("browser_type", CapabilityPolicy::Write),
    browser("browser_press_key", CapabilityPolicy::Write),
    browser("browser_check", CapabilityPolicy::Write),
    browser("browser_select", CapabilityPolicy::Write),
    browser("browser_scroll", CapabilityPolicy::Write),
    browser_read("browser_wait", CapabilityPolicy::Write),
    browser("browser_drag", CapabilityPolicy::Write),
    browser_read("browser_screenshot", CapabilityPolicy::ReadOnly),
    browser("browser_dialogs", CapabilityPolicy::ReadOnly),
    browser("browser_dialog", CapabilityPolicy::Write),
    browser("browser_diagnostics", CapabilityPolicy::ReadOnly),
    browser("browser_frames", CapabilityPolicy::ReadOnly),
    browser("browser_upload", CapabilityPolicy::Write),
    browser("browser_downloads", CapabilityPolicy::ReadOnly),
    browser("browser_cancel_download", CapabilityPolicy::Write),
    // git_log:首个新增面板能力(P5),声明与实现在 dozer-git-log。
    dozer_git_log::LIST.decl,
    dozer_git_log::FILES.decl,
    dozer_git_log::SELECTION.decl,
];

/// 某个执行位置属于哪一层;未声明过的名字返回 `None`。
pub fn layer_of(name: &str) -> Option<Layer> {
    DECLS
        .iter()
        .find(|d| d.name == name)
        .map(|d| d.exec.layer())
}

/// 这个工具是否必须要一个 Dozer 会话才能用(spec §7.4 的 `requires_session`)。
/// 未声明过的名字返回 `false`。
pub fn requires_session(name: &str) -> bool {
    DECLS
        .iter()
        .find(|d| d.name == name)
        .is_some_and(|d| d.requires_session)
}

/// 某个开关组的工具名,保持 [`DECLS`] 的声明顺序。
pub fn names_in_group(group: &str) -> Vec<&'static str> {
    DECLS
        .iter()
        .filter(|d| d.group == group)
        .map(|d| d.name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P4: the declared `mutating` flag must match the browser adapter's
    /// read-only set, and every browser action is serial + cancellable.
    #[test]
    fn only_the_four_read_actions_are_non_mutating() {
        let read_only = [
            "browser_targets",
            "browser_observe",
            "browser_screenshot",
            "browser_wait",
        ];
        let mut seen = 0;
        for decl in DECLS.iter().filter(|decl| decl.group == "browser") {
            let ExecLocation::Gui(exec) = decl.exec else {
                panic!("{} must be a Gui capability", decl.name);
            };
            seen += 1;
            assert_eq!(
                exec.concurrency,
                Concurrency::SerialPerProject,
                "{}",
                decl.name
            );
            assert!(exec.cancellable, "{}", decl.name);
            if read_only.contains(&decl.name) {
                assert!(!exec.mutating, "{} must be read-only", decl.name);
            } else {
                assert!(exec.mutating, "{} must be mutating", decl.name);
            }
        }
        assert_eq!(seen, 29, "all 29 browser tools are declared");
    }
}
