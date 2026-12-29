//! 现有 61 个 MCP 工具(48 个面板工具 + 3 个 git_log + 10 个 ssh)的能力声明(spec `2026-12-11-panel-capability-mcp-design.md`
//! §4、§7、§7.5)。注册表是**唯一**的工具清单:`McpFeatures` 的开关分组从这里
//! 派生,helper profile 的层次判定也从这里读。
//!
//! 声明顺序就是 `McpFeatures::tool_names()` 的输出顺序(组按 memory、summary、
//! todos、preview、file_edit、browser 排,组内顺序与此前手写的清单逐字一致),
//! 现有测试与 `tests/fixtures/tools_list_golden.json` 兜住这一点。

use dozer_capability::{CapabilityDecl, Layer};
pub use dozer_capability::{CapabilityPolicy, ExecLocation};

/// 逐条声明。`names_in_group` 只按这张表过滤,不再另有一份名单。
pub const DECLS: &[CapabilityDecl] = &[
    // memory:项目里的长期记忆(daemon 直接读写;声明在 dozer-panel-project)。
    dozer_panel_project::capabilities::WRITE_MEMORY.decl,
    dozer_panel_project::capabilities::LIST_MEMORIES.decl,
    dozer_panel_project::capabilities::GET_MEMORY.decl,
    // summary:会话摘要,必须与会话绑定,没有会话时不列出(spec §7.4)。
    dozer_panel_conversations::capabilities::SUBMIT_SESSION_SUMMARY.decl,
    // todos(声明在面板库,处理器在 dozer-mcp/dozerd)。
    dozer_panel_todo::capabilities::LIST_TODOS.decl,
    dozer_panel_todo::capabilities::ADD_TODO.decl,
    dozer_panel_todo::capabilities::TOGGLE_TODO.decl,
    dozer_panel_todo::capabilities::EDIT_TODO_TEXT.decl,
    dozer_panel_todo::capabilities::LIST_TODO_CATEGORIES.decl,
    dozer_panel_todo::capabilities::ADD_TODO_CATEGORY.decl,
    dozer_panel_todo::capabilities::SET_TODO_CATEGORY.decl,
    dozer_panel_todo::capabilities::SET_TODO_STATUS.decl,
    dozer_panel_todo::capabilities::GET_TODO_COMMITS.decl,
    dozer_panel_todo::capabilities::SUBMIT_TODO_COMMIT_REVIEW.decl,
    dozer_panel_todo::capabilities::SUBMIT_TODO_REQUIREMENT_REVIEW.decl,
    // preview:缓存读在 dozerd,GUI 动作转给界面;locate 已在 L1(声明在 dozer-panel-files)。
    dozer_panel_files::capabilities::GET_PREVIEW_CONTEXT.decl,
    dozer_panel_files::capabilities::PREVIEW_NAVIGATE.decl,
    dozer_panel_files::capabilities::LOCATE_IN_FILE.decl,
    // file_edit:进程内精确编辑。helper 不记编辑历史(O8)。
    dozer_panel_files::capabilities::APPLY_PRECISE_EDIT.decl,
    // browser:29 个工具,全部转 GUI 执行(读类只读,其余按写)。
    dozer_panel_browser::capabilities::BROWSER_TARGETS.decl,
    dozer_panel_browser::capabilities::BROWSER_TAB_NEW.decl,
    dozer_panel_browser::capabilities::BROWSER_TAB_ACTIVATE.decl,
    dozer_panel_browser::capabilities::BROWSER_TAB_CLOSE.decl,
    dozer_panel_browser::capabilities::BROWSER_BACK.decl,
    dozer_panel_browser::capabilities::BROWSER_FORWARD.decl,
    dozer_panel_browser::capabilities::BROWSER_RELOAD.decl,
    dozer_panel_browser::capabilities::BROWSER_OBSERVE.decl,
    dozer_panel_browser::capabilities::BROWSER_NAVIGATE.decl,
    dozer_panel_browser::capabilities::BROWSER_OPERATION.decl,
    dozer_panel_browser::capabilities::BROWSER_CANCEL.decl,
    dozer_panel_browser::capabilities::BROWSER_CLICK.decl,
    dozer_panel_browser::capabilities::BROWSER_FILL.decl,
    dozer_panel_browser::capabilities::BROWSER_HOVER.decl,
    dozer_panel_browser::capabilities::BROWSER_TYPE.decl,
    dozer_panel_browser::capabilities::BROWSER_PRESS_KEY.decl,
    dozer_panel_browser::capabilities::BROWSER_CHECK.decl,
    dozer_panel_browser::capabilities::BROWSER_SELECT.decl,
    dozer_panel_browser::capabilities::BROWSER_SCROLL.decl,
    dozer_panel_browser::capabilities::BROWSER_WAIT.decl,
    dozer_panel_browser::capabilities::BROWSER_DRAG.decl,
    dozer_panel_browser::capabilities::BROWSER_SCREENSHOT.decl,
    dozer_panel_browser::capabilities::BROWSER_DIALOGS.decl,
    dozer_panel_browser::capabilities::BROWSER_DIALOG.decl,
    dozer_panel_browser::capabilities::BROWSER_DIAGNOSTICS.decl,
    dozer_panel_browser::capabilities::BROWSER_FRAMES.decl,
    dozer_panel_browser::capabilities::BROWSER_UPLOAD.decl,
    dozer_panel_browser::capabilities::BROWSER_DOWNLOADS.decl,
    dozer_panel_browser::capabilities::BROWSER_CANCEL_DOWNLOAD.decl,
    // git_log:首个新增面板能力(P5),声明与实现在 dozer-git-log。
    dozer_git_log::LIST.decl,
    dozer_git_log::FILES.decl,
    dozer_git_log::SELECTION.decl,
    // ssh:外部 agent 操作用户配置的 SSH 主机(声明在 dozer-panel-ssh)。
    dozer_panel_ssh::LIST_HOSTS.decl,
    dozer_panel_ssh::EXEC.decl,
    dozer_panel_ssh::TERMINAL_WAIT.decl,
    dozer_panel_ssh::SFTP_LIST.decl,
    dozer_panel_ssh::SFTP_REVEAL.decl,
    dozer_panel_ssh::SFTP_READ.decl,
    dozer_panel_ssh::SFTP_WRITE.decl,
    dozer_panel_ssh::SFTP_REMOVE.decl,
    dozer_panel_ssh::SFTP_UPLOAD.decl,
    dozer_panel_ssh::SFTP_DOWNLOAD.decl,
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
