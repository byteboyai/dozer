//! 单个文件的历史提交对比:右键 Files 面板文件行"查看此文件历史"弹窗的
//! 数据层。跟 `git_log.rs` 的区别是那边是"整个仓库的提交图",这里是
//! "只关心一个文件路径,且要跟*当前工作目录实时内容*比较,不是跟某个
//! commit 的父提交比较"。见
//! `docs/superpowers/specs/2026-09-17-file-history-popup-design.md`。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bytegit::{CommitId, LogOptions};

use crate::extensions::diff_content::{
    DiffBlobContent, WorkdirDiff, full_body, open_project_repo, uncommitted_diff, workdir_diff,
};
use crate::extensions::files::git_status::{self, TreeState};
use byteui::interaction::icons;
use iced_widget::core::{Element, Length};
use iced_widget::{button, column, container, row, scrollable, text};

/// 该文件在某一次提交里的记录——按 `build()` 的 revwalk 顺序(时间倒序)
/// 收集,只包含真正改动过这个文件的提交。
#[derive(Debug, Clone)]
pub struct FileHistoryEntry {
    pub oid: CommitId,
    pub short_sha: String,
    /// commit message 首行。
    pub summary: String,
    /// 收集了作者名但当前弹窗列表未渲染(见 spec「架构」数据类型定义),
    /// 保留在接口里供后续列表项展示作者。
    #[allow(dead_code)] // 保留原因:spec 定义的数据字段,列表项展示作者时启用。
    pub author: Option<String>,
    /// author time,Unix 秒。
    pub time: i64,
}

#[derive(Debug, Clone)]
pub struct FileHistorySnapshot {
    /// 内容与当前文件不同的历史版本(相同的没有可看可恢复的,不列出)。
    pub entries: Vec<FileHistoryEntry>,
    /// 有版本因为与当前内容相同而没列出(列表空时用来区分提示文案)。
    pub same_hidden: bool,
    /// 最后一次改到这个文件的提交短号(它内容与当前相同时不在 `entries` 里)。
    pub latest: Option<String>,
    /// 这个文件有未提交改动时为 `Some`。
    pub working: Option<Working>,
}

/// 文件当前未提交状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Working {
    /// HEAD 提交,仅当它里面有这个文件;从未提交过的新文件为 `None`。
    pub base: Option<CommitId>,
    /// 文件树里这个文件的着色档位,弹窗标题用同一个颜色。
    pub state: TreeState,
    /// 合并冲突中:不给丢弃(那等于替用户决定冲突怎么解)。
    pub conflicted: bool,
    /// 工作区文件最后改动时间(Unix 秒);文件已删除或读不到时为 `None`。
    pub modified: Option<i64>,
}

/// 列表里能选中的一项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Uncommitted,
    Commit(CommitId),
}

impl FileHistorySnapshot {
    fn contains(&self, version: Version) -> bool {
        match version {
            Version::Uncommitted => self.working.is_some(),
            Version::Commit(id) => self.entries.iter().any(|e| e.oid == id),
        }
    }

    fn default_version(&self) -> Option<Version> {
        if self.working.is_some() {
            return Some(Version::Uncommitted);
        }
        self.entries.first().map(|e| Version::Commit(e.oid))
    }
}

/// `build()` 没有显式指定 `max_count` 时的默认窗口,同
/// `git_log::DEFAULT_MAX_COMMITS` 的量级(见该常量文档)。
pub const DEFAULT_MAX_COUNT: usize = 200;

/// 一次「查看此文件历史」的目标——右键哪个文件、属于哪个项目/仓库。
#[derive(Debug, Clone)]
pub struct FileHistoryTarget {
    /// 当前 `SnapshotLoaded` 只按 `repo_path`/`file_path` 核对目标(见 spec
    /// 「错误处理」),`project_id` 留在接口里供后续按项目核对。
    #[allow(dead_code)] // 保留原因:目标核对接口的完备字段,按项目核对时启用。
    pub project_id: i64,
    pub repo_path: PathBuf,
    /// 仓库相对路径,`build`/`diff_against_current`/`rollback_to` 都吃它。
    pub file_path: PathBuf,
}

/// 当前已加载、给网页 diff 用的内容。
#[derive(Debug, Clone)]
pub struct LoadedDiff {
    pub version: Version,
    pub content: DiffBlobContent,
    /// 只含改动片段(内嵌模式)。
    pub body: bytegit::DiffBody,
    /// 整份文件(并排模式)。
    pub full: bytegit::DiffBody,
}

/// 弹窗全部状态。整体以 `Option<State>` 挂在顶层 `App`(同
/// `project_link_menu` 的既有模式)——`None` 表示弹窗未打开。
#[derive(Default)]
pub struct State {
    target: Option<FileHistoryTarget>,
    snapshot: Option<Result<FileHistorySnapshot, String>>,
    selected: Option<Version>,
    rollback_pending: bool,
    rollback_error: Option<String>,
    /// 点过「丢弃改动」,等用户确认。
    confirm_discard: bool,
    /// 最近一次装好的内容。换选中时**保留**旧的直到新结果到达,网页不重建、
    /// 不闪。
    loaded_diff: Option<LoadedDiff>,
    diff_error: Option<String>,
    diff_webview_ready: bool,
    /// 最近一次确认送达网页的内容代次。
    diff_sent_for: Option<u64>,
    /// 每次发出加载就自增一代,结果落地前核对,丢弃过期结果。
    diff_content_generation: u64,
    /// `loaded_diff` 对应的代次。
    loaded_generation: u64,
    /// 打开时想直接选中的提交(从提交详情打开)。
    preferred: Option<CommitId>,
}

impl State {
    pub fn new(target: FileHistoryTarget) -> Self {
        Self {
            target: Some(target),
            ..Self::default()
        }
    }

    pub fn selecting(mut self, commit: Option<CommitId>) -> Self {
        self.preferred = commit;
        self
    }

    pub fn target(&self) -> Option<&FileHistoryTarget> {
        self.target.as_ref()
    }

    pub fn snapshot(&self) -> Option<&Result<FileHistorySnapshot, String>> {
        self.snapshot.as_ref()
    }

    fn ok_snapshot(&self) -> Option<&FileHistorySnapshot> {
        self.snapshot.as_ref()?.as_ref().ok()
    }

    pub fn selected(&self) -> Option<Version> {
        self.selected
    }

    pub fn loaded_diff(&self) -> Option<&LoadedDiff> {
        self.loaded_diff.as_ref()
    }

    pub fn diff_webview_ready(&self) -> bool {
        self.diff_webview_ready
    }

    pub fn diff_sent_for(&self) -> Option<u64> {
        self.diff_sent_for
    }

    /// 已装好内容的代次(也作为网页载荷的单调 revision)。
    pub fn loaded_generation(&self) -> u64 {
        self.loaded_generation
    }

    pub(crate) fn set_diff_sent_for(&mut self, generation: u64) {
        self.diff_sent_for = Some(generation);
    }

    pub(crate) fn set_diff_webview_ready(&mut self, ready: bool) {
        self.diff_webview_ready = ready;
        if ready {
            self.diff_sent_for = None; // 强制下一帧重发一次当前内容。
        }
    }

    /// 网页被摘掉时调用:旧的 ready / 已送达不能带到下一个实例。
    fn forget_webview(&mut self) {
        self.diff_webview_ready = false;
        self.diff_sent_for = None;
    }

    pub fn rollback_pending(&self) -> bool {
        self.rollback_pending
    }

    pub fn rollback_error(&self) -> Option<&str> {
        self.rollback_error.as_deref()
    }

    /// 文件「当前版本」:有未提交改动时为 `None`(界面写"未提交"),否则是
    /// 最后一次改到它的提交短号。列表没载入时两者都没有。
    pub(crate) fn current_version(&self) -> Option<Option<&str>> {
        let snapshot = self.ok_snapshot()?;
        if snapshot.working.is_some() {
            return Some(None);
        }
        snapshot.latest.as_deref().map(Some)
    }

    /// 「发送给 Agent」用:相对路径 + 选中历史版本时的短提交号。
    pub(crate) fn agent_reference(&self) -> Option<(String, Option<String>)> {
        let path = self.target.as_ref()?.file_path.display().to_string();
        let sha = match self.selected {
            Some(Version::Commit(id)) => Some(id.short(7)),
            _ => None,
        };
        Some((path, sha))
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Close,
    /// `(repo_path, file_path)` 用于核对结果落地时是不是仍是当前目标
    /// (弹窗打开期间项目被切走/关闭时,过期结果直接丢弃)。
    SnapshotLoaded(PathBuf, PathBuf, Result<FileHistorySnapshot, String>),
    SelectVersion(Version),
    /// 选中版本的内容异步加载完成。末尾的 `u64` 是发起时的代次。
    DiffContentLoaded(PathBuf, PathBuf, u64, Result<WorkdirDiff, String>),
    /// 网页 diff(git-commit-content 页面)初始化完成,可以推送内容了。
    DiffWebviewReady,
    /// 「恢复此版本」:把该提交里的内容写回工作区。
    RollbackRequest(CommitId),
    RollbackDone(Result<(), String>),
    /// 「丢弃改动」→ 二次确认。
    DiscardRequest,
    DiscardCancel,
    DiscardConfirm,
    /// 「发送给 Agent」:要写终端,由内核拦截处理。
    SendToAgent,
}

/// 弹窗状态机。`state` 是 `&mut Option<State>`(不是 `&mut State`)——
/// `Message::Close` 需要能把它整个置回 `None`,同 `files::AppState.
/// context_menu` 的 `ContextMenuClose` 既有写法。
pub fn update(
    state: &mut Option<State>,
    msg: Message,
    locale: &str,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + Sync + 'static,
) {
    let emit = std::sync::Arc::new(emit);
    if matches!(msg, Message::Close) {
        *state = None;
        return;
    }
    let Some(s) = state else { return };
    let Some(target) = s.target.clone() else {
        return;
    };
    let is_current =
        |repo: &Path, file: &Path| target.repo_path == repo && target.file_path == file;
    match msg {
        // 上面已处理 / 由内核处理。
        Message::Close | Message::SendToAgent => {}
        Message::SnapshotLoaded(repo_path, file_path, result) => {
            if !is_current(&repo_path, &file_path) {
                return; // 已经不是当前目标(项目已切换/弹窗已重开),丢弃。
            }
            let wanted = s.preferred.take().map(Version::Commit).or(s.selected);
            s.selected = result.as_ref().ok().and_then(|snapshot| {
                wanted
                    .filter(|v| snapshot.contains(*v))
                    .or_else(|| snapshot.default_version())
            });
            s.snapshot = Some(result);
            s.confirm_discard = false;
            match s.selected {
                Some(version) => load_diff(s, &target, version, locale, handle, &emit),
                None => {
                    s.loaded_diff = None;
                    s.forget_webview();
                }
            }
        }
        Message::SelectVersion(version) => {
            s.selected = Some(version);
            s.confirm_discard = false;
            s.rollback_error = None;
            load_diff(s, &target, version, locale, handle, &emit);
        }
        Message::DiffContentLoaded(repo_path, file_path, generation, result) => {
            if !is_current(&repo_path, &file_path) || generation != s.diff_content_generation {
                return;
            }
            let Some(version) = s.selected else { return };
            match result {
                Ok(diff) => {
                    let full = match &diff.content {
                        DiffBlobContent::Text { new_text, .. } => full_body(&diff.body, new_text),
                        DiffBlobContent::NotRenderable { .. } => diff.body.clone(),
                    };
                    if !matches!(diff.content, DiffBlobContent::Text { .. }) {
                        s.forget_webview();
                    }
                    s.diff_error = None;
                    s.loaded_generation = generation;
                    s.loaded_diff = Some(LoadedDiff {
                        version,
                        content: diff.content,
                        body: diff.body,
                        full,
                    });
                }
                Err(err) => {
                    s.diff_error = Some(err);
                    s.loaded_diff = None;
                    s.forget_webview();
                }
            }
        }
        Message::DiffWebviewReady => s.set_diff_webview_ready(true),
        Message::RollbackRequest(oid) => restore(s, &target, Some(oid), locale, handle, &emit),
        Message::DiscardRequest => s.confirm_discard = true,
        Message::DiscardCancel => s.confirm_discard = false,
        Message::DiscardConfirm => {
            let restorable = s
                .ok_snapshot()
                .and_then(|snapshot| snapshot.working)
                .is_some_and(|w| !w.conflicted && w.base.is_some());
            if std::mem::take(&mut s.confirm_discard) && restorable {
                restore(s, &target, None, locale, handle, &emit);
            }
        }
        Message::RollbackDone(result) => {
            s.rollback_pending = false;
            match result {
                // 工作区内容变了:重建列表(未提交状态随之变化),选中项保持。
                Ok(()) => spawn_snapshot(&target, handle, &emit),
                Err(err) => s.rollback_error = Some(err),
            }
        }
    }
}

/// 后台执行「恢复此版本」(`Some(提交)`:只改写工作区文件)或「丢弃改动」
/// (`None`:暂存区与工作区一起还原到 HEAD)。
fn restore<E>(
    s: &mut State,
    target: &FileHistoryTarget,
    oid: Option<CommitId>,
    locale: &str,
    handle: &tokio::runtime::Handle,
    emit: &std::sync::Arc<E>,
) where
    E: Fn(Message) + Send + Sync + 'static,
{
    if s.rollback_pending {
        return;
    }
    s.rollback_pending = true;
    s.rollback_error = None;
    let repo_path = target.repo_path.clone();
    let file_path = target.file_path.clone();
    let locale = locale.to_owned();
    let emit = emit.clone();
    handle.spawn(async move {
        let locale_task = locale.clone();
        let result = tokio::task::spawn_blocking(move || match oid {
            Some(oid) => rollback_to(&repo_path, &file_path, oid, &locale_task),
            None => discard_changes(&repo_path, &file_path),
        })
        .await
        .unwrap_or_else(|e| {
            Err(crate::i18n::host_text_args(
                "file_history.rollback_task_failed",
                "Restore task failed: {error}",
                &locale,
                &[("error", &e.to_string())],
            ))
        });
        emit(Message::RollbackDone(result));
    });
}

fn spawn_snapshot<E>(
    target: &FileHistoryTarget,
    handle: &tokio::runtime::Handle,
    emit: &std::sync::Arc<E>,
) where
    E: Fn(Message) + Send + Sync + 'static,
{
    let repo_path = target.repo_path.clone();
    let file_path = target.file_path.clone();
    let emit = emit.clone();
    handle.spawn(async move {
        let repo_path2 = repo_path.clone();
        let file_path2 = file_path.clone();
        let result = tokio::task::spawn_blocking(move || {
            load_snapshot(&repo_path2, &file_path2, DEFAULT_MAX_COUNT)
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        emit(Message::SnapshotLoaded(repo_path, file_path, result));
    });
}

fn load_diff<E>(
    s: &mut State,
    target: &FileHistoryTarget,
    version: Version,
    locale: &str,
    handle: &tokio::runtime::Handle,
    emit: &std::sync::Arc<E>,
) where
    E: Fn(Message) + Send + Sync + 'static,
{
    s.diff_content_generation += 1;
    let generation = s.diff_content_generation;
    s.diff_error = None;
    let base = s
        .ok_snapshot()
        .and_then(|snapshot| snapshot.working)
        .and_then(|w| w.base);
    let repo_path = target.repo_path.clone();
    let file_path = target.file_path.clone();
    let locale = locale.to_owned();
    let emit = emit.clone();
    handle.spawn(async move {
        let repo_path2 = repo_path.clone();
        let file_path2 = file_path.clone();
        let result = tokio::task::spawn_blocking(move || {
            let project = open_project_repo(&repo_path2)?;
            let in_repo = project.in_repo(&file_path2);
            match version {
                Version::Commit(oid) => workdir_diff(&project.repo, oid, &in_repo),
                Version::Uncommitted => uncommitted_diff(&project.repo, base, &in_repo),
            }
        })
        .await
        .unwrap_or_else(|e| {
            Err(crate::i18n::host_text_args(
                "file_history.diff_content_task_failed",
                "Diff content load task failed: {error}",
                &locale,
                &[("error", &e.to_string())],
            ))
        });
        emit(Message::DiffContentLoaded(
            repo_path, file_path, generation, result,
        ));
    });
}

/// 该文件的提交历史:按时间倒序,只含真正改动过这个文件的提交,按 `max_count` 截断。
/// 没有 `git log --follow` 的 rename 跟踪;根提交相对空树对比。查询本身在
/// `bytegit::Repo::log`(带 `path`)。
///
/// 注意:文件历史稀疏时(仓库有很多提交、这个文件只被改过几次)需要遍历
/// 大量提交才能凑够 `max_count` 条结果——这是 `git log -- <path>` 的固有
/// 特性,不是 bug,不额外做"扫描上限"截断(YAGNI)。
fn build(
    repo_path: &Path,
    file_path: &Path,
    max_count: usize,
) -> Result<FileHistorySnapshot, String> {
    let project = open_project_repo(repo_path)?;
    let log = project
        .repo
        .log(LogOptions::new(max_count).path(project.in_repo(file_path)))
        .map_err(|e| e.message().to_string())?;
    let entries = log
        .into_iter()
        .map(|c| FileHistoryEntry {
            oid: c.id,
            short_sha: c.id.short(7),
            summary: c.summary,
            author: c.author.name,
            time: unix_secs(c.time),
        })
        .collect::<Vec<FileHistoryEntry>>();
    let working = working_state(&project, file_path)?;
    Ok(FileHistorySnapshot {
        latest: entries.first().map(|e| e.short_sha.clone()),
        entries,
        same_hidden: false,
        working,
    })
}

/// 给弹窗用的列表:在 [`build`] 之上去掉内容与当前文件相同的版本——没有差异可看,也
/// 没有东西可恢复。
/// 弹窗唯一的列表加载入口(打开与刷新都走它):内容与当前文件相同的版本不列。
pub(crate) fn load_snapshot(
    repo_path: &Path,
    file_path: &Path,
    max_count: usize,
) -> Result<FileHistorySnapshot, String> {
    let mut snapshot = build(repo_path, file_path, max_count)?;
    let project = open_project_repo(repo_path)?;
    let in_repo = project.in_repo(file_path);
    let current = current_bytes(&project.repo.root().join(&in_repo))?;
    let found = snapshot.entries.len();
    // 读不出来(如那时是目录/子模块)的版本照常列出。
    snapshot.entries.retain(|entry| {
        project
            .repo
            .file_bytes_at(entry.oid, &in_repo)
            .map_or(true, |then| then != current)
    });
    snapshot.same_hidden = snapshot.entries.len() < found;
    Ok(snapshot)
}

/// 工作区里这个文件现在的字节,按 git 存 blob 的口径(符号链接存链接目标);不存在为 `None`。
fn current_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let read = || -> std::io::Result<Vec<u8>> {
        if std::fs::symlink_metadata(path)?.is_symlink() {
            Ok(std::fs::read_link(path)?
                .into_os_string()
                .into_encoded_bytes())
        } else {
            std::fs::read(path)
        }
    };
    match read() {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn working_state(
    project: &crate::extensions::diff_content::ProjectRepo,
    file_path: &Path,
) -> Result<Option<Working>, String> {
    let in_repo = project.in_repo(file_path);
    let status = project
        .repo
        .status(bytegit::StatusOptions::default())
        .map_err(|e| e.message().to_string())?;
    let Some(entry) = status.into_iter().find(|e| e.path == in_repo) else {
        return Ok(None);
    };
    let head = project
        .repo
        .head()
        .map_err(|e| e.message().to_string())?
        .commit;
    let base = match head {
        Some(head) => project
            .repo
            .file_bytes_at(head, &in_repo)
            .map_err(|e| e.message().to_string())?
            .map(|_| head),
        None => None,
    };
    let identity = project
        .repo
        .identity()
        .map_err(|e| e.message().to_string())?;
    let root = std::fs::canonicalize(project.repo.root()).map_err(|e| e.to_string())?;
    let state = git_status::file_statuses_from_entries(&root, &identity, [entry.clone()])
        .get(&root.join(&in_repo))
        .copied()
        .map_or(TreeState::Modified, TreeState::from);
    let modified = std::fs::symlink_metadata(root.join(&in_repo))
        .and_then(|m| m.modified())
        .ok()
        .map(unix_secs);
    Ok(Some(Working {
        modified,
        state,
        base,
        conflicted: entry.state.conflicted,
    }))
}

/// `SystemTime` → Unix 秒;早于 1970 的时间戳为负数。
fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// 取 `id` 对应提交里 `file_path` 的原始字节,写入 `repo_path.join(file_path)`。
/// 不碰 git 索引,不 `git add`,是纯粹的文件系统写入——回滚后 git status 会显示这是一处
/// 未提交改动,交给用户/agent 自行决定要不要提交。二进制、超大、非 UTF-8 的文件也原样写回。
pub fn rollback_to(
    repo_path: &Path,
    file_path: &Path,
    id: CommitId,
    locale: &str,
) -> Result<(), String> {
    let project = open_project_repo(repo_path)?;
    let bytes = project
        .repo
        .file_bytes_at(id, &project.in_repo(file_path))
        .map_err(|e| e.message().to_string())?
        .ok_or_else(|| {
            crate::i18n::host_text_args(
                "file_history.no_file_in_version",
                "No such file in this historical version: {path}",
                locale,
                &[("path", &file_path.display().to_string())],
            )
        })?;
    // 不跟随符号链接:项目里的链接可以指向项目外(例如 SSH 自动执行信任库),
    // 而历史里的字节可由 agent 提交,「回滚」不能成为写任意文件的通道。
    let write_failed = |error: String| {
        crate::i18n::host_text_args(
            "file_history.write_failed",
            "Failed to write file: {error}",
            locale,
            &[("error", &error)],
        )
    };
    let relative = file_path
        .to_str()
        .ok_or_else(|| write_failed("path is not valid UTF-8".to_string()))?;
    let root =
        dozer_file_io::ProjectRoot::open(repo_path).map_err(|e| write_failed(e.to_string()))?;
    dozer_file_io::write_atomic(
        &root,
        relative,
        &bytes,
        &dozer_file_io::WriteOptions::default(),
    )
    .map_err(|e| write_failed(e.to_string()))?;
    Ok(())
}

/// 丢弃文件的全部未提交改动(含已暂存的):暂存区与工作区一起还原到 HEAD。
pub fn discard_changes(repo_path: &Path, file_path: &Path) -> Result<(), String> {
    let project = open_project_repo(repo_path)?;
    project
        .repo
        .restore_to_head(&project.in_repo(file_path))
        .map_err(|e| e.message().to_string())
}

/// 弹窗卡片本体(标题 + 左侧提交列表 + 右侧 diff 区),无外层居中容器——
/// 这次拆分是为了让独立 overlay 窗口(`platform/file_history_overlay.rs`)
/// 能直接复用同一份视图逻辑,只是换一个宿主(独立窗口取代 `App::view()`
/// 的 `stack!` 层)。`Length::Fill`:调用方现在总是给一块已经量好的
/// 画布(独立窗口整扇画布),不需要 `popup_view` 原本那种按
/// `window_width`/`window_height` 算 `Length::Fixed` 像素值再居中的
/// 语义(那部分逻辑挪进 `FileHistoryOverlay::open`/`reposition` 的
/// 窗口尺寸计算,不在这里)。
/// 弹窗卡片布局常量:视图与 `platform::file_history_overlay` 的 webview 矩形
/// 计算共用同一组值,避免标题/header 被 diff 网页盖住(此前按字号近似算 y,
/// 漏了按钮内边距,网页顶上来压住标题和回滚按钮一半)。
pub(crate) const CARD_PADDING: f32 = 16.0;
pub(crate) const LIST_WIDTH: f32 = 240.0;
pub(crate) const ROW_SPACING: f32 = 12.0;
/// 提交列表与右侧详情之间的竖分割线宽度。
pub(crate) const DIVIDER_WIDTH: f32 = 1.0;
/// 详情区首行(对比说明 + 操作按钮)带圆角背景,上下各留的空。
const DETAIL_HEADER_INSET: f32 = 4.0;
pub(crate) const SECTION_SPACING: f32 = 8.0;

/// 标题行固定高度(含关闭按钮的默认内边距)。
pub(crate) fn title_row_height() -> f32 {
    (byteui::theme::font::subtitle() as f32 * 1.2).max(byteui::theme::icon_size::row()) + 10.0
}

/// 文件信息行与「对比说明 + 操作按钮」行共用的固定高度(含按钮上下内边距)。
pub(crate) fn header_row_height() -> f32 {
    byteui::theme::font::label() as f32 * 1.2 + 12.0
}

/// 详情区首行的高度(网页矩形的几何也用它)。
pub(crate) fn detail_header_height() -> f32 {
    header_row_height() + DETAIL_HEADER_INSET * 2.0
}

pub fn file_history_card<'a>(
    state: &'a State,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let title = row![
        icons::view(
            icons::IconKind::History,
            byteui::theme::icon_size::row(),
            byteui::theme::color::current().cream,
        ),
        text(crate::i18n::host_text(
            "file_history.title",
            "File History",
            locale
        ))
        .size(byteui::theme::font::subtitle())
        .color(byteui::theme::color::current().cream),
        iced_widget::space::horizontal(),
        button(
            text("×")
                .size(byteui::theme::font::subtitle())
                .color(byteui::theme::color::current().dim)
        )
        .on_press(Message::Close)
        .style(|_t, _s| iced_widget::button::Style {
            background: None,
            text_color: byteui::theme::color::current().dim,
            ..iced_widget::button::Style::default()
        }),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center)
    .height(Length::Fixed(title_row_height()));

    let info = file_info_row(state, locale);

    let body = row![
        container(commit_list_view(state, locale))
            .width(Length::Fixed(LIST_WIDTH))
            .height(Length::Fill),
        container(iced_widget::Space::new())
            .width(Length::Fixed(DIVIDER_WIDTH))
            .height(Length::Fill)
            .style(|_: &iced_widget::Theme| container::Style {
                background: Some(byteui::theme::color::current().border.into()),
                ..container::Style::default()
            }),
        diff_area_view(state, locale),
    ]
    .spacing(ROW_SPACING)
    .height(Length::Fill);

    container(column![title, info, body].spacing(ROW_SPACING))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(CARD_PADDING)
        .style(byteui::feedback::dialog::card_style)
        .into()
}

/// 窗口顶部的文件信息:相对路径(颜色随 git 状态)、发送给 Agent。
fn file_info_row<'a>(
    state: &'a State,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let path = state
        .target()
        .map(|t| t.file_path.display().to_string())
        .unwrap_or_default();
    let tree_state = state
        .ok_snapshot()
        .and_then(|s| s.working)
        .map_or(TreeState::Unchanged, |w| w.state);
    row![
        container(
            text(path)
                .size(byteui::theme::font::subtitle())
                .font(iced_widget::core::Font {
                    weight: iced_widget::core::font::Weight::Bold,
                    ..iced_widget::core::Font::default()
                })
                .color(dozer_panel_files::tree::tree_state_color(tree_state))
                .wrapping(iced_widget::core::text::Wrapping::None),
        )
        .width(Length::Shrink)
        .clip(true),
        iced_widget::space::horizontal(),
        action_button(
            crate::i18n::host_text("file_history.send_to_agent", "Send to Agent", locale),
            Some(Message::SendToAgent),
        ),
    ]
    .spacing(10)
    .align_y(iced_widget::core::Alignment::Center)
    .height(Length::Fixed(header_row_height()))
    .into()
}

fn action_button<'a>(
    label: String,
    on_press: Option<Message>,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    button(
        text(label)
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().cream),
    )
    .on_press_maybe(on_press)
    .padding([4, 10])
    .style(byteui::feedback::dialog::action_button_style(
        byteui::theme::color::current().cream,
    ))
    .into()
}

fn commit_list_view<'a>(
    state: &'a State,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let Some(snapshot) = state.snapshot() else {
        return container(
            column![
                byteui::feedback::math_curve::view_animated::<Message>(
                    byteui::feedback::math_curve::Curve::RoseThree,
                    36.0,
                ),
                text(crate::i18n::host_text(
                    "common.loading_ellipsis",
                    "Loading…",
                    locale
                ))
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().dim),
            ]
            .spacing(6)
            .align_x(iced_widget::core::Alignment::Center),
        )
        .padding(8)
        .into();
    };
    let entries = match snapshot {
        Ok(s) => &s.entries,
        Err(err) => {
            return container(
                text(crate::i18n::host_text_args(
                    "file_history.load_failed",
                    "Failed to load: {error}",
                    locale,
                    &[("error", err)],
                ))
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().red),
            )
            .padding(8)
            .into();
        }
    };
    let working = state.ok_snapshot().and_then(|s| s.working);
    if entries.is_empty() && working.is_none() {
        let (key, fallback) = if state.ok_snapshot().is_some_and(|s| s.same_hidden) {
            (
                "file_history.no_different_version",
                "No version differs from the current file",
            )
        } else {
            ("file_history.no_commits", "No commits for this file")
        };
        return container(
            text(crate::i18n::host_text(key, fallback, locale))
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().dim),
        )
        .padding(8)
        .into();
    }
    // 卡片间距/对齐/选中样式与 Git 日志提交列表(commit_list_view)一致:
    // 间距 8、内边距 10、button_card 三态;首行图标 + 作者(缺省回退短号)、
    // 摘要、时间三行左缘对齐。
    let mut col = column![].spacing(8);
    if let Some(working) = working {
        let name_line = row![
            icons::view(
                icons::IconKind::FileText,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().gold
            ),
            text(crate::i18n::host_text(
                "file_history.uncommitted",
                "Uncommitted",
                locale
            ))
            .size(byteui::theme::font::body())
            .color(byteui::theme::color::current().cream),
        ]
        .spacing(8)
        .align_y(iced_widget::core::Alignment::Center);
        let mut label = column![name_line].spacing(4);
        if let Some(modified) = working.modified {
            label = label.push(
                text(format_local_time(modified))
                    .size(byteui::theme::font::caption_sm())
                    .color(byteui::theme::color::current().dim),
            );
        }
        col = col.push(
            button(label)
                .padding(10)
                .on_press(Message::SelectVersion(Version::Uncommitted))
                .width(Length::Fill)
                .style(byteui::interaction::cards::button_card(
                    state.selected() == Some(Version::Uncommitted),
                    byteui::theme::color::current().card,
                )),
        );
    }
    for entry in entries {
        let is_selected = state.selected() == Some(Version::Commit(entry.oid));
        let author_or_id = entry
            .author
            .clone()
            .unwrap_or_else(|| entry.short_sha.clone());
        let line1 = row![
            icons::view(
                icons::IconKind::GitCommitVertical,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().dim
            ),
            text(author_or_id)
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().dim)
                .font(iced_widget::core::Font::default()),
        ]
        .spacing(8)
        .align_y(iced_widget::core::Alignment::Center);
        let summary_line = text(entry.summary.clone())
            .size(byteui::theme::font::body())
            .color(byteui::theme::color::current().cream);
        let time_line = text(format_local_time(entry.time))
            .size(byteui::theme::font::caption_sm())
            .color(byteui::theme::color::current().dim);
        let label = column![line1, summary_line, time_line].spacing(4);
        let row_btn = button(label)
            .padding(10)
            .on_press(Message::SelectVersion(Version::Commit(entry.oid)))
            .width(Length::Fill)
            .style(byteui::interaction::cards::button_card(
                is_selected,
                byteui::theme::color::current().card,
            ));
        col = col.push(row_btn);
    }
    scrollable(col)
        .direction(scrollable::Direction::Vertical(
            byteui::interaction::scrollbar::scrollbar(),
        ))
        .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style())
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn diff_area_view<'a>(
    state: &'a State,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let Some(version) = state.selected() else {
        return container(
            text(crate::i18n::host_text(
                "file_history.no_selected_version",
                "No version selected",
                locale,
            ))
            .size(byteui::theme::font::caption())
            .color(byteui::theme::color::current().dim),
        )
        .padding(8)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    };

    let caption = match version {
        Version::Commit(id) => {
            let current = match state.current_version() {
                Some(Some(sha)) => sha.to_string(),
                _ => crate::i18n::host_text("file_history.uncommitted", "Uncommitted", locale),
            };
            crate::i18n::host_text_args(
                "file_history.current_vs",
                "Current ({current}) vs {sha}",
                locale,
                &[("current", &current), ("sha", &id.short(7))],
            )
        }
        Version::Uncommitted => crate::i18n::host_text(
            "file_history.uncommitted_vs",
            "Uncommitted changes vs last commit",
            locale,
        ),
    };
    let header = row![
        text(caption)
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().cream),
        iced_widget::space::horizontal(),
        header_actions(state, version, locale),
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center)
    .height(Length::Fixed(header_row_height()));
    let header = container(header)
        .width(Length::Fill)
        .height(Length::Fixed(detail_header_height()))
        .padding([DETAIL_HEADER_INSET, 10.0])
        .style(|_: &iced_widget::Theme| container::Style {
            background: Some(byteui::theme::color::current().card.into()),
            border: iced_widget::core::Border {
                color: byteui::theme::color::current().border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        });

    let note = |message: String, color: iced_widget::core::Color| {
        container(
            text(message)
                .size(byteui::theme::font::caption())
                .color(color),
        )
        .padding(8)
    };
    let dim = byteui::theme::color::current().dim;
    let content: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        match (state.loaded_diff(), &state.diff_error) {
            // 网页盖在这块空区域上。换版本时旧内容留着,直到新内容到达。
            (Some(loaded), _) if matches!(loaded.content, DiffBlobContent::Text { .. }) => {
                container(iced_widget::Space::new())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            }
            (Some(loaded), _) if loaded.version == version => note(
                crate::i18n::host_text(
                    "file_history.unrenderable",
                    "(Binary file, over the size limit, or the on-disk file is missing; preview unavailable)",
                    locale,
                ),
                dim,
            )
            .into(),
            (None, Some(err)) => note(err.clone(), byteui::theme::color::current().red).into(),
            _ => container(
                column![
                    byteui::feedback::math_curve::view_animated::<Message>(
                        byteui::feedback::math_curve::Curve::RoseThree,
                        48.0,
                    ),
                    text(crate::i18n::host_text(
                        "common.loading_ellipsis",
                        "Loading…",
                        locale,
                    ))
                    .size(byteui::theme::font::caption())
                    .color(dim),
                ]
                .spacing(6)
                .align_x(iced_widget::core::Alignment::Center),
            )
            .padding(8)
            .into(),
        };

    let mut col = column![header, content]
        .spacing(SECTION_SPACING)
        .width(Length::Fill)
        .height(Length::Fill);
    if let Some(err) = state.rollback_error() {
        col = col.push(
            text(crate::i18n::host_text_args(
                "file_history.rollback_failed",
                "Restore failed: {error}",
                locale,
                &[("error", err)],
            ))
            .size(byteui::theme::font::caption())
            .color(byteui::theme::color::current().red),
        );
    }
    col.into()
}

/// 右上角操作:历史版本「恢复此版本」;未提交记录「丢弃改动」(带二次确认)。
fn header_actions<'a>(
    state: &'a State,
    version: Version,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let idle = !state.rollback_pending();
    let hint = |message: String, color| {
        text(message)
            .size(byteui::theme::font::caption())
            .color(color)
    };
    match version {
        Version::Commit(oid) => action_button(
            crate::i18n::host_text("file_history.rollback", "Restore this version", locale),
            idle.then_some(Message::RollbackRequest(oid)),
        ),
        Version::Uncommitted => {
            let Some(working) = state.ok_snapshot().and_then(|s| s.working) else {
                return iced_widget::Space::new().into();
            };
            // 从未提交过的文件没有可还原的版本。
            if working.base.is_none() {
                return iced_widget::Space::new().into();
            }
            let discard = crate::i18n::host_text("file_history.discard", "Discard changes", locale);
            if working.conflicted {
                return row![
                    hint(
                        crate::i18n::host_text(
                            "file_history.discard_conflicted",
                            "Resolve the merge conflict before discarding",
                            locale,
                        ),
                        byteui::theme::color::current().dim,
                    ),
                    action_button(discard, None),
                ]
                .spacing(8)
                .align_y(iced_widget::core::Alignment::Center)
                .into();
            }
            if !state.confirm_discard {
                return action_button(discard, idle.then_some(Message::DiscardRequest));
            }
            row![
                hint(
                    crate::i18n::host_text(
                        "file_history.discard_confirm",
                        "Discarded changes cannot be recovered",
                        locale,
                    ),
                    byteui::theme::color::current().red,
                ),
                action_button(
                    crate::i18n::host_text("file_history.discard_yes", "Discard", locale),
                    idle.then_some(Message::DiscardConfirm),
                ),
                action_button(
                    crate::i18n::host_text("file_history.discard_cancel", "Cancel", locale),
                    Some(Message::DiscardCancel),
                ),
            ]
            .spacing(8)
            .align_y(iced_widget::core::Alignment::Center)
            .into()
        }
    }
}

/// 「发送给 Agent」粘进终端的文字。
pub(crate) fn agent_reference_text(path: &str, commit: Option<&str>, locale: &str) -> String {
    match commit {
        Some(commit) => crate::i18n::host_text_args(
            "file_history.agent_reference_at",
            "File {path} at commit {commit}: ",
            locale,
            &[("path", path), ("commit", commit)],
        ),
        None => crate::i18n::host_text_args(
            "file_history.agent_reference",
            "File {path}: ",
            locale,
            &[("path", path)],
        ),
    }
}

/// 按本机时区显示一个 Unix 秒时间戳。
fn format_local_time(unix_secs: i64) -> String {
    format_commit_time(dozer_panel_host::local_time::to_local_secs(unix_secs))
}

/// commit 时间戳格式化,`YYYY-MM-DD HH:MM:SS`,UTC。跟
/// `git_log.rs::format_commit_time` 同源但那边是模块私有、不便跨模块复用
/// (该函数自己的文档也是这么处理 `todo.rs` 同名函数的),这里照抄一份。
pub(crate) fn format_commit_time(unix_secs: i64) -> String {
    let secs = unix_secs.max(0) as u64;
    let days = (secs / 86_400) as i64;
    let secs_of_day = secs % 86_400;
    let (h, m, s) = (
        secs_of_day / 3600,
        (secs_of_day / 60) % 60,
        secs_of_day % 60,
    );
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}")
}

/// Howard Hinnant 的 `civil_from_days` 算法:Unix epoch 起的天数 → (年, 月, 日)。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::diff_content::workdir_content;
    use bytegit::Repo;
    use std::process::Command;

    fn git(repo: &Path, args: &[&str]) {
        let st = Command::new("git")
            .args(args)
            .current_dir(repo)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(st.status.success(), "git {args:?}: {st:?}");
    }

    /// c1: 新建 a.txt("one\n") / c2: 新建无关的 b.txt / c3: 改 a.txt 为
    /// "two\n"。只有 c1/c3 该出现在 `build(repo, "a.txt", _)` 的结果里。
    fn mkrepo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "c1: add a.txt"]);
        std::fs::write(repo.join("b.txt"), "unrelated\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "c2: add b.txt"]);
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "c3: change a.txt"]);
        (dir, repo)
    }

    fn target() -> FileHistoryTarget {
        FileHistoryTarget {
            project_id: 1,
            repo_path: PathBuf::from("/tmp/dozer-file-history-test-repo"),
            file_path: PathBuf::from("a.txt"),
        }
    }

    /// `mkrepo()` 的 c1/c2/c3 之上追加 c4:删除 `a.txt`。
    fn mkrepo_with_delete_commit() -> (tempfile::TempDir, PathBuf) {
        let (dir, repo) = mkrepo();
        git(&repo, &["rm", "-q", "a.txt"]);
        git(&repo, &["commit", "-qm", "c4: delete a.txt"]);
        (dir, repo)
    }

    #[test]
    fn versions_identical_to_the_current_file_are_not_listed() {
        let (_dir, repo) = mkrepo();
        let summaries = || {
            let snapshot = load_snapshot(&repo, Path::new("a.txt"), 10).unwrap();
            let names: Vec<String> = snapshot.entries.into_iter().map(|e| e.summary).collect();
            (names, snapshot.same_hidden)
        };
        // 干净工作区:最新提交与当前一致。
        assert_eq!(summaries(), (vec!["c1: add a.txt".to_string()], true));
        // 改过之后两个版本都有差异。
        std::fs::write(repo.join("a.txt"), "three\n").unwrap();
        assert_eq!(summaries().0.len(), 2);
        assert!(!summaries().1);
        // 改回最早的内容:反过来是最早那条被去掉。
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        assert_eq!(summaries().0, ["c3: change a.txt"]);
    }

    #[test]
    fn current_version_is_the_latest_commit_even_though_it_is_not_listed() {
        let (_dir, repo) = mkrepo();
        let latest = build(&repo, Path::new("a.txt"), 10).unwrap().entries[0]
            .short_sha
            .clone();
        let mut state = State::new(target());
        state.snapshot = Some(load_snapshot(&repo, Path::new("a.txt"), 10));
        assert_eq!(state.current_version(), Some(Some(latest.as_str())));
    }

    #[test]
    fn working_state_carries_the_tree_colour_state() {
        use crate::extensions::files::git_status::TreeState;
        let (_dir, repo) = mkrepo();
        let state = |file: &str| {
            build(&repo, Path::new(file), 10)
                .unwrap()
                .working
                .map(|w| w.state)
        };
        assert_eq!(state("a.txt"), None);
        std::fs::write(repo.join("a.txt"), "three\n").unwrap();
        assert_eq!(state("a.txt"), Some(TreeState::Modified));
        std::fs::write(repo.join("new.txt"), "n\n").unwrap();
        assert_eq!(state("new.txt"), Some(TreeState::Untracked));
        git(&repo, &["add", "new.txt"]);
        assert_eq!(state("new.txt"), Some(TreeState::StagedNew));
    }

    #[test]
    fn workdir_content_reads_historical_and_current() {
        let (_dir, repo) = mkrepo();
        let git_repo = Repo::discover(&repo).unwrap();
        let snapshot = build(&repo, Path::new("a.txt"), 10).unwrap();
        let c1_oid = snapshot.entries[1].oid; // c1: a.txt == "one\n"
        // 磁盘当前内容是 c3 之后的 "two\n"。
        let content = workdir_content(&git_repo, c1_oid, Path::new("a.txt"))
            .expect("应能读出历史版本与磁盘当前内容");
        let DiffBlobContent::Text { old_text, new_text } = content else {
            panic!("正常改动文件应判定为可渲染文本");
        };
        assert_eq!(old_text, "one\n");
        assert_eq!(new_text, "two\n");
    }

    #[test]
    fn workdir_content_empty_old_side_for_deletion_commit() {
        let (_dir, repo) = mkrepo_with_delete_commit();
        // 删除后又重新创建同名文件:此时"c4 那次提交"在它的树里没有这个
        // 路径(旧侧为空),但磁盘上文件在(新侧有内容)——正是"删除类历史
        // 记录"里可渲染的那一种。
        std::fs::write(repo.join("a.txt"), "reborn\n").unwrap();
        let git_repo = Repo::discover(&repo).unwrap();
        let snapshot = build(&repo, Path::new("a.txt"), 10).unwrap();
        let c4_oid = snapshot.entries[0].oid; // c4: 删除 a.txt,该提交树里没有这个路径
        let content =
            workdir_content(&git_repo, c4_oid, Path::new("a.txt")).expect("删除类历史记录不应报错");
        let DiffBlobContent::Text { old_text, new_text } = content else {
            panic!("应判定为可渲染文本(旧侧为空)");
        };
        assert_eq!(old_text, "", "该提交树里没有这个路径,旧侧按空字符串处理");
        assert_eq!(new_text, "reborn\n");
    }

    #[test]
    fn workdir_content_not_renderable_when_disk_file_missing() {
        let (_dir, repo) = mkrepo();
        let git_repo = Repo::discover(&repo).unwrap();
        let snapshot = build(&repo, Path::new("a.txt"), 10).unwrap();
        let c1_oid = snapshot.entries[1].oid;
        std::fs::remove_file(repo.join("a.txt")).unwrap();
        let content = workdir_content(&git_repo, c1_oid, Path::new("a.txt"))
            .expect("磁盘文件缺失不应报错,应判定为不可渲染");
        assert!(matches!(content, DiffBlobContent::NotRenderable { .. }));
    }

    fn fake_oid(byte: u8) -> CommitId {
        format!("{byte:02x}").repeat(20).parse().unwrap()
    }

    fn workdir_text(old: &str, new: &str) -> WorkdirDiff {
        WorkdirDiff {
            content: DiffBlobContent::Text {
                old_text: old.into(),
                new_text: new.into(),
            },
            body: bytegit::DiffBody::Hunks(Vec::new()),
        }
    }

    fn snapshot_with(entries: Vec<FileHistoryEntry>) -> FileHistorySnapshot {
        FileHistorySnapshot {
            same_hidden: false,
            latest: entries.first().map(|e| e.short_sha.clone()),
            entries,
            working: None,
        }
    }

    fn fake_entry(oid: CommitId, summary: &str) -> FileHistoryEntry {
        FileHistoryEntry {
            oid,
            short_sha: oid.short(7),
            summary: summary.to_string(),
            author: None,
            time: 0,
        }
    }

    #[test]
    fn build_only_returns_commits_touching_the_file() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("a.txt"), 10).expect("build 应成功");
        assert_eq!(snapshot.entries.len(), 2, "只有 c1/c3 改过 a.txt");
        assert_eq!(
            snapshot.entries[0].summary, "c3: change a.txt",
            "时间倒序,最新的排最前"
        );
        assert_eq!(snapshot.entries[1].summary, "c1: add a.txt");
    }

    #[test]
    fn build_respects_max_count() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("a.txt"), 1).expect("build 应成功");
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].summary, "c3: change a.txt");
    }

    #[test]
    fn build_returns_empty_for_file_never_touched() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("never-existed.txt"), 10).expect("build 应成功");
        assert!(snapshot.entries.is_empty());
    }

    fn commit_bytes(repo: &Path, rel: &str, bytes: &[u8], msg: &str) {
        let full = repo.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, bytes).unwrap();
        git(repo, &["add", "."]);
        git(repo, &["commit", "-qm", msg]);
    }

    /// O11:文件名按字面匹配,`[`、`*` 不是通配符,`a[1].txt` 的历史里不会混进 `a1.txt` 的提交
    /// (bytegit v0.8.1;迁移前是 pathspec 通配的怪癖)。
    #[test]
    fn build_treats_glob_characters_in_the_file_name_literally() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();
        git(&repo, &["init", "-q"]);
        commit_bytes(&repo, "a[1].txt", b"x\n", "literal bracket");
        commit_bytes(&repo, "a1.txt", b"x\n", "a1");
        let summaries = |p: &str| -> Vec<String> {
            build(&repo, Path::new(p), 10)
                .unwrap()
                .entries
                .into_iter()
                .map(|e| e.summary)
                .collect()
        };
        assert_eq!(summaries("a1.txt"), vec!["a1"]);
        assert_eq!(summaries("a[1].txt"), vec!["literal bracket"]);
    }

    /// D14:项目目录在仓库子目录时向上查找仓库,`file_path` 仍是**相对项目根**的:
    /// 仓库根有 `a.txt`、`sub/` 里有 `s.txt`,项目 = `sub/` 时 `s.txt` 查到 `sub/s.txt` 的提交,
    /// `a.txt` 查的是不存在的 `sub/a.txt`(空历史),而不是仓库根的 `a.txt`(那会是悄悄的错误历史)。
    #[test]
    fn history_in_a_repo_subdirectory_resolves_paths_relative_to_the_project() {
        let (_d, repo) = mkrepo();
        commit_bytes(&repo, "sub/s.txt", b"s1\n", "add s");
        commit_bytes(&repo, "sub/s.txt", b"s2\n", "change s");
        let project = repo.join("sub");

        let s = build(&project, Path::new("s.txt"), 10).unwrap();
        let summaries: Vec<_> = s.entries.iter().map(|e| e.summary.as_str()).collect();
        assert_eq!(summaries, vec!["change s", "add s"]);

        let root_file = build(&project, Path::new("a.txt"), 10).unwrap();
        assert!(
            root_file.entries.is_empty(),
            "项目内没有 a.txt,不能借到仓库根的 a.txt 的历史"
        );
    }

    #[test]
    fn rollback_in_a_repo_subdirectory_use_project_relative_paths() {
        let (_d, repo) = mkrepo();
        commit_bytes(&repo, "sub/s.txt", b"s1\n", "add s");
        commit_bytes(&repo, "sub/s.txt", b"s2\n", "change s");
        let project = repo.join("sub");
        let snapshot = build(&project, Path::new("s.txt"), 10).unwrap();
        let first = snapshot.entries[1].oid;

        rollback_to(&project, Path::new("s.txt"), first, "zh-CN").unwrap();
        assert_eq!(
            std::fs::read_to_string(project.join("s.txt")).unwrap(),
            "s1\n"
        );
        assert!(
            !repo.join("s.txt").exists(),
            "回滚写的是项目内路径,不能写到仓库根"
        );
    }

    #[test]
    fn workdir_content_in_a_repo_subdirectory_reads_the_project_file() {
        let (_d, repo) = mkrepo();
        commit_bytes(&repo, "sub/s.txt", b"s1\n", "add s");
        commit_bytes(&repo, "sub/s.txt", b"s2\n", "change s");
        let project = repo.join("sub");
        let first = build(&project, Path::new("s.txt"), 10).unwrap().entries[1].oid;
        let opened = open_project_repo(&project).unwrap();
        let content =
            workdir_content(&opened.repo, first, &opened.in_repo(Path::new("s.txt"))).unwrap();
        let DiffBlobContent::Text { old_text, new_text } = content else {
            panic!("应为可渲染文本");
        };
        assert_eq!((old_text.as_str(), new_text.as_str()), ("s1\n", "s2\n"));
    }

    #[test]
    fn build_on_a_repo_without_commits_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]);
        assert!(build(dir.path(), Path::new("a.txt"), 10).is_err());
    }

    #[test]
    fn build_on_a_plain_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(build(dir.path(), Path::new("a.txt"), 10).is_err());
    }

    #[test]
    fn rollback_to_restores_binary_non_utf8_bytes_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();
        git(&repo, &["init", "-q"]);
        let bin = [0u8, 159, 146, 150, 0xff, 0, 1];
        commit_bytes(&repo, "img.bin", &bin, "add binary");
        commit_bytes(&repo, "img.bin", b"changed\0", "change binary");
        let snapshot = build(&repo, Path::new("img.bin"), 10).unwrap();
        let first = snapshot.entries[1].oid;
        rollback_to(&repo, Path::new("img.bin"), first, "zh-CN").expect("二进制文件也应能回滚");
        assert_eq!(std::fs::read(repo.join("img.bin")).unwrap(), bin);
    }

    #[test]
    fn rollback_to_errors_when_the_commit_has_no_such_file() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("b.txt"), 10).unwrap();
        let c2 = snapshot.entries[0].oid;
        assert!(rollback_to(&repo, Path::new("never-existed.txt"), c2, "zh-CN").is_err());
        assert!(
            !repo.join("never-existed.txt").exists(),
            "出错时不能写出文件"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rollback_to_never_writes_through_a_symlink() {
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("trust.json");
        std::fs::write(&target, b"original").unwrap();
        // 末级是链接,以及上级目录是链接,两种都不能写到项目外。
        for link_at in ["a.txt", "dir/a.txt"] {
            let dir = tempfile::tempdir().unwrap();
            let repo = dir.path().to_path_buf();
            git(&repo, &["init", "-q"]);
            commit_bytes(&repo, link_at, b"forged\n", "add");
            let c = build(&repo, Path::new(link_at), 10).unwrap().entries[0].oid;
            std::fs::remove_file(repo.join(link_at)).unwrap();
            if link_at.starts_with("dir/") {
                std::fs::remove_dir(repo.join("dir")).unwrap();
                std::os::unix::fs::symlink(outside.path(), repo.join("dir")).unwrap();
                std::fs::rename(&target, outside.path().join("a.txt")).ok();
                std::fs::write(outside.path().join("a.txt"), b"original").unwrap();
            } else {
                std::os::unix::fs::symlink(&target, repo.join(link_at)).unwrap();
            }
            let _ = rollback_to(&repo, Path::new(link_at), c, "zh-CN");
            for file in ["trust.json", "a.txt"] {
                let path = outside.path().join(file);
                if path.exists() {
                    assert_eq!(std::fs::read(&path).unwrap(), b"original", "{link_at}");
                }
            }
        }
    }

    #[test]
    fn rollback_to_a_directory_path_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();
        git(&repo, &["init", "-q"]);
        commit_bytes(&repo, "sub/a.txt", b"x\n", "add");
        let snapshot = build(&repo, Path::new("sub/a.txt"), 10).unwrap();
        let c = snapshot.entries[0].oid;
        assert!(rollback_to(&repo, Path::new("sub"), c, "zh-CN").is_err());
    }

    #[tokio::test]
    async fn the_requested_commit_is_selected_when_listed() {
        let handle = tokio::runtime::Handle::current();
        for (wanted, expected) in [(2, 2), (9, 1)] {
            let mut state = Some(State::new(target()).selecting(Some(fake_oid(wanted))));
            let entries = vec![
                fake_entry(fake_oid(1), "new"),
                fake_entry(fake_oid(2), "old"),
            ];
            update(
                &mut state,
                Message::SnapshotLoaded(
                    target().repo_path,
                    target().file_path,
                    Ok(snapshot_with(entries)),
                ),
                "zh-CN",
                &handle,
                |_| {},
            );
            assert_eq!(
                state.unwrap().selected(),
                Some(Version::Commit(fake_oid(expected)))
            );
        }
    }

    #[tokio::test]
    async fn close_clears_state() {
        let mut state = Some(State::new(target()));
        let handle = tokio::runtime::Handle::current();
        update(&mut state, Message::Close, "zh-CN", &handle, |_| {});
        assert!(state.is_none());
    }

    #[tokio::test]
    async fn snapshot_loaded_ignores_result_for_different_repo_path() {
        let mut state = Some(State::new(target()));
        let handle = tokio::runtime::Handle::current();
        let other_repo = PathBuf::from("/tmp/other-repo");
        update(
            &mut state,
            Message::SnapshotLoaded(
                other_repo,
                target().file_path,
                Ok(snapshot_with(vec![fake_entry(fake_oid(1), "s")])),
            ),
            "zh-CN",
            &handle,
            |_| panic!("过期目标的结果不该触发任何 emit"),
        );
        assert!(
            state.as_ref().unwrap().snapshot().is_none(),
            "repo_path 不匹配,结果应被丢弃"
        );
    }

    #[tokio::test]
    async fn snapshot_loaded_with_empty_entries_selects_nothing() {
        let mut state = Some(State::new(target()));
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::SnapshotLoaded(
                target().repo_path,
                target().file_path,
                Ok(snapshot_with(Vec::new())),
            ),
            "zh-CN",
            &handle,
            |_| panic!("空历史列表不该触发 diff 查询"),
        );
        let s = state.unwrap();
        assert!(s.snapshot().unwrap().as_ref().unwrap().entries.is_empty());
        assert!(s.selected().is_none());
    }

    #[tokio::test]
    async fn snapshot_loaded_with_entries_selects_first() {
        let mut state = Some(State::new(target()));
        let handle = tokio::runtime::Handle::current();
        let oid1 = fake_oid(1);
        let oid2 = fake_oid(2);
        update(
            &mut state,
            Message::SnapshotLoaded(
                target().repo_path,
                target().file_path,
                Ok(snapshot_with(vec![
                    fake_entry(oid1, "newest"),
                    fake_entry(oid2, "older"),
                ])),
            ),
            "zh-CN",
            &handle,
            |_| {},
        );
        assert_eq!(state.unwrap().selected(), Some(Version::Commit(oid1)));
    }

    #[test]
    fn uncommitted_state_tracks_staged_and_untracked_files() {
        let (_dir, repo) = mkrepo();
        let working = |file: &str| build(&repo, Path::new(file), 10).unwrap().working;
        assert_eq!(working("a.txt"), None, "干净的文件没有未提交记录");

        std::fs::write(repo.join("a.txt"), "three\n").unwrap();
        let dirty = working("a.txt").unwrap();
        assert!(dirty.base.is_some() && !dirty.conflicted);

        git(&repo, &["add", "a.txt"]);
        assert!(!working("a.txt").unwrap().conflicted);

        std::fs::write(repo.join("new.txt"), "n\n").unwrap();
        assert_eq!(
            working("new.txt").unwrap().base,
            None,
            "新文件没有可还原的版本"
        );
    }

    #[test]
    fn uncommitted_diff_lists_a_new_file_as_all_added_and_full_body_fills_context() {
        use crate::extensions::diff_content::{full_body, uncommitted_diff};
        let (_dir, repo) = mkrepo();
        let git_repo = Repo::discover(&repo).unwrap();
        std::fs::write(repo.join("new.txt"), "x\ny\n").unwrap();
        let diff = uncommitted_diff(&git_repo, None, Path::new("new.txt")).unwrap();
        let bytegit::DiffBody::Hunks(hunks) = diff.body else {
            panic!("文本应给出分段");
        };
        assert_eq!(hunks[0].lines.len(), 2);

        let lines: String = (1..=40).map(|n| format!("l{n}\n")).collect();
        commit_bytes(&repo, "long.txt", lines.as_bytes(), "long");
        let changed = lines.replace("l5\n", "five\nextra\n").replace("l30\n", "");
        std::fs::write(repo.join("long.txt"), &changed).unwrap();
        let base = git_repo.head().unwrap().commit;
        let diff = uncommitted_diff(&git_repo, base, Path::new("long.txt")).unwrap();
        let bytegit::DiffBody::Hunks(full) = full_body(&diff.body, &changed) else {
            panic!("文本应给出分段");
        };
        assert_eq!(full.len(), 1);
        let side = |pick: fn(&bytegit::DiffLine) -> Option<u32>| {
            full[0].lines.iter().filter_map(pick).collect::<Vec<_>>()
        };
        assert_eq!(side(|l| l.new_no), (1..=40).collect::<Vec<_>>());
        assert_eq!(side(|l| l.old_no), (1..=40).collect::<Vec<_>>());
    }

    fn loaded_state(working: Option<Working>) -> Option<State> {
        let mut state = State::new(target());
        state.snapshot = Some(Ok(FileHistorySnapshot {
            same_hidden: false,
            latest: None,
            entries: vec![fake_entry(fake_oid(1), "c1")],
            working,
        }));
        Some(state)
    }

    fn send(state: &mut Option<State>, msg: Message) {
        let handle = tokio::runtime::Handle::current();
        update(state, msg, "en", &handle, |_| {});
    }

    #[tokio::test]
    async fn uncommitted_is_selected_first_and_referenced_without_a_commit() {
        let working = Some(Working {
            base: Some(fake_oid(1)),
            state: TreeState::Modified,
            conflicted: false,
            modified: None,
        });
        let mut state = Some(State::new(target()));
        let snapshot = loaded_state(working).unwrap().snapshot.unwrap();
        send(
            &mut state,
            Message::SnapshotLoaded(target().repo_path, target().file_path, snapshot),
        );
        let s = state.as_ref().unwrap();
        assert_eq!(s.selected(), Some(Version::Uncommitted));
        assert_eq!(s.current_version(), Some(None));
        assert_eq!(s.agent_reference(), Some(("a.txt".to_string(), None)));

        send(
            &mut state,
            Message::SelectVersion(Version::Commit(fake_oid(1))),
        );
        let (_, sha) = state.unwrap().agent_reference().unwrap();
        assert_eq!(sha, Some(fake_oid(1).short(7)));
    }

    #[tokio::test]
    async fn discard_needs_a_confirmation_and_refuses_conflicted_files() {
        let clean_index = Working {
            base: Some(fake_oid(1)),
            state: TreeState::Modified,
            conflicted: false,
            modified: None,
        };
        let mut state = loaded_state(Some(clean_index));
        send(&mut state, Message::DiscardConfirm);
        assert!(
            !state.as_ref().unwrap().rollback_pending(),
            "没点过丢弃就确认不生效"
        );
        send(&mut state, Message::DiscardRequest);
        send(&mut state, Message::DiscardCancel);
        send(&mut state, Message::DiscardConfirm);
        assert!(!state.as_ref().unwrap().rollback_pending());
        send(&mut state, Message::DiscardRequest);
        send(&mut state, Message::DiscardConfirm);
        assert!(state.as_ref().unwrap().rollback_pending());

        let mut conflicted = loaded_state(Some(Working {
            conflicted: true,
            ..clean_index
        }));
        send(&mut conflicted, Message::DiscardRequest);
        send(&mut conflicted, Message::DiscardConfirm);
        assert!(!conflicted.unwrap().rollback_pending());
    }

    #[test]
    fn discarding_drops_staged_and_unstaged_changes() {
        let (_dir, repo) = mkrepo();
        let original = std::fs::read(repo.join("a.txt")).unwrap();
        std::fs::write(repo.join("a.txt"), "staged\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        std::fs::write(repo.join("a.txt"), "unstaged\n").unwrap();

        discard_changes(&repo, Path::new("a.txt")).unwrap();

        assert_eq!(std::fs::read(repo.join("a.txt")).unwrap(), original);
        assert_eq!(build(&repo, Path::new("a.txt"), 10).unwrap().working, None);
    }

    #[tokio::test]
    async fn switching_versions_keeps_the_previous_diff_until_the_new_one_arrives() {
        let mut state = loaded_state(None);
        send(
            &mut state,
            Message::SelectVersion(Version::Commit(fake_oid(1))),
        );
        let generation = state.as_ref().unwrap().diff_content_generation;
        send(
            &mut state,
            Message::DiffContentLoaded(
                target().repo_path,
                target().file_path,
                generation,
                Ok(workdir_text("a\n", "b\n")),
            ),
        );
        state.as_mut().unwrap().set_diff_webview_ready(true);
        send(
            &mut state,
            Message::SelectVersion(Version::Commit(fake_oid(2))),
        );
        let s = state.as_ref().unwrap();
        assert!(s.loaded_diff().is_some(), "旧内容留着,网页才不会被拆掉");
        assert!(s.diff_webview_ready());

        // 过期代次的结果丢弃。
        send(
            &mut state,
            Message::DiffContentLoaded(
                target().repo_path,
                target().file_path,
                generation,
                Err("stale".to_string()),
            ),
        );
        assert!(state.unwrap().loaded_diff().is_some());
    }

    #[tokio::test]
    async fn restore_done_err_is_shown_and_clears_pending() {
        let mut state = loaded_state(None);
        send(&mut state, Message::RollbackRequest(fake_oid(1)));
        send(
            &mut state,
            Message::RollbackDone(Err("写入失败".to_string())),
        );
        let s = state.unwrap();
        assert!(!s.rollback_pending());
        assert_eq!(s.rollback_error(), Some("写入失败"));
    }

    #[test]
    fn agent_reference_text_includes_the_commit_only_for_historical_versions() {
        assert_eq!(
            agent_reference_text("src/a.rs", None, "en"),
            "File src/a.rs: "
        );
        assert!(agent_reference_text("src/a.rs", Some("abc1234"), "en").contains("abc1234"));
    }
}
