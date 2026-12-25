//! 运行时胶水:daemon 启动序列、operation 遍历、webview 池同步。Phase 1
//! 结构重组时从 `main.rs` 抽出,逻辑保持原样。

use std::process::{Command, Stdio};
use std::time::Duration;

use iced_winit::runtime::user_interface::UserInterface;
use wry::PageLoadEvent;
use wry::WebViewBuilderExtDarwin;

use crate::app::{App, Message};

dozer_core::scope!(LOG, module, "runtime");

/// daemon 连不上时的自动拉起：优先用 `current_exe` 同目录下的 `dozerd`
/// 二进制（cargo workspace 构建后与 `dozer` 落在同一个 target 目录），
/// 找不到就退化到 PATH 查找（`Command::new("dozerd")` 交给 shell/PATH 解析）。
pub(crate) fn spawn_dozerd() {
    let same_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("dozerd")));

    let mut command = match same_dir {
        Some(path) if path.exists() => Command::new(path),
        _ => Command::new("dozerd"),
    };

    match command.stdin(Stdio::null()).spawn() {
        Ok(_child) => dozer_core::log_info!(LOG, "已自动拉起 dozerd"),
        Err(e) => dozer_core::log_error!(LOG, "自动拉起 dozerd 失败: {e}"),
    }
}

/// 启动序列第一步：探测 daemon 是否可用（一次 `list()` 往返）。连不上
/// 就自动 spawn `dozerd`，隔 1 秒重试，最多 3 次；全部失败则返回错误
/// 文案，交给调用方决定如何展示（不阻塞窗口创建本身）。
pub(crate) async fn ensure_daemon(client: &dozer_client::Client) -> Result<(), String> {
    if client.list().await.is_ok() {
        return Ok(());
    }

    dozer_core::log_warn!(LOG, "daemon 未响应，尝试自动拉起 dozerd");
    spawn_dozerd();

    let mut last_err = String::from("daemon 未响应");
    for attempt in 1..=3 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        match client.list().await {
            Ok(_) => return Ok(()),
            Err(e) => {
                last_err = e.to_string();
                dozer_core::log_warn!(LOG, attempt, "重试连接 dozerd 仍失败: {last_err}");
            }
        }
    }
    Err(format!("无法连接 dozerd（已重试 3 次）：{last_err}"))
}

/// 启动序列：连 daemon（失败则 spawn dozerd 重试）→ 成功则做 GUI 级
/// 会话恢复（`App::bootstrap`），失败则降级为错误态
/// （`App::with_daemon_error`）。整段在 `main()` 用
/// `runtime.block_on` 驱动，此时窗口尚未创建，不占用任何"正在跑的"
/// UI 线程。
pub(crate) async fn build_app(
    client: dozer_client::Client,
    handle: tokio::runtime::Handle,
    proxy: winit::event_loop::EventLoopProxy<Message>,
) -> App {
    // 全局客户端能力:整个进程**只探测一次**,安装进只读快照后由 App/Workspace
    // 注入使用。这里输出一条结构化启动日志(只含硬件容量与预算,不含任何路径/
    // 文件名等敏感信息)。
    let capabilities = crate::capabilities::install(crate::capabilities::estimate_capabilities(
        crate::capabilities::detect_hardware(),
    ));
    let caps = &capabilities;
    dozer_core::log_info!(LOG,
        total_memory_bytes = caps.hardware.total_memory_bytes,
        available_memory_bytes = caps.hardware.available_memory_at_start_bytes,
        physical_cpus = caps.hardware.physical_cpu_count,
        logical_cpus = caps.hardware.logical_cpu_count,
        tier = ?caps.tier,
        single_editor_bytes = caps.budgets.single_editor_bytes,
        total_preview_bytes = caps.budgets.total_preview_bytes,
        json_tree_bytes = caps.budgets.json_tree_bytes,
        full_file_load_bytes = caps.budgets.full_file_load_bytes,
        max_heavy_webviews = caps.budgets.max_heavy_webviews,
        background_parallelism = caps.budgets.background_parallelism,
        "客户端能力快照已就绪"
    );

    // 安全启动(Phase C Task 7):上次启动若没走完(in_progress 标记残留),
    // 本次只恢复 tab 壳、不自动加载问题文件,避免启动死循环。先写 in_progress,
    // 启动序列走完再写 done。
    let marker = crate::preview::marker_path();
    let safe_startup = crate::preview::was_interrupted_from(&marker);
    if safe_startup {
        dozer_core::log_warn!(LOG, "检测到上次启动未完成,进入安全启动(仅恢复 tab 壳)");
    }
    let _ = crate::preview::write_status_to(&marker, crate::preview::STATUS_IN_PROGRESS);

    let app = match ensure_daemon(&client).await {
        Ok(()) => App::bootstrap(client, handle, proxy, capabilities, safe_startup).await,
        Err(message) => {
            App::with_daemon_error(client, handle, proxy, message, capabilities, safe_startup)
        }
    };
    let _ = crate::preview::write_status_to(&marker, crate::preview::STATUS_DONE);
    app
}

/// 执行一次 `operation` 遍历(程序化聚焦/滚动/每帧真实焦点镜像查询)。
///
/// 此前这里有一段 `catch_unwind` 兜底,是因为 vendored `iced-code-editor`
/// 内部用 `iced_aw::ContextMenu` 包代码画布,`iced_aw 0.13.1` 的
/// `ContextMenu::operate` 在菜单展开时有布局层级 panic——那个依赖已经随
/// `code_editor` 模块的官方 `text_editor` 替换一起删除(不再引入 `iced_aw`),
/// 兜底不再需要,恢复正常的 panic 行为。
pub(crate) fn run_operate(
    interface: &mut UserInterface<Message, iced_widget::Theme, iced_renderer::Renderer>,
    renderer: &mut iced_renderer::Renderer,
    operation: &mut dyn iced_winit::core::widget::operation::Operation,
) {
    interface.operate(renderer, operation);
}

/// 只给命中 `target` 的 focusable 调 `.focus()`,不碰任何其它 widget——官方
/// `operation::focusable::focus` 会把树里除 target 外的全部 focusable
/// `unfocus()`(见其源码,命中之外一律 `state.unfocus()`),不能直接拿来给
/// 代码编辑器补聚焦,那样会把 Find 输入框刚拿到的真焦点撵掉。
///
/// 用途:文件内搜索(⌘F)跳到某个命中时,原生 `iced_widget::text_editor`
/// 的选区高亮只在**自己持有真 iced 焦点**时才画(`draw()` 里
/// `if let Some(focus) = state.focus.as_ref()` 才会渲染 `Selection::Range`,
/// vendored 源码已核实),但这一刻真正的键盘焦点理应留在 Find 输入框(用户
/// 还要继续敲字)。用这个操作让编辑器**也**进入"已聚焦"态、只为了画出选区,
/// 不影响谁在接收键盘事件——键盘路由是这份代码库自己在 main.rs 顶层按
/// `*_focused()`/`current_focus` 这套粗粒度信号决定放行给哪个字段(见
/// `WindowEvent::KeyboardInput` 分支),不是靠 iced 内部 `is_focused()`
/// 反查"谁该收这个键",所以编辑器"看起来聚焦"不会导致它偷吃 Find 输入框
/// 正在敲的字符。见 `preview::PreviewPane::pending_editor_reveal_focus`
/// 文档(2026-09 用户实测反馈:查找跳到第 n 个命中,代码里必须真的选中那段
/// 文字)。
pub(crate) struct FocusAlso {
    pub(crate) target: iced_winit::core::widget::Id,
}

impl<T> iced_winit::core::widget::Operation<T> for FocusAlso {
    fn focusable(
        &mut self,
        id: Option<&iced_winit::core::widget::Id>,
        _bounds: iced_winit::core::Rectangle,
        state: &mut dyn iced_winit::core::widget::operation::Focusable,
    ) {
        if id == Some(&self.target) {
            state.focus();
        }
    }

    fn traverse(
        &mut self,
        operate: &mut dyn FnMut(&mut dyn iced_winit::core::widget::Operation<T>),
    ) {
        operate(self);
    }
}

/// 只对命中 `targets` 里某个 id 的 focusable 调 `.unfocus()`,不碰任何其它
/// widget——`operation::focusable::unfocus()`(无目标版本)会让**当前持有
/// 焦点的那个 widget**失焦,不管它是谁;这在"预览原生编辑器该让出焦点"
/// 的场景里是错的,因为触发这次 unfocus 的同一次点击,可能恰好正在把焦点
/// 给**另一个**原生 `text_input`(比如常驻搜索框)——无目标 unfocus 会把
/// 这个刚拿到的新焦点也一并抹掉(2026-09 用户反馈:文件树/Todo/Git Log
/// 常驻搜索框、右键搜索弹窗查询框统统点了打不出字,根因就是这个)。用这个
/// 操作把"让出焦点"限定到预览编辑器自己的 id 上,不影响其它 widget。
pub(crate) struct UnfocusTargets {
    pub(crate) targets: Vec<iced_winit::core::widget::Id>,
}

impl<T> iced_winit::core::widget::Operation<T> for UnfocusTargets {
    fn focusable(
        &mut self,
        id: Option<&iced_winit::core::widget::Id>,
        _bounds: iced_winit::core::Rectangle,
        state: &mut dyn iced_winit::core::widget::operation::Focusable,
    ) {
        if let Some(id) = id
            && self.targets.contains(id)
        {
            state.unfocus();
        }
    }

    fn traverse(
        &mut self,
        operate: &mut dyn FnMut(&mut dyn iced_winit::core::widget::Operation<T>),
    ) {
        operate(self);
    }
}

/// `sync_previews` 的差集同步逻辑,预览池/浏览器池共用同一套算法,
/// 各自传各自的 `pool`/`specs`,互不干扰。每条 spec 自带各自的矩形
/// (不再是整批共用一个)——支持两个不同的 webview 面板(如 `Files` 在
/// 左栏、`Project` 在右栏)同时出现在同一个池里,各自摆在各自的位置。
/// 见 spec "webview 面板的镜像 bounds(2026-08-19 Stage 4a 审阅后修订)"
/// 一节。
/// `sync_webview_pool` 的结果:哪些驻留 viewer 被淘汰 / reserve 被拒。调用方
/// (持 `App`)据此把对应 tab 迁移到 `Suspended`/`Failed`,避免"只删池句柄却
/// 保持 Ready"导致的逐帧重建抖动(T3)。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct PoolSyncOutcome {
    pub evicted: Vec<crate::preview::ViewerKey>,
    /// T10:本次**新建**且 reserve 被批准的 host,携带其 loading `generation`,
    /// 由调用方推进该 tab 从 `Reserving` 到 `CreatingHost`(世代校验)。
    pub granted: Vec<(crate::preview::ViewerKey, u64)>,
    /// T10:reserve 被拒的 host,携带其 loading `generation`,由调用方把该
    /// tab 迁到可解释的 Failed 终态并作废该世代(不再无限动画)。
    pub denied: Vec<(crate::preview::ViewerKey, u64)>,
    /// 本次调用中**原生实例被丢弃或替换**的池槽 id(预算淘汰、host 种类
    /// 变化、项目切换整池清空等)。单固定槽面板(Usage/CodeHealth)据此把
    /// 其 Surface 推到 `Destroyed` 并递增代数——不能靠"下一帧同一个数字
    /// 槽还在池里"来推断实例未变(同帧销毁+重建时数字槽不变,但原生实例
    /// 已换)。
    pub dropped: Vec<usize>,
}

/// 创建一个应用 webview(`app_webview` 模块文档说明了信任模型)。与 `sync_webview_pool` 里给预览/浏览器
/// 用的构建路径的区别——**应用代码不可信**:
/// - 不注册 `dozer://` 自定义协议(预览 host/审阅快照/允许文件都只在那条协议后面);
/// - IPC 只认 `focus`/`mouseup`/`zoom_*` 白名单消息,且必须带本 webview 的随机 nonce(页面伪造不了,
///   见 `AppIpc::parse`/`app_init_script`),其余一律丢弃;
/// - 下载一律拒绝:wry 0.55 的**默认**是放行(默认 `download_started_handler` 返回 `true`,且下载路径
///   不经导航策略),所以必须显式 `with_download_started_handler(|_, _| false)`;开发者工具同理显式关闭;
///   摄像头/麦克风权限 wry 会无条件批准(目前靠系统 TCC 挡着,见规格 §6.4)。
/// - 导航只放行本应用 origin(`AppOrigin::allows_navigation`),`window.open`/新窗口一律拒绝;
/// - 每应用独立的 WKWebsiteDataStore(macOS 14+;更老的系统 wry 会退回默认存储)。
///
/// `spec.url` 不是该形状的应用地址时**不创建**(返回 `None`,记日志):fail closed。
fn build_app_webview(
    window: &winit::window::Window,
    spec: &crate::preview::WebviewSpec,
    bounds: wry::Rect,
    proxy: winit::event_loop::EventLoopProxy<Message>,
) -> Option<wry::WebView> {
    let Some(origin) = crate::app_webview::AppOrigin::from_url(&spec.url) else {
        dozer_core::log_error!(LOG, "应用 webview 的地址不是应用站点形状,拒绝创建");
        return None;
    };
    let webview_id = spec.id;
    let app_id = origin.app_id().to_owned();
    let on_load_proxy = proxy.clone();
    let ipc_proxy = proxy;
    let nonce = crate::app_webview::new_ipc_nonce();
    // T6:仅当该应用声明了 `[i18n]` 且 `webview_locale != none` 才在初始化脚本里装入
    // 只读语言桥骨架(`app_init_script` 的第二个参数);桥的真实快照由宿主在导航完成后经
    // `evaluate_script` 下发(见 `Message::AppWebViewLocaleReady`)。初始化脚本创建时冻结,
    // 无法携带运行时 locale,故首帧必须经 evaluate 推送。
    let install_bridge = spec
        .display_i18n
        .as_ref()
        .is_some_and(|d| crate::app_webview::i18n::should_install_bridge(d.webview_locale));
    let built = wry::WebViewBuilder::new()
        .with_url(&spec.url)
        .with_bounds(bounds)
        .with_visible(spec.visible)
        .with_allow_link_preview(false)
        .with_data_store_identifier(crate::app_webview::data_store_identifier(&app_id))
        .with_download_started_handler(|_, _| false)
        .with_devtools(false)
        .with_initialization_script(crate::app_webview::app_init_script(&nonce, install_bridge))
        // 导航完成(主框架)后,经事件环把"首帧 locale 推送"消息送回主线程;真正
        // 的 `evaluate_script` 在 `window_events` 里、握有 webview 句柄时执行。
        .with_on_page_load_handler(move |event, _url| {
            if install_bridge && matches!(event, PageLoadEvent::Finished) {
                let _ = on_load_proxy.send_event(Message::AppWebViewLocaleReady(webview_id));
            }
        })
        .with_ipc_handler(move |req| {
            use crate::app_webview::AppIpc;
            let message = match AppIpc::parse(req.body().as_str(), &nonce) {
                Some(AppIpc::MouseUp) => Message::WebViewMouseUp,
                Some(AppIpc::Focus) => Message::AppWebViewFocused(webview_id),
                Some(AppIpc::ZoomIn) => Message::ZoomIn,
                Some(AppIpc::ZoomOut) => Message::ZoomOut,
                Some(AppIpc::ZoomReset) => Message::ZoomReset,
                None => return,
            };
            let _ = ipc_proxy.send_event(message);
        })
        .with_navigation_handler({
            let app_id = app_id.clone();
            move |url| {
                let allowed = origin.allows_navigation(&url);
                if !allowed {
                    // 只记 scheme+host:被拒的地址可能带任意查询串。
                    let target = url::Url::parse(&url)
                        .map(|u| format!("{}://{}", u.scheme(), u.host_str().unwrap_or("")))
                        .unwrap_or_else(|_| "无法解析的地址".into());
                    dozer_core::log_warn!(LOG, app = %app_id, target = %target, "应用尝试离开自己的 origin,已拒绝");
                }
                allowed
            }
        })
        .with_new_window_req_handler(|_url, _features| wry::NewWindowResponse::Deny)
        .build_as_child(window);
    match built {
        Ok(view) => Some(view),
        Err(e) => {
            dozer_core::log_error!(LOG, app = %app_id, "创建应用 webview 失败: {e}");
            None
        }
    }
}

/// 池里一个 webview 槽位。
pub(crate) struct PoolEntry {
    pub(crate) view: wry::WebView,
    /// 我们最后一次下达的命令地址(**不是** webview 当前地址)。
    pub(crate) loaded_url: String,
    /// 上一次真正下发给平台的 bounds/可见性;`None` = 下一次必须强制下发。
    pub(crate) last_applied: Option<AppliedState>,
}

/// 上一次下发给 webview 的几何+可见性快照。每个窗口事件都会同步一次池
/// (鼠标移动也算),没有它就得对每个 webview 每帧调两次 AppKit。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AppliedState {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
    pub(crate) visible: bool,
}

/// 池里的 webview 能否只换地址继续用。IPC 处理器与注入脚本按创建时的 host 类型
/// 固定下来,类型变了(如 JSON 树视图换成代码编辑器、表格换成原文)必须重建,
/// 否则新页面的消息会按旧类型解析而被丢掉。
fn can_reuse_webview(loaded_url: &str, new_url: &str, expects_editor: bool) -> bool {
    use dozer_panel_preview::host_ipc::WebviewKind;
    expects_editor == crate::preview::is_host_url(loaded_url)
        && WebviewKind::of_url(loaded_url) == WebviewKind::of_url(new_url)
}

/// 给可信页面的常驻脚本配上光标处理:网页按命中元素报 CSS 光标,宿主据此
/// set_cursor(见 `host_cursor_update`);主窗口会盖掉网页自己设的光标,所以
/// 不上报的页面只能看到箭头。
///
/// - Todo 页面自带上报器(认 move / grab / resize),再追加通用脚本会互相
///   覆盖,光标闪烁。
/// - Todo 与 Git 提交详情的光标全由自己的 CSS 决定,不能带"全页 I 形"样式。
fn with_cursor_handling(id: usize, mut script: String) -> String {
    let own_css =
        id == crate::app::TODO_CONTENT_ID_OFFSET || id == crate::app::GIT_COMMIT_CONTENT_ID_OFFSET;
    if own_css {
        script = dozer_panel_preview::host_script::without_text_cursor(&script);
    }
    if id != crate::app::TODO_CONTENT_ID_OFFSET {
        script.push_str(dozer_panel_preview::host_script::cursor_report_script());
    }
    script
}

/// 要不要把 `next` 下发给平台。`prev == None` 恒为真(新建 / 导航后 / 缩放
/// 变化后都靠 `None` 强制下发一次)。
pub(crate) fn bounds_or_visibility_changed(
    prev: Option<&AppliedState>,
    next: &AppliedState,
) -> bool {
    prev.is_none_or(|prev| prev != next)
}

/// 逻辑坐标的四元组 → wry 矩形(位置与尺寸都用逻辑单位,由 wry 按窗口
/// 缩放因子换算)。
fn logical_rect(geometry: &[f64; 4]) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::LogicalPosition::new(geometry[0], geometry[1]).into(),
        size: wry::dpi::LogicalSize::new(geometry[2], geometry[3]).into(),
    }
}

pub(crate) fn sync_webview_pool(
    window: &winit::window::Window,
    pool: &mut std::collections::HashMap<usize, PoolEntry>,
    specs: Vec<(crate::preview::WebviewSpec, [f64; 4])>,
    allowed_files: std::sync::Arc<std::sync::Mutex<dozer_panel_preview::assets::AllowedFiles>>,
    review_snapshot: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    proxy: winit::event_loop::EventLoopProxy<Message>,
) -> PoolSyncOutcome {
    let mut outcome = PoolSyncOutcome::default();
    // CodeMirror editor host 在真正创建 WKWebView 之前 reserve；不足时先
    // 释放本池中 manager 指定的候选，再重试，避免编辑器 tab 累积把机器拖垮。
    let mut approved = Vec::with_capacity(specs.len());
    let mut manager = crate::preview::global_manager()
        .lock()
        .expect("preview resource manager lock");
    let mut keep = std::collections::HashSet::new();
    // 需要计入预算的 host 有两类:CodeMirror/JSON Tree 编辑 host(身份来自
    // `editor_binding`)与 T8 起的 PlantUML Rendered host(身份来自
    // `reserve` 的 `ReserveHint`,无编辑器绑定)。两者的 `(project, panel, tab)`
    // 只有一套用于 reserve/register/evict/回灌台账。
    let current_project = specs.iter().find_map(|(s, _)| {
        s.editor_binding
            .as_ref()
            .map(|b| b.project_id)
            .or_else(|| s.reserve.as_ref().map(|r| r.project_id))
    });
    for (spec, geometry) in specs {
        // 解析本条 spec 的预算身份与开销;不参与 reserve 的 host 直接放行。
        let budget = spec
            .editor_binding
            .as_ref()
            .map(|binding| {
                let bytes = std::fs::metadata(&binding.path)
                    .map(|m| m.len().saturating_mul(2).saturating_add(1024 * 1024))
                    .unwrap_or(1024 * 1024)
                    .min(manager.budgets().single_editor_bytes);
                (
                    (binding.project_id, binding.panel, binding.tab_id),
                    bytes,
                    true,
                    crate::preview::ViewerHostKind::Editor,
                )
            })
            .or_else(|| {
                spec.reserve.as_ref().map(|hint| {
                    (
                        hint.key(),
                        hint.cost.estimated_bytes,
                        hint.cost.heavy_webview,
                        hint.cost.kind,
                    )
                })
            });
        let Some((key, bytes, heavy, kind)) = budget else {
            approved.push((spec, geometry));
            continue;
        };
        let (project_id, panel, tab_id) = key;
        // T10:host 若在 `Reserving` 等待预算,携带其 loading 世代回灌调用方。
        let loading_generation = spec.loading_generation;
        keep.insert((panel, tab_id));
        if !manager.contains(key) {
            let reservation =
                manager.try_reserve(bytes, heavy, current_project.unwrap_or(project_id));
            if let crate::preview::Reservation::NeedEviction(keys) = reservation {
                for (project, panel, tab) in keys {
                    let marker = format!("proj={project}");
                    let panel_marker = format!("panel={}", crate::preview::panel_token(panel));
                    let tab_marker = format!("tab={tab}");
                    let ids: Vec<usize> = pool
                        .iter()
                        .filter(|(_, entry)| {
                            let url = &entry.loaded_url;
                            url.contains(&marker)
                                && url.contains(&panel_marker)
                                && url.contains(&tab_marker)
                        })
                        .map(|(id, _)| *id)
                        .collect();
                    for id in ids {
                        pool.remove(&id);
                        outcome.dropped.push(id);
                    }
                    manager.release((project, panel, tab));
                    outcome.evicted.push((project, panel, tab));
                }
            }
            if !matches!(
                manager.try_reserve(bytes, heavy, project_id),
                crate::preview::Reservation::Granted
            ) {
                dozer_core::log_warn!(
                    LOG,
                    project_id,
                    tab_id,
                    heavy,
                    "preview resource budget denied webview"
                );
                outcome.denied.push((key, loading_generation.unwrap_or(0)));
                continue;
            }
            manager.register(crate::preview::ViewerRegistration {
                project_id,
                panel,
                tab_id,
                estimated_bytes: bytes,
                heavy_webview: heavy,
                kind,
                active: spec.visible,
                dirty: false,
                has_recovery: false,
                saving: false,
                agent_writing: false,
                last_accessed: 0,
            });
            // T10:新 host 获批,回灌世代让 tab 从 `Reserving` 进入 `CreatingHost`。
            if let Some(generation) = loading_generation {
                outcome.granted.push((key, generation));
            }
        } else {
            manager.set_active(key, spec.visible);
            manager.touch(key);
        }
        approved.push((spec, geometry));
    }
    if let Some(project_id) = current_project {
        manager.prune_project(project_id, &keep);
    }
    // T8 bullet 8:资源诊断——按宿主种类报告驻留数与估算字节(成本估算,
    // 不含任何文件正文)。debug 级,面板过滤见 `dozer::module::runtime`。
    let diag = manager.diagnostics();
    dozer_core::log_debug!(
        LOG,
        resident_count = diag.resident_count,
        total_resident_bytes = diag.total_resident_bytes,
        heavy_webviews = diag.heavy_webviews,
        max_heavy_webviews = diag.max_heavy_webviews,
        plantuml_resident = diag
            .by_kind
            .iter()
            .find(|(k, _)| *k == crate::preview::ViewerHostKind::PlantUml)
            .map(|(_, n)| *n)
            .unwrap_or(0),
        by_kind = ?diag.by_kind,
        bytes_by_kind = ?diag.bytes_by_kind,
        "预览资源诊断"
    );
    drop(manager);
    let specs = approved;
    let desired_hosts: std::collections::HashMap<usize, (bool, &str)> = specs
        .iter()
        .map(|(spec, _)| (spec.id, (spec.editor_binding.is_some(), spec.url.as_str())))
        .collect();
    // 不在期望清单里的,以及换了 host 类型的(见 `can_reuse_webview`),都要丢掉。
    let removed_for_kind: Vec<usize> = pool
        .iter()
        .filter(|(id, entry)| {
            !desired_hosts.get(id).is_some_and(|(expects_editor, url)| {
                can_reuse_webview(&entry.loaded_url, url, *expects_editor)
            })
        })
        .map(|(id, _)| *id)
        .collect();
    for id in removed_for_kind {
        pool.remove(&id);
        outcome.dropped.push(id);
    }

    for (spec, geometry) in specs {
        match pool.get_mut(&spec.id) {
            Some(entry) => {
                let PoolEntry {
                    view,
                    loaded_url,
                    last_applied,
                } = entry;
                // 去重判断要同时看两个来源,缺一个都会闪:
                // - `view.url()`(webview 实际地址):网页内超链接让 webview
                //   自行导航后,这里才反映新地址。只信它会导致地址栏驱动
                //   的导航`load_url` 后、真提交前那几帧里 `view.url()`
                //   仍是旧值,每一帧都重发一次 `load_url`(反复重启导航,
                //   页面不停闪烁)。
                // - `loaded_url`(我们曾下达的命令地址):只信它会在网页内
                //   跳转完成后把已加载好的目标页误判成"要加载"再整页重载
                //   一次。`view.url()` 失败(罕见)时退回缓存的 `loaded_url`。
                // 合起来:只有**既没到过、也没下达过**这个地址时才真正加载,
                // 既挡住地址栏提交后的重复导航,又不打扰网页内跳转。
                // 合取顺序是有意的:先比我们自己的缓存(纯内存),
                // 只有它不一致时才值得走一次 AppKit 的 `view.url()`。
                if *loaded_url != spec.url {
                    let current = view.url().unwrap_or_else(|_| loaded_url.clone());
                    if current != spec.url {
                        if let Err(e) = view.load_url(&spec.url) {
                            dozer_core::log_warn!(LOG, "预览导航失败: {e}");
                        }
                        *loaded_url = spec.url.clone();
                        // 导航会重置 WKWebView 的 pageZoom,重建后把当前
                        // 全局 UI 缩放补回去,否则预览字号会跳回 100%。
                        let _ = view.zoom(byteui::theme::icon_size::scale() as f64);
                        // 新页面会重排,连同可见性一起强制下发一次。
                        *last_applied = None;
                    }
                }
                let next = AppliedState {
                    x: geometry[0],
                    y: geometry[1],
                    w: geometry[2],
                    h: geometry[3],
                    // park_offscreen 的宿主必须保持 `set_visible(true)`:它虽被
                    // 摆到窗口外不可见,但 WebKit 只在视图「非 hidden」时才跑
                    // rAF,一旦这里跟着 `spec.visible=false` 真隐藏,docx 等依赖
                    // rAF 的渲染器又会卡死(见 `WebviewSpec::park_offscreen`)。
                    visible: spec.visible || spec.park_offscreen,
                };
                if bounds_or_visibility_changed(last_applied.as_ref(), &next) {
                    let _ = view.set_bounds(logical_rect(&geometry));
                    let _ = view.set_visible(next.visible);
                    *last_applied = Some(next);
                }
            }
            None if crate::preview::WebviewTrust::of(&spec).is_application() => {
                // 应用面板(第三方/agent 生成的代码):走**单独的受限构建路径**,不装 `dozer://` 协议。
                if let Some(view) =
                    build_app_webview(window, &spec, logical_rect(&geometry), proxy.clone())
                {
                    let _ = view.zoom(byteui::theme::icon_size::scale() as f64);
                    pool.insert(
                        spec.id,
                        PoolEntry {
                            view,
                            loaded_url: spec.url.clone(),
                            last_applied: None,
                        },
                    );
                    outcome.dropped.push(spec.id);
                }
            }
            None => {
                // 信任类别:本分支只服务可信宿主(Editor/Preview/BuiltinPanel),
                // 应用走上面的受限路径。类型层保证"应用拿不到 dozer:// 协议"。
                let trust = crate::preview::WebviewTrust::of(&spec);
                debug_assert!(trust.allows_custom_protocol());
                let allowed = std::sync::Arc::clone(&allowed_files);
                let review_snapshot = std::sync::Arc::clone(&review_snapshot);
                let root = crate::assets::assets_root();
                let ipc_proxy = proxy.clone();
                let webview_id = spec.id;
                let editor_binding = spec.editor_binding.clone();
                // 该 webview 归属的共享宿主 Surface 身份(固定单槽面板,目前仅
                // Usage)。IPC 回传时带上它,由 `App::update` 经 Surface 路由层
                // 校验归属——旧代数的在途事件被拒。
                let surface = spec.surface;
                let ipc_context = dozer_panel_preview::host_ipc::IpcContext::new(
                    webview_id,
                    &spec.url,
                    editor_binding.clone(),
                );
                // 常驻注入脚本:焦点/拖拽/缩放三件套 + 文本编辑 + ⌘F,逐字来自
                // `dozer-panel-preview::host_script`(搬迁前后由同一份黄金钉住)。
                // 只服务可信预览;浏览器面板的网页是不可信内容,走 `browser_native`(bytehost `WebPool`),
                // 不在这里建、也不注入任何脚本。
                let mut script = dozer_panel_preview::host_script::preview_host_script(
                    dozer_panel_preview::host_script::HostScriptOptions {
                        text_editing: ipc_context.kind.wants_text_editing(),
                        flyfish: ipc_context.kind
                            == dozer_panel_preview::host_ipc::WebviewKind::Flyfish,
                    },
                );
                script = with_cursor_handling(spec.id, script);
                let builder = wry::WebViewBuilder::new()
                    .with_url(&spec.url)
                    .with_bounds(logical_rect(&geometry))
                    // 同更新路径:park_offscreen 的宿主虽然被摆到窗口外,也必须
                    // 以 visible 创建,保证 WebKit 跑 rAF(见 `WebviewSpec::park_offscreen`)。
                    .with_visible(spec.visible || spec.park_offscreen)
                    // 关掉 macOS 的链接预览 force-click/long-press peek 浮层。
                    // (这只影响长按/重压预览,不影响普通单击跳转;普通单击
                    // 跳转真正缺的那块是下方的 `on_page_load`/`new_window_req`
                    // 回报钩子。)
                    .with_allow_link_preview(false)
                    // 子 webview 上的 mousedown winit 收不到,这里注入 JS
                    // 在捕获阶段监听 mousedown,经 IPC 通知宿主调 view.focus()
                    // 让 WKWebView 成为 first responder(否则 ⌘C 选区复制
                    // 走不通:WKWebView 不是 first responder 时 keyDown 不到它)。
                    // 顺带监听 mouseup:页签拖拽拖进 webview 后在这里松开,
                    // winit 收不到 `Released`,靠这条 IPC 结束拖拽
                    // (`WebViewMouseUp`)。
                    .with_initialization_script(script)
                    .with_ipc_handler(move |_req| {
                        use dozer_panel_preview::host_ipc::IpcMessage;
                        // 网页上报"它想要的鼠标光标"(见 `host_cursor_update`):
                        // 只记下来,事件环下一次刷新光标时按它设;不走消息分派。
                        // 预览池里的编辑器/JSON/表格/Markdown 页面都走这条通道。
                        if let Some(name) = _req
                            .body()
                            .as_str()
                            .strip_prefix(r#"{"kind":"cursor","value":""#)
                            .and_then(|rest| rest.strip_suffix(r#""}"#))
                        {
                            crate::platform::window_events::WEB_CURSOR_CODE.store(
                                crate::platform::window_events::web_cursor_code(name),
                                std::sync::atomic::Ordering::Relaxed,
                            );
                            let _ = ipc_proxy.send_event(Message::Noop);
                            return;
                        }
                        // 解析 + 归属校验都在库侧(`classify_ipc`),产品只把结论
                        // 翻译成消息。浏览器标题回报与免解析的页内命令不属于预览
                        // 面板,但共用这段闭包,所以也一并在这里转。
                        let message = match dozer_panel_preview::host_ipc::classify_ipc(
                            &ipc_context,
                            _req.body().as_str(),
                        ) {
                            IpcMessage::MouseUp => Message::WebViewMouseUp,
                            IpcMessage::ZoomIn => Message::ZoomIn,
                            IpcMessage::ZoomOut => Message::ZoomOut,
                            IpcMessage::ZoomReset => Message::ZoomReset,
                            IpcMessage::Focus => Message::WebViewFocused,
                            // Flyfish host 没有页面搜索框,⌘F 直接进 Dozer 的 Find
                            // 状态机;后面的查询/跳转仍走 Flyfish 搜索 API。
                            IpcMessage::FindPreview => {
                                let Some(binding) = ipc_context.host_binding.as_ref() else {
                                    return;
                                };
                                Message::Preview(
                                    binding.panel.into(),
                                    dozer_panel_preview::Message::FindOpen,
                                )
                            }
                            // ⌘F 页内查找的原生副作用(设 first responder / 调
                            // WKWebView `findString:`)都要落到持有 webview 句柄的
                            // 事件环里,所以带 webview id 送回主循环,由 `dispatch`
                            // 在池里找回句柄执行(同 `WebViewFocused`/`BrowserNav`)。
                            IpcMessage::FindPage => Message::WebViewFindFocus(webview_id),
                            IpcMessage::FindNative => Message::WebViewFindNative(webview_id),
                            // ⌘V:页面无权读剪贴板,宿主读文本后回灌
                            // `window.__dozerPaste`(同 find_page 找回句柄)。
                            IpcMessage::PasteRequest => Message::WebViewPasteRequest(webview_id),
                            // 预览 webview 不上报标题(浏览器页面不在这里,没有脚本也没有 IPC);收到就丢弃。
                            IpcMessage::BrowserTitle { .. } => return,
                            IpcMessage::Host(event) => Message::Host(*event),
                            // 固定单槽面板(usage/codehealth/todo/group-chat)不是
                            // CodeMirror/JSON/Flyfish 家族,按固定 webview id 识别,
                            // 由共享宿主 Surface 显式校验归属。它们不在库的分类范围
                            // 内,信封落到这里再按 id 分派。
                            IpcMessage::FocusedEnvelope => {
                                let body = _req.body().as_str();
                                if webview_id == crate::app::USAGE_CONTENT_ID_OFFSET {
                                    match crate::extensions::usage::parse_usage_event(body) {
                                        Ok(event) => Message::UsageContentWebviewEvent(event, surface),
                                        Err(error) => {
                                            dozer_core::log_warn!(LOG, %error, "无法解析 usage-content IPC");
                                            return;
                                        }
                                    }
                                } else if webview_id == crate::app::CODEHEALTH_CONTENT_ID_OFFSET {
                                    match crate::extensions::codehealth::parse_codehealth_event(body) {
                                        Ok(event) => Message::CodeHealthContentWebviewEvent(event, surface),
                                        Err(error) => {
                                            dozer_core::log_warn!(LOG, %error, "无法解析 codehealth-content IPC");
                                            return;
                                        }
                                    }
                                } else if webview_id == crate::app::GIT_COMMIT_CONTENT_ID_OFFSET {
                                    match crate::extensions::git_log::parse_git_commit_event(body) {
                                        Ok(event) => Message::GitCommitContentWebviewEvent(event, surface),
                                        Err(error) => {
                                            dozer_core::log_warn!(LOG, %error, "无法解析 git-commit-content IPC");
                                            return;
                                        }
                                    }
                                } else if webview_id == crate::app::TODO_CONTENT_ID_OFFSET {
                                    match crate::extensions::todo::parse_todo_event(body) {
                                        Ok(event) => Message::TodoContentWebviewEvent(event),
                                        Err(error) => {
                                            dozer_core::log_warn!(LOG, %error, "无法解析 todo-content IPC");
                                            return;
                                        }
                                    }
                                } else if webview_id == crate::app::MEMORY_CONTENT_ID_OFFSET {
                                    match dozer_panel_project::memory_web::parse_event(body) {
                                        Ok(event) => Message::MemoryContentWebviewEvent(event),
                                        Err(error) => {
                                            dozer_core::log_warn!(LOG, %error, "无法解析 memory-content IPC");
                                            return;
                                        }
                                    }
                                } else if webview_id == crate::app::GROUP_CHAT_CONTENT_ID_OFFSET {
                                    match crate::extensions::group_chat::parse_group_chat_event(body) {
                                        Ok(event) => Message::GroupChatContentWebviewEvent(event),
                                        Err(error) => {
                                            dozer_core::log_warn!(LOG, %error, "无法解析 group-chat-content IPC");
                                            return;
                                        }
                                    }
                                } else {
                                    Message::WebViewFocused
                                }
                            }
                            IpcMessage::Rejected(rejection) => {
                                dozer_core::log_warn!(LOG, %rejection, "丢弃预览 host IPC");
                                return;
                            }
                        };
                        let _ = ipc_proxy.send_event(message);
                    });
                // `dozer://` 自定义协议只对可信宿主安装(trust 派生,不散落判断;
                // 应用在 `build_app_webview` 里从不安装)。
                debug_assert!(trust.allows_custom_protocol());
                let built = builder
                    .with_custom_protocol("dozer".into(), move |_id, request| {
                        let allowed = allowed.lock().expect("allowed_files 锁");
                        let review_data = review_snapshot.lock().expect("review snapshot 锁");
                        let reply = crate::assets::handle_protocol(
                            &root,
                            &allowed,
                            review_data.as_deref(),
                            &request.uri().to_string(),
                        );
                        wry::http::Response::builder()
                            .status(reply.status)
                            .header("Content-Type", reply.mime)
                            .body(std::borrow::Cow::Owned(reply.body))
                            .expect("构造协议应答")
                    })
                    .build_as_child(window);
                match built {
                    Ok(view) => {
                        // 新 webview 按当前全局 UI 缩放初始化,使预览字号
                        // 跟着 ⌘/Ctrl +/- 一起缩放(`WebView::zoom` 在
                        // macOS 11+ 走 WKWebView 的 pageZoom)。
                        let _ = view.zoom(byteui::theme::icon_size::scale() as f64);
                        pool.insert(
                            spec.id,
                            PoolEntry {
                                view,
                                loaded_url: spec.url.clone(),
                                last_applied: None,
                            },
                        );
                        // 新建即"本槽的原生实例被替换":单固定槽面板据此开新代数。
                        outcome.dropped.push(spec.id);
                    }
                    Err(e) => dozer_core::log_error!(LOG, "创建预览 webview 失败: {e}"),
                }
            }
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    /// 空 `.json` 先按树视图建 webview,读盘后换成代码编辑器;IPC 处理器按旧类型
    /// 解析,保存请求会被整条丢掉。类型变了必须重建。
    #[test]
    fn a_pooled_webview_is_rebuilt_when_the_host_kind_changes() {
        let json = "dozer://json-editor/index.html?tab=1";
        let editor = "dozer://editor/index.html?tab=1";
        let grid = "dozer://tabular/index.html?tab=1";
        let flyfish = "dozer://flyfish/index.html?tab=1";
        for (from, to) in [
            (json, editor),
            (editor, json),
            (grid, editor),
            (editor, grid),
        ] {
            assert!(!super::can_reuse_webview(from, to, true), "{from} -> {to}");
        }
        assert!(!super::can_reuse_webview(flyfish, editor, true));
        assert!(!super::can_reuse_webview(editor, flyfish, false));
        // 同一类型只是换了地址:照旧只导航。
        assert!(super::can_reuse_webview(
            editor,
            "dozer://editor/index.html?tab=1&r=2",
            true
        ));
        assert!(super::can_reuse_webview(flyfish, flyfish, false));
    }

    #[test]
    fn cursor_is_reported_by_every_trusted_page_without_its_own_reporter() {
        let report = dozer_panel_preview::host_script::cursor_report_script();
        let base = || {
            dozer_panel_preview::host_script::preview_host_script(
                dozer_panel_preview::host_script::HostScriptOptions {
                    text_editing: true,
                    flyfish: false,
                },
            )
        };
        let commit = super::with_cursor_handling(crate::app::GIT_COMMIT_CONTENT_ID_OFFSET, base());
        assert!(commit.contains(report), "提交详情页要上报光标");
        assert!(!commit.contains("cursor:text!important"));
        let todo = super::with_cursor_handling(crate::app::TODO_CONTENT_ID_OFFSET, base());
        assert!(!todo.contains(report), "Todo 页自带上报器");
        let other = super::with_cursor_handling(1, base());
        assert!(other.contains(report) && other.contains("cursor:text!important"));
    }

    use super::{AppliedState, bounds_or_visibility_changed};

    fn state(x: f64, y: f64, w: f64, h: f64, visible: bool) -> AppliedState {
        AppliedState {
            x,
            y,
            w,
            h,
            visible,
        }
    }

    #[test]
    fn unchanged_applied_state_is_not_reapplied() {
        let s = state(10.0, 20.0, 300.0, 200.0, true);
        assert!(!bounds_or_visibility_changed(Some(&s), &s));
    }

    #[test]
    fn moved_bounds_are_reapplied() {
        let prev = state(10.0, 20.0, 300.0, 200.0, true);
        let next = state(11.0, 20.0, 300.0, 200.0, true);
        assert!(bounds_or_visibility_changed(Some(&prev), &next));
        // 尺寸变化同样要重发。
        let resized = state(10.0, 20.0, 300.0, 201.0, true);
        assert!(bounds_or_visibility_changed(Some(&prev), &resized));
    }

    #[test]
    fn visibility_flip_is_reapplied() {
        let prev = state(10.0, 20.0, 300.0, 200.0, true);
        let next = state(10.0, 20.0, 300.0, 200.0, false);
        assert!(bounds_or_visibility_changed(Some(&prev), &next));
    }

    #[test]
    fn first_application_always_applies() {
        let next = state(0.0, 0.0, 0.0, 0.0, false);
        assert!(bounds_or_visibility_changed(None, &next));
    }
}
