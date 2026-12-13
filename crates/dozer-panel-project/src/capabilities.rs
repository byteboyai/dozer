//! Project 面板(共享记忆)给 agent 的能力声明(P6:从 `dozer-mcp` 的 `#[tool]` 搬来)。
//!
//! 只有"是什么",处理器仍在 `dozer-mcp` / `dozerd`。

pub use dozer_capability::NoParams;
use dozer_capability::{CapabilityDecl, CapabilityPolicy, CapabilityToolSpec, ExecLocation};

/// `write_memory` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct WriteMemoryParams {
    pub title: String,
    pub body: String,
    pub kind: String,
    pub description: String,
}

/// `get_memory` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetMemoryParams {
    pub title_or_id: String,
}

const fn decl(name: &'static str, policy: CapabilityPolicy) -> CapabilityDecl {
    CapabilityDecl {
        name,
        panel: "project",
        group: "memory",
        policy,
        exec: ExecLocation::Daemon,
        requires_session: false,
    }
}

fn no_params_schema() -> serde_json::Value {
    dozer_capability::schema_of::<NoParams>()
}

fn write_schema() -> serde_json::Value {
    dozer_capability::schema_of::<WriteMemoryParams>()
}

fn get_schema() -> serde_json::Value {
    dozer_capability::schema_of::<GetMemoryParams>()
}

/// 按标题 upsert 一条共享记忆。
pub const WRITE_MEMORY: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("write_memory", CapabilityPolicy::Write),
    description: "记忆优先读写这里,不要用你自己本地的记忆机制。按标题在项目内 upsert:标题已存在就更新,不存在就新建。写入前建议先调 list_memories 看看有没有同名条目可以更新,避免重复记忆。kind 建议用 user/feedback/project/reference 之一,但不强制。",
    params_schema: write_schema,
};

/// 列出共享记忆。
pub const LIST_MEMORIES: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("list_memories", CapabilityPolicy::ReadOnly),
    description: "列出当前项目的共享记忆(标题/分类/摘要/最后更新方,不含正文)。读记忆前先调这个,别猜有没有同名条目。",
    params_schema: no_params_schema,
};

/// 查一条记忆的完整正文。
pub const GET_MEMORY: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("get_memory", CapabilityPolicy::ReadOnly),
    description: "查一条共享记忆的完整正文。title_or_id 可以传标题(和 list_memories 里看到的一致)或数字 id;传标题时会先内部查一遍 list_memories 做匹配。",
    params_schema: get_schema,
};

/// 本面板全部声明(顺序即 `McpFeatures::memory` 组的工具顺序)。
pub const SPECS: &[&CapabilityToolSpec] = &[&WRITE_MEMORY, &LIST_MEMORIES, &GET_MEMORY];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_name_this_panels_tools() {
        let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
        assert_eq!(names, ["write_memory", "list_memories", "get_memory"]);
        for spec in SPECS {
            assert_eq!((spec.decl.panel, spec.decl.group), ("project", "memory"));
            assert_eq!((spec.params_schema)()["type"], "object");
        }
    }
}
