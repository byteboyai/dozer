//! 单个文件的历史提交对比:右键 Files 面板文件行"查看此文件历史"弹窗的
//! 数据层。跟 `git_log.rs` 的区别是那边是"整个仓库的提交图",这里是
//! "只关心一个文件路径,且要跟*当前工作目录实时内容*比较,不是跟某个
//! commit 的父提交比较"。见
//! `docs/superpowers/specs/2026-09-17-file-history-popup-design.md`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bytegit::{CommitId, LogOptions};

use crate::extensions::diff_content::{
    DiffBlobContent, WorkdirDiff, open_project_repo, workdir_diff,
};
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
    pub entries: Vec<FileHistoryEntry>,
}

/// `build()` 没有显式指定 `max_count` 时的默认窗口,同
/// `git_log::DEFAULT_MAX_COMMITS` 的量级(见该常量文档)。
pub const DEFAULT_MAX_COUNT: usize = 200;

/// `diff_against_current()` patch 文本的字符数上限,超过就截断——同
/// `git_log.rs::MAX_PATCH_CHARS` 的理由(大 diff 一次性喂给 `text()` widget
/// 排版,布局开销肉眼可见),量级也保持一致。
const MAX_PATCH_CHARS: usize = 20_000;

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

/// 当前已加载、给 CodeMirror diff webview 用的内容——`oid` 是加载时的选中
/// 版本快照,新结果落地前先核对还对不对得上"现在真正选中的",不对就丢弃
/// (同 `DiffLoaded` 的 target 核对手法,但这里额外要核对 `oid` 本身,因为
/// `DiffLoaded`/`DiffContentLoaded` 都只按 `(repo_path, file_path)` 核对
/// 目标,不看 `oid`——两条并行的加载各自要自己的 oid 匹配)。
#[derive(Debug, Clone)]
pub struct LoadedDiff {
    pub oid: CommitId,
    pub content: DiffBlobContent,
    /// 网页 diff(git-commit-content)直接消费的结构化 hunk:当前工作区文件
    /// vs 选中版本的旧/新行号与增删标记。
    pub body: bytegit::DiffBody,
}

/// 弹窗全部状态。整体以 `Option<State>` 挂在顶层 `App`(同
/// `project_link_menu` 的既有模式)——`None` 表示弹窗未打开。
#[derive(Default)]
pub struct State {
    target: Option<FileHistoryTarget>,
    snapshot: Option<Result<FileHistorySnapshot, String>>,
    selected: Option<CommitId>,
    /// 已经查过的 commit 各自的 diff 结果,按 oid 缓存,来回切换选中项不用
    /// 重复计算。
    diff_cache: HashMap<CommitId, Result<String, String>>,
    rollback_pending: Option<CommitId>,
    rollback_error: Option<String>,
    /// 当前选中版本已加载的 diff 内容(CodeMirror webview 用),与
    /// `diff_cache`(patch 文本,给 `colored_diff_lines` 用)并存。
    loaded_diff: Option<LoadedDiff>,
    /// 当前挂载的 diff webview 是否已确认 `ready`。`loaded_diff` 被清空时
    /// (换选中 / 回滚成功)连带置回 false——webview 即将因内容不可渲染或
    /// 即将重新加载而可能被摘掉/换绑,旧的 ready 状态不能带到下一份内容。
    diff_webview_ready: bool,
    /// 最近一次**确认送达** webview 的内容对应的 `oid`。跟 `loaded_diff`
    /// 的 `oid` 不一致就还需要再推一次。
    diff_sent_for: Option<CommitId>,
    /// 每次发出 `spawn_diff_content` 就自增一代。`DiffContentLoaded` 携带
    /// 发起时的这个值,落地前核对是否仍是最新一代——只按 `(repo_path,
    /// file_path, oid)` 核对不够:`SelectCommit` 选中提交 X 后又快速
    /// `RollbackDone` 成功,两条加载都是对同一个 `oid` X 发起的,各自独立
    /// `spawn_blocking`,完成顺序不保证跟发起顺序一致——回滚前发起的那条
    /// 可能在回滚后发起的那条落地之后才回来,若只看 `oid` 匹配就会用回滚前
    /// (磁盘内容已变)的过期结果覆盖刚落地的新结果。
    diff_content_generation: u64,
    /// 打开时想直接选中的提交(从提交详情打开);不在列表里就选第一条。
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

    /// 目标只读访问器:作为 `State` 的公开接口被 plan 定义,当前 view/update
    /// 内部直接读私有字段。
    pub fn target(&self) -> Option<&FileHistoryTarget> {
        self.target.as_ref()
    }

    pub fn snapshot(&self) -> Option<&Result<FileHistorySnapshot, String>> {
        self.snapshot.as_ref()
    }

    pub fn selected(&self) -> Option<CommitId> {
        self.selected
    }

    pub fn diff_for(&self, oid: CommitId) -> Option<&Result<String, String>> {
        self.diff_cache.get(&oid)
    }

    pub fn loaded_diff(&self) -> Option<&LoadedDiff> {
        self.loaded_diff.as_ref()
    }

    pub fn diff_webview_ready(&self) -> bool {
        self.diff_webview_ready
    }

    pub fn diff_sent_for(&self) -> Option<CommitId> {
        self.diff_sent_for
    }

    /// 当前加载代次(也作为网页载荷的单调 revision)。
    pub fn diff_content_generation(&self) -> u64 {
        self.diff_content_generation
    }

    pub(crate) fn set_diff_sent_for(&mut self, oid: CommitId) {
        self.diff_sent_for = Some(oid);
    }

    pub(crate) fn set_diff_webview_ready(&mut self, ready: bool) {
        self.diff_webview_ready = ready;
        if ready {
            self.diff_sent_for = None; // 强制下一帧重发一次当前内容。
        }
    }

    pub fn rollback_pending(&self) -> Option<CommitId> {
        self.rollback_pending
    }

    pub fn rollback_error(&self) -> Option<&str> {
        self.rollback_error.as_deref()
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    Close,
    /// `(repo_path, file_path)` 用于核对结果落地时是不是仍是当前目标
    /// (弹窗打开期间项目被切走/关闭时,过期结果直接丢弃)。
    SnapshotLoaded(PathBuf, PathBuf, Result<FileHistorySnapshot, String>),
    SelectCommit(CommitId),
    /// `(repo_path, file_path)` 同 `SnapshotLoaded`——目标已切换(弹窗关了
    /// 又对另一个文件重开)时丢弃过期结果,不能只按 `oid` 判断:两个不同
    /// 文件的历史列表完全可能包含同一个 commit(比如一次全仓格式化提交),
    /// 若不核对目标,晚到达的旧文件 diff 会被错插进新文件的缓存里。
    DiffLoaded(PathBuf, PathBuf, CommitId, Result<String, String>),
    /// 选中版本的 blob/磁盘内容异步加载完成(CodeMirror 用,跟
    /// `DiffLoaded`——patch 文本、给 `colored_diff_lines` 用——并行、各自
    /// 独立缓存)。`(PathBuf, PathBuf)` 同 `DiffLoaded` 的目标核对手法;
    /// 第四个 `u64` 是发起时的 `diff_content_generation` 快照,见该字段
    /// 文档——同一个 `oid` 可能被两条不同代的加载各自请求过一次(选中后
    /// 又快速回滚),只有跟当前代匹配的结果才落地。
    DiffContentLoaded(PathBuf, PathBuf, CommitId, u64, Result<WorkdirDiff, String>),
    /// 网页 diff(git-commit-content 页面)初始化完成,可以推送内容了。
    DiffWebviewReady,
    RollbackRequest(CommitId),
    RollbackDone(CommitId, Result<(), String>),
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
    // 一个消息可能同时触发"patch 文本"和"CodeMirror 内容"两条异步加载,
    // 各要一份 `emit`;`emit` 本身不是 `Clone`,包一层 `Arc` 让两条
    // `spawn_blocking` 各自的 async 块都能持有一份引用计数。
    let emit = std::sync::Arc::new(emit);
    match msg {
        Message::Close => {
            *state = None;
        }
        Message::SnapshotLoaded(repo_path, file_path, result) => {
            let Some(s) = state else { return };
            let Some(target) = &s.target else { return };
            if target.repo_path != repo_path || target.file_path != file_path {
                return; // 已经不是当前目标(项目已切换/弹窗已重开),丢弃。
            }
            let preferred = s.preferred.take();
            let first_oid = match &result {
                Ok(snapshot) => snapshot
                    .entries
                    .iter()
                    .find(|e| Some(e.oid) == preferred)
                    .or_else(|| snapshot.entries.first())
                    .map(|e| e.oid),
                Err(_) => None,
            };
            s.snapshot = Some(result);
            if let Some(oid) = first_oid {
                s.selected = Some(oid);
                s.diff_content_generation += 1;
                let generation = s.diff_content_generation;
                let target = s.target.as_ref().expect("刚核对过 target 非空");
                spawn_diff(target, oid, locale, handle, &emit);
                spawn_diff_content(target, oid, generation, locale, handle, &emit);
            }
        }
        Message::SelectCommit(oid) => {
            let Some(s) = state else { return };
            s.selected = Some(oid);
            s.loaded_diff = None;
            s.diff_webview_ready = false;
            s.diff_sent_for = None;
            s.diff_content_generation += 1;
            let generation = s.diff_content_generation;
            if !s.diff_cache.contains_key(&oid)
                && let Some(target) = &s.target
            {
                spawn_diff(target, oid, locale, handle, &emit);
            }
            if let Some(target) = &s.target {
                spawn_diff_content(target, oid, generation, locale, handle, &emit);
            }
        }
        Message::DiffLoaded(repo_path, file_path, oid, result) => {
            let Some(s) = state else { return };
            let Some(target) = &s.target else { return };
            if target.repo_path != repo_path || target.file_path != file_path {
                return; // 已经不是当前目标,丢弃(见上面 `DiffLoaded` 文档)。
            }
            s.diff_cache.insert(oid, result);
        }
        Message::DiffContentLoaded(repo_path, file_path, oid, generation, result) => {
            let Some(s) = state else { return };
            let Some(target) = &s.target else { return };
            if target.repo_path != repo_path || target.file_path != file_path {
                return; // 目标已切换,丢弃(同 DiffLoaded)。
            }
            if s.selected != Some(oid) {
                return; // 用户已经切到别的版本,这是一条迟到的结果。
            }
            if generation != s.diff_content_generation {
                return; // 有更新一代的加载已经发出(比如快速回滚),这条结果已经过期。
            }
            match result {
                Ok(diff) => {
                    s.loaded_diff = Some(LoadedDiff {
                        oid,
                        content: diff.content,
                        body: diff.body,
                    });
                }
                Err(_) => {
                    s.loaded_diff = None;
                    // 同 git_log 的等价分支:内容不可用意味着 webview 即将
                    // 被判定为不需要而摘掉,旧的"已 ready"/"已送达"状态
                    // 不能带到下一次成功加载后重新挂载的新实例上。
                    s.diff_webview_ready = false;
                    s.diff_sent_for = None;
                }
            }
        }
        Message::DiffWebviewReady => {
            if let Some(s) = state {
                s.set_diff_webview_ready(true);
            }
        }
        Message::RollbackRequest(oid) => {
            let Some(s) = state else { return };
            let Some(target) = &s.target else { return };
            s.rollback_pending = Some(oid);
            s.rollback_error = None;
            let repo_path = target.repo_path.clone();
            let file_path = target.file_path.clone();
            let locale = locale.to_owned();
            handle.spawn(async move {
                let repo_path2 = repo_path.clone();
                let file_path2 = file_path.clone();
                let locale_task = locale.clone();
                let result = tokio::task::spawn_blocking(move || {
                    rollback_to(&repo_path2, &file_path2, oid, &locale_task)
                })
                .await
                .unwrap_or_else(|e| {
                    Err(crate::i18n::host_text_args(
                        "file_history.rollback_task_failed",
                        "Rollback task failed: {error}",
                        &locale,
                        &[("error", &e.to_string())],
                    ))
                });
                emit(Message::RollbackDone(oid, result));
            });
        }
        Message::RollbackDone(_oid, result) => {
            let Some(s) = state else { return };
            s.rollback_pending = None;
            match result {
                Ok(()) => {
                    // 回滚改的是整个工作区文件的实时内容,之前缓存的所有
                    // diff(都是"某提交 vs 回滚前的工作区内容")全部失效,
                    // 不能只清掉被回滚到的这一个 oid。
                    s.diff_cache.clear();
                    s.loaded_diff = None;
                    s.diff_webview_ready = false;
                    s.diff_sent_for = None;
                    s.diff_content_generation += 1;
                    let generation = s.diff_content_generation;
                    if let Some(target) = &s.target
                        && let Some(selected) = s.selected
                    {
                        spawn_diff(target, selected, locale, handle, &emit);
                        spawn_diff_content(target, selected, generation, locale, handle, &emit);
                    }
                }
                Err(err) => {
                    s.rollback_error = Some(err);
                }
            }
        }
    }
}

fn spawn_diff<E>(
    target: &FileHistoryTarget,
    oid: CommitId,
    locale: &str,
    handle: &tokio::runtime::Handle,
    emit: &std::sync::Arc<E>,
) where
    E: Fn(Message) + Send + Sync + 'static,
{
    let repo_path = target.repo_path.clone();
    let file_path = target.file_path.clone();
    let locale = locale.to_owned();
    let emit = emit.clone();
    handle.spawn(async move {
        let repo_path2 = repo_path.clone();
        let file_path2 = file_path.clone();
        let result = tokio::task::spawn_blocking(move || {
            diff_against_current(&repo_path2, &file_path2, oid)
        })
        .await
        .unwrap_or_else(|e| {
            Err(crate::i18n::host_text_args(
                "file_history.diff_task_failed",
                "Diff load task failed: {error}",
                &locale,
                &[("error", &e.to_string())],
            ))
        });
        emit(Message::DiffLoaded(repo_path, file_path, oid, result));
    });
}

fn spawn_diff_content<E>(
    target: &FileHistoryTarget,
    oid: CommitId,
    generation: u64,
    locale: &str,
    handle: &tokio::runtime::Handle,
    emit: &std::sync::Arc<E>,
) where
    E: Fn(Message) + Send + Sync + 'static,
{
    let repo_path = target.repo_path.clone();
    let file_path = target.file_path.clone();
    let locale = locale.to_owned();
    let emit = emit.clone();
    handle.spawn(async move {
        let repo_path2 = repo_path.clone();
        let file_path2 = file_path.clone();
        let result = tokio::task::spawn_blocking(move || {
            let project = open_project_repo(&repo_path2)?;
            workdir_diff(&project.repo, oid, &project.in_repo(&file_path2))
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
            repo_path, file_path, oid, generation, result,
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
pub fn build(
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
        .collect();
    Ok(FileHistorySnapshot { entries })
}

/// `SystemTime` → Unix 秒;早于 1970 的时间戳为负数。
fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// `id` 对应提交的树 vs *当前工作目录*的这一个文件的 unified patch(含未提交改动)。
/// 两边内容相同时返回空字符串;超过 [`MAX_PATCH_CHARS`] 截断并追加一行提示。
pub fn diff_against_current(
    repo_path: &Path,
    file_path: &Path,
    id: CommitId,
) -> Result<String, String> {
    let project = open_project_repo(repo_path)?;
    let patch = project
        .repo
        .workdir_patch_limited(
            id,
            &project.in_repo(file_path),
            &bytegit::PatchOptions {
                max_output_bytes: MAX_PATCH_CHARS,
                ..bytegit::PatchOptions::default()
            },
        )
        .map_err(|e| e.message().to_string())?;
    if patch.input_limited {
        return Ok("… 文件过大,未生成 diff\n".to_string());
    }
    let mut text = patch.text;
    if patch.truncated {
        text.push_str("\n… diff 过长,已截断显示\n");
    }
    Ok(text)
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

/// 取文件「上一版本」对应的提交——供文件树右键菜单「回滚」一键还原用。定义:最近一次
/// 修改该文件的提交(HEAD 版本)之前的那个版本;若该文件在整个仓库历史里只有一次提交
/// (没有更早的版本),回落到那唯一一次提交(等价于把工作区还原到最近一次提交、丢弃
/// 未提交改动);文件不在 git 跟踪内(历史为空)则返回 `None`。
pub fn previous_commit(repo_path: &Path, file_path: &Path) -> Result<Option<CommitId>, String> {
    let project = open_project_repo(repo_path)?;
    project
        .repo
        .previous_version(&project.in_repo(file_path))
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
pub(crate) const SECTION_SPACING: f32 = 8.0;

/// 标题行固定高度(含关闭按钮的默认内边距)。
pub(crate) fn title_row_height() -> f32 {
    (byteui::theme::font::subtitle() as f32 * 1.2).max(byteui::theme::icon_size::row()) + 10.0
}

/// 「当前 vs 版本 + 回滚按钮」这一行的固定高度(含按钮上下内边距)。
pub(crate) fn header_row_height() -> f32 {
    byteui::theme::font::label() as f32 * 1.2 + 12.0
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

    let body = row![
        container(commit_list_view(state, locale))
            .width(Length::Fixed(LIST_WIDTH))
            .height(Length::Fill),
        diff_area_view(state, locale),
    ]
    .spacing(ROW_SPACING)
    .height(Length::Fill);

    container(column![title, body].spacing(ROW_SPACING))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(CARD_PADDING)
        .style(byteui::feedback::dialog::card_style)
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
    if entries.is_empty() {
        return container(
            text(crate::i18n::host_text(
                "file_history.no_commits",
                "No commits for this file",
                locale,
            ))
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
    for entry in entries {
        let is_selected = state.selected() == Some(entry.oid);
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
        let time_line = text(format_commit_time(entry.time))
            .size(byteui::theme::font::caption_sm())
            .color(byteui::theme::color::current().dim);
        let label = column![line1, summary_line, time_line].spacing(4);
        let row_btn = button(label)
            .padding(10)
            .on_press(Message::SelectCommit(entry.oid))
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
    let Some(oid) = state.selected() else {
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

    let header = row![
        text(crate::i18n::host_text_args(
            "file_history.current_vs",
            "Current vs {sha}",
            locale,
            &[("sha", &short_sha_of(state, oid))],
        ))
        .size(byteui::theme::font::label())
        .color(byteui::theme::color::current().cream),
        iced_widget::space::horizontal(),
        rollback_button(state, oid, locale),
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center)
    .height(Length::Fixed(header_row_height()));

    let content: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> = match state
        .loaded_diff()
    {
        Some(loaded)
            if loaded.oid == oid && matches!(loaded.content, DiffBlobContent::Text { .. }) =>
        {
            // CodeMirror 常开:留一块空区域给 Task 3 挂的 webview 合成
            // (同 git-log-diff 计划 Task 7 的手法)。
            container(iced_widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        }
        Some(loaded) if loaded.oid == oid => {
            // 已加载但判定不可渲染(二进制/超限/磁盘文件缺失)。
            container(
                    text(crate::i18n::host_text(
                        "file_history.unrenderable",
                        "(Binary file, over the size limit, or the on-disk file is missing; preview unavailable)",
                        locale,
                    ))
                    .size(byteui::theme::font::caption())
                        .color(byteui::theme::color::current().dim),
                )
                .padding(8)
                .into()
        }
        _ => match state.diff_for(oid) {
            None => container(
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
                    .color(byteui::theme::color::current().dim),
                ]
                .spacing(6)
                .align_x(iced_widget::core::Alignment::Center),
            )
            .padding(8)
            .into(),
            Some(Err(err)) => container(
                text(err.clone())
                    .size(byteui::theme::font::caption())
                    .color(byteui::theme::color::current().red),
            )
            .padding(8)
            .into(),
            Some(Ok(patch)) if patch.is_empty() => container(
                text(crate::i18n::host_text(
                    "file_history.content_same",
                    "Identical content",
                    locale,
                ))
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().dim),
            )
            .padding(8)
            .into(),
            Some(Ok(patch)) => {
                scrollable(crate::extensions::diff_render::colored_diff_lines(patch))
                    .direction(scrollable::Direction::Vertical(
                        byteui::interaction::scrollbar::scrollbar(),
                    ))
                    .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            }
        },
    };

    let mut col = column![header, content]
        .spacing(SECTION_SPACING)
        .width(Length::Fill)
        .height(Length::Fill);
    if let Some(err) = state.rollback_error() {
        col = col.push(
            text(crate::i18n::host_text_args(
                "file_history.rollback_failed",
                "Rollback failed: {error}",
                locale,
                &[("error", err)],
            ))
            .size(byteui::theme::font::caption())
            .color(byteui::theme::color::current().red),
        );
    }
    col.into()
}

fn rollback_button<'a>(
    state: &'a State,
    oid: CommitId,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let disabled = state.rollback_pending().is_some();
    button(
        text(crate::i18n::host_text(
            "file_history.rollback",
            "Roll back",
            locale,
        ))
        .size(byteui::theme::font::label())
        .color(byteui::theme::color::current().cream),
    )
    .on_press_maybe((!disabled).then_some(Message::RollbackRequest(oid)))
    .padding([4, 10])
    .style(byteui::feedback::dialog::action_button_style(
        byteui::theme::color::current().cream,
    ))
    .into()
}

fn short_sha_of(state: &State, oid: CommitId) -> String {
    state
        .snapshot()
        .and_then(|r| r.as_ref().ok())
        .and_then(|s| s.entries.iter().find(|e| e.oid == oid))
        .map(|e| e.short_sha.clone())
        .unwrap_or_else(|| oid.short(7))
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

    fn fake_loaded_diff(oid: CommitId, old: &str, new: &str) -> LoadedDiff {
        LoadedDiff {
            oid,
            content: DiffBlobContent::Text {
                old_text: old.into(),
                new_text: new.into(),
            },
            body: bytegit::DiffBody::Hunks(Vec::new()),
        }
    }

    fn snapshot_with(entries: Vec<FileHistoryEntry>) -> FileHistorySnapshot {
        FileHistorySnapshot { entries }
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

    #[test]
    fn diff_against_current_empty_when_content_matches_historical_version() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("a.txt"), 10).unwrap();
        let c1_oid = snapshot.entries[1].oid; // c1: a.txt == "one\n"
        // 手动把磁盘内容改回 c1 时的样子,不提交——`diff_against_current`
        // 读的是磁盘实时内容,不是 HEAD。
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        let patch = diff_against_current(&repo, Path::new("a.txt"), c1_oid).unwrap();
        assert!(patch.is_empty(), "内容相同应返回空 patch: {patch:?}");
    }

    #[test]
    fn diff_against_current_shows_changes_when_content_differs() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("a.txt"), 10).unwrap();
        let c1_oid = snapshot.entries[1].oid; // c1: a.txt == "one\n"
        // 当前磁盘内容是 c3 之后的 "two\n",跟 c1 的 "one\n" 不同。
        let patch = diff_against_current(&repo, Path::new("a.txt"), c1_oid).unwrap();
        assert!(patch.contains("-one"), "应包含删除旧行: {patch:?}");
        assert!(patch.contains("+two"), "应包含新增行: {patch:?}");
    }

    #[test]
    fn rollback_to_writes_historical_bytes_to_disk() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("a.txt"), 10).unwrap();
        let c1_oid = snapshot.entries[1].oid; // c1: a.txt == "one\n"
        rollback_to(&repo, Path::new("a.txt"), c1_oid, "zh-CN").expect("回滚应成功");
        let content = std::fs::read_to_string(repo.join("a.txt")).unwrap();
        assert_eq!(content, "one\n", "回滚后磁盘内容应变回 c1 时的字节");
    }

    #[test]
    fn rollback_to_then_diff_against_current_is_empty() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("a.txt"), 10).unwrap();
        let c1_oid = snapshot.entries[1].oid;
        rollback_to(&repo, Path::new("a.txt"), c1_oid, "zh-CN").unwrap();
        let patch = diff_against_current(&repo, Path::new("a.txt"), c1_oid).unwrap();
        assert!(
            patch.is_empty(),
            "回滚后跟同一版本对比应是内容相同: {patch:?}"
        );
    }

    /// 在 `repo` 里写入 `rel`(任意字节)并提交。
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
    fn diff_rollback_and_previous_commit_in_a_repo_subdirectory_use_project_relative_paths() {
        let (_d, repo) = mkrepo();
        commit_bytes(&repo, "sub/s.txt", b"s1\n", "add s");
        commit_bytes(&repo, "sub/s.txt", b"s2\n", "change s");
        let project = repo.join("sub");
        let snapshot = build(&project, Path::new("s.txt"), 10).unwrap();
        let first = snapshot.entries[1].oid;

        let patch = diff_against_current(&project, Path::new("s.txt"), first).unwrap();
        assert!(patch.contains("-s1") && patch.contains("+s2"), "{patch}");

        let prev = previous_commit(&project, Path::new("s.txt")).unwrap();
        assert_eq!(prev, Some(first));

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

    #[test]
    fn previous_commit_is_the_version_before_the_latest_change() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("a.txt"), 10).unwrap();
        let c1 = snapshot.entries[1].oid;
        assert_eq!(
            previous_commit(&repo, Path::new("a.txt")).unwrap(),
            Some(c1)
        );
    }

    #[test]
    fn previous_commit_falls_back_to_the_only_commit() {
        let (_d, repo) = mkrepo();
        let snapshot = build(&repo, Path::new("b.txt"), 10).unwrap();
        let c2 = snapshot.entries[0].oid;
        assert_eq!(
            previous_commit(&repo, Path::new("b.txt")).unwrap(),
            Some(c2)
        );
    }

    #[test]
    fn previous_commit_of_an_untracked_file_is_none() {
        let (_d, repo) = mkrepo();
        assert_eq!(previous_commit(&repo, Path::new("nope.txt")).unwrap(), None);
    }

    #[test]
    fn diff_against_current_truncates_and_appends_the_notice() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();
        git(&repo, &["init", "-q"]);
        let many: String = (0..5000).map(|i| format!("line {i}\n")).collect();
        commit_bytes(&repo, "big.txt", many.as_bytes(), "big");
        let changed: String = (0..5000).map(|i| format!("changed {i}\n")).collect();
        std::fs::write(repo.join("big.txt"), &changed).unwrap();
        let c1 = build(&repo, Path::new("big.txt"), 10).unwrap().entries[0].oid;
        let patch = diff_against_current(&repo, Path::new("big.txt"), c1).unwrap();
        assert!(
            patch.ends_with("\n… diff 过长,已截断显示\n"),
            "{}",
            &patch[patch.len() - 40..]
        );
        assert!(patch.len() >= MAX_PATCH_CHARS);
        assert!(patch.len() < MAX_PATCH_CHARS + 500);
    }

    /// 从提交详情打开时默认选中那条提交;它不在列表里就退回第一条。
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
            assert_eq!(state.unwrap().selected(), Some(fake_oid(expected)));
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
        assert_eq!(state.unwrap().selected(), Some(oid1));
    }

    #[tokio::test]
    async fn select_commit_with_cached_diff_does_not_respawn() {
        let mut state = Some(State::new(target()));
        let oid = fake_oid(3);
        {
            let s = state.as_mut().unwrap();
            s.diff_cache.insert(oid, Ok("cached".to_string()));
        }
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::SelectCommit(oid),
            "zh-CN",
            &handle,
            |_| panic!("已缓存的 diff 不该重新触发查询"),
        );
        assert_eq!(state.unwrap().selected(), Some(oid));
    }

    #[tokio::test]
    async fn diff_loaded_caches_result() {
        let mut state = Some(State::new(target()));
        let oid = fake_oid(4);
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::DiffLoaded(
                target().repo_path,
                target().file_path,
                oid,
                Ok("patch text".to_string()),
            ),
            "zh-CN",
            &handle,
            |_| {},
        );
        assert_eq!(
            state.unwrap().diff_for(oid),
            Some(&Ok("patch text".to_string()))
        );
    }

    #[tokio::test]
    async fn diff_loaded_ignores_result_for_different_target() {
        // 弹窗对文件 A 打开时发出的 diff 查询,晚到达时弹窗已经关了又对
        // 另一个文件 B 重开——不能把 A 的 diff 插进 B 的缓存里(即便两者
        // 恰好用了同一个 oid,比如一次全仓格式化提交)。
        let mut state = Some(State::new(target()));
        let oid = fake_oid(8);
        let other_file = PathBuf::from("b.txt");
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::DiffLoaded(
                target().repo_path,
                other_file,
                oid,
                Ok("diff for a different file".to_string()),
            ),
            "zh-CN",
            &handle,
            |_| {},
        );
        assert!(
            state.unwrap().diff_for(oid).is_none(),
            "file_path 不匹配,结果应被丢弃"
        );
    }

    #[tokio::test]
    async fn rollback_request_sets_pending_and_clears_previous_error() {
        let mut state = Some(State::new(target()));
        {
            let s = state.as_mut().unwrap();
            s.rollback_error = Some("上一次失败".to_string());
        }
        let oid = fake_oid(5);
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::RollbackRequest(oid),
            "zh-CN",
            &handle,
            |_| {},
        );
        let s = state.unwrap();
        assert_eq!(s.rollback_pending(), Some(oid));
        assert!(s.rollback_error().is_none());
    }

    #[tokio::test]
    async fn rollback_done_err_sets_error_and_clears_pending() {
        let mut state = Some(State::new(target()));
        let oid = fake_oid(6);
        {
            let s = state.as_mut().unwrap();
            s.rollback_pending = Some(oid);
        }
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::RollbackDone(oid, Err("写入失败".to_string())),
            "zh-CN",
            &handle,
            |_| {},
        );
        let s = state.unwrap();
        assert!(s.rollback_pending().is_none());
        assert_eq!(s.rollback_error(), Some("写入失败"));
    }

    #[tokio::test]
    async fn rollback_done_ok_clears_entire_diff_cache() {
        // 回滚改的是整个工作区文件的实时内容,不能只清掉被回滚到的这一个
        // oid——之前为其它提交缓存的 diff(都是"某提交 vs 回滚前的工作区
        // 内容")全部失效,必须整体清空。
        let mut state = Some(State::new(target()));
        let rolled_back_oid = fake_oid(7);
        let other_oid = fake_oid(8);
        {
            let s = state.as_mut().unwrap();
            s.rollback_pending = Some(rolled_back_oid);
            s.selected = Some(other_oid);
            s.diff_cache.insert(rolled_back_oid, Ok("a".to_string()));
            s.diff_cache.insert(other_oid, Ok("b".to_string()));
        }
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::RollbackDone(rolled_back_oid, Ok(())),
            "zh-CN",
            &handle,
            |_| {},
        );
        let s = state.unwrap();
        assert!(s.rollback_pending().is_none());
        assert!(s.diff_for(rolled_back_oid).is_none());
        assert!(
            s.diff_for(other_oid).is_none(),
            "回滚后其它提交的旧缓存也该失效,不能只清被回滚到的那一个"
        );
    }

    #[tokio::test]
    async fn diff_content_loaded_ignored_when_target_no_longer_matches() {
        let mut state = Some(State::new(target()));
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::DiffContentLoaded(
                PathBuf::from("/tmp/some-other-repo"),
                target().file_path,
                fake_oid(1),
                0,
                Ok(workdir_text("a", "b")),
            ),
            "zh-CN",
            &handle,
            |_| {},
        );
        assert!(
            state.as_ref().unwrap().loaded_diff().is_none(),
            "repo_path 对不上目标,结果应被丢弃"
        );
    }

    #[tokio::test]
    async fn diff_content_loaded_applied_when_target_matches() {
        let mut state = Some(State::new(target()));
        if let Some(s) = &mut state {
            s.selected = Some(fake_oid(1)); // 迟到结果核对:必须是当前选中项。
        }
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::DiffContentLoaded(
                target().repo_path,
                target().file_path,
                fake_oid(1),
                0,
                Ok(workdir_text("a", "b")),
            ),
            "zh-CN",
            &handle,
            |_| {},
        );
        let loaded = state
            .as_ref()
            .unwrap()
            .loaded_diff()
            .expect("目标匹配的结果应该落地");
        assert_eq!(loaded.oid, fake_oid(1));
        assert!(matches!(loaded.content, DiffBlobContent::Text { .. }));
    }

    #[tokio::test]
    async fn diff_content_loaded_ignored_when_oid_no_longer_selected() {
        let mut state = Some(State::new(target()));
        if let Some(s) = &mut state {
            s.selected = Some(fake_oid(2)); // 用户已切到别的版本。
        }
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::DiffContentLoaded(
                target().repo_path,
                target().file_path,
                fake_oid(1),
                0,
                Ok(workdir_text("a", "b")),
            ),
            "zh-CN",
            &handle,
            |_| {},
        );
        assert!(
            state.as_ref().unwrap().loaded_diff().is_none(),
            "oid 已不是当前选中项,迟到的结果应丢弃"
        );
    }

    #[tokio::test]
    async fn diff_content_loaded_ignored_when_generation_is_stale() {
        // 回归测试:模拟"选中提交 X 后又快速回滚"——两条独立的 content 加载
        // 都是对同一个 oid 发起的,`selected` 核对不出区别,只有代次核对能
        // 挡住回滚前发起、回滚后才落地的过期结果。
        let mut state = Some(State::new(target()));
        if let Some(s) = &mut state {
            s.selected = Some(fake_oid(1));
            s.diff_content_generation = 2; // 已经又发出一次新的加载(第 2 代)。
            s.loaded_diff = Some(fake_loaded_diff(
                fake_oid(1),
                "post-rollback",
                "post-rollback",
            ));
        }
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::DiffContentLoaded(
                target().repo_path,
                target().file_path,
                fake_oid(1),
                1, // 第 1 代(回滚前发起)的结果,迟到。
                Ok(workdir_text("pre-rollback", "pre-rollback")),
            ),
            "zh-CN",
            &handle,
            |_| {},
        );
        let loaded = state.as_ref().unwrap().loaded_diff().expect("不该被清空");
        assert_eq!(loaded.oid, fake_oid(1));
        let DiffBlobContent::Text { old_text, .. } = &loaded.content else {
            panic!("应保留 post-rollback 那份内容");
        };
        assert_eq!(
            old_text, "post-rollback",
            "过期一代的结果不该覆盖当前一代已经落地的内容"
        );
    }

    #[tokio::test]
    async fn select_commit_clears_stale_loaded_diff() {
        let mut state = Some(State::new(target()));
        if let Some(s) = &mut state {
            s.loaded_diff = Some(fake_loaded_diff(fake_oid(9), "old", "old"));
        }
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::SelectCommit(fake_oid(2)),
            "zh-CN",
            &handle,
            |_| {},
        );
        assert!(
            state.as_ref().unwrap().loaded_diff().is_none(),
            "换选中提交后必须先清空旧内容"
        );
    }

    #[tokio::test]
    async fn rollback_done_success_clears_loaded_diff() {
        let mut state = Some(State::new(target()));
        if let Some(s) = &mut state {
            s.selected = Some(fake_oid(3));
            s.loaded_diff = Some(fake_loaded_diff(fake_oid(3), "old", "old"));
        }
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::RollbackDone(fake_oid(3), Ok(())),
            "zh-CN",
            &handle,
            |_| {},
        );
        assert!(
            state.as_ref().unwrap().loaded_diff().is_none(),
            "回滚成功后磁盘内容已变,旧的 CodeMirror 内容必须清空、等待重新加载"
        );
    }

    #[tokio::test]
    async fn diff_content_loaded_err_resets_ready_and_sent_for() {
        // 同 git_log.rs 的等价分支:失败结果落地后,旧的"已 ready"/"已
        // 送达"状态不能带到下一次成功加载后重新挂载的新 webview 实例上。
        let mut state = Some(State::new(target()));
        if let Some(s) = &mut state {
            s.selected = Some(fake_oid(1));
            s.set_diff_webview_ready(true);
            s.set_diff_sent_for(fake_oid(1));
        }
        let handle = tokio::runtime::Handle::current();
        update(
            &mut state,
            Message::DiffContentLoaded(
                target().repo_path,
                target().file_path,
                fake_oid(1),
                0,
                Err("磁盘文件已不存在".to_string()),
            ),
            "zh-CN",
            &handle,
            |_| {},
        );
        let s = state.as_ref().unwrap();
        assert!(s.loaded_diff().is_none(), "失败后旧内容必须清空");
        assert!(!s.diff_webview_ready(), "失败后旧的 ready 状态不能带过来");
        assert!(s.diff_sent_for().is_none(), "失败后旧的送达记录不能带过来");
    }

    #[tokio::test]
    async fn set_diff_webview_ready_resets_sent_oid() {
        let mut state = Some(State::new(target()));
        let s = state.as_mut().unwrap();
        s.set_diff_sent_for(fake_oid(1));
        assert_eq!(s.diff_sent_for(), Some(fake_oid(1)));
        s.set_diff_webview_ready(true);
        assert!(s.diff_webview_ready());
        assert!(
            s.diff_sent_for().is_none(),
            "webview 确认 ready 后要强制下一帧重发一次当前内容"
        );
    }
}
