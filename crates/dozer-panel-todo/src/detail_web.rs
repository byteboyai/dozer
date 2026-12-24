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

use crate::{MAX_TEXT_CHARS, WorkspaceState};

/// 卡片内边距。
pub const CARD_PAD: f32 = 16.0;
/// 卡片内各块之间的间距。
pub const CARD_GAP: f32 = 12.0;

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
}
