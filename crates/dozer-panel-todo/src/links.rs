//! 任务详情"关联"区的数据类型。归属判定在 [`dozer_model::links`]。

pub use dozer_model::links::*;

/// 详情弹窗里"关联"区的一个提交。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkedCommit {
    pub sha: String,
    pub short: String,
    pub summary: String,
    pub files: usize,
    pub review: Option<ReviewMark>,
}

/// 一个提交上的 agent 复核结论。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ReviewMark {
    pub belongs: bool,
    pub reason: String,
    pub agent: String,
    /// 复核会话就是做过这条任务的会话。
    pub self_review: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkedSession {
    pub agent: String,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// 没有对话记录时不给"打开"。
    pub conversation_id: Option<String>,
}

/// 详情里"要求复核"的一块:一次自评或一次他人复核。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RequirementBlock {
    pub agent: String,
    pub self_review: bool,
    pub created_ms: u64,
    /// 复核之后又有算作本任务的提交。
    pub new_changes: bool,
    /// 复核之后任务正文改过。
    pub text_changed: bool,
    pub items: Vec<dozer_model::RequirementItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct DetailLinks {
    pub sessions: Vec<LinkedSession>,
    pub confirmed: Vec<LinkedCommit>,
    pub possible: Vec<LinkedCommit>,
    /// agent 复核认为属于、但说明里没写编号的。
    pub reviewed: Vec<LinkedCommit>,
    /// 原属"可能"、复核认为无关的;界面折叠显示。
    pub rejected: Vec<LinkedCommit>,
    /// 仓库当前未提交的文件数;只在进行中 / 待验收时给,不声称属于本任务。
    pub uncommitted: Option<usize>,
    pub error: Option<String>,
    /// 提交行只显示、不可点(宿主没有能打开提交的面板)。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub commits_static: bool,
    /// agent 对任务要求的复核,他人在前。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requirement_reviews: Vec<RequirementBlock>,
}

impl DetailLinks {
    /// 按宿主实际能打开的面板收掉链接。
    pub fn restrict(&mut self, commits_openable: bool, sessions_openable: bool) {
        self.commits_static = !commits_openable;
        if !sessions_openable {
            for session in &mut self.sessions {
                session.conversation_id = None;
            }
        }
    }

    /// 这个提交号在关联区里列出过(只有列出过的才允许点开)。
    pub fn lists(&self, sha: &str) -> bool {
        [
            &self.confirmed,
            &self.reviewed,
            &self.possible,
            &self.rejected,
        ]
        .into_iter()
        .flatten()
        .any(|c| c.sha == sha)
    }

    /// 没有任何可显示的内容(整个区域不出现)。
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
            && self.confirmed.is_empty()
            && self.possible.is_empty()
            && self.reviewed.is_empty()
            && self.rejected.is_empty()
            && self.uncommitted.is_none_or(|n| n == 0)
            && self.error.is_none()
            && self.requirement_reviews.is_empty()
    }
}

#[cfg(test)]
mod restrict_tests {
    use super::*;

    fn links() -> DetailLinks {
        DetailLinks {
            sessions: vec![LinkedSession {
                agent: "claude".into(),
                started_ms: 1,
                ended_ms: None,
                conversation_id: Some("c1".into()),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn missing_panels_turn_their_links_into_plain_text() {
        let mut kept = links();
        kept.restrict(true, true);
        assert_eq!(kept, links());
        let json = serde_json::to_string(&kept).unwrap();
        assert!(!json.contains("commits_static"));

        let mut cut = links();
        cut.restrict(false, false);
        assert!(cut.commits_static);
        assert_eq!(cut.sessions[0].conversation_id, None);
    }
}
