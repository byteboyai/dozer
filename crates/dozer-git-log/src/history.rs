//! 读历史的两个实现:`git_log_list` / `git_log_files`。
//!
//! 全部走 `bytegit::Repo`(不直接调 `git2` / `git` 命令行),工作目录可以是
//! 仓库子目录(`Repo::discover` 向上查找),对外路径一律相对仓库根。

use crate::{FilesParams, ListParams};
use bytegit::{ChangeKind, CommitId, CommitSummary, GitError, GitErrorKind, LogOptions, Repo};
use serde::Serialize;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 不传 `max_count` 时的条数。
pub const DEFAULT_MAX_COUNT: u32 = 20;
/// `max_count` 的上限(超出按上限夹住)。
pub const MAX_MAX_COUNT: u32 = 200;
/// 提交正文的上限(字符数,不按字节截断)。
pub const BODY_MAX_CHARS: usize = 2_000;
/// 一次列出改动文件的上限。
pub const MAX_FILES: usize = 500;
/// `summary`(提交说明首行)的上限(字符数)。
pub const SUMMARY_MAX_CHARS: usize = 500;
/// 短 id 的位数。
pub const SHORT_ID_LEN: usize = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryError {
    /// 当前目录不在任何 git 仓库里。
    NotARepo,
    /// 参数不合法(绝对路径、`..`、短 id、不存在的 id…),消息可直接给 agent 看。
    InvalidParams(String),
    /// 其余后端错误。
    Backend(String),
}

impl fmt::Display for HistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotARepo => f.write_str("当前目录不在 git 仓库里"),
            Self::InvalidParams(message) | Self::Backend(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for HistoryError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listing {
    pub commits: Vec<CommitEntry>,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitEntry {
    pub id: String,
    pub short_id: String,
    pub parents: Vec<String>,
    pub author: Option<String>,
    pub time_unix: i64,
    /// 提交说明首行;超长按字符截断。
    pub summary: String,
    pub summary_truncated: bool,
    /// 提交说明去掉首行后 trim 的部分;超长按字符截断。
    pub body: String,
    pub body_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileList {
    pub commit: String,
    /// 这个提交本身(说明、作者、时间、父提交),agent 只拿到 id 时靠它知道改的是什么。
    pub info: CommitEntry,
    pub files: Vec<ChangedFile>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangedFile {
    pub path: String,
    /// `added|modified|deleted|renamed|copied|type_change`。
    pub change: &'static str,
}

/// 从 `cwd` 起按时间倒序列出提交。
pub fn list(cwd: &Path, params: &ListParams) -> Result<Listing, HistoryError> {
    let path = match params.path.as_deref() {
        Some(path) => repo_relative_path(path)?,
        None => None,
    };
    let max = params
        .max_count
        .unwrap_or(DEFAULT_MAX_COUNT)
        .clamp(1, MAX_MAX_COUNT) as usize;
    let repo = open(cwd)?;
    let mut options = LogOptions::new(max + 1);
    if let Some(path) = path {
        options = options.path(path);
    }
    let commits = match repo.log(options) {
        Ok(commits) => commits,
        // 仓库还没有提交:空列表,不是错误。
        Err(error) if error.kind() == GitErrorKind::NoCommits => Vec::new(),
        Err(error) => return Err(backend(error)),
    };
    let has_more = commits.len() > max;
    let commits = commits.into_iter().take(max).map(commit_entry).collect();
    Ok(Listing { commits, has_more })
}

fn commit_entry(commit: CommitSummary) -> CommitEntry {
    let first_line = commit.message.lines().next().unwrap_or("").trim_end();
    let (summary, summary_truncated) = truncate_chars(first_line, SUMMARY_MAX_CHARS);
    let (body, body_truncated) = truncate_body(&commit.message);
    CommitEntry {
        id: commit.id.to_hex(),
        short_id: commit.id.short(SHORT_ID_LEN),
        parents: commit
            .parents
            .iter()
            .map(|parent| parent.to_hex())
            .collect(),
        author: commit.author.name,
        time_unix: unix_seconds(commit.time),
        summary,
        summary_truncated,
        body,
        body_truncated,
    }
}

/// 一个提交改动了哪些文件,以及这个提交的说明。
pub fn files(cwd: &Path, params: &FilesParams) -> Result<FileList, HistoryError> {
    let commit = parse_commit(&params.commit)?;
    let repo = open(cwd)?;
    let changes = match repo.commit_files(commit) {
        Ok(changes) => changes,
        Err(error) if error.kind() == GitErrorKind::RefNotFound => {
            return Err(HistoryError::InvalidParams(format!(
                "找不到提交 {};请用 git_log_list 确认提交 id(需要 40 位完整 id)",
                params.commit
            )));
        }
        Err(error) => return Err(backend(error)),
    };
    let info = commit_entry(repo.commit_summary(commit).map_err(backend)?);
    let truncated = changes.len() > MAX_FILES;
    let files = changes
        .into_iter()
        .take(MAX_FILES)
        .map(|change| ChangedFile {
            path: change.path.to_string_lossy().into_owned(),
            change: change_name(change.kind),
        })
        .collect();
    Ok(FileList {
        commit: params.commit.clone(),
        info,
        files,
        truncated,
    })
}

/// 打开仓库:`cwd` 在子目录里也行(向上查找)。
fn open(cwd: &Path) -> Result<Repo, HistoryError> {
    Repo::discover(cwd).map_err(|error| match error.kind() {
        GitErrorKind::NotARepo => HistoryError::NotARepo,
        _ => HistoryError::Backend(error.message().to_owned()),
    })
}

/// 参数里的路径必须相对仓库根:拒绝绝对路径与 `..`(不静默返回空)。
///
/// 返回值已去掉 `./` 与多余的分隔符(bytegit 按字面匹配,带着它们一条也匹配
/// 不到);指向仓库根本身(`.`)时返回 `None`,即不过滤。
fn repo_relative_path(raw: &str) -> Result<Option<PathBuf>, HistoryError> {
    let path = Path::new(raw);
    if raw.trim().is_empty() {
        return Err(HistoryError::InvalidParams(
            "path 不能为空;省略它表示所有提交".into(),
        ));
    }
    if path.components().any(|component| {
        matches!(
            component,
            Component::RootDir | Component::ParentDir | Component::Prefix(_)
        )
    }) {
        return Err(HistoryError::InvalidParams(format!(
            "path 必须是相对仓库根的路径,不能是绝对路径或包含 `..`: {raw}"
        )));
    }
    let normalized: PathBuf = path
        .components()
        .filter(|component| matches!(component, Component::Normal(_)))
        .collect();
    Ok((!normalized.as_os_str().is_empty()).then_some(normalized))
}

/// `commit` 必须是 40 位完整 id;短 id 直接说清楚该传什么。
fn parse_commit(raw: &str) -> Result<CommitId, HistoryError> {
    if raw.trim().len() != 40 {
        return Err(HistoryError::InvalidParams(format!(
            "commit 必须是 40 位完整提交 id,收到 {raw:?};可以从 git_log_list 或 git_log_selection 得到"
        )));
    }
    raw.trim().parse::<CommitId>().map_err(|_| {
        HistoryError::InvalidParams(format!(
            "commit 不是合法的提交 id: {raw};可以从 git_log_list 或 git_log_selection 得到"
        ))
    })
}

fn backend(error: GitError) -> HistoryError {
    HistoryError::Backend(error.message().to_owned())
}

fn change_name(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "added",
        ChangeKind::Modified => "modified",
        ChangeKind::Deleted => "deleted",
        ChangeKind::Renamed => "renamed",
        ChangeKind::Copied => "copied",
        ChangeKind::TypeChange => "type_change",
    }
}

/// 提交说明 → (首行以外的正文, 是否截断)。按字符截断,不会把一个汉字劈开。
fn truncate_body(message: &str) -> (String, bool) {
    let body = message
        .split_once('\n')
        .map(|(_, rest)| rest)
        .unwrap_or("")
        .trim();
    truncate_chars(body, BODY_MAX_CHARS)
}

/// (前 `max` 个字符, 是否截断)。按字符,不按字节。
pub fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    (text.chars().take(max).collect(), text.chars().count() > max)
}

fn unix_seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => -(before.duration().as_secs() as i64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytegit::testutil::TempRepo;

    fn list_params(max_count: Option<u32>, path: Option<&str>) -> ListParams {
        ListParams {
            max_count,
            path: path.map(str::to_string),
        }
    }

    fn files_params(commit: &CommitId) -> FilesParams {
        FilesParams {
            commit: commit.to_hex(),
        }
    }

    fn invalid_params(result: Result<impl std::fmt::Debug, HistoryError>) -> String {
        match result {
            Err(HistoryError::InvalidParams(message)) => message,
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    /// agent 拿到一个提交 id 就要能看到它是什么,不只是改了哪些文件。
    #[test]
    fn files_carries_the_commit_it_describes() {
        let repo = TempRepo::new();
        repo.commit_file("a.txt", "1", "first");
        let second = repo.commit_file("a.txt", "2", "second\n\nwhy it changed");
        repo.commit_file("a.txt", "3", "third");

        let info = files(repo.path(), &files_params(&second)).unwrap().info;
        assert_eq!(
            (info.summary.as_str(), info.body.as_str()),
            ("second", "why it changed")
        );
        assert_eq!(info.id, second.to_hex());
        assert_eq!(info.author.as_deref(), Some("Test"));
    }

    #[test]
    fn dot_prefixed_paths_filter_like_plain_ones() {
        let repo = TempRepo::new();
        repo.commit_file("sub/a.txt", "1", "in sub");
        repo.commit_file("b.txt", "1", "elsewhere");
        for path in ["sub/a.txt", "./sub/a.txt", "sub//a.txt", "sub/", "./sub"] {
            let listing = list(repo.path(), &list_params(None, Some(path))).unwrap();
            assert_eq!(listing.commits.len(), 1, "{path}");
        }
        // The repository root is no filter at all, never "nothing".
        for path in [".", "./"] {
            let listing = list(repo.path(), &list_params(None, Some(path))).unwrap();
            assert_eq!(listing.commits.len(), 2, "{path}");
        }
    }

    #[test]
    fn summary_is_the_first_line_only_and_capped() {
        let repo = TempRepo::new();
        repo.commit_file("a.txt", "1", "first line\nsecond line\n\nrest");
        repo.commit_file("a.txt", "2", &"长".repeat(3_000));
        let listing = list(repo.path(), &list_params(None, None)).unwrap();
        let long = &listing.commits[0];
        assert_eq!(long.summary.chars().count(), SUMMARY_MAX_CHARS);
        assert!(long.summary_truncated);
        let two = &listing.commits[1];
        assert_eq!(two.summary, "first line");
        assert!(!two.summary_truncated);
        assert_eq!(two.body, "second line\n\nrest");
    }

    #[test]
    fn lists_newest_first_with_bodies_and_no_email() {
        let repo = TempRepo::new();
        let first = repo.commit_file("a.txt", "1", "first");
        let second = repo.commit_file("a.txt", "2", "second\n\nbody line");

        let listing = list(repo.path(), &list_params(None, None)).unwrap();
        assert_eq!(listing.commits.len(), 2);
        assert!(!listing.has_more);
        let [newest, oldest] = &listing.commits[..] else {
            unreachable!()
        };
        assert_eq!(newest.id, second.to_hex());
        assert_eq!(newest.summary, "second");
        assert_eq!(newest.body, "body line");
        assert!(!newest.body_truncated);
        assert_eq!(newest.short_id, newest.id[..SHORT_ID_LEN]);
        assert_eq!(newest.parents, vec![first.to_hex()]);
        assert_eq!(newest.author.as_deref(), Some("Test"));
        assert_eq!(oldest.id, first.to_hex());
        assert_eq!(oldest.body, "");

        let encoded = serde_json::to_string(&listing).unwrap();
        assert!(
            !encoded.contains('@'),
            "the author email must never appear: {encoded}"
        );
    }

    #[test]
    fn max_count_is_clamped_and_has_more_is_set() {
        let repo = TempRepo::new();
        for n in 0..3 {
            repo.commit_file("a.txt", &n.to_string(), &format!("c{n}"));
        }

        let two = list(repo.path(), &list_params(Some(2), None)).unwrap();
        assert_eq!(two.commits.len(), 2);
        assert!(two.has_more);

        let zero = list(repo.path(), &list_params(Some(0), None)).unwrap();
        assert_eq!(zero.commits.len(), 1, "max_count=0 夹到 1");
        assert!(zero.has_more);

        let all = list(repo.path(), &list_params(None, None)).unwrap();
        assert_eq!(all.commits.len(), 3);
        assert!(!all.has_more);

        let capped = list(repo.path(), &list_params(Some(9_999), None)).unwrap();
        assert_eq!(capped.commits.len(), 3, "上限只是夹住,不会造出提交");
    }

    #[test]
    fn a_path_filter_keeps_only_commits_touching_it() {
        let repo = TempRepo::new();
        let a1 = repo.commit_file("a.txt", "1", "a one");
        repo.commit_file("b.txt", "1", "b one");
        let a2 = repo.commit_file("a.txt", "2", "a two");

        let listing = list(repo.path(), &list_params(None, Some("a.txt"))).unwrap();
        let ids: Vec<&str> = listing.commits.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec![a2.to_hex(), a1.to_hex()]);
    }

    #[test]
    fn works_from_a_subdirectory_with_repo_relative_paths() {
        let repo = TempRepo::new();
        let commit = repo.commit_file("sub/a.txt", "1", "one");
        let cwd = repo.path().join("sub");

        let listed = list(&cwd, &list_params(None, None)).unwrap();
        assert_eq!(listed.commits[0].id, commit.to_hex());

        let files = files(&cwd, &files_params(&commit)).unwrap();
        assert_eq!(files.commit, commit.to_hex());
        assert!(!files.truncated);
        assert_eq!(files.files.len(), 1);
        assert_eq!(files.files[0].path, "sub/a.txt");
        assert_eq!(files.files[0].change, "added");
    }

    #[test]
    fn absolute_and_parent_paths_are_invalid_params() {
        let repo = TempRepo::new();
        repo.commit_file("a.txt", "1", "one");
        for path in ["/etc/hosts", "../x", "a/../../b"] {
            let message = invalid_params(list(repo.path(), &list_params(None, Some(path))));
            assert!(message.contains("相对仓库根"), "{message}");
        }
    }

    #[test]
    fn outside_a_repository_is_not_a_repo() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            list(dir.path(), &list_params(None, None)).unwrap_err(),
            HistoryError::NotARepo
        );
    }

    #[test]
    fn a_repository_without_commits_lists_nothing() {
        let repo = TempRepo::new();
        let listing = list(repo.path(), &list_params(None, None)).unwrap();
        assert!(listing.commits.is_empty());
        assert!(!listing.has_more);
    }

    #[test]
    fn a_long_chinese_body_is_cut_on_a_char_boundary() {
        let repo = TempRepo::new();
        let body = "汉".repeat(3_000);
        repo.commit_file("a.txt", "1", &format!("标题\n\n{body}"));

        let listing = list(repo.path(), &list_params(None, None)).unwrap();
        let entry = &listing.commits[0];
        assert_eq!(entry.summary, "标题");
        assert_eq!(entry.body.chars().count(), BODY_MAX_CHARS);
        assert!(entry.body_truncated);
        assert!(entry.body.chars().all(|c| c == '汉'));
    }

    #[test]
    fn more_than_500_changed_files_are_truncated() {
        let repo = TempRepo::new();
        for n in 0..(MAX_FILES + 1) {
            let path = format!("f{n:04}.txt");
            repo.write_untracked(&path, "x").stage(&path);
        }
        let commit = repo.commit_staged("many files");

        let files = files(repo.path(), &files_params(&commit)).unwrap();
        assert_eq!(files.files.len(), MAX_FILES);
        assert!(files.truncated);
    }

    #[test]
    fn a_short_or_unknown_commit_id_says_what_to_pass() {
        let repo = TempRepo::new();
        repo.commit_file("a.txt", "1", "one");

        let short = invalid_params(files(
            repo.path(),
            &FilesParams {
                commit: "abc1234".into(),
            },
        ));
        assert!(short.contains("40 位"), "{short}");
        assert!(short.contains("git_log_list"), "{short}");

        let unknown = invalid_params(files(
            repo.path(),
            &FilesParams {
                commit: "0".repeat(40),
            },
        ));
        assert!(unknown.contains("找不到提交"), "{unknown}");
        assert!(unknown.contains("git_log_list"), "{unknown}");
    }
}
