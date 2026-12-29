//! Todo 面板给 agent 的能力声明(P6:从 `dozer-mcp` 的 `#[tool]` 搬来)。
//!
//! 这里只有"是什么":工具名、说明、参数 schema、策略与执行位置。处理器仍在
//! `dozer-mcp` / `dozerd`。`--no-default-features --features capabilities` 下
//! 本模块不依赖任何界面 crate。

pub use dozer_capability::NoParams;
use dozer_capability::{CapabilityDecl, CapabilityPolicy, CapabilityToolSpec, ExecLocation};

/// `list_todos` 的状态筛选。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatusFilter {
    /// 未完成:待办 + 建议(默认)。
    #[default]
    Open,
    /// 只要待办(未完成、不是建议、也没开始做)。
    Pending,
    /// 只要进行中。
    InProgress,
    /// 只要待验收。
    Review,
    /// 只要受阻。
    Blocked,
    /// 只要建议(agent 或外部渠道记下、用户还没接受的任务)。
    Suggested,
    /// 只要已完成,最近完成的在前。
    Done,
    /// 全部状态。
    All,
}

/// `list_todos` 的参数。全部可省略;省略即「未完成的前 50 条」。
#[derive(Debug, Default, serde::Deserialize, schemars::JsonSchema)]
pub struct ListTodosParams {
    /// 状态筛选,默认 `open`(所有未完成);给了 `ids` 时默认 `all`。
    #[serde(default)]
    pub status: Option<TodoStatusFilter>,
    /// 只要某个创建者的任务:`user`、agent 名(如 `claude`)或 `external`。
    #[serde(default)]
    pub created_by: Option<String>,
    /// 最多返回几条,默认 50,上限 200。返回里的 `total` 是符合条件的总数。
    #[serde(default)]
    pub limit: Option<u32>,
    /// 只要计划日期为这一天的任务,支持 `YYYY-MM-DD` 或 `MM-DD`(后者指今年)。
    #[serde(default)]
    pub plan_date: Option<String>,
    /// 只要这些 id 的任务。
    #[serde(default)]
    pub ids: Option<Vec<i64>>,
    /// 只要正文含这个关键词的任务(不分大小写)。
    #[serde(default)]
    pub query: Option<String>,
    /// 简略模式:每条只返回 id、首行标题、状态,查重用。
    #[serde(default)]
    pub brief: bool,
}

/// `set_todo_status` 能设的状态(完成由用户勾选,不在其中)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentTodoStatus {
    /// 进行中:开始做之前设。
    InProgress,
    /// 待验收:做完后设,等用户验收。
    Review,
    /// 受阻:做不下去时设,用 note 写明卡在哪里。
    Blocked,
}

/// `set_todo_status` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SetTodoStatusParams {
    pub id: i64,
    pub status: AgentTodoStatus,
    /// 显示在任务详情顶部,只保留最新一条;受阻时必填(写卡在哪里),待验收时
    /// 写做了什么。不要重复任务内容。
    #[serde(default)]
    pub note: Option<String>,
}

/// `add_todo` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct AddTodoParams {
    pub text: String,
    /// 直接归入的分类 id(用 list_todo_categories 查)。
    #[serde(default)]
    pub category_id: Option<i64>,
    /// 仅当用户明确让你记这条任务时设为 true,它会直接进待办;你自己发现的事项不要设。
    #[serde(default)]
    pub user_requested: bool,
}

/// `toggle_todo` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ToggleTodoParams {
    pub id: i64,
    pub done: bool,
}

/// `edit_todo_text` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct EditTodoTextParams {
    pub id: i64,
    pub text: String,
}

/// `add_todo_category` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct AddTodoCategoryParams {
    pub name: String,
    /// 父分类 id;省略则建在顶层。
    #[serde(default)]
    pub parent_id: Option<i64>,
}

/// `set_todo_category` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SetTodoCategoryParams {
    pub id: i64,
    /// 目标分类 id;省略或 null 则移出分类(变回未分类)。
    #[serde(default)]
    pub category_id: Option<i64>,
}

/// `get_todo_commits` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetTodoCommitsParams {
    /// 任务 id。
    pub id: i64,
}

/// 对一个提交的判断。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CommitReviewInput {
    /// 40 位完整提交号(get_todo_commits 返回的 `commit`)。
    pub commit: String,
    /// 这个提交是否属于该任务。
    pub belongs: bool,
    /// 一句理由,最多 500 字。
    pub reason: String,
}

/// `submit_todo_commit_review` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SubmitTodoCommitReviewParams {
    /// 任务 id。
    pub id: i64,
    /// 1 到 50 条判断。
    pub reviews: Vec<CommitReviewInput>,
}

/// 一条要求做到了没有。
#[derive(Debug, Clone, Copy, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VerdictInput {
    /// 做到了,看得到依据。
    Met,
    /// 没做到。
    Unmet,
    /// 看不出来(例如要实机或人工确认)。
    Unclear,
}

/// 任务的一条要点和判断。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct RequirementItemInput {
    /// 从任务正文拆出的一条要求,最多 200 字。
    pub requirement: String,
    pub verdict: VerdictInput,
    /// 一句依据,最多 500 字。
    pub reason: String,
}

/// `submit_todo_requirement_review` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SubmitTodoRequirementReviewParams {
    /// 任务 id。
    pub id: i64,
    /// 1 到 30 条要点。
    pub items: Vec<RequirementItemInput>,
}

const fn decl(name: &'static str, policy: CapabilityPolicy) -> CapabilityDecl {
    CapabilityDecl {
        name,
        panel: "todo",
        group: "todos",
        policy,
        exec: ExecLocation::Daemon,
        requires_session: false,
    }
}

fn no_params_schema() -> serde_json::Value {
    dozer_capability::schema_of::<NoParams>()
}

fn list_schema() -> serde_json::Value {
    dozer_capability::schema_of::<ListTodosParams>()
}

fn add_schema() -> serde_json::Value {
    dozer_capability::schema_of::<AddTodoParams>()
}

fn toggle_schema() -> serde_json::Value {
    dozer_capability::schema_of::<ToggleTodoParams>()
}

fn edit_schema() -> serde_json::Value {
    dozer_capability::schema_of::<EditTodoTextParams>()
}

fn add_category_schema() -> serde_json::Value {
    dozer_capability::schema_of::<AddTodoCategoryParams>()
}

fn set_category_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SetTodoCategoryParams>()
}

fn set_status_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SetTodoStatusParams>()
}

/// 列出当前项目的任务列表。
pub const LIST_TODOS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("list_todos", CapabilityPolicy::ReadOnly),
    description: "列出当前项目的任务(id/文字/状态 state/计划日期(YYYY-MM-DD)/是否完成/是否建议/所在分类 id 与名称/创建者),顺序同面板列表。默认只返回未完成的前 50 条,不含已完成;可用 status(open/pending/suggested/in_progress/blocked/review/done/all)、plan_date(YYYY-MM-DD 或 MM-DD,后者指今年)、ids、created_by、query(关键词)、limit 筛选;brief 为真时只返回 id、首行标题、状态(查重用)。返回里的 total 是符合条件的总数,truncated 为真说明还有没返回的。默认结果混有待办和建议;用户说“待办”时用 status=pending,不含建议。",
    params_schema: list_schema,
};

/// 新增一条任务。
pub const ADD_TODO: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("add_todo", CapabilityPolicy::Write),
    description: "新增一条任务,置顶到列表最前。发现需要后续跟进、但不在当前任务范围内的事项时调用(而不是顺手去改);用户一次提出多件事时先拆成多条。新增前先 list_todos 查重,一条只写一件事。正文用 Markdown 语法(标题、加粗、反引号、列表按需使用),代码与文件路径放进反引号,项目内文件写相对项目根的路径。可用 category_id 一次归类;用户明确让你记的设 user_requested,直接进待办,否则进建议。",
    params_schema: add_schema,
};

/// 勾选/取消勾选。
pub const TOGGLE_TODO: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("toggle_todo", CapabilityPolicy::Write),
    description: "勾选或取消勾选一条任务的完成状态。",
    params_schema: toggle_schema,
};

/// 修改任务文字。
pub const EDIT_TODO_TEXT: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("edit_todo_text", CapabilityPolicy::Write),
    description: "修改一条任务的文字内容。新正文沿用 Markdown 语法(标题、加粗、反引号、列表按需使用),代码与文件路径放进反引号。只返回 id 和状态;结果或卡点用 set_todo_status 的 note,不要写进正文。",
    params_schema: edit_schema,
};

/// 列出分类。
pub const LIST_TODO_CATEGORIES: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("list_todo_categories", CapabilityPolicy::ReadOnly),
    description: "列出当前项目的任务分类(id/parent_id/name),树形结构按 parent_id 拼。",
    params_schema: no_params_schema,
};

/// 新增分类。
pub const ADD_TODO_CATEGORY: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("add_todo_category", CapabilityPolicy::Write),
    description: "在当前项目的任务列表里新增一个分类,排在同级末尾;给 parent_id 则建为子分类。同级不能重名。",
    params_schema: add_category_schema,
};

/// 移动任务到分类。
pub const SET_TODO_CATEGORY: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("set_todo_category", CapabilityPolicy::Write),
    description: "把一条任务移进某个分类;不给 category_id 则移出分类(变回未分类)。分类 id 用 list_todo_categories 查。",
    params_schema: set_category_schema,
};

/// 设为进行中 / 待验收。
pub const SET_TODO_STATUS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("set_todo_status", CapabilityPolicy::Write),
    description: "把一条任务设为进行中(in_progress,开始做之前)、待验收(review,做完后)或受阻(blocked,做不下去时)。状态会一直保留到用户改动;完成只能由用户勾选,已完成的任务和用户还没接受的建议任务不能改。note 显示在任务详情顶部,正文不动:受阻时必填(写卡在哪里),待验收时写做了什么。只返回 id 和状态。",
    params_schema: set_status_schema,
};

fn get_commits_schema() -> serde_json::Value {
    dozer_capability::schema_of::<GetTodoCommitsParams>()
}

fn submit_review_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SubmitTodoCommitReviewParams>()
}

/// 读一条任务的相关提交。
pub const GET_TODO_COMMITS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("get_todo_commits", CapabilityPolicy::ReadOnly),
    description: "审核一条任务的实现时用:返回任务正文、做过它的工作时段和相关提交(提交号、说明、改动文件、分组 group:confirmed 说明里写了本任务编号 / possible 只是时间落在时段内 / reviewed 复核认为属于 / rejected 复核认为无关,以及已有的复核结论)。只看本地分支上任务创建之后的最新提交。一次最多返回 50 条(没复核过的在前),超出时 truncated 为真、total_commits 是总数;过长的提交说明会截断(message_truncated)。",
    params_schema: get_commits_schema,
};

/// 写回复核结论。
pub const SUBMIT_TODO_COMMIT_REVIEW: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("submit_todo_commit_review", CapabilityPolicy::Write),
    description: "写回你对相关提交的判断:每个提交给出属于/无关和一句理由;也可以补充你认为属于、但列表里没有的提交。判断不了的不要提交。同一提交再次提交以最后一次为准。任一条不合格整批拒绝。复核只是单独显示给用户,不改变任务状态,也不代表任务完成。",
    params_schema: submit_review_schema,
};

fn requirement_review_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SubmitTodoRequirementReviewParams>()
}

/// 写回要求复核。
pub const SUBMIT_TODO_REQUIREMENT_REVIEW: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("submit_todo_requirement_review", CapabilityPolicy::Write),
    description: "写回你对“任务要求有没有做到”的判断:把任务正文拆成要点,每条给 met(做到)/ unmet(没做到)/ unclear(看不出来)和一句依据。只有看得到依据才给 met,要实机或人工确认的给 unclear。任一条不合格整批拒绝;同类(自评或他人)再次提交整份替换。只单独显示给用户,不改变任务状态,也不代表任务完成。",
    params_schema: requirement_review_schema,
};

/// 本面板全部声明(顺序即 `McpFeatures::todos` 组的工具顺序)。
pub const SPECS: &[&CapabilityToolSpec] = &[
    &LIST_TODOS,
    &ADD_TODO,
    &TOGGLE_TODO,
    &EDIT_TODO_TEXT,
    &LIST_TODO_CATEGORIES,
    &ADD_TODO_CATEGORY,
    &SET_TODO_CATEGORY,
    &SET_TODO_STATUS,
    &GET_TODO_COMMITS,
    &SUBMIT_TODO_COMMIT_REVIEW,
    &SUBMIT_TODO_REQUIREMENT_REVIEW,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_name_this_panels_tools() {
        let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
        assert_eq!(
            names,
            [
                "list_todos",
                "add_todo",
                "toggle_todo",
                "edit_todo_text",
                "list_todo_categories",
                "add_todo_category",
                "set_todo_category",
                "set_todo_status",
                "get_todo_commits",
                "submit_todo_commit_review",
                "submit_todo_requirement_review",
            ]
        );
        for spec in SPECS {
            assert_eq!((spec.decl.panel, spec.decl.group), ("todo", "todos"));
            assert_eq!((spec.params_schema)()["type"], "object");
        }
    }
}
