//! 同步领域请求。只在共享有界 IO 池中运行，不占 Tokio executor。
use crate::memory_rules::MemoryRules;
use crate::preview_context::PreviewContextStore;
use crate::server::{
    Stores, conversation_id_for_session, enqueue_session_summary, locate_error_to_empty_with_log,
    schedule_post_edit_reveal,
};
use crate::todo::NewTodoOptions;
use dozer_core::protocol::{CapabilityResult, MemoryDetail, MemoryWrite, Reply, Request};
use std::collections::HashSet;
use std::sync::Arc;
dozer_core::scope!(LOG, module, "server");
pub(crate) fn supports(request: &Request) -> bool {
    matches!(
        request,
        Request::OpenProject { .. }
            | Request::ListProjects
            | Request::RenameProject { .. }
            | Request::AddBookmark { .. }
            | Request::RemoveBookmark { .. }
            | Request::ListBookmarks { .. }
            | Request::ListBrowserDomains
            | Request::ListBrowserHistory { .. }
            | Request::RecordBrowserVisit { .. }
            | Request::GetLocale
            | Request::SetLocale { .. }
            | Request::SaveCodeHealthReport { .. }
            | Request::GetCodeHealthReport { .. }
            | Request::ListCodeHealthReports { .. }
            | Request::ListTodos { .. }
            | Request::AddTodo { .. }
            | Request::ToggleTodo { .. }
            | Request::EditTodoText { .. }
            | Request::DeleteTodo { .. }
            | Request::ReorderTodo { .. }
            | Request::SetTodoPlanDate { .. }
            | Request::AssignTodoAgent { .. }
            | Request::SetCategoryAutoPoll { .. }
            | Request::GetTodoExecution { .. }
            | Request::GetTodoDetail { .. }
            | Request::SetTodoStatus { .. }
            | Request::ListTodoWorkIntervals { .. }
            | Request::ListProjectWorkIntervals { .. }
            | Request::SaveCommitReviews { .. }
            | Request::ListCommitReviews { .. }
            | Request::SaveRequirementReview { .. }
            | Request::ListRequirementReviews { .. }
            | Request::SessionBriefing { .. }
            | Request::ListMemories { .. }
            | Request::WriteMemory { .. }
            | Request::GetMemory { .. }
            | Request::ReviewMemory { .. }
            | Request::ImportAgentMemories { .. }
            | Request::ListProjectRules { .. }
            | Request::ClaimProjectRule { .. }
            | Request::PreviewRulePromotion { .. }
            | Request::PreviewRuleReferences { .. }
            | Request::RestoreRuleReferences { .. }
            | Request::PromoteMemory { .. }
            | Request::DemoteMemory { .. }
            | Request::ResolveRuleDrift { .. }
            | Request::DeleteMemory { .. }
            | Request::CreateGroup { .. }
            | Request::ListGroups { .. }
            | Request::DeleteGroup { .. }
            | Request::AddGroupMember { .. }
            | Request::UpdateGroupMember { .. }
            | Request::RemoveGroupMember { .. }
            | Request::PostGroupMessage { .. }
            | Request::ListGroupMessages { .. }
            | Request::CancelGroup { .. }
            | Request::RetryGroupMessage { .. }
            | Request::SetGroupTurnTaking { .. }
            | Request::PushGroupMessageToTodo { .. }
            | Request::GetGroupSummary { .. }
            | Request::GenerateGroupSummary { .. }
            | Request::ListCategories { .. }
            | Request::AddCategory { .. }
            | Request::RenameCategory { .. }
            | Request::DeleteCategory { .. }
            | Request::ReparentCategory { .. }
            | Request::MoveCategorySibling { .. }
            | Request::SetTodoCategory { .. }
            | Request::UpdatePreviewContext { .. }
            | Request::GetPreviewContext { .. }
            | Request::TakePendingPreviewCommands { .. }
            | Request::ReportPreviewCommandOutcome { .. }
            | Request::TakePendingCapabilities { .. }
            | Request::ReportCapabilityResult { .. }
            | Request::QueryCapability { .. }
            | Request::CancelCapability { .. }
            | Request::ListConversations { .. }
            | Request::GetConversationTurns { .. }
            | Request::BackfillProjectTranscripts { .. }
            | Request::RemoveProject { .. }
            | Request::DeleteProjectTranscripts { .. }
            | Request::ListConversationsWithSummaries { .. }
            | Request::GetUsageSummary { .. }
            | Request::RecordSessionSummary { .. }
            | Request::GetSessionSummary { .. }
            | Request::CloseWithSummary { .. }
            | Request::GetSessionSummaryBackfillStatus { .. }
            | Request::SubmitSummaryJob { .. }
            | Request::SubmitSummaryBatch { .. }
            | Request::PreviewSummaryBatch { .. }
            | Request::GetSummaryJob { .. }
            | Request::GetSummaryBatch { .. }
            | Request::RetrySummaryJob { .. }
            | Request::CancelSummaryBatch { .. }
            | Request::GetSummaryProvider { .. }
            | Request::GetSummaryResult { .. }
            | Request::LocateInFile { .. }
            | Request::LocateInFileV2 { .. }
            | Request::ApplyPreciseEdit { .. }
            | Request::AddContextItem { .. }
            | Request::RemoveContextItem { .. }
            | Request::ListContextItems { .. }
            | Request::ListFileEditHistory { .. }
    )
}
/// 复核会话对应的对话 id:派发执行用会话 id 本身,其余从 transcript 解析。
fn reviewer_conversation(
    session_id: Option<&str>,
    registry: &crate::registry::SessionRegistry,
    transcripts: &crate::transcripts::TranscriptStore,
) -> Option<String> {
    session_id.and_then(|sid| {
        if dozer_core::protocol::is_dispatch_session(sid) {
            return Some(sid.to_string());
        }
        registry
            .get(sid)
            .and_then(|s| conversation_id_for_session(&s, transcripts))
    })
}

pub(crate) fn handle(
    request: Request,
    stores: Stores,
    preview_contexts: Arc<PreviewContextStore>,
    capability_bus: Arc<crate::capability_bus::CapabilityBus>,
    home: &std::path::Path,
) -> Reply {
    let Stores {
        registry,
        projects,
        bookmarks,
        code_health,
        transcripts,
        session_summaries,
        summary_jobs,
        backfill_registry,
        todos,
        executions,
        categories,
        memories,
        file_edit_history,
        groups,
        apps: _,
        locale,
    } = stores;
    let summary_service = Arc::new(crate::summary_service::SummaryService {
        jobs: summary_jobs.clone(),
        transcripts: transcripts.clone(),
        session_summaries: session_summaries.clone(),
        scratch_root: dozer_core::paths::state_dir().join("summary-scratch"),
    });
    let rules = MemoryRules {
        memories: &memories,
        projects: &projects,
    };
    let detail_or = |result: Result<MemoryDetail, String>, failed: &str| match result {
        Ok(detail) => Reply::MemoryDetail { detail },
        Err(e) => Reply::Error {
            message: format!("{failed}: {e}"),
        },
    };
    match request {
        Request::OpenProject { path } => match projects.open(&path) {
            Ok(p) => Reply::Project { project: Some(p) },
            Err(e) => Reply::Error {
                message: format!("打开项目失败: {e}"),
            },
        },
        Request::ListProjects => match projects.list() {
            Ok(projects) => Reply::Projects { projects },
            Err(e) => Reply::Error {
                message: format!("列项目失败: {e}"),
            },
        },
        Request::RenameProject { id, name } => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                Reply::Error {
                    message: "名称不能为空".into(),
                }
            } else {
                match projects.rename(id, trimmed) {
                    Ok(p) => Reply::Project { project: Some(p) },
                    Err(e) => Reply::Error {
                        message: format!("改名失败: {e}"),
                    },
                }
            }
        }
        Request::AddBookmark {
            scope,
            project_id,
            url,
            title,
        } => match bookmarks.add(scope, project_id, &url, &title) {
            Ok(_) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("加入收藏失败: {e}"),
            },
        },
        Request::RemoveBookmark { id } => match bookmarks.remove(id) {
            Ok(()) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("移除收藏失败: {e}"),
            },
        },
        Request::ListBookmarks { project_id } => match bookmarks.list(project_id) {
            Ok(bookmarks) => Reply::Bookmarks { bookmarks },
            Err(e) => Reply::Error {
                message: format!("列收藏失败: {e}"),
            },
        },
        Request::ListBrowserDomains => match bookmarks.list_browser_domains() {
            Ok(urls) => Reply::BrowserUrls { urls },
            Err(e) => Reply::Error {
                message: format!("读取常用域名失败: {e}"),
            },
        },
        Request::ListBrowserHistory { project_id } => {
            match bookmarks.list_browser_history(project_id) {
                Ok(urls) => Reply::BrowserUrls { urls },
                Err(e) => Reply::Error {
                    message: format!("读取浏览历史失败: {e}"),
                },
            }
        }
        Request::RecordBrowserVisit { project_id, url } => {
            match bookmarks.record_browser_visit(project_id, &url) {
                Ok(()) => Reply::Ok,
                Err(e) => Reply::Error {
                    message: format!("保存浏览历史失败: {e}"),
                },
            }
        }
        Request::GetLocale => Reply::Locale {
            snapshot: locale.get(),
        },
        Request::SetLocale {
            preference,
            expected_revision,
            system_candidates,
        } => match locale.set(preference, expected_revision, system_candidates) {
            Ok(outcome) => Reply::LocaleWrite { outcome },
            Err(e) => Reply::Error {
                message: format!("写入语言设置失败: {e}"),
            },
        },
        Request::SaveCodeHealthReport {
            project_id,
            report_json,
            total_loc,
            total_functions,
            critical_functions,
            overall_tier,
            schema_version,
            git_head,
            git_branch,
            git_dirty,
        } => {
            let info = dozer_core::protocol::CodeHealthReportInfo {
                total_loc,
                total_functions,
                critical_functions,
                overall_tier,
                report_json,
                scanned_at_ms: 0, // store 内部会用自己的 now_ms() 覆盖
                schema_version,
                git_head,
                git_branch,
                git_dirty,
            };
            match code_health.save(project_id, &info) {
                Ok(()) => Reply::Ok,
                Err(e) => Reply::Error {
                    message: format!("保存代码健康度报告失败: {e}"),
                },
            }
        }
        Request::GetCodeHealthReport { project_id } => match code_health.get(project_id) {
            Ok(report) => Reply::CodeHealthReport { report },
            Err(e) => Reply::Error {
                message: format!("查询代码健康度报告失败: {e}"),
            },
        },
        Request::ListCodeHealthReports { project_id, limit } => {
            match code_health.list(project_id, limit) {
                Ok(reports) => Reply::CodeHealthReports { reports },
                Err(e) => Reply::Error {
                    message: format!("查询代码健康度历史失败: {e}"),
                },
            }
        }
        Request::ListTodos { project_id } => match todos.list(project_id) {
            Ok(todos) => Reply::Todos { todos },
            Err(e) => Reply::Error {
                message: format!("列任务失败: {e}"),
            },
        },
        Request::AddTodo {
            project_id,
            text,
            actor,
            category_id,
            plan_date,
            user_requested,
        } => match todos.add_with(
            project_id,
            &text,
            NewTodoOptions {
                actor: actor.as_deref(),
                category_id,
                plan_date: plan_date.as_deref(),
                user_requested,
            },
        ) {
            Ok(todo) => Reply::Todo { todo },
            Err(e) => Reply::Error {
                message: format!("新增任务失败: {e}"),
            },
        },
        Request::ToggleTodo { id, done, actor } => match todos.toggle(id, done, actor.as_deref()) {
            Ok(todo) => Reply::Todo { todo },
            Err(e) => Reply::Error {
                message: format!("切换完成态失败: {e}"),
            },
        },
        Request::EditTodoText { id, text, actor } => {
            match todos.edit_text(id, &text, actor.as_deref()) {
                Ok(todo) => Reply::Todo { todo },
                Err(e) => Reply::Error {
                    message: format!("改任务文字失败: {e}"),
                },
            }
        }
        Request::DeleteTodo { id, actor } => match todos.delete(id, actor.as_deref()) {
            Ok(()) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("删除任务失败: {e}"),
            },
        },
        Request::ReorderTodo { id, after_id } => match todos.reorder(id, after_id) {
            Ok(todo) => Reply::Todo { todo },
            Err(e) => Reply::Error {
                message: format!("排序失败: {e}"),
            },
        },
        Request::SetTodoPlanDate { id, plan_date } => {
            match todos.set_plan_date(id, plan_date.as_deref()) {
                Ok(todo) => Reply::Todo { todo },
                Err(e) => Reply::Error {
                    message: format!("设置计划日期失败: {e}"),
                },
            }
        }
        Request::AssignTodoAgent { id, agent } => match todos.assign_agent(id, agent) {
            Ok(todo) => Reply::Todo { todo },
            Err(e) => Reply::Error {
                message: format!("指派任务失败: {e}"),
            },
        },
        Request::SetCategoryAutoPoll { id, enabled } => {
            match categories.set_auto_poll(id, enabled) {
                Ok(category) => Reply::Category { category },
                Err(e) => Reply::Error {
                    message: format!("设置自动轮询失败: {e}"),
                },
            }
        }
        Request::GetTodoExecution { id } => match executions.latest(id) {
            Ok(execution) => Reply::TodoExecution { execution },
            Err(e) => Reply::Error {
                message: format!("查询任务执行状态失败: {e}"),
            },
        },
        Request::GetTodoDetail { id } => match todos.get(id) {
            Ok(info) => {
                let turns = info
                    .dispatch_session_id
                    .as_deref()
                    .and_then(|sid| transcripts.get_conversation_turns(sid, -1, u32::MAX).ok())
                    .unwrap_or_default();
                Reply::TodoDetail { info, turns }
            }
            Err(e) => Reply::Error {
                message: format!("获取任务详情失败: {e}"),
            },
        },
        Request::SetTodoStatus {
            id,
            status,
            actor,
            note,
            session_id,
        } => {
            // 用户在界面上拖动不算有人在做,只记 agent 与外部渠道。
            let by_agent = actor.as_deref() != Some("user");
            let in_progress = status == dozer_core::protocol::TodoStoredStatus::InProgress;
            let conversation_id = session_id.as_deref().filter(|_| by_agent).and_then(|sid| {
                if dozer_core::protocol::is_dispatch_session(sid) {
                    return Some(sid.to_string());
                }
                registry
                    .get(sid)
                    .and_then(|s| conversation_id_for_session(&s, &transcripts))
            });
            // 离开进行中会结束时段,接手的对话要在那之前记下。
            if !in_progress
                && by_agent
                && let (Some(sid), Some(cid)) = (session_id.as_deref(), conversation_id.as_deref())
            {
                crate::work_intervals::record_handover(&todos, id, sid, actor.as_deref(), cid);
            }
            match todos.set_status_with_note(id, status, actor.as_deref(), note.as_deref()) {
                Ok(todo) => {
                    if in_progress && by_agent {
                        crate::work_intervals::record_start(
                            &todos,
                            id,
                            session_id.as_deref(),
                            actor.as_deref(),
                            conversation_id.as_deref(),
                        );
                    }
                    Reply::Todo { todo }
                }
                Err(e) => Reply::Error {
                    message: format!("设置任务状态失败: {e}"),
                },
            }
        }
        Request::ListProjectWorkIntervals { project_id } => {
            crate::work_intervals::settle_exited(&todos, None, &registry, &transcripts);
            match todos.project_work_intervals(project_id) {
                Ok(intervals) => Reply::ProjectWorkIntervals { intervals },
                Err(e) => Reply::Error {
                    message: format!("读取项目工作时段失败: {e}"),
                },
            }
        }
        Request::ListTodoWorkIntervals { todo_id } => {
            crate::work_intervals::settle_exited(&todos, Some(todo_id), &registry, &transcripts);
            match todos.work_intervals(todo_id) {
                Ok(intervals) => Reply::TodoWorkIntervals { intervals },
                Err(e) => Reply::Error {
                    message: format!("读取任务工作时段失败: {e}"),
                },
            }
        }
        Request::SaveCommitReviews {
            todo_id,
            verdicts,
            agent,
            session_id,
        } => {
            let conversation_id =
                reviewer_conversation(session_id.as_deref(), &registry, &transcripts);
            let reviewer = crate::commit_reviews::Reviewer {
                agent: &agent,
                session_id: session_id.as_deref(),
                conversation_id: conversation_id.as_deref(),
            };
            match todos.save_commit_reviews(todo_id, &verdicts, &reviewer) {
                Ok(reviews) => Reply::CommitReviews { reviews },
                Err(e) => Reply::Error {
                    message: format!("保存复核结论失败: {e}"),
                },
            }
        }
        Request::ListCommitReviews {
            project_id,
            todo_id,
        } => match todos.commit_reviews(project_id, todo_id) {
            Ok(reviews) => Reply::CommitReviews { reviews },
            Err(e) => Reply::Error {
                message: format!("读取复核结论失败: {e}"),
            },
        },
        Request::SaveRequirementReview {
            todo_id,
            items,
            commits,
            agent,
            session_id,
        } => {
            let conversation_id =
                reviewer_conversation(session_id.as_deref(), &registry, &transcripts);
            let reviewer = crate::commit_reviews::Reviewer {
                agent: &agent,
                session_id: session_id.as_deref(),
                conversation_id: conversation_id.as_deref(),
            };
            match todos.save_requirement_review(todo_id, &items, &commits, &reviewer) {
                Ok(review) => Reply::RequirementReviews {
                    reviews: vec![review],
                },
                Err(e) => Reply::Error {
                    message: format!("保存要求复核失败: {e}"),
                },
            }
        }
        Request::ListRequirementReviews { todo_id } => match todos.requirement_reviews(todo_id) {
            Ok(reviews) => Reply::RequirementReviews { reviews },
            Err(e) => Reply::Error {
                message: format!("读取要求复核失败: {e}"),
            },
        },
        Request::SessionBriefing { session_id } => {
            let project_id = registry.get(&session_id).and_then(|s| s.info().project_id);
            let text = project_id.map_or_else(String::new, |project_id| {
                // 某一张表读不出来时只缺那一部分,简报不整份丢掉。
                let memories = memories
                    .list(project_id)
                    .inspect_err(|error| {
                        dozer_core::log_warn!(LOG, %error, "开工简报读取共享记忆失败");
                    })
                    .ok();
                let todos = todos
                    .list(project_id)
                    .inspect_err(|error| {
                        dozer_core::log_warn!(LOG, %error, "开工简报读取任务失败");
                    })
                    .ok()
                    .map(|todos| {
                        let count = |paused| {
                            todos
                                .iter()
                                .filter(|t| !t.done && t.paused == paused)
                                .count()
                        };
                        crate::briefing::TodoCounts {
                            open: count(false),
                            suggested: count(true),
                        }
                    });
                let unread = memories.as_deref().map_or_else(HashSet::new, |memories| {
                    rules.unread_rules(project_id, memories)
                });
                crate::briefing::build_briefing(memories.as_deref(), &unread, todos)
            });
            Reply::SessionBriefing { text }
        }
        Request::ListMemories {
            project_id,
            include_hidden,
        } => match if include_hidden {
            memories.list(project_id)
        } else {
            memories.list_for_agents(project_id)
        } {
            Ok(memories) => Reply::Memories { memories },
            Err(e) => Reply::Error {
                message: format!("列共享记忆失败: {e}"),
            },
        },
        Request::WriteMemory {
            project_id,
            title,
            kind,
            description,
            body,
            actor,
            expected_ms,
        } => {
            let write = MemoryWrite {
                title,
                kind,
                description,
                body,
                actor,
                expected_ms,
            };
            detail_or(rules.save(project_id, &write), "写共享记忆失败")
        }
        Request::GetMemory {
            project_id,
            id,
            include_hidden,
        } => match if include_hidden {
            memories.get(project_id, id)
        } else {
            memories.get_for_agents(project_id, id)
        } {
            Ok(detail) => Reply::MemoryDetail { detail },
            Err(e) => Reply::Error {
                message: format!("查共享记忆失败: {e}"),
            },
        },
        Request::ReviewMemory {
            project_id,
            id,
            action,
            expected_ms,
        } => detail_or(
            rules.review(project_id, id, action, expected_ms),
            "review 共享记忆失败",
        ),
        Request::ListProjectRules { project_id } => match rules.list(project_id) {
            Ok(rules) => Reply::ProjectRules { rules },
            Err(e) => Reply::Error {
                message: format!("列项目规则失败: {e}"),
            },
        },
        Request::ClaimProjectRule {
            project_id,
            uuid,
            seen_hash,
        } => detail_or(
            rules.claim(project_id, &uuid, &seen_hash),
            "认领项目规则失败",
        ),
        Request::PreviewRuleReferences { project_id } => {
            match rules.preview_references(project_id) {
                Ok(changes) => Reply::RulePreview { changes },
                Err(e) => Reply::Error {
                    message: format!("检查规则引用失败: {e}"),
                },
            }
        }
        Request::RestoreRuleReferences {
            project_id,
            expected,
        } => match rules.restore_references(project_id, &expected) {
            Ok(()) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("补回规则引用失败: {e}"),
            },
        },
        Request::PreviewRulePromotion {
            project_id,
            id,
            title,
            body,
        } => match rules.preview(project_id, id, &title, &body) {
            Ok(changes) => Reply::RulePreview { changes },
            Err(e) => Reply::Error {
                message: format!("预览项目规则失败: {e}"),
            },
        },
        Request::PromoteMemory {
            project_id,
            id,
            expected_ms,
            title,
            body,
        } => detail_or(
            rules.promote(project_id, id, expected_ms, &title, &body),
            "提升为项目规则失败",
        ),
        Request::DemoteMemory {
            project_id,
            id,
            expected_ms,
            seen_hash,
        } => detail_or(
            rules.demote(project_id, id, expected_ms, seen_hash.as_deref()),
            "移出项目规则失败",
        ),
        Request::ResolveRuleDrift {
            project_id,
            id,
            expected_ms,
            seen_hash,
            choice,
        } => detail_or(
            rules.resolve(project_id, id, expected_ms, seen_hash.as_deref(), choice),
            "处理项目规则失败",
        ),
        Request::ImportAgentMemories { project_id } => match projects.path_of(project_id) {
            Ok(Some(root)) => {
                let s = crate::memory_mirror::import(&memories, home, project_id, root.as_ref());
                Reply::MemoryImport {
                    imported: s.imported,
                    updated: s.updated,
                    skipped: s.skipped,
                }
            }
            Ok(None) => Reply::Error {
                message: format!("导入记忆文件失败: 项目不存在: {project_id}"),
            },
            Err(e) => Reply::Error {
                message: format!("导入记忆文件失败: {e}"),
            },
        },
        Request::DeleteMemory {
            project_id,
            id,
            actor,
            expected_ms,
        } => match rules.delete(project_id, id, &actor, expected_ms) {
            Ok(()) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("删共享记忆失败: {e}"),
            },
        },
        Request::CreateGroup { project_id, topic } => {
            match groups.store().create_group(project_id, &topic) {
                Ok(group) => Reply::Group { group },
                Err(e) => Reply::Error {
                    message: format!("新建群聊失败: {e}"),
                },
            }
        }
        Request::ListGroups { project_id } => match groups.store().list_groups(project_id) {
            Ok(groups) => Reply::Groups { groups },
            Err(e) => Reply::Error {
                message: format!("列群聊失败: {e}"),
            },
        },
        Request::DeleteGroup { group_id } => match groups.delete_group(group_id) {
            Ok(()) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("删除群聊失败: {e}"),
            },
        },
        Request::AddGroupMember {
            group_id,
            agent,
            handle,
            role_prompt,
        } => {
            match groups
                .store()
                .add_member(group_id, agent, &handle, &role_prompt)
            {
                Ok(group) => Reply::Group { group },
                Err(e) => Reply::Error {
                    message: format!("添加成员失败: {e}"),
                },
            }
        }
        Request::UpdateGroupMember {
            member_id,
            handle,
            role_prompt,
        } => {
            match groups
                .store()
                .update_member(member_id, &handle, &role_prompt)
            {
                Ok(group) => Reply::Group { group },
                Err(e) => Reply::Error {
                    message: format!("修改成员失败: {e}"),
                },
            }
        }
        Request::RemoveGroupMember { member_id } => match groups.store().remove_member(member_id) {
            Ok(group) => Reply::Group { group },
            Err(e) => Reply::Error {
                message: format!("移除成员失败: {e}"),
            },
        },
        Request::PostGroupMessage { group_id, text } => match groups.post(group_id, &text) {
            Ok(o) => Reply::GroupPosted {
                human: o.human,
                placeholders: o.placeholders,
                unknown_handles: o.unknown_handles,
            },
            Err(e) => Reply::Error {
                message: format!("发送失败: {e}"),
            },
        },
        Request::ListGroupMessages {
            group_id,
            after_rev,
            limit,
        } => {
            match groups
                .store()
                .list_messages_after_rev(group_id, after_rev, limit.clamp(1, 500))
            {
                Ok((messages, latest_rev)) => Reply::GroupMessages {
                    messages,
                    latest_rev,
                },
                Err(e) => Reply::Error {
                    message: format!("取群消息失败: {e}"),
                },
            }
        }
        Request::CancelGroup { group_id, scope } => {
            groups.cancel(group_id, scope);
            Reply::Ok
        }
        Request::RetryGroupMessage { message_id } => match groups.retry(message_id) {
            Ok(message) => Reply::GroupMessage { message },
            Err(e) => Reply::Error {
                message: format!("重试失败: {e}"),
            },
        },
        Request::SetGroupTurnTaking { group_id, enabled } => {
            match groups.store().set_turn_taking(group_id, enabled) {
                Ok(group) => Reply::Group { group },
                Err(e) => Reply::Error {
                    message: format!("保存轮流发言开关失败: {e}"),
                },
            }
        }
        Request::GetGroupSummary { group_id } => match groups.summary_state(group_id) {
            Ok(state) => Reply::GroupSummary { state },
            Err(e) => Reply::Error {
                message: format!("取群聊总结失败: {e}"),
            },
        },
        Request::GenerateGroupSummary { group_id } => match groups.generate_summary(group_id) {
            Ok(state) => Reply::GroupSummary { state },
            Err(e) => Reply::Error {
                message: e.to_string(),
            },
        },
        // 旧 GUI 仍可能发这个请求:变体保留在协议里以免反序列化失败,但功能已移除,
        // 不再新建待办(原有已转出的任务保留)。
        Request::PushGroupMessageToTodo { .. } => Reply::Error {
            message: "群聊的「转为待办」已移除，请直接让 agent 在群聊里创建任务".into(),
        },
        Request::ListCategories { project_id } => match categories.list(project_id) {
            Ok(categories) => Reply::Categories { categories },
            Err(e) => Reply::Error {
                message: format!("列分类失败: {e}"),
            },
        },
        Request::AddCategory {
            project_id,
            parent_id,
            name,
        } => match categories.add(project_id, parent_id, &name) {
            Ok(category) => Reply::Category { category },
            Err(e) => Reply::Error {
                message: format!("新增分类失败: {e}"),
            },
        },
        Request::RenameCategory { id, name } => match categories.rename(id, &name) {
            Ok(category) => Reply::Category { category },
            Err(e) => Reply::Error {
                message: format!("重命名分类失败: {e}"),
            },
        },
        Request::DeleteCategory { id } => match categories.delete(id) {
            Ok(()) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("删除分类失败: {e}"),
            },
        },
        Request::ReparentCategory { id, new_parent_id } => {
            match categories.reparent(id, new_parent_id) {
                Ok(category) => Reply::Category { category },
                Err(e) => Reply::Error {
                    message: format!("移动分类失败: {e}"),
                },
            }
        }
        Request::MoveCategorySibling { id, direction } => {
            match categories.move_sibling(id, direction) {
                Ok(category) => Reply::Category { category },
                Err(e) => Reply::Error {
                    message: format!("调整分类顺序失败: {e}"),
                },
            }
        }
        Request::SetTodoCategory { id, category_id } => {
            // 挂真实分类前先校验它存在且属于同一 project——
            // 防止 GUI 传错 id 把任务挂到别的项目的分类下面。
            // `TodoStore` 自己不知道 `CategoryStore` 的存在,
            // 这层校验只能在这里(两个 store 的交汇点)做。
            let validation = match category_id {
                None => Ok(()),
                Some(cat_id) => todos.get(id).and_then(|todo| {
                    let same_project = categories
                        .list(todo.project_id)?
                        .iter()
                        .any(|c| c.id == cat_id);
                    if same_project {
                        Ok(())
                    } else {
                        Err(anyhow::anyhow!("分类 id={cat_id} 不存在或不属于该项目"))
                    }
                }),
            };
            match validation.and_then(|()| todos.set_category(id, category_id)) {
                Ok(todo) => Reply::Todo { todo },
                Err(e) => Reply::Error {
                    message: format!("设置任务分类失败: {e}"),
                },
            }
        }
        Request::UpdatePreviewContext {
            project_id,
            context,
        } => {
            preview_contexts.update(project_id, context);
            Reply::Ok
        }
        Request::GetPreviewContext { project_id } => Reply::PreviewContext {
            context: preview_contexts.get(project_id),
        },
        // T13:下行预览命令。旧线上形状保留,内部走通用能力总线。
        Request::TakePendingPreviewCommands { project_id } => Reply::PendingPreviewCommands {
            commands: crate::preview_commands::take(&capability_bus, project_id),
        },
        Request::ReportPreviewCommandOutcome { outcome } => {
            crate::preview_commands::report(&capability_bus, outcome);
            Reply::Ok
        }
        // 通用能力总线:GUI 轮询取走 / 回报结果。调用方在 server.rs 里等待终态。
        Request::TakePendingCapabilities {
            project_id,
            gui_instance,
        } => Reply::PendingCapabilities {
            requests: capability_bus.take(project_id, gui_instance.as_deref(), None),
        },
        Request::ReportCapabilityResult {
            result,
            gui_instance,
        } => {
            if capability_bus.report(result, gui_instance.as_deref()) {
                Reply::Ok
            } else {
                Reply::Error {
                    message: "Capability request expired or does not belong to this provider"
                        .into(),
                }
            }
        }
        // 跨重连查询 / 取消:未知 id 回 InvalidParams(浏览器的
        // `unknown browser operation id` 由适配层翻译)。
        Request::QueryCapability {
            project_id,
            request_id,
        } => Reply::CapabilityResult {
            result: capability_bus
                .query(project_id, &request_id)
                .unwrap_or_else(|| {
                    CapabilityResult::failed(
                        request_id,
                        dozer_core::protocol::CapabilityErrorClass::InvalidParams,
                        "unknown capability request id",
                    )
                }),
        },
        Request::CancelCapability {
            project_id,
            request_id,
        } => Reply::CapabilityResult {
            result: capability_bus
                .cancel(project_id, &request_id)
                .unwrap_or_else(|| {
                    CapabilityResult::failed(
                        request_id,
                        dozer_core::protocol::CapabilityErrorClass::InvalidParams,
                        "unknown capability request id",
                    )
                }),
        },
        Request::ListConversations {
            cwd,
            agent,
            limit,
            offset,
        } => match transcripts.list_reviewable_conversations(&cwd, agent, limit, offset) {
            Ok(conversations) => Reply::Conversations { conversations },
            Err(e) => Reply::Error {
                message: format!("列对话失败: {e}"),
            },
        },
        Request::GetConversationTurns {
            conversation_id,
            after_turn_index,
            limit,
        } => match transcripts.get_conversation_turns(&conversation_id, after_turn_index, limit) {
            Ok(turns) => Reply::ConversationTurns {
                conversation_id,
                turns,
            },
            Err(e) => Reply::Error {
                message: format!("查询回合失败: {e}"),
            },
        },
        Request::BackfillProjectTranscripts { cwd } => {
            let report = transcripts.backfill_project_report(&cwd);
            Reply::BackfillDone {
                imported_files: report.imported_files,
                failed_total: report.failed_total,
                failures: report.failures,
            }
        }
        Request::RemoveProject { id } => match projects.remove(id) {
            Ok(()) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("删除项目失败: {e}"),
            },
        },
        Request::DeleteProjectTranscripts { cwd } => {
            match transcripts.delete_project_transcripts(&cwd) {
                Ok(conversations) => Reply::DeletedTranscripts { conversations },
                Err(e) => Reply::Error {
                    message: format!("删除 agent 历史失败: {e}"),
                },
            }
        }
        Request::ListConversationsWithSummaries {
            cwd,
            agent,
            limit,
            offset,
        } => match transcripts.list_reviewable_conversations(&cwd, agent, limit, offset) {
            Ok(conversations) => {
                let ids: Vec<String> = conversations
                    .iter()
                    .map(|c| c.conversation_id.clone())
                    .collect();
                let task_ids: std::collections::HashMap<String, i64> = projects
                    .list()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|p| p.path == cwd)
                    .flat_map(|p| todos.list(p.id).unwrap_or_default())
                    .filter_map(|t| t.dispatch_session_id.map(|cid| (cid, t.id)))
                    .collect();
                let mut summaries = session_summaries.get_many(&ids).unwrap_or_default();
                for (cid, result) in summary_jobs.get_results_many(&ids).unwrap_or_default() {
                    let old = summaries.get(&cid);
                    summaries.insert(
                        cid.clone(),
                        dozer_core::protocol::SessionSummaryPayload {
                            session_id: old
                                .map(|s| s.session_id.clone())
                                .unwrap_or_else(|| format!("summary:{}", result.source_job_id)),
                            agent_kind: result.provider,
                            conversation_id: Some(cid.clone()),
                            title: result.title,
                            summary: result.summary,
                            status: dozer_core::protocol::SummaryStatus::AiGenerated,
                            created_ts_ms: result.generated_at,
                            task_id: old
                                .and_then(|s| s.task_id)
                                .or_else(|| task_ids.get(&cid).copied()),
                        },
                    );
                }
                let rows = conversations
                    .into_iter()
                    .map(|c| {
                        let s = summaries.get(&c.conversation_id).cloned();
                        (c, s)
                    })
                    .collect();
                Reply::ConversationsWithSummaries { rows }
            }
            Err(e) => Reply::Error {
                message: format!("列对话失败: {e}"),
            },
        },
        Request::GetUsageSummary { cwd, since_ts } => {
            match transcripts.get_usage_summary(&cwd, since_ts) {
                Ok(rows) => Reply::UsageSummary { rows },
                Err(e) => Reply::Error {
                    message: format!("查询用量失败: {e}"),
                },
            }
        }
        Request::RecordSessionSummary {
            session_id,
            title,
            summary,
        } => match registry.get(&session_id) {
            None => Reply::Error {
                message: format!("会话不存在: {session_id}"),
            },
            Some(s) => {
                let payload = dozer_core::protocol::SessionSummaryPayload {
                    session_id: session_id.clone(),
                    agent_kind: s.info().agent,
                    conversation_id: conversation_id_for_session(&s, &transcripts),
                    title,
                    summary,
                    status: dozer_core::protocol::SummaryStatus::AiGenerated,
                    created_ts_ms: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0),
                    task_id: None,
                };
                match session_summaries.record(&payload) {
                    Ok(()) => Reply::Ok,
                    Err(e) => Reply::Error {
                        message: format!("会话总结落库失败: {e}"),
                    },
                }
            }
        },
        Request::GetSessionSummary { session_id } => match session_summaries.get(&session_id) {
            Ok(summary) => Reply::SessionSummary { summary },
            Err(e) => Reply::Error {
                message: format!("查询会话总结失败: {e}"),
            },
        },

        Request::CloseWithSummary { session_id } => match registry.get(&session_id) {
            None => Reply::Error {
                message: format!("会话不存在: {session_id}"),
            },
            Some(s) => {
                if let Err(e) = enqueue_session_summary(
                    &s,
                    &transcripts,
                    &summary_service,
                    dozer_core::protocol::SummaryTrigger::Close,
                ) {
                    dozer_core::log_warn!(LOG, error=%e, %session_id, "提交关闭总结任务失败");
                }
                if let Err(e) = registry.kill(&session_id) {
                    dozer_core::log_warn!(LOG, error = %e, %session_id, "关闭会话失败(可能已死亡)");
                }
                Reply::Ok
            }
        },
        Request::GetSessionSummaryBackfillStatus { cwd } => {
            let progress = backfill_registry.get(&cwd).unwrap_or_default();
            Reply::BackfillStatus {
                total: progress.total,
                completed: progress.completed,
            }
        }
        Request::SubmitSummaryJob {
            conversation_id,
            source_session_id,
            trigger,
            provider,
            model,
            force,
        } => match crate::summary_config::resolve_provider(provider, model.clone()) {
            crate::summary_config::SummaryProviderResolution::Required => Reply::Error {
                message: "未配置 summary provider(需 summary 配置或 default_agent)".into(),
            },
            crate::summary_config::SummaryProviderResolution::Configured(cfg, _) => {
                let spec = crate::summary_service::SubmitSpec {
                    conversation_id,
                    source_session_id,
                    trigger,
                    provider: cfg.provider,
                    requested_model: cfg.model.or(model),
                    force,
                };
                match summary_service.submit_single(&spec) {
                    Ok(job_id) => Reply::SummaryJobSubmitted { job_id },
                    Err(e) => Reply::Error {
                        message: format!("提交总结任务失败: {e}"),
                    },
                }
            }
        },
        Request::SubmitSummaryBatch {
            cwd,
            provider,
            model,
        } => match summary_service.submit_batch_with_provider(&cwd, provider, model) {
            Ok((batch_id, total)) => Reply::SummaryBatchSubmitted { batch_id, total },
            Err(e) => Reply::Error {
                message: format!("提交批次失败: {e}"),
            },
        },
        Request::PreviewSummaryBatch { cwd } => match summary_service.preview_batch(&cwd) {
            Ok(preview) => Reply::SummaryBatchPreview { preview },
            Err(e) => Reply::Error {
                message: format!("预览总结批次失败: {e}"),
            },
        },
        Request::GetSummaryJob { job_id } => match summary_service.jobs.get_job(job_id) {
            Ok(job) => Reply::SummaryJob { job },
            Err(e) => Reply::Error {
                message: format!("查询任务失败: {e}"),
            },
        },
        Request::GetSummaryBatch { batch_id } => match summary_service.jobs.get_batch(batch_id) {
            Ok(batch) => Reply::SummaryBatch { batch },
            Err(e) => Reply::Error {
                message: format!("查询批次失败: {e}"),
            },
        },
        Request::RetrySummaryJob { job_id } => match summary_service.retry_job(job_id) {
            Ok(new_id) => Reply::SummaryJobSubmitted { job_id: new_id },
            Err(e) => Reply::Error {
                message: format!("重试失败: {e}"),
            },
        },
        Request::CancelSummaryBatch { batch_id } => match summary_service.cancel_batch(batch_id) {
            Ok(()) => Reply::Ok,
            Err(e) => Reply::Error {
                message: format!("取消失败: {e}"),
            },
        },
        Request::GetSummaryProvider {
            ui_choice,
            ui_model,
        } => {
            let info = match crate::summary_config::resolve_provider(ui_choice, ui_model) {
                crate::summary_config::SummaryProviderResolution::Configured(cfg, src) => {
                    dozer_core::protocol::SummaryProviderInfo {
                        provider: Some(cfg.provider),
                        model: cfg.model,
                        source: Some(
                            match src {
                                crate::summary_config::SummaryConfigSource::Ui => "ui",
                                crate::summary_config::SummaryConfigSource::Summary => "summary",
                                crate::summary_config::SummaryConfigSource::BuiltInDefault => {
                                    "built_in_default"
                                }
                            }
                            .to_string(),
                        ),
                        required: false,
                    }
                }
                crate::summary_config::SummaryProviderResolution::Required => {
                    dozer_core::protocol::SummaryProviderInfo {
                        provider: None,
                        model: None,
                        source: None,
                        required: true,
                    }
                }
            };
            Reply::SummaryProvider { info }
        }
        Request::GetSummaryResult { conversation_id } => {
            match summary_service.jobs.get_result(&conversation_id) {
                Ok(result) => Reply::SummaryResult { result },
                Err(e) => Reply::Error {
                    message: format!("查询结果失败: {e}"),
                },
            }
        }
        Request::LocateInFile {
            project_id,
            path,
            query,
        } => {
            let root = projects
                .list()
                .ok()
                .and_then(|ps| ps.into_iter().find(|p| p.id == project_id))
                .map(|p| std::path::PathBuf::from(p.path));
            match root {
                None => Reply::Error {
                    message: "项目不存在".into(),
                },
                Some(root) => match crate::file_mutation::locate_in_file(&root, &path, &query) {
                    Ok(matches) => Reply::LocateMatches { matches },
                    Err(crate::file_mutation::LocateError::Limit(reason)) => {
                        Reply::Error { message: reason }
                    }
                    Err(e) => Reply::LocateMatches {
                        matches: locate_error_to_empty_with_log(e, &path),
                    },
                },
            }
        }
        Request::LocateInFileV2 {
            project_id,
            path,
            query,
        } => {
            let root = projects
                .list()
                .ok()
                .and_then(|ps| ps.into_iter().find(|p| p.id == project_id))
                .map(|p| std::path::PathBuf::from(p.path));
            match root {
                None => Reply::Error {
                    message: "项目不存在".into(),
                },
                Some(root) => {
                    match crate::file_mutation::locate_in_file_report(&root, &path, &query) {
                        Ok(report) => Reply::LocateReport { report },
                        Err(crate::file_mutation::LocateError::Limit(reason)) => {
                            Reply::Error { message: reason }
                        }
                        Err(e) => Reply::LocateMatches {
                            matches: locate_error_to_empty_with_log(e, &path),
                        },
                    }
                }
            }
        }
        Request::ApplyPreciseEdit {
            project_id,
            path,
            start_line,
            start_col,
            end_line,
            end_col,
            expected_text,
            new_text,
            summary,
            actor,
            session_id,
        } => {
            let root = projects
                .list()
                .ok()
                .and_then(|ps| ps.into_iter().find(|p| p.id == project_id))
                .map(|p| std::path::PathBuf::from(p.path));
            match root {
                None => Reply::Error {
                    message: "项目不存在".into(),
                },
                Some(root) => {
                    let input = crate::file_mutation::ApplyEditInput {
                        start_line,
                        start_col,
                        end_line,
                        end_col,
                        expected_text,
                        new_text: new_text.clone(),
                    };
                    let outcome =
                        match crate::file_mutation::apply_precise_edit(&root, &path, input) {
                            Ok(Ok(applied)) => {
                                let history_id = file_edit_history
                                    .record(crate::file_edit_history::NewFileEditHistoryEntry {
                                        project_id,
                                        target_path: path.clone(),
                                        actor,
                                        session_id,
                                        start_line,
                                        start_col,
                                        end_line,
                                        end_col,
                                        old_text: applied.old_text,
                                        new_text,
                                        summary,
                                    })
                                    .unwrap_or_else(|e| {
                                        dozer_core::log_warn!(LOG,
                                            error = %e,
                                            path = %path,
                                            "file_edit_history 写入失败(文件已改盘,仅历史记录丢失)"
                                        );
                                        -1
                                    });
                                let outcome = dozer_core::protocol::MutationOutcome::Applied {
                                    new_start_line: applied.new_start_line,
                                    new_start_col: applied.new_start_col,
                                    new_end_line: applied.new_end_line,
                                    new_end_col: applied.new_end_col,
                                    history_id,
                                };
                                // The tool takes a project-relative path; preview
                                // tabs are matched by the full one.
                                schedule_post_edit_reveal(
                                    capability_bus.clone(),
                                    project_id,
                                    root.join(&path).to_string_lossy().into_owned(),
                                    applied.new_start_line,
                                    applied.new_start_col,
                                    applied.new_end_line,
                                    applied.new_end_col,
                                );
                                outcome
                            }
                            Ok(Err(actual_text)) => {
                                dozer_core::protocol::MutationOutcome::Conflict { actual_text }
                            }
                            Err(crate::file_mutation::LocateError::OutOfBounds) => {
                                dozer_core::protocol::MutationOutcome::PathOutOfBounds
                            }
                            Err(crate::file_mutation::LocateError::SymlinkRejected) => {
                                dozer_core::protocol::MutationOutcome::PathOutOfBounds
                            }
                            Err(crate::file_mutation::LocateError::NotFound) => {
                                dozer_core::protocol::MutationOutcome::NotFound
                            }
                            Err(crate::file_mutation::LocateError::UnsupportedFile(reason))
                            | Err(crate::file_mutation::LocateError::Io(reason))
                            | Err(crate::file_mutation::LocateError::Limit(reason)) => {
                                dozer_core::protocol::MutationOutcome::Unwritable { reason }
                            }
                            Err(crate::file_mutation::LocateError::Unwritable(reason)) => {
                                dozer_core::protocol::MutationOutcome::Unwritable { reason }
                            }
                            Err(crate::file_mutation::LocateError::EmptyQuery) => {
                                unreachable!("apply_precise_edit 不会产生 EmptyQuery")
                            }
                        };
                    Reply::MutationResult { outcome }
                }
            }
        }
        Request::AddContextItem {
            project_id,
            entity_kind,
            entity_ref,
        } => {
            let root = projects
                .list()
                .ok()
                .and_then(|ps| ps.into_iter().find(|p| p.id == project_id))
                .map(|p| std::path::PathBuf::from(p.path));
            match root {
                None => Reply::Error {
                    message: "项目不存在".into(),
                },
                Some(root) => {
                    match crate::agent_context::validate_context_ref(&root, &entity_ref) {
                        Err(message) => Reply::Error { message },
                        Ok(()) => match file_edit_history.add_context_item(
                            project_id,
                            &entity_kind,
                            &entity_ref,
                        ) {
                            Ok(item) => Reply::ContextItem { item },
                            Err(e) => Reply::Error {
                                message: format!("添加上下文项失败: {e}"),
                            },
                        },
                    }
                }
            }
        }
        Request::RemoveContextItem { project_id, id } => {
            match file_edit_history.remove_context_item(project_id, id) {
                Ok(()) => Reply::Ok,
                Err(e) => Reply::Error {
                    message: format!("移除上下文项失败: {e}"),
                },
            }
        }
        Request::ListContextItems { project_id } => {
            match file_edit_history.list_context_items(project_id) {
                Ok(items) => Reply::ContextItems { items },
                Err(e) => Reply::Error {
                    message: format!("列上下文项失败: {e}"),
                },
            }
        }
        Request::ListFileEditHistory {
            project_id,
            path_filter,
            limit,
        } => match file_edit_history.list_history(project_id, path_filter.as_deref(), limit) {
            Ok(entries) => Reply::FileEditHistory { entries },
            Err(e) => Reply::Error {
                message: format!("查修改历史失败: {e}"),
            },
        },
        _ => Reply::Error {
            message: "unsupported synchronous request".into(),
        },
    }
}
