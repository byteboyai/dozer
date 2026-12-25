//! 项目规则的视图:规则列表、提升表单、文件与条目不一致的处理。

use byteui::theme::{color, font};
use dozer_model::{MemoryDetail, ProjectRule, RuleDrift, RuleResolution};
use iced_widget::core::{Element, Length};
use iced_widget::{Column, button, column, row};

use super::{DetailActions, RuleDraft, RuleMessage};
use crate::i18n::{t, t_args};
use crate::state::{Message, WorkspaceState};
use crate::view::{memory_content, push_versions, text};

type Col<'a> = Column<'a, Message, iced_widget::Theme, iced_renderer::Renderer>;
type El<'a> = Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>;

fn heading<'a>(label: String) -> El<'a> {
    text(label).color(color::current().cream).into()
}

fn note<'a>(label: String) -> El<'a> {
    text(label).color(color::current().body).into()
}

fn action_tinted<'a>(label: String, color: iced_widget::core::Color, msg: RuleMessage) -> El<'a> {
    crate::view::dialog_action(label, color, Message::Rule(msg))
}

fn action<'a>(label: String, msg: RuleMessage) -> El<'a> {
    action_tinted(label, color::current().dim, msg)
}

fn primary<'a>(label: String, msg: RuleMessage) -> El<'a> {
    action_tinted(label, color::current().gold, msg)
}

fn danger<'a>(label: String, msg: RuleMessage) -> El<'a> {
    action_tinted(label, color::current().red, msg)
}

/// "规则"页签的文字,引用缺失或有不一致时带上标记。
pub(crate) fn tab_label(rules: &[ProjectRule], unlinked: bool, locale: &str) -> String {
    let drifted = rules.iter().filter(|r| r.drift != RuleDrift::None).count();
    let count = rules.len().to_string();
    if unlinked {
        return t_args(
            "memory.filter.rules_unlinked",
            "Rules ({count}, not referenced)",
            locale,
            &[("count", &count)],
        );
    }
    if drifted == 0 {
        return t_args(
            "memory.filter.rules",
            "Rules ({count})",
            locale,
            &[("count", &count)],
        );
    }
    t_args(
        "memory.filter.rules_drifted",
        "Rules ({count}, {drifted} out of sync)",
        locale,
        &[("count", &count), ("drifted", &drifted.to_string())],
    )
}

/// 旧 dozerd 不认识规则请求时回的是原始协议错误(unknown variant /
/// 协议错误);面板改成提示重启 dozerd,不把协议细节甩给用户。
pub(crate) fn looks_like_outdated_protocol(error: &str) -> bool {
    error.contains("协议错误")
        || error.contains("unknown variant")
        || error.contains("unexpected reply")
        || error.contains("Protocol")
}

/// 规则文件读不出来时的提示文字(原生与记忆网页共用)。
pub(crate) fn load_error_text(error: &str, locale: &str) -> String {
    if looks_like_outdated_protocol(error) {
        return t(
            "memory.rule.restart_dozerd",
            "This panel needs the updated dozerd. Restart dozerd, then try again.",
            locale,
        );
    }
    t_args(
        "memory.rule.load_failed",
        "Cannot read the project rules: {error}",
        locale,
        &[("error", error)],
    )
}

pub(crate) fn load_error<'a>(error: &str, locale: &str) -> El<'a> {
    text(load_error_text(error, locale))
        .size(font::caption())
        .color(color::current().red)
        .into()
}

pub(crate) fn rule_list<'a>(mut col: Col<'a>, ws: &'a WorkspaceState, locale: &str) -> Col<'a> {
    if let Some(error) = &ws.rules_error {
        return col.push(load_error(error, locale));
    }
    if let Some(error) = &ws.references_error {
        let message = if looks_like_outdated_protocol(error) {
            t(
                "memory.rule.restart_dozerd",
                "This panel needs the updated dozerd. Restart dozerd, then try again.",
                locale,
            )
        } else {
            t_args(
                "memory.rule.refs_check_failed",
                "Cannot check whether agents can see these rules: {error}",
                locale,
                &[("error", error)],
            )
        };
        col = col.push(
            text(message)
                .size(font::caption())
                .color(color::current().red),
        );
    }
    if !ws.reference_changes.is_empty() {
        col = col.push(reference_warning(ws, locale));
    }
    if ws.rules.is_empty() {
        let empty = t("memory.empty", "Nothing here", locale);
        col = col.push(
            text(empty)
                .size(font::caption())
                .color(color::current().dim),
        );
    }
    for rule in &ws.rules {
        col = col.push(rule_row(rule, locale));
    }
    col
}

/// 引用缺失:说明缺在哪,打开后给出将写入的内容再让人确认。
fn reference_warning<'a>(ws: &'a WorkspaceState, locale: &str) -> El<'a> {
    let files: Vec<&str> = ws
        .reference_changes
        .iter()
        .map(|c| c.path.as_str())
        .collect();
    let mut col = column![
        text(t_args(
            "memory.rule.unlinked",
            "Agents cannot see these rules: {files} does not reference docs/dozer-rules.md.",
            locale,
            &[("files", &files.join(", "))],
        ))
        .size(font::caption())
        .color(color::current().red)
    ]
    .spacing(8)
    .width(Length::Fill);
    if !ws.references_open {
        return col
            .push(primary(
                t("memory.rule.restore_refs", "Restore references…", locale),
                RuleMessage::ReferencesShow,
            ))
            .into();
    }
    for change in &ws.reference_changes {
        let key = if change.create {
            ("memory.rule.file_create", "Create {path}")
        } else {
            ("memory.rule.file_update", "Update {path}")
        };
        col = col
            .push(heading(t_args(
                key.0,
                key.1,
                locale,
                &[("path", &change.path)],
            )))
            .push(note(super::written_text(change)));
        if let Some(removed) = super::replaced_text(change) {
            col = col
                .push(heading(t(
                    "memory.rule.replaced_text",
                    "Original text inside the replaced block that will be removed:",
                    locale,
                )))
                .push(
                    text(removed)
                        .size(font::caption())
                        .color(color::current().red),
                );
        }
    }
    let buttons = if ws.references_pending {
        row![note(t("memory.rule.writing", "Writing…", locale))]
    } else {
        row![
            primary(
                t("memory.rule.write_refs", "Write references", locale),
                RuleMessage::ReferencesWrite,
            ),
            action(
                t("memory.cancel", "Cancel", locale),
                RuleMessage::ReferencesHide,
            ),
        ]
        .spacing(8)
    };
    col.push(buttons.wrap()).into()
}

fn rule_row<'a>(rule: &'a ProjectRule, locale: &str) -> El<'a> {
    let title = if rule.title.is_empty() {
        t("memory.rule.untitled", "(untitled)", locale)
    } else {
        rule.title.clone()
    };
    let mut content = column![
        text(title)
            .size(font::body())
            .color(color::current().body)
            .width(Length::Fill)
    ]
    .spacing(2);
    let drift = match rule.drift {
        RuleDrift::None => None,
        RuleDrift::Edited => Some(t("memory.rule.edited", "Edited in the file", locale)),
        RuleDrift::Missing => Some(t("memory.rule.missing", "Removed from the file", locale)),
    };
    if let Some(drift) = drift {
        content = content.push(
            text(drift)
                .size(font::caption_sm())
                .color(color::current().red),
        );
    }
    let Some(id) = rule.memory_id else {
        // 本机没有对应条目,只能看:正文直接列在这里。
        let body = rule.file_body.as_deref().unwrap_or_default();
        content = content
            .push(
                text(t("memory.rule.foreign", "From the repository", locale))
                    .size(font::caption_sm())
                    .color(color::current().dim),
            )
            .push(text(body).size(font::caption()).color(color::current().dim));
        if let Some(seen_hash) = &rule.file_hash {
            content = content
                .push(
                    text(t(
                        "memory.rule.claim_hint",
                        "Add this repository rule to shared memory so it can be edited and managed here.",
                        locale,
                    ))
                    .size(font::caption_sm())
                    .color(color::current().dim),
                )
                .push(primary(
                    t("memory.rule.claim", "Claim rule", locale),
                    RuleMessage::Claim {
                        uuid: rule.uuid.clone(),
                        seen_hash: seen_hash.clone(),
                    },
                ));
        }
        // 与可点的行左对齐。
        return iced_widget::container(content)
            .padding(button::DEFAULT_PADDING)
            .width(Length::Fill)
            .into();
    };
    button(content)
        .width(Length::Fill)
        .on_press(Message::MemoryDetailOpen(id))
        .style(|_t, _s| button::Style {
            text_color: color::current().body,
            ..button::Style::default()
        })
        .into()
}

/// 详情页的规则按钮(提升 / 降级);不一致时降级放在对照下面,这里不重复。
pub(crate) fn detail_buttons<'a>(
    actions: &DetailActions,
    drifted: bool,
    locale: &str,
) -> Vec<El<'a>> {
    let mut buttons = Vec::new();
    if actions.promote {
        buttons.push(primary(
            t("memory.rule.promote", "Promote to project rule", locale),
            RuleMessage::PromoteStart,
        ));
    }
    if actions.demote && !drifted {
        buttons.push(demote_button(locale));
    }
    buttons
}

fn demote_button<'a>(locale: &str) -> El<'a> {
    danger(
        t("memory.rule.demote", "Remove from project rules", locale),
        RuleMessage::Resolve(RuleResolution::Demote),
    )
}

/// 文件与条目不一致:说明、两版上下并排、可选的处理。
pub(crate) fn drift_section<'a>(
    detail: &MemoryDetail,
    rule: &ProjectRule,
    actions: &DetailActions,
    locale: &str,
) -> El<'a> {
    let mut col = column![].spacing(8).width(Length::Fill);
    col = col.push(note(if rule.drift == RuleDrift::Missing {
        t(
            "memory.rule.missing_notice",
            "This rule is no longer in docs/dozer-rules.md. Choose how to settle it.",
            locale,
        )
    } else {
        t(
            "memory.rule.edited_notice",
            "This rule was edited in docs/dozer-rules.md outside Dozer. Choose which version \
             to keep; editing and deleting are available again afterwards.",
            locale,
        )
    }));
    if detail.revision.is_some() {
        col = col.push(note(t(
            "memory.rule.drift_with_revision",
            "It also has a proposed revision. Discard the revision first to choose a version, \
             or remove it from the project rules.",
            locale,
        )));
    }
    col = col
        .push(heading(t(
            "memory.rule.entry_version",
            "Entry version",
            locale,
        )))
        .push(note(detail.title.clone()))
        .push(memory_content(
            &detail.kind,
            &detail.description,
            &detail.body,
        ))
        .push(heading(t(
            "memory.rule.file_version",
            "File version",
            locale,
        )));
    col = match &rule.file_body {
        Some(body) => col.push(note(rule.title.clone())).push(note(body.clone())),
        None => col.push(
            text(t("memory.rule.missing", "Removed from the file", locale))
                .color(color::current().dim),
        ),
    };
    let mut buttons = row![].spacing(8);
    if actions.use_file {
        buttons = buttons.push(primary(
            t("memory.rule.use_file", "Use the file version", locale),
            RuleMessage::Resolve(RuleResolution::UseFile),
        ));
    }
    if actions.use_entry {
        buttons = buttons.push(primary(
            t(
                "memory.rule.use_entry",
                "Overwrite the file with the entry",
                locale,
            ),
            RuleMessage::Resolve(RuleResolution::UseEntry),
        ));
    }
    if actions.demote {
        buttons = buttons.push(demote_button(locale));
    }
    col.push(buttons.wrap()).into()
}

/// 提升表单,内嵌在详情里。
pub(crate) fn promote_form<'a>(
    ws: &'a WorkspaceState,
    draft: &'a RuleDraft,
    detail: &'a MemoryDetail,
    locale: &str,
    now_ms: u64,
) -> El<'a> {
    let mut col = column![
        heading(t("memory.rule.promote", "Promote to project rule", locale)),
        note(t(
            "memory.rule.warning",
            "This goes into git, and every agent reads it before starting work. Do not write \
             passwords or keys; only write where to get them.",
            locale,
        )),
        byteui::form::input_text::view(
            &t("memory.field.title", "Title", locale),
            &draft.title,
            false,
            Some(super::title_field_id()),
            false,
            None,
            false,
            |title| Message::Rule(RuleMessage::TitleInput(title)),
        ),
        byteui::form::text_area::view(
            &draft.body,
            &t("memory.field.body", "Body", locale),
            Some(super::body_field_id()),
            false,
            None,
            |action| Message::Rule(RuleMessage::BodyAction(action)),
        ),
    ]
    .spacing(8)
    .width(Length::Fill);

    if ws.rule_pending == Some(detail.id) {
        return col
            .push(note(t("memory.rule.writing", "Writing…", locale)))
            .into();
    }

    if let Some(changes) = &draft.preview {
        col = push_preview(col, changes, locale);
    }

    let cancel = action(t("memory.cancel", "Cancel", locale), RuleMessage::Cancel);
    if ws.rules_error.is_some() {
        // 原因已显示在表单上方。
        let retry = t("memory.rule.retry", "Try again", locale);
        return col
            .push(row![primary(retry, RuleMessage::Reload), cancel].spacing(8))
            .into();
    }
    if !ws.detail_actions().is_some_and(|a| a.promote) {
        col = col.push(note(t(
            "memory.rule.not_promotable",
            "This memory changed and cannot be promoted right now. The version stored now is \
             shown below; your draft is kept until you cancel.",
            locale,
        )));
        col = col.push(cancel);
        return push_versions(col, locale, detail, now_ms).into();
    }
    if ws.rule_draft_conflicts() {
        col = col.push(note(t(
            "memory.edit.conflict",
            "This memory changed after you started editing. The version stored now is \
             shown below; your draft is kept.",
            locale,
        )));
        let rebase = t("memory.rule.rebase", "Continue with my draft", locale);
        col = col.push(row![primary(rebase, RuleMessage::Rebase), cancel].spacing(8));
        return push_versions(col, locale, detail, now_ms).into();
    }
    if draft.is_blank() {
        return col
            .push(note(t(
                "memory.rule.blank",
                "Fill in the title and the body first.",
                locale,
            )))
            .push(cancel)
            .into();
    }
    let next = if draft.preview.is_some() {
        primary(
            t("memory.rule.confirm", "Write to project rules", locale),
            RuleMessage::Confirm,
        )
    } else {
        primary(
            t("memory.rule.preview", "Preview file changes", locale),
            RuleMessage::PreviewRequest,
        )
    };
    col.push(row![next, cancel].spacing(8)).into()
}

fn push_preview<'a>(
    mut col: Col<'a>,
    changes: &[dozer_model::RuleFileChange],
    locale: &str,
) -> Col<'a> {
    if changes.is_empty() {
        return col.push(note(t(
            "memory.rule.no_changes",
            "No file needs to change.",
            locale,
        )));
    }
    col = col.push(note(t(
        "memory.rule.files",
        "Files that will change (Dozer wraps its text in marker comments):",
        locale,
    )));
    for change in changes {
        let args = [("path", change.path.as_str())];
        col = col.push(heading(if change.create {
            t_args("memory.rule.file_create", "Create {path}", locale, &args)
        } else {
            t_args("memory.rule.file_update", "Update {path}", locale, &args)
        }));
        col = col.push(
            text(super::written_text(change))
                .size(font::caption())
                .color(color::current().dim),
        );
        if let Some(removed) = super::replaced_text(change) {
            col = col
                .push(heading(t(
                    "memory.rule.replaced_text",
                    "Original text inside the replaced block that will be removed:",
                    locale,
                )))
                .push(
                    text(removed)
                        .size(font::caption())
                        .color(color::current().red),
                );
        }
    }
    col
}
