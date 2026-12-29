//! `dozer-hook confine-read <项目根>`:群聊 Codebuddy 的 `PreToolUse` 钩子,把
//! 读取限定在项目目录内(spec 2026-12-29-group-chat-read-confinement §6.4)。
//!
//! 宿主只把退出码 2 当拦截,退出码 1、程序缺失都放行,所以这里**默认拒绝**:
//! 任何判断不了的情况(坏输入、未知工具、panic)一律返回 2。

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    Allow,
    Deny(String),
}

/// 不碰本地文件的工具。`ToolSearch`/`WaitForMcpServers` 是拿到任务工具的前置步骤。
const PATHLESS_TOOLS: [&str; 7] = [
    "WebSearch",
    "WebFetch",
    "ToolSearch",
    "WaitForMcpServers",
    "mcp__dozer__add_todo",
    "mcp__dozer__list_todos",
    "mcp__dozer__read_group_messages",
];

/// `DeferExecuteTool` 只能转到任务工具。
const DEFERRED_TARGETS: [&str; 3] = [
    "mcp__dozer__add_todo",
    "mcp__dozer__list_todos",
    "mcp__dozer__read_group_messages",
];

/// 相对路径接 `cwd`;解析符号链接后须落在 `root`(已解析)内。`..` 一律拒绝:
/// 各家工具按字面还是按文件系统处理它并不确定。
fn inside(root: &Path, cwd: &Path, raw: &str) -> Result<(), String> {
    let path = Path::new(raw);
    if raw.starts_with('~') || path.components().any(|c| c == Component::ParentDir) {
        return Err(format!("路径不许含 `..` 或 `~`: {raw}"));
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    // 最近的已存在祖先(悬空链接也算"存在",且解析不了就拒绝)。
    let existing = abs
        .ancestors()
        .find(|a| a.symlink_metadata().is_ok())
        .ok_or_else(|| format!("无法解析: {raw}"))?;
    let mut resolved: PathBuf =
        std::fs::canonicalize(existing).map_err(|e| format!("无法解析 {raw}: {e}"))?;
    if let Ok(rest) = abs.strip_prefix(existing) {
        resolved.push(rest);
    }
    if resolved.starts_with(root) {
        Ok(())
    } else {
        Err(format!("项目目录之外: {raw}"))
    }
}

/// 当作路径用的通配模式:不许指向别处;首个通配符之前的字面段按路径判定。
fn inside_glob(root: &Path, base: &Path, pattern: &str) -> Result<(), String> {
    if pattern.starts_with('/')
        || pattern.starts_with('~')
        || pattern.contains("..")
        || pattern.contains("{/")
        || pattern.contains(",/")
    {
        return Err(format!("通配模式不许指向别处: {pattern}"));
    }
    let literal: PathBuf = Path::new(pattern)
        .components()
        .take_while(|c| {
            !c.as_os_str()
                .to_string_lossy()
                .contains(['*', '?', '[', '{'])
        })
        .collect();
    if literal.as_os_str().is_empty() {
        return Ok(());
    }
    inside(root, base, &literal.to_string_lossy())
}

fn judge(root: &Path, input: &Value) -> Result<(), String> {
    let root = std::fs::canonicalize(root).map_err(|e| format!("项目目录不可用: {e}"))?;
    let tool = input["tool_name"].as_str().ok_or("缺少 tool_name")?;
    if PATHLESS_TOOLS.contains(&tool) {
        return Ok(());
    }
    let args = &input["tool_input"];
    let cwd = input["cwd"].as_str().map_or(root.clone(), PathBuf::from);
    match tool {
        "DeferExecuteTool" => match args["toolName"].as_str() {
            Some(name) if DEFERRED_TARGETS.contains(&name) => Ok(()),
            other => Err(format!("不允许经 DeferExecuteTool 调用 {other:?}")),
        },
        "Read" => {
            let path = args["file_path"].as_str().ok_or("Read 缺少 file_path")?;
            inside(&root, &cwd, path)
        }
        "Grep" | "Glob" => {
            let base = match args["path"].as_str() {
                Some(path) => {
                    inside(&root, &cwd, path)?;
                    cwd.join(path)
                }
                None => {
                    inside(&root, &cwd, ".")?;
                    cwd.clone()
                }
            };
            // Grep 的 `pattern` 是正则,不是路径。
            let key = if tool == "Glob" { "pattern" } else { "glob" };
            match args[key].as_str() {
                Some(pattern) => inside_glob(&root, &base, pattern),
                None => Ok(()),
            }
        }
        other => Err(format!("群聊里不允许使用 {other}")),
    }
}

pub(crate) fn decide(root: &Path, input: &Value) -> Decision {
    match judge(root, input) {
        Ok(()) => Decision::Allow,
        Err(reason) => Decision::Deny(reason),
    }
}

fn run_with(args: &[String], stdin: &mut dyn Read) -> i32 {
    let Some(first) = args.first() else {
        eprintln!("confine-read: 缺少项目目录"); // cli-output
        return 2;
    };
    if first == "--probe" {
        println!("confine-read"); // cli-output
        return 0;
    }
    let mut body = String::new();
    let input: Option<Value> = stdin
        .read_to_string(&mut body)
        .ok()
        .and_then(|_| serde_json::from_str(&body).ok());
    let Some(input) = input else {
        eprintln!("confine-read: 读不懂钩子输入"); // cli-output
        return 2;
    };
    match decide(Path::new(first), &input) {
        Decision::Allow => 0,
        Decision::Deny(reason) => {
            eprintln!("{reason}"); // cli-output
            2
        }
    }
}

/// panic 默认退出码 101,宿主会当成放行,所以兜成 2。
pub(crate) fn run(args: &[String]) -> i32 {
    std::panic::catch_unwind(|| run_with(args, &mut std::io::stdin().lock())).unwrap_or(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        outside: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("inside.txt"), "i").unwrap();
        std::fs::write(outside.join("secret"), "s").unwrap();
        symlink(outside.join("secret"), root.join("link.txt")).unwrap();
        symlink(&outside, root.join("dirlink")).unwrap();
        symlink(outside.join("gone"), root.join("dangling")).unwrap();
        Fixture {
            _dir: dir,
            root,
            outside,
        }
    }

    fn call(f: &Fixture, tool: &str, input: Value) -> Decision {
        decide(
            &f.root,
            &json!({"tool_name": tool, "tool_input": input, "cwd": f.root}),
        )
    }

    fn assert_allow(f: &Fixture, tool: &str, input: Value) {
        assert_eq!(
            call(f, tool, input.clone()),
            Decision::Allow,
            "{tool} {input}"
        );
    }

    fn assert_deny(f: &Fixture, tool: &str, input: Value) {
        assert!(
            matches!(call(f, tool, input.clone()), Decision::Deny(_)),
            "应拒绝: {tool} {input}"
        );
    }

    #[test]
    fn reads_inside_the_project_are_allowed() {
        let f = fixture();
        assert_allow(&f, "Read", json!({"file_path": f.root.join("inside.txt")}));
        assert_allow(&f, "Read", json!({"file_path": "inside.txt"}));
        assert_allow(&f, "Grep", json!({"pattern": "x"}));
        assert_allow(&f, "Glob", json!({"pattern": "**/*.rs"}));
        assert_allow(&f, "Grep", json!({"pattern": "x", "path": f.root}));
    }

    #[test]
    fn reads_outside_are_denied() {
        let f = fixture();
        for path in [
            f.outside.join("secret"),
            PathBuf::from("../outside/secret"),
            f.root.join("link.txt"),
            f.root.join("dirlink/secret"),
            f.root.join("dirlink/../outside/secret"),
            f.root.join("dangling"),
            PathBuf::from("/etc/hosts"),
        ] {
            assert_deny(&f, "Read", json!({"file_path": path}));
        }
    }

    #[test]
    fn missing_paths_are_judged_by_the_nearest_existing_ancestor() {
        let f = fixture();
        assert_allow(&f, "Read", json!({"file_path": "no/such"}));
        assert_deny(&f, "Read", json!({"file_path": "dirlink/no-such"}));
    }

    #[test]
    fn search_scopes_cannot_escape() {
        let f = fixture();
        assert_deny(&f, "Grep", json!({"pattern": "x", "path": f.outside}));
        assert_deny(&f, "Glob", json!({"pattern": "*", "path": "dirlink"}));
        for pattern in [
            "/etc/*",
            "../*",
            "~/x",
            "dirlink/*",
            "link.txt",
            "{/etc,x}/*",
        ] {
            assert_deny(&f, "Glob", json!({"pattern": pattern}));
        }
        assert_deny(&f, "Grep", json!({"pattern": "x", "glob": "../*"}));
    }

    #[test]
    fn grep_regex_is_not_treated_as_a_path() {
        let f = fixture();
        assert_allow(&f, "Grep", json!({"pattern": "../x", "path": f.root}));
    }

    #[test]
    fn a_symlinked_project_root_still_allows_its_own_files() {
        let f = fixture();
        let alias = f._dir.path().join("alias");
        symlink(&f.root, &alias).unwrap();
        for path in [alias.join("inside.txt"), f.root.join("inside.txt")] {
            let input =
                json!({"tool_name": "Read", "tool_input": {"file_path": path}, "cwd": alias});
            assert_eq!(decide(&alias, &input), Decision::Allow);
        }
    }

    #[test]
    fn only_web_and_group_tools_pass_without_a_path() {
        let f = fixture();
        for tool in [
            "WebSearch",
            "WebFetch",
            "ToolSearch",
            "WaitForMcpServers",
            "mcp__dozer__add_todo",
            "mcp__dozer__list_todos",
            "mcp__dozer__read_group_messages",
        ] {
            assert_allow(&f, tool, json!({}));
        }
        for tool in [
            "Bash",
            "mcp__dozer__set_todo_status",
            "Agent",
            "LSP",
            "ViewImage",
            "Read",
        ] {
            assert_deny(&f, tool, json!({}));
        }
        assert!(matches!(
            decide(&f.root, &json!({"tool_input": {}})),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn deferred_execution_only_reaches_group_tools() {
        let f = fixture();
        assert_allow(
            &f,
            "DeferExecuteTool",
            json!({"toolName": "mcp__dozer__list_todos", "params": {}}),
        );
        for name in ["Read", "LSP", "mcp__dozer__set_todo_status"] {
            assert_deny(&f, "DeferExecuteTool", json!({"toolName": name}));
        }
        assert_deny(&f, "DeferExecuteTool", json!({}));
    }

    #[test]
    fn bad_json_and_bad_root_exit_2() {
        let f = fixture();
        let root = f.root.to_string_lossy().into_owned();
        let ok =
            json!({"tool_name": "Read", "tool_input": {"file_path": "inside.txt"}, "cwd": f.root});
        let run = |args: &[String], stdin: &str| run_with(args, &mut stdin.as_bytes());
        assert_eq!(run(std::slice::from_ref(&root), &ok.to_string()), 0);
        assert_eq!(run(std::slice::from_ref(&root), "not json"), 2);
        assert_eq!(run(&["/definitely/not/here".into()], &ok.to_string()), 2);
        assert_eq!(run(&[], &ok.to_string()), 2);
        assert_eq!(run(&["--probe".into()], ""), 0);
    }
}
