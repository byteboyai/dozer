//! 弹窗尺寸的唯一定义处:宽度三档;高度随内容,限制在 [`MIN_HEIGHT`] 与窗口的
//! [`MAX_HEIGHT_FRACTION`] 之间。内容是列表或网页的弹窗直接用上限([`tall_card_size`])。

use iced_widget::core::widget::{Operation, Tree, tree};
use iced_widget::core::{
    Clipboard, Element, Event, Layout, Length, Rectangle, Shell, Size, Vector, Widget, layout,
    mouse, overlay, renderer,
};
use winit::dpi::LogicalSize;
use winit::window::Window;

pub(crate) const MAX_HEIGHT_FRACTION: f32 = 0.75;
pub(crate) const MIN_HEIGHT: f32 = 280.0;
/// 列表型锚定弹窗(底栏通知列表)能读得下去的最小宽度;25% 档窄于它就用 50% 档。
const MIN_LIST_WIDTH: f32 = 320.0;

/// 弹窗宽度占主窗口的比例。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PopupWidth {
    /// 25%:确认框与只有一两个输入项的小表单。
    Small,
    /// 50%:表单、审批、搜索、任务详情、设置。
    Medium,
    /// 75%:历史对比。
    Large,
}

impl PopupWidth {
    pub(crate) fn of(self, window_width: f32) -> f32 {
        window_width
            * match self {
                Self::Small => 0.25,
                Self::Medium => 0.5,
                Self::Large => 0.75,
            }
    }
}

pub(crate) fn popup_width(window: &Window, width: PopupWidth) -> f32 {
    width.of(bytehost_desktop::overlay::window_logical_size(window).width)
}

fn list_width(window_width: f32) -> f32 {
    let small = PopupWidth::Small.of(window_width);
    if small >= MIN_LIST_WIDTH {
        small
    } else {
        PopupWidth::Medium.of(window_width)
    }
}

pub(crate) fn popup_list_width(window: &Window) -> f32 {
    list_width(bytehost_desktop::overlay::window_logical_size(window).width)
}

/// 窗口高 `window_height` 时卡片高度的 (下限, 上限)。窗口太矮时下限优先,但不超过窗口。
fn height_bounds(window_height: f32) -> (f32, f32) {
    let min = MIN_HEIGHT.min(window_height);
    (min, (window_height * MAX_HEIGHT_FRACTION).max(min))
}

/// 内容自己会滚动的弹窗:固定用高度上限。
pub(crate) fn tall_card_size(
    window_width: f32,
    window_height: f32,
    width: PopupWidth,
) -> LogicalSize<f32> {
    LogicalSize::new(width.of(window_width), height_bounds(window_height).1)
}

type Card<'a, Message> = Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>;

/// 由外到内:限制上限 → 纵向滚动 → 撑到下限。
pub(super) fn bounded_height<'a, Message: 'a>(card: Card<'a, Message>) -> Card<'a, Message> {
    let at_least: Card<'a, Message> = Element::new(HeightBound {
        content: card,
        bound: Bound::AtLeast,
    });
    Element::new(HeightBound {
        content: iced_widget::scrollable(at_least)
            .width(Length::Fill)
            .height(Length::Shrink)
            .into(),
        bound: Bound::AtMost,
    })
}

/// 同 [`bounded_height`] 的上下限,但不套外层滚动区:给自带滚动列表的卡片用,
/// 这样表头留在原地,超高时只滚列表。
pub(crate) fn bounded_list<'a, Message: 'a>(card: Card<'a, Message>) -> Card<'a, Message> {
    let at_least: Card<'a, Message> = Element::new(HeightBound {
        content: card,
        bound: Bound::AtLeast,
    });
    Element::new(HeightBound {
        content: at_least,
        bound: Bound::AtMost,
    })
}

#[derive(Clone, Copy)]
enum Bound {
    AtLeast,
    AtMost,
}

/// 只改布局限制、其余全部透传给内容的包装控件。iced 没有 `min_height`,而上限要按
/// 布局时拿到的窗口高度算,所以两头都在这里做。
struct HeightBound<'a, Message> {
    content: Card<'a, Message>,
    bound: Bound,
}

impl<Message> Widget<Message, iced_widget::Theme, iced_renderer::Renderer>
    for HeightBound<'_, Message>
{
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.content.as_widget().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced_renderer::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        // `AtLeast` 在滚动区里拿到的上限是无穷大,下限直接用常量。
        let limits = match self.bound {
            Bound::AtLeast => limits.min_height(MIN_HEIGHT),
            Bound::AtMost => limits.max_height(height_bounds(limits.max().height).1),
        };
        self.content.as_widget_mut().layout(tree, renderer, &limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced_renderer::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced_renderer::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced_renderer::Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced_renderer::Renderer,
        theme: &iced_widget::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced_renderer::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced_widget::Theme, iced_renderer::Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_width_tiers() {
        assert_eq!(PopupWidth::Small.of(1600.0), 400.0);
        assert_eq!(PopupWidth::Medium.of(1600.0), 800.0);
        assert_eq!(PopupWidth::Large.of(1600.0), 1200.0);
    }

    #[test]
    fn list_popup_takes_the_next_tier_when_a_quarter_is_too_narrow() {
        // 最小窗口宽 736:25% 只有 184,改用 50%。
        assert_eq!(list_width(736.0), 368.0);
        assert_eq!(list_width(1279.0), 639.5);
        assert_eq!(list_width(1280.0), 320.0);
        assert_eq!(list_width(1600.0), 400.0);
    }

    #[test]
    fn height_stays_between_280_and_three_quarters_of_the_window() {
        assert_eq!(height_bounds(1000.0), (280.0, 750.0));
        assert_eq!(height_bounds(320.0), (280.0, 280.0));
        assert_eq!(height_bounds(200.0), (200.0, 200.0));
        assert_eq!(
            tall_card_size(1600.0, 1000.0, PopupWidth::Medium),
            LogicalSize::new(800.0, 750.0)
        );
    }
}
