//! 四家已确认支持 MCP 的 agent 的安装器：幂等 JSON/TOML 补丁，只碰自己
//! 写的 `dozer` 条目，仿 `dozer-hook/src/install.rs` 的手法。V8agent
//! 不在这次范围（见设计文档"非目标"）。

use std::path::{Path, PathBuf};

fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "dozer-mcp".into())
}

/// Claude/Codebuddy 共用：`{"mcpServers": {"dozer": {...}}}`。
#[cfg(test)]
fn run_at_claude_like(path: &Path, install: bool, exe: &str) -> i32 {
    run_at_claude_like_entry(path, install, exe, "dozer")
}

fn run_at_claude_like_entry(path: &Path, install: bool, exe: &str, entry: &str) -> i32 {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".into(),
        Err(e) => {
            eprintln!("读 {} 失败: {e}", path.display());
            return 1;
        }
    };
    let mut root: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("解析 {} 失败，拒绝写入: {e}", path.display());
            return 1;
        }
    };
    let Some(obj) = root.as_object_mut() else {
        eprintln!("{} 顶层不是对象，拒绝写入", path.display());
        return 1;
    };
    let servers = obj
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}));
    let Some(servers) = servers.as_object_mut() else {
        eprintln!("mcpServers 段不是对象，拒绝写入");
        return 1;
    };
    if servers.get(entry).is_some() {
        let existing = servers
            .get(entry)
            .and_then(|v| v.get("command"))
            .and_then(|c| c.as_str());
        if !entry_is_ours(existing, entry) {
            eprintln!("拒绝覆盖 {entry}：已存在同名 MCP 服务器且不是本产品写入的");
            return 3;
        }
    }
    if install {
        servers.insert(
            entry.into(),
            serde_json::json!({
                "type": "stdio",
                "command": exe,
                "args": ["serve"],
                "env": {}
            }),
        );
    } else {
        servers.remove(entry);
    }
    write_json(path, &root)
}

/// 写给 Codex 的工具调用时限（秒）：盖过等待审批加执行的最长时间，再留余量。
/// Codex 默认只等 60 秒，之后当作失败并可能重试，而命令还在远端跑。
const CODEX_TOOL_TIMEOUT_SECS: i64 =
    dozer_panel_ssh::SSH_BUS_TIMEOUT_MS.div_ceil(1_000) as i64 + 60;

/// 空的 `[mcp_servers.<entry>]`。父表是行内表时得造行内表值，否则造独立表头，
/// 不然编码出来的 TOML 不合法。
fn empty_codex_entry(inline: bool) -> toml_edit::Item {
    if inline {
        toml_edit::value(toml_edit::InlineTable::new())
    } else {
        toml_edit::Item::Table(toml_edit::Table::new())
    }
}

/// 就地更新条目：`command` 与 `args` 归我们所有；`tool_timeout_sec` 只在缺失时
/// 补上，用户设过的值（哪怕更小）不动；其余键一概不碰。
fn update_codex_entry(table: &mut dyn toml_edit::TableLike, exe: &str) {
    if table.get("command").and_then(|item| item.as_str()) != Some(exe) {
        set_keeping_comments(table, "command", exe.into());
    }
    let args_are_ours = table
        .get("args")
        .and_then(|item| item.as_array())
        .is_some_and(|args| {
            args.len() == 1 && args.get(0).and_then(|v| v.as_str()) == Some("serve")
        });
    if !args_are_ours {
        set_keeping_comments(table, "args", toml_edit::Array::from_iter(["serve"]).into());
    }
    if !table.contains_key("tool_timeout_sec") {
        table.insert(
            "tool_timeout_sec",
            toml_edit::value(CODEX_TOOL_TIMEOUT_SECS),
        );
    }
}

/// 换掉一个键的值。`insert` 会重置已有键的格式，把写在它上方的注释一起丢掉，
/// 所以已有的值就地替换，行尾注释也搬过去。
fn set_keeping_comments(
    table: &mut dyn toml_edit::TableLike,
    key: &str,
    mut value: toml_edit::Value,
) {
    match table.get_mut(key).and_then(|item| item.as_value_mut()) {
        Some(existing) => {
            *value.decor_mut() = existing.decor().clone();
            *existing = value;
        }
        None => {
            table.insert(key, toml_edit::Item::Value(value));
        }
    }
}

/// Codex：`[mcp_servers.dozer]` TOML 表。
///
/// 用 `toml_edit`（格式保留式编辑）而不是 `toml`：`~/.codex/config.toml` 是
/// 用户手写的文件，走 `toml::Value` 往返序列化会把注释、空行、键序全部抹
/// 掉——对一个不归我们所有的文件来说那是实打实的数据损坏。`toml_edit` 只
/// 改我们碰过的那几个键，其余原样保留。
#[cfg(test)]
fn run_at_codex(path: &Path, install: bool, exe: &str) -> i32 {
    run_at_codex_entry(path, install, exe, "dozer")
}

fn run_at_codex_entry(path: &Path, install: bool, exe: &str, entry: &str) -> i32 {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            eprintln!("读 {} 失败: {e}", path.display());
            return 1;
        }
    };
    let mut doc: toml_edit::DocumentMut = match text.parse() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("解析 {} 失败，拒绝写入: {e}", path.display());
            return 1;
        }
    };
    let root = doc.as_table_mut();
    if !root.contains_key("mcp_servers") {
        // 新建时置 implicit，输出成 `[mcp_servers.dozer]` 一个表头而不是
        // 多一行空的 `[mcp_servers]`。已存在的表不动它的 implicit 标志，
        // 免得把用户自己写的 `[mcp_servers]` 表头抹掉。
        let mut t = toml_edit::Table::new();
        t.set_implicit(true);
        root.insert("mcp_servers", toml_edit::Item::Table(t));
    }
    let servers_item = root
        .get_mut("mcp_servers")
        .expect("mcp_servers 刚确认存在/已建");
    let inline = servers_item.is_inline_table();
    let Some(servers) = servers_item.as_table_like_mut() else {
        eprintln!("mcp_servers 段不是 table，拒绝写入");
        return 1;
    };
    let existing = servers
        .get(entry)
        .and_then(|i| i.as_table_like())
        .and_then(|t| t.get("command"))
        .and_then(|v| v.as_str());
    if servers.get(entry).is_some() && !entry_is_ours(existing, entry) {
        eprintln!("拒绝覆盖 {entry}：已存在同名 MCP 服务器且不是本产品写入的");
        return 3;
    }
    if install {
        if !servers.contains_key(entry) {
            servers.insert(entry, empty_codex_entry(inline));
        }
        let table = servers
            .get_mut(entry)
            .and_then(|item| item.as_table_like_mut())
            .expect("已有条目带 command 字段才算我们的，新建的也是表");
        update_codex_entry(table, exe);
    } else {
        servers.remove(entry);
    }
    write_text(path, &doc.to_string())
}

/// OpenCode：`{"mcp": {"dozer": {"type":"local","command":[...],"enabled":true}}}`。
#[cfg(test)]
fn run_at_opencode(path: &Path, install: bool, exe: &str) -> i32 {
    run_at_opencode_entry(path, install, exe, "dozer")
}

fn run_at_opencode_entry(path: &Path, install: bool, exe: &str, entry: &str) -> i32 {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".into(),
        Err(e) => {
            eprintln!("读 {} 失败: {e}", path.display());
            return 1;
        }
    };
    let mut root: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("解析 {} 失败，拒绝写入: {e}", path.display());
            return 1;
        }
    };
    let Some(obj) = root.as_object_mut() else {
        eprintln!("{} 顶层不是对象，拒绝写入", path.display());
        return 1;
    };
    let servers = obj.entry("mcp").or_insert_with(|| serde_json::json!({}));
    let Some(servers) = servers.as_object_mut() else {
        eprintln!("mcp 段不是对象，拒绝写入");
        return 1;
    };
    let existing = servers
        .get(entry)
        .and_then(|v| v.get("command"))
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_str());
    if servers.get(entry).is_some() && !entry_is_ours(existing, entry) {
        eprintln!("拒绝覆盖 {entry}：已存在同名 MCP 服务器且不是本产品写入的");
        return 3;
    }
    if install {
        servers.insert(
            entry.into(),
            serde_json::json!({
                "type": "local",
                "command": [exe.to_string(), "serve"],
                "enabled": true
            }),
        );
    } else {
        servers.remove(entry);
    }
    write_json(path, &root)
}

fn write_json(path: &Path, value: &serde_json::Value) -> i32 {
    write_text(
        path,
        &(serde_json::to_string_pretty(value).expect("json serializes") + "\n"),
    )
}

fn write_text(path: &Path, text: &str) -> i32 {
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        eprintln!("建目录失败: {e}");
        return 1;
    }
    if let Err(e) = std::fs::write(path, text) {
        eprintln!("写 {} 失败: {e}", path.display());
        return 1;
    }
    println!(
        "{}: {}",
        path.display(),
        if text.is_empty() {
            "已清空"
        } else {
            "已更新"
        }
    );
    0
}

/// (配置文件路径, 该 agent 对应的安装/卸载处理函数)。
type ConfigTarget = (PathBuf, fn(&Path, bool, &str, &str) -> i32);

/// 命令里是否含产品名(大小写不敏感)。`None` / 非字符串一律视为不是我们的。
fn entry_is_ours(existing_command: Option<&str>, entry: &str) -> bool {
    existing_command.is_some_and(|c| c.to_lowercase().contains(&entry.to_lowercase()))
}

/// 按产品推导配置路径(环境变量覆盖名带产品前缀)。默认产品与
/// [`config_path_for`] 完全一致。
pub fn config_path_for_product(
    agent: &str,
    product: &dozer_core::paths::ProductId,
) -> Option<ConfigTarget> {
    let prefix = product.env_prefix();
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let (env_name, default) = match agent {
        "claude" => (
            format!("{prefix}_CLAUDE_MCP_CONFIG"),
            PathBuf::from(&home).join(".claude.json"),
        ),
        "codebuddy" => (
            format!("{prefix}_CODEBUDDY_MCP_CONFIG"),
            PathBuf::from(&home).join(".codebuddy").join(".mcp.json"),
        ),
        "qodercn" => (
            format!("{prefix}_QODERCN_MCP_CONFIG"),
            PathBuf::from(&home).join(".qoder-cn").join("settings.json"),
        ),
        "codex" => (
            format!("{prefix}_CODEX_MCP_CONFIG"),
            PathBuf::from(&home).join(".codex").join("config.toml"),
        ),
        "opencode" => (
            format!("{prefix}_OPENCODE_MCP_CONFIG"),
            PathBuf::from(&home)
                .join(".config")
                .join("opencode")
                .join("opencode.json"),
        ),
        _ => return None,
    };
    let path = std::env::var(&env_name)
        .map(PathBuf::from)
        .unwrap_or(default);
    let handler: fn(&Path, bool, &str, &str) -> i32 = match agent {
        "codex" => run_at_codex_entry,
        "opencode" => run_at_opencode_entry,
        _ => run_at_claude_like_entry,
    };
    Some((path, handler))
}

pub fn config_path_for(agent: &str) -> Option<ConfigTarget> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    match agent {
        "claude" => Some((
            std::env::var("DOZER_CLAUDE_MCP_CONFIG")
                .map(PathBuf::from)
                // Claude Code 的用户级 MCP 注册表是 `~/.claude.json` 里的
                // `mcpServers` 键——那是个混装了别的 app 状态的单文件,不是
                // 专用 MCP 配置文件;`~/.claude/mcp.json` 压根不存在也不被读。
                .unwrap_or_else(|_| PathBuf::from(&home).join(".claude.json")),
            run_at_claude_like_entry,
        )),
        "codebuddy" => Some((
            std::env::var("DOZER_CODEBUDDY_MCP_CONFIG")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from(&home).join(".codebuddy").join(".mcp.json")),
            run_at_claude_like_entry,
        )),
        // Qoder CLI CN 的用户级 MCP 就写在 `<配置根>/settings.json` 的 `mcpServers` 里
        // (`qodercn mcp add --scope user` 实测),形状与 Claude 系一致 → 复用同一个处理器。
        "qodercn" => Some((
            std::env::var("DOZER_QODERCN_MCP_CONFIG")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from(&home).join(".qoder-cn").join("settings.json")),
            run_at_claude_like_entry,
        )),
        "codex" => Some((
            std::env::var("DOZER_CODEX_MCP_CONFIG")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from(&home).join(".codex").join("config.toml")),
            run_at_codex_entry,
        )),
        "opencode" => Some((
            std::env::var("DOZER_OPENCODE_MCP_CONFIG")
                .map(PathBuf::from)
                .unwrap_or_else(|_| {
                    PathBuf::from(&home)
                        .join(".config")
                        .join("opencode")
                        .join("opencode.json")
                }),
            run_at_opencode_entry,
        )),
        _ => None,
    }
}

/// 按产品运行安装/卸载(S6e-1;条目名 = 产品名)。
pub fn run_for(product: &dozer_core::paths::ProductId, agent: &str, install: bool) -> i32 {
    match config_path_for_product(agent, product) {
        Some((path, handler)) => {
            let code = handler(&path, install, &exe_path(), product.name);
            if code != 0 {
                return code;
            }
            // 显式命令行安装才写用户级规则文件(GUI 的静默自动注册不碰它)。
            match crate::rules::rules_path_for(agent, &product.env_prefix()) {
                Some(rules) => crate::rules::apply(&rules, product.name, install),
                None => 0,
            }
        }
        None => {
            eprintln!("不支持的 agent: {agent}（支持 claude/codebuddy/qodercn/codex/opencode）");
            2
        }
    }
}

/// GUI 场景的按产品版本:显式传入进程内二进制路径与可选目标文件。
pub fn run_at_with_exe_for(
    product: &dozer_core::paths::ProductId,
    path: &Path,
    agent: &str,
    install: bool,
    exe: &str,
) -> i32 {
    match config_path_for_product(agent, product) {
        Some((_, handler)) => handler(path, install, exe, product.name),
        None => {
            eprintln!("不支持的 agent: {agent}（支持 claude/codebuddy/qodercn/codex/opencode）");
            2
        }
    }
}

pub fn run(agent: &str, install: bool) -> i32 {
    run_at_with_exe_impl(agent, install, &exe_path())
}

/// GUI 场景(`dozer-app` 在 agent 启动时静默自动注册)不能走 `run()`——它
/// 内部调 `exe_path()`,在 `dozer-app` 进程内直接函数调用时会拿到
/// `dozer-app` 自己的可执行文件路径,写出一条指向错误二进制的 MCP server
/// 注册项。必须显式传入 `dozer-mcp` 的 sibling 二进制路径。
pub fn run_at_with_exe(path: &Path, agent: &str, install: bool, exe: &str) -> i32 {
    match config_path_for(agent) {
        Some((_, handler)) => handler(path, install, exe, "dozer"),
        None => {
            eprintln!("不支持的 agent: {agent}（支持 claude/codebuddy/qodercn/codex/opencode）");
            2
        }
    }
}

fn run_at_with_exe_impl(agent: &str, install: bool, exe: &str) -> i32 {
    match config_path_for(agent) {
        Some((path, handler)) => handler(&path, install, exe, "dozer"),
        None => {
            eprintln!("不支持的 agent: {agent}（支持 claude/codebuddy/qodercn/codex/opencode）");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_claude_creates_mcp_json_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        assert_eq!(run_at_claude_like(&path, true, "dozer-mcp"), 0);
        assert_eq!(run_at_claude_like(&path, true, "dozer-mcp"), 0); // 再装一次
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let servers = root["mcpServers"].as_object().unwrap();
        assert_eq!(servers.len(), 1, "重复安装不应产生第二条 dozer 记录");
        assert_eq!(servers["dozer"]["args"][0], "serve");
    }

    #[test]
    fn uninstall_claude_removes_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        run_at_claude_like(&path, true, "dozer-mcp");
        assert_eq!(run_at_claude_like(&path, false, "dozer-mcp"), 0);
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(root["mcpServers"].as_object().unwrap().is_empty());
    }

    #[test]
    fn install_codex_writes_toml_table_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(run_at_codex(&path, true, "dozer-mcp"), 0);
        assert_eq!(run_at_codex(&path, true, "dozer-mcp"), 0);
        let text = std::fs::read_to_string(&path).unwrap();
        // `.parse()`（`Value: FromStr`）解析的是裸值字面量而非完整文档，
        // 见 run_at_codex 里的注释；这里同样改用 `toml::from_str`。
        let root: toml::Value = toml::from_str(&text).unwrap();
        let servers = root["mcp_servers"].as_table().unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers["dozer"]["args"][0].as_str().unwrap(), "serve");
    }

    #[test]
    fn install_opencode_writes_command_array_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        assert_eq!(run_at_opencode(&path, true, "dozer-mcp"), 0);
        assert_eq!(run_at_opencode(&path, true, "dozer-mcp"), 0);
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let servers = root["mcp"].as_object().unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers["dozer"]["type"], "local");
        assert_eq!(servers["dozer"]["command"][1], "serve");
    }

    /// 读一个存在但不是文件（这里用目录代替）的路径，在所有平台上都会产生
    /// 非 `NotFound` 的 I/O 错误，用来验证"读失败（非文件不存在）应拒绝
    /// 写入"而不是把它当空配置误覆盖。
    #[test]
    fn install_claude_refuses_to_write_when_read_fails_non_notfound() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        std::fs::create_dir(&path).unwrap();
        assert_eq!(run_at_claude_like(&path, true, "dozer-mcp"), 1);
        assert!(path.is_dir(), "读失败时不应把目录路径覆盖成文件");
    }

    #[test]
    fn install_codex_refuses_to_write_when_read_fails_non_notfound() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::create_dir(&path).unwrap();
        assert_eq!(run_at_codex(&path, true, "dozer-mcp"), 1);
        assert!(path.is_dir(), "读失败时不应把目录路径覆盖成文件");
    }

    #[test]
    fn install_opencode_refuses_to_write_when_read_fails_non_notfound() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        std::fs::create_dir(&path).unwrap();
        assert_eq!(run_at_opencode(&path, true, "dozer-mcp"), 1);
        assert!(path.is_dir(), "读失败时不应把目录路径覆盖成文件");
    }

    /// Claude 的用户级注册表是 `~/.claude.json`——一个混装别的 app 状态的
    /// 单文件，不是专用 MCP 配置文件。走 env 覆盖读一遍默认路径，确保没人
    /// 又把它改回不存在的 `~/.claude/mcp.json`。
    #[test]
    fn claude_default_config_path_is_dot_claude_json() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        let (path, _) = config_path_for("claude").unwrap();
        // 有 env 覆盖时跳过（CI/本机可能设了 DOZER_CLAUDE_MCP_CONFIG）。
        if std::env::var("DOZER_CLAUDE_MCP_CONFIG").is_err() {
            assert_eq!(path, PathBuf::from(&home).join(".claude.json"));
        }
    }

    /// `~/.codex/config.toml` 是用户手写文件，安装器绝不能吃掉注释——这是
    /// 换用 `toml_edit` 要防的那一类退化。
    #[test]
    fn install_codex_preserves_comments_and_unrelated_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original =
            "# 这行注释必须活下来\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"foo\"\n";
        std::fs::write(&path, original).unwrap();

        assert_eq!(run_at_codex(&path, true, "dozer-mcp"), 0);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# 这行注释必须活下来"),
            "注释被 TOML 往返序列化吃掉了:\n{text}"
        );
        let root: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(root["model"].as_str().unwrap(), "o3");
        let servers = root["mcp_servers"].as_table().unwrap();
        assert_eq!(servers["other"]["command"].as_str().unwrap(), "foo");
        assert_eq!(servers["dozer"]["args"][0].as_str().unwrap(), "serve");
    }

    fn install_codex_over(original: &str) -> (i32, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, original).unwrap();
        let code = run_at_codex(&path, true, "/new/dozer-mcp");
        (code, std::fs::read_to_string(&path).unwrap())
    }

    fn codex_entry(text: &str) -> toml::Value {
        let root: toml::Value = toml::from_str(text).unwrap();
        root["mcp_servers"]["dozer"].clone()
    }

    #[test]
    fn codex_install_sets_tool_timeout_when_absent() {
        // 三种写法:没有条目、独立表头、行内表(两层)。
        for original in [
            "",
            "[mcp_servers.dozer]\ncommand = \"/old/dozer-mcp\"\nargs = [\"serve\"]\n",
            "[mcp_servers]\ndozer = { command = \"/old/dozer-mcp\" }\n",
            "mcp_servers = { dozer = { command = \"/old/dozer-mcp\", args = [\"serve\"] } }\n",
            "mcp_servers = { other = { command = \"foo\" } }\n",
        ] {
            let (code, text) = install_codex_over(original);
            assert_eq!(code, 0, "{original}");
            let entry = codex_entry(&text);
            let secs = entry["tool_timeout_sec"].as_integer().unwrap();
            assert_eq!(secs, 1_080, "{text}");
            assert!(secs as u64 * 1_000 > dozer_panel_ssh::SSH_BUS_TIMEOUT_MS);
            assert_eq!(entry["command"].as_str(), Some("/new/dozer-mcp"), "{text}");
            assert_eq!(entry["args"][0].as_str(), Some("serve"), "{text}");
        }
    }

    #[test]
    fn codex_install_keeps_the_users_tool_timeout() {
        for value in ["5", "7200", "90.5"] {
            let original = format!(
                "[mcp_servers.dozer]\ncommand = \"/old/dozer-mcp\"\ntool_timeout_sec = {value} # mine\n"
            );
            let (code, text) = install_codex_over(&original);
            assert_eq!(code, 0);
            let line = format!("tool_timeout_sec = {value} # mine\n");
            assert!(text.contains(&line), "{text}");
            assert_eq!(text.matches("tool_timeout_sec").count(), 1, "{text}");
        }
    }

    #[test]
    fn codex_reinstall_updates_the_command_in_place_and_keeps_other_keys() {
        let original = r#"# top
[mcp_servers.dozer] # header note
# above startup
startup_timeout_sec = 20
# above command
command = "/old/dozer-mcp" # after command
# above args
args = [
  "serve", # inside args
]
tool_timeout_sec = 900
some_future_key = ["x"]

[mcp_servers.dozer.env]
# above env
FOO = "bar"

[mcp_servers.other]
command = "foo"
"#;
        let (code, text) = install_codex_over(original);
        assert_eq!(code, 0);
        assert_eq!(text, original.replace("/old/dozer-mcp", "/new/dozer-mcp"));

        // 被改过的 args 归安装器所有,改回来;其余仍原样。
        let edited = original.replace("\"serve\", # inside args", "\"other\",");
        let (code, text) = install_codex_over(&edited);
        assert_eq!(code, 0);
        let entry = codex_entry(&text);
        assert_eq!(entry["args"].as_array().unwrap().len(), 1);
        assert_eq!(entry["args"][0].as_str(), Some("serve"));
        assert_eq!(entry["env"]["FOO"].as_str(), Some("bar"));
        assert!(text.contains("# above args\n") && text.contains("# after command\n"));
    }

    #[test]
    fn codex_uninstall_still_removes_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[mcp_servers.other]\ncommand = \"foo\"\n").unwrap();
        assert_eq!(run_at_codex(&path, true, "/x/dozer-mcp"), 0);
        assert_eq!(run_at_codex(&path, false, "/x/dozer-mcp"), 0);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "[mcp_servers.other]\ncommand = \"foo\"\n");
    }

    #[test]
    fn a_foreign_codex_entry_is_still_refused() {
        for original in [
            "[mcp_servers.dozer]\ncommand = \"other-app\"\n",
            "[mcp_servers.dozer]\nurl = \"https://example.com\"\n",
            "[mcp_servers]\ndozer = 5\n",
        ] {
            let (code, text) = install_codex_over(original);
            assert_eq!(code, 3, "{original}");
            assert_eq!(text, original);
        }
    }

    /// 安装器只碰自己的 `dozer` 条目：别家 MCP server 的注册必须原样还在。
    /// Claude/Codebuddy 共用 `run_at_claude_like`，一条覆盖两家。
    #[test]
    fn run_at_with_exe_uses_explicit_exe_not_current_exe() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        assert_eq!(
            run_at_with_exe(&path, "claude", true, "/opt/dozer/dozer-mcp"),
            0
        );
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            root["mcpServers"]["dozer"]["command"],
            "/opt/dozer/dozer-mcp"
        );
    }

    #[test]
    fn run_at_with_exe_unsupported_agent_returns_error_code() {
        let dir = tempfile::tempdir().unwrap();
        // 未支持的 agent 名不该落到任何默认路径去改文件,直接报错码。
        assert_eq!(
            run_at_with_exe(&dir.path().join("x"), "v8agent", true, "/x/dozer-mcp"),
            2
        );
    }

    #[test]
    fn install_claude_like_keeps_unrelated_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude.json");
        std::fs::write(
            &path,
            r#"{"numStartups": 7, "mcpServers": {"other-server": {"command": "foo"}}}"#,
        )
        .unwrap();

        assert_eq!(run_at_claude_like(&path, true, "dozer-mcp"), 0);

        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // 同文件里别的 app 状态也不能丢。
        assert_eq!(root["numStartups"], 7);
        let servers = root["mcpServers"].as_object().unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers["other-server"]["command"], "foo");
        assert_eq!(servers["dozer"]["args"][0], "serve");
    }

    /// qodercn 的 MCP 与 hook 共用一份 settings.json:装/卸 MCP 不能动 hooks、permissions 等别的段。
    #[test]
    fn qodercn_mcp_install_shares_settings_json_without_touching_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"permissions":{"allow":["Bash(ls)"]},"hooks":{"Stop":[{"hooks":[{"type":"command","command":"x"}]}]},"mcpServers":{"other":{"command":"foo"}}}"#,
        )
        .unwrap();
        assert_eq!(
            run_at_with_exe(&path, "qodercn", true, "/opt/dozer/dozer-mcp"),
            0
        );
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            root["mcpServers"]["dozer"]["command"],
            "/opt/dozer/dozer-mcp"
        );
        assert_eq!(root["mcpServers"]["other"]["command"], "foo");
        assert_eq!(root["permissions"]["allow"][0], "Bash(ls)");
        assert_eq!(root["hooks"]["Stop"][0]["hooks"][0]["command"], "x");

        assert_eq!(
            run_at_with_exe(&path, "qodercn", false, "/opt/dozer/dozer-mcp"),
            0
        );
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(root["mcpServers"].get("dozer").is_none());
        assert_eq!(root["mcpServers"]["other"]["command"], "foo");
        assert_eq!(root["hooks"]["Stop"][0]["hooks"][0]["command"], "x");
    }

    #[test]
    fn qodercn_default_mcp_config_is_the_qoder_cn_settings_file() {
        let (path, _) = config_path_for("qodercn").expect("qodercn is supported");
        if std::env::var("DOZER_QODERCN_MCP_CONFIG").is_err() {
            assert!(path.ends_with(".qoder-cn/settings.json"), "{path:?}");
        }
    }

    #[test]
    fn install_codex_keeps_unrelated_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[mcp_servers.other]\ncommand = \"foo\"\n").unwrap();

        assert_eq!(run_at_codex(&path, true, "dozer-mcp"), 0);

        let root: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let servers = root["mcp_servers"].as_table().unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers["other"]["command"].as_str().unwrap(), "foo");
        assert_eq!(servers["dozer"]["args"][0].as_str().unwrap(), "serve");
    }

    #[test]
    fn install_opencode_keeps_unrelated_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        std::fs::write(
            &path,
            r#"{"theme": "dark", "mcp": {"other-server": {"type": "local"}}}"#,
        )
        .unwrap();

        assert_eq!(run_at_opencode(&path, true, "dozer-mcp"), 0);

        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(root["theme"], "dark");
        let servers = root["mcp"].as_object().unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers["other-server"]["type"], "local");
        assert_eq!(servers["dozer"]["command"][1], "serve");
    }
    fn digger() -> dozer_core::paths::ProductId {
        dozer_core::paths::ProductId::custom(
            "digger",
            "DIGGER_SESSION_ID",
            "digger-hook",
            "diggerd.sock",
            "digger.db",
            dozer_core::paths::ProductDirs::Fixed {
                config: std::path::PathBuf::from("/tmp/digger/config"),
                state: std::path::PathBuf::from("/tmp/digger/state"),
            },
        )
    }

    #[test]
    fn digger_product_writes_a_digger_entry_with_serve_args() {
        for (agent, file, needle) in [
            ("claude", "c.json", "digger"),
            ("codex", "c.toml", "digger"),
            ("opencode", "o.json", "digger"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(file);
            assert_eq!(
                run_at_with_exe_for(&digger(), &path, agent, true, "/x/digger-mcp"),
                0
            );
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains(needle), "{agent}: {text}");
            assert!(text.contains("/x/digger-mcp"), "{agent}: {text}");
            assert!(
                !text.contains("\"dozer\""),
                "{agent} 不应写 dozer 条目: {text}"
            );
        }
    }

    #[test]
    fn env_override_names_follow_the_product_prefix() {
        unsafe { std::env::set_var("DIGGER_CLAUDE_MCP_CONFIG", "/tmp/digger/claude.json") };
        unsafe { std::env::remove_var("DOZER_CLAUDE_MCP_CONFIG") };
        let (path, _) = config_path_for_product("claude", &digger()).unwrap();
        unsafe { std::env::remove_var("DIGGER_CLAUDE_MCP_CONFIG") };
        assert_eq!(path, std::path::PathBuf::from("/tmp/digger/claude.json"));
    }

    #[test]
    fn entry_is_ours_matches_product_name_case_insensitively_and_rejects_non_strings() {
        assert!(entry_is_ours(Some("/opt/DOZER-mcp"), "dozer"));
        assert!(entry_is_ours(Some("/opt/dozer-app"), "dozer"));
        assert!(!entry_is_ours(Some("/opt/other-mcp"), "dozer"));
        assert!(!entry_is_ours(None, "dozer"));
    }

    #[test]
    fn a_user_written_entry_with_the_same_name_is_not_overwritten_and_returns_3() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.json");
        let original = r#"{"mcpServers":{"dozer":{"command":"my-own-doer"}}}"#;
        std::fs::write(&path, original).unwrap();
        assert_eq!(run_at_with_exe(&path, "claude", true, "/x/dozer-mcp"), 3);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(run_at_with_exe(&path, "claude", false, "/x/dozer-mcp"), 3);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn a_legacy_dozer_entry_pointing_at_dozer_app_is_healed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.json");
        std::fs::write(
            &path,
            r#"{"mcpServers":{"dozer":{"command":"/Applications/dozer-app"}}}"#,
        )
        .unwrap();
        assert_eq!(run_at_with_exe(&path, "claude", true, "/x/dozer-mcp"), 0);
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(root["mcpServers"]["dozer"]["command"], "/x/dozer-mcp");
    }

    #[test]
    fn malformed_entries_do_not_panic() {
        for preset in [
            r#"{"mcpServers":{"dozer":{}}}"#,
            r#"{"mcpServers":{"dozer":{"command":5}}}"#,
            r#"{"mcpServers":{"dozer":{"command":{"x":1}}}}"#,
            r#"{"mcp":{"dozer":{"command":[]}}}"#,
            r#"{"mcp":{"dozer":{"command":[5]}}}"#,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let is_open = preset.contains("\"mcp\":");
            let path = dir.path().join(if is_open { "o.json" } else { "c.json" });
            std::fs::write(&path, preset).unwrap();
            let agent = if is_open { "opencode" } else { "claude" };
            assert_eq!(
                run_at_with_exe(&path, agent, true, "/x/dozer-mcp"),
                3,
                "{preset}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), preset);
        }
    }
    fn preserve_order_enabled() -> bool {
        serde_json::to_string(&serde_json::json!({"b": 1, "a": 2})).unwrap() == r#"{"b":1,"a":2}"#
    }

    #[test]
    fn install_does_not_reorder_unrelated_keys() {
        if !preserve_order_enabled() {
            eprintln!("skip: 本构建的 serde_json 未启用 preserve_order,无法观察键序(发布构建启用)");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.json");
        std::fs::write(&path, r#"{"zeta":1,"alpha":{"y":1,"b":2},"mcpServers":{}}"#).unwrap();
        assert_eq!(run_at_with_exe(&path, "claude", true, "/x/dozer-mcp"), 0);
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let keys: Vec<&str> = root
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, vec!["zeta", "alpha", "mcpServers"], "顶层键序被改动");
        let inner: Vec<&str> = root["alpha"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(inner, vec!["y", "b"], "嵌套键序被改动");
    }

    #[test]
    fn uninstall_refuses_to_remove_a_foreign_same_named_entry() {
        for (agent, file, preset, key_path) in [
            (
                "claude",
                "c.json",
                r#"{"mcpServers":{"dozer":{"command":"other-app"}}}"#,
                "mcpServers",
            ),
            (
                "opencode",
                "o.json",
                r#"{"mcp":{"dozer":{"type":"local","command":["other-app","serve"]}}}"#,
                "mcp",
            ),
            (
                "codex",
                "c.toml",
                "[mcp_servers.dozer]\ncommand = \"other-app\"\n",
                "mcp_servers",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(file);
            std::fs::write(&path, preset).unwrap();
            assert_eq!(run_at_with_exe(&path, agent, false, "/x/dozer-mcp"), 3);
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(text, preset, "{agent}: 拒绝卸载时不应改文件");
            let _ = key_path;
        }
    }

    #[test]
    fn missing_empty_and_corrupt_files_behave_as_before() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.json");
        assert_eq!(run_at_with_exe(&missing, "claude", true, "/x/dozer-mcp"), 0);
        assert!(std::fs::read_to_string(&missing).unwrap().contains("dozer"));

        let empty = dir.path().join("empty.json");
        std::fs::write(&empty, "").unwrap();
        assert_eq!(run_at_with_exe(&empty, "claude", true, "/x/dozer-mcp"), 1);
        assert_eq!(std::fs::read_to_string(&empty).unwrap(), "");

        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, "{not json").unwrap();
        assert_eq!(run_at_with_exe(&corrupt, "claude", true, "/x/dozer-mcp"), 1);
        assert_eq!(std::fs::read_to_string(&corrupt).unwrap(), "{not json");
    }
}
