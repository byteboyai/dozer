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

/// 列出当前项目的任务列表。
pub const LIST_TODOS: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("list_todos", CapabilityPolicy::ReadOnly),
    description: "列出当前项目的任务列表(id/文字/是否完成)。想知道当前有哪些待办任务时调用。",
    params_schema: no_params_schema,
};

/// 新增一条任务。
pub const ADD_TODO: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("add_todo", CapabilityPolicy::Write),
    description: "新增一条任务,置顶到列表最前。",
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

/// 本面板全部声明(顺序即 `McpFeatures::todos` 组的工具顺序)。
pub const SPECS: &[&CapabilityToolSpec] = &[&LIST_TODOS, &ADD_TODO, &TOGGLE_TODO, &EDIT_TODO_TEXT];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_name_this_panels_tools() {
        let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
        assert_eq!(
            names,
            ["list_todos", "add_todo", "toggle_todo", "edit_todo_text"]
        );
        for spec in SPECS {
            assert_eq!((spec.decl.panel, spec.decl.group), ("todo", "todos"));
            assert_eq!((spec.params_schema)()["type"], "object");
        }
    }
}
