//! 注册表就是"现有 61 个工具 + 它们的层次/组/策略"的唯一声明处。
//! 名字必须与 `tests/fixtures/tools_list_golden.json` 逐字一致。

use dozer_capability::{CapabilityDecl, ExecLocation, Layer};
use dozer_mcp::server::DozerMcpServer;
use serde_json::Value;

fn golden_names() -> Vec<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/tools_list_golden.json");
    let tools: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut names: Vec<String> = tools
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

#[test]
fn registry_names_equal_the_golden_tools_list() {
    let mut names: Vec<&str> = dozer_mcp::registry::DECLS.iter().map(|d| d.name).collect();
    assert_eq!(names.len(), 61, "注册表应恰好声明 61 条能力");
    names.sort();
    let mut dedup = names.clone();
    dedup.dedup();
    assert_eq!(names, dedup, "不应有重复的能力名");
    assert_eq!(names, golden_names());
}

#[test]
fn registry_groups_match_the_feature_groups() {
    let expected: [(&str, &[&str]); 8] = [
        ("memory", &["write_memory", "list_memories", "get_memory"]),
        ("summary", &["submit_session_summary"]),
        (
            "todos",
            &[
                "list_todos",
                "add_todo",
                "toggle_todo",
                "edit_todo_text",
                "list_todo_categories",
                "add_todo_category",
                "set_todo_category",
                "set_todo_status",
                "get_todo_commits",
                "submit_todo_commit_review",
                "submit_todo_requirement_review",
            ],
        ),
        (
            "preview",
            &["get_preview_context", "preview_navigate", "locate_in_file"],
        ),
        ("file_edit", &["apply_precise_edit"]),
        (
            "browser",
            &[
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
            ],
        ),
        (
            "git_log",
            &["git_log_list", "git_log_files", "git_log_selection"],
        ),
        (
            "ssh",
            &[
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
            ],
        ),
    ];
    for (group, names) in expected {
        assert_eq!(
            dozer_mcp::registry::names_in_group(group),
            names,
            "{group} 的声明顺序与开关组名单不一致"
        );
    }
    let total: usize = expected.iter().map(|(_, names)| names.len()).sum();
    assert_eq!(total, 61);
}

#[test]
fn l1_is_the_two_file_tools_and_the_git_log_readers() {
    let mut l1: Vec<&str> = dozer_mcp::registry::DECLS
        .iter()
        .filter(|d| dozer_mcp::registry::layer_of(d.name) == Some(Layer::L1))
        .map(|d| d.name)
        .collect();
    l1.sort();
    assert_eq!(
        l1,
        [
            "apply_precise_edit",
            "git_log_files",
            "git_log_list",
            "locate_in_file"
        ]
    );
    assert_eq!(dozer_mcp::registry::layer_of("no_such_tool"), None);
}

#[test]
fn session_bound_tools_are_flagged() {
    let mut flagged: Vec<&str> = dozer_mcp::registry::DECLS
        .iter()
        .filter(|d| d.requires_session)
        .map(|d| d.name)
        .collect();
    flagged.sort();
    assert_eq!(flagged, ["submit_session_summary"]);
}

/// P6:每个工具恰好有一条声明和一条路由,且声明与路由来自同一批面板库。
#[test]
fn every_declared_tool_has_exactly_one_route_and_one_declaration() {
    let mut from_specs: Vec<&str> = Vec::new();
    for specs in [
        dozer_panel_todo::capabilities::SPECS,
        dozer_panel_project::capabilities::SPECS,
        dozer_panel_conversations::capabilities::SPECS,
        dozer_panel_files::capabilities::SPECS,
        dozer_panel_browser::capabilities::SPECS,
        &dozer_git_log::SPECS[..],
        dozer_panel_ssh::SPECS,
    ] {
        from_specs.extend(specs.iter().map(|spec| spec.decl.name));
    }
    let mut declared = from_specs.clone();
    declared.sort_unstable();
    let mut dedup = declared.clone();
    dedup.dedup();
    assert_eq!(declared, dedup, "同一个工具被两个面板声明了");

    let mut registry: Vec<&str> = dozer_mcp::registry::DECLS
        .iter()
        .map(|decl| decl.name)
        .collect();
    registry.sort_unstable();
    assert_eq!(declared, registry, "注册表与面板库的 SPECS 不一致");

    let mut routes: Vec<String> = DozerMcpServer::tool_router()
        .list_all()
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect();
    routes.sort();
    let routes: Vec<&str> = routes.iter().map(String::as_str).collect();
    assert_eq!(routes, declared, "路由与声明不一致");
}

/// 声明本身的钉死值(P6 搬家前从注册表原样导出)。`tools/list` 黄金文件只覆盖
/// 名字、说明与参数,覆盖不到面板、分组、策略与执行位置——这些改错了 agent
/// 暂时看不出来,审批一上线就会按错的策略拦。改动要同步改这张表,并说明理由。
const DECLARATIONS: &[&str] = &[
    "write_memory project/memory Write Daemon",
    "list_memories project/memory ReadOnly Daemon",
    "get_memory project/memory ReadOnly Daemon",
    "submit_session_summary conversations/summary Write Daemon session",
    "list_todos todo/todos ReadOnly Daemon",
    "add_todo todo/todos Write Daemon",
    "toggle_todo todo/todos Write Daemon",
    "edit_todo_text todo/todos Write Daemon",
    "list_todo_categories todo/todos ReadOnly Daemon",
    "add_todo_category todo/todos Write Daemon",
    "set_todo_category todo/todos Write Daemon",
    "set_todo_status todo/todos Write Daemon",
    "get_todo_commits todo/todos ReadOnly Daemon",
    "submit_todo_commit_review todo/todos Write Daemon",
    "submit_todo_requirement_review todo/todos Write Daemon",
    "get_preview_context files/preview ReadOnly Cached",
    "preview_navigate files/preview ReadOnly Gui(Parallel,2000ms,read,uncancellable)",
    "locate_in_file files/preview ReadOnly Local",
    "apply_precise_edit files/file_edit Write Local",
    "browser_targets browser/browser ReadOnly Gui(SerialPerProject,10000ms,read,cancellable)",
    "browser_tab_new browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_tab_activate browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_tab_close browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_back browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_forward browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_reload browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_observe browser/browser ReadOnly Gui(SerialPerProject,10000ms,read,cancellable)",
    "browser_navigate browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_operation browser/browser ReadOnly Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_cancel browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_click browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_fill browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_hover browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_type browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_press_key browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_check browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_select browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_scroll browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_wait browser/browser Write Gui(SerialPerProject,10000ms,read,cancellable)",
    "browser_drag browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_screenshot browser/browser ReadOnly Gui(SerialPerProject,10000ms,read,cancellable)",
    "browser_dialogs browser/browser ReadOnly Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_dialog browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_diagnostics browser/browser ReadOnly Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_frames browser/browser ReadOnly Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_upload browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_downloads browser/browser ReadOnly Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "browser_cancel_download browser/browser Write Gui(SerialPerProject,10000ms,mutating,cancellable)",
    "git_log_list git_log/git_log ReadOnly Local",
    "git_log_files git_log/git_log ReadOnly Local",
    "git_log_selection git_log/git_log ReadOnly Gui(Parallel,5000ms,read,uncancellable)",
    "ssh_list_hosts ssh/ssh ReadOnly Gui(Parallel,1020000ms,read,cancellable)",
    "ssh_exec ssh/ssh NeedsApproval Gui(Parallel,1020000ms,mutating,cancellable)",
    "ssh_terminal_wait ssh/ssh NeedsApproval Gui(Parallel,1020000ms,read,cancellable)",
    "ssh_sftp_list ssh/ssh NeedsApproval Gui(Parallel,1020000ms,read,cancellable)",
    "ssh_sftp_reveal ssh/ssh NeedsApproval Gui(Parallel,1020000ms,read,cancellable)",
    "ssh_sftp_read ssh/ssh NeedsApproval Gui(Parallel,1020000ms,read,cancellable)",
    "ssh_sftp_write ssh/ssh NeedsApproval Gui(Parallel,1020000ms,mutating,cancellable)",
    "ssh_sftp_remove ssh/ssh NeedsApproval Gui(Parallel,1020000ms,mutating,cancellable)",
    "ssh_sftp_upload ssh/ssh NeedsApproval Gui(Parallel,1020000ms,mutating,cancellable)",
    "ssh_sftp_download ssh/ssh NeedsApproval Gui(Parallel,1020000ms,mutating,cancellable)",
];

fn render(decl: &CapabilityDecl) -> String {
    let exec = match decl.exec {
        ExecLocation::Gui(gui) => format!(
            "Gui({:?},{}ms,{},{})",
            gui.concurrency,
            gui.timeout_ms,
            if gui.mutating { "mutating" } else { "read" },
            if gui.cancellable {
                "cancellable"
            } else {
                "uncancellable"
            },
        ),
        other => format!("{other:?}"),
    };
    let session = if decl.requires_session {
        " session"
    } else {
        ""
    };
    format!(
        "{} {}/{} {:?} {exec}{session}",
        decl.name, decl.panel, decl.group, decl.policy
    )
}

#[test]
fn every_declaration_keeps_its_panel_policy_and_exec_location() {
    let actual: Vec<String> = dozer_mcp::registry::DECLS.iter().map(render).collect();
    assert_eq!(actual, DECLARATIONS);
}
