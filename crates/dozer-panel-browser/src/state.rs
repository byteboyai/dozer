//! 浏览器面板状态:页签、收藏夹缓存、tab hover 动画 / tooltip 计时。

use crate::Tabs;
use crate::adapter::BrowserWebviewSpec;
use crate::update::NavAction;
use dozer_model::BookmarkInfo;
use std::collections::HashMap;

/// 单个 tab 标题/关闭按钮的 hover 动画状态机,与顶栏 `HoverAnim` 同款
/// (每拍残余 50%,约 80ms 收敛,snap 0.01):浏览器面板独立 `State`,自带
/// 进度机,借全局 HOVER_ANIM 定时 redraw 推进(见 `State::advance_hover_anims`)。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TabHover {
    progress: f32,
    target: f32,
}

impl TabHover {
    pub(crate) fn set(&mut self, hovered: bool) {
        self.target = if hovered { 1.0 } else { 0.0 };
    }
    fn advance(&mut self) {
        let next = self.progress + (self.target - self.progress) * 0.5;
        self.progress = if (next - self.target).abs() < 0.01 {
            self.target
        } else {
            next
        };
    }
    fn active(&self) -> bool {
        (self.progress - self.target).abs() > 0.001
    }
}

/// Agent 与用户对同一浏览器页签的占用状态(仅 UI 呈现;真正的写入门控在
/// 宿主 CEF 适配器里)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentState {
    #[default]
    Idle,
    /// Agent 有一个已接受的写操作在飞。
    Operating,
    /// 页面需要用户登录/验证码/系统 UI。
    AwaitingUser,
    /// 用户正在直接操作页面。
    UserTakingOver,
}

impl AgentState {
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Idle)
    }

    /// 面板提示文案键(英文兜底在视图层)。
    pub const fn key(self) -> &'static str {
        match self {
            Self::Idle => "",
            Self::Operating => "agent.operating",
            Self::AwaitingUser => "agent.awaiting_user",
            Self::UserTakingOver => "agent.user_taking_over",
        }
    }
}

/// 浏览器面板的全部状态。挂在每个 `Workspace` 上(不像 Git Log 挂在
/// `App` 上)——项目切换靠 `Workspace` 自身生命周期天然隔离,不需要
/// 手动同步/清空逻辑。
pub struct State {
    pub(crate) autocomplete: crate::autocomplete::Autocomplete,
    pub requests: dozer_panel_host::RequestTrackers,
    pub(crate) tabs: Tabs,
    pub(crate) error: Option<dozer_model::LocalizedText>,
    pub(crate) bookmarks: Vec<BookmarkInfo>,
    pub(crate) bookmarks_open: bool,
    /// 标签栏之外各按钮(新建标签/星标/导航/查找)的 hover 进度,键是哨兵键 + 是否第二态。
    pub(crate) hover: HashMap<(usize, bool), TabHover>,
    /// 地址栏刚获得焦点时置位,请求内核在下一帧对地址栏做一次"全选"(
    /// `main.rs` 的 draw 循环用 `interface.operate` 跑 `text_input::
    /// select_all`)。一次性位,消费即复位(见 `take_addr_select_all_pending`)。
    pub(crate) addr_select_all_pending: bool,
    /// 页内查找条;`None` = 没打开(见 `find.rs`)。
    pub(crate) find: Option<crate::find::FindState>,
    /// 宿主要对激活页签执行的查找动作(`take_find_requests` 取走)。
    pub(crate) find_requests: Vec<crate::find::FindRequest>,
    /// 每个页签的 Agent 占用状态,键为稳定的 `BrowserTab::id`。
    pub(crate) agent_states: HashMap<usize, AgentState>,
    /// scope 菜单条是否展开 / 是否处于「确认清除」态 / 用户已确认的一次性清理请求(见 `scope.rs`)。
    pub(crate) scope_menu_open: bool,
    pub(crate) clear_scope_confirming: bool,
    pub(crate) clear_scope_request: bool,
    /// 一次性「浏览器已升级」说明条:宿主置位;关闭后本次运行不再出现(持久化已读在宿主)。
    pub(crate) migration_notice: bool,
    pub(crate) migration_notice_dismissed: bool,
}

impl Default for State {
    /// 浏览器面板默认状态:开一个 `about:blank` 标签页,而不是空标签栏——
    /// 面板首次呈现就有一块可看的内容,地址栏也提示"输入网址"开始浏览。
    fn default() -> Self {
        Self::with_initial_url("about:blank")
    }
}

impl State {
    /// 构造一个带初始 tab 的浏览器状态——用于首页全局浏览器默认打开某个
    /// 站点(见 `app::App::home_browser` 初始化)。默认(`State::default`)
    /// 本就带一个 `about:blank` 标签页,这里把它换成给定的真实 URL,保持
    /// "单一初始标签页"语义,不带多余空标签。
    pub fn with_initial_url(url: &str) -> Self {
        let mut s = State {
            autocomplete: Default::default(),
            requests: Default::default(),
            tabs: Tabs::default(),
            error: None,
            bookmarks: Vec::new(),
            bookmarks_open: false,
            hover: HashMap::new(),
            addr_select_all_pending: false,
            find: None,
            find_requests: Vec::new(),
            agent_states: HashMap::new(),
            scope_menu_open: false,
            clear_scope_confirming: false,
            clear_scope_request: false,
            migration_notice: false,
            migration_notice_dismissed: false,
        };
        s.tabs.open_url(url.to_string());
        s
    }

    /// 地址栏是否持有 iced 真实焦点(内核 `App::browser_addr_focused` 键盘
    /// 路由用)。
    pub fn addr_focused(&self) -> bool {
        self.tabs.addr_focused()
    }

    /// 地址栏当前草稿(只读)。宿主用它把输入框内容与"右键菜单 / 粘贴"等原生交互对账。
    pub fn addr_text(&self) -> &str {
        self.tabs.addr_buffer()
    }

    /// 收藏夹侧栏当前是否展开——`app.rs::App::shell_state()` 读这个填
    /// `ShellState::browser_bookmarks_open`,几何计算据此决定网页 webview
    /// 是否要让出侧栏宽度。
    pub fn bookmarks_open(&self) -> bool {
        self.bookmarks_open
    }

    /// 每帧渲染循环调用:把 `CaptureAddrFocus` 问到的真实焦点态写进来;
    /// 焦点从假变真时顺带清掉上一次提交失败留下的错误提示(同旧版
    /// `AddrClick` 里的 `state.error = None`)。
    pub fn set_addr_focused(&mut self, focused: bool) {
        if !self.tabs.addr_focused() && focused {
            self.error = None;
            // 焦点刚获得:请求内核下一帧对地址栏做一次全选(见
            // `take_addr_select_all_pending`),让用户单击即选中整条网址。
            self.addr_select_all_pending = true;
        }
        if !focused {
            self.dismiss_addr_suggestions();
        }
        self.tabs.set_addr_focused(focused);
    }

    /// 取走"地址栏需全选"的一次性标记(消费即复位),内核 draw 循环据此
    /// 跑 `text_input::select_all`(`main.rs`)。
    pub fn take_addr_select_all_pending(&mut self) -> bool {
        std::mem::take(&mut self.addr_select_all_pending)
    }

    /// 撤销/重做后把地址栏光标移到末尾的一次性标记。
    pub fn take_addr_caret_end_pending(&mut self) -> bool {
        self.tabs.take_addr_caret_end_pending()
    }

    /// Browser Use adapter: stable tab ids rather than reorderable UI indices.
    pub fn browser_tabs(&self) -> Vec<(usize, String, String, bool)> {
        self.tabs
            .tabs()
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                (
                    tab.id,
                    tab.url.clone(),
                    tab.title.clone(),
                    idx == self.tabs.active_idx(),
                )
            })
            .collect()
    }

    pub fn select_tab_id(&mut self, id: usize) -> bool {
        let Some(idx) = self.tabs.tabs().iter().position(|tab| tab.id == id) else {
            return false;
        };
        self.tabs.select(idx);
        true
    }

    pub fn close_tab_id(&mut self, id: usize) -> bool {
        let Some(idx) = self.tabs.tabs().iter().position(|tab| tab.id == id) else {
            return false;
        };
        self.close_tab(idx);
        true
    }

    pub fn open_browser_tab(&mut self, url: String) -> usize {
        self.tabs.open_url(url)
    }

    /// Change the desired URL, not the last observed URL. WebPool performs navigation on sync.
    pub fn navigate_tab_id(&mut self, id: usize, url: String) -> bool {
        self.tabs.navigate_id(id, url)
    }

    /// 当前激活 tab 的 webview id(内核 `App::active_browser_webview_id`
    /// 焦点路由用)。
    pub fn active_webview_id(&self) -> Option<usize> {
        self.tabs.active_webview_id()
    }

    /// 页签总数(内核 `App` 拖拽换位的越界保护用)。
    pub fn tab_count(&self) -> usize {
        self.tabs.tabs().len()
    }

    /// 当前激活页签下标(内核 `App` 拖拽换位的源记录用)。
    pub fn active_tab_idx(&self) -> usize {
        self.tabs.active_idx()
    }

    /// webview 期望清单(内核 `App::browser_desired` 用,供 main.rs 同步
    /// webview 池)。
    pub fn desired_webviews(&self) -> Vec<BrowserWebviewSpec> {
        self.tabs.desired_webviews()
    }

    /// 推进所有 tab 的 hover 动画一拍(每拍残余 50%,约 80ms 收敛),与顶栏
    /// `App::advance_hover_anims` 同款。由内核在全局 HOVER_ANIM 定时里调用,
    /// 浏览器面板靠它复用顶栏那套自驱 redraw(见 `any_hover_active`)。
    pub fn advance_hover_anims(&mut self) {
        for h in self.hover.values_mut() {
            h.advance();
        }
    }

    /// 是否还有 tab hover 动画在进行中(进度未到目标)——内核
    /// `App::any_hover_anim_active` 据此决定是否继续排下一拍定时唤醒。
    pub fn any_hover_active(&self) -> bool {
        self.hover.values().any(TabHover::active)
    }

    /// 星标按钮(当前 tab 收藏/取消收藏)的 hover 进度。用哨兵键
    /// `(STAR_HOVER_KEY, false)` 区分于真实 tab(真实 tab 序号不可能
    /// 等于 `usize::MAX`)。
    pub(crate) fn star_hover(&self) -> f32 {
        self.hover
            .get(&(STAR_HOVER_KEY, false))
            .map(|h| h.progress)
            .unwrap_or(0.0)
    }

    /// 拖拽换位:把 `from` 处的 tab 移到 `to`。页签栏(byteui `TabBar`)按页签 id 存悬停状态,
    /// 这里不用再搬任何按序号索引的状态。
    pub fn reorder_tab(&mut self, from: usize, to: usize) {
        self.tabs.reorder(from, to);
    }

    /// 当前页签的 Agent 占用状态。
    pub fn agent_state(&self, tab_id: usize) -> AgentState {
        self.agent_states.get(&tab_id).copied().unwrap_or_default()
    }

    /// 当前**激活**页签的 Agent 占用状态(无激活页签时 `Idle`)。
    pub fn active_agent_state(&self) -> AgentState {
        self.tabs
            .tabs()
            .get(self.tabs.active_idx())
            .map(|tab| self.agent_state(tab.id))
            .unwrap_or_default()
    }

    /// 宿主收到控制权变化时调用;`Idle` 从表中移除。
    /// 有没有页签在等用户登录/验证。
    pub fn awaits_user(&self) -> bool {
        self.agent_states
            .values()
            .any(|state| *state == AgentState::AwaitingUser)
    }

    pub fn set_agent_state(&mut self, tab_id: usize, state: AgentState) {
        if state.is_active() {
            self.agent_states.insert(tab_id, state);
        } else {
            self.agent_states.remove(&tab_id);
        }
    }

    pub fn close_tab(&mut self, idx: usize) {
        if let Some(tab) = self.tabs.tabs().get(idx) {
            self.agent_states.remove(&tab.id);
        }
        self.tabs.close(idx);
    }

    /// 「站点数据」菜单按钮的 hover 进度。
    pub(crate) fn scope_menu_hover(&self) -> f32 {
        self.hover
            .get(&(SCOPE_MENU_KEY, false))
            .map(|h| h.progress)
            .unwrap_or(0.0)
    }

    /// 收藏夹下拉按钮的 hover 进度,哨兵键 `(STAR_HOVER_KEY, true)`。
    pub(crate) fn bookmark_hover(&self) -> f32 {
        self.hover
            .get(&(STAR_HOVER_KEY, true))
            .map(|h| h.progress)
            .unwrap_or(0.0)
    }

    /// 后退/前进/刷新三颗导航按钮的 hover 进度,各自独立哨兵键
    /// `(NAV_*_KEY, false)`,与真实 tab 序号和星标/收藏夹键都不冲突。
    pub(crate) fn nav_hover(&self, action: NavAction) -> f32 {
        let key = match action {
            NavAction::Back => NAV_BACK_KEY,
            NavAction::Forward => NAV_FORWARD_KEY,
            NavAction::Refresh => NAV_REFRESH_KEY,
        };
        self.hover
            .get(&(key, false))
            .map(|h| h.progress)
            .unwrap_or(0.0)
    }

    /// 查找条按钮的 hover 进度(键见 `FIND_*_KEY`)。
    pub(crate) fn find_button_hover(&self, key: usize) -> f32 {
        self.hover
            .get(&(key, false))
            .map(|h| h.progress)
            .unwrap_or(0.0)
    }

    /// tab 栏末尾"新标签页"(+)按钮的 hover 进度,哨兵键
    /// `(NEW_TAB_KEY, false)`,远离真实 tab 序号空间。
    pub(crate) fn new_tab_hover(&self) -> f32 {
        self.hover
            .get(&(NEW_TAB_KEY, false))
            .map(|h| h.progress)
            .unwrap_or(0.0)
    }
}

/// 浏览器面板"星标/收藏夹"两个工具栏按钮的 hover 哨兵键——真实 tab 序号
/// 从 0 递增,不可能等于 `usize::MAX`,用它作键不与 tab 冲突。
pub(crate) const STAR_HOVER_KEY: usize = usize::MAX;
/// 后退/前进/刷新三颗导航按钮的 hover 哨兵键,依次紧挨 `STAR_HOVER_KEY`
/// 往下排,同样远离真实 tab 序号空间。
pub(crate) const NAV_BACK_KEY: usize = usize::MAX - 1;
pub(crate) const NAV_FORWARD_KEY: usize = usize::MAX - 2;
pub(crate) const NAV_REFRESH_KEY: usize = usize::MAX - 3;
/// tab 栏末尾"新标签页"(+)按钮的 hover 哨兵键,继续沿用上面的哨兵键空间。
pub(crate) const NEW_TAB_KEY: usize = usize::MAX - 4;
/// 查找条上一个 / 下一个 / 关闭按钮的 hover 哨兵键。
/// 地址栏「站点数据」菜单按钮的 hover 哨兵键。
pub(crate) const SCOPE_MENU_KEY: usize = usize::MAX - 8;
pub(crate) const FIND_PREV_KEY: usize = usize::MAX - 5;
pub(crate) const FIND_NEXT_KEY: usize = usize::MAX - 6;
pub(crate) const FIND_CLOSE_KEY: usize = usize::MAX - 7;
