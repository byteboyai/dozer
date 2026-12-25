//! 记忆详情网页(`memory-content`)与宿主之间的协议:推给页面的载荷、页面发回
//! 的事件,以及事件到面板消息的映射。不含 webview 句柄与几何。
//!
//! 页面只负责呈现与编辑;草稿和读写结果仍以 [`WorkspaceState`] 为准。“提升为
//! 规则”表单、规则漂移对照、页签关闭确认条打开时回到原生绘制(见
//! [`web_wanted`])。

use dozer_model::{ReviewAction, ReviewState, RuleDrift, RuleResolution};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::i18n::{t, t_args};
use crate::state::comes_back_on_sync;
use crate::view::{relative_time_text, review_label, source_label, state_label};
use crate::{Message, RuleMessage, WorkspaceState};

pub const PROTOCOL_VERSION: u32 = 1;

/// 网页的三个静态文件;只认确切文件名。
pub fn serve_memory_content(path: &str) -> Option<(&'static str, &'static [u8])> {
    match path {
        "host.html" => Some((
            "text/html",
            include_bytes!("../assets/memory-content/host.html"),
        )),
        "memory-content.js" => Some((
            "text/javascript",
            include_bytes!("../assets/memory-content/memory-content.js"),
        )),
        "memory-content.css" => Some((
            "text/css",
            include_bytes!("../assets/memory-content/memory-content.css"),
        )),
        _ => None,
    }
}
/// 页面发回的单条事件上限(正文随事件回传)。
pub const MAX_EVENT_BYTES: usize = 2 * 1024 * 1024;

/// 此刻右侧详情是否由网页呈现。
pub fn web_wanted(state: &WorkspaceState) -> bool {
    state.memory_front()
        && state.memory_detail.is_some()
        && state.rule_draft.is_none()
        && !drifted(state)
        && !state
            .memory_close_confirm
            .is_some_and(|id| Some(id) == state.active_memory_tab)
}

fn drifted(state: &WorkspaceState) -> bool {
    state
        .shown_rule()
        .is_some_and(|r| r.drift != RuleDrift::None)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Confirm,
    Reject,
    Obsolete,
    AcceptRevision,
    DiscardRevision,
    Promote,
    Demote,
    Edit,
    Delete,
}

impl Action {
    fn wire(self) -> &'static str {
        match self {
            Action::Confirm => "confirm",
            Action::Reject => "reject",
            Action::Obsolete => "obsolete",
            Action::AcceptRevision => "accept_revision",
            Action::DiscardRevision => "discard_revision",
            Action::Promote => "promote",
            Action::Demote => "demote",
            Action::Edit => "edit",
            Action::Delete => "delete",
        }
    }

    fn of_review(action: ReviewAction) -> Action {
        match action {
            ReviewAction::Confirm => Action::Confirm,
            ReviewAction::Reject => Action::Reject,
            ReviewAction::MarkObsolete => Action::Obsolete,
            ReviewAction::AcceptRevision => Action::AcceptRevision,
            ReviewAction::DiscardRevision => Action::DiscardRevision,
        }
    }

    fn review(self) -> Option<ReviewAction> {
        match self {
            Action::Confirm => Some(ReviewAction::Confirm),
            Action::Reject => Some(ReviewAction::Reject),
            Action::Obsolete => Some(ReviewAction::MarkObsolete),
            Action::AcceptRevision => Some(ReviewAction::AcceptRevision),
            Action::DiscardRevision => Some(ReviewAction::DiscardRevision),
            _ => None,
        }
    }
}

/// 页面发回的事件。除 `ready`/`failed` 外都带记忆 id:换了条目后迟到的事件丢弃。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebEvent {
    Ready,
    Failed {
        reason: String,
    },
    Action {
        id: i64,
        action: Action,
    },
    Draft {
        id: i64,
        category: String,
        description: String,
        body: String,
    },
    Save {
        id: i64,
        category: String,
        description: String,
        body: String,
    },
    Overwrite {
        id: i64,
        category: String,
        description: String,
        body: String,
    },
    EditCancel {
        id: i64,
    },
    DeleteConfirm {
        id: i64,
    },
    DeleteCancel {
        id: i64,
    },
}

pub fn parse_event(body: &str) -> Result<WebEvent, String> {
    if body.len() > MAX_EVENT_BYTES {
        return Err("事件超过长度上限".to_string());
    }
    serde_json::from_str(body).map_err(|e| e.to_string())
}

/// 事件对应的面板消息;记忆 id 对不上、或动作当前不提供时什么都不做。
pub fn messages_for(state: &WorkspaceState, event: WebEvent) -> Vec<Message> {
    let id = match &event {
        WebEvent::Ready | WebEvent::Failed { .. } => return Vec::new(),
        WebEvent::Action { id, .. }
        | WebEvent::Draft { id, .. }
        | WebEvent::Save { id, .. }
        | WebEvent::Overwrite { id, .. }
        | WebEvent::EditCancel { id }
        | WebEvent::DeleteConfirm { id }
        | WebEvent::DeleteCancel { id } => *id,
    };
    if !web_wanted(state) || state.memory_detail.as_ref().is_none_or(|d| d.id != id) {
        return Vec::new();
    }
    let draft = |category, description, body| Message::MemoryEditDraft {
        kind: category,
        description,
        body,
    };
    match event {
        WebEvent::Action { action, .. } => {
            if !offered_actions(state).contains(&action) {
                return Vec::new();
            }
            vec![match action {
                Action::Edit => Message::MemoryEditStart,
                Action::Delete => Message::MemoryDeleteRequest(id),
                Action::Promote => Message::Rule(RuleMessage::PromoteStart),
                Action::Demote => Message::Rule(RuleMessage::Resolve(RuleResolution::Demote)),
                other => match other.review() {
                    Some(review) => Message::MemoryReview(id, review),
                    None => return Vec::new(),
                },
            }]
        }
        WebEvent::Draft {
            category,
            description,
            body,
            ..
        } => vec![draft(category, description, body)],
        WebEvent::Save {
            category,
            description,
            body,
            ..
        } => {
            if !state.detail_actions().unwrap_or_default().edit {
                return Vec::new();
            }
            vec![
                draft(category, description, body),
                Message::MemoryEditSubmit,
            ]
        }
        WebEvent::Overwrite {
            category,
            description,
            body,
            ..
        } => {
            if !state.detail_actions().unwrap_or_default().edit {
                return Vec::new();
            }
            vec![
                draft(category, description, body),
                Message::MemoryEditOverwrite,
            ]
        }
        WebEvent::EditCancel { .. } => vec![Message::MemoryEditCancel],
        WebEvent::DeleteConfirm { .. } => {
            if state.memory_delete_pending != Some(id) {
                return Vec::new();
            }
            vec![Message::MemoryDeleteConfirm]
        }
        WebEvent::DeleteCancel { .. } => vec![Message::MemoryDeleteCancel],
        WebEvent::Ready | WebEvent::Failed { .. } => Vec::new(),
    }
}

/// 动作条上的按钮,顺序即显示顺序。编辑中不给裁示与规则按钮。
fn offered_actions(state: &WorkspaceState) -> Vec<Action> {
    let offered = state.detail_actions().unwrap_or_default();
    let mut actions = Vec::new();
    if state.memory_edit_draft.is_none() {
        actions.extend(offered.review.iter().copied().map(Action::of_review));
        if offered.promote {
            actions.push(Action::Promote);
        }
        if offered.demote {
            actions.push(Action::Demote);
        }
    }
    if offered.edit {
        actions.push(Action::Edit);
    }
    if offered.delete {
        actions.push(Action::Delete);
    }
    actions
}

fn action_button(action: Action, locale: &str) -> Value {
    let (label, tone) = match action.review() {
        Some(review) => (
            review_label(review, locale),
            match review {
                ReviewAction::Confirm | ReviewAction::AcceptRevision => "primary",
                ReviewAction::Reject => "danger",
                ReviewAction::MarkObsolete | ReviewAction::DiscardRevision => "plain",
            },
        ),
        None => match action {
            Action::Promote => (
                t("memory.rule.promote", "Promote to project rule", locale),
                "primary",
            ),
            Action::Demote => (
                t("memory.rule.demote", "Remove from project rules", locale),
                "danger",
            ),
            Action::Edit => (t("memory.detail.edit", "Edit", locale), "plain"),
            _ => (t("memory.detail.delete", "Delete", locale), "danger"),
        },
    };
    json!({ "action": action.wire(), "label": label, "tone": tone })
}

/// 页面要呈现的整份状态;[`web_wanted`] 为假时返回 `None`。
pub fn payload(state: &WorkspaceState, locale: &str, now_ms: u64) -> Option<Value> {
    if !web_wanted(state) {
        return None;
    }
    let detail = state.memory_detail.as_ref()?;
    let offered = state.detail_actions().unwrap_or_default();

    let delete_confirm = (offered.delete && state.memory_delete_pending.is_some()).then(|| {
        json!({
            "text": t(
                "memory.delete.confirm_text",
                "Delete this memory? Its history will be kept.",
                locale,
            ),
            // 同步来的记忆删不掉:下次同步又会建出来。
            "hint": comes_back_on_sync(detail).then(|| t(
                "memory.delete.mirror_hint",
                "It is synced from an agent memory file and will come back on the next \
                 sync; use Reject or Mark obsolete instead.",
                locale,
            )),
            "confirm": t("memory.delete.confirm", "Confirm delete", locale),
            "cancel": t("memory.cancel", "Cancel", locale),
        })
    });

    let mut notes = Vec::new();
    let is_rule = detail.review_state == ReviewState::Rule || state.shown_rule().is_some();
    if detail.review_state == ReviewState::Rule
        && let Some(error) = &state.rules_error
    {
        notes.push(json!({
            "tone": "warn",
            "text": crate::rules::view::load_error_text(error, locale),
        }));
    }
    if is_rule && state.memory_edit_draft.is_none() {
        notes.push(json!({ "tone": "dim", "text": t(
            "memory.rule.edit_affects_repo",
            "This rule is stored in docs/dozer-rules.md in your repository. Deleting, \
             rejecting, marking obsolete, or accepting a revision changes that file.",
            locale,
        )}));
        if detail.revision.is_some() {
            notes.push(json!({ "tone": "warn", "text": t(
                "memory.rule.warning",
                "This goes into git, and every agent reads it before starting work. Do \
                 not write passwords or keys; only write where to get them.",
                locale,
            )}));
        }
    }

    let editing = state.memory_edit_draft.as_ref().map(|draft| {
        let conflict = state.edit_conflicts().then(|| {
            json!({
                "text": t(
                    "memory.edit.conflict",
                    "This memory changed after you started editing. The version stored now is \
                     shown below; your draft is kept.",
                    locale,
                ),
                "overwrite": offered.edit.then(|| t(
                    "memory.edit.overwrite",
                    "Overwrite it with my draft",
                    locale,
                )),
            })
        });
        json!({
            "category": draft.kind,
            "description": draft.description,
            "body": draft.body.text(),
            "conflict": conflict,
            "can_save": offered.edit,
        })
    });

    let version = |kind: &str, description: &str, body: &str| {
        json!({
            "category": kind, "description": description, "body": body,
        })
    };
    let revision = detail.revision.as_ref().map(|r| {
        let mut value = version(&r.kind, &r.description, &r.body);
        value["heading"] = json!(t_args(
            "memory.revision.proposed",
            "Proposed revision by {author} at {time}",
            locale,
            &[
                ("author", &r.by),
                ("time", &relative_time_text(locale, r.ms, now_ms)),
            ],
        ));
        value
    });
    let history: Vec<String> = detail
        .history
        .iter()
        .map(|h| {
            let when = relative_time_text(locale, h.changed_ms, now_ms);
            format!("{when} · {} · {}", h.changed_by, h.change_kind)
        })
        .collect();

    Some(json!({
        "id": detail.id,
        "title": detail.title,
        "meta": format!(
            "{} · {}",
            state_label(detail.review_state, locale),
            source_label(detail.source, locale)
        ),
        "actions": offered_actions(state)
            .into_iter()
            // 编辑中不重复给“编辑”按钮。
            .filter(|a| !(editing.is_some() && *a == Action::Edit))
            .map(|a| action_button(a, locale))
            .collect::<Vec<_>>(),
        "delete_confirm": delete_confirm,
        "notes": notes,
        "current": version(&detail.kind, &detail.description, &detail.body),
        "revision": revision,
        "editing": editing,
        "history": history,
        "labels": {
            "current": t("memory.revision.current", "Current version", locale),
            "history": t("memory.history", "History", locale),
            "category": t("memory.detail.kind", "Category", locale),
            "description": t("memory.field.description", "One-line summary", locale),
            "body": t("memory.field.body", "Body", locale),
            "save": t("memory.save", "Save", locale),
            "cancel": t("memory.cancel", "Cancel", locale),
        },
    }))
}
