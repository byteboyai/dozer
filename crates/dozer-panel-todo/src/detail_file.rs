//! Todo 详情弹窗内查看本地文件:解析引用、目录内校验、有界读取。
//! 这里的函数会碰磁盘,只在后台线程上调用(项目可能在很慢的盘上)。

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use dozer_preview_core::capabilities::ClientCapabilities;
use dozer_preview_core::file_profile::{self, ContentKind, TextEncoding};
use dozer_preview_core::router::{PreviewKind, classify_preview};

use crate::DetailFileView;

/// 弹窗内联显示的上限;更大的文件去预览面板看。
pub const INLINE_MAX_BYTES: u64 = 1024 * 1024;
/// 一次最多核对多少个引用。
pub const MAX_CHECKED_PATHS: usize = 200;

/// 弹窗要显示的降级提示(已按语言解析)。
pub struct Notices {
    pub not_found: String,
    pub too_large: String,
    pub binary: String,
    pub unreadable: String,
    pub unsupported_type: String,
}

/// 把正文里的相对路径解析成项目内的真实文件;越界、不存在、不是文件 → `None`。
pub fn resolve_in_project(repo: &Path, raw: &str) -> Option<(PathBuf, String)> {
    let trimmed = raw.trim().trim_start_matches("./");
    let relative = Path::new(trimmed);
    if trimmed.is_empty()
        || !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let repo = std::fs::canonicalize(repo).ok()?;
    let file = std::fs::canonicalize(repo.join(relative)).ok()?;
    // 符号链接解析后必须仍在项目目录内。
    let rel = file.strip_prefix(&repo).ok()?.to_string_lossy().to_string();
    file.is_file().then_some((file, rel))
}

/// `paths` 里确实指向项目内文件的那些(原样返回,网页按原文匹配)。
pub fn existing_paths(repo: &Path, paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .take(MAX_CHECKED_PATHS)
        .filter(|p| resolve_in_project(repo, p).is_some())
        .collect()
}

/// 读出弹窗要显示的内容。任何失败都给出提示,不静默。类型判定用的能力值由
/// 宿主注入(本库不依赖 `dozer-panel-preview`)。
pub fn load(
    repo: &Path,
    raw: &str,
    line: Option<usize>,
    notices: Notices,
    capabilities: &ClientCapabilities,
) -> DetailFileView {
    let notice = |abs: &Path, rel: String, text: String| DetailFileView {
        abs_path: abs.to_string_lossy().to_string(),
        rel_path: rel,
        line,
        text: None,
        notice: Some(text),
        kind: "unsupported",
    };
    let Some((path, rel)) = resolve_in_project(repo, raw) else {
        return notice(Path::new(""), raw.to_string(), notices.not_found);
    };
    let Ok(profile) = file_profile::profile_file(&path) else {
        return notice(&path, rel, notices.unreadable);
    };
    if profile.size_bytes > INLINE_MAX_BYTES {
        return notice(&path, rel, notices.too_large);
    }
    if profile.content_kind == ContentKind::Binary
        || matches!(
            profile.encoding,
            TextEncoding::Utf16Le | TextEncoding::Utf16Be
        )
    {
        return notice(&path, rel, notices.binary);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let kind = match classify_preview(&path, &profile, capabilities, None).kind {
        PreviewKind::Code | PreviewKind::Json | PreviewKind::Streamed => "code",
        PreviewKind::Rendered if matches!(ext.as_str(), "md" | "markdown") => "markdown",
        _ => return notice(&path, rel, notices.unsupported_type),
    };
    // 读的过程中文件可能还在长大,所以读取本身也要封顶。
    let mut bytes = Vec::new();
    let read = std::fs::File::open(&path)
        .and_then(|f| f.take(INLINE_MAX_BYTES + 1).read_to_end(&mut bytes));
    if read.is_err() {
        return notice(&path, rel, notices.unreadable);
    }
    if bytes.len() as u64 > INLINE_MAX_BYTES {
        return notice(&path, rel, notices.too_large);
    }
    DetailFileView {
        abs_path: path.to_string_lossy().to_string(),
        rel_path: rel,
        line,
        text: Some(String::from_utf8_lossy(&bytes).into_owned()),
        notice: None,
        kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notices() -> Notices {
        Notices {
            not_found: "not_found".into(),
            too_large: "too_large".into(),
            binary: "binary".into(),
            unreadable: "unreadable".into(),
            unsupported_type: "unsupported_type".into(),
        }
    }

    fn caps() -> ClientCapabilities {
        use dozer_preview_core::capabilities::{HardwareCapabilities, estimate_capabilities};
        const GIB: u64 = 1024 * 1024 * 1024;
        estimate_capabilities(HardwareCapabilities {
            total_memory_bytes: 16 * GIB,
            available_memory_at_start_bytes: 8 * GIB,
            physical_cpu_count: 8,
            logical_cpu_count: 8,
        })
    }

    #[test]
    fn resolves_only_files_inside_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/设计 a.rs"), "x").unwrap();
        std::fs::write(dir.path().join("secret"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("secret"), repo.join("link")).unwrap();

        assert!(resolve_in_project(&repo, "src/设计 a.rs").is_some());
        assert!(resolve_in_project(&repo, "./src/设计 a.rs").is_some());
        for bad in ["../secret", "/etc/hosts", "link", "src", "missing.rs", ""] {
            assert!(resolve_in_project(&repo, bad).is_none(), "{bad}");
        }
        assert_eq!(
            existing_paths(&repo, vec!["src/设计 a.rs".into(), "nope".into()]),
            vec!["src/设计 a.rs".to_string()]
        );
    }

    #[test]
    fn load_classifies_and_bounds_the_content() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        std::fs::write(repo.join("Makefile"), "all:\n").unwrap();
        std::fs::write(repo.join("a.md"), "# t\n").unwrap();
        std::fs::write(repo.join("a.bin"), [0u8, 1, 2]).unwrap();
        std::fs::write(
            repo.join("big.log"),
            vec![b'a'; INLINE_MAX_BYTES as usize + 1],
        )
        .unwrap();

        let caps = caps();
        assert_eq!(
            load(repo, "Makefile", None, notices(), &caps).kind,
            "code"
        );
        assert_eq!(
            load(repo, "a.md", None, notices(), &caps).kind,
            "markdown"
        );
        for (path, want) in [
            ("a.bin", "binary"),
            ("big.log", "too_large"),
            ("missing", "not_found"),
        ] {
            let view = load(repo, path, None, notices(), &caps);
            assert_eq!(view.notice.as_deref(), Some(want), "{path}");
            assert!(view.text.is_none());
        }
    }
}
