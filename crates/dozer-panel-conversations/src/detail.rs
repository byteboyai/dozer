use crate::{adapter::*, state::WorkspaceState, view::text};
pub fn review_fallback<'a, M: Clone + 'a>(
    content: iced_widget::Column<'a, M, iced_widget::Theme, iced_renderer::Renderer>,
    state: &'a WorkspaceState,
    _app: &'a impl PanelDisplay<M>,
) -> iced_widget::Column<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    let Some(rv) = &state.review else {
        return content;
    };
    if let Some(err) = &rv.error {
        return content.push(
            text(format!("⚠ {err}"))
                .size(byteui::theme::font::subtitle())
                .color(byteui::theme::color::current().red),
        );
    }
    // 有内容时由叠加在这里的 review-trace webview 渲染,"加载更多"也在网页里
    // (原生按钮会被它盖住)。
    content
}
