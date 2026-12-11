//! Ctrl + `=`/`+`/`-`/`1` 全局界面缩放,在**焦点落在浏览器网页**时的兜底。
//!
//! 为什么需要:焦点在子 webview(wry 的浏览器池、CEF)上时,keyDown 直接进了 webview,到不了 winit,
//! `window_events` 里那条缩放拦截就收不到。预览 / 应用 webview 靠注入脚本把按键回传,但浏览器面板装的是
//! 不可信网页,不允许注入脚本、自定义协议和 IPC(`browser_native` 里有测试钉住),所以只能在原生层拦。
//!
//! 做法:一个 AppKit 本地事件监视器(在事件派发给任何 view 之前运行,所以 wry 把 `performKeyEquivalent:`
//! 覆盖成恒返回 `NO`、CEF 自己处理按键都不影响)。只在 first responder 是**窗口 contentView 之外的子 view**
//! (即某个 webview)时生效;焦点在 winit 自己的 view 上时不碰,继续走 `window_events` 那条原路径。
//! 命中就吞掉事件(页面收不到,和预览 webview 的 `preventDefault` 一致),只发一次缩放动作。

/// 缩放动作,与 `Message::ZoomIn/ZoomOut/ZoomReset` 一一对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomAction {
    In,
    Out,
    Reset,
}

/// 判断一次按键是不是缩放快捷键。`chars` 是 `charactersIgnoringModifiers`(它只忽略 Shift 以外的修饰键,
/// 所以 Ctrl+Shift+= 给 `+`,Ctrl+= 给 `=`);`control` 必须按下;`command`/`option` 任一按下都不算
/// (⌘ 组合键归应用菜单,⌥ 组合键用来输入特殊字符)。Shift 不影响。
pub fn zoom_chord(chars: &str, control: bool, command_or_option: bool) -> Option<ZoomAction> {
    if !control || command_or_option {
        return None;
    }
    match chars {
        "=" | "+" => Some(ZoomAction::In),
        "-" => Some(ZoomAction::Out),
        "1" => Some(ZoomAction::Reset),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
thread_local! {
    static INSTALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 装监视器,命中时调 `on_zoom`(主线程)。主线程、幂等;返回这次是否真的装了。
///
/// 监视器在进程生命周期内一直有效,不提供卸载。
#[cfg(target_os = "macos")]
pub fn install(on_zoom: impl Fn(ZoomAction) + 'static) -> bool {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView};
    use std::ptr::NonNull;

    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    if INSTALLED.with(|flag| flag.replace(true)) {
        return false;
    }
    let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        let raw = event.as_ptr();
        // SAFETY: AppKit 在主线程上调用本地监视器,`event` 在回调期间有效。
        unsafe {
            let event = event.as_ref();
            if event.r#type() != NSEventType::KeyDown {
                return raw;
            }
            let flags = event.modifierFlags();
            if !flags.contains(NSEventModifierFlags::Control) {
                return raw;
            }
            let Some(window) = event.window(mtm) else {
                return raw;
            };
            // 只管焦点在 webview 上的情形:first responder 是 contentView 之下的某个 view。
            // 焦点在 winit 自己的 view(就是 contentView)上时,按键能到 winit,交给原路径。
            let in_webview = window
                .firstResponder()
                .and_then(|responder| responder.downcast::<NSView>().ok())
                .zip(window.contentView())
                .is_some_and(|(responder, content)| {
                    Retained::as_ptr(&responder) != Retained::as_ptr(&content)
                        && responder.isDescendantOf(&content)
                });
            if !in_webview {
                return raw;
            }
            let chars = event
                .charactersIgnoringModifiers()
                .map(|chars| chars.to_string())
                .unwrap_or_default();
            let command_or_option =
                flags.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
            match zoom_chord(&chars, true, command_or_option) {
                Some(action) => {
                    on_zoom(action);
                    std::ptr::null_mut()
                }
                None => raw,
            }
        }
    });
    // 监视器由 AppKit 持有(进程内常驻),返回值不需要保留。
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block) };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keys_map_to_actions() {
        assert_eq!(zoom_chord("=", true, false), Some(ZoomAction::In));
        assert_eq!(zoom_chord("+", true, false), Some(ZoomAction::In));
        assert_eq!(zoom_chord("-", true, false), Some(ZoomAction::Out));
        assert_eq!(zoom_chord("1", true, false), Some(ZoomAction::Reset));
    }

    #[test]
    fn needs_control_and_rejects_command_or_option() {
        assert_eq!(zoom_chord("=", false, false), None);
        assert_eq!(zoom_chord("-", true, true), None);
        assert_eq!(zoom_chord("1", true, true), None);
    }

    #[test]
    fn other_keys_are_left_alone() {
        for key in ["a", "0", "2", "_", "", "=="] {
            assert_eq!(zoom_chord(key, true, false), None, "{key:?}");
        }
    }

    /// 监视器必须装在**主线程且只装一次**,并且命中后吞掉事件(返回空指针),否则页面和缩放会各处理一次。
    #[test]
    fn the_monitor_is_idempotent_and_swallows_matched_keys() {
        let src = include_str!("zoom_shortcut.rs");
        let prod = &src[..src.find("#[cfg(test)]").unwrap()];
        assert!(prod.contains("INSTALLED.with(|flag| flag.replace(true))"));
        assert!(prod.contains("MainThreadMarker::new()"));
        assert!(prod.contains("std::ptr::null_mut()"));
        assert_eq!(
            prod.matches("addLocalMonitorForEventsMatchingMask_handler(")
                .count(),
            1
        );
    }
}
