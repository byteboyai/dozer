//! 群聊只读工具 `read_group_messages`(Todo #386,plan
//! `docs/superpowers/plans/2026-12-25-group-chat-read-messages.md`)。
//!
//! 只读当前群:群 id 与可见范围由 dozerd 经启动参数给定,工具参数里没有群 id。
//! 可见消息与发言提示词历史同口径(`seq < before_seq`,且为 human 消息或
//! `Done` 的 agent 消息);不进入 `registry::DECLS` 与 `McpFeatures`,只挂在
//! `group-chat` profile 且带 scope 时。

use crate::capability_routes::route;
use crate::server::DozerMcpServer;
use dozer_capability::{CapabilityDecl, CapabilityPolicy, CapabilityToolSpec, ExecLocation};
use dozer_core::protocol::{GroupAuthor, GroupMemberInfo, GroupMessageInfo, GroupMessageStatus};
use rmcp::ErrorData as McpError;
use rmcp::handler::server::router::tool::ToolRoute;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use serde_json::json;
use std::collections::HashMap;

/// 单次返回正文合计上限(按 `chars()` 计)。
pub const MAX_OUTPUT_CHARS: usize = 12_000;
/// 向 dozerd 翻页取消息时每页条数。
const PAGE_LIMIT: u32 = 100;

/// 当前群 id 与可见范围上界(由 dozerd 拼 MCP 启动参数传入)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupScope {
    pub group_id: i64,
    pub before_seq: i64,
}

/// `read_group_messages` 的参数。群 id 不在参数里,agent 无法指定别的群。
#[derive(Debug, Default, serde::Deserialize, schemars::JsonSchema)]
pub struct ReadGroupMessagesParams {
    /// 起始消息序号(含),默认 1。
    #[serde(default)]
    pub from_seq: Option<i64>,
    /// 结束消息序号(含);省略则到当前可见历史的末尾。
    #[serde(default)]
    pub to_seq: Option<i64>,
    /// 只返回正文包含该关键词的消息(不分大小写的子串,匹配完整正文)。
    #[serde(default)]
    pub query: Option<String>,
    /// 只作用于 `from_seq` 那条消息的字符偏移(按字符,非字节),配合上次返回的 `next.offset` 续读。
    #[serde(default)]
    pub offset: Option<usize>,
}

const READ_DESCRIPTION: &str = "读取当前群聊的完整消息(只读当前群)。提示词里说更早消息已省略或某条消息过长已截断时,用它补读;返回 messages(seq/author/text/offset/total_chars)与 next(from_seq/offset,null 表示读完),按 next 继续传 from_seq 与 offset 可分段读完超长消息。可用 from_seq/to_seq 限定序号范围、query 按关键词过滤(不分大小写)。";

const READ_GROUP_MESSAGES: CapabilityToolSpec = CapabilityToolSpec {
    decl: CapabilityDecl {
        name: "read_group_messages",
        panel: "group_chat",
        group: "group_chat",
        policy: CapabilityPolicy::ReadOnly,
        exec: ExecLocation::Daemon,
        requires_session: false,
    },
    description: READ_DESCRIPTION,
    params_schema: reader_schema,
};

fn reader_schema() -> serde_json::Value {
    dozer_capability::schema_of::<ReadGroupMessagesParams>()
}

fn author_label(author: &GroupAuthor, roster: &[GroupMemberInfo]) -> String {
    match author {
        GroupAuthor::Human => "用户".to_string(),
        GroupAuthor::System => "系统".to_string(),
        GroupAuthor::Member { member_id } => match roster.iter().find(|m| m.id == *member_id) {
            Some(m) => format!("@{}（{}）", m.handle, m.agent.display_label()),
            None => "已移除成员".to_string(),
        },
    }
}

/// 一条消息是否与提示词历史同口径可见:human 消息,或 `Done` 的 agent 消息。
fn visible(message: &GroupMessageInfo) -> bool {
    match message.author {
        GroupAuthor::Human => true,
        GroupAuthor::Member { .. } => {
            matches!(message.status, Some(GroupMessageStatus::Done))
        }
        GroupAuthor::System => false,
    }
}

/// 纯筛选/分段:可见性(由调用方传入的 scope 给定范围)、序号范围、关键词、
/// 字符上限与 `offset` 续读都在这里完成,便于单测。
pub fn select(
    messages: &[GroupMessageInfo],
    roster: &[GroupMemberInfo],
    scope: &GroupScope,
    params: &ReadGroupMessagesParams,
) -> serde_json::Value {
    let from_seq = params.from_seq.unwrap_or(1);
    let query = params.query.as_deref().map(str::to_lowercase);
    let mut eligible: Vec<&GroupMessageInfo> = messages
        .iter()
        .filter(|m| m.seq < scope.before_seq && m.seq >= from_seq)
        .filter(|m| params.to_seq.is_none_or(|to| m.seq <= to))
        .filter(|m| visible(m))
        .filter(|m| {
            query
                .as_deref()
                .is_none_or(|q| m.text.to_lowercase().contains(q))
        })
        .collect();
    eligible.sort_by_key(|m| m.seq);

    let mut out = Vec::new();
    let mut used = 0usize;
    let mut next: Option<(i64, usize)> = None;

    for msg in eligible {
        let total_chars = msg.text.chars().count();
        let requested_offset = if msg.seq == from_seq {
            params.offset.unwrap_or(0)
        } else {
            0
        };
        let start = requested_offset.min(total_chars);
        let rest: Vec<char> = msg.text.chars().skip(start).collect();
        if rest.is_empty() {
            out.push(json!({
                "seq": msg.seq,
                "author": author_label(&msg.author, roster),
                "text": "",
                "offset": start,
                "total_chars": total_chars,
            }));
            continue;
        }
        if used + rest.len() > MAX_OUTPUT_CHARS {
            if out.is_empty() {
                let take = MAX_OUTPUT_CHARS.min(rest.len());
                let text: String = rest[..take].iter().collect();
                out.push(json!({
                    "seq": msg.seq,
                    "author": author_label(&msg.author, roster),
                    "text": text,
                    "offset": start,
                    "total_chars": total_chars,
                }));
                next = Some((msg.seq, start + take));
            } else {
                next = Some((msg.seq, 0));
            }
            break;
        }
        used += rest.len();
        let text: String = rest.into_iter().collect();
        out.push(json!({
            "seq": msg.seq,
            "author": author_label(&msg.author, roster),
            "text": text,
            "offset": start,
            "total_chars": total_chars,
        }));
    }

    let next = match next {
        Some((from_seq, offset)) => json!({ "from_seq": from_seq, "offset": offset }),
        None => serde_json::Value::Null,
    };
    json!({ "messages": out, "next": next })
}

impl DozerMcpServer {
    /// 读当前群消息:先确认群属于当前工作目录的项目,再翻页取全后筛选分段。
    pub async fn read_group_messages(
        &self,
        Parameters(params): Parameters<ReadGroupMessagesParams>,
    ) -> Result<CallToolResult, McpError> {
        let Some(scope) = self.group_scope() else {
            return Err(McpError::internal_error("当前进程没有群聊范围", None));
        };
        let (project_id, _agent) = self
            .resolve_project_and_agent()
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let groups = self
            .client()
            .list_groups(project_id)
            .await
            .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
        let Some(group) = groups.iter().find(|g| g.id == scope.group_id) else {
            return Err(McpError::invalid_params(
                "当前群不属于本项目或已删除".to_string(),
                None,
            ));
        };

        // `list_group_messages` 按 rev 翻页;rev 会随状态更新变化,取全后按
        // seq 排序,并按消息 id 去重(翻页期间状态变化可能让同一条再出现)。
        let mut by_id: HashMap<i64, GroupMessageInfo> = HashMap::new();
        let mut after_rev = 0i64;
        loop {
            let (page, latest_rev) = self
                .client()
                .list_group_messages(scope.group_id, after_rev, PAGE_LIMIT)
                .await
                .map_err(|e| McpError::internal_error(format!("{e}"), None))?;
            if page.is_empty() {
                break;
            }
            for message in page {
                by_id.insert(message.id, message);
            }
            if latest_rev <= after_rev {
                break;
            }
            after_rev = latest_rev;
        }
        let messages: Vec<GroupMessageInfo> = by_id.into_values().collect();
        let value = select(&messages, &group.members, &scope, &params);
        Ok(CallToolResult::structured(value))
    }
}

pub fn routes() -> Vec<ToolRoute<DozerMcpServer>> {
    vec![route!(
        READ_GROUP_MESSAGES,
        read_group_messages,
        ReadGroupMessagesParams
    )]
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::protocol::AgentKind;

    fn member(id: i64, agent: AgentKind, handle: &str) -> GroupMemberInfo {
        GroupMemberInfo {
            id,
            group_id: 7,
            agent,
            handle: handle.into(),
            role_prompt: String::new(),
        }
    }

    fn message(
        seq: i64,
        author: GroupAuthor,
        text: &str,
        status: Option<GroupMessageStatus>,
    ) -> GroupMessageInfo {
        GroupMessageInfo {
            id: seq,
            group_id: 7,
            seq,
            rev: seq,
            author,
            text: text.into(),
            mentions: vec![],
            status,
            duration_ms: None,
            created_ms: 0,
            todo_id: None,
        }
    }

    fn human(seq: i64, text: &str) -> GroupMessageInfo {
        message(seq, GroupAuthor::Human, text, None)
    }

    fn agent_done(seq: i64, member_id: i64, text: &str) -> GroupMessageInfo {
        message(
            seq,
            GroupAuthor::Member { member_id },
            text,
            Some(GroupMessageStatus::Done),
        )
    }

    fn roster() -> Vec<GroupMemberInfo> {
        vec![member(1, AgentKind::Claude, "架构师")]
    }

    fn scope(group_id: i64, before_seq: i64) -> GroupScope {
        GroupScope {
            group_id,
            before_seq,
        }
    }

    #[test]
    fn hides_messages_outside_prompt_eligibility() {
        let roster = roster();
        let messages = vec![
            human(1, "可见的提问"),
            message(
                2,
                GroupAuthor::Member { member_id: 1 },
                "排队中",
                Some(GroupMessageStatus::Queued),
            ),
            message(
                3,
                GroupAuthor::Member { member_id: 1 },
                "失败",
                Some(GroupMessageStatus::Failed {
                    reason: "x".into(),
                }),
            ),
            agent_done(4, 1, "完成"),
            message(5, GroupAuthor::System, "系统", None),
            human(6, "超出上界"),
        ];
        let value = select(
            &messages,
            &roster,
            &scope(7, 6),
            &ReadGroupMessagesParams::default(),
        );
        let seqs: Vec<i64> = value["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["seq"].as_i64().unwrap())
            .collect();
        assert_eq!(seqs, vec![1, 4]);
    }

    #[test]
    fn filters_by_range_and_case_insensitive_query() {
        let roster = roster();
        let messages = vec![
            human(1, "captcha 一"),
            human(2, "普通"),
            agent_done(3, 1, "讨论 CAPTCHA 二"),
            human(4, "captcha 三"),
            human(5, "captcha 四"),
        ];
        let value = select(
            &messages,
            &roster,
            &scope(7, 99),
            &ReadGroupMessagesParams {
                from_seq: Some(2),
                to_seq: Some(4),
                query: Some("CAPTCHA".into()),
                offset: None,
            },
        );
        let seqs: Vec<i64> = value["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["seq"].as_i64().unwrap())
            .collect();
        assert_eq!(seqs, vec![3, 4]);
        let authors: Vec<&str> = value["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["author"].as_str().unwrap())
            .collect();
        assert!(authors[0].contains("@架构师"));
    }

    #[test]
    fn splits_an_oversized_message_and_resumes_by_offset() {
        let roster = roster();
        let text = "测🙂".repeat(10_000);
        let messages = vec![human(1, &text)];
        let first = select(
            &messages,
            &roster,
            &scope(7, 99),
            &ReadGroupMessagesParams::default(),
        );
        let first_text = first["messages"][0]["text"].as_str().unwrap();
        assert_eq!(first_text.chars().count(), MAX_OUTPUT_CHARS);
        assert_eq!(
            first["next"],
            json!({ "from_seq": 1, "offset": MAX_OUTPUT_CHARS })
        );
        let second = select(
            &messages,
            &roster,
            &scope(7, 99),
            &ReadGroupMessagesParams {
                from_seq: Some(1),
                offset: Some(MAX_OUTPUT_CHARS),
                ..Default::default()
            },
        );
        let second_text = second["messages"][0]["text"].as_str().unwrap();
        assert_eq!(format!("{first_text}{second_text}"), text);
        assert_eq!(second["next"], serde_json::Value::Null);
        assert_eq!(second["messages"][0]["offset"], MAX_OUTPUT_CHARS);
        assert_eq!(second["messages"][0]["total_chars"], 20_000);
    }

    #[test]
    fn stops_before_a_message_that_does_not_fit() {
        let roster = roster();
        let a = "甲".repeat(7_000);
        let b = "乙".repeat(7_000);
        let messages = vec![human(1, &a), human(2, &b)];
        let value = select(
            &messages,
            &roster,
            &scope(7, 99),
            &ReadGroupMessagesParams::default(),
        );
        let arr = value["messages"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["seq"], 1);
        assert_eq!(value["next"], json!({ "from_seq": 2, "offset": 0 }));
    }

    #[test]
    fn offset_past_the_end_returns_empty_text_and_moves_on() {
        let roster = roster();
        let messages = vec![human(1, "短"), human(2, "下一条")];
        let value = select(
            &messages,
            &roster,
            &scope(7, 99),
            &ReadGroupMessagesParams {
                from_seq: Some(1),
                offset: Some(99),
                ..Default::default()
            },
        );
        let arr = value["messages"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["text"], "");
        assert_eq!(arr[0]["offset"], 1);
        assert_eq!(arr[0]["total_chars"], 1);
        assert_eq!(arr[1]["seq"], 2);
        assert_eq!(arr[1]["text"], "下一条");
        assert_eq!(value["next"], serde_json::Value::Null);
    }

    #[test]
    fn author_label_marks_removed_members() {
        let messages = vec![agent_done(1, 99, "旧话")];
        let value = select(
            &messages,
            &roster(),
            &scope(7, 99),
            &ReadGroupMessagesParams::default(),
        );
        assert_eq!(value["messages"][0]["author"], "已移除成员");
    }
}
