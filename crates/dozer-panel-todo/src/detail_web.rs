//! 任务详情弹窗正文(网页部分)的几何与载荷。
//!
//! 弹窗是 iced 原生绘制的独立窗口,正文区是叠在它上面的一个 wry 子 webview
//! (渲染后的 Markdown 可选中复制,双击进入 CodeMirror Markdown 编辑)。webview
//! 的矩形必须和 iced 里给它留的空位逐项对应:`view::todo_detail_card` 把顶部/底部
//! 行钉成 [`chrome_row_h`] 高、有对话时再钉一块 [`conv_block_h`] 高,这里按同一组
//! 常量反推正文矩形。精度承诺同其它弹窗里的内嵌 webview(见
//! `edit_history_overlay::diff_area_bounds`)。

use byteui::theme::color::{ColorScheme, current, current_scheme};
use iced_widget::core::Color;

use crate::{DetailMenu, MAX_TEXT_CHARS, WorkspaceState};

/// 卡片内边距。
pub const CARD_PAD: f32 = 16.0;
/// 卡片内各块之间的间距。
pub const CARD_GAP: f32 = 12.0;

/// 详情弹窗下拉菜单的内容宽度(不含面板 padding)与距卡片右/上下的留白。
/// `view::detail_menu_overlay` 渲染菜单、这里计算 webview 避让区域共用同一份值。
pub const MENU_STATUS_W: f32 = 150.0;
pub const MENU_CATEGORY_W: f32 = 200.0;
pub const MENU_CALENDAR_W: f32 = 260.0;
pub const MENU_PANEL_PAD: f32 = 6.0;
pub const MENU_STATUS_RIGHT: f32 = 48.0;
pub const MENU_CATEGORY_RIGHT: f32 = 110.0;
pub const MENU_CALENDAR_RIGHT: f32 = 40.0;
/// webview 与菜单面板之间留的缝。
pub const MENU_GAP: f32 = 12.0;
/// 菜单浮层在卡片上下各留的边距(`view::detail_menu_overlay` 的 padding)。
pub const MENU_VERTICAL_PAD: f32 = 52.0;

/// 菜单面板的保守高度(含面板内边距,不含 `MENU_VERTICAL_PAD`)。
/// webview 改为在竖直方向避让(保持全宽,只让出底部菜单区域),按最坏情况
/// 估算高度:宁可多让一点也不能让 webview 盖住菜单。
pub fn menu_panel_height(menu: DetailMenu) -> f32 {
    match menu {
        DetailMenu::Status => 205.0,
        // 分类列表本身 max_height(260) + 面板 padding 12。
        DetailMenu::Category => 285.0,
        // 月历 6 行日期 + 头部 + 星期行 + 间距 + 面板 padding。
        DetailMenu::Calendar => 255.0,
    }
}

pub fn menu_content_width(menu: DetailMenu) -> f32 {
    match menu {
        DetailMenu::Status => MENU_STATUS_W,
        DetailMenu::Category => MENU_CATEGORY_W,
        DetailMenu::Calendar => MENU_CALENDAR_W,
    }
}

pub fn menu_right_pad(menu: DetailMenu) -> f32 {
    match menu {
        DetailMenu::Status => MENU_STATUS_RIGHT,
        DetailMenu::Category => MENU_CATEGORY_RIGHT,
        DetailMenu::Calendar => MENU_CALENDAR_RIGHT,
    }
}

/// 菜单面板在卡片逻辑坐标系里的左缘 x(面板右缘 = card_w - right_pad,
/// 宽度 = 内容宽度 + 左右 padding)。
pub fn menu_panel_left(card_w: f32, menu: DetailMenu) -> f32 {
    card_w - menu_right_pad(menu) - (menu_content_width(menu) + 2.0 * MENU_PANEL_PAD)
}

/// 顶部行 / 底部行的固定高度:图标按钮(图标 + 上下各 4 的 padding)。
pub fn chrome_row_h() -> f32 {
    byteui::theme::icon_size::row() + 8.0
}

/// 有对话记录的任务,正文下面那块(对话头/状态/回合/回复框)的固定高度。
pub fn conv_block_h() -> f32 {
    byteui::theme::font::body() as f32 * 12.0
}

/// 正文 webview 在**卡片自身逻辑坐标系**里的矩形 `(x, y, w, h)`。
pub fn web_rect(card_w: f32, card_h: f32, has_conversation: bool) -> (f32, f32, f32, f32) {
    let row = chrome_row_h();
    let (gaps, extra) = if has_conversation {
        (3.0, conv_block_h())
    } else {
        (2.0, 0.0)
    };
    let x = CARD_PAD;
    let y = CARD_PAD + row + CARD_GAP;
    let w = (card_w - 2.0 * CARD_PAD).max(0.0);
    let h = (card_h - 2.0 * CARD_PAD - 2.0 * row - gaps * CARD_GAP - extra).max(0.0);
    (x, y, w, h)
}

/// 同上,但下拉菜单展开时把 webview 的底边缩到菜单面板上方(避开菜单区域)。
/// wry 子视图恒在原生 iced 内容之上,如果不避让就会把菜单盖住;菜单统一贴底
/// 弹出,这里保持正文全宽、只缩短高度,避免正文被挤成窄栏后整段重排。
pub fn web_rect_with_menu(
    card_w: f32,
    card_h: f32,
    has_conversation: bool,
    menu: Option<DetailMenu>,
) -> (f32, f32, f32, f32) {
    let (x, y, w, h) = web_rect(card_w, card_h, has_conversation);
    let Some(menu) = menu else {
        return (x, y, w, h);
    };
    let menu_top = card_h - MENU_VERTICAL_PAD - menu_panel_height(menu);
    let h = (menu_top - MENU_GAP - y).min(h).max(0.0);
    (x, y, w, h)
}

fn hex(c: Color) -> String {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b))
}

/// 推给网页的整份状态(JSON 字符串)。没有打开的任务时 `None`。
pub fn payload_json(todo: &WorkspaceState, locale: &str) -> Option<String> {
    let item = todo.items().get(todo.detail_open_idx()?)?;
    let colors = current();
    let t = |key: &str, fallback: &str| crate::i18n::t(key, fallback, locale);
    let scheme = match current_scheme() {
        ColorScheme::Dark => "dark",
        ColorScheme::Light => "light",
    };
    Some(
        serde_json::json!({
            "id": item.id,
            "text": item.text,
            "maxChars": MAX_TEXT_CHARS,
            "scheme": scheme,
            "labels": {
                "save": t("detail.save", "Save"),
                "cancel": t("detail.cancel", "Cancel"),
                "hint": t("detail.edit_hint", "Markdown · ⌘↩ save · Esc cancel"),
                "empty": t("detail.edit_empty", "Content cannot be empty"),
                "tooLong": t("detail.edit_too_long", "Content is too long"),
                "back": t("detail.file.back", "Back to task"),
                "openInPreview": t("detail.file.open_in_preview", "Open in preview"),
                "truncated": t("detail.file.truncated", "Only part of the file is shown"),
            },
            "colors": {
                "bg": hex(colors.panel),
                "body": hex(colors.body),
                "cream": hex(colors.cream),
                "dim": hex(colors.dim),
                "gold": hex(colors.gold),
                "cyan": hex(colors.cyan),
                "border": hex(colors.border),
                "card": hex(colors.card),
                "tab-hover": hex(colors.tab_hover),
            },
            "paths": todo.detail_paths,
            "file": todo.detail_file.as_ref().map(|f| {
                serde_json::json!({
                    "rel_path": f.rel_path,
                    "line": f.line,
                    "text": f.text,
                    "notice": f.notice,
                    "kind": f.kind,
                })
            }),
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_rect_leaves_room_for_the_pinned_rows() {
        let (x, y, w, h) = web_rect(800.0, 480.0, false);
        assert_eq!(x, CARD_PAD);
        assert_eq!(y, CARD_PAD + chrome_row_h() + CARD_GAP);
        assert_eq!(w, 800.0 - 2.0 * CARD_PAD);
        // 顶/底两行 + 两个间隙 + 上下内边距之外都归正文。
        assert!((y + h + CARD_GAP + chrome_row_h() + CARD_PAD - 480.0).abs() < 0.01);
    }

    #[test]
    fn a_conversation_takes_its_block_out_of_the_body() {
        let plain = web_rect(800.0, 480.0, false).3;
        let conv = web_rect(800.0, 480.0, true).3;
        assert!((plain - conv - (CARD_GAP + conv_block_h())).abs() < 0.01);
    }

    #[test]
    fn tiny_cards_do_not_go_negative() {
        let (_, _, w, h) = web_rect(10.0, 10.0, true);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn hex_rounds_each_channel() {
        assert_eq!(hex(Color::from_rgb8(0xFF, 0xE5, 0xB4)), "#ffe5b4");
    }

    #[test]
    fn open_menu_shortens_the_webview_but_keeps_full_width() {
        let (px, _py, pw, ph) = web_rect(576.0, 480.0, false);
        for menu in [
            DetailMenu::Status,
            DetailMenu::Category,
            DetailMenu::Calendar,
        ] {
            let (x, y, w, h) = web_rect_with_menu(576.0, 480.0, false, Some(menu));
            assert_eq!((x, w), (px, pw), "{menu:?} 打开时正文保持全宽");
            assert!(h < ph, "{menu:?} 打开时正文高度应缩短");
            assert!(h > 0.0, "{menu:?} 打开时正文仍应可见");
            let menu_top = 480.0 - MENU_VERTICAL_PAD - menu_panel_height(menu);
            assert!(
                y + h <= menu_top - MENU_GAP + 0.01,
                "{menu:?} webview 底边不能盖住菜单"
            );
        }
        let plain = web_rect_with_menu(576.0, 480.0, false, None);
        assert_eq!(plain, web_rect(576.0, 480.0, false));
    }
}
