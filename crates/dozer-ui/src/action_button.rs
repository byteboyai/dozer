//! 详情头部那类"图标 + 文字"的描边按钮,连同长任务时的统一动画约定:
//! 默认灰色;执行期间不可点,图标换成与搜索一致的金色曲线,外框的灰线上有一段
//! 金色亮光绕着滑动。

use std::time::{Duration, Instant};

use iced_widget::canvas::{self, Canvas, LineCap, Path, Stroke};
use iced_widget::core::{Alignment, Color, Element, Length, Point, Rectangle, mouse, window};
use iced_widget::{button, row, stack, svg, text};

const RADIUS: f32 = 4.0;
/// 亮光走完一圈的时间。
const PERIOD: Duration = Duration::from_millis(1600);
const FRAME: Duration = Duration::from_millis(33);
/// 亮光占周长的比例。
const GLOW: f32 = 0.3;
/// 亮光分几段画,尾部渐隐。
const STEPS: usize = 24;

thread_local! {
    static PAUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ANIMATING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 在这次视图构建里停掉流光(窗口不可见时由宿主传 `true`)。
pub fn with_animation_paused<T>(paused: bool, build: impl FnOnce() -> T) -> T {
    let previous = PAUSED.with(|state| state.replace(paused));
    let built = build();
    PAUSED.with(|state| state.set(previous));
    built
}

/// 上次调用以来本线程有没有建出过忙碌中的按钮(读完清零)。给不处理控件
/// 重绘请求的自管窗口用,让它们自己排下一帧。
pub fn take_animating() -> bool {
    ANIMATING.with(|state| state.replace(false))
}

pub struct ActionButton<M> {
    /// SVG 字节;执行期间换成曲线动画。
    pub icon: &'static [u8],
    pub label: String,
    /// 任务正在执行。
    pub busy: bool,
    /// `None` = 不可点。`busy` 时忽略。
    pub on_press: Option<M>,
}

pub fn action_button<'a, M: Clone + 'a>(
    spec: ActionButton<M>,
) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    let dim = byteui::theme::color::current().dim;
    tinted_action_button(spec, dim)
}

/// 同 [`action_button`],图标、文字和描边用指定颜色(如删除用红色)。
pub fn tinted_action_button<'a, M: Clone + 'a>(
    spec: ActionButton<M>,
    tint: Color,
) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    let on_press = spec.on_press.filter(|_| !spec.busy);
    let color = if spec.busy || on_press.is_some() {
        tint
    } else {
        Color {
            a: tint.a * 0.5,
            ..tint
        }
    };
    if spec.busy {
        ANIMATING.with(|state| state.set(true));
    }
    let size = byteui::theme::icon_size::row();
    let icon: Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> = if spec.busy {
        byteui::feedback::math_curve::view_animated_with_color::<M>(
            byteui::feedback::math_curve::Curve::RoseThree,
            size,
            colors.gold,
        )
    } else {
        svg(svg::Handle::from_memory(spec.icon))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .style(move |_t, _s| svg::Style { color: Some(color) })
            .into()
    };
    let face = button(
        row![
            icon,
            text(spec.label)
                .size(byteui::theme::font::label())
                .color(color)
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .on_press_maybe(on_press)
    .padding([4, 10])
    .style(byteui::feedback::dialog::action_button_style(color));
    if !spec.busy {
        return face.into();
    }
    let glow = Canvas::new(BorderGlow {
        color: colors.gold,
        paused: PAUSED.with(|state| state.get()),
    })
    .width(Length::Fill)
    .height(Length::Fill);
    stack![face, glow].into()
}

/// 圆角矩形一圈的长度。
fn perimeter(w: f32, h: f32, radius: f32) -> f32 {
    2.0 * (w - 2.0 * radius) + 2.0 * (h - 2.0 * radius) + std::f32::consts::TAU * radius
}

/// 沿边框走 `distance` 后的点:从上边左端起顺时针,超过一圈就回头。
fn border_point(distance: f32, w: f32, h: f32, radius: f32) -> Point {
    let r = radius;
    let arc = std::f32::consts::FRAC_PI_2 * r;
    let mut d = distance.rem_euclid(perimeter(w, h, r));
    // 四条直边各接一个四分之一圆角:(边长, 起点, 方向, 圆角圆心, 圆角起始角)。
    let sides = [
        (w - 2.0 * r, (r, 0.0), (1.0, 0.0), (w - r, r), -1.0_f32),
        (h - 2.0 * r, (w, r), (0.0, 1.0), (w - r, h - r), 0.0),
        (w - 2.0 * r, (w - r, h), (-1.0, 0.0), (r, h - r), 1.0),
        (h - 2.0 * r, (0.0, h - r), (0.0, -1.0), (r, r), 2.0),
    ];
    for (length, start, dir, center, quarter) in sides {
        if d <= length {
            return Point::new(start.0 + dir.0 * d, start.1 + dir.1 * d);
        }
        d -= length;
        if d <= arc {
            let angle = quarter * std::f32::consts::FRAC_PI_2 + d / r;
            return Point::new(center.0 + r * angle.cos(), center.1 + r * angle.sin());
        }
        d -= arc;
    }
    Point::new(r, 0.0)
}

struct BorderGlow {
    color: Color,
    paused: bool,
}

struct GlowState {
    start: Instant,
}

impl Default for GlowState {
    fn default() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl<M> canvas::Program<M, iced_widget::Theme, iced_renderer::Renderer> for BorderGlow {
    type State = GlowState;

    fn update(
        &self,
        _state: &mut Self::State,
        event: &canvas::Event,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Option<canvas::Action<M>> {
        match event {
            canvas::Event::Window(window::Event::RedrawRequested(now)) if !self.paused => {
                Some(canvas::Action::request_redraw_at(*now + FRAME))
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &iced_renderer::Renderer,
        _theme: &iced_widget::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry<iced_renderer::Renderer>> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        // 线宽 1,内缩半个像素与按钮自身的描边重合。
        let (w, h) = (bounds.width - 1.0, bounds.height - 1.0);
        let total = perimeter(w, h, RADIUS);
        let phase = state.start.elapsed().as_secs_f32() / PERIOD.as_secs_f32();
        let head = phase.fract() * total;
        let step = total * GLOW / STEPS as f32;
        let at = |d: f32| {
            let p = border_point(d, w, h, RADIUS);
            Point::new(p.x + 0.5, p.y + 0.5)
        };
        for i in 0..STEPS {
            let from = head - step * (i + 1) as f32;
            let segment = Path::line(at(from), at(from + step));
            let color = Color {
                a: 1.0 - i as f32 / STEPS as f32,
                ..self.color
            };
            frame.stroke(
                &segment,
                Stroke::default()
                    .with_color(color)
                    .with_width(1.5)
                    .with_line_cap(LineCap::Round),
            );
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(busy: bool) {
        let _ = action_button(ActionButton {
            icon: b"<svg/>",
            label: "x".into(),
            busy,
            on_press: Some(()),
        });
    }

    /// 自管绘制的窗口靠它知道这一帧里有没有要继续播的动画。
    #[test]
    fn building_a_busy_button_is_reported_once() {
        take_animating();
        build(false);
        assert!(!take_animating());
        build(true);
        assert!(take_animating());
        assert!(!take_animating());
    }

    #[test]
    fn highlight_path_follows_the_rounded_border_and_wraps() {
        let (w, h, r) = (60.0_f32, 24.0, 4.0);
        let total = perimeter(w, h, r);
        let expected = 2.0 * (w - 2.0 * r) + 2.0 * (h - 2.0 * r) + std::f32::consts::TAU * r;
        assert!((total - expected).abs() < 0.01);
        // 起点在上边左端,顺时针走。
        let at = |d| border_point(d, w, h, r);
        assert_eq!(at(0.0), Point::new(r, 0.0));
        assert_eq!(at(w - 2.0 * r), Point::new(w - r, 0.0));
        let wrapped = at(total + 10.0);
        assert!((wrapped.x - at(10.0).x).abs() < 0.01 && (wrapped.y - at(10.0).y).abs() < 0.01);
        // 一圈上的点都落在矩形内,且离某条边或圆角很近。
        for i in 0..200 {
            let p = at(total * i as f32 / 200.0);
            assert!((-0.01..=w + 0.01).contains(&p.x) && (-0.01..=h + 0.01).contains(&p.y));
            let near_edge = p.x <= r || p.x >= w - r || p.y <= r || p.y >= h - r;
            assert!(near_edge, "{p:?}");
        }
    }
}
