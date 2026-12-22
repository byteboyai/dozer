//! 把 agent 自己写的记忆文件同步进共享记忆(PostToolUse 触发 + 存量导入)。
//!
//! hook 数据来自 agent 进程,一律当作不可信:daemon 只读规范化后落在允许的
//! 记忆目录里的普通 `.md` 文件,日志里不出现文件内容。

use crate::memory::{MemoryStore, MirrorOutcome};
use dozer_core::protocol::{AgentKind, MemoryImportSummary};
use std::path::{Path, PathBuf};

use crate::memory::MirrorWrite;
use crate::projects::ProjectStore;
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
/// `type: user`:关于用户本人的记忆不进项目共享记忆。
pub fn parse_memory_file(file_stem: &str, text: &str) -> Option<ParsedMemory> {
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let (front, body) = split_frontmatter(&text).unwrap_or(("", &text));
    let (mut title, mut description, mut kind) = (String::new(), String::new(), String::new());
    for line in front.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = unquote(value.trim());
        match key {
            "name" => title = value.to_string(),
            "description" => description = value.to_string(),
            _ if key.trim() == "type" => {
                if value.eq_ignore_ascii_case("user") {
                    return None;
                }
                if kind.is_empty() {
                    kind = value.to_string();
                }
            }
            _ => {}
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

/// `(frontmatter, 正文)`;首行不是 `---` 或没有闭合行时 `None`。
fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---\n")?;
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Some((&rest[..offset], &rest[offset + line.len()..]));
        }
        offset += line.len();
    }
    None
}

fn unquote(value: &str) -> &str {
    ['"', '\'']
        .iter()
        .find_map(|&q| value.strip_prefix(q)?.strip_suffix(q))
        .unwrap_or(value)
}

/// 这个会话允许读的记忆目录。只有 Claude 与 Codebuddy 有记忆文件。
/// `transcript_path` 由 agent 上报,规范化后落在该 agent 自己的
/// `projects/<key>` 下才算数。
pub fn allowed_memory_dirs(
    home: &Path,
    agent: AgentKind,
    cwd: &Path,
    project_root: &Path,
    transcript_path: Option<&Path>,
) -> Vec<PathBuf> {
    let (agent_home, project_dir): (&str, fn(&Path, &Path) -> PathBuf) = match agent {
        AgentKind::Claude => (".claude", claude_project_dir_in),
        AgentKind::Codebuddy => (".codebuddy", codebuddy_project_dir_in),
        _ => return Vec::new(),
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    let from_transcript = transcript_path.and_then(|t| {
        let parent = t.parent()?.canonicalize().ok()?;
        let projects = home.join(agent_home).join("projects").canonicalize().ok()?;
        (parent != projects && parent.starts_with(&projects)).then(|| parent.join("memory"))
    });
    let from_paths = [cwd, project_root]
        .into_iter()
        .filter(|p| p.is_absolute())
        .map(|p| project_dir(home, p).join("memory"));
    for dir in from_paths.chain(from_transcript) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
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
    pub transcript_path: Option<PathBuf>,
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
        let dirs = allowed_memory_dirs(
            home,
            self.agent,
            &self.cwd,
            Path::new(&root),
            self.transcript_path.as_deref(),
        );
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
) -> anyhow::Result<MemoryImportSummary> {
    let mut summary = MemoryImportSummary::default();
    for agent in [AgentKind::Claude, AgentKind::Codebuddy] {
        let dirs = allowed_memory_dirs(home, agent, project_root, project_root, None);
        for dir in &dirs {
            for path in memory_files(dir) {
                match mirror_file(memories, project_id, agent, &path, &dirs)? {
                    Some(MirrorOutcome::Created) => summary.imported += 1,
                    Some(MirrorOutcome::Updated | MirrorOutcome::Proposed) => summary.updated += 1,
                    Some(MirrorOutcome::Unchanged) | None => summary.skipped += 1,
                }
            }
        }
    }
    Ok(summary)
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
        for text in ["just a note\n", "---\nnever closed\n"] {
            let got = parse_memory_file("my_note", text).unwrap();
            assert_eq!(got.title, "my_note");
            assert_eq!(got.kind, "project");
            assert_eq!(got.description, "");
            assert_eq!(got.body, text.trim_end());
        }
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
                allowed_memory_dirs(home, agent, cwd, Path::new("/w"), None).is_empty(),
                "{agent:?}"
            );
        }
    }

    #[test]
    fn allowed_dirs_cover_cwd_root_and_only_transcripts_under_the_agent_home() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let inside = home.join(".claude/projects/-other/s.jsonl");
        write(&inside, "");
        let outside = write(&home.join("evil/s.jsonl"), "");
        let dotdot = home.join(".claude/projects/../../evil/s.jsonl");
        let dirs = |t: &Path| {
            allowed_memory_dirs(
                home,
                AgentKind::Claude,
                Path::new("/w/sub"),
                Path::new("/w"),
                Some(t),
            )
        };
        let base = vec![
            home.join(".claude/projects/-w-sub/memory"),
            home.join(".claude/projects/-w/memory"),
        ];
        assert_eq!(dirs(&outside), base);
        assert_eq!(dirs(&dotdot), base);
        let with = dirs(&inside);
        assert_eq!(with.len(), 3);
        assert!(
            with.contains(
                &inside
                    .parent()
                    .unwrap()
                    .canonicalize()
                    .unwrap()
                    .join("memory")
            )
        );

        let same = allowed_memory_dirs(
            home,
            AgentKind::Codebuddy,
            Path::new("/w"),
            Path::new("/w"),
            Some(&inside),
        );
        assert_eq!(same, vec![home.join(".codebuddy/projects/w/memory")]);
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

        let first = import(&store, home, 1, root).unwrap();
        assert_eq!((first.imported, first.updated, first.skipped), (3, 0, 2));
        let again = import(&store, home, 1, root).unwrap();
        assert_eq!((again.imported, again.updated, again.skipped), (0, 0, 5));

        write(&claude.join("a.md"), "one, revised");
        let third = import(&store, home, 1, root).unwrap();
        assert_eq!((third.imported, third.updated, third.skipped), (0, 1, 4));
        assert_eq!(store.list(1).unwrap().len(), 3);
    }
}
