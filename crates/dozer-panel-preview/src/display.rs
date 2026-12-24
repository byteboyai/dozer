//! 视图向产品要的展示能力(形状同 Project / Todo / Usage 三个面板库的 `PanelDisplay`)。
//!
//! 库只画预览面板自己的结构(页签条、工具栏、查找条、降级页……),凡是依赖产品 chrome 的东西——
//! 页签部件、悬停动画表、折叠按钮、配色区域、顶层消息类型——都经这个 trait 注入。

use dozer_model::LocalizedText;
use iced_widget::core::{Color, Element as CoreElement, Padding};

use crate::{Message, ViewerPanel};

pub type Element<'a, M> = CoreElement<'a, M, iced_widget::Theme, iced_renderer::Renderer>;

/// 预览面板里有悬停动画的部件。产品把它们一一映射到自己的悬停表键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewHover {
    TabOverflow,
    TabOverflowRow(usize),
    RenderMode,
    TabularMode,
    JsonMode,
    FindNext,
    FindPrev,
    FindReplaceToggle,
    FindReplaceCurrent,
    FindReplaceAll,
    /// 窗口化大文件整文件搜索条的上一条 / 下一条 / 关闭。
    LargeFileSearchPrev,
    LargeFileSearchNext,
    LargeFileSearchClose,
}

/// 面板底板的样式(Dozer:`theme::region::preview_pane()`)。
#[derive(Debug, Clone, Copy)]
pub struct PaneStyle {
    pub padding: Padding,
    pub gap: f32,
    pub background: Option<Color>,
}

/// 溢出下拉的一行。
pub struct OverflowEntry {
    pub index: usize,
    pub title: String,
    pub active: bool,
    /// `Blank` 占位固定存在、不可关闭,这一行不画 ×。
    pub closable: bool,
    pub hover_t: f32,
}

pub struct OverflowMenuArgs<'a, M> {
    pub entries: Vec<OverflowEntry>,
    pub anchor: (f32, f32),
    pub on_select: Box<dyn Fn(usize) -> M + 'a>,
    pub on_close: Box<dyn Fn(usize) -> M + 'a>,
    pub on_dismiss: M,
    pub on_row_hover: Box<dyn Fn(usize, bool) -> M + 'a>,
}

pub type ActionButtonStyle =
    Box<dyn Fn(&iced_widget::Theme, iced_widget::button::Status) -> iced_widget::button::Style>;

pub trait PanelDisplay<M: Clone + 'static> {
    /// 库消息 → 产品顶层消息(Files 与 Project 各自的路由)。
    fn wrap(&self, panel: ViewerPanel, message: Message) -> M;
    fn locale(&self) -> &str;
    /// 产品名(降级页文案里的 `{product}`)。
    fn product_name(&self) -> &str;
    /// 渲染面板级错误文案(可能带库以外的 owner,由产品的解析器渲染)。
    fn render_text(&self, text: &LocalizedText) -> String;
    fn pane_style(&self) -> PaneStyle;
    fn hover_progress(&self, panel: ViewerPanel, hover: PreviewHover) -> f32;
    fn hover_tooltip_ready(&self, panel: ViewerPanel, hover: PreviewHover) -> bool;
    fn hover_message(&self, panel: ViewerPanel, hover: PreviewHover, hovered: bool) -> M;
    fn tab_divider<'a>(&self) -> Element<'a, M>;
    /// 宿主在别处(原生网页视图上)收到松手时递增,页签栏据此结束拖拽。
    fn tab_drag_epoch(&self) -> u64;
    fn overflow_button<'a>(
        &self,
        tab_count: usize,
        hover_t: f32,
        on_press: M,
        on_hover: Box<dyn Fn(bool) -> M + 'a>,
    ) -> Option<Element<'a, M>>;
    fn render_mode_button<'a>(
        &self,
        in_code_mode: bool,
        hover_t: f32,
        on_press: M,
        on_hover: Box<dyn Fn(bool) -> M + 'a>,
    ) -> Element<'a, M>;
    fn tabular_mode_button<'a>(
        &self,
        in_text: bool,
        hover_t: f32,
        on_press: M,
        on_hover: Box<dyn Fn(bool) -> M + 'a>,
    ) -> Element<'a, M>;
    fn json_mode_button<'a>(
        &self,
        in_text: bool,
        hover_t: f32,
        on_press: M,
        on_hover: Box<dyn Fn(bool) -> M + 'a>,
    ) -> Element<'a, M>;
    /// 右上角「收起 / 展开列表列」按钮(Files:文件树;Project:信息列)。
    fn collapse_button<'a>(&self, panel: ViewerPanel) -> Element<'a, M>;
    fn overflow_menu<'a>(&self, args: OverflowMenuArgs<'a, M>) -> Element<'a, M>;
    /// 降级页 / 失败条的操作按钮样式。
    fn action_button_style(&self, text_color: Color) -> ActionButtonStyle;
    /// 查找条输入文字的字号(Dozer:终端字号 × 图标缩放)。
    fn find_font_size(&self) -> f32;
    /// 统一行高(Dozer:终端行高倍数)。
    fn line_height_factor(&self) -> f32;
}
