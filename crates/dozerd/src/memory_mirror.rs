//! 把 agent 自己写的记忆文件同步进共享记忆(PostToolUse 触发 + 存量导入)。
//!
//! hook 数据来自 agent 进程,一律当作不可信:daemon 只读规范化后落在允许的
//! 记忆目录里的普通 `.md` 文件,日志里不出现文件内容。

use crate::memory::{MemoryStore, MirrorOutcome};
use dozer_core::protocol::{AgentKind, MemoryImportSummary};
use std::path::{Path, PathBuf};

use crate::memory::MirrorWrite;
use crate::projects::ProjectStore;
use bytegit::{Repo, RepoIdentity};
use dozer_core::agent_paths::{claude_project_dir_in, codebuddy_project_dir_in};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::sync::{Arc, Mutex};

dozer_core::scope!(LOG, module, "memory");

const MAX_MEMORY_BYTES: u64 = 64 * 1024;
/// 一次导入在一个记忆目录里最多看多少个目录项、往下走几层。
const MAX_IMPORT_ENTRIES: usize = 2000;
const MAX_IMPORT_DEPTH: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMemory {
    pub title: String,
    pub kind: String,
    pub description: String,
    pub body: String,
}

/// 解析一份记忆文件(frontmatter 逐行解析,不是完整 YAML)。`None` 表示
/// 不同步:`type: user`(关于用户本人,不进项目共享记忆),或看不准它是不是
/// (frontmatter 没闭合、`type` 写法读不懂)。
pub fn parse_memory_file(file_stem: &str, text: &str) -> Option<ParsedMemory> {
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let (front, body) = split_frontmatter(&text)?;
    let (mut title, mut description, mut kind) = (String::new(), String::new(), String::new());
    let mentions_type = front.to_ascii_lowercase().contains("type");
    for line in front.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let has_brace = line.contains('{');
        let Some((raw_key, raw_value)) = line.split_once(':') else {
            // 跨行流式映射的开头,后面行里的键读不出来。
            if has_brace && mentions_type {
                return None;
            }
            continue;
        };
        // 流式映射(`{type: user}`,可以跨行)里的键读不出来。普通标量里的花括号
        // (`description: uses {x}`)不算。
        let flow = raw_key.contains('{')
            || raw_value.trim_start().starts_with(['{', '[', '&', '!']) && has_brace;
        if flow && mentions_type {
            return None;
        }
        let value = scalar(raw_value.trim());
        let key = raw_key
            .trim()
            .trim_start_matches("- ")
            .trim_matches(['"', '\'']);
        let top_level = !raw_key.starts_with(char::is_whitespace);
        if key.eq_ignore_ascii_case("type") {
            if !is_plain_word(&value) || value.eq_ignore_ascii_case("user") {
                return None;
            }
            if kind.is_empty() {
                kind = value;
            }
        } else if top_level && key == "name" {
            title = value;
        } else if top_level && key == "description" {
            description = value;
        } else if value.contains('{') && mentions_type {
            // 内联映射里可能藏着 type。
            return None;
        }
    }
    if title.is_empty() {
        title = file_stem.to_string();
    }
    if kind.is_empty() {
        kind = "project".to_string();
    }
    Some(ParsedMemory {
        title,
        kind,
        description,
        body: body.trim_start_matches('\n').trim_end().to_string(),
    })
}

/// `(frontmatter, 正文)`。第一个非空行不以 `---` 开头时整个文件都是正文;
/// 以它开头却不是单独的 `---`(缩进、带注释),或没有闭合行时 `None`。
fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let mut lines = text.split_inclusive('\n');
    let mut start = 0;
    let opening = loop {
        match lines.next() {
            Some(line) if line.trim().is_empty() => start += line.len(),
            other => break other,
        }
    };
    let Some(opening) = opening.filter(|l| l.trim_start().starts_with("---")) else {
        return Some(("", text));
    };
    if opening.trim_end() != "---" {
        return None;
    }
    let rest = &text[start + opening.len()..];
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Some((&rest[..offset], &rest[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

/// 一行里的标量:引号值去引号并反转义,无引号值去掉 ` #` 行尾注释。
/// 引号不成对时原样返回。
fn scalar(value: &str) -> String {
    if let Some(quoted) = quoted_scalar(value) {
        return quoted;
    }
    if value.starts_with('#') {
        return String::new();
    }
    let end = value.find(" #").unwrap_or(value.len());
    value[..end].trim_end().to_string()
}

fn quoted_scalar(value: &str) -> Option<String> {
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut out = String::new();
    let mut chars = value[1..].chars().peekable();
    while let Some(c) = chars.next() {
        if quote == '"' && c == '\\' {
            match chars.next()? {
                escaped @ ('"' | '\\') => out.push(escaped),
                other => out.extend(['\\', other]),
            }
        } else if c != quote {
            out.push(c);
        } else if quote == '\'' && chars.next_if_eq(&'\'').is_some() {
            out.push('\'');
        } else {
            let rest: String = chars.collect();
            let rest = rest.trim_start();
            return (rest.is_empty() || rest.starts_with('#')).then_some(out);
        }
    }
    None
}

fn is_plain_word(value: &str) -> bool {
    value.starts_with(char::is_alphanumeric)
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

/// 这个会话允许读的记忆目录,只有 Claude 与 Codebuddy 有记忆文件。按键精确
/// 取 `<key>/memory`,键来自:项目根(原样与规范化)、项目里或同一仓库里的
/// 会话 cwd、项目所在仓库的主工作区根(项目本身是 linked worktree 时需要)。
/// agent 上报的 `transcript_path` 不会扩大这个范围。
pub fn allowed_memory_dirs(
    home: &Path,
    agent: AgentKind,
    cwd: &Path,
    project_root: &Path,
) -> Vec<PathBuf> {
    let project_dir: fn(&Path, &Path) -> PathBuf = match agent {
        AgentKind::Claude => claude_project_dir_in,
        AgentKind::Codebuddy => codebuddy_project_dir_in,
        _ => return Vec::new(),
    };
    if !project_root.is_absolute() {
        return Vec::new();
    }
    let real_root = project_root.canonicalize().ok();
    let real_home = home.canonicalize().ok();
    // 家目录本身是仓库(dotfiles)时,它下面的项目不算这个仓库的一部分,
    // 否则家目录里任何地方都成了"同一仓库"。
    let repo = repo_identity(project_root)
        .filter(|id| id.workdir_root() != real_home.as_deref() || real_root == real_home);

    let mut keys = vec![project_root.to_path_buf()];
    keys.extend(real_root.clone());
    if let Some(real_cwd) = cwd.canonicalize().ok().filter(|_| cwd.is_absolute()) {
        let inside = real_root.is_some_and(|root| real_cwd.starts_with(root));
        let same_repo = || {
            repo.as_ref().is_some_and(|project| {
                repo_identity(&real_cwd).is_some_and(|c| c.common_dir() == project.common_dir())
            })
        };
        if inside || same_repo() {
            keys.push(cwd.to_path_buf());
            keys.push(real_cwd);
        }
    }
    let main_root = repo.and_then(|id| {
        let main = Repo::discover(id.common_dir()).ok()?.identity().ok()?;
        main.workdir_root().map(Path::to_path_buf)
    });
    keys.extend(main_root);

    let mut dirs: Vec<PathBuf> = Vec::new();
    for key in keys {
        let dir = project_dir(home, &key).join("memory");
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn repo_identity(dir: &Path) -> Option<RepoIdentity> {
    Repo::discover_workdir(dir).ok()?.identity().ok()
}

/// 允许目录的规范化形式。`memory` 或项目目录本身是指向别处的链接时
/// `None`;更上层(如 `~/.claude`)是链接不受限。
fn real_memory_dir(dir: &Path) -> Option<PathBuf> {
    let project = dir.parent()?;
    let expected = project
        .parent()?
        .canonicalize()
        .ok()?
        .join(project.file_name()?)
        .join(dir.file_name()?);
    let real = dir.canonicalize().ok()?;
    (real == expected).then_some(real)
}

fn is_index(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("MEMORY.md"))
}

fn is_markdown(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "md")
}

/// 普通文件、没有别的硬链接(规范化认不出硬链接)、不超限。
fn acceptable(meta: &std::fs::Metadata) -> bool {
    meta.is_file() && meta.nlink() == 1 && meta.len() <= MAX_MEMORY_BYTES
}

/// 可以同步则返回规范化后的路径。
pub fn mirrorable_path(path: &Path, dirs: &[PathBuf]) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let real = path.canonicalize().ok()?;
    if !is_markdown(&real) || is_index(&real) {
        return None;
    }
    if !acceptable(&std::fs::symlink_metadata(&real).ok()?) {
        return None;
    }
    dirs.iter()
        .filter_map(|d| real_memory_dir(d))
        .any(|d| real.starts_with(d))
        .then_some(real)
}

/// 读规范化路径指向的文件。检查与打开之间文件可能被换掉,所以打开时不
/// 跟链接、不阻塞(FIFO),并对打开的句柄重新校验。
fn read_bounded(path: &Path) -> Option<String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !acceptable(&file.metadata().ok()?) {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_MEMORY_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_MEMORY_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// 写文件类工具事件写到的路径。
pub fn written_path(data: &serde_json::Value) -> Option<PathBuf> {
    let tool = data.get("tool_name")?.as_str()?;
    if !matches!(tool, "Write" | "Edit" | "MultiEdit") {
        return None;
    }
    let input = data.get("tool_input")?;
    input
        .get("file_path")
        .or_else(|| input.get("filePath"))?
        .as_str()
        .map(PathBuf::from)
}

/// 同步一个文件。`Ok(None)` 表示没同步(路径被拒、读不了、`type: user`)。
fn mirror_file(
    memories: &MemoryStore,
    project_id: i64,
    agent: AgentKind,
    path: &Path,
    dirs: &[PathBuf],
) -> anyhow::Result<Option<MirrorOutcome>> {
    // 读与写库串行:否则并发的两次同步里,读到旧内容的那次可能后写入。
    static SERIAL: Mutex<()> = Mutex::new(());
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(real) = mirrorable_path(path, dirs) else {
        return Ok(None);
    };
    let (Some(source_path), Some(stem)) = (real.to_str(), real.file_stem()) else {
        return Ok(None);
    };
    let Some(parsed) =
        read_bounded(&real).and_then(|text| parse_memory_file(&stem.to_string_lossy(), &text))
    else {
        return Ok(None);
    };
    // 不能在规则操作核对条目之后、写文件之前插进来一条修订。
    let rules = crate::memory_rules::serial(project_id);
    let _rules = rules.lock();
    memories
        .mirror(MirrorWrite {
            project_id,
            agent: agent.label(),
            source_path,
            title: &parsed.title,
            kind: &parsed.kind,
            description: &parsed.description,
            body: &parsed.body,
        })
        .map(Some)
}

/// 一次写记忆文件的 hook 事件。
pub(crate) struct HookWrite {
    pub agent: AgentKind,
    pub path: PathBuf,
    pub cwd: PathBuf,
    pub project_id: i64,
}

impl HookWrite {
    /// 只做字符串判断(在 async 线程上跑):不是写 `.md` 的事件返回 `None`。
    pub(crate) fn path_in(event: &str, data: &serde_json::Value) -> Option<PathBuf> {
        if event != "PostToolUse" {
            return None;
        }
        written_path(data).filter(|p| is_markdown(p) && !is_index(p))
    }

    /// 丢到阻塞线程池里做,不等结果;失败只记日志。
    pub(crate) fn spawn(
        self,
        memories: Arc<MemoryStore>,
        projects: Arc<ProjectStore>,
        home: Arc<Path>,
    ) {
        let work = dozer_services::blocking::run(move || {
            if let Err(error) = self.run(&memories, &projects, &home) {
                dozer_core::log_warn!(LOG, %error, "记忆文件同步失败");
            }
            Ok(())
        });
        tokio::spawn(async move {
            if let Err(error) = work.await {
                dozer_core::log_warn!(LOG, %error, "记忆文件同步未执行");
            }
        });
    }

    fn run(
        &self,
        memories: &MemoryStore,
        projects: &ProjectStore,
        home: &Path,
    ) -> anyhow::Result<()> {
        let Some(root) = projects.path_of(self.project_id)? else {
            return Ok(());
        };
        let dirs = allowed_memory_dirs(home, self.agent, &self.cwd, Path::new(&root));
        if dirs.is_empty() {
            return Ok(());
        }
        let outcome = mirror_file(memories, self.project_id, self.agent, &self.path, &dirs)?;
        dozer_core::log_debug!(LOG, path = %self.path.display(), ?outcome, "记忆文件同步");
        Ok(())
    }
}

/// 把项目根对应的 Claude 与 Codebuddy 记忆目录里已有的文件导入一遍。
pub fn import(
    memories: &MemoryStore,
    home: &Path,
    project_id: i64,
    project_root: &Path,
) -> MemoryImportSummary {
    let mut summary = MemoryImportSummary::default();
    for agent in [AgentKind::Claude, AgentKind::Codebuddy] {
        let dirs = allowed_memory_dirs(home, agent, project_root, project_root);
        for dir in &dirs {
            for path in memory_files(dir) {
                match mirror_file(memories, project_id, agent, &path, &dirs) {
                    Ok(Some(MirrorOutcome::Created)) => summary.imported += 1,
                    Ok(Some(MirrorOutcome::Updated | MirrorOutcome::Proposed)) => {
                        summary.updated += 1
                    }
                    Ok(Some(MirrorOutcome::Unchanged) | None) => summary.skipped += 1,
                    // 一个文件写库失败不该连累其余文件。
                    Err(error) => {
                        dozer_core::log_warn!(LOG, %error, path = %path.display(), "记忆文件导入失败");
                        summary.skipped += 1;
                    }
                }
            }
        }
    }
    summary
}

/// 目录下的 `.md`(不含索引),按路径排序;不跟目录链接。
fn memory_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_IMPORT_ENTRIES {
                dozer_core::log_warn!(LOG, dir = %dir.display(), "记忆目录项过多,其余不导入");
                pending.clear();
                break;
            }
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if depth < MAX_IMPORT_DEPTH {
                    pending.push((path, depth + 1));
                }
            } else if is_markdown(&path) && !is_index(&path) {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn memory_dir(tmp: &Path) -> PathBuf {
        let dir = tmp.join("projects/-p/memory");
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        path.to_path_buf()
    }

    #[test]
    fn parses_nested_type_quotes_and_crlf() {
        let text = "\u{feff}---\r\nname: \"Deploy steps\"\r\ndescription: 'how: to ship'\r\n\
                    metadata:\r\n  type: feedback\r\n---\r\n\r\nline one\r\nline two\r\n";
        let got = parse_memory_file("deploy", text).unwrap();
        assert_eq!(got.title, "Deploy steps");
        assert_eq!(got.description, "how: to ship");
        assert_eq!(got.kind, "feedback");
        assert_eq!(got.body, "line one\nline two");
    }

    #[test]
    fn user_type_is_skipped_and_missing_frontmatter_uses_file_name() {
        for text in [
            "---\nname: me\ntype: user\n---\nprivate",
            "---\nname: me\nmetadata:\n    type: \"user\"\n---\nprivate",
            "---\nname: me\ntype: project\nmetadata:\n  type: user\n---\nprivate",
        ] {
            assert_eq!(parse_memory_file("me", text), None, "{text}");
        }
        for text in ["just a note\n", "text\n---\ntype: user\n"] {
            let got = parse_memory_file("my_note", text).unwrap();
            assert_eq!(got.title, "my_note");
            assert_eq!(got.kind, "project");
            assert_eq!(got.description, "");
            assert_eq!(got.body, text.trim_end());
        }
    }

    #[test]
    fn disguised_or_unreadable_types_fail_closed() {
        for text in [
            "--- \ntype: user\n---\nprivate",
            "\n  \n---\ntype: user\n---\nprivate",
            "---\ntype: user\nprivate",
            "---\nname: never closed\n",
            "---\nmetadata: {type: user}\n---\nprivate",
            "---\nmetadata: {\n  a: 1, type: user }\n---\nprivate",
            "---\n{name: x, type: user}\n---\nprivate",
            "---\n\"type\": user\n---\nprivate",
            "---\n'type': 'user'\n---\nprivate",
            "---\ntype: user # me\n---\nprivate",
            "---\ntype: \"user\" # me\n---\nprivate",
            "---\ntype: >-\n  user\n---\nprivate",
            "---\ntype:\n  user\n---\nprivate",
            "---\ntype: !!str user\n---\nprivate",
            "---\nType: User\n---\nprivate",
            "---\nitems:\n  - {type: user}\n---\nprivate",
            "--- # comment\ntype: user\n---\nprivate",
            "  ---\ntype: user\n---\nprivate",
            "\n\t--- \ntype: user\n---\nprivate",
            "--- {type: user}\n---\nprivate",
            "----\nprivate",
            "---\n{\n  a: 1, type: user\n}\n---\nprivate",
            "---\nmetadata:\n  {\n    a: 1, type: user\n  }\n---\nprivate",
            "---\ndescription: {\n  a: 1, type: user }\n---\nprivate",
            "---\ndescription: &x {\n  a: 1, type: user }\n---\nprivate",
        ] {
            assert_eq!(parse_memory_file("me", text), None, "{text:?}");
        }
        let got = parse_memory_file(
            "me",
            "---\ntags: [a, b]\ndescription: uses {braces}\ntype: feedback # why\n---\nok",
        )
        .unwrap();
        assert_eq!((got.kind.as_str(), got.body.as_str()), ("feedback", "ok"));
    }

    #[test]
    fn quoted_values_are_unescaped() {
        let text = "---\nname: \"say \\\"hi\\\" a\\\\b\"\ndescription: 'it''s' # c\n---\n";
        let got = parse_memory_file("me", text).unwrap();
        assert_eq!(got.title, "say \"hi\" a\\b");
        assert_eq!(got.description, "it's");
    }

    #[test]
    fn a_store_error_on_one_file_does_not_abort_the_import() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let db = home.join("m.db");
        let store = MemoryStore::new(&db).unwrap();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER boom BEFORE INSERT ON memories WHEN NEW.title = 'b'
                 BEGIN SELECT RAISE(ABORT, 'boom'); END;",
            )
            .unwrap();
        let dir = home.join(".claude/projects/-w/memory");
        for name in ["a.md", "b.md", "c.md"] {
            write(&dir.join(name), name);
        }
        let got = import(&store, home, 1, Path::new("/w"));
        assert_eq!((got.imported, got.updated, got.skipped), (2, 0, 1));
    }

    #[test]
    fn rejects_index_non_markdown_oversize_and_outside_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = memory_dir(tmp.path());
        let dirs = vec![dir.clone()];

        let ok = write(&dir.join("a.md"), "x");
        assert_eq!(
            mirrorable_path(&ok, &dirs),
            Some(ok.canonicalize().unwrap())
        );
        let nested = write(&dir.join("team/b.md"), "x");
        assert!(mirrorable_path(&nested, &dirs).is_some());
        let at_limit = write(&dir.join("limit.md"), &"x".repeat(64 * 1024));
        assert!(mirrorable_path(&at_limit, &dirs).is_some());

        for bad in [
            write(&dir.join("MEMORY.md"), "x"),
            write(&dir.join("memory.md"), "x"),
            write(&dir.join("a.txt"), "x"),
            write(&dir.join("big.md"), &"x".repeat(64 * 1024 + 1)),
            write(&dir.parent().unwrap().join("outside.md"), "x"),
            dir.join("../outside.md"),
            dir.join("missing.md"),
            PathBuf::from("a.md"),
        ] {
            assert_eq!(mirrorable_path(&bad, &dirs), None, "{bad:?}");
        }
        fs::create_dir(dir.join("folder.md")).unwrap();
        assert_eq!(mirrorable_path(&dir.join("folder.md"), &dirs), None);
        assert_eq!(mirrorable_path(&ok, &[]), None);
    }

    #[test]
    fn symlink_pointing_outside_the_memory_dir_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = memory_dir(tmp.path());
        let secret = write(&tmp.path().join("secret.md"), "secret");

        symlink(&secret, dir.join("file-link.md")).unwrap();
        symlink(tmp.path(), dir.join("dir-link")).unwrap();
        for bad in [dir.join("file-link.md"), dir.join("dir-link/secret.md")] {
            assert_eq!(mirrorable_path(&bad, std::slice::from_ref(&dir)), None);
        }

        // `memory` 目录本身、或项目目录是指向别处的链接:不认。
        let elsewhere = tmp.path().join("elsewhere");
        write(&elsewhere.join("memory/s.md"), "secret");
        fs::create_dir_all(tmp.path().join("projects/-q")).unwrap();
        symlink(
            elsewhere.join("memory"),
            tmp.path().join("projects/-q/memory"),
        )
        .unwrap();
        symlink(&elsewhere, tmp.path().join("projects/-r")).unwrap();
        for d in ["projects/-q/memory", "projects/-r/memory"] {
            let d = tmp.path().join(d);
            assert_eq!(
                mirrorable_path(&d.join("s.md"), std::slice::from_ref(&d)),
                None
            );
        }

        // 硬链接规范化看不出来,单独拒绝。
        fs::hard_link(&secret, dir.join("hard.md")).unwrap();
        assert_eq!(mirrorable_path(&dir.join("hard.md"), &[dir]), None);
    }

    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = memory_dir(tmp.path());
        let fifo = dir.join("pipe.md");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: `c` 是以 NUL 结尾的有效路径。
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert_eq!(mirrorable_path(&fifo, std::slice::from_ref(&dir)), None);
        // 检查之后被换成 FIFO 的情形:读取本身也不能挂住。
        assert_eq!(read_bounded(&fifo), None);
    }

    #[test]
    fn read_tool_events_have_no_written_path() {
        for tool in ["Write", "Edit", "MultiEdit"] {
            let data = json!({"tool_name": tool, "tool_input": {"file_path": "/a.md"}});
            assert_eq!(written_path(&data), Some(PathBuf::from("/a.md")));
        }
        let data = json!({"tool_name": "Write", "tool_input": {"filePath": "/b.md"}});
        assert_eq!(written_path(&data), Some(PathBuf::from("/b.md")));
        for data in [
            json!({"tool_name": "Read", "tool_input": {"file_path": "/a.md"}}),
            json!({"tool_name": "Bash", "tool_input": {"command": "cat /a.md"}}),
            json!({"tool_input": {"file_path": "/a.md"}}),
            json!({"tool_name": "Write", "tool_input": {"file_path": 3}}),
            json!(null),
        ] {
            assert_eq!(written_path(&data), None, "{data}");
        }
    }

    #[test]
    fn codex_has_no_allowed_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, cwd) = (tmp.path(), Path::new("/w/sub"));
        for agent in AgentKind::ALL {
            if matches!(agent, AgentKind::Claude | AgentKind::Codebuddy) {
                continue;
            }
            assert!(
                allowed_memory_dirs(home, agent, cwd, Path::new("/w")).is_empty(),
                "{agent:?}"
            );
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }

    fn repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    }

    fn claude_dir(home: &Path, cwd: &Path) -> PathBuf {
        claude_project_dir_in(home, cwd).join("memory")
    }

    /// 规范化的临时目录,免得 macOS 的 `/var` 链接让每个路径多出一个键。
    fn workspace() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        (tmp, base)
    }

    fn claude_dirs(home: &Path, cwd: &Path, root: &Path) -> Vec<PathBuf> {
        allowed_memory_dirs(home, AgentKind::Claude, cwd, root)
    }

    #[test]
    fn a_cwd_outside_the_project_is_excluded() {
        let (_tmp, base) = workspace();
        let (home, a, b) = (base.join("home"), base.join("a"), base.join("a-other"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        assert_eq!(claude_dirs(&home, &b, &a), vec![claude_dir(&home, &a)]);
        repo(&a);
        repo(&b);
        assert_eq!(claude_dirs(&home, &b, &a), vec![claude_dir(&home, &a)]);
        // 项目里指向别处的链接不算"在项目里"。
        symlink(&b, a.join("link")).unwrap();
        assert_eq!(
            claude_dirs(&home, &a.join("link"), &a),
            vec![claude_dir(&home, &a)]
        );
        assert_eq!(
            allowed_memory_dirs(&home, AgentKind::Codebuddy, &b, &a),
            vec![codebuddy_project_dir_in(&home, &a).join("memory")]
        );
    }

    #[test]
    fn a_subdirectory_cwd_and_a_linked_root_are_included() {
        let (_tmp, base) = workspace();
        let (home, root) = (base.join("home"), base.join("a"));
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        assert_eq!(
            claude_dirs(&home, &sub, &root),
            vec![claude_dir(&home, &root), claude_dir(&home, &sub)]
        );
        symlink(&root, base.join("alias")).unwrap();
        let got = claude_dirs(&home, &root, &base.join("alias"));
        assert_eq!(
            got,
            vec![
                claude_dir(&home, &base.join("alias")),
                claude_dir(&home, &root)
            ]
        );
    }

    #[test]
    fn linked_worktrees_reach_the_main_repos_memory_dir() {
        let (_tmp, base) = workspace();
        let (home, main, wt) = (base.join("home"), base.join("main"), base.join("wt"));
        repo(&main);
        git(
            &main,
            &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
        );

        // 项目本身是 linked worktree。
        assert_eq!(
            claude_dirs(&home, &wt, &wt),
            vec![claude_dir(&home, &wt), claude_dir(&home, &main)]
        );
        // 会话在项目仓库的另一个 worktree 里。
        assert_eq!(
            claude_dirs(&home, &wt, &main),
            vec![claude_dir(&home, &main), claude_dir(&home, &wt)]
        );
        let store = MemoryStore::new(&base.join("m.db")).unwrap();
        write(&claude_dir(&home, &main).join("a.md"), "from main");
        assert_eq!(import(&store, &home, 1, &wt).imported, 1);
    }

    #[test]
    fn a_repository_at_home_does_not_make_everything_below_it_one_project() {
        let (_tmp, base) = workspace();
        let home = base.join("home");
        repo(&home);
        let (a, b) = (home.join("a"), home.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        assert_eq!(claude_dirs(&home, &b, &a), vec![claude_dir(&home, &a)]);
        // 项目就是 home 本身时照常算。
        assert_eq!(
            claude_dirs(&home, &b, &home),
            vec![claude_dir(&home, &home), claude_dir(&home, &b)]
        );
    }

    #[test]
    fn import_counts_every_outcome() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let store = MemoryStore::new(&home.join("m.db")).unwrap();
        let root = Path::new("/w");
        let claude = home.join(".claude/projects/-w/memory");
        let codebuddy = home.join(".codebuddy/projects/w/memory");
        write(&claude.join("MEMORY.md"), "index");
        write(&claude.join("a.md"), "one");
        write(&claude.join("team/b.md"), "two");
        write(&claude.join("u.md"), "---\ntype: user\n---\nme");
        write(&claude.join("notes.txt"), "ignored");
        symlink(write(&home.join("s.md"), "secret"), claude.join("l.md")).unwrap();
        write(&codebuddy.join("c.md"), "three");

        let first = import(&store, home, 1, root);
        assert_eq!((first.imported, first.updated, first.skipped), (3, 0, 2));
        let again = import(&store, home, 1, root);
        assert_eq!((again.imported, again.updated, again.skipped), (0, 0, 5));

        write(&claude.join("a.md"), "one, revised");
        let third = import(&store, home, 1, root);
        assert_eq!((third.imported, third.updated, third.skipped), (0, 1, 4));
        assert_eq!(store.list(1).unwrap().len(), 3);
    }
}
