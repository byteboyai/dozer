//! diff 面板共用的"两侧文本"内容:`git_log`(提交 vs 提交)与 `file_history`
//! (提交 vs 磁盘)都产出同一个 [`DiffBlobContent`],交给 CodeMirror diff 渲染。
//!
//! 这里是两个面板之间的中立层——`file_history` 不再 import `git_log`。
//! 内容读取与"能不能当文本"的判定在 `bytegit`,这里只负责把它的分类结果折成 UI 要的
//! 二选一(可渲染 / 不可渲染)与占位文案。

use bytegit::{
    CommitId, Content, ContentLimits, ContentPair, DiffBody, DiffLine, Hunk, LineKind, Repo,
};
use std::path::Path;

/// 单侧内容的字节上限(old/new 各自判定),超过就判定"不可渲染"。
pub const MAX_DIFF_BLOB_BYTES: usize = 512 * 1024;

const LIMITS: ContentLimits = ContentLimits::new(MAX_DIFF_BLOB_BYTES);

/// 文件历史单文件 diff 的 patch 文本上限(网页端渲染,比原生彩色文本宽裕)。
pub const MAX_WORKDIR_PATCH_BYTES: usize = 2 * 1024 * 1024;

/// 提交 vs 磁盘的不可渲染占位文案(多一种"磁盘文件不存在"的原因)。
const REASON_WORKDIR_KEY: (&str, &str) = ("dozer.host", "file_history.unrenderable_workdir");

/// 要么是可渲染的双侧文本,要么给出原因(供 UI 占位文案使用)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffBlobContent {
    Text { old_text: String, new_text: String },
    NotRenderable { reason: dozer_model::LocalizedText },
}

fn not_renderable((owner, key): (&str, &str)) -> DiffBlobContent {
    DiffBlobContent::NotRenderable {
        reason: dozer_model::LocalizedText::keyed(owner, key, ""),
    }
}

/// 向上查找项目目录所属的仓库(项目在仓库子目录里也行),失败信息可直接展示。
/// 只给不涉及"项目内路径"的查询用(如提交详情、blob 内容);带 `file_path` 的查询用 [`open_project_repo`]。
pub(crate) fn open_repo(project: &Path) -> Result<Repo, String> {
    Repo::discover(project).map_err(|e| e.message().to_string())
}

/// 项目目录所属的仓库,以及项目目录相对仓库根的前缀(项目就是仓库根时为空)。
///
/// 面板拿到的 `file_path` 是**相对项目根**的,而 bytegit 的路径一律相对**仓库根**:项目在仓库子目录里时
/// 必须先经 [`ProjectRepo::in_repo`] 换算,否则会查错文件(迁移前用只认仓库根的 `open_exact` 规避了这个问题,
/// 代价是子目录项目的历史面板直接报错;D14 统一成向上查找)。
pub(crate) struct ProjectRepo {
    pub repo: Repo,
    prefix: std::path::PathBuf,
}

impl ProjectRepo {
    /// 项目内路径 → 仓库内路径。
    pub fn in_repo(&self, project_relative: &Path) -> std::path::PathBuf {
        self.prefix.join(project_relative)
    }

    /// 仓库内路径 → 项目内路径;文件在项目目录之外时为 `None`。
    pub fn project_relative<'a>(&self, repo_relative: &'a Path) -> Option<&'a Path> {
        repo_relative.strip_prefix(&self.prefix).ok()
    }
}

pub(crate) fn open_project_repo(project: &Path) -> Result<ProjectRepo, String> {
    let repo = open_repo(project)?;
    // `Repo::root` 是 libgit2 解析后的真实路径(macOS 上 `/var` → `/private/var`),所以两边都先规范化再比较。
    let root = std::fs::canonicalize(repo.root()).map_err(|e| e.to_string())?;
    let project = std::fs::canonicalize(project).map_err(|e| e.to_string())?;
    let prefix = project
        .strip_prefix(&root)
        .map_err(|_| {
            // 这里拿不到当前 locale(调用方多是后台任务),按英文 fallback 出文,
            // 与同目录其它后台错误一致:key 在 host 资源里,界面侧不会再翻一次。
            crate::i18n::host_text_args(
                "file_history.project_outside_repo",
                "{project} is not inside the repository work tree",
                "",
                &[("project", &project.display().to_string())],
            )
        })?
        .to_path_buf();
    Ok(ProjectRepo { repo, prefix })
}

/// `commit` 里 `path` 的历史内容 vs 磁盘上的实时内容。旧侧在该提交里不存在时按空字符串
/// (这是"文件历史"列表天然会包含的删除类记录,不是异常);新侧缺失/不可读视为不可渲染。
pub fn workdir_content(
    repo: &Repo,
    commit: CommitId,
    path: &Path,
) -> Result<DiffBlobContent, String> {
    let ContentPair { old, new } = repo
        .workdir_vs_commit(commit, path, LIMITS)
        .map_err(|e| e.message().to_string())?;
    let old_text = match old {
        None => Some(String::new()),
        Some(content) => content.into_text(),
    };
    let new_text = new.and_then(Content::into_text);
    match (old_text, new_text) {
        (Some(old_text), Some(new_text)) => Ok(DiffBlobContent::Text { old_text, new_text }),
        _ => Ok(not_renderable(REASON_WORKDIR_KEY)),
    }
}

/// 文件历史弹窗网页 diff 用的数据:双侧内容(判定能否渲染) + 结构化 hunk
/// (git-commit-content 的 DiffView 吃 `DiffBody`)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkdirDiff {
    pub content: DiffBlobContent,
    pub body: DiffBody,
}

/// 提交里的 `path`(旧侧)vs 磁盘实时内容(新侧),同时给出可渲染判定和
/// 逐行 hunk(旧/新行号、增删标记)。
pub fn workdir_diff(repo: &Repo, commit: CommitId, path: &Path) -> Result<WorkdirDiff, String> {
    let content = workdir_content(repo, commit, path)?;
    let body = match &content {
        DiffBlobContent::Text { .. } => workdir_diff_body(repo, commit, path)?,
        DiffBlobContent::NotRenderable { .. } => DiffBody::TooLarge,
    };
    Ok(WorkdirDiff { content, body })
}

/// 「未提交」记录:`base`(HEAD,新文件没有)里的内容 vs 磁盘。删除掉的文件新侧按空
/// 文本;符号链接、非文本、超限一律不可渲染。
pub fn uncommitted_diff(
    repo: &Repo,
    base: Option<CommitId>,
    path: &Path,
) -> Result<WorkdirDiff, String> {
    let old = match base {
        Some(base) => repo
            .file_bytes_at(base, path)
            .map_err(|e| e.message().to_string())?,
        None => None,
    };
    let file = repo.root().join(path);
    let new = match std::fs::symlink_metadata(&file) {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_DIFF_BLOB_BYTES as u64 => {
            Some(std::fs::read(&file).map_err(|e| e.to_string())?)
        }
        Ok(_) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let text = |bytes: Vec<u8>| {
        (bytes.len() <= MAX_DIFF_BLOB_BYTES && !bytes.contains(&0))
            .then(|| String::from_utf8(bytes).ok())
            .flatten()
    };
    let (Some(old_text), Some(new_text)) = (text(old.unwrap_or_default()), new.and_then(text))
    else {
        return Ok(WorkdirDiff {
            content: not_renderable(REASON_WORKDIR_KEY),
            body: DiffBody::TooLarge,
        });
    };
    let body = match base {
        Some(base) => workdir_diff_body(repo, base, path)?,
        None => all_added(&new_text),
    };
    Ok(WorkdirDiff {
        content: DiffBlobContent::Text { old_text, new_text },
        body,
    })
}

/// 新文件:git 不给未跟踪文件出 patch,整份按新增列出。
fn all_added(new_text: &str) -> DiffBody {
    let lines: Vec<DiffLine> = new_text
        .lines()
        .enumerate()
        .map(|(i, line)| DiffLine {
            kind: LineKind::Added,
            old_no: None,
            new_no: Some(i as u32 + 1),
            text: line.to_string(),
            truncated: false,
        })
        .collect();
    let hunks = if lines.is_empty() {
        Vec::new()
    } else {
        vec![Hunk {
            header: format!("@@ -0,0 +1,{} @@", lines.len()),
            lines,
        }]
    };
    DiffBody::Hunks(hunks)
}

/// 把改动片段之间、之后没改的行用新版本全文补齐,得到整份文件的单个分段
/// (分段头留空)。非 `Hunks` 原样返回。
pub fn full_body(body: &DiffBody, new_text: &str) -> DiffBody {
    let DiffBody::Hunks(hunks) = body else {
        return body.clone();
    };
    let source: Vec<&str> = new_text.lines().collect();
    let mut lines: Vec<DiffLine> = Vec::new();
    let (mut old_no, mut new_no) = (1u32, 1u32);
    let context = |old_no: u32, new_no: u32| {
        source.get(new_no as usize - 1).map(|text| DiffLine {
            kind: LineKind::Context,
            old_no: Some(old_no),
            new_no: Some(new_no),
            text: (*text).to_string(),
            truncated: false,
        })
    };
    for hunk in hunks {
        // 分段开头的上下文行两侧都有行号;文件开头就改动时间隔为 0。
        let gap = hunk
            .lines
            .iter()
            .find_map(|l| l.old_no)
            .map_or(0, |first| first.saturating_sub(old_no));
        for _ in 0..gap {
            if let Some(line) = context(old_no, new_no) {
                lines.push(line);
            }
            old_no += 1;
            new_no += 1;
        }
        for line in &hunk.lines {
            old_no = line.old_no.map_or(old_no, |n| n + 1);
            new_no = line.new_no.map_or(new_no, |n| n + 1);
            lines.push(line.clone());
        }
    }
    while let Some(line) = context(old_no, new_no) {
        lines.push(line);
        old_no += 1;
        new_no += 1;
    }
    let hunks = if lines.is_empty() {
        Vec::new()
    } else {
        vec![Hunk {
            header: String::new(),
            lines,
        }]
    };
    DiffBody::Hunks(hunks)
}

/// `workdir_patch_limited` 的 unified patch → 结构化 [`DiffBody`]。
/// 输入受限时返回 `TooLarge`;截断的 patch 按已有完整行尽量给出 hunk。
pub fn workdir_diff_body(repo: &Repo, commit: CommitId, path: &Path) -> Result<DiffBody, String> {
    let patch = repo
        .workdir_patch_limited(
            commit,
            path,
            &bytegit::PatchOptions {
                max_output_bytes: MAX_WORKDIR_PATCH_BYTES,
                ..bytegit::PatchOptions::default()
            },
        )
        .map_err(|e| e.message().to_string())?;
    if patch.input_limited {
        return Ok(DiffBody::TooLarge);
    }
    Ok(patch_to_diff_body(&patch.text))
}

/// 解析 unified patch 里的 `@@ -a,b +c,d @@` 分段与逐行内容,忽略 `@@` 之前
/// 的文件头以及截断提示等非 hunk 行。
pub fn patch_to_diff_body(patch: &str) -> DiffBody {
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut current: Option<(String, Vec<DiffLine>, u32, u32)> = None;
    for raw in patch.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.starts_with("@@ ") {
            if let Some((header, lines, _, _)) = current.take() {
                hunks.push(Hunk { header, lines });
            }
            if let Some((old_no, new_no)) = parse_hunk_starts(line) {
                current = Some((line.to_string(), Vec::new(), old_no, new_no));
            }
            continue;
        }
        let Some((_, lines, old_no, new_no)) = current.as_mut() else {
            continue;
        };
        let Some(first) = line.as_bytes().first().copied() else {
            continue;
        };
        let entry = match first {
            b' ' => {
                let entry = DiffLine {
                    kind: LineKind::Context,
                    old_no: Some(*old_no),
                    new_no: Some(*new_no),
                    text: line[1..].to_string(),
                    truncated: false,
                };
                *old_no += 1;
                *new_no += 1;
                entry
            }
            b'+' => {
                let entry = DiffLine {
                    kind: LineKind::Added,
                    old_no: None,
                    new_no: Some(*new_no),
                    text: line[1..].to_string(),
                    truncated: false,
                };
                *new_no += 1;
                entry
            }
            b'-' => {
                let entry = DiffLine {
                    kind: LineKind::Removed,
                    old_no: Some(*old_no),
                    new_no: None,
                    text: line[1..].to_string(),
                    truncated: false,
                };
                *old_no += 1;
                entry
            }
            b'\\' => DiffLine {
                kind: LineKind::NoNewline,
                old_no: None,
                new_no: None,
                text: line.trim_start_matches('\\').trim_start().to_string(),
                truncated: false,
            },
            // 截断提示等非 hunk 行不显示成 diff 内容。
            _ => continue,
        };
        lines.push(entry);
    }
    if let Some((header, lines, _, _)) = current.take() {
        hunks.push(Hunk { header, lines });
    }
    DiffBody::Hunks(hunks)
}

fn parse_hunk_starts(header: &str) -> Option<(u32, u32)> {
    let rest = header.strip_prefix("@@ -")?;
    let mut parts = rest.split(' ');
    let old = parts.next()?.split(',').next()?.parse().ok()?;
    let new = parts
        .next()?
        .strip_prefix('+')?
        .split(',')
        .next()?
        .parse()
        .ok()?;
    Some((old, new))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_to_diff_body_parses_hunks_and_line_numbers() {
        let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n+extra\n three\n@@ -9 +10 @@\n-old last\n+new last\n\\ No newline at end of file\n… diff 过长,已截断显示\n";
        let body = patch_to_diff_body(patch);
        let DiffBody::Hunks(hunks) = body else {
            panic!("应解析成 hunks");
        };
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].header, "@@ -1,3 +1,3 @@");
        let kinds: Vec<LineKind> = hunks[0].lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            vec![
                LineKind::Context,
                LineKind::Removed,
                LineKind::Added,
                LineKind::Added,
                LineKind::Context
            ]
        );
        assert_eq!(
            (
                hunks[0].lines[0].old_no,
                hunks[0].lines[0].new_no,
                hunks[0].lines[0].text.as_str()
            ),
            (Some(1), Some(1), "one")
        );
        assert_eq!(
            (
                hunks[0].lines[1].old_no,
                hunks[0].lines[1].new_no,
                hunks[0].lines[1].text.as_str()
            ),
            (Some(2), None, "two")
        );
        assert_eq!(
            (
                hunks[0].lines[3].old_no,
                hunks[0].lines[3].new_no,
                hunks[0].lines[3].text.as_str()
            ),
            (None, Some(3), "extra")
        );
        assert_eq!(
            (
                hunks[0].lines[4].old_no,
                hunks[0].lines[4].new_no,
                hunks[0].lines[4].text.as_str()
            ),
            (Some(3), Some(4), "three")
        );
        assert_eq!(
            (hunks[1].lines[0].old_no, hunks[1].lines[0].new_no),
            (Some(9), None)
        );
        assert_eq!(hunks[1].lines[2].kind, LineKind::NoNewline);
        assert_eq!(hunks[1].lines[2].text, "No newline at end of file");
    }

    #[test]
    fn patch_to_diff_body_returns_empty_hunks_for_empty_patch() {
        assert_eq!(patch_to_diff_body(""), DiffBody::Hunks(Vec::new()));
    }
}
