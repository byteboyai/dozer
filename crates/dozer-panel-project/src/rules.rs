//! 共享记忆里的项目规则:提升、降级、处理文件与条目不一致。
//!
//! 规则写进用户仓库(`docs/dozer-rules.md` 及其引用),所以提升先给人看会改哪些
//! 文件;`expected_ms` 与文件哈希一律取屏幕上那一份,由服务端核对。

use dozer_model::{
    MemoryDetail, ProjectRule, ReviewAction, ReviewState, RuleDrift, RuleFileChange, RuleResolution,
};
use dozer_panel_host::{NoticeLevel, RequestTokenWrapExt, RequestTrackers};
use dozer_services::{MemoryService, ServiceErrorKind, Services};
use iced_widget::core::widget::Id;
use iced_widget::text_editor;
use std::sync::Arc;

use crate::state::{Message, WorkspaceState, state_actions};
use crate::update::{refresh_lists, reload_memories};
use crate::{i18n, log};

pub(crate) mod view;

/// 预览请求(含确认前的复核):只认最后一次,输入或离开详情即作废。
pub(crate) const PREVIEW_LANE: &str = "rule_preview";

#[derive(Debug, Clone)]
pub enum RuleMessage {
    Loaded(Result<Vec<ProjectRule>, (ServiceErrorKind, String)>),
    /// 引用缺失检查的结果。
    ReferencesLoaded(Result<Vec<RuleFileChange>, (ServiceErrorKind, String)>),
    ReferencesShow,
    ReferencesHide,
    /// 按屏幕上的预览补回引用。
    ReferencesWrite,
    ReferencesWritten(Result<(), String>),
    /// 打开"提升为规则"表单,并取一次预览。
    PromoteStart,
    TitleInput(String),
    BodyAction(text_editor::Action),
    PreviewRequest,
    PreviewLoaded(Result<Vec<RuleFileChange>, String>),
    /// 确认写入:先重新取一次预览,与显示的一致才写。
    Confirm,
    ConfirmChecked(Result<Vec<RuleFileChange>, String>),
    /// 看过变化后的条目,仍用草稿提升。
    Rebase,
    Cancel,
    /// 重读规则文件(读不出来时的重试)。
    Reload,
    /// 认领规则文件里一条没有本机条目的规则。
    Claim {
        uuid: String,
        seen_hash: String,
    },
    Claimed(Box<Result<MemoryDetail, String>>),
    /// 对屏幕上的规则:降级,或处理不一致。
    Resolve(RuleResolution),
    /// 提升/降级/处理不一致的结果,带条目 id。
    Written(i64, Box<Result<MemoryDetail, String>>),
}

/// 提升表单。
pub struct RuleDraft {
    pub title: String,
    pub body: text_editor::Content,
    /// 打开表单时屏幕上那一份的版本。
    pub expected_ms: u64,
    /// 与当前输入相符的预览;一输入就清掉。
    pub preview: Option<Vec<RuleFileChange>>,
}

impl RuleDraft {
    /// 标题或正文为空:服务端一定拒绝,不必去问。
    pub(crate) fn is_blank(&self) -> bool {
        self.title.trim().is_empty() || self.body.text().trim().is_empty()
    }
}

/// 详情页此刻给出的操作。只列服务端会接受的,不给点了必然被拒的按钮。
#[derive(Debug, Default, PartialEq)]
pub(crate) struct DetailActions {
    pub edit: bool,
    pub delete: bool,
    pub promote: bool,
    pub demote: bool,
    pub use_file: bool,
    pub use_entry: bool,
    pub review: Vec<ReviewAction>,
}

pub fn title_field_id() -> Id {
    Id::new("project-rule-title")
}

pub fn body_field_id() -> Id {
    Id::new("project-rule-body")
}

impl WorkspaceState {
    /// 屏幕上这条记忆对应的规则。
    pub(crate) fn shown_rule(&self) -> Option<&ProjectRule> {
        let detail = self.memory_detail.as_ref()?;
        // 规则列表可能比详情旧,刚降级的条目不算。
        if !self.supports_rules || detail.review_state != ReviewState::Rule {
            return None;
        }
        self.rules.iter().find(|r| r.memory_id == Some(detail.id))
    }

    pub(crate) fn detail_actions(&self) -> Option<DetailActions> {
        let detail = self.memory_detail.as_ref()?;
        let rule = self.shown_rule();
        let drift = rule.map_or(RuleDrift::None, |r| r.drift);
        let drifted = drift != RuleDrift::None;
        let revised = detail.revision.is_some();
        // 会改动或删除小节的操作:小节被手工改过时都被拒。不一致又有修订时只留
        // "丢弃修订"和"降级",其余等处理完再给。
        // 规则文件读不出来时,会碰它的操作同样都被拒。
        let unreadable = self.supports_rules && self.rules_error.is_some();
        let locked = unreadable && detail.review_state == ReviewState::Rule;
        let blocked = drift == RuleDrift::Edited || (drifted && revised) || locked;
        let idle = self.rule_pending != Some(detail.id);

        let mut review = Vec::new();
        if revised && !drifted && !locked {
            review.push(ReviewAction::AcceptRevision);
        }
        if revised {
            review.push(ReviewAction::DiscardRevision);
        }
        if !blocked {
            review.extend(state_actions(detail.review_state));
        }
        let resolvable = idle && drifted && !revised;
        let promotable = matches!(
            detail.review_state,
            ReviewState::Confirmed | ReviewState::Pending
        );
        Some(DetailActions {
            edit: !drifted && !locked,
            delete: !blocked,
            promote: idle && self.supports_rules && !unreadable && promotable && !revised,
            demote: idle && rule.is_some(),
            use_file: resolvable
                && rule
                    .and_then(|r| r.file_body.as_ref())
                    .is_some_and(|body| !body.is_empty()),
            use_entry: resolvable,
            review,
        })
    }

    /// 打开提升表单之后条目变过。
    pub(crate) fn rule_draft_conflicts(&self) -> bool {
        match (&self.rule_draft, &self.memory_detail) {
            (Some(draft), Some(detail)) => draft.expected_ms != detail.version_ms(),
            _ => false,
        }
    }

    /// 草稿此刻能不能写:条目仍可提升,且没有在打开表单之后变过。
    pub(crate) fn can_write_rule_draft(&self) -> bool {
        self.detail_actions().is_some_and(|a| a.promote) && !self.rule_draft_conflicts()
    }

    /// 可编辑的草稿;写入途中不让改,免得改动随表单关闭丢掉。
    fn editable_rule_draft(&mut self) -> Option<&mut RuleDraft> {
        let id = self.memory_detail.as_ref()?.id;
        if self.rule_pending == Some(id) {
            return None;
        }
        self.rule_draft.as_mut()
    }
}

/// 预览里真正由 Dozer 写入的文字(不含标记行)。`change.text` 是改完的整个文件,
/// 已有的文件只取 Dozer 那一段;预览时新规则的 uuid 是占位的 `new`。
pub(crate) fn written_text(change: &RuleFileChange) -> String {
    const MARKER: &str = "<!-- dozer:";
    const BLOCKS: [(&str, &str); 2] = [
        (
            "<!-- dozer:rule:new:begin -->",
            "<!-- dozer:rule:new:end -->",
        ),
        ("<!-- dozer:rules:begin -->", "<!-- dozer:rules:end -->"),
    ];
    let lines: Vec<&str> = change.text.lines().collect();
    let find = |marker: &str| lines.iter().position(|line| line.trim_end() == marker);
    let block = BLOCKS.iter().find_map(|(begin, end)| {
        let (begin, end) = (find(begin)?, find(end)?);
        lines.get(begin + 1..end)
    });
    let shown = match block {
        Some(block) if !change.create => block,
        _ => &lines[..],
    };
    let shown: Vec<&str> = shown
        .iter()
        .copied()
        .filter(|line| !line.starts_with(MARKER))
        .collect();
    shown.join("\n").trim().to_string()
}

/// 预览里会被替换掉的旧受管块内容(用户手工留在引用块/规则块里的原文)。
/// 旧文件里没有受管块、或旧内容在新块里全部保留时返回 `None`。
pub(crate) fn replaced_text(change: &RuleFileChange) -> Option<String> {
    const MARKER: &str = "<!-- dozer:";
    const BLOCKS: [(&str, &str); 2] = [
        (
            "<!-- dozer:rule:new:begin -->",
            "<!-- dozer:rule:new:end -->",
        ),
        ("<!-- dozer:rules:begin -->", "<!-- dozer:rules:end -->"),
    ];
    let old = change.previous_text.as_deref()?;
    let old_lines: Vec<&str> = old.lines().collect();
    let find = |marker: &str| old_lines.iter().position(|line| line.trim_end() == marker);
    let (begin, end) = BLOCKS
        .iter()
        .find_map(|(begin, end)| Some((find(begin)?, find(end)?)))?;
    let old_block = old_lines.get(begin + 1..end)?;
    let new = written_text(change);
    let new_lines: std::collections::HashSet<&str> = new.lines().collect();
    let removed: Vec<&str> = old_block
        .iter()
        .copied()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !line.starts_with(MARKER) && !new_lines.contains(line)
        })
        .collect();
    if removed.is_empty() {
        None
    } else {
        Some(removed.join("\n"))
    }
}

/// 重读规则列表;服务不支持规则时什么都不做。
pub fn request_rules_refresh(
    requests: &RequestTrackers,
    project_id: i64,
    memory: &Arc<dyn MemoryService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    if !memory.supports_rules() {
        return;
    }
    // 两个回包共用一个可克隆的出口;各自的通道令牌只认最后一次。
    let emit = requests
        .scope(Some(project_id))
        .wrap(emit, Message::AsyncResult);
    let references = requests
        .begin(Some(project_id), "rule_refs")
        .wrap(emit.clone(), Message::AsyncResult);
    let emit = requests
        .begin(Some(project_id), "rules")
        .wrap(emit, Message::AsyncResult);
    let memory = memory.clone();
    let service = memory.clone();
    handle.spawn(async move {
        let res = service
            .preview_rule_references(project_id)
            .await
            .map_err(|e| (e.kind, e.message));
        references(Message::Rule(RuleMessage::ReferencesLoaded(res)));
    });
    handle.spawn(async move {
        let res = memory
            .list_project_rules(project_id)
            .await
            .map_err(|e| (e.kind, e.message));
        emit(Message::Rule(RuleMessage::Loaded(res)));
    });
}

pub(crate) fn update(
    ws: &mut WorkspaceState,
    msg: RuleMessage,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    match msg {
        RuleMessage::Loaded(Ok(rules)) => {
            ws.rules = rules;
            ws.rules_error = None;
        }
        RuleMessage::Loaded(Err((ServiceErrorKind::Unavailable, e))) => {
            log::debug("规则列表读取失败(dozerd 不可用)", &e);
        }
        RuleMessage::Loaded(Err((_, e))) => {
            // 文件现在读不出来,旧列表里的哈希已没有意义。
            ws.rules.clear();
            ws.rules_error = Some(e);
        }
        RuleMessage::ReferencesLoaded(Ok(changes)) => {
            ws.references_open &= !changes.is_empty();
            ws.reference_changes = changes;
            ws.references_error = None;
        }
        RuleMessage::ReferencesLoaded(Err((ServiceErrorKind::Unavailable, e))) => {
            log::debug("规则引用检查失败", &e);
        }
        RuleMessage::ReferencesLoaded(Err((_, e))) => {
            ws.reference_changes.clear();
            ws.references_open = false;
            ws.references_error = Some(e);
        }
        RuleMessage::ReferencesShow => ws.references_open = !ws.reference_changes.is_empty(),
        RuleMessage::ReferencesHide => ws.references_open = false,
        RuleMessage::ReferencesWrite => {
            if !ws.references_open || ws.references_pending {
                return;
            }
            ws.references_pending = true;
            let expected = ws.reference_changes.clone();
            let emit = ws
                .requests
                .scope(Some(project_id))
                .wrap(emit, Message::AsyncResult);
            let memory = services.memory.clone();
            handle.spawn(async move {
                let res = memory
                    .restore_rule_references(project_id, expected)
                    .await
                    .map_err(|e| e.message);
                emit(Message::Rule(RuleMessage::ReferencesWritten(res)));
            });
        }
        RuleMessage::ReferencesWritten(res) => {
            ws.references_pending = false;
            if let Err(e) = res {
                let text = i18n::keyed_args(
                    "error.rule_refs_failed",
                    "Rule references were not restored: {error}",
                    &[("error", &e)],
                );
                ws.outbox.push(NoticeLevel::Error, text);
            }
            request_rules_refresh(&ws.requests, project_id, &services.memory, handle, emit);
        }
        RuleMessage::PromoteStart => {
            if ws.rule_draft.is_some() || !ws.detail_actions().is_some_and(|a| a.promote) {
                return;
            }
            let Some(detail) = &ws.memory_detail else {
                return;
            };
            ws.rule_draft = Some(RuleDraft {
                title: detail.title.clone(),
                body: text_editor::Content::with_text(&detail.body),
                expected_ms: detail.version_ms(),
                preview: None,
            });
            let reply = RuleMessage::PreviewLoaded;
            request_preview(ws, project_id, services, handle, emit, reply);
        }
        RuleMessage::TitleInput(title) => {
            if let Some(draft) = ws.editable_rule_draft() {
                draft.title = title;
                draft.preview = None;
                ws.requests.invalidate(PREVIEW_LANE);
            }
        }
        RuleMessage::BodyAction(action) => {
            let edits = action.is_edit();
            if let Some(draft) = ws.editable_rule_draft() {
                draft.body.perform(action);
                if edits {
                    draft.preview = None;
                    ws.requests.invalidate(PREVIEW_LANE);
                }
            }
        }
        RuleMessage::PreviewRequest => {
            let reply = RuleMessage::PreviewLoaded;
            request_preview(ws, project_id, services, handle, emit, reply);
        }
        RuleMessage::PreviewLoaded(Ok(changes)) => {
            if let Some(draft) = &mut ws.rule_draft {
                draft.preview = Some(changes);
            }
        }
        RuleMessage::Confirm => {
            let previewed = ws.rule_draft.as_ref().is_some_and(|d| d.preview.is_some());
            if previewed && ws.can_write_rule_draft() {
                let reply = RuleMessage::ConfirmChecked;
                request_preview(ws, project_id, services, handle, emit, reply);
            }
        }
        RuleMessage::ConfirmChecked(Ok(changes)) => {
            // 等复核时条目变了:界面已显示冲突,不写。
            if !ws.can_write_rule_draft() {
                return;
            }
            let Some(draft) = &mut ws.rule_draft else {
                return;
            };
            if draft.preview.as_ref() != Some(&changes) {
                draft.preview = Some(changes);
                let text = i18n::keyed(
                    "memory.rule.preview_changed",
                    "The files changed since the preview. Check the updated preview, then confirm again.",
                );
                ws.outbox.push(NoticeLevel::Warning, text);
                return;
            }
            let write = RuleWrite::Promote {
                title: draft.title.clone(),
                body: draft.body.text(),
            };
            spawn_write(ws, write, project_id, services, handle, emit);
        }
        RuleMessage::PreviewLoaded(Err(e)) | RuleMessage::ConfirmChecked(Err(e)) => {
            rule_failed(ws, &e);
            reload_memories(ws, project_id, services, handle, emit);
        }
        RuleMessage::Rebase => {
            if let (Some(draft), Some(detail)) = (&mut ws.rule_draft, &ws.memory_detail) {
                draft.expected_ms = detail.version_ms();
            }
        }
        RuleMessage::Cancel => {
            ws.requests.invalidate(PREVIEW_LANE);
            ws.rule_draft = None;
        }
        RuleMessage::Reload => {
            request_rules_refresh(&ws.requests, project_id, &services.memory, handle, emit);
        }
        RuleMessage::Claim { uuid, seen_hash } => {
            let emit = ws
                .requests
                .scope(Some(project_id))
                .wrap(emit, Message::AsyncResult);
            let memory = services.memory.clone();
            handle.spawn(async move {
                let res = memory
                    .claim_project_rule(project_id, uuid, seen_hash)
                    .await
                    .map_err(|e| e.message);
                emit(Message::Rule(RuleMessage::Claimed(Box::new(res))));
            });
        }
        RuleMessage::Claimed(res) => match *res {
            Ok(detail) => {
                ws.error = None;
                ws.memory_detail = Some(detail);
                reload_memories(ws, project_id, services, handle, emit);
            }
            Err(e) => rule_failed(ws, &e),
        },
        RuleMessage::Resolve(choice) => {
            let Some(actions) = ws.detail_actions() else {
                return;
            };
            let offered = match choice {
                RuleResolution::UseFile => actions.use_file,
                RuleResolution::UseEntry => actions.use_entry,
                RuleResolution::Demote => actions.demote,
            };
            let Some(rule) = ws.shown_rule().filter(|_| offered) else {
                return;
            };
            let seen_hash = rule.file_hash.clone();
            let write = RuleWrite::Resolve { seen_hash, choice };
            spawn_write(ws, write, project_id, services, handle, emit);
        }
        RuleMessage::Written(id, res) => {
            if ws.rule_pending == Some(id) {
                ws.rule_pending = None;
            }
            let Some(shown) = ws.memory_detail.as_mut().filter(|d| d.id == id) else {
                // 人已经在看别的条目:结果不往那上面放,只让列表反映现状。
                if let Err(e) = *res {
                    log::warn("规则写入失败(已离开该条目)", &e);
                }
                refresh_lists(ws, project_id, services, handle, emit);
                return;
            };
            match *res {
                Ok(detail) => {
                    // 写操作的应答不带历史,重读之前先留着旧的。
                    let history = std::mem::take(&mut shown.history);
                    *shown = MemoryDetail { history, ..detail };
                    ws.rule_draft = None;
                }
                Err(e) => rule_failed(ws, &e),
            }
            reload_memories(ws, project_id, services, handle, emit);
        }
    }
}

/// 提示失败;草稿留着,预览要重新取。
fn rule_failed(ws: &mut WorkspaceState, error: &str) {
    if let Some(draft) = &mut ws.rule_draft {
        draft.preview = None;
    }
    let text = i18n::keyed_args(
        "error.rule_failed",
        "Project rule was not updated: {error}",
        &[("error", error)],
    );
    ws.outbox.push(NoticeLevel::Error, text);
}

/// 按当前草稿取一次预览(标题或正文为空时不取),结果用 `reply` 带回。
fn request_preview(
    ws: &WorkspaceState,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
    reply: fn(Result<Vec<RuleFileChange>, String>) -> RuleMessage,
) {
    let (Some(draft), Some(detail)) = (&ws.rule_draft, &ws.memory_detail) else {
        return;
    };
    if draft.is_blank() {
        return;
    }
    let (id, title, body) = (detail.id, draft.title.clone(), draft.body.text());
    let emit = ws
        .requests
        .begin(Some(project_id), PREVIEW_LANE)
        .wrap(emit, Message::AsyncResult);
    let memory = services.memory.clone();
    handle.spawn(async move {
        let res = memory
            .preview_rule_promotion(project_id, id, title, body)
            .await
            .map_err(|e| e.message);
        emit(Message::Rule(reply(res)));
    });
}

enum RuleWrite {
    Promote {
        title: String,
        body: String,
    },
    Resolve {
        seen_hash: Option<String>,
        choice: RuleResolution,
    },
}

/// 对屏幕上的条目执行一次规则写入,版本取屏幕上那一份。
fn spawn_write(
    ws: &mut WorkspaceState,
    write: RuleWrite,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let Some(detail) = &ws.memory_detail else {
        return;
    };
    let (id, expected_ms) = (detail.id, detail.version_ms());
    ws.rule_pending = Some(id);
    let emit = ws
        .requests
        .scope(Some(project_id))
        .wrap(emit, Message::AsyncResult);
    let memory = services.memory.clone();
    handle.spawn(async move {
        let res = match write {
            RuleWrite::Promote { title, body } => {
                memory.promote_memory(project_id, id, expected_ms, title, body)
            }
            RuleWrite::Resolve {
                seen_hash,
                choice: RuleResolution::Demote,
            } => memory.demote_memory(project_id, id, expected_ms, seen_hash),
            RuleWrite::Resolve { seen_hash, choice } => {
                memory.resolve_rule_drift(project_id, id, expected_ms, seen_hash, choice)
            }
        }
        .await
        .map_err(|e| e.message);
        emit(Message::Rule(RuleMessage::Written(id, Box::new(res))));
    });
}
