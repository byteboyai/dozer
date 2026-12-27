use crate::AgentKind;
use serde::{Deserialize, Serialize};

/// `SetTodoStatus` 期望的**已存储**逻辑状态。注意"进行中"(派发到某个
/// 存活会话)不是纯存储态——它由 `dispatch_session_id` 的存活与否在服务端
/// 之外(GUI)推导,不在此列。三值各自对应 `todos` 表 `done`/`paused`/
/// `dispatch_*` 的组合,服务端一次 UPDATE 原子落定:
/// - `Todo`(待办):撤销完成、撤销搁置、摘掉派发记录 → 变为可再排队的待办。
/// - `Suspended`(搁置):撤销完成、置搁置、同时摘掉派发记录(搁置 = 拿回,
///   不残留"还在某个会话手上")。
/// - `Done`(已完成):置完成、撤销搁置(与勾选 `ToggleTodo(true)` 等价)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStoredStatus {
    Todo,
    Suspended,
    /// 进行中(保存下来的,会话结束 / 重启后仍在)。
    InProgress,
    /// 待验收:做完了,等人看过后勾选完成。
    Review,
    Done,
    /// 受阻:做不下去,等人决定或处理。
    Blocked,
}

/// 任务的一段工作时段。只记"什么时候、哪个会话在做",提交归属打开详情时现算。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkInterval {
    pub session_id: Option<String>,
    pub agent: Option<String>,
    pub conversation_id: Option<String>,
    pub started_ms: u64,
    /// `None` = 进行中。
    pub ended_ms: Option<u64>,
}

/// agent 对一个提交是否属于任务的判断(提交时的输入)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitVerdict {
    /// 40 位完整提交号。
    pub sha: String,
    pub belongs: bool,
    pub reason: String,
}

/// 落库的复核结论。同一任务同一提交只留最后一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitReview {
    pub todo_id: i64,
    pub sha: String,
    pub belongs: bool,
    pub reason: String,
    pub agent: String,
    pub session_id: Option<String>,
    /// 复核时的对话 id:恢复对话后会话 id 会换,自评靠它认。
    #[serde(default)]
    pub conversation_id: Option<String>,
    pub created_ms: u64,
}

/// 一条任务要求做到了没有。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementVerdict {
    Met,
    Unmet,
    Unclear,
}

/// agent 从任务正文拆出的一条要点和它的判断。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementItem {
    pub requirement: String,
    pub verdict: RequirementVerdict,
    pub reason: String,
}

/// 落库的要求复核。每个任务按"自评 / 他人"各留最新一份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementReview {
    pub todo_id: i64,
    pub self_review: bool,
    pub items: Vec<RequirementItem>,
    /// 复核时属于本任务的提交号。
    pub commits: Vec<String>,
    /// 复核时的任务正文,用来发现之后改过。
    pub task_text: String,
    pub agent: String,
    pub session_id: Option<String>,
    pub conversation_id: Option<String>,
    pub created_ms: u64,
}

/// 带所属任务的工作时段(按项目批量查询时用)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectWorkInterval {
    pub todo_id: i64,
    pub interval: WorkInterval,
}

/// `todos.work_state`:进行到哪了。只对未完成、未搁置的任务有意义。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoWorkState {
    InProgress,
    Review,
    Blocked,
}

impl TodoWorkState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Review => "review",
            Self::Blocked => "blocked",
        }
    }

    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "in_progress" => Some(Self::InProgress),
            "review" => Some(Self::Review),
            "blocked" => Some(Self::Blocked),
            _ => None,
        }
    }
}

/// 一条任务(`dozerd` 的 `todos` 表一行)。`id` 是稳定身份,取代 v1 时
/// 靠文本哈希关联元数据的做法(2026-09-01 SQLite 迁移)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TodoInfo {
    pub id: i64,
    pub project_id: i64,
    pub text: String,
    pub done: bool,
    /// 搁置(`1` = 已暂停不推进)。独立于 `done`,是第四种派生状态"搁置"
    /// (`!done && paused`)的存储来源;`done` 真时以"已完成"优先。记录一次
    /// 任务被"拿回/停用"的历史,让任务语义更接近现实的"暂停后待重启"。
    #[serde(default)]
    pub paused: bool,
    /// 排序键:同一 project 下,展示查询固定 `ORDER BY done, paused, rank`
    /// ——进行中/待办按 rank 升序在最前、搁置其次、已完成沉底;同一分组内
    /// 比较才有意义,跨分组数值不保证可比。
    pub rank: i64,
    pub created_ms: u64,
    pub completed_at_ms: Option<u64>,
    /// "YYYY-MM-DD" 格式,GUI 日历选择器写入。
    pub plan_date: Option<String>,
    pub dispatch_session_id: Option<String>,
    pub dispatch_at_ms: Option<u64>,
    /// 所属分类节点 id,`None` = 未分类(2026-09-01 分类树设计新增)。
    #[serde(default)]
    pub category_id: Option<i64>,
    /// 指派给哪个 agent 种类(纯记录,不触发执行;`None` = 未指派)。只有
    /// `AgentKind::label()` 有 headless 适配器的四种(Claude/Codebuddy/
    /// Opencode/V8agent)会出现在这里,选择器不出现其余三种。
    #[serde(default)]
    pub assigned_agent: Option<AgentKind>,
    /// 创建者:写入方声明的 `"user"`、`AgentKind::label()` 或 `"external"`,
    /// `None` = 未知(旧数据/旧客户端未声明)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// 最后改动文字或状态的人,取值同上;排序/计划日期/分类/指派不更新它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<String>,
    /// 保存下来的进行状态;`None` = 没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_state: Option<TodoWorkState>,
    /// agent 的受阻原因或待验收说明,只留最新一条;正文不动。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 一次任务执行 attempt 的状态(独立于 `TodoInfo.done/paused`,后者是人工
/// 完成/搁置状态)。`Failed`/`Interrupted` 不会被自动轮询重放,需要用户显式
/// 重试或提交新的输入。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskExecutionStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Interrupted,
}

impl TaskExecutionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskExecutionStatus::Queued => "queued",
            TaskExecutionStatus::Running => "running",
            TaskExecutionStatus::Succeeded => "succeeded",
            TaskExecutionStatus::Failed => "failed",
            TaskExecutionStatus::Interrupted => "interrupted",
        }
    }

    /// 线上字符串(DB 列的既有取值)转状态;未知值返回 `None`,由调用方决定兜底。
    /// 不用 `FromStr`:线上格式只读不写,返回值是 `Option` 而非 `Err`。
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "succeeded" => Some(Self::Succeeded),
            "failed" => Some(Self::Failed),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }
}

/// 一条任务执行 attempt。独立 DTO,不向 `TodoInfo` 增加必填字段;旧客户端
/// 可以继续只读 Todo。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskExecutionInfo {
    pub attempt_id: String,
    pub todo_id: i64,
    /// 准入时的最新人类回合索引;用于判断失败后是否真的有“新输入”。
    pub input_generation: i64,
    pub idempotency_key: Option<String>,
    pub status: TaskExecutionStatus,
    pub error_kind: Option<String>,
    pub error_message: Option<String>,
    pub started_ms: Option<u64>,
    pub finished_ms: Option<u64>,
    pub conversation_id: Option<String>,
    pub created_ms: u64,
}

/// 一个分类树节点(`dozerd` 的 `todo_categories` 表一行)。`parent_id ==
/// None` 表示顶层节点。作用域按 `project_id` 隔离,不跨项目共享
/// (2026-09-01 分类树设计)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CategoryInfo {
    pub id: i64,
    pub project_id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    /// 同一 `parent_id` 下的兄弟排序键,升序展示。
    pub rank: i64,
    pub created_ms: u64,
    /// 该分类下的任务是否开启自动轮询处理(dozerd 后台定时扫描触发
    /// headless 处理),默认关闭。
    #[serde(default)]
    pub auto_poll_enabled: bool,
}

/// `MoveCategorySibling` 的方向:与同一 `parent_id` 下相邻的前一个/
/// 后一个兄弟节点交换 `rank`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CategoryMoveDirection {
    Up,
    Down,
}
