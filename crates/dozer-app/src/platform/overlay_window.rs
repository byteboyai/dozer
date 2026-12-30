//! 独立原生窗口共用的建窗样板 + 居中定位算法——从 `search_overlay.rs`
//! 抽出,供各模态卡片宿主与 Toast 共用。
//!
//! **C10 方案 C**:建窗/定位/鼠标穿透/圆角遮罩几何(`bytehost_desktop::overlay`)
//! 与 wgpu 渲染管线(`OverlayGpu`)、遮罩外壳(`backdrop_card*`)
//! (`bytehost_desktop::overlay_gpu`,feature `overlay`)已全部上收宿主。本文件
//! 退化为**薄适配**:重导出宿主机制 + 给"需要产品主题 token"的两处
//! (`backdrop_card*` 的遮罩色、`open_overlay`/`reposition_overlay` 的 wgpu
//! 工厂)注入 dozer 侧的值,从而各消费方的调用点签名不变。
//!
//! dozer 侧只保留**产品语义**:遮罩色取自 `theme::region::maximize_overlay()`
//! (放大态浮层同款 token)。

use std::sync::Arc;

use iced_wgpu::wgpu;
use iced_winit::core::{Color, Element, Size};
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

// 渲染器无关的建窗/定位机制 + wgpu 管线类型,均来自宿主(C10 方案 C)。
pub(crate) use bytehost_desktop::overlay::{
    centered_card_offset, full_window_overlay_bounds, open_child_window_unfocused,
};
pub(crate) use bytehost_desktop::overlay_gpu::OverlayGpu;

mod popup_size;
pub(crate) use popup_size::{
    PopupWidth, bounded_list, popup_list_width, popup_width, tall_card_size,
};

/// winit 给无边框窗口默认带上"可改大小",用户拖边缘就能把遮罩和主窗口拖散。
/// 大小只跟主窗口走(见 [`reposition_overlay`],程序改大小不受影响)。
fn pinned(window: Arc<Window>) -> Arc<Window> {
    window.set_resizable(false);
    window
}

/// 宿主的建窗,加上不许单独改大小。
pub(crate) fn open_child_window(
    main_window: &Window,
    pos: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    title: &str,
    el: &ActiveEventLoop,
) -> Arc<Window> {
    pinned(bytehost_desktop::overlay::open_child_window(
        main_window,
        pos,
        size,
        title,
        el,
    ))
}

/// 同 [`open_child_window`],建窗失败返回错误。
pub(crate) fn try_open_child_window(
    main_window: &Window,
    pos: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    title: &str,
    el: &ActiveEventLoop,
) -> Result<Arc<Window>, String> {
    bytehost_desktop::overlay::try_open_child_window(main_window, pos, size, title, el).map(pinned)
}

/// 产品侧的遮罩色:放大态浮层同款 token(不是另起一个硬编码颜色)。
fn scrim() -> Color {
    crate::theme::region::maximize_overlay().scrim_background
}

/// 给卡片元素套一层"整窗口居中 + 半透明背景遮罩"的外壳——遮罩色由本适配层
/// 注入 `theme::region::maximize_overlay().scrim_background`;遮罩容器没有
/// `on_press`:点击穿不透到主窗体,但也不产生任何消息去关弹窗(已与用户确认:
/// 点遮罩=无反应,不是"点外部关闭")。机制见宿主 `overlay_gpu::backdrop_card`。
pub(crate) fn backdrop_card<'a, Message: 'a>(
    card: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>,
    card_logical: LogicalSize<f32>,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    bytehost_desktop::overlay_gpu::backdrop_card(
        card,
        Size::new(card_logical.width, card_logical.height),
        scrim(),
    )
}

/// 同 `backdrop_card`,但卡片**高度随内容**,限制在 [`popup_size`] 的下限与上限之间;
/// 内容超过上限时整张卡片可滚动(底部按钮不会被裁掉)。卡片根容器的高度必须是
/// `Shrink`,写成 `Fill` 会恒定撑到上限。
pub(crate) fn backdrop_card_shrink<'a, Message: 'a>(
    card: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>,
    card_width: f32,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    bytehost_desktop::overlay_gpu::backdrop_card_shrink(
        popup_size::bounded_height(card),
        card_width,
        scrim(),
    )
}

/// `open` 方法体里"建覆盖主窗口的子窗口 + 建这扇窗口自己的 wgpu 渲染管线"
/// 那两步在多个模态卡片宿主之间逐字重复的部分。建窗经宿主
/// [`bytehost_desktop::overlay::open_overlay`],渲染管线工厂在这里注入
/// (`OverlayGpu::open`)——宿主不认 wgpu 类型。
pub(crate) fn open_overlay(
    main_window: &Arc<Window>,
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    instance: &wgpu::Instance,
    tag: &str,
    el: &ActiveEventLoop,
) -> (Arc<Window>, OverlayGpu) {
    let (window, gpu) =
        bytehost_desktop::overlay::open_overlay(main_window, tag, el, |window, size, scale| {
            OverlayGpu::open(window, instance, adapter, device, queue, size, scale)
        });
    (pinned(window), gpu)
}

/// `reposition` 方法体在多个模态卡片宿主之间逐字重复的部分——主窗口移动
/// /resize 后跟着重新覆盖 + 重配置 surface。定位经宿主
/// [`bytehost_desktop::overlay::reposition_overlay`],surface 重配闭包在这里
/// 注入(`OverlayGpu::reconfigure`)。
pub(crate) fn reposition_overlay(
    window: &Window,
    gpu: &mut OverlayGpu,
    device: &wgpu::Device,
    main_outer_pos: PhysicalPosition<i32>,
    main_inner_size: PhysicalSize<u32>,
    scale: f64,
) {
    bytehost_desktop::overlay::reposition_overlay(
        window,
        main_outer_pos,
        main_inner_size,
        |size, scale| gpu.reconfigure(device, size, scale),
        scale,
    );
}

#[cfg(test)]
mod tests {
    /// 切到别的程序再切回来,弹窗要还在:任何弹窗都不因窗口失焦而关闭。
    /// 事件分发要真实窗口才跑得起来,所以直接扫源码。
    #[test]
    fn dialogs_stay_open_when_dozer_loses_focus() {
        let dispatch = include_str!("window_events/overlay_windows.rs");
        assert_eq!(dispatch.matches(".handle_focus(").count(), 0);
        // 日历是弹出层,失焦收起自己,但不能连带关掉任务详情。
        let detail = include_str!("todo_detail_overlay.rs");
        assert_eq!(detail.matches("lost_focus && !detail_focused").count(), 0);
    }

    /// 弹窗窗口一律经本文件建,统一关掉"可改大小"。
    #[test]
    fn dialog_windows_cannot_be_resized_on_their_own() {
        let settings = include_str!("settings_overlay.rs");
        assert_eq!(
            settings
                .matches("bytehost_desktop::overlay::try_open_child_window")
                .count(),
            0
        );
        let here = include_str!("overlay_window.rs");
        assert!(here.contains(concat!("window.set_", "resizable(false);")));
    }
}
