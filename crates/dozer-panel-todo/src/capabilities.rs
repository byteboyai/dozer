//! Todo 面板给 agent 的能力声明(P6:从 `dozer-mcp` 的 `#[tool]` 搬来)。
//!
//! 这里只有"是什么":工具名、说明、参数 schema、策略与执行位置。处理器仍在
//! `dozer-mcp` / `dozerd`。`--no-default-features --features capabilities` 下
//! 本模块不依赖任何界面 crate。

pub use dozer_capability::NoParams;
use dozer_capability::{CapabilityDecl, CapabilityPolicy, CapabilityToolSpec, ExecLocation};

/// `add_todo` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct AddTodoParams {
    pub text: String,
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

/// 列出当前项目的任务列表。
pub const LIST_TODOS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("list_todos", CapabilityPolicy::ReadOnly),
    description: "列出当前项目的任务列表(id/文字/是否完成/所在分类)。想知道当前有哪些待办任务时调用。",
    params_schema: no_params_schema,
};

/// 新增一条任务。
pub const ADD_TODO: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("add_todo", CapabilityPolicy::Write),
    description: "新增一条任务,置顶到列表最前。发现需要后续跟进、但不在当前任务范围内的事项时调用(而不是顺手去改);用户一次提出多件事时先拆成多条。新增前先 list_todos 查重,一条只写一件事。",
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
    description: "修改一条任务的文字内容。",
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

/// 本面板全部声明(顺序即 `McpFeatures::todos` 组的工具顺序)。
pub const SPECS: &[&CapabilityToolSpec] = &[
    &LIST_TODOS,
    &ADD_TODO,
    &TOGGLE_TODO,
    &EDIT_TODO_TEXT,
    &LIST_TODO_CATEGORIES,
    &ADD_TODO_CATEGORY,
    &SET_TODO_CATEGORY,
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
            ]
        );
        for spec in SPECS {
            assert_eq!((spec.decl.panel, spec.decl.group), ("todo", "todos"));
            assert_eq!((spec.params_schema)()["type"], "object");
        }
    }
}
