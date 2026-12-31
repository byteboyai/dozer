//! 任务详情弹窗正文(网页部分)的几何与载荷。
//!
//! 弹窗是 iced 原生绘制的独立窗口,正文区是叠在它上面的一个 wry 子 webview
//! (渲染后的 Markdown 可选中复制,双击进入 CodeMirror Markdown 编辑)。webview
//! 的矩形必须和 iced 里给它留的空位逐项对应:`view::todo_detail_card` 把顶部/底部
//! 行钉成 [`chrome_row_h`] 高、有对话时再钉一块 [`conv_block_h`] 高,这里按同一组
//! 常量反推正文矩形。精度承诺同其它弹窗里的内嵌 webview(见
//! `file_history_overlay`)。

use byteui::theme::color::{ColorScheme, current, current_scheme};
use iced_widget::core::Color;

use crate::{MAX_TEXT_CHARS, WorkspaceState};

/// 弹窗正文网页(随库构建产物)。宿主挂 webview 时用它,不各自 `include_str!`
/// 相对路径——Digger 拿不到本仓库的目录结构。
pub const DETAIL_HTML: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/todo-detail/index.html"
));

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
    // 数量由网页填:`{count}` 要原样带过去,不传参数会整条落到兜底文案。
    let keep_count = |key: &str, fallback: &str| {
        crate::i18n::t_args(key, fallback, locale, &[("count", "{count}")])
    };
    let scheme = match current_scheme() {
        ColorScheme::Dark => "dark",
        ColorScheme::Light => "light",
    };
    Some(
        serde_json::json!({
            "id": item.id,
            "text": item.text,
            "note": item.note,
            "noteBlocked": item.work_state == Some(dozer_model::TodoWorkState::Blocked),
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
                "tabTask": t("detail.tab.task", "Details"),
                "tabRequirements": t("detail.tab.requirements", "Requirement review"),
                "tabSessions": t("detail.tab.sessions", "Related sessions"),
                "tabCommits": t("detail.tab.commits", "Related commits"),
                "tabEmpty": t("detail.tab.empty", "Nothing here yet"),
                "linksConfirmed": t("detail.links.confirmed", "Commits"),
                "linksPossible": t("detail.links.possible", "Same time window, may be unrelated"),
                "linksReviewed": t("detail.links.reviewed", "Agent review"),
                "linksRejected": keep_count("detail.links.rejected", "Judged unrelated ({count})"),
                "linksDisputed": t("detail.links.disputed", "The message names this task, but the agent review says it is unrelated"),
                "linksSelfReview": t("detail.links.self_review", "Self-review"),
                "linksUncommitted": keep_count("detail.links.uncommitted", "{count} uncommitted files in the repository"),
                "linksFiles": keep_count("detail.links.files", "{count} files"),
                "linksRunning": t("detail.links.running", "now"),
                "linksOpen": t("detail.links.open", "Open"),
                "requirementsOther": t("detail.requirements.other", "Reviewed by another agent"),
                "requirementsNewChanges": t("detail.requirements.new_changes", "New commits since this review"),
                "requirementsTextChanged": t("detail.requirements.text_changed", "Task text changed since this review"),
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
                "red": hex(colors.red),
                "green": hex(colors.green),
            },
            "paths": todo.detail_paths,
            "links": todo.detail_links.as_ref().filter(|links| !links.is_empty()),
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

    fn open_detail(
        note: Option<&str>,
        state: Option<dozer_model::TodoWorkState>,
    ) -> serde_json::Value {
        let mut item: dozer_model::TodoInfo = serde_json::from_value(serde_json::json!({
            "id": 1, "project_id": 1, "text": "任务", "done": false, "rank": 0,
            "created_ms": 0, "completed_at_ms": null, "plan_date": null,
            "dispatch_session_id": null, "dispatch_at_ms": null,
        }))
        .unwrap();
        item.note = note.map(str::to_string);
        item.work_state = state;
        let ws = WorkspaceState {
            items: vec![item],
            detail_open: Some(0),
            ..Default::default()
        };
        serde_json::from_str(&payload_json(&ws, "zh-CN").unwrap()).unwrap()
    }

    #[test]
    fn payload_carries_note_and_blocked_flag() {
        use dozer_model::TodoWorkState::{Blocked, Review};
        let blocked = open_detail(Some("缺权限"), Some(Blocked));
        assert_eq!(blocked["note"], "缺权限");
        assert_eq!(blocked["noteBlocked"], true);
        assert!(blocked["colors"]["red"].as_str().unwrap().starts_with('#'));
        assert_eq!(
            open_detail(Some("做完了"), Some(Review))["noteBlocked"],
            false
        );
    }

    fn with_links(links: crate::links::DetailLinks) -> serde_json::Value {
        let item: dozer_model::TodoInfo = serde_json::from_value(serde_json::json!({
            "id": 1, "project_id": 1, "text": "任务", "done": false, "rank": 0,
            "created_ms": 0, "completed_at_ms": null, "plan_date": null,
            "dispatch_session_id": null, "dispatch_at_ms": null,
        }))
        .unwrap();
        let mut ws = WorkspaceState {
            items: vec![item],
            detail_open: Some(0),
            ..Default::default()
        };
        ws.set_detail_links(1, links);
        serde_json::from_str(&payload_json(&ws, "zh-CN").unwrap()).unwrap()
    }

    fn commit(sha: &str) -> crate::links::LinkedCommit {
        crate::links::LinkedCommit {
            sha: sha.into(),
            short: sha.into(),
            summary: "s".into(),
            files: 1,
            review: None,
        }
    }

    /// 带数量的文案交给网页填数,占位符必须原样留着。
    #[test]
    fn link_count_labels_keep_their_placeholder() {
        let labels = with_links(Default::default())["labels"].clone();
        assert_eq!(
            labels["linksUncommitted"],
            "仓库当前有 {count} 个文件未提交"
        );
        assert_eq!(labels["linksFiles"], "{count} 个文件");
        assert_eq!(labels["linksRejected"], "复核认为无关（{count}）");
    }

    #[test]
    fn payload_omits_links_when_there_is_nothing_to_show() {
        let empty = crate::links::DetailLinks {
            uncommitted: Some(0),
            ..Default::default()
        };
        assert_eq!(with_links(empty)["links"], serde_json::Value::Null);
    }

    #[test]
    fn payload_keeps_confirmed_and_possible_apart() {
        let links = with_links(crate::links::DetailLinks {
            confirmed: vec![commit("aaa")],
            possible: vec![commit("bbb")],
            ..Default::default()
        });
        assert_eq!(links["links"]["confirmed"][0]["sha"], "aaa");
        assert_eq!(links["links"]["possible"][0]["sha"], "bbb");
        assert_eq!(links["labels"]["linksPossible"], "同一时段，可能无关");
    }

    #[test]
    fn payload_keeps_review_groups_apart() {
        let mut judged = commit("ccc");
        judged.review = Some(crate::links::ReviewMark {
            belongs: false,
            reason: "别的改动".into(),
            agent: "codex".into(),
            self_review: true,
        });
        let links = with_links(crate::links::DetailLinks {
            reviewed: vec![commit("aaa")],
            rejected: vec![judged],
            ..Default::default()
        });
        assert_eq!(links["links"]["reviewed"][0]["sha"], "aaa");
        assert_eq!(
            links["links"]["rejected"][0]["review"]["reason"],
            "别的改动"
        );
        assert_eq!(links["links"]["rejected"][0]["review"]["self_review"], true);
        assert_eq!(links["labels"]["linksReviewed"], "agent 复核");
        assert_eq!(links["labels"]["linksSelfReview"], "自评");
    }

    #[test]
    fn payload_carries_requirement_reviews_and_their_labels() {
        let payload = with_links(crate::links::DetailLinks {
            requirement_reviews: vec![crate::links::RequirementBlock {
                agent: "codex".into(),
                self_review: false,
                created_ms: 1,
                new_changes: true,
                text_changed: false,
                items: vec![dozer_model::RequirementItem {
                    requirement: "要点".into(),
                    verdict: dozer_model::RequirementVerdict::Unmet,
                    reason: "依据".into(),
                }],
            }],
            ..Default::default()
        });
        let block = &payload["links"]["requirement_reviews"][0];
        assert_eq!(block["items"][0]["verdict"], "unmet");
        assert_eq!(block["new_changes"], true);
        assert_eq!(payload["labels"]["tabRequirements"], "复核要求");
        assert_eq!(payload["labels"]["requirementsOther"], "他人复核");
        assert!(
            payload["colors"]["green"]
                .as_str()
                .unwrap()
                .starts_with('#')
        );
    }

    #[test]
    fn payload_note_is_null_when_absent() {
        assert_eq!(open_detail(None, None)["note"], serde_json::Value::Null);
    }

    #[test]
    fn hex_rounds_each_channel() {
        assert_eq!(hex(Color::from_rgb8(0xFF, 0xE5, 0xB4)), "#ffe5b4");
    }
}
