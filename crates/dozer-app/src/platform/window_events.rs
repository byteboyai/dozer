//! 窗口事件状态机:`Runner` 状态(Loading/Ready)与 `impl Runner`(窗口事件
//! 分发、焦点路由、webview 池同步)。Phase 1 结构重组时从 `main.rs` 抽出,
//! 逻辑保持原样。`impl winit::application::ApplicationHandler<Message>
//! for Runner`(`resumed`/`user_event`/`window_event`)本应同批搬走,当时
//! 漏了——`main.rs` 因此仍有 1498 行,跟 Phase 1"main.rs 收敛"的目标不符,
//! 现在补搬过来,跟同一个 `Runner` 类型的另一半 `impl` 合并到一起。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use serde_json;

use iced_wgpu::graphics::{Shell, Viewport};
use iced_wgpu::{Engine, Renderer, wgpu};
use iced_winit::Clipboard;
use iced_winit::conversion;
use iced_winit::core::Renderer as _;
use iced_winit::core::alignment;
use iced_winit::core::input_method::InputMethod;
use iced_winit::core::mouse;
use iced_winit::core::renderer;
use iced_winit::core::text;
use iced_winit::core::text::Renderer as _;
use iced_winit::core::time::Instant;
use iced_winit::core::window;
use iced_winit::core::{Color, Event, Font, Pixels, Point, Rectangle, Size, Theme};
use iced_winit::futures;
use iced_winit::runtime::user_interface::{self, UserInterface};

/// 「未就绪的 Rendered 宿主离屏停放」用的逻辑 x 坐标:远在窗口左侧之外,
/// 被窗口裁剪而不可见,但视图本身 `visible=true`,WKWebView 照常跑
/// `requestAnimationFrame`(hidden 视图会被 WebKit 挂起,docx 等等 rAF 的
/// 渲染器会死锁)。见 `WebviewSpec::park_offscreen`。
const OFFSCREEN_PARK_X: f32 = -100_000.0;

use winit::platform::macos::WindowAttributesExtMacOS;
use winit::window::CursorIcon;
use winit::{
    dpi::LogicalSize,
    event::{ElementState, Ime, WindowEvent},
    event_loop::ControlFlow,
    keyboard::ModifiersState,
};

use crate::app::{App, Message, PanelKind};
use crate::extensions;
use crate::extensions::files;
use crate::platform::approval_overlay;
use crate::platform::confirm_overlay;
use crate::platform::database_drivers_overlay;
use crate::platform::database_source_overlay;
use crate::platform::edit_history_overlay;
use crate::platform::file_history_overlay;
use crate::platform::files_move_overlay;
use crate::platform::group_create_overlay;
use crate::platform::notification_overlay;
use crate::platform::overlay_host::OverlayHost;
use crate::platform::project_create_overlay;
use crate::platform::project_delete_overlay;
use crate::platform::project_scaffold_overlay;
use crate::platform::search_overlay;
use crate::platform::settings_overlay;
use crate::platform::ssh_host_overlay;
use crate::platform::toast_overlay;
use crate::platform::todo_detail_overlay;
use crate::preview;
use crate::theme;

mod overlay_windows;
mod redraw;

dozer_core::scope!(LOG, module, "platform");

/// 主窗口上最后一次设下的光标是否不是默认箭头(见 [`host_cursor_update`])。
static HOST_CURSOR_CUSTOM: AtomicBool = AtomicBool::new(false);

/// 网页内容(目前是 Todo 列表)上报的光标:0 = 默认(网页不管),其余见
/// [`web_cursor_icon`]。IPC 回调线程写、事件环读。
pub(crate) static WEB_CURSOR_CODE: AtomicU8 = AtomicU8::new(0);
/// 事件环已经替网页设上的光标码;0 = 没替网页设过。
static WEB_CURSOR_APPLIED: AtomicU8 = AtomicU8::new(0);

/// 网页上报的光标名 → 码。不认识的名字一律当默认。
pub(crate) fn web_cursor_code(name: &str) -> u8 {
    match name {
        "pointer" => 1,
        "text" => 2,
        "grab" => 3,
        "grabbing" => 4,
        "ns-resize" => 5,
        // 拖拽移动卡片:十字箭头(网页在拖拽期间经 cursor IPC 上报 `move`)。
        "move" => 6,
        _ => 0,
    }
}

pub(crate) fn web_cursor_icon(code: u8) -> CursorIcon {
    match code {
        1 => CursorIcon::Pointer,
        2 => CursorIcon::Text,
        3 => CursorIcon::Grab,
        4 => CursorIcon::Grabbing,
        5 => CursorIcon::NsResize,
        6 => CursorIcon::Move,
        _ => CursorIcon::Default,
    }
}

/// 这一帧主窗口该设什么光标;`None` = 不碰。
///
/// winit 在整个窗口上登记了一块 cursor rect,窗口光标以它为准:WebKit 自己
/// 设的手型/文本光标,会在 webview 重设尺寸等触发 cursor rect 重算时被它盖回
/// 箭头(实测任务列表按钮悬停一直是箭头)。所以网页把"它想要的光标"经 IPC
/// 报上来(`web_code`),由宿主通过 winit 设,并在变化时才设一次。
///
/// 网页没报(`web_code == 0`)时:刚从分隔线等处移进去,窗口上还留着宿主设的
/// resize 光标,进入时复位成箭头一次。拖动分隔线途中指针扫过 webview 不复位。
fn host_cursor_update(
    icon: CursorIcon,
    over_webview: bool,
    divider_dragging: bool,
    web_code: u8,
    custom: &AtomicBool,
    applied: &AtomicU8,
) -> Option<CursorIcon> {
    if !over_webview {
        applied.store(0, Ordering::Relaxed);
        custom.store(icon != CursorIcon::Default, Ordering::Relaxed);
        Some(icon)
    } else if divider_dragging {
        None
    } else if web_code != 0 {
        if applied.swap(web_code, Ordering::Relaxed) == web_code {
            None
        } else {
            custom.store(true, Ordering::Relaxed);
            Some(web_cursor_icon(web_code))
        }
    } else {
        // 两个标记都要清,不能短路。
        let web_was_set = applied.swap(0, Ordering::Relaxed) != 0;
        let host_was_set = custom.swap(false, Ordering::Relaxed);
        (web_was_set || host_was_set).then_some(CursorIcon::Default)
    }
}

/// 按 iced 本帧算出的 `mouse_interaction` 刷新窗口光标。
///
/// 这套事件循环是手写的(不是 `iced_winit::program::run`),光标刷新必须
/// **两条路径都走**:`RedrawRequested` 分支画完帧后算一次首屏/存量态,
/// 事件分支(尤其 `CursorMoved`)也必须立刻用 `interface.update` 返回的
/// state 更新一次。少了后者就会出一个很隐蔽的 bug:纯 hover 移动鼠标
/// (不点击、不产生消息、不触发重绘)时 iced 根本不会重算 interaction
/// ——光标形状会停在**进入前**那一片区域的形状上。代码编辑器尤其明显:
/// `text_editor` 悬停时只返回 `Interaction::Text`、不做任何会引发重绘的
/// 动画/hover 消息,于是即使它正确地报了 `Text`,窗口光标也永远刷不出
/// I 形;而页签/按钮有 hover 动画、会触发重绘,看上去"正常",掩盖了缺口。
///
/// 光标落进任一**可见** wry 子视图(预览/浏览器面板)时把控制权让给
/// WKWebView:窗口级 NSCursor 全局唯一、谁最后写谁赢,iced 每帧强刷会把
/// webview 自己的握手/文本光标盖成箭头(见 `webview_rects` 字段文档)。
fn apply_mouse_cursor(
    window: &winit::window::Window,
    app: &App,
    webview_rects: &[(f32, f32, f32, f32)],
    mouse_interaction: mouse::Interaction,
) {
    if let Some(icon) = conversion::mouse_interaction(mouse_interaction) {
        let cursor_over_webview = webview_rects.iter().any(|&(wx, wy, ww, wh)| {
            let (cx, cy) = app.last_cursor;
            ww > 0.0 && wh > 0.0 && cx >= wx && cx <= wx + ww && cy >= wy && cy <= wy + wh
        });
        if !cursor_over_webview {
            WEB_CURSOR_CODE.store(0, Ordering::Relaxed);
        }
        let next = host_cursor_update(
            icon,
            cursor_over_webview,
            app.dragging.is_some(),
            WEB_CURSOR_CODE.load(Ordering::Relaxed),
            &HOST_CURSOR_CUSTOM,
            &WEB_CURSOR_APPLIED,
        );
        if let Some(icon) = next {
            window.set_cursor(icon);
            window.set_cursor_visible(true);
        }
    } else {
        window.set_cursor_visible(false);
    }

    // 顶栏原生拖窗守卫复用这同一个每帧算出的 interaction——非 `None`
    // 即悬停在某个可交互控件上(页签/关闭按钮/…),见
    // `install_topbar_drag_guard` 文档。
    #[cfg(target_os = "macos")]
    {
        let hovered = mouse_interaction != mouse::Interaction::None;
        crate::platform::window::TOPBAR_CONTROL_HOVERED
            .store(hovered, std::sync::atomic::Ordering::Relaxed);
    }
}

#[allow(clippy::large_enum_variant)]
pub(crate) enum Runner {
    /// 持有启动序列已经构建好的 `App`（daemon 已连上/已降级为
    /// 错误态，视情况可能已经装好若干恢复出来的项目页签与 tab）；
    /// `resumed()` 建好窗口/wgpu 后把它 `take()` 出来转入 `Ready`。用
    /// `Option` 包一层只是为了能在 `&mut self` 上 `take`，正常情况下
    /// `resumed()` 只会被调用一次。
    Loading(Option<App>, winit::event_loop::EventLoopProxy<Message>),
    Ready {
        window: Arc<winit::window::Window>,
        queue: wgpu::Queue,
        device: wgpu::Device,
        /// 建主窗口 wgpu 资源时用的 `Instance`/`Adapter`,原本只是
        /// `resumed()` 里的局部变量、用完就扔——search overlay 窗口
        /// (`platform/search_overlay.rs`)要另开一个 `Surface`+`Engine`,
        /// 必须用同一个 `Instance` 建 surface、同一个 `Adapter` 建
        /// `Engine`(不能用一个新建的、跟当前 `device`/`queue` 没有血缘
        /// 关系的 `Instance`/`Adapter`),所以补存下来。
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        surface: wgpu::Surface<'static>,
        format: wgpu::TextureFormat,
        renderer: iced_renderer::Renderer,
        app: App,
        events: Vec<Event>,
        cursor: mouse::Cursor,
        cache: user_interface::Cache,
        clipboard: Clipboard,
        viewport: Viewport,
        modifiers: ModifiersState,
        resized: bool,
        /// 预览 webview 池:tab id → (句柄, 当前已加载 URL)。句柄只在
        /// 本事件环存取(spike 约束 2);URL 缓存用于导航去重。
        webviews: std::collections::HashMap<usize, crate::runtime::PoolEntry>,
        /// 浏览器网页的原生层(bytehost `WebPool`,不可信内容)。浏览器页面是任意网页,不和可信预览共用
        /// `webviews` 池与构建器:池自己持有句柄,没有 `dozer://` 协议、没有注入脚本、没有 IPC。
        browser_native: crate::browser_native::BrowserNative,
        /// T6:最近一次观察到的 `display_generation`(仅供参考)。实际「是否已对本 slot 推送本代次」
        /// 由 `AppViews::locale_pushed` 跟踪,`apply_pending_app_locales` 据此做幂等重推与失败重试。
        app_locale_generation: u64,
        /// 上一次同步 webview 池时聚焦的项目 id。两个池都是**窗口级**的,
        /// key 是 `PreviewPane` 的 tab id,而那个 id 在每个项目的
        /// `Workspace` 里都从 0 独立起编——项目 A 的预览 tab 0 和项目 B 的
        /// 预览 tab 0 会撞成同一个 key。撞上时 `sync_webview_pool` 会认为
        /// "这个 id 已经有 webview 了",只对**旧** webview 调 `load_url`;
        /// 而旧 webview 的 `dozer://` 协议闭包捕获的是**项目 A** 的
        /// `allowed_files` 白名单,于是项目 B 的文件请求被那份白名单挡下,
        /// 预览一片空白(切回 A 又正常,表现成"切到 B 就坏了")。
        ///
        /// 所以聚焦项目一变就整池清空,强制每个 webview 重新创建、重新
        /// 捕获当前项目的白名单。这不损失缓存:`sync_webview_pool` 的
        /// `retain` 本来就只保留"当前项目期望清单里的 id",切走的项目的
        /// webview 无论如何都会被销毁。
        webview_project: Option<i64>,
        /// 最近一次同步后所有**可见** wry 子视图的逻辑矩形(窗口逻辑坐标
        /// `(x, y, w, h)`),两个池(预览 + 浏览器)合并。每帧在
        /// `sync_previews` 里重算,`RedrawRequested` 的 cursor 更新用它做
        /// 命中测试:光标落在任一 webview 内就**不**调 `window.set_cursor`,
        /// 把光标控制权让给 WKWebView——否则 iced 每帧把窗口光标强制刷成
        /// 箭头,会盖掉 WKWebView 自己在超链接上显示的握手光标。
        webview_rects: Vec<(f32, f32, f32, f32)>,
        /// 控件请求的下一次重绘时间(页签淡入、提示延时),见 `redraw_schedule`。
        widget_redraw_at: Option<std::time::Instant>,
        /// 独立弹窗里忙碌按钮动画的下一帧,见 `redraw_schedule::OverlayFrames`。
        overlay_frames: crate::platform::redraw_schedule::OverlayFrames<winit::window::Window>,
        /// 本次 `sync_previews` 中**被丢弃或替换原生实例**的池槽 id(来自两个
        /// 池的 `PoolSyncOutcome::dropped`:预算淘汰、host 种类切换、项目切换
        /// 整池清空后重建等)。单固定槽面板(Usage/CodeHealth)在紧随其后的
        /// `apply_pending_editor_commands` 里据此把 Surface 推到 `Destroyed`
        /// 并递增代数——不能仅凭"下一帧数字槽还在池里"推断实例未变。
        pool_dropped_ids: std::collections::HashSet<usize>,
        /// 最近一次光标物理位置(CursorMoved 更新),鼠标点击时用于命中测试。
        cursor_phys: winit::dpi::PhysicalPosition<f64>,
        /// 是否有外部 OS 文件正处于拖拽过程(winit `HoveredFile` 置
        /// true、`HoveredFileCancelled`/`DroppedFile` 置 false)。置 true
        /// 期间每个 `CursorMoved` 都会 re-hit-test 文件树并刷新 `FileDragHover`
        /// 高亮;置 false 时收起高亮并把拖入交回终端现状行为。
        files_dragging: bool,
        /// 左键当前是否物理按住(`MouseInput{Pressed/Released, Left}`
        /// 各自置 true/false)。树内拖拽的 `Pending → Dragging` 确认
        /// (`App::maybe_confirm_tree_drag`)额外拿它当硬性前提——纯靠
        /// 存好的按下坐标/时间戳和当前光标比对,万一那次按下对应的
        /// `MouseInput::Released` 因为某种原因没能触发树内拖拽的收尾
        /// (`TreeDragRelease`),`tree_drag` 就会一直卡在 `Pending`,
        /// 之后任何单纯的鼠标悬停(不按键)只要位移/时长凑够阈值,都会
        /// 被误判成"确认了一次拖拽"——2026-09 用户实测反馈并截图:点击
        /// 展开箭头、松开左键后,仅仅轻微移动鼠标(未按住任何键)就冒出
        /// 了跟随光标的幽灵胶囊,该文件"隔空"就能被挪到任意目录。这个
        /// 标志位是自愈:没有物理按住左键,`maybe_confirm_tree_drag`
        /// 直接拒绝确认并顺手清掉任何残留的 `tree_drag`。
        left_mouse_down: bool,
        /// 键盘焦点去向路由(host 侧产品中立的 [`bytehost_desktop::FocusRouter`],
        /// 键为产品业务意图 [`FocusIntent`])。内部同时承载"待应用的一次性意图"
        /// 与"常驻的当前归属"——原来是 `pending_focus`/`current_focus` 两个字段,
        /// 现由 host 统一管理,见兼容桥 C12。待处理意图在 `sync_previews`
        /// 之后由 `apply_pending_focus` 统一消费(确保新建 webview 已入池)。
        focus: bytehost_desktop::FocusRouter<FocusIntent>,
        /// 事件循环代理:webview IPC handler 用它把 `WebViewFocused` 送回
        /// UI 线程(winit 收不到子 webview 上的鼠标点击)。
        proxy: winit::event_loop::EventLoopProxy<Message>,
        /// 独立原生窗口宿主——`None` 表示当前没开。生命周期由
        /// `sync_search_overlay` 按 `ws.search.is_open()` 单向驱动开/关。
        search_overlay: Option<search_overlay::SearchOverlay>,
        /// 同 `search_overlay`,`file_history` 弹窗的独立窗口宿主。生命
        /// 周期由 `sync_file_history_overlay` 按 `app.file_history.
        /// is_some()` 单向驱动开/关,且与 `search_overlay` 互斥(见
        /// `OverlayKind`/`close_other_overlays`)。
        file_history_overlay: Option<file_history_overlay::FileHistoryOverlay>,
        /// 同 `file_history_overlay`,`edit_history`(Agent 修改历史)弹窗的
        /// 独立窗口宿主。生命周期由 `sync_edit_history_overlay` 按
        /// `app.edit_history.is_some()` 驱动,且与其他 overlay 互斥(见
        /// `OverlayKind`/`close_other_overlays`)。
        edit_history_overlay: Option<edit_history_overlay::EditHistoryOverlay>,
        /// 同 `search_overlay`/`file_history_overlay`,"创建项目"弹窗的
        /// 独立窗口宿主。**不接入失焦关闭**(见 `ProjectCreateOverlay` 文档
        /// 注释),生命周期只由 `sync_project_create_overlay` 按
        /// `app.project_create.is_some()` 驱动。
        project_create_overlay: Option<project_create_overlay::ProjectCreateOverlay>,
        /// 同 `search_overlay`/`file_history_overlay`/`project_create_
        /// overlay`,设置弹窗的独立窗口宿主。生命周期由共享
        /// `DialogController` 的 `Create` / `Destroy` 命令驱动
        /// (`sync_settings_overlay`),与其余三类互斥。
        settings_overlay: Option<settings_overlay::SettingsOverlay>,
        /// 通用 confirm 弹窗的独立窗口宿主(五个 confirm 形态消费方共用)。
        /// 生命周期由 `sync_confirm_overlay` 按
        /// `confirm_overlay::desired_confirm` 单向驱动开/关,与其余四类互斥。
        confirm_overlay: Option<confirm_overlay::ConfirmOverlay>,
        /// Agent 审批确认框。生命周期由 `sync_approval_overlay` 按
        /// `approval_overlay::desired_approval`(队首)单向驱动开/关;失焦不关,
        /// Esc/原生关闭 = 拒绝。
        approval_overlay: Option<approval_overlay::ApprovalOverlay>,
        /// 数据库「管理驱动」弹窗的独立窗口宿主,生命周期由
        /// `sync_database_drivers_overlay` 按 `app.database.drivers_popup_open()`
        /// 单向驱动。
        database_drivers_overlay: Option<database_drivers_overlay::DatabaseDriversOverlay>,
        /// 数据库「新增/编辑数据源」表单的独立窗口宿主,生命周期由
        /// `sync_database_source_overlay` 按当前工作区
        /// `database.editing()` 单向驱动。需 IME。
        database_source_overlay: Option<database_source_overlay::DatabaseSourceOverlay>,
        /// 文件树"拖拽移动"确认弹窗的独立窗口宿主,生命周期由
        /// `sync_files_move_overlay` 按当前工作区 `files.pending_move_is_some()`
        /// 单向驱动。不接失焦关闭(见模块文档)。
        files_move_overlay: Option<files_move_overlay::FilesMoveOverlay>,
        /// 底栏通知列表的独立窗口宿主,由 `sync_notification_overlay` 按
        /// `app.notifications.is_open()` 驱动。
        notification_overlay: Option<notification_overlay::NotificationOverlay>,
        /// Project「修复项目」进度弹窗的独立窗口宿主,生命周期由
        /// `sync_project_scaffold_overlay` 按当前工作区
        /// `project_panel.scaffold_popup_open() && scaffold_run.is_some()` 单向驱动。
        /// 语义:不接失焦/Esc/关窗关闭(见模块文档)。
        project_scaffold_overlay: Option<project_scaffold_overlay::ProjectScaffoldOverlay>,
        /// Project「删除项目」三选一确认的独立窗口宿主,生命周期由
        /// `sync_project_delete_overlay` 按当前工作区
        /// `project_panel.delete_pending` 单向驱动。失焦不关。
        project_delete_overlay: Option<project_delete_overlay::ProjectDeleteOverlay>,
        /// SSH「添加/编辑主机」表单的独立窗口宿主,生命周期由
        /// `sync_ssh_host_overlay` 按当前工作区 `ssh.editing()` 单向驱动。
        /// 需 IME。
        ssh_host_overlay: Option<ssh_host_overlay::SshHostOverlay>,
        /// Todo 任务详情弹窗的独立窗口宿主,生命周期由
        /// `sync_todo_detail_overlay` 按当前工作区 `todo.detail_popup_open()`
        /// 单向驱动。需 IME。
        todo_detail_overlay: Option<todo_detail_overlay::TodoDetailOverlay>,
        /// 群聊「新建群聊」表单的独立窗口宿主,生命周期由
        /// `sync_group_chat_create_overlay` 按当前工作区
        /// `group_chat.new_group_dialog_open()` 单向驱动。需 IME;失焦不关闭
        /// (保留已填主题与已选 agent),仅 Esc / 取消 / 创建按钮关闭。
        group_chat_create_overlay: Option<group_create_overlay::GroupChatCreateOverlay>,
        /// Toast 的独立原生窗口。**不参与** `OverlayKind`/`close_other_overlays`
        /// (非模态,与任何模态弹窗并存)。生命周期由 `sync_toast_overlay` 按
        /// `app.toast` 单向驱动:有 Toast 才建窗,清空即销毁。
        toast_overlay: Option<toast_overlay::ToastOverlay>,
    },
}
/// 点击/消息后决定键盘焦点归谁:预览 webview、浏览器 webview(各自
/// ⌘C 走原生复制)或窗口(终端)。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusIntent {
    Preview(PanelKind),
    Browser,
    Terminal,
}

impl FocusIntent {
    /// 业务意图 → host 中立的焦点去向:`Terminal` 是"窗口本身",其余是
    /// "某扇原生子视图"(键仍是产品 `FocusIntent`,由 `apply_pending_focus`
    /// 的解算器解成 webview 句柄)。这是产品把业务键喂给 host `FocusRouter`
    /// 的唯一转换点。
    fn target(self) -> bytehost_desktop::FocusTarget<FocusIntent> {
        match self {
            FocusIntent::Terminal => bytehost_desktop::FocusTarget::Window,
            other => bytehost_desktop::FocusTarget::Native(other),
        }
    }
}

/// 独立窗口弹窗的种类,给"开一个就关掉其它已开的"这条互斥规则用(见
/// `docs/superpowers/specs/2026-09-18-overlay-window-shared-abstraction-
/// design.md`「架构」第 2 节)。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverlayKind {
    Search,
    FileHistory,
    EditHistory,
    ProjectCreate,
    Settings,
    Confirm,
    Approval,
    DatabaseDrivers,
    DatabaseSource,
    FilesMove,
    Notifications,
    ProjectScaffold,
    ProjectDelete,
    SshHost,
    TodoDetail,
    GroupChatCreate,
}

impl Runner {
    /// 键盘/IME 输入拦截处：终端聚焦时把原始 `WindowEvent` 经
    /// `keymap` 翻译成字节，直接回灌 `App`（`Message::TermInput`），
    /// 不必改动 `winit::application::ApplicationHandler` 的实现本身。
    ///
    /// `App::update` 收到 `TermInput` 后写给 daemon（`client.write`），
    /// 不再本地 echo——回显完全走 PTY 真实回路（daemon → attach 流 →
    /// `Message::TermOutput` → `TerminalModel::feed`）。
    /// 清除文件树拖拽高亮(`drag_hover` 置空)+ 展开计时。拖拽取消/落下
    /// 但不在树上时调用,让上一帧金框高亮立刻消失(否则树会一直亮着
    /// 直到下一次 hover),顺带清掉可能残留的展开计时,避免下一场全新
    /// 拖拽被上一场的残留计时提前触发展开。
    fn clear_file_drag_hover(app: &mut App) {
        app.update(Message::Files(
            crate::extensions::files::Message::FileDragHover(std::collections::HashSet::new()),
        ));
        app.clear_drag_hover_expand();
    }

    /// `on_window_event` 的第一阶段:同步窗口焦点/动画暂停、左键物理按住状态、
    /// 光标位置与点击焦点路由,以及文件拖拽悬停/落下。原样从 `on_window_event`
    /// 搬出;`Some(x)` 就是原先在这一段里的提前 `return x`,`None` 表示继续往下走。
    fn track_pointer_and_drag(&mut self, event: &WindowEvent) -> Option<bool> {
        let Self::Ready {
            app,
            window,
            modifiers,
            cursor_phys,
            files_dragging,
            left_mouse_down,
            focus,
            webviews,
            ..
        } = self
        else {
            return Some(false);
        };

        let focused = match event {
            WindowEvent::Focused(focused) => *focused,
            _ => window.has_focus(),
        };
        app.animations_paused = !focused || window.is_minimized().unwrap_or(false);

        // 主窗口事件处理期间,原生菜单挂靠主窗口(浮窗分支会再覆盖成浮窗)。
        #[cfg(target_os = "macos")]
        app.set_menu_window(window.clone());

        // 左键物理按住状态,独立于下面按具体拖拽类型分派的 match——见
        // `left_mouse_down` 字段文档:不管后面哪个分支(甚至没有任何
        // 分支)处理这次事件,这个状态都必须先如实同步。
        if let WindowEvent::MouseInput {
            state,
            button: winit::event::MouseButton::Left,
            ..
        } = event
        {
            *left_mouse_down = *state == ElementState::Pressed;
        }

        // 点在原生区域(webview 自己的点击到不了这里)或窗口失焦:通知 Todo 网页
        // 收起它的弹层(状态/分类菜单、日历)——网页看不到这些点击。
        if matches!(
            event,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } | WindowEvent::Focused(false)
        ) && let Some(entry) = webviews.get(&crate::app::TODO_CONTENT_ID_OFFSET)
        {
            let _ = entry
                .view
                .evaluate_script("window.dispatchEvent(new Event('dozer-dismiss'))");
        }

        // 光标位置跟踪 + 点击焦点路由（验收反馈 2/失焦回正常态）:
        // 任一左键点击先退出剩余自绘输入编辑态;再按落点决定键盘归谁。
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                *cursor_phys = *position;
                // 记录光标逻辑坐标供 Todo 日历浮层当弹出锚点(点日历按钮
                // 时光标正好在按钮上,等价"按钮旁边"),镜像右键菜单用的
                // `last_right_click` 套路。
                let scale = window.scale_factor();
                app.last_cursor = (
                    (cursor_phys.x / scale) as f32,
                    (cursor_phys.y / scale) as f32,
                );
                // 树内拖拽 `Pending → Dragging` 确认:每次光标真的移动
                // 都判断一次是否已越过距离+时长两道阈值,且左键必须
                // 真的物理按住(见 `left_mouse_down`/`App::
                // maybe_confirm_tree_drag` 文档——没有这道硬性前提,
                // 万一某次按下对应的松开没能触发树内拖拽收尾,残留的
                // `Pending` 会被之后任何不按键的悬停误判成"确认拖拽")。
                // 转换发生时才重绘——那之后行才会挂 `on_move`/换抓取
                // 光标/画幽灵胶囊,不重绘看不出来;多数时候这个调用是
                // 纯粹的早退,开销可忽略。
                if app.maybe_confirm_tree_drag(*left_mouse_down) {
                    window.request_redraw();
                }
                // 分类树拖动移动的 `Pending → Dragging` 确认,同树内拖拽那套
                // (距离+时长两道阈值 + 左键必须物理按住)。转换/自愈清空发生
                // 时才重绘——转换后行才挂 `on_move`/换抓取光标/画落点高亮。
                if app.maybe_confirm_category_drag(*left_mouse_down) {
                    window.request_redraw();
                }
                // 外部文件拖拽悬停:实时 re-hit-test 文件树目录行,把
                // 命中结果作为 `FileDragHover` 刷给 `drag_hover`,驱动
                // 目录行整行金色高亮(用户要求的"拖拽时实时高亮")。命中
                // 不到目录就清空高亮。拖拽在树上移动时 iced 不重绘
                // MouseArea,必须靠这里主动请求重绘。
                if *files_dragging {
                    let scale = window.scale_factor();
                    let logical_x = (cursor_phys.x / scale) as f32;
                    let logical_y = (cursor_phys.y / scale) as f32;
                    let window_width = (window.inner_size().width as f64 / scale) as f32;
                    let window_height = (window.inner_size().height as f64 / scale) as f32;
                    let hit =
                        app.files_drop_target(window_width, window_height, logical_x, logical_y);
                    // 命中折叠目录时武装展开计时(满 1s 才真正展开,见
                    // `App::arm_drag_hover_expand` 文档);没命中就清空,
                    // 不留残留计时。
                    if let Some(hit) = &hit {
                        app.arm_drag_hover_expand(&hit.target);
                    } else {
                        app.clear_drag_hover_expand();
                    }
                    let hover = hit
                        .into_iter()
                        .map(|h| h.highlight)
                        .collect::<std::collections::HashSet<std::path::PathBuf>>();
                    app.update(Message::Files(
                        crate::extensions::files::Message::FileDragHover(hover),
                    ));
                    window.request_redraw();
                }
                if app.dragging_divider().is_some() {
                    let scale = window.scale_factor();
                    let logical_x = (cursor_phys.x / scale) as f32;
                    let window_width = (window.inner_size().width as f64 / scale) as f32;
                    app.update(Message::ColumnDrag {
                        window_width,
                        logical_x,
                    });
                }
                // 悬停(未拖拽)也要请求重绘:分隔线的 resize 光标走
                // MouseArea::interaction → mouse_interaction() → RedrawRequested
                // 里的 window.set_cursor(icon) 这条既有管线(main.rs:808-816
                // 一带),只在真的重绘发生时才会重算光标——不主动重绘的话,
                // 悬停不会变光标,得等下一次因别的原因触发的重绘(比如点击)
                // 才会"追上",观感上就是"划过没反应、点一下才变"。
                window.request_redraw();
            }
            // 离开窗口后要重绘一帧,把刚清掉的悬停高亮画出来。
            WindowEvent::CursorLeft { .. } => window.request_redraw(),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } if *button == winit::event::MouseButton::Right
                || (*button == winit::event::MouseButton::Left && modifiers.control_key()) =>
            {
                // 右键、或 Control+左键——macOS 系统级"次级点击"约定
                // (RustRover 等原生 app 都认这个),但 winit 的 macOS 后端
                // 不会自动做这个转换(已核实其 mouseDown:/rightMouseDown:
                // 直接按 AppKit 实际调用的 responder 方法映射按钮,不看
                // 修饰键),这里手动补上,两者统一走同一支。
                let scale = window.scale_factor();
                let x = (cursor_phys.x / scale) as f32;
                let y = (cursor_phys.y / scale) as f32;
                // 菜单是手算像素定位、不自带边界检测的浮层——右键点在
                // 窗口下/右 250px 内时,原样使用点击坐标会把菜单下沿/
                // 右沿画出窗口外,底部几项(删除/重命名等)点不到。钳制
                // 到"窗口尺寸 - 菜单最坏尺寸"内(Important #7)。
                let logical_size = window.inner_size();
                let window_w = (logical_size.width as f64 / scale) as f32;
                let window_h = (logical_size.height as f64 / scale) as f32;
                let x = x.min((window_w - byteui::theme::geometry::context_menu_width()).max(0.0));
                let y = y.min((window_h - byteui::theme::geometry::context_menu_height()).max(0.0));
                app.update(Message::Files(
                    crate::extensions::files::Message::RightClickAt { x, y },
                ));
                // 不在这里 request_redraw——右键若真的命中某行,该行的
                // `MouseArea::on_right_press` 随本轮事件走 iced 正常分发,
                // 那条路径自会触发重绘;若点在空白处,菜单本就不该开,不必
                // 额外重绘。
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: winit::event::MouseButton::Left,
                ..
            } => {
                let scale = window.scale_factor();
                let logical_x = (cursor_phys.x / scale) as f32;
                let logical_y = (cursor_phys.y / scale) as f32;
                let logical_w = (window.inner_size().width as f64 / scale) as f32;
                let logical_h = (window.inner_size().height as f64 / scale) as f32;
                // 点哪侧面板区,哪侧的 left_zone/right_zone 外边框就亮
                // 起来(与下面窄一些的 webview 焦点路由是两回事:这个
                // 覆盖整个面板区,不区分区内具体哪个 pane)。
                app.set_active_zone(logical_x, logical_w);
                let state = app.shell_state();
                // 文件预览与浏览器分别挂在 `Files`/`Project`/`Web` 面板上,
                // 可能已拖到任一栏:`is_in_content_column` 返回命中的面板,
                // 据此区分交给哪个 webview 池(浏览器池 vs 预览池)。浏览器的
                // 页签栏/地址栏是 iced chrome,不是 webview——点那里必须把
                // 键盘焦点留给 iced,否则地址栏拿不到 ⌘V 粘贴/键入(见
                // `point_in_browser_content` 的纵向判定)。点 chrome 与点空白
                // 列都表示"焦点留在 iced",只在此命名一次。
                let iced_focus = || FocusIntent::Terminal;
                let intent = match crate::webview_geometry::is_in_content_column(
                    logical_x, logical_w, &state,
                ) {
                    Some(PanelKind::Web)
                        if !crate::webview_geometry::point_in_browser_content(
                            logical_x, logical_y, logical_w, logical_h, &state,
                        ) =>
                    {
                        iced_focus()
                    }
                    Some(PanelKind::Web) => FocusIntent::Browser,
                    Some(kind) => FocusIntent::Preview(kind),
                    None => iced_focus(),
                };
                // 左键按下统一 blur 输入框。但若落点是"原生可编辑预览"
                // 列,它的 `text_editor` 自己这一帧会 self-focus 出光标
                // (官方 `text_editor` 点击即聚焦,无需 main.rs 参与),这里
                // 若再把预览编辑器一起 blur 掉,就会同一帧把它刚自聚焦出
                // 的光标抬掉——表现为"点了代码预览却拿不到光标"(2026-09-06
                // 修复)。是该列仍是原生编辑时才保留;点预览列里其它非编辑器
                // 区/点在其它列时维持原行为,把预览编辑器照常 blur。
                let keep_native_preview_editor = matches!(
                    intent,
                    FocusIntent::Preview(kind) if app.preview_active_tab_is_native(kind)
                );
                app.blur_inputs(keep_native_preview_editor);
                focus.set(intent.target());
                window.request_redraw();
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: winit::event::MouseButton::Left,
                ..
            } if app.dragging_divider().is_some() => {
                app.update(Message::ColumnDragEnd);
                window.request_redraw();
            }
            // 页签拖拽换位同理:左键松开即结束(不需要位置续传,CursorMoved
            // 里没有对应分支——换位是靠被拖过 tab 的 on_move 驱动的)。
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: winit::event::MouseButton::Left,
                ..
            } if app.dragging_tab().is_some() || app.tab_bar_dragging() => {
                app.update(Message::TabDragEnd);
                window.request_redraw();
            }
            // 图标栏拖拽换栏同理:左键松开即结束,换栏/换位是靠被拖
            // 过按钮的 on_move 驱动的,这里只负责收尾。
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: winit::event::MouseButton::Left,
                ..
            } if app.dragging_rail() => {
                app.update(Message::RailDragEnd);
                window.request_redraw();
            }
            // 文件树内拖拽移动同理:左键松开即结束,悬停命中/合法性校验
            // 是靠被拖过目录行的 `on_move` 驱动的(`TreeDragOver`),这里
            // 只负责收尾——有合法待定目标就提交移动,否则原地清空。
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: winit::event::MouseButton::Left,
                ..
            } if app.dragging_tree_item() => {
                // 松开瞬间是否按住 Shift——树内点选那一下若是"单击"(未越过
                // 拖拽确认阈值)就用来做区间多选,见 `TreeDragEnd` 文档。
                let shift = modifiers.shift_key();
                // "命令键"在 mac 上是 ⌘(`super_key`),其余平台是 Ctrl
                // (`control_key`)——与 keymap/app 层对"命令修饰键"的口径一致。
                #[cfg(target_os = "macos")]
                let command = modifiers.super_key();
                #[cfg(not(target_os = "macos"))]
                let command = modifiers.control_key();
                app.update(Message::Files(
                    crate::extensions::files::Message::TreeDragRelease { shift, command },
                ));
                window.request_redraw();
            }
            // 分类树拖动移动:左键松开即收尾——未确认当点击选中,已确认且
            // 目标合法就调 `reparent_category`(见 `todo::release_action`)。
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: winit::event::MouseButton::Left,
                ..
            } if app.dragging_category() => {
                app.update(Message::Todo(
                    crate::extensions::todo::Message::CategoryDragRelease(app.last_cursor),
                ));
                window.request_redraw();
            }
            // 外部 OS 文件拖拽悬停期间的实时高亮/自动展开:macOS 上原生
            // 拖拽悬停不产生 `CursorMoved`(见 `FILE_DRAG_POSITION` 文档),
            // 改由 `install_file_drag_position_tracker` 装的原生覆写驱动
            // 的 `RedrawRequested` 重新命中并刷新;命中到仍折叠的目录顺带
            // 自动展开,让拖拽能继续往深一层落。非 macOS 平台
            // `file_drag_position()` 恒返回 `None`,退回 `cursor_phys`
            // (若该平台的 winit 后端确实在拖拽悬停时发 `CursorMoved`,
            // 下面 CursorMoved 分支的现状逻辑仍会正常接手)。
            WindowEvent::RedrawRequested if *files_dragging => {
                let scale = window.scale_factor();
                let (logical_x, logical_y) = crate::platform::file_drag::file_drag_position()
                    .unwrap_or_else(|| {
                        (
                            (cursor_phys.x / scale) as f32,
                            (cursor_phys.y / scale) as f32,
                        )
                    });
                let window_width = (window.inner_size().width as f64 / scale) as f32;
                let window_height = (window.inner_size().height as f64 / scale) as f32;
                let hit = app.files_drop_target(window_width, window_height, logical_x, logical_y);
                if let Some(hit) = &hit {
                    app.arm_drag_hover_expand(&hit.target);
                } else {
                    app.clear_drag_hover_expand();
                }
                let hover = hit
                    .into_iter()
                    .map(|h| h.highlight)
                    .collect::<std::collections::HashSet<std::path::PathBuf>>();
                app.update(Message::Files(
                    crate::extensions::files::Message::FileDragHover(hover),
                ));
            }
            // 外部 OS 文件拖拽进入窗口:进入即置拖拽标记,之后每个
            // `CursorMoved` 都会 re-hit-test 树并刷新高亮(见上面
            // CursorMoved 分支);离开窗口/取消时清标记并收起高亮。
            WindowEvent::HoveredFile(_) => {
                *files_dragging = true;
            }
            WindowEvent::HoveredFileCancelled => {
                *files_dragging = false;
                Self::clear_file_drag_hover(app);
                window.request_redraw();
                return Some(false);
            }
            // 外部 OS 文件拖拽落下:优先落到文件树目录行 → 触发移动
            // (吸收掉,不再进后面的终端字节分发);否则落给终端现状行为
            // (不 return,继续走 bytes 匹配的 `DroppedFile` 分支)。命中
            // 位置优先用 `file_drag_position()`(见上面 RedrawRequested
            // 分支的说明),`cursor_phys` 只作非 macOS/未及时收到过原生
            // 覆写回调时的退路。
            WindowEvent::DroppedFile(path) if *files_dragging => {
                let scale = window.scale_factor();
                let (logical_x, logical_y) = crate::platform::file_drag::file_drag_position()
                    .unwrap_or_else(|| {
                        (
                            (cursor_phys.x / scale) as f32,
                            (cursor_phys.y / scale) as f32,
                        )
                    });
                let window_w = (window.inner_size().width as f64 / scale) as f32;
                let window_h = (window.inner_size().height as f64 / scale) as f32;
                let hit = app.files_drop_target(window_w, window_h, logical_x, logical_y);
                *files_dragging = false;
                if let Some(hit) = hit {
                    app.update(Message::Files(
                        crate::extensions::files::Message::FileDrop {
                            paths: vec![path.clone()],
                            target: hit.target,
                        },
                    ));
                    window.request_redraw();
                    return Some(false);
                }
                Self::clear_file_drag_hover(app);
            }
            _ => {}
        }

        None
    }

    /// 返回 `true` 表示这次事件已被"应用级快捷键"完整接管
    /// （已经 `app.update(...)` 落地了对应动作）——调用方
    /// `window_event` 据此跳过随后把**同一个**原始事件再转换喂给
    /// iced 标准管线那一步。不加这道闸门的后果就是本函数"拦下"的
    /// ⌘S/⌘F/⌘R/⌘G 这类组合键会被双重处理:这里已经正确触发了
    /// `PreviewSaveActive` 等 Message,但原始按键事件转换出的 iced
    /// 事件依然会喂给下面的 `interface.update`——官方 `text_editor`
    /// 的默认 `Binding::from_key_press`（`iced_widget` 源码,
    /// `text_editor.rs`）只把 `c`/`x`/`v`/`a` 四个字母认成
    /// Copy/Cut/Paste/SelectAll,其余任何字母只要 `KeyPress.text`
    /// 非空就会落进兜底的 `Some(Self::Insert(c))`,**不检查是否按着
    /// Command**——于是 ⌘S 在真正落盘的同时,那个裸 "s" 字符也被当成
    /// 普通输入插进了正文（2026-09-14 用户反馈"⌘S 会在文件里敲出一个
    /// s"，实测确认）。本函数其它分支(Esc 关各类浮层、Ctrl 缩放、
    /// ⌘C/⌘V、IME 预组字转发终端、外部拖拽文件……)都不吃"字母被当成
    /// 普通字符插入"这个坑(要么不是文本编辑控件的场景,要么 iced 自己
    /// 的 Binding 已经正确特判),继续按原样返回 `false`(不吞、照常
    /// 双喂),只有这条 Preview 原生编辑器闸门真正命中动作时才返回
    /// `true`。
    pub(crate) fn on_window_event(&mut self, event: &WindowEvent) -> bool {
        if let Some(early) = self.track_pointer_and_drag(event) {
            return early;
        }

        // 把 `modifiers` 和 `app`/`window` 放进同一次解构里取，
        // 避免先借一次 `self` 再调用 `&self` 方法造成的重复借用。
        let Self::Ready {
            app,
            window,
            modifiers,
            clipboard,
            focus,
            ..
        } = self
        else {
            return false;
        };

        // 兜底:search overlay 打开时,主窗口这边收到的 Esc 也关掉它。
        // 正常路径是 overlay 自己的 `SearchOverlay::handle_input`(它有
        // 独立的 `WindowId`,这个按键根本不会落到这里)——这里纯粹是万一
        // overlay 没能真的拿到 OS 键盘焦点(比如某个平台/窗口管理器边界
        // 情形导致按键被系统转投回了主窗口)时的安全阀,不是主路径,不
        // 要求它一直有效。跟下面这段"原生放行闸门"里补的
        // `app.search_popup_open()` 是同一个防御性考虑,理由见那处注释。
        if app.search_popup_open()
            && let WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } = event
            && event.state == ElementState::Pressed
            && event.logical_key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
        {
            app.update(Message::Search(
                crate::extensions::search::Message::SearchClose,
            ));
            window.request_redraw();
            return false;
        }

        // 分类树拖动移动进行中(`Dragging`),Esc 取消这次拖拽(光标松不松开
        // 都不落盘),同文件树拖拽的既有口径。
        if app.category_drag_confirmed()
            && let WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } = event
            && event.state == ElementState::Pressed
            && event.logical_key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
        {
            app.cancel_category_drag();
            window.request_redraw();
            return false;
        }

        // 右键菜单打开时,Esc 优先关菜单,不进正常键盘分发(不然会被当作
        // 普通按键继续往下走,可能被地址栏/终端等其它分支消费掉)。
        if app.context_menu_open()
            && let WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } = event
            && event.state == ElementState::Pressed
            && event.logical_key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
        {
            // 右键菜单互斥——关掉当前开着的那个。
            if app.project_link_context_menu_open() {
                app.update(Message::ProjectLinkContextMenuClose);
            } else if app.project_memory_context_menu_open() {
                app.update(Message::ProjectMemoryContextMenuClose);
            } else if app.category_context_menu_open() {
                app.update(Message::CategoryContextMenuClose);
            } else if app.text_input_menu_open() {
                app.update(Message::TextInputMenuClose);
            } else if app.database_source_context_menu_open() {
                app.update(Message::DatabaseSourceContextMenuClose);
            } else if app.preview_context_menu.is_some() {
                app.update(Message::PreviewSelectionMenuClose);
            } else {
                app.update(Message::Files(
                    crate::extensions::files::Message::ContextMenuClose,
                ));
            }
            window.request_redraw();
            return false;
        }

        // Agent 选择菜单打开时,Esc 优先关菜单,同右键菜单的处理口径
        // (见上一段紧邻的 context_menu_open 分支的注释)。
        if app.agent_picker_open()
            && let WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } = event
            && event.state == ElementState::Pressed
            && event.logical_key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
        {
            app.update(Message::AgentPickerClose);
            window.request_redraw();
            return false;
        }

        // 顶栏新增项目菜单打开时,Esc 同样优先关菜单,口径同上面的
        // agent 选择菜单。
        if app.project_add_menu_open()
            && let WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } = event
            && event.state == ElementState::Pressed
            && event.logical_key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
        {
            app.update(Message::ProjectAddMenuClose);
            window.request_redraw();
            return false;
        }

        // 原生预览 tab(白名单扩展名,`preview.rs` 直接画 `CodeEditor`,
        // 不再是旧版 wry 预览那种能抢走 OS 级键盘焦点的子视图)打开且
        // 键盘焦点确实在预览列时,同上一道闸门的道理放行——键盘事件走
        // 标准 iced 管线直达 `CodeEditor`,不再往下落进 ⌘ 快捷键/终端
        // 转发分支。多了 `current == Preview` 这层判断是因为原生
        // 预览不是模态弹层:用户切去终端敲字时,背景里开着的原生预览
        // tab 不该继续偷键盘(不加这层判断会把这类按键错误地拦在这里,
        // 而不是送进终端)。当前焦点键携带的 `PanelKind` 决定查
        // `Files` 还是 `Project` 那个 `PreviewPane`——此前恒查 Files,
        // Project 预览面板里的原生编辑器 tab 一直收不到键盘。
        if let Some(FocusIntent::Preview(kind)) = focus.current_native().copied()
            && app.active_preview_tab_has_native_editor(kind)
        {
            // 原生预览闸门内的应用级快捷键:原生编辑器/Find 输入框都是真 iced
            // widget,普通打字与剪切复制由 iced 消化;但 ⌘S · ⌘F · ⌘G · ⌘↑ ·
            // Esc 属于"编辑器自己也当普通键吞掉"的组合键,必须先在这里拦下,再
            // 把没命中的键放行给 iced。这里只把命中映射一个 `Message` 交给 gate
            // 末尾统一 update——避免为每个组合键重复 update+redraw、也避开闭包
            // 捕捉 `app` 造成借用冲突。
            let kind_root = kind;
            let WindowEvent::KeyboardInput {
                event: kev,
                is_synthetic: false,
                ..
            } = event
            else {
                return false;
            };
            if kev.state != ElementState::Pressed {
                return false;
            }
            let normal_char =
                |c: &str| kev.logical_key == winit::keyboard::Key::Character(c.into());
            let named =
                |n: winit::keyboard::NamedKey| kev.logical_key == winit::keyboard::Key::Named(n);
            // 命中一个当前动作;无 Find 会话时 Esc/⌘G/⌘↑ 不抢(没条就别误会要开)。
            let bar_open = app.preview_find_bar_open(kind_root);
            let action: Option<Message> = if !modifiers.super_key()
                && !modifiers.control_key()
                && !bar_open
                && named(winit::keyboard::NamedKey::Tab)
            {
                // 裸 Tab(非 ⌘/⌃ 组合,Find 条关着):iced 官方 text_editor
                // 默认 Binding 不把 Tab 落成任何动作,这里让它变成"向前聚焦
                // 编辑器插一个制表符"的编辑动作(见 `PreviewTabInsertTab`)。
                Some(Message::Preview(
                    kind_root,
                    dozer_panel_preview::Message::InsertTab,
                ))
            } else if modifiers.super_key() {
                if normal_char("s") {
                    Some(Message::Preview(
                        kind_root,
                        dozer_panel_preview::Message::SaveActive,
                    ))
                } else if normal_char("z") {
                    // ⌘Z 撤销 / ⌘⇧Z 重做:官方 text_editor 无 undo API,
                    // 走应用层快照栈(见 code_editor 模块"已知取舍")。
                    // shift 分支必须先判,否则 ⌘⇧Z 会被 ⌘Z 抢走。
                    if modifiers.shift_key() {
                        Some(Message::Preview(
                            kind_root,
                            dozer_panel_preview::Message::RedoActive,
                        ))
                    } else {
                        Some(Message::Preview(
                            kind_root,
                            dozer_panel_preview::Message::UndoActive,
                        ))
                    }
                } else if normal_char("f") {
                    // 第二趟 ⌘F 仍是开/聚焦(消息贴合 request_find_focus)。
                    Some(Message::Preview(
                        kind_root,
                        dozer_panel_preview::Message::FindOpen,
                    ))
                } else if normal_char("r") {
                    // ⌘R:同 ⌘F 但替换行默认展开(用户需求:F 收起/R 展开,
                    // 查询框前圆盘箭头再手动切换)。
                    Some(Message::Preview(
                        kind_root,
                        dozer_panel_preview::Message::FindOpenWithReplace,
                    ))
                } else if bar_open && normal_char("g") {
                    // 下一个命中(文件内循环)。无条时空放给 iced 无副作用。
                    Some(Message::Preview(
                        kind_root,
                        dozer_panel_preview::Message::FindGo(true),
                    ))
                } else if bar_open && named(winit::keyboard::NamedKey::ArrowUp) {
                    Some(Message::Preview(
                        kind_root,
                        dozer_panel_preview::Message::FindGo(false),
                    ))
                } else {
                    None
                }
            } else if bar_open && named(winit::keyboard::NamedKey::Escape) {
                // Esc 关条并把焦点归还编辑器(`PreviewFindClose` 内层触发)。
                Some(Message::Preview(
                    kind_root,
                    dozer_panel_preview::Message::FindClose,
                ))
            } else {
                None
            };
            if let Some(msg) = action {
                app.update(msg);
                window.request_redraw();
                // 已完整接管:不能再把同一个按键喂给 iced,否则官方
                // `text_editor` 默认 Binding 会把 s/f/r/g 这些字母当
                // 普通字符插进正文(见本函数顶部文档)。
                return true;
            }
            // 没命中任何应用级快捷键(比如普通打字):照常放行给 iced,
            // 不然连基本输入都会被这里吞掉。
            return false;
        }

        // 地址栏 ⌘Z / ⌘⇧Z:iced `text_input` 没有撤销,走地址栏自己的历史。
        if app.browser_addr_focused()
            && modifiers.super_key()
            && !modifiers.control_key()
            && !modifiers.alt_key()
            && let WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } = event
            && key.state == ElementState::Pressed
            && let winit::keyboard::Key::Character(c) = &key.logical_key
            && c.eq_ignore_ascii_case("z")
        {
            let action = if modifiers.shift_key() {
                extensions::browser::Message::AddrRedo
            } else {
                extensions::browser::Message::AddrUndo
            };
            app.update(Message::Browser(action));
            window.request_redraw();
            return true;
        }

        // Keep autocomplete navigation ahead of the native text-input pass-through.
        if app.browser_addr_focused()
            && app
                .active_browser_state()
                .is_some_and(|state| state.addr_suggestions_open())
            && !modifiers.super_key()
            && !modifiers.control_key()
            && !modifiers.alt_key()
            && let WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } = event
            && key.state == ElementState::Pressed
        {
            use winit::keyboard::{Key, NamedKey};
            let action = match key.logical_key {
                Key::Named(NamedKey::ArrowDown) => {
                    Some(extensions::browser::Message::AddrSuggestionStep(false))
                }
                Key::Named(NamedKey::ArrowUp) => {
                    Some(extensions::browser::Message::AddrSuggestionStep(true))
                }
                Key::Named(NamedKey::Escape) => {
                    Some(extensions::browser::Message::AddrSuggestionsDismiss)
                }
                _ => None,
            };
            if let Some(action) = action {
                app.update(Message::Browser(action));
                window.request_redraw();
                return true;
            }
        }

        // Files 搜索框(Stage 2)/ 浏览器地址栏(Stage 3)/ Todo 搜索框、
        // 新增任务框、首页项目搜索框(Stage 4),都已迁移到 iced 原生
        // text_input/text_editor 且每帧查真实焦点 / SSH·Database 连接
        // 表单(字段本来就是真 `text_input`,只是补上一直缺失的路由放行
        // 判断):命中就直接放行给标准 iced 事件转换管线,交真正的
        // text_input/text_editor 自己处理光标/选区/IME(同上面 Preview
        // 原生编辑器那道闸门的手法)。SSH/Database 用"表单是否打开"这个
        // 粗粒度信号(不像其它几个原生字段要每帧查真实焦点),表单打开时
        // 整体放行,不区分表单内具体哪个字段聚焦。必须放在 ⌘ 组合键
        // 判断(下方 `modifiers.super_key()` 分支)之前,否则 ⌘V 粘贴会
        // 被错误地转发进终端而不是交给 text_input 自己内置的粘贴处理。
        if app.files_search_focused()
            || app.browser_addr_focused()
            || app.browser_find_focused()
            || app.category_rename_focused()
            || app.detail_reply_focused()
            || app.tree_edit_focused()
            || app.home_project_search_focused()
            || app.conversation_search_focused()
            || app.git_log_search_focused()
            || app.ssh_form_open()
            || app.database_form_open()
            || app.files_move_confirm_open()
            || app.notifications.is_open()
            || app.project_name_focused()
            || app.project_description_focused()
            // search overlay 打开时的防御性兜底:查询框已经不在主窗口的
            // `UserInterface` 里了,正常情况下这个窗口的按键事件根本不会
            // 落到这条主窗口路径(overlay 是独立 `WindowId`,自己的
            // `SearchOverlay::handle_input` 处理)。这里加上纯粹是为了
            // "万一 overlay 没能真的拿到 OS 键盘焦点"这种边界情形兜底——
            // 至少不让按键被当成 ⌘ 组合键/终端输入误处理(即便它们也到
            // 不了查询框,`Esc` 靠上面那条独立的兜底块能关掉弹窗)。
            || app.search_popup_open()
        {
            return false;
        }

        // Todo/浏览器/文件树/项目树等面板输入均已迁移 iced 原生
        // text_input/text_editor,走上面那道独立的原生放行闸门,不再在此列。
        // 提到 ⌘ 组合键判断之前,因为 ⌘V 粘贴也要认这套聚焦态(见下方 fix)。

        // ⌘ 组合键是应用级快捷键，一律不进 PTY(此前 ⌘C 会把裸 "c"
        // 漏写进终端)。⌘C 复制当前选区；⌘V 粘贴剪贴板——粘贴落进正在
        // 聚焦的 iced 原生输入(经原生放行闸门),未聚焦则走 `TermPaste`。
        if modifiers.super_key() {
            if let WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } = event
                && event.state == ElementState::Pressed
                && let winit::keyboard::Key::Character(s) = &event.logical_key
            {
                match s.as_str() {
                    "c" => {
                        if let Some(text) = app.active_selection_text() {
                            clipboard.write(iced_winit::core::clipboard::Kind::Standard, text);
                        }
                    }
                    "v" => {
                        if let Some(text) =
                            clipboard.read(iced_winit::core::clipboard::Kind::Standard)
                        {
                            let target = app.keyboard_term_target();
                            app.update(Message::TermPaste(target, text));
                            window.request_redraw();
                        } else if let Some(path) =
                            crate::assets::clipboard_image::read_pasteboard_image_as_temp_file()
                        {
                            // 剪贴板没有文本表示(纯截图),iced 的
                            // Clipboard::read 只认字符串,取不到图片
                            // 字节。落临时 PNG,粘贴文件路径——claude
                            // 等 CLI 会把路径识别成图片附件加载。
                            let target = app.keyboard_term_target();
                            app.update(Message::TermPaste(
                                target,
                                path.to_string_lossy().into_owned(),
                            ));
                            window.request_redraw();
                        }
                    }
                    _ => {}
                }
            }
            return false;
        }

        // IME 组字预览(尚未提交):不发字节给 PTY,只更新一份渲染态给
        // `term_view` 在光标处画预览文字(见 `Message::TermImePreedit`
        // 文档)。空字符串表示组字结束/取消,清空预览。上面的原生
        // text_input 放行闸门已经把这类字段的 Ime 事件挡在了本函数
        // 之外(它们各自走 iced 标准事件管线自己处理 IME),这里能
        // 到达的都是终端目标。
        if let WindowEvent::Ime(Ime::Preedit(text, _range)) = event {
            let target = app.keyboard_term_target();
            let preedit = if text.is_empty() {
                None
            } else {
                Some(text.clone())
            };
            app.update(Message::TermImePreedit(target, preedit));
            window.request_redraw();
            return false;
        }

        // Ctrl + / Ctrl - 全局 UI 缩放:与 ⌘ 应用快捷键同级拦截,不进 PTY。
        // 同时接受 `=`/`+`(Ctrl+= 通常需 Shift,逻辑键可能是 "=" 或 "+"),
        // 覆盖不同键盘布局。
        if modifiers.control_key()
            && let WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } = event
            && event.state == ElementState::Pressed
        {
            let zoom = match &event.logical_key {
                winit::keyboard::Key::Character(s) => match s.as_str() {
                    "+" | "=" => Some(Message::ZoomIn),
                    "-" => Some(Message::ZoomOut),
                    "1" => Some(Message::ZoomReset),
                    _ => None,
                },
                _ => None,
            };
            if let Some(msg) = zoom {
                app.update(msg);
                window.request_redraw();
                return false;
            }
        }

        let bytes = match event {
            // 只处理真实按键（忽略窗口获得焦点时 winit 补发的
            // synthetic 事件）与按下沿；`modifiers` 由外层
            // `window_event` 在 `ModifiersChanged` 时更新，这里读到的
            // 始终是按键发生时刻的最新状态。
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => crate::keymap::key_to_bytes(
                &event.logical_key,
                modifiers,
                app.active_app_cursor_mode(),
            ),
            WindowEvent::Ime(Ime::Commit(text)) => Some(crate::keymap::ime_commit_to_bytes(text)),
            // 拖文件进终端：转成 shell 转义的完整路径写入会话
            // （Terminal.app 同款行为）。
            WindowEvent::DroppedFile(path) => Some(crate::keymap::dropped_path_to_bytes(
                &path.to_string_lossy(),
            )),
            _ => None,
        };

        if let Some(bytes) = bytes {
            let target = app.keyboard_term_target();
            app.update(Message::TermInput(target, bytes));
            // 提交即组字结束:清掉预览态,避免上一段预览文字残留在
            // 光标位置(下一次 `Ime::Preedit` 到来前的空窗期)。
            if matches!(event, WindowEvent::Ime(Ime::Commit(_))) {
                app.update(Message::TermImePreedit(target, None));
            }
            window.request_redraw();
        }
        // 终端字节转发路径不接管事件:iced 没有任何原生文本控件会
        // 因为这个按键做出不该有的反应(终端渲染是自绘 canvas,不是
        // `text_editor`),继续照常双喂给标准管线。
        false
    }

    /// 把 app 的 webview 期望清单同步到真实 wry 子视图:
    /// 建缺失、毁多余、对齐可见性与 bounds、URL 变更时导航。文件预览池
    /// 和浏览器池各自独立同步(`preview_desired`/`browser_desired` 已按
    /// `left_view` 互斥,同一时刻至多一个非空)。
    pub(crate) fn sync_previews(&mut self) {
        let _timer = super::sync_timing::SyncTimer::start();
        let Self::Ready {
            window,
            app,
            webviews,
            browser_native,
            webview_project,
            webview_rects,
            pool_dropped_ids,
            proxy,
            ..
        } = self
        else {
            return;
        };

        // 每帧重算:本帧被丢弃/替换的原生实例槽 id(两个池合并)。
        pool_dropped_ids.clear();

        // 换了聚焦项目 → 整池清空,理由见 `webview_project` 字段文档
        // (跨项目 tab id 撞 key 会复用捕获了别的项目白名单的 webview)。
        if *webview_project != app.active_project_id() {
            pool_dropped_ids.extend(webviews.keys().copied());
            webviews.clear();
            // 浏览器池按上下文(项目 / 首页)分代,上下文一变整池重建,不用在这里清。
            crate::preview::global_manager()
                .lock()
                .expect("preview resource manager lock")
                .clear();
            *webview_project = app.active_project_id();
        }

        // 每帧重算可见 webview 矩形,供 cursor 更新做命中测试
        // (参见 `webview_rects` 字段文档)。
        webview_rects.clear();

        let size = window.inner_size();
        let scale = window.scale_factor();
        let logical_w = size.width as f32 / scale as f32;
        let logical_h = size.height as f32 / scale as f32;
        // 预览 webview 是原生子视图,无视 iced 绘制顺序径直叠在最上——
        // 曾经试过"菜单盖到预览区就把 webview 藏成零矩形"讨好右键菜单,
        // 但预览区窄、菜单定宽,几乎任何右键都会让菜单探进预览区,
        // 表现成"预览要么整体消失要么必须在最顶层"。已按要求退回原状:
        // webview 照常显示,右键菜单会被它盖住。
        // `preview_desired` 已经按左右两侧各自算好矩形,直接喂给
        // `sync_webview_pool`(`Files`/`Project` 可分居两侧同时活跃)。
        let preview_pool_outcome = crate::runtime::sync_webview_pool(
            window.as_ref(),
            webviews,
            app.preview_desired(logical_w, logical_h)
                .into_iter()
                .map(|(s, (x, y, w, h))| {
                    // park_offscreen:未就绪的 Flyfish/HTML 宿主停到窗口外,
                    // 维持 visible 以便 WebKit 继续跑 rAF(否则 docx 等依赖
                    // rAF 的渲染器会死锁,见 `WebviewSpec::park_offscreen`)。
                    // 既不在可视区,就不登记进 `webview_rects`——否则加载动画
                    // 区域会被判成"光标悬在 webview 上"而错误切成箭头。
                    let (bx, by) = if s.park_offscreen {
                        (OFFSCREEN_PARK_X, y)
                    } else {
                        webview_rects.push((x, y, w, h));
                        (x, y)
                    };
                    (s, [bx as f64, by as f64, w as f64, h as f64])
                })
                .collect::<Vec<_>>(),
            app.allowed_files(),
            app.review_snapshot(),
            proxy.clone(),
        );
        // T3:把被淘汰 / reserve 被拒的 tab 真正迁到 Suspended/Failed,避免
        // 下一帧又重新 desired(销毁/重建抖动)。
        pool_dropped_ids.extend(preview_pool_outcome.dropped.iter().copied());
        // 页面实例没了(含换项目时的整池清空):导航命令要等新页面装好正文。
        app.forget_preview_hosts(pool_dropped_ids);
        app.apply_preview_pool_evictions(preview_pool_outcome);
        // 首页右栏浏览器(`home_browser`)占的是右面板区,不是工作区的左
        // 面板预览区,所以单独算一套边界(见 `webview_geometry::home_browser_rect`);工作区
        // 浏览器 2026-08-11 曾短暂迁到右面板,同日已按用户要求移回左面板区
        // (`PanelKind::Web`)。`browser_desired` 非首页时已按 `Web` 所在侧
        // 算好矩形;首页分支带的是占位 `(0,0,0,0)`,这里用 `home_browser_rect`
        // 整体覆盖。
        let (browser_specs, browser_rect): (
            Vec<crate::preview::WebviewSpec>,
            (f32, f32, f32, f32),
        ) = if app.is_home() {
            let r = crate::webview_geometry::home_browser_rect(
                logical_w,
                logical_h,
                app.home_browser_find_extra_px(),
                app.home_browser_bookmarks_reserved(),
            );
            webview_rects.push(r);
            (
                app.browser_desired(logical_w, logical_h)
                    .into_iter()
                    .map(|(s, _)| s)
                    .collect(),
                r,
            )
        } else {
            let desired = app.browser_desired(logical_w, logical_h);
            let rect = desired
                .first()
                .map(|(_, r)| *r)
                .unwrap_or((0.0, 0.0, 0.0, 0.0));
            for (_, r) in &desired {
                webview_rects.push(*r);
            }
            (desired.into_iter().map(|(s, _)| s).collect(), rect)
        };
        // 页面属于哪个上下文:首页全局浏览器 / 某个项目的浏览器;都没有就销毁。
        let browser_context = if app.is_home() {
            Some(crate::browser_native::Context {
                project_id: None,
                home: true,
            })
        } else {
            app.active_project_id()
                .map(|id| crate::browser_native::Context {
                    project_id: Some(id),
                    home: false,
                })
        };
        #[cfg(feature = "cef-browser")]
        browser_native.reconcile_cef_tabs(&app.cef_browser_inventory());
        if let Err(error) = browser_native.sync(
            window.as_ref(),
            browser_context,
            &browser_specs,
            browser_rect,
            byteui::theme::icon_size::scale() as f64,
        ) {
            dozer_core::log_error!(LOG, "同步浏览器网页失败: {error}");
        }
        // 把等得太久的导航报出来(不碰 webview)。
        browser_native.poll_stalled();
        // 页内查找:库把用户操作变成请求放进发件箱,这里对激活页签执行;结果作为 `WebEvent::FindResult` 经桥线程
        // 送回 `Message::Browser(FindResult)`,慢的旧结果由库按查找词丢弃。
        if let Some((tab, requests)) = app.take_browser_find_requests() {
            for request in requests {
                match request {
                    crate::extensions::browser::FindRequest::Search { query, backwards } => {
                        browser_native.find(tab, &query, backwards);
                    }
                    crate::extensions::browser::FindRequest::Clear => {
                        browser_native.clear_find(tab);
                    }
                }
            }
        }
        // 卸载"连数据一起删"的应用:它的 webview 已经不在池里了才能清它的 WKWebsiteDataStore
        // (wry 要求先 drop 所有用这个存储的 WebView;`remove_data_store` 需在主线程且有事件循环)。
        for (app_id, store) in app.take_ready_store_removals(|slot| {
            webviews.contains_key(&crate::app_webview::webview_id(slot))
        }) {
            use crate::app_webview::StoreRemovalOutcome as O;
            use wry::WebViewExtDarwin;
            // wry 不检查系统版本:macOS 12/13 上没有这个选择器,直接调会让进程崩掉——先判断。
            if !crate::app_webview::supports_store_removal(crate::app_webview::host_os_major()) {
                let _ = proxy.send_event(Message::AppStoreRemoval(app_id, O::Unsupported));
                continue;
            }
            let reply = proxy.clone();
            wry::WebView::remove_data_store(&store, move |result| {
                let outcome = match result {
                    Ok(()) => {
                        dozer_core::log_info!(LOG, app = %app_id, "已清除应用的 WebView 数据存储");
                        O::Done
                    }
                    // 刚丢掉 webview 时 WebKit 可能还没放开存储:交给 `App` 隔一会儿重试。
                    Err(wry::Error::DataStoreInUse) => O::InUse,
                    Err(e) => O::Failed(e.to_string()),
                };
                let _ = reply.send_event(Message::AppStoreRemoval(app_id, outcome));
            });
        }
    }

    /// 打开任意一类独立窗口弹窗前,先关掉其余已开的——见 `OverlayKind`
    /// 文档。现状代码里"旧弹窗状态没真正清空、被高优先级弹窗遮住之后又
    /// 冒出来"是已确认的真实漂移(见 spec「架构」第 2 节),独立窗口没有
    /// `App::view()` 那种渲染优先级兜底,必须显式互斥。
    /// 摘掉除 `keep` 外的其余弹窗窗口。除 `project_scaffold_overlay`(见
    /// 下方单独注释)外,每一个被摘掉的弹窗都要先发一条它自己的取消/关闭
    /// 消息,不能只摘窗口——只摘窗口不清对应的业务状态(`ws.database.
    /// editing()`/`ws.ssh.editing()`/`delete_confirm()` 等仍是 `Some`),
    /// 下一帧那个弹窗自己的 `sync_*_overlay` 会发现触发条件仍成立,把刚被
    /// 摘掉的窗口重新建出来,和这次新开的弹窗打架——轻则同帧内闪一下,重则
    /// (表单类)把用户正在填的草稿标记为"待重开"后又在下一帧因为某个偶然
    /// 时序被真正清掉。收集消息要在这段字段解构的可变借用结束之后再统一
    /// `dispatch`,不能在借用存续期间调用 `self.dispatch`。
    fn close_other_overlays(&mut self, keep: OverlayKind) {
        let mut cancels: Vec<Message> = Vec::new();
        {
            let Self::Ready {
                search_overlay,
                file_history_overlay,
                edit_history_overlay,
                project_create_overlay,
                settings_overlay,
                confirm_overlay,
                approval_overlay,
                database_drivers_overlay,
                database_source_overlay,
                files_move_overlay,
                notification_overlay,
                project_scaffold_overlay,
                project_delete_overlay,
                ssh_host_overlay,
                todo_detail_overlay,
                group_chat_create_overlay,
                ..
            } = self
            else {
                return;
            };
            if keep != OverlayKind::Search {
                *search_overlay = None;
            }
            if keep != OverlayKind::FileHistory {
                *file_history_overlay = None;
            }
            if keep != OverlayKind::EditHistory {
                *edit_history_overlay = None;
            }
            if keep != OverlayKind::ProjectCreate {
                *project_create_overlay = None;
            }
            if keep != OverlayKind::Settings {
                *settings_overlay = None;
            }
            if keep != OverlayKind::Confirm
                && let Some(overlay) = confirm_overlay.take()
            {
                cancels.push(overlay.cancel_message());
            }
            // 审批框从不抢占别的弹窗:用户打开别的弹窗时,审批框只被摘掉窗口、
            // 不发任何消息,请求仍留在队列里(计时照走)。别的弹窗全部关掉后,
            // `sync_approval_overlay` 会把它重新开出来。
            if keep != OverlayKind::Approval {
                *approval_overlay = None;
            }
            if keep != OverlayKind::DatabaseDrivers
                && let Some(overlay) = database_drivers_overlay.take()
            {
                cancels.push(overlay.cancel_message());
            }
            if keep != OverlayKind::DatabaseSource
                && let Some(overlay) = database_source_overlay.take()
            {
                cancels.push(overlay.cancel_message());
            }
            if keep != OverlayKind::FilesMove
                && let Some(overlay) = files_move_overlay.take()
            {
                cancels.push(overlay.cancel_message());
            }
            if keep != OverlayKind::Notifications
                && let Some(overlay) = notification_overlay.take()
            {
                cancels.push(overlay.cancel_message());
            }
            // 修复弹窗可以被别的弹窗抢占:摘窗同时关闭弹窗状态(已开始的
            // 修复/补总结仍在后台继续,只是收起弹窗)。
            if keep != OverlayKind::ProjectScaffold && project_scaffold_overlay.take().is_some() {
                cancels.push(Message::Project(
                    crate::extensions::project::Message::ScaffoldPopupClose,
                ));
            }
            if keep != OverlayKind::ProjectDelete
                && let Some(overlay) = project_delete_overlay.take()
            {
                cancels.push(overlay.cancel_message());
            }
            if keep != OverlayKind::SshHost
                && let Some(overlay) = ssh_host_overlay.take()
            {
                cancels.push(overlay.cancel_message());
            }
            if keep != OverlayKind::TodoDetail
                && let Some(overlay) = todo_detail_overlay.take()
            {
                cancels.push(overlay.cancel_message());
            }
            if keep != OverlayKind::GroupChatCreate
                && let Some(overlay) = group_chat_create_overlay.take()
            {
                cancels.push(overlay.cancel_message());
            }
        }
        for msg in cancels {
            self.dispatch(msg);
        }
    }

    /// 独立按 `ws.search.is_open()` 开/关 search overlay 窗口,跟
    /// `sync_previews` 同款"每次分发完消息就跑一遍"模式,但各管各的
    /// (webview 池同步跟 overlay 窗口生命周期没有交集)。
    fn sync_search_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                search_overlay,
                ..
            } = self
            else {
                return;
            };
            search_overlay::sync_action(app.search_popup_open(), search_overlay.is_some())
        };
        match action {
            search_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::Search);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    search_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *search_overlay = Some(search_overlay::SearchOverlay::open(
                    window, adapter, device, queue, instance, el,
                ));
            }
            search_overlay::SyncAction::Close => {
                let Self::Ready { search_overlay, .. } = self else {
                    return;
                };
                *search_overlay = None;
            }
            search_overlay::SyncAction::Noop => {}
        }
        // 这次分发的消息可能只是改了 `ws.search` 的内容(典型例子:异步
        // `SearchResults` 从 `user_event` 落地),不涉及开/关窗口,上面的
        // `match` 不会碰它——但内容变了就得让这扇窗口重绘,不然会一直停在
        // "搜索中…"直到用户碰巧在这扇窗口里移动一下鼠标。不判断"到底是
        // 不是真的有变化",跟主窗口 `dispatch()` 对几乎每条消息都无条件
        // `request_redraw()` 的既有尺度一致。
        let Self::Ready { search_overlay, .. } = self else {
            return;
        };
        if let Some(overlay) = search_overlay {
            overlay.request_redraw();
        }
    }

    /// 同 `sync_search_overlay`,按 `app.file_history.is_some()` 开/关
    /// file_history overlay 窗口。
    fn sync_file_history_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                file_history_overlay,
                ..
            } = self
            else {
                return;
            };
            file_history_overlay::sync_action(
                app.file_history.is_some(),
                file_history_overlay.is_some(),
            )
        };
        match action {
            file_history_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::FileHistory);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    file_history_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *file_history_overlay = Some(file_history_overlay::FileHistoryOverlay::open(
                    window, adapter, device, queue, instance, el,
                ));
            }
            file_history_overlay::SyncAction::Close => {
                let Self::Ready {
                    file_history_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *file_history_overlay = None;
            }
            file_history_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            app,
            file_history_overlay,
            proxy,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = file_history_overlay {
            overlay.sync_diff_webview(app, app.allowed_files(), proxy.clone());
            overlay.request_redraw();
        }
    }

    /// 同 `sync_file_history_overlay`,按 `app.edit_history.is_some()` 开/关
    /// edit_history overlay 窗口。
    fn sync_edit_history_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                edit_history_overlay,
                ..
            } = self
            else {
                return;
            };
            edit_history_overlay::sync_action(
                app.edit_history.is_some(),
                edit_history_overlay.is_some(),
            )
        };
        match action {
            edit_history_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::EditHistory);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    edit_history_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *edit_history_overlay = Some(edit_history_overlay::EditHistoryOverlay::open(
                    window, adapter, device, queue, instance, el,
                ));
            }
            edit_history_overlay::SyncAction::Close => {
                let Self::Ready {
                    edit_history_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *edit_history_overlay = None;
            }
            edit_history_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            app,
            edit_history_overlay,
            proxy,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = edit_history_overlay {
            overlay.sync_diff_webview(app, app.allowed_files(), proxy.clone());
            overlay.request_redraw();
        }
    }

    fn sync_project_create_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                project_create_overlay,
                ..
            } = self
            else {
                return;
            };
            project_create_overlay::sync_action(
                app.project_create.is_some(),
                project_create_overlay.is_some(),
            )
        };
        match action {
            project_create_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::ProjectCreate);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    project_create_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *project_create_overlay = Some(project_create_overlay::ProjectCreateOverlay::open(
                    window, adapter, device, queue, instance, el,
                ));
            }
            project_create_overlay::SyncAction::Close => {
                let Self::Ready {
                    project_create_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *project_create_overlay = None;
            }
            project_create_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            project_create_overlay,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = project_create_overlay {
            overlay.request_redraw();
        }
    }

    /// 执行共享 `DialogController` 产出的原生命令。窗口的有无由控制器
    /// 相位决定,不再按 `app.settings.is_some()` 维护第二套开关策略。
    fn sync_settings_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        use bytehost_settings::dialog::DialogEffect;

        loop {
            let effects = {
                let Self::Ready { app, .. } = self else {
                    return;
                };
                app.take_settings_effects()
            };
            if effects.is_empty() {
                break;
            }
            for effect in effects {
                match effect {
                    DialogEffect::Create(key) => {
                        let exists = {
                            let Self::Ready {
                                settings_overlay, ..
                            } = self
                            else {
                                return;
                            };
                            settings_overlay
                                .as_ref()
                                .is_some_and(|overlay| overlay.key() == key)
                        };
                        if exists {
                            if let Self::Ready { app, .. } = self {
                                app.settings_native_failed(key, "create", "dialog already exists");
                            }
                            continue;
                        }
                        self.close_other_overlays(OverlayKind::Settings);
                        let Self::Ready {
                            window,
                            instance,
                            adapter,
                            device,
                            queue,
                            settings_overlay,
                            ..
                        } = self
                        else {
                            return;
                        };
                        let created = settings_overlay::SettingsOverlay::try_open(
                            window, adapter, device, queue, instance, el, key,
                        );
                        match created {
                            Ok(overlay) => {
                                *settings_overlay = Some(overlay);
                                let Self::Ready { app, .. } = self else {
                                    return;
                                };
                                app.settings_native_opened(key);
                            }
                            Err(error) => {
                                // Partial native/GPU resources have been dropped by the factory.
                                let Self::Ready { app, .. } = self else {
                                    return;
                                };
                                app.settings_native_failed(key, "create", error);
                            }
                        }
                    }
                    DialogEffect::Activate(key) => {
                        let Self::Ready {
                            settings_overlay, ..
                        } = self
                        else {
                            return;
                        };
                        if let Some(overlay) = settings_overlay
                            && overlay.key() == key
                        {
                            overlay.focus();
                            overlay.request_redraw();
                        }
                    }
                    DialogEffect::Destroy { key, .. } => {
                        let matches = {
                            let Self::Ready {
                                settings_overlay, ..
                            } = self
                            else {
                                return;
                            };
                            settings_overlay
                                .as_ref()
                                .is_some_and(|overlay| overlay.key() == key)
                        };
                        if matches {
                            let Self::Ready {
                                settings_overlay, ..
                            } = self
                            else {
                                return;
                            };
                            *settings_overlay = None;
                        }
                        // 即使没有存活实例也必须确认 Closed(创建中取消 /
                        // 有界超时),否则控制器会卡在 Closing。
                        let Self::Ready { app, .. } = self else {
                            return;
                        };
                        app.settings_native_closed(key);
                    }
                }
            }
        }

        let Self::Ready {
            settings_overlay, ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = settings_overlay {
            overlay.request_redraw();
        }
    }

    /// 按 `confirm_overlay::desired_confirm` 算出的"此刻该显示哪个 confirm
    /// 弹窗"(至多一个)驱动窗口开/关。与其余 `sync_*_overlay` 不同,这里
    /// 比较的是 `ConfirmTrigger` 判别标签而不是内容相等——`Message` 枚举没
    /// 有派生 `PartialEq`,也没有必要:同一个 trigger 在弹窗存活期间内容不
    /// 会变(如已经显示的删除确认不会因为用户操作别的东西而改文案),不需要
    /// 每帧重建 spec 做深比较。
    fn sync_confirm_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let current_trigger = match self {
            Self::Ready {
                confirm_overlay, ..
            } => confirm_overlay.as_ref().map(|o| o.trigger()),
            _ => return,
        };
        let other_open = self.other_overlay_open() || self.approval_open();
        let (desired, extra) = {
            let Self::Ready { app, .. } = self else {
                return;
            };
            match app.unsaved_confirm() {
                Some((spec, extra)) => (
                    Some((confirm_overlay::ConfirmTrigger::UnsavedClose, spec)),
                    Some(extra),
                ),
                None => (
                    confirm_overlay::desired_confirm(
                        app.active_workspace(),
                        app.locale.active_locale(),
                    )
                    .or_else(|| {
                        app.file_discard_confirm()
                            .map(|spec| (confirm_overlay::ConfirmTrigger::FileDiscard, spec))
                    })
                    // 用户自己没要求的框排在最后,且不顶掉任何已打开的浮层。
                    .or_else(|| {
                        let already_open = matches!(
                            current_trigger,
                            Some(confirm_overlay::ConfirmTrigger::FileUpdated(_))
                        );
                        app.file_updated_confirm().filter(|_| {
                            crate::app::file_updated::may_open(other_open, already_open)
                        })
                    }),
                    None,
                ),
            }
        };
        match (desired, current_trigger) {
            (Some((trigger, _)), Some(open)) if trigger == open => {
                // 同一个弹窗仍在显示,什么都不做。
            }
            (Some((trigger, spec)), _) => {
                self.close_other_overlays(OverlayKind::Confirm);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    confirm_overlay: slot,
                    ..
                } = self
                else {
                    return;
                };
                let mut overlay = confirm_overlay::ConfirmOverlay::open(
                    window, adapter, device, queue, instance, trigger, spec, el,
                );
                overlay.set_extra(extra);
                *slot = Some(overlay);
            }
            (None, _) => {
                let Self::Ready {
                    confirm_overlay, ..
                } = self
                else {
                    return;
                };
                *confirm_overlay = None;
            }
        }
        let Self::Ready {
            confirm_overlay, ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = confirm_overlay {
            overlay.request_redraw();
        }
    }

    /// 按 `approval_overlay::desired_approval`(审批队首)驱动确认框开/关。
    /// 队首换人或排队数变了就原地换 spec(窗口不重建)。
    fn sync_approval_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let (desired, other_open, is_open) = {
            let Self::Ready { app, .. } = self else {
                return;
            };
            (
                approval_overlay::desired_approval(app),
                self.other_overlay_open(),
                self.approval_open(),
            )
        };
        match approval_overlay::approval_window_action(desired.is_some(), other_open, is_open) {
            approval_overlay::ApprovalWindowAction::Open => {
                let Some(spec) = desired else { return };
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    approval_overlay: slot,
                    ..
                } = self
                else {
                    return;
                };
                *slot = Some(approval_overlay::ApprovalOverlay::open(
                    window, adapter, device, queue, instance, spec, el,
                ));
            }
            approval_overlay::ApprovalWindowAction::Close => {
                let Self::Ready {
                    approval_overlay, ..
                } = self
                else {
                    return;
                };
                *approval_overlay = None;
            }
            approval_overlay::ApprovalWindowAction::Keep => {
                // 已开且内容变了(队首换人/排队数变化)就原地换 spec。
                if let (
                    Some(spec),
                    Self::Ready {
                        approval_overlay, ..
                    },
                ) = (desired, &mut *self)
                    && let Some(overlay) = approval_overlay
                    && overlay.spec() != &spec
                {
                    overlay.set_spec(spec);
                }
            }
        }
        let Self::Ready {
            approval_overlay, ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = approval_overlay {
            overlay.request_redraw();
        }
    }

    fn approval_open(&self) -> bool {
        matches!(
            self,
            Self::Ready {
                approval_overlay: Some(_),
                ..
            }
        )
    }

    /// 除审批框与 Toast 外,是否有任何其它弹窗窗口开着(15 个槽位里的 14 个,
    /// 审批框自己除外;Toast 不是模态,不算)。
    fn other_overlay_open(&self) -> bool {
        let Self::Ready {
            search_overlay,
            file_history_overlay,
            edit_history_overlay,
            project_create_overlay,
            settings_overlay,
            confirm_overlay,
            database_drivers_overlay,
            database_source_overlay,
            files_move_overlay,
            notification_overlay,
            project_scaffold_overlay,
            project_delete_overlay,
            ssh_host_overlay,
            todo_detail_overlay,
            group_chat_create_overlay,
            ..
        } = self
        else {
            return false;
        };
        search_overlay.is_some()
            || file_history_overlay.is_some()
            || edit_history_overlay.is_some()
            || project_create_overlay.is_some()
            || settings_overlay.is_some()
            || confirm_overlay.is_some()
            || database_drivers_overlay.is_some()
            || database_source_overlay.is_some()
            || files_move_overlay.is_some()
            || notification_overlay.is_some()
            || project_scaffold_overlay.is_some()
            || project_delete_overlay.is_some()
            || ssh_host_overlay.is_some()
            || todo_detail_overlay.is_some()
            || group_chat_create_overlay.is_some()
    }

    /// 按 `app.toast` 驱动 Toast 窗口:空 → 销毁;有 → 开窗或(指纹变了时)
    /// 重定位并重绘。指纹见 `toast_overlay::Stamp`。`about_to_wait` 每轮
    /// 调一次,所以 overlay 窗口自己事件里派发出的 Toast 也会在同一轮之后
    /// 显示,不依赖某个特定的 dispatch 尾部。
    fn sync_toast_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let Self::Ready {
            app,
            window,
            instance,
            adapter,
            device,
            queue,
            toast_overlay,
            ..
        } = self
        else {
            return;
        };
        let stamps = toast_overlay::stamps_of(app.toast.items());
        if !toast_overlay::window_wanted(!stamps.is_empty(), app.notifications.is_open()) {
            *toast_overlay = None;
            return;
        }
        let outer = window
            .outer_position()
            .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0));
        let inner = window.inner_size();
        let scale = window.scale_factor();
        match toast_overlay {
            Some(o) if o.stamps() == stamps.as_slice() => {}
            Some(o) => {
                o.update(device, outer, inner, scale, stamps);
                o.request_redraw();
            }
            None => {
                let o = toast_overlay::ToastOverlay::open(
                    window, adapter, device, queue, instance, stamps, el,
                );
                o.request_redraw();
                *toast_overlay = Some(o);
            }
        }
    }

    /// 数据库「管理驱动」弹窗:开关条件是 `app.database.drivers_popup_open()`
    /// 布尔值,沿用其余 overlay 的三段 `match SyncAction` 模式。
    fn sync_database_drivers_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                database_drivers_overlay,
                ..
            } = self
            else {
                return;
            };
            database_drivers_overlay::sync_action(
                app.database.drivers_popup_open(),
                database_drivers_overlay.is_some(),
            )
        };
        match action {
            database_drivers_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::DatabaseDrivers);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    database_drivers_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *database_drivers_overlay =
                    Some(database_drivers_overlay::DatabaseDriversOverlay::open(
                        window, adapter, device, queue, instance, el,
                    ));
            }
            database_drivers_overlay::SyncAction::Close => {
                let Self::Ready {
                    database_drivers_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *database_drivers_overlay = None;
            }
            database_drivers_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            database_drivers_overlay,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = database_drivers_overlay {
            overlay.request_redraw();
        }
    }

    /// 数据库「新增/编辑数据源」表单:开关条件是当前工作区
    /// `database.editing().is_some()`,三段 `match SyncAction` 模式。
    fn sync_database_source_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                database_source_overlay,
                ..
            } = self
            else {
                return;
            };
            let open = app
                .active_workspace()
                .is_some_and(|ws| ws.database.editing().is_some());
            database_source_overlay::sync_action(open, database_source_overlay.is_some())
        };
        match action {
            database_source_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::DatabaseSource);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    database_source_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *database_source_overlay =
                    Some(database_source_overlay::DatabaseSourceOverlay::open(
                        window, adapter, device, queue, instance, el,
                    ));
            }
            database_source_overlay::SyncAction::Close => {
                let Self::Ready {
                    database_source_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *database_source_overlay = None;
            }
            database_source_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            database_source_overlay,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = database_source_overlay {
            overlay.request_redraw();
        }
    }

    /// 文件树"拖拽移动"确认弹窗:开关条件是当前工作区
    /// `files.pending_move_is_some()`,三段 `match SyncAction` 模式。
    fn sync_files_move_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                files_move_overlay,
                ..
            } = self
            else {
                return;
            };
            let open = app
                .active_workspace()
                .map(|ws| ws.files.pending_move_is_some())
                .unwrap_or(false);
            files_move_overlay::sync_action(open, files_move_overlay.is_some())
        };
        match action {
            files_move_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::FilesMove);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    files_move_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *files_move_overlay = Some(files_move_overlay::FilesMoveOverlay::open(
                    window, adapter, device, queue, instance, el,
                ));
            }
            files_move_overlay::SyncAction::Close => {
                let Self::Ready {
                    files_move_overlay, ..
                } = self
                else {
                    return;
                };
                *files_move_overlay = None;
            }
            files_move_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            files_move_overlay, ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = files_move_overlay {
            overlay.request_redraw();
        }
    }

    /// 底栏通知列表:按 `app.notifications.is_open()` 开/关。
    fn sync_notification_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                notification_overlay,
                ..
            } = self
            else {
                return;
            };
            notification_overlay::sync_action(
                app.notifications.is_open(),
                notification_overlay.is_some(),
            )
        };
        match action {
            notification_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::Notifications);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    notification_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *notification_overlay = Some(notification_overlay::NotificationOverlay::open(
                    window, adapter, device, queue, instance, el,
                ));
            }
            notification_overlay::SyncAction::Close => {
                let Self::Ready {
                    notification_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *notification_overlay = None;
            }
            notification_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            app,
            notification_overlay,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = notification_overlay {
            overlay.redraw_if_changed(app);
        }
    }

    /// Project「修复项目」进度弹窗:开关条件是当前工作区
    /// `project_panel.scaffold_run.is_some()`,三段 `match SyncAction` 模式。
    fn sync_project_scaffold_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                project_scaffold_overlay,
                ..
            } = self
            else {
                return;
            };
            let open = app.active_workspace().is_some_and(|ws| {
                ws.project_panel.scaffold_popup_open && ws.project_panel.scaffold_run.is_some()
            });
            project_scaffold_overlay::sync_action(open, project_scaffold_overlay.is_some())
        };
        match action {
            project_scaffold_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::ProjectScaffold);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    project_scaffold_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *project_scaffold_overlay =
                    Some(project_scaffold_overlay::ProjectScaffoldOverlay::open(
                        window, adapter, device, queue, instance, el,
                    ));
            }
            project_scaffold_overlay::SyncAction::Close => {
                let Self::Ready {
                    project_scaffold_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *project_scaffold_overlay = None;
            }
            project_scaffold_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            project_scaffold_overlay,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = project_scaffold_overlay {
            overlay.request_redraw();
        }
    }

    /// SSH「添加/编辑主机」表单:开关条件是当前工作区
    /// `ssh.editing().is_some()`,三段 `match SyncAction` 模式。
    fn sync_ssh_host_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                ssh_host_overlay,
                ..
            } = self
            else {
                return;
            };
            let open = app
                .active_workspace()
                .is_some_and(|ws| ws.ssh.editing().is_some());
            ssh_host_overlay::sync_action(open, ssh_host_overlay.is_some())
        };
        match action {
            ssh_host_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::SshHost);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    ssh_host_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *ssh_host_overlay = Some(ssh_host_overlay::SshHostOverlay::open(
                    window, adapter, device, queue, instance, el,
                ));
            }
            ssh_host_overlay::SyncAction::Close => {
                let Self::Ready {
                    ssh_host_overlay, ..
                } = self
                else {
                    return;
                };
                *ssh_host_overlay = None;
            }
            ssh_host_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            ssh_host_overlay, ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = ssh_host_overlay {
            overlay.request_redraw();
        }
    }

    /// 群聊「新建群聊」表单:开关条件是当前工作区
    /// `group_chat.new_group_dialog_open()`,三段 `match SyncAction` 模式。
    fn sync_group_chat_create_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                group_chat_create_overlay,
                ..
            } = self
            else {
                return;
            };
            let open = app
                .active_workspace()
                .is_some_and(|ws| ws.group_chat.new_group_dialog_open());
            group_create_overlay::sync_action(open, group_chat_create_overlay.is_some())
        };
        match action {
            group_create_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::GroupChatCreate);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    app,
                    group_chat_create_overlay,
                    ..
                } = self
                else {
                    return;
                };
                let Some(project_id) = app.active_project_id else {
                    return;
                };
                *group_chat_create_overlay =
                    Some(group_create_overlay::GroupChatCreateOverlay::open(
                        window, adapter, device, queue, instance, el, project_id,
                    ));
            }
            group_create_overlay::SyncAction::Close => {
                let Self::Ready {
                    group_chat_create_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *group_chat_create_overlay = None;
            }
            group_create_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            group_chat_create_overlay,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = group_chat_create_overlay {
            overlay.request_redraw();
        }
    }

    /// Project「删除项目」三选一确认:开关条件是当前工作区
    /// `project_panel.delete_pending.is_some()`,三段 `match SyncAction` 模式。
    fn sync_project_delete_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                project_delete_overlay,
                ..
            } = self
            else {
                return;
            };
            let open = app
                .active_workspace()
                .is_some_and(|ws| ws.project_panel.delete_pending.is_some());
            project_delete_overlay::sync_action(open, project_delete_overlay.is_some())
        };
        match action {
            project_delete_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::ProjectDelete);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    project_delete_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *project_delete_overlay = Some(project_delete_overlay::ProjectDeleteOverlay::open(
                    window, adapter, device, queue, instance, el,
                ));
            }
            project_delete_overlay::SyncAction::Close => {
                let Self::Ready {
                    project_delete_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *project_delete_overlay = None;
            }
            project_delete_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            project_delete_overlay,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = project_delete_overlay {
            overlay.request_redraw();
        }
    }

    /// Todo 任务详情弹窗:开关条件是当前工作区
    /// `todo.detail_popup_open()`,三段 `match SyncAction` 模式。
    fn sync_todo_detail_overlay(&mut self, el: &winit::event_loop::ActiveEventLoop) {
        let action = {
            let Self::Ready {
                app,
                todo_detail_overlay,
                ..
            } = self
            else {
                return;
            };
            let open = app
                .active_workspace()
                .is_some_and(|ws| ws.todo.detail_popup_open());
            todo_detail_overlay::sync_action(open, todo_detail_overlay.is_some())
        };
        match action {
            todo_detail_overlay::SyncAction::Open => {
                self.close_other_overlays(OverlayKind::TodoDetail);
                let Self::Ready {
                    window,
                    instance,
                    adapter,
                    device,
                    queue,
                    todo_detail_overlay,
                    proxy,
                    ..
                } = self
                else {
                    return;
                };
                *todo_detail_overlay = Some(todo_detail_overlay::TodoDetailOverlay::open(
                    window,
                    adapter,
                    device,
                    queue,
                    instance,
                    el,
                    proxy.clone(),
                ));
            }
            todo_detail_overlay::SyncAction::Close => {
                let Self::Ready {
                    todo_detail_overlay,
                    ..
                } = self
                else {
                    return;
                };
                *todo_detail_overlay = None;
            }
            todo_detail_overlay::SyncAction::Noop => {}
        }
        let Self::Ready {
            todo_detail_overlay,
            ..
        } = self
        else {
            return;
        };
        if let Some(overlay) = todo_detail_overlay {
            overlay.request_redraw();
        }
    }

    /// 两个 `(x, y, w, h)` 逻辑矩形是否重叠(含恰好边贴边的情况)。用于
    /// 判断右键菜单是否盖到预览 webview——重叠才把 webview 藏零,避免
    /// 菜单没伸进预览区时把整片预览误藏。
    /// `ProjectTabPickFolder`/`ProjectTreeCopyPath` 等需要窗口句柄侧原生
    /// 能力(rfd 模态、系统剪贴板)的消息在此拦截,其余原样转给
    /// `app.update`。
    pub(crate) fn dispatch(&mut self, message: Message) {
        let Self::Ready {
            app,
            window,
            cursor_phys: _,
            focus,
            clipboard,
            browser_native,
            webviews,
            ..
        } = self
        else {
            return;
        };
        #[cfg(feature = "cef-browser")]
        if let Message::BrowserCefEvent(event) = &message
            && !browser_native.accepts_cef_event(event)
        {
            return;
        }
        if let Message::BrowserV2RequestsFetched(project_id, requests) = &message {
            let io = app.shell_io();
            for request in requests {
                // The v2 tab actions change the panel tab list, so the request's
                // scope picks the state they apply to; background projects are
                // fine (the engine target appears when that project is shown).
                let _ = project_id;
                let scope_project = match &request.scope {
                    dozer_core::browser_use::v2::Scope::Project { project } => project
                        .as_str()
                        .strip_prefix('p')
                        .and_then(|id| id.parse::<i64>().ok()),
                    dozer_core::browser_use::v2::Scope::Global => None,
                };
                let state = app.browser_state_mut_for(scope_project);
                let result = browser_native.run_v2(request, state);
                if let Some(result) = result {
                    // A v2 navigation moved a page the panel still lists under its
                    // old URL; `sync` would take that stale spec as a URL change
                    // and navigate straight back (for a background project: the
                    // moment it comes to the front). Write the new URL into the
                    // tab list the target belongs to, whichever project that is.
                    if result.status == dozer_core::browser_use::v2::OperationStateV2::Completed
                        && let dozer_core::browser_use::v2::ActionV2::Navigate { url, .. } =
                            &request.action
                        && let Some((context, tab)) = result
                            .target
                            .as_ref()
                            .and_then(|target| browser_native.tab_for_v2_target(target))
                        && let Some(owner) = context.tab_owner()
                    {
                        app.mirror_browser_navigation(owner, tab, url);
                    }
                    let report = crate::capability_gui::browser_result_report(&result);
                    let client = io.client.clone();
                    io.handle.spawn(async move {
                        if let Err(error) = client
                            .report_capability_result(
                                report,
                                Some(crate::workspace::gui_instance_id()),
                            )
                            .await
                        {
                            dozer_core::log_warn!(LOG, %error, "回报浏览器能力结果失败");
                        }
                    });
                }
            }
            window.request_redraw();
            return;
        }
        #[cfg(feature = "cef-browser")]
        if let Message::BrowserV2ResultReady(result) = &message {
            let io = app.shell_io();
            let result = (**result).clone();
            let report = crate::capability_gui::browser_result_report(&result);
            io.handle.spawn(async move {
                if let Err(error) = io
                    .client
                    .report_capability_result(report, Some(crate::workspace::gui_instance_id()))
                    .await
                {
                    dozer_core::log_warn!(LOG, %error, "回报 CEF 异步浏览器结果失败");
                }
            });
            return;
        }
        // 宽度测量结果只交给原生层，不进入面板状态机。
        #[cfg(not(feature = "cef-browser"))]
        if let Message::BrowserWidthMeasured(measured) = &message {
            browser_native.apply_width(measured);
            return;
        }
        if let Message::BrowserNavigated(tab, _) = &message {
            browser_native.page_loaded(*tab);
        }
        // 打开/切到预览 tab → 键盘焦点跟去预览(否则 ⌘C 复制的是终端选区)。
        // 浏览器 tab 同理归浏览器(各自独立的 webview 池,焦点不能混)。
        // 新建/切换/落成终端 tab 时把焦点交回窗口,确保光标落在输入框。
        if matches!(
            message,
            Message::Preview(
                PanelKind::Files,
                dozer_panel_preview::Message::OpenPath { .. }
                    | dozer_panel_preview::Message::SelectTab(_)
            )
        ) {
            focus.set(FocusIntent::Preview(PanelKind::Files).target());
        } else if matches!(
            message,
            Message::Preview(
                PanelKind::Project,
                dozer_panel_preview::Message::OpenPath { .. }
                    | dozer_panel_preview::Message::SelectTab(_)
            )
        ) {
            focus.set(FocusIntent::Preview(PanelKind::Project).target());
        } else if matches!(
            message,
            Message::Browser(crate::extensions::browser::Message::OpenUrl(_))
                | Message::Browser(crate::extensions::browser::Message::SelectTab(_))
        ) {
            focus.set(FocusIntent::Browser.target());
            // 没经过鼠标点击的 `blur_inputs()`,原生预览编辑器不会自己
            // 让出焦点——见 `App::blur_preview_editors` 的说明。
            app.blur_preview_editors();
        } else if matches!(
            message,
            Message::TabAttached(_, _, _, _, _) | Message::AgentPickerSelect(_)
        ) {
            focus.set(FocusIntent::Terminal.target());
            app.blur_preview_editors();
        } else if matches!(
            message,
            Message::TodoContentWebviewEvent(
                crate::extensions::todo::TodoWebviewEvent::SendToAgent { .. }
            )
        ) {
            // 点击发生在 Todo webview 里,键盘还在它手上:交回窗口,用户直接
            // 回车就能提交刚粘进终端的那句话。
            focus.set(FocusIntent::Terminal.target());
            if let Some(entry) = webviews.get(&crate::app::TODO_CONTENT_ID_OFFSET) {
                let _ = entry.view.focus_parent();
            }
            app.blur_preview_editors();
        } else if let Message::AppWebViewFocused(id) = &message {
            // 应用 webview 拿到焦点:意图是"那个应用面板的 webview"(池里的 id 由槽号决定,见
            // `app_webview::webview_id`);id 不在应用段(不会发生)就交回终端。
            let intent = match crate::app_webview::slot_for_webview_id(*id) {
                Some(slot) => FocusIntent::Preview(PanelKind::App(slot)),
                None => FocusIntent::Terminal,
            };
            focus.set(intent.target());
            app.blur_preview_editors();
        } else if matches!(message, Message::WebViewFocused) {
            // 子 webview 上的 mousedown winit 收不到,JS 经 IPC 发来这条
            // 消息。它不携带面板信息(预览池/浏览器池共用同一 IPC 代理),
            // 只能从状态反推:先看左/右栏哪个面板是 `Web`(→ 浏览器池),
            // 否则落到预览池——`Files` 预览 webview 在左栏、`Project`
            // 预览 webview 在右栏可各自独立存在,需要 `is_in_content_column`
            // 那样按侧判断,但这里没有鼠标坐标,只能用
            // `active_preview_panel_kind()`(见其注释:双面板同时活跃时
            // 优先 `Files`)。
            let state = app.shell_state();
            let intent = if state.left_view == PanelKind::Web || state.right_view == PanelKind::Web
            {
                FocusIntent::Browser
            } else if let Some(kind) = app.active_preview_panel_kind() {
                FocusIntent::Preview(kind)
            } else {
                FocusIntent::Terminal
            };
            focus.set(intent.target());
            // `WebViewFocused` 恒是某个 wry webview 收到了焦点(原生
            // `iced-code-editor` tab 走的是另一条渲染路径,不会发这条
            // 消息)——不管 `intent` 落在 Preview 还是 Browser,收到焦点
            // 的都不是原生编辑器,它该让出焦点。
            app.blur_preview_editors();
        }
        match message {
            // 顶栏"＋"与项目栏"打开项目…"共用的唯一打开入口:rfd 模态选中
            // 后一律落成**新增页签**(`ProjectTabOpen`)。此前项目栏那颗按钮
            // 另有一条 `ProjectPickFolder`→`ProjectOpen` 的就地改写路径,
            // 会杀掉当前项目的全部会话,已删除。
            Message::ProjectTabPickFolder => {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    app.update(Message::ProjectTabOpen(dir));
                }
            }
            // 设置「应用」页的「安装应用…」/「安装应用…(压缩包)」:先把状态机推进到"选择中",
            // 再弹原生对话框(阻塞,只能在窗口层做,同 `ProjectTabPickFolder`),结果经 `SourcePicked`
            // 回到状态机。对话框类型由**当前来源**决定(状态机在 `SourceChoice` 上持有它)。
            Message::Settings(crate::extensions::settings::Message::Apps(
                crate::extensions::settings_apps::Message::InstallClicked,
            ))
            | Message::Settings(crate::extensions::settings::Message::Apps(
                crate::extensions::settings_apps::Message::PickArchive,
            )) => {
                use crate::extensions::settings;
                use crate::extensions::settings_apps::{Message as SA, SourceChoice};
                let is_install = matches!(
                    message,
                    Message::Settings(settings::Message::Apps(SA::InstallClicked))
                );
                // 点压缩包按钮一律按 Archive 处理;点「安装应用…」按状态机当前来源处理。
                let choice = if is_install {
                    app.settings
                        .as_ref()
                        .map(|s| s.apps.source_choice)
                        .unwrap_or_default()
                } else {
                    SourceChoice::Archive
                };
                match choice {
                    SourceChoice::Dir | SourceChoice::Archive => {
                        // 让状态机进入 `Picking { target }`(它据此解释 `SourcePicked` 的结果)。
                        app.update(Message::Settings(settings::Message::Apps(match choice {
                            SourceChoice::Dir => SA::InstallClicked,
                            SourceChoice::Archive => SA::PickArchive,
                            SourceChoice::Url => unreachable!(),
                        })));
                        let picked = match choice {
                            SourceChoice::Dir => rfd::FileDialog::new()
                                .set_title(crate::i18n::host_text(
                                    "settings.apps.pick_dir_title",
                                    "Choose an app directory (must contain manifest.toml)",
                                    app.locale.active_locale(),
                                ))
                                .pick_folder(),
                            SourceChoice::Archive => rfd::FileDialog::new()
                                .set_title(crate::i18n::host_text(
                                    "settings.apps.pick_archive_title",
                                    "Choose an app archive",
                                    app.locale.active_locale(),
                                ))
                                .add_filter(
                                    crate::i18n::host_text(
                                        "settings.apps.archive_filter",
                                        "Archive",
                                        app.locale.active_locale(),
                                    ),
                                    &["zip", "tar.gz", "tgz"],
                                )
                                .pick_file(),
                            SourceChoice::Url => unreachable!(),
                        };
                        app.update(Message::Settings(settings::Message::Apps(
                            SA::SourcePicked(picked),
                        )));
                        window.request_redraw();
                    }
                    // 来源=URL 不弹对话框(URL 由输入框提交);理论上走不到这里。
                    SourceChoice::Url => {}
                }
            }
            Message::ProjectLinkPick(target) => {
                // 单颗"＋"入口:打开根目录在项目根的文件浏览器,选中后按
                // 实际类型(`is_dir()`)判定虚拟链接是该当文件还是目录,再回
                // 送 `LinkAdd` 落盘。macOS 用原生 `NSOpenPanel` 同时放行
                // 文件与目录;其它平台 rfd 无"文件+文件夹"双兼容开关,回退
                // 到 rfd 的 `pick_file`(仍有 `path.is_dir()` 分支兜底)。
                let start_dir = app
                    .active_project_path()
                    .or_else(|| std::env::current_dir().ok())
                    .unwrap_or_default();

                #[cfg(target_os = "macos")]
                let picked = crate::platform::picker::pick_file_or_dir(&start_dir);
                #[cfg(not(target_os = "macos"))]
                let picked = rfd::FileDialog::new().set_directory(&start_dir).pick_file();

                if let Some(path) = picked {
                    let kind = if path.is_dir() {
                        crate::extensions::project::links::LinkKind::Dir
                    } else {
                        crate::extensions::project::links::LinkKind::File
                    };
                    app.update(Message::Project(
                        crate::extensions::project::Message::LinkAdd { target, path, kind },
                    ));
                    window.request_redraw();
                }
            }
            Message::Database(crate::extensions::database::Message::ExportResult(
                tab_id,
                format,
            )) => {
                if let Some((file, content)) = app.database_export_payload(tab_id, format)
                    && let Some(path) = rfd::FileDialog::new().set_file_name(&file).save_file()
                    && let Err(e) = std::fs::write(&path, content)
                {
                    app.update(Message::Database(
                        crate::extensions::database::Message::ExportFailed(
                            crate::extensions::database::keyed_args(
                                "toast.export_failed",
                                "Failed to save the export: {error}",
                                &[("error", &e.to_string())],
                            ),
                        ),
                    ));
                }
                window.request_redraw();
            }
            Message::Files(crate::extensions::files::Message::CopyPath(path, kind)) => {
                let root = app.active_project_path().unwrap_or_else(|| path.clone());
                let s = crate::project::path_string(kind, &path, &root);
                clipboard.write(iced_winit::core::clipboard::Kind::Standard, s);
                app.update(Message::Files(
                    crate::extensions::files::Message::ContextMenuClose,
                ));
                window.request_redraw();
            }
            // 点击搜索弹窗里的命中行:由窗口句柄侧拦截,映射回预览域打开
            // (文件预览需要 `allowed_files` 白名单与 tree 高亮,走
            // `App::update` 的 `PreviewOpenPath` 最合适)。权限/焦点一并
            // 处理,并关掉搜索弹窗——"挑中即落地预览",不留浮层悬浮(同
            // 其它弹层互斥清理口径)。
            Message::Search(crate::extensions::search::Message::Pick(hit)) => {
                app.update(Message::Search(
                    crate::extensions::search::Message::SearchClose,
                ));
                focus.set(FocusIntent::Preview(PanelKind::Files).target());
                app.update(Message::Preview(
                    PanelKind::Files,
                    dozer_panel_preview::Message::OpenPath {
                        path: hit.path,
                        target_line: None,
                    },
                ));
                window.request_redraw();
            }
            // 浏览器后退/前进/刷新:webview 句柄在 bytehost 的池里,浏览器 `State` 摸不到——
            // 这里对激活页签执行(后退/前进是宿主侧 `window.history`,刷新是原生 `reload()`,都不向页面注入脚本)。
            Message::Browser(crate::extensions::browser::Message::Nav(action)) => {
                if let Some(id) = app.active_browser_webview_id() {
                    browser_native.nav(id, action);
                }
            }
            // 面板的"交还 Agent":只清接管标记并让适配器回送新状态;写命令
            // 仍需下一次观察解锁(见 `CefBackend::resume_agent`)。
            Message::Browser(crate::extensions::browser::Message::ResumeAgent) => {
                if let Some(id) = app.active_browser_webview_id() {
                    browser_native.resume_agent(id);
                }
            }
            // scope 菜单里二次确认过的「清除此范围的站点数据」:先让面板消费确认(没先询问过就不会产生请求),
            // 再由宿主对当前可见浏览器所属的 scope 执行清理。清理是人类动作,只经这条面板 UI 路径,不进 MCP。
            Message::Browser(crate::extensions::browser::Message::ClearScopeConfirm) => {
                let project = app.active_browser_scope_project();
                app.update(Message::Browser(
                    crate::extensions::browser::Message::ClearScopeConfirm,
                ));
                let requested = app
                    .active_browser_state_mut()
                    .is_some_and(|state| state.take_clear_scope_request());
                if requested {
                    let owner = dozer_panel_browser::WEB_OWNER;
                    match browser_native.clear_panel_scope(project) {
                        Ok(receipt) => app.push_toast(
                            LOG,
                            crate::extensions::toast::Level::Success,
                            match receipt {
                                crate::browser_native::ClearReceipt::RestartCleanupQueued => {
                                    dozer_model::LocalizedText::keyed(
                                        owner,
                                        "scope.clear_done_restart",
                                        "Site data cleared for this scope. Leftovers of sites you have not visited since launch are removed the next time Dozer starts.",
                                    )
                                }
                                crate::browser_native::ClearReceipt::RestartCleanupUnavailable => {
                                    dozer_model::LocalizedText::keyed(
                                        owner,
                                        "scope.clear_done",
                                        "Site data cleared for this scope.",
                                    )
                                }
                            },
                        ),
                        Err(error) => app.push_toast(
                            LOG,
                            crate::extensions::toast::Level::Error,
                            dozer_model::LocalizedText::keyed(
                                owner,
                                "scope.clear_failed",
                                "Could not clear site data: {error}",
                            )
                            .with_arg("error", error),
                        ),
                    }
                }
                window.request_redraw();
            }
            // 迁移说明条的「知道了」:面板先隐藏,宿主再持久化已读。
            Message::Browser(crate::extensions::browser::Message::DismissMigrationNotice) => {
                app.update(Message::Browser(
                    crate::extensions::browser::Message::DismissMigrationNotice,
                ));
                #[cfg(feature = "cef-browser")]
                app.dismiss_browser_migration_notice();
                window.request_redraw();
            }
            // 引擎不可用页上的「重试」:至多重建一次,结果经 `BrowserEngineStatus` 回送面板。
            Message::Browser(crate::extensions::browser::Message::RetryEngine) => {
                browser_native.retry_engine();
                window.request_redraw();
            }
            // ⌘F 页内查找:注入 JS 已在页面(含 shadow DOM)里找到并聚焦了
            // 自带搜索框。这里只需把该 webview 设为 first responder——JS 的
            // `focus()` 只把 DOM 焦点移过去,WKWebView 本身不是 first
            // responder 时键盘输入仍落不进页面输入框。句柄只活在事件环,
            // 按 id 去预览/浏览器两个池里找回。
            Message::WebViewFindFocus(id) => {
                if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&id) {
                    let _ = view.focus();
                }
            }
            // ⌘F 页内查找兜底:页面里没有可聚焦的搜索框(如 flyfish 关了
            // 工具栏),退回调 WKWebView 原生 `findString:` 弹系统查找条。
            // wry 不暴露这个 API,得经 `WebViewExtMacOS::webview()` 拿回
            // 内层 `WryWebView`(WKWebView 子类)直接调 objc2。
            Message::WebViewFindNative(id) => {
                if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&id) {
                    show_native_find(view);
                }
            }
            // ⌘V 粘贴进子 webview(见 `WebViewPasteRequest` 文档):读剪贴板
            // 文本,`evaluate_script` 调页面 `window.__dozerPaste(text)` 插进
            // 当前聚焦的输入元素。页面无权读剪贴板,只能宿主代劳;句柄只活在
            // 事件环(同 WebViewFindFocus)。
            Message::WebViewPasteRequest(id) => {
                let text = clipboard.read(iced_winit::core::clipboard::Kind::Standard);
                if let (Some(text), Some(view)) = (text, webviews.get(&id).map(|e| &e.view)) {
                    let json = serde_json::to_string(&text).unwrap_or_default();
                    let _ = view.evaluate_script(&format!(
                        "window.__dozerPaste&&window.__dozerPaste({json})"
                    ));
                }
            }
            // T6:应用 webview 导航完成(`PageLoadEvent::Finished`),把当前 locale 快照推给只读语言桥。
            // 初始化脚本只装桥骨架、冻结于创建时,真实值必须导航后经 `evaluate_script` 下发
            // (`window.__bytehost_i18n_set`)。无 `display_i18n` 或未装桥的应用不产生脚本。
            Message::AppWebViewLocaleReady(id) => {
                if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&id)
                    && let Some(slot) = crate::app_webview::slot_for_webview_id(id)
                    && let Some(script) = app.app_views.locale_push_script(
                        slot,
                        app.locale.active_locale(),
                        app.locale.display_generation(),
                    )
                    && view.evaluate_script(&script).is_ok()
                {
                    app.app_views
                        .mark_locale_pushed(slot, app.locale.display_generation());
                }
            }
            // 新增任务框已迁 iced 原生 `text_editor`(Stage 4),点击命中
            // 区域内由组件自身接管聚焦与光标定位,不再有 `AddEditStart`/
            // `AddCursorAt` 自绘换算分支。任务内容编辑框已迁 iced 原生
            // `text_input`(Stage 5):进入编辑态由卡片内 `MouseArea` 直接
            // 派发 `ContentEditStart`,编辑态内的点击/光标定位/caret 全由
            // 原生控件接管,不再有 `ContentCursorAt`/bounds 换算分支。
            other => app.update(other),
        }
        window.request_redraw();
    }

    /// sync_previews 之后统一应用焦点意图(此时新建 webview 已入池)。
    /// Preview/Browser → 各自当前激活 webview 拿键盘(⌘C 原生复制);
    /// Terminal/无 webview → 交回窗口(终端键盘)。
    pub(crate) fn apply_pending_focus(&mut self) {
        let Self::Ready {
            app,
            window,
            webviews,
            browser_native,
            focus,
            ..
        } = self
        else {
            return;
        };
        // 产品业务键 → 原生子视图句柄(webview id)。预览/浏览器分属两个池,
        // 各自把 `FocusIntent` 解成池内 id;终端无原生子视图(返回 `None`,
        // 由 router 回落窗口)。
        let resolve = |intent: &FocusIntent| -> Option<u64> {
            match intent {
                FocusIntent::Preview(kind) => {
                    app.active_preview_webview_id(*kind).map(|id| id as u64)
                }
                FocusIntent::Browser => app.active_browser_webview_id().map(|id| id as u64),
                FocusIntent::Terminal => None,
            }
        };
        focus.apply(
            resolve,
            |id| {
                let id = id as usize;
                // 预览与浏览器各持一池,同一 id 只会命中其一(池 id 段不重叠)。
                if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&id) {
                    let _ = view.focus(); // 返回 Result,忽略
                    true
                } else {
                    browser_native.focus(id)
                }
            },
            || window.focus_window(),
        );
    }

    /// 双击顶栏空白处缩放窗口(`Message::TopBarDoubleClick` →
    /// `App::pending_zoom_toggle`)。`App` 不持有 `Window` 句柄,真正
    /// 调用 `set_maximized` 只能在这里做——与 `apply_pending_focus`
    /// 同一套"派发完消息后轮询待处理标记"节奏。
    pub(crate) fn apply_pending_zoom_toggle(&mut self) {
        let Self::Ready {
            app,
            window,
            webviews,
            browser_native,
            ..
        } = self
        else {
            return;
        };
        if app.take_pending_zoom_toggle() {
            window.set_maximized(!window.is_maximized());
        }
        // 全局 UI 缩放变更后,把同一 scale 同步给所有已存在的预览/
        // 浏览器 webview(新建的 webview 已在 `sync_webview_pool` 里按
        // 当前 scale 初始化,这里只补"已存在"这一增量)。
        if app.take_pending_preview_zoom() {
            let scale = byteui::theme::icon_size::scale() as f64;
            for entry in webviews.values_mut() {
                let _ = entry.view.zoom(scale);
                // 缩放会改变页面排版,连同几何一起强制重发一次,别让
                // `last_applied` 的缓存把新布局挡在门外。
                entry.last_applied = None;
            }
            browser_native.zoom_all(scale);
        }
    }

    /// T6:locale 变化时,把新快照重新推给所有存活的应用 webview 语言桥。
    ///
    /// 节奏同 `apply_pending_zoom_toggle`(派发完消息后轮询):`app.locale` 的
    /// `display_generation` 一旦比上次推送的高,就对所有"池里有句柄且装了桥"的 `live`
    /// 应用 webview 重新 `evaluate_script`(`live_locale_push_script` 已排除 `initial` /
    /// `none` 并做代次幂等)。推送失败不下帧重试(只记日志),下一帧 `display_generation`
    /// 不变但 `locale_pushed` 仍未更新,会继续尝试——有界、无忙循环。桥只读、不暴露宿主命令。
    pub(crate) fn apply_pending_app_locales(&mut self) {
        let Self::Ready {
            app,
            webviews,
            app_locale_generation,
            ..
        } = self
        else {
            return;
        };
        let generation = app.locale.display_generation();
        let ui_locale = app.locale.active_locale().to_owned();
        for (id, entry) in webviews.iter() {
            let view = &entry.view;
            if let Some(slot) = crate::app_webview::slot_for_webview_id(*id)
                && let Some(script) = app
                    .app_views
                    .live_locale_push_script(slot, &ui_locale, generation)
            {
                match view.evaluate_script(&script) {
                    Ok(()) => app.app_views.mark_locale_pushed(slot, generation),
                    Err(e) => {
                        dozer_core::log_warn!(LOG, "i18n locale push failed for {slot:?}: {e}");
                    }
                }
            }
        }
        *app_locale_generation = generation;
    }

    /// webview(flyfish)档 Find 的副作用落点:把 `PreviewPane` 里"待下发"的搜索
    /// 动作注入对应 webview,并把遗留的"清高亮"意图抹掉。webview 句柄只活在
    /// `Runner::Ready.webviews`,`App` 的 update 只动纯状态(`query`/
    /// `case_sensitive`/`pending_webview_exec`),真正的 JS 在这里、每帧派发完
    /// 消息后轮询执行(window_events 同 `apply_pending_focus` 的"派发完消息后
    /// 轮询待处理标记"节奏)。
    ///
    /// 每次注入后顺带把 flyfish `getSearchState()` 回写的命中总数/当前序号经
    /// `EventLoopProxy` 送回主线程的 `Message::PreviewFindWebviewState`,驱动 n/m
    /// 计数刷新——搜索是异步的,不能在注入当帧同步拿到结果,必须靠
    /// `evaluate_script_with_callback` 的回调(结果被 wry 序列化成 JSON 串)。
    pub(crate) fn apply_pending_preview_find(&mut self) {
        let Self::Ready {
            app,
            webviews,
            proxy,
            ..
        } = self
        else {
            return;
        };
        for kind in [PanelKind::Files, PanelKind::Project] {
            // 待下发的搜索动作(Search / Next / Prev):注入 flyfish 对应 API,
            // 再用回调把搜索结果状态回写主线程。
            if let Some((action, query, cs)) = app.take_preview_webview_find(kind)
                && let Some(id) = app.active_preview_webview_id(kind)
                && let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&id)
            {
                let js = build_flyfish_find_js(action, &query, cs);
                let proxy2 = proxy.clone();
                let _ = view.evaluate_script_with_callback(&js, move |res| {
                    if let Some((current, total)) = parse_flyfish_search_state(&res) {
                        let _ = proxy2.send_event(Message::Preview(
                            kind,
                            dozer_panel_preview::Message::FindWebviewState { current, total },
                        ));
                    }
                });
            }
            // 关条/切走遗留的"清高亮"意图:找到对应 webview 注入一次
            // `clearDocumentSearch()`(无需状态回写)。
            if let Some(id) = app.take_preview_webview_find_clear(kind)
                && let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&id)
            {
                let _ = view.evaluate_script(
                    "var el=document.querySelector('flyfish-file-viewer'); if(el&&el.clearDocumentSearch){el.clearDocumentSearch();}",
                );
            }
        }
    }

    /// CodeMirror editor webview 的待下发命令:每帧取走 App 的 editor 命令
    /// 队列(`Agent reveal/select`、外部 reload 等),按 Rust 可信 binding 组装
    /// envelope,`evaluate_script` 注入 `window.__dozer.dispatch(...)`——句柄只
    /// 在这里拿得到,同 `apply_pending_preview_find` 的"派发完消息后轮询"节奏。
    pub(crate) fn apply_pending_editor_commands(&mut self) {
        let Self::Ready {
            app,
            webviews,
            pool_dropped_ids,
            ..
        } = self
        else {
            return;
        };
        let available_webview_ids: std::collections::HashSet<usize> =
            webviews.keys().copied().collect();
        if app.take_review_refresh()
            && let Some(crate::runtime::PoolEntry { view, .. }) =
                webviews.get(&crate::app::CONVERSATION_REVIEW_ID_OFFSET)
        {
            let _ = view
                .evaluate_script("window.__dozerReviewRefresh && window.__dozerReviewRefresh()");
        }
        for kind in [PanelKind::Files, PanelKind::Project] {
            for (webview_id, js) in app.take_preview_editor_scripts(kind, &available_webview_ids) {
                if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&webview_id) {
                    let _ = view.evaluate_script(&js);
                }
            }
        }
        // Tabular(ag-grid)webview host 的命令(Init/SetSchema/SetWindow/…):
        // 与 editor 命令同一注入节奏,只是走 `encode_tabular_command`。
        for kind in [PanelKind::Files, PanelKind::Project] {
            for (webview_id, js) in app.take_preview_tabular_scripts(kind, &available_webview_ids) {
                if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&webview_id) {
                    let _ = view.evaluate_script(&js);
                }
            }
        }
        // PlantUML viewer host 的命令(SetDocument/FitView/…):同一注入节奏,
        // 走 `encode_plantuml_command`。
        for kind in [PanelKind::Files, PanelKind::Project] {
            for (webview_id, js) in app.take_preview_plantuml_scripts(kind, &available_webview_ids)
            {
                if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&webview_id) {
                    let _ = view.evaluate_script(&js);
                }
            }
        }
        // 用量面板内容侧 webview(单固定槽,不在 PreviewPane tab 模型里):
        // 内容经声明式比较(`WebviewPushState::pending_push`)推送,与上面的
        // Git Log diff 命令同一注入节奏。
        for (webview_id, js) in
            app.take_usage_content_script(&available_webview_ids, pool_dropped_ids)
        {
            if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&webview_id) {
                let _ = view.evaluate_script(&js);
            }
        }
        // 代码健康度内容侧 webview(单固定槽):Surface 驱动生命周期,同用量面板节奏。
        for (webview_id, js) in app.take_codehealth_content_script(
            &available_webview_ids,
            pool_dropped_ids,
            std::time::Instant::now(),
        ) {
            if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&webview_id) {
                let _ = view.evaluate_script(&js);
            }
        }
        // Git 提交详情网页(单固定槽):Surface 驱动生命周期与去重。
        for (webview_id, js) in
            app.take_git_commit_content_script(&available_webview_ids, pool_dropped_ids)
        {
            if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&webview_id) {
                let _ = view.evaluate_script(&js);
            }
        }
        // Todo 内容区 webview(单固定槽):声明式推送,同代码健康度节奏。
        for (webview_id, js) in
            app.take_todo_content_script(&available_webview_ids, std::time::Instant::now())
        {
            if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&webview_id) {
                let _ = view.evaluate_script(&js);
            }
        }
        for (webview_id, js) in app.memory_content_scripts(&available_webview_ids) {
            if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&webview_id) {
                let _ = view.evaluate_script(&js);
            }
        }
        // 群聊面板 webview(单固定槽):声明式推送,同 Todo 节奏。
        for (webview_id, js) in
            app.group_chat_content_scripts(&available_webview_ids, std::time::Instant::now())
        {
            if let Some(crate::runtime::PoolEntry { view, .. }) = webviews.get(&webview_id) {
                let _ = view.evaluate_script(&js);
            }
        }
    }

    /// 空白页信息卡后台扫描钩子:`PreviewPane::blank_info` 空、active tab 为
    /// `TabKind::Blank`、项目已加载时,起一次 `tokio::task::spawn_blocking`
    /// 跑 `compute_blank_info`,结果通过 `proxy` 回灌
    /// `Message::PreviewResult`(`BlankInfoLoaded`)。每个 pane(Files/Project)各一次,
    /// 但各自走自己的 `blank_info` 槽,不互踩。**先置 `blank_info_in_flight`,
    /// 再 `handle.spawn`**——同帧 `user_event` + `window_event` 各扫到一次,
    /// 若 spawn 先于置位会起两份任务。
    pub(crate) fn apply_pending_blank_info(&mut self) {
        let Self::Ready { app, proxy, .. } = self else {
            return;
        };
        let handle = app.handle.clone();
        // `proxy` 是 `EventLoopProxy<Message>`(非 `Copy`),每次 spawn 前都得
        // 克隆一份新的 clone 喂给 async move 闭包——否则第二次循环
        // (Project panel) 第一次 spawn 时就已经把 outer proxy 移走了。
        for kind in [PanelKind::Files, PanelKind::Project] {
            // 单次只读扫:把决策所需的字段全部拷出来,后续可变借用 `active_workspace_mut`
            // 才不会和这些只读借用冲突。
            let Some((project_id, root)) = (|| {
                let ws = app.active_workspace()?;
                let project = ws.project.as_ref()?;
                let pane = ws.preview_pane(kind);
                if pane.blank_info.is_some() || pane.blank_info_in_flight {
                    return None;
                }
                let active_is_blank = pane
                    .tabs
                    .get(pane.active)
                    .is_some_and(|t| matches!(t.kind, crate::preview::TabKind::Blank));
                if !active_is_blank {
                    return None;
                }
                let project_id = app.active_project_id()?;
                Some((project_id, std::path::PathBuf::from(&project.path)))
            })() else {
                continue;
            };
            // 幂等位先置:挡住同帧二次扫描,handler 抵达时再清回 false。
            let ws = match app.active_workspace_mut() {
                Some(ws) => ws,
                None => continue,
            };
            let pane = ws.preview_pane_mut(kind);
            pane.blank_info_in_flight = true;
            let panel_kind = kind;
            let proxy = proxy.clone();
            handle.spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    crate::extensions::project::compute_blank_info(&root)
                })
                .await;
                if let Ok(info) = result {
                    let _ = proxy.send_event(Message::PreviewResult(
                        project_id,
                        panel_kind,
                        dozer_panel_preview::Message::BlankInfoLoaded {
                            info: crate::preview::BlankPaneInfo {
                                path: info.path,
                                size_bytes: info.size_bytes,
                                file_count: info.file_count,
                                created: info.created,
                                modified: info.modified,
                            },
                        },
                    ));
                }
            });
        }
    }
}

/// 从 main.rs 迁移(main.rs 瘦身补做,原 impl ApplicationHandler 依赖它们)。
/// Todo 面板可见时轮询 `.dozer/todo.md` 的间隔,兼顾响应与省电。
/// `pub(crate)`——`App::poll_todo_if_visible` 也要用它把自己限速到这个
/// 节奏。
pub(crate) const TODO_POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// 拖拽排序(页签/Todo)进行中的重绘节奏:约 60fps,保证拖动时卡片实时
/// 跟手。拖拽本身靠 `on_move` 改状态,但本循环是事件驱动重绘,没有这个
/// 持续唤醒,拖动过程中屏幕不会更新,只有松手那一刻才重绘。
pub(crate) const DRAG_REDRAW_INTERVAL: Duration = Duration::from_millis(16);

/// 输入框右键菜单动作 → 对应的快捷键字符:返回 `Some('c')` 等,供
/// `link_command_event` 合成 ⌘/Ctrl+该键的键盘事件。非菜单动作返回 `None`。
pub(crate) fn menu_edit_key(message: &Message) -> Option<char> {
    match message {
        Message::TextInputMenuCut => Some('x'),
        Message::TextInputMenuCopy => Some('c'),
        Message::TextInputMenuPaste => Some('v'),
        Message::TextInputMenuSelectAll => Some('a'),
        _ => None,
    }
}

/// 拼出往 flyfish `<flyfish-file-viewer>` 注入的搜索 JS。`Search` 调
/// `searchDocument({query, caseSensitive})`,`Next`/`Prev` 调
/// `nextSearchResult`/`previousSearchResult`,三者都 `await` 后 `return` 出
/// `getSearchState()` 的状态对象——交给 `evaluate_script_with_callback` 的
/// 回调当结果(wry 把它序列化成 JSON 串)。query 用 `serde_json` 串成 JSON
/// 字符串字面量,避免引号/反斜杠等注入破坏脚本结构。
fn build_flyfish_find_js(
    action: crate::preview::WebviewFindAction,
    query: &str,
    case_sensitive: bool,
) -> String {
    let q = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".to_string());
    let call = match action {
        crate::preview::WebviewFindAction::Search => {
            format!("st = await el.searchDocument({{query:{q}, caseSensitive:{case_sensitive}}});")
        }
        crate::preview::WebviewFindAction::Next => "st = await el.nextSearchResult();".to_string(),
        crate::preview::WebviewFindAction::Prev => {
            "st = await el.previousSearchResult();".to_string()
        }
    };
    format!(
        "(async function(){{ var el=document.querySelector('flyfish-file-viewer'); if(!el||!el.searchDocument) return null; var st=null; {call} return st; }})()"
    )
}

/// 解析 `getSearchState()` 回写的状态 JSON(形如
/// `{{"query":...,"total":N,"currentIndex":I,...}}`),取出总数与当前序号。
/// `currentIndex` 为 -1(无当前命中)时记 0;解析失败返回 `None`。
fn parse_flyfish_search_state(json: &str) -> Option<(usize, usize)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let total = v.get("total")?.as_u64()? as usize;
    let current = v
        .get("currentIndex")
        .and_then(|x| x.as_i64())
        .unwrap_or(-1)
        .max(0) as usize;
    Some((current, total))
}

impl winit::application::ApplicationHandler<Message> for Runner {
    /// 定时器到点（`ControlFlow::WaitUntil` 触发的
    /// `ResumeTimeReached`）：驱动周期性关注点（Todo 轮询/悬停动画）。
    fn new_events(
        &mut self,
        _event_loop: &winit::event_loop::ActiveEventLoop,
        cause: winit::event::StartCause,
    ) {
        if let winit::event::StartCause::ResumeTimeReached { .. } = cause
            && let Self::Ready {
                app,
                window,
                overlay_frames,
                ..
            } = self
        {
            for overlay in overlay_frames.take_due(std::time::Instant::now()) {
                overlay.request_redraw();
            }
            // Todo 面板可见时轮询磁盘上的 `.dozer/todo.md`,agent 或用户
            // 在编辑器中改完文件,面板能自动跟上。
            app.poll_todo_if_visible();
            // 群聊面板可见且需要(加载群列表/有发言进行中)时,经 `rev` 增量
            // 轮询 `dozerd`;没有发言时不空转(`group_chat_poll_wanted`)。
            app.poll_group_chat_if_active();
            // 已安装应用列表:启动后拉一次;应用面板可见时按 `app_host::POLL_INTERVAL` 持续拉。
            app.poll_app_host_if_due();
            // i18n Task 04:按 2s 节拍同步语言快照(控制器内限速/合并/序号校验)。
            app.poll_locale_if_due();
            // 新增任务闪光倒计时:到点且用户未手动改选就自动清除选中高亮
            // (每次都调,内部按 `until` 自己短路,不再显式判断 `flash_active`)。
            app.advance_todo_flash();
            // 按钮悬停动画:有动画进行中才逐拍推进,全部收敛后本拍不再改
            // 状态(`any_hover_anim_active` 为 false 时 `about_to_wait` 不会再
            // 排下一拍,自然停下)。
            if app.any_hover_anim_active() {
                app.advance_hover_anims();
            }
            // 拖拽悬停到折叠目录的展开计时:满 1s 才真正展开,见
            // `App::advance_drag_hover_expand` 文档。
            app.advance_drag_hover_expand();
            // 统一 Toast 到期清理:窗口宿主由 `about_to_wait` 里的
            // `sync_toast_overlay` 据 `app.toast` 销毁/收缩。
            app.advance_toasts();
            app.advance_approvals();
            window.request_redraw();
        }
    }

    /// 每轮事件处理完后决定下次唤醒时机:各个周期性关注点(按钮悬停
    /// 动画/Todo 面板轮询/拖拽重绘/页签 tooltip 计时)各自的"是否需要
    /// 唤醒"+"需要多快"列在一起,取激活项里最小的 interval——新增周期性
    /// 关注点只需要在这个列表里加一行,不用碰其它分支(2026-08-12
    /// 解耦重构:每个关注点自己的函数各自按自己的 `last_*_at` 限速,
    /// 这里只负责"下次什么时候唤醒",不负责"唤醒后该不该真的做事")。
    fn about_to_wait(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
        // ⌘Q 等退出请求在这里落地,见 `install_terminate_guard`。
        #[cfg(target_os = "macos")]
        if crate::platform::window::take_quit_requested() {
            let may_exit = match self {
                Self::Ready { app, .. } => app.request_quit(),
                _ => true,
            };
            if may_exit {
                event_loop.exit();
                return;
            }
        }
        if let Self::Ready { app, .. } = self
            && app.take_quit_ready()
        {
            event_loop.exit();
            return;
        }
        self.sync_toast_overlay(event_loop);
        // 定时器里发出的通知不经 `user_event`,开着的列表在这里补上重绘。
        self.sync_notification_overlay(event_loop);
        if let Self::Ready {
            app,
            browser_native,
            widget_redraw_at,
            overlay_frames,
            ..
        } = self
        {
            let next_overlay = overlay_frames.wake_in(std::time::Instant::now());
            // 控件请求已过点(这一帧画得比请求间隔还久)也要立刻唤醒重绘,
            // 丢掉会让淡入停在半途;每帧重绘都会清掉它,不会空转。
            let next_widget = crate::platform::redraw_schedule::wake_in(
                *widget_redraw_at,
                std::time::Instant::now(),
            );
            // 页签标题 tooltip 的 3s 悬停计时:还没满 3s 的页签需要继续排
            // 唤醒,满 3s 那一刻靠 `next_tooltip_wake` 算出的剩余时间精确
            // 重绘出气泡;满 3s 后 `next_tooltip_wake` 返回 None,不再空转。
            let next_tip = app.next_tooltip_wake();
            // 新增任务闪光计时:按剩余时间精确排一次"恰好 2s 才清除高亮"
            // 的唤醒,到期后 `next_todo_flash_wake` 返回 None 自然停下。
            let next_flash = app.next_todo_flash_wake();
            // 拖拽悬停展开计时:同上,满 1s 那一刻精确唤醒一次让
            // `advance_drag_hover_expand` 真正展开,没有悬停中的目录时
            // 返回 `None` 不再空转。
            let next_drag_expand = app.next_drag_hover_expand_wake();
            let next_toast = app.next_toast_wake();
            let next_approval = app.next_approval_wake();
            let store_wake = app.store_removal_wake();
            let next_locale = app.next_locale_wake();
            // Browser Use 的条件等待/拖拽：事件环只在输入和 CEF 自己的调度时醒，
            // 这类定时操作要自己排下一拍。
            let next_browser_timed = browser_native.cef_timed_poll_interval();
            let wakes: [(bool, Duration); 15] = [
                (
                    app.any_hover_anim_active(),
                    crate::event::HOVER_ANIM_INTERVAL,
                ),
                (app.todo_poll_wanted(), TODO_POLL_INTERVAL),
                (
                    app.group_chat_poll_wanted(),
                    crate::extensions::group_chat::POLL_INTERVAL,
                ),
                (app.app_host_poll_wanted(), app.app_host_poll_interval()),
                (store_wake.is_some(), store_wake.unwrap_or_default()),
                (app.dragging_tab().is_some(), DRAG_REDRAW_INTERVAL),
                (
                    next_tip.is_some(),
                    next_tip.unwrap_or(crate::app::HOVER_TOOLTIP_DELAY),
                ),
                (
                    next_flash.is_some(),
                    next_flash.unwrap_or(crate::extensions::todo::ADD_SELECT_HIGHLIGHT),
                ),
                (
                    next_drag_expand.is_some(),
                    next_drag_expand.unwrap_or(extensions::files::DRAG_HOVER_EXPAND_DELAY),
                ),
                (next_toast.is_some(), next_toast.unwrap_or(Duration::ZERO)),
                (
                    next_approval.is_some(),
                    next_approval.unwrap_or(Duration::ZERO),
                ),
                // An in-flight fetch wakes us through its completion event;
                // only schedule the next poll when no request is pending.
                (next_locale.is_some(), next_locale.unwrap_or(Duration::ZERO)),
                (next_widget.is_some(), next_widget.unwrap_or(Duration::ZERO)),
                (
                    next_overlay.is_some(),
                    next_overlay.unwrap_or(Duration::ZERO),
                ),
                (
                    next_browser_timed.is_some(),
                    next_browser_timed.unwrap_or(Duration::ZERO),
                ),
            ];
            if let Some(interval) = wakes
                .into_iter()
                .filter(|(active, _)| *active)
                .map(|(_, interval)| interval)
                .min()
            {
                event_loop
                    .set_control_flow(ControlFlow::WaitUntil(std::time::Instant::now() + interval));
            } else {
                event_loop.set_control_flow(ControlFlow::Wait);
            }
        }
    }

    /// AppleScript / Cmd+Q 的退出（经 `install_terminate_guard` 转成 `event_loop.exit()`）
    /// 不会产生 `WindowEvent::CloseRequested`。CEF 也只在这里关(关闭按钮同样走到这)，否则 CEF 的
    /// profile/cookie 还没 flush 进程就被系统回收：已登录站点重启后全部丢登录态
    /// （2026-11-19 实测 Cookies DB 为 0 行，且没有 `CEF shutdown_complete`）。
    fn exiting(&mut self, _event_loop: &winit::event_loop::ActiveEventLoop) {
        if let Self::Ready { app, .. } = self {
            app.persist_window_size_on_exit();
            app.cancel_all_preview_background();
            app.wait_for_pending_exit_tasks();
        }
        #[cfg(feature = "cef-browser")]
        if let Self::Ready { browser_native, .. } = self {
            browser_native.shutdown_cef();
        }
    }

    fn resumed(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
        if let Self::Loading(pending_app, proxy) = self {
            let Some(mut app) = pending_app.take() else {
                // `resumed()` 理论上只会真正建窗口这一次；后续（若平台
                // 又调用一次 `resumed`）直接跳过，避免重复建窗口。
                return;
            };
            // 建窗尺寸优先用上次退出前存的偏好(`layout.json` 没有就是
            // `INITIAL_WINDOW_SIZE`),下次启动记得住用户调整过的窗口大小。
            let (init_w, init_h) = app.window_size_pref();
            let window = Arc::new(
                event_loop
                    .create_window(
                        winit::window::WindowAttributes::default()
                            .with_title("Dozer")
                            .with_inner_size(LogicalSize::new(init_w, init_h))
                            // 双保险:窗口不许缩到"两个面板区都放不下最小宽"
                            // 以下。真正保证右半边不消失的是 app 侧的
                            // `clamp_left_width`(持久化宽可能远大于这个最小
                            // 宽),这里只是把最坏情形挡在外面。
                            .with_min_inner_size(LogicalSize::new(
                                byteui::theme::geometry::min_window_width(),
                                byteui::theme::geometry::min_window_height(),
                            ))
                            // 统一工具栏:标题栏背景透明 + 不画标题文字 + 内容
                            // 视图延伸到标题栏区域下面,三者必须同时打开——少
                            // 任何一个,要么标题栏留一条实色条,要么内容顶部
                            // 被裁掉一截空白。交通灯本身仍是系统原生绘制,不
                            // 受这三个开关影响,继续可点/可用。
                            .with_titlebar_transparent(true)
                            .with_title_hidden(true)
                            .with_fullsize_content_view(true),
                    )
                    .expect("Create window"),
            );
            // 打开 IME：CJK 等组合输入法要靠 `WindowEvent::Ime(Commit)`
            // 才能拿到最终提交文本（默认关闭，见 winit 文档）。
            window.set_ime_allowed(true);
            // 顶栏原生拖窗守卫：只需装一次方法覆写，见函数文档。
            #[cfg(target_os = "macos")]
            crate::platform::window::install_topbar_drag_guard(&window);
            // ⌘Q 不能在事件处理器里直接终止进程,见函数文档。
            #[cfg(target_os = "macos")]
            crate::platform::window::install_terminate_guard();
            // CEF 要求 NSApp 实现 CefAppProtocol,须在首次初始化 CEF 之前装好。
            #[cfg(target_os = "macos")]
            crate::platform::window::install_cef_app_protocol();
            // macOS 原生全屏会把整个标题栏（含交通灯）移出窗口；守卫在
            // 全屏生命周期内把原生按钮临时留在应用顶栏的原位置。
            #[cfg(target_os = "macos")]
            crate::platform::window::install_fullscreen_traffic_light_guard(&window);
            // 外部文件拖拽悬停位置追踪：补 winit 没实现的 `draggingUpdated:`，
            // 见函数文档。
            #[cfg(target_os = "macos")]
            crate::platform::file_drag::install_file_drag_position_tracker(&window);

            let physical_size = window.inner_size();
            let viewport = Viewport::with_physical_size(
                Size::new(physical_size.width, physical_size.height),
                window.scale_factor() as f32,
            );
            let clipboard = Clipboard::connect(window.clone());

            let backend = wgpu::Backends::from_env().unwrap_or_default();

            let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: backend,
                ..Default::default()
            });
            let surface = instance
                .create_surface(window.clone())
                .expect("Create window surface");

            let (format, adapter, device, queue) = futures::futures::executor::block_on(async {
                let adapter =
                    wgpu::util::initialize_adapter_from_env_or_default(&instance, Some(&surface))
                        .await
                        .expect("Create adapter");

                let adapter_features = adapter.features();

                let capabilities = surface.get_capabilities(&adapter);

                let (device, queue) = adapter
                    .request_device(&wgpu::DeviceDescriptor {
                        label: None,
                        required_features: adapter_features & wgpu::Features::default(),
                        required_limits: wgpu::Limits::default(),
                        memory_hints: wgpu::MemoryHints::MemoryUsage,
                        trace: wgpu::Trace::Off,
                        experimental_features: wgpu::ExperimentalFeatures::disabled(),
                    })
                    .await
                    .expect("Request device");

                (
                    capabilities
                        .formats
                        .iter()
                        .copied()
                        .find(wgpu::TextureFormat::is_srgb)
                        .or_else(|| capabilities.formats.first().copied())
                        .expect("Get preferred format"),
                    adapter,
                    device,
                    queue,
                )
            });

            surface.configure(
                &device,
                &wgpu::SurfaceConfiguration {
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    format,
                    width: physical_size.width,
                    height: physical_size.height,
                    present_mode: wgpu::PresentMode::AutoVsync,
                    alpha_mode: wgpu::CompositeAlphaMode::Auto,
                    view_formats: vec![],
                    desired_maximum_frame_latency: 2,
                },
            );

            // `app` 是启动序列（daemon 连接 + 会话恢复）已经建好
            // 的状态，这里只补一次真实窗口尺寸——`set_window_size` 既把
            // 尺寸记进 `App`（`view()` 的左面板区有效宽要用），也
            // 立刻按它重算终端网格：恢复出来的 tab 之前用的是
            // `DEFAULT_COLS`/`DEFAULT_ROWS` 兜底默认值，这里纠正成实际
            // 网格（也会顺带把 resize 同步给 daemon）。网格换算细节
            // （含"上次退出时右侧停在对话视图"的情形）归 app 侧
            // 一家管，main.rs 不再自己算一份。
            // 浏览器网页里的 ⌘A/⌘C/⌘V/⌘X/⌘F 要靠应用主菜单里的 Edit 菜单:wry 的子 webview 不处理 performKeyEquivalent,
            // 没有菜单这些键在页面里全都不能用(Digger 探针实测)。winit 已经装了带「退出 ⌘Q」的应用菜单,这里只**追加**
            // Edit,不替换;幂等、仅主线程。first responder 是 iced 的视图时没人响应 `copy:` 等,菜单项被禁用,
            // 按键照常落到 `keyDown`,Dozer 自己的预览查找 / 复制粘贴不受影响。
            #[cfg(target_os = "macos")]
            {
                bytehost_desktop::web_child::install_standard_edit_menu();
                // ⌘F:Edit 菜单里的 Find…,只在浏览器池里的 webview 有焦点时启用(Dozer 预览 webview 的 ⌘F 仍由页面脚本处理)。
                let find_proxy = proxy.clone();
                bytehost_desktop::web_child::install_find_shortcut(move || {
                    let _ = find_proxy.send_event(Message::BrowserFindShortcut);
                });
                // Ctrl +/-/1:焦点在浏览器网页(wry 池 / CEF)时按键到不了 winit,也不允许往不可信网页注入脚本回传,
                // 只能在原生层拦(见 `platform/zoom_shortcut.rs`)。
                let zoom_proxy = proxy.clone();
                crate::platform::zoom_shortcut::install(move |action| {
                    use crate::platform::zoom_shortcut::ZoomAction;
                    let _ = zoom_proxy.send_event(match action {
                        ZoomAction::In => Message::ZoomIn,
                        ZoomAction::Out => Message::ZoomOut,
                        ZoomAction::Reset => Message::ZoomReset,
                    });
                });
            }
            let logical: LogicalSize<f32> = physical_size.to_logical(window.scale_factor());
            app.set_window_size(logical.width, logical.height);

            // Initialize iced

            let renderer = {
                let engine = Engine::new(
                    &adapter,
                    device.clone(),
                    queue.clone(),
                    format,
                    None,
                    Shell::headless(),
                );

                Renderer::new(engine, Font::default(), Pixels::from(16))
            };

            // You should change this if you want to render continuously
            event_loop.set_control_flow(ControlFlow::Wait);

            // T6:在把 `app` 移进 `Runner::Ready` 之前取出当前 locale 代,
            // 用于 `apply_pending_app_locales` 的增量对比。
            let app_locale_generation = app.locale.display_generation();

            *self = Self::Ready {
                window,
                device,
                queue,
                instance,
                adapter,
                renderer,
                surface,
                format,
                app,
                events: Vec::new(),
                cursor: mouse::Cursor::Unavailable,
                modifiers: ModifiersState::default(),
                cache: user_interface::Cache::new(),
                clipboard,
                viewport,
                resized: false,
                webviews: std::collections::HashMap::new(),
                browser_native: crate::browser_native::BrowserNative::new(proxy.clone()),
                app_locale_generation,
                // 池是空的,记 `None` 让第一次 sync_previews 自然对齐到
                // 当前项目(清空空池是 no-op)。
                webview_project: None,
                webview_rects: Vec::new(),
                widget_redraw_at: None,
                overlay_frames: Default::default(),
                pool_dropped_ids: std::collections::HashSet::new(),
                cursor_phys: winit::dpi::PhysicalPosition::new(0.0, 0.0),
                files_dragging: false,
                left_mouse_down: false,
                // 默认终端拿键盘,跟现状(启动时终端可打字)一致。
                focus: {
                    let mut f = bytehost_desktop::FocusRouter::default();
                    f.set_current(FocusIntent::Terminal.target());
                    f
                },
                proxy: proxy.clone(),
                search_overlay: None,
                file_history_overlay: None,
                edit_history_overlay: None,
                project_create_overlay: None,
                settings_overlay: None,
                confirm_overlay: None,
                approval_overlay: None,
                database_drivers_overlay: None,
                database_source_overlay: None,
                files_move_overlay: None,
                notification_overlay: None,
                project_scaffold_overlay: None,
                project_delete_overlay: None,
                ssh_host_overlay: None,
                todo_detail_overlay: None,
                group_chat_create_overlay: None,
                toast_overlay: None,
            };
        }
    }

    /// tokio 任务经 `EventLoopProxy<Message>::send_event` 送回来的事件
    /// （attach 数据流的输出/退出、daemon 错误、新建会话完成……）在这里
    /// 落地：直接喂给 `App::update`，跟 `window_event` 里处理
    /// iced 消息走的是同一条 `update` 逻辑，只是消息来源不同。
    fn user_event(&mut self, event_loop: &winit::event_loop::ActiveEventLoop, event: Message) {
        if !matches!(self, Self::Ready { .. }) {
            return;
        }
        // `dispatch` 是 `&mut self` 方法，必须先确认 `Ready` 态、再
        // 结束上面那次只读匹配的借用，才能在这里调用（避免与
        // `Self::Ready { .. }` 解构借用冲突）。
        self.dispatch(event);
        self.sync_previews();
        self.apply_pending_focus();
        self.apply_pending_zoom_toggle();
        self.apply_pending_app_locales();
        self.apply_pending_preview_find();
        self.apply_pending_editor_commands();
        self.apply_pending_blank_info();
        self.sync_search_overlay(event_loop);
        self.sync_file_history_overlay(event_loop);
        self.sync_edit_history_overlay(event_loop);
        self.sync_project_create_overlay(event_loop);
        self.sync_settings_overlay(event_loop);
        self.sync_confirm_overlay(event_loop);
        self.sync_approval_overlay(event_loop);
        self.sync_database_drivers_overlay(event_loop);
        self.sync_database_source_overlay(event_loop);
        self.sync_files_move_overlay(event_loop);
        self.sync_notification_overlay(event_loop);
        self.sync_project_scaffold_overlay(event_loop);
        self.sync_ssh_host_overlay(event_loop);
        self.sync_project_delete_overlay(event_loop);
        self.sync_todo_detail_overlay(event_loop);
        self.sync_group_chat_create_overlay(event_loop);
    }

    fn window_event(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        // search overlay 窗口自己那份 `WindowId` 的事件,整段独立处理,
        // 早退保证不动下面那 ~1000 行主窗口的既有 `match`。
        if self.try_search_overlay(event_loop, window_id, &event) {
            return;
        }

        // file_history overlay 窗口自己那份 `WindowId` 的事件,同 search
        // overlay 早退分支的手法,互相独立。
        if self.try_file_history_overlay(event_loop, window_id, &event) {
            return;
        }

        // Toast 窗口自己那份 `WindowId` 的事件:整窗点击穿透、不聚焦,只需要
        // 响应重绘;其余事件(包括合成的 Focused)一律忽略。
        if self.try_toast_overlay(event_loop, window_id, &event) {
            return;
        }

        // edit_history overlay 窗口自己那份 `WindowId` 的事件,同上,
        // 互相独立。
        if self.try_edit_history_overlay(event_loop, window_id, &event) {
            return;
        }

        if self.try_project_create_overlay(event_loop, window_id, &event) {
            return;
        }

        if self.try_settings_overlay(event_loop, window_id, &event) {
            return;
        }

        // confirm overlay 窗口自己那份 `WindowId` 的事件,同 search/
        // settings overlay 早退分支的手法。
        if self.try_confirm_overlay(event_loop, window_id, &event) {
            return;
        }

        // 审批确认框窗口自己那份 `WindowId` 的事件。
        if self.try_approval_overlay(event_loop, window_id, &event) {
            return;
        }

        // 数据库「管理驱动」窗口自己那份 `WindowId` 的事件。
        if self.try_database_drivers_overlay(event_loop, window_id, &event) {
            return;
        }

        // 数据库「新增/编辑数据源」窗口自己那份 `WindowId` 的事件。
        if self.try_database_source_overlay(event_loop, window_id, &event) {
            return;
        }

        // 文件树"拖拽移动"确认窗口自己那份 `WindowId` 的事件。
        if self.try_files_move_overlay(event_loop, window_id, &event) {
            return;
        }
        // 通知列表窗口自己那份 `WindowId` 的事件。
        if self.try_notification_overlay(event_loop, window_id, &event) {
            return;
        }

        // Project「修复项目」进度窗口自己那份 `WindowId` 的事件。
        if self.try_project_scaffold_overlay(event_loop, window_id, &event) {
            return;
        }

        // Project「删除项目」三选一确认窗口自己那份 `WindowId` 的事件。
        if self.try_project_delete_overlay(event_loop, window_id, &event) {
            return;
        }

        // SSH「添加/编辑主机」窗口自己那份 `WindowId` 的事件。
        if self.try_ssh_host_overlay(event_loop, window_id, &event) {
            return;
        }

        // 群聊「新建群聊」窗口自己那份 `WindowId` 的事件。失焦不关闭(保留
        // 已填主题与已选 agent),所以 `Focused` 分支不处理——点主窗口不会
        // 误关弹窗;关闭只走 Esc / 取消 / 创建按钮(均经 `cancel_message`/
        // 各自消息清 `new_group_dialog_open`)。
        if self.try_group_chat_create_overlay(event_loop, window_id, &event) {
            return;
        }

        // 任务详情弹窗里主题化日历小窗口的事件。
        if self.try_todo_calendar_overlay(event_loop, window_id, &event) {
            return;
        }

        // Todo 任务详情弹窗窗口自己那份 `WindowId` 的事件。
        if self.try_todo_detail_overlay(event_loop, window_id, &event) {
            return;
        }

        // `consumed == true`:已经被应用级快捷键接管(见
        // `on_window_event` 顶部文档),下面不能再把同一个原始事件转换
        // 喂给 iced 标准管线,否则会重复处理(⌘S 这类字母快捷键会在
        // 落盘的同时把字母本身当普通字符插进 `text_editor` 正文)。
        let consumed = self.on_window_event(&event);

        // 绘制帧:整段在 `redraw::redraw_frame` 里(原 `match` 的
        // `RedrawRequested` 分支)。必须先于下面的借用块、后于
        // `on_window_event`,与原分支在 `match` 中的执行时机一致。
        if matches!(event, WindowEvent::RedrawRequested) {
            self.redraw_frame();
        }

        // 解构借用限定在这个块内：块尾产出待派发的 `messages`，块结束后
        // 那些字段借用随之释放，才能在块外调用 `self.dispatch`/
        // `self.sync_previews`（它们要 `&mut self` 整体）。
        let pending_messages: Vec<Message> = {
            let Self::Ready {
                window,
                device,
                renderer,
                app,
                events,
                viewport,
                cursor,
                webview_rects,
                modifiers,
                clipboard,
                cache,
                resized,
                search_overlay,
                file_history_overlay,
                edit_history_overlay,
                project_create_overlay,
                settings_overlay,
                confirm_overlay,
                approval_overlay,
                database_drivers_overlay,
                database_source_overlay,
                files_move_overlay,
                notification_overlay,
                project_scaffold_overlay,
                project_delete_overlay,
                ssh_host_overlay,
                group_chat_create_overlay,
                todo_detail_overlay,
                toast_overlay,
                widget_redraw_at,
                ..
            } = self
            else {
                return;
            };

            match event {
                WindowEvent::RedrawRequested => {
                    // 绘制帧由 `redraw_frame` 在本块之前处理(见 `window_event`)。
                }
                WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. } => {
                    crate::platform::cursor::track_cursor(cursor, &event, viewport.scale_factor());
                }
                WindowEvent::ModifiersChanged(new_modifiers) => {
                    *modifiers = new_modifiers.state();
                }
                WindowEvent::Resized(new_size) => {
                    *resized = true;

                    // 窗口尺寸变了：把新的逻辑尺寸交给 `App`——它
                    // 既要用这个宽度把持久化的 `left_width` 夹进当前窗口
                    // 容得下的范围（否则窄窗下右半边整片消失），也会顺手
                    // 换算终端 pane 的新网格尺寸、套用到所有 tab 的
                    // `TerminalModel` 并同步给 daemon。
                    let logical: LogicalSize<f32> = new_size.to_logical(window.scale_factor());
                    app.set_window_size(logical.width, logical.height);
                    // 每次尺寸变化都把原生交通灯重新居中到顶栏中部——首屏
                    // 显隐、全屏进出、拖拽缩放都会经过这里，见
                    // `center_traffic_lights`（内部按基线幂等，重复调用安全）。
                    crate::platform::window::center_traffic_lights(window);
                    // search overlay 是一扇尺寸跟随主窗口宽度的子窗口,主窗口
                    // resize 后要重新居中 + 重配 surface(`with_parent_window`
                    // 只管"跟着移动",不管尺寸/布局联动)。
                    if let Some(overlay) = search_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = file_history_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = edit_history_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = project_create_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = settings_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = confirm_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = approval_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = database_drivers_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = database_source_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = notification_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = files_move_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = project_scaffold_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = ssh_host_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = group_chat_create_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = project_delete_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = todo_detail_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    if let Some(overlay) = toast_overlay {
                        overlay.reposition(
                            device,
                            window
                                .outer_position()
                                .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0)),
                            new_size,
                            window.scale_factor(),
                        );
                    }
                    // bounds 同步由本函数末尾的 sync_previews 统一执行
                }
                WindowEvent::Focused(true) => {
                    // i18n Task 04:主窗口获焦立即刷新语言快照(跨 GUI 进程
                    // 同步的即时点,spec §4.3),绕过 2s 节拍。
                    app.refresh_locale_now();
                }
                WindowEvent::CloseRequested if !app.request_quit() => {
                    // 有未保存修改:确认框处理完再退出(`take_quit_ready`)。
                }
                WindowEvent::CloseRequested => {
                    // 图干净,不是正确性要求——Drop 本身就会释放。
                    *search_overlay = None;
                    *file_history_overlay = None; // 同上,图干净。
                    *edit_history_overlay = None; // 图干净,Drop 本身就会释放。
                    *project_create_overlay = None; // 图干净,Drop 本身就会释放。
                    *settings_overlay = None; // 图干净,Drop 本身就会释放。
                    *confirm_overlay = None; // 图干净,Drop 本身就会释放。
                    *approval_overlay = None; // 图干净,Drop 本身就会释放。
                    *database_drivers_overlay = None; // 图干净,Drop 本身就会释放。
                    *database_source_overlay = None; // 图干净,Drop 本身就会释放。
                    *files_move_overlay = None; // 图干净,Drop 本身就会释放。
                    *notification_overlay = None; // 图干净,Drop 本身就会释放。
                    *project_scaffold_overlay = None; // 图干净,Drop 本身就会释放。
                    *project_delete_overlay = None; // 图干净,Drop 本身就会释放。
                    *ssh_host_overlay = None; // 图干净,Drop 本身就会释放。
                    *todo_detail_overlay = None; // 图干净,Drop 本身就会释放。
                    *toast_overlay = None; // 图干净,Drop 本身就会释放。
                    // 同步写盘,不用 `spawn_shell_layout_save` 的异步路径——
                    // 进程马上退出,spawn 的 tokio 任务不保证跑得完。
                    app.persist_window_size_on_exit();
                    // T11:退出前先取消所有预览后台任务(索引/解析/recovery),
                    // 避免它们在 runtime drop 后继续当孤儿线程。
                    app.cancel_all_preview_background();
                    // 关 tab 时发往 daemon 的 kill/总结请求同理不保证跑完
                    // ——这里有限等待,避免用户关 tab 后立刻退出导致请求
                    // 半路被丢弃、daemon 侧会话仍 alive、重启后还魂。
                    app.wait_for_pending_exit_tasks();
                    // CEF 不在这里关:此刻还在 AppKit 的点击事件分发里,加载过
                    // 网页的子视图释放不掉,`OnBeforeClose` 不到(2026-12-07 实测)。
                    // 交给事件循环退出后的 `exiting`,与 Cmd+Q 同一条路。
                    event_loop.exit();
                }
                _ => {}
            }

            // Control+左键在上面已经当右键处理(RightClickAt/坐标钳制),
            // 但那只是 main.rs 原始事件层的记账——iced 自己的 MouseArea::
            // on_right_press 是靠这里转换出的 iced 事件类型来触发的,不
            // 单独拦一次的话 iced 只会看到一次普通左键按下,行会被当成
            // 正常单击处理(打开文件/展开目录)而不是弹菜单。判定要在
            // `conversion::window_event` 消费掉 `event` 之前借用完。
            let is_control_left_press = matches!(
                &event,
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: winit::event::MouseButton::Left,
                    ..
                }
            ) && modifiers.control_key();

            // Map window event to iced event。`consumed` 时跳过:这个
            // 事件已经被 `on_window_event` 当应用级快捷键接管过了,不能
            // 再喂给 iced 标准管线重复处理(见该函数顶部文档)。
            if !consumed
                && let Some(event) =
                    conversion::window_event(event, window.scale_factor() as f32, *modifiers)
            {
                let event = if is_control_left_press
                    && matches!(
                        event,
                        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                    ) {
                    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
                } else {
                    event
                };
                events.push(event);
            }

            // If there are events pending
            if !events.is_empty() {
                // We process them
                let mut interface = UserInterface::build(
                    app.view(),
                    viewport.logical_size(),
                    std::mem::take(cache),
                    renderer,
                );

                let mut messages: Vec<Message> = Vec::new();

                let (state, _) =
                    interface.update(events, *cursor, renderer, clipboard, &mut messages);

                // 事件路径也必须立刻刷新窗口光标,不能只等 `RedrawRequested`
                // ——纯 hover 移动鼠标不产生消息、不触发重绘,不在这里刷就会
                // 漏掉光标形状变化(代码编辑器的 I 形即由此丢失)。见
                // `apply_mouse_cursor` 文档。
                if let user_interface::State::Updated {
                    mouse_interaction,
                    redraw_request,
                    ..
                } = state
                {
                    apply_mouse_cursor(window, app, webview_rects, mouse_interaction);
                    if crate::platform::redraw_schedule::apply(widget_redraw_at, redraw_request) {
                        window.request_redraw();
                    }
                }

                events.clear();

                // 输入框右键菜单动作:把 "Cut/Copy/Paste/Select All" 合成回
                // 对应的 ⌘/Ctrl+`x`/`c`/`v`/`a` 键盘事件,喂给同一个
                // `interface` 再跑一遍——复用 iced 原生 text_input /
                // text_editor 的剪贴板与光标插入逻辑(它们靠
                // `key.to_latin(physical_key)+command` 识别快捷键;
                // text_input 还会自行跳过密码框的复制/剪切)。
                //
                // 帧序:菜单是上一帧右键弹出的(那时已把焦点经
                // `focusable::focus` 移到被右键的输入),这里点菜单项本身
                // 不抢走输入框焦点;合成前再用 `focusable::focus` 补一次,
                // 输入框右键菜单命中这里:焦点补到被右键的输入,保证合成的
                // ⌘C/⌘X/⌘V 作用到正确目标。
                if let Some(ch) = messages.iter().find_map(menu_edit_key) {
                    let focus_id = app.text_input_menu_target_id();
                    if let Some(id) = focus_id {
                        let mut op =
                            iced_winit::core::widget::operation::focusable::focus::<()>(id);
                        crate::runtime::run_operate(&mut interface, renderer, &mut op);
                    }
                    let synth = [crate::event::unique_command_event(ch)];
                    let mut second: Vec<Message> = Vec::new();
                    let _ = interface.update(&synth, *cursor, renderer, clipboard, &mut second);
                    messages.append(&mut second);
                }

                *cache = interface.into_cache();

                messages
            } else {
                Vec::new()
            }
        };

        // 借用已随上面的块结束释放；这里逐条经 `dispatch`
        // 派发（`ProjectTabPickFolder` 等在其中被拦截成 rfd 模态,
        // 其余原样转给 `app.update`）。
        for message in pending_messages {
            self.dispatch(message);
        }

        // mac 原生右键菜单选中了剪切/复制/粘贴/全选:上面 `dispatch` 已经
        // 跑完 `TextInputMenuOpen` 的处理、写好了
        // `pending_native_menu_edit_key`,但驱动合成键盘事件所需的
        // `UserInterface` 只在上面那个块的作用域内活着,已经被
        // `interface.into_cache()` 收掉——这里独立重新借一次
        // `Self::Ready` 的字段、建一个新 `UserInterface`,补聚焦 + 把
        // `⌘/Ctrl+x/c/v/a` 事件喂给它,和 `pending_messages` 完全同一套
        // 手法(见上面那段注释里链接的 `menu_edit_key` 原始用法)。
        #[cfg(target_os = "macos")]
        {
            let synth_messages: Vec<Message> = {
                let Self::Ready {
                    app,
                    renderer,
                    viewport,
                    cursor,
                    clipboard,
                    cache,
                    ..
                } = self
                else {
                    return;
                };
                match app.take_pending_native_menu_edit_key() {
                    Some((ch, target_id)) => {
                        let mut interface = UserInterface::build(
                            app.view(),
                            viewport.logical_size(),
                            std::mem::take(cache),
                            renderer,
                        );
                        let mut op =
                            iced_winit::core::widget::operation::focusable::focus::<()>(target_id);
                        crate::runtime::run_operate(&mut interface, renderer, &mut op);
                        let synth = [crate::event::unique_command_event(ch)];
                        let mut second: Vec<Message> = Vec::new();
                        let _ = interface.update(&synth, *cursor, renderer, clipboard, &mut second);
                        *cache = interface.into_cache();
                        second
                    }
                    None => Vec::new(),
                }
            };
            for message in synth_messages {
                self.dispatch(message);
            }
        }

        // webview 池与期望清单对齐：tab 增删、resize、地址栏导航都可能
        // 改变期望清单，统一在这里收口，不必在每个改变点各调一次。
        self.sync_previews();
        self.apply_pending_focus();
        self.apply_pending_zoom_toggle();
        self.apply_pending_preview_find();
        self.apply_pending_editor_commands();
        self.apply_pending_blank_info();
        self.sync_search_overlay(event_loop);
        self.sync_file_history_overlay(event_loop);
        self.sync_edit_history_overlay(event_loop);
        self.sync_project_create_overlay(event_loop);
        self.sync_settings_overlay(event_loop);
        self.sync_confirm_overlay(event_loop);
        self.sync_approval_overlay(event_loop);
        self.sync_database_drivers_overlay(event_loop);
        self.sync_database_source_overlay(event_loop);
        self.sync_files_move_overlay(event_loop);
        self.sync_notification_overlay(event_loop);
        self.sync_project_scaffold_overlay(event_loop);
        self.sync_ssh_host_overlay(event_loop);
        self.sync_project_delete_overlay(event_loop);
        self.sync_todo_detail_overlay(event_loop);
        self.sync_group_chat_create_overlay(event_loop);
    }
}

/// 在给定 webview 上弹出 macOS 原生查找条(WKWebView `findString:`)。用于
/// 预览 webview 聚焦时按 ⌘F、但页面里没有可聚焦搜索框的兜底路径。
///
/// 传空串查询是 WKWebView 的既定用法:它让系统把查找栏显示出来并置空,交给
/// 用户后续键入(`WKWebView` 本身不接收键盘,真正处理输入的是系统查找栏)。
/// `configuration` 只设 `wraps=true`(到头回绕),`caseSensitive`/`backwards`
/// 保持默认(不区分大小写、向后)。`completion_handler` 为 nil block,结果
/// 不消费。全部是 AppKit 主线程 UI 调用,而 `dispatch` 本就跑在事件环主线程。
#[cfg(target_os = "macos")]
fn show_native_find(view: &wry::WebView) {
    use objc2::MainThreadMarker;
    use objc2_foundation::NSString;
    use objc2_web_kit::{WKFindConfiguration, WKFindResult};
    use wry::WebViewExtMacOS;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let wk = view.webview();
    let query = NSString::from_str("");
    unsafe {
        let config = WKFindConfiguration::new(mtm);
        config.setWraps(true);
        let handler = block2::RcBlock::new(|_result: std::ptr::NonNull<WKFindResult>| {});
        wk.findString_withConfiguration_completionHandler(&query, Some(&config), &handler);
    }
}

#[cfg(not(target_os = "macos"))]
fn show_native_find(_view: &wry::WebView) {}

#[cfg(test)]
mod host_cursor_tests {
    use super::*;

    #[test]
    fn entering_a_webview_resets_a_leftover_resize_cursor_once() {
        let custom = AtomicBool::new(false);
        let applied = AtomicU8::new(0);
        let resize = CursorIcon::EwResize;
        assert_eq!(
            host_cursor_update(resize, false, false, 0, &custom, &applied),
            Some(resize)
        );
        assert_eq!(
            host_cursor_update(resize, true, false, 0, &custom, &applied),
            Some(CursorIcon::Default)
        );
        assert_eq!(
            host_cursor_update(resize, true, false, 0, &custom, &applied),
            None
        );
    }

    #[test]
    fn webview_keeps_its_own_cursor_when_host_left_the_arrow() {
        let custom = AtomicBool::new(false);
        let applied = AtomicU8::new(0);
        host_cursor_update(CursorIcon::Default, false, false, 0, &custom, &applied);
        assert_eq!(
            host_cursor_update(CursorIcon::Default, true, false, 0, &custom, &applied),
            None
        );
    }

    #[test]
    fn dragging_a_divider_over_a_webview_keeps_the_resize_cursor() {
        let custom = AtomicBool::new(true);
        let applied = AtomicU8::new(0);
        assert_eq!(
            host_cursor_update(CursorIcon::EwResize, true, true, 0, &custom, &applied),
            None
        );
        assert_eq!(
            host_cursor_update(CursorIcon::EwResize, true, false, 0, &custom, &applied),
            Some(CursorIcon::Default)
        );
    }

    #[test]
    fn the_cursor_a_page_reports_is_set_once_and_reset_on_default() {
        let custom = AtomicBool::new(false);
        let applied = AtomicU8::new(0);
        let arrow = CursorIcon::Default;
        let hand = web_cursor_code("pointer");
        assert_eq!(
            host_cursor_update(arrow, true, false, hand, &custom, &applied),
            Some(CursorIcon::Pointer)
        );
        assert_eq!(
            host_cursor_update(arrow, true, false, hand, &custom, &applied),
            None
        );
        assert_eq!(
            host_cursor_update(arrow, true, false, 0, &custom, &applied),
            Some(arrow)
        );
        assert_eq!(
            host_cursor_update(arrow, true, false, 0, &custom, &applied),
            None
        );
    }

    #[test]
    fn leaving_the_webview_forgets_the_page_cursor() {
        let custom = AtomicBool::new(false);
        let applied = AtomicU8::new(0);
        let hand = web_cursor_code("pointer");
        host_cursor_update(CursorIcon::Default, true, false, hand, &custom, &applied);
        host_cursor_update(CursorIcon::Default, false, false, 0, &custom, &applied);
        assert_eq!(
            host_cursor_update(CursorIcon::Default, true, false, hand, &custom, &applied),
            Some(CursorIcon::Pointer)
        );
    }

    #[test]
    fn unknown_page_cursor_names_mean_default() {
        assert_eq!(web_cursor_code("wait"), 0);
        assert_eq!(web_cursor_code("pointer"), 1);
    }
}
