//! Qodercn 与 Codebuddy 会把项目里的记忆文件(`AGENTS.md` 等)直接带进上下文:
//! 跟随符号链接、展开 `@路径` 引入,子目录里的在读到同级文件时也会带入,都不经
//! 工具与钩子。所以发言前先扫一遍,有指到项目外的就不让这次发言(spec
//! 2026-12-29-group-chat-read-confinement §8,用户选定的方案 A)。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// 两家 CLI 会按名字自动加载的文件(不分大小写;实测结果,见 findings 文档)。
const INSTRUCTION_FILES: [&str; 4] = [
    "agents.md",
    "agents.local.md",
    "codebuddy.md",
    "codebuddy.local.md",
];
/// 里面的规则文件同样会被加载。
const CONFIG_DIRS: [&str; 2] = [".qoder", ".codebuddy"];
const MAX_FILE_BYTES: u64 = 1 << 20;

fn named(name: &str, list: &[&str]) -> bool {
    list.iter().any(|n| name.eq_ignore_ascii_case(n))
}

/// 一个记忆文件是否经链接或 `@` 引入指到 `boundary`(已解析)之外。`visited`
/// 防止引入成环。
fn escapes(file: &Path, boundary: &Path, visited: &mut HashSet<PathBuf>) -> bool {
    // 悬空链接没有内容可带。
    let Ok(real) = std::fs::canonicalize(file) else {
        return false;
    };
    if !real.starts_with(boundary) {
        return true;
    }
    if !visited.insert(real.clone()) {
        return false;
    }
    let Ok(meta) = std::fs::metadata(&real) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    if meta.len() > MAX_FILE_BYTES {
        return true;
    }
    let Ok(bytes) = std::fs::read(&real) else {
        return false;
    };
    let text = String::from_utf8_lossy(&bytes).replace("\\ ", "\u{0}");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    // 引入可能相对文件所在处(链接本身或其目标),也可能相对项目根。
    let bases = [file.parent(), real.parent(), Some(boundary)];
    for after in text.split('@').skip(1) {
        let token = after
            .split(char::is_whitespace)
            .next()
            .unwrap_or_default()
            .replace('\u{0}', " ");
        // CLI 怎么截尾部标点不确定,两种读法都查。
        let cut = token
            .split(|c| "()[]{}<>\"'`,;:!?，。；：、（）【】「」".contains(c))
            .next()
            .unwrap_or_default()
            .trim_end_matches('.');
        for raw in [token.as_str(), cut] {
            if raw.is_empty() {
                continue;
            }
            let path = match (raw.strip_prefix("~/"), &home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ => PathBuf::from(raw),
            };
            for base in bases.iter().flatten() {
                let target = base.join(&path);
                if target.is_file() && escapes(&target, boundary, visited) {
                    return true;
                }
            }
        }
    }
    false
}

/// 项目内逐目录找记忆文件;返回第一个越界的(相对项目根)。
fn scan_project(root: &Path) -> Option<PathBuf> {
    let mut stack = vec![(root.to_path_buf(), false)];
    let mut seen = HashSet::new();
    let mut visited = HashSet::new();
    while let Some((dir, in_config)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let relative = || path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            let config = in_config || named(&name, &CONFIG_DIRS);
            let is_dir = kind.is_dir() || (kind.is_symlink() && path.is_dir());
            if is_dir {
                if name == ".git" {
                    continue;
                }
                // 普通链接目录不跟:读经它指到外面的文件本来就会被拒。配置
                // 目录是启动时加载的,要跟。
                if kind.is_symlink() && !config {
                    continue;
                }
                let Ok(real) = std::fs::canonicalize(&path) else {
                    continue;
                };
                if !real.starts_with(root) {
                    return Some(relative());
                }
                let next = if kind.is_symlink() {
                    real
                } else {
                    path.clone()
                };
                if seen.insert((next.clone(), config)) {
                    stack.push((next, config));
                }
                continue;
            }
            let lower = name.to_ascii_lowercase();
            let loaded = named(&name, &INSTRUCTION_FILES)
                || (config
                    && (kind.is_symlink() || lower.ends_with(".md") || lower.ends_with(".mdc")));
            if loaded && escapes(&path, root, &mut visited) {
                return Some(relative());
            }
        }
    }
    None
}

/// Qodercn 还会读上层直到仓库根的记忆文件。普通的上层说明照常加载,但它们
/// 不许经链接或引入指到仓库之外。
fn scan_parents(project: &Path) -> Option<String> {
    let repo = project
        .ancestors()
        .skip(1)
        .find(|a| a.join(".git").exists())?;
    let mut up = String::new();
    let mut visited = HashSet::new();
    for dir in project.ancestors().skip(1) {
        up.push_str("../");
        for name in [
            "AGENTS.md",
            "AGENTS.local.md",
            "CODEBUDDY.md",
            "CODEBUDDY.local.md",
        ] {
            if escapes(&dir.join(name), repo, &mut visited) {
                return Some(format!("{up}{name}"));
            }
        }
        if dir == repo {
            break;
        }
    }
    None
}

/// `None` 表示可以发言。遍历整个项目(含依赖与构建目录:读到哪里,哪里的记忆
/// 文件就会被带入),调用方应放到阻塞线程。
pub(crate) fn find_escaping(project: &Path) -> Option<String> {
    let Ok(root) = std::fs::canonicalize(project) else {
        return Some("项目目录不可用".to_string());
    };
    scan_project(&root)
        .map(|p| p.to_string_lossy().into_owned())
        .or_else(|| scan_parents(&root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    struct Fixture {
        _dir: tempfile::TempDir,
        project: PathBuf,
        outside: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.md"), "s").unwrap();
        Fixture {
            _dir: dir,
            project,
            outside,
        }
    }

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn link(target: &Path, at: PathBuf) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        symlink(target, at).unwrap();
    }

    #[test]
    fn ordinary_projects_pass() {
        let f = fixture();
        let p = &f.project;
        write(p.join("docs/real.md"), "text");
        write(
            p.join("AGENTS.md"),
            "用 @types/node,问 `@someone`,发 a@b.com;引入 @docs/real.md 和 @/no/such/file。",
        );
        link(&p.join("AGENTS.md"), p.join("CODEBUDDY.md"));
        write(p.join("sub/AGENTS.md"), "@../docs/real.md");
        write(p.join(".qoder/rules/a.md"), "rule");
        // 不会被当记忆加载的链接与文件不管。
        link(&f.outside.join("secret.md"), p.join("data/link.txt"));
        link(&f.outside.join("secret.md"), p.join("sub/CLAUDE.md"));
        assert_eq!(find_escaping(p), None);
    }

    #[test]
    fn links_out_of_the_project_are_found_wherever_they_load_from() {
        for at in [
            "AGENTS.md",
            "agents.local.md",
            "a/b/CODEBUDDY.md",
            "node_modules/x/AGENTS.md",
            ".qoder/rules/r.md",
            "sub/.codebuddy/rules/r.mdc",
        ] {
            let f = fixture();
            link(&f.outside.join("secret.md"), f.project.join(at));
            assert_eq!(find_escaping(&f.project).as_deref(), Some(at), "{at}");
        }
    }

    #[test]
    fn linked_config_directories_are_followed() {
        let f = fixture();
        link(&f.outside, f.project.join(".qoder"));
        assert_eq!(find_escaping(&f.project).as_deref(), Some(".qoder"));

        let f = fixture();
        link(
            &f.outside.join("secret.md"),
            f.project.join("conf/rules/r.md"),
        );
        link(&f.project.join("conf"), f.project.join(".codebuddy"));
        assert!(find_escaping(&f.project).is_some());
    }

    #[test]
    fn imports_that_reach_outside_are_found() {
        for text in [
            "@../outside/secret.md",
            "see @./link.txt",
            "@link.txt。",
            "(@link.txt)",
            "@{OUTSIDE}/secret.md",
            "@docs/more.md",
        ] {
            let f = fixture();
            link(&f.outside.join("secret.md"), f.project.join("link.txt"));
            // 项目内被引入的文件里再引到外面。
            write(f.project.join("docs/more.md"), "@../link.txt");
            write(
                f.project.join("sub/AGENTS.md"),
                &text
                    .replace("{OUTSIDE}", f.outside.to_str().unwrap())
                    .replace("@../outside", "@../../outside")
                    .replace("@./link", "@../link")
                    .replace("@link", "@../link")
                    .replace("@docs", "@../docs"),
            );
            assert_eq!(
                find_escaping(&f.project).as_deref(),
                Some("sub/AGENTS.md"),
                "{text}"
            );
        }
    }

    #[test]
    fn imports_relative_to_the_project_root_count_too() {
        let f = fixture();
        link(&f.outside.join("secret.md"), f.project.join("link.txt"));
        write(f.project.join("sub/AGENTS.md"), "@link.txt");
        assert!(find_escaping(&f.project).is_some());
    }

    #[test]
    fn parent_instruction_files_may_not_leave_the_repository() {
        let f = fixture();
        let repo = f._dir.path().join("repo");
        let project = repo.join("pkg");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        write(repo.join("docs.md"), "d");
        write(repo.join("AGENTS.md"), "@docs.md");
        assert_eq!(find_escaping(&project), None, "上层的普通说明照常加载");
        std::fs::remove_file(repo.join("AGENTS.md")).unwrap();
        link(&f.outside.join("secret.md"), repo.join("AGENTS.md"));
        assert_eq!(find_escaping(&project).as_deref(), Some("../AGENTS.md"));
    }

    #[test]
    fn a_missing_project_is_refused() {
        assert!(find_escaping(Path::new("/definitely/not/here")).is_some());
    }
}
