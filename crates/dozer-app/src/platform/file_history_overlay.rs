//! file_history 弹窗的独立原生窗口宿主。设计见
//! `docs/superpowers/specs/2026-09-18-overlay-window-shared-abstraction-
//! design.md`。结构对照 `search_overlay.rs::SearchOverlay`——没有文本
//! 输入,所以没有 IME/原生右键菜单挂靠、没有查询框自动聚焦这些机制,
//! 比 `SearchOverlay` 更简单。

use std::sync::Arc;

use iced_wgpu::wgpu;
use iced_winit::conversion;
use iced_winit::core::time::Instant;
use iced_winit::core::window;
use iced_winit::core::{Event, mouse};
use iced_winit::runtime::user_interface::UserInterface;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowId};

use crate::app::{App, Message};
use crate::extensions::file_history;
use crate::platform::overlay_gpu::OverlayGpu;
use crate::platform::overlay_window::{
    backdrop_card, centered_card_offset, full_window_overlay_bounds, open_child_window,
};

dozer_core::scope!(LOG, module, "platform");

/// 卡片逻辑尺寸:大档宽度,高度用上限(内容是列表与对比视图,自己滚动)。
fn card_logical_size(window_width: f32, window_height: f32) -> LogicalSize<f32> {
    crate::platform::overlay_window::tall_card_size(
        window_width,
        window_height,
        crate::platform::overlay_window::PopupWidth::Large,
    )
}

/// diff 区域(`file_history::diff_area_view` 的 `content` 子树)在弹窗卡片
/// **自身逻辑坐标系**里的矩形——**2026-09-27 背景遮罩改造后卡片不再是
/// 这扇窗口的整个客户区**(窗口现覆盖整个主窗口,卡片由 `backdrop_card`
/// 居中画在中间),调用方必须再加上 `centered_card_offset` 算出的卡片
/// 偏移,才是这扇窗口客户区坐标系里 `view.set_bounds` 要的矩形(见
/// `sync_diff_webview` 调用点)。跟 `file_history_card` 的实际布局逐项对应:外层
/// `padding(16)`;`title` 一行(`font::subtitle()`,`spacing(12)` 在其后);
/// 其后是一行文件信息(`header_row_height()`);`body` 是 `row![list(固定 240 宽), 分割线, diff_area].spacing(12)`;
/// `diff_area_view` 内部是 `column![header, content].spacing(8)`,`header`
/// 一行(`detail_header_height()`,带圆角背景)。跟 `git_log` 那份计划的 diff pane 几何算法同一种
/// "近似值,人工验收阶段微调"精度承诺——`rollback_error` 有值时会在
/// `content` 之后再压一行文案,那种情况下这个矩形会比实际渲染区域略高,
/// 已知的已接受偏差,不在这个函数里处理。
fn diff_area_bounds(card_logical: LogicalSize<f32>) -> (f32, f32, f32, f32) {
    // 与 `file_history::file_history_card` 的实际布局共用同一组常量与行高:
    // 标题行 / header 行都是固定高度,网页矩形正好落在 header 下方,不再盖住
    // 标题和「回滚」按钮。
    let pad = file_history::CARD_PADDING;
    let title_h = file_history::title_row_height();
    let header_h = file_history::header_row_height();
    let row_spacing = file_history::ROW_SPACING;
    let col_spacing = file_history::SECTION_SPACING;

    // 列表、分割线、详情区之间各有一个 `row_spacing`。
    let x = pad + file_history::LIST_WIDTH + file_history::DIVIDER_WIDTH + row_spacing * 2.0;
    // 标题行、文件信息行、diff 区的操作行,依次向下。
    let y = pad
        + title_h
        + row_spacing
        + header_h
        + row_spacing
        + file_history::detail_header_height()
        + col_spacing;
    let w = (card_logical.width - x - pad).max(0.0);
    let h = (card_logical.height - y - pad).max(0.0);
    (x, y, w, h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncAction {
    Open,
    Close,
    Noop,
}

pub(crate) fn sync_action(open: bool, overlay_present: bool) -> SyncAction {
    match (open, overlay_present) {
        (true, false) => SyncAction::Open,
        (false, true) => SyncAction::Close,
        (true, true) | (false, false) => SyncAction::Noop,
    }
}

pub(crate) struct FileHistoryOverlay {
    window: Arc<Window>,
    gpu: OverlayGpu,
    cursor: mouse::Cursor,
    modifiers: ModifiersState,
    /// diff webview 单槽位(不是池——这个弹窗任意时刻最多展示一个 diff)。
    /// `String` 是当前已加载的 URL(导航去重,同主窗口 webview 池的既有
    /// 手法)。`None` = 未挂载(未选中版本 / 内容不可渲染 / 尚未加载完)。
    diff_webview: Option<(wry::WebView, String)>,
    /// `diff_webview` 最近一次 `set_bounds`/创建时用的矩形(卡片逻辑坐标
    /// 系里的 x/y/w/h)。`sync_diff_webview` 每帧都可能被调用(键入、IPC
    /// 回包、redraw 请求都会触发),矩形没变时跳过原生 `set_bounds` 调用,
    /// 不在没必要的时候反复触发原生窗口尺寸/位置更新。
    diff_webview_bounds: Option<(f32, f32, f32, f32)>,
}

impl FileHistoryOverlay {
    pub(crate) fn window_id(&self) -> WindowId {
        self.window.id()
    }

    pub(crate) fn request_redraw(&self) {
        self.window.request_redraw();
    }

    pub(crate) fn window_arc(&self) -> Arc<Window> {
        self.window.clone()
    }

    pub(crate) fn open(
        main_window: &Arc<Window>,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instance: &wgpu::Instance,
        el: &ActiveEventLoop,
    ) -> FileHistoryOverlay {
        let scale = main_window.scale_factor();
        let (pos, size) = full_window_overlay_bounds(
            main_window
                .outer_position()
                .unwrap_or(PhysicalPosition::new(0, 0)),
            main_window.inner_size(),
        );
        let window = open_child_window(main_window, pos, size, "file-history", el);
        let gpu = OverlayGpu::open(&window, instance, adapter, device, queue, size, scale);

        FileHistoryOverlay {
            window,
            gpu,
            cursor: mouse::Cursor::Unavailable,
            modifiers: ModifiersState::default(),
            diff_webview: None,
            diff_webview_bounds: None,
        }
    }

    pub(crate) fn reposition(
        &mut self,
        device: &wgpu::Device,
        main_outer_pos: PhysicalPosition<i32>,
        main_inner_size: PhysicalSize<u32>,
        scale: f64,
    ) {
        let (pos, size) = full_window_overlay_bounds(main_outer_pos, main_inner_size);
        self.window.set_outer_position(pos);
        if self.window.inner_size() != size {
            let _ = self.window.request_inner_size(size);
            self.gpu.reconfigure(device, size, scale);
        }
    }

    pub(crate) fn redraw(&mut self, app: &mut App) {
        let Some(state) = app.file_history.as_ref() else {
            return;
        };
        let logical_size: LogicalSize<f32> = self
            .window
            .inner_size()
            .to_logical(self.window.scale_factor());
        let card_logical = card_logical_size(logical_size.width, logical_size.height);
        let mut interface = UserInterface::build(
            backdrop_card(
                file_history::file_history_card(state, app.locale.active_locale())
                    .map(Message::FileHistory),
                card_logical,
            ),
            self.gpu.viewport.logical_size(),
            std::mem::take(&mut self.gpu.cache),
            &mut self.gpu.renderer,
        );
        // 必须喂 `RedrawRequested` 而非空切片——见 `overlay_gpu.rs::redraw`
        // 同一处注释,否则弹窗内 hover/focus 描边永远不生效。
        let (state, _) = interface.update(
            &[Event::Window(
                window::Event::RedrawRequested(Instant::now()),
            )],
            self.cursor,
            &mut self.gpu.renderer,
            &mut self.gpu.clipboard,
            &mut Vec::new(),
        );
        if let iced_winit::runtime::user_interface::State::Updated {
            mouse_interaction, ..
        } = state
        {
            crate::platform::overlay_gpu::apply_cursor(&self.window, mouse_interaction);
        }
        interface.draw(
            &mut self.gpu.renderer,
            &iced_winit::core::Theme::Dark,
            &iced_winit::core::renderer::Style::default(),
            self.cursor,
        );
        self.gpu.cache = interface.into_cache();

        let Ok(frame) = self.gpu.surface.get_current_texture() else {
            self.window.request_redraw();
            return;
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.gpu
            .renderer
            .present(None, frame.texture.format(), &view, &self.gpu.viewport);
        frame.present();
    }

    /// 每帧调用:按 `app.file_history` 当前状态决定 diff webview 的存在/
    /// URL/矩形,并在 webview 已确认 ready 且有未送达内容时推一次
    /// git-commit-content 载荷(`window.__dozer.dispatch`)。不复用主窗口 `sync_webview_pool`(见本计划顶部
    /// "Architecture"——那套的 IPC 路由按 `binding.panel` 分支,且池 key
    /// 空间是主窗口专属的,生搬到这扇独立窗口上要么错路由要么要新增
    /// `PanelKind` 变体,两者都不值当,这个槽位本来就只服务一个 webview)。
    pub(crate) fn sync_diff_webview(
        &mut self,
        app: &mut App,
        allowed_files: Arc<std::sync::Mutex<dozer_panel_preview::assets::AllowedFiles>>,
        proxy: winit::event_loop::EventLoopProxy<Message>,
    ) {
        let desired = app.file_history.as_ref().is_some_and(|s| {
            s.target().is_some()
                && s.loaded_diff().is_some_and(|loaded| {
                    matches!(
                        &loaded.content,
                        crate::extensions::diff_content::DiffBlobContent::Text { .. }
                    )
                })
        });

        if !desired {
            self.diff_webview = None;
            self.diff_webview_bounds = None;
            return;
        };

        let url = format!(
            "dozer://git-commit-content/host.html?theme={}",
            crate::preview::scheme_query_value()
        );
        let logical_size: LogicalSize<f32> = self
            .window
            .inner_size()
            .to_logical(self.window.scale_factor());
        let card_logical = card_logical_size(logical_size.width, logical_size.height);
        let card_offset = centered_card_offset(logical_size, card_logical);
        let (x, y, w, h) = diff_area_bounds(card_logical);
        let (x, y) = (x + card_offset.x, y + card_offset.y);
        let bounds = wry::Rect {
            position: wry::dpi::LogicalPosition::new(x as f64, y as f64).into(),
            size: wry::dpi::LogicalSize::new(w as f64, h as f64).into(),
        };

        match &mut self.diff_webview {
            Some((view, loaded_url)) => {
                if *loaded_url != url {
                    let _ = view.load_url(&url);
                    *loaded_url = url;
                }
                let current_bounds = (x, y, w, h);
                if self.diff_webview_bounds != Some(current_bounds) {
                    let _ = view.set_bounds(bounds);
                    self.diff_webview_bounds = Some(current_bounds);
                }
            }
            None => {
                let ipc_proxy = proxy;
                let built = crate::platform::diff_webview::build_git_commit_webview(
                    &self.window,
                    url.clone(),
                    bounds,
                    allowed_files,
                    "file-history",
                    move || {
                        let _ = ipc_proxy.send_event(Message::FileHistory(
                            file_history::Message::DiffWebviewReady,
                        ));
                    },
                );
                match built {
                    Ok(view) => {
                        let _ = view.set_visible(false);
                        self.diff_webview = Some((view, url));
                        self.diff_webview_bounds = Some((x, y, w, h));
                    }
                    Err(e) => dozer_core::log_warn!(LOG, "文件历史 diff webview 创建失败: {e}"),
                }
            }
        }

        // 内容推送:webview 已 ready 且当前内容还没送达才推。包一层闭包,让
        // 内部的早退 `return None` 只跳出这段计算,不会意外跳出整个
        // `sync_diff_webview`(万一以后有人在这段之后追加清理/日志代码)。
        let locale = app.locale_stamp();
        let push: Option<(u64, String)> = (|| {
            let s = app.file_history.as_ref()?;
            if !s.diff_webview_ready() {
                return None;
            }
            let loaded = s.loaded_diff()?;
            if s.diff_sent_for() == Some(s.loaded_generation()) {
                return None;
            }
            let crate::extensions::diff_content::DiffBlobContent::Text { .. } = &loaded.content
            else {
                return None;
            };
            let target = s.target()?;
            let payload = crate::extensions::git_log::GitCommitViewPayload {
                mode: crate::app::GitDiffMode::Split,
                selected_file: None,
                view: crate::extensions::git_log::CommitViewDto::FileDiff {
                    path: target.file_path.display().to_string(),
                    short_id: match loaded.version {
                        file_history::Version::Commit(id) => id.short(7),
                        file_history::Version::Uncommitted => String::new(),
                    },
                    body: loaded.body.clone().into(),
                    full: loaded.full.clone().into(),
                },
            };
            let envelope = crate::extensions::git_log::encode_git_commit_push(
                s.loaded_generation(),
                Some(locale),
                payload,
            );
            let script = crate::preview::dispatch_script(&envelope);
            Some((s.loaded_generation(), script))
        })();
        if let Some((generation, script)) = push
            && let Some((view, _)) = &self.diff_webview
        {
            let _ = view.evaluate_script(&script);
            // 页面画出内容前不露面,免得闪一下空白底。
            let _ = view.set_visible(true);
            if let Some(s) = app.file_history.as_mut() {
                s.set_diff_sent_for(generation);
            }
        }
    }

    /// 喂一个原始 winit 事件进这扇窗口自己的 iced 管线。同
    /// `SearchOverlay::handle_input`,逐事件即时重建 `UserInterface`(这棵
    /// 视图树重建成本可忽略,换取不用维护独立的事件缓冲)。
    pub(crate) fn handle_input(&mut self, app: &mut App, event: &WindowEvent) -> Vec<Message> {
        if let WindowEvent::KeyboardInput {
            event: key_event,
            is_synthetic: false,
            ..
        } = event
            && key_event.state == winit::event::ElementState::Pressed
            && key_event.logical_key
                == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
        {
            return vec![Message::FileHistory(file_history::Message::Close)];
        }
        if let WindowEvent::ModifiersChanged(new_modifiers) = event {
            self.modifiers = new_modifiers.state();
        }
        crate::platform::cursor::track_cursor(
            &mut self.cursor,
            event,
            self.gpu.viewport.scale_factor(),
        );
        let Some(iced_event) = conversion::window_event(
            event.clone(),
            self.gpu.viewport.scale_factor(),
            self.modifiers,
        ) else {
            return Vec::new();
        };
        let events: [Event; 1] = [iced_event];
        let Some(state) = app.file_history.as_ref() else {
            return Vec::new();
        };
        let logical_size: LogicalSize<f32> = self
            .window
            .inner_size()
            .to_logical(self.window.scale_factor());
        let card_logical = card_logical_size(logical_size.width, logical_size.height);
        let mut interface = UserInterface::build(
            backdrop_card(
                file_history::file_history_card(state, app.locale.active_locale())
                    .map(Message::FileHistory),
                card_logical,
            ),
            self.gpu.viewport.logical_size(),
            std::mem::take(&mut self.gpu.cache),
            &mut self.gpu.renderer,
        );
        let mut messages = Vec::new();
        let (state, _) = interface.update(
            &events,
            self.cursor,
            &mut self.gpu.renderer,
            &mut self.gpu.clipboard,
            &mut messages,
        );
        if let iced_winit::runtime::user_interface::State::Updated {
            mouse_interaction, ..
        } = state
        {
            crate::platform::overlay_gpu::apply_cursor(&self.window, mouse_interaction);
        }
        self.gpu.cache = interface.into_cache();
        self.window.request_redraw();
        messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_action_opens_when_open_and_no_overlay() {
        assert_eq!(sync_action(true, false), SyncAction::Open);
    }

    #[test]
    fn sync_action_closes_when_closed_but_overlay_present() {
        assert_eq!(sync_action(false, true), SyncAction::Close);
    }

    #[test]
    fn sync_action_noop_when_states_already_match() {
        assert_eq!(sync_action(true, true), SyncAction::Noop);
        assert_eq!(sync_action(false, false), SyncAction::Noop);
    }
}
