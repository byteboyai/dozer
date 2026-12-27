//! Git 提交详情的数据读取、页面推送载荷与页面事件校验。
//!
//! 右侧提交详情网页(`dozer://git-commit-content/`)只渲染本模块产出的
//! `GitCommitViewPayload`:提交概要、所在分支/标签、第一父对比的逐文件
//! hunk(含行号/增删统计/改名识别)与按需展开的全文只读视图。
//!
//! 页面发回的事件只接受**当前选中的提交号**与**当前提交文件清单里的路径**;
//! 父提交跳转只允许跳到当前提交真实存在的父提交。校验不通过的一律丢弃。

use crate::app::GitDiffMode;
use bytegit::{
    ChangeKind, CommitId, Content, ContentLimits, DiffBody, DiffLimits, DiffLine, Hunk, LineKind,
};
use dozer_model::LocalizedText;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const GIT_COMMIT_PROTOCOL_VERSION: u32 = 1;

/// 首次最多下发的文件卡片数,以及每次"继续加载"追加的条数。
pub const INITIAL_FILE_CARDS: usize = 300;
pub const FILE_PAGE_SIZE: usize = 300;

/// 查询提交所在分支/标签时最多检查多少个引用。
pub const MAX_REFS: usize = 200;

/// 点"展开"后单文件差异的上限:5 万行 / 8 MiB。
pub const EXPANDED_FILE_MAX_BYTES: u64 = 8 * 1024 * 1024;
pub const EXPANDED_FILE_MAX_LINES: usize = 50_000;
pub const EXPANDED_TOTAL_BYTES: usize = 8 * 1024 * 1024;

/// "查看文件 @短号"全文只读视图的上限:8 MiB / 5 万行。
pub const FILE_VIEW_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const FILE_VIEW_MAX_LINES: usize = 50_000;

/// 一个改动文件的差异(初始 `DiffLimits::default()` 的结果,超限记 `Deferred`/`TooLarge`)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFileEntry {
    /// 新路径;删除时为旧路径。
    pub path: String,
    /// 改名前的路径(只有改名/复制才有)。
    pub old_path: Option<String>,
    pub status: ChangeKind,
    pub additions: usize,
    pub deletions: usize,
    pub body: DiffBody,
}

/// 点"展开"后单文件差异的结果(含该文件准确的增删统计)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedDiff {
    pub body: DiffBody,
    pub additions: usize,
    pub deletions: usize,
}

/// 提交详情(初始加载的不可变部分);展开与全文视图的增量状态在 [`super::State`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetail {
    pub commit: CommitId,
    pub title: String,
    pub body: String,
    pub author_name: Option<String>,
    pub author_email: Option<String>,
    pub time_unix: i64,
    pub parents: Vec<CommitId>,
    pub refs: bytegit::ContainingRefs,
    pub additions: usize,
    pub deletions: usize,
    pub files: Vec<DiffFileEntry>,
}

/// 读一个提交的完整详情(第一父对比、改名识别、所在分支/标签)。
pub fn commit_detail(repo_path: &Path, oid: CommitId) -> Result<CommitDetail, String> {
    let repo = crate::extensions::diff_content::open_repo(repo_path)?;
    let summary = repo
        .commit_summary(oid)
        .map_err(|e| e.message().to_string())?;
    let refs = repo
        .refs_containing(oid, MAX_REFS)
        .map_err(|e| e.message().to_string())?;
    let diff = repo
        .commit_diff(oid, &DiffLimits::default())
        .map_err(|e| e.message().to_string())?;
    let (title, body) = split_message(&summary.summary, &summary.message);
    let files = diff
        .files
        .into_iter()
        .map(|file| DiffFileEntry {
            path: file.path.to_string_lossy().into_owned(),
            old_path: file
                .old_path
                .map(|path| path.to_string_lossy().into_owned()),
            status: file.kind,
            additions: file.additions,
            deletions: file.deletions,
            body: file.body,
        })
        .collect();
    Ok(CommitDetail {
        commit: oid,
        title,
        body,
        author_name: summary.author.name,
        author_email: summary.author.email,
        time_unix: unix_seconds(summary.time),
        parents: summary.parents,
        refs,
        additions: diff.additions,
        deletions: diff.deletions,
        files,
    })
}

/// 单文件展开:只取 `path` 的行内容,上限放宽到 5 万行 / 8 MiB。
pub fn load_expanded_file(
    repo_path: &Path,
    oid: CommitId,
    path: &str,
) -> Result<ExpandedDiff, String> {
    let repo = crate::extensions::diff_content::open_repo(repo_path)?;
    let mut limits = DiffLimits::default();
    limits.max_file_bytes = EXPANDED_FILE_MAX_BYTES;
    limits.max_lines_per_file = EXPANDED_FILE_MAX_LINES;
    limits.max_total_bytes = EXPANDED_TOTAL_BYTES;
    limits.only = Some(PathBuf::from(path));
    let diff = repo
        .commit_diff(oid, &limits)
        .map_err(|e| e.message().to_string())?;
    diff.files
        .into_iter()
        .find(|file| file.path == Path::new(path))
        .map(|file| ExpandedDiff {
            body: file.body,
            additions: file.additions,
            deletions: file.deletions,
        })
        .ok_or_else(|| format!("file not part of this commit: {path}"))
}

/// "查看文件 @短号":读该提交时的文件内容,只读展示。
pub fn load_full_file(repo_path: &Path, oid: CommitId, path: &str) -> Result<FileViewDto, String> {
    let repo = crate::extensions::diff_content::open_repo(repo_path)?;
    let content = repo
        .file_at(
            oid,
            Path::new(path),
            ContentLimits::new(FILE_VIEW_MAX_BYTES),
        )
        .map_err(|e| e.message().to_string())?;
    Ok(match content {
        None => FileViewDto::Missing {
            path: path.to_string(),
        },
        Some(Content::Text(text)) => text_view(path.to_string(), text),
        Some(Content::TooLarge { bytes }) => FileViewDto::TooLarge {
            path: path.to_string(),
            bytes,
        },
        Some(Content::Binary) => FileViewDto::Binary {
            path: path.to_string(),
        },
        Some(Content::NotUtf8) => FileViewDto::NotUtf8 {
            path: path.to_string(),
        },
        Some(Content::NotAFile) => FileViewDto::NotAFile {
            path: path.to_string(),
        },
    })
}

fn text_view(path: String, text: String) -> FileViewDto {
    let lines: Vec<&str> = text.lines().collect();
    let total_lines = lines.len();
    if total_lines > FILE_VIEW_MAX_LINES {
        FileViewDto::Text {
            path,
            text: lines[..FILE_VIEW_MAX_LINES].join("\n"),
            truncated: true,
            shown_lines: FILE_VIEW_MAX_LINES,
            total_lines,
        }
    } else {
        FileViewDto::Text {
            path,
            text,
            truncated: false,
            shown_lines: total_lines,
            total_lines,
        }
    }
}

fn split_message(summary: &str, message: &str) -> (String, String) {
    let title = if summary.trim().is_empty() {
        message.lines().next().unwrap_or("").trim_end().to_string()
    } else {
        summary.to_string()
    };
    let body = message
        .split_once('\n')
        .map(|(_, rest)| rest.trim().to_string())
        .unwrap_or_default();
    (title, body)
}

fn unix_seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => -(before.duration().as_secs() as i64),
    }
}

// ---------------------------------------------------------------------------
// Rust → webview 载荷
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GitCommitViewPayload {
    pub mode: GitDiffMode,
    pub selected_file: Option<String>,
    pub view: CommitViewDto,
    pub full_file: Option<FileViewDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommitViewDto {
    Empty,
    Loading {
        commit: String,
        short_id: String,
    },
    Error {
        message: String,
    },
    Ready {
        detail: Box<CommitDetailDto>,
    },
    /// 文件历史弹窗复用的单文件 diff 视图(当前工作区文件 vs 选中版本)。
    FileDiff {
        path: String,
        short_id: String,
        body: DiffBodyDto,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommitDetailDto {
    pub id: String,
    pub short_id: String,
    pub title: String,
    pub body: String,
    pub author_name: Option<String>,
    pub author_email: Option<String>,
    pub time_unix: i64,
    pub parents: Vec<CommitParentDto>,
    pub refs: RefsDto,
    pub additions: usize,
    pub deletions: usize,
    pub total_files: usize,
    pub files: Vec<FileCardDto>,
    pub tasks: Vec<CommitTaskDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommitTaskDto {
    pub id: i64,
    pub title: String,
    /// pending | in_progress | review | blocked | done | suggested
    pub state: &'static str,
    pub possible: bool,
    pub verdict: Option<bool>,
    pub by_review_only: bool,
    /// 只显示、不可点(宿主没有任务面板)。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub static_row: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommitParentDto {
    pub id: String,
    pub short_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RefsDto {
    pub branches: Vec<String>,
    pub tags: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileCardDto {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileChangeDto,
    pub additions: usize,
    pub deletions: usize,
    pub body: DiffBodyDto,
    pub expandable: bool,
    pub expand_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeDto {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChange,
}

impl From<ChangeKind> for FileChangeDto {
    fn from(kind: ChangeKind) -> Self {
        match kind {
            ChangeKind::Added => Self::Added,
            ChangeKind::Modified => Self::Modified,
            ChangeKind::Deleted => Self::Deleted,
            ChangeKind::Renamed => Self::Renamed,
            ChangeKind::Copied => Self::Copied,
            ChangeKind::TypeChange => Self::TypeChange,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiffBodyDto {
    Hunks { hunks: Vec<HunkDto> },
    Binary,
    TooLarge,
    Deferred,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HunkDto {
    pub header: String,
    pub lines: Vec<DiffLineDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiffLineDto {
    pub kind: LineKindDto,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKindDto {
    Context,
    Added,
    Removed,
    NoNewline,
}

impl From<LineKind> for LineKindDto {
    fn from(kind: LineKind) -> Self {
        match kind {
            LineKind::Context => Self::Context,
            LineKind::Added => Self::Added,
            LineKind::Removed => Self::Removed,
            LineKind::NoNewline => Self::NoNewline,
        }
    }
}

impl From<DiffBody> for DiffBodyDto {
    fn from(body: DiffBody) -> Self {
        match body {
            DiffBody::Hunks(hunks) => Self::Hunks {
                hunks: hunks.into_iter().map(HunkDto::from).collect(),
            },
            DiffBody::Binary => Self::Binary,
            DiffBody::TooLarge => Self::TooLarge,
            DiffBody::Deferred => Self::Deferred,
        }
    }
}

impl From<Hunk> for HunkDto {
    fn from(hunk: Hunk) -> Self {
        Self {
            header: hunk.header,
            lines: hunk.lines.into_iter().map(DiffLineDto::from).collect(),
        }
    }
}

impl From<DiffLine> for DiffLineDto {
    fn from(line: DiffLine) -> Self {
        Self {
            kind: line.kind.into(),
            old_no: line.old_no,
            new_no: line.new_no,
            text: line.text,
            truncated: line.truncated,
        }
    }
}

/// 全文只读视图状态。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileViewDto {
    Loading {
        path: String,
    },
    Text {
        path: String,
        text: String,
        truncated: bool,
        shown_lines: usize,
        total_lines: usize,
    },
    Binary {
        path: String,
    },
    TooLarge {
        path: String,
        bytes: usize,
    },
    NotUtf8 {
        path: String,
    },
    NotAFile {
        path: String,
    },
    Missing {
        path: String,
    },
    Error {
        path: String,
        message: String,
    },
}

/// 面板里挂着的"查看文件"异步槽位。
#[derive(Debug, Clone, PartialEq)]
pub struct FileViewSlot {
    pub path: String,
    /// `None` = 加载中;`Some(Ok)` = 已读到;`Some(Err)` = 读取失败。
    pub result: Option<Result<FileViewDto, LocalizedText>>,
}

/// 当前界面状态的完整推送载荷。
pub fn view_payload(state: &super::State, mode: GitDiffMode, locale: &str) -> GitCommitViewPayload {
    let view = match state.selected {
        None => CommitViewDto::Empty,
        Some(oid) => match state.detail.as_ref() {
            None => CommitViewDto::Loading {
                commit: oid.to_hex(),
                short_id: oid.short(7),
            },
            Some(Err(err)) => CommitViewDto::Error {
                message: crate::i18n::render_localized(err, locale),
            },
            Some(Ok(detail)) => CommitViewDto::Ready {
                detail: Box::new(detail_dto(detail, state, locale)),
            },
        },
    };
    let full_file = state.file_view.as_ref().map(|slot| match &slot.result {
        None => FileViewDto::Loading {
            path: slot.path.clone(),
        },
        Some(Ok(view)) => view.clone(),
        Some(Err(err)) => FileViewDto::Error {
            path: slot.path.clone(),
            message: crate::i18n::render_localized(err, locale),
        },
    });
    let selected_file = state.selected_file.clone().filter(|path| {
        state
            .detail
            .as_ref()
            .and_then(|detail| detail.as_ref().ok())
            .is_some_and(|detail| detail.files.iter().any(|file| &file.path == path))
    });
    GitCommitViewPayload {
        mode,
        selected_file,
        view,
        full_file,
    }
}

fn detail_dto(detail: &CommitDetail, state: &super::State, locale: &str) -> CommitDetailDto {
    let limit = state.visible_file_limit().min(detail.files.len());
    let files = detail.files[..limit]
        .iter()
        .map(|file| {
            let expanded = state.expanded_files.get(&file.path);
            let body = expanded
                .map(|e| e.body.clone())
                .unwrap_or_else(|| file.body.clone());
            let expandable = matches!(body, DiffBody::Deferred | DiffBody::TooLarge)
                && !state.expanded_files.contains_key(&file.path);
            let expand_error = state
                .expand_errors
                .get(&file.path)
                .map(|err| crate::i18n::render_localized(err, locale));
            FileCardDto {
                path: file.path.clone(),
                old_path: file.old_path.clone(),
                status: file.status.into(),
                additions: expanded.map(|e| e.additions).unwrap_or(file.additions),
                deletions: expanded.map(|e| e.deletions).unwrap_or(file.deletions),
                body: DiffBody::into(body),
                expandable,
                expand_error,
            }
        })
        .collect();
    let tasks = state
        .tasks_for(detail.commit)
        .iter()
        .map(|task| CommitTaskDto {
            id: task.todo_id,
            title: task.title.clone(),
            state: match task.state {
                super::TaskState::Suggested => "suggested",
                super::TaskState::Pending => "pending",
                super::TaskState::InProgress => "in_progress",
                super::TaskState::Review => "review",
                super::TaskState::Blocked => "blocked",
                super::TaskState::Done => "done",
            },
            possible: task.possible,
            verdict: task.verdict,
            by_review_only: task.by_review_only,
            static_row: !crate::panel_registry::link_targets().todo,
        })
        .collect();
    CommitDetailDto {
        tasks,
        id: detail.commit.to_hex(),
        short_id: detail.commit.short(7),
        title: detail.title.clone(),
        body: detail.body.clone(),
        author_name: detail.author_name.clone(),
        author_email: detail.author_email.clone(),
        time_unix: detail.time_unix,
        parents: detail
            .parents
            .iter()
            .map(|parent| CommitParentDto {
                id: parent.to_hex(),
                short_id: parent.short(7),
            })
            .collect(),
        refs: RefsDto {
            branches: detail.refs.branches.clone(),
            tags: detail.refs.tags.clone(),
            truncated: detail.refs.truncated,
        },
        additions: detail.additions,
        deletions: detail.deletions,
        total_files: detail.files.len(),
        files,
    }
}

/// 推送信封。
#[derive(Debug, Clone, Serialize)]
pub struct GitCommitPushEnvelope {
    pub protocol_version: u32,
    pub revision: u64,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub locale: Option<dozer_model::LocaleStamp>,
    pub payload: GitCommitViewPayload,
}

pub fn encode_git_commit_push(
    revision: u64,
    locale: Option<dozer_model::LocaleStamp>,
    payload: GitCommitViewPayload,
) -> String {
    serde_json::to_string(&GitCommitPushEnvelope {
        protocol_version: GIT_COMMIT_PROTOCOL_VERSION,
        revision,
        locale,
        payload,
    })
    .unwrap_or_else(|_| "null".to_string())
}

// ---------------------------------------------------------------------------
// webview → Rust 事件
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitCommitWebviewEvent {
    Ready,
    SelectFile { commit: String, path: String },
    ExpandFile { commit: String, path: String },
    LoadMore { commit: String },
    OpenFile { commit: String, path: String },
    OpenCommit { commit: String, target: String },
    OpenTask { commit: String, todo_id: i64 },
    SetMode { mode: GitDiffMode },
}

pub fn parse_git_commit_event(body: &str) -> Result<GitCommitWebviewEvent, String> {
    serde_json::from_str(body).map_err(|e| e.to_string())
}

/// 路由页面事件后需要宿主内核做的事(其余事件在 `route_content_event` 里
/// 直接改状态或派发异步任务)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentAction {
    OpenCommit(CommitId),
    OpenTask(i64),
    SetMode(GitDiffMode),
}

/// 校验并处理一条页面事件。对不上的提交号/路径/父提交一律丢弃并记日志。
pub fn route_content_event(
    state: &mut super::State,
    event: GitCommitWebviewEvent,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(super::Message) + Send + 'static,
) -> Option<ContentAction> {
    match event {
        GitCommitWebviewEvent::Ready => None,
        GitCommitWebviewEvent::OpenTask { commit, todo_id } => {
            let (oid, _) = targeted_detail(state, &commit)?;
            if !state.tasks_for(oid).iter().any(|t| t.todo_id == todo_id) {
                log_reject(&commit, "open_task", "");
                return None;
            }
            Some(ContentAction::OpenTask(todo_id))
        }
        GitCommitWebviewEvent::SelectFile { commit, path } => {
            let (_, detail) = targeted_detail(state, &commit)?;
            if !detail.files.iter().any(|f| f.path == path) {
                log_reject(&commit, "select_file", &path);
                return None;
            }
            state.selected_file = Some(path);
            None
        }
        GitCommitWebviewEvent::ExpandFile { commit, path } => {
            let (oid, detail) = targeted_detail(state, &commit)?;
            if !detail.files.iter().any(|f| f.path == path) {
                log_reject(&commit, "expand_file", &path);
                return None;
            }
            let cache = state.cache.as_ref()?;
            let repo_path = cache.repo_path().to_path_buf();
            let repo_for_emit = repo_path.clone();
            let path_for_task = path.clone();
            state.expand_errors.remove(&path);
            handle.spawn(async move {
                let result = match tokio::task::spawn_blocking(move || {
                    load_expanded_file(&repo_path, oid, &path_for_task)
                })
                .await
                {
                    Ok(Ok(body)) => Ok(body),
                    Ok(Err(raw)) => Err(crate::i18n::panel_keyed_args(
                        super::GIT_LOG_OWNER,
                        "error.diff_load_failed",
                        "Failed to load diff content: {err}",
                        &[("err", &raw)],
                    )),
                    Err(e) => Err(crate::i18n::panel_keyed_args(
                        super::GIT_LOG_OWNER,
                        "error.diff_task_failed",
                        "Diff content load task failed: {e}",
                        &[("e", &e.to_string())],
                    )),
                };
                emit(super::Message::FileExpanded(
                    repo_for_emit,
                    oid,
                    path,
                    result,
                ));
            });
            None
        }
        GitCommitWebviewEvent::LoadMore { commit } => {
            let (_, detail) = targeted_detail(state, &commit)?;
            let current = state.visible_file_limit();
            let next = (current.saturating_add(FILE_PAGE_SIZE)).min(detail.files.len());
            state.file_limit = next.max(current);
            None
        }
        GitCommitWebviewEvent::OpenFile { commit, path } => {
            let (oid, detail) = targeted_detail(state, &commit)?;
            if !detail.files.iter().any(|f| f.path == path) {
                log_reject(&commit, "open_file", &path);
                return None;
            }
            let cache = state.cache.as_ref()?;
            let repo_path = cache.repo_path().to_path_buf();
            let repo_for_emit = repo_path.clone();
            let path_for_task = path.clone();
            state.file_view = Some(FileViewSlot {
                path: path.clone(),
                result: None,
            });
            handle.spawn(async move {
                let result = match tokio::task::spawn_blocking(move || {
                    load_full_file(&repo_path, oid, &path_for_task)
                })
                .await
                {
                    Ok(Ok(view)) => Ok(view),
                    Ok(Err(raw)) => Err(crate::i18n::panel_keyed_args(
                        super::GIT_LOG_OWNER,
                        "error.file_load_failed",
                        "Failed to load file: {err}",
                        &[("err", &raw)],
                    )),
                    Err(e) => Err(crate::i18n::panel_keyed_args(
                        super::GIT_LOG_OWNER,
                        "error.file_task_failed",
                        "File load task failed: {e}",
                        &[("e", &e.to_string())],
                    )),
                };
                emit(super::Message::FileLoaded(repo_for_emit, oid, path, result));
            });
            None
        }
        GitCommitWebviewEvent::OpenCommit { commit, target } => {
            let (_, detail) = targeted_detail(state, &commit)?;
            let Ok(target_oid) = target.parse::<CommitId>() else {
                log_reject(&commit, "open_commit", &target);
                return None;
            };
            if !detail.parents.contains(&target_oid) {
                log_reject(&commit, "open_commit", &target);
                return None;
            }
            Some(ContentAction::OpenCommit(target_oid))
        }
        GitCommitWebviewEvent::SetMode { mode } => Some(ContentAction::SetMode(mode)),
    }
}

fn targeted_detail<'a>(
    state: &'a super::State,
    raw_commit: &str,
) -> Option<(CommitId, &'a CommitDetail)> {
    let oid = raw_commit.parse::<CommitId>().ok()?;
    if state.selected != Some(oid) {
        log_reject(raw_commit, "stale_commit", "");
        return None;
    }
    let detail = state.detail.as_ref()?.as_ref().ok()?;
    Some((oid, detail))
}

pub fn update_expanded_file(
    state: &mut super::State,
    repo_path: PathBuf,
    oid: CommitId,
    path: String,
    result: Result<ExpandedDiff, LocalizedText>,
) {
    let matches = state.cache.as_ref().map(|c| c.repo_path()) == Some(repo_path.as_path())
        && state.selected == Some(oid)
        && state
            .detail
            .as_ref()
            .and_then(|d| d.as_ref().ok())
            .is_some_and(|detail| detail.files.iter().any(|file| file.path == path));
    if !matches {
        return;
    }
    match result {
        Ok(body) => {
            state.expand_errors.remove(&path);
            state.expanded_files.insert(path, body);
        }
        Err(err) => {
            state.expand_errors.insert(path, err);
        }
    }
}

pub fn update_loaded_file(
    state: &mut super::State,
    repo_path: PathBuf,
    oid: CommitId,
    path: String,
    result: Result<FileViewDto, LocalizedText>,
) {
    let matches = state.cache.as_ref().map(|c| c.repo_path()) == Some(repo_path.as_path())
        && state.selected == Some(oid)
        && state
            .file_view
            .as_ref()
            .is_some_and(|slot| slot.path == path);
    if !matches {
        return;
    }
    if let Some(slot) = state.file_view.as_mut() {
        slot.result = Some(result);
    }
}

fn log_reject(commit: &str, event: &str, detail: &str) {
    dozer_core::log_warn!(
        super::LOG,
        event,
        commit,
        detail,
        "丢弃无法归属当前提交详情的页面事件"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::git_log::State;
    use bytegit::testutil::TempRepo;
    use dozer_model::LocalizedText;

    fn commit_id(n: u8) -> CommitId {
        format!("{n:02x}").repeat(20).parse().unwrap()
    }

    fn dummy_detail(commit: CommitId, files: usize) -> CommitDetail {
        CommitDetail {
            commit,
            title: "title".into(),
            body: String::new(),
            author_name: Some("A".into()),
            author_email: Some("a@example.com".into()),
            time_unix: 1,
            parents: Vec::new(),
            refs: bytegit::ContainingRefs::default(),
            additions: 1,
            deletions: 0,
            files: (0..files)
                .map(|i| DiffFileEntry {
                    path: format!("f{i}.txt"),
                    old_path: None,
                    status: ChangeKind::Modified,
                    additions: 1,
                    deletions: 0,
                    body: DiffBody::Deferred,
                })
                .collect(),
        }
    }

    fn repo_state(repo: &Path, oid: CommitId, detail: CommitDetail) -> State {
        // 通过 snapshot build 得到一个合法缓存,再覆盖 selected/detail。
        let cache = super::super::build(repo, 10).expect("build snapshot");
        State {
            cache: Some(cache),
            selected: Some(oid),
            detail: Some(Ok(detail)),
            ..State::default()
        }
    }

    fn state_with_task(repo: &Path, oid: CommitId) -> State {
        let mut state = repo_state(repo, oid, dummy_detail(oid, 0));
        state.task_badges.insert(
            oid,
            vec![super::super::CommitTask {
                todo_id: 7,
                title: "任务7".into(),
                state: super::super::TaskState::Review,
                possible: true,
                verdict: Some(false),
                by_review_only: false,
            }],
        );
        state
    }

    #[test]
    fn payload_carries_the_commit_tasks() {
        let repo = TempRepo::new();
        let oid = repo.commit_file("a.txt", "x\n", "one");
        let state = state_with_task(repo.path(), oid);
        let CommitViewDto::Ready { detail } = view_payload(&state, GitDiffMode::Split, "en").view
        else {
            panic!("ready")
        };
        assert_eq!(
            detail.tasks,
            [CommitTaskDto {
                id: 7,
                title: "任务7".into(),
                state: "review",
                possible: true,
                verdict: Some(false),
                by_review_only: false,
                static_row: false,
            }]
        );
    }

    #[test]
    fn open_task_only_for_a_listed_task() {
        let repo = TempRepo::new();
        let oid = repo.commit_file("a.txt", "x\n", "one");
        let mut state = state_with_task(repo.path(), oid);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut route = |commit: CommitId, todo_id| {
            route_content_event(
                &mut state,
                GitCommitWebviewEvent::OpenTask {
                    commit: commit.to_hex(),
                    todo_id,
                },
                rt.handle(),
                |_| {},
            )
        };
        assert_eq!(route(oid, 8), None);
        assert_eq!(route(commit_id(9), 7), None);
        assert_eq!(route(oid, 7), Some(ContentAction::OpenTask(7)));
    }

    #[test]
    fn commit_detail_reads_author_message_time_and_refs() {
        let repo = TempRepo::new();
        let oid = repo.commit_file("a.txt", "one\n", "Title line\n\nBody line");
        repo.branch("feature");
        let detail = commit_detail(repo.path(), oid).unwrap();
        assert_eq!(detail.commit, oid);
        assert_eq!(detail.title, "Title line");
        assert_eq!(detail.body, "Body line");
        assert_eq!(detail.author_name.as_deref(), Some("Test"));
        assert_eq!(detail.author_email.as_deref(), Some("test@example.com"));
        assert!(detail.time_unix > 0);
        assert!(detail.refs.branches.contains(&"main".to_string()));
        assert!(detail.refs.branches.contains(&"feature".to_string()));
        assert_eq!(detail.additions, 1);
        assert_eq!(detail.files.len(), 1);
        assert_eq!(detail.files[0].path, "a.txt");
    }

    #[test]
    fn commit_detail_detects_renames() {
        let repo = TempRepo::new();
        repo.commit_file("old.txt", "same\nline 2\n", "add");
        repo.stage_remove("old.txt")
            .write_untracked("new.txt", "same\nline 2\n")
            .stage("new.txt");
        let oid = repo.commit_staged("rename");
        let detail = commit_detail(repo.path(), oid).unwrap();
        assert_eq!(detail.files.len(), 1, "{:?}", detail.files);
        let file = &detail.files[0];
        assert_eq!(file.status, ChangeKind::Renamed);
        assert_eq!(file.path, "new.txt");
        assert_eq!(file.old_path.as_deref(), Some("old.txt"));
        assert_eq!(file.body, DiffBody::Hunks(Vec::new()));
    }

    #[test]
    fn commit_detail_of_merge_commit_uses_first_parent_and_reports_parents() {
        let repo = TempRepo::new();
        repo.commit_file("base.txt", "base\n", "base");
        repo.branch("other");
        repo.checkout("other");
        repo.commit_file("other.txt", "other\n", "other");
        repo.checkout("main");
        repo.commit_file("main.txt", "main\n", "main");
        let merge = repo.merge_commit("other", "merge other");
        let detail = commit_detail(repo.path(), merge).unwrap();
        assert_eq!(detail.parents.len(), 2);
        assert_eq!(detail.files.len(), 1, "{:?}", detail.files);
        assert_eq!(detail.files[0].path, "other.txt");
        assert_eq!(detail.files[0].status, ChangeKind::Added);
    }

    #[test]
    fn commit_detail_defers_large_diffs_and_expands_with_higher_limits() {
        let repo = TempRepo::new();
        let lines: String = (0..2500).map(|i| format!("line {i}\n")).collect();
        let oid = repo.commit_file("many.txt", &lines, "many");
        let detail = commit_detail(repo.path(), oid).unwrap();
        let file = &detail.files[0];
        assert_eq!(file.additions, 2500);
        assert_eq!(file.body, DiffBody::Deferred);
        let expanded = load_expanded_file(repo.path(), oid, "many.txt").unwrap();
        assert_eq!(expanded.additions, 2500);
        match expanded.body {
            DiffBody::Hunks(hunks) => {
                let count: usize = hunks.iter().map(|h| h.lines.len()).sum();
                assert_eq!(count, 2500);
            }
            other => panic!("expected expanded hunks, got {other:?}"),
        }
        assert!(load_expanded_file(repo.path(), oid, "missing.txt").is_err());
    }

    #[test]
    fn commit_detail_marks_binary_and_oversized_files() {
        let repo = TempRepo::new();
        let bin_oid = repo.commit_bytes("bin.dat", b"a\0b", "binary");
        let bin_detail = commit_detail(repo.path(), bin_oid).unwrap();
        assert_eq!(bin_detail.files[0].body, DiffBody::Binary);
        let big = format!("{}\n", "a".repeat(2 * 1024 * 1024 + 1));
        let big_oid = repo.commit_file("big.txt", &big, "big");
        let big_detail = commit_detail(repo.path(), big_oid).unwrap();
        assert_eq!(big_detail.files[0].body, DiffBody::TooLarge);
    }

    #[test]
    fn full_file_view_reads_text_and_handles_limits_and_missing() {
        let repo = TempRepo::new();
        repo.commit_bytes("bin.dat", b"a\0b", "binary");
        let oid = repo.commit_file("a.txt", "one\ntwo\n", "text");
        match load_full_file(repo.path(), oid, "a.txt").unwrap() {
            FileViewDto::Text {
                path,
                text,
                truncated,
                shown_lines,
                total_lines,
            } => {
                assert_eq!(path, "a.txt");
                assert_eq!(text, "one\ntwo\n");
                assert!(!truncated);
                assert_eq!(shown_lines, 2);
                assert_eq!(total_lines, 2);
            }
            other => panic!("expected text, got {other:?}"),
        }
        assert!(matches!(
            load_full_file(repo.path(), oid, "bin.dat").unwrap(),
            FileViewDto::Binary { .. }
        ));
        assert!(matches!(
            load_full_file(repo.path(), oid, "missing.txt").unwrap(),
            FileViewDto::Missing { .. }
        ));
    }

    #[tokio::test]
    async fn payload_caps_initial_cards_and_load_more_expands() {
        let repo = TempRepo::new();
        let oid = repo.commit_file("a.txt", "x\n", "one");
        let detail = dummy_detail(oid, 305);
        let mut state = repo_state(repo.path(), oid, detail);
        let payload = view_payload(&state, GitDiffMode::Split, "en");
        let CommitViewDto::Ready { detail } = payload.view else {
            panic!("expected ready");
        };
        assert_eq!(detail.total_files, 305);
        assert_eq!(detail.files.len(), 300);
        assert_eq!(payload.mode, GitDiffMode::Split);

        let handle = tokio::runtime::Handle::current();
        let action = route_content_event(
            &mut state,
            GitCommitWebviewEvent::LoadMore {
                commit: oid.to_hex(),
            },
            &handle,
            |_| {},
        );
        assert!(action.is_none());
        let CommitViewDto::Ready { detail } = view_payload(&state, GitDiffMode::Inline, "en").view
        else {
            panic!("expected ready");
        };
        assert_eq!(detail.files.len(), 305);
    }

    #[tokio::test]
    async fn events_are_validated_against_current_commit_and_file_manifest() {
        let repo = TempRepo::new();
        let first = repo.commit_file("a.txt", "one\n", "one");
        let second = repo.commit_file("a.txt", "two\n", "two");
        let detail = commit_detail(repo.path(), second).unwrap();
        let mut state = repo_state(repo.path(), second, detail);
        let handle = tokio::runtime::Handle::current();

        // 合法 select_file
        let action = route_content_event(
            &mut state,
            GitCommitWebviewEvent::SelectFile {
                commit: second.to_hex(),
                path: "a.txt".into(),
            },
            &handle,
            |_| {},
        );
        assert!(action.is_none());
        assert_eq!(state.selected_file.as_deref(), Some("a.txt"));

        // 非当前提交 / 不在清单里的路径一律丢弃
        route_content_event(
            &mut state,
            GitCommitWebviewEvent::SelectFile {
                commit: first.to_hex(),
                path: "a.txt".into(),
            },
            &handle,
            |_| {},
        );
        assert_eq!(state.selected_file.as_deref(), Some("a.txt"));

        route_content_event(
            &mut state,
            GitCommitWebviewEvent::SelectFile {
                commit: second.to_hex(),
                path: "nope.txt".into(),
            },
            &handle,
            |_| {},
        );
        assert_eq!(state.selected_file.as_deref(), Some("a.txt"));

        // 父提交跳转只允许跳当前提交的真实父提交
        assert_eq!(
            route_content_event(
                &mut state,
                GitCommitWebviewEvent::OpenCommit {
                    commit: second.to_hex(),
                    target: first.to_hex(),
                },
                &handle,
                |_| {},
            ),
            Some(ContentAction::OpenCommit(first))
        );
        assert_eq!(
            route_content_event(
                &mut state,
                GitCommitWebviewEvent::OpenCommit {
                    commit: second.to_hex(),
                    target: second.to_hex(),
                },
                &handle,
                |_| {},
            ),
            None
        );
        assert_eq!(
            route_content_event(
                &mut state,
                GitCommitWebviewEvent::SetMode {
                    mode: GitDiffMode::Inline
                },
                &handle,
                |_| {},
            ),
            Some(ContentAction::SetMode(GitDiffMode::Inline))
        );
    }

    #[test]
    fn parses_all_page_events_and_rejects_unknown() {
        assert_eq!(
            parse_git_commit_event(r#"{"kind":"ready"}"#).unwrap(),
            GitCommitWebviewEvent::Ready
        );
        assert_eq!(
            parse_git_commit_event(r#"{"kind":"select_file","commit":"x","path":"a.txt"}"#)
                .unwrap(),
            GitCommitWebviewEvent::SelectFile {
                commit: "x".into(),
                path: "a.txt".into()
            }
        );
        assert_eq!(
            parse_git_commit_event(r#"{"kind":"expand_file","commit":"x","path":"a.txt"}"#)
                .unwrap(),
            GitCommitWebviewEvent::ExpandFile {
                commit: "x".into(),
                path: "a.txt".into()
            }
        );
        assert_eq!(
            parse_git_commit_event(r#"{"kind":"load_more","commit":"x"}"#).unwrap(),
            GitCommitWebviewEvent::LoadMore { commit: "x".into() }
        );
        assert_eq!(
            parse_git_commit_event(r#"{"kind":"open_file","commit":"x","path":"a"}"#).unwrap(),
            GitCommitWebviewEvent::OpenFile {
                commit: "x".into(),
                path: "a".into()
            }
        );
        assert_eq!(
            parse_git_commit_event(r#"{"kind":"open_commit","commit":"x","target":"y"}"#).unwrap(),
            GitCommitWebviewEvent::OpenCommit {
                commit: "x".into(),
                target: "y".into()
            }
        );
        assert_eq!(
            parse_git_commit_event(r#"{"kind":"set_mode","mode":"inline"}"#).unwrap(),
            GitCommitWebviewEvent::SetMode {
                mode: GitDiffMode::Inline
            }
        );
        assert!(parse_git_commit_event("not json").is_err());
        assert!(parse_git_commit_event(r#"{"kind":"nope"}"#).is_err());
        assert!(parse_git_commit_event(r#"{"kind":"set_mode","mode":"bad"}"#).is_err());
    }

    #[test]
    fn expanded_and_loaded_results_are_dropped_when_stale() {
        let repo = TempRepo::new();
        let oid = repo.commit_file("a.txt", "one\n", "one");
        let mut state = repo_state(repo.path(), oid, dummy_detail(oid, 1));
        update_expanded_file(
            &mut state,
            repo.path().to_path_buf(),
            oid,
            "f0.txt".into(),
            Ok(ExpandedDiff {
                body: DiffBody::Hunks(Vec::new()),
                additions: 0,
                deletions: 0,
            }),
        );
        assert!(state.expanded_files.contains_key("f0.txt"));

        // 切到别的提交后迟到结果必须被丢弃
        state.selected = Some(commit_id(9));
        update_expanded_file(
            &mut state,
            repo.path().to_path_buf(),
            oid,
            "f0.txt".into(),
            Ok(ExpandedDiff {
                body: DiffBody::Binary,
                additions: 0,
                deletions: 0,
            }),
        );
        assert_eq!(
            state.expanded_files.get("f0.txt").map(|e| &e.body),
            Some(&DiffBody::Hunks(Vec::new())),
            "迟到的旧提交结果不能覆盖已落地的结果"
        );

        // full_file 只有 path 匹配时才落地
        state.selected = Some(oid);
        state.file_view = Some(FileViewSlot {
            path: "f0.txt".into(),
            result: None,
        });
        update_loaded_file(
            &mut state,
            repo.path().to_path_buf(),
            oid,
            "other.txt".into(),
            Ok(FileViewDto::Missing {
                path: "other.txt".into(),
            }),
        );
        assert!(state.file_view.as_ref().unwrap().result.is_none());
        update_loaded_file(
            &mut state,
            repo.path().to_path_buf(),
            oid,
            "f0.txt".into(),
            Ok(FileViewDto::Missing {
                path: "f0.txt".into(),
            }),
        );
        assert!(state.file_view.as_ref().unwrap().result.is_some());
    }

    #[test]
    fn payload_carries_full_file_and_localized_error() {
        let oid = commit_id(1);
        let state = State {
            selected: Some(oid),
            detail: Some(Ok(dummy_detail(oid, 0))),
            file_view: Some(FileViewSlot {
                path: "a.txt".into(),
                result: Some(Err(LocalizedText::literal(
                    super::super::GIT_LOG_OWNER,
                    "boom",
                ))),
            }),
            ..State::default()
        };
        let payload = view_payload(&state, GitDiffMode::Split, "en");
        assert!(matches!(payload.full_file, Some(FileViewDto::Error { .. })));
    }

    #[test]
    fn commit_detail_root_commit_lists_every_file_as_added() {
        let repo = TempRepo::new();
        let oid = repo.commit_file("a.txt", "one\n", "root");
        let detail = commit_detail(repo.path(), oid).unwrap();
        assert!(detail.parents.is_empty());
        assert_eq!(detail.files.len(), 1);
        assert_eq!(detail.files[0].status, ChangeKind::Added);
        assert_eq!(detail.files[0].additions, 1);
    }

    #[test]
    fn commit_detail_keeps_non_ascii_paths_and_looks_up_from_subdir() {
        let repo = TempRepo::new();
        let oid = repo.commit_file("文档/说明.md", "x\n", "cn");
        let subdir = repo.path().join("sub");
        std::fs::create_dir_all(&subdir).unwrap();
        let detail = commit_detail(&subdir, oid).unwrap();
        assert_eq!(detail.files.len(), 1);
        assert_eq!(detail.files[0].path, "文档/说明.md");
    }
}
