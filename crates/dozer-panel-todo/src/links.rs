//! 任务详情"关联"区的数据类型。归属判定在 [`dozer_model::links`]。

pub use dozer_model::links::*;

/// 详情弹窗里"关联"区的一个提交。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkedCommit {
    pub sha: String,
    pub short: String,
    pub summary: String,
    pub files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkedSession {
    pub agent: String,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// 没有对话记录时不给"打开"。
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct DetailLinks {
    pub sessions: Vec<LinkedSession>,
    pub confirmed: Vec<LinkedCommit>,
    pub possible: Vec<LinkedCommit>,
    /// 仓库当前未提交的文件数;只在进行中 / 待验收时给,不声称属于本任务。
    pub uncommitted: Option<usize>,
    pub error: Option<String>,
}

impl DetailLinks {
    /// 没有任何可显示的内容(整个区域不出现)。
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
            && self.confirmed.is_empty()
            && self.possible.is_empty()
            && self.uncommitted.is_none_or(|n| n == 0)
            && self.error.is_none()
    }
}
