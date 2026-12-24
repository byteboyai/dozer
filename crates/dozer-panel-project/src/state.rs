//! Project 面板状态类型:每个 workspace 一份的 [`WorkspaceState`]、消息与焦点捕获。
//!
//! 逐字搬自 Dozer `extensions/project.rs`(只换可见性与两处归属):
//! 提示发件箱改用 `dozer-panel-host` 的中性 [`NoticeOutbox`],请求身份改用
//! [`RequestTrackers`],名字/描述编辑框的 `widget::Id` 改由 [`crate::adapter::TextInputTarget`]
//! 上报给产品。

use dozer_model::{LocalizedText, MemorySource, ReviewAction, ReviewState};
use dozer_panel_host::{Notice, NoticeOutbox, RequestTrackers};
use iced_widget::core::Rectangle;
use iced_widget::core::widget::operation::Focusable;
use iced_widget::core::widget::{Id, Operation};
use std::path::PathBuf;

use crate::adapter::TextInputTarget;
use crate::rules::{self, RuleDraft, RuleMessage};
use crate::{delete, links, scaffold};

/// 单个同步 scaffold 步骤(缓存目录/README/git 仓库/项目文档)
/// 在弹窗里的实时状态。`ScaffoldStepResult` 只有终态,这里补一层
/// pending/running。
#[derive(Debug, Clone, PartialEq)]
pub enum ScaffoldStepState {
    Pending,
    Running,
    Done(scaffold::ScaffoldStepResult),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackfillProgress {
    pub completed: u32,
    pub total: u32,
    /// 成功 / 失败 / 跳过 / 取消计数(spec 2026-09-26 第 8 节:修复项目显示
    /// "成功 X / 失败 Y / 跳过 Z")。旧 `completed/total` 仍作为"处理完
    /// N/M"的总进度保留。
    pub succeeded: u32,
    pub failed: u32,
    pub skipped: u32,
    pub cancelled: u32,
}

/// "补总结"聚合进度行的状态。`Done` 现在区分成功/失败/跳过——不再像旧版
/// 那样"每条都有降级路径、永远算处理完"(新版失败不写启发式,见 dozerd 侧
/// summary_service)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackfillStepState {
    Pending,
    Running(BackfillProgress),
    Done(BackfillProgress),
    /// 已有补总结批次在后台运行时开始修复:其他步骤照常执行,本次不再新建批次。
    Skipped,
    Failed(LocalizedText),
}

/// 打开"修复项目"弹窗时只读拉取的补总结预览状态。
#[derive(Debug, Clone, PartialEq)]
pub enum ScaffoldPreviewState {
    Loading,
    Loaded(dozer_model::SummaryBatchPreview),
    Failed(LocalizedText),
}

/// 一次"修复项目"弹窗跑的完整状态:4 个同步步骤 + 转录历史补录 + 补总结
/// 聚合进度。`steps` 里固定 5 项,顺序 = `scaffold::scaffold_steps()`
/// 的 4 项 + 追加的"agent 历史"转录补录(与既有 `spawn_scaffold_run` 的
/// 拼接顺序一致)。打开弹窗只创建状态并做只读预览;用户点"开始修复"后才
/// `started = true` 并真正执行写操作。
#[derive(Debug, Clone, PartialEq)]
pub struct ScaffoldRunState {
    pub steps: Vec<(&'static str, ScaffoldStepState)>,
    pub backfill: BackfillStepState,
    /// 用户点过"开始修复"。
    pub started: bool,
    /// 开始修复时跳过补总结(已有进行中的补总结批次)。
    pub skip_summary: bool,
    /// 提交前显示的补总结预览。
    pub preview: ScaffoldPreviewState,
    /// 当前跟踪/提交的补总结批次 id。
    pub batch_id: Option<i64>,
    /// 取消请求在途。
    pub cancel_pending: bool,
}

impl ScaffoldRunState {
    /// 初始态:全部步骤 Pending,补总结也 Pending。`transcript` 为假时不追加
    /// "agent 历史"那一步(产品没有转录能力)。
    pub fn pending(transcript: bool) -> Self {
        let mut steps: Vec<(&'static str, ScaffoldStepState)> = scaffold::scaffold_steps()
            .into_iter()
            .map(|s| (s.label_key, ScaffoldStepState::Pending))
            .collect();
        if transcript {
            steps.push(("scaffold.step.agent_history", ScaffoldStepState::Pending));
        }
        Self {
            steps,
            backfill: BackfillStepState::Pending,
            started: false,
            skip_summary: false,
            preview: ScaffoldPreviewState::Loading,
            batch_id: None,
            cancel_pending: false,
        }
    }

    pub fn all_done(&self) -> bool {
        self.steps
            .iter()
            .all(|(_, s)| matches!(s, ScaffoldStepState::Done(_)))
            && matches!(
                self.backfill,
                BackfillStepState::Done(_)
                    | BackfillStepState::Skipped
                    | BackfillStepState::Failed(_)
            )
    }

    /// 补总结批次是否仍在后台排队/运行(弹窗关着时面板上显示进度条)。
    pub fn background_running(&self) -> bool {
        self.started
            && (matches!(self.backfill, BackfillStepState::Running(_))
                || self.batch_id.is_some()
                    && !matches!(
                        self.backfill,
                        BackfillStepState::Done(_)
                            | BackfillStepState::Skipped
                            | BackfillStepState::Failed(_)
                    ))
    }
}

/// 重启后从 `dozerd` 认领的、仍在后台运行的补总结批次。独立于
/// `scaffold_run`(那次修复流程的状态早已随进程结束),只用于在面板底部
/// 显示进度与取消按钮,直到批次结束。
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundSummaryBatch {
    pub batch_id: i64,
    pub backfill: BackfillStepState,
    pub cancel_pending: bool,
}

/// 新建共享记忆的表单草稿。四个字段分别对应 `write_memory` 的入参,
/// 用具名结构体而不是四个散落的 `String` 局部变量,避免以后传参时顺序
/// 传错(`title`/`kind`/`description` 三个 `String` 相邻,属于 CLAUDE.md
/// 参数结构体裁决要规避的形状)。
#[derive(Debug, Clone, Default)]
pub struct MemoryDraft {
    pub title: String,
    pub kind: String,
    pub description: String,
    /// 正文用多行自增高编辑框(规则正文经常是多行 Markdown)。
    pub body: iced_widget::text_editor::Content,
    /// 开始编辑时屏幕上那一份的版本;`None` = 新建。
    pub expected_ms: Option<u64>,
}

impl MemoryDraft {
    pub(crate) fn into_write(self) -> dozer_model::MemoryWrite {
        dozer_model::MemoryWrite {
            title: self.title,
            kind: self.kind,
            description: self.description,
            body: self.body.text(),
            actor: "user".into(),
            expected_ms: self.expected_ms,
        }
    }
}

/// 共享记忆列表的分类筛选(按 `kind`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MemoryCategoryFilter {
    #[default]
    All,
    Project,
    Feedback,
    Reference,
}

impl MemoryCategoryFilter {
    pub(crate) fn matches(self, kind: &str) -> bool {
        match self {
            Self::All => true,
            Self::Project => kind == "project",
            Self::Feedback => kind == "feedback",
            Self::Reference => kind == "reference",
        }
    }
}

/// 记忆树的第一层:审阅状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryStateFolder {
    Pending,
    /// 含已提升为规则的条目。
    Confirmed,
    Rejected,
    Obsolete,
    /// 列的是规则文件里的规则,不是记忆条目;服务支持规则时才有。
    Rules,
}

impl MemoryStateFolder {
    /// 放记忆条目的文件夹,按显示顺序。
    pub(crate) const ENTRIES: [Self; 4] = [
        Self::Pending,
        Self::Confirmed,
        Self::Rejected,
        Self::Obsolete,
    ];

    pub(crate) fn of(state: ReviewState) -> Self {
        match state {
            ReviewState::Pending => Self::Pending,
            ReviewState::Confirmed | ReviewState::Rule => Self::Confirmed,
            ReviewState::Rejected => Self::Rejected,
            ReviewState::Obsolete => Self::Obsolete,
        }
    }
}

/// 记忆树里可展开的一个文件夹。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MemoryFolder {
    State(MemoryStateFolder),
    /// 状态下按 `kind` 分的子文件夹。
    Kind(MemoryStateFolder, String),
}

impl MemoryFolder {
    /// 默认只展开“待审”(那是需要人处理的部分);子文件夹默认展开。
    fn open_by_default(&self) -> bool {
        !matches!(self, Self::State(s) if *s != MemoryStateFolder::Pending)
    }
}

/// 子文件夹顺序:固定三类在前,其余按名称。
pub(crate) fn kind_order(kind: &str) -> (u8, &str) {
    let rank = match kind {
        "project" => 0,
        "feedback" => 1,
        "reference" => 2,
        _ => 3,
    };
    (rank, kind)
}

/// 一个打开的记忆页签(稳定 id + 当前对应的记忆 id/标题)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryTabInfo {
    pub id: u64,
    pub memory_id: i64,
    pub title: String,
    pub loading: bool,
}

/// 非当前页签缓存的详情/编辑态;切回页签时恢复,保证草稿不丢。
pub(crate) struct MemoryTabView {
    pub detail: Option<dozer_model::MemoryDetail>,
    pub markdown: MemoryMarkdown,
    pub loading: bool,
    pub edit_draft: Option<MemoryDraft>,
    pub delete_pending: Option<i64>,
    pub rule_draft: Option<RuleDraft>,
}

/// 解析好的正文;视图借用它,所以存在状态里。
#[derive(Default)]
pub(crate) struct MemoryMarkdown {
    pub body: Vec<iced_widget::markdown::Item>,
    pub revision: Vec<iced_widget::markdown::Item>,
}

impl MemoryMarkdown {
    pub(crate) fn of(detail: &dozer_model::MemoryDetail) -> Self {
        let parse = |s: &str| iced_widget::markdown::parse(s).collect();
        Self {
            body: parse(&detail.body),
            revision: detail
                .revision
                .as_ref()
                .map(|r| parse(&r.body))
                .unwrap_or_default(),
        }
    }
}

/// 处理掉 `current` 之后接着看哪一条:同一状态文件夹里按树的顺序取下一条,
/// 没有就取上一条。`revisions_only` 时只在带待审修订的条目里找。
pub(crate) fn next_memory(
    memories: &[dozer_model::MemoryInfo],
    current: i64,
    revisions_only: bool,
) -> Option<i64> {
    let state = MemoryStateFolder::of(memories.iter().find(|m| m.id == current)?.review_state);
    let mut folder: Vec<&dozer_model::MemoryInfo> = memories
        .iter()
        .filter(|m| MemoryStateFolder::of(m.review_state) == state)
        .collect();
    folder.sort_by(|a, b| kind_order(&a.kind).cmp(&kind_order(&b.kind)));
    let at = folder.iter().position(|m| m.id == current)?;
    let wanted = |m: &&&dozer_model::MemoryInfo| !revisions_only || m.has_revision;
    folder[at + 1..]
        .iter()
        .find(wanted)
        .or_else(|| folder[..at].iter().rev().find(wanted))
        .map(|m| m.id)
}

/// `toggled` 记的是与默认相反的文件夹。
pub(crate) fn folder_open(
    toggled: &std::collections::HashSet<MemoryFolder>,
    folder: &MemoryFolder,
) -> bool {
    folder.open_by_default() != toggled.contains(folder)
}

/// 这条记忆此刻在树里看得见(两层文件夹都展开着)。
pub(crate) fn memory_shown(
    toggled: &std::collections::HashSet<MemoryFolder>,
    m: &dozer_model::MemoryInfo,
) -> bool {
    let state = MemoryStateFolder::of(m.review_state);
    folder_open(toggled, &MemoryFolder::State(state))
        && folder_open(toggled, &MemoryFolder::Kind(state, m.kind.clone()))
}

/// 记忆树里的「规则」文件夹是否显示:有规则,或有需要人处理的提示
/// (引用缺失 / 规则文件读不出来)时才显示,空文件夹按记忆树约定隐藏。
pub(crate) fn rules_folder_visible(ws: &WorkspaceState) -> bool {
    ws.supports_rules
        && (!ws.rules.is_empty()
            || !ws.reference_changes.is_empty()
            || ws.rules_error.is_some()
            || ws.references_error.is_some())
}

/// 删掉后下次同步还会建出来。
pub(crate) fn comes_back_on_sync(detail: &dozer_model::MemoryDetail) -> bool {
    // 旧版 dozerd 不带 `has_source_file`,只能看来源。
    detail.has_source_file || detail.source == MemorySource::Mirror
}

/// 某状态下详情页给出的状态裁示(修订的采用/丢弃另算)。
pub(crate) fn state_actions(state: ReviewState) -> &'static [ReviewAction] {
    match state {
        ReviewState::Pending => &[
            ReviewAction::Confirm,
            ReviewAction::Reject,
            ReviewAction::MarkObsolete,
        ],
        ReviewState::Confirmed | ReviewState::Rule => &[ReviewAction::MarkObsolete],
        ReviewState::Rejected | ReviewState::Obsolete => &[ReviewAction::Confirm],
    }
}

/// 挂在每个 Workspace 上的项目信息面板状态。
#[derive(Default)]
pub struct WorkspaceState {
    pub(crate) requests: RequestTrackers,
    pub(crate) branch: Option<String>,
    pub(crate) dirty: bool,
    /// git remote 的 fetch URL 列表(`bytegit::Repo::remotes`,去重后)。空 = 无 remote/
    /// 非 git(面板据此显示"未设置")。
    pub remote_url: Vec<String>,
    /// 磁盘占用字节数(排除构建产物)。None=尚未算出来。
    pub disk_usage_bytes: Option<u64>,
    /// "文件存储"标题行刷新按钮在途:刷新期间禁用避免重复触发。
    pub refresh_pending: bool,
    /// 项目描述(`.dozer/description.md` 内容)。None=尚未写入。
    pub description: Option<String>,
    /// 项目名称行内编辑态(None=未在编辑)。
    pub name_editing: Option<String>,
    /// 名称编辑框是否持有 iced 内部真实焦点,每帧由 `CaptureNameEditFocus`
    /// 写入。
    name_edit_focused: bool,
    /// 一次性标记:点项目名(`NameEditStart`)刚触发编辑时置真。
    pub(crate) name_edit_focus_pending: bool,
    /// 项目描述编辑态(None=未在编辑)。采用 iced 原生 `text_editor::Content`。
    pub description_editing: Option<iced_widget::text_editor::Content>,
    /// 描述编辑框是否持有 iced 内部真实焦点,每帧由 `CaptureDescriptionEditFocus`
    /// 写入(同 `name_edit_focused`,供产品原生输入路由闸门放行)。
    description_edit_focused: bool,
    /// 项目文档虚拟链接。
    pub links: links::LinksState,
    /// 已展开状态目录 → 其子项列表(就地展开/收起)。
    pub expanded_link_dirs: std::collections::HashMap<PathBuf, Vec<links::DirRow>>,
    /// 链接区(项目文档)当前选中项路径。单击文件(`OpenLink`)/
    /// 目录(`LinkDirToggle`)/展开子项、右击行(`LinkContextMenu`)都会选中,
    /// 用来整行高亮——参考文件树 `files::WorkspaceState::tree_selected`。
    /// `None`=无选中(新开项目默认)。
    pub selected_link: Option<PathBuf>,
    /// 共享记忆列表(不含正文),`RequestMemoriesRefresh` 拉取后写入。
    pub memories: Vec<dozer_model::MemoryInfo>,
    /// 当前服务能否导入 agent 记忆文件;收到消息时从服务束取。
    pub(crate) supports_import: bool,
    /// 记忆树里展开状态与默认相反的文件夹(只在本次运行内保留)。
    pub memory_toggled: std::collections::HashSet<MemoryFolder>,
    /// 共享记忆树当前分类筛选。
    pub memory_category: MemoryCategoryFilter,
    /// 右侧“记忆”页签是否在前台(只在打开了记忆时有意义)。
    pub memory_tab_active: bool,
    /// 右侧打开的记忆页签(与文件预览各自独立)。
    pub memory_tabs: Vec<MemoryTabInfo>,
    /// 当前激活记忆页签的稳定 id。
    pub(crate) active_memory_tab: Option<u64>,
    /// 下一个记忆页签 id。
    pub(crate) next_memory_tab_id: u64,
    /// 非当前页签缓存的详情/编辑态。
    pub(crate) memory_tab_views: std::collections::HashMap<u64, MemoryTabView>,
    /// 关闭有未保存编辑的记忆页签前的确认目标。
    pub memory_close_confirm: Option<u64>,
    /// 详情正在读取:记忆页签保持打开,免得切条目时闪回文件预览。
    pub(crate) memory_loading: bool,
    /// 当前记忆正文与待审修订解析后的 Markdown。
    pub(crate) memory_markdown: MemoryMarkdown,
    /// 处理完当前这条后要接着打开的记忆。
    pub(crate) memory_advance: Option<i64>,
    /// 批量裁示勾选的记忆 id。
    /// 值是勾选时列表里那一版的 `updated_ms`:批量裁示只认人看过的版本。
    pub memory_checked: std::collections::HashMap<i64, u64>,
    /// 待发提示;产品每条消息后统一排空成自己的 Toast。
    pub outbox: NoticeOutbox,
    /// 新建记忆的表单草稿(`None` = 表单未打开)。
    pub memory_create_draft: Option<MemoryDraft>,
    /// 当前打开的记忆详情(`None` = 未打开详情面板)。
    pub memory_detail: Option<dozer_model::MemoryDetail>,
    /// 详情页的编辑草稿(`None` = 只读展示态,未进入编辑)。
    pub memory_edit_draft: Option<MemoryDraft>,
    /// 待删除确认的记忆 id(`None` = 未在确认删除)。同 `delete_pending`
    /// 的既有先例(项目删除的二次确认),不用弹独立模态框。
    pub memory_delete_pending: Option<i64>,
    /// 当前服务能否维护项目规则;取法同 `supports_import`。
    pub(crate) supports_rules: bool,
    /// 规则文件里的规则,含与本机条目不一致的情况。
    pub(crate) rules: Vec<dozer_model::ProjectRule>,
    /// 规则文件读不出来的原因;读成功即清除。
    pub(crate) rules_error: Option<String>,
    /// 补回丢失的规则引用要做的改动;空 = 不缺(或查不出来)。
    pub(crate) reference_changes: Vec<dozer_model::RuleFileChange>,
    /// 引用检查本身失败的原因(如引用文件里标记只剩一半)。
    pub(crate) references_error: Option<String>,
    /// 正在展示上面那份预览。
    pub(crate) references_open: bool,
    pub(crate) references_pending: bool,
    /// 详情页的"提升为规则"表单(`None` = 未打开)。
    pub(crate) rule_draft: Option<RuleDraft>,
    /// 规则写入还没回包的条目。
    pub(crate) rule_pending: Option<i64>,
    pub error: Option<LocalizedText>,
    pub scaffold_run: Option<ScaffoldRunState>,
    /// 重启后仍在本项目后台运行的补总结批次(打开面板时探测到)。
    pub background_batch: Option<BackgroundSummaryBatch>,
    /// "修复项目"弹窗是否打开(后台运行时可为 false,运行状态保留在
    /// `scaffold_run` 里供面板进度条显示)。
    pub scaffold_popup_open: bool,
    pub delete_pending: Option<delete::DeleteScope>,
}

impl WorkspaceState {
    pub fn memories(&self) -> &[dozer_model::MemoryInfo] {
        &self.memories
    }

    /// 正在编辑的条目在开始编辑之后变过。
    pub(crate) fn edit_conflicts(&self) -> bool {
        match (&self.memory_edit_draft, &self.memory_detail) {
            (Some(draft), Some(detail)) => draft.expected_ms != Some(detail.version_ms()),
            _ => false,
        }
    }

    /// 清掉当前页签的实时详情/编辑态(不动页签列表)。
    pub(crate) fn clear_active_memory_fields(&mut self) {
        self.requests.invalidate("detail");
        self.requests.invalidate(rules::PREVIEW_LANE);
        self.memory_detail = None;
        self.memory_loading = false;
        self.memory_markdown = Default::default();
        self.memory_edit_draft = None;
        self.memory_delete_pending = None;
        self.rule_draft = None;
    }

    /// 离开当前详情(关闭、换一条、删除):连同没提交的表单一起丢掉。
    pub(crate) fn leave_detail(&mut self) {
        self.clear_active_memory_fields();
    }

    /// 把当前激活页签的详情/编辑态存进缓存。切页签前调用。
    pub(crate) fn stash_active_memory_tab(&mut self) {
        let Some(id) = self.active_memory_tab else {
            return;
        };
        let view = MemoryTabView {
            detail: self.memory_detail.take(),
            markdown: std::mem::take(&mut self.memory_markdown),
            loading: false,
            edit_draft: self.memory_edit_draft.take(),
            delete_pending: self.memory_delete_pending.take(),
            rule_draft: self.rule_draft.take(),
        };
        self.memory_loading = false;
        if let Some(tab) = self.memory_tabs.iter_mut().find(|t| t.id == id) {
            tab.loading = false;
        }
        self.memory_tab_views.insert(id, view);
    }

    /// 把指定页签缓存恢复为当前激活页签。
    pub(crate) fn load_memory_tab(&mut self, id: u64) {
        if let Some(view) = self.memory_tab_views.remove(&id) {
            self.memory_detail = view.detail;
            self.memory_markdown = view.markdown;
            self.memory_loading = view.loading;
            self.memory_edit_draft = view.edit_draft;
            self.memory_delete_pending = view.delete_pending;
            self.rule_draft = view.rule_draft;
        } else {
            self.clear_active_memory_fields();
        }
        self.active_memory_tab = Some(id);
        self.memory_tab_active = true;
    }

    /// 当前激活页签对应的记忆 id。
    pub(crate) fn active_memory_id(&self) -> Option<i64> {
        let id = self.active_memory_tab?;
        self.memory_tabs
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.memory_id)
    }

    /// 当前激活页签的元信息随详情同步(标题/记忆 id/loading)。
    pub(crate) fn sync_active_memory_tab_meta(&mut self) {
        let Some(tab_id) = self.active_memory_tab else {
            return;
        };
        let Some(tab) = self.memory_tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        tab.loading = self.memory_loading;
        if let Some(detail) = &self.memory_detail {
            tab.memory_id = detail.id;
            tab.title = detail.title.clone();
        }
    }

    /// 当前激活记忆页签的稳定 id。
    pub fn active_memory_tab_id(&self) -> Option<u64> {
        self.active_memory_tab
    }

    /// 某记忆页签是否有未保存编辑(内存编辑或提升规则草稿)。
    pub fn memory_tab_has_unsaved_edit(&self, tab_id: u64) -> bool {
        let differs = |draft: &MemoryDraft, detail: &dozer_model::MemoryDetail| {
            draft.title != detail.title
                || draft.kind != detail.kind
                || draft.description != detail.description
                || draft.body.text() != detail.body
        };
        let rule_differs = |draft: &RuleDraft, detail: &dozer_model::MemoryDetail| {
            draft.title != detail.title || draft.body.text() != detail.body
        };
        if self.active_memory_tab == Some(tab_id) {
            if let (Some(draft), Some(detail)) = (&self.memory_edit_draft, &self.memory_detail) {
                return differs(draft, detail);
            }
            if let (Some(draft), Some(detail)) = (&self.rule_draft, &self.memory_detail) {
                return rule_differs(draft, detail);
            }
            return false;
        }
        let Some(view) = self.memory_tab_views.get(&tab_id) else {
            return false;
        };
        let Some(detail) = &view.detail else {
            return false;
        };
        if let Some(draft) = &view.edit_draft {
            return differs(draft, detail);
        }
        if let Some(draft) = &view.rule_draft {
            return rule_differs(draft, detail);
        }
        false
    }

    /// 记忆页签是否打开(含正在读取)。
    pub fn memory_open(&self) -> bool {
        !self.memory_tabs.is_empty() || self.memory_detail.is_some() || self.memory_loading
    }

    /// 记忆预览此刻是否在前台(点左侧记忆之后;点文件后为 false)。
    pub fn memory_front(&self) -> bool {
        self.memory_tab_active && self.memory_open()
    }

    pub fn take_outbox(&mut self) -> Vec<Notice> {
        self.outbox.take()
    }

    /// 打开一个新项目时构造。`description`/`links` 由调用方在构造之前分别
    /// 调 `meta::load_description`/`links::load_or_discover` 拿到
    /// (同现有 `files::WorkspaceState::new(FileTree::new(..))` 那种"调用方
    /// 先算好再传入"的既有模式)。
    pub fn new(description: Option<String>, links: links::LinksState) -> Self {
        Self {
            description,
            links,
            ..Self::default()
        }
    }

    /// 项目级分支名(Project 面板/Agent 卡片工作区行共用读口)。
    /// 宿主已验证 token 的组合快照:纯写入,不查询、不等待。
    pub fn apply_git_snapshot(&mut self, snapshot: GitSnapshot) {
        self.branch = snapshot.branch;
        self.dirty = snapshot.dirty;
        self.remote_url = snapshot.remote_urls;
    }

    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    /// 项目级脏标(同上)。
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// 名称编辑框是否持有 iced 真实焦点(产品键盘路由用)。
    pub fn name_edit_focused(&self) -> bool {
        self.name_edit_focused
    }

    /// 每帧渲染循环读走 `CaptureNameEditFocus` 查到的真实焦点态后写进来。
    /// **只更新焦点镜像标记,不做提交判断**——落盘需要 `project_id`/服务束,
    /// 这个判断在产品侧做。
    pub fn set_name_edit_focused_flag(&mut self, focused: bool) {
        self.name_edit_focused = focused;
    }

    /// 读走(消费式)一次性聚焦标记。
    pub fn take_name_edit_focus_pending(&mut self) -> bool {
        std::mem::take(&mut self.name_edit_focus_pending)
    }

    /// 描述编辑框是否持有 iced 真实焦点(产品键盘路由用)。
    pub fn description_edit_focused(&self) -> bool {
        self.description_edit_focused
    }

    /// 每帧渲染循环读走 `CaptureDescriptionEditFocus` 查到的真实焦点态后写
    /// 进来(同 `set_name_edit_focused_flag`)。
    pub fn set_description_edit_focused_flag(&mut self, focused: bool) {
        self.description_edit_focused = focused;
    }

    /// 供产品内核 `project_preview_open_path`/`project_link_context_menu` 调用——
    /// 打开链接预览 / 打开删除右键菜单的同时把该路径标记为「选中」行(参考
    /// 文件树 `files::WorkspaceState::set_tree_selected`)。
    pub fn set_selected_link(&mut self, path: PathBuf) {
        self.selected_link = Some(path);
    }

    /// 供产品内核解析右击行的路径(按区 + 下标),
    /// 用于把该行标记为「选中」。返回 `None` 表示下标越界(菜单本就不该弹)。
    pub fn link_path_at(&self, target: links::LinkTarget, index: usize) -> Option<PathBuf> {
        self.links.list(target).get(index).map(|e| e.path.clone())
    }

    /// 供产品内核 `Workspace::blur_inputs` 调用——失焦时把当前编辑态直接写盘
    /// (描述保存不需要网络往返,不用等 `Message` 走一圈)。
    pub fn submit_description_edit_on_blur(&mut self, repo_path: &std::path::Path) {
        let Some(content) = self.description_editing.take() else {
            return;
        };
        let text = content.text().trim().to_string();
        if crate::meta::write_description(repo_path, &text).is_ok() {
            self.description = if text.is_empty() { None } else { Some(text) };
        }
        // 写失败这里不重试(失焦场景不适合弹错误态阻塞用户),下次进入面板
        // 仍能看到 `description` 字段的旧值,不会丢用户输入太久——这是已知
        // 的简化,写盘失败几率很低(权限问题会在其它写操作里更早暴露)。
    }
}

/// 名称编辑框真 `text_input` 的 `widget::Id`,供 `CaptureNameEditFocus` 匹配
/// 真实焦点态、产品程序化聚焦与键盘路由查询。
pub fn name_field_id() -> Id {
    Id::new("project-name-edit-box")
}

/// 共享记忆新建 / 编辑表单各输入框的 `widget::Id` 名。
pub(crate) mod memory_field {
    pub const CREATE_TITLE: &str = "project-memory-create-title";
    pub const CREATE_KIND: &str = "project-memory-create-kind";
    pub const CREATE_DESCRIPTION: &str = "project-memory-create-description";
    pub const CREATE_BODY: &str = "project-memory-create-body";
    pub const EDIT_KIND: &str = "project-memory-edit-kind";
    pub const EDIT_DESCRIPTION: &str = "project-memory-edit-description";
    pub const EDIT_BODY: &str = "project-memory-edit-body";
    pub const ALL: [&str; 7] = [
        CREATE_TITLE,
        CREATE_KIND,
        CREATE_DESCRIPTION,
        CREATE_BODY,
        EDIT_KIND,
        EDIT_DESCRIPTION,
        EDIT_BODY,
    ];
}

/// 描述编辑框真 `text_editor` 的 `widget::Id`。菜单复制/粘贴靠
/// `interface.operate(focus)` 聚焦到它,故描述框也挂稳定 id。
pub fn description_field_id() -> Id {
    Id::new("project-description-edit-box")
}

/// 名字 / 描述编辑框的右键菜单目标(产品把它转成自己的 `TextInputTarget`)。
pub fn name_edit_target() -> TextInputTarget {
    TextInputTarget {
        id: name_field_id(),
        secure: false,
    }
}

/// 描述编辑框的右键菜单目标。
pub fn description_edit_target() -> TextInputTarget {
    TextInputTarget {
        id: description_field_id(),
        secure: false,
    }
}

static NAME_EDIT_FOCUSED: std::sync::LazyLock<std::sync::Mutex<bool>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(false));

/// 读走并复位(消费式)上一帧捕获到的名称编辑框真 `text_input` 焦点态
/// (同 `extensions::files::take_search_focused` 的消费式复位手法,避免
/// 编辑框不可见的帧卡死上一次 `true` 永久堵死终端键盘转发)。
pub fn take_name_edit_focused() -> bool {
    std::mem::replace(&mut *NAME_EDIT_FOCUSED.lock().unwrap(), false)
}

/// 每帧 `interface.operate()` 跑一遍,把命中 `name_field_id` 的真
/// `text_input` 是否持有 iced 焦点写进 `NAME_EDIT_FOCUSED`。`traverse`
/// 必须调用传入闭包(见 [[dozer-operation-traverse-noop-bug]])。
pub struct CaptureNameEditFocus;
impl Operation<()> for CaptureNameEditFocus {
    fn focusable(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
        if id == Some(&name_field_id()) {
            *NAME_EDIT_FOCUSED.lock().unwrap() = state.is_focused();
        }
    }

    fn traverse(&mut self, operate: &mut dyn for<'a> FnMut(&'a mut (dyn Operation<()> + 'a))) {
        operate(self);
    }
}

static DESCRIPTION_EDIT_FOCUSED: std::sync::LazyLock<std::sync::Mutex<bool>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(false));

/// 读走并复位(消费式)上一帧捕获到的描述编辑框真 `text_editor` 焦点态
/// (同 `take_name_edit_focused`)。
pub fn take_description_edit_focused() -> bool {
    std::mem::replace(&mut *DESCRIPTION_EDIT_FOCUSED.lock().unwrap(), false)
}

/// 每帧 `interface.operate()` 跑一遍,把命中 `description_field_id` 的真
/// `text_editor`(以及共享记忆与规则表单的输入框,同样只需要"键盘别进终端"这一个信号)
/// 是否持有 iced 焦点写进 `DESCRIPTION_EDIT_FOCUSED`(同
/// `CaptureNameEditFocus`)。此前描述编辑框缺这道每帧查焦点的机制,产品键盘
/// 路由闸门里查不到它的真实焦点态,导致键入被当作"未聚焦任何原生输入"
/// 转发进了 PTY 终端而不是交给 `text_editor` 自己——这个 Operation 补上
/// 这道缺失的信号源。
pub struct CaptureDescriptionEditFocus;
impl Operation<()> for CaptureDescriptionEditFocus {
    fn focusable(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
        let fields = [
            description_field_id(),
            rules::title_field_id(),
            rules::body_field_id(),
        ];
        let known = |id: &Id| {
            fields.contains(id) || memory_field::ALL.iter().any(|name| *id == Id::new(name))
        };
        if state.is_focused() && id.is_some_and(known) {
            *DESCRIPTION_EDIT_FOCUSED.lock().unwrap() = true;
        }
    }

    fn traverse(&mut self, operate: &mut dyn for<'a> FnMut(&'a mut (dyn Operation<()> + 'a))) {
        operate(self);
    }
}

/// 面板头部带 hover 动画的"＋"图标按钮标识。本面板只有 `WorkspaceState`,
/// 不挂产品内核的 hover 动画表;`view` 的 hover 进度由调用方传入,进入/离开则
/// 以 `Message::ToolbarHover` 上报给产品(转发到它自己的 `HoverId`,同
/// `files::FilesToolbarTarget` 的既有先例)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectToolbarTarget {
    Docs,
    Remote,
    /// 「共享记忆」标题行的导入按钮。
    MemoryImport,
    /// 「文件存储」标题行的刷新按钮。
    Refresh,
}

/// 组合快照里与 Project 面板有关的部分。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitSnapshot {
    pub branch: Option<String>,
    pub dirty: bool,
    pub remote_urls: Vec<String>,
}

/// 组合 git 刷新结果里跟 Project 有关的部分(`branch`/`dirty`/`remote_url`)、
/// daemon 改名结果。`GitRefreshed`/`NameRenamed` 由产品内核分发,带 `project_id`,
/// 走"按项目路由";其余是用户交互消息。
#[derive(Debug, Clone)]
pub enum Message {
    AsyncResult(bytehost_core::request::RequestToken, Box<Message>),
    /// 占位:非交互态图标按钮(如 Git 远程仓库"＋",功能未接入前)的
    /// `icon_button_entry` 仍需要一个具体的 `on_select` 值,但 `interactive`
    /// 为假时该值不会真的被 `on_press` 调用——这个变体只为满足类型签名。
    Noop,
    /// 面板头部"＋"按钮 hover 动画上报,见 [`ProjectToolbarTarget`] 文档。
    ToolbarHover(ProjectToolbarTarget, bool),
    GitRefreshed(i64, Option<String>, bool, Vec<String>),
    /// 宿主已验证 token 的纯数据入口:不查询、不等待,只应用同一份工作区快照。
    SnapshotApplied(i64, GitSnapshot),
    /// 磁盘占用统计结果(排除构建产物后的字节数)。
    DiskUsageLoaded(i64, u64),
    /// 「文件存储」刷新按钮:重读占用空间、项目根与 Git 信息。
    RefreshProjectInfo,
    /// 刷新失败(带项目 id 与原因)。
    RefreshFailed(i64, String),
    /// daemon 改名结果。带 `project_id`,走"按项目路由"。
    NameRenamed(i64, Result<dozer_model::ProjectInfo, Option<String>>),
    /// 点项目名进入编辑态(`name_edit_focus_pending` 置位)。
    NameEditStart,
    /// 名称编辑框草稿变化(iced `text_input::on_input`)。
    NameEditInput(String),
    /// 回车提交(与失焦提交共用 `submit_name_edit`)。
    NameEditSubmit,
    /// 名称 / 描述编辑框被右键:产品内核拦截,不进 `update`——转发成产品自己的
    /// 顶层"通用输入框右键菜单"消息(见产品侧文档)。
    TextInputMenuOpen(TextInputTarget),
    DescriptionEditStart,
    DescriptionEditAction(iced_widget::text_editor::Action),
    /// 预留:当前描述靠 `submit_description_edit_on_blur` 直接写盘(见该文档
    /// 注释),这个变体/`update` 分支留给以后可能加的显式"保存"按钮。
    DescriptionEditSubmit,
    LinkAdd {
        target: links::LinkTarget,
        path: PathBuf,
        kind: links::LinkKind,
    },
    LinkRemove {
        target: links::LinkTarget,
        index: usize,
    },
    LinkDirToggle {
        /// 保留在消息签名里(与 `LinkAdd`/`LinkRemove` 对齐);本期展开/收起
        /// 只按 `path` 操作,还没按 `target` 分流。
        target: links::LinkTarget,
        path: PathBuf,
    },
    /// 行内右键:由产品内核拦截,把目标项(区 + 下标)记进产品级右键菜单浮层态,
    /// 渲染删除菜单,见 `files::Message::ContextMenuOpen` 文档同款写法。
    LinkContextMenu {
        target: links::LinkTarget,
        index: usize,
    },
    /// 产品内核拦截处理,见 `files::Message::OpenFile` 文档同款写法。
    OpenLink(PathBuf),
    /// 仅选中(不展开、不打开):用于「项目文档」里已展开目录的
    /// 子目录项——它们是只读单层展示,单击只高亮、不触发二次展开(展开已在
    /// 父级目录 `LinkDirToggle` 完成)。进 `update` 直接写 `selected_link`。
    LinkSelect {
        /// 保留在签名里与 `LinkDirToggle` 对齐;本期选中只按 `path`,未分流。
        target: links::LinkTarget,
        path: PathBuf,
    },
    /// 单颗"＋"按钮:由产品内核 rfd 弹 OS 文件浏览器(根目录在项目根),选中的
    /// 文件/目录由内核判 `is_dir()` 定 `LinkKind`,再回送 `LinkAdd`。
    Pick(links::LinkTarget),
    /// footer-bar「修复项目」按钮:弹出逐步骤实时反馈弹窗,见
    /// [`crate::spawn_repair_run`]。
    RepairProject,
    /// footer-bar「删除项目」按钮:打开三选一确认弹窗,默认选中最轻层级。
    DeleteProjectRequest,
    /// 弹窗内切换单选层级。
    DeleteProjectScopeSelect(delete::DeleteScope),
    /// 弹窗"取消"。
    DeleteProjectCancel,
    /// 弹窗"确认删除"。**由产品内核拦截处理**(需要关掉当前项目 tab,
    /// 单个面板的 `update` 够不到跨 workspace 的操作,同 `LinkContextMenu`
    /// 的既有先例)——`update()` 里这个分支是 `unreachable!()`。
    DeleteProjectConfirm,
    /// 静默 scaffold 跑(打开项目 tab 时触发,不弹窗)完成。目前没有任何
    /// UI 需要消费这个结果——四个同步步骤 + 转录补录的副作用已经落地,这
    /// 条消息只是给 `update()` 一个"忽略"分支占位,不驱动任何状态。
    ScaffoldDone,
    /// "修复项目"弹窗:第 `idx` 个同步步骤(下标对应
    /// `ScaffoldRunState.steps`)进入 Running。
    ScaffoldStepStarted(i64, usize),
    /// 同上,携带该步骤终态。
    ScaffoldStepFinished(i64, usize, scaffold::ScaffoldStepResult),
    /// "agent 历史"转录补录步骤(固定是 `steps` 的最后一项)开始。
    TranscriptBackfillStarted(i64),
    /// 同上,携带终态。
    TranscriptBackfillFinished(i64, scaffold::ScaffoldStepResult),
    /// 打开弹窗时只读预览补总结批次的异步结果。
    ScaffoldPreviewed(i64, Result<dozer_model::SummaryBatchPreview, String>),
    /// 预览失败后的重试。
    ScaffoldPreviewRetry,
    /// 用户点"开始修复"(弹窗已展示步骤与将生成条数)。
    ScaffoldStart,
    /// 补总结批次已提交/已认领。
    SummaryBatchStarted(i64, i64, u32),
    /// 补总结轮询到新的进度:携带 completed/total/succeeded/failed/skipped/
    /// cancelled(新版 V2 批次计数;completed 是终态数)。completed 追平
    /// total 时 update() 把 backfill 置为 Done。
    #[allow(clippy::type_complexity)]
    SummaryBackfillProgress(i64, u32, u32, u32, u32, u32, u32),
    SummaryBackfillFailed(i64, LocalizedText),
    /// 已有进行中的补总结批次:本次修复跳过补总结。
    SummaryBackfillSkipped(i64),
    /// 取消批次里未完成的任务。
    SummaryBackfillCancel,
    SummaryBackfillCancelDone(i64, Result<(), String>),
    /// 打开项目面板时探测到 dozerd 里仍有进行中的补总结批次(重启后认领)。
    BackgroundBatchFound(i64, dozer_model::SummaryBatchInfo),
    /// 认领的后台批次轮询到最新状态。
    BackgroundBatchProgress(i64, dozer_model::SummaryBatchInfo),
    /// 认领的后台批次轮询失败/批次消失。
    BackgroundBatchFailed(i64, LocalizedText),
    /// 关闭"修复项目"弹窗:未开始则丢弃状态;已开始则弹窗关闭但后台继续。
    ScaffoldPopupClose,
    /// 共享记忆列表拉取结果。
    MemoriesLoaded(Vec<dozer_model::MemoryInfo>),
    /// 记忆列表读取失败:**不改任何列表**。`Unavailable` 静默(产品顶栏徽标已表达"dozerd 不可用");
    /// 其余弹带 key 的 Error 提示,相同文本 60 秒内只提示一次(见 `NoticeOutbox::push_keyed_cooldown`)。
    MemoriesLoadFailed(dozer_services::ServiceErrorKind, String),
    /// 打开"新建记忆"表单。
    MemoryCreateStart,
    /// 打开"新建记忆"表单并预填分类(记忆树右键新建时用)。
    MemoryCreateStartWithKind(String),
    /// 记忆树区域的右键菜单(由产品内核拦截处理,不进 `update`)。
    MemoryContextMenu {
        kind: Option<String>,
    },
    /// 新建表单四个字段的输入变化。
    MemoryCreateTitleInput(String),
    MemoryCreateKindInput(String),
    MemoryCreateDescriptionInput(String),
    MemoryCreateBodyInput(String),
    /// 新建表单正文多行编辑框的编辑动作。
    MemoryCreateBodyAction(iced_widget::text_editor::Action),
    /// 提交新建表单。
    MemoryCreateSubmit,
    /// 取消新建。
    MemoryCreateCancel,
    /// 新建成功,带写完的条目。
    MemoryCreated(dozer_model::MemoryDetail),
    /// 新建没保存成:带回草稿与错误文本。
    MemoryCreateFailed(MemoryDraft, String),
    /// 编辑没保存成:带回草稿与错误文本。
    MemoryEditFailed(MemoryDraft, String),
    /// 一次写操作(新建/编辑/删除)完成后的结果——成功与否都触发一次列表刷新,
    /// 同 Todo 面板 `Message::Mutated` 的既有先例。
    MemoryMutated(Result<(), String>),
    /// 点列表行,打开详情(先设 loading 态,再异步拉正文)。
    MemoryDetailOpen(i64),
    /// 详情拉取完成。
    MemoryDetailLoaded(dozer_model::MemoryDetail),
    /// 读取记忆详情失败(打开一条记忆,或编辑成功后刷新详情)。沿用该面板
    /// 既有的内联 `error` 展示("保存记忆失败"同款)。
    MemoryDetailLoadFailed(String),
    /// 关闭详情面板。
    MemoryDetailClose,
    /// 进入编辑态(用当前详情内容预填草稿)。
    MemoryEditStart,
    MemoryEditKindInput(String),
    MemoryEditDescriptionInput(String),
    MemoryEditBodyInput(String),
    /// 编辑表单正文多行编辑框的编辑动作。
    MemoryEditBodyAction(iced_widget::text_editor::Action),
    MemoryEditSubmit,
    /// 看过变化后的内容,仍用草稿覆盖它。
    MemoryEditOverwrite,
    MemoryEditCancel,
    /// 点删除按钮,进入二次确认态。
    MemoryDeleteRequest(i64),
    MemoryDeleteCancel,
    MemoryDeleteConfirm,
    /// 删除结果(带记忆 id):只有它能关掉该条的页签或跳到下一条。
    MemoryDeleted(i64, Result<(), String>),
    /// 切换记忆列表页签。
    MemoryFolderToggle(MemoryFolder),
    /// 切换记忆列表分类筛选。
    MemoryCategoryFilterSelect(MemoryCategoryFilter),
    /// 右侧切换条:`true` 看记忆,`false` 看文件(保留兼容,现由页签交互驱动)。
    MemoryTabSelect(bool),
    /// 记忆页签栏(byteui TabBar)事件。
    MemoryTabBar(byteui::interaction::tab_bar::TabBarEvent<u64>),
    /// 请求关闭某个记忆页签(有未保存编辑时先询问)。
    MemoryTabClose(u64),
    /// 确认丢弃未保存编辑并关闭记忆页签。
    MemoryTabCloseConfirm,
    /// 取消关闭记忆页签。
    MemoryTabCloseCancel,
    /// 正文里的链接:记忆是 agent 写的,一律不打开。
    MemoryLinkIgnored,
    /// 勾选/取消勾选列表里的一条记忆(批量裁示)。
    MemoryToggleChecked(i64),
    /// 对勾选的多条记忆批量执行同一种裁示(确认/驳回/标为过时)。
    MemoryBatch(ReviewAction),
    MemoryBatchDone(usize, Option<String>),
    /// 对详情页正在展示的记忆做裁示。
    MemoryReview(i64, ReviewAction),
    MemoryReviewed(Result<dozer_model::MemoryDetail, String>),
    /// 把 agent 已有的记忆文件导入共享记忆。
    MemoryImport,
    MemoryImported(Result<dozer_model::MemoryImportSummary, String>),
    /// 项目规则:列表、提升、降级、处理不一致。
    Rule(RuleMessage),
}

/// 把一次 `get_memory` 的结果变成要回给 `update` 的消息:成功 → `MemoryDetailLoaded`,
/// 失败 → `MemoryDetailLoadFailed`(而不是像过去那样在 `if let Ok(..)` 里静默丢掉)。
pub(crate) fn memory_detail_message<E: std::fmt::Display>(
    res: Result<dozer_model::MemoryDetail, E>,
) -> Message {
    match res {
        Ok(detail) => Message::MemoryDetailLoaded(detail),
        Err(e) => Message::MemoryDetailLoadFailed(e.to_string()),
    }
}

impl Message {
    /// 内层消息(剥掉任意层 `AsyncResult`)的载荷,测试用。
    #[cfg(test)]
    pub(crate) fn result_payload(self) -> Self {
        match self {
            Self::AsyncResult(_, inner) => inner.result_payload(),
            other => other,
        }
    }

    /// 这条消息携带的 `project_id`(只有装进 `AsyncResult` 的回包会带)。
    pub fn result_project(&self) -> Option<i64> {
        match self {
            Self::AsyncResult(token, _) => dozer_panel_host::project_of(token.scope()),
            Self::SnapshotApplied(id, _) => Some(*id),
            _ => None,
        }
    }
}
