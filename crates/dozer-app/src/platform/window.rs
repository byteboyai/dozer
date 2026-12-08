//! macOS 专有窗口平台胶水:原生交通灯垂直居中 + 顶栏原生拖窗守卫。

dozer_core::scope!(LOG, module, "platform");

#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
struct TrafficLightHome {
    parent: usize,
    frame: objc2_foundation::NSRect,
    content_frame: objc2_foundation::NSRect,
}

#[cfg(target_os = "macos")]
thread_local! {
    static TRAFFIC_LIGHT_HOME: std::cell::RefCell<Option<[TrafficLightHome; 3]>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "macos")]
fn window_buttons(
    window: &objc2_app_kit::NSWindow,
) -> [Option<objc2::rc::Retained<objc2_app_kit::NSButton>>; 3] {
    use objc2_app_kit::NSWindowButton;

    [
        window.standardWindowButton(NSWindowButton::CloseButton),
        window.standardWindowButton(NSWindowButton::MiniaturizeButton),
        window.standardWindowButton(NSWindowButton::ZoomButton),
    ]
}

/// 原生全屏不绘制标题栏，标准交通灯也会随标题栏一起移出窗口。进入全屏前
/// 保存按钮在内容视图中的等价位置；全屏完成后把同一组原生按钮临时挂到内容
/// 视图。这样外观、hover 和点击行为仍完全由 AppKit 提供，而位置与普通窗口
/// 中一致。退出全屏时再把按钮交还原来的标题栏父视图。
#[cfg(target_os = "macos")]
fn save_traffic_light_home(content: &objc2_app_kit::NSView) {
    let Some(window) = content.window() else {
        return;
    };
    let buttons = window_buttons(&window);

    TRAFFIC_LIGHT_HOME.with(|saved| {
        let mut saved = saved.borrow_mut();
        if saved.is_some() {
            return;
        }
        *saved = Some(std::array::from_fn(|index| {
            let button = buttons[index].as_ref().expect("standard window button");
            let parent = unsafe { button.superview() }.expect("window button superview");
            TrafficLightHome {
                parent: std::ptr::from_ref(&*parent) as usize,
                frame: button.frame(),
                content_frame: content.convertRect_fromView(button.frame(), Some(&parent)),
            }
        }));
    });
}

#[cfg(target_os = "macos")]
fn move_traffic_lights_to_content(content: &objc2_app_kit::NSView) {
    save_traffic_light_home(content);
    let Some(window) = content.window() else {
        return;
    };
    let buttons = window_buttons(&window);

    TRAFFIC_LIGHT_HOME.with(|saved| {
        let saved = saved.borrow();
        let homes = saved.as_ref().expect("traffic light homes initialized");
        for (button, home) in buttons.into_iter().zip(homes) {
            let Some(button) = button else { continue };
            button.removeFromSuperview();
            content.addSubview(&button);
            button.setFrame(home.content_frame);
            button.setHidden(false);
        }
    });
}

#[cfg(target_os = "macos")]
fn restore_traffic_lights(content: &objc2_app_kit::NSView) {
    let Some(window) = content.window() else {
        return;
    };
    let buttons = window_buttons(&window);

    TRAFFIC_LIGHT_HOME.with(|saved| {
        let Some(homes) = saved.borrow_mut().take() else {
            return;
        };
        for (button, home) in buttons.into_iter().zip(homes) {
            let Some(button) = button else { continue };
            // SAFETY: the saved parent is the button's original titlebar view. It
            // belongs to the same live NSWindow and is retained by that hierarchy
            // throughout the native fullscreen transition.
            let parent = unsafe { &*(home.parent as *const objc2_app_kit::NSView) };
            button.removeFromSuperview();
            parent.addSubview(&button);
            button.setFrame(home.frame);
            button.setHidden(false);
        }
    });
}

/// 在 AppKit 的全屏生命周期边界搬移/还原交通灯。只靠 `Resized` 不可靠：
/// 最后一次 resize 可能发生在 AppKit 把标题栏隐藏之前。
#[cfg(target_os = "macos")]
pub(crate) fn install_fullscreen_traffic_light_guard(window: &winit::window::Window) {
    use block2::RcBlock;
    use objc2_app_kit::{
        NSWindowDidEnterFullScreenNotification, NSWindowDidExitFullScreenNotification,
        NSWindowWillEnterFullScreenNotification, NSWindowWillExitFullScreenNotification,
    };
    use objc2_foundation::{NSNotificationCenter, NSOperationQueue};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(ah) = handle.as_raw() else {
        return;
    };
    let content_ptr = ah.ns_view.as_ptr() as usize;
    let content: &objc2_app_kit::NSView =
        unsafe { &*(content_ptr as *const objc2_app_kit::NSView) };
    let Some(ns_window) = content.window() else {
        return;
    };
    let center = NSNotificationCenter::defaultCenter();
    let queue = NSOperationQueue::mainQueue();

    let install = |name, action: u8| {
        let block = RcBlock::new(move |_| {
            // SAFETY: observer is scoped to the process lifetime and the main app
            // window/content view outlives it. AppKit delivers these notifications
            // on the main thread.
            let content = unsafe { &*(content_ptr as *const objc2_app_kit::NSView) };
            match action {
                0 => save_traffic_light_home(content),
                1 => move_traffic_lights_to_content(content),
                _ => restore_traffic_lights(content),
            }
        });
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(name),
                Some(&ns_window),
                Some(&queue),
                &block,
            )
        };
        // The main window lives for the whole process. Keeping the observer for
        // that same lifetime avoids a second owner solely for teardown bookkeeping.
        std::mem::forget(observer);
    };

    install(unsafe { NSWindowWillEnterFullScreenNotification }, 0);
    install(unsafe { NSWindowDidEnterFullScreenNotification }, 1);
    install(unsafe { NSWindowWillExitFullScreenNotification }, 2);
    install(unsafe { NSWindowDidExitFullScreenNotification }, 2);
}

/// macOS 专有：把原生红黄绿交通灯在垂直方向居中到 app 自己画的 `top_bar`
/// （默认 40pt 高）中部，而不是系统默认的 28pt 标题栏中部。去掉原生标题栏
/// 后系统仍按 28pt 旧基准排版交通灯，导致它们贴着顶栏上沿、与 40pt 顶栏里
/// 的 Dozer 字标/页签不对齐。差额对半即把三个灯整体下移、落入顶栏正中。
///
/// 放在 `WindowEvent::Resized`（含首屏显隐、全屏进出、拖拽缩放）里重设。
/// 目标 y 直接由按钮父视图的当前 bounds 计算，不缓存首次看到的 frame：窗口
/// 从最大化恢复时，`Resized` 可能早于 AppKit 对标题栏按钮的重新布局；若在这
/// 个时机把旧 frame 记成普通窗口基线，之后会再下移一次，交通灯便会永久偏低。
/// 父视图 bounds 是当前窗口状态的绝对几何，因而不依赖事件先后且重复调用幂等。
/// 仅在 `target_os = "macos"` 编译——其它平台无原生交通灯可摆。
fn traffic_light_origin_y(
    bounds_origin_y: f64,
    bounds_height: f64,
    button_height: f64,
    top_bar_height: f64,
    flipped: bool,
) -> f64 {
    if flipped {
        bounds_origin_y + (top_bar_height - button_height) / 2.0
    } else {
        bounds_origin_y + bounds_height - (top_bar_height + button_height) / 2.0
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn center_traffic_lights(window: &winit::window::Window) {
    use objc2_app_kit::{NSView, NSWindowButton};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(ah) = handle.as_raw() else {
        return;
    };
    // 安全：窗口由 winit 主线程持有且已建好；`ns_view` 是已安装进窗口的
    // 合法 NSView 指针。只借只读引用去读/改交通灯按钮的 frame，不持有/
    // 释放 NSView 或 NSWindow。
    let ns_view: &NSView = unsafe { &*(ah.ns_view.as_ptr() as *mut NSView) };
    let Some(ns_window) = ns_view.window() else {
        return;
    };

    let buttons = [
        ns_window.standardWindowButton(NSWindowButton::CloseButton),
        ns_window.standardWindowButton(NSWindowButton::MiniaturizeButton),
        ns_window.standardWindowButton(NSWindowButton::ZoomButton),
    ];

    for btn in buttons.into_iter() {
        let Some(btn) = btn else { continue };
        let Some(superview) = (unsafe { btn.superview() }) else {
            continue;
        };
        let frame = btn.frame();
        let bounds = superview.bounds();
        let mut origin = frame.origin;
        origin.y = traffic_light_origin_y(
            bounds.origin.y,
            bounds.size.height,
            frame.size.height,
            byteui::theme::geometry::top_bar_height() as f64,
            superview.isFlipped(),
        );
        btn.setFrameOrigin(origin);
    }
}

/// macOS 专有：内容视图当前帧是否悬停在某个可交互 iced 控件上——由
/// `RedrawRequested` 里算出的 `mouse_interaction`（`!= None` 即悬停中）
/// 每帧刷新，`install_topbar_drag_guard` 装的方法覆写读它决定是否放行原生
/// 拖窗。只在 macOS 下用到，其它平台不编译。
#[cfg(target_os = "macos")]
pub(crate) static TOPBAR_CONTROL_HOVERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// macOS 专有：给窗口内容 NSView 挂一个 `mouseDownCanMoveWindow` 覆写。
///
/// 根因：`with_titlebar_transparent`+`with_fullsize_content_view` 保留了
/// 原生标题栏固定 ~28pt 高的拖窗行为——落在这条带内的按下事件，无论下面画
/// 的是什么，AppKit 都当"标题栏背景"处理，直接原生拖窗，这一步发生在事件
/// 送到 iced 之前，`Button`/`MouseArea` 换成谁都挡不住（已用独立测试实例
/// 实测确认：拖起点在项目页签上，松手时整个窗口被拖走）。项目页签紧贴顶栏
/// 底部又几乎顶到顶栏顶（见 `top_bar_height`/`project_tab_item` 的
/// `tab_h`），因此大半个页签的可点区域落在这条 28pt 带以内。
///
/// 覆写后：当前帧鼠标悬停在任何可交互控件上（`TOPBAR_CONTROL_HOVERED`）
/// 时返回 `NO`，按下事件正常交给 iced（选中/拖拽换位照常）；悬停在真正
/// 空白顶栏时保持默认 `YES`，原生拖窗照常——这正是用户要的"没有 tab 组件
/// 的地方长按用以拖动整个窗口"。只把方法加到 winit 内容视图**自己的**
/// 运行时类上（`class_addMethod` 对已注册类添加全新 selector，不覆盖
/// `NSView` 本身继承来的实现），不影响其它 NSView 实例。
#[cfg(target_os = "macos")]
pub(crate) fn install_topbar_drag_guard(window: &winit::window::Window) {
    use objc2::encode::Encode;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::{ffi, sel};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(ah) = handle.as_raw() else {
        return;
    };
    // 安全：同 `center_traffic_lights`——`ns_view` 是已装进窗口的合法指针，
    // 这里只借它的运行时类指针去挂方法，不持有/释放该对象。
    let ns_view: &AnyObject = unsafe { &*(ah.ns_view.as_ptr() as *mut AnyObject) };
    let class: &AnyClass = ns_view.class();

    unsafe extern "C-unwind" fn mouse_down_can_move_window(_this: &AnyObject, _cmd: Sel) -> Bool {
        let hovered = TOPBAR_CONTROL_HOVERED.load(std::sync::atomic::Ordering::Relaxed);
        Bool::new(!hovered)
    }

    // `-(BOOL)mouseDownCanMoveWindow` 无额外参数，类型串只有返回值+self+_cmd
    // 三段，手写与 objc2 内部生成的格式一致（`Encoding` 的 `Display` 即
    // Objective-C runtime 类型编码字符）。
    let types = std::ffi::CString::new(format!(
        "{}{}{}",
        Bool::ENCODING,
        <*mut AnyObject>::ENCODING,
        Sel::ENCODING
    ))
    .expect("type encoding 不含 NUL");
    let imp: Imp = unsafe {
        core::mem::transmute::<unsafe extern "C-unwind" fn(&AnyObject, Sel) -> Bool, Imp>(
            mouse_down_can_move_window,
        )
    };
    let added = unsafe {
        ffi::class_addMethod(
            class as *const AnyClass as *mut AnyClass,
            sel!(mouseDownCanMoveWindow),
            imp,
            types.as_ptr(),
        )
    };
    if !added.as_bool() {
        dozer_core::log_warn!(
            LOG,
            "挂 mouseDownCanMoveWindow 覆写失败(selector 可能已存在于该类)"
        );
    }
}

#[cfg(target_os = "macos")]
static QUIT_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 取走一次待处理的退出请求(见 [`install_terminate_guard`])。
#[cfg(target_os = "macos")]
pub(crate) fn take_quit_requested() -> bool {
    QUIT_REQUESTED.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// macOS 专有:把 `-[NSApplication terminate:]` 改成"只记一个退出请求"。
///
/// 根因:`CefRuntime::pump` 在 winit 事件处理器里跑,Chromium 在其中把 ⌘Q 交给
/// 主菜单,`terminate:` 同步触发 winit 的 `applicationWillTerminate`,重入事件
/// 处理器而 abort——`exiting` 没跑,CEF 的 cookie 没落盘。改为记标志后由
/// `about_to_wait` 调 `event_loop.exit()`,走正常的 `exiting` 关闭顺序。
/// Dock「退出」与系统注销同样经 `terminate:`,也走这条路径。
#[cfg(target_os = "macos")]
pub(crate) fn install_terminate_guard() {
    use objc2::MainThreadMarker;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::NSApplication;

    let Some(mtm) = MainThreadMarker::new() else {
        dozer_core::log_warn!(LOG, "不在主线程,未接管 terminate:");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let object: &AnyObject = app.as_ref();
    replace_terminate(object.class());
}

#[cfg(target_os = "macos")]
fn replace_terminate(class: &objc2::runtime::AnyClass) {
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{ffi, sel};

    unsafe extern "C-unwind" fn terminate(_this: &AnyObject, _cmd: Sel, _sender: *mut AnyObject) {
        QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    // SAFETY: 函数签名与类型串 `v@:@`(`-(void)terminate:(id)sender`)一致。
    // `class_replaceMethod` 在该类已有或仅从父类继承该方法时都生效。
    unsafe {
        let imp: Imp = core::mem::transmute::<
            unsafe extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject),
            Imp,
        >(terminate);
        ffi::class_replaceMethod(
            class as *const AnyClass as *mut AnyClass,
            sel!(terminate:),
            imp,
            c"v@:@".as_ptr(),
        );
    }
}

#[cfg(target_os = "macos")]
static HANDLING_SEND_EVENT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "macos")]
type SendEvent = unsafe extern "C-unwind" fn(
    &objc2::runtime::AnyObject,
    objc2::runtime::Sel,
    *mut objc2::runtime::AnyObject,
);

#[cfg(target_os = "macos")]
static ORIGINAL_SEND_EVENT: std::sync::OnceLock<SendEvent> = std::sync::OnceLock::new();

/// macOS 专有:让 `NSApplication` 满足 CEF 的 `CefAppProtocol`。
///
/// Chromium 会向 `NSApp` 发 `isHandlingSendEvent`;winit 用的是原生
/// `NSApplication`,没有这个方法时,⌘Q 后 CEF 关闭阶段抛 unrecognized selector
/// 而崩溃。补两个访问器,并在 `sendEvent:` 执行期间置位。包在 winit 已有的
/// `sendEvent:` 覆写外面,所以要在事件循环启动之后、CEF 初始化之前安装。
#[cfg(target_os = "macos")]
pub(crate) fn install_cef_app_protocol() {
    use objc2::MainThreadMarker;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::NSApplication;

    let Some(mtm) = MainThreadMarker::new() else {
        dozer_core::log_warn!(LOG, "不在主线程,未安装 CefAppProtocol");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let object: &AnyObject = app.as_ref();
    add_cef_app_protocol(object.class());
}

#[cfg(target_os = "macos")]
fn add_cef_app_protocol(class: &objc2::runtime::AnyClass) {
    use objc2::encode::Encode;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::{ffi, sel};
    use std::sync::atomic::Ordering;

    unsafe extern "C-unwind" fn is_handling(_this: &AnyObject, _cmd: Sel) -> Bool {
        Bool::new(HANDLING_SEND_EVENT.load(Ordering::Relaxed))
    }
    unsafe extern "C-unwind" fn set_handling(_this: &AnyObject, _cmd: Sel, value: Bool) {
        HANDLING_SEND_EVENT.store(value.as_bool(), Ordering::Relaxed);
    }
    unsafe extern "C-unwind" fn send_event(this: &AnyObject, cmd: Sel, event: *mut AnyObject) {
        // 嵌套的事件循环会重入这里,退出时恢复原值而不是清零。
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                HANDLING_SEND_EVENT.store(self.0, Ordering::Relaxed);
            }
        }
        let _restore = Restore(HANDLING_SEND_EVENT.swap(true, Ordering::Relaxed));
        if let Some(original) = ORIGINAL_SEND_EVENT.get() {
            // SAFETY: 原样转发给被替换掉的实现。
            unsafe { original(this, cmd, event) }
        }
    }

    let Some(method) = class.instance_method(sel!(sendEvent:)) else {
        dozer_core::log_warn!(LOG, "该类没有 sendEvent:,未安装 CefAppProtocol");
        return;
    };
    // SAFETY: `sendEvent:` 的签名就是 `SendEvent`。
    let original = unsafe { core::mem::transmute::<Imp, SendEvent>(method.implementation()) };
    if ORIGINAL_SEND_EVENT.set(original).is_err() {
        return;
    }

    let get_types = std::ffi::CString::new(format!(
        "{}{}{}",
        Bool::ENCODING,
        <*mut AnyObject>::ENCODING,
        Sel::ENCODING
    ))
    .expect("type encoding 不含 NUL");
    let set_types = std::ffi::CString::new(format!(
        "v{}{}{}",
        <*mut AnyObject>::ENCODING,
        Sel::ENCODING,
        Bool::ENCODING
    ))
    .expect("type encoding 不含 NUL");
    let class = class as *const AnyClass as *mut AnyClass;
    // SAFETY: 三个函数的签名分别与各自的类型串一致。
    unsafe {
        ffi::class_addMethod(
            class,
            sel!(isHandlingSendEvent),
            core::mem::transmute::<unsafe extern "C-unwind" fn(&AnyObject, Sel) -> Bool, Imp>(
                is_handling,
            ),
            get_types.as_ptr(),
        );
        ffi::class_addMethod(
            class,
            sel!(setHandlingSendEvent:),
            core::mem::transmute::<unsafe extern "C-unwind" fn(&AnyObject, Sel, Bool), Imp>(
                set_handling,
            ),
            set_types.as_ptr(),
        );
        ffi::class_replaceMethod(
            class,
            sel!(sendEvent:),
            core::mem::transmute::<SendEvent, Imp>(send_event),
            c"v@:@".as_ptr(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::traffic_light_origin_y;

    #[cfg(target_os = "macos")]
    #[test]
    fn replaced_terminate_only_records_a_quit_request() {
        use objc2::rc::Retained;
        use objc2::runtime::{AnyObject, ClassBuilder};
        use objc2::{class, msg_send};

        let class = ClassBuilder::new(c"DozerTerminateProbe", class!(NSObject))
            .expect("probe class")
            .register();
        super::replace_terminate(class);
        let probe: Retained<AnyObject> = unsafe { msg_send![class, new] };

        assert!(!super::take_quit_requested());
        let sender: *mut AnyObject = std::ptr::null_mut();
        let _: () = unsafe { msg_send![&*probe, terminate: sender] };
        assert!(super::take_quit_requested());
        assert!(!super::take_quit_requested());
    }

    #[test]
    fn traffic_light_y_uses_current_unflipped_parent_bounds() {
        assert_eq!(traffic_light_origin_y(0.0, 28.0, 16.0, 40.0, false), 0.0);
        assert_eq!(traffic_light_origin_y(4.0, 32.0, 16.0, 40.0, false), 8.0);
    }

    #[test]
    fn traffic_light_y_supports_flipped_parent_coordinates() {
        assert_eq!(traffic_light_origin_y(3.0, 28.0, 16.0, 40.0, true), 15.0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cef_app_protocol_flags_only_while_send_event_runs() {
        use objc2::rc::Retained;
        use objc2::runtime::{AnyObject, Bool, ClassBuilder, Sel};
        use objc2::{class, msg_send, sel};
        use std::sync::atomic::{AtomicBool, Ordering};

        static SEEN_INSIDE: AtomicBool = AtomicBool::new(false);
        extern "C-unwind" fn original(this: &AnyObject, _cmd: Sel, _event: *mut AnyObject) {
            let handling: Bool = unsafe { msg_send![this, isHandlingSendEvent] };
            SEEN_INSIDE.store(handling.as_bool(), Ordering::Relaxed);
        }

        let mut builder =
            ClassBuilder::new(c"DozerCefAppProbe", class!(NSObject)).expect("probe class");
        unsafe {
            builder.add_method(sel!(sendEvent:), original as extern "C-unwind" fn(_, _, _));
        }
        let class = builder.register();
        super::add_cef_app_protocol(class);
        let probe: Retained<AnyObject> = unsafe { msg_send![class, new] };
        let handling = || -> bool {
            let value: Bool = unsafe { msg_send![&*probe, isHandlingSendEvent] };
            value.as_bool()
        };

        assert!(!handling());
        let event: *mut AnyObject = std::ptr::null_mut();
        let _: () = unsafe { msg_send![&*probe, sendEvent: event] };
        assert!(SEEN_INSIDE.load(Ordering::Relaxed));
        assert!(!handling());

        let _: () = unsafe { msg_send![&*probe, setHandlingSendEvent: Bool::YES] };
        assert!(handling());
        let _: () = unsafe { msg_send![&*probe, setHandlingSendEvent: Bool::NO] };
    }
}
