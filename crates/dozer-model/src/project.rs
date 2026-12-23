use serde::{Deserialize, Serialize};

/// 项目（甲方资产域的根；P1g）。id 为 dozerd SQLite 主键。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub id: i64,
    pub path: String,
    pub name: String,
    /// 用户在 Dozer 里最后一次打开/激活该项目的时间（严格单调活跃戳，
    /// 见 `dozerd::projects`）。仅用于排序/判定"最近用过"，不再作为列表
    /// 展示的更新时间。
    pub last_active_ms: u64,
    /// 创建时间：项目在 Dozer 中首次被新建（首次 `open`）时的时间。
    pub created_ms: u64,
    /// 更新时间（git 感知）：优先取项目仓库最新 commit 时间；若该仓库没有
    /// commit，或 commit 时间早于 `last_active_ms`，则回落为 `last_active_ms`。
    /// 由 dozerd 在 `list()` 时实时计算（不入库），保证每次打开或新提交后
    /// 都能拿到最新值。
    pub updated_ms: u64,
}

/// 记忆的 review 状态。只有人能改(`ReviewAction`)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    #[default]
    Pending,
    Confirmed,
    Rule,
    Rejected,
    Obsolete,
}

/// 条目来源:agent 主动写入、记忆文件同步、人在面板新建。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemorySource {
    #[default]
    Agent,
    Mirror,
    User,
}

/// 人对一条记忆的裁示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewAction {
    Confirm,
    Reject,
    MarkObsolete,
    AcceptRevision,
    DiscardRevision,
}

/// 规则文件里的小节与本机条目上次写入的内容相比。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleDrift {
    None,
    Edited,
    Missing,
}

/// 人对一条漂移规则的处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleResolution {
    UseFile,
    UseEntry,
    Demote,
}

/// 项目规则列表里的一条。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectRule {
    pub uuid: String,
    /// `None` = 本机没有对应条目(规则经 git 带来)。
    pub memory_id: Option<i64>,
    pub title: String,
    /// 文件里的正文与哈希;`drift` 为 `Missing` 时都是 `None`。
    pub file_body: Option<String>,
    pub file_hash: Option<String>,
    pub drift: RuleDrift,
}

/// 一次规则操作将对某个文件做的改动。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleFileChange {
    pub path: String,
    pub create: bool,
    pub text: String,
    /// 算改动时文件内容的 sha256;`None` = 那时文件必须不存在。
    #[serde(default)]
    pub base_hash: Option<String>,
    /// 改动前该文件的内容(新建文件为 `None`),供预览显示将被替换/丢弃的原文。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_text: Option<String>,
}

/// 已确认条目上的待审修订(每条最多一份,后来者覆盖先前的)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRevision {
    pub kind: String,
    pub description: String,
    pub body: String,
    pub by: String,
    pub ms: u64,
}

/// agent 能否看到该状态/来源的条目。未经人看过的同步内容不可见。
pub fn visible_to_agents(state: ReviewState, source: MemorySource) -> bool {
    match state {
        ReviewState::Pending => source != MemorySource::Mirror,
        ReviewState::Confirmed | ReviewState::Rule => true,
        ReviewState::Rejected | ReviewState::Obsolete => false,
    }
}

/// 一条共享记忆(`dozerd` 的 `memories` 表一行)。`(project_id, title)`
/// 唯一,`write_memory` 按这个键做 upsert(2026-09-23 agent 记忆共享设计)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryInfo {
    pub id: i64,
    pub project_id: i64,
    pub title: String,
    /// 自由字符串,不做枚举约束;默认建议集合 `user`/`feedback`/`project`/
    /// `reference`,但其他 agent 塞别的字符串也不报错。
    pub kind: String,
    pub description: String,
    pub updated_ms: u64,
    /// `AgentKind::as_str()` 的结果,或人工操作时的字面量 `"user"`。
    pub updated_by: String,
    #[serde(default)]
    pub review_state: ReviewState,
    #[serde(default)]
    pub source: MemorySource,
    #[serde(default)]
    pub has_revision: bool,
    /// 历史行数减 1,反复出现的问题因此显眼。
    #[serde(default)]
    pub update_count: u32,
}

impl MemoryInfo {
    pub fn visible_to_agents(&self) -> bool {
        visible_to_agents(self.review_state, self.source)
    }
}

/// `GetMemory`/`WriteMemory` 应答里的完整记录,比 `MemoryInfo` 多正文和
/// 最近历史。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryDetail {
    pub id: i64,
    pub project_id: i64,
    pub title: String,
    pub kind: String,
    pub description: String,
    pub body: String,
    pub created_ms: u64,
    pub created_by: String,
    pub updated_ms: u64,
    pub updated_by: String,
    /// `write`/`delete` 返回的 `MemoryDetail` 里这个字段恒为空(写操作不
    /// 顺带查历史);要看历史需要单独调 `MemoryStore::history`/走
    /// `GetMemory` 请求。
    pub history: Vec<MemoryHistoryEntry>,
    #[serde(default)]
    pub review_state: ReviewState,
    #[serde(default)]
    pub source: MemorySource,
    #[serde(default)]
    pub revision: Option<MemoryRevision>,
    /// 有对应的 agent 记忆文件(来源被 agent 认领后仍为真):删掉后下次同步
    /// 会再建出来。
    #[serde(default)]
    pub has_source_file: bool,
}

impl MemoryDetail {
    /// 人眼前这一份的版本号:有待审修订时是修订的 `ms`(提出修订不改
    /// `updated_ms`),否则是条目的 `updated_ms`。
    pub fn version_ms(&self) -> u64 {
        self.revision.as_ref().map_or(self.updated_ms, |r| r.ms)
    }
}

/// 一次记忆写入的入参。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryWrite {
    pub title: String,
    pub kind: String,
    pub description: String,
    pub body: String,
    /// `AgentKind::as_str()` 的结果,或人工操作时的字面量 `"user"`。
    pub actor: String,
    /// 改已有条目时,动手改之前看到的版本(`MemoryDetail::version_ms`);对不上
    /// 就拒绝写入。`None` = 不核对版本;人这样写入即新建,结果总是已确认。
    pub expected_ms: Option<u64>,
}

/// 一次记忆文件存量导入的结果。`updated` 含"记为待审修订";`skipped` 含内容
/// 没变、`type: user` 与被拒的路径。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryImportSummary {
    pub imported: u32,
    pub updated: u32,
    pub skipped: u32,
}

/// `memory_history` 表一行:某次改动后的完整快照。`change_kind` 是
/// `"created"`/`"updated"`/`"proposed"`/`"deleted"` 之一的字符串(不用 Rust enum 是因为
/// 这条记录被删除后仍要能反序列化出历史,不希望未来加新 kind 时旧数据的
/// enum 解不出来——字符串更宽容)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryHistoryEntry {
    pub id: i64,
    pub memory_id: i64,
    pub changed_ms: u64,
    pub changed_by: String,
    pub change_kind: String,
    pub title: String,
    pub kind: String,
    pub description: String,
    pub body: String,
}
