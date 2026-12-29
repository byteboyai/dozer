//! Todo 面板状态类型与状态机:TodoState/TodoView/分类/状态过滤/拖拽/
//! WorkspaceState/Message/焦点捕获/刷新请求。

use bytehost_desktop::HoverSlot;
use dozer_panel_host::RequestTokenWrapExt;

use dozer_model::{CategoryInfo, TodoInfo};
use dozer_services::{ServiceErrorKind, TodoService};
use iced_widget::core::Rectangle;
use iced_widget::core::widget::operation::Focusable;
use iced_widget::core::widget::{Id, Operation};
use std::sync::Arc;

use super::*;

/// 新增任务框(与群聊输入框)的默认高度(逻辑像素,约 3 行正文);内容超出后由网页自动长高。
pub const ADD_INPUT_MIN_HEIGHT: f32 = 72.0;

/// 详情弹窗里点击的菜单入口:状态/分类由宿主弹 macOS 原生菜单,日历由宿主
/// 弹原生日期选择器(不再在弹窗里自绘浮层,网页正文也就无需让位)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailMenu {
    Category,
    Status,
    Calendar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TodoState {
    Pending,
    InProgress,
    /// 待验收:agent 做完了,等用户看过后勾选完成。
    Review,
    /// 受阻:做不下去,原因写在正文末尾。
    Blocked,
    Done,
    /// 搁置(用户主动"拿回/暂停",服务端存储位 `paused`)。优先级在
    /// `Done` 之下、`InProgress` 之上:一个既完成又(残留)搁置的按完成算;
    /// 派发但被用户搁置的按搁置算——搁置即"停手追那家伙",不残留进行中。
    Suspended,
}

/// 添加框提交的一条新任务。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewTask {
    pub text: String,
    pub category_id: Option<i64>,
    /// `YYYY-MM-DD`
    pub plan_date: Option<String>,
}

/// 右区当前展示的视图模式。`List` 是现有的一列一列的任务列表(卡片逐行
/// 堆叠/可拖拽排序);`Kanban` 是看板视图,按状态分列展示同批任务——**一期
/// 只占位,暂无渲染实现**(见下方 `kanban_placeholder`),先让用户在两种视图
/// 间切换的入口可用而不报错。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TodoView {
    #[default]
    List,
    Kanban,
}

/// `done` 为真直接 `Done`（已完成优先，不管有没有派发/搁置记录）；
/// 否则若 `paused` 为真 → `Suspended`（搁置即停手，覆盖派发/进行中）；
/// 否则看派发记录：存在且 session 存活 → `InProgress`；否则 → `Pending`。
/// 四种派生状态:Pending / InProgress / Suspended / Done。
/// `plan_date`/`completed_at`/`paused` 的权威值现在都在 `TodoInfo` 自身上
/// （不再走 sidecar）。
pub fn todo_display_state(item: &TodoInfo, target_alive: bool) -> TodoState {
    if item.done {
        return TodoState::Done;
    }
    if item.paused {
        return TodoState::Suspended;
    }
    match item.work_state {
        // 保存下来的状态不看会话死活。
        Some(dozer_model::TodoWorkState::Review) => TodoState::Review,
        Some(dozer_model::TodoWorkState::Blocked) => TodoState::Blocked,
        Some(dozer_model::TodoWorkState::InProgress) => TodoState::InProgress,
        None if item.dispatch_session_id.is_some() && target_alive => TodoState::InProgress,
        None => TodoState::Pending,
    }
}

/// 状态选择（任务详情下拉、左栏状态筛选、卡片状态菜单）里「受阻」按
/// 「进行中」归并：这些入口不再单独提供「受阻」选项，但受阻任务仍能被
/// 「进行中」筛出来/选中。任务的真实 `TodoState` 不变（看板仍靠它画红标）。
pub fn status_choice_state(state: TodoState) -> TodoState {
    match state {
        TodoState::Blocked => TodoState::InProgress,
        other => other,
    }
}

/// 正在"谈/进行"（等于总能在"活动段"里被拖拽重排的子集）：`!done && !paused`。
/// 搁置（`paused`）是中间第三个不可拖放的段，完成是沉底段——都不可拖。
pub fn is_active_todo(item: &TodoInfo) -> bool {
    !item.done && !item.paused
}

/// 左侧分类筛选的一个可选项。`Uncategorized` 是钉在树顶的「未分类」伪节点,
/// `Node(id)` 是用户自建的真实分类节点。多选集合为空表示不过滤(全部)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CategoryFilter {
    Uncategorized,
    Node(i64),
}

/// 左侧「来源」筛选的一个可选项,与分类筛选并列。来源是任务的创建者
/// (`TodoInfo.created_by`):`"user"`、`AgentKind::label()` 或 `"external"`。
/// 多选集合为空表示不过滤(全部来源)。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum SourceFilter {
    /// 创建者恰为该取值(`"user"`/agent 标签/`"external"`)。
    Creator(String),
    /// 创建者未声明(旧数据/旧客户端)。
    Unknown,
}

/// 分类树左侧面板一行的拍平展示(镜像 `project.rs::TreeRow` 的"扁平
/// 存储 + 展开集 → 拍平成行"模式,只是节点数据源从文件系统换成
/// `CategoryInfo`)。
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryTreeRow {
    pub id: i64,
    pub name: String,
    pub depth: usize,
    pub has_children: bool,
    pub expanded: bool,
}

/// 新增任务后"置顶 + 选中保持"的计时记录:`idx` 是新增后那条任务在
/// `items` 里的下标,`until` 是自动清除其 `selected_row` 高亮的时刻
/// (`t + ADD_SELECT_HIGHLIGHT`)。`next_flash_wake`/`advance_flash` 据此
/// 恰好到点清除,不空转也不永远选中。
#[derive(Debug, Clone, Copy)]
pub struct Flash {
    idx: usize,
    until: std::time::Instant,
}

/// 新增任务后卡片选中高亮保持的时长。之后 `selected_row` 自动清除,
/// 除非用户在这期间已经手动点了别的卡片(见 `RowSelect` 里对 `flash`
/// 的清除)。
pub const ADD_SELECT_HIGHLIGHT: std::time::Duration = std::time::Duration::from_secs(2);

pub struct DetailWatch(tokio::task::AbortHandle);
impl Drop for DetailWatch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 弹窗内只读预览的一个本地文件(安全校验通过后宿主写入)。
#[derive(Debug, Clone, PartialEq)]
pub struct DetailFileView {
    /// 解析后的绝对路径(项目目录内,符号链接已解析)。
    pub abs_path: String,
    /// 展示用的项目相对路径。
    pub rel_path: String,
    /// 目标行(1-based),仅代码/纯文本生效。
    pub line: Option<usize>,
    /// 可读的纯文本内容(UTF-8 有损解码);不可读/二进制/超大文件为 `None`。
    pub text: Option<String>,
    /// 不可直接内嵌查看时的降级提示文案(keyed 已在宿主解析)。
    pub notice: Option<String>,
    /// 扩展名归类:`code` / `markdown` / `unsupported`。
    pub kind: &'static str,
}

/// 别处(Git Log)要求打开某任务详情的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingOpen {
    /// 没有待打开的任务。
    None,
    /// 在列表里的下标。
    Open(usize),
    /// 任务已不存在(提示已放进 `outbox`)。
    Missing,
}

/// Todo 面板挂在每个 `Workspace` 上的状态。
#[derive(Default)]
pub struct WorkspaceState {
    /// 列表载入后要打开详情的任务。
    pub pending_open: Option<i64>,
    /// 列表载入后确认存在、等宿主打开详情的任务。
    pub open_ready: Option<i64>,
    pub requests: dozer_panel_host::RequestTrackers,
    /// 待发提示(失败/被拒等一次性反馈)。`App::update` 的包装函数每次处理完消息后
    /// 统一排空成 Toast,见 `dozer_panel_host::NoticeOutbox`。
    pub outbox: dozer_panel_host::NoticeOutbox,
    /// 只写日志、不弹 Toast 的诊断(例如 dozerd 不可用时的静默读取失败)。产品用 `take_diagnostics` 取走并记日志。
    pub diagnostics: Vec<String>,
    pub items: Vec<TodoInfo>,
    /// 网页回存的视图状态,按项目,只在本次运行内保留。
    pub ui_state: std::collections::HashMap<i64, String>,
    pub selected_row: Option<usize>,
    /// 新增任务后"置顶 + 选中保持 2 秒"的计时态。`Some(Flash)` 表示刚新增
    /// 了一条任务,其卡片的 `selected_row` 高亮要在 `flash.until` 时刻自动
    /// 清除;期间的挂起唤醒由 `next_flash_wake` 驱动(main.rs 据此排下次
    /// 重绘,见 `App::advance_flash`)。用户手动点了其它卡片会清除本字段,
    /// 不再让 2 秒倒计时去抢用户的主动选中。
    pub flash: Option<Flash>,
    /// 每次 `start_flash`(新增任务后要滚回顶部)时递增;随推送带给 webview,
    /// 前端据此滚回顶部。取代旧 iced `scrollable::scroll_to` 的一次性标记。
    pub scroll_nonce: u32,
    /// 最近一次添加失败的内容(连同序号),下发给网页恢复草稿。
    pub add_failed: Option<(u32, NewTask)>,
    /// 乐观新增的临时 id 序号(见 `alloc_optimistic_id`)。
    pub optimistic_seq: u32,
    /// 当前项目全部分类节点,随 `ListTodos` 同一轮轮询一并拉取
    /// (`request_categories_refresh`)。
    pub categories: Vec<CategoryInfo>,
    /// 展开的分类节点 id,纯 UI 态,不落盘(对齐 `FileTree::expanded`
    /// 同样"只在内存里"的处理)。
    pub category_expanded: std::collections::HashSet<i64>,
    /// 当前选中的分类过滤项集合,空集 = 不过滤(全部);同组多选取并集。
    pub category_selected: std::collections::BTreeSet<CategoryFilter>,
    /// 当前选中的来源筛选集合,空集 = 不过滤;与分类/状态取交集。
    pub source_selected: std::collections::BTreeSet<SourceFilter>,
    /// 当前选中的状态筛选集合,空集 = 不过滤;列表视图生效,看板视图忽略。
    pub status_selected: std::collections::BTreeSet<TodoState>,
    /// 分类树行内改名态(分类 id, 草稿字符串),镜像
    /// `files::TreeEdit`——单行文本,不用 `text_editor::Content`。
    pub category_renaming: Option<(i64, String)>,
    /// 改名框是否持有 iced 真实焦点,镜像 `files.rs::tree_edit_focused`。
    pub category_rename_focused: bool,
    /// 一次性聚焦标记,镜像 `files.rs::tree_edit_focus_pending`。
    pub category_rename_focus_pending: bool,
    /// 右区视图模式:列表视图 `List`(默认)/ 看板视图 `Kanban`。
    pub view: TodoView,
    /// 详情弹窗展开态(卡片下标),`None` = 未展开。跟 `dispatch_open`/
    /// `calendar_open` 同一种"同时只能有一个"模型。
    pub detail_open: Option<usize>,
    /// 详情弹窗拉到的回合列表(`GetTodoDetail` 应答),弹窗关闭时清空。
    pub detail_turns: Vec<dozer_model::TurnRecord>,
    /// 回复框草稿(`text_input` 的 value)。
    pub detail_reply_draft: String,
    /// 回复框是否持有 iced 内部真实焦点,每帧由 `CaptureDetailReplyFocus`
    /// 写入,镜像 `category_rename_focused`。
    pub detail_reply_focused: bool,
    /// "处理"按钮是否正在等待 `ProcessTodoNow` RPC 返回——耗时可能到 10
    /// 分钟,期间按钮显示 loading 态、禁用重复提交。
    pub detail_processing: bool,
    pub detail_nonce: u64,
    pub detail_watch: Option<DetailWatch>,
    pub detail_execution: Option<dozer_model::TaskExecutionInfo>,
    pub detail_execution_error: Option<String>,
    /// 打开详情弹窗时锁定的"同组"任务 id 顺序:即当时当前分类/来源/状态/搜索
    /// 叠加后可见的列表(跨分段)。导航上一条/下一条只在这组里找;弹窗期间
    /// 状态变化、新增、被删都不改这组顺序,已被删的 id 跳过。`None` = 弹窗未开。
    pub detail_group: Vec<i64>,
    /// 弹窗内当前只读预览的文件(宿主解析后的绝对路径、行号、分类/文本)。
    /// `None` = 正文回到任务内容。
    pub detail_file: Option<DetailFileView>,
    /// 详情弹窗"删除任务"确认框是否展开。危险操作不可撤销:先在详情弹窗里
    /// 点删除按钮武装(`DetailDeleteRequest`),确认框里再点"删除"才真正发起
    /// `DeleteTodo` RPC;取消/遮罩收起。
    pub detail_delete_confirm: bool,
    /// 弹窗正文编辑器里有未保存的改动(网页上报);为真时禁止上下条导航。
    pub detail_edit_dirty: bool,
    /// 文件预览请求序号:过期的后台读取结果按它丢弃。
    pub detail_file_seq: u64,
    /// 当前任务正文引用到、且确实存在于项目内的路径(网页据此标为可点)。
    pub detail_paths: Vec<String>,
    /// 当前弹窗任务的关联(会话与提交),后台算好后写入。
    pub detail_links: Option<crate::links::DetailLinks>,
    /// "清空列表"确认弹窗是否展开。点 footbar「清空列表」按钮先弹这个
    /// 确认框(危险操作,不可撤销),取消/遮罩收起,确认才真正触发
    /// `Message::ClearListConfirm`。
    pub clear_confirm: bool,
    /// 分类树拖动移动的进行态(`None` = 没在拖)。见 `category_drag::CategoryDrag`。
    pub category_drag: Option<CategoryDrag>,
}

impl WorkspaceState {
    /// 取走待发提示(`App::drain_outboxes` 调用)。
    pub fn take_outbox(&mut self) -> Vec<dozer_panel_host::Notice> {
        self.outbox.take()
    }

    /// 取走待记日志的诊断(`App::drain_outboxes` 旁调用)。
    pub fn take_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(&mut self.diagnostics)
    }

    /// 开场新增任务选中闪光:`selected_row` 置为新增后的下标并保持
    /// `ADD_SELECT_HIGHLIGHT`;同时递增 `scroll_nonce`,让前端滚回顶部使
    /// 新任务可见。
    pub fn start_flash(&mut self, idx: usize) {
        self.selected_row = Some(idx);
        self.flash = Some(Flash {
            idx,
            until: std::time::Instant::now() + ADD_SELECT_HIGHLIGHT,
        });
        self.scroll_nonce = self.scroll_nonce.wrapping_add(1);
    }

    /// 距新增闪光自动清除的剩余时间:main.rs 据此排下次唤醒,做到"恰好 2s
    /// 才重绘一次清除高亮",不空转也不延迟(同 `App::next_tooltip_wake` 的
    /// 定时范式)。未在闪光或已到点返回 `None`。
    pub fn next_flash_wake(&self) -> Option<std::time::Duration> {
        self.flash
            .and_then(|f| ADD_SELECT_HIGHLIGHT.checked_sub(f.until.elapsed()))
    }

    /// 推进闪光倒计时:到点且用户尚未手动改选就清除 `selected_row` 高亮,
    /// 同时熄灭闪光。每帧由 main.rs `new_events` 调用(见 `App::advance_flash`)。
    pub fn advance_flash(&mut self) {
        let Some(flash) = self.flash else {
            return;
        };
        if flash.until <= std::time::Instant::now() {
            if self.selected_row == Some(flash.idx) {
                self.selected_row = None;
            }
            self.flash = None;
        }
    }

    /// 只读当前已加载的任务列表,给视图层渲染与内核处理按下标取任务用。
    pub fn items(&self) -> &[TodoInfo] {
        &self.items
    }

    /// 分配一个唯一的乐观临时 id(-1, -2, …)。
    pub fn alloc_optimistic_id(&mut self) -> i64 {
        self.optimistic_seq = self.optimistic_seq.wrapping_add(1);
        -(self.optimistic_seq as i64)
    }

    /// 当前"选中高亮"的任务 id(新增后 2 秒高亮用),供推送给 webview。
    pub fn selected_id(&self) -> Option<i64> {
        self.selected_row
            .and_then(|i| self.items.get(i))
            .map(|it| it.id)
    }

    /// 反查:这个 `session_id` 是不是某条 Todo 任务铸造出来的会话,是的话
    /// 返回该任务原文——给 Agent 卡片"当前工作内容"当主选数据源用。注意
    /// `dispatch_session_id` 现在是"首次真正处理时铸造"的值(2026-09-02
    /// 起,指派与执行解耦),任务被指派但还没真正处理过时该字段是 `None`,
    /// 这个反查天然不会命中——不代表这个反查逻辑本身需要改。
    pub fn task_title_for_session<'a>(&'a self, session_id: &str) -> Option<&'a str> {
        self.items
            .iter()
            .find(|item| item.dispatch_session_id.as_deref() == Some(session_id))
            .map(|item| item.text.as_str())
    }

    /// 新增任务框默认高度。
    pub fn add_input_height(&self) -> f32 {
        ADD_INPUT_MIN_HEIGHT
    }

    /// 当前项目全部分类节点(左侧树渲染 + 过滤计算用)。
    pub fn categories(&self) -> &[CategoryInfo] {
        &self.categories
    }

    /// 展开的分类节点 id 集合(左侧树渲染用)。
    pub fn category_expanded(&self) -> &std::collections::HashSet<i64> {
        &self.category_expanded
    }

    /// 当前选中的分类过滤项集合。
    pub fn category_selected(&self) -> &std::collections::BTreeSet<CategoryFilter> {
        &self.category_selected
    }

    /// 当前选中的来源筛选集合。
    pub fn source_selected(&self) -> &std::collections::BTreeSet<SourceFilter> {
        &self.source_selected
    }

    /// 当前选中的状态筛选集合。
    pub fn status_selected(&self) -> &std::collections::BTreeSet<TodoState> {
        &self.status_selected
    }

    /// 点一项:没选中则加入,已选中则移除。
    pub fn toggle_category_filter(&mut self, filter: CategoryFilter) {
        if !self.category_selected.remove(&filter) {
            self.category_selected.insert(filter);
        }
    }

    /// 点一项:没选中则加入,已选中则移除。
    pub fn toggle_source_filter(&mut self, filter: SourceFilter) {
        if !self.source_selected.remove(&filter) {
            self.source_selected.insert(filter);
        }
    }

    /// 点一项:没选中则加入,已选中则移除。状态筛选不单独提供「受阻」,
    /// 统一归并到「进行中」。
    pub fn toggle_status_filter(&mut self, state: TodoState) {
        let state = status_choice_state(state);
        if !self.status_selected.remove(&state) {
            self.status_selected.insert(state);
        }
    }

    /// 丢掉左栏里已经没有对应行的分类/来源选中项。筛选区没有「全部」行,
    /// 留着这种选中项会让列表一直为空且无处可取消。
    pub fn prune_category_filters(&mut self) {
        let categories = &self.categories;
        self.category_selected.retain(|f| match f {
            CategoryFilter::Uncategorized => true,
            CategoryFilter::Node(id) => categories.iter().any(|c| c.id == *id),
        });
    }

    /// 同上,来源行随当前任务动态生成。
    pub fn prune_source_filters(&mut self) {
        if self.source_selected.is_empty() {
            return;
        }
        let rows = crate::filter::source_rows(&self.items);
        self.source_selected
            .retain(|f| rows.iter().any(|(row, _)| row == f));
    }

    /// 右区当前视图模式(列表/看板),内容渲染与 tab 高亮共用。
    pub fn view(&self) -> TodoView {
        self.view
    }

    /// 把分类移到 `new_parent` 下之后展开它(`None` = 顶层,不变),否则被移动的节点
    /// (可能正是选中项)会因为新父节点折叠而从树里消失。只展开,不是 toggle。
    pub fn expand_for_reparent(&mut self, new_parent: Option<i64>) {
        if let Some(id) = new_parent {
            self.category_expanded.insert(id);
        }
    }

    /// 展开/收起某个分类节点(点左侧树箭头)。
    pub fn toggle_category_expanded(&mut self, id: i64) {
        if !self.category_expanded.remove(&id) {
            self.category_expanded.insert(id);
        }
    }

    /// 当前行内改名的分类(id, 草稿)。
    pub fn category_renaming(&self) -> Option<(i64, &str)> {
        self.category_renaming
            .as_ref()
            .map(|(id, draft)| (*id, draft.as_str()))
    }

    pub fn category_rename_focused(&self) -> bool {
        self.category_rename_focused
    }

    pub fn set_category_rename_focused_flag(&mut self, focused: bool) {
        self.category_rename_focused = focused;
    }

    pub fn take_category_rename_focus_pending(&mut self) -> bool {
        std::mem::take(&mut self.category_rename_focus_pending)
    }

    /// 草稿变化时调用(`on_input`)。
    pub fn set_category_rename_draft(&mut self, text: String) {
        if let Some((_, draft)) = self.category_renaming.as_mut() {
            *draft = text;
        }
    }

    /// 提交(回车/失焦边缘触发共用)。返回 `Some((id, new_name))` 表示有
    /// 改动需要落盘(空白/未变都视为无改动,直接丢弃草稿)。
    pub fn commit_category_rename(&mut self) -> Option<(i64, String)> {
        let (id, draft) = self.category_renaming.take()?;
        let new_name = draft.trim().to_string();
        if new_name.is_empty() {
            return None;
        }
        let current = self.categories.iter().find(|c| c.id == id)?;
        if current.name == new_name {
            return None;
        }
        Some((id, new_name))
    }

    /// `app.rs::set_category_rename_focused` 失焦边缘触发用的公开入口,
    /// 转发到 `commit_category_rename`。
    pub fn commit_category_rename_for_blur(&mut self) -> Option<(i64, String)> {
        self.commit_category_rename()
    }

    /// 分类行被按下:武装拖拽(`Pending`)。该消息由内核拦截(要拿 `last_cursor`),
    /// 内核直接调用这个方法。
    pub fn arm_category_drag(
        &mut self,
        source: i64,
        press_pos: (f32, f32),
        armed_at: std::time::Instant,
    ) {
        self.category_drag = Some(CategoryDrag {
            source,
            phase: CategoryDragPhase::Pending,
            press_pos,
            armed_at,
            over: None,
        });
    }

    pub fn category_drag(&self) -> Option<&CategoryDrag> {
        self.category_drag.as_ref()
    }

    /// 已确认(`Dragging`)——视图层据此给行挂 `on_move`、换抓取光标、画高亮。
    /// `Pending` 期间返回 `false`:此时必须完全没有反应。
    pub fn category_drag_confirmed(&self) -> bool {
        self.category_drag
            .as_ref()
            .is_some_and(|d| d.phase == CategoryDragPhase::Dragging)
    }

    pub fn confirm_category_drag(&mut self) {
        if let Some(d) = self.category_drag.as_mut() {
            d.phase = CategoryDragPhase::Dragging;
        }
    }

    pub fn cancel_category_drag(&mut self) {
        self.category_drag = None;
    }

    /// 光标悬停到某个候选目标。`Pending` 期间忽略;`target` 不合法时清空记录
    /// (UI 不高亮非法目标),所以 `over` 里永远只有合法目标。
    pub fn set_category_drag_over(&mut self, target: Option<DropTarget>) {
        let Some(d) = self.category_drag.as_mut() else {
            return;
        };
        if d.phase != CategoryDragPhase::Dragging {
            return;
        }
        let source = d.source;
        let valid = target.filter(|t| is_valid_drop(&self.categories, source, *t));
        self.category_drag.as_mut().unwrap().over = valid;
    }

    pub fn take_category_drag(&mut self) -> Option<CategoryDrag> {
        self.category_drag.take()
    }

    /// 详情弹窗是否打开(内核键盘 Esc 关闭用,同 `dispatch_popup_open`)。
    pub fn detail_popup_open(&self) -> bool {
        self.detail_open.is_some()
    }

    /// "清空列表"确认弹窗是否打开(窗口级 overlay 挂载判据,同
    /// `detail_popup_open`)。
    pub fn clear_confirm_open(&self) -> bool {
        self.clear_confirm
    }

    /// 详情弹窗"删除任务"确认框是否打开。
    pub fn detail_delete_confirm_open(&self) -> bool {
        self.detail_delete_confirm
    }

    pub fn detail_turns(&self) -> &[dozer_model::TurnRecord] {
        &self.detail_turns
    }

    pub fn detail_reply_draft(&self) -> &str {
        &self.detail_reply_draft
    }

    pub fn detail_processing(&self) -> bool {
        self.detail_processing
    }

    pub fn detail_reply_focused(&self) -> bool {
        self.detail_reply_focused
    }

    pub fn detail_open_idx(&self) -> Option<usize> {
        self.detail_open
    }

    /// 详情弹窗最后一次乐观插入的人类回合内容(`push_optimistic_human_turn`
    /// 刚插入的那条),供 `App::todo_detail_process` 转发进 `ProcessTodoNow`
    /// RPC 的 `human_reply` 参数。`detail_turns` 里最后一条一定是刚插入的
    /// 人类回合(`DetailReplySubmit` 处理顺序:先插入本地乐观回合,`app.rs`
    /// 再读这个值发 RPC)。
    pub fn last_reply_text(&self) -> Option<String> {
        self.detail_turns
            .last()
            .filter(|t| t.role == "human")
            .map(|t| t.content.clone())
    }

    pub fn set_detail_reply_focused_flag(&mut self, focused: bool) {
        self.detail_reply_focused = focused;
    }

    /// `App::todo_detail_open` 拉到 `GetTodoDetail` 应答后写回本地状态。
    pub fn set_detail_watch(&mut self, watch: tokio::task::AbortHandle) {
        self.detail_watch = Some(DetailWatch(watch));
    }
    pub fn open_detail(&mut self, idx: usize, turns: Vec<dozer_model::TurnRecord>) {
        self.detail_watch = None;
        self.detail_nonce = self.detail_nonce.wrapping_add(1);
        self.detail_execution = None;
        self.detail_execution_error = None;
        self.detail_processing = false;
        self.detail_open = Some(idx);
        self.detail_turns = turns;
        self.detail_reply_draft.clear();
        self.detail_delete_confirm = false;
        self.reset_detail_content();
    }

    /// 换任务/关弹窗时清掉只属于当前任务的正文状态。
    pub(crate) fn reset_detail_content(&mut self) {
        self.detail_file = None;
        self.detail_file_seq = self.detail_file_seq.wrapping_add(1);
        self.detail_paths.clear();
        self.detail_links = None;
        self.detail_edit_dirty = false;
    }

    /// 写入后台算好的关联;翻页或关弹窗后迟到的结果直接丢弃。
    pub fn set_detail_links(&mut self, todo_id: i64, links: crate::links::DetailLinks) {
        if self.detail_open_id() == Some(todo_id) {
            self.detail_links = Some(links);
        }
    }

    /// 当前弹窗任务的 id。
    pub fn detail_open_id(&self) -> Option<i64> {
        self.items.get(self.detail_open?).map(|t| t.id)
    }

    /// 发起一次文件读取:返回本次序号。
    pub fn begin_detail_file(&mut self) -> u64 {
        self.detail_file_seq = self.detail_file_seq.wrapping_add(1);
        self.detail_file_seq
    }

    /// 有未提交的回复或未保存的正文时,切换任务会丢内容。
    pub fn detail_has_draft(&self) -> bool {
        self.detail_edit_dirty || !self.detail_reply_draft.trim().is_empty()
    }

    /// 当前任务是否正在被无头执行(执行中不允许删除)。
    pub fn detail_is_executing(&self) -> bool {
        self.detail_processing
            || self.detail_execution.as_ref().is_some_and(|i| {
                matches!(
                    i.status,
                    dozer_model::TaskExecutionStatus::Running
                        | dozer_model::TaskExecutionStatus::Queued
                )
            })
    }

    /// 在详情弹窗里把状态改成 `target` 后要不要跳到组内下一条:任何状态改变都跳
    /// (含受阻改进行中);状态没变、有未保存草稿或已是最后一条时不跳。
    /// `alive` 是派发给它的会话是否还活着。
    pub fn detail_advances_after_status(&self, target: TodoState, alive: bool) -> bool {
        self.detail_open
            .and_then(|idx| self.items.get(idx))
            .is_some_and(|item| {
                target != todo_display_state(item, alive)
                    && !self.detail_has_draft()
                    && self.detail_group_neighbor(item.id, 1).is_some()
            })
    }

    /// 打开详情弹窗时锁定当前可见组(`detail_group`)。由宿主在调用 `open_detail`
    /// 之后紧接着写入;组顺序 = 推送载荷里前端可见的任务顺序,与 `items` 当前
    /// 下标不一定一致(前端还有搜索/状态筛选),所以这里存 id 而不是下标。
    pub fn set_detail_group(&mut self, ids: Vec<i64>) {
        self.detail_group = ids;
    }

    /// 当前在组内的位置(按下标在 `detail_group` 里找),供上一条/下一条导航。
    pub fn detail_group_position(&self, id: i64) -> Option<usize> {
        self.detail_group.iter().position(|g| *g == id)
    }

    /// 宿主解析并校验通过后写入当前文件预览。
    pub fn set_detail_file(&mut self, file: Option<DetailFileView>) {
        self.detail_file = file;
    }

    /// 组内第 `offset` 个仍存在于 `items` 的任务 id(用于导航;`offset` 为 -1/1)。
    /// 已被删除的 id 跳过;组边界之外返回 `None`(按钮置灰,不循环)。
    pub fn detail_group_neighbor(&self, current: i64, offset: isize) -> Option<i64> {
        let pos = self.detail_group_position(current)?;
        let mut i = pos as isize + offset;
        while i >= 0 && i < self.detail_group.len() as isize {
            let candidate = self.detail_group[i as usize];
            if self.items.iter().any(|t| t.id == candidate) {
                return Some(candidate);
            }
            i += offset;
        }
        None
    }

    /// 记下"列表载入后打开这条任务"。
    pub fn request_open(&mut self, todo_id: i64) {
        self.pending_open = Some(todo_id);
    }

    /// 列表载入后调用一次。
    pub fn take_pending_open(&mut self) -> PendingOpen {
        let Some(id) = self.pending_open.take() else {
            return PendingOpen::None;
        };
        match self.items.iter().position(|item| item.id == id) {
            Some(idx) => PendingOpen::Open(idx),
            None => {
                self.outbox.push(
                    dozer_panel_host::NoticeLevel::Warning,
                    dozer_model::LocalizedText::keyed(
                        TODO_OWNER,
                        "error.task_missing",
                        "This task no longer exists",
                    ),
                );
                PendingOpen::Missing
            }
        }
    }

    /// 宿主取走"现在可以打开"的任务。
    pub fn take_open_ready(&mut self) -> Option<i64> {
        self.open_ready.take()
    }

    pub fn close_detail(&mut self) {
        self.detail_watch = None;
        self.detail_nonce = self.detail_nonce.wrapping_add(1);
        self.detail_execution = None;
        self.detail_execution_error = None;
        self.detail_open = None;
        self.detail_turns.clear();
        self.detail_reply_draft.clear();
        self.detail_processing = false;
        self.detail_delete_confirm = false;
        self.detail_group.clear();
        self.reset_detail_content();
    }

    /// 乐观本地插入一条人类回合(提交回复时,不等 RPC 回来就先看到)。
    pub fn push_optimistic_human_turn(&mut self, content: String) {
        let next_index = self
            .detail_turns
            .last()
            .map(|t| t.turn_index + 1)
            .unwrap_or(0);
        self.detail_turns.push(dozer_model::TurnRecord {
            turn_index: next_index,
            role: "human".into(),
            content,
            tool_calls: vec![],
            thinking: false,
            thinking_text: None,
            ts: None,
            is_error: false,
            tool_result_call_id: None,
            tokens_in: 0,
            tokens_out: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
        });
        self.detail_processing = true;
    }

    /// `ProcessTodoNow` RPC 权威结果回来后,用服务端最新回合列表整体替换
    /// (替换掉乐观插入的那条,避免和服务端最终写入的 `turn_index`/
    /// `message_key` 不一致)。
    pub fn replace_detail_turns(&mut self, turns: Vec<dozer_model::TurnRecord>) {
        self.detail_turns = turns;
        self.detail_processing = false;
    }
}

/// Todo 面板挂在 `App` 上的本地元数据 sidecar 已随 SQLite 迁移整体删除;
/// 派发记录/计划时间/完成时间一律存 `dozerd::todo::TodoStore`(经 `Client`),
/// 权威字段在 `TodoInfo` 上。

#[derive(Debug, Clone)]
pub enum Message {
    AsyncResult(bytehost_core::request::RequestToken, Box<Message>),
    Toggle(usize),
    /// 内容侧"收起/展开列表列"按钮:内核拦截,不进 `update`——转发成顶层
    /// `Message::TogglePanelListCollapse(PanelKind::Todo)`(见 app.rs)。
    ToggleListCollapse,
    /// 新增框 / 搜索框 / 内容编辑框被右键:内核拦截,不进 `update`——转发成
    /// 顶层 `Message::TextInputMenuOpen` 弹出通用输入框右键菜单(见 app.rs)。
    TextInputMenuOpen(crate::adapter::TextInputTarget),
    /// 关闭详情弹窗(Esc / 点外部 / 点关闭按钮)。
    DetailClose,
    /// 详情弹窗上一条/下一条导航(`-1` / `+1`,组内顺序,不循环)。
    /// 内核拦截,转发到 `App::todo_detail_navigate`;本地 `update` 只在
    /// 草稿为空时切下标,有未提交回复时不动(防丢草稿)。
    DetailNavigate(isize),
    /// 弹窗内"返回任务":清掉当前文件预览。
    DetailCloseFile,
    /// 后台读完弹窗内要查看的文件:`(项目 id, 请求序号, 内容)`。过期序号丢弃。
    DetailFileLoaded(i64, u64, DetailFileView),
    /// 后台校验完正文引用的路径:`(项目 id, 任务 id, 存在的路径)`。
    DetailPathsChecked(i64, i64, Vec<String>),
    /// 后台算好的关联(项目 id、任务 id、结果)。
    DetailLinksLoaded(i64, i64, crate::links::DetailLinks),
    /// 网页上报正文编辑器是否有未保存改动。
    DetailEditDirty(bool),
    /// 详情弹窗删除按钮:打开删除确认框(不直接删)。
    DetailDeleteRequest,
    /// 确认框"取消"/点遮罩:收起确认框,任务不动。
    DetailDeleteCancel,
    /// 确认框"删除":发起删除 RPC,成功后关闭弹窗。
    DetailDeleteConfirm,
    /// 详情弹窗里的“发送给 Agent”(带任务 id):内核拦截,转发到
    /// `App::todo_send_to_agent`,发完关闭弹窗。
    DetailSendToAgent(i64),
    /// 详情弹窗底部/顶部的菜单按钮:请求宿主打开对应菜单(状态/分类走原生
    /// 菜单,日历走原生日期选择器);不再在弹窗里自绘浮层。
    DetailMenuToggle(DetailMenu),
    /// 从详情弹窗里改状态 / 分类 / 计划日期(`YYYY-MM-DD`):转成卡片上同样的写入。
    DetailSetStatus(TodoState),
    DetailSetCategory(Option<i64>),
    DetailSetDate(String),
    /// 详情弹窗回复框草稿变化(`text_input::on_input`,给全量当前字符串)。
    DetailReplyInput(String),
    /// 点"处理"按钮:内核拦截,转发到 `App::todo_detail_process`(乐观插入
    /// 一条本地回合 + 发 `ProcessTodoNow` RPC)。`todo::update` 只清空
    /// 草稿、置处理中标记。
    DetailReplySubmit,
    /// webview 收起/展开状态选择后选定某一态:`state` 是用户想切到的存储
    /// 状态(`pending`/`suspended`/`done`,见 `SetStatusTarget`)。由
    /// `route_event` 从卡片 id 反查下标后产生。
    StatusPick(usize, TodoState),
    /// webview 里选定的计划日期,`day` 是 "YYYY-MM-DD" 文本(与 `plan_date`
    /// 存储格式一致)。由 `route_event` 从卡片 id 反查下标后产生。
    CalendarPick(usize, String),
    /// 悬停某张任务卡(由 `todo_card` 外层的 `MouseArea::on_enter/on_exit`
    /// 构造),转交内核的悬停动画表(`app.rs::set_hover`),与全应用其它卡片
    /// 用同一套 hover 机制。
    Hover(HoverSlot, bool),
    /// 点 footbar 的"清空列表"按钮:弹出确认框(危险操作,不可撤销),
    /// 不直接清空,见 `clear_confirm_popup`。
    ClearListRequest,
    /// 确认弹窗"取消"/点遮罩,收起弹窗,不清空。
    ClearListCancel,
    /// 确认弹窗"清空"。**清空本身尚未实现**:`update` 里只收起弹窗,是
    /// no-op,仅占位——弹窗流程已就位,后续接入清空逻辑时在此落地。
    ClearListConfirm,
    /// 拉取列表的异步结果(轮询、或任一写操作成功后的刷新都落这里)。
    Loaded(Vec<TodoInfo>),
    /// 写操作(增/改/勾选/排序/计划日期/派发)的异步确认;不管成功失败都
    /// 触发一次 `Loaded` 刷新——成功时拿到权威的最新状态,失败时也借这次
    /// 刷新纠正掉之前的乐观更新。
    Mutated(Result<(), String>),
    /// 拉取分类树的异步结果(轮询、或任一分类写操作成功后的刷新都落
    /// 这里),与 `Loaded` 同构。
    CategoriesLoaded(Vec<CategoryInfo>),
    /// 读失败(任务列表或分类树):**不改任何列表**。`Unavailable` 静默(顶栏徽标已表达
    /// "dozerd 不可用");其余弹带 key 的 Error Toast。轮询时反复失败靠 key 去重。
    LoadFailed(ServiceErrorKind, String),
    /// 分类写操作(增/改/删/reparent/上移下移/挂任务分类)的异步确认;
    /// 不管成功失败都触发一次 `CategoriesLoaded` + `Loaded` 双刷新——
    /// `SetTodoCategory` 改的是任务的 `category_id`,单刷分类树看不到
    /// 任务列表那边的变化,所以两份列表一起刷,与 `Mutated` 只刷
    /// `Loaded` 的原因不同(那边改的字段只影响任务本身)。
    CategoryMutated(Result<(), String>),
    /// 点左侧树箭头,展开/收起该节点。
    CategoryToggleExpand(i64),
    /// 点左侧树某一行(含"未分类"伪节点):切换该项在分类多选集合里的选中态。
    CategorySelect(CategoryFilter),
    /// 点左侧「来源」区某一行:切换该项在来源多选集合里的选中态。
    SourceSelect(SourceFilter),
    /// 点左侧「状态」区某一行:切换该项在状态多选集合里的选中态。
    StatusSelect(TodoState),
    /// 切换右区视图模式(列表视图/看板视图)。看板暂占位(CategoryFilter 里
    /// 两个伪节点的空壳),仅记录选中态,列表内容仍正常渲染。
    SelectView(TodoView),
    /// 右键某个分类节点,打开其右键菜单。`Some(id)` 是真实分类节点;
    /// `None` 表示右键的是钉住的"全部"/"未分类"伪节点——伪节点菜单只
    /// 含"新建分类"(新建顶层分类)。内核拦截转发成
    /// `App::todo_category_context_menu`(同 `ProjectLinkMenu` 的既有
    /// 接线方式),不进 `todo::update`。
    CategoryContextMenuOpen(Option<i64>),
    /// 右键菜单"新建子分类":先用默认名新建(RPC 返回真实 id),再立刻
    /// 进入该节点的改名态,让用户直接输入真实名字。
    CategoryNewChild(i64),
    /// 右键菜单"新建同级分类":`parent_id` 是被右键节点的父节点(`None`
    /// 表示新建一个顶层分类,对应"未分类"/空白处右键 → 全局"新建分类"
    /// 入口)。
    CategoryNewSibling(Option<i64>),
    /// 右键菜单"删除"。
    CategoryDelete(i64),
    /// 右键菜单"重命名"/新建后自动触发:进入行内改名态。
    CategoryRenameStart(i64),
    /// 改名框草稿变化(`text_input::on_input`,给全量当前字符串)。
    CategoryRenameEdit(String),
    /// 改名框提交(回车 `on_submit`;失焦边缘触发走
    /// `App::set_category_rename_focused`)。
    CategoryRenameSubmit,
    /// 与前一个/后一个同级节点交换顺序。
    CategoryMoveSibling(i64, dozer_model::CategoryMoveDirection),
    /// 分类行被按下(武装拖拽;内核拦截以取 `last_cursor`)。
    CategoryRowPress(i64),
    /// 拖拽已确认期间光标悬停到候选目标(`None` = 离开所有目标)。
    CategoryDragOver(Option<DropTarget>),
    /// 左键松开的收尾(窗口事件在 `dragging_category()` 时发)。
    CategoryDragRelease((f32, f32)),
    /// webview `Add`:新增任务文本(已 trim、非空、未超长)。
    AddTask(NewTask),
    /// 添加失败:带回原样内容,让添加框恢复草稿与所选项。
    AddFailed(NewTask, String),
    /// webview `EditText`:按 id 改文字。
    EditText(i64, String),
    /// webview `Reorder`:把 `id` 挪到 `after_id` 之后(`None` = 进行中段最前)。
    ReorderTo {
        id: i64,
        after_id: Option<i64>,
    },
    /// webview `SetCategory`:`None` = 未分类。
    SetCategory(i64, Option<i64>),
    /// webview `UiState`:保存网页的视图状态。
    UiState {
        project_id: i64,
        state: String,
    },
    /// webview 加载失败后原生占位页的「重试」。
    ContentRetry,
}

impl Message {
    /// 这条消息带来了重新读到的任务列表:任务的状态可能变了。
    pub fn reloads_tasks(&self) -> bool {
        match self {
            Message::AsyncResult(_, inner) => inner.reloads_tasks(),
            Message::Loaded(_) => true,
            _ => false,
        }
    }
}

pub fn category_rename_field_id() -> Id {
    Id::new("todo-category-rename-field")
}

static CATEGORY_RENAME_FOCUSED: std::sync::LazyLock<std::sync::Mutex<bool>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(false));

pub fn take_category_rename_focused() -> bool {
    std::mem::replace(&mut *CATEGORY_RENAME_FOCUSED.lock().unwrap(), false)
}

pub struct CaptureCategoryRenameFocus;
impl Operation<()> for CaptureCategoryRenameFocus {
    fn focusable(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
        if id == Some(&category_rename_field_id()) {
            *CATEGORY_RENAME_FOCUSED.lock().unwrap() = state.is_focused();
        }
    }

    fn traverse(&mut self, operate: &mut dyn for<'a> FnMut(&'a mut (dyn Operation<()> + 'a))) {
        operate(self);
    }
}

pub fn detail_reply_field_id() -> Id {
    Id::new("todo-detail-reply-field")
}

static DETAIL_REPLY_FOCUSED: std::sync::LazyLock<std::sync::Mutex<bool>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(false));

pub fn take_detail_reply_focused() -> bool {
    std::mem::replace(&mut *DETAIL_REPLY_FOCUSED.lock().unwrap(), false)
}

pub struct CaptureDetailReplyFocus;
impl Operation<()> for CaptureDetailReplyFocus {
    fn focusable(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
        if id == Some(&detail_reply_field_id()) {
            *DETAIL_REPLY_FOCUSED.lock().unwrap() = state.is_focused();
        }
    }

    fn traverse(&mut self, operate: &mut dyn for<'a> FnMut(&'a mut (dyn Operation<()> + 'a))) {
        operate(self);
    }
}

/// 乐观新增时,服务端真实 id 还没回来前的占位 id 一律 **≤ 0**:真实 id 从 1 起
/// (`AUTOINCREMENT`),所以不会跟真实任务撞车。每条乐观项拿一个**唯一**的负数
/// (见 `WorkspaceState::alloc_optimistic_id`),一次往返内连续新增多条也不会撞 id
/// (前端按 id 做 key 与事件路由)。`Mutated` 触发的刷新会用服务端权威列表整体
/// 替换掉乐观行。
pub fn is_optimistic_id(id: i64) -> bool {
    id <= 0
}

/// 现有 `Workspace::spawn_bookmarks_refresh`(见 `extensions::browser::
/// request_bookmarks_refresh`)同款手法的搬家版本:异步拉取某项目的任务
/// 列表。轮询(`App::poll_todo_if_visible`)和任一写操作成功后都调它。
pub fn request_todos_refresh(
    requests: &dozer_panel_host::RequestTrackers,
    project_id: i64,
    service: &Arc<dyn TodoService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let emit = requests
        .begin(Some(project_id), "todos")
        .wrap(emit, Message::AsyncResult);
    let service = service.clone();
    handle.spawn(async move {
        match service.list_todos(project_id).await {
            Ok(todos) => emit(Message::Loaded(todos)),
            Err(e) => emit(Message::LoadFailed(e.kind, e.message)),
        }
    });
}

/// `request_todos_refresh` 的分类树版本:异步拉取某项目的全部分类节点。
pub fn request_categories_refresh(
    requests: &dozer_panel_host::RequestTrackers,
    project_id: i64,
    service: &Arc<dyn TodoService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let emit = requests
        .begin(Some(project_id), "categories")
        .wrap(emit, Message::AsyncResult);
    let service = service.clone();
    handle.spawn(async move {
        match service.list_categories(project_id).await {
            Ok(categories) => emit(Message::CategoriesLoaded(categories)),
            Err(e) => emit(Message::LoadFailed(e.kind, e.message)),
        }
    });
}

/// 面板切入:刷新任务列表与分类树(两个请求各回一条消息)。
pub fn on_activate(state: &WorkspaceState, ctx: &dozer_panel_host::ActivationCtx<Message>) {
    let emit = ctx.io.emitter();
    request_todos_refresh(
        &state.requests,
        ctx.project_id,
        &ctx.io.services().todo,
        ctx.io.handle(),
        emit.clone(),
    );
    request_categories_refresh(
        &state.requests,
        ctx.project_id,
        &ctx.io.services().todo,
        ctx.io.handle(),
        emit,
    );
}

/// 测试辅助:剥掉 `AsyncResult` 信封看内层载荷。留在 Dozer 一侧的集成测试要用,所以不加 `cfg(test)`。
#[doc(hidden)]
impl Message {
    pub fn result_payload(self) -> Self {
        match self {
            Self::AsyncResult(_, inner) => inner.result_payload(),
            other => other,
        }
    }
}

impl Message {
    pub fn result_project(&self) -> Option<i64> {
        match self {
            Self::AsyncResult(token, _) => dozer_panel_host::project_of(token.scope()),
            Self::DetailFileLoaded(project_id, ..)
            | Self::DetailPathsChecked(project_id, ..)
            | Self::DetailLinksLoaded(project_id, ..) => Some(*project_id),
            _ => None,
        }
    }
}

#[cfg(test)]
mod detail_popup_tests {
    use super::*;

    fn item(id: i64) -> dozer_model::TodoInfo {
        serde_json::from_value(serde_json::json!({
            "id": id, "project_id": 1, "text": "t", "done": false, "rank": 0, "created_ms": 0,
            "completed_at_ms": null, "dispatch_session_id": null, "dispatch_at_ms": null,
            "plan_date": null,
        }))
        .unwrap()
    }

    #[test]
    fn detail_status_change_advances_including_blocked_to_in_progress() {
        let mut blocked = item(1);
        blocked.work_state = Some(dozer_model::TodoWorkState::Blocked);
        let mut ws = WorkspaceState {
            items: vec![blocked, item(2)],
            ..Default::default()
        };
        ws.set_detail_group(vec![1, 2]);
        ws.open_detail(0, Vec::new());
        assert!(ws.detail_advances_after_status(TodoState::InProgress, false));
        assert!(!ws.detail_advances_after_status(TodoState::Blocked, false));
        ws.detail_edit_dirty = true;
        assert!(
            !ws.detail_advances_after_status(TodoState::Done, false),
            "有草稿不跳"
        );
        ws.open_detail(1, Vec::new());
        assert!(
            !ws.detail_advances_after_status(TodoState::Done, false),
            "最后一条不跳"
        );
    }

    #[test]
    fn neighbors_follow_the_locked_group_and_skip_deleted_tasks() {
        let mut ws = WorkspaceState {
            items: vec![item(1), item(3)],
            ..Default::default()
        };
        ws.set_detail_group(vec![3, 2, 1]);
        assert_eq!(ws.detail_group_neighbor(3, 1), Some(1));
        assert_eq!(ws.detail_group_neighbor(3, -1), None);
        assert_eq!(ws.detail_group_neighbor(1, 1), None);
    }

    #[test]
    fn switching_task_resets_content_state_and_drops_stale_loads() {
        let mut ws = WorkspaceState {
            items: vec![item(1), item(2)],
            ..Default::default()
        };
        ws.open_detail(0, Vec::new());
        let seq = ws.begin_detail_file();
        ws.detail_edit_dirty = true;
        ws.detail_delete_confirm = true;
        ws.detail_paths = vec!["a".into()];
        assert!(ws.detail_has_draft());

        ws.open_detail(1, Vec::new());
        assert_ne!(ws.detail_file_seq, seq, "旧的后台读取要被丢弃");
        assert!(!ws.detail_has_draft());
        assert!(!ws.detail_delete_confirm_open());
        assert!(ws.detail_paths.is_empty());
        assert_eq!(ws.detail_open_id(), Some(2));
    }

    #[test]
    fn links_for_another_task_are_dropped_and_switching_clears_them() {
        let item = |id: i64| -> dozer_model::TodoInfo {
            serde_json::from_value(serde_json::json!({
                "id": id, "project_id": 1, "text": "t", "done": false, "rank": 0,
                "created_ms": 0, "completed_at_ms": null, "plan_date": null,
                "dispatch_session_id": null, "dispatch_at_ms": null,
            }))
            .unwrap()
        };
        let mut ws = WorkspaceState {
            items: vec![item(1), item(2)],
            ..Default::default()
        };
        ws.open_detail(0, Vec::new());
        ws.set_detail_links(2, Default::default());
        assert!(ws.detail_links.is_none());
        ws.set_detail_links(1, Default::default());
        assert!(ws.detail_links.is_some());
        ws.open_detail(1, Vec::new());
        assert!(ws.detail_links.is_none());
    }
}

#[cfg(test)]
mod pending_open_tests {
    use super::*;

    fn item(id: i64) -> dozer_model::TodoInfo {
        serde_json::from_value(serde_json::json!({
            "id": id, "project_id": 1, "text": "t", "done": false, "rank": 0, "created_ms": 0,
        }))
        .unwrap()
    }

    #[test]
    fn pending_open_resolves_once_the_list_has_the_task() {
        let mut ws = WorkspaceState::default();
        ws.request_open(2);
        ws.items = vec![item(1), item(2)];
        assert_eq!(ws.take_pending_open(), PendingOpen::Open(1));
        assert_eq!(ws.take_pending_open(), PendingOpen::None);
    }

    #[test]
    fn pending_open_reports_a_deleted_task() {
        let mut ws = WorkspaceState::default();
        ws.request_open(9);
        ws.items = vec![item(1)];
        assert_eq!(ws.take_pending_open(), PendingOpen::Missing);
        assert_eq!(ws.outbox.take().len(), 1);
        assert_eq!(ws.take_pending_open(), PendingOpen::None);
    }

    #[test]
    fn no_request_is_none() {
        assert_eq!(
            WorkspaceState::default().take_pending_open(),
            PendingOpen::None
        );
    }
}
