//! 注册表就是"现有 41 个工具 + 它们的层次/组/策略"的唯一声明处。
//! 名字必须与 `tests/fixtures/tools_list_golden.json` 逐字一致。

use dozer_capability::Layer;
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
    assert_eq!(names.len(), 44, "注册表应恰好声明 44 条能力");
    names.sort();
    let mut dedup = names.clone();
    dedup.dedup();
    assert_eq!(names, dedup, "不应有重复的能力名");
    assert_eq!(names, golden_names());
}

#[test]
fn registry_groups_match_the_feature_groups() {
    let expected: [(&str, &[&str]); 7] = [
        ("memory", &["write_memory", "list_memories", "get_memory"]),
        ("summary", &["submit_session_summary"]),
        (
            "todos",
            &["list_todos", "add_todo", "toggle_todo", "edit_todo_text"],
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
    ];
    for (group, names) in expected {
        assert_eq!(
            dozer_mcp::registry::names_in_group(group),
            names,
            "{group} 的声明顺序与开关组名单不一致"
        );
    }
    let total: usize = expected.iter().map(|(_, names)| names.len()).sum();
    assert_eq!(total, 44);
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
