// crates/dozer-app/src/git_log.rs
//! spike(2026-08-06): 验证第三方 Rust 库 `gleisbau`(git-graph 的布局引擎,
//! 拆出来的独立 crate)能否喂出可在 iced Canvas 里原生画出的提交图数据,
//! 探路"要不要在 Dozer 里做一个类似 VS Code Git Graph 的面板"。
//!
//! 只验证数据链路是否走得通,不追求 curve/fork 的像素级还原:每条 track
//! 画一根直线,commit 是线上的一个圆点,父子关系用直线连接(不是贝塞尔)。
//! 验证通过、决定转正时,再补动画/交互/性能优化。
use crate::app::{HoverId, PanelKind};
use crate::panel_host::PanelHost;
use crate::theme;
use bytegit::{CommitId, Repo, StatusOptions};
use dozer_model::LocalizedText;
use iced_widget::core::alignment;
use iced_widget::core::widget::operation::Focusable;
use iced_widget::core::widget::{Id, Operation};
use iced_widget::core::{Alignment, Border, Element, Font, Length, Rectangle};
use iced_widget::{column, container, row, scrollable, text};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;

dozer_core::scope!(pub(crate) LOG, panel, "git_log");

mod detail;
mod surface;
pub use detail::*;
pub(crate) use surface::GitCommitSurface;

/// 面板 owner id(spec §5,资源在 `locales/panels/git_log/`)。
pub(crate) const GIT_LOG_OWNER: &str = "dozer.git_log";

/// 按当前 locale 解析一条本面板文案。
fn t(key: &str, fallback: &str, locale: &str) -> String {
    crate::i18n::panel_text(GIT_LOG_OWNER, key, fallback, locale)
}

/// 同 `byteui::feedback::math_curve::loading_hint`,但文案按 locale 运行时解析
/// (该组件的 `label` 是 `&'static str`,吃不下运行时字符串),故在此复刻其
/// 结构:曲线动画 + 一行 dim 文案竖排、整体居中。
fn loading_hint_localized<'a>(
    curve: byteui::feedback::math_curve::Curve,
    key: &str,
    fallback: &str,
    locale: &str,
    size: f32,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    container(
        column![
            byteui::feedback::math_curve::view_animated(curve, size),
            text(t(key, fallback, locale))
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().dim),
        ]
        .spacing(12)
        .align_x(alignment::Horizontal::Center),
    )
    .center_x(Length::Fill)
    .center_y(Length::Fill)
    .into()
}

/// 首次打开面板拉多少个 commit——够看出分叉/合并的形状,又不至于让
/// revwalk + 分支归属分析在大仓库上明显卡顿(gleisbau 的 API 是"从头按
/// max_count 走一遍 revwalk",没有增量/游标接口——见 build() 文档)。这是
/// 面板能看到的 commit 总数上限,不再提供"问 git 要更多"的入口(2026-08-20
/// 移除,见 `COMMIT_PAGE_SIZE` 之下)。
pub const DEFAULT_MAX_COMMITS: usize = 200;

/// commit 列表一页显示的条数(客户端分页,不触发 git 重新 revwalk——同
/// `homespace::PROJECT_PAGE_SIZE` 的"更多..."翻页手法,只是在已经拉到的
/// `DEFAULT_MAX_COMMITS` 缓存里逐页展开)。
const COMMIT_PAGE_SIZE: usize = 20;

/// 一个 commit 指向的引用(分支/远程分支/tag),供图上显示彩色标签。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefLabel {
    pub name: String,
    pub kind: RefKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    LocalBranch,
    RemoteBranch,
    Tag,
}

/// 派生 `Debug + Clone`——`Message::GitLogSnapshotLoaded` 要装
/// `Result<GitLogSnapshot, _>`,`Message` 本身 `derive(Debug, Clone)`(见
/// `CommitDetail` 上同理由的注释)。
#[derive(Debug, Clone)]
pub struct CommitRow {
    short_sha: String,
    summary: String,
    /// commit 作者名(`git_commit.author().name()`),commit 列表行用它替代
    /// 原先展示的 `short_sha`(用户需求:把 commit id 改为 commit user)。
    /// 极少数取不到作者名的 commit 为 `None`,列表回退显示 `short_sha`。
    author: Option<String>,
    /// 指向这个 commit 的分支/tag(可能为空)。
    refs: Vec<RefLabel>,
    /// 这个 commit 的完整 id,选中详情用——`short_sha` 只够显示,
    /// 不够拿去向仓库查提交。
    oid: CommitId,
    /// author time,Unix 秒——commit 列表行展示用(见 `format_commit_time`)。
    time: i64,
    /// 这是不是合并提交(真实 git parent 数 `>= 2`)。见 spec §6——2026-08-17
    /// 重构后 commit 列表不再画分支拓扑,合并提交只靠这个 bool + `git-merge`
    /// 图标区分,不需要 `column`/`color_idx`/`parents` 那套布局字段。
    is_merge: bool,
}

/// 派生 `Debug + Clone`,理由同 [`CommitRow`]。
#[derive(Debug, Clone)]
pub struct GitLogSnapshot {
    repo_path: PathBuf,
    rows: Vec<CommitRow>,
    /// 当前 HEAD 所在的本地分支名(detached HEAD 时为 `None`)——列表里给这
    /// 个分支的标签加个 `→` 前缀区分"这是我现在checkout的那条"。
    head_branch: Option<String>,
    /// 这份快照实际请求的 `max_count`。
    max_count: usize,
}

impl GitLogSnapshot {
    pub fn repo_path(&self) -> &Path {
        &self.repo_path
    }

    pub fn max_count(&self) -> usize {
        self.max_count
    }

    pub fn head_branch(&self) -> Option<&str> {
        self.head_branch.as_deref()
    }
}

/// `Settings` 无内置构造函数——`BranchSettingsDef::simple()` 只给"分支命名
/// 分类"这半份(persistence/order/颜色分类的字符串正则源),真正的
/// `Settings`(含格式/字符集/合并模式等)得手工拼。选 `simple()` 而非
/// `git_flow()`:Dozer worktree 分支名随意,不套 gitflow 那套 main/develop/
/// feature 假设更稳妥(见调研备忘)。
fn default_settings() -> Result<gleisbau::settings::Settings, String> {
    use gleisbau::settings::{
        BranchOrder, BranchSettings, BranchSettingsDef, Characters, MergePatterns, Settings,
    };
    let branches = BranchSettings::from(BranchSettingsDef::simple()).map_err(|e| e.to_string())?;
    Ok(Settings {
        reverse_commit_order: false,
        debug: false,
        compact: false,
        colored: false,
        include_remote: true,
        format: gleisbau::print::format::CommitFormat::OneLine,
        wrapping: None,
        characters: Characters::thin(),
        branch_order: BranchOrder::ShortestFirst(true),
        branches,
        merge_patterns: MergePatterns::default(),
    })
}

/// 缓存里的仓库路径与发问项目是不是同一个目录(规范化后比较;任一路径
/// 规范化失败就按字面比较)。
fn same_repo_path(cached: &Path, project: &Path) -> bool {
    match (cached.canonicalize(), project.canonicalize()) {
        (Ok(cached), Ok(project)) => cached == project,
        _ => cached == project,
    }
}

/// 对 `repo_path` 跑一次 `gleisbau` 布局,产出可渲染快照。函数本身是同步
/// 阻塞的(revwalk + 分支归属分析在提交/分支数量大时可到秒级),调用方
/// (`workspace.rs` 的 `App::spawn_git_log_refresh`)必须扔进
/// `tokio::task::spawn_blocking`,不能直接摆在 UI 线程的 `update()` 里跑。
pub fn build(repo_path: &Path, max_count: usize) -> Result<GitLogSnapshot, String> {
    let repository = gleisbau::get_repo(repo_path, false).map_err(|e| e.message().to_string())?;
    let settings = std::rc::Rc::new(default_settings()?);
    let graph = gleisbau::graph::Builder::new()
        .with_repository(repository)
        .with_settings(settings)
        .with_max_count(max_count)
        .build()?;

    let head_branch = graph.head.is_branch.then(|| graph.head.name.clone());

    let rows = graph
        .tracks
        .commits
        .iter()
        .map(|commit| {
            let git_commit = graph
                .commit(commit.oid)
                .map_err(|e| e.message().to_string())?;
            // gleisbau 给的是 git2 的 oid,在这里转成 bytegit 的 `CommitId`,
            // 不让 git2 类型流进面板状态。
            let id =
                CommitId::from_str(&commit.oid.to_string()).map_err(|e| e.message().to_string())?;
            let short_sha = id.short(7);
            let summary = git_commit
                .summary()
                .ok()
                .flatten()
                .unwrap_or("")
                .to_string();
            let refs = graph
                .labels
                .get_labels(&commit.oid)
                .map(|labels| {
                    labels
                        .iter()
                        .map(|l| RefLabel {
                            name: l.name.clone(),
                            kind: match l.kind {
                                gleisbau::print::label::LabelType::LocalBranch => {
                                    RefKind::LocalBranch
                                }
                                gleisbau::print::label::LabelType::RemoteBranch => {
                                    RefKind::RemoteBranch
                                }
                                gleisbau::print::label::LabelType::Tag => RefKind::Tag,
                            },
                        })
                        .collect()
                })
                .unwrap_or_default();
            let time = git_commit.time().seconds();
            let is_merge = git_commit.parent_count() >= 2;
            let author = git_commit.author().name().ok().map(|n| n.to_string());
            Ok(CommitRow {
                short_sha,
                summary,
                author,
                refs,
                oid: id,
                time,
                is_merge,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    Ok(GitLogSnapshot {
        repo_path: repo_path.to_path_buf(),
        rows,
        head_branch,
        max_count,
    })
}

/// Git Log 模块自己的消息类型——内核(`workspace.rs`)只认一个包装变体
/// `Message::GitLog(extensions::git_log::Message)`,这个模块本身不 import
/// 顶层 `Message`,不知道自己被包在哪个外层类型里。
#[derive(Debug, Clone)]
pub enum Message {
    /// 宿主算好的"提交 → 任务":仓库路径、请求代数、结果(`None` = 没算成)。
    TaskBadgesLoaded(PathBuf, u64, Option<TaskBadges>),
    /// 计算期间又有人要过标记:宿主再算一次。
    RefreshTaskBadges,
    SelectCommit(CommitId),
    /// 详情标题行的收起/展开提交列表按钮,内核处理(收起态归 `App::dims`)。
    ToggleListCollapse,
    ListCollapseHover(bool),
    /// "发送给 agent":内核把这个提交的引用粘进当前 agent 终端。
    SendToAgent(CommitId),
    /// commit 列表客户端翻页"更多"图标按钮:只在已缓存的 `cache` 里往下
    /// 多展开一页(`COMMIT_PAGE_SIZE` 条),不问 git 要新数据。
    CommitListMore,
    /// commit 搜索框草稿变化(iced `text_input::on_input`)。
    SearchInput(String),
    /// 回车 / 点搜索按钮:把草稿落成生效的 `search` 过滤词,同时把翻页
    /// 重置回第 1 页(过滤后结果变少,停在旧页码没有意义)。
    SearchSubmit,
    /// commit 搜索框被右键:内核拦截,不进 `update`——转发成顶层
    /// `Message::TextInputMenuOpen` 弹出通用输入框右键菜单(见 app.rs)。
    TextInputMenuOpen(crate::app::TextInputTarget),
    DetailLoaded(
        PathBuf,
        CommitId,
        Result<CommitDetail, dozer_model::LocalizedText>,
    ),
    SnapshotLoaded(
        PathBuf,
        usize,
        u64,
        Result<GitLogSnapshot, dozer_model::LocalizedText>,
    ),
    /// 网页请求"展开"某个超限文件后,大上限差异异步加载完成。
    FileExpanded(
        PathBuf,
        CommitId,
        String,
        Result<ExpandedDiff, dozer_model::LocalizedText>,
    ),
    /// 网页请求"查看文件 @短号"后,该提交时的文件内容异步加载完成。
    FileLoaded(
        PathBuf,
        CommitId,
        String,
        Result<FileViewDto, dozer_model::LocalizedText>,
    ),
    /// 展开左侧面板底部的分支切换下拉(首次展开时内核顺带异步查一次
    /// `bytegit::Repo::local_branches`)。
    BranchPickerOpen,
    BranchPickerClose,
    /// 内核异步查完本地分支列表 + 工作区 dirty 状态后落地(仓库路径核对
    /// 一致才接受)。`bool` = 工作区是否有未提交改动(`bytegit::Repo::is_dirty`)。
    BranchesLoaded(PathBuf, Vec<String>, bool),
    /// 点某个分支——内核截获处理(同 `ProjectTabOpen` 的既有例外模式),
    /// 不会转发到 `update`(见其 `unreachable!` 分支)。
    BranchSwitch(String),
    BranchSwitchDone(Result<(), dozer_model::LocalizedText>),
    /// 三栏布局里左右分割线开始拖拽——内核截获,转成 app 级
    /// `ColumnDragStart(GitLogSplit)`(分割线拖拽是 app 级 PanelDims 状态,
    /// 扩展自己发不了 app::Message,靠这条例外消息让内核代发)。
    ColumnDragStart,
    /// 卡片(commit 行 / diff 文件行)的鼠标悬停进/出:内核 `App::update`
    /// 里拦截,转成 `Message::Hover(HoverId, bool)` 驱动统一的卡片
    /// 悬停动画,不会转发到 `update`。
    Hover(HoverId, bool),
}

/// Git Log 面板的全部状态。现在挂在 `App`(不按项目分,见设计文档"非
/// 目标"——这次纯重构不改这个现状),以后要改成按项目分的话,类型本身
/// 不用变,只是挪个持有位置。
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingSnapshot {
    repo_path: PathBuf,
    max_count: usize,
    generation: u64,
}

/// 提交所属任务的状态(面板自己的类型,不引用 Todo 面板库)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Suggested,
    Pending,
    InProgress,
    Review,
    Blocked,
    Done,
}

/// 一个提交所属的一条任务;由宿主现算后交给面板。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitTask {
    pub todo_id: i64,
    pub title: String,
    pub state: TaskState,
    /// 只是时间对得上,可能无关。
    pub possible: bool,
    /// agent 复核结论:属于 / 无关;`None` = 没复核过。
    pub verdict: Option<bool>,
    /// 归属只来自复核(说明里没编号,时间也对不上)。
    pub by_review_only: bool,
}

pub type TaskBadges = HashMap<CommitId, Vec<CommitTask>>;

/// 列表里一张卡片最多列几个编号。
const MAX_BADGE_IDS: usize = 3;

/// 提交卡片上的任务编号:只列"确定"的。
fn badge_text(tasks: &[CommitTask]) -> Option<String> {
    let ids: Vec<String> = tasks
        .iter()
        .filter(|t| !t.possible && !t.by_review_only)
        .map(|t| format!("#{}", t.todo_id))
        .collect();
    if ids.is_empty() {
        return None;
    }
    let mut text = ids[..ids.len().min(MAX_BADGE_IDS)].join(" ");
    if ids.len() > MAX_BADGE_IDS {
        text.push_str(&format!(" +{}", ids.len() - MAX_BADGE_IDS));
    }
    Some(text)
}

#[derive(Default, Debug, Clone)]
pub struct State {
    /// 提交 → 任务(当前快照那个仓库的);换仓库时清空。
    task_badges: TaskBadges,
    /// 最近一次任务标记请求的代数,晚到的旧结果按它丢弃。
    badge_generation: u64,
    /// 同时最多一个在算(要扫整段历史)、一个排队。
    badge_running: bool,
    badge_queued: bool,
    cache: Option<GitLogSnapshot>,
    error: Option<dozer_model::LocalizedText>,
    selected: Option<CommitId>,
    /// 别处要求选中、但快照还没载入的提交;载入后执行一次。
    pending_select: Option<CommitId>,
    detail: Option<Result<CommitDetail, dozer_model::LocalizedText>>,
    /// 最近一次点击的文件卡片或清单项路径(`CommitDetail.files[].path`)。
    /// 换提交时清空;没点过时为空。
    selected_file: Option<String>,
    /// 首次最多 300 张文件卡片,"继续加载"每次追加 300。
    file_limit: usize,
    /// 用户点过"展开"的文件 → 放宽上限后的差异结果。
    expanded_files: BTreeMap<String, ExpandedDiff>,
    /// 展开失败的文件路径 → 原因(下次重试清除)。
    expand_errors: BTreeMap<String, LocalizedText>,
    /// 网页里"查看文件 @短号"的只读全文视图状态。
    file_view: Option<FileViewSlot>,
    /// 最近一次派发的 `build` 请求——落地时核对 generation 还对不对得上
    /// "现在真正需要的",不对就丢弃。相同 path/max_count 的重复请求也各有
    /// 唯一 generation,旧结果不能清掉最新 pending。
    pending: Option<PendingSnapshot>,
    /// 单调递增的快照请求版本。
    next_generation: u64,
    /// 面板底部分支下拉是否展开。
    branch_picker_open: bool,
    /// 当前仓库的本地分支列表(`bytegit::Repo::local_branches` 结果缓存,内核在
    /// `BranchPickerOpen` 首次展开时异步查一次)。
    branches: Vec<String>,
    /// 当前仓库工作区是否有未提交改动(`bytegit::Repo::is_dirty` 结果,随
    /// `BranchesLoaded` 一起落地)。dirty 时锁定除当前分支外的其余分支,
    /// 语义跟 `files.rs::branch_picker_popup` 的 dirty-lock 一致。
    dirty: bool,
    /// 分支切换请求进行中(禁用下拉交互、显示"切换中…")。
    branch_switch_pending: bool,
    /// commit 列表客户端分页已经点开的"更多"次数(0 = 只显示第一页
    /// `COMMIT_PAGE_SIZE` 条)。`#[derive(Default)]` 落到 0,天然就是
    /// "第一页",不需要额外的构造器初始化(同 `commit_visible_count` 的
    /// "+1 折算"注释)。
    pages: usize,
    /// commit 搜索框已提交生效的过滤词(空串 = 不过滤,按摘要大小写不敏感
    /// 子串匹配)。`git_log::State` 不按项目分(见结构体顶部注释),切项目
    /// 不清空——同 `pages` 目前也不在切项目时重置的既有现状,不在这次改动
    /// 里单独修。
    search: String,
    /// 搜索框编辑态草稿——同 `workspace::Workspace` 会话搜索的 draft/committed
    /// 分离手法,打字期间只改草稿,回车/点搜索按钮才落成 `search`。
    search_draft: String,
    /// 搜索框是否持有 iced 真实焦点。**不是**应用层手动置位的镜像——每帧
    /// 渲染循环里 `CaptureSearchFocus` 问一遍 iced 真相后立刻写进这里
    /// (`main.rs` 键盘路由读它决定要不要把按键放行)。
    search_focused: bool,
}

impl State {
    /// 要选中某个提交:快照已就绪返回 `true`(调用方直接发 `SelectCommit`),
    /// 否则记下,等快照载入后执行。
    pub fn select_when_loaded(&mut self, oid: CommitId) -> bool {
        let ready = self.cache.is_some() && self.pending.is_none();
        self.pending_select = (!ready).then_some(oid);
        ready
    }

    /// commit 列表当前应该显示到第几条(客户端分页,见 `COMMIT_PAGE_SIZE`
    /// 上方注释)。`pages` 是"点过几次'更多'"(0-based),`+1` 折算成
    /// "当前共几页"再乘页大小。
    pub fn tasks_for(&self, id: CommitId) -> &[CommitTask] {
        self.task_badges.get(&id).map_or(&[], Vec::as_slice)
    }

    /// 要开始一次任务标记计算就返回它的代数;已经有一个在算则记下、返回 `None`。
    pub fn begin_badge_request(&mut self) -> Option<u64> {
        if self.badge_running {
            self.badge_queued = true;
            return None;
        }
        self.badge_running = true;
        self.badge_generation = self.badge_generation.wrapping_add(1);
        Some(self.badge_generation)
    }

    pub fn commit_visible_count(&self) -> usize {
        (self.pages + 1) * COMMIT_PAGE_SIZE
    }

    /// 当前缓存的 `max_count`(无缓存则回落 `DEFAULT_MAX_COMMITS`)——用于
    /// "内容不变、只是要重新拉一遍"的场景(`.git` 引用变化触发的重建)。
    pub fn cache_max_count(&self) -> usize {
        self.cache
            .as_ref()
            .map(|c| c.max_count())
            .unwrap_or(DEFAULT_MAX_COMMITS)
    }

    /// 当前缓存快照所属的仓库路径(`None` = 还没有缓存)。内核靠它判断
    /// "缓存是不是已经属于当前聚焦项目",不用时不重建。
    pub fn cache_repo_path(&self) -> Option<&Path> {
        self.cache.as_ref().map(|c| c.repo_path())
    }

    /// P5:回答"用户在 Git Log 面板里选中了哪个提交"。
    ///
    /// `project` 是发问项目的根目录(来自发起请求的那个 `Workspace`);
    /// `panel_open` 是面板此刻是否在屏幕上(`capability_gui::git_log_on_screen`)。面板状态是 `App` 级、
    /// 不按项目分,所以这里必须同时核对缓存显示的是不是这个项目——否则会把
    /// 另一个项目的提交当成本项目的选中项返回。
    pub(crate) fn selection(&self, project: &Path, panel_open: bool) -> dozer_git_log::Selection {
        let empty = |reason: &str| dozer_git_log::Selection {
            selected: None,
            selected_file: None,
            reason: Some(reason.to_owned()),
        };
        if !panel_open {
            return empty("Git Log 面板没有打开");
        }
        let Some(snapshot) = self.cache.as_ref() else {
            return empty("Git Log 面板还没有加载提交列表");
        };
        if !same_repo_path(snapshot.repo_path(), project) {
            return empty("Git Log 面板当前显示的不是这个项目");
        }
        let Some(selected) = self.selected else {
            return empty("还没有选中任何提交");
        };
        let Some(row) = snapshot.rows.iter().find(|row| row.oid == selected) else {
            return empty("选中的提交不在当前的提交列表里");
        };
        dozer_git_log::Selection {
            selected: Some(dozer_git_log::SelectedCommit {
                id: row.oid.to_hex(),
                short_id: row.short_sha.clone(),
                summary: dozer_git_log::history::truncate_chars(
                    &row.summary,
                    dozer_git_log::history::SUMMARY_MAX_CHARS,
                )
                .0,
                author: row.author.clone(),
                time_unix: row.time,
            }),
            selected_file: self.selected_file.clone(),
            reason: None,
        }
    }

    /// 右侧提交详情网页是否该挂载:只有已加载出非空提交列表时才显示右列。
    pub fn content_webview_desired(&self) -> bool {
        self.cache.as_ref().is_some_and(|s| !s.rows.is_empty())
    }

    /// 当前实际下发的文件卡片上限(至少首屏 300)。
    fn visible_file_limit(&self) -> usize {
        self.file_limit.max(INITIAL_FILE_CARDS)
    }

    /// 搜索框是否持有 iced 真实焦点(`App::git_log_search_focused` 转发)。
    pub fn search_focused(&self) -> bool {
        self.search_focused
    }

    /// 每帧渲染循环调用(`App::set_git_log_search_focused` 转发),见字段
    /// 上的文档。
    pub(crate) fn set_search_focused(&mut self, focused: bool) {
        self.search_focused = focused;
    }

    /// 分支列表是否还没查过(`BranchPickerOpen` 首次展开时,内核据此判断
    /// 要不要发起异步查询——避免每次展开都重新查一遍)。
    pub fn branches_is_empty(&self) -> bool {
        self.branches.is_empty()
    }

    /// 设置"分支切换请求进行中"标记(内核在 `BranchSwitch` 截获时置位,落地
    /// `BranchSwitchDone` 时由 `update()` 清)。
    pub(crate) fn set_branch_switch_pending(&mut self, pending: bool) {
        self.branch_switch_pending = pending;
    }

    /// 内核(macOS 原生分支菜单,`App::update` 拦截 `BranchPickerOpen` 时)
    /// 需要的快照:`(HEAD 分支名, 本地分支列表, 工作区是否 dirty)`。
    /// `head_branch` 从 commit 快照取(detached HEAD 时为 `None`)。
    pub(crate) fn branch_picker_snapshot(&self) -> (Option<String>, Vec<String>, bool) {
        (
            self.cache
                .as_ref()
                .and_then(|c| c.head_branch())
                .map(str::to_string),
            self.branches.clone(),
            self.dirty,
        )
    }
}

/// 处理 `SelectCommit`/`DetailLoaded`/`SnapshotLoaded` 三种消息。
pub fn update(
    state: &mut State,
    msg: Message,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) -> Option<Message> {
    match msg {
        // 卡片悬停由内核 `App::update` 拦截转发到 `set_hover`,不会到这。
        Message::Hover(_, _) => None,
        Message::TextInputMenuOpen(_) => None,
        Message::SelectCommit(oid) => {
            state.selected = Some(oid);
            state.detail = None;
            state.selected_file = None;
            state.file_limit = INITIAL_FILE_CARDS;
            state.expanded_files.clear();
            state.expand_errors.clear();
            state.file_view = None;
            let repo_path = state.cache.as_ref().map(|c| c.repo_path().to_path_buf())?;
            handle.spawn(async move {
                let repo_path2 = repo_path.clone();
                let result = match tokio::task::spawn_blocking(move || {
                    commit_detail(&repo_path2, oid)
                })
                .await
                {
                    Ok(Ok(detail)) => Ok(detail),
                    Ok(Err(raw)) => Err(crate::i18n::panel_keyed_args(
                        GIT_LOG_OWNER,
                        "error.detail_load_failed",
                        "Failed to load detail: {err}",
                        &[("err", &raw)],
                    )),
                    Err(e) => Err(crate::i18n::panel_keyed_args(
                        GIT_LOG_OWNER,
                        "error.detail_task_failed",
                        "Detail load task failed: {e}",
                        &[("e", &e.to_string())],
                    )),
                };
                emit(Message::DetailLoaded(repo_path, oid, result));
            });
            None
        }
        Message::FileExpanded(repo_path, oid, path, result) => {
            update_expanded_file(state, repo_path, oid, path, result);
            None
        }
        Message::FileLoaded(repo_path, oid, path, result) => {
            update_loaded_file(state, repo_path, oid, path, result);
            None
        }
        Message::DetailLoaded(repo_path, oid, result) => {
            let still_current = state.cache.as_ref().map(|c| c.repo_path())
                == Some(repo_path.as_path())
                && state.selected == Some(oid);
            if still_current {
                state.detail = Some(result);
            }
            // 否则:项目已切换,或用户点了别的提交——这份结果过期了,丢弃。
            None
        }
        Message::SnapshotLoaded(repo_path, max_count, generation, result) => {
            let still_pending = state.pending.as_ref().is_some_and(|pending| {
                pending.generation == generation
                    && pending.repo_path == repo_path
                    && pending.max_count == max_count
            });
            if !still_pending {
                return None;
            }
            state.pending = None;
            match result {
                Ok(snapshot) => {
                    state.cache = Some(snapshot);
                    state.error = None;
                    if let Some(oid) = state.pending_select.take() {
                        return update(state, Message::SelectCommit(oid), handle, emit);
                    }
                }
                Err(err) => {
                    state.cache = None;
                    state.error = Some(err);
                    state.pending_select = None;
                }
            }
            None
        }
        Message::TaskBadgesLoaded(repo_path, generation, badges) => {
            if generation != state.badge_generation {
                return None;
            }
            state.badge_running = false;
            if let Some(badges) = badges
                && state.cache_repo_path() == Some(repo_path.as_path())
            {
                state.task_badges = badges;
            }
            std::mem::take(&mut state.badge_queued).then_some(Message::RefreshTaskBadges)
        }
        // 只是让宿主发起下一次计算。
        Message::RefreshTaskBadges => None,
        Message::CommitListMore => {
            state.pages += 1;
            None
        }
        Message::SearchInput(s) => {
            state.search_draft = s;
            None
        }
        Message::SearchSubmit => {
            state.search = state.search_draft.clone();
            state.pages = 0;
            None
        }
        Message::BranchPickerOpen => {
            state.branch_picker_open = true;
            None
        }
        Message::BranchPickerClose => {
            state.branch_picker_open = false;
            None
        }
        Message::BranchesLoaded(repo_path, branches, dirty) => {
            let matches = state.cache.as_ref().map(|c| c.repo_path()) == Some(repo_path.as_path());
            if matches {
                state.branches = branches;
                state.dirty = dirty;
            }
            None
        }
        Message::BranchSwitch(_) => {
            unreachable!(
                "BranchSwitch 由内核在 Message::GitLog 分支里直接处理(需要仓库路径 + 真实 checkout IO),不会转发到这里"
            )
        }
        Message::BranchSwitchDone(result) => {
            state.branch_picker_open = false;
            state.branch_switch_pending = false;
            match result {
                Ok(()) => state.error = None,
                Err(e) => state.error = Some(e),
            }
            None
        }
        Message::ToggleListCollapse | Message::ListCollapseHover(_) | Message::SendToAgent(_) => {
            unreachable!("由内核在 Message::GitLog 分支里直接处理")
        }
        Message::ColumnDragStart => {
            unreachable!(
                "ColumnDragStart 由内核在 Message::GitLog 分支里直接处理(转成 app 级拖拽消息),不会转发到这里"
            )
        }
    }
}

/// 同一项目内重建 Git Log 快照。只换提交列表:选中的提交、打开着的详情、
/// 展开的文件都保持原样(agent 在同一仓库里提交时详情不能被关掉)。换项目走
/// [`request_project_refresh`]。
///
/// `max_count` 由调用方决定(通常是
/// `DEFAULT_MAX_COMMITS`)。
pub fn request_refresh(
    state: &mut State,
    repo_path: PathBuf,
    max_count: usize,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    state.next_generation = state.next_generation.wrapping_add(1);
    let generation = state.next_generation;
    state.pending = Some(PendingSnapshot {
        repo_path: repo_path.clone(),
        max_count,
        generation,
    });
    handle.spawn(async move {
        let repo_path2 = repo_path.clone();
        let result = match tokio::task::spawn_blocking(move || build(&repo_path2, max_count)).await
        {
            Ok(Ok(snapshot)) => Ok(snapshot),
            Ok(Err(raw)) => Err(crate::i18n::panel_keyed_args(
                GIT_LOG_OWNER,
                "error.read_failed",
                "Failed to read git log: {err}",
                &[("err", &raw)],
            )),
            Err(e) => Err(crate::i18n::panel_keyed_args(
                GIT_LOG_OWNER,
                "error.list_task_failed",
                "Git Log load task failed: {e}",
                &[("e", &e.to_string())],
            )),
        };
        emit(Message::SnapshotLoaded(
            repo_path, max_count, generation, result,
        ));
    });
}

/// 切到**另一个项目**时的重建入口(内核 `sync_git_log_to_active_project` 用)。
/// 与 [`request_refresh`] 的区别只在先把旧项目的缓存快照清掉:加载期间面板
/// 显示"加载中…"占位,而不是继续渲染上一个项目的提交列表(用户把它当成
/// 当前项目的历史)。同项目的 `.git` 引用变化重建**不走这里**——那条路
/// (update.rs 的 git_watch 分支)要保留 cache,避免每次引用变化都闪一次
/// 加载态。
pub(crate) fn request_project_refresh(
    state: &mut State,
    repo_path: PathBuf,
    max_count: usize,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    // 旧项目的一切痕迹都不带走:快照(`cache`)清掉让面板进"加载中…",
    state.cache = None;
    state.task_badges.clear();
    state.selected = None;
    state.detail = None;
    state.selected_file = None;
    state.file_limit = INITIAL_FILE_CARDS;
    state.expanded_files.clear();
    state.expand_errors.clear();
    state.file_view = None;
    request_refresh(state, repo_path, max_count, handle, emit);
}

/// 分支选择器要的数据:`(本地分支名升序, 工作区是否有改动)`。
///
/// 都向上查找(`repo_path` 在仓库子目录里也行),"是否有改动"是整个仓库的。
/// 不在仓库里为 `(空, false)`。
pub(crate) fn load_branch_picker_data(repo_path: &Path) -> (Vec<String>, bool) {
    let branches = Repo::discover(repo_path)
        .and_then(|repo| repo.local_branches())
        .unwrap_or_default();
    let dirty = Repo::discover_workdir(repo_path)
        .and_then(|repo| repo.is_dirty(StatusOptions::default()))
        .unwrap_or(false);
    (branches, dirty)
}

/// commit 搜索框(iced 原生 `text_input`)的 `widget::Id`:main.rs 每帧
/// `interface.operate` 用 `CaptureSearchFocus` 问真实焦点态。
pub fn search_field_id() -> Id {
    Id::new("git-log-search-box")
}

static SEARCH_FOCUSED: std::sync::LazyLock<Mutex<bool>> =
    std::sync::LazyLock::new(|| Mutex::new(false));

/// 读走并复位(消费式),同 `extensions::files::take_search_focused` 的
/// 消费式复位手法,避免搜索框不可见的帧卡死上一次 `true` 永久堵死终端
/// 键盘转发。
pub fn take_search_focused() -> bool {
    std::mem::replace(&mut *SEARCH_FOCUSED.lock().unwrap(), false)
}

/// 每帧 `interface.operate()` 跑一遍。`traverse` 必须调用传入闭包(见
/// [[dozer-operation-traverse-noop-bug]])。
pub struct CaptureSearchFocus;
impl Operation<()> for CaptureSearchFocus {
    fn focusable(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
        if id == Some(&search_field_id()) {
            *SEARCH_FOCUSED.lock().unwrap() = state.is_focused();
        }
    }

    fn traverse(&mut self, operate: &mut dyn for<'a> FnMut(&'a mut (dyn Operation<()> + 'a))) {
        operate(self);
    }
}

/// commit 列表关键字过滤:摘要(commit 消息第一行,`CommitRow::summary`)
/// 大小写不敏感子串匹配,空关键字不过滤。拆成纯函数(同
/// `workspace::filter_turn_groups`)方便 headless 单测。
fn filter_commit_rows<'a>(rows: &'a [CommitRow], query: &str) -> Vec<&'a CommitRow> {
    if query.is_empty() {
        return rows.iter().collect();
    }
    let needle = query.to_lowercase();
    rows.iter()
        .filter(|r| r.summary.to_lowercase().contains(&needle))
        .collect()
}

/// commit 列表上方的搜索框:形状与会话列表搜索框
/// (`workspace::conversation_list_pane`)一致——真正的 iced `text_input`
/// (`byteui::form::input_text`)+ 右侧搜索图标按钮。不会边输入边过滤,
/// 敲回车/点搜索按钮后由 `Message::SearchSubmit` 把草稿落成生效的
/// `search`。`highlight` 传 `search_active`:即使当前没聚焦,只要列表被
/// 搜索词过滤中就持续金框提示。
fn commit_search_box<'a>(
    app: &impl PanelHost,
    state: &'a State,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let search_active = state.search_focused() || !state.search.is_empty();
    let box_el = byteui::form::search_box::view(
        &t("search.placeholder", "Search commits…", app.locale()),
        &state.search_draft,
        Some(search_field_id()),
        search_active,
        Message::SearchInput,
        Message::SearchSubmit,
        app.hover_progress(HoverId::search_submit(PanelKind::GitLog)),
        |hovered| Message::Hover(HoverId::search_submit(PanelKind::GitLog), hovered),
    );
    byteui::interaction::context_menu::wrap(
        box_el,
        Some(Message::TextInputMenuOpen(crate::app::TextInputTarget {
            id: search_field_id(),
            secure: false,
        })),
    )
}

/// 把一行 commit 的 `refs` 拼成形如 `[main][origin/main]` 的前缀文本;当前
/// HEAD 所在的本地分支加 `→` 标记(`[→main]`)。空 `refs` 返回空字符串。
/// 不在这里上色——canvas 文本整体只有一个 `Color`,没法给子串单独上色,
/// 颜色区分留给后续真的做背景色块 pill 时再处理(见 Task 4)。
fn ref_labels_text(refs: &[RefLabel], head_branch: Option<&str>) -> String {
    refs.iter()
        .map(|r| {
            let marker = if head_branch == Some(r.name.as_str()) {
                "→"
            } else {
                ""
            };
            format!("[{marker}{}]", r.name)
        })
        .collect::<Vec<_>>()
        .join("")
}

/// commit 线性列表(替代原 Canvas 拓扑图,2026-08-17 重构——见 spec
/// "架构与数据流"第 6 节)。每张卡片四行:首行图标(普通/合并)+ 作者名
/// (无作者时回退 short_sha,灰显等宽字);其下缩进三行依次是 commit 摘要、
/// 时间戳、分支标签(refs,带 HEAD 的 `→` 标记,青色;无 ref 时回退 short_sha
/// 灰显)。整行可点选中(`Message::SelectCommit`),选中态统一卡片样式(对齐
/// Todo/Files 面板既有选中行视觉语言)。
///
/// `visible_count`(`State::commit_visible_count`)客户端分页:只画前
/// `visible_count` 条,画不完时列表末尾补一个"更多"图标按钮(同
/// `homespace::home_project_list_view` 的处理方式)——不是把整个已缓存的
/// `snapshot.rows`(最多到 `DEFAULT_MAX_COMMITS`)一次性全画出来,大仓库
/// 几百条 commit 一次性铺开会让这块 `scrollable` 明显变沉。
fn commit_list_view<'a>(
    app: &impl PanelHost,
    rows: &[&'a CommitRow],
    selected: Option<CommitId>,
    head_branch: Option<&'a str>,
    visible_count: usize,
    badges: &TaskBadges,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let mut list = column![].spacing(8);
    for row in rows.iter().take(visible_count) {
        let is_selected = selected == Some(row.oid);
        let icon_kind = if row.is_merge {
            byteui::interaction::icons::IconKind::GitMerge
        } else {
            byteui::interaction::icons::IconKind::GitCommitVertical
        };
        let branch_text = ref_labels_text(&row.refs, head_branch);
        let author_or_id = row.author.clone().unwrap_or_else(|| row.short_sha.clone());
        // 新四行布局(2026-08-21 调整,对应需求"commit 卡片按 icon+作者 /
        // 摘要 / 时间 / 分支 四行显示"):
        //   第一行:图标 + 作者名(无作者回退 short_sha),灰显等宽字。
        //   第二行:commit 摘要,左缩进到图标之后。
        //   第三行:时间戳(UTC,`YYYY-MM-DD HH:MM:SS`),缩进对齐。
        //   第四行:分支标签(带 HEAD 的 `→` 标记,青色;无 ref 时回退 short_sha)。
        let line1 = row![
            byteui::interaction::icons::view(
                icon_kind,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().dim
            ),
            text(author_or_id)
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().dim)
                .font(Font::default()),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center);
        // 所属任务编号靠右;不用金色(金色是甲方动作专属)。
        let line1 = match badges.get(&row.oid).and_then(|tasks| badge_text(tasks)) {
            Some(badge) => line1
                .push(iced_widget::Space::new().width(Length::Fill))
                .push(
                    text(badge)
                        .size(byteui::theme::font::caption_sm())
                        .color(byteui::theme::color::current().dim)
                        .font(Font::default()),
                ),
            None => line1,
        };
        // 第 2~4 行不再缩进到图标之后:四行左缘都对齐图标左缘,整张卡片只有
        // 一条左边线(需求 2026-12-23)。行距 4。
        let summary_line = text(row.summary.clone())
            .size(byteui::theme::font::body())
            .color(byteui::theme::color::current().cream);
        let time_line = text(format_commit_time(row.time))
            .size(byteui::theme::font::caption_sm())
            .color(byteui::theme::color::current().dim);
        let branch_color = if row.refs.is_empty() {
            byteui::theme::color::current().dim
        } else {
            byteui::theme::color::current().cyan
        };
        let branch_line = text(branch_text)
            .size(byteui::theme::font::caption_sm())
            .color(branch_color)
            .font(Font::default());
        let line = column![line1, summary_line, time_line, branch_line].spacing(4);
        // 统一卡片样式:选中/一般/hover 三态(选中=金边、hover=金边+填充、
        // 一般态=描边),不再用左侧 3px 金竖条表示选中。卡片自身 `padding(10)`
        // (同对话列表卡片:button 自带 padding 承载,不再在外层 container 再叠
        // 一层,否则左右会变成约 20),上下内边距也随之统一为 10。
        let card = iced_widget::button(line)
            .padding(10)
            .on_press(Message::SelectCommit(row.oid))
            .width(Length::Fill)
            .style(byteui::interaction::cards::button_card(
                is_selected,
                byteui::theme::color::current().card,
            ));
        list = list.push(card);
    }
    // 还有没画出来的 commit 时,在列表末尾加一个居中的"更多"图标按钮
    // (Lucide ellipsis,无外边框/背景,hover DIM→GOLD)——点它翻下一页
    // (`Message::CommitListMore`,纯客户端状态,不问 git 要新数据)。
    if rows.len() > visible_count {
        let more_button = byteui::interaction::icons::icon_button_entry(
            byteui::interaction::icons::IconKind::Ellipsis,
            byteui::theme::icon_size::row(),
            false,
            false,
            app.hover_progress(HoverId::more(PanelKind::GitLog)),
            false,
            byteui::theme::geometry::tab_button_size(),
            true,
            Message::CommitListMore,
            |hovered| Message::Hover(HoverId::more(PanelKind::GitLog), hovered),
            t("common.more", "More", app.locale()),
        );
        list = list.push(
            container(more_button)
                .width(Length::Fill)
                .align_x(alignment::Horizontal::Center),
        );
    }
    scrollable(list)
        .direction(scrollable::Direction::Vertical(
            byteui::interaction::scrollbar::scrollbar(),
        ))
        .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style())
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// 详情头部两行之间的间距。
pub(crate) const HEADER_GAP: f32 = 6.0;
/// "时间 作者 …… 发送给 agent" 那一行的高度(同对话详情的信息行)。
pub(crate) const COMMIT_ROW_HEIGHT: f32 = 32.0;
/// 与网页正文左右内边距对齐(外层已有 `project_pane` 的内边距)。
const ROW_PAD_X: f32 = 16.0;
const SEND_ICON: &[u8] = include_bytes!("git_log/icons/send.svg");

/// 粘进 agent 终端的引用:给完整 id,agent 用 `git_log_files` 取说明与改动。
pub(crate) fn agent_reference_text(commit: CommitId, locale: &str) -> String {
    crate::i18n::panel_text_args(
        GIT_LOG_OWNER,
        "send.reference",
        "Use git commit {id} as context (fetch it with git_log_files via the dozer MCP).",
        locale,
        &[("id", &commit.to_hex())],
    )
}

pub(crate) fn no_terminal_notice() -> dozer_model::LocalizedText {
    dozer_model::LocalizedText::keyed(
        GIT_LOG_OWNER,
        "send.no_terminal",
        "No visible agent terminal to send the commit to",
    )
}

fn detail_title_row<'a>(
    app: &impl PanelHost,
    list_collapsed: bool,
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let collapse = app.list_collapse_button(crate::panel_host::CollapseButton {
        kind: PanelKind::GitLog,
        collapsed: list_collapsed,
        hover_id: crate::app::HoverId::list_collapse(PanelKind::GitLog),
        tooltip_collapse: crate::i18n::host_text("panel.collapse_list", "Collapse list", locale)
            .into(),
        tooltip_expand: crate::i18n::host_text("panel.expand_list", "Expand list", locale).into(),
        on_select: Message::ToggleListCollapse,
        on_hover: Message::ListCollapseHover,
    });
    crate::chrome::homespace::home_panel_head_with_actions(
        byteui::interaction::icons::IconKind::GitGraph,
        "Git",
        Some(collapse),
    )
}

/// 提交信息行。没有载入中的提交时占住同样的高度,网页位置才不会跳。
fn commit_row<'a>(
    state: &'a State,
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let mut line = row![].spacing(6).align_y(Alignment::Center);
    if let Some(Ok(detail)) = &state.detail {
        let caption = byteui::theme::font::caption_sm();
        let dim = byteui::theme::color::current().dim;
        let time_ms = u64::try_from(detail.time_unix).unwrap_or(0) * 1000;
        let author = detail
            .author_name
            .as_deref()
            .map(str::trim)
            .unwrap_or_default();
        line = line
            .push(
                text(dozer_panel_todo::format_todo_datetime(time_ms))
                    .size(caption)
                    .color(dim),
            )
            .push(text(author.to_string()).size(caption).color(dim))
            .push(iced_widget::space::horizontal())
            .push(dozer_ui::action_button::action_button(
                dozer_ui::action_button::ActionButton {
                    icon: SEND_ICON,
                    label: t("send.to_agent", "Send to agent", locale),
                    busy: false,
                    on_press: Some(Message::SendToAgent(detail.commit)),
                },
            ));
    }
    container(line)
        .width(Length::Fill)
        .height(Length::Fixed(COMMIT_ROW_HEIGHT))
        .padding([0.0, ROW_PAD_X])
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .into()
}

/// 渲染 Git Log 面板:左 commit 列表 | 左右可拖拽分隔线 | 右提交详情网页。
/// 纯函数——不碰 `App`/`Workspace` 内部状态,左右 split 比例由内核(`app.rs`)
/// 持有并传进来(与 Todo/Project 面板"内核传 split 值进来"的既有模式一致);
/// 右侧网页是原生 wry 子视图,这里只留几何占位。
pub fn view<'a>(
    app: &impl PanelHost,
    state: &'a State,
    git_log_split: f32,
    mirror: bool,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let locale = app.locale().to_string();
    let error = state
        .error
        .as_ref()
        .map(|e| crate::i18n::render_localized(e, &locale));
    // 内容列(右侧提交详情网页)内边距对齐文件树面板(`project_pane`,8):
    // 与文件树/项目面板错位会破坏 webview 几何对齐。列表列另走对话列表面板
    // 的 `conversation_list_pane`(12),见下方注释。
    let pad = theme::region::project_pane().padding;
    // 列表列(commit 列表)水平内边距对齐对话列表面板
    // (`conversation_list_pane`,12);垂直仍用 `project_pane`。空/加载态是单列
    // 铺满面板,同样按列表列的水平 inset 排布,免得 header 在"有/无提交"间
    // 左右跳一下。
    let list_pad = theme::region::conversation_list_pane().padding;
    let list_box_pad = iced_widget::core::Padding {
        top: pad.top,
        right: list_pad.right,
        bottom: pad.bottom,
        left: list_pad.left,
    };
    let head = crate::chrome::homespace::home_panel_head(
        byteui::interaction::icons::IconKind::GitGraph,
        "Git",
    );

    let loading = state.pending.is_some();
    let Some(snapshot) = state.cache.as_ref() else {
        if loading {
            return container(
                column![
                    head,
                    loading_hint_localized(
                        byteui::feedback::math_curve::Curve::RoseThree,
                        "empty.loading",
                        "Loading…",
                        &locale,
                        48.0,
                    ),
                ]
                .spacing(8)
                .padding(list_box_pad)
                .height(Length::Fill),
            )
            .into();
        }
        return container(
            column![
                head,
                text(t("empty.no_project", "No project open", &locale))
                    .size(byteui::theme::font::caption())
                    .color(byteui::theme::color::current().dim)
            ]
            .spacing(8)
            .padding(list_box_pad),
        )
        .into();
    };
    if snapshot.rows.is_empty() {
        return container(
            column![
                head,
                text(t("empty.no_commits", "No commits to show", &locale))
                    .size(byteui::theme::font::caption())
                    .color(byteui::theme::color::current().dim)
            ]
            .spacing(8)
            .padding(list_box_pad),
        )
        .into();
    }

    let head_branch = snapshot.head_branch();
    let mut left = column![head].spacing(8);
    if let Some(err) = error {
        left = left.push(
            text(err)
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().red),
        );
    }
    left = left.push(commit_search_box(app, state));
    let filtered = filter_commit_rows(&snapshot.rows, &state.search);
    if filtered.is_empty() {
        left = left.push(
            text(t("empty.no_match", "No matches", &locale))
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().dim),
        );
    } else {
        left = left.push(commit_list_view(
            app,
            &filtered,
            state.selected,
            head_branch,
            state.commit_visible_count(),
            &state.task_badges,
        ));
    }
    left = left.push(git_panel_footer_bar(state, head_branch, &locale));
    let left_with_picker = iced_widget::stack![
        container(left).width(Length::Fill).height(Length::Fill),
        branch_picker_view(state, head_branch, &locale),
    ];

    let (list_portion, content_portion) = crate::workspace::split_portions(git_log_split);
    // 右侧整列由提交详情网页(`dozer://git-commit-content/`)占用:原生
    // wry 子视图恒在 iced 之上,这里只留几何占位,不重复绘制。
    let list_collapsed = app.list_collapsed(PanelKind::GitLog);
    let right: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> = column![
        detail_title_row(app, list_collapsed, &locale),
        commit_row(state, &locale),
        iced_widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
    ]
    .spacing(HEADER_GAP)
    .width(Length::Fill)
    .height(Length::Fill)
    .into();

    // 水平内边距下放到两列各自承担:列表列对齐对话列表面板
    // (`conversation_list_pane`,水平 12),内容列对齐文件树/预览
    // (`project_pane`,水平 8)——与对话面板"列表 12 / 内容 8"的既有分工一致
    // (用户反馈 commit 列表两侧边距太贴边)。垂直内边距仍由 body 统一施加,
    // 保证 header/footer 的上下留白不变。这样改同时让
    // `webview_geometry::git_log_diff_pane_bounds_for` 的 diff 落点更贴合真实
    // 布局:body 不再有水平内边距后,配对列宽 = 区宽 - 分隔线,与几何口径一致。
    let left_box = container(left_with_picker)
        .width(Length::FillPortion(list_portion))
        .padding(iced_widget::core::Padding {
            top: 0.0,
            right: list_pad.right,
            bottom: 0.0,
            left: list_pad.left,
        });
    let right_box = container(right)
        .width(Length::FillPortion(content_portion))
        .padding(iced_widget::core::Padding {
            top: 0.0,
            right: pad.right,
            bottom: 0.0,
            left: pad.left,
        });
    let divider = crate::app::divider_bar(
        crate::app::Divider::GitLogSplit,
        byteui::theme::color::current().bg,
        byteui::theme::color::current().bg,
        Message::ColumnDragStart,
    );
    let body = if list_collapsed {
        row![right_box]
    } else if mirror {
        row![right_box, divider, left_box]
    } else {
        row![left_box, divider, right_box]
    };
    body.width(Length::Fill)
        .height(Length::Fill)
        .padding(iced_widget::core::Padding {
            top: pad.top,
            right: 0.0,
            bottom: pad.bottom,
            left: 0.0,
        })
        .into()
}

/// 左侧面板底部 footbar:完全照抄文件树面板的 `git_footer_bar` 结构——顶部
/// 一条 1px 分隔线 + 一行(左:`GitBranch` 图标 + 当前分支名;右:分支切换
/// chevron),`spacing(6)`、`align_y(Center)`、外层 `padding([6,0])`、背景
/// 透明。分支切换走 `BranchPickerOpen`/`BranchPickerClose`;下拉层仍是左侧
/// 面板局部 `stack!`(`branch_picker_view`)。
fn git_panel_footer_bar<'a>(
    state: &'a State,
    head_branch: Option<&'a str>,
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let branch_label = text(
        head_branch
            .map(str::to_string)
            .unwrap_or_else(|| t("branch.none", "(no branch)", locale)),
    )
    .size(byteui::theme::font::label())
    .color(byteui::theme::color::current().cream);

    let switch = iced_widget::button(byteui::interaction::icons::view(
        if state.branch_picker_open {
            byteui::interaction::icons::IconKind::ChevronUp
        } else {
            byteui::interaction::icons::IconKind::ChevronDown
        },
        byteui::theme::icon_size::row(),
        byteui::theme::color::current().cream,
    ))
    .on_press_maybe(
        (!state.branch_switch_pending).then_some(if state.branch_picker_open {
            Message::BranchPickerClose
        } else {
            Message::BranchPickerOpen
        }),
    )
    .padding(6)
    .style(|_t: &iced_widget::Theme, _s| iced_widget::button::Style {
        background: None,
        text_color: byteui::theme::color::current().cream,
        border: Border {
            color: byteui::theme::color::current().border,
            width: 0.0,
            radius: 4.0.into(),
        },
        ..iced_widget::button::Style::default()
    });

    let bar = row![
        byteui::interaction::icons::view(
            byteui::interaction::icons::IconKind::GitBranch,
            byteui::theme::icon_size::row(),
            byteui::theme::color::current().cream,
        ),
        branch_label,
        iced_widget::space::horizontal(),
        switch,
    ]
    .spacing(6)
    .align_y(alignment::Vertical::Center);

    let top_line = container(iced_widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(|_t: &iced_widget::Theme| container::Style {
            background: Some(byteui::theme::color::current().border.into()),
            ..container::Style::default()
        });

    container(column![top_line, bar].spacing(4))
        .width(Length::Fill)
        .padding([6, 0])
        .style(|_t: &iced_widget::Theme| container::Style {
            background: None,
            ..container::Style::default()
        })
        .into()
}

/// 分支下拉展开层:局部 `stack!`(不是 window-wide overlay,只覆盖左侧
/// Git 面板范围),视觉风格照抄 `files.rs::branch_picker_popup`(CARD 底/
/// BORDER 描边/当前分支 GOLD 高亮),但状态完全独立(不读 `files::
/// WorkspaceState`)。`branch_switch_pending` 时全部禁用并显示"切换中…"。
fn branch_picker_view<'a>(
    state: &'a State,
    head_branch: Option<&'a str>,
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    if !state.branch_picker_open {
        return iced_widget::Space::new().into();
    }
    // 分支下拉里出现的纯文字态(切换中/暂无分支)不套按钮,直接进 items。
    let mut items: Vec<Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer>> =
        Vec::new();
    if state.branch_switch_pending {
        items.push(
            text(t("branch.switching", "Switching…", locale))
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().dim)
                .into(),
        );
    }
    if state.branches.is_empty() {
        items.push(
            text(t("branch.empty", "No local branches", locale))
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().dim)
                .into(),
        );
    }
    // dirty(有未提交改动)时锁定除当前分支外的其余分支;切换请求进行中时
    // 全部锁定——跟 `git_panel_footer_bar` 的 `branch_switch_pending` 禁用
    // 语义一致。单项统一走 `crate::chrome::menu::item_row_fill`:同一套 hover/
    // 锁定样式,但整行撑满 Git 面板宽度(窄面板里好用)。
    for name in &state.branches {
        let is_current = Some(name.as_str()) == head_branch;
        let locked = state.branch_switch_pending || (state.dirty && !is_current);
        let color = if is_current {
            byteui::theme::color::current().gold
        } else if locked {
            byteui::theme::color::current().dim
        } else {
            byteui::theme::color::current().body
        };
        let label = if is_current && state.dirty {
            format!("{name} (Uncommitted)")
        } else {
            name.clone()
        };
        items.push(crate::chrome::menu::item_row_fill(
            None,
            label,
            color,
            (!locked && !is_current).then(|| Message::BranchSwitch(name.clone())),
        ));
    }
    // 面板壳走 `crate::chrome::menu::shell`(context_menu 表面 = 文件树右键菜单基准)。
    let panel: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> =
        crate::chrome::menu::shell_frosted(items, Length::Fill);
    // 下拉层锚定在左侧面板底部、footbar 正上方:全高 stack 铺一层透明
    // `dismiss` 用于"点外关闭",面板用 `Space::Fill` 顶到最底,从 footbar
    // 上方弹出(与文件树 `branch_picker_popup` 钉在 git 底栏上方的语义一致,
    // 而非 `height(Shrink)` 时浮到面板顶部)。
    let dismiss = iced_widget::MouseArea::new(
        iced_widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::BranchPickerClose);
    let positioned = column![iced_widget::Space::new().height(Length::Fill), panel,]
        .width(Length::Fill)
        .height(Length::Fill);
    iced_widget::stack![dismiss, positioned]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// commit 时间戳格式化,`YYYY-MM-DD HH:MM:SS`。不引入 `chrono`——用标准库
/// 手工做民用历换算(Howard Hinnant 的 `civil_from_days`,与 `todo.rs` 里
/// 那份同源)。展示的是 UTC(不依赖本地时区,也不引入时区库——commit 列表
/// 的时间戳是纯展示态,UTC 足够)。
fn format_commit_time(unix_secs: i64) -> String {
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
/// 范围覆盖 1970..=2100,足够 commit 时间戳用。与 `todo.rs` 的同名函数同源
/// (那个是模块私有,不便跨模块复用,这里照抄一份)。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_oid(n: u8) -> CommitId {
        format!("{n:02x}").repeat(20).parse().unwrap()
    }

    fn snapshot_at(repo_path: &Path, max_count: usize) -> GitLogSnapshot {
        GitLogSnapshot {
            repo_path: repo_path.to_path_buf(),
            rows: Vec::new(),
            head_branch: None,
            max_count,
        }
    }

    fn snapshot_with_row(
        repo_path: &Path,
        oid: CommitId,
        short_sha: &str,
        summary: &str,
        author: Option<&str>,
        time: i64,
    ) -> GitLogSnapshot {
        GitLogSnapshot {
            repo_path: repo_path.to_path_buf(),
            rows: vec![CommitRow {
                short_sha: short_sha.into(),
                summary: summary.into(),
                author: author.map(str::to_string),
                refs: Vec::new(),
                oid,
                time,
                is_merge: false,
            }],
            head_branch: None,
            max_count: 10,
        }
    }

    #[tokio::test]
    async fn select_commit_resets_scroll_detail_state_and_spawns_load() {
        let repo = PathBuf::from("/tmp/repo");
        let mut state = State {
            cache: Some(snapshot_at(&repo, 10)),
            selected_file: Some("a.txt".into()),
            file_limit: 900,
            expanded_files: BTreeMap::from([(
                "a.txt".into(),
                ExpandedDiff {
                    body: bytegit::DiffBody::Binary,
                    additions: 0,
                    deletions: 0,
                },
            )]),
            file_view: Some(FileViewSlot {
                path: "a.txt".into(),
                result: None,
            }),
            ..State::default()
        };
        let oid = test_oid(1);
        let handle = tokio::runtime::Handle::current();
        let result = update(&mut state, Message::SelectCommit(oid), &handle, |_| {});
        assert!(result.is_none());
        assert_eq!(state.selected, Some(oid));
        assert!(state.detail.is_none());
        assert!(state.selected_file.is_none());
        assert_eq!(state.file_limit, INITIAL_FILE_CARDS);
        assert!(state.expanded_files.is_empty());
        assert!(state.file_view.is_none());
    }

    #[tokio::test]
    async fn detail_loaded_writes_only_for_current_commit() {
        let repo = PathBuf::from("/tmp/repo");
        let oid = test_oid(3);
        let mut state = State {
            cache: Some(snapshot_at(&repo, 10)),
            selected: Some(oid),
            ..State::default()
        };
        let handle = tokio::runtime::Handle::current();
        let detail = CommitDetail {
            commit: oid,
            title: "t".into(),
            body: String::new(),
            author_name: None,
            author_email: None,
            time_unix: 0,
            parents: Vec::new(),
            refs: Default::default(),
            additions: 0,
            deletions: 0,
            files: Vec::new(),
        };
        update(
            &mut state,
            Message::DetailLoaded(repo.clone(), oid, Ok(detail)),
            &handle,
            |_| {},
        );
        assert!(matches!(state.detail, Some(Ok(_))));
        // 迟到的别的提交结果被丢弃
        let mut other_state = State {
            cache: Some(snapshot_at(&repo, 10)),
            selected: Some(oid),
            detail: None,
            ..State::default()
        };
        update(
            &mut other_state,
            Message::DetailLoaded(
                repo,
                test_oid(4),
                Err(dozer_model::LocalizedText::literal(GIT_LOG_OWNER, "boom")),
            ),
            &handle,
            |_| {},
        );
        assert!(other_state.detail.is_none());
    }

    #[tokio::test]
    async fn request_refresh_keeps_the_open_detail() {
        let repo = PathBuf::from("/tmp/repo");
        let mut state = State {
            selected: Some(test_oid(8)),
            selected_file: Some("a.txt".into()),
            detail: Some(Ok(CommitDetail {
                commit: test_oid(8),
                title: "t".into(),
                body: String::new(),
                author_name: None,
                author_email: None,
                time_unix: 0,
                parents: Vec::new(),
                refs: Default::default(),
                additions: 0,
                deletions: 0,
                files: Vec::new(),
            })),
            ..State::default()
        };
        let handle = tokio::runtime::Handle::current();
        request_refresh(&mut state, repo.clone(), 50, &handle, |_| {});
        assert_eq!(state.selected, Some(test_oid(8)));
        assert!(state.detail.is_some());
        assert_eq!(state.selected_file.as_deref(), Some("a.txt"));
        assert!(
            state
                .pending
                .as_ref()
                .is_some_and(|p| p.repo_path == repo && p.max_count == 50)
        );
    }

    #[test]
    fn content_webview_desired_only_with_nonempty_commit_list() {
        assert!(!State::default().content_webview_desired());
        let repo = PathBuf::from("/tmp/repo");
        let empty = State {
            cache: Some(snapshot_at(&repo, 10)),
            ..State::default()
        };
        assert!(!empty.content_webview_desired(), "空提交列表不显示右列");
        let with_rows = State {
            cache: Some(snapshot_with_row(
                &repo,
                test_oid(1),
                "0101010",
                "x",
                None,
                1,
            )),
            ..State::default()
        };
        assert!(with_rows.content_webview_desired());
    }

    #[test]
    fn selection_returns_selected_row_and_clicked_file() {
        let repo = PathBuf::from("/tmp/repo");
        let oid = test_oid(3);
        let state = State {
            cache: Some(snapshot_with_row(
                &repo,
                oid,
                "0303030",
                "fix the thing",
                Some("Alice"),
                1_700_000_000,
            )),
            selected: Some(oid),
            selected_file: Some("src/a.rs".into()),
            ..State::default()
        };
        let selection = state.selection(&repo, true);
        assert_eq!(selection.reason, None);
        assert_eq!(selection.selected_file.as_deref(), Some("src/a.rs"));
        assert_eq!(selection.selected.unwrap().id, oid.to_hex());

        let closed = state.selection(&repo, false);
        assert_eq!(closed.selected, None);
        assert_eq!(closed.selected_file, None);
        assert_eq!(closed.reason.as_deref(), Some("Git Log 面板没有打开"));
    }

    #[test]
    fn filter_commit_rows_matches_summary_case_insensitively() {
        let rows = vec![
            CommitRow {
                short_sha: "abc1234".to_string(),
                summary: "Fix Login Bug".to_string(),
                author: None,
                refs: Vec::new(),
                oid: test_oid(0),
                time: 0,
                is_merge: false,
            },
            CommitRow {
                short_sha: "def5678".to_string(),
                summary: "refactor parser".to_string(),
                author: None,
                refs: Vec::new(),
                oid: test_oid(1),
                time: 0,
                is_merge: false,
            },
        ];
        assert_eq!(filter_commit_rows(&rows, "").len(), 2);
        let filtered = filter_commit_rows(&rows, "login");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].summary, "Fix Login Bug");
        assert!(filter_commit_rows(&rows, "不存在").is_empty());
    }

    #[tokio::test]
    async fn search_submit_commits_draft_and_resets_pages() {
        let handle = tokio::runtime::Handle::current();
        let mut state = State {
            pages: 3,
            search_draft: "login".to_string(),
            ..State::default()
        };
        assert!(update(&mut state, Message::SearchSubmit, &handle, |_| {}).is_none());
        assert_eq!(state.search, "login");
        assert_eq!(state.pages, 0);
    }

    #[test]
    fn branch_picker_data_lists_sorted_branches_and_flags_dirtiness() {
        use bytegit::testutil::TempRepo;
        let t = TempRepo::new();
        t.commit_file("a.txt", "x\n", "one");
        t.branch("feature");
        let branches = vec!["feature".to_string(), "main".to_string()];
        assert_eq!(load_branch_picker_data(t.path()), (branches.clone(), false));
        t.write_untracked("new.txt", "y");
        assert_eq!(load_branch_picker_data(t.path()), (branches, true));
        assert_eq!(
            load_branch_picker_data(&t.path().join("nope")),
            (Vec::new(), false)
        );
    }

    #[test]
    fn build_snapshot_reports_commits_and_head_branch() {
        use bytegit::testutil::TempRepo;
        let t = TempRepo::new();
        t.commit_file("a.txt", "one\n", "root");
        t.commit_file("a.txt", "two\n", "second");
        let snapshot = build(t.path(), 10).unwrap();
        assert_eq!(snapshot.rows.len(), 2);
        assert_eq!(snapshot.head_branch(), Some("main"));
        assert_eq!(snapshot.rows[0].summary, "second");
        assert_eq!(snapshot.rows[1].summary, "root");
    }

    #[test]
    fn build_against_merge_repo_and_populates_time_and_flags() {
        use bytegit::testutil::TempRepo;
        let t = TempRepo::new();
        t.commit_file("a.txt", "one\n", "root");
        t.branch("side");
        t.checkout("side");
        t.commit_file("b.txt", "side\n", "side work");
        t.checkout("main");
        t.commit_file("c.txt", "main\n", "main work");
        t.merge_commit("side", "merge side");
        let snapshot = build(t.path(), DEFAULT_MAX_COMMITS).expect("temp repo should build");
        assert_eq!(snapshot.rows.len(), 4);
        let merge = snapshot
            .rows
            .iter()
            .find(|r| r.is_merge)
            .expect("merge row");
        assert_eq!(merge.summary, "merge side");
        let repo = Repo::discover(t.path()).unwrap();
        let parents: std::collections::HashMap<CommitId, usize> = repo
            .log(bytegit::LogOptions::new(DEFAULT_MAX_COMMITS))
            .unwrap()
            .into_iter()
            .map(|c| (c.id, c.parents.len()))
            .collect();
        for row in &snapshot.rows {
            assert_eq!(row.is_merge, parents[&row.oid] >= 2);
            assert!(row.time > 1_577_836_800, "commit time should be recent");
        }
    }

    #[test]
    fn build_marks_head_branch_and_labels() {
        use bytegit::testutil::TempRepo;
        let t = TempRepo::new();
        t.commit_file("a.txt", "one\n", "root");
        t.branch("feature");
        let snapshot = build(t.path(), 50).unwrap();
        let head = snapshot.head_branch().expect("head branch").to_string();
        assert_eq!(head, "main");
        let has_head = snapshot.rows.iter().any(|row| {
            row.refs
                .iter()
                .any(|r| r.name == head && r.kind == RefKind::LocalBranch)
        });
        assert!(has_head, "head branch label missing");
        assert!(
            snapshot
                .rows
                .iter()
                .any(|row| row.refs.iter().any(|r| r.name == "feature"))
        );
    }

    #[test]
    fn build_respects_max_count() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        let small = build(repo_root, 5).unwrap();
        let bigger = build(repo_root, 50).unwrap();
        assert!(small.rows.len() <= 5);
        assert!(bigger.rows.len() > small.rows.len());
        assert_eq!(small.max_count(), 5);
        for (a, b) in small.rows.iter().zip(bigger.rows.iter()) {
            assert_eq!(a.short_sha, b.short_sha);
            assert_eq!(a.is_merge, b.is_merge);
        }
    }

    #[test]
    fn ref_labels_text_and_format_commit_time() {
        let refs = vec![
            RefLabel {
                name: "main".into(),
                kind: RefKind::LocalBranch,
            },
            RefLabel {
                name: "origin/main".into(),
                kind: RefKind::RemoteBranch,
            },
        ];
        assert_eq!(ref_labels_text(&refs, Some("main")), "[→main][origin/main]");
        assert_eq!(
            ref_labels_text(&refs, Some("feature")),
            "[main][origin/main]"
        );
        assert_eq!(ref_labels_text(&[], Some("main")), "");
        assert_eq!(format_commit_time(1_786_958_551), "2026-08-17 09:22:31");
        assert_eq!(format_commit_time(0), "1970-01-01 00:00:00");
        assert_eq!(format_commit_time(-5), "1970-01-01 00:00:00");
    }

    #[tokio::test]
    async fn select_commit_without_cache_spawns_nothing() {
        let mut state = State::default();
        let oid = test_oid(2);
        let handle = tokio::runtime::Handle::current();
        assert!(
            update(&mut state, Message::SelectCommit(oid), &handle, |_| {
                panic!("no cache should not emit")
            })
            .is_none()
        );
        assert_eq!(state.selected, Some(oid));
    }

    #[tokio::test]
    async fn detail_loaded_discarded_when_repo_path_or_selected_mismatches() {
        let handle = tokio::runtime::Handle::current();
        let repo = PathBuf::from("/tmp/repo");
        let mut state = State {
            cache: Some(snapshot_at(Path::new("/tmp/a"), 10)),
            selected: Some(test_oid(4)),
            ..State::default()
        };
        update(
            &mut state,
            Message::DetailLoaded(
                PathBuf::from("/tmp/b"),
                test_oid(4),
                Ok(CommitDetail {
                    commit: test_oid(4),
                    title: "t".into(),
                    body: String::new(),
                    author_name: None,
                    author_email: None,
                    time_unix: 0,
                    parents: Vec::new(),
                    refs: Default::default(),
                    additions: 0,
                    deletions: 0,
                    files: Vec::new(),
                }),
            ),
            &handle,
            |_| {},
        );
        assert!(state.detail.is_none(), "repo path mismatch drops result");

        let mut state = State {
            cache: Some(snapshot_at(&repo, 10)),
            selected: Some(test_oid(5)),
            ..State::default()
        };
        update(
            &mut state,
            Message::DetailLoaded(
                repo,
                test_oid(6),
                Err(dozer_model::LocalizedText::literal(GIT_LOG_OWNER, "boom")),
            ),
            &handle,
            |_| {},
        );
        assert!(state.detail.is_none(), "selected mismatch drops result");
    }

    #[tokio::test]
    async fn branch_picker_and_branch_switch_state_transitions() {
        let handle = tokio::runtime::Handle::current();
        let mut state = State::default();
        update(&mut state, Message::BranchPickerOpen, &handle, |_| {});
        assert!(state.branch_picker_open);
        update(&mut state, Message::BranchPickerClose, &handle, |_| {});
        assert!(!state.branch_picker_open);

        let repo = PathBuf::from("/tmp/repo");
        let mut state = State {
            cache: Some(snapshot_at(&repo, 10)),
            ..State::default()
        };
        update(
            &mut state,
            Message::BranchesLoaded(repo.clone(), vec!["main".into(), "dev".into()], true),
            &handle,
            |_| {},
        );
        assert_eq!(state.branches, vec!["main".to_string(), "dev".to_string()]);
        assert!(state.dirty);
        update(
            &mut state,
            Message::BranchesLoaded(PathBuf::from("/tmp/b"), vec!["x".into()], true),
            &handle,
            |_| {},
        );
        assert_eq!(state.branches, vec!["main".to_string(), "dev".to_string()]);

        state.branch_picker_open = true;
        state.branch_switch_pending = true;
        update(
            &mut state,
            Message::BranchSwitchDone(Ok(())),
            &handle,
            |_| {},
        );
        assert!(!state.branch_picker_open);
        assert!(!state.branch_switch_pending);
        assert!(state.error.is_none());

        state.branch_switch_pending = true;
        update(
            &mut state,
            Message::BranchSwitchDone(Err(dozer_model::LocalizedText::literal(
                GIT_LOG_OWNER,
                "checkout failed",
            ))),
            &handle,
            |_| {},
        );
        assert!(!state.branch_switch_pending);
        assert_eq!(
            state
                .error
                .as_ref()
                .map(|e| crate::i18n::render_localized(e, "zh-CN"))
                .as_deref(),
            Some("checkout failed")
        );
    }

    #[tokio::test]
    async fn snapshot_loaded_lands_and_drops_stale_or_errors() {
        let repo = PathBuf::from("/tmp/repo");
        let handle = tokio::runtime::Handle::current();
        let mut state = State {
            pending: Some(PendingSnapshot {
                repo_path: repo.clone(),
                max_count: 10,
                generation: 7,
            }),
            ..State::default()
        };
        update(
            &mut state,
            Message::SnapshotLoaded(repo.clone(), 20, 8, Ok(snapshot_at(&repo, 20))),
            &handle,
            |_| {},
        );
        assert!(state.cache.is_none(), "stale generation dropped");
        assert!(
            state
                .pending
                .as_ref()
                .is_some_and(|p| p.repo_path == repo && p.max_count == 10 && p.generation == 7)
        );
        update(
            &mut state,
            Message::SnapshotLoaded(repo.clone(), 10, 7, Ok(snapshot_at(&repo, 10))),
            &handle,
            |_| {},
        );
        assert!(state.cache.is_some());
        assert!(state.pending.is_none());

        let mut state = State {
            cache: Some(snapshot_at(&repo, 10)),
            pending: Some(PendingSnapshot {
                repo_path: repo.clone(),
                max_count: 10,
                generation: 7,
            }),
            ..State::default()
        };
        update(
            &mut state,
            Message::SnapshotLoaded(
                repo,
                10,
                7,
                Err(dozer_model::LocalizedText::literal(GIT_LOG_OWNER, "boom")),
            ),
            &handle,
            |_| {},
        );
        assert!(state.cache.is_none());
        assert!(state.error.is_some());
    }

    #[tokio::test]
    async fn older_result_cannot_clear_newer_pending_request() {
        let repo = PathBuf::from("/tmp/repo");
        let handle = tokio::runtime::Handle::current();
        let mut state = State::default();
        request_refresh(&mut state, repo.clone(), 50, &handle, |_| {});
        let older = state.pending.as_ref().unwrap().generation;
        request_refresh(&mut state, repo.clone(), 50, &handle, |_| {});
        let newer = state.pending.as_ref().unwrap().generation;
        assert!(newer > older);
        update(
            &mut state,
            Message::SnapshotLoaded(repo.clone(), 50, older, Ok(snapshot_at(&repo, 50))),
            &handle,
            |_| {},
        );
        assert!(state.cache.is_none());
        assert_eq!(state.pending.as_ref().map(|p| p.generation), Some(newer));
        update(
            &mut state,
            Message::SnapshotLoaded(repo.clone(), 50, newer, Ok(snapshot_at(&repo, 50))),
            &handle,
            |_| {},
        );
        assert!(state.cache.is_some());
        assert!(state.pending.is_none());
    }

    #[test]
    fn cache_and_paging_helpers() {
        let repo = PathBuf::from("/tmp/repo");
        let with_cache = State {
            cache: Some(snapshot_at(&repo, 37)),
            ..State::default()
        };
        assert_eq!(with_cache.cache_max_count(), 37);
        assert_eq!(with_cache.cache_repo_path(), Some(repo.as_path()));
        assert_eq!(State::default().cache_max_count(), DEFAULT_MAX_COMMITS);
        assert_eq!(State::default().commit_visible_count(), COMMIT_PAGE_SIZE);
    }

    #[tokio::test]
    async fn commit_list_more_advances_one_page_per_click() {
        let mut state = State::default();
        let handle = tokio::runtime::Handle::current();
        assert!(update(&mut state, Message::CommitListMore, &handle, |_| {}).is_none());
        assert_eq!(state.commit_visible_count(), 2 * COMMIT_PAGE_SIZE);
        assert!(update(&mut state, Message::CommitListMore, &handle, |_| {}).is_none());
        assert_eq!(state.commit_visible_count(), 3 * COMMIT_PAGE_SIZE);
    }

    #[test]
    fn selection_edge_cases() {
        let repo = PathBuf::from("/tmp/repo");
        let oid = test_oid(3);
        let huge = "长".repeat(3_000);
        let state = State {
            cache: Some(snapshot_with_row(&repo, oid, "0303030", &huge, None, 1)),
            selected: Some(oid),
            ..State::default()
        };
        let selected = state.selection(&repo, true).selected.expect("selected");
        assert_eq!(
            selected.summary.chars().count(),
            dozer_git_log::history::SUMMARY_MAX_CHARS
        );

        let other_project = State {
            cache: Some(snapshot_with_row(
                Path::new("/tmp/other"),
                oid,
                "0303030",
                "x",
                None,
                1,
            )),
            selected: Some(oid),
            selected_file: Some("src/a.rs".into()),
            ..State::default()
        };
        let selection = other_project.selection(&repo, true);
        assert_eq!(selection.selected, None);
        assert_eq!(selection.selected_file, None);
        assert_eq!(
            selection.reason.as_deref(),
            Some("Git Log 面板当前显示的不是这个项目")
        );

        let no_selection = State {
            cache: Some(snapshot_with_row(&repo, oid, "0303030", "x", None, 1)),
            ..State::default()
        };
        assert_eq!(
            no_selection.selection(&repo, true).reason.as_deref(),
            Some("还没有选中任何提交")
        );

        let stale = State {
            cache: Some(snapshot_with_row(&repo, oid, "0303030", "x", None, 1)),
            selected: Some(test_oid(7)),
            ..State::default()
        };
        assert_eq!(
            stale.selection(&repo, true).reason.as_deref(),
            Some("选中的提交不在当前的提交列表里")
        );
    }

    #[tokio::test]
    async fn request_project_refresh_clears_stale_project_state() {
        let old_repo = PathBuf::from("/tmp/old-repo");
        let new_repo = PathBuf::from("/tmp/new-repo");
        let oid = test_oid(9);
        let mut state = State {
            cache: Some(snapshot_at(&old_repo, 10)),
            selected: Some(oid),
            detail: Some(Ok(CommitDetail {
                commit: oid,
                title: "t".into(),
                body: String::new(),
                author_name: None,
                author_email: None,
                time_unix: 0,
                parents: Vec::new(),
                refs: Default::default(),
                additions: 0,
                deletions: 0,
                files: Vec::new(),
            })),
            selected_file: Some("a.rs".to_string()),
            expanded_files: BTreeMap::from([(
                "a.rs".into(),
                ExpandedDiff {
                    body: bytegit::DiffBody::Binary,
                    additions: 0,
                    deletions: 0,
                },
            )]),
            file_view: Some(FileViewSlot {
                path: "a.rs".into(),
                result: None,
            }),
            ..State::default()
        };
        let handle = tokio::runtime::Handle::current();
        request_project_refresh(&mut state, new_repo.clone(), 50, &handle, |_| {});
        assert!(state.cache.is_none());
        assert!(state.selected_file.is_none());
        assert!(state.selected.is_none());
        assert!(state.detail.is_none());
        assert!(state.expanded_files.is_empty());
        assert!(state.file_view.is_none());
        assert!(
            state
                .pending
                .as_ref()
                .is_some_and(|p| p.repo_path == new_repo && p.max_count == 50)
        );
    }

    #[test]
    fn branch_picker_data_in_non_repo_and_subdirectory() {
        use bytegit::testutil::TempRepo;
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_branch_picker_data(dir.path()), (Vec::new(), false));
        let t = TempRepo::new();
        t.commit_file("sub/a.txt", "x\n", "one");
        t.write_untracked("new.txt", "y");
        assert_eq!(
            load_branch_picker_data(&t.path().join("sub")),
            (vec!["main".to_string()], true)
        );
    }

    #[test]
    fn agent_reference_names_the_full_commit_id() {
        let id: CommitId = "0123456789abcdef0123456789abcdef01234567".parse().unwrap();
        for locale in ["en", "zh-CN"] {
            let text = agent_reference_text(id, locale);
            assert!(text.contains(&id.to_hex()), "{text}");
            assert!(text.contains("git_log_files"), "{text}");
        }
        assert!(agent_reference_text(id, "zh-CN").contains("提交"));
    }

    #[test]
    fn select_before_the_snapshot_is_applied_after_it_loads() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let repo = PathBuf::from("/nowhere");
        let oid = CommitId::from_str(&"a".repeat(40)).unwrap();
        let mut state = State {
            pending: Some(PendingSnapshot {
                repo_path: repo.clone(),
                max_count: 10,
                generation: 1,
            }),
            ..Default::default()
        };
        assert!(!state.select_when_loaded(oid));
        update(
            &mut state,
            Message::SnapshotLoaded(repo.clone(), 10, 1, Ok(snapshot_at(&repo, 10))),
            runtime.handle(),
            |_| {},
        );
        assert_eq!(state.selected, Some(oid));
        assert!(state.select_when_loaded(oid), "快照就绪后直接选");
    }

    fn hit(todo_id: i64, possible: bool) -> CommitTask {
        CommitTask {
            todo_id,
            title: String::new(),
            state: TaskState::Pending,
            possible,
            verdict: None,
            by_review_only: false,
        }
    }

    #[test]
    fn badge_lists_confirmed_tasks_only() {
        let tasks: Vec<CommitTask> = (1..=5).map(|id| hit(id, false)).collect();
        assert_eq!(badge_text(&tasks).as_deref(), Some("#1 #2 #3 +2"));
        assert_eq!(
            badge_text(&[hit(1, true), hit(2, false)]).as_deref(),
            Some("#2")
        );
        assert_eq!(badge_text(&[hit(1, true)]), None);
        let mut reviewed = hit(3, false);
        reviewed.by_review_only = true;
        assert_eq!(badge_text(&[reviewed]), None);
    }

    /// 同时最多一个在算、一个排队:算的过程中再多次请求,只补算一次。
    #[test]
    fn badge_requests_are_coalesced() {
        let mut state = State {
            cache: Some(snapshot_at(Path::new("/repo"), 20)),
            ..State::default()
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let finish = |state: &mut State, generation| {
            let msg = Message::TaskBadgesLoaded(
                PathBuf::from("/repo"),
                generation,
                Some(TaskBadges::new()),
            );
            update(state, msg, rt.handle(), |_| {})
        };
        let first = state.begin_badge_request().unwrap();
        assert_eq!(state.begin_badge_request(), None);
        assert_eq!(state.begin_badge_request(), None);
        assert!(matches!(
            finish(&mut state, first),
            Some(Message::RefreshTaskBadges)
        ));
        let second = state.begin_badge_request().unwrap();
        assert!(finish(&mut state, second).is_none());
        assert!(state.begin_badge_request().is_some());
    }

    #[test]
    fn a_failed_badge_request_keeps_the_marks_and_frees_the_slot() {
        let oid = test_oid(1);
        let mut state = State {
            cache: Some(snapshot_at(Path::new("/repo"), 20)),
            task_badges: TaskBadges::from([(oid, vec![hit(1, false)])]),
            ..State::default()
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let generation = state.begin_badge_request().unwrap();
        let msg = Message::TaskBadgesLoaded(PathBuf::from("/repo"), generation, None);
        update(&mut state, msg, rt.handle(), |_| {});
        assert_eq!(state.tasks_for(oid).len(), 1);
        assert!(state.begin_badge_request().is_some());
    }

    #[test]
    fn stale_badges_are_dropped() {
        let repo = PathBuf::from("/repo");
        let oid = test_oid(1);
        let mut state = State {
            cache: Some(snapshot_at(&repo, 20)),
            ..State::default()
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let deliver = |state: &mut State, path: &Path, generation| {
            let table = TaskBadges::from([(oid, vec![hit(1, false)])]);
            let msg = Message::TaskBadgesLoaded(path.to_path_buf(), generation, Some(table));
            update(state, msg, rt.handle(), |_| {});
        };
        let new = state.begin_badge_request().unwrap();
        let old = new.wrapping_sub(1);
        deliver(&mut state, &repo, old);
        assert!(state.tasks_for(oid).is_empty());
        deliver(&mut state, Path::new("/other"), new);
        assert!(state.tasks_for(oid).is_empty());
        deliver(&mut state, &repo, new);
        assert_eq!(state.tasks_for(oid).len(), 1);
    }
}
