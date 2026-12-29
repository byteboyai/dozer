//! 结果网格:排序、列宽、可见行。

use iced_widget::core::{Background, Border, Element, Length};
use iced_widget::{
    MouseArea, Space, button, column, container, row, scrollable, stack, text, text_editor,
};

use super::{CellValue, DriverKind, Message, QueryResult, quote_ident};

pub(crate) const ROW_HEIGHT: f32 = 24.0;
pub(crate) const COL_MIN: f32 = 64.0;
pub(crate) const COL_MAX: f32 = 360.0;
/// 单元格左右内边距。
const CELL_PAD: f32 = 8.0;
/// 行号列宽。
const ROW_NUM_WIDTH: f32 = 48.0;
/// 视口上下各多画几行。
const OVERSCAN: usize = 5;
/// 视口高度还不知道时先画这么多行。
const UNKNOWN_VIEWPORT_ROWS: usize = 100;
/// 列宽与截断只看每个值的前这么多字符,几 MB 的长文本也不卡界面。
const SCAN_CHARS: usize = 200;

/// 一个结果网格的界面状态。
#[derive(Default)]
pub(crate) struct GridState {
    pub widths: Vec<f32>,
    /// 算列宽时用的字符像素宽;字号缩放后按比例换算。
    pub char_px: f32,
    /// 换一次结果加一,用来给滚动控件换 key:与 `offset_y` 归零同步,查询
    /// 进行中或失败时旧结果的滚动位置不变。
    pub generation: u64,
    pub offset_y: f32,
    pub viewport_h: f32,
    pub selected: Option<(usize, usize)>,
    /// 选中格的全文,只读。
    pub detail: text_editor::Content,
}

impl GridState {
    /// 新结果落地:重算列宽,回到顶部,取消选中。
    pub fn reset(&mut self, result: Option<&QueryResult>) {
        self.char_px = char_px();
        self.widths = result
            .map(|r| column_widths(r, self.char_px))
            .unwrap_or_default();
        self.offset_y = 0.0;
        self.generation += 1;
        self.selected = None;
        self.detail = text_editor::Content::new();
    }

    /// 选中一个单元格并装入它的全文;越界则什么都不做。
    pub fn select(&mut self, result: &QueryResult, row: usize, column: usize) {
        let Some(value) = result.rows.get(row).and_then(|r| r.get(column)) else {
            return;
        };
        self.selected = Some((row, column));
        self.detail = text_editor::Content::with_text(&detail_text(value));
    }
}

/// 详情里显示的全文:JSON 对象/数组缩进,其余原样。
/// 画图时实际采用的纵向滚动量:不超过当前视口下能滚的最大值。内容整个放得下时
/// 滚动区不会再发滚动消息,记着的旧值要靠这里归零。`viewport_h` 未知时原样返回。
pub(crate) fn effective_offset(offset_y: f32, rows: usize, viewport_h: f32) -> f32 {
    if viewport_h <= 0.0 {
        return offset_y;
    }
    let content_h = (rows + 1) as f32 * ROW_HEIGHT;
    offset_y.min((content_h - viewport_h).max(0.0))
}

pub(crate) fn detail_text(cell: &CellValue) -> String {
    let raw = cell_text(cell);
    if raw.trim_start().starts_with(['{', '['])
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(raw)
        && let Ok(pretty) = serde_json::to_string_pretty(&value)
    {
        return pretty;
    }
    raw.to_string()
}

/// 网格用等宽代码字体,字宽约 0.6 em。
fn char_px() -> f32 {
    byteui::theme::font::caption_sm() as f32 * 0.6
}

fn char_width(c: char) -> usize {
    if c as u32 >= 0x2E80 { 2 } else { 1 }
}

pub(crate) fn display_width(s: &str) -> usize {
    s.chars().take(SCAN_CHARS).map(char_width).sum()
}

fn first_line(s: &str) -> &str {
    s.split(['\n', '\r']).next().unwrap_or_default()
}

pub(crate) fn cell_text(cell: &CellValue) -> &str {
    match cell {
        CellValue::Text(s) => s,
        CellValue::Null => "NULL",
        CellValue::Unreadable(s) => s,
    }
}

pub(crate) fn column_widths(result: &QueryResult, char_px: f32) -> Vec<f32> {
    result
        .columns
        .iter()
        .enumerate()
        .map(|(i, name)| {
            // 表头多留两个字符给排序箭头。
            let mut chars = display_width(name) + 2;
            for row in &result.rows {
                if let Some(cell) = row.get(i) {
                    let head: String = cell_text(cell).chars().take(SCAN_CHARS).collect();
                    chars = chars.max(display_width(first_line(&head)));
                }
            }
            (chars as f32 * char_px + CELL_PAD * 2.0).clamp(COL_MIN, COL_MAX)
        })
        .collect()
}

/// 单元格里显示的文字:只取首行,放不下或还有后续行时以 `…` 结尾。
pub(crate) fn fit_cell(s: &str, width: f32, char_px: f32) -> String {
    let room = ((width - CELL_PAD * 2.0) / char_px).max(1.0) as usize;
    let mut used = 0;
    let mut end = 0;
    let mut fits = true;
    for (at, c) in s.char_indices() {
        if c == '\n' || c == '\r' {
            fits = false;
            break;
        }
        if used + char_width(c) > room {
            fits = false;
            break;
        }
        used += char_width(c);
        end = at + c.len_utf8();
    }
    if fits {
        return s.to_string();
    }
    let mut kept = s[..end].to_string();
    // 给省略号腾一格。
    while used + 1 > room {
        let Some(c) = kept.pop() else { break };
        used -= char_width(c);
    }
    kept.push('…');
    kept
}

pub(crate) fn visible_range(
    offset_y: f32,
    viewport_h: f32,
    total: usize,
    overscan: usize,
) -> std::ops::Range<usize> {
    if viewport_h <= 0.0 {
        return 0..total.min(UNKNOWN_VIEWPORT_ROWS);
    }
    let count = (viewport_h / ROW_HEIGHT).ceil() as usize;
    // 结果变短后旧的滚动位置可能越界,夹回最后一屏。
    let first = ((offset_y.max(0.0) / ROW_HEIGHT) as usize).min(total.saturating_sub(count));
    let start = first.saturating_sub(overscan);
    let end = first.saturating_add(count + overscan).min(total);
    start..end
}

fn cell<'a>(
    content: String,
    width: f32,
    color: iced_widget::core::Color,
) -> iced_widget::Container<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    container(
        text(content)
            .size(byteui::theme::font::caption_sm())
            .font(crate::assets::fonts::code_font())
            .shaping(iced_widget::core::text::Shaping::Advanced)
            .wrapping(iced_widget::core::text::Wrapping::None)
            .color(color),
    )
    .width(Length::Fixed(width))
    .height(Length::Fixed(ROW_HEIGHT))
    .padding([4.0, CELL_PAD])
    .clip(true)
}

fn filled(color: iced_widget::core::Color) -> impl Fn(&iced_widget::Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        ..container::Style::default()
    }
}

/// 画结果网格。`sort` 为 `Some((驱动, 当前 ORDER BY))` 时列头可点排序;
/// 查询结果与 Mongo 传 `None`。
pub(crate) fn view_grid<'a>(
    tab_id: usize,
    result: &'a QueryResult,
    grid: &'a GridState,
    sort: Option<(DriverKind, &'a str)>,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    let now = char_px();
    let scale = if grid.char_px > 0.0 {
        now / grid.char_px
    } else {
        1.0
    };
    let widths: Vec<f32> = (0..result.columns.len())
        .map(|i| grid.widths.get(i).copied().unwrap_or(COL_MIN) * scale)
        .collect();

    let mut header = row![cell("#".into(), ROW_NUM_WIDTH, colors.dim)];
    for (name, width) in result.columns.iter().zip(&widths) {
        let arrow = match sort.and_then(|(kind, order_by)| sort_of(kind, order_by, name)) {
            Some(SortDir::Asc) => " ↑",
            Some(SortDir::Desc) => " ↓",
            None => "",
        };
        let label = cell(
            fit_cell(&format!("{name}{arrow}"), *width, now),
            *width,
            colors.cream,
        );
        header = header.push(if sort.is_some() {
            Element::from(
                button(label)
                    .padding(0)
                    .on_press(Message::BrowseSort(tab_id, name.clone()))
                    .style(|_t: &iced_widget::Theme, _s| button::Style::default()),
            )
        } else {
            label.into()
        });
    }

    let total = result.rows.len();
    let offset_y = effective_offset(grid.offset_y, total, grid.viewport_h);
    let range = visible_range(offset_y, grid.viewport_h, total, OVERSCAN);
    let mut body = column![
        Space::new().height(Length::Fixed(ROW_HEIGHT)),
        Space::new().height(Length::Fixed(range.start as f32 * ROW_HEIGHT)),
    ];
    for r in range.clone() {
        let mut line = row![cell((r + 1).to_string(), ROW_NUM_WIDTH, colors.dim)];
        for (c, (value, width)) in result.rows[r].iter().zip(&widths).enumerate() {
            let color = match value {
                CellValue::Text(_) => colors.body,
                CellValue::Null | CellValue::Unreadable(_) => colors.dim,
            };
            let mut content = cell(fit_cell(cell_text(value), *width, now), *width, color);
            if grid.selected == Some((r, c)) {
                let gold = colors.gold;
                content = content.style(move |_| container::Style {
                    border: Border {
                        color: gold,
                        width: 1.0,
                        radius: 0.0.into(),
                    },
                    ..container::Style::default()
                });
            }
            line = line.push(
                MouseArea::new(content)
                    .on_press(Message::CellSelected(tab_id, r, c))
                    .on_right_press(Message::CellContextMenu(tab_id, r, c)),
            );
        }
        body = body.push(if r % 2 == 1 {
            let stripe = iced_widget::core::Color {
                a: 0.04,
                ..colors.cream
            };
            Element::from(container(line).style(filled(stripe)))
        } else {
            line.into()
        });
    }
    body = body.push(Space::new().height(Length::Fixed((total - range.end) as f32 * ROW_HEIGHT)));

    // 表头叠在内容上、按纵向滚动量下移:横向随内容走,纵向固定在视口顶部。
    let pinned = column![
        Space::new().height(Length::Fixed(offset_y)),
        // 不透明:否则滚动后点表头会点到压在下面、看不见的单元格。
        iced_widget::opaque(container(header).style(filled(colors.bg))),
    ];
    let scroll = scrollable(stack![body, pinned])
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(scrollable::Direction::Both {
            vertical: byteui::interaction::scrollbar::scrollbar(),
            horizontal: byteui::interaction::scrollbar::scrollbar(),
        })
        .on_scroll(move |viewport| {
            Message::GridScrolled(
                tab_id,
                viewport.absolute_offset().y,
                viewport.bounds().height,
            )
        })
        .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style());
    // 按(页签, 第几份结果)换 key,新结果从头开始滚。
    let keyed = iced_widget::keyed_column([((tab_id, grid.generation), Element::from(scroll))])
        .width(Length::Fill)
        .height(Length::Fill);
    // 视口高度变化(关掉详情条、拉大窗口)不一定触发滚动消息,单独量。
    iced_widget::sensor(keyed)
        .on_show(move |size| Message::GridShown(tab_id, size.height))
        .on_resize(move |size| Message::GridResized(tab_id, size.height))
        .into()
}

/// 单元格右键菜单。
#[cfg(target_os = "macos")]
pub(crate) fn cell_menu_items(
    ws_state: &super::WorkspaceState,
    tab_id: usize,
    row: usize,
    column: usize,
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    use crate::chrome::native_menu::Item;
    let result = match ws_state.content().content(tab_id) {
        Some(super::TabContent::Browse(b)) => b.result.as_ref(),
        Some(super::TabContent::Query(q)) => match &q.result {
            Some(super::QueryOutcome::Rows(result)) => Some(result),
            _ => None,
        },
        None => None,
    };
    let Some(result) = result else {
        return Vec::new();
    };
    let (Some(name), Some(value)) = (
        result.columns.get(column),
        result.rows.get(row).and_then(|r| r.get(column)),
    ) else {
        return Vec::new();
    };
    vec![
        Item::entry(
            None,
            super::t("cell.copy_value", "Copy Cell", locale),
            Message::CopyText(cell_text(value).to_string()),
        ),
        Item::entry(
            None,
            super::t("cell.copy_row", "Copy Row (JSON)", locale),
            Message::CopyText(super::to_json(&QueryResult {
                columns: result.columns.clone(),
                rows: vec![result.rows[row].clone()],
                truncated: false,
            })),
        ),
        Item::entry(
            None,
            super::t("cell.copy_column", "Copy Column Name", locale),
            Message::CopyText(name.clone()),
        ),
    ]
}

/// 网格下方的单元格详情条;没有选中格时为 `None`。
pub(crate) fn view_detail<'a>(
    tab_id: usize,
    result: &'a QueryResult,
    grid: &'a GridState,
    locale: &str,
) -> Option<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>> {
    let (r, c) = grid.selected?;
    let name = result.columns.get(c)?;
    let value = result.rows.get(r)?.get(c)?;
    let colors = byteui::theme::color::current();
    let link = |label: String, message: Message| {
        button(text(label).size(byteui::theme::font::caption_sm()))
            .padding([2.0, 8.0])
            .on_press(message)
            .style(move |_t: &iced_widget::Theme, _s| button::Style {
                background: None,
                text_color: colors.cyan,
                ..button::Style::default()
            })
    };
    let title = super::t_args(
        "cell.title",
        "{column} (row {row})",
        locale,
        &[("column", name), ("row", &(r + 1).to_string())],
    );
    let head = row![
        container(
            text(title)
                .size(byteui::theme::font::caption_sm())
                .color(colors.cream)
        )
        .width(Length::Fill),
        link(
            super::t("cell.copy", "Copy", locale),
            Message::CopyText(cell_text(value).to_string()),
        ),
        link("×".into(), Message::CellDetailClose(tab_id)),
    ]
    .align_y(iced_widget::core::Alignment::Center);
    let id = iced_widget::core::widget::Id::new("db-cell-detail");
    let body = text_editor(&grid.detail)
        .id(id.clone())
        .font(crate::assets::fonts::code_font())
        .size(byteui::theme::font::caption_sm())
        .height(Length::Fill)
        .on_action(move |action| Message::CellDetailAction(tab_id, action));
    Some(
        column![head, super::wrap_form_input(body, id, false)]
            .spacing(4)
            .height(Length::Fixed(140.0))
            .into(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortDir {
    Asc,
    Desc,
}

/// ORDER BY 框里的内容是否正是按这一列排序(列头点击写进去的那种)。
pub(crate) fn sort_of(kind: DriverKind, order_by: &str, column: &str) -> Option<SortDir> {
    let rest = order_by.trim().strip_prefix(&quote_ident(kind, column))?;
    match rest {
        " ASC" => Some(SortDir::Asc),
        " DESC" => Some(SortDir::Desc),
        _ => None,
    }
}

/// 点列头之后的 ORDER BY:无 → ASC → DESC → 无。
pub(crate) fn next_order_by(kind: DriverKind, order_by: &str, column: &str) -> String {
    let dir = match sort_of(kind, order_by, column) {
        None => "ASC",
        Some(SortDir::Asc) => "DESC",
        Some(SortDir::Desc) => return String::new(),
    };
    format!("{} {dir}", quote_ident(kind, column))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(columns: &[&str], rows: &[&[&str]]) -> QueryResult {
        QueryResult {
            columns: columns.iter().map(|c| c.to_string()).collect(),
            rows: rows
                .iter()
                .map(|r| r.iter().map(|c| CellValue::Text(c.to_string())).collect())
                .collect(),
            truncated: false,
        }
    }

    #[test]
    fn display_width_counts_wide_characters_twice_and_stops_early() {
        assert_eq!(display_width("ab中"), 4);
        assert_eq!(display_width(&"x".repeat(5_000_000)), 200);
    }

    #[test]
    fn column_widths_are_clamped() {
        assert_eq!(
            column_widths(&QueryResult::default(), 7.0),
            Vec::<f32>::new()
        );
        assert_eq!(column_widths(&result(&["id"], &[&["1"]]), 7.0), [COL_MIN]);
        let long = "x".repeat(500);
        let wide = column_widths(&result(&["id"], &[&[long.as_str()]]), 7.0);
        assert_eq!(wide, [COL_MAX]);
    }

    #[test]
    fn cells_show_one_line_and_mark_what_is_cut() {
        assert_eq!(fit_cell("short", 300.0, 7.0), "short");
        assert_eq!(fit_cell("line1\nline2", 300.0, 7.0), "line1…");
        let cut = fit_cell(&"中".repeat(100), 100.0, 7.0);
        assert!(cut.ends_with('…') && display_width(&cut) <= 13, "{cut}");
    }

    #[test]
    fn only_rows_near_the_viewport_are_built() {
        assert_eq!(visible_range(0.0, 240.0, 500, 5), 0..15);
        assert_eq!(visible_range(99_999.0, 240.0, 3, 5), 0..3);
        assert_eq!(visible_range(0.0, 0.0, 500, 5), 0..100);
        assert_eq!(visible_range(0.0, 240.0, 0, 5), 0..0);
        assert_eq!(visible_range(2400.0, 240.0, 500, 5), 95..115);
    }

    #[test]
    fn a_remembered_scroll_never_exceeds_what_can_be_scrolled() {
        // 3 行加表头只有 96 高,放得进 200 的视口:不该还记着滚下去的量。
        assert_eq!(effective_offset(40.0, 3, 200.0), 0.0);
        assert_eq!(effective_offset(40.0, 100, 240.0), 40.0);
        assert_eq!(
            effective_offset(10_000.0, 10, 120.0),
            11.0 * ROW_HEIGHT - 120.0
        );
    }

    #[test]
    fn detail_shows_json_indented_and_everything_else_verbatim() {
        let text = |s: &str| detail_text(&CellValue::Text(s.into()));
        assert_eq!(text("{\"a\":1}"), "{\n  \"a\": 1\n}");
        assert_eq!(text("42"), "42");
        assert_eq!(text("{oops"), "{oops");
        assert_eq!(detail_text(&CellValue::Null), "NULL");
    }

    #[test]
    fn only_a_new_result_changes_the_scroll_key() {
        let mut grid = GridState {
            offset_y: 500.0,
            ..GridState::default()
        };
        let before = grid.generation;
        grid.reset(None);
        assert_ne!(grid.generation, before);
        assert_eq!(grid.offset_y, 0.0);
    }

    #[test]
    fn header_clicks_cycle_through_the_sort_directions() {
        let k = DriverKind::Postgres;
        assert_eq!(next_order_by(k, "", "title"), "\"title\" ASC");
        assert_eq!(next_order_by(k, "\"title\" ASC", "title"), "\"title\" DESC");
        assert_eq!(next_order_by(k, "\"title\" DESC", "title"), "");
        assert_eq!(next_order_by(k, "id ASC, name", "title"), "\"title\" ASC");
        assert_eq!(sort_of(k, "\"title\" DESC", "title"), Some(SortDir::Desc));
    }
}
