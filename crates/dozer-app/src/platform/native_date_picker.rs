//! 任务详情弹窗里的原生日期选择器(macOS `NSDatePicker`)。
//!
//! 作为弹窗窗口内容视图的子视图叠在正文 webview 之上:日历浮在正文上方,
//! 正文区域不需要缩小让位。用户选完日期后 `dateChanged:` 把日期格式化成
//! `YYYY-MM-DD` 发回事件循环(`DetailSetDate`),并从父视图摘掉自己。

use crate::app::Message;
use winit::window::Window;

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSDatePicker, NSDatePickerElementFlags, NSDatePickerMode, NSDatePickerStyle, NSView,
    };
    use objc2_foundation::{
        NSDate, NSDateFormatter, NSPoint, NSRect, NSSize, NSString, NSTimeZone,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::event_loop::EventLoopProxy;

    struct TargetIvars {
        on_pick: Box<dyn Fn(String)>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = TargetIvars]
        struct DatePickerTarget;

        unsafe impl NSObjectProtocol for DatePickerTarget {}

        impl DatePickerTarget {
            #[unsafe(method(dateChanged:))]
            fn date_changed(&self, sender: &NSDatePicker) {
                let day = format_day(&sender.dateValue());
                sender.removeFromSuperview();
                (self.ivars().on_pick)(day);
            }
        }
    );

    fn formatter() -> Retained<NSDateFormatter> {
        let formatter = NSDateFormatter::new();
        formatter.setDateFormat(Some(&NSString::from_str("yyyy-MM-dd")));
        formatter.setTimeZone(Some(&NSTimeZone::localTimeZone()));
        formatter
    }

    fn format_day(date: &NSDate) -> String {
        formatter().stringFromDate(date).to_string()
    }

    /// 未选日期时默认显示今天。
    fn initial_date(selected: Option<&str>) -> Retained<NSDate> {
        selected
            .and_then(|s| formatter().dateFromString(&NSString::from_str(s)))
            .unwrap_or_else(NSDate::now)
    }

    pub(crate) struct NativeDatePicker {
        picker: Retained<NSDatePicker>,
        /// `NSControl` 对 target 是弱引用,必须由我们保活。
        _target: Retained<DatePickerTarget>,
        /// 弹窗客户区逻辑坐标(左上原点)的矩形,用于点击外部关闭判断。
        pub(crate) rect: (f32, f32, f32, f32),
    }

    impl NativeDatePicker {
        /// `rect` 只用来定位:日历的右上角对齐它的右上角,尺寸取控件固有尺寸。
        pub(crate) fn show(
            window: &Window,
            rect: (f32, f32, f32, f32),
            selected: Option<&str>,
            proxy: EventLoopProxy<Message>,
        ) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            let handle = window.window_handle().ok()?;
            let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
                return None;
            };
            let ptr = appkit.ns_view.as_ptr() as *mut NSView;
            if ptr.is_null() {
                return None;
            }
            let content = unsafe { &*ptr };
            let picker = NSDatePicker::initWithFrame(
                NSDatePicker::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
            );
            picker.setDatePickerStyle(NSDatePickerStyle::ClockAndCalendar);
            picker.setDatePickerElements(NSDatePickerElementFlags::YearMonthDay);
            picker.setDatePickerMode(NSDatePickerMode::Single);
            picker.setDateValue(&initial_date(selected));
            picker.setBezeled(true);
            picker.setDrawsBackground(true);

            // 日历按固有尺寸绘制,框给大了会画在框的左下角:按固有尺寸摆放,
            // 右上角对齐调用方给的矩形。
            let size = picker.fittingSize();
            let (x, y_top, w) = (rect.0, rect.1, rect.2);
            let (width, height) = (size.width as f32, size.height as f32);
            let rect = ((x + w - width).max(0.0), y_top, width, height);
            let origin = if content.isFlipped() {
                NSPoint::new(rect.0 as f64, rect.1 as f64)
            } else {
                NSPoint::new(
                    rect.0 as f64,
                    content.bounds().size.height - rect.1 as f64 - rect.3 as f64,
                )
            };
            picker.setFrame(NSRect::new(origin, size));

            let target = mtm.alloc::<DatePickerTarget>().set_ivars(TargetIvars {
                on_pick: Box::new(move |day| {
                    let _ = proxy.send_event(Message::Todo(
                        crate::extensions::todo::Message::DetailSetDate(day),
                    ));
                }),
            });
            let target: Retained<DatePickerTarget> = unsafe { msg_send![super(target), init] };
            let target_any: Retained<AnyObject> =
                unsafe { Retained::cast_unchecked(target.clone()) };
            unsafe {
                picker.setAction(Some(sel!(dateChanged:)));
                picker.setTarget(Some(&target_any));
            }
            content.addSubview(&picker);
            Some(Self {
                picker,
                _target: target,
                rect,
            })
        }

        pub(crate) fn hide(&mut self) {
            self.picker.removeFromSuperview();
        }

        pub(crate) fn attached(&self) -> bool {
            unsafe { self.picker.superview().is_some() }
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use imp::NativeDatePicker;
