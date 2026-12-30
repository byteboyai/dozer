//! `struct App` 外壳态本体 + `impl App`(生命周期/accessor/布局持久化/
//! update/view)+ 自由 view 函数 + 测试。Phase 2 结构重组时从 `app.rs` 整体
//! 平移进来,Phase 3 再按 update/view 拆开。

use crate::chrome::homespace::{self, HomeRecentConversation, HomeRecentFile};
use crate::chrome::rail;
use crate::extensions::browser;
use crate::extensions::database;
use crate::extensions::file_history;
use crate::extensions::files;
use crate::extensions::footbar;
use crate::extensions::git_log;
use crate::extensions::project;
use crate::extensions::project_create;
use crate::extensions::settings;
use crate::extensions::toast;
use crate::extensions::todo;
use crate::external_apps;
use crate::layout;
use crate::open_projects;
use crate::panel_layouts;
use crate::preview::WebviewSpec;
use crate::term::terminal;
use crate::theme;
use crate::webview_geometry;
use crate::workspace::{RestorePayload, ShellIo, Workspace, fetch_project_restore};
use byteui::interaction::icons;
use dozer_client::Client;
use dozer_core::protocol::ProjectInfo;
use iced_winit::winit::event_loop::EventLoopProxy;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle;

use super::*;

dozer_core::scope!(LOG, module, "shell");

/// 控制器里的原生实例标识。Dozer 的 winit 子窗口没有稳定可转的 u64 id,
/// 用会话号作为实例 token 即可满足"回包必须带身份"的契约。
fn window_token(key: bytehost_settings::dialog::DialogKey) -> u64 {
    key.session
}

/// 终端初始网格尺寸（列 x 行）。真实尺寸由窗口创建后的第一次
/// `Message::PaneResized` 立刻纠正（见 `main.rs` 的 `resumed()`）；这里只是
/// "窗口还没量出真实像素前"的兜底默认值。
pub(crate) const DEFAULT_COLS: u16 = 80;

pub(crate) const DEFAULT_ROWS: u16 = 24;

#[cfg(target_os = "macos")]
pub(crate) fn project_link_menu_items(
    target: project::links::LinkTarget,
    index: usize,
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    vec![crate::chrome::native_menu::Item::Entry {
        icon: Some(icons::IconKind::Trash),
        icon_color: None,
        label: crate::i18n::host_text("menu.delete", "Delete", locale),
        color: byteui::theme::color::current().body,
        enabled: true,
        msg: Message::Project(project::Message::LinkRemove { target, index }),
    }]
}

/// Project 面板共享记忆树右键菜单的原生版本。仅 macOS 编译。
#[cfg(target_os = "macos")]
pub(crate) fn project_memory_menu_items(
    kind: Option<String>,
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    let msg = match kind {
        Some(kind) => project::Message::MemoryCreateStartWithKind(kind),
        None => project::Message::MemoryCreateStart,
    };
    vec![crate::chrome::native_menu::Item::Entry {
        icon: Some(icons::IconKind::FilePlus),
        icon_color: None,
        label: dozer_panel_project::i18n::t("memory.new", "New memory", locale),
        color: byteui::theme::color::current().body,
        enabled: true,
        msg: Message::Project(msg),
    }]
}

/// `text_input_menu_popup` 的原生菜单版本,纯数据组装——密码框场景锁定
/// 剪切/复制,同旧版语义。仅 macOS 编译,非 mac 平台继续走 iced 弹层。
#[cfg(target_os = "macos")]
pub(crate) fn text_input_menu_items(
    target: &TextInputTarget,
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    use crate::chrome::native_menu::Item;
    let body = byteui::theme::color::current().body;
    let dim = byteui::theme::color::current().dim;
    let (cut_copy_color, cut_copy_enabled) = if target.secure {
        (dim, false)
    } else {
        (body, true)
    };
    vec![
        Item::Entry {
            icon: Some(icons::IconKind::Scissors),
            icon_color: None,
            label: crate::i18n::host_text("menu.cut", "Cut", locale),
            color: cut_copy_color,
            enabled: cut_copy_enabled,
            msg: Message::TextInputMenuCut,
        },
        Item::Entry {
            icon: Some(icons::IconKind::Copy),
            icon_color: None,
            label: crate::i18n::host_text("menu.copy", "Copy", locale),
            color: cut_copy_color,
            enabled: cut_copy_enabled,
            msg: Message::TextInputMenuCopy,
        },
        Item::Entry {
            icon: Some(icons::IconKind::ClipboardPaste),
            icon_color: None,
            label: crate::i18n::host_text("menu.paste", "Paste", locale),
            color: body,
            enabled: true,
            msg: Message::TextInputMenuPaste,
        },
        Item::Entry {
            icon: Some(icons::IconKind::SelectAll),
            icon_color: None,
            label: crate::i18n::host_text("menu.select_all", "Select All", locale),
            color: body,
            enabled: true,
            msg: Message::TextInputMenuSelectAll,
        },
    ]
}

/// `database_source_context_menu_popup` 的原生菜单版本,纯数据组装——数据源
/// 未展开时"刷新"置灰(同旧版 `item_locked` 语义)。仅 macOS 编译。
#[cfg(target_os = "macos")]
pub(crate) fn database_source_menu_items(
    source_id: &str,
    expanded: bool,
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    use crate::chrome::native_menu::Item;
    let dim = byteui::theme::color::current().dim;
    let id = source_id.to_string();
    vec![
        Item::entry(
            Some(icons::IconKind::RefreshCw),
            crate::i18n::host_text("menu.test_connection", "Test Connection", locale),
            Message::Database(database::Message::TestConnection(id.clone())),
        ),
        Item::entry(
            Some(icons::IconKind::Settings),
            crate::i18n::host_text("menu.edit", "Edit", locale),
            Message::Database(database::Message::EditSourceStart(id.clone())),
        ),
        Item::entry(
            Some(icons::IconKind::Trash),
            crate::i18n::host_text("menu.delete", "Delete", locale),
            Message::Database(database::Message::DeleteSourceRequest(id.clone())),
        ),
        Item::Entry {
            icon: Some(icons::IconKind::RotateCw),
            icon_color: None,
            label: crate::i18n::host_text("menu.refresh", "Refresh", locale),
            color: if expanded {
                byteui::theme::color::current().body
            } else {
                dim
            },
            enabled: expanded,
            msg: Message::Database(database::Message::SchemaRefresh(id)),
        },
    ]
}

/// `category_context_menu_popup` 的原生菜单版本,纯数据组装。仅 macOS 编译。
#[cfg(target_os = "macos")]
pub(crate) fn category_context_menu_items(
    id: Option<i64>,
    sibling_parent_id: Option<i64>,
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    use crate::chrome::native_menu::Item;
    match id {
        None => vec![Item::entry(
            Some(icons::IconKind::SquarePlus),
            crate::i18n::host_text("menu.new_category", "New Category", locale),
            Message::Todo(todo::Message::CategoryNewSibling(None)),
        )],
        Some(id) => vec![
            Item::entry(
                Some(icons::IconKind::SquarePlus),
                crate::i18n::host_text("menu.new_subcategory", "New Subcategory", locale),
                Message::Todo(todo::Message::CategoryNewChild(id)),
            ),
            Item::entry(
                Some(icons::IconKind::SquarePlus),
                crate::i18n::host_text("menu.new_sibling_category", "New Sibling Category", locale),
                Message::Todo(todo::Message::CategoryNewSibling(sibling_parent_id)),
            ),
            Item::entry(
                Some(icons::IconKind::ChevronUp),
                crate::i18n::host_text("menu.move_up", "Move Up", locale),
                Message::Todo(todo::Message::CategoryMoveSibling(
                    id,
                    dozer_core::protocol::CategoryMoveDirection::Up,
                )),
            ),
            Item::entry(
                Some(icons::IconKind::ChevronDown),
                crate::i18n::host_text("menu.move_down", "Move Down", locale),
                Message::Todo(todo::Message::CategoryMoveSibling(
                    id,
                    dozer_core::protocol::CategoryMoveDirection::Down,
                )),
            ),
            Item::entry(
                Some(icons::IconKind::Rename),
                crate::i18n::host_text("menu.rename", "Rename", locale),
                Message::Todo(todo::Message::CategoryRenameStart(id)),
            ),
            Item::entry(
                Some(icons::IconKind::Trash),
                crate::i18n::host_text("menu.delete", "Delete", locale),
                Message::Todo(todo::Message::CategoryDelete(id)),
            ),
        ],
    }
}
/// dozerd 不可用的**持久状态**原因(i18n Task 06)。存语义而非已渲染文案,切换语言
/// 时顶栏徽标随之刷新;启动失败附带的原始错误详情是诊断内容,不翻译。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DaemonUnavailable {
    /// 启动时连不上:附原始连接错误详情(可能为空)。
    StartupError(String),
    /// 设置里主动停止 dozerd。
    Stopped,
}

pub struct App {
    pub(crate) client: Client,
    pub(crate) handle: Handle,
    pub(crate) proxy: EventLoopProxy<Message>,
    /// 进程内共享的 Git 读取运行时(所有项目共用)。事件由独立任务转发成
    /// `Message::GitRuntimeEvent`。
    pub(crate) git_runtime: Option<dozer_git_runtime::GitRuntime>,
    /// 启动时**只探测一次**的客户端能力快照(硬件 + 预算 + 档位)。业务模块
    /// 一律从这里经 `shell_io()` 取用,不得再调用 sysinfo(见 `capabilities`)。
    pub(crate) capabilities: Arc<crate::capabilities::ClientCapabilities>,
    /// 安全启动(Phase C Task 7):上次启动未完成时,只恢复预览 tab 壳、
    /// 不自动加载文件。
    pub(crate) safe_startup: bool,
    /// i18n Task 04:活跃语言快照控制器(spec 2026-10-12-dozer-i18n-design
    /// §4.2/§4.3)。持有最后确认快照、连接 epoch、请求序号与显示代;跨窗口
    /// 通过本 `App` 状态广播。纯状态机、可独立测试,见 `app::locale`。
    pub(crate) locale: LocaleController,
    /// 关 tab/丢弃过期促成结果时发往 daemon 的 kill/总结请求句柄——退出前
    /// `wait_for_pending_exit_tasks` 要等它们跑完,不然请求可能因为 tokio
    /// runtime 随进程退出被中途丢弃,daemon 侧会话仍是 `alive`,下次启动
    /// 又被恢复出来。见 `ShellIo::track_exit_critical`。
    pub(crate) pending_exit_tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    /// GUI 命令轮询任务(预览 + Browser Use)读取的"当前聚焦项目 id"(0 = 无)。聚焦变化时
    /// 在每次 App::update 完成后同步。
    pub(crate) gui_command_project: Arc<std::sync::atomic::AtomicI64>,
    /// Open project ids polled for native v2 Browser Use requests (background routing).
    pub(crate) gui_command_projects: Arc<std::sync::Mutex<Vec<i64>>>,
    /// T13:轮询任务一次性启动标记(幂等)。
    pub(crate) gui_command_poll_started: Arc<std::sync::atomic::AtomicBool>,
    /// 当前终端网格尺寸,随 `PaneResized` 更新;新建 tab 时也用这份
    /// 尺寸,保证新会话从一开始就跟 pane 实际大小匹配。
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    /// SSH 面板内嵌终端的网格尺寸,与 `cols/rows`(共享终端)分开记——两个
    /// pane 几何不同,`PaneResized` 各带一份,无法互相替代。
    pub(crate) ssh_cols: u16,
    pub(crate) ssh_rows: u16,
    /// SSH 终端最近一次实测的像素大小;还没画过时为 `None`。
    pub(crate) ssh_measured: Option<(f32, f32)>,
    /// 当前终端 IME 组字预览(未提交,`Ime::Preedit` 驱动):不进 PTY,只在
    /// `term_view::draw` 里叠一层带下划线的预览文字。`Ime::Commit`/组字
    /// 取消(空 preedit)时清空。只对 `App::keyboard_term_target()` 当前
    /// 指向的那个终端 pane 生效(见两处 `term_view::view` 调用处按
    /// `focused` 决定是否传入)。
    pub(crate) term_ime_preedit: Option<String>,
    /// **持久状态**:dozerd 当前不可用的原因(`None` = 可用)。只有三种写入:
    /// 启动时连不上(`with_daemon_error`)、设置里停止 dozerd、以及"打开项目成功
    /// 即清除"。整个程序共享一份:daemon 连不连得上不是某个项目自己的状态。
    /// 由全局警示条(`chrome::global_alert`)展示。**一次性事件**(打开项目失败、
    /// 新建会话失败…)不要写这里,走 Toast。
    pub(crate) daemon_unavailable: Option<DaemonUnavailable>,
    /// 当前显示中的全局警示条,只由 `refresh_global_alert` 写。
    pub(crate) global_alert: Option<crate::chrome::global_alert::GlobalAlert>,
    /// 上次真正执行 Todo 面板磁盘轮询(`poll_todo_if_visible`)的时刻:
    /// 按 `TODO_POLL_INTERVAL` 自限速,未到点的调用直接 no-op。现在靠
    /// mtime 检查已经安全(没变化就早退,见该方法文档),这里补上限速是为了
    /// 让"周期性函数自己对被更快唤醒节奏带跑免疫"这条约定对周期性关注点
    /// (悬停动画/Todo 轮询)都显式成立,不留一个"靠巧合安全"的例外。
    pub(crate) last_todo_poll_at: std::time::Instant,
    pub(crate) last_selection: crate::last_selection::Store,
    /// 最近一次关联区计算:(任务编号, 任务)。切页签时靠它避免叠着算。
    /// 点过"暂不"的文件页签,离开它之后清掉。
    pub(crate) file_updated_dismissed: Option<crate::app::file_updated::UpdatedTab>,
    /// 右键「丢弃改动」等待确认的 (项目, 文件绝对路径)。
    pub(crate) file_discard_pending: Option<(ProjectId, PathBuf)>,
    pub(crate) detail_links_task: Option<(i64, tokio::task::JoinHandle<()>)>,
    /// 全局窗口尺寸;启动时 `layout::load()` 读盘作起始值,退出前写盘。
    /// 只存窗口尺寸——左右面板区的宽度/分割比例(**每个项目各自**的偏好)
    /// 已迁进每项目 `dims`(见 `panel_layouts`),不放在这里。
    pub(crate) shell_layout: ShellLayout,
    /// 当前活跃项目的面板区尺寸(左宽 + 四个 split)活值。切项目前经
    /// `current_panel_layout` 回填进 `PanelLayout.dims` stash,切过去由
    /// `adopt_panel_layout` 灌回来。拖拽(`ColumnDragEnd`)写回这份。
    pub(crate) dims: PanelDims,
    /// 每个项目各自的面板布局(左右视图选择 + 收起态),按项目 id 索引;
    /// 启动时从 `panel_layouts::load()` 读回,切换/改面板时写回。当前正
    /// 显示的项目的布局由 `left_view`/`right_view`/`left_collapsed`/
    /// `right_collapsed` 这几份"活值"承载,切换项目前先 `stash` 回这里、
    /// 切过去再 `adopt` 出来,别的项目那份绝不被当前项目盖掉。
    pub(crate) panel_layouts: HashMap<i64, PanelLayout>,
    /// 左面板区当前显示的配对视图(左图标栏点击切换)。
    pub(crate) left_view: PanelKind,
    /// 右面板区当前显示的配对视图(右图标栏点击切换)。
    pub(crate) right_view: PanelKind,
    /// 左面板区是否折叠(再点一次当前已激活的图标即收起)。
    pub(crate) left_collapsed: bool,
    /// 右面板区是否折叠,语义同 `left_collapsed`。
    pub(crate) right_collapsed: bool,
    /// 当前放大的内容子面板(`None`=未放大)。
    pub(crate) maximized: Option<MaximizedPane>,
    /// 左键点击落点决定的当前"聚焦"面板区,驱动 `left_zone`/`right_zone`
    /// 外边框的高亮态(见 `set_active_zone`/`zone_at_x`)。启动默认
    /// `Some(Right)`——终端处默认焦点区,终端在右面板区。
    pub(crate) active_zone: Option<ZoneSide>,
    /// 所有按钮的悬停动画状态机(顶栏 Home / 顶栏右侧 / 图标栏),key 为
    /// `HoverId`。iced 0.14 无内置动画 API,这套自驱 redraw(与光标闪烁同款)
    /// 把图标/背景颜色在 idle↔hover 间 ease-out 过渡。进度由 main.rs 的定时
    /// 唤醒经 `advance_hover_anims` 指数逼近各自 `target`(见 `HoverAnim`)。
    pub(crate) hover_anims: std::collections::HashMap<HoverId, HoverAnim>,
    /// 页签标题 tooltip 的悬停计时起点:key 复用 `HoverId`(与 `hover_anims`
    /// 同源),进入页签记 `Instant::now()`,离开即清除。悬停满
    /// `HOVER_TOOLTIP_DELAY` 后视图层据此弹出标题全称 tooltip(见
    /// `hover_tooltip_ready`)。浏览器面板的页签走自己那套 hover 状态机,
    /// 计时另存于 `browser::State::tooltip_starts`,本表只覆盖顶栏页签与
    /// 终端/预览/SSH 面板页签。
    pub(crate) hover_tooltip_starts: std::collections::HashMap<HoverId, std::time::Instant>,
    /// 图标栏拖拽换位/换栏时,每个面板按钮的动画槽位状态机——同栏重排让
    /// 让位的相邻按钮平滑滑动到新槽位,而不是瞬间跳变。key 为
    /// `PanelKind`,与 `hover_anims` 同款自驱 redraw 节奏(`advance_hover_anims`
    /// 顺带推进,见 `RailSlotAnim`)。跨栏移动的目标侧与来源侧是两条完全
    /// 不同的物理列,不追求跨列平滑滑动,该面板在新一侧直接按新槽位
    /// snap(`RailSlotAnim::retarget` 检测到侧变化即重置,不生成动画)。
    pub(crate) rail_slot_anims: std::collections::HashMap<PanelKind, rail::RailSlotAnim>,
    /// 双击顶栏空白处待处理标记,见 `Message::TopBarDoubleClick`/
    /// `take_pending_zoom_toggle`。`App` 不持有 `winit::window::Window`
    /// 句柄,真正切换最大化态由 main.rs 轮询这个标记后调用。
    pub(crate) pending_zoom_toggle: bool,
    /// 顶栏"＋新增项目"按钮的最近项目选择菜单是否打开(见
    /// `Message::ProjectAddMenuToggle`/`project_add_menu_popup`)。挂在
    /// `App` 而不是某个 `Workspace` 上——这个按钮本身就在顶栏、不属于任何
    /// 单个项目,与 `ws.agent_picker_open`(Agent 面板"＋",项目内状态)是
    /// 两个不同归属层级的同类开关。
    pub(crate) project_add_menu_open: bool,
    /// 打开菜单那一刻的光标逻辑坐标,菜单弹出锚点——"＋"按钮的 x 随已开
    /// 页签数量浮动(`project_tabs_row` 页签 `Shrink` 宽、"＋"紧跟最后一片
    /// 页签之后),没有固定 padding 能蒙对,改用 `todo::set_calendar_anchor`
    /// /`set_dispatch_anchor` 同款"记下点击时的 `App::last_cursor`"手法。
    pub(crate) project_add_menu_anchor: (f32, f32),
    /// 全局 UI 缩放(⌘/Ctrl +/-)改变后,预览/浏览器 webview 的
    /// `WebView::zoom` 也要同步——但 `App` 不持有 webview 句柄,只能
    /// 置这个标记,由 main.rs 轮询 `take_pending_preview_zoom` 后逐个
    /// 应用。新 webview 在 `sync_webview_pool` 建出来时直接按当前 scale
    /// 初始化,所以本标记只管"已存在 webview 的缩放变更"这一增量。
    pub(crate) pending_preview_zoom: bool,
    /// 当前窗口逻辑尺寸(宽,高)。由 main.rs 建窗口/`WindowEvent::Resized`
    /// 时经 `set_window_size` 写入。
    pub(crate) window_size: (f32, f32),
    /// Pause descendant loading animations while this window is inactive/minimized.
    pub(crate) animations_paused: bool,
    /// 原生菜单当前挂靠的窗口(弱引用)。主窗口事件与每个浮窗事件处理前由
    /// `window_events` 更新;浮窗销毁后 `upgrade()` 失败,迟到的菜单请求直接
    /// 返回 `None`,不会挂到别的窗口。菜单弹出期间 `upgrade` 出的 `Arc`
    /// 保证窗口至少存活到调用结束。
    #[cfg(target_os = "macos")]
    pub(crate) menu_window: Option<std::sync::Weak<iced_winit::winit::window::Window>>,
    /// 最近一次 `CursorMoved` 的光标逻辑坐标(宽,高),由 main.rs 每帧更新。
    /// Todo 日历浮层用它当弹出锚点(点日历按钮时光标就在按钮上,等价于"按钮
    /// 旁边"),镜像 `files.last_right_click` 的坐标复用套路。
    pub(crate) last_cursor: (f32, f32),
    /// 正在拖拽的分隔线;`None` 表示未在拖拽。
    pub(crate) dragging: Option<Divider>,
    /// 正在拖拽的页签(换位);`None` 表示未在拖拽页签。与 `dragging` 分隔线
    /// 互斥(一次左键拖拽只能是一件事)。
    pub(crate) tab_drag: Option<TabDrag>,
    /// 预览页签栏(控件自管拖拽)报告的"正在拖"。
    pub(crate) tab_bar_dragging: bool,
    /// 有未保存修改时挂起的关项目 / 退出,见 `app::update::unsaved`。
    pub(crate) unsaved_exit: Option<crate::app::UnsavedExit>,
    /// 未保存修改处理完毕,事件循环该退出了。
    pub(crate) quit_ready: bool,
    /// 在别处收到松手时递增,预览页签栏据此结束拖拽。
    pub(crate) tab_drag_epoch: u64,
    /// 正在进行的图标栏面板拖拽(同栏重排/跨栏移动);`None` 表示未在拖拽。
    /// 与 `tab_drag`/`dragging` 互斥(一次左键拖拽只能是一件事)。
    pub(crate) rail_drag: Option<rail::RailDrag>,
    /// Files 面板右键菜单浮层状态——见 `extensions::files::AppState`。
    pub(crate) files: files::AppState,
    /// Project 面板「项目文档 / Agent 记忆」链接行的右键菜单浮层状态,坐标
    /// 同样复用 `files.last_right_click`。
    pub(crate) project_link_menu: Option<ProjectLinkMenu>,
    /// Project 面板共享记忆树右键菜单浮层状态(非 mac iced fallback)。
    pub(crate) project_memory_menu: Option<ProjectMemoryMenu>,
    /// 预览内选区右键"发送给 Agent"浮层状态(非 mac iced fallback 用;
    /// mac 原生菜单弹完即清)。`None` 表示未打开。
    pub(crate) preview_context_menu: Option<PreviewSelectionContextMenu>,
    /// 文件历史对比弹窗状态——见 `extensions::file_history::State`。`None`
    /// 表示弹窗未打开。
    pub(crate) file_history: Option<file_history::State>,
    /// "创建项目"对话框状态——见 `extensions::project_create::State`。
    /// `None` 表示当前没开。
    pub(crate) project_create: Option<project_create::State>,
    /// 设置弹窗状态(主题 + Git 账户)——见 `extensions::settings::State`。
    /// `None` 表示当前没有内容会话;窗口生命周期以 `settings_dialog` 为准。
    pub(crate) settings: Option<settings::State>,
    /// 共享对话框控制器:唯一权威的生命周期 / 会话 / attempt 身份。
    pub(crate) settings_dialog: bytehost_settings::dialog::DialogController,
    /// 待由 winit 驱动执行的类型化原生命令。
    pending_settings_effects: Vec<bytehost_settings::dialog::DialogEffect>,
    /// 设置页 Git 请求共享的服务层提交准入。
    settings_git_admission: Arc<bytehost_git_accounts::Admission>,
    /// Todo 分类树节点右键菜单浮层状态,坐标复用 `files.last_right_click`。
    pub(crate) category_context_menu: Option<CategoryContextMenu>,
    /// 通用输入框右键菜单浮层状态(屏幕空间单例)。`TextInputMenuOpen` 时
    /// 写入、`TextInputMenuClose`/动作后清空。同一时刻最多挂一个。
    pub(crate) text_input_menu: Option<TextInputMenu>,
    /// mac 原生菜单选中剪切/复制/粘贴/全选后,要合成的 `⌘+x/c/v/a` 字符 +
    /// 目标输入 id——`native_menu::show` 同步阻塞返回时那一帧的
    /// `UserInterface` 已经不在了,main.rs 在 `dispatch` 循环之后另起一次
    /// 补上(见 `main.rs::window_event` 对应处)。非 mac 平台恒 `None`。
    pub(crate) pending_native_menu_edit_key: Option<(char, iced_widget::core::widget::Id)>,
    /// 数据库面板数据源树 header 行的右键菜单浮层状态,坐标同样复用
    /// `files.last_right_click`。
    pub(crate) database_source_menu: Option<DatabaseSourceMenu>,
    /// 待处理的"输入框右键菜单要作用的输入"焦点:载入 `TextInputMenuOpen`
    /// 携带的 `TextInputTarget.id`,由 main.rs 的 `apply_pending_focus` 在
    /// 本帧后移至该输入,供菜单的复制/粘贴作用到被右键的输入。
    pub(crate) pending_text_input_focus: Option<iced_widget::core::widget::Id>,

    /// 并行打开的项目页签:project id → 该项目的完整/占位状态。
    pub(crate) projects: HashMap<i64, WorkspaceSlot>,
    /// 页签顺序(`projects` 是 HashMap,顺序另存;Task 6 的页签栏按它渲染)。
    pub(crate) project_order: Vec<i64>,
    /// 当前聚焦的项目页签(`None`=一个项目都没打开)。
    pub(crate) active_project_id: Option<i64>,
    /// 当前顶层页面(工作区 / 首页)。默认 `Workspace`;点顶栏 Dozer 切到
    /// `Home`,打开/切换项目切回 `Workspace`。
    pub(crate) current_page: AppPage,
    /// H0 项目中心侧栏用的"最近项目"列表(D2)。与 `Workspace.recent_projects`
    /// 语义相同但字段独立——避免为了 H0 牵连项目栏"未打开项目"兜底列表那条
    /// 无关路径。`App::bootstrap()`/`Message::ProjectTabOpened` 处理函数负责
    /// 让它跟 daemon 的 `list_projects()` 结果保持同步。
    pub(crate) recent_projects: Vec<ProjectInfo>,
    /// H0"最近的文件"卡数据(D4);`Message::TopBarHome` 时异步刷新。
    pub(crate) home_recent_files: Vec<HomeRecentFile>,
    /// H0"最近的对话"卡数据(D4);语义同上。
    pub(crate) home_recent_conversations: Vec<HomeRecentConversation>,
    /// 是否已经收到过至少一次 `HomeRecentsLoaded`——区分"还在加载"与"加载完
    /// 但结果为空"，两张卡据此决定画"加载中…"还是空状态文案(spec §4)。
    pub(crate) home_recents_loaded: bool,
    /// 首页左栏当前显示哪个 pane(项目列表/Recents)。不持久化,每次
    /// `Message::TopBarHome` 进首页都重置为默认值——见
    /// `homespace::HomeLeftView`。
    pub(crate) home_left_view: homespace::HomeLeftView,
    /// 首页"项目列表" pane 已经展开的项目页数(点一次"更多..." +1)。首屏
    /// 只显示前 `PAGE_SIZE`(5)个,翻页后显示 `pages * 5` 个。不持久化,每次
    /// `Message::TopBarHome` 进首页重置回 1——与 `home_left_view` 同套
    /// "进首页即重置"语义;别的 pane(Recents)不读它。
    pub(crate) home_project_pages: usize,
    /// 首页"项目列表"搜索框已提交生效的过滤词(空串 = 不过滤)。不持久化,
    /// 与 `home_project_pages` 同套"进首页即重置"语义。
    pub(crate) home_project_search: String,
    /// 搜索框编辑态草稿——同 `todo::search_draft`,打字期间只改草稿,
    /// 回车/点搜索按钮才落成 `home_project_search`。
    pub(crate) home_project_search_draft: String,
    /// 是否持有 iced 真实焦点。**不是**应用层手动置位的镜像——每帧渲染
    /// 循环里 `CaptureHomeSearchFocus` 问一遍 iced 真相后立刻写进这里
    /// (`set_home_project_search_focused`)。
    pub(crate) home_project_search_focused: bool,
    /// 首页右栏当前显示哪个 pane(目前只有 Browser)。语义同上。
    pub(crate) home_right_view: homespace::HomeRightView,
    /// 首页全局浏览器面板状态,不挂在任何 `Workspace` 上;`view`/`update`
    /// 调用时 `project_id` 恒传 `None`(全局收藏夹作用域)。
    pub(crate) home_browser: browser::State,
    /// CEF 引擎可用性(初始化失败时面板显示不可用页 + 重试);全局一份,经 `BrowserDisplay` 给视图。
    pub(crate) browser_engine: browser::BrowserAvailability,
    /// 一次性「浏览器已升级」说明条是否还要显示(启动时检测旧 WebKit 数据且未读过;「知道了」后清零并持久化)。
    pub(crate) browser_migration_pending: bool,
    /// Git Log 面板状态——自己的 `Message`/`update`/`view`,见
    /// `extensions::git_log`。`App` 级共享、不按项目分(现状,纯重构不改,
    /// 见 `sync_git_log_to_active_project`)。
    pub(crate) git_log: git_log::State,
    /// 用量面板内容侧 Preact webview 的 Surface(固定单槽、不按项目分,
    /// 统一管理生命周期/路由/推送,见 `extensions::usage::UsageSurface`)。
    pub(crate) usage_surface: crate::extensions::usage::UsageSurface,
    /// 代码健康度内容侧 webview 的 Surface(固定单槽、不按项目分,统一管理
    /// 生命周期/路由/推送,见 `extensions::codehealth::CodeHealthSurface`)。
    pub(crate) codehealth_surface: crate::extensions::codehealth::CodeHealthSurface,
    /// 代码健康度内容侧 webview 的面板级降级状态(加载超时 → 回落原生占位)。
    /// webview 生命周期/ready/推送去重已收进 `codehealth_surface`。
    pub(crate) codehealth_webview: crate::extensions::codehealth::WebviewPushState,
    /// Git 提交详情网页的固定单槽 Surface。
    pub(crate) git_commit_surface: git_log::GitCommitSurface,
    /// Todo 内容区 webview 推送状态(App 级,固定单槽)。
    pub(crate) todo_webview: crate::extensions::todo::WebviewPushState,
    /// 群聊内容区 webview 推送状态(App 级,固定单槽)。
    pub(crate) group_chat_webview: crate::extensions::group_chat::WebviewPushState,
    pub(crate) memory_web: crate::app::MemoryWebPush,
    /// 应用面板当前要加载的地址(bytehost A4b1,见 `app_webview`)。
    pub(crate) app_views: crate::app_webview::AppViews,
    /// 已安装应用的列表轮询与每个应用面板的状态机(bytehost A4b2,见 `extensions::app_host`)。
    pub(crate) app_host: crate::extensions::app_host::State,
    /// 用户在卸载确认里选了"连数据一起删"、请求已发出但结果还没回来的应用 id(设置窗口关了也不丢)。
    pub(crate) purge_intents: std::collections::HashSet<String>,
    /// 待清除的应用 WKWebsiteDataStore(见 `app_webview::StoreRemovals`)。
    pub(crate) store_removals: crate::app_webview::StoreRemovals,
    /// 数据库面板 App 级状态(哪些驱动类型在"新增数据源"下拉里可选,
    /// 启动时读盘)——见 `extensions::database::AppState`。
    pub(crate) database: database::AppState,
    /// Footbar 系统信息条 App 级状态——跨所有项目页签共享(见
    /// `extensions::footbar::AppState`)。`spawn_sampler` 在 `new_shell`
    /// 阶段启动一个长生命周期 tokio 任务,每 1s/300s 采样一次发回
    /// `Message::Footbar(Message::Sampled)`,UI 即刻刷新。
    pub(crate) footbar: footbar::AppState,
    /// 统一 Toast 状态——App 级,跨所有项目页签共享(见 `extensions::toast`)。
    /// 渲染由 `platform::toast_overlay` 的独立原生窗口承担。
    pub(crate) toast: toast::ToastCenter,
    /// 本次运行期间的通知记录(底栏消息图标)。
    pub(crate) notifications: crate::extensions::notifications::History,
    /// 等待用户批准的 agent 操作队列(App 级;确认框只显示队首)。
    pub(crate) approvals: crate::approval::ApprovalQueue,
    /// 屏幕上的审批条正显示哪条、从何时起(批准类点击据此生效)。
    pub(crate) approval_shown: Option<crate::approval::Shown>,
    /// "扩展名 -> 外部 App"配置表(预览窗口工具栏"外部打开"按钮用),启动时
    /// `external_apps::load()` 读一次,本期没有运行时改写(见
    /// `external_apps` 模块文档)。
    pub(crate) external_apps: external_apps::ExternalAppsConfig,
}

/// 前台化一个**已经存在**的项目页签:只改"当前是哪个页签",一个槽位的内容
/// 都不碰。返回 false = 没有这个页签(调用方原地放弃)。
///
/// 这是**唯一**一条"换到另一个项目"的路。此前还有一条
/// `retarget_active_slot` 的**就地改写**路(`ProjectOpened`:把当前槽位的内容
/// 整体改写成另一个项目,先 `close_all_tabs_for_switch` 关光终端、再
/// `adopt_project`),它与设计文档 §2"只有用户显式关闭一个页签,才结束该项目
/// 下的会话"直接冲突,已随最终审查一并删除。**不要**把它请回来:打开项目一律
/// 是"新增/前台化一个页签",绝不是"把手上这个换掉"。
pub(crate) fn focus_project_tab(
    projects: &HashMap<i64, WorkspaceSlot>,
    active_project_id: &mut Option<i64>,
    id: i64,
) -> bool {
    if !projects.contains_key(&id) {
        return false;
    }
    *active_project_id = Some(id);
    true
}

/// 一个项目页签都没有、且当前不在首页时,该进首页:没有项目就不该停在"未打开任何项目"的占位文字上,
/// 首页(最近项目、打开/创建项目入口)才是此时有用的落地页。已经在首页则不重复进入——
/// `top_bar_home` 会重置首页状态并再拉一次最近项目。
pub(crate) fn should_enter_home(project_order: &[i64], page: AppPage) -> bool {
    project_order.is_empty() && page != AppPage::Home
}

/// 关掉某个页签后,焦点该落到谁身上:原位置的右邻优先,没有右邻取左邻,
/// 一个都不剩则 `None`(退回"未打开任何项目"的空外壳)。
///
/// 传入的是**删除之前**的顺序表——右邻/左邻要按被关页签的原位置算,删完
/// 再算就分不清"右邻"了。
pub(crate) fn next_active_after_close(project_order: &[i64], closed: i64) -> Option<i64> {
    let idx = project_order.iter().position(|&i| i == closed)?;
    project_order
        .get(idx + 1)
        .or_else(|| idx.checked_sub(1).and_then(|prev| project_order.get(prev)))
        .copied()
}

/// 从槽位表里摘掉一个项目页签,返回被摘掉的槽位交给调用方善后(结束会话)。
/// 只在关的正好是当前页签时才动 `active_project_id`(落到
/// [`next_active_after_close`] 给的邻居),关后台页签不打扰前台。
pub(crate) fn take_project_tab(
    projects: &mut HashMap<i64, WorkspaceSlot>,
    project_order: &mut Vec<i64>,
    active_project_id: &mut Option<i64>,
    id: i64,
) -> Option<WorkspaceSlot> {
    let slot = projects.remove(&id)?;
    // 排队等名额的 SSH 调用不该在项目关掉后还去连主机。
    crate::extensions::ssh::agent::note_config_changed();
    if *active_project_id == Some(id) {
        *active_project_id = next_active_after_close(project_order, id);
    }
    project_order.retain(|pid| *pid != id);
    Some(slot)
}

/// 按 `project_id` 取一份**已加载**的 `Workspace`,与"此刻聚焦的是哪个项目"
/// 完全无关——这就是 [`App::with_project`] 的全部路由逻辑。
///
/// 拆成自由函数是为了能 headless 单测(`App` 要 daemon 连接 + winit
/// `EventLoopProxy` 才构造得出来),与本文件其余纯逻辑一致。这条路由是多项目
/// 并行下最要紧的一条不变式,理由见 [`ProjectId`]。
pub(crate) fn loaded_workspace_mut(
    projects: &mut HashMap<i64, WorkspaceSlot>,
    project_id: ProjectId,
) -> Option<&mut Workspace> {
    match projects.get_mut(&project_id)? {
        WorkspaceSlot::Loaded(ws) => Some(ws),
        // `Stub` 从没促成过,不可能有指向它的在飞会话结果(促成期的"加载中"
        // 占位是 `Loaded`)。
        WorkspaceSlot::Stub { .. } => None,
    }
}

/// `App::host_event` 的路由结论:这条页面事件该落到哪儿。
///
/// 生产代码与单测**共用**这一个推导(`App::host_event` 只负责执行),
/// 这样测试测的是真正在跑的那条规则,而不是一个平行的包装函数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostEventRoute {
    /// 事件没有绑定项目,且是要直接交给 `App` 处理的特例(`ReviewTrace`)。
    AppLevelReviewTrace,
    /// 有绑定项目,但该项目已关闭(槽位不存在 / 仍是 `Stub`)——丢弃。
    Drop,
    /// 投给该项目的预览面板。`panel` 为 `None` 表示这类事件不走预览面板
    /// (`GitLogDiff` 走 `App` 自己的 git log 消息)。
    Project {
        project_id: ProjectId,
        panel: Option<PanelKind>,
    },
}

/// 由事件本身 + 项目槽位表推出 [`HostEventRoute`]。
pub(crate) fn host_event_route(
    event: &dozer_panel_preview::host_ipc::HostEvent,
    projects: &HashMap<i64, WorkspaceSlot>,
) -> HostEventRoute {
    use dozer_panel_preview::host_ipc::HostEvent;
    let Some(project) = event.project_id() else {
        return if matches!(event, HostEvent::ReviewTrace(_)) {
            HostEventRoute::AppLevelReviewTrace
        } else {
            HostEventRoute::Drop
        };
    };
    let project_id: ProjectId = project;
    match projects.get(&project_id) {
        Some(WorkspaceSlot::Loaded(_)) => HostEventRoute::Project {
            project_id,
            panel: match event {
                HostEvent::GitLogDiff { .. } | HostEvent::ReviewTrace(_) => None,
                _ => event.panel().map(Into::into),
            },
        },
        _ => HostEventRoute::Drop,
    }
}

/// 启动恢复的纯逻辑:把盘上记的"上次开着哪些页签"(`open_projects.json`)与
/// daemon 现在还认识的项目列表对一遍,给出该恢复成页签的项目顺序表 + 该聚焦
/// 哪一个。
///
/// 规则(设计文档 §5):
/// - daemon 已经不认识的 id 直接跳过——项目可能在上次退出后被删了,给它开个
///   点不动的空页签只会碍事;
/// - 盘上出现重复 id(理论上不该有,但文件是用户可编辑的普通 JSON)去重,
///   否则 `project_order` 会带出两个指向同一个槽位的页签;
/// - 一个都没恢复出来(首次启动/文件缺失/项目全被删)回落到 `known` 的第一个
///   ——`list_projects()` 按 `last_active_ms` 倒序,第一个就是最近用过的那个,
///   保持"打开 app 就能干活"的既有行为;
/// - 聚焦项:记着的那个若已不在恢复出的页签集合里,回落到第一个页签。
///
/// 抽成自由函数是为了能 headless 单测(`App` 要有 daemon 连接 + winit
/// `EventLoopProxy` 才构造得出来),与本文件其余纯逻辑的处理一致。
pub(crate) fn restore_open_tabs(
    known: &[ProjectInfo],
    state: &open_projects::OpenProjectsState,
) -> (Vec<i64>, Option<i64>) {
    let mut order: Vec<i64> = Vec::new();
    for id in &state.project_ids {
        if !known.iter().any(|p| p.id == *id) {
            continue;
        }
        if order.contains(id) {
            continue;
        }
        order.push(*id);
    }
    if order.is_empty()
        && let Some(p) = known.first()
    {
        order.push(p.id);
    }
    let active = state
        .active_project_id
        .filter(|id| order.contains(id))
        .or_else(|| order.first().copied());
    (order, active)
}

/// 项目信息面板切入时的 README 保障(纯函数,方便单测):保证项目根目录有
/// 一份可读的 `README.md`。已有就**原样保留不重写**(返回其路径);没有则
/// 用项目名当一级标题、`.dozer/description.md` 的描述(`load_description`,
/// 无描述则省略)生成一份再返回路径。
///
/// 只有 README 最终存在且可读时才返回 `Some(readme 路径)`;创建失败(目录
/// 不可写等)返回 `None`——绝不拿一个空文件或半截文件去占预览,也绝不让面
/// 板切入失败。
///
/// 描述固定读磁盘权威来源,不用 `WorkspaceState.description` 缓存字段——
/// 那可能滞后于磁盘,而 README 一旦生成就固化,必须用写入时的真实描述。
pub(crate) fn ensure_project_readme(
    repo: &std::path::Path,
    name: &str,
) -> Option<std::path::PathBuf> {
    let readme = repo.join("README.md");
    if !readme.exists() {
        let description = crate::project_meta::load_description(repo);
        let mut content = format!("# {}\n\n", name);
        if let Some(desc) = description {
            content.push_str(&desc);
            content.push('\n');
        }
        std::fs::write(&readme, content).ok()?;
    }
    // 已存在 → 跳过写入原样返回;刚生成 → 写入成功才走到这。最终都以"文件
    // 确实可读"为准——存在但读不了(如权限)就回 `None`,不拿去打开。
    if std::fs::read_to_string(&readme).is_ok() {
        Some(readme)
    } else {
        None
    }
}

/// `ws.preview`(Files)与 `ws.project_preview`(Project)是两个独立
/// `PreviewPane`,各自 `next_id` 从 0 起数——两者的 webview 一旦同时
/// 进同一个 `webviews` 池(`Files` 在左栏、`Project` 在右栏同时活跃时
/// 就会发生),原始 id 会撞(两边都可能是 0/1/2...)。给 `Project` 那
/// 一侧的 id 统一加这个偏移,`ws.preview` 侧不动——量级远超真实 tab
/// 数(几十个封顶),不会反向撞回 `ws.preview` 的 id 区间。main.rs 里
/// 任何按 id 反查 `ws.project_preview` webview(`active_preview_webview_id`
/// 的 Project 分支)都要用同一个偏移量加/减,两处不同步会导致查错池。
pub(crate) const PROJECT_PREVIEW_ID_OFFSET: usize = 1_000_000;

/// `Conversations` 面板的审阅 webview 只有唯一一份内容,不需要 Files/
/// Project 那种按 tab id 分池——固定用这一个 id(经 `review_webview_spec`
/// 的 `id: 0` 加这个偏移得到),与另两个偏移空间(`0` 起、`PROJECT_
/// PREVIEW_ID_OFFSET` 起)互不相撞。
pub(crate) const CONVERSATION_REVIEW_ID_OFFSET: usize = 2_000_000;

/// Git 提交详情网页的固定单槽位 id(接在既有偏移序列之后)。
pub(crate) const GIT_COMMIT_CONTENT_ID_OFFSET: usize = 9_000_000;
/// 用量面板内容侧 Preact webview 的固定槽 id(继承既有 1_000_000 递增序列,
/// 固定单槽、不按项目分)。
pub(crate) const USAGE_CONTENT_ID_OFFSET: usize = 4_000_000;
/// 代码健康度面板内容侧 Preact webview 的固定槽 id(继承 1_000_000 递增序列)。
pub(crate) const CODEHEALTH_CONTENT_ID_OFFSET: usize = 5_000_000;
/// Todo 面板内容区 webview 的固定槽位 ID(接在 `CODEHEALTH_CONTENT_ID_OFFSET` 之后,
/// 避免与其它偏移冲突)。
pub(crate) const TODO_CONTENT_ID_OFFSET: usize = 6_000_000;
/// 群聊面板 webview 的固定单槽位 ID(接在 `TODO_CONTENT_ID_OFFSET` 之后,避免与其它
/// 偏移冲突)。
pub(crate) const GROUP_CHAT_CONTENT_ID_OFFSET: usize = 7_000_000;
/// 应用面板 webview 的 id 段:`APP_CONTENT_ID_OFFSET + 槽号`(`AppSlot::index`,最多 65536 个)。
/// 记忆详情网页的固定单槽位 ID。
pub(crate) const MEMORY_CONTENT_ID_OFFSET: usize = 10_000_000;
pub(crate) const APP_CONTENT_ID_OFFSET: usize = 8_000_000;

/// `wait_for_pending_exit_tasks` 允许在飞的关 tab 收尾请求跑完的总预算。
/// 本地 UDS 往返通常亚毫秒级,留 2 秒是给 daemon 偶尔卡顿的余量,而不是
/// 期望真正用满——超时后放弃等待,不能让退出被一个卡死的 daemon 拖住。
const EXIT_TASK_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

/// `App::wait_for_pending_exit_tasks` 的核心逻辑,拆成独立函数以便不依赖
/// `ShellIo`/`EventLoopProxy`(单测环境构造不出真实 winit 事件循环)直接
/// 测试:一批 spawn 任务在预算内全部跑完就正常返回,超预算就放弃等待
/// 并打日志,但**不会**无限期挂住调用方。
async fn join_pending_exit_tasks(
    tasks: Vec<tokio::task::JoinHandle<()>>,
    budget: std::time::Duration,
) {
    let joined = futures::future::join_all(tasks);
    if tokio::time::timeout(budget, joined).await.is_err() {
        dozer_core::log_warn!(LOG, "退出前等待关 tab 的收尾请求超时,放弃等待");
    }
}

/// 项目显示名:优先取已打开页签里的名字,没打开的项目查全部项目列表
/// (首页浏览器的收藏夹分组要给未打开的项目命名)。
fn project_name_in(
    open: &HashMap<i64, WorkspaceSlot>,
    known: &[ProjectInfo],
    project_id: i64,
) -> Option<String> {
    match open.get(&project_id) {
        Some(WorkspaceSlot::Loaded(ws)) => ws.project.as_ref().map(|p| p.name.clone()),
        Some(WorkspaceSlot::Stub { info, .. }) => Some(info.name.clone()),
        None => None,
    }
    .or_else(|| {
        known
            .iter()
            .find(|p| p.id == project_id)
            .map(|p| p.name.clone())
    })
}

/// 某个面板是否在左栏或右栏"正被看着":在某一侧显示、该侧未收起,且没有被
/// 另一侧的放大态盖住(轮询/动画唤醒用)。
pub(in crate::app) fn panel_visible_on_sides(
    left_view: PanelKind,
    left_collapsed: bool,
    right_view: PanelKind,
    right_collapsed: bool,
    maximized: Option<MaximizedPane>,
    kind: PanelKind,
) -> bool {
    let left = left_view == kind && !left_collapsed;
    let right = right_view == kind && !right_collapsed;
    match maximized {
        Some(MaximizedPane::Left) => left,
        Some(MaximizedPane::Right) => right,
        None => left || right,
    }
}

impl App {
    /// 启动序列成功路径:建好外壳态,再把上次退出时开着的**整份**项目页签
    /// 集合恢复出来。
    ///
    /// 恢复策略是"页签全恢复、内容懒加载"(设计文档 §2/§5):
    /// `open_projects.json` 里记着的每个项目都落一个 `Stub` 槽位——这一步不发
    /// 起任何网络请求,只是把页签栏画全,所以开着十个项目也不会拖慢启动;
    /// 只有上次聚焦的那一个立刻 `Workspace::bootstrap` 出完整状态(会话重挂/
    /// 文件树/git/对话),其余留在 `Stub`,用户点开时才由
    /// [`App::ensure_loaded`] 促成。
    ///
    /// 聚焦的那个这里**直接 `await`**、不走 `ensure_loaded` 的异步路径:窗口
    /// 还没建出来,此刻多等一个 UDS 往返不占用任何 UI 线程,换来的是第一帧
    /// 就是完整界面,而不是先闪一下空的"加载中"再补内容。
    ///
    /// 除了 `list_projects()`,这里还多做一次 `list()`(全量会话快照):`Stub`
    /// 页签靠它算出各自的后台活动指示点(见 [`stub_activity`])。一次协议往返
    /// 换"重启后后台页签的状态点不是空白",而且**不促成**任何 `Workspace`,
    /// 懒加载策略原样保留。
    pub async fn bootstrap(
        client: Client,
        handle: Handle,
        proxy: EventLoopProxy<Message>,
        capabilities: Arc<crate::capabilities::ClientCapabilities>,
        safe_startup: bool,
    ) -> Self {
        let mut app = Self::new_shell(client, handle, proxy, None, capabilities, safe_startup);
        // i18n Task 04:建立初始显示值(缓存/系统)并立即向 daemon 拉一次权威快照。
        app.locale_startup();
        let io = app.shell_io();
        // daemon 不再记"活跃项目"(P2a Task 1-3 删掉了这个概念),开着哪些
        // 项目改由 GUI 侧的 open_projects.json 记(Task 4/6 写,这里读回)。
        let known = io.client.list_projects().await.unwrap_or_default();
        app.recent_projects = known.clone();
        let sessions = io.client.list().await.unwrap_or_default();
        let saved = open_projects::load();
        let (order, active) = restore_open_tabs(&known, &saved);
        for id in &order {
            let Some(info) = known.iter().find(|p| p.id == *id) else {
                continue; // restore_open_tabs 已过滤,这里只是让类型收敛
            };
            app.projects.insert(
                *id,
                WorkspaceSlot::Stub {
                    info: info.clone(),
                    activity: stub_activity(&sessions, *id),
                },
            );
        }
        let pruned = order != saved.project_ids || active != saved.active_project_id;
        app.project_order = order;
        app.active_project_id = active;
        app.sync_gui_command_project();
        // 启动恢复出的活跃项目,把它的面板布局换上来(没存过就退化成默认)。
        if let Some(id) = active {
            app.adopt_panel_layout(id);
        }
        if let Some(id) = active
            && let Some(WorkspaceSlot::Stub { info, .. }) = app.projects.get(&id)
        {
            let ws = Workspace::bootstrap(&io, info.clone()).await;
            app.projects.insert(id, WorkspaceSlot::Loaded(Box::new(ws)));
        }
        // `restore_open_tabs` 会剔掉 daemon 已经不认识的 id、去重、必要时回落
        // 到最近项目——这些都是对盘上那份记录的修正,不写回去的话每次启动都要
        // 重算一遍,而且下次崩在写盘之前时盘上还是那份脏数据。
        if pruned {
            app.persist_open_projects();
        }
        app.sync_git_active();
        app.enter_home_if_no_projects();
        app
    }

    /// daemon 连接失败（自动拉起 + 重试后仍不可用）时的降级构造：不做任何
    /// 会话/项目恢复，只记下错误文案，交给 `view()` 画 RED 文案。
    ///
    /// 这是旧 `Workspace::with_daemon_error` 的正确归宿——"daemon 连不上"
    /// 是整个程序共享的状态（`daemon_unavailable` 现在长在 `App` 上），从来就不是
    /// 某一个项目自己的状态。
    pub fn with_daemon_error(
        client: Client,
        handle: Handle,
        proxy: EventLoopProxy<Message>,
        message: String,
        capabilities: Arc<crate::capabilities::ClientCapabilities>,
        safe_startup: bool,
    ) -> Self {
        let mut app = Self::new_shell(
            client,
            handle,
            proxy,
            Some(DaemonUnavailable::StartupError(message)),
            capabilities,
            safe_startup,
        );
        // daemon 不可用:只建立初始显示值(缓存/系统临时),不发起读取。
        if let Some(cached) = crate::locale_cache::load() {
            app.locale.adopt_initial(cached, SnapshotSource::Cached);
        } else {
            let mut temp = dozer_model::LocaleSnapshot::default_snapshot();
            temp.active_locale =
                dozer_model::Locale(crate::platform::locale::system_supported_locale().to_string());
            app.locale
                .adopt_initial(temp, SnapshotSource::SystemTemporary);
        }
        // daemon 连不上时同样没有任何项目:落到首页(daemon 状态由顶栏徽标展示)。
        app.enter_home_if_no_projects();
        app
    }
    /// 两个构造函数共用的"只有外壳、一个项目都没打开"的起点。
    pub(crate) fn new_shell(
        client: Client,
        handle: Handle,
        proxy: EventLoopProxy<Message>,
        daemon_unavailable: Option<DaemonUnavailable>,
        capabilities: Arc<crate::capabilities::ClientCapabilities>,
        safe_startup: bool,
    ) -> Self {
        let shell_layout = layout::load();
        let panel_layouts = panel_layouts::load();
        let mut shell = Self {
            client,
            handle,
            proxy,
            git_runtime: None,
            capabilities,
            safe_startup,
            locale: LocaleController::new(),
            pending_exit_tasks: Arc::new(Mutex::new(Vec::new())),
            gui_command_project: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            gui_command_projects: Arc::new(std::sync::Mutex::new(Vec::new())),
            gui_command_poll_started: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
            ssh_cols: DEFAULT_COLS,
            ssh_rows: DEFAULT_ROWS,
            ssh_measured: None,
            term_ime_preedit: None,
            daemon_unavailable,
            global_alert: None,
            last_todo_poll_at: std::time::Instant::now(),
            last_selection: crate::last_selection::Store::load(),
            file_updated_dismissed: None,
            file_discard_pending: None,
            detail_links_task: None,
            left_view: PanelLayout::default().left_view,
            right_view: PanelLayout::default().right_view,
            left_collapsed: PanelLayout::default().left_collapsed,
            right_collapsed: PanelLayout::default().right_collapsed,
            shell_layout,
            dims: PanelDims::default(),
            panel_layouts,
            maximized: None,
            active_zone: Some(ZoneSide::Right),
            hover_anims: std::collections::HashMap::new(),
            hover_tooltip_starts: std::collections::HashMap::new(),
            rail_slot_anims: std::collections::HashMap::new(),
            pending_zoom_toggle: false,
            project_add_menu_open: false,
            project_add_menu_anchor: (0.0, 0.0),
            pending_preview_zoom: false,
            window_size: byteui::theme::geometry::initial_window_size(),
            animations_paused: false,
            #[cfg(target_os = "macos")]
            menu_window: None,
            last_cursor: (0.0, 0.0),
            dragging: None,
            tab_drag: None,
            tab_bar_dragging: false,
            unsaved_exit: None,
            quit_ready: false,
            tab_drag_epoch: 0,
            rail_drag: None,
            files: files::AppState::default(),
            project_link_menu: None,
            project_memory_menu: None,
            preview_context_menu: None,
            file_history: None,
            project_create: None,
            settings: None,
            settings_dialog: bytehost_settings::dialog::DialogController::new(
                1,
                bytehost_settings::dialog::DialogKind::Settings,
            ),
            pending_settings_effects: Vec::new(),
            settings_git_admission: Arc::new(bytehost_git_accounts::Admission::new()),
            category_context_menu: None,
            text_input_menu: None,
            database_source_menu: None,
            pending_text_input_focus: None,
            pending_native_menu_edit_key: None,
            projects: HashMap::new(),
            project_order: Vec::new(),
            active_project_id: None,
            current_page: AppPage::Workspace,
            recent_projects: Vec::new(),
            home_recent_files: Vec::new(),
            home_recent_conversations: Vec::new(),
            home_recents_loaded: false,
            home_left_view: homespace::HomeLeftView::default(),
            home_project_pages: 1,
            home_project_search: String::new(),
            home_project_search_draft: String::new(),
            home_project_search_focused: false,
            home_right_view: homespace::HomeRightView::default(),
            home_browser: browser::State::with_initial_url("https://byteboy.ai"),
            browser_engine: browser::BrowserAvailability::Ready,
            browser_migration_pending: Self::detect_browser_migration_pending(),
            git_log: git_log::State::default(),
            usage_surface: crate::extensions::usage::UsageSurface::new(
                USAGE_CONTENT_ID_OFFSET as u32,
                crate::preview::dispatch_script,
            ),
            codehealth_surface: crate::extensions::codehealth::CodeHealthSurface::new(),
            codehealth_webview: crate::extensions::codehealth::WebviewPushState::default(),
            git_commit_surface: git_log::GitCommitSurface::new(),
            todo_webview: crate::extensions::todo::WebviewPushState::default(),
            group_chat_webview: crate::extensions::group_chat::WebviewPushState::default(),
            memory_web: Default::default(),
            app_views: crate::app_webview::AppViews::default(),
            app_host: crate::extensions::app_host::State::default(),
            purge_intents: Default::default(),
            store_removals: Default::default(),
            database: database::AppState::load(),
            footbar: footbar::AppState::default(),
            toast: toast::ToastCenter::default(),
            notifications: Default::default(),
            approvals: Default::default(),
            approval_shown: None,
            external_apps: external_apps::load(),
        };
        // 必须在第一次 `shell_io()` 之前就绪:new_shell 自己的 footbar/poller 会取它。
        shell.start_git_runtime();
        // 启动就连不上 dozerd 时,首帧就要有警示条(不等第一条消息)。
        shell.refresh_global_alert();
        // 启动 footbar 采样任务(fire-and-forget):runtime drop 时任务自然取消。
        let io = shell.shell_io();
        footbar::spawn_sampler(&io);
        // 首页全局浏览器没有「打开项目」那一步,收藏夹要在这里自己拉。
        shell.refresh_home_bookmarks();
        crate::workspace::spawn_gui_command_poller(
            &io,
            shell.gui_command_project.clone(),
            shell.gui_command_projects.clone(),
            shell.gui_command_poll_started.clone(),
        );
        shell
    }

    /// 外壳侧共享句柄的快照,交给项目态方法发起异步 IO(见 [`ShellIo`])。
    /// 同 [`ShellIo::panel_io`],直接从 `App` 取。
    pub(crate) fn panel_io<M: Send + 'static>(
        &self,
        wrap: fn(M) -> Message,
    ) -> crate::panel_host::PanelIo<M> {
        self.shell_io().panel_io(wrap)
    }

    /// 建立进程内共享 GitRuntime 与事件转发任务(幂等)。必须在 tokio runtime
    /// 内调用;两个启动构造函数各调一次。
    pub(crate) fn start_git_runtime(&mut self) {
        if self.git_runtime.is_some() {
            return;
        }
        let (runtime, mut events) =
            dozer_git_runtime::GitRuntime::start(dozer_git_runtime::RuntimeConfig::default());
        self.git_runtime = Some(runtime);
        let proxy = self.proxy.clone();
        self.handle.spawn(async move {
            while let Some(event) = events.next().await {
                if proxy.send_event(Message::GitRuntimeEvent(event)).is_err() {
                    break;
                }
            }
        });
    }

    /// 把“当前聚焦项目”同步给 runtime:活动项目优先拿读取名额并参与 60s 重验,
    /// 后台项目只保留监听。
    pub(crate) fn sync_git_active(&self) {
        let Some(runtime) = &self.git_runtime else {
            return;
        };
        for (id, slot) in &self.projects {
            if let WorkspaceSlot::Loaded(ws) = slot
                && let Some(token) = &ws.git_token
            {
                runtime.set_active(token, Some(*id) == self.active_project_id);
            }
        }
    }

    pub(crate) fn shell_io(&self) -> ShellIo {
        ShellIo {
            client: self.client.clone(),
            handle: self.handle.clone(),
            proxy: self.proxy.clone(),
            git_runtime: self
                .git_runtime
                .as_ref()
                .expect("git runtime must be started before shell_io")
                .clone(),
            capabilities: self.capabilities.clone(),
            safe_startup: self.safe_startup,
            cols: self.cols,
            rows: self.rows,
            pending_exit_tasks: self.pending_exit_tasks.clone(),
        }
    }

    /// 按 `active_project_id` 取当前项目的 `Workspace` 只读引用；`Stub`
    /// 态和"没有任何页签"都返回 `None`（只读场景不促成加载）。
    pub fn active_workspace(&self) -> Option<&Workspace> {
        let id = self.active_project_id?;
        match self.projects.get(&id)? {
            WorkspaceSlot::Loaded(ws) => Some(ws),
            WorkspaceSlot::Stub { .. } => None,
        }
    }

    /// 外部 OS 文件拖拽命中测试：窗口坐标 (x, y) 在**当前**左侧是否落在
    /// 文件树某一行上，返回该行的落点结果(见 `files::DropHit` 文档:命中
    /// 文件行时 `target` 会退到其父目录)。main.rs 在 winit 原生事件层的
    /// `CursorMoved`/`DroppedFile` 上调用它——只要不在文件树上就返回
    /// `None`（此时拖入按现状落给终端）。
    ///
    /// 不做任何像素布局复制：文件树列的矩形由 [`left_list_pane_bounds_for`]
    /// 按 `content_pane_bounds_for` 同源的谱系换算，可见行集合从当前项目
    /// `WorkspaceState` 现取现算，二者与渲染侧 `files::view` 同源。
    pub fn files_drop_target(
        &self,
        window_w: f32,
        window_h: f32,
        x: f32,
        y: f32,
    ) -> Option<files::DropHit> {
        let side = self
            .shell_state()
            .layout
            .rail_layout
            .side_of(PanelKind::Files);
        let kind = match side {
            Side::Left => self.left_view,
            Side::Right => self.right_view,
        };
        let collapsed = match side {
            Side::Left => self.left_collapsed,
            Side::Right => self.right_collapsed,
        };
        if collapsed || kind != PanelKind::Files {
            return None;
        }
        let ws = self.active_workspace()?;
        let bounds = webview_geometry::left_list_pane_bounds_for(
            side,
            window_w,
            window_h,
            &self.shell_state(),
        );
        let rows = ws.files.visible_tree_rows();
        let scroll = ws.files.tree_scroll();
        let hit = files::tree_drop_target(x, y, bounds, scroll, &rows);
        dozer_core::log_info!(
            LOG,
            x,
            y,
            window_w,
            window_h,
            ?side,
            ?bounds,
            scroll,
            row_count = rows.len(),
            ?hit,
            "file_drag: files_drop_target hit-test"
        );
        hit
    }

    /// 拖拽(外部 OS 拖入/内部树拖拽共用)悬停命中一个仍处于折叠态的目录时
    /// 调用:不立即展开,武装 `files::DRAG_HOVER_EXPAND_DELAY` 计时——真正
    /// 展开推迟到 `advance_drag_hover_expand` 满时才做,见 `WorkspaceState::
    /// drag_expand_pending` 文档(立即展开会让拖着划过沿途目录疯狂跳动
    /// 布局,2026-09 用户实测反馈)。已展开(或查不到该行,当已展开处理)
    /// 直接清空计时。
    pub fn arm_drag_hover_expand(&mut self, dir: &std::path::Path) {
        let Some(ws) = self.active_workspace() else {
            return;
        };
        let already_expanded = ws
            .files
            .visible_tree_rows()
            .iter()
            .find(|r| r.path == dir)
            .is_none_or(|r| r.expanded);
        let Some(ws) = self.active_workspace_mut() else {
            return;
        };
        ws.files
            .arm_drag_expand(dir.to_path_buf(), already_expanded);
    }

    /// 悬停离开文件树、拖拽收尾/取消时调用:清空展开计时,不留残留状态。
    pub fn clear_drag_hover_expand(&mut self) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.files.clear_drag_expand();
        }
    }

    /// `about_to_wait`/`ResumeTimeReached` 每次唤醒都调:当前项目悬停中的
    /// 目录若已计满 `DRAG_HOVER_EXPAND_DELAY`,发 `Message::Toggle` 真正
    /// 展开并清空计时;未满或没有悬停中的目录都是 no-op。
    pub fn advance_drag_hover_expand(&mut self) {
        let Some(dir) = self
            .active_workspace()
            .and_then(|ws| ws.files.drag_expand_ready())
        else {
            return;
        };
        self.update(Message::Files(files::Message::Toggle(dir)));
        if let Some(ws) = self.active_workspace_mut() {
            ws.files.clear_drag_expand();
        }
    }

    /// 距当前项目的展开计时满 1s 的剩余时间,`about_to_wait` 据此排精确
    /// 唤醒(同 `next_tooltip_wake` 手法)。没有悬停中的目录时返回 `None`。
    pub fn next_drag_hover_expand_wake(&self) -> Option<std::time::Duration> {
        self.active_workspace()
            .and_then(|ws| ws.files.next_drag_expand_wake())
    }

    /// 同上，可变引用版本；如果对应槽位是 `Stub`，就地促成 `Loaded`
    /// （拉取该项目的完整状态）后再返回引用。
    pub fn active_workspace_mut(&mut self) -> Option<&mut Workspace> {
        let id = self.active_project_id?;
        self.ensure_loaded(id);
        match self.projects.get_mut(&id)? {
            WorkspaceSlot::Loaded(ws) => Some(ws),
            WorkspaceSlot::Stub { .. } => None,
        }
    }

    /// 这些 webview 实例已销毁:告诉持有对应页签的预览面板(任何已载入项目,
    /// 整池清空时丢掉的是上一个项目的页面)。
    pub(crate) fn forget_preview_hosts(&mut self, dropped: &std::collections::HashSet<usize>) {
        if dropped.is_empty() {
            return;
        }
        for (project_id, slot) in &mut self.projects {
            let WorkspaceSlot::Loaded(ws) = slot else {
                continue;
            };
            for kind in [PanelKind::Files, PanelKind::Project] {
                ws.preview_pane_mut(kind)
                    .forget_editor_hosts(dropped, *project_id, kind.into());
            }
        }
    }

    /// 构建本帧待注入 CodeMirror editor webview 的脚本清单 `(webview_id, js)`。
    /// 只对确实走 CodeMirror(`uses_codemirror`)的 tab 生成;命令带上 Rust
    /// 可信 binding 与 tab 当前镜像 revision,注入 `window.__dozer.dispatch`。
    pub fn take_preview_editor_scripts(
        &mut self,
        kind: PanelKind,
        available_webview_ids: &std::collections::HashSet<usize>,
    ) -> Vec<(usize, String)> {
        self.take_preview_host_scripts(kind, available_webview_ids)
    }

    /// 会话详情页面是否需要原地重取数据(总结生成完等)。
    pub(crate) fn take_review_refresh(&mut self) -> bool {
        self.active_workspace_mut()
            .is_some_and(|ws| ws.conversations.take_review_refresh())
    }

    /// 构建本帧待注入 Tabular webview host 的脚本清单,同
    /// `take_preview_editor_scripts` 的节奏。
    pub fn take_preview_tabular_scripts(
        &mut self,
        kind: PanelKind,
        available_webview_ids: &std::collections::HashSet<usize>,
    ) -> Vec<(usize, String)> {
        self.take_preview_host_scripts(kind, available_webview_ids)
    }

    /// 构建本帧待注入 PlantUML viewer host 的脚本清单,同
    /// `take_preview_tabular_scripts` 的节奏。
    pub fn take_preview_plantuml_scripts(
        &mut self,
        kind: PanelKind,
        available_webview_ids: &std::collections::HashSet<usize>,
    ) -> Vec<(usize, String)> {
        self.take_preview_host_scripts(kind, available_webview_ids)
    }

    /// P4:三条 host 命令队列的取出/编码已搬进 `dozer-panel-preview`
    /// (`PreviewPane::take_host_scripts`),产品只负责 `eval`。
    fn take_preview_host_scripts(
        &mut self,
        kind: PanelKind,
        available_webview_ids: &std::collections::HashSet<usize>,
    ) -> Vec<(usize, String)> {
        let Some(ws) = self.active_workspace_mut() else {
            return Vec::new();
        };
        let Some(project_id) = ws.project.as_ref().map(|p| p.id) else {
            return Vec::new();
        };
        ws.preview_pane_mut(kind)
            .take_host_scripts(available_webview_ids, project_id, kind.into())
    }

    /// Git 提交详情网页的待下发推送。Surface 逐帧驱动生命周期与去重;
    /// 面板状态(选中提交/详情/展开/全文视图)与"内嵌/并排"偏好都并入载荷。
    pub fn take_git_commit_content_script(
        &mut self,
        available_webview_ids: &std::collections::HashSet<usize>,
        replaced_webview_ids: &std::collections::HashSet<usize>,
    ) -> Vec<(usize, String)> {
        let webview_id = GIT_COMMIT_CONTENT_ID_OFFSET;
        self.git_commit_surface.observe_instance(
            available_webview_ids.contains(&webview_id),
            replaced_webview_ids.contains(&webview_id),
        );
        if !available_webview_ids.contains(&webview_id) {
            return Vec::new();
        }
        let payload = {
            let locale = self.locale.active_locale();
            git_log::view_payload(&self.git_log, self.shell_layout.git_diff_mode, locale)
        };
        let stamp = self.locale_stamp();
        self.git_commit_surface
            .set_desired(dozer_model::Stamped::new(stamp, payload));
        match self.git_commit_surface.take_pending_script() {
            Some(pair) => vec![pair],
            None => Vec::new(),
        }
    }

    /// 用量面板内容侧待下发推送:每帧轮询"当前该显示什么"(`current_view_
    /// payload`)与"上次真正送达的是什么"(`usage_webview.pending_push`)是否
    /// 一致,不一致且 webview 已 ready 才组 envelope。与 `take_git_log_diff_
    /// script` 同一节奏(`window_events.rs::apply_pending_editor_commands`
    /// 消费,见 Task 16),但判定逻辑是"声明式比较当前值"而非"事件驱动",因为
    /// 这个 webview 固定单槽、不按项目分——项目切换、agent 筛选切换都统一
    /// 走"这一帧算出来的 desired 和上次不一样就推"这一条路径,不需要分别处理
    /// 每种触发源。
    pub fn take_usage_content_script(
        &mut self,
        available_webview_ids: &std::collections::HashSet<usize>,
        replaced_webview_ids: &std::collections::HashSet<usize>,
    ) -> Vec<(usize, String)> {
        let webview_id = USAGE_CONTENT_ID_OFFSET;
        // 原生实例是否在池中 → 驱动 Surface 生命周期(进池:Created/新实例;
        // 离池:Destroyed 并递增代数,旧实例在途 IPC 从此被路由层判过期)。
        // `replaced` 捕获"同帧销毁+重建"(槽号不变但原生实例已换):必须开
        // 新代数,旧实例的 ready/已送达状态不得继承。
        self.usage_surface.observe_instance(
            available_webview_ids.contains(&webview_id),
            replaced_webview_ids.contains(&webview_id),
        );
        let Some(ws) = self.active_workspace() else {
            return Vec::new();
        };
        if ws.usage.loading() {
            // 统计中(math_curve 动画)不推——原生 iced 继续播动画。
            return Vec::new();
        }
        let desired = crate::extensions::usage::current_view_payload(&ws.usage);
        let stamp = self.locale_stamp();
        self.usage_surface
            .set_desired(dozer_model::Stamped::new(stamp, desired));
        match self.usage_surface.take_pending_script() {
            Some(pair) => vec![pair],
            None => Vec::new(),
        }
    }

    /// 代码健康度内容侧待下发推送。Surface 逐帧驱动生命周期与去重;面板级
    /// 加载超时判定(`observe_availability`)与失败早退(回落原生占位)留在本层。
    /// 已失败(`failed`)时不推送——原生占位页接管。
    pub fn take_codehealth_content_script(
        &mut self,
        available_webview_ids: &std::collections::HashSet<usize>,
        replaced_webview_ids: &std::collections::HashSet<usize>,
        now: std::time::Instant,
    ) -> Vec<(usize, String)> {
        let webview_id = CODEHEALTH_CONTENT_ID_OFFSET;
        // 原生实例是否在池中 → 驱动 Surface 生命周期(进池:Created/新实例;
        // 离池:Destroyed 并递增代数;同帧销毁+重建由 replaced 显式告知)。
        self.codehealth_surface.observe_instance(
            available_webview_ids.contains(&webview_id),
            replaced_webview_ids.contains(&webview_id),
        );
        self.codehealth_webview.observe_availability(
            available_webview_ids.contains(&webview_id),
            self.codehealth_surface.is_ready(),
            now,
        );
        if !available_webview_ids.contains(&webview_id)
            || self.codehealth_webview.failed().is_some()
        {
            return Vec::new();
        }
        let Some(ws) = self.active_workspace() else {
            return Vec::new();
        };
        let desired = crate::extensions::codehealth::current_view_payload(&ws.codehealth);
        let stamp = self.locale_stamp();
        self.codehealth_surface
            .set_desired(dozer_model::Stamped::new(stamp, desired));
        match self.codehealth_surface.take_pending_script() {
            Some(pair) => vec![pair],
            None => Vec::new(),
        }
    }

    /// Todo 内容区待下发推送。声明式:每帧比较"当前该显示什么"
    /// (`current_view_payload`)与"上次送达的"(`todo_webview.pending_push`),
    /// 同时驱动加载超时判定。已失败时不推送——原生占位页接管。
    pub fn take_todo_content_script(
        &mut self,
        available_webview_ids: &std::collections::HashSet<usize>,
        now: std::time::Instant,
    ) -> Vec<(usize, String)> {
        let webview_id = TODO_CONTENT_ID_OFFSET;
        self.todo_webview
            .observe_availability(available_webview_ids.contains(&webview_id), now);
        if !available_webview_ids.contains(&webview_id) || self.todo_webview.failed().is_some() {
            return Vec::new();
        }
        let Some(project_id) = self.active_project_id else {
            return Vec::new();
        };
        let Some(ws) = self.active_workspace() else {
            return Vec::new();
        };
        let desired = crate::extensions::todo::current_view_payload(
            &ws.todo,
            &|sid: &str| {
                ws.tabs
                    .iter()
                    .chain(ws.ssh_tabs.iter())
                    .any(|t| t.alive && t.info.id == sid)
            },
            project_id,
            crate::extensions::todo::today_ymd(),
        );
        let stamp = self.locale_stamp();
        let desired = dozer_model::Stamped::new(stamp, desired);
        let Some(payload) = self.todo_webview.pending_push(&desired) else {
            return Vec::new();
        };
        let revision = self.todo_webview.mark_sent(payload.clone());
        let (locale, payload) = payload.into_parts();
        let envelope = crate::extensions::todo::encode_todo_push(revision, Some(locale), payload);
        vec![(webview_id, crate::preview::dispatch_script(&envelope))]
    }

    /// 群聊面板待下发推送。声明式:每帧比较"当前该显示什么"
    /// (`current_view_payload`)与"上次送达的"(`group_chat_webview.pending_push`),
    /// 同时驱动加载超时判定。已失败时不推送——原生占位页接管。
    pub fn group_chat_content_scripts(
        &mut self,
        available_webview_ids: &std::collections::HashSet<usize>,
        now: std::time::Instant,
    ) -> Vec<(usize, String)> {
        let webview_id = GROUP_CHAT_CONTENT_ID_OFFSET;
        let Some(project_id) = self.active_project_id else {
            return Vec::new();
        };
        let locale = self.locale.active_locale();
        let stamp = self.locale_stamp();
        let available = available_webview_ids.contains(&webview_id);
        let mut push = std::mem::take(&mut self.group_chat_webview);
        let Some(ws) = self.active_workspace() else {
            self.group_chat_webview = push;
            return Vec::new();
        };
        let scripts = dozer_panel_group_chat::host::take_content_script(
            &ws.group_chat,
            &mut push,
            dozer_panel_group_chat::host::ContentScriptInput {
                project_id,
                webview_available: available,
                now,
                stamp,
                locale,
                composer_height_px: ws.todo.add_input_height(),
            },
        );
        self.group_chat_webview = push;
        scripts.into_iter().map(|s| (webview_id, s)).collect()
    }

    /// 找到某个 pane 里处于"CodeMirror 且 Ready"的 tab(Agent 命令入口的前置
    /// 校验)。非 CodeMirror/未就绪返回 false。
    fn codemirror_tab_ready(pane: &crate::preview::PreviewPane, tab_id: usize) -> bool {
        pane.tabs()
            .iter()
            .find(|t| t.id == tab_id)
            .is_some_and(|t| t.uses_codemirror() && t.backend_state.is_ready())
    }

    /// Agent 侧入口:让某个 CodeMirror tab 跳转到指定行(1-based)。返回是否
    /// 受理(非 CodeMirror / 未就绪则拒绝)。
    // 读 MCP 暂无写工具;Phase C 的 Agent 唤醒/跳转会调用这些入口。
    #[allow(dead_code)] // 保留原因:Agent 下行通道(app 侧入口已就位,daemon/MCP 侧待接)。
    pub fn preview_editor_reveal(
        &mut self,
        kind: PanelKind,
        tab_id: usize,
        line: u32,
        column: u32,
    ) -> bool {
        let Some(ws) = self.active_workspace_mut() else {
            return false;
        };
        let pane = ws.preview_pane_mut(kind);
        if !Self::codemirror_tab_ready(pane, tab_id) {
            return false;
        }
        pane.queue_editor_command(
            tab_id,
            crate::preview::EditorCommand::RevealPosition { line, column },
        );
        true
    }

    /// Agent 侧入口:选中某个 CodeMirror tab 的一段(1-based,含端)。
    #[allow(dead_code)] // 保留原因:Agent 下行通道(app 侧入口已就位,daemon/MCP 侧待接)。
    pub fn preview_editor_select(
        &mut self,
        kind: PanelKind,
        tab_id: usize,
        start: crate::preview::TextPosition,
        end: crate::preview::TextPosition,
    ) -> bool {
        let Some(ws) = self.active_workspace_mut() else {
            return false;
        };
        let pane = ws.preview_pane_mut(kind);
        if !Self::codemirror_tab_ready(pane, tab_id) {
            return false;
        }
        pane.queue_editor_command(
            tab_id,
            crate::preview::EditorCommand::SelectRange { start, end },
        );
        true
    }

    /// Agent 侧入口:局部替换某个 CodeMirror tab 的一段。`expected_revision`
    /// 必须等于该 tab 当前镜像 revision,否则**拒绝**(不排队),避免覆盖用户
    /// 在 Agent 读取上下文之后的新输入。
    #[allow(dead_code)] // 保留原因:Agent 下行通道(app 侧入口已就位,daemon/MCP 侧待接)。
    pub fn preview_editor_replace(
        &mut self,
        kind: PanelKind,
        tab_id: usize,
        start: crate::preview::TextPosition,
        end: crate::preview::TextPosition,
        text: String,
        expected_revision: u64,
    ) -> bool {
        let Some(ws) = self.active_workspace_mut() else {
            return false;
        };
        let pane = ws.preview_pane_mut(kind);
        let accepted = pane
            .tabs()
            .iter()
            .find(|t| t.id == tab_id)
            .is_some_and(|t| {
                t.uses_codemirror()
                    && t.backend_state.is_ready()
                    && t.web_revision == expected_revision
            });
        if !accepted {
            return false;
        }
        pane.queue_editor_command(
            tab_id,
            crate::preview::EditorCommand::ReplaceRange {
                start,
                end,
                text,
                revision: expected_revision,
            },
        );
        true
    }

    /// `Stub` → `Loaded` 的促成:两步走。
    ///
    /// 1. **同步**把槽位换成 [`Workspace::loading_for_project`] 的"加载中"占位
    ///    ——用户点开一个 `Stub` 页签的那一刻画面就该有反应(项目名/文件树根
    ///    立刻出来),不能等异步任务跑完才有任何视觉变化。这一步之所以必须
    ///    是**带 `project` 的**占位而不是空壳,见 `loading_for_project` 的
    ///    文档:异步窗口期里这个 `Workspace` 是可达的当前项目,`project` 为
    ///    `None` 会让 `spawn_new_tab` 的 `expect` 重新变成可达路径。
    /// 2. `handle.spawn` 一个任务跑促成的 IO 段
    ///    [`fetch_project_restore`](重挂该项目的存活会话 + 最近项目列表),
    ///    完成后经 `EventLoopProxy` 回送 `Message::ProjectSlotLoaded`;装配段
    ///    (`Workspace::from_restore`)在 `update` 里、UI 线程上跑,把占位换成
    ///    真正的结果。两段之所以不能合成一段,见 [`ProjectRestore`]。
    ///
    /// 已经是 `Loaded`(含正在促成的占位)或 id 根本不在槽位表里时都是 no-op
    /// ——尤其"占位已在"这条保证了同一个页签连点几下不会重复发起促成。
    pub(crate) fn ensure_loaded(&mut self, id: i64) {
        let Some(WorkspaceSlot::Stub { info, .. }) = self.projects.get(&id) else {
            return;
        };
        let info = info.clone();
        let client = self.client.clone();
        let proxy = self.proxy.clone();
        self.projects.insert(
            id,
            WorkspaceSlot::Loaded(Box::new(Workspace::loading_for_project(
                info.clone(),
                crate::extensions::ssh::trust::TrustStore::in_state_dir(),
            ))),
        );
        self.handle.spawn(async move {
            let restore = fetch_project_restore(&client, info).await;
            let _ = proxy.send_event(Message::ProjectSlotLoaded(id, RestorePayload::new(restore)));
        });
    }

    /// Keep GUI command routing in step with navigation, including the home page.
    pub(crate) fn sync_gui_command_project(&self) {
        if let Ok(mut projects) = self.gui_command_projects.lock() {
            *projects = self.project_order.clone();
        }
        self.gui_command_project.store(
            if self.is_home() {
                0
            } else {
                self.active_project_id.unwrap_or(0)
            },
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// 当前聚焦的项目 id(main.rs 的 webview 池按它分家,见
    /// `sync_previews`)。`None` = 一个项目页签都没开。
    pub fn active_project_id(&self) -> Option<i64> {
        self.active_project_id
    }

    /// 把"现在开着哪些项目页签、什么顺序、哪个在前台"写盘(Task 4 的
    /// `open_projects`)。页签集合每次变动都调一次——写的是一个几十字节的
    /// JSON,和 `preview_state`/`layout` 走同一套 `handle.spawn` 异步落盘,
    /// 不阻塞 UI 线程。
    ///
    /// 读回来的一侧目前只有 `App::bootstrap` 用了 `active_project_id`(启动
    /// 恢复上次聚焦的那个项目);把 `project_ids` 整份恢复成多页签是 Task 7
    /// 的活儿,那时这里已经有正确的数据可读。
    /// 没有任何项目页签时进首页(判据见 [`should_enter_home`])。启动恢复完、daemon 连不上、
    /// 关掉/删掉最后一个项目之后各调一次。
    pub(crate) fn enter_home_if_no_projects(&mut self) {
        if should_enter_home(&self.project_order, self.current_page) {
            self.top_bar_home();
        }
    }

    pub(crate) fn persist_open_projects(&self) {
        let state = open_projects::OpenProjectsState {
            project_ids: self.project_order.clone(),
            active_project_id: self.active_project_id,
        };
        let proxy = self.proxy.clone();
        self.handle.spawn(async move {
            if let Err(e) = open_projects::save(&state) {
                // 经 `Message::Toast` 回主线程:该分支会写日志(scope=shell)并入队 Toast。
                // 同 key 去重:连续拖拽/切换失败只显示一条。
                let _ = proxy.send_event(Message::Toast(toast::Message::Push {
                    scope: LOG,
                    level: toast::Level::Warning,
                    text: dozer_model::LocalizedText::keyed(
                        crate::i18n::HOST_OWNER,
                        "toast.open_projects_save_failed",
                        "Project tabs could not be saved; they may be lost on next launch: {error}",
                    )
                    .with_arg("error", e.to_string()),
                    key: Some("persist-open-projects".to_string()),
                }));
            }
        });
    }

    /// `update()` 里"这条消息只动项目态"的统一入口:先取一份外壳句柄快照
    /// （[`ShellIo`]），再拿当前项目的 `Workspace`，一并交给闭包。没有任何
    /// 项目打开时整条消息丢弃——项目态消息没有归属就无处可落。
    ///
    /// 闭包里的 `return` 就是"提前结束这条消息的处理"，与搬家前写在
    /// `match` 分支里的 `return` 语义一致。
    /// **只用于用户点击当前界面直接触发的消息**——"作用于我此刻看着的那个
    /// 项目"正是它们的语义。异步结果消息一律**不能**走这里,必须用
    /// [`App::with_project`] 按消息自带的 `project_id` 投递,理由见
    /// [`ProjectId`]。
    ///
    /// 名字从早先的 `with_ws` 改成现在这个,是因为它与 [`App::with_project`]
    /// 的安全性质**相反**(一个投给"此刻聚焦的",一个投给"指定 id 的"),而
    /// 更短、看起来更像默认选项的那个偏偏是用错了会串项目的那个。名字必须
    /// 一眼看出差别,不能靠读文档才知道选哪个。
    pub(crate) fn with_focused_project(&mut self, f: impl FnOnce(&mut Workspace, &ShellIo)) {
        let io = self.shell_io();
        let Some(ws) = self.active_workspace_mut() else {
            return;
        };
        f(ws, &io);
    }

    /// T3/T10:`sync_webview_pool` 报告的 reserve 获批 / 被淘汰 / 被拒 viewer,
    /// 真正迁移对应 tab:
    /// - `granted`:该 host 仍在 `Reserving` 等待预算 → 推进到 `CreatingHost`
    ///   (世代校验),让 host 开始 boot,就绪后经 ACK 收尾。
    /// - `evicted`:迁到 `Suspended`(淘汰,保留 route/backend 与视图镜像)。
    /// - `denied`:迁到 `Failed`(显示可解释占位),并作废该世代,不再无限动画。
    ///
    /// 这是"资源淘汰必须改变应用状态、不能只删池句柄"的落点,避免下一帧重新
    /// desired 造成销毁/重建抖动。
    pub(crate) fn apply_preview_pool_evictions(
        &mut self,
        outcome: crate::runtime::PoolSyncOutcome,
    ) {
        if outcome.evicted.is_empty() && outcome.denied.is_empty() && outcome.granted.is_empty() {
            return;
        }
        // T11:reserve 获批 → `grant_reserve` 把 tab 从 `Reserving` 推进到
        // `CreatingHost`,此时 arm 一个 `CreatingHost` 看门狗(等 host 就绪)。
        let io = self.shell_io();
        for ((project, panel, tab_id), generation) in &outcome.granted {
            if let Some(ws) = loaded_workspace_mut(&mut self.projects, *project) {
                let panel = PanelKind::from(*panel);
                let pane = ws.preview_pane_mut(panel);
                if pane.grant_reserve(*tab_id, *generation) {
                    io.arm_load_timeout(
                        *project,
                        panel,
                        *tab_id,
                        *generation,
                        crate::preview::PreviewLoadStage::CreatingHost,
                    );
                }
            }
        }
        for (project, panel, tab_id) in &outcome.evicted {
            if let Some(ws) = loaded_workspace_mut(&mut self.projects, *project) {
                let pane = ws.preview_pane_mut(PanelKind::from(*panel));
                pane.suspend_tab(*tab_id);
            }
        }
        let denied_reason = crate::i18n::host_text(
            "preview.resource_budget_insufficient",
            "Insufficient preview resource budget (close other large files and retry)",
            self.locale.active_locale(),
        );
        for ((project, panel, tab_id), generation) in &outcome.denied {
            if let Some(ws) = loaded_workspace_mut(&mut self.projects, *project) {
                let pane = ws.preview_pane_mut(PanelKind::from(*panel));
                pane.mark_reserve_denied(*tab_id, *generation, denied_reason.as_str());
            }
        }
        if let Some(ws) = self.active_workspace_mut() {
            ws.spawn_preview_state_save(&io);
        }
    }

    /// `update()` 里"这条异步结果属于**某个指定项目**"的统一入口:按
    /// `project_id` 直接投递到对应槽位,与"此刻聚焦的是谁"完全无关。
    ///
    /// 这是多项目并行的核心路由不变式(见 [`ProjectId`]):后台项目的会话
    /// 输出/退出/交付检测结果绝不能落到前台项目身上。
    ///
    /// 投不到时静默丢弃,不报错:
    /// - 槽位不存在 = 用户在结果回来之前把这个页签关掉了,他已经不关心了;
    /// - 槽位是 `Stub` = 这个项目还没促成过,不可能有任何在飞的会话结果指向
    ///   它(促成期的"加载中"占位是 `Loaded`,不落进这一支)。
    pub(crate) fn with_project(
        &mut self,
        project_id: ProjectId,
        f: impl FnOnce(&mut Workspace, &ShellIo),
    ) {
        let io = self.shell_io();
        let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
            return;
        };
        f(ws, &io);
    }

    /// 当前是否"正看着"某个项目的 Todo 面板——轮询是否要继续排下一拍
    /// 唤醒的判断条件（`main.rs::about_to_wait`），跟
    /// `any_hover_anim_active` 同一层级。
    pub fn todo_panel_visible(&self) -> bool {
        if self.active_workspace().is_none() {
            return false;
        }
        panel_visible_on_sides(
            self.left_view,
            self.left_collapsed,
            self.right_view,
            self.right_collapsed,
            self.maximized,
            PanelKind::Todo,
        )
    }

    /// `main.rs` 定时唤醒调用：只在 `todo_poll_wanted()` 时真的拉取一次
    /// `dozerd` 侧的任务列表(经 `request_todos_refresh` 异步 `Loaded` 落回
    /// `ws.todo.items`),兼顾响应与省电。按 `last_todo_poll_at` 自限速到
    /// `TODO_POLL_INTERVAL`——悬停动画等更快节奏把唤醒带密时不会跟着高频
    /// 重复发请求(2026-08-12 解耦重构)。
    /// 任务详情弹窗可以从别的面板原地打开,开着时也要拉,内容才不过时。
    pub fn todo_poll_wanted(&self) -> bool {
        self.todo_panel_visible()
            || self
                .active_workspace()
                .is_some_and(|ws| ws.todo.detail_popup_open())
    }

    pub fn poll_todo_if_visible(&mut self) {
        if !self.todo_poll_wanted() {
            return;
        }
        let now = std::time::Instant::now();
        if now.duration_since(self.last_todo_poll_at)
            < crate::platform::window_events::TODO_POLL_INTERVAL
        {
            return;
        }
        self.last_todo_poll_at = now;
        let Some(project_id) = self.active_project_id else {
            return;
        };
        let service = crate::host_adapters::services::services_for(&self.client).todo;
        let handle = self.handle.clone();
        let proxy = self.proxy.clone();
        let emit = move |m: todo::Message| {
            let _ = proxy.send_event(Message::Todo(m));
        };
        let emit_todos = emit.clone();
        self.with_project(project_id, |ws, _io| {
            todo::request_todos_refresh(
                &ws.todo.requests,
                project_id,
                &service,
                &handle,
                emit_todos,
            );
            todo::request_categories_refresh(
                &ws.todo.requests,
                project_id,
                &service,
                &handle,
                emit,
            );
        });
    }

    /// 群聊面板当前是否"正被看着":在某一侧显示、该侧未收起,且没有被另一侧的
    /// 放大态盖住。
    pub fn group_chat_panel_visible(&self) -> bool {
        if self.active_workspace().is_none() {
            return false;
        }
        panel_visible_on_sides(
            self.left_view,
            self.left_collapsed,
            self.right_view,
            self.right_collapsed,
            self.maximized,
            PanelKind::GroupChat,
        )
    }

    /// `about_to_wait` 是否需要为群聊排下一拍唤醒:面板可见,且(需要加载群列表 或
    /// 本群有发言进行中)。没有发言时不轮询,不空转。
    pub fn group_chat_poll_wanted(&self) -> bool {
        self.active_workspace().is_some_and(|ws| {
            dozer_panel_group_chat::host::poll_wanted(
                &ws.group_chat,
                self.group_chat_panel_visible(),
            )
        })
    }

    /// `ResumeTimeReached` 时调用:该加载就加载,该轮询就轮询(限速、在途、退避都在
    /// `WorkspaceState` 里)。
    pub fn poll_group_chat_if_active(&mut self) {
        if !self.group_chat_panel_visible() {
            return;
        }
        let Some(project_id) = self.active_project_id else {
            return;
        };
        let now = std::time::Instant::now();
        let io = self.panel_io(Message::GroupChat);
        let Some(ws) = self.active_workspace_mut() else {
            return;
        };
        crate::extensions::group_chat::poll_if_due(&mut ws.group_chat, project_id, now, &io);
    }

    /// 应用已被"连数据一起删"卸载:收回它的 webview(让池释放),再排队清除它的数据存储——
    /// localStorage/IndexedDB 在 WKWebsiteDataStore 里,不在应用的 `data/` 目录里,光删目录清不掉画。
    pub(crate) fn purge_app_data_store(&mut self, app_id: &str) {
        if let Some(slot) = AppSlot::intern(app_id) {
            self.app_views.clear(slot);
        }
        self.store_removals.request(app_id);
    }

    /// 数据存储清除的结果:`InUse` 在次数内重试;不支持/最终失败要告诉用户(重装后可能还是旧数据)——这是"刚发生的一件事",走 Toast。
    pub(crate) fn app_store_removal(
        &mut self,
        app_id: &str,
        outcome: crate::app_webview::StoreRemovalOutcome,
    ) {
        use crate::app_webview::StoreRemovalOutcome as O;
        use crate::extensions::toast::Level;
        let key = format!("app_store:{app_id}");
        match outcome {
            O::Done => self.store_removals.finish(app_id),
            O::InUse => {
                if !self.store_removals.retry(app_id, std::time::Instant::now()) {
                    self.push_toast_keyed(
                        LOG,
                        Level::Error,
                        dozer_model::LocalizedText::keyed(
                            crate::i18n::HOST_OWNER,
                            "toast.app_store_clear_in_use",
                            "Failed to clear page data for app {app} (still in use); old data may reappear after reinstall",
                        )
                        .with_arg("app", app_id.to_string()),
                        &key,
                    );
                }
            }
            O::Unsupported => {
                self.store_removals.finish(app_id);
                self.push_toast_keyed(
                    LOG,
                    Level::Warning,
                    dozer_model::LocalizedText::keyed(
                        crate::i18n::HOST_OWNER,
                        "toast.app_store_clear_unsupported",
                        "This OS version (older than macOS 14) cannot clear page data for app {app}; old data may reappear after reinstall",
                    )
                    .with_arg("app", app_id.to_string()),
                    &key,
                );
            }
            O::Failed(why) => {
                self.store_removals.finish(app_id);
                self.push_toast_keyed(
                    LOG,
                    Level::Error,
                    dozer_model::LocalizedText::keyed(
                        crate::i18n::HOST_OWNER,
                        "toast.app_store_clear_failed",
                        "Failed to clear page data for app {app}: {reason}",
                    )
                    .with_arg("app", app_id.to_string())
                    .with_arg("reason", why.to_string()),
                    &key,
                );
            }
        }
    }

    /// `about_to_wait` 用:最近一次数据存储清除重试还有多久。
    pub fn store_removal_wake(&self) -> Option<std::time::Duration> {
        self.store_removals.next_wake(std::time::Instant::now())
    }

    /// 窗口层每帧在池同步之后调:取走现在可以清除的数据存储(它们的 webview 已不在池里)。
    pub(crate) fn take_ready_store_removals(
        &mut self,
        webview_in_pool: impl Fn(AppSlot) -> bool,
    ) -> Vec<(String, [u8; 16])> {
        crate::app_webview::take_store_removals_ready(
            &mut self.store_removals,
            std::time::Instant::now(),
            webview_in_pool,
        )
    }

    /// 当前可见(未收起、未被另一侧放大盖住)的应用面板——左右两栏可以同时各显示一个应用面板。
    pub(crate) fn visible_app_slots(&self) -> Vec<AppSlot> {
        let side_slot = |view: PanelKind, collapsed: bool| match view {
            PanelKind::App(slot) if !collapsed => Some(slot),
            _ => None,
        };
        let left = side_slot(self.left_view, self.left_collapsed);
        let right = side_slot(self.right_view, self.right_collapsed);
        match self.maximized {
            Some(MaximizedPane::Left) => left.into_iter().collect(),
            Some(MaximizedPane::Right) => right.into_iter().collect(),
            None => left.into_iter().chain(right).collect(),
        }
    }

    /// `about_to_wait` 是否要为应用宿主排下一拍唤醒(见 `app_host::State::poll_wanted`)。
    /// 有展开着的日志查看器时也要排(否则 1s 刷新不会触发)。
    pub fn app_host_poll_wanted(&self) -> bool {
        let visible = self.visible_app_slots();
        self.app_host.any_logs_open(&visible) || self.app_host.poll_wanted(!visible.is_empty())
    }

    /// 取走所有"把日志滚动钉到底部"的一次性请求(应用面板 + 设置页),返回待滚的滚动区 `Id`。
    /// 每帧 `interface.update` 之后调用,再由调用方跑 `scrollable::snap_to(id, END)` 操作。
    pub(crate) fn take_log_scroll_ids(&mut self) -> Vec<iced_widget::core::widget::Id> {
        let mut ids = Vec::new();
        if let Some(slot) = self.app_host.take_log_scroll() {
            ids.push(crate::extensions::app_logs::scroll_id(slot.id()));
        }
        if let Some(id) = self
            .settings
            .as_mut()
            .and_then(|s| s.apps.take_log_scroll())
        {
            ids.push(crate::extensions::app_logs::scroll_id(&id));
        }
        ids
    }

    /// 应用宿主下一拍唤醒的间隔:有展开的日志查看器时用 [`app_logs::REFRESH_INTERVAL`]
    /// (1s 刷新);否则订阅就绪时是 30s 兜底,断开时 2s。
    pub fn app_host_poll_interval(&self) -> std::time::Duration {
        use crate::extensions::app_logs::REFRESH_INTERVAL;
        if self.app_host.any_logs_open(&self.visible_app_slots()) {
            REFRESH_INTERVAL
        } else {
            self.app_host.poll_interval()
        }
    }

    /// `ResumeTimeReached` 时调用:到点就拉一次已安装应用列表,并驱动订阅的发起/重订阅与日志刷新。
    pub fn poll_app_host_if_due(&mut self) {
        crate::host_adapters::app_host::poll_if_due(self);
    }

    // ---- i18n Task 04:语言快照同步 ----

    /// 启动时建立初始显示值并立即发起一次权威读取。
    ///
    /// 顺序(spec §4.2):先尝试本地缓存(最后确认快照),无缓存用系统探测
    /// 临时值,再向 daemon 发起读取(权威结果回来覆盖)。不做网络/WAL 假设。
    pub fn locale_startup(&mut self) {
        if let Some(cached) = crate::locale_cache::load() {
            self.locale.adopt_initial(cached, SnapshotSource::Cached);
        } else {
            let mut temp = dozer_model::LocaleSnapshot::default_snapshot();
            temp.active_locale =
                dozer_model::Locale(crate::platform::locale::system_supported_locale().to_string());
            self.locale
                .adopt_initial(temp, SnapshotSource::SystemTemporary);
        }
        self.poll_locale_if_due();
    }

    /// 发起一次语言快照读取(受控制器 2s 限速与在途合并约束)。
    pub fn poll_locale_if_due(&mut self) {
        let now = std::time::Instant::now();
        if let Some(seq) = self.locale.begin_fetch(now) {
            self.spawn_locale_fetch(seq);
        }
    }

    /// 立即请求一次刷新(窗口获焦时调用),绕过 2s 限速。
    pub fn refresh_locale_now(&mut self) {
        self.locale.request_immediate();
        self.poll_locale_if_due();
    }

    /// daemon 重连:推进连接代、建立新 revision 基线,并立即刷新。
    pub fn on_locale_reconnect(&mut self) {
        self.locale.on_reconnect();
        self.poll_locale_if_due();
    }

    /// 跨进程读取:后台任务取 `get_locale()` 结果,经 `Message::LocaleFetched`
    /// 回灌。
    fn spawn_locale_fetch(&self, seq: u64) {
        let client = self.client.clone();
        let proxy = self.proxy.clone();
        let candidates = crate::platform::locale::system_language_candidates();
        self.handle.spawn(async move {
            let outcome = super::locale::fetch_locale(&client, candidates).await;
            let _ = proxy.send_event(Message::LocaleFetched { seq, outcome });
        });
    }

    /// 处理 `Message::LocaleFetched`:交给控制器做序号/代码/revision 收敛,
    /// 仅在 `active_locale` 真正变化时刷新所有 Surface 与窗口(避免风暴)。
    pub(crate) fn locale_fetched(&mut self, seq: u64, outcome: FetchOutcome) {
        if let Some(effect) = self.locale.apply_fetch(seq, outcome) {
            if effect.active_changed {
                self.locale_broadcast_change();
            }
            if self.locale.source() == SnapshotSource::Daemon {
                // 缓存"最后确认"快照,供下次离线启动(spec §4.2)。
                crate::locale_cache::save(self.locale.snapshot());
            }
            self.sync_settings_locale();
        }
    }

    /// 语言生效值变化时,单次 App 状态更新广播到所有窗口/overlay/webview。
    ///
    /// 首版:`active_locale` 改变后请求主窗口重绘;独立的原生 overlay 与
    /// webview 各自在其 `sync_*`/渲染路径读取共享的 `App` 快照(不各自轮询,
    /// spec §4.3)。webview locale 传递的完整机制在 Task 08。
    pub(crate) fn locale_broadcast_change(&mut self) {
        dozer_core::log_info!(LOG, active = %self.locale.active_locale(), "界面语言生效值变化");
    }

    pub fn next_locale_wake(&self) -> Option<std::time::Duration> {
        self.locale.next_wake(std::time::Instant::now())
    }

    /// 当前语言上下文,供所有 webview 推送 envelope 内联(spec §8)。
    ///
    /// `ui_locale` = 当前生效语言,`locale_revision` = 本地显示代(仅在生效语言
    /// 真正变化时递增)。各推送点把它并入 desired,使"业务数据不变、仅语言变"
    /// 也会被 `last_sent`/`pending` 判为变化而重推。
    pub(crate) fn locale_stamp(&self) -> dozer_model::LocaleStamp {
        dozer_model::LocaleStamp {
            ui_locale: dozer_model::Locale(self.locale.active_locale().to_string()),
            locale_revision: self.locale.display_generation(),
        }
    }

    /// 打开设置窗口,并把当前权威语言偏好注入「语言」页作已确认值。
    pub(crate) fn open_settings(&mut self) {
        self.open_settings_page(None);
    }

    /// 打开设置并选中目标页。生命周期由共享 `DialogController` 决定:
    /// 已有窗口只 `Activate` / 切页,新会话才创建内容状态。
    pub(crate) fn open_settings_page(&mut self, page: Option<bytehost_settings::PageId>) {
        use bytehost_settings::dialog::DialogEffect;
        let effects = if matches!(
            self.settings_dialog.phase(),
            bytehost_settings::dialog::Phase::Failed(_)
        ) {
            self.settings_dialog.retry()
        } else {
            self.settings_dialog.open()
        };
        let create = effects.iter().find_map(|effect| match effect {
            DialogEffect::Create(key) => Some(*key),
            _ => None,
        });
        if let Some(key) = create {
            // 新会话不继承旧内容 / 在途请求;旧 owner 的准入与任务先撤销。
            self.clear_settings_content();
            let mut state = settings::State::load_with_page_for_owner(
                self.daemon_unavailable.is_some(),
                page.clone(),
                key.session,
            );
            state
                .language
                .update_confirmed(self.locale.snapshot().preference.clone());
            self.settings = Some(state);
        } else if let (Some(state), Some(page)) = (self.settings.as_mut(), page.as_ref()) {
            state.core.select(&state.registry, page);
        }
        self.pending_settings_effects.extend(effects);
        if self.settings_page_is_git() {
            self.spawn_settings_git_query();
        }
    }

    fn settings_page_is_git(&self) -> bool {
        self.settings.as_ref().is_some_and(|state| {
            state
                .core
                .current()
                .is_some_and(|page| page.as_str() == bytehost_settings::GIT_ID)
        })
    }

    /// 从权威账户事实打开 Git 页:窗口只是展示者,重开 / 直达都必须先查。
    pub(crate) fn spawn_settings_git_query(&mut self) {
        let Some(state) = self.settings.as_mut() else {
            return;
        };
        let ticket = state.git.begin_query();
        let proxy = self.proxy.clone();
        self.handle.spawn(async move {
            let service = crate::git_accounts::service();
            let _ = proxy.send_event(Message::Settings(settings::Message::GitQueryLoaded(
                ticket,
                service.query(),
            )));
        });
    }

    /// 用户关闭设置:立即撤销在途账户请求的提交准入并清掉敏感输入,再发
    /// 共享控制器的 Destroy;内容在实例确认销毁后释放。
    pub(crate) fn close_settings_dialog(&mut self) {
        if let Some(state) = self.settings.as_mut() {
            self.settings_git_admission.cancel_owner(state.git.owner());
            state.shutdown();
        }
        let effects = self.settings_dialog.close();
        self.pending_settings_effects.extend(effects);
        if matches!(
            self.settings_dialog.phase(),
            bytehost_settings::dialog::Phase::Closed
        ) {
            self.clear_settings_content();
        }
    }

    /// 驱动报告设置实例已创建 / 绑定成功。
    pub(crate) fn settings_native_opened(&mut self, key: bytehost_settings::dialog::DialogKey) {
        use bytehost_settings::dialog::DialogEvent;
        let effects = self.settings_dialog.handle(DialogEvent::Opened {
            key,
            window: window_token(key),
        });
        self.apply_settings_lifecycle(effects);
    }

    /// 驱动报告设置实例已销毁。只有当前会话的实例能推进控制器。
    pub(crate) fn settings_native_closed(&mut self, key: bytehost_settings::dialog::DialogKey) {
        use bytehost_settings::dialog::DialogEvent;
        if self.settings_dialog.key() != Some(key) {
            return;
        }
        let effects = self.settings_dialog.handle(DialogEvent::Closed {
            key,
            window: window_token(key),
        });
        self.apply_settings_lifecycle(effects);
    }

    /// 驱动报告设置创建 / 绑定失败。
    pub(crate) fn settings_native_failed(
        &mut self,
        key: bytehost_settings::dialog::DialogKey,
        stage: &'static str,
        detail: impl Into<String>,
    ) {
        use bytehost_settings::dialog::{DialogEvent, DialogFailure};
        if self.settings_dialog.key() != Some(key) {
            return;
        }
        let detail = detail.into();
        self.push_toast_keyed(
            LOG,
            crate::extensions::toast::Level::Error,
            dozer_model::LocalizedText::keyed(
                crate::i18n::HOST_OWNER,
                "settings.window.failed",
                "Settings could not open: {detail}. Open Settings again to retry.",
            )
            .with_arg("detail", detail.clone()),
            "settings-window-failed",
        );
        let effects = self.settings_dialog.handle(DialogEvent::Failed {
            key,
            failure: DialogFailure::new(stage, detail),
        });
        self.apply_settings_lifecycle(effects);
    }

    pub(crate) fn take_settings_effects(&mut self) -> Vec<bytehost_settings::dialog::DialogEffect> {
        std::mem::take(&mut self.pending_settings_effects)
    }

    pub(crate) fn settings_git_admission(&self) -> Arc<bytehost_git_accounts::Admission> {
        Arc::clone(&self.settings_git_admission)
    }

    /// 执行控制器回包产生的新命令;新会话要同步重建内容(关闭中重开)。
    fn apply_settings_lifecycle(&mut self, effects: Vec<bytehost_settings::dialog::DialogEffect>) {
        use bytehost_settings::dialog::DialogEffect;
        for effect in &effects {
            if let DialogEffect::Create(key) = effect {
                let previous_page = self
                    .settings
                    .as_ref()
                    .and_then(|s| s.core.current().cloned());
                // 关闭中重开 / Failed 后新会话:旧内容与新会话隔离。
                self.clear_settings_content();
                let mut state = settings::State::load_with_page_for_owner(
                    self.daemon_unavailable.is_some(),
                    previous_page,
                    key.session,
                );
                state
                    .language
                    .update_confirmed(self.locale.snapshot().preference.clone());
                self.settings = Some(state);
            }
        }
        if matches!(
            self.settings_dialog.phase(),
            bytehost_settings::dialog::Phase::Closed
        ) {
            self.clear_settings_content();
        }
        self.pending_settings_effects.extend(effects);
        if self.settings_page_is_git() {
            self.spawn_settings_git_query();
        }
    }

    fn clear_settings_content(&mut self) {
        if let Some(mut state) = self.settings.take() {
            self.settings_git_admission.cancel_owner(state.git.owner());
            state.shutdown();
        }
    }

    /// 语言权威快照变化后同步设置页的已确认偏好(保存中的乐观值不受影响)。
    pub(crate) fn sync_settings_locale(&mut self) {
        if let Some(s) = self.settings.as_mut()
            && !s.language.is_saving()
        {
            s.language
                .update_confirmed(self.locale.snapshot().preference.clone());
        }
    }

    /// 缓存当前已确认快照(离线启动用,spec §4.2)。
    pub(crate) fn locale_cache_save(&self) {
        crate::locale_cache::save(self.locale.snapshot());
    }

    /// 发起一次 `set_locale`(设置页改语言)。用控制器当前的权威 revision 做
    /// 乐观并发控制,并带上宿主平台的系统语言候选(System 偏好解析需要)。
    /// 结果经 `Message::Settings(LanguageSaveOutcome(..))` 回灌。
    pub(crate) fn spawn_locale_write(&self, pref: dozer_model::LocalePreference) {
        let client = self.client.clone();
        let proxy = self.proxy.clone();
        let expected_revision = self.locale.snapshot().revision;
        let candidates = crate::platform::locale::system_language_candidates();
        self.handle.spawn(async move {
            let outcome = match dozer_services::LocaleService::set_locale(
                &client,
                pref,
                expected_revision,
                candidates,
            )
            .await
            {
                Ok(dozer_model::LocaleWriteOutcome::Applied { snapshot }) => {
                    settings::LanguageSaveOutcome::Applied(snapshot)
                }
                Ok(dozer_model::LocaleWriteOutcome::Conflict { snapshot }) => {
                    settings::LanguageSaveOutcome::Conflict(snapshot)
                }
                // 协议错多半是旧 daemon 不认识 `SetLocale`(spec Task 05 的
                // "服务不支持"态);其余(连不上/被拒)是"这次没存上",可重试。
                Err(e) if e.kind == dozer_services::ServiceErrorKind::Protocol => {
                    settings::LanguageSaveOutcome::Unsupported
                }
                Err(e) => settings::LanguageSaveOutcome::Failed(e.message),
            };
            let _ = proxy.send_event(Message::Settings(settings::Message::LanguageSaveOutcome(
                outcome,
            )));
        });
    }

    /// 应用宿主状态机的消息入口(异步结果、点击、面板切入都走这里)。
    pub(crate) fn app_host_update(&mut self, msg: crate::extensions::app_host::Message) {
        crate::host_adapters::app_host::update(self, msg);
    }

    /// 设置某按钮的悬停目标（`true`=进入,`false`=离开）；动画由
    /// `advance_hover_anims` 循环把它指数逼近（见 `HoverAnim`）。
    pub fn set_hover(&mut self, id: HoverId, hovered: bool) {
        self.hover_anims.entry(id).or_default().set(hovered);
        // 标题 tooltip 计时:进入即记起点,离开即清(计时满 2s 由视图层
        // `hover_tooltip_ready` 判断,本函数只负责起止)。
        if hovered {
            self.hover_tooltip_starts
                .insert(id, std::time::Instant::now());
        } else {
            self.hover_tooltip_starts.remove(&id);
        }
    }

    /// 推进所有按钮的悬停动画一拍（约 60fps 一拍，由 main.rs 的定时唤醒
    /// 驱动；与光标闪烁同款自驱 redraw 范式）。每拍残余 50%（逼近系数
    /// 0.5），约 80ms 内收敛到目标，视觉上是干脆的 ease-out。
    pub fn advance_hover_anims(&mut self) {
        for a in self.hover_anims.values_mut() {
            a.advance();
        }
        // 浏览器面板有独立 hover 进度机(无法复用全局 `hover_anims`),这里
        // 一并推进:首页 `home_browser` 与每个已加载工作区的浏览器。
        self.home_browser.advance_hover_anims();
        for slot in self.projects.values_mut() {
            if let WorkspaceSlot::Loaded(ws) = slot {
                ws.browser.advance_hover_anims();
            }
        }
        self.advance_rail_slot_anims();
    }

    /// 是否还有按钮的悬停动画在进行中（任一进度未到目标）。
    /// main.rs 据此决定是否继续排下一拍定时唤醒。
    pub fn any_hover_anim_active(&self) -> bool {
        self.hover_anims.values().any(HoverAnim::active)
            || self.home_browser.any_hover_active()
            || self
                .projects
                .values()
                .any(|s| matches!(s, WorkspaceSlot::Loaded(ws) if ws.browser.any_hover_active()))
            || self.any_rail_slot_anim_active()
    }

    /// 推进图标栏按钮的槽位动画一拍——两侧各自按 `rail_layout` 当前顺序
    /// 现算每个面板的目标槽位号,`RailSlotAnim::retarget` 朝它逼近。折进
    /// `advance_hover_anims` 同一个调用点,复用同一套 60fps 自驱 redraw
    /// 节奏,不需要 main.rs 另开一条唤醒源。
    pub(crate) fn advance_rail_slot_anims(&mut self) {
        rail::advance_slot_anims(&self.shell_layout.rail_layout, &mut self.rail_slot_anims);
    }

    /// 是否还有图标栏按钮的槽位动画在进行中。
    pub(crate) fn any_rail_slot_anim_active(&self) -> bool {
        rail::any_slot_anim_active(&self.shell_layout.rail_layout, &self.rail_slot_anims)
    }

    /// `kind` 在 `side` 栏当前应渲染的动画槽位号(浮点,逼近中的
    /// `rail_layout` 下标)。渲染层据此算按钮的 y 偏移,取代直接用
    /// `rail_layout` 下标瞬间跳变。没有动画记录(刚出现在这一侧,还没被
    /// `advance_rail_slot_anims` 追上)或记录的 `side` 跟当前不符(刚跨栏
    /// 落地那一帧)时,直接返回目标槽位号本身,不插值。
    pub(crate) fn rail_slot_position(&self, side: Side, kind: PanelKind, target_idx: usize) -> f32 {
        rail::slot_position(&self.rail_slot_anims, side, kind, target_idx)
    }

    /// 某按钮当前悬停动画进度(0..=1)，给视图层做颜色插值。
    pub fn hover_progress(&self, id: HoverId) -> f32 {
        self.hover_anims.get(&id).map(HoverAnim::t).unwrap_or(0.0)
    }

    /// 某页签悬停是否已持续满 `HOVER_TOOLTIP_DELAY`:满则应在视图层弹出标题
    /// 全称 tooltip(`controlled_tooltip` 据此驱动 `Tooltip::show`)。
    pub fn hover_tooltip_ready(&self, id: HoverId) -> bool {
        self.hover_tooltip_starts
            .get(&id)
            .is_some_and(|start| start.elapsed() >= HOVER_TOOLTIP_DELAY)
    }

    /// 距下一个 tooltip 计时满 2s 的最短剩余时间:main.rs 据此排下次唤醒,做到
    /// "恰好满 2s 才重绘",不空转也不延迟。
    pub fn next_tooltip_wake(&self) -> Option<std::time::Duration> {
        self.hover_tooltip_starts
            .values()
            .filter_map(|start| HOVER_TOOLTIP_DELAY.checked_sub(start.elapsed()))
            .min()
    }

    /// 拖拽换位:把当前拖起的源项(`self.tab_drag.source`)移到 `group` 组的
    /// `to` 处。源与目标同址/越界/不在拖拽中/未越过 [`tab_drag_past_threshold`]
    /// 均 no-op(阈值过滤见其文档——挡的是单击途中的抖动,不是真实拖拽)。
    /// 换位后把 `self.tab_drag.source` 更新成新位置(续拖以新位置为准),并
    /// 顺带修正受影响的 index-keyed hover 键/激活项。
    pub(crate) fn tab_drag_move(&mut self, group: TabGroup, to: usize) {
        let Some(drag) = self.tab_drag else {
            return;
        };
        if !byteui::interaction::tab_strip::tab_drag_past_threshold(
            drag.press_pos,
            self.last_cursor,
        ) {
            return;
        }
        if drag.group != group {
            return;
        }
        let from = drag.source;
        match group {
            TabGroup::Project => {
                if from == to || from >= self.project_order.len() || to >= self.project_order.len()
                {
                    return;
                }
                let id = self.project_order.remove(from);
                self.project_order.insert(to, id);
                self.tab_drag = Some(TabDrag {
                    group,
                    source: to,
                    press_pos: drag.press_pos,
                });
                // 项目页签 hover 存的是 id-keyed 键(`HoverId::ProjectTabItem`/
                // `ProjectTabClose`),值本身不会因换位错配到别的项目——但换位
                // 让页签在**树里的位置**跟着挪，`MouseArea` 自己那份按位置续存
                // 的悬停内部状态（`is_hovered` 等）跟这份 id-keyed 记录对不上
                // 了：原来悬停中的那个 id，它的 `MouseArea` 实例已经换到别的
                // 树位置，不会再收到 `on_exit`，`hover_anims` 里的值就砸在原地
                // 出不来，页签松手后一直亮着金色胶囊（换位越频繁越容易撞上）。
                // 没有更细粒度的续存机制（`MouseArea` 不支持 `.id()`），换位
                // 时索性把两类项目页签 hover 全部清零最省事——真实悬停哪个,
                // 下一帧鼠标移动会立刻重新点亮,观感上无感知。
                self.hover_anims.retain(|k, _| {
                    !matches!(k, HoverId::ProjectTabItem(_) | HoverId::ProjectTabClose(_))
                });
            }
        }
    }

    /// 当前激活 tab 的选区文本（⌘C 复制用）。
    pub fn active_selection_text(&self) -> Option<String> {
        self.active_workspace()?.active_selection_text()
    }

    /// 浏览器地址栏是否持有 iced 真实焦点(main.rs 据此路由键盘)。首页
    /// (`is_home()`)展示的是 `home_browser`(全局浏览器,`App` 级独立
    /// 实例,不属于任何 `Workspace`),跟工作区里打开的 `ws.browser` 是
    /// 两个不同的地址栏——两者共用同一个 `addr_field_id()`(不会同时渲染,
    /// 不会冲突),但读写目标必须按当前在首页还是工作区分流,否则首页地址栏
    /// 的焦点态永远查不到(`active_workspace()` 在首页上恒为 `None`)。
    pub fn browser_addr_focused(&self) -> bool {
        if self.is_home() {
            return self.home_browser.addr_focused();
        }
        self.active_workspace()
            .is_some_and(|ws| ws.browser_addr_focused())
    }

    /// 每帧渲染循环调用:把 `extensions::browser::CaptureAddrFocus` 问到
    /// 的真实焦点态写进正确的浏览器实例(首页 `home_browser` 或当前工作区
    /// `ws.browser`,见 `browser_addr_focused` 的说明)。
    pub fn set_browser_addr_focused(&mut self, focused: bool) {
        if self.is_home() {
            self.home_browser.set_addr_focused(focused);
            return;
        }
        if let Some(ws) = self.active_workspace_mut() {
            ws.browser.set_addr_focused(focused);
        }
    }

    /// 浏览器查找条输入框是否持有 iced 真实焦点(键盘路由据此放行,理由同
    /// `browser_addr_focused`:少了这一项,用户在查找条里打的字会被顺带转发进终端 PTY)。
    pub fn browser_find_focused(&self) -> bool {
        self.active_browser_state()
            .is_some_and(|b| b.find_focused())
    }

    /// 每帧渲染循环调用:把 `extensions::browser::CaptureFindFocus` 问到的真实焦点态写进正确的
    /// 浏览器实例(首页 `home_browser` / 当前工作区 `ws.browser`,分流理由见 `browser_addr_focused`)。
    pub fn set_browser_find_focused(&mut self, focused: bool) {
        if let Some(state) = self.active_browser_state_mut() {
            state.set_find_focused(focused);
        }
    }

    /// 浏览器查找条是否打开(Esc 关条的分支据此判断)。
    pub fn browser_find_open(&self) -> bool {
        self.active_browser_state().is_some_and(|b| b.find_open())
    }

    /// 浏览器查找条、地址提示区、scope 菜单条与迁移说明条占用的额外高度;与共享库视图使用同一几何。
    pub(crate) fn find_extra_px(state: &browser::State) -> f32 {
        let gap = crate::theme::region::browser_pane().gap;
        let find = if state.find_open() {
            dozer_panel_browser::find_bar_extra_px(gap)
        } else {
            0.0
        };
        find + state.addr_suggestions_extra_px(gap)
            + state.scope_strips_extra_px(gap)
            + state.agent_status_extra_px(gap)
    }

    /// 启动时判断一次性迁移说明条是否要显示;只有 CEF 构建才有「从 WebKit 升级」这回事。
    fn detect_browser_migration_pending() -> bool {
        #[cfg(feature = "cef-browser")]
        {
            crate::browser_native::migration::notice_pending_now()
        }
        #[cfg(not(feature = "cef-browser"))]
        false
    }

    /// 把「说明条是否还要显示」同步给当前可见的浏览器状态(每次 `update` 之后,几何据此让出高度)。
    pub(crate) fn sync_browser_migration_notice(&mut self) {
        let pending = self.browser_migration_pending;
        if let Some(state) = self.active_browser_state_mut() {
            state.set_migration_notice(pending);
        }
    }

    /// 迁移说明条的「知道了」:本次运行不再显示,并持久化已读(失败只写日志,下次启动会再提示一次)。
    #[cfg(feature = "cef-browser")]
    pub(crate) fn dismiss_browser_migration_notice(&mut self) {
        self.browser_migration_pending = false;
        if let Err(error) = crate::browser_native::migration::mark_dismissed_now() {
            dozer_core::log_warn!(LOG, "迁移说明条已读标记写入失败: {error}");
        }
    }

    /// 项目的显示名(浏览器 scope 徽标用):已加载的工作区或启动占位里的名字。
    pub(crate) fn project_display_name(&self, project_id: i64) -> Option<String> {
        project_name_in(&self.projects, &self.recent_projects, project_id)
    }

    /// 当前可见浏览器所属的 scope:首页 = Global(`None`),项目页 = 该项目 id。
    pub(crate) fn active_browser_scope_project(&self) -> Option<i64> {
        if self.is_home() {
            None
        } else {
            self.active_project_id
        }
    }

    /// 首页浏览器收藏夹侧栏应画多宽(视图与原生 webview 摆位同一算法)。
    pub(crate) fn home_browser_bookmarks_width(&self) -> f32 {
        crate::webview_geometry::bookmarks_width(
            crate::webview_geometry::home_browser_pair_width(self.window_size.0),
            self.dims.browser_bookmarks_width,
        )
    }

    /// 首页浏览器网页要让给收藏夹的宽度;侧栏没开为 `None`。
    pub(crate) fn home_browser_bookmarks_reserved(&self) -> Option<f32> {
        self.home_browser
            .bookmarks_open()
            .then(|| self.home_browser_bookmarks_width())
    }

    /// 首页全局浏览器的查找条额外高度(`home_browser_rect` 用)。
    pub fn home_browser_find_extra_px(&self) -> f32 {
        Self::find_extra_px(&self.home_browser)
    }

    /// 当前显示的浏览器状态(首页全局浏览器 / 当前工作区浏览器)——只读版,键盘路由查焦点/开合用。
    pub(crate) fn active_browser_state(&self) -> Option<&browser::State> {
        if self.is_home() {
            return Some(&self.home_browser);
        }
        self.active_workspace().map(|ws| &ws.browser)
    }

    /// v2 导航已经把某个页签的引擎页面换了地址:把新 URL 写回**该页签所属**的
    /// 页签列表(首页 / 某个项目,前台后台都行)。否则面板里还是旧 URL,
    /// 之后该项目回到前台时 `sync` 会把它当成一次地址变化、又导航回旧页面。
    pub(crate) fn mirror_browser_navigation(
        &mut self,
        owner: crate::browser_native::TabOwner,
        tab: usize,
        url: &str,
    ) {
        use crate::browser_native::TabOwner;
        match owner {
            TabOwner::Home => {
                self.home_browser.navigate_tab_id(tab, url.to_owned());
            }
            TabOwner::Project(project_id) => {
                self.with_project(project_id, |ws, _| {
                    ws.browser.navigate_tab_id(tab, url.to_owned());
                });
            }
        }
    }

    /// 当前显示的浏览器状态(首页全局浏览器 / 当前工作区浏览器)。
    pub(crate) fn active_browser_state_mut(&mut self) -> Option<&mut browser::State> {
        if self.is_home() {
            return Some(&mut self.home_browser);
        }
        self.active_workspace_mut().map(|ws| &mut ws.browser)
    }

    /// 某个作用域的浏览器面板状态:首页全局浏览器(没有项目)/ 指定项目的
    /// 工作区浏览器。项目没打开时为 `None`。
    ///
    /// MCP 的 v2 页签动作(`TabNew`/`TabActivate`/`TabClose`)改的是面板页签
    /// 清单,不在引擎里;它们按请求 scope 落到这里,后台项目也能操作。
    pub(crate) fn browser_state_mut_for(
        &mut self,
        project_id: Option<ProjectId>,
    ) -> Option<&mut browser::State> {
        match project_id {
            None => Some(&mut self.home_browser),
            Some(id) => loaded_workspace_mut(&mut self.projects, id).map(|ws| &mut ws.browser),
        }
    }

    /// 取走"查找输入框需要拿焦点"的一次性标记(⌘F 刚打开查找条)。
    pub fn take_browser_find_focus_pending(&mut self) -> bool {
        self.active_browser_state_mut()
            .is_some_and(|b| b.take_find_focus_pending())
    }

    /// 取走宿主要对激活页签执行的查找动作,连同激活页签的 webview id。
    pub fn take_browser_find_requests(
        &mut self,
    ) -> Option<(usize, Vec<dozer_panel_browser::FindRequest>)> {
        let state = self.active_browser_state_mut()?;
        let requests = state.take_find_requests();
        if requests.is_empty() {
            return None;
        }
        Some((state.active_webview_id()?, requests))
    }

    /// 取走"地址栏需全选"的一次性标记(消费即复位),路由同
    /// `set_browser_addr_focused`(首页 `home_browser` / 当前工作区
    /// `ws.browser` 二选一)。
    pub fn take_addr_select_all_pending(&mut self) -> bool {
        if self.is_home() {
            return self.home_browser.take_addr_select_all_pending();
        }
        self.active_workspace_mut()
            .is_some_and(|ws| ws.browser.take_addr_select_all_pending())
    }

    /// 同上,撤销/重做后把地址栏光标移到末尾。
    pub fn take_addr_caret_end_pending(&mut self) -> bool {
        if self.is_home() {
            return self.home_browser.take_addr_caret_end_pending();
        }
        self.active_workspace_mut()
            .is_some_and(|ws| ws.browser.take_addr_caret_end_pending())
    }

    /// 项目树行内编辑框是否持有 iced 真实焦点(main.rs 键盘路由用)。为真时
    /// 按键放行给标准 iced 事件管线,交真正的 text_input 自己处理。
    pub fn tree_edit_focused(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.tree_edit_focused())
    }

    /// 每帧渲染循环调用:把 `extensions::files::CaptureTreeEditFocus` 问到的
    /// 真实焦点态写进当前工作区(`main.rs` 键盘路由随后读
    /// `tree_edit_focused` 消费)。焦点从真变假(失焦)时在边缘处落盘——
    /// 项目树重命名/新建是"点别处就该保存"的一次性行内编辑,直接调
    /// `ws.files.submit_tree_edit` 走与回车提交(`Message::EditSubmit`)同一
    /// 份逻辑(空名字/未改动会自行退出编辑态,不产生文件/重命名)。
    pub fn set_tree_edit_focused(&mut self, focused: bool) {
        let handle = self.handle.clone();
        let proxy = self.proxy.clone();
        let Some(project_id) = self.active_project_id else {
            return;
        };
        let Some(ws) = self.active_workspace_mut() else {
            return;
        };
        let was_focused = ws.tree_edit_focused();
        if was_focused && !focused && ws.files.tree_edit_is_some() {
            let emit = move |m: files::Message| {
                let _ = proxy.send_event(Message::Files(m));
            };
            ws.files.submit_tree_edit(project_id, &handle, emit);
        }
        ws.files.set_tree_edit_focused(focused);
    }

    /// 文件树搜索框是否持有 iced 真实焦点(main.rs 键盘路由用)。为真时按键
    /// 放行给标准 iced 事件管线,交真正的 text_input 自己处理。
    pub fn files_search_focused(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.files_search_focused())
    }

    /// SSH 新增/编辑表单任意字段是否持有真实焦点(main.rs 键盘路由用)。
    /// 早先只看"表单是否打开"这个粗粒度信号,漏了两种"字段其实没有真焦点"
    /// 的场景:①切走 SSH 面板去用别的面板(`editing` 草稿只在 `DraftSave`/
    /// `DraftCancel` 时才清,不会因为切面板自动关掉);②SSH 面板与 Agent
    /// 终端分栏同屏显示,表单开着但用户实际点进的是终端输入框(2026-09
    /// 用户反馈的两次根因)。现在 `ws.ssh_form_open()` 直接查真实焦点(同
    /// `files_search_focused`),两种场景天然都对,不需要再叠"面板是否
    /// 可见"这道闸门。
    pub fn ssh_form_open(&self) -> bool {
        self.active_workspace().is_some_and(|ws| ws.ssh_form_open())
    }

    /// Database 新增/编辑表单任意字段是否持有真实焦点(main.rs 键盘路由用),
    /// 同 `ssh_form_open` 的根因与做法。
    pub fn database_form_open(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.database_form_open())
    }

    /// 每帧渲染循环读走 `ssh::CaptureFormFocus` 查到的真实焦点态后写进
    /// 当前工作区。
    pub fn set_ssh_form_focused(&mut self, focused: bool) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.set_ssh_form_focused(focused);
        }
    }

    /// 每帧渲染循环读走 `database::CaptureFormFocus` 查到的真实焦点态后写进
    /// 当前工作区。
    pub fn set_database_form_focused(&mut self, focused: bool) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.set_database_form_focused(focused);
        }
    }

    /// 拖拽移动确认框是否打开(main.rs 键盘路由用)。同 SSH/Database 表单
    /// 的粗粒度口径——框里只有两个字段,整体放行不细分哪个字段真正持有
    /// 焦点,见 `WorkspaceState::pending_move_is_some` 文档。
    pub fn files_move_confirm_open(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.files.pending_move_is_some())
    }

    /// 每帧渲染循环调用:把 `extensions::files::CaptureSearchFocus` 问到
    /// 的真实焦点态写进当前工作区(`main.rs` 键盘路由随后读
    /// `files_search_focused` 消费)。
    pub fn set_files_search_focused(&mut self, focused: bool) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.files.set_search_focused(focused);
        }
    }

    /// 右键文件树"搜索"弹窗是否打开(main.rs 键盘路由 + App view 浮层用)。
    pub fn search_popup_open(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.search_popup_open())
    }

    /// 项目信息面板名称编辑框是否持有 iced 真实焦点(main.rs 原生放行闸门用)。
    pub fn project_name_focused(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.name_edit_focused())
    }

    /// 每帧渲染循环调用:把 `CaptureNameEditFocus` 问到的真实焦点态写进
    /// 当前工作区,并在"焦点从真变假"的那一刻做落盘判断(同 `App::
    /// set_todo_content_focused` 的既有手法,`submit_name_edit` 走这条
    /// 而不是重新手写一份 `rename_project` 调用)。
    pub fn set_project_name_focused(&mut self, focused: bool) {
        let project_service = crate::host_adapters::services::services_for(&self.client).project;
        let handle = self.handle.clone();
        let proxy = self.proxy.clone();
        let Some(ws) = self.active_workspace_mut() else {
            return;
        };
        let was_focused = ws.name_edit_focused();
        if was_focused
            && !focused
            && let Some(project) = ws.project.clone()
        {
            let emit = move |m: project::Message| {
                let _ = proxy.send_event(Message::Project(m));
            };
            project::submit_name_edit(
                &mut ws.project_panel,
                project.id,
                &project.name,
                project_service,
                &handle,
                emit,
            );
        }
        ws.project_panel.set_name_edit_focused_flag(focused);
    }

    /// 项目信息面板描述编辑框是否持有 iced 真实焦点(main.rs 原生放行闸门用)。
    pub fn project_description_focused(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.project_panel.description_edit_focused())
    }

    /// 每帧渲染循环调用:把 `CaptureDescriptionEditFocus` 问到的真实焦点态
    /// 写进当前工作区(落盘走既有的 `blur_inputs`→
    /// `submit_description_edit_on_blur` 鼠标点击失焦路径,这里只负责给
    /// main.rs 键盘路由闸门提供信号,同 `set_project_name_focused` 但不需要
    /// 重复一份落盘判断)。
    pub fn set_project_description_focused(&mut self, focused: bool) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.project_panel.set_description_edit_focused_flag(focused);
        }
    }

    /// 会话列表搜索框是否持有 iced 真实焦点(main.rs 键盘路由用)。
    pub fn conversation_search_focused(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.conversations.search_focused())
    }

    /// 每帧渲染循环调用:把 `extensions::conversations::CaptureConversationSearchFocus`
    /// 问到的真实焦点态写进当前工作区(`main.rs` 键盘路由随后读
    /// `conversation_search_focused` 消费)。
    pub fn set_conversation_search_focused(&mut self, focused: bool) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.conversations.set_search_focused(focused);
        }
    }

    /// Git Log 面板 commit 搜索框是否持有 iced 真实焦点(main.rs 键盘路由
    /// 用)。`git_log::State` 不按项目分(同 `home_project_search_focused`
    /// 直接挂在 `App` 上,不用走 `active_workspace` 那套间接)。
    pub fn git_log_search_focused(&self) -> bool {
        self.git_log.search_focused()
    }

    /// 每帧渲染循环调用:把 `extensions::git_log::CaptureSearchFocus` 问到
    /// 的真实焦点态写进 `git_log::State`(`main.rs` 键盘路由随后读
    /// `git_log_search_focused` 消费)。
    pub fn set_git_log_search_focused(&mut self, focused: bool) {
        self.git_log.set_search_focused(focused);
    }

    /// 首页项目搜索框是否持有 iced 真实焦点(main.rs 键盘路由用)。
    pub fn home_project_search_focused(&self) -> bool {
        self.home_project_search_focused
    }

    /// 每帧渲染循环调用:把 `CaptureHomeSearchFocus` 问到的真实焦点态
    /// 写进来。
    pub fn set_home_project_search_focused(&mut self, focused: bool) {
        self.home_project_search_focused = focused;
    }

    /// 搜索框草稿落成为生效的 `home_project_search` 过滤词,并把翻页
    /// 重置回第 1 页(同 `todo::WorkspaceState::commit_search`)。
    pub(crate) fn commit_home_project_search(&mut self) {
        self.home_project_search = self.home_project_search_draft.clone();
        self.home_project_pages = 1;
    }

    /// 分类改名框是否持有 iced 真实焦点(main.rs 键盘路由用)。
    pub fn category_rename_focused(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.todo.category_rename_focused())
    }

    /// 分类改名框真实焦点态每帧写回;失焦边缘(`was_focused && !focused`)
    /// 触发一次提交(镜像 `set_todo_content_focused`,只是落盘方法换成
    /// `rename_category`,成功/失败都触发 `CategoryMutated` 刷新)。
    pub fn set_category_rename_focused(&mut self, focused: bool) {
        let Some(ws) = self.active_workspace_mut() else {
            return;
        };
        let was_focused = ws.todo.category_rename_focused();
        let pending_commit = if was_focused && !focused {
            ws.todo.commit_category_rename_for_blur()
        } else {
            None
        };
        ws.todo.set_category_rename_focused_flag(focused);
        if let Some((id, new_name)) = pending_commit {
            let client = self.client.clone();
            let handle = self.handle.clone();
            let proxy = self.proxy.clone();
            handle.spawn(async move {
                let res = client
                    .rename_category(id, &new_name)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string());
                let _ = proxy.send_event(Message::Todo(todo::Message::CategoryMutated(res)));
            });
        }
    }

    /// 详情弹窗回复框是否持有 iced 真实焦点(main.rs 键盘路由用)。
    pub fn detail_reply_focused(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.todo.detail_reply_focused())
    }

    /// 每帧渲染循环调用:把 `CaptureDetailReplyFocus` 问到的真实焦点态
    /// 写进当前工作区的 Todo(`main.rs` 键盘路由随后读 `detail_reply_focused`
    /// 消费)。这个输入没有"失焦提交"的语义(提交靠点"处理"按钮,不是
    /// 失焦/回车),所以不需要 `category_rename_focused`/`todo_content_focused`
    /// 那种"失焦边缘触发落盘"的逻辑,直接写回标记位即可。
    pub fn set_detail_reply_focused(&mut self, focused: bool) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.todo.set_detail_reply_focused_flag(focused);
        }
    }

    /// 当前左栏显示哪个面板(main.rs 每帧 `interface.operate` 捕获 Todo 自绘
    /// 输入字段 bounds 时用来判断是否要遍历,避免无谓开销)。
    pub fn left_view(&self) -> PanelKind {
        self.left_view
    }

    /// 同 `left_view`,右栏当前显示的面板种类——Files 面板可以被拖到右栏
    /// (`relocate_to_right`),main.rs 的键盘焦点捕获闸门(`CaptureSearchFocus`/
    /// `CaptureTreeEditFocus`)必须两栏都查,只查 `left_view` 会在 Files 挪到
    /// 右栏后让搜索框/树内编辑框永远捕不到真实焦点(2026-09 用户反馈:文件树
    /// 搜索框点了也打不进字)。
    pub fn right_view(&self) -> PanelKind {
        self.right_view
    }

    /// `kind` 面板当前是否显示在左栏或右栏——面板可被拖到任一栏,判断"某面板是否
    /// 可见"必须两栏都查。统一入口,取代散落的
    /// `matches!(left_view, ..) || matches!(right_view, ..)` / `== PanelKind::X` 写法。
    pub fn panel_in_either_view(&self, kind: PanelKind) -> bool {
        self.left_view == kind || self.right_view == kind
    }

    /// 距新增闪光自动清除的剩余时间:main.rs 据此排下次唤醒,恰好到点重绘
    /// 一次清除高亮(同 `next_tooltip_wake` 的定时范式)。
    pub fn next_todo_flash_wake(&self) -> Option<std::time::Duration> {
        self.active_workspace()?.todo.next_flash_wake()
    }

    /// 直接推一条 Toast 并写日志(`toast::log_toast` 是唯一写 Toast 日志的函数;
    /// `Message::Toast` 分支走同一个函数)。`scope` 是调用方的日志来源。
    pub(crate) fn emit_toast(
        &mut self,
        scope: dozer_core::log::Scope,
        level: toast::Level,
        text: &dozer_model::LocalizedText,
        key: Option<String>,
    ) {
        toast::log_toast(scope, level, text.clone());
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.notifications
            .record(scope, level, text, key.as_deref(), now_secs);
        self.toast
            .push(level, text.clone(), key, std::time::Instant::now());
    }

    /// 推一条 Toast(无去重键:同 level+文本会去重),并写日志。
    pub fn push_toast(
        &mut self,
        scope: dozer_core::log::Scope,
        level: toast::Level,
        text: dozer_model::LocalizedText,
    ) {
        self.emit_toast(scope, level, &text, None);
    }

    /// 推一条带去重键的 Toast:同 key 再推只刷新文本与计时(日志每次都写)。
    pub fn push_toast_keyed(
        &mut self,
        scope: dozer_core::log::Scope,
        level: toast::Level,
        text: dozer_model::LocalizedText,
        key: &str,
    ) {
        self.emit_toast(scope, level, &text, Some(key.to_string()));
    }

    /// 把各 extension outbox 里排出来的待发提示推成 Toast。
    pub(crate) fn flush_outbox(&mut self, pending: Vec<toast::Pending>) {
        for p in pending {
            self.emit_toast(p.scope, p.level, &p.text, p.key);
        }
    }

    /// 距最近一条 Toast 到期的剩余时间(`about_to_wait` 据此排精确唤醒,
    /// 无 Toast 返回 `None` 不空转)。
    pub fn next_toast_wake(&self) -> Option<std::time::Duration> {
        self.toast.next_wake(std::time::Instant::now())
    }

    /// 移除到期 Toast(`new_events` 的 `ResumeTimeReached` 调用)。
    pub fn advance_toasts(&mut self) -> bool {
        self.toast.expire(std::time::Instant::now())
    }

    /// 距最近一次审批到期/对账的剩余时间(`about_to_wait` 据此排唤醒,
    /// 队列为空返回 `None`)。
    pub fn next_approval_wake(&self) -> Option<std::time::Duration> {
        self.approvals.next_wake(std::time::Instant::now())
    }

    /// 仅 debug 构建:`DOZER_APPROVAL_DEMO=1` 时,在有已加载的当前项目后入队
    /// 两条 `demo-` 审批(一条普通、一条带 ESC/换行/超长行/RTL 覆盖符,发起方
    /// 也带敌意字符),走真实 `ApprovalQueue::enqueue`,供人工查看确认框。
    /// 由 `advance_approvals`(每个事件循环轮次都会调用)触发,不依赖 agent 是否
    /// 调用过 GUI 能力。只在确实入队成功后才消耗一次性标记。
    #[cfg(debug_assertions)]
    fn enqueue_demo_approvals(&mut self) {
        use crate::approval::{ApprovalAsk, ApprovalSummary, RememberOffer};
        use dozer_core::protocol::{CapabilityConcurrency, CapabilityRequest};
        use std::sync::atomic::{AtomicBool, Ordering};
        static DONE: AtomicBool = AtomicBool::new(false);
        if std::env::var("DOZER_APPROVAL_DEMO").as_deref() != Ok("1") || DONE.load(Ordering::SeqCst)
        {
            return;
        }
        let (Some(project_id), Some(_)) = (self.active_project_id, self.active_workspace()) else {
            return;
        };
        let request = |id: &str, actor: Option<String>| CapabilityRequest {
            request_id: id.into(),
            project_id,
            capability: "demo_approval".into(),
            args: serde_json::json!({}),
            deadline_ms: u64::MAX,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: false,
            actor,
            session_id: None,
        };
        let nasty = "evil\u{1b}[31mred\nsecond line\u{202e}gnp.exe";
        let long_line = "x".repeat(600);
        let asks = [
            (
                "demo-1",
                None,
                ApprovalAsk {
                    panel: "ssh",
                    summary: ApprovalSummary {
                        title: "Run a command on demo-host".into(),
                        fields: vec![
                            ("Host".into(), "demo-host".into()),
                            ("Command".into(), "ls -la /var/log".into()),
                        ],
                        detail: None,
                    },
                    remember: Some(RememberOffer {
                        label: "Approve and remember demo-host".into(),
                        on_remember: Message::Noop,
                    }),
                    bound: None,
                },
            ),
            (
                "demo-2",
                Some("evil\u{1b}[31magent\u{202e}gnp.exe".to_string()),
                ApprovalAsk {
                    panel: "ssh",
                    summary: ApprovalSummary {
                        title: format!("Hostile characters {nasty}"),
                        fields: vec![("Command".into(), format!("echo {nasty}"))],
                        detail: Some(format!("{nasty}\n{long_line}\n{nasty}")),
                    },
                    remember: None,
                    bound: None,
                },
            ),
        ];
        let now = std::time::Instant::now();
        for (id, actor, ask) in asks {
            let queued = matches!(
                self.approvals
                    .enqueue(now, project_id, request(id, actor), ask),
                crate::approval::Enqueued::Queued(_)
            );
            if queued {
                DONE.store(true, Ordering::SeqCst);
            }
            dozer_core::log_info!(
                crate::capability_gui::APPROVAL_LOG,
                id,
                queued,
                "入队演示审批"
            );
        }
    }

    /// 这个项目里有没有事卡着等用户。没加载工作区的项目只知道启动时的状态点。
    pub(crate) fn project_needs_user(&self, project_id: i64) -> bool {
        let states: Vec<_> = match self.projects.get(&project_id) {
            Some(WorkspaceSlot::Loaded(ws)) => ws
                .tabs
                .iter()
                .filter(|t| t.alive && t.agent != dozer_core::protocol::AgentKind::Unknown)
                .map(|t| t.agent_state)
                .collect(),
            Some(WorkspaceSlot::Stub { activity, .. }) => {
                let waiting = dozer_core::protocol::AgentState::AwaitingInput;
                (*activity == Some(crate::app::agent_state_dot(waiting)))
                    .then_some(waiting)
                    .into_iter()
                    .collect()
            }
            None => Vec::new(),
        };
        let page_waits = matches!(
            self.projects.get(&project_id),
            Some(WorkspaceSlot::Loaded(ws))
                if ws.browser.awaits_user() || ws.ssh_awaits_user()
        );
        let blocked = page_waits || self.approvals.waits_for_project(project_id);
        crate::app::needs_user(&states, blocked)
    }

    /// 发起浏览器写操作的会话此刻在做什么(决定页面锁能不能解)。
    pub(crate) fn session_turn(
        &self,
        session_id: &str,
    ) -> crate::browser_native::control_lock::Turn {
        use crate::browser_native::control_lock::Turn;
        use dozer_core::protocol::AgentState;
        let tab = self.projects.values().find_map(|slot| match slot {
            WorkspaceSlot::Loaded(ws) => ws.tabs.iter().find(|t| t.info.id == session_id),
            WorkspaceSlot::Stub { .. } => None,
        });
        match tab {
            // 页签没加载(或已关):不知道,按空闲时长解锁。
            None => Turn::Unknown,
            Some(tab) if !tab.alive => Turn::Over,
            Some(tab) => match tab.agent_state {
                AgentState::Running => Turn::Running,
                AgentState::TurnEnded | AgentState::AwaitingInput => Turn::Over,
                AgentState::Idle => Turn::Unknown,
            },
        }
    }

    /// 每轮事件循环记下已经结束的 SSH 命令。
    pub(crate) fn settle_ssh_runs(&mut self) {
        let now = std::time::Instant::now();
        for slot in self.projects.values_mut() {
            if let WorkspaceSlot::Loaded(ws) = slot {
                ws.ssh_settle_runs(now);
            }
        }
    }

    /// 有页签在闪时按半周期排唤醒;没有就不空转。
    pub(crate) fn next_blink_wake(&self) -> Option<std::time::Duration> {
        self.project_order
            .iter()
            .any(|id| self.project_needs_user(*id))
            .then_some(())
            .or_else(|| self.home_browser.awaits_user().then_some(()))
            // SSH 终端锁着时要定时重看屏幕,好在命令结束后撤掉红条。
            .or_else(|| {
                self.projects
                    .values()
                    .any(|slot| matches!(slot, WorkspaceSlot::Loaded(ws) if ws.ssh_any_locked()))
                    .then_some(())
            })
            .map(|()| std::time::Duration::from_millis(crate::app::BLINK_HALF_MS as u64))
    }

    /// 此刻 agent 面板上该显示的审批:工作区页、终端区看得见、当前项目有待审批。
    pub(crate) fn visible_approval(&self) -> Option<crate::panel_alert::PanelAlert> {
        if self.current_page == AppPage::Home || !self.terminal_visible() {
            return None;
        }
        crate::panel_alert::approval_alert(
            &self.approvals,
            self.active_project_id?,
            self.locale.active_locale(),
        )
    }

    /// 审批条的高度上限:终端区的一半。
    pub(crate) fn alert_max_height(&self) -> f32 {
        let (_width, height) = crate::app::layout::terminal_pane_pixel_size(
            self.window_size.0,
            self.window_size.1,
            &self.shell_state(),
        );
        height * 0.5
    }

    /// 每轮事件循环记下屏幕上的审批条;`covered` = 有别的弹窗窗口盖着。
    pub(crate) fn sync_alert_arming(&mut self, covered: bool) {
        let visible = self
            .visible_approval()
            .filter(|_| !covered)
            .and_then(|alert| match alert.key {
                crate::panel_alert::AlertKey::Approval(id) => Some(id),
                crate::panel_alert::AlertKey::SshRun => None,
            });
        crate::approval::Shown::track(&mut self.approval_shown, visible, std::time::Instant::now());
    }

    /// 处理审批队列的时间:到期项按超时/取消处理;到了对账时间的项向 daemon
    /// 查一次请求是否还在等,已作废的发 `ApprovalGone` 撤掉。返回是否有项到期。
    pub fn advance_approvals(&mut self) -> bool {
        #[cfg(debug_assertions)]
        self.enqueue_demo_approvals();
        let now = std::time::Instant::now();
        let expired = self
            .approvals
            .expire(now, dozer_core::browser_use::now_ms());
        let any = !expired.is_empty();
        for resolved in expired {
            self.approval_resolved(resolved);
        }
        let due = self.approvals.due_for_reconcile(now);
        if !due.is_empty() {
            let io = self.shell_io();
            for (id, project_id, request_id) in due {
                // 演示请求在 daemon 里不存在,对账会把它们当作废请求撤掉。
                if crate::capability_gui::is_demo_request(&request_id) {
                    continue;
                }
                let client = io.client.clone();
                let proxy = io.proxy.clone();
                io.handle.spawn(async move {
                    let answer = client.query_capability(project_id, &request_id).await;
                    if crate::capability_gui::request_is_gone(&answer) {
                        let _ = proxy.send_event(Message::ApprovalGone(id));
                    }
                });
            }
        }
        any
    }

    /// 推进新增闪光倒计时(每帧 `new_events` 调用):到点且用户未手动改选则
    /// 自动清除选中高亮。
    pub fn advance_todo_flash(&mut self) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.todo.advance_flash();
        }
    }

    /// 当前项目根路径(供 main.rs 算相对路径用;未打开项目时 None)。
    pub fn active_project_path(&self) -> Option<PathBuf> {
        self.active_workspace()?.active_project_path()
    }

    /// 当前激活 tab 是否处于 application cursor mode（DECCKM）。
    pub fn active_app_cursor_mode(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.active_app_cursor_mode())
    }

    /// `kind` 是 `is_in_content_column` 命中的面板(`Files` 或 `Project`),
    /// 据此查 `ws.preview`(Files)还是 `ws.project_preview`(Project)——后者
    /// 的 id 已加 `PROJECT_PREVIEW_ID_OFFSET`(见 workspace.rs 同名方法)。
    /// main.rs 焦点路由取句柄用。
    pub fn active_preview_webview_id(&self, kind: PanelKind) -> Option<usize> {
        // 应用面板的 webview 不属于任何工作区(同一个应用跨项目共用),直接按槽号定 id。
        if let PanelKind::App(slot) = kind {
            return self
                .app_views
                .url(slot)
                .map(|_| crate::app_webview::webview_id(slot));
        }
        self.active_workspace()?.active_preview_webview_id(kind)
    }

    /// 当前哪个预览面板有活跃 webview(`Files`/`Project`/`None`),
    /// 语义见 workspace.rs 同名方法。`WebViewFocused` 这种不携带面板
    /// 信息的信号需要反推池身份时用。
    pub fn active_preview_panel_kind(&self) -> Option<PanelKind> {
        self.active_workspace()?.active_preview_panel_kind()
    }

    /// 当前激活浏览器 tab 的 webview id,语义同 `active_preview_webview_id`。
    pub fn active_browser_webview_id(&self) -> Option<usize> {
        if self.current_page == AppPage::Home {
            return self.home_browser.active_webview_id();
        }
        self.active_workspace()?.active_browser_webview_id()
    }

    /// 当前是否在首页(`AppPage::Home`)——内核(main.rs 的 webview 池同步)
    /// 据此判断浏览器 webview 该用右面板区边界还是工作区左面板预览边界。
    pub(crate) fn is_home(&self) -> bool {
        self.current_page == AppPage::Home
    }

    /// 协议闭包共享的文件白名单句柄(当前项目的那一份)。没有项目打开时
    /// `preview_desired`/`browser_desired` 也必然为空、不会有 webview 去查
    /// 这个白名单,给一个空的即可。
    pub fn allowed_files(&self) -> Arc<Mutex<dozer_panel_preview::assets::AllowedFiles>> {
        match self.active_workspace() {
            Some(ws) => ws.allowed_files(),
            None => Arc::new(Mutex::new(dozer_panel_preview::assets::AllowedFiles::new())),
        }
    }

    /// 协议闭包共享的审阅内容快照句柄(当前项目的那一份)——同
    /// `allowed_files` 的手法,webview 创建时按聚焦项目捕获,天然做到
    /// per-project 隔离,不会跨项目串数据。
    pub fn review_snapshot(&self) -> Arc<Mutex<Option<String>>> {
        match self.active_workspace() {
            Some(ws) => ws.review_snapshot(),
            None => Arc::new(Mutex::new(None)),
        }
    }

    /// 点击输入框外时退出所有自绘输入的编辑态(验收反馈:失焦回正常态)。
    /// 项目名称编辑的"失焦保存"已搬进 `set_project_name_focused` 的边缘触发
    /// (与回车提交共用 `extensions::project::submit_name_edit`),这里只交
    /// 给 `Workspace::blur_inputs` 清其它编辑态。
    ///
    /// `keep_native_preview_editor` 为 `true` 时保留原生预览编辑器的焦点(见
    /// `Workspace::blur_inputs`/`active_tab_is_native` 的说明):这次左键按下
    /// 若落在原生 `text_editor` 上,编辑器自己那帧会 self-focus 出光标,不能再
    /// 顺带 `blur`——2026-09-06 "点代码预览无法获得光标" 修复。
    pub fn blur_inputs(&mut self, keep_native_preview_editor: bool) {
        let Some(ws) = self.active_workspace_mut() else {
            return;
        };
        ws.blur_inputs(keep_native_preview_editor);
    }

    /// 当前指定 `PanelKind`(Files/Project)预览列是否"本身是原生可编辑预览"
    /// (激活 tab 是 `CodeView`)。main.rs 在左键按下路由到该列时据此决定
    /// `blur_inputs` 要不要保留预览编辑器(-->)。
    pub fn preview_active_tab_is_native(&self, kind: PanelKind) -> bool {
        let Some(ws) = self.active_workspace() else {
            return false;
        };
        match kind {
            PanelKind::Files => ws.preview.active_tab_is_native(),
            PanelKind::Project => ws.project_preview.active_tab_is_native(),
            _ => false,
        }
    }

    /// 键盘焦点被消息(非鼠标点击)拨离预览列时调用——`main.rs` 里切终端
    /// tab/新会话落成/选中 agent 都走这条路径,不经过 `WindowEvent::
    /// MouseInput` 那次 `blur_inputs()`,原生预览编辑器不会自己让出焦点
    /// （见 `Workspace::blur_preview_editors` 的说明），得单独补一次。
    pub fn blur_preview_editors(&mut self) {
        let io = self.shell_io();
        if let Some(ws) = self.active_workspace_mut() {
            ws.blur_preview_editors();
            // 失焦:把当前上下文立即 flush 给 dozerd,不让最后一次选停留
            // 在防抖窗口里。
            ws.flush_preview_context_push(&io);
        }
    }

    /// 把几何状态(宽度/分割比例/窗口尺寸,**不含**左右视图选择与收起态——
    /// 那些按项目分,见 `panel_layouts`)写盘。图标切换/收起要立即持久化几何,
    /// 不能只靠 `ColumnDragEnd` 顺带存(用户可能从没拖过分隔线)。
    pub(crate) fn spawn_shell_layout_save(&mut self) {
        let layout = self.shell_layout.clone();
        self.handle.spawn(async move {
            if let Err(e) = layout::save(&layout) {
                dozer_core::log_warn!(LOG, "外壳布局写盘失败: {e}");
            }
        });
    }

    /// 当前正显示项目的面板布局(活值)打包成 `PanelLayout`。
    pub(crate) fn current_panel_layout(&self) -> PanelLayout {
        PanelLayout {
            left_view: self.left_view,
            right_view: self.right_view,
            left_collapsed: self.left_collapsed,
            right_collapsed: self.right_collapsed,
            dims: self.dims,
        }
    }

    /// 把当前活值存回"当前活跃项目"在 `panel_layouts` 里的那份,并异步写盘。
    /// 切换项目**之前**调:此时 `active_project_id` 还指着老项目,于是老项目
    /// 的面板状态被原样记下,绝不会被接下来要切过去的新项目盖掉。
    pub(crate) fn stash_active_panel_layout(&mut self) {
        if let Some(id) = self.active_project_id {
            self.panel_layouts.insert(id, self.current_panel_layout());
            self.spawn_panel_layouts_save();
        }
    }

    /// 把 `id` 项目自己存的面板布局取出来灌进活值,让界面切到它的样子。
    /// `id` 还没存过(layout.json 升级前/第一次开)时退化成 `PanelLayout::
    /// default()`,跟旧行为一致。
    pub(crate) fn adopt_panel_layout(&mut self, id: i64) {
        let pl = self.panel_layouts.get(&id).copied().unwrap_or_default();
        // 项目存的视图可能是一个后来被卸载的应用:退到该栏第一个面板。
        let rail = &self.shell_layout.rail_layout;
        self.left_view = rail.view_or_first(Side::Left, pl.left_view);
        self.right_view = rail.view_or_first(Side::Right, pl.right_view);
        // 磁盘数据可能来自 `end_rail_drag` 修复前写入的坏状态:两侧
        // active view 撞成同一个 `kind`,渲染时同一面板画两遍,复现过
        // wgpu StagingBelt "still mapped" panic(2026-08-20 崩溃排查)。
        // 落盘数据不可信,载入时兜底一次。
        if self.right_view == self.left_view {
            self.right_view = self
                .shell_layout
                .rail_layout
                .side(Side::Right)
                .iter()
                .find(|k| **k != self.left_view)
                .copied()
                .unwrap_or(self.right_view);
        }
        self.left_collapsed = pl.left_collapsed;
        self.right_collapsed = pl.right_collapsed;
        self.dims = pl.dims;
        self.agent_context_refresh(id);
    }

    /// 让图标栏里的应用条目与已安装应用集合一致(bytehost A3):卸载的应用条目消失,新装的追加到默认栏末尾。
    /// 当前正显示着已消失应用的那一侧退到该栏第一个面板。有改动才存盘。A3 里还没有调用者——A4 在拿到
    /// dozerd 的应用列表后调它。
    pub(crate) fn sync_installed_apps(&mut self, installed: &[AppSlot]) {
        let changed = self
            .shell_layout
            .rail_layout
            .sync_apps(installed, crate::panel_registry::APP_DEFAULT_SIDE);
        if !changed {
            return;
        }
        let rail = &self.shell_layout.rail_layout;
        self.left_view = rail.view_or_first(Side::Left, self.left_view);
        self.right_view = rail.view_or_first(Side::Right, self.right_view);
        self.on_shell_layout_changed();
    }

    /// 把整份 `panel_layouts`(所有项目的面板布局)异步写盘。
    pub(crate) fn spawn_panel_layouts_save(&mut self) {
        let map = self.panel_layouts.clone();
        self.handle.spawn(async move {
            if let Err(e) = panel_layouts::save(&map) {
                dozer_core::log_warn!(LOG, "面板布局写盘失败: {e}");
            }
        });
    }

    /// 外壳几何状态(视图选择/收起态/分隔线位置)变化后的统一收尾:持久化 +
    /// 按新几何重算终端网格。任何改变"终端 pane 实际拿到多少像素"的
    /// handler 都该走这里,不要只调其中一半——只存不重算,终端网格会停在
    /// 上一次窗口 resize 时的尺寸(Fix round 2 #6)。
    pub(crate) fn on_shell_layout_changed(&mut self) {
        // 视图选择/收起态变了:先记进当前活跃项目自己的那份(别的项目不动),
        // 再存几何、重算网格。
        self.stash_active_panel_layout();
        self.spawn_shell_layout_save();
        self.sync_terminal_grid();
    }

    /// main.rs 建窗/`WindowEvent::Resized` 时告知当前窗口逻辑尺寸:记下来
    /// (`view()`/几何公式都要用),并按新尺寸重算终端网格。
    pub fn set_window_size(&mut self, width: f32, height: f32) {
        self.window_size = (width, height);
        self.sync_terminal_grid();
    }

    /// 更新原生菜单的挂靠窗口(主窗或当前处理事件的浮窗)。只存弱引用:
    /// 浮窗销毁后菜单请求自然失效,不会访问已释放的 NSView。
    #[cfg(target_os = "macos")]
    pub(crate) fn set_menu_window(&mut self, window: Arc<iced_winit::winit::window::Window>) {
        self.menu_window = Some(Arc::downgrade(&window));
    }

    /// 在菜单挂靠窗口上同步弹原生菜单。没有窗口 / 窗口已销毁时返回 `None`,
    /// **不**回退到主窗或其它窗口。
    #[cfg(target_os = "macos")]
    pub(crate) fn menu_show<Msg: Clone>(
        &self,
        items: Vec<crate::chrome::native_menu::Item<Msg>>,
        pos: (f32, f32),
    ) -> Option<Msg> {
        let window = self.menu_window.as_ref()?.upgrade()?;
        crate::chrome::native_menu::show_for_window(window.as_ref(), items, pos)
    }

    /// [`Self::menu_show`] 的"无图标项左对齐"变体。
    #[cfg(target_os = "macos")]
    pub(crate) fn menu_show_align_no_icon_left<Msg: Clone>(
        &self,
        items: Vec<crate::chrome::native_menu::Item<Msg>>,
        pos: (f32, f32),
    ) -> Option<Msg> {
        let window = self.menu_window.as_ref()?.upgrade()?;
        crate::chrome::native_menu::show_align_no_icon_left_for_window(window.as_ref(), items, pos)
    }

    /// main.rs 左键按下时告知点击落点(逻辑坐标):按 `zone_at_x` 换算落在
    /// 哪一侧面板区,命中就更新 `active_zone`(驱动 `left_zone`/
    /// `right_zone` 外边框高亮)。落在图标栏/两侧都收起等 `None` 场景保持
    /// 原有聚焦态不变——点导航图标不该清空"上一次在哪侧干活"的高亮。
    pub fn set_active_zone(&mut self, x: f32, window_width: f32) {
        if let Some(zone) = zone_at_x(x, window_width, &self.shell_state()) {
            self.active_zone = Some(zone);
        }
    }

    /// main.rs 键盘/粘贴路由用的目标终端(`Shared`/`SshPanel`)。委托给
    /// 纯函数 `keyboard_term_target`(单测用),这里只补上 `App` 私有字段的
    /// 读取。
    pub(crate) fn keyboard_term_target(&self) -> terminal::TermTarget {
        terminal::keyboard_term_target(self.left_view, self.active_zone)
    }

    /// 当前终端 IME 组字预览文本(`term_view` 渲染 + `ime_cursor_area` 算
    /// 候选窗位置共用同一份状态)。
    pub(crate) fn term_ime_preedit(&self) -> Option<&str> {
        self.term_ime_preedit.as_deref()
    }

    /// 建窗时用的初始窗口尺寸偏好:优先用上次退出前持久化的
    /// `shell_layout.window_width/height`(已经过 `sanitize_shell_layout`
    /// 夹取),`layout.json` 不存在/读不到时 `layout::load()` 本身已经退化
    /// 成 `ShellLayout::default()`,即 `byteui::theme::geometry::initial_window_size()`,这里不用再
    /// 单独处理"没存过"的分支。
    pub fn window_size_pref(&self) -> (f32, f32) {
        (
            self.shell_layout.window_width,
            self.shell_layout.window_height,
        )
    }

    /// 退出前把当前窗口尺寸并入 `shell_layout` 落盘(main.rs 在
    /// `WindowEvent::CloseRequested` 时调用,`event_loop.exit()` 之前)。
    /// 不走 `spawn_shell_layout_save` 的异步落盘——进程马上退出,spawn 的
    /// tokio 任务不保证能在进程终止前跑完;这里退化成同步写,反正只在
    /// 退出这一刻触发一次,不占渲染帧预算。
    pub fn persist_window_size_on_exit(&mut self) {
        self.shell_layout.window_width = self.window_size.0;
        self.shell_layout.window_height = self.window_size.1;
        if let Err(e) = layout::save(&self.shell_layout) {
            dozer_core::log_warn!(LOG, "退出前窗口尺寸写盘失败: {e}");
        }
    }

    /// T11:退出前置位所有预览 tab 的后台任务取消信号(索引/解析/recovery),
    /// 让在飞线程尽早退出,而不是让进程 drop tokio runtime 后它们变成孤儿
    /// (drop 不保证 join 在跑的 `spawn_blocking`)。
    pub fn cancel_all_preview_background(&mut self) {
        for slot in self.projects.values_mut() {
            if let WorkspaceSlot::Loaded(ws) = slot {
                for pane in [&mut ws.preview, &mut ws.project_preview] {
                    for tab in pane.tabs_mut().iter_mut() {
                        tab.cancel_background();
                    }
                    // 大文件搜索会话也一并取消(其信号独立于 tab)。
                    pane.close_large_file_search();
                }
            }
        }
    }

    /// 退出前等"关 tab 时发往 daemon 的 kill/总结请求"真正跑完(main.rs 在
    /// `WindowEvent::CloseRequested` 时调用,`event_loop.exit()` 之前)。
    ///
    /// 这些请求走 `io.handle.spawn` fire-and-forget,只需一次本地 UDS
    /// 往返(通常亚毫秒级)。但如果用户关 tab 后紧接着退出,`event_loop.exit()`
    /// 后 `run_app` 返回、tokio `Runtime` 被 drop——drop 不保证在飞的
    /// spawn 任务跑完,kill 请求可能根本没发出去,daemon 侧会话仍是
    /// `alive`,下次启动就被恢复策略(`s.alive && s.project_id == ...`)
    /// 当成"还开着"重新挂回来(用户报告的验收反馈:显式关闭的 tab 不该
    /// 在重启后还魂)。
    ///
    /// 这里是继启动序列 `runtime.block_on(build_app(..))` 之后,UI 线程
    /// 上第二处、也是唯一一处允许 `block_on` 的地方——同样的理由:窗口
    /// 马上要关,不存在"占用正在渲染的 UI 线程"的问题。有限超时防止
    /// daemon 卡死/socket 挂起时把退出拖住。
    pub fn wait_for_pending_exit_tasks(&self) {
        let tasks: Vec<_> = match self.pending_exit_tasks.lock() {
            Ok(mut pending) => std::mem::take(&mut *pending),
            Err(_) => return,
        };
        if tasks.is_empty() {
            return;
        }
        self.handle
            .block_on(join_pending_exit_tasks(tasks, EXIT_TASK_BUDGET));
    }

    /// 按当前窗口尺寸+外壳状态重算终端网格并同步给所有 tab / daemon。
    ///
    /// 用于换算的是"右侧展开且显示 Agent 配对"这个假想状态,而不是当前
    /// 真实状态:终端此刻可能不可见(右侧收起 / 右视图是对话),但它的 PTY
    /// 网格仍应按"被显示时占多大"来定——否则上次退出前停在对话视图的会话,
    /// 重开 app 后会一直卡在 `DEFAULT_COLS`×`DEFAULT_ROWS`(80×24),直到用户
    /// 偶然拖一下窗口才纠正(Fix round 2 #6)。假想状态用 `ShellState`
    /// 的字段覆盖表达,不另写一套宽度公式,避免两份几何漂移。
    /// 按当前窗口尺寸+外壳状态重算终端网格并同步给所有 tab / daemon。
    ///
    /// 用于换算共享终端的是"右侧展开且显示 Agent 配对"这个假想状态,而不是
    /// 当前真实状态:终端此刻可能不可见(右侧收起 / 右视图是对话),但它的
    /// PTY 网格仍应按"被显示时占多大"来定——否则上次退出前停在对话视图的
    /// 会话,重开 app 后会一直卡在 `DEFAULT_COLS`×`DEFAULT_ROWS`(80×24),
    /// 直到用户偶然拖一下窗口才纠正(Fix round 2 #6)。假想状态用
    /// `ShellState` 的字段覆盖表达,不另写一套宽度公式,避免两份几何漂移。
    pub(crate) fn sync_terminal_grid(&mut self) {
        let (w, h) = self.window_size;
        let shown = terminal_grid_state(self.shell_state());
        let (pane_w, pane_h) = terminal_pane_pixel_size(w, h, &shown);
        let (cols, rows) = crate::term::term_view::grid_size(pane_w, pane_h);
        // SSH 面板内嵌终端挂在左面板区,几何与共享终端完全不同,由
        // `ssh_terminal_pane_pixel_size` 按左栏 `主机列表|终端` 配对换算一份
        // 独立网格——否则 SSH 终端永远套用共享终端的列数,窗口/分隔条一动
        // 宽度就跟不上宿主面板(见该函数注释)。
        let (ssh_pane_w, ssh_pane_h) = ssh_pane_px(
            self.ssh_measured,
            ssh_terminal_pane_pixel_size(w, h, &self.shell_state()),
        );
        let (ssh_cols, ssh_rows) = crate::term::term_view::grid_size(ssh_pane_w, ssh_pane_h);
        // 共享终端与 SSH 终端各自只在当前可见时才有可测量的 pane。某个 pane
        // 此刻不可换算(右侧收起 / 左面板区收起)时,它的终端可能仍挂在后台
        // (SSH tab 跨左视图常驻),这时沿用上一次跟踪的网格、发一个等值尺寸
        // 给 `PaneResized`——`pane_resized` 内部去重,套用后网格保持正确。
        let shared_ok = cols > 0 && rows > 0;
        let ssh_ok = ssh_cols > 0 && ssh_rows > 0;
        let cols = if shared_ok { cols } else { self.cols as usize };
        let rows = if shared_ok { rows } else { self.rows as usize };
        let ssh_cols = if ssh_ok {
            ssh_cols
        } else {
            self.ssh_cols as usize
        };
        let ssh_rows = if ssh_ok {
            ssh_rows
        } else {
            self.ssh_rows as usize
        };
        self.update(Message::PaneResized {
            cols: cols as u16,
            rows: rows as u16,
            ssh_cols: ssh_cols as u16,
            ssh_rows: ssh_rows as u16,
        });
    }

    /// 左面板区当前**有效**宽度:每项目持久化宽按当前窗口宽夹取(见
    /// `clamp_left_width`)。渲染侧(`left_panel_area`)必须用这个值,而不是
    /// 直接读 `self.dims.left_width`——几何侧(`left_zone_width`)走的是
    /// 同一个 `clamp_left_width`,两边只有共用同一份夹取才不会漂移。
    pub(crate) fn effective_left_width(&self) -> f32 {
        clamp_left_width(self.window_size.0, self.dims.left_width)
    }

    /// 终端 pane 此刻是否真的呈现在用户眼前(判定见自由函数
    /// [`terminal_visible`];逻辑只此一份,便于单测直接喂 `ShellState`)。
    pub(crate) fn terminal_visible(&self) -> bool {
        terminal_visible(&self.shell_state())
    }

    /// 镜像 `terminal_visible` 的方法包装:SSH 面板内嵌终端是否可见。
    pub(crate) fn ssh_terminal_visible(&self) -> bool {
        ssh_terminal_visible(&self.shell_state())
    }

    /// 当前外壳几何状态快照(main.rs 拖拽追踪/离屏几何计算用;`Clone`
    /// 类型,按值返回快照)。
    /// 收藏夹侧栏当前应画多宽(与原生 webview 摆位同一算法)。
    pub(crate) fn browser_bookmarks_width(&self) -> f32 {
        let state = self.shell_state();
        let side = state.layout.rail_layout.side_of(PanelKind::Web);
        let (_, pair_w) =
            crate::webview_geometry::browser_columns_x0_and_width(side, self.window_size.0, &state);
        crate::webview_geometry::bookmarks_width(pair_w, self.dims.browser_bookmarks_width)
    }

    pub fn shell_state(&self) -> ShellState {
        ShellState {
            layout: self.shell_layout.clone(),
            dims: self.dims,
            left_view: self.left_view,
            left_collapsed: self.left_collapsed,
            right_view: self.right_view,
            right_collapsed: self.right_collapsed,
            browser_bookmarks_open: self
                .active_workspace()
                .map(|ws| ws.browser.bookmarks_open())
                .unwrap_or(false),
            browser_find_extra_px: self
                .active_workspace()
                .map(|ws| Self::find_extra_px(&ws.browser))
                .unwrap_or(0.0),
            maximized: self.maximized,
        }
    }

    /// 当前正在拖拽的分隔线(main.rs 拖拽追踪用,调用方为
    /// `on_window_event` 的 `CursorMoved`/`MouseInput{Released}` 分支)。
    pub fn dragging_divider(&self) -> Option<Divider> {
        self.dragging
    }

    /// 预览页签栏是否正在拖(main.rs 松手兜底用)。
    pub fn tab_bar_dragging(&self) -> bool {
        self.tab_bar_dragging
    }

    /// 当前正在拖拽的页签(main.rs 拖拽追踪用,调用方同 `dragging_divider`)。
    pub fn dragging_tab(&self) -> Option<TabDrag> {
        self.tab_drag
    }

    /// 当前是否正按住 `group` 组的页签(渲染侧据此把光标改成"抓取"把手)。
    pub fn dragging_group(&self, group: TabGroup) -> bool {
        self.tab_drag.is_some_and(|d| d.group == group)
    }

    /// 图标栏按钮拖拽悬停到 `side` 栏的第 `to` 个位置。同栏内是重排
    /// (立即生效,`Vec::remove`+`insert`);跨栏只记悬停目标,交给
    /// `end_rail_drag` 统一提交——避免每帧 `CursorMoved` 都触发一次
    /// `Vec` 搬移和后续的布局存盘。
    pub(crate) fn rail_drag_move(&mut self, side: Side, to: usize) {
        let Some(mut drag) = self.rail_drag else {
            return;
        };
        rail::rail_drag_move_into(&mut self.shell_layout.rail_layout, &mut drag, side, to);
        self.rail_drag = Some(drag);
    }

    /// 结束图标栏拖拽:松手即"锁定"——
    ///
    /// - 纯同栏重排(悬停目标期间 `rail_drag_move` 已把 `rail_layout` 实时
    ///   改到位,这里只有清空拖拽态;`source_index != origin_index` 说明真
    ///   发生了重排,据此把新顺序落盘)。
    /// - 跨栏悬停过另一栏:提交跨栏移动并落盘。
    /// - 两者皆无(按住后原地松开):只清拖拽态,不动布局、不落盘。
    ///
    /// 无论如何拖拽态都在此终止(`take()`),松手后不会再被任何残留的
    /// `RailDragMove` 驱动。
    pub(crate) fn end_rail_drag(&mut self) {
        let Some(drag) = self.rail_drag.take() else {
            return;
        };
        let Some((target_side, target_index)) = drag.pending_cross_side else {
            // 纯同栏重排路径:若真重排过(源下标偏离起始值),把新顺序落盘。
            if drag.source_index != drag.origin_index {
                self.on_shell_layout_changed();
            }
            return;
        };
        let Some(kind) = rail::rail_cross_apply(
            &mut self.shell_layout.rail_layout,
            drag.source_side,
            drag.source_index,
            target_side,
            target_index,
        ) else {
            // 源栏只剩这一个面板,搬走会清空——挡住,状态已经在上面
            // `take()` 时清空,这里直接返回即可,`RailLayout` 未改动。
            return;
        };
        // 面板搬走后,若源栏原本正显示的就是它,那个 active view 就悬空了
        // ——不补救的话会跟目标栏同时显示同一个 `kind`,两侧渲染出重复的
        // 面板实例(重复的 widget id/图片纹理请求),曾在拖回来回几次后
        // 稳定复现 wgpu `StagingBelt` "still mapped" panic(见
        // 2026-08-20 崩溃排查)。源栏移除后必然还剩至少一个面板(`rail_
        // cross_apply` 不允许栏清空),落到它现在的第一个面板上。
        let source_view = match drag.source_side {
            Side::Left => &mut self.left_view,
            Side::Right => &mut self.right_view,
        };
        if *source_view == kind {
            *source_view = *self
                .shell_layout
                .rail_layout
                .side(drag.source_side)
                .first()
                .expect("rail_cross_apply 保证源栏搬空前至少剩一个面板");
        }

        // 被移动面板成为目标栏新 active,跟随"移动后在按钮所在一侧打开
        // 面板"的要求。跨栏移动结束后统一走 `on_shell_layout_changed`
        // (存盘 + 重算网格)。
        match target_side {
            Side::Left => {
                self.left_view = kind;
                self.left_collapsed = false;
            }
            Side::Right => {
                self.right_view = kind;
                self.right_collapsed = false;
            }
        }
        self.on_shell_layout_changed();
    }

    /// 当前是否正按住某个图标栏按钮(渲染侧据此把光标改成"抓取"把手,
    /// 同 `dragging_group` 对 `TabDrag` 的用法)。
    pub fn dragging_rail(&self) -> bool {
        self.rail_drag.is_some()
    }

    /// 当前是否正在拖拽文件树内的某一行(main.rs 全局左键松开靠它判断该不
    /// 该发 `TreeDragEnd` 收尾——同 `dragging_rail`/`dragging_tab` 的用法)。
    pub(crate) fn dragging_tree_item(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.files.is_dragging_tree_item())
    }

    /// 树内拖拽是否已确认(`Dragging` 阶段,见 `TreeDragPhase` 文档)——
    /// 供顶层 `view()` 判断要不要叠加 `files::tree_drag_ghost` 幽灵胶囊
    /// (同 `rail_drag_confirmed()` 驱动 `rail_drag_ghost` 的用法)。
    pub(crate) fn tree_drag_confirmed(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.files.tree_drag_confirmed())
    }

    /// 每次 `CursorMoved`(main.rs 调用)都判断一次:当前树内拖拽若还在
    /// `Pending`、且光标位移越过 [`tree_drag_past_threshold`]、按住时长
    /// 越过 [`tree_drag_held_long_enough`],就推进到 `Dragging`——这个
    /// 转换只发生一次(`confirm_tree_drag` 对已是 `Dragging` 的状态是
    /// no-op),之后 `TreeDragEnd` 的 `confirmed` 直接读这个结果,不必在
    /// 松开时重新算(见 `TreeDragPhase`/`Message::TreeDragRelease` 文档)。
    /// 返回是否真的发生了这次转换,供调用方决定要不要 `request_redraw`
    /// (转换会让行开始挂 `on_move`/显示抓取光标/幽灵胶囊,不重绘看不出来)。
    /// `left_mouse_down` 是硬性前提(见 `main.rs` 里 `left_mouse_down` 字段
    /// 文档):不管存好的按下坐标/时间戳算出来是否越过阈值,左键这一刻没
    /// 有物理按住就绝不确认——顺手把任何残留的 `tree_drag` 自愈清空(正常
    /// 路径下 `TreeDragRelease` 早该清过一次;还留着只可能是那次收尾因为
    /// 某种原因没触发,不是一次合法的、仍在进行的拖拽)。
    pub(crate) fn maybe_confirm_tree_drag(&mut self, left_mouse_down: bool) -> bool {
        if !left_mouse_down {
            if let Some(ws) = self.active_workspace_mut() {
                ws.files.cancel_tree_drag();
            }
            return false;
        }
        let should_confirm = self.active_workspace().is_some_and(|ws| {
            ws.files.tree_drag_is_pending()
                && ws
                    .files
                    .tree_drag_press_pos()
                    .is_some_and(|p| tree_drag_past_threshold(p, self.last_cursor))
                && ws
                    .files
                    .tree_drag_armed_at()
                    .is_some_and(|t| tree_drag_held_long_enough(t.elapsed()))
        });
        if should_confirm && let Some(ws) = self.active_workspace_mut() {
            ws.files.confirm_tree_drag();
        }
        should_confirm
    }

    /// 分类树拖动移动是否有进行中的拖拽(含 `Pending`)——窗口事件据此决定要不要在
    /// 左键松开时发收尾消息(同 `dragging_tree_item`)。
    pub(crate) fn dragging_category(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.todo.category_drag().is_some())
    }

    /// 已确认(`Dragging`)——供顶层判断要不要重绘 / 换光标。
    pub(crate) fn category_drag_confirmed(&self) -> bool {
        self.active_workspace()
            .is_some_and(|ws| ws.todo.category_drag_confirmed())
    }

    /// Esc 取消进行中的分类拖拽。
    pub(crate) fn cancel_category_drag(&mut self) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.todo.cancel_category_drag();
        }
    }

    /// 每次 `CursorMoved` 调用。返回是否发生了状态变化(调用方据此请求重绘)。
    pub(crate) fn maybe_confirm_category_drag(&mut self, left_mouse_down: bool) -> bool {
        let cursor = self.last_cursor;
        let action = {
            let Some(ws) = self.active_workspace() else {
                return false;
            };
            todo::tick(
                ws.todo.category_drag(),
                left_mouse_down,
                cursor,
                std::time::Instant::now(),
            )
        };
        let Some(ws) = self.active_workspace_mut() else {
            return false;
        };
        match action {
            todo::Tick::Nothing => false,
            todo::Tick::Clear => {
                ws.todo.cancel_category_drag();
                true
            }
            todo::Tick::Confirm => {
                ws.todo.confirm_category_drag();
                true
            }
        }
    }

    /// 当前正被拖拽的面板种类(`None` = 未在拖拽)——视图层(`icon_rail`
    /// 源图标变淡 / `rail_drag_ghost` 幽灵图标取图标)据此判断"这是不是
    /// 我"。薄包装 `dragged_panel_kind` 自由函数(同 `rail_drag_move`
    /// 包装 `rail_drag_move_into` 的既有手法),不重复实现逻辑。
    pub fn dragged_panel_kind(&self) -> Option<PanelKind> {
        rail::dragged_panel_kind(&self.shell_layout.rail_layout, self.rail_drag)
    }

    /// `dragging_rail()` 为真(已按下武装)且光标已相对按下点位移超过
    /// [`RAIL_DRAG_VISUAL_THRESHOLD_PX`]——只有这时才算"确认是一次拖拽,
    /// 不是单击",视图层(`icon_rail` 源图标变淡/抓手光标、`rail_drag_
    /// ghost` 幽灵图标)一律看这个而不是 `dragging_rail()`,避免快速单击
    /// 也闪一下拖拽视觉(见 `RailDrag::press_pos` 文档)。`RailDragEnd` 的
    /// 收尾逻辑(`main.rs`/`end_rail_drag`)不受影响,继续按 `dragging_rail()`
    /// 判断,因为松手清理拖拽态这件事无论有没有越过阈值都要做。
    pub fn rail_drag_confirmed(&self) -> bool {
        self.rail_drag
            .is_some_and(|d| rail::rail_drag_past_threshold(d, self.last_cursor))
    }

    /// 结束页签拖拽:清掉拖拽态,若是项目页签组还把新顺序写盘。松开左键的
    /// 两条路径都会走到这里——winit 的 `MouseInput{Released}`(`TabDragEnd`)
    /// 与子 webview 上 JS 上报的 `mouseup`(`WebViewMouseUp`)——保证拖拽态
    /// 在任何情况下都不会残留。
    pub(crate) fn end_tab_drag(&mut self) {
        self.tab_drag_epoch = self.tab_drag_epoch.wrapping_add(1);
        self.tab_bar_dragging = false;
        if let Some(drag) = self.tab_drag.take()
            && drag.group == TabGroup::Project
        {
            // 项目页签顺序变了——写盘(同打开项目那条持久化路径)。
            self.persist_open_projects();
        }
    }

    /// 项目树右键菜单是否打开(main.rs Esc 键路由用)。
    pub fn context_menu_open(&self) -> bool {
        self.files.context_menu_is_some()
            || self.files.tab_context_menu_is_some()
            || self.project_link_menu.is_some()
            || self.project_memory_menu.is_some()
            || self.text_input_menu.is_some()
            || self.database_source_menu.is_some()
            || self.preview_context_menu.is_some()
    }

    /// 输入框右键菜单是否打开(main.rs Esc 键路由用)。
    pub fn text_input_menu_open(&self) -> bool {
        self.text_input_menu.is_some()
    }

    /// main.rs 在 `dispatch` 循环之后取走一次,取到即消费——见
    /// `pending_native_menu_edit_key` 字段文档。
    pub(crate) fn take_pending_native_menu_edit_key(
        &mut self,
    ) -> Option<(char, iced_widget::core::widget::Id)> {
        self.pending_native_menu_edit_key.take()
    }

    /// main.rs 读取"本帧若产生右上角输入框右键菜单动作,要作用到的输入
    /// 焦点",清空后返回。`TextInputMenuOpen` 时写入,供复制/粘贴作用于
    /// 被右键的输入。
    pub fn take_pending_text_input_focus(&mut self) -> Option<iced_widget::core::widget::Id> {
        self.pending_text_input_focus.take()
    }

    /// main.rs 读取"输入框右键菜单当前要作用的输入 id"。菜单展开时
    /// `TextInputMenuOpen` 已写入 `target`,main.rs 在合成复制/粘贴键盘事件前
    /// 用它把焦点再补一次到被右键的输入(保证作用于它而不是别的)。
    pub fn text_input_menu_target_id(&self) -> Option<iced_widget::core::widget::Id> {
        self.text_input_menu.as_ref().map(|m| m.target.id.clone())
    }

    /// Project 面板链接行右键菜单是否打开(main.rs Esc 键路由用)。
    pub fn project_link_context_menu_open(&self) -> bool {
        self.project_link_menu.is_some()
    }

    /// Project 面板共享记忆树右键菜单是否打开(main.rs Esc 键路由用)。
    pub fn project_memory_context_menu_open(&self) -> bool {
        self.project_memory_menu.is_some()
    }

    /// 打开 Project 面板共享记忆树的"新建记忆"右键菜单。`kind` 为右键所在
    /// 类型文件夹的分类(预填到新建表单)。
    pub(crate) fn project_memory_context_menu(&mut self, kind: Option<String>) {
        self.files.close_context_menu();
        self.project_link_menu = None;
        #[cfg(target_os = "macos")]
        {
            let (x, y) = self.files.last_right_click();
            let items = project_memory_menu_items(kind.clone(), self.locale.active_locale());
            if let Some(msg) = self.menu_show(items, (x, y)) {
                self.update(msg);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let (x, y) = self.files.last_right_click();
            self.project_memory_menu = Some(ProjectMemoryMenu { x, y, kind });
        }
    }

    /// 数据库面板数据源树 header 行右键菜单是否打开(main.rs Esc 键路由用)。
    pub fn database_source_context_menu_open(&self) -> bool {
        self.database_source_menu.is_some()
    }

    /// 打开数据库面板数据源树 header 行的右键菜单(测试连接/编辑/删除/
    /// 刷新)。与文件树右键菜单互斥(坐标复用 `files.last_right_click`)。
    pub(crate) fn database_source_context_menu(&mut self, source_id: String) {
        self.files.close_context_menu();
        #[cfg(target_os = "macos")]
        {
            let (x, y) = self.files.last_right_click();
            let expanded = self
                .active_workspace()
                .is_some_and(|ws| ws.database.is_expanded(&source_id));
            let items =
                database_source_menu_items(&source_id, expanded, self.locale.active_locale());
            if let Some(msg) = self.menu_show(items, (x, y)) {
                self.update(msg);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let (x, y) = self.files.last_right_click();
            self.database_source_menu = Some(DatabaseSourceMenu { x, y, source_id });
        }
    }

    /// 打开 Project 面板「项目文档 / Agent 记忆」链接行的删除右键菜单。与
    /// 文件树右键菜单互斥(坐标复用 `files.last_right_click`)。
    pub(crate) fn project_link_context_menu(
        &mut self,
        target: project::links::LinkTarget,
        index: usize,
    ) {
        self.files.close_context_menu();
        // 右击即选中该行:从对应链接列表取下标项路径,标记到
        // `project_panel.selected_link`(参考文件树 `ContextMenuOpen` 同时选中)。
        if let Some(path) = self
            .active_workspace()
            .and_then(|ws| ws.project_panel.link_path_at(target, index))
        {
            self.with_focused_project(|ws, _io| {
                ws.project_panel.set_selected_link(path);
            });
        }
        #[cfg(target_os = "macos")]
        {
            let (x, y) = self.files.last_right_click();
            let items = project_link_menu_items(target, index, self.locale.active_locale());
            if let Some(msg) = self.menu_show(items, (x, y)) {
                self.update(msg);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let (x, y) = self.files.last_right_click();
            self.project_link_menu = Some(ProjectLinkMenu {
                x,
                y,
                target,
                index,
            });
        }
    }

    /// 打开分类树节点的右键菜单。坐标复用 `files.last_right_click()`
    /// (同 `project_link_context_menu` 的既有接线方式)。
    pub(crate) fn todo_category_context_menu(&mut self, id: Option<i64>) {
        self.files.close_context_menu();
        #[cfg(target_os = "macos")]
        {
            let (x, y) = self.files.last_right_click();
            let sibling_parent_id = id.and_then(|id| {
                self.active_workspace().and_then(|ws| {
                    ws.todo
                        .categories()
                        .iter()
                        .find(|c| c.id == id)
                        .and_then(|c| c.parent_id)
                })
            });
            let items =
                category_context_menu_items(id, sibling_parent_id, self.locale.active_locale());
            if let Some(msg) = self.menu_show(items, (x, y)) {
                self.update(msg);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let (x, y) = self.files.last_right_click();
            self.category_context_menu = Some(CategoryContextMenu { x, y, id });
        }
    }

    /// Todo 分类树节点右键菜单是否打开(main.rs Esc 键路由用)。
    pub fn category_context_menu_open(&self) -> bool {
        self.category_context_menu.is_some()
    }

    /// Agent 选择菜单是否打开(main.rs Esc 键路由用)。
    pub fn agent_picker_open(&self) -> bool {
        self.active_workspace()
            .map(|ws| ws.agent_picker_open)
            .unwrap_or(false)
    }

    /// 顶栏新增项目菜单是否打开(main.rs Esc 键路由用)。
    pub fn project_add_menu_open(&self) -> bool {
        self.project_add_menu_open
    }

    /// 当前激活预览 tab 是否走原生渲染。main.rs 键盘路由用:原生预览是就地可
    /// 写的非模态编辑器,还要求键盘焦点确实在预览列(`current_focus ==
    /// FocusIntent::Preview`),否则用户正在打字给终端时,只因为预览列背景里
    /// 开着一个原生 tab 就会把按键错误地拦下来。
    pub fn active_preview_tab_has_native_editor(&self, kind: PanelKind) -> bool {
        // 应用面板没有原生预览 tab;`preview_pane` 对未知面板会退到 Files 的窗格,会误拦应用的键盘。
        if matches!(kind, PanelKind::App(_)) {
            return false;
        }
        self.active_workspace()
            .map(|ws| ws.active_preview_tab_has_native_editor(kind))
            .unwrap_or(false)
    }

    /// `kind` 预览面板的 Find 条当前是否显示。main.rs Esc/⌘ 键盘路由据此决定在
    /// 原生预览闸门里先吃哪些键(Esc 关条/⌘G 步进只在有条时可行动)。
    pub fn preview_find_bar_open(&self, kind: PanelKind) -> bool {
        self.active_workspace()
            .map(|ws| ws.preview_find_bar_open(kind))
            .unwrap_or(false)
    }

    /// Find 条是否正压在 `kind` 面板的 webview(flyfish)预览之上——即该面板
    /// 当前有个 `is_webview` 的 Find 会话开着。语义用来让 `preview_desired`
    /// 把对应 webview 矩形下推 `PREVIEW_FIND_BAR_HEIGHT`,给 iced Find 条让出
    /// 顶部那一条(webview 是原生子视图、不听 iced 绘制顺序,必须显式缩小它
    /// 而不是指望层级遮挡)。
    pub fn preview_find_bar_over_webview(&self, kind: PanelKind) -> bool {
        self.active_workspace()
            .map(|ws| ws.preview_find_bar_open(kind) && ws.preview_find_is_webview(kind))
            .unwrap_or(false)
    }

    /// 窗口化大文件整文件搜索条是否压在 `kind` 面板的 editor host webview 之上。
    /// 语义同 `preview_find_bar_over_webview`:让 `preview_desired` 把 editor
    /// webview 矩形下推一个条高,给 iced 搜索条让位。
    pub fn preview_large_file_search_bar_open(&self, kind: PanelKind) -> bool {
        self.active_workspace()
            .map(|ws| ws.preview_large_file_search_bar_open(kind))
            .unwrap_or(false)
    }

    /// T10 冲突条是否压在 `kind` 面板的 editor webview 之上。语义同
    /// `preview_find_bar_over_webview`:让 `preview_desired` 把 webview 矩形
    /// 下推一个条高,给 iced 冲突条让位。
    pub fn preview_conflict_bar_over_webview(&self, kind: PanelKind) -> bool {
        self.active_workspace()
            .map(|ws| ws.preview_conflict_active(kind))
            .unwrap_or(false)
    }

    /// 取走 `kind` 面板 webview(flyfish)档 Find 待下发动作 + 查询词 + 大小写
    /// 开关,供 `window_events::apply_pending_preview_find` 注入 flyfish JS。
    pub fn take_preview_webview_find(
        &mut self,
        kind: PanelKind,
    ) -> Option<(crate::preview::WebviewFindAction, String, bool)> {
        self.active_workspace_mut()
            .and_then(|ws| ws.take_preview_webview_find(kind))
    }

    /// 取走 `kind` 面板 webview(flyfish)档待清理的 webview 池 key。
    pub fn take_preview_webview_find_clear(&mut self, kind: PanelKind) -> Option<usize> {
        self.active_workspace_mut()
            .and_then(|ws| ws.take_preview_webview_find_clear(kind))
    }

    /// 每帧渲染循环读走 `preview::CaptureFindFocus` 查到的真实焦点态后写进
    /// 当前工作区。
    pub fn set_find_query_focused(&mut self, kind: PanelKind, focused: bool) {
        if let Some(ws) = self.active_workspace_mut() {
            ws.set_find_query_focused(kind, focused);
        }
    }

    /// 取走"双击顶栏空白处"待处理标记(取走即清零)。main.rs 在派发完
    /// 消息后轮询这个方法,命中就调用 `window.set_maximized(!window.
    /// is_maximized())`——`App` 自己不持有 `Window` 句柄,做不到这一步。
    pub fn take_pending_zoom_toggle(&mut self) -> bool {
        std::mem::take(&mut self.pending_zoom_toggle)
    }

    /// 全局 UI 缩放改了之后,main.rs 轮询这个标记把新 scale 应用到所有
    /// 已存在的预览/浏览器 webview(新的 webview 由 `sync_webview_pool`
    /// 在创建时按当前 scale 初始化,不依赖本标记)。
    pub fn take_pending_preview_zoom(&mut self) -> bool {
        std::mem::take(&mut self.pending_preview_zoom)
    }

    /// 终端光标的窗口逻辑坐标 `(x, y_底, 行高)`,给 main.rs 在没有任何原生
    /// `text_input` 要 IME 时(`InputMethod::Disabled`,即终端聚焦——终端
    /// 不是 iced 控件,没有这套机制)设候选窗位置用。原生 `text_input`
    /// 聚焦要 IME 的情况(地址栏/意见框/搜索框/……)现在统一由 main.rs 直接
    /// 读 `UserInterface::update()` 返回的 `InputMethod::Enabled { cursor,
    /// .. }` 处理,不再靠这里手写特判(2026-08-21 修复:`input_method` 字段
    /// 此前被丢弃,原生控件的候选窗一律钉在这份终端光标算法给出的位置,
    /// 组字预览文字也压根没地方画出来)。单元格尺寸由 pane 像素 ÷ 网格
    /// 推出,不依赖字号常量。
    pub fn ime_cursor_area(&self, window_w: f32, window_h: f32) -> (f32, f32, f32) {
        let state = self.shell_state();
        let (pane_w, pane_h) = terminal_pane_pixel_size(window_w, window_h, &state);
        let cell_w = pane_w / self.cols.max(1) as f32;
        let line_h = pane_h / self.rows.max(1) as f32;
        let right_w = right_zone_width(window_w, &state);
        // `PanelKind::Agent` 面板未镜像时,实际渲染顺序是 `[terminal,
        // divider, list]`(内容在前,见 `app.rs` 的 `PanelKind::Agent`
        // 分支 `else` 臂)——跟 `pair_columns` 的内建默认("mirrored=false
        // → list 先")相反,必须传 `!mirrored`,否则算出来的内容列起点会
        // 多算上一整个 list 宽度(2026-08-22 实测调试日志确认:候选窗
        // x 坐标比实际光标多偏了正好一个 `list_w` 的量,同 `webview_
        // geometry.rs` 的 `Conversations`/`Web` 两处同款手法)。
        let mirrored =
            state.layout.rail_layout.side_of(PanelKind::Agent) != PanelKind::Agent.default_side();
        let cols = pair_columns(
            pair_content_width(right_w),
            state.dims.agent_split,
            !mirrored,
        );
        let m = theme::region::right_zone().margin;
        let x0 = window_w - byteui::theme::geometry::icon_rail_width() - right_w
            + cols.content_x
            + 8.0
            + m.left;
        // 终端网格上方 chrome:顶栏 44 + 上 padding 8 + tab 栏 30 + spacing 4(header 已去,P1L #4)
        let y0 = crate::chrome::global_alert::chrome_top_height() + 8.0 + 30.0 + 4.0;
        let (col, row) = self
            .active_workspace()
            .and_then(|ws| ws.tabs.get(ws.active))
            .map(|t| {
                // 光标不可信(全屏重绘型 TUI 未发 `?25h` 显示光标,实测
                // CodeBuddy CLI——见 `term_view.rs` 画方块光标那处同款
                // `cursor_visible()` 判断的文档)或正在回看历史
                // (`display_offset() > 0`)时,`model.cursor()` 只是一堆
                // 重绘期间移动/清行序列扫过后留下的陈旧坐标,跟视觉上
                // 光标实际所在毫无关系——不同 CLI 的终端更新习惯不同,
                // 表现就是"候选窗偏移量因 agent 而异"(2026-08-21 用户
                // 实测反馈)。退回"面板底部一行、列 0"这个粗略但不离谱的
                // 默认位置,好过让候选窗跳到跟视觉毫不相关的地方。
                if t.model.cursor_visible() && t.model.display_offset() == 0 {
                    t.model.cursor()
                } else {
                    (0usize, self.rows.max(1) as usize - 1)
                }
            })
            .unwrap_or((0, 0));
        // 组字预览期间 PTY 收不到字节,`model.cursor()` 原地不动——候选窗
        // 要跟着预览文字的末尾走(与 `term_view` 画预览的落点算法一致),
        // 否则用户敲得越多,候选窗越是钉在组字开始前的旧光标位置不跟手。
        let preedit_cols: usize = self
            .term_ime_preedit
            .as_deref()
            .map(|s| {
                s.chars()
                    .map(|c| {
                        unicode_width::UnicodeWidthChar::width(c)
                            .unwrap_or(1)
                            .max(1)
                    })
                    .sum()
            })
            .unwrap_or(0);
        let x = x0 + (col + preedit_cols) as f32 * cell_w;
        let y = y0 + (row as f32 + 1.0) * line_h; // 光标格底部,候选窗落其下方
        (x, y, line_h)
    }

    /// 当前应存在的"文件/项目预览"webview 清单(main.rs 差集同步用),
    /// 每条自带按其所在侧算好的矩形。左右两侧各自独立判断——`Files` 在
    /// 左栏、`Project` 在右栏可以同时非空(见 spec"webview 面板的镜像
    /// bounds(2026-08-19 Stage 4a 审阅后修订)"一节)。不在文件视图时
    /// 该侧整体不产出;进首页时两侧都不产出(原因见旧版注释:首页时
    /// 预览区根本不在屏上)。
    pub fn preview_desired(
        &self,
        window_width: f32,
        window_height: f32,
    ) -> Vec<(WebviewSpec, (f32, f32, f32, f32))> {
        if self.current_page == AppPage::Home {
            return Vec::new();
        }
        let Some(ws) = self.active_workspace() else {
            return Vec::new();
        };
        // `text_input_menu`(输入框右键剪切/复制/粘贴菜单)是屏幕空间
        // 单例、不区分左右哪一侧,按"两侧都可能被盖住"从宽处理——比如
        // 文件树搜索框右键时,菜单向下弹出恰好压在下方的预览 webview 上。
        // search 弹窗已迁独立原生窗口、file_history 也已迁独立窗口
        // (2026-09-18),都不需要再为它们隐藏 webview。12 个模态卡片弹窗
        // (5 个 confirm + 7 个定制宿主)也已全部迁到独立原生窗口
        // (2026-09-23,见 `platform::*_overlay`),同样不参与这里的隐藏
        // 判断——不要为它们再加分支。
        let app_modal_open = self.text_input_menu.is_some();
        let locale = self.locale.active_locale();
        let mut out = Vec::new();
        for side in [Side::Left, Side::Right] {
            let kind = match side {
                Side::Left => self.left_view,
                Side::Right => self.right_view,
            };
            // Git Log 右侧整列是提交详情网页(`dozer://git-commit-content/`):
            // 固定单槽、读只网页,数据由 Surface 推送给页面。
            if kind == PanelKind::GitLog {
                if self.git_log.content_webview_desired() {
                    let bounds = webview_geometry::git_commit_content_pane_bounds_for(
                        side,
                        window_width,
                        window_height,
                        &self.shell_state(),
                    );
                    if bounds.2 > 0.0 && bounds.3 > 0.0 {
                        let spec = WebviewSpec {
                            id: GIT_COMMIT_CONTENT_ID_OFFSET,
                            url: format!(
                                "dozer://git-commit-content/host.html?theme={}",
                                crate::preview::scheme_query_value()
                            ),
                            visible: !app_modal_open,
                            editor_binding: None,
                            reserve: None,
                            loading_generation: None,
                            surface: Some(self.git_commit_surface.id()),
                            park_offscreen: false,
                            display_i18n: None,
                        };
                        out.push((spec, bounds));
                    }
                }
                continue;
            }
            if kind == PanelKind::Usage {
                // 统计中(`math_curve` 动画)时不挂载——原生 iced 继续播动画。
                let content_desired = !ws.usage.loading();
                // 无筛选栏数据 / 被手动收起,内容独占整条配对宽。
                let list_visible =
                    ws.usage.has_agent_filter() && !self.list_collapsed(PanelKind::Usage);
                let bounds = crate::webview_geometry::usage_content_pane_bounds_for(
                    side,
                    window_width,
                    window_height,
                    &self.shell_state(),
                    content_desired,
                    list_visible,
                );
                if bounds.2 > 0.0 && bounds.3 > 0.0 {
                    let spec = WebviewSpec {
                        id: USAGE_CONTENT_ID_OFFSET,
                        url: format!(
                            "dozer://usage-content/host.html?theme={}",
                            crate::preview::scheme_query_value()
                        ),
                        visible: !app_modal_open,
                        editor_binding: None,
                        reserve: None,
                        loading_generation: None,
                        // 归属由共享宿主 Surface 显式校验(instance/slot/generation),
                        // 不带 URL/binding 猜测。
                        surface: Some(self.usage_surface.id()),
                        // 用量内容 webview 无隐藏预创建,不涉及离屏停放。
                        park_offscreen: false,
                        display_i18n: None,
                    };
                    out.push((spec, bounds));
                }
                continue;
            }
            if kind == PanelKind::CodeHealth {
                // 已失败(加载超时/渲染异常)时不挂载,原生占位页接管(见
                // `codehealth::content_pane`)。其余时候恒挂载——"扫描中"也由
                // webview 自己展示(保留旧结果 + 状态条)。
                let content_desired = self.codehealth_webview.failed().is_none();
                let bounds = crate::webview_geometry::codehealth_content_pane_bounds_for(
                    side,
                    window_width,
                    window_height,
                    &self.shell_state(),
                    content_desired,
                );
                if bounds.2 > 0.0 && bounds.3 > 0.0 {
                    let spec = WebviewSpec {
                        id: CODEHEALTH_CONTENT_ID_OFFSET,
                        url: format!(
                            "dozer://codehealth-content/host.html?theme={}",
                            crate::preview::scheme_query_value()
                        ),
                        visible: !app_modal_open,
                        editor_binding: None,
                        reserve: None,
                        loading_generation: None,
                        // 归属由共享宿主 Surface 显式校验(instance/slot/generation)。
                        surface: Some(self.codehealth_surface.id()),
                        park_offscreen: false,
                        display_i18n: None,
                    };
                    out.push((spec, bounds));
                }
                continue;
            }
            if kind == PanelKind::Todo {
                // 已失败(加载超时/渲染异常)时不挂载,原生占位页接管;列表与看板
                // 视图共用同一个网页。列表列收起时矩形由几何函数按
                // `todo_list_collapsed` 处理(内容独占整条配对宽),不在这里隐藏。
                let content_desired = self.todo_webview.failed().is_none();
                let bounds = crate::webview_geometry::todo_content_pane_bounds_for(
                    side,
                    window_width,
                    window_height,
                    &self.shell_state(),
                    content_desired,
                );
                if bounds.2 > 0.0 && bounds.3 > 0.0 {
                    let spec = WebviewSpec {
                        id: TODO_CONTENT_ID_OFFSET,
                        url: format!(
                            "dozer://todo-content/host.html?theme={}",
                            crate::preview::scheme_query_value()
                        ),
                        visible: !app_modal_open,
                        editor_binding: None,
                        reserve: None,
                        loading_generation: None,
                        surface: None,
                        park_offscreen: false,
                        display_i18n: None,
                    };
                    out.push((spec, bounds));
                }
                continue;
            }
            // 应用面板(bytehost A4b1):单栏 webview,地址由 `app_views` 给(A4b2 的启动流程写入,没写
            // 之前没有 spec,面板显示占位页)。被 iced 内浮层盖住时同样要隐藏。
            if let PanelKind::App(slot) = kind {
                let bounds = webview_geometry::content_pane_bounds_for(
                    side,
                    window_width,
                    window_height,
                    &self.shell_state(),
                );
                if bounds.2 > 0.0
                    && bounds.3 > 0.0
                    && let Some(spec) = self.app_views.spec(slot, !app_modal_open)
                {
                    out.push((spec, bounds));
                }
                continue;
            }
            if kind == PanelKind::GroupChat {
                // 已失败(加载超时/渲染异常)时不挂载,原生占位页接管。群列表列
                // 收起时矩形由几何函数按 `group_chat_list_collapsed` 处理(详情
                // 独占整条配对宽),不在这里隐藏。
                let content_desired = self.group_chat_webview.failed().is_none();
                let list_visible = !self.dims.group_chat_list_collapsed;
                let bounds = crate::webview_geometry::group_chat_content_pane_bounds_for(
                    side,
                    window_width,
                    window_height,
                    &self.shell_state(),
                    content_desired,
                    list_visible,
                    crate::webview_geometry::group_chat_header_height(
                        ws.group_chat.selected().is_some(),
                    ),
                );
                if bounds.2 > 0.0 && bounds.3 > 0.0 {
                    let Some(spec) = dozer_panel_group_chat::assets::group_chat_webview_spec(
                        false,
                        true,
                        "dozer",
                        crate::preview::scheme_query_value(),
                    ) else {
                        continue;
                    };
                    out.push((
                        WebviewSpec {
                            id: GROUP_CHAT_CONTENT_ID_OFFSET,
                            url: spec.url,
                            visible: !app_modal_open && spec.visible,
                            editor_binding: None,
                            reserve: None,
                            loading_generation: None,
                            surface: None,
                            park_offscreen: spec.park_offscreen,
                            display_i18n: None,
                        },
                        bounds,
                    ));
                }
                continue;
            }
            // T8:PlantUML Rendered host 的 reserve 线索需要 `(project, panel)`
            // 归属——与下方 URL 绑定注入同源。project 未加载时用占位 id 0
            // (此时 `if let Some(project)` 分支不会注入绑定,也不会有 PlantUML
            // host 进入池)。
            let reserve_project_id = ws.project.as_ref().map(|p| p.id).unwrap_or(0);
            let (mut specs, id_offset): (Vec<WebviewSpec>, usize) = match kind {
                PanelKind::Files => (
                    ws.preview
                        .desired_webviews(reserve_project_id, kind.into(), locale)
                        .into_iter()
                        .map(WebviewSpec::from)
                        .collect::<Vec<_>>(),
                    0,
                ),
                PanelKind::Project => (
                    ws.project_preview
                        .desired_webviews(reserve_project_id, kind.into(), locale)
                        .into_iter()
                        .map(WebviewSpec::from)
                        .collect::<Vec<_>>(),
                    PROJECT_PREVIEW_ID_OFFSET,
                ),
                PanelKind::Conversations => (
                    crate::workspace::review_webview_spec(ws.conversations.review.as_ref(), locale),
                    CONVERSATION_REVIEW_ID_OFFSET,
                ),
                _ => continue,
            };
            if let Some(project) = &ws.project {
                match kind {
                    PanelKind::Files => specs.extend(
                        ws.preview
                            .desired_editor_webviews(
                                project.id,
                                crate::preview::ViewerPanel::Files,
                                locale,
                            )
                            .into_iter()
                            .map(WebviewSpec::from),
                    ),
                    PanelKind::Project => specs.extend(
                        ws.project_preview
                            .desired_editor_webviews(
                                project.id,
                                crate::preview::ViewerPanel::Project,
                                locale,
                            )
                            .into_iter()
                            .map(WebviewSpec::from),
                    ),
                    _ => {}
                }
                // 对照期:严格 JSON Tree 的 vanilla-jsoneditor host。
                match kind {
                    PanelKind::Files => specs.extend(
                        ws.preview
                            .desired_json_webviews(
                                project.id,
                                crate::preview::ViewerPanel::Files,
                                locale,
                            )
                            .into_iter()
                            .map(WebviewSpec::from),
                    ),
                    PanelKind::Project => specs.extend(
                        ws.project_preview
                            .desired_json_webviews(
                                project.id,
                                crate::preview::ViewerPanel::Project,
                                locale,
                            )
                            .into_iter()
                            .map(WebviewSpec::from),
                    ),
                    _ => {}
                }
                // Tabular Grid 视图的 ag-grid webview host。
                match kind {
                    PanelKind::Files => specs.extend(
                        ws.preview
                            .desired_tabular_webviews(
                                project.id,
                                crate::preview::ViewerPanel::Files,
                                locale,
                            )
                            .into_iter()
                            .map(WebviewSpec::from),
                    ),
                    PanelKind::Project => specs.extend(
                        ws.project_preview
                            .desired_tabular_webviews(
                                project.id,
                                crate::preview::ViewerPanel::Project,
                                locale,
                            )
                            .into_iter()
                            .map(WebviewSpec::from),
                    ),
                    _ => {}
                }
                // T9:Flyfish host 的稳定绑定(project/panel/tab/document)写进
                // URL,host 事件经 envelope 回传时由 Rust 校验归属,JS 不能自报。
                for s in &mut specs {
                    if crate::preview::hosts_rendered_binding(&s.url) {
                        let doc = format!("p{}-t{}", project.id, s.id);
                        s.url.push_str(&format!(
                            "&proj={}&panel={}&tab={}&doc={}",
                            project.id,
                            crate::preview::panel_token(kind.into()),
                            s.id,
                            crate::preview::encode_component(&doc),
                        ));
                    }
                }
            }
            // tab 栏"溢出下拉"(V 按钮)向下弹,原生浮层会被本侧 webview
            // 盖住(webview 恒在 iced 内容之上)——按该侧对应的
            // `*_tab_overflow_anchor` 是否展开,同 `app_modal_open` 一并
            // 强制隐藏(见 `tab_widget::tab_overflow_menu` 文档)。
            let tab_overflow_open = match kind {
                PanelKind::Files => ws.preview_tab_overflow_anchor.is_some(),
                PanelKind::Project => ws.project_preview_tab_overflow_anchor.is_some(),
                _ => false,
            };
            // Files 右键菜单/Project 链接右键菜单/Conversations agent
            // 筛选下拉——同款"面板内浮层盖住 webview"场景,按当前面板种类
            // 分别判断(见 `webview_hidden_by_panel_popup` 文档)。预览 tab 右键
            // 菜单同样盖住 webview,按菜单所属面板(`tab_context_menu.kind`)命中。
            let tab_menu_covers_this = self.files.tab_context_menu().is_some_and(|m| {
                matches!(
                    (files::state::panel_kind_of(m.kind), kind),
                    (crate::app::PanelKind::Files, crate::app::PanelKind::Files)
                        | (
                            crate::app::PanelKind::Project,
                            crate::app::PanelKind::Project
                        )
                )
            });
            let preview_menu_covers_this = self
                .preview_context_menu
                .as_ref()
                .is_some_and(|m| m.panel == kind);
            let panel_popup_open = webview_hidden_by_panel_popup(
                kind,
                self.files.context_menu_is_some() || tab_menu_covers_this,
                self.project_link_menu.is_some() || self.project_memory_menu.is_some(),
                ws.conversations.agent_picker_open(),
                preview_menu_covers_this,
            );
            let mut bounds = webview_geometry::content_pane_bounds_for(
                side,
                window_width,
                window_height,
                &self.shell_state(),
            );
            // webview(flyfish)档 Find 条打开时,它压在 webview 之上(原生子视图
            // 不听 iced 绘制顺序)——把 webview 矩形下推 + 压低一个 Find 条高,
            // 给 iced 那一条让位(同 `App::preview_find_bar_over_webview` 文档)。
            if self.preview_find_bar_over_webview(kind)
                || self.preview_large_file_search_bar_open(kind)
                || self.preview_conflict_bar_over_webview(kind)
            {
                let h = crate::preview::PREVIEW_FIND_BAR_HEIGHT;
                bounds.1 += h;
                bounds.3 = (bounds.3 - h).max(0.0);
            }
            // 项目面板的记忆页签:记忆在前台时页签栏占一行、预览 webview 整个藏起;
            // 已打开但切去看文件时仍显示文件预览,不占这份高度。
            let memory_in_front = kind == PanelKind::Project && ws.project_panel.memory_front();
            if memory_in_front {
                let h = crate::workspace::MEMORY_TAB_BAR_HEIGHT;
                bounds.1 += h;
                bounds.3 = (bounds.3 - h).max(0.0);
            }
            // 对话面板标题栏下还有一行原生的会话信息与按钮:原生子视图不听 iced
            // 绘制顺序,按同一个固定行高把 webview 下推。
            if kind == PanelKind::Conversations {
                let summary_shift = if ws.conversations.review.is_some() {
                    dozer_panel_conversations::summary_view::ACTIONS_ROW_HEIGHT
                        + crate::theme::region::review_content_pane().gap
                } else {
                    0.0
                };
                let old_y = bounds.1;
                let body_top = crate::host_adapters::conversations_panel::review_body_top_offset();
                let new_y = old_y - byteui::theme::geometry::preview_chrome_top_px()
                    + body_top
                    + summary_shift;
                bounds.1 = new_y;
                bounds.3 = (bounds.3 + old_y - new_y).max(0.0);
            }
            out.extend(specs.into_iter().map(|mut s| {
                s.id += id_offset;
                // 搜索弹窗/tab 溢出下拉/面板内浮层开着时,原生浮层盖住了
                // 预览区,原生 wry 子视图不听 iced 绘制顺序摆布,必须显式
                // visible=false 才能真正藏起来。
                if app_modal_open || tab_overflow_open || panel_popup_open || memory_in_front {
                    s.visible = false;
                }
                (s, bounds)
            }));
            // 记忆在前台:详情由固定单槽网页呈现(规则表单等原生态除外)。
            if memory_in_front && dozer_panel_project::memory_web::web_wanted(&ws.project_panel) {
                let file = webview_geometry::content_pane_bounds_for(
                    side,
                    window_width,
                    window_height,
                    &self.shell_state(),
                );
                // 记忆页签栏代替文件页签栏,正文从它下面开始。
                let y = file.1 - byteui::theme::geometry::preview_chrome_top_px()
                    + crate::workspace::MEMORY_TAB_BAR_HEIGHT;
                let rect = (file.0, y, file.2, (file.3 + file.1 - y).max(0.0));
                if rect.2 > 0.0 && rect.3 > 0.0 {
                    out.push((
                        WebviewSpec {
                            id: MEMORY_CONTENT_ID_OFFSET,
                            url: format!(
                                "dozer://memory-content/host.html?theme={}",
                                crate::preview::scheme_query_value()
                            ),
                            visible: !app_modal_open && !panel_popup_open,
                            editor_binding: None,
                            reserve: None,
                            loading_generation: None,
                            surface: None,
                            park_offscreen: false,
                            display_i18n: None,
                        },
                        rect,
                    ));
                }
            }
        }
        out
    }

    /// 浏览器域的 webview 清单,语义同 `preview_desired`,查独立的
    /// `Workspace::browser`。首页时矩形留空(main.rs 用 `home_browser_bounds`
    /// 单独覆盖,见调用处),工作区内按 `Web` 当前所在侧现算矩形。
    /// Complete ownership inventory, independent of panel visibility/focus.
    #[cfg(feature = "cef-browser")]
    pub(crate) fn cef_browser_inventory(&self) -> Vec<(crate::browser_native::Context, usize)> {
        use crate::browser_native::Context;
        let mut inventory: Vec<_> = self
            .home_browser
            .browser_tabs()
            .iter()
            .map(|(id, ..)| {
                (
                    Context {
                        project_id: None,
                        home: true,
                    },
                    *id,
                )
            })
            .collect();
        for project in &self.project_order {
            if let Some(WorkspaceSlot::Loaded(ws)) = self.projects.get(project) {
                inventory.extend(ws.browser.browser_tabs().iter().map(|(id, ..)| {
                    (
                        Context {
                            project_id: Some(*project),
                            home: false,
                        },
                        *id,
                    )
                }));
            }
        }
        inventory
    }

    pub fn browser_desired(
        &self,
        window_width: f32,
        window_height: f32,
    ) -> Vec<(WebviewSpec, (f32, f32, f32, f32))> {
        // 地址栏右键"剪切/复制/粘贴"菜单向下弹出,恰好压在下方的浏览器
        // webview 内容区上;file_history 已迁独立窗口(2026-09-18),不参与
        // 这里的显式隐藏;12 个模态卡片弹窗也已全部迁独立窗口
        // (2026-09-23,见 `platform::*_overlay`),同样不参与。原生 wry
        // 子视图不听 iced 绘制顺序摆布,必须显式 visible=false 才能真正藏
        // 起来。首页(`home_browser`)和工作区内(`ws.browser`)两条分支共用
        // 这一个判断。
        // 页签拖拽进行中也停放网页(规则与理由见 `browser_pages_hidden`)。
        let app_modal_open = browser_pages_hidden(
            self.text_input_menu.is_some(),
            self.tab_drag.is_some() || self.tab_bar_dragging,
        );
        // 首页右栏恒为全局浏览器(`home_browser`),与 `left_view` 无关——
        // 进首页就让它成为浏览器 webview 池的唯一来源,否则默认 URL 的 tab
        // 建了却永远等不到 webview(见 `sync_webview_pool`)。
        if self.current_page == AppPage::Home {
            return self
                .home_browser
                .desired_webviews()
                .into_iter()
                .map(crate::preview::WebviewSpec::from)
                .map(|mut s| {
                    if app_modal_open {
                        s.visible = false;
                    }
                    (s, (0.0, 0.0, 0.0, 0.0))
                })
                .collect();
        }
        let side = if self.left_view == PanelKind::Web {
            Side::Left
        } else if self.right_view == PanelKind::Web {
            Side::Right
        } else {
            return Vec::new();
        };
        let Some(ws) = self.active_workspace() else {
            return Vec::new();
        };
        let bounds = webview_geometry::content_pane_bounds_for(
            side,
            window_width,
            window_height,
            &self.shell_state(),
        );
        ws.browser
            .desired_webviews()
            .into_iter()
            .map(crate::preview::WebviewSpec::from)
            .map(|mut s| {
                if app_modal_open || !browser_page_shown(bounds) {
                    s.visible = false;
                }
                (s, bounds)
            })
            .collect()
    }

    /// 保证 `git_log` 状态跟得上"现在应该看哪个项目"——`git_log: State`
    /// 是 `App` 级字段,不是每个项目各自一份(不像 `Workspace.files`),
    /// 所以面板打开时(`PanelSelect`)和切项目页签时(`ProjectTabSwitch`/
    /// `ProjectTabOpened` 前台化/`ProjectTabClose` 焦点挪邻)都得调这个
    /// 方法对齐一次,否则 Git Log 面板开着的状态下切页签,提交图会停在上
    /// 一个项目不动,而同一面板里的 worktree 速览条(`ws.files.worktrees()`
    /// 是按项目取的)却已经跳到新项目——两者对不上。缓存已经是当前项目的
    /// 路径就不动(避免每次切页签都重算一遍),路径不一致就重建(走
    /// `request_project_refresh`,先清旧缓存让面板显示"加载中…"而不是
    /// 上一个项目的提交列表),没有项目就清空。调用前用
    /// `git_log_panel_active()` 判断 Git Log 面板是否开着才有意义。
    pub(crate) fn sync_git_log_to_active_project(&mut self) {
        let path = self
            .active_workspace()
            .and_then(|ws| ws.active_project_path());
        match path {
            Some(p) if self.git_log.cache_repo_path() != Some(p.as_path()) => {
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let emit = move |m| {
                    let _ = proxy.send_event(Message::GitLog(m));
                };
                git_log::request_project_refresh(
                    &mut self.git_log,
                    p,
                    git_log::DEFAULT_MAX_COMMITS,
                    &handle,
                    emit,
                );
            }
            None => {
                self.git_log = git_log::State::default();
            }
            _ => {}
        }
    }

    /// Git Log 面板当前是否开着(任意一栏的 active view 是它)。图标栏拖拽
    /// 换栏(rail-panel-drag-relocation)之后 GitLog 可能挂在右栏,切项目
    /// 页签时的同步判断不能只看 `left_view`——否则右栏开着 Git Log 的项目
    /// 切过来,面板会一直停在上一份(上一个项目的)缓存上。
    pub(crate) fn git_log_panel_active(&self) -> bool {
        self.left_view == PanelKind::GitLog || self.right_view == PanelKind::GitLog
    }
}

/// 浏览器网页此刻要不要藏起来:iced 浮层(输入框右键菜单)会被原生子视图盖住;页签拖拽进行中也要藏——
/// 原生子视图收不到、也不转发鼠标松开,拖进网页区松手会让拖拽永远结束不了,而不可信网页里没有脚本替它上报 `mouseup`。
pub(crate) fn browser_pages_hidden(text_input_menu_open: bool, tab_drag_active: bool) -> bool {
    text_input_menu_open || tab_drag_active
}

/// Whether the panel gives the page any room. A page without it must be hidden from the
/// engine, not just shrunk, or it keeps rendering where nobody can see it.
fn browser_page_shown((_, _, width, height): (f32, f32, f32, f32)) -> bool {
    width > 0.0 && height > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::open_projects;

    #[test]
    fn a_page_with_no_area_is_not_shown() {
        // A collapsed panel keeps the page but gives it a zero rectangle.
        assert!(!browser_page_shown((0.0, 0.0, 0.0, 0.0)));
        assert!(!browser_page_shown((10.0, 10.0, 0.0, 600.0)));
        assert!(!browser_page_shown((10.0, 10.0, 600.0, 0.0)));
        assert!(browser_page_shown((10.0, 10.0, 600.0, 400.0)));
    }
    use crate::workspace::{Workspace, split_portions};
    use dozer_core::protocol::ProjectInfo;
    use std::collections::HashMap;
    use std::sync::Arc;

    /// `tree_drag_past_threshold` 同款三条用例(同 `tab_drag_past_threshold`
    /// 的对应测试)——2026-09 用户实测反馈"点一下目录就报'不能把目录移到
    /// 它自己或其子目录里'"的根因防回归测试:单击时按下瞬间到抬起前的
    /// 亚像素抖动不该被当成一次真实拖拽。
    #[test]
    fn tree_drag_past_threshold_false_when_cursor_has_not_moved() {
        assert!(!tree_drag_past_threshold((100.0, 100.0), (100.0, 100.0)));
        assert!(!tree_drag_past_threshold((100.0, 100.0), (101.0, 100.0)));
    }

    #[test]
    fn tree_drag_past_threshold_false_when_exactly_at_threshold() {
        assert!(!tree_drag_past_threshold(
            (0.0, 0.0),
            (TREE_DRAG_CONFIRM_THRESHOLD_PX, 0.0)
        ));
    }

    #[test]
    fn tree_drag_past_threshold_true_once_cursor_moves_past_it() {
        assert!(tree_drag_past_threshold(
            (0.0, 0.0),
            (TREE_DRAG_CONFIRM_THRESHOLD_PX + 1.0, 0.0)
        ));
    }

    /// 2026-09 用户实测反馈(带日志实锤):快速点两下目录,第二下按下到
    /// 松开之间光标真的位移了 ~32px(trackpad 一次快速点按/移开的正常
    /// 抖动量级,超过了 [`TREE_DRAG_CONFIRM_THRESHOLD_PX`]),被判定为一次
    /// "确认的拖拽"并真的把目录移走了——纯距离阈值挡不住这类快速划动。
    /// 加一道"按住时长"门槛:`tree_drag_held_long_enough` 要求按下到松开
    /// 之间至少过了 [`TREE_DRAG_MIN_HOLD_DURATION`],配合距离阈值(两者都要
    /// 满足)才判定为真实拖拽——真正拖拽文件到目标目录、看着高亮再松手,
    /// 耗时远比一次快速点按长。
    #[test]
    fn tree_drag_held_long_enough_false_for_a_quick_flick() {
        assert!(!tree_drag_held_long_enough(
            std::time::Duration::from_millis(30)
        ));
    }

    #[test]
    fn tree_drag_held_long_enough_false_exactly_at_threshold() {
        assert!(!tree_drag_held_long_enough(TREE_DRAG_MIN_HOLD_DURATION));
    }

    #[test]
    fn tree_drag_held_long_enough_true_once_held_past_threshold() {
        assert!(tree_drag_held_long_enough(
            TREE_DRAG_MIN_HOLD_DURATION + std::time::Duration::from_millis(1)
        ));
    }

    /// Files 面板右键菜单开着时该隐藏该侧 webview——同 `tab_overflow_open`
    /// 的既有口径,只是浮层换成了文件树右键菜单(`crate::chrome::menu.rs` 文档里
    /// "唯一基准"的那个)。
    #[test]
    fn webview_hidden_by_panel_popup_files_context_menu_open() {
        assert!(webview_hidden_by_panel_popup(
            PanelKind::Files,
            true,
            false,
            false,
            false,
        ));
    }

    /// Project 面板链接行右键菜单开着时该隐藏该侧 webview。
    #[test]
    fn webview_hidden_by_panel_popup_project_link_menu_open() {
        assert!(webview_hidden_by_panel_popup(
            PanelKind::Project,
            false,
            true,
            false,
            false,
        ));
    }

    /// Conversations 面板 agent 筛选下拉开着时该隐藏该侧 webview。
    #[test]
    fn webview_hidden_by_panel_popup_conversations_agent_picker_open() {
        assert!(webview_hidden_by_panel_popup(
            PanelKind::Conversations,
            false,
            false,
            true,
            false,
        ));
    }

    /// 预览选区右键菜单要能隐藏**任意**承载预览 webview 的面板,不止
    /// `PanelKind::Files`——回归测试:之前的实现把这个标志并进了只在
    /// `kind == PanelKind::Files` 时才生效的 `files_context_menu_open`
    /// 分支,导致 Project/GitLog/Database 等面板下标志被静默丢弃,webview
    /// 会盖住新弹出的"发送给 Agent"菜单。这里直接调生产代码
    /// `webview_hidden_by_panel_popup`(不是像之前那样只断言
    /// `Option::is_some_and` 本身),真正锁定这条路径。
    #[test]
    fn webview_hidden_by_panel_popup_preview_menu_covers_non_files_panel() {
        assert!(webview_hidden_by_panel_popup(
            PanelKind::Project,
            false,
            false,
            false,
            true,
        ));
    }

    /// 预览选区右键菜单标志为假时,不应该无差别隐藏其他面板——防止上面
    /// 那条回归测试是靠"参数顺序传错、结果恰好为真"这种方式假通过。
    #[test]
    fn webview_hidden_by_panel_popup_false_when_preview_menu_flag_is_false() {
        assert!(!webview_hidden_by_panel_popup(
            PanelKind::Project,
            false,
            false,
            false,
            false,
        ));
    }

    /// 标志位为真,但当前面板种类对不上——不该被误伤隐藏(比如 Project
    /// 链接菜单开着,但这一侧现在显示的是 Files)。
    #[test]
    fn webview_hidden_by_panel_popup_false_when_kind_mismatches_the_open_flag() {
        assert!(!webview_hidden_by_panel_popup(
            PanelKind::Files,
            false,
            true,
            false,
            false,
        ));
    }

    /// 没有 webview 的面板种类(如 Todo)恒不隐藏,即便四个标志全为真——
    /// 这几个标志本就不该对这类面板产生任何效果。
    #[test]
    fn webview_hidden_by_panel_popup_false_for_panel_kinds_without_a_webview() {
        assert!(!webview_hidden_by_panel_popup(
            PanelKind::Todo,
            true,
            true,
            true,
            true,
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn project_link_menu_items_has_single_delete_entry() {
        let items = project_link_menu_items(project::links::LinkTarget::Docs, 2, "en");
        assert_eq!(items.len(), 1);
        assert!(matches!(
            items[0],
            crate::chrome::native_menu::Item::Entry {
                msg: Message::Project(project::Message::LinkRemove { index: 2, .. }),
                ..
            }
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn text_input_menu_items_locks_cut_copy_for_secure_field() {
        let target = TextInputTarget {
            id: iced_widget::core::widget::Id::new("x"),
            secure: true,
        };
        let items = text_input_menu_items(&target, "en");
        let cut_enabled = items.iter().find_map(|i| match i {
            crate::chrome::native_menu::Item::Entry {
                msg: Message::TextInputMenuCut,
                enabled,
                ..
            } => Some(*enabled),
            _ => None,
        });
        assert_eq!(cut_enabled, Some(false));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn text_input_menu_items_enables_cut_copy_for_normal_field() {
        let target = TextInputTarget {
            id: iced_widget::core::widget::Id::new("x"),
            secure: false,
        };
        let items = text_input_menu_items(&target, "en");
        let cut_enabled = items.iter().find_map(|i| match i {
            crate::chrome::native_menu::Item::Entry {
                msg: Message::TextInputMenuCut,
                enabled,
                ..
            } => Some(*enabled),
            _ => None,
        });
        assert_eq!(cut_enabled, Some(true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn text_input_menu_items_always_has_four_entries() {
        let target = TextInputTarget {
            id: iced_widget::core::widget::Id::new("x"),
            secure: false,
        };
        assert_eq!(text_input_menu_items(&target, "en").len(), 4);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn database_source_menu_items_locks_refresh_when_not_expanded() {
        let items = database_source_menu_items("pg-main", false, "en");
        let refresh_enabled = items.iter().find_map(|i| match i {
            crate::chrome::native_menu::Item::Entry {
                msg: Message::Database(database::Message::SchemaRefresh(_)),
                enabled,
                ..
            } => Some(*enabled),
            _ => None,
        });
        assert_eq!(refresh_enabled, Some(false), "未展开时刷新该锁定");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn database_source_menu_items_enables_refresh_when_expanded() {
        let items = database_source_menu_items("pg-main", true, "en");
        let refresh_enabled = items.iter().find_map(|i| match i {
            crate::chrome::native_menu::Item::Entry {
                msg: Message::Database(database::Message::SchemaRefresh(_)),
                enabled,
                ..
            } => Some(*enabled),
            _ => None,
        });
        assert_eq!(refresh_enabled, Some(true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn database_source_menu_items_always_has_four_entries() {
        assert_eq!(database_source_menu_items("pg-main", false, "en").len(), 4);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn category_context_menu_items_root_pseudo_node_has_only_new_category() {
        let items = category_context_menu_items(None, None, "en");
        assert_eq!(items.len(), 1);
        assert!(matches!(
            items[0],
            crate::chrome::native_menu::Item::Entry {
                msg: Message::Todo(todo::Message::CategoryNewSibling(None)),
                ..
            }
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn category_context_menu_items_real_node_has_full_action_set() {
        let items = category_context_menu_items(Some(7), Some(3), "en");
        assert_eq!(items.len(), 6, "新建子/同级、上移、下移、重命名、删除");
        let has_sibling_with_parent = items.iter().any(|i| {
            matches!(
                i,
                crate::chrome::native_menu::Item::Entry {
                    msg: Message::Todo(todo::Message::CategoryNewSibling(Some(3))),
                    ..
                }
            )
        });
        assert!(
            has_sibling_with_parent,
            "新建同级分类该挂到 sibling_parent_id"
        );
    }

    /// 复现验收反馈的核心机制:关 tab 后立刻退出,`event_loop.exit()` 不该
    /// 让在飞的 kill/总结 spawn 任务半路被丢弃——`join_pending_exit_tasks`
    /// 必须真的等它们跑完(而不是像修复前那样直接 drop `JoinHandle` 不管)。
    #[test]
    fn join_pending_exit_tasks_waits_for_spawned_tasks_to_finish() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ran_clone = ran.clone();
        let task = rt.spawn(async move {
            // 模拟一次真实的本地 UDS 往返耗时。
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            ran_clone.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        rt.block_on(join_pending_exit_tasks(
            vec![task],
            std::time::Duration::from_secs(2),
        ));
        assert!(
            ran.load(std::sync::atomic::Ordering::SeqCst),
            "预算充足时必须等 spawn 任务真正跑完,而不是提前放弃"
        );
    }

    /// 超预算的任务(daemon 卡死等极端情况)不能把退出流程无限期挂住——
    /// 放弃等待即可,不要求任务本身被中止。
    #[test]
    fn join_pending_exit_tasks_gives_up_after_budget_without_hanging() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let task = rt.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        let start = std::time::Instant::now();
        rt.block_on(join_pending_exit_tasks(
            vec![task],
            std::time::Duration::from_millis(50),
        ));
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "超预算必须尽快放弃等待,不能拖住退出流程"
        );
    }

    /// 没有任何在飞任务时(没关过 tab,或都已跑完)应该是零成本的直接返回。
    #[test]
    fn join_pending_exit_tasks_empty_list_returns_immediately() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let start = std::time::Instant::now();
        rt.block_on(join_pending_exit_tasks(
            Vec::new(),
            std::time::Duration::from_secs(2),
        ));
        assert!(start.elapsed() < std::time::Duration::from_millis(100));
    }

    fn loaded_slot(marker: &str) -> WorkspaceSlot {
        let mut ws = Workspace::empty_for_project_placeholder();
        ws.files.set_move_error(Some(marker.to_string()));
        WorkspaceSlot::Loaded(Box::new(ws))
    }

    fn slot_marker(slot: Option<&WorkspaceSlot>) -> Option<String> {
        match slot {
            Some(WorkspaceSlot::Loaded(ws)) => ws.files.move_error().map(String::from),
            _ => None,
        }
    }

    fn project_info(id: i64) -> ProjectInfo {
        ProjectInfo {
            id,
            path: format!("/tmp/p{id}"),
            name: format!("p{id}"),
            last_active_ms: 0,
            created_ms: 0,
            updated_ms: 0,
        }
    }

    #[test]
    fn project_name_falls_back_to_known_projects_when_not_open() {
        let open: HashMap<i64, WorkspaceSlot> = [(1, stub_slot(1))].into();
        let known = vec![project_info(2)];
        assert_eq!(
            super::project_name_in(&open, &known, 1).as_deref(),
            Some("p1")
        );
        assert_eq!(
            super::project_name_in(&open, &known, 2).as_deref(),
            Some("p2")
        );
        assert_eq!(super::project_name_in(&open, &known, 3), None);
    }

    fn stub_slot(id: i64) -> WorkspaceSlot {
        WorkspaceSlot::Stub {
            info: project_info(id),
            activity: None,
        }
    }

    /// 切页签的核心不变式:只改"当前是哪个页签",两个槽位的内容一个字节都
    /// 不动。设计文档 §2 的"切换永不销毁状态,只有关闭才销毁"整条就落在这
    /// 一个函数上——它若开始改写槽位内容,用户点一下别的页签就丢了工作现场。
    #[test]
    fn focus_project_tab_never_touches_slot_contents() {
        let mut projects = HashMap::new();
        projects.insert(1, loaded_slot("A"));
        projects.insert(2, loaded_slot("B"));
        let order = vec![1, 2];
        let mut active = Some(1);

        assert!(focus_project_tab(&projects, &mut active, 2));

        assert_eq!(active, Some(2));
        assert_eq!(slot_marker(projects.get(&1)).as_deref(), Some("A"));
        assert_eq!(slot_marker(projects.get(&2)).as_deref(), Some("B"));
        assert_eq!(order, vec![1, 2], "切页签不重排页签顺序");
        assert_eq!(projects.len(), 2, "切页签不新增/不删除槽位");
    }

    /// 点一个不存在的页签(脏顺序表/竞态)时原地放弃,不把 `active` 指到一个
    /// 没有槽位的 id 上——那会让 `active_workspace()` 恒为 `None`,界面空白。
    #[test]
    fn focus_project_tab_rejects_unknown_id() {
        let mut projects = HashMap::new();
        projects.insert(1, loaded_slot("A"));
        let mut active = Some(1);

        assert!(!focus_project_tab(&projects, &mut active, 42));
        assert_eq!(active, Some(1));
    }

    /// 关页签后焦点落到右邻;没有右邻取左邻;关光了就回"没有任何项目"。
    #[test]
    fn next_active_after_close_prefers_right_then_left() {
        assert_eq!(next_active_after_close(&[1, 2, 3], 2), Some(3), "右邻优先");
        assert_eq!(
            next_active_after_close(&[1, 2, 3], 3),
            Some(2),
            "末页签取左邻"
        );
        assert_eq!(next_active_after_close(&[1, 2, 3], 1), Some(2));
        assert_eq!(next_active_after_close(&[1], 1), None, "关光了没有下一个");
        assert_eq!(next_active_after_close(&[1, 2], 9), None, "不在表里");
    }

    /// 多项目并行最要紧的一条路由不变式:异步结果按**消息自带的**
    /// `project_id` 落地,与"此刻聚焦的是谁"完全无关。
    ///
    /// 场景就是 review 指出的那个持续性 bug:项目 A 的 agent 在后台跑,用户
    /// 正看着项目 B。A 的 `TermOutput(A, 0, ..)` 到达时,若按"投给当前聚焦的
    /// 项目"路由,`tab_by_id_mut(0)` 会命中 **B 的 tab 0**(每个项目的
    /// `next_tab_id` 都从 0 起编,两边的第一个 tab 必然同号),A 的输出就被
    /// 喂进了 B 的终端。这里断言两个方向都投对了人。
    #[test]
    fn async_results_route_by_project_id_not_by_focus() {
        let mut projects = HashMap::new();
        projects.insert(1, loaded_slot("A"));
        projects.insert(2, loaded_slot("B"));
        // "当前聚焦 B"——路由不该看这个值,这里只是把场景写全。
        let active = Some(2);

        // A 的异步结果(A 在后台)必须落到 A 身上。
        let ws = loaded_workspace_mut(&mut projects, 1).expect("A 已加载");
        assert_eq!(
            ws.files.move_error(),
            Some("A"),
            "后台项目的结果不能落到前台项目"
        );
        // 反向同理:B 的结果落到 B。
        let ws = loaded_workspace_mut(&mut projects, 2).expect("B 已加载");
        assert_eq!(ws.files.move_error(), Some("B"));
        assert_eq!(active, Some(2), "路由全程没有读过 active_project_id");
    }

    /// 投不到时静默丢弃,不 panic、不误投给别人:页签在结果回来前被关掉
    /// (槽位不存在),或目标还是没促成过的 `Stub`(不可能有在飞的会话结果)。
    #[test]
    fn async_results_are_dropped_when_target_is_gone_or_unpromoted() {
        let mut projects = HashMap::new();
        projects.insert(1, loaded_slot("A"));
        projects.insert(9, stub_slot(9));

        assert!(
            loaded_workspace_mut(&mut projects, 42).is_none(),
            "页签已关 → 丢弃"
        );
        assert!(
            loaded_workspace_mut(&mut projects, 9).is_none(),
            "Stub 没促成过,不可能有指向它的会话结果"
        );
        // 丢弃的那两条没有波及仍在的槽位。
        assert_eq!(
            loaded_workspace_mut(&mut projects, 1)
                .and_then(|w| w.files.move_error().map(String::from)),
            Some("A".to_string())
        );
    }

    fn known(ids: &[i64]) -> Vec<ProjectInfo> {
        ids.iter()
            .map(|id| ProjectInfo {
                id: *id,
                path: format!("/tmp/p{id}"),
                name: format!("p{id}"),
                last_active_ms: 0,
                created_ms: 0,
                updated_ms: 0,
            })
            .collect()
    }

    fn state(ids: &[i64], active: Option<i64>) -> open_projects::OpenProjectsState {
        open_projects::OpenProjectsState {
            project_ids: ids.to_vec(),
            active_project_id: active,
        }
    }

    /// 启动恢复的主干:盘上记着的**整份**页签集合都恢复出来(不是只恢复
    /// 聚焦的那一个),顺序按盘上的顺序,聚焦项就是上次退出前聚焦的那个。
    #[test]
    fn restore_open_tabs_restores_whole_tab_set_in_order() {
        let (order, active) = restore_open_tabs(&known(&[1, 2, 3]), &state(&[3, 1, 2], Some(1)));
        assert_eq!(
            order,
            vec![3, 1, 2],
            "页签顺序按盘上记的,不按 daemon 的排序"
        );
        assert_eq!(active, Some(1));
    }

    /// daemon 已经不认识的 id(项目在上次退出后被删了)直接跳过:给它开一个
    /// 点不动的空页签只会碍事。
    #[test]
    fn restore_open_tabs_skips_ids_daemon_no_longer_knows() {
        let (order, active) = restore_open_tabs(&known(&[1, 3]), &state(&[1, 2, 3], Some(3)));
        assert_eq!(order, vec![1, 3]);
        assert_eq!(active, Some(3));
    }

    /// 记着的聚焦项自己就是被删掉的那个 → 回落到第一个页签,而不是留一个
    /// 指向空槽位的 `active_project_id`(那会让界面恒空白)。
    #[test]
    fn restore_open_tabs_falls_back_when_active_is_stale() {
        let (order, active) = restore_open_tabs(&known(&[1, 3]), &state(&[1, 3], Some(2)));
        assert_eq!(order, vec![1, 3]);
        assert_eq!(active, Some(1));
    }

    /// 首次启动(没有 open_projects.json)/上次开着的项目全被删:回落到
    /// `list_projects()` 的第一个——它按 last_active_ms 倒序,就是最近用过的
    /// 那个,保持"打开 app 就能干活"的既有行为。
    #[test]
    fn restore_open_tabs_falls_back_to_most_recent_project() {
        let (order, active) = restore_open_tabs(&known(&[7, 8]), &state(&[], None));
        assert_eq!(order, vec![7]);
        assert_eq!(active, Some(7));

        let (order, active) = restore_open_tabs(&known(&[7, 8]), &state(&[99], Some(99)));
        assert_eq!(order, vec![7], "记着的项目全没了也要回落,不能留空页签栏");
        assert_eq!(active, Some(7));
    }

    /// daemon 上一个项目都没有(全新机器):什么都恢复不出来,`App` 停在
    /// "未打开任何项目"的空外壳,而不是造一个指向不存在项目的页签。
    #[test]
    fn restore_open_tabs_yields_nothing_when_daemon_has_no_projects() {
        let (order, active) = restore_open_tabs(&[], &state(&[1, 2], Some(1)));
        assert!(order.is_empty());
        assert_eq!(active, None);
    }

    /// `open_projects.json` 是用户可编辑的普通 JSON,重复 id 要去重——否则
    /// `project_order` 会带出两个指向同一个槽位的页签(点其中一个,两个一起
    /// 高亮)。
    #[test]
    fn restore_open_tabs_dedups_repeated_ids() {
        let (order, active) = restore_open_tabs(&known(&[1, 2]), &state(&[1, 2, 1], Some(2)));
        assert_eq!(order, vec![1, 2]);
        assert_eq!(active, Some(2));
    }

    /// 关**后台**页签不打扰前台:被关的槽位摘掉、顺序表去掉它,
    /// `active_project_id` 原样不动。
    #[test]
    fn take_project_tab_keeps_active_when_closing_background_tab() {
        let mut projects = HashMap::new();
        projects.insert(1, loaded_slot("A"));
        projects.insert(2, loaded_slot("B"));
        let mut order = vec![1, 2];
        let mut active = Some(1);

        let taken = take_project_tab(&mut projects, &mut order, &mut active, 2);

        assert_eq!(
            slot_marker(taken.as_ref()).as_deref(),
            Some("B"),
            "摘出来的正是那个槽位"
        );
        assert_eq!(active, Some(1), "关后台页签不该改前台");
        assert_eq!(order, vec![1]);
        assert_eq!(slot_marker(projects.get(&1)).as_deref(), Some("A"));
    }

    /// 关掉项目页签会让还在排队的 SSH 调用作废。
    #[test]
    fn closing_a_project_tab_invalidates_queued_ssh_calls() {
        let mut projects = HashMap::new();
        projects.insert(1, loaded_slot("A"));
        let (mut order, mut active) = (vec![1], Some(1));
        let before = crate::extensions::ssh::agent::host_limiter().config_epoch();
        take_project_tab(&mut projects, &mut order, &mut active, 1);
        assert_ne!(
            crate::extensions::ssh::agent::host_limiter().config_epoch(),
            before
        );
    }

    /// 关的正好是前台页签时焦点顺延到邻居;关光最后一个则回到"未打开任何
    /// 项目"的空外壳(`active_project_id = None`)。
    #[test]
    fn take_project_tab_moves_active_to_neighbor_then_none() {
        let mut projects = HashMap::new();
        projects.insert(1, loaded_slot("A"));
        projects.insert(2, loaded_slot("B"));
        let mut order = vec![1, 2];
        let mut active = Some(1);

        take_project_tab(&mut projects, &mut order, &mut active, 1);
        assert_eq!(active, Some(2));
        assert_eq!(order, vec![2]);

        take_project_tab(&mut projects, &mut order, &mut active, 2);
        assert_eq!(active, None);
        assert!(order.is_empty());
        assert!(projects.is_empty());
    }

    /// 一个项目页签都没有时落地页是首页(而不是"未打开任何项目"的占位文字):
    /// 启动没恢复出项目、关掉/删掉最后一个项目都走这条判断。
    #[test]
    fn no_open_project_means_the_home_page() {
        use crate::app::state::AppPage;
        assert!(should_enter_home(&[], AppPage::Workspace));
        assert!(
            !should_enter_home(&[], AppPage::Home),
            "已经在首页,不要重复进入(会重置首页状态并再拉一次最近项目)"
        );
        assert!(!should_enter_home(&[7], AppPage::Workspace));
        assert!(!should_enter_home(&[7, 9], AppPage::Home));
    }

    /// 关一个不存在的页签是彻底的空操作(不改 active、不改顺序表)。
    #[test]
    fn take_project_tab_unknown_id_is_noop() {
        let mut projects = HashMap::new();
        projects.insert(1, loaded_slot("A"));
        let mut order = vec![1];
        let mut active = Some(1);

        assert!(take_project_tab(&mut projects, &mut order, &mut active, 42).is_none());
        assert_eq!(active, Some(1));
        assert_eq!(order, vec![1]);
    }

    /// 页签指示点的优先级(2026-08-17 重新定案):红(AwaitingInput,agent 在
    /// 等你)> 绿(Running,还在跑)> 金(TurnEnded,该你出手了)> 青(Idle)
    /// > 不画点。各状态固定配色,不再有闪烁区分。
    ///
    /// 用 `AgentKind::Claude` 代表真实 agent,与下面
    /// `project_dot_unknown_agent_*` 系列(Unknown agent 的死会话灰点)分开测。
    #[test]
    fn only_waiting_for_the_user_flags_a_tab() {
        use crate::app::{blink_alpha, needs_user};
        use dozer_core::protocol::AgentState::*;
        assert!(!needs_user(&[Running, TurnEnded, Idle], false));
        assert!(needs_user(&[Running, AwaitingInput], false));
        assert!(needs_user(&[Idle], true));
        assert!(needs_user(&[], true));
        assert_eq!(blink_alpha(0), 1.0);
        assert_eq!(blink_alpha(499), 1.0);
        assert_eq!(blink_alpha(500), 0.25);
        assert_eq!(blink_alpha(1000), 1.0);
    }

    #[test]
    fn project_dot_color_priority() {
        use dozer_core::protocol::AgentKind::Claude;
        use dozer_core::protocol::AgentState::*;

        assert_eq!(project_dot(&[]), None, "无存活会话不画点");
        assert_eq!(
            project_dot(&[(Idle, Claude)]),
            Some(byteui::theme::color::current().cyan)
        );
        assert_eq!(
            project_dot(&[(Idle, Claude), (TurnEnded, Claude)]),
            Some(byteui::theme::color::current().gold),
            "回合结束优先于空闲"
        );
        assert_eq!(
            project_dot(&[(Idle, Claude), (TurnEnded, Claude), (Running, Claude)]),
            Some(byteui::theme::color::current().green),
            "还在跑优先于回合结束/空闲"
        );
        assert_eq!(
            project_dot(&[
                (Idle, Claude),
                (TurnEnded, Claude),
                (Running, Claude),
                (AwaitingInput, Claude)
            ]),
            Some(byteui::theme::color::current().red),
            "agent 在等你优先级最高"
        );
        // 顺序无关:优先级看的是状态集合,不是 tab 的先后。
        assert_eq!(
            project_dot(&[(TurnEnded, Claude), (Idle, Claude)]),
            project_dot(&[(Idle, Claude), (TurnEnded, Claude)])
        );
    }

    /// Unknown agent(纯 shell/git shell/hook 还没上报过)不该显示成跟真实
    /// agent 完成一轮工作同款的 cyan"空闲"——应该显示灰色"死会话"点。
    #[test]
    fn project_dot_unknown_agent_shows_dead_session_gray_not_idle_cyan() {
        use dozer_core::protocol::AgentKind::Unknown;
        use dozer_core::protocol::AgentState::Idle;

        assert_eq!(
            project_dot(&[(Idle, Unknown)]),
            Some(byteui::theme::color::current().dim),
            "只有纯 shell/git shell 存活时应显示死会话灰点,不是空闲青点"
        );
    }

    /// 项目里同时有真实 agent 和纯 shell 存活时,真实 agent 的状态照旧
    /// 优先决定颜色——Unknown 会话不参与竞争,也不会把真实状态"拉低"。
    #[test]
    fn project_dot_real_agent_wins_over_unknown_when_both_alive() {
        use dozer_core::protocol::AgentKind::{Claude, Unknown};
        use dozer_core::protocol::AgentState::{Idle, Running};

        assert_eq!(
            project_dot(&[(Idle, Unknown), (Running, Claude)]),
            Some(byteui::theme::color::current().green),
            "真实 agent 在跑,应该显示绿点,不受纯 shell 的 Idle 干扰"
        );
    }

    #[test]
    fn panel_visibility_checks_both_sides_collapse_and_maximize() {
        let v = |lv, lc, rv, rc, m| panel_visible_on_sides(lv, lc, rv, rc, m, PanelKind::Todo);
        assert!(v(PanelKind::Todo, false, PanelKind::Agent, false, None));
        assert!(v(PanelKind::Files, false, PanelKind::Todo, false, None));
        assert!(!v(PanelKind::Files, false, PanelKind::Todo, true, None));
        assert!(!v(PanelKind::Todo, true, PanelKind::Agent, false, None));
        assert!(!v(
            PanelKind::Todo,
            false,
            PanelKind::Agent,
            false,
            Some(MaximizedPane::Right)
        ));
        assert!(v(
            PanelKind::Todo,
            false,
            PanelKind::Agent,
            false,
            Some(MaximizedPane::Left)
        ));
        assert!(v(
            PanelKind::Files,
            false,
            PanelKind::Todo,
            false,
            Some(MaximizedPane::Right)
        ));
    }

    /// 测试基准态:默认布局、左=文件列表、右=Agent、两侧都展开。
    fn test_state() -> ShellState {
        ShellState {
            layout: ShellLayout::default(),
            dims: PanelDims::default(),
            left_view: PanelKind::Files,
            left_collapsed: false,
            right_view: PanelKind::Agent,
            right_collapsed: false,
            browser_bookmarks_open: false,
            browser_find_extra_px: 0.0,
            maximized: None,
        }
    }

    #[test]
    fn terminal_pane_height_excludes_top_bar_and_chrome() {
        // 共享终端自带的 `terminal_status_bar` 已经去掉，高度公式不再扣
        // `status_bar_height()`——只扣顶栏 + chrome + right_zone 上下
        // margin，跟 SSH 终端那边的公式形状一致。
        let state = test_state();
        let (_, h_with) = terminal_pane_pixel_size(1440.0, 900.0, &state);
        let only_chrome = 900.0 - byteui::theme::geometry::chrome_height_px();
        let m = theme::region::right_zone().margin;
        assert!(
            (only_chrome
                - h_with
                - (byteui::theme::geometry::top_bar_height()
                    + m.top
                    + m.bottom
                    + crate::extensions::agent_context::strip_reserved_height()))
            .abs()
                < 0.01,
            "终端 pane 高度必须再扣顶栏+right_zone 上下 margin+上下文条"
        );
    }

    #[test]
    fn terminal_pane_zero_when_terminal_not_visible() {
        // 终端只在右侧=Agent 且未收起时可见,否则零尺寸(不 resize 不可见终端)。
        let collapsed = ShellState {
            right_collapsed: true,
            ..test_state()
        };
        assert_eq!(
            terminal_pane_pixel_size(1440.0, 900.0, &collapsed),
            (0.0, 0.0)
        );
        let conversations = ShellState {
            right_view: PanelKind::Conversations,
            ..test_state()
        };
        assert_eq!(
            terminal_pane_pixel_size(1440.0, 900.0, &conversations),
            (0.0, 0.0)
        );
    }

    #[test]
    fn ssh_terminal_pane_matches_left_content_panel_width() {
        // SSH 终端挂在左面板区 `主机列表|终端` 配对的内容侧:宽 = 左区内容
        // 宽 × (1 - ssh_split),再扣左右 chrome。必须跟渲染侧 `left_panel_area`
        // 的 `row![list(FillPortion), divider, content(FillPortion)]` 布局对得上,
        // 否则终端列数套的是共享终端的,拉分隔条就跟不上宿主面板。
        let state = test_state();
        let (w, _h) = ssh_terminal_pane_pixel_size(1440.0, 900.0, &state);
        let left_w = left_zone_width(1440.0, &state);
        let pair_w = pair_content_width(left_w);
        let (_list_w, content_w) = pair_list_content_width(pair_w, state.dims.ssh_split);
        let expected = content_w - byteui::theme::geometry::chrome_width_px();
        assert!(
            (w - expected).abs() < 0.01,
            "SSH 终端 pane 宽必须等于左栏内容侧宽减 chrome: w={w}, expected={expected}"
        );
        assert!(
            w > 0.0 && w < left_w,
            "SSH 终端应占左区一部分宽度、且小于整块左区: w={w}, left_w={left_w}"
        );
        // 隔板越往终端一侧拖(ssh_split 越大),终端越窄——网格必须跟着变。
        let mut tall = state;
        tall.dims.ssh_split = 0.8;
        let (w_tall, _) = ssh_terminal_pane_pixel_size(1440.0, 900.0, &tall);
        assert!(
            w_tall < w,
            "ssh_split 增大后 SSH 终端 pane 应变窄: w_tall={w_tall}, w={w}"
        );
    }

    #[test]
    fn ssh_terminal_pane_height_excludes_top_bar_and_chrome_without_status_bar() {
        // SSH 终端没有 `terminal_status_bar`,高度只扣顶栏 + chrome + 左区
        // 上下 margin(不像共享终端那样再额外扣状态栏高)。
        let state = test_state();
        let (_, h) = ssh_terminal_pane_pixel_size(1440.0, 900.0, &state);
        let m = theme::region::left_zone().margin;
        let expected = 900.0
            - byteui::theme::geometry::top_bar_height()
            - byteui::theme::geometry::chrome_height_px()
            - m.top
            - m.bottom;
        assert!(
            (h - expected).abs() < 0.01,
            "SSH 终端 pane 高度:{h}, expected:{expected}"
        );
    }

    #[test]
    fn ssh_grid_prefers_the_measured_pane_over_the_estimate() {
        let estimate = (300.0, 700.0);
        assert_eq!(ssh_pane_px(None, estimate), estimate);
        assert_eq!(ssh_pane_px(Some((900.0, 640.0)), estimate), (900.0, 640.0));
    }

    /// 传感器只在绘制帧上报尺寸,那一帧的消息默认丢弃,要单独接出来。
    #[test]
    fn the_redraw_frame_delivers_the_measured_ssh_size() {
        let redraw = include_str!("../platform/window_events/redraw.rs");
        assert!(redraw.contains("Message::SshTerminalMeasured(..)"));
        assert!(redraw.contains("&mut frame_messages"));
    }

    #[test]
    fn ssh_terminal_pane_zero_when_left_collapsed() {
        let collapsed = ShellState {
            left_collapsed: true,
            ..test_state()
        };
        assert_eq!(
            ssh_terminal_pane_pixel_size(1440.0, 900.0, &collapsed),
            (0.0, 0.0),
            "左面板区收起时 SSH 终端不可见,应返回零尺寸"
        );
    }

    /// Fix round 2 Critical #1:窗口被缩到比持久化 `left_width` 还窄时,
    /// 左面板区的**有效**宽必须重新夹取,否则右面板区一寸不剩。
    ///
    /// 具体数字(窗口逻辑宽 720——1440pt 屏上把窗口贴半屏就是这个宽度):
    /// `zones_width(720)` = 720 - 2*44(图标栏) - 8(LeftRight 分隔线) = 624;
    /// 上界 = max(624 - 320(byteui::theme::geometry::min_zone_width()), 320) = 320;
    /// 默认 `left_width`=640 夹取后 = 320,右面板区 = 624 - 320 = 304(>0)。
    ///
    /// 修复前的 flex 追账(iced_core flex.rs `resolve` 第一趟按顺序给
    /// 非流体子元素分配、`available` 递减):available=720 →左图标栏 Fixed(44)
    /// →676 →左面板区 `Length::Fixed(640)` 全额吃下 →36 →分隔线 Fixed(8)
    /// →28 →右图标栏 Fixed(44) 被 `Limits::resolve` 夹到 28 →0,
    /// `remaining`=0,唯一 `Fill` 的右面板区第三趟拿到 0 宽:终端/Agent 列表/
    /// 对话/审阅整片消失,右图标栏还被压成半宽。
    #[test]
    fn left_zone_width_reclamped_when_window_narrower_than_persisted_width() {
        let state = test_state();
        assert_eq!(state.dims.left_width, 640.0, "前提:默认持久化宽 640");

        assert_eq!(clamp_left_width(720.0, 640.0), 320.0);
        assert_eq!(left_zone_width(720.0, &state), 320.0);
        let right = right_zone_width(720.0, &state);
        assert!(
            (right - 304.0).abs() < 0.01,
            "右面板区必须仍有宽度: {right}"
        );
        assert!(right >= 1.0, "右半边不能塌成 0 宽");

        // 宽窗口下不受影响(不能为了修窄窗把正常情形也改坏)。
        assert_eq!(clamp_left_width(1440.0, 640.0), 640.0);
        assert_eq!(left_zone_width(1440.0, &state), 640.0);
        assert_ne!(
            left_zone_width(720.0, &state),
            left_zone_width(1440.0, &state),
            "窄窗与宽窗必须得出不同的有效宽"
        );

        // 夹取是**渲染/几何时刻**的临时行为:不回写持久化值,窗口再拉宽
        // 时用户原来偏好的 640 自动复原。
        assert_eq!(state.dims.left_width, 640.0, "夹取不得改写各项目持久化宽");
    }

    /// 极窄窗口(比 `byteui::theme::geometry::min_window_width()` 还窄,例如外部强制 resize)下也不 panic,
    /// 且左区宽不会超过 `zones_width` 本身。
    #[test]
    fn clamp_left_width_survives_absurdly_narrow_window() {
        assert_eq!(
            clamp_left_width(200.0, 640.0),
            byteui::theme::geometry::min_zone_width()
        );
        assert_eq!(
            clamp_left_width(0.0, 640.0),
            byteui::theme::geometry::min_zone_width()
        );
        // 最小窗口宽恰好能让两侧都拿到 byteui::theme::geometry::min_zone_width()。
        assert_eq!(
            clamp_left_width(byteui::theme::geometry::min_window_width(), 640.0),
            byteui::theme::geometry::min_zone_width()
        );
        assert!(
            (zones_width(byteui::theme::geometry::min_window_width())
                - 2.0 * byteui::theme::geometry::min_zone_width())
            .abs()
                < 0.01
        );
    }

    /// Fix round 2 #3:终端可见性判定。旧四栏布局里终端恒在屏上,新外壳有三
    /// 条路径能把它藏起来,藏着时不能再把按键写进 PTY。
    #[test]
    fn terminal_visible_only_when_agent_pair_on_screen() {
        assert!(
            terminal_visible(&test_state()),
            "基准态:右侧 Agent 配对可见"
        );
        assert!(
            !terminal_visible(&ShellState {
                right_view: PanelKind::Conversations,
                ..test_state()
            }),
            "右视图切到对话:终端不在屏上"
        );
        assert!(
            !terminal_visible(&ShellState {
                right_collapsed: true,
                ..test_state()
            }),
            "右侧收起:终端不在屏上"
        );
        assert!(
            !terminal_visible(&ShellState {
                maximized: Some(MaximizedPane::Left),
                ..test_state()
            }),
            "左侧放大:右半边被变暗遮罩整片盖住"
        );
        assert!(
            terminal_visible(&ShellState {
                maximized: Some(MaximizedPane::Right),
                ..test_state()
            }),
            "放大的正是终端那一侧:终端更大更可见,算可见"
        );
    }

    /// Fix round 3(scoped re-review 发现):对话视图下放大的是审阅 pane
    /// 自己的放大按钮(同样发 `MaximizedPane::Right`),不是终端——
    /// `terminal_grid_state` 如果不过滤这种情况,会把"审阅被放大"误判成
    /// "终端被放大",按放大格给一个实际不可见、也不是那个尺寸的终端算网格,
    /// 给存活 PTY 发一次错的 SIGWINCH。
    #[test]
    fn terminal_grid_state_ignores_maximized_review_not_terminal() {
        let review_maximized = ShellState {
            right_view: PanelKind::Conversations,
            maximized: Some(MaximizedPane::Right),
            ..test_state()
        };
        let grid_state = terminal_grid_state(review_maximized);
        assert_eq!(
            grid_state.maximized, None,
            "对话视图下的 MaximizedPane::Right 指的是审阅 pane,换算终端网格时不该当成终端被放大"
        );

        let terminal_maximized = ShellState {
            right_view: PanelKind::Agent,
            maximized: Some(MaximizedPane::Right),
            ..test_state()
        };
        assert_eq!(
            terminal_grid_state(terminal_maximized).maximized,
            Some(MaximizedPane::Right),
            "右视图本来就是 Agent 时,MaximizedPane::Right 才真的是终端被放大,要保留"
        );
    }

    /// Fix round 2 #6a:放大终端时 PTY 网格必须按 `maximize_overlay` 实际
    /// 渲染的金色描边盒子重算,不能停在放大前的尺寸(否则只放大了外框)。
    ///
    /// 具体数字(1440x900,`agent_split`=默认统一 split 0.35):
    /// avail_w = 1440 - 2*44 - 2*40 = 1272,pair_w = 1272 - 8 = 1264,
    /// 终端占 1-0.35 → 1264*0.65 = 821.6,减 `byteui::theme::geometry::chrome_width_px()`(16) = 805.6;
    /// 盒子高 = 900 - 40(顶栏) - 2*40 = 780,再减
    /// `byteui::theme::geometry::chrome_height_px()`(50) = 730,再减上下文条
    /// 预留 `strip_reserved_height()`(不扣状态栏高——终端 pane 自带的
    /// `terminal_status_bar` 已经去掉)。
    /// 对照平时:zones_width = 1440-2*44-8=1344,right_w = 1344 - 640 = 704,pair = 696,
    /// 696*0.65 = 452.4,减 16 = 436.4;高 = 900 - 40 - 50 - right_zone 上下 margin - 上下文条预留 = 804 - 预留。
    /// 换成网格(CELL_WIDTH=8.4,LINE_HEIGHT_PX=16.8 即 14*1.2):放大后 95x41,平时 51x45(含上下文条预留)。
    #[test]
    fn terminal_pane_pixel_size_right_maximized_matches_overlay_box() {
        let maxed = ShellState {
            maximized: Some(MaximizedPane::Right),
            ..test_state()
        };
        let (w, h) = terminal_pane_pixel_size(1440.0, 900.0, &maxed);
        assert!((w - 805.6).abs() < 0.1, "w={w}");
        assert!(
            (h - (730.0 - crate::extensions::agent_context::strip_reserved_height())).abs() < 0.1,
            "h={h}"
        );

        let normal = terminal_pane_pixel_size(1440.0, 900.0, &test_state());
        assert!((normal.0 - 436.4).abs() < 0.1, "平时 w={}", normal.0);
        assert!(
            (normal.1 - (804.0 - crate::extensions::agent_context::strip_reserved_height())).abs()
                < 0.1,
            "平时 h={}",
            normal.1
        );
        assert_ne!((w, h), normal, "放大态几何必须和平时不同");
        assert!(w > normal.0, "放大后终端必须真的更宽(网格跟着变宽)");

        assert_eq!(crate::term::term_view::grid_size(w, h), (95, 41));
        assert_eq!(
            crate::term::term_view::grid_size(normal.0, normal.1),
            (51, 45)
        );

        // 左侧放大不改变右面板区几何(右半只是被遮罩盖住)。
        let left_maxed = ShellState {
            maximized: Some(MaximizedPane::Left),
            ..test_state()
        };
        assert_eq!(terminal_pane_pixel_size(1440.0, 900.0, &left_maxed), normal);
    }

    #[test]
    fn context_strip_reserve_is_constant_regardless_of_expansion() {
        // 展开态列表是浮层,不参与几何:预留高度只依赖常量与 region.gap,
        // 与 State.expanded 无关,PTY 网格不会因折叠/展开重算。
        let a = crate::extensions::agent_context::strip_reserved_height();
        let mut s = crate::extensions::agent_context::State::default();
        crate::extensions::agent_context::apply(
            &mut s,
            crate::extensions::agent_context::Message::ToggleExpanded,
        );
        assert!(s.expanded());
        assert_eq!(a, crate::extensions::agent_context::strip_reserved_height());
        assert_eq!(
            a,
            crate::extensions::agent_context::STRIP_HEIGHT
                + crate::theme::region::terminal_pane().gap
        );
    }

    /// Fix round 2 #6b:终端当前不可见时,网格换算走"若显示则多大"的假想
    /// 状态。否则上次退出时右侧停在对话视图 → 启动时 `terminal_pane_pixel_size`
    /// 返回 (0,0) → main.rs 的 `cols>0 && rows>0` 守卫跳过 → 恢复出来的会话
    /// 一直卡在 80x24(`DEFAULT_COLS`/`DEFAULT_ROWS`),哪怕屏幕很大。
    #[test]
    fn terminal_grid_state_sizes_hidden_terminal_as_if_shown() {
        let shown = terminal_pane_pixel_size(1440.0, 900.0, &test_state());

        for hidden in [
            ShellState {
                right_view: PanelKind::Conversations,
                ..test_state()
            },
            ShellState {
                right_collapsed: true,
                ..test_state()
            },
        ] {
            // 真实状态下仍是零尺寸(不 resize 一个不可见的终端)。
            assert_eq!(terminal_pane_pixel_size(1440.0, 900.0, &hidden), (0.0, 0.0));
            // 网格换算用的假想状态下,尺寸与"右侧展开显示 Agent"完全一致。
            let for_grid = terminal_grid_state(hidden);
            assert_eq!(terminal_pane_pixel_size(1440.0, 900.0, &for_grid), shown);
        }

        // 具体网格:1440x900 下应是 51x45(已扣 right_zone 上下 margin 与上下文条预留),不是兜底的 80x24。
        let (cols, rows) = crate::term::term_view::grid_size(shown.0, shown.1);
        assert_eq!((cols, rows), (51, 45));
        assert_ne!(
            (cols as u16, rows as u16),
            (DEFAULT_COLS, DEFAULT_ROWS),
            "启动时必须算出真实网格,不能停在 80x24 兜底值"
        );

        // 假想状态只覆盖右侧收起/右视图,不篡改放大态与左侧状态。
        let left_max = ShellState {
            maximized: Some(MaximizedPane::Left),
            left_collapsed: true,
            right_collapsed: true,
            ..test_state()
        };
        let g = terminal_grid_state(left_max);
        assert_eq!(g.maximized, Some(MaximizedPane::Left));
        assert!(g.left_collapsed);
        assert!(!g.right_collapsed);
    }

    /// 可选项:磁盘上的面板尺寸值不一定出自本程序(手改 panel_layouts.json/
    /// 别的版本)。split 恰为 0.0/1.0 时 `split_portions` 会给出 `FillPortion(0)`,
    /// 那一块在 flex 里拿不到任何宽度、整块消失,所以读盘时先夹一遍。
    #[test]
    fn sanitize_panel_dims_clamps_foreign_values() {
        let poisoned = PanelDims {
            left_width: 10.0,
            files_split: 0.0,
            agent_split: 1.0,
            conversations_split: f32::NAN,
            ..PanelDims::default()
        };
        let s = sanitize_panel_dims(poisoned);
        assert_eq!(s.left_width, byteui::theme::geometry::min_zone_width());
        assert_eq!(s.files_split, byteui::theme::geometry::min_split_ratio());
        assert_eq!(s.agent_split, byteui::theme::geometry::max_split_ratio());
        assert_eq!(s.conversations_split, PanelDims::default().files_split);
        // 夹过之后 FillPortion 两侧都非 0(那一块不会凭空消失)。
        for split in [
            s.files_split,
            s.project_split,
            s.agent_split,
            s.conversations_split,
        ] {
            let (list, content) = split_portions(split);
            assert!(list > 0 && content > 0, "split={split}");
        }
        // 合法值原样保留。
        let sane = PanelDims {
            left_width: 500.0,
            files_split: 0.35,
            ..PanelDims::default()
        };
        assert_eq!(sanitize_panel_dims(sane), sane);
    }

    #[test]
    fn apply_column_drag_updates_git_log_split_ratio() {
        let state = test_state();
        let window_width = 1600.0;
        let result = apply_column_drag(state, Divider::GitLogSplit, window_width, 300.0);
        assert!(result.git_log_split >= byteui::theme::geometry::min_split_ratio());
        assert!(result.git_log_split <= byteui::theme::geometry::max_split_ratio());
    }

    #[test]
    fn dragging_the_bookmarks_divider_sets_a_pixel_width() {
        // 默认栏里收藏夹在右侧:分隔线越往左拖,收藏夹越宽。
        let state = test_state();
        let drag = |x| {
            apply_column_drag(state.clone(), Divider::BrowserBookmarksSplit, 1600.0, x)
                .browser_bookmarks_width
        };
        assert!(drag(300.0) > drag(450.0));
        assert!(drag(5000.0) >= crate::webview_geometry::MIN_BOOKMARKS_WIDTH);
    }

    #[test]
    fn sanitize_panel_dims_clamps_git_log_split() {
        let dims = PanelDims {
            git_log_split: 5.0,
            ..PanelDims::default()
        };
        let sanitized = sanitize_panel_dims(dims);
        assert!(sanitized.git_log_split <= byteui::theme::geometry::max_split_ratio());

        let dims = PanelDims {
            git_log_split: f32::NAN,
            ..PanelDims::default()
        };
        let sanitized = sanitize_panel_dims(dims);
        assert_eq!(sanitized.git_log_split, PanelDims::default().files_split);
    }

    #[test]
    fn default_panel_dims_includes_browser_bookmarks_split() {
        let dims = PanelDims::default();
        assert_eq!(
            dims.browser_bookmarks_split,
            byteui::theme::geometry::default_split_ratio()
        );
    }

    #[test]
    fn sanitize_panel_dims_clamps_browser_bookmarks_split() {
        let dims = PanelDims {
            browser_bookmarks_split: 5.0,
            ..PanelDims::default()
        };
        let sanitized = sanitize_panel_dims(dims);
        assert!(sanitized.browser_bookmarks_split <= byteui::theme::geometry::max_split_ratio());

        let dims = PanelDims {
            browser_bookmarks_split: f32::NAN,
            ..PanelDims::default()
        };
        let sanitized = sanitize_panel_dims(dims);
        assert_eq!(
            sanitized.browser_bookmarks_split,
            PanelDims::default().files_split
        );
    }

    /// `window_width`/`window_height` 的夹取单独测:老 `layout.json` 缺这两
    /// 个字段时 serde 补 0.0(不是 `f32::NAN`,判断要用 `> 0.0` 而不能只查
    /// `is_finite`),负数/NAN 同样要落回 `byteui::theme::geometry::initial_window_size()`;合法但过小
    /// 的值只夹下限,不整个重置。
    #[test]
    fn sanitize_shell_layout_clamps_window_size() {
        let missing_fields = ShellLayout {
            window_width: 0.0,
            window_height: 0.0,
            ..ShellLayout::default()
        };
        let s = sanitize_shell_layout(missing_fields);
        assert_eq!(
            s.window_width,
            byteui::theme::geometry::initial_window_size().0
        );
        assert_eq!(
            s.window_height,
            byteui::theme::geometry::initial_window_size().1
        );

        let poisoned = ShellLayout {
            window_width: -100.0,
            window_height: f32::NAN,
            ..ShellLayout::default()
        };
        let s = sanitize_shell_layout(poisoned);
        assert_eq!(
            s.window_width,
            byteui::theme::geometry::initial_window_size().0
        );
        assert_eq!(
            s.window_height,
            byteui::theme::geometry::initial_window_size().1
        );

        let too_small = ShellLayout {
            window_width: 10.0,
            window_height: 10.0,
            ..ShellLayout::default()
        };
        let s = sanitize_shell_layout(too_small);
        assert_eq!(s.window_width, byteui::theme::geometry::min_window_width());
        assert_eq!(
            s.window_height,
            byteui::theme::geometry::min_window_height()
        );

        let legit = ShellLayout {
            window_width: 1800.0,
            window_height: 1100.0,
            ..ShellLayout::default()
        };
        assert_eq!(sanitize_shell_layout(legit.clone()), legit);
    }

    #[test]
    fn zone_at_x_splits_left_and_right_at_zone_boundary() {
        // 窗口宽 1440:左图标栏 44 + 左面板区 640 → 边界在 x=684。
        let state = test_state();
        assert_eq!(
            zone_at_x(100.0, 1440.0, &state),
            Some(ZoneSide::Left),
            "左面板区内"
        );
        assert_eq!(
            zone_at_x(683.9, 1440.0, &state),
            Some(ZoneSide::Left),
            "边界前一发"
        );
        assert_eq!(
            zone_at_x(684.0, 1440.0, &state),
            Some(ZoneSide::Right),
            "边界本身归右面板区"
        );
        assert_eq!(
            zone_at_x(1200.0, 1440.0, &state),
            Some(ZoneSide::Right),
            "右面板区内"
        );
    }

    #[test]
    fn zone_at_x_icon_rail_returns_none() {
        let state = test_state();
        assert_eq!(zone_at_x(20.0, 1440.0, &state), None, "左图标栏本身");
        assert_eq!(zone_at_x(1400.0, 1440.0, &state), None, "右图标栏本身");
    }

    #[test]
    fn zone_at_x_collapsed_side_routes_to_the_other() {
        let left_collapsed = ShellState {
            left_collapsed: true,
            ..test_state()
        };
        assert_eq!(
            zone_at_x(300.0, 1440.0, &left_collapsed),
            Some(ZoneSide::Right),
            "左侧收起,内容区恒归右侧"
        );

        let right_collapsed = ShellState {
            right_collapsed: true,
            ..test_state()
        };
        assert_eq!(
            zone_at_x(1200.0, 1440.0, &right_collapsed),
            Some(ZoneSide::Left),
            "右侧收起,内容区恒归左侧"
        );

        let both_collapsed = ShellState {
            left_collapsed: true,
            right_collapsed: true,
            ..test_state()
        };
        assert_eq!(
            zone_at_x(700.0, 1440.0, &both_collapsed),
            None,
            "两侧都收起,没有哪一侧可点"
        );
    }

    #[test]
    fn zone_at_x_maximized_ignores_x_within_content_range() {
        let left_max = ShellState {
            maximized: Some(MaximizedPane::Left),
            ..test_state()
        };
        // 放大态下整个内容区都算放大的那一侧,不再按横坐标细分。
        assert_eq!(zone_at_x(100.0, 1440.0, &left_max), Some(ZoneSide::Left));
        assert_eq!(zone_at_x(1200.0, 1440.0, &left_max), Some(ZoneSide::Left));

        let right_max = ShellState {
            maximized: Some(MaximizedPane::Right),
            ..test_state()
        };
        assert_eq!(zone_at_x(100.0, 1440.0, &right_max), Some(ZoneSide::Right));
    }

    #[test]
    fn clamp_left_width_within_bounds() {
        let state = test_state();
        let l = apply_column_drag(state, Divider::LeftRight, 1440.0, 500.0);
        assert_eq!(
            l.left_width,
            500.0 - byteui::theme::geometry::icon_rail_width()
        );
    }

    #[test]
    fn clamp_left_width_to_minimum() {
        let state = test_state();
        let l = apply_column_drag(state, Divider::LeftRight, 1440.0, 10.0);
        assert_eq!(l.left_width, byteui::theme::geometry::min_zone_width());
    }

    #[test]
    fn clamp_left_width_to_maximum_keeps_right_zone_alive() {
        // 拖到最右也要给右面板区留 byteui::theme::geometry::min_zone_width()。
        let state = test_state();
        let l = apply_column_drag(state, Divider::LeftRight, 1440.0, 1430.0);
        let expected = 1440.0
            - 2.0 * byteui::theme::geometry::icon_rail_width()
            - byteui::theme::geometry::divider_width()
            - byteui::theme::geometry::min_zone_width();
        assert_eq!(l.left_width, expected);
    }

    #[test]
    fn clamp_left_width_when_window_too_narrow_does_not_panic() {
        // 窗口窄到上界低于下界时,`.max(下限)` 把上界垫平,恒不 panic。
        let state = test_state();
        let l = apply_column_drag(state, Divider::LeftRight, 700.0, 650.0);
        assert_eq!(l.left_width, byteui::theme::geometry::min_zone_width());
    }

    #[test]
    fn left_right_drag_keeps_list_pane_pixel_width_fixed() {
        // 默认 `test_state()`:left_view = Files,files_split 默认 0.35。
        // 拖外层 zone 分隔线把 left_width 从默认 640 拉到 800,文件树的
        // 绝对像素宽应该保持不变(只有比例跟着 zone 变宽而回调)。
        let state = test_state();
        let window_width = 1440.0;
        let old_pair_w = pair_content_width(clamp_left_width(window_width, state.dims.left_width));
        let old_list_px = old_pair_w * state.dims.files_split;

        let logical_x = 800.0 + byteui::theme::geometry::icon_rail_width();
        let new = apply_column_drag(state.clone(), Divider::LeftRight, window_width, logical_x);
        assert!(
            (new.left_width - 800.0).abs() < 0.01,
            "拖拽目标本身要生效: {}",
            new.left_width
        );

        let new_pair_w = pair_content_width(clamp_left_width(window_width, new.left_width));
        let new_list_px = new_pair_w * new.files_split;
        assert!(
            (new_list_px - old_list_px).abs() < 0.5,
            "文件树列表像素宽应保持不变: old={old_list_px}, new={new_list_px}"
        );
        // 反解出的新比例必须比默认值小——zone 变宽了,同样的像素宽占比更低。
        assert!(new.files_split < state.dims.files_split);
    }

    #[test]
    fn left_right_drag_also_compensates_right_zone_active_panel() {
        // right_view 默认是 Agent(agent_split)。左边变宽会挤压右边 zone,
        // 右侧配对面板(这里是 Agent 列表)同样不该被连带缩放。
        let state = test_state();
        let window_width = 1440.0;
        let old_right_zone_w = right_zone_width(window_width, &state);
        let old_pair_w = pair_content_width(old_right_zone_w);
        let old_list_px = old_pair_w * state.dims.agent_split;

        let logical_x = 800.0 + byteui::theme::geometry::icon_rail_width();
        let new = apply_column_drag(state.clone(), Divider::LeftRight, window_width, logical_x);
        let new_probe = ShellState { dims: new, ..state };
        let new_right_zone_w = right_zone_width(window_width, &new_probe);
        let new_pair_w = pair_content_width(new_right_zone_w);
        let new_list_px = new_pair_w * new_probe.dims.agent_split;
        assert!(
            (new_list_px - old_list_px).abs() < 0.5,
            "Agent 列表像素宽应保持不变: old={old_list_px}, new={new_list_px}"
        );
    }

    #[test]
    fn clamp_files_split_within_bounds() {
        let state = test_state();
        // 左面板区 640 宽,配对内容宽 = 640-8=632,拖到其中点(316)→ 0.5。
        let l = apply_column_drag(
            state,
            Divider::LeftPairSplit,
            1440.0,
            byteui::theme::geometry::icon_rail_width() + 316.0,
        );
        assert!((l.files_split - 0.5).abs() < 0.001, "{}", l.files_split);
    }

    #[test]
    fn clamp_files_split_to_range() {
        let state = test_state();
        // 默认 640 宽面板区下,`min_split_ratio`(0.2)算出的像素宽已经小于
        // `project::footer_min_width`——拖到最左现在直接收起文件树列表子栏
        // (`files_tree_collapsed`),不再是单纯把 `files_split` 夹到 0.2,
        // 见 `Divider::LeftPairSplit` 分支;冻结的 `files_split` 应保持
        // `state` 原值不变。
        let l = apply_column_drag(state.clone(), Divider::LeftPairSplit, 1440.0, 10.0);
        assert!(l.files_tree_collapsed);
        assert_eq!(l.files_split, state.dims.files_split);
        let l = apply_column_drag(state, Divider::LeftPairSplit, 1440.0, 5000.0);
        assert_eq!(l.files_split, byteui::theme::geometry::max_split_ratio());
    }

    #[test]
    fn split_drag_skips_update_on_zero_zone_width() {
        // 该侧已收起 → 区宽 0,除零防御:原样返回不 panic。
        let left_gone = ShellState {
            left_collapsed: true,
            ..test_state()
        };
        assert_eq!(
            apply_column_drag(left_gone.clone(), Divider::LeftPairSplit, 1440.0, 500.0),
            left_gone.dims
        );
        let right_gone = ShellState {
            right_collapsed: true,
            ..test_state()
        };
        assert_eq!(
            apply_column_drag(right_gone.clone(), Divider::RightPairSplit, 1440.0, 1000.0),
            right_gone.dims
        );
    }

    #[test]
    fn right_pair_split_writes_field_of_current_right_view() {
        // 右面板区宽 = 1440 - 2*44 - 640 - 8 = 704,左边缘 x = 1440-44-704 = 692;
        // 配对内容宽 = 704-8=696,其中点 348 处拖动(692+348=1040)→ 0.5。
        let agent = test_state();
        let l = apply_column_drag(
            agent.clone(),
            Divider::RightPairSplit,
            1440.0,
            696.0 + 344.0,
        );
        assert!((l.agent_split - 0.5).abs() < 0.001, "{}", l.agent_split);
        assert_eq!(
            l.conversations_split, agent.dims.conversations_split,
            "不该串写另一配对的比例"
        );

        let conversations = ShellState {
            right_view: PanelKind::Conversations,
            ..test_state()
        };
        let l = apply_column_drag(
            conversations.clone(),
            Divider::RightPairSplit,
            1440.0,
            696.0 + 344.0,
        );
        assert!(
            (l.conversations_split - 0.5).abs() < 0.001,
            "{}",
            l.conversations_split
        );
        assert_eq!(l.agent_split, conversations.dims.agent_split);
    }

    /// 中点(0.5)拖到哪都是 0.5,取反前后数值一样,不能证明真的取反了。
    /// 这里挑一个偏离中点的落点单独验证方向:配对渲染顺序是"终端/审阅在
    /// 左、Agent 列表/对话列表在右"(见 `right_panel_area`),拖拽点落在
    /// 离左边缘 1/4 处 → 左边(终端/审阅)只分到 25% 宽 → 右边(列表侧,
    /// `agent_split`/`conversations_split` 存的量)理应分到 75%,而不是 25%。
    #[test]
    fn right_pair_split_ratio_is_inverted_for_swapped_visual_order() {
        // 同上一个测试:右面板区左边缘 x=692,配对内容宽=696。落点在左边缘
        // 往右 174(=696/4)处,即左侧(终端)拿到 1/4 宽。
        let agent = test_state();
        let l = apply_column_drag(agent, Divider::RightPairSplit, 1440.0, 692.0 + 174.0);
        assert!(
            (l.agent_split - 0.75).abs() < 0.001,
            "左侧(终端)占 1/4 时,右侧(Agent 列表)该占 3/4,实得 {}",
            l.agent_split
        );

        let conversations = ShellState {
            right_view: PanelKind::Conversations,
            ..test_state()
        };
        let l = apply_column_drag(
            conversations,
            Divider::RightPairSplit,
            1440.0,
            692.0 + 174.0,
        );
        assert!(
            (l.conversations_split - 0.75).abs() < 0.001,
            "左侧(审阅)占 1/4 时,右侧(对话列表)该占 3/4,实得 {}",
            l.conversations_split
        );
    }

    // ---- README 自动生成 ---- //

    /// 没有 README、没写描述:只生成一个"标题+空行"的最小文档,带项目名。
    #[test]
    fn readme_created_from_name_without_description() {
        let dir = tempfile::tempdir().unwrap();
        let created = ensure_project_readme(dir.path(), "我的项目").unwrap();
        assert_eq!(created, dir.path().join("README.md"));
        let body = std::fs::read_to_string(&created).unwrap();
        assert!(body.starts_with("# 我的项目\n\n"), "实际: {body:?}");
    }

    /// 带有 `.dozer/description.md`:一级标题用项目名,正文接描述。
    #[test]
    fn readme_embeds_description_from_dozer_dir() {
        let dir = tempfile::tempdir().unwrap();
        crate::project_meta::write_description(dir.path(), "这是一段中文描述").unwrap();
        let created = ensure_project_readme(dir.path(), "Demo").unwrap();
        let body = std::fs::read_to_string(&created).unwrap();
        assert_eq!(body, "# Demo\n\n这是一段中文描述\n");
    }

    /// 已存在 README:直接返回它的路径(送到预览窗去展示),绝不重写、绝不
    /// 覆盖用户已有内容。
    #[test]
    fn readme_exists_is_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("README.md");
        std::fs::write(&existing, "用户手写的内容\n").unwrap();
        assert_eq!(
            ensure_project_readme(dir.path(), "D"),
            Some(existing.clone())
        );
        assert_eq!(
            std::fs::read_to_string(&existing).unwrap(),
            "用户手写的内容\n"
        );
    }

    /// 目标是文件而非目录时的拒绝语义,等价于 repo 根不可写/不可用。
    #[test]
    fn readme_missing_on_unwritable_root_returns_none() {
        let file_as_repo = tempfile::tempdir().unwrap();
        let repo_path = file_as_repo.path().join("not_a_dir");
        std::fs::write(&repo_path, "我是文件").unwrap();
        assert_eq!(ensure_project_readme(&repo_path, "D"), None);
    }

    /// `apply_column_drag` 里 Ssh/Todo/GitLog 三个左栏默认面板的 side+镜像
    /// 感知改造测试。默认栏(左)下方向应与改造前固定行为逐字节一致(防回归
    /// 锚);挪到右栏后方向要反转(镜像态下"列表在后")。用 near/far 方向性
    /// 比较,不手算精确数值(同既有
    /// `apply_column_drag_browser_bookmarks_split_direction_matches_content_side`)。
    mod apply_column_drag_ssh_todo_gitlog_mirror_tests {
        use super::*;

        fn right_x0_inside(window_width: f32, state: &ShellState) -> f32 {
            window_width
                - byteui::theme::geometry::icon_rail_width()
                - right_zone_width(window_width, state)
        }

        fn relocate_to_right(state: &mut ShellState, kind: PanelKind) {
            state.layout.rail_layout.left.retain(|&k| k != kind);
            state.layout.rail_layout.right.push(kind);
        }

        #[test]
        fn ssh_split_direction_on_default_side_matches_pre_migration_behavior() {
            let state = test_state();
            let window_width = 1600.0;
            let near = apply_column_drag(state.clone(), Divider::SshSplit, window_width, 300.0);
            let far = apply_column_drag(state, Divider::SshSplit, window_width, 500.0);
            assert!(
                far.ssh_split > near.ssh_split,
                "near={} far={}",
                near.ssh_split,
                far.ssh_split
            );
        }

        #[test]
        fn ssh_split_direction_flips_when_relocated_to_right_side() {
            let mut state = test_state();
            relocate_to_right(&mut state, PanelKind::Ssh);
            let window_width = 1600.0;
            let x0 = right_x0_inside(window_width, &state);
            let near = apply_column_drag(state.clone(), Divider::SshSplit, window_width, x0 + 50.0);
            let far = apply_column_drag(state, Divider::SshSplit, window_width, x0 + 250.0);
            assert!(
                far.ssh_split < near.ssh_split,
                "镜像态下方向应反转:near={} far={}",
                near.ssh_split,
                far.ssh_split
            );
        }

        #[test]
        fn todo_split_direction_on_default_side_matches_pre_migration_behavior() {
            let state = test_state();
            let window_width = 1600.0;
            let near = apply_column_drag(state.clone(), Divider::TodoSplit, window_width, 300.0);
            let far = apply_column_drag(state, Divider::TodoSplit, window_width, 500.0);
            assert!(
                far.todo_split > near.todo_split,
                "near={} far={}",
                near.todo_split,
                far.todo_split
            );
        }

        #[test]
        fn todo_split_direction_flips_when_relocated_to_right_side() {
            let mut state = test_state();
            relocate_to_right(&mut state, PanelKind::Todo);
            let window_width = 1600.0;
            let x0 = right_x0_inside(window_width, &state);
            let near =
                apply_column_drag(state.clone(), Divider::TodoSplit, window_width, x0 + 50.0);
            let far = apply_column_drag(state, Divider::TodoSplit, window_width, x0 + 250.0);
            assert!(
                far.todo_split < near.todo_split,
                "镜像态下方向应反转:near={} far={}",
                near.todo_split,
                far.todo_split
            );
        }

        #[test]
        fn git_log_split_direction_on_default_side_matches_pre_migration_behavior() {
            let state = test_state();
            let window_width = 1600.0;
            let near = apply_column_drag(state.clone(), Divider::GitLogSplit, window_width, 300.0);
            let far = apply_column_drag(state, Divider::GitLogSplit, window_width, 500.0);
            assert!(
                far.git_log_split > near.git_log_split,
                "near={} far={}",
                near.git_log_split,
                far.git_log_split
            );
        }

        #[test]
        fn git_log_split_direction_flips_when_relocated_to_right_side() {
            let mut state = test_state();
            relocate_to_right(&mut state, PanelKind::GitLog);
            let window_width = 1600.0;
            let x0 = right_x0_inside(window_width, &state);
            let near =
                apply_column_drag(state.clone(), Divider::GitLogSplit, window_width, x0 + 50.0);
            let far = apply_column_drag(state, Divider::GitLogSplit, window_width, x0 + 250.0);
            assert!(
                far.git_log_split < near.git_log_split,
                "镜像态下方向应反转:near={} far={}",
                near.git_log_split,
                far.git_log_split
            );
        }
    }

    /// `apply_column_drag` 里 `LeftPairSplit`(Files)/`ProjectSplit`/
    /// `BrowserBookmarksSplit` 三个本 Stage 改过 base 的分支的 side+镜像
    /// 感知测试(此前硬编码 `left_zone_width` + `icon_rail_width()`,Project
    /// /Web 挪到右栏后拖拽方向直接错乱)。Files/Project 默认"列表在前",
    /// Web 默认"内容在前"且 `browser_bookmarks_split` 存内容占比——方向翻转
    /// 的判定彼此相反,分开写清楚。
    mod apply_column_drag_files_project_web_mirror_tests {
        use super::*;

        fn right_x0_inside(window_width: f32, state: &ShellState) -> f32 {
            window_width
                - byteui::theme::geometry::icon_rail_width()
                - right_zone_width(window_width, state)
        }

        fn relocate_to_right(state: &mut ShellState, kind: PanelKind) {
            state.layout.rail_layout.left.retain(|&k| k != kind);
            state.layout.rail_layout.right.push(kind);
        }

        #[test]
        fn files_split_direction_on_default_side_matches_pre_migration_behavior() {
            let state = test_state();
            let window_width = 1600.0;
            let near =
                apply_column_drag(state.clone(), Divider::LeftPairSplit, window_width, 300.0);
            let far = apply_column_drag(state, Divider::LeftPairSplit, window_width, 500.0);
            assert!(
                far.files_split > near.files_split,
                "near={} far={}",
                near.files_split,
                far.files_split
            );
        }

        #[test]
        fn files_split_direction_flips_when_relocated_to_right_side() {
            let mut state = test_state();
            relocate_to_right(&mut state, PanelKind::Files);
            let window_width = 1600.0;
            let x0 = right_x0_inside(window_width, &state);
            let near = apply_column_drag(
                state.clone(),
                Divider::LeftPairSplit,
                window_width,
                x0 + 50.0,
            );
            let far = apply_column_drag(state, Divider::LeftPairSplit, window_width, x0 + 250.0);
            assert!(
                far.files_split < near.files_split,
                "镜像态下方向应反转:near={} far={}",
                near.files_split,
                far.files_split
            );
        }

        #[test]
        fn project_split_direction_on_default_side_matches_pre_migration_behavior() {
            let state = test_state();
            let window_width = 1600.0;
            let near = apply_column_drag(state.clone(), Divider::ProjectSplit, window_width, 300.0);
            let far = apply_column_drag(state, Divider::ProjectSplit, window_width, 500.0);
            assert!(
                far.project_split > near.project_split,
                "near={} far={}",
                near.project_split,
                far.project_split
            );
        }

        #[test]
        fn project_split_direction_flips_when_relocated_to_right_side() {
            let mut state = test_state();
            relocate_to_right(&mut state, PanelKind::Project);
            let window_width = 1600.0;
            let x0 = right_x0_inside(window_width, &state);
            let near = apply_column_drag(
                state.clone(),
                Divider::ProjectSplit,
                window_width,
                x0 + 50.0,
            );
            let far = apply_column_drag(state, Divider::ProjectSplit, window_width, x0 + 250.0);
            assert!(
                far.project_split < near.project_split,
                "镜像态下方向应反转:near={} far={}",
                near.project_split,
                far.project_split
            );
        }

        /// 拖 `ProjectSplit` 把信息面板拖到比 footer 两个按钮(`修复项目`/
        /// `删除项目`)还窄时,应直接收起而不是继续缩小,并冻结上一次的
        /// `project_split`(不写入挤爆按钮的小比例)——等同点了收起按钮,
        /// 见 `apply_column_drag` 该分支的文档。
        #[test]
        fn project_split_collapses_when_dragged_narrower_than_footer_buttons() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Project),
                window_width,
                &state,
            );
            let target_ratio = (project::footer_min_width() - 10.0) / pair_w;
            let logical_x = x0 + target_ratio * pair_w;
            let result = apply_column_drag(
                state.clone(),
                Divider::ProjectSplit,
                window_width,
                logical_x,
            );
            assert!(
                result.project_list_collapsed,
                "低于两按钮宽度应直接收起面板"
            );
            assert_eq!(
                result.project_split, state.dims.project_split,
                "收起时应冻结上一次的 project_split,不写入挤爆按钮的小比例"
            );
        }

        /// 对称场景:拖回比两按钮宽度更宽时应保持/恢复展开。
        #[test]
        fn project_split_stays_expanded_when_wider_than_footer_buttons() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Project),
                window_width,
                &state,
            );
            let target_ratio = (project::footer_min_width() + 20.0) / pair_w;
            let logical_x = x0 + target_ratio * pair_w;
            let result = apply_column_drag(state, Divider::ProjectSplit, window_width, logical_x);
            assert!(!result.project_list_collapsed, "宽于两按钮宽度不应收起面板");
        }
    }

    /// `apply_column_drag` 里 `RightPairSplit`(Agent/Conversations)的
    /// side+镜像感知改造测试。默认在右栏、默认"内容在前"——默认栏下拖拽点
    /// 越靠右,内容占比越大、列表占比越*小*;挪到左栏后镜像成"列表在前",
    /// 方向反转。
    mod apply_column_drag_right_pair_mirror_tests {
        use super::*;

        #[test]
        fn agent_split_direction_on_default_side_matches_pre_migration_behavior() {
            let state = test_state(); // right_view 已经是 Agent
            let window_width = 1600.0;
            let right_x0 = window_width
                - byteui::theme::geometry::icon_rail_width()
                - right_zone_width(window_width, &state);
            let near = apply_column_drag(
                state.clone(),
                Divider::RightPairSplit,
                window_width,
                right_x0 + 50.0,
            );
            let far = apply_column_drag(
                state,
                Divider::RightPairSplit,
                window_width,
                right_x0 + 250.0,
            );
            assert!(
                far.agent_split < near.agent_split,
                "near={} far={}",
                near.agent_split,
                far.agent_split
            );
        }

        #[test]
        fn agent_split_direction_flips_when_relocated_to_left_side() {
            let mut state = test_state();
            state
                .layout
                .rail_layout
                .right
                .retain(|&k| k != PanelKind::Agent);
            state.layout.rail_layout.left.push(PanelKind::Agent);
            let window_width = 1600.0;
            let near = apply_column_drag(
                state.clone(),
                Divider::RightPairSplit,
                window_width,
                byteui::theme::geometry::icon_rail_width() + 50.0,
            );
            let far = apply_column_drag(
                state,
                Divider::RightPairSplit,
                window_width,
                byteui::theme::geometry::icon_rail_width() + 250.0,
            );
            assert!(
                far.agent_split > near.agent_split,
                "镜像态下方向应反转:near={} far={}",
                near.agent_split,
                far.agent_split
            );
        }

        #[test]
        fn conversations_split_direction_on_default_side_matches_pre_migration_behavior() {
            let mut state = test_state();
            state.right_view = PanelKind::Conversations;
            let window_width = 1600.0;
            let right_x0 = window_width
                - byteui::theme::geometry::icon_rail_width()
                - right_zone_width(window_width, &state);
            let near = apply_column_drag(
                state.clone(),
                Divider::RightPairSplit,
                window_width,
                right_x0 + 50.0,
            );
            let far = apply_column_drag(
                state,
                Divider::RightPairSplit,
                window_width,
                right_x0 + 250.0,
            );
            assert!(
                far.conversations_split < near.conversations_split,
                "near={} far={}",
                near.conversations_split,
                far.conversations_split
            );
        }

        #[test]
        fn conversations_split_direction_flips_when_relocated_to_left_side() {
            let mut state = test_state();
            state.right_view = PanelKind::Conversations;
            state
                .layout
                .rail_layout
                .right
                .retain(|&k| k != PanelKind::Conversations);
            state.layout.rail_layout.left.push(PanelKind::Conversations);
            let window_width = 1600.0;
            let near = apply_column_drag(
                state.clone(),
                Divider::RightPairSplit,
                window_width,
                byteui::theme::geometry::icon_rail_width() + 50.0,
            );
            let far = apply_column_drag(
                state,
                Divider::RightPairSplit,
                window_width,
                byteui::theme::geometry::icon_rail_width() + 250.0,
            );
            assert!(
                far.conversations_split > near.conversations_split,
                "镜像态下方向应反转:near={} far={}",
                near.conversations_split,
                far.conversations_split
            );
        }
    }

    /// 拖各面板分隔线把列表侧拖到比 `project::footer_min_width`(所有可
    /// 收纳面板统一共用这一份估算——按用户要求"所有面板最小宽度都和项目
    /// 面板一样,就是两个按钮的宽度",不是各面板各按自己的 footer/头部再
    /// 单独估一套)还窄时应直接收起、冻结上一次的 split 比例,拖回超过阈值
    /// 时对称展开——同 `apply_column_drag_files_project_web_mirror_tests`
    /// 里 `project_split_collapses_when_dragged_narrower_than_footer_buttons`
    /// 一套口径,这里补齐其余面板(Files 有专门的 `clamp_files_split_to_range`
    /// 覆盖,这里不重复)。默认 640 宽面板区下 `min_split_ratio()`(0.2)
    /// 算出的像素宽(0.2×632≈126px)已经小于这份阈值(≈198px),所以直接用
    /// `test_state()`/1600 窗口宽就能触发,不需要额外收窄面板区。
    mod apply_column_drag_collapse_tests {
        use super::*;

        #[test]
        fn ssh_split_collapses_when_narrower_than_footer_button() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Ssh),
                window_width,
                &state,
            );
            let target_ratio = (project::footer_min_width() - 10.0) / pair_w;
            let logical_x = x0 + target_ratio * pair_w;
            let result =
                apply_column_drag(state.clone(), Divider::SshSplit, window_width, logical_x);
            assert!(result.ssh_list_collapsed);
            assert_eq!(result.ssh_split, state.dims.ssh_split);
        }

        #[test]
        fn ssh_split_stays_expanded_when_wider_than_footer_button() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Ssh),
                window_width,
                &state,
            );
            let target_ratio = (project::footer_min_width() + 20.0) / pair_w;
            let logical_x = x0 + target_ratio * pair_w;
            let result = apply_column_drag(state, Divider::SshSplit, window_width, logical_x);
            assert!(!result.ssh_list_collapsed);
        }

        #[test]
        fn todo_split_collapses_when_narrower_than_footer_button() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Todo),
                window_width,
                &state,
            );
            let target_ratio = (project::footer_min_width() - 10.0) / pair_w;
            let logical_x = x0 + target_ratio * pair_w;
            let result =
                apply_column_drag(state.clone(), Divider::TodoSplit, window_width, logical_x);
            assert!(result.todo_list_collapsed);
            assert_eq!(result.todo_split, state.dims.todo_split);
        }

        #[test]
        fn todo_split_stays_expanded_when_wider_than_footer_button() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Todo),
                window_width,
                &state,
            );
            let target_ratio = (project::footer_min_width() + 20.0) / pair_w;
            let logical_x = x0 + target_ratio * pair_w;
            let result = apply_column_drag(state, Divider::TodoSplit, window_width, logical_x);
            assert!(!result.todo_list_collapsed);
        }

        #[test]
        fn database_split_collapses_when_narrower_than_footer_buttons() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Database),
                window_width,
                &state,
            );
            let target_ratio = (project::footer_min_width() - 10.0) / pair_w;
            let logical_x = x0 + target_ratio * pair_w;
            let result = apply_column_drag(
                state.clone(),
                Divider::DatabaseSplit,
                window_width,
                logical_x,
            );
            assert!(result.database_list_collapsed);
            assert_eq!(result.database_split, state.dims.database_split);
        }

        #[test]
        fn database_split_stays_expanded_when_wider_than_footer_buttons() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Database),
                window_width,
                &state,
            );
            let target_ratio = (project::footer_min_width() + 20.0) / pair_w;
            let logical_x = x0 + target_ratio * pair_w;
            let result = apply_column_drag(state, Divider::DatabaseSplit, window_width, logical_x);
            assert!(!result.database_list_collapsed);
        }

        /// Usage 默认"内容在前、筛选栏(list)在后",list 占比是
        /// `1 - raw_ratio`(见 `Divider::UsageSplit` 分支),所以要把 list
        /// 拖窄得把 `logical_x` 推得更靠右——不是简单套用 Ssh/Todo/Database
        /// 那套"list 在前"的坐标公式;Agent/Conversations(`RightPairSplit`)
        /// 同一个方向。
        #[test]
        fn usage_split_collapses_when_narrower_than_header() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Usage),
                window_width,
                &state,
            );
            let target_list_ratio = (project::footer_min_width() - 10.0) / pair_w;
            let logical_x = x0 + (1.0 - target_list_ratio) * pair_w;
            let result =
                apply_column_drag(state.clone(), Divider::UsageSplit, window_width, logical_x);
            assert!(result.usage_list_collapsed);
            assert_eq!(result.usage_split, state.dims.usage_split);
        }

        #[test]
        fn usage_split_stays_expanded_when_wider_than_header() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Usage),
                window_width,
                &state,
            );
            let target_list_ratio = (project::footer_min_width() + 20.0) / pair_w;
            let logical_x = x0 + (1.0 - target_list_ratio) * pair_w;
            let result = apply_column_drag(state, Divider::UsageSplit, window_width, logical_x);
            assert!(!result.usage_list_collapsed);
        }

        #[test]
        fn agent_split_collapses_when_narrower_than_header() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Agent),
                window_width,
                &state,
            );
            let target_list_ratio = (project::footer_min_width() - 10.0) / pair_w;
            let logical_x = x0 + (1.0 - target_list_ratio) * pair_w;
            let result = apply_column_drag(
                state.clone(),
                Divider::RightPairSplit,
                window_width,
                logical_x,
            );
            assert!(result.agent_list_collapsed);
            assert_eq!(result.agent_split, state.dims.agent_split);
        }

        #[test]
        fn agent_split_stays_expanded_when_wider_than_header() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Agent),
                window_width,
                &state,
            );
            let target_list_ratio = (project::footer_min_width() + 20.0) / pair_w;
            let logical_x = x0 + (1.0 - target_list_ratio) * pair_w;
            let result = apply_column_drag(state, Divider::RightPairSplit, window_width, logical_x);
            assert!(!result.agent_list_collapsed);
        }

        #[test]
        fn conversations_split_collapses_when_narrower_than_footer() {
            let mut state = test_state();
            state.right_view = PanelKind::Conversations;
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Conversations),
                window_width,
                &state,
            );
            let target_list_ratio = (project::footer_min_width() - 10.0) / pair_w;
            let logical_x = x0 + (1.0 - target_list_ratio) * pair_w;
            let result = apply_column_drag(
                state.clone(),
                Divider::RightPairSplit,
                window_width,
                logical_x,
            );
            assert!(result.conversations_list_collapsed);
            assert_eq!(result.conversations_split, state.dims.conversations_split);
        }

        #[test]
        fn conversations_split_stays_expanded_when_wider_than_footer() {
            let mut state = test_state();
            state.right_view = PanelKind::Conversations;
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::Conversations),
                window_width,
                &state,
            );
            let target_list_ratio = (project::footer_min_width() + 20.0) / pair_w;
            let logical_x = x0 + (1.0 - target_list_ratio) * pair_w;
            let result = apply_column_drag(state, Divider::RightPairSplit, window_width, logical_x);
            assert!(!result.conversations_list_collapsed);
        }

        #[test]
        fn group_chat_split_collapses_when_narrower_than_header() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::GroupChat),
                window_width,
                &state,
            );
            // 群聊默认"内容在前、群列表在后"(同 Usage),拖窄群列表得把
            // `logical_x` 推得更靠右,坐标公式同 UsageSplit。
            let target_list_ratio = (project::footer_min_width() - 10.0) / pair_w;
            let logical_x = x0 + (1.0 - target_list_ratio) * pair_w;
            let result = apply_column_drag(
                state.clone(),
                Divider::GroupChatSplit,
                window_width,
                logical_x,
            );
            assert!(result.group_chat_list_collapsed);
            assert_eq!(result.group_chat_split, state.dims.group_chat_split);
        }

        #[test]
        fn group_chat_split_stays_expanded_when_wider_than_header() {
            let state = test_state();
            let window_width = 1600.0;
            let (x0, pair_w) = pair_x0_and_width(
                state.layout.rail_layout.side_of(PanelKind::GroupChat),
                window_width,
                &state,
            );
            let target_list_ratio = (project::footer_min_width() + 20.0) / pair_w;
            let logical_x = x0 + (1.0 - target_list_ratio) * pair_w;
            let result = apply_column_drag(state, Divider::GroupChatSplit, window_width, logical_x);
            assert!(!result.group_chat_list_collapsed);
        }
    }
}

#[cfg(test)]
mod browser_hidden_tests {
    use super::browser_pages_hidden;

    /// 页签拖拽进行中必须藏起网页,否则拖到网页区松手收不到 `Released`,拖拽结束不了(Review Focus 3)。
    #[test]
    fn drag_ending_over_the_webview_still_ends() {
        assert!(browser_pages_hidden(false, true), "拖拽中藏起网页");
        assert!(
            browser_pages_hidden(true, false),
            "输入框右键菜单打开时藏起网页(原有行为)"
        );
        assert!(
            !browser_pages_hidden(false, false),
            "没有拖拽也没有浮层时网页照常显示"
        );
    }

    /// `browser_desired` 必须经过这个判断(首页与工作区两条分支共用),不能各写一份。
    #[test]
    fn browser_desired_uses_the_shared_hide_rule() {
        let src = include_str!("app.rs");
        let body = &src[src.find("pub fn browser_desired(").unwrap()..];
        let end = body.find("\n    }\n").unwrap();
        assert!(body[..end].contains("browser_pages_hidden("));
        assert!(!body[..end].contains("self.text_input_menu.is_some() ||"));
    }
}
