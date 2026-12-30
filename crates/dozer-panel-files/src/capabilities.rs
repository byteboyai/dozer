//! Files 面板(预览上下文 / 预览导航)给 agent 的能力声明。
//!
//! P6:从 `dozer-mcp` 的 `#[tool]` 搬来,只有"是什么";处理器仍在 `dozer-mcp` /
//! `dozerd`。

pub use dozer_capability::NoParams;
use dozer_capability::{
    CapabilityDecl, CapabilityPolicy, CapabilityToolSpec, Concurrency, ExecLocation, GuiExec,
};

/// `preview_navigate` 参数。给 `path` + 起止(只给 line/column 是 reveal,
/// 再给 end_line/end_column 就是 select,均 1-based)。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct PreviewNavigateParams {
    pub path: String,
    pub line: u32,
    pub column: u32,
    #[serde(default)]
    pub end_line: Option<u32>,
    #[serde(default)]
    pub end_column: Option<u32>,
}

const fn decl(name: &'static str, group: &'static str, policy: CapabilityPolicy) -> CapabilityDecl {
    CapabilityDecl {
        name,
        panel: "files",
        group,
        policy,
        exec: ExecLocation::Local,
        requires_session: false,
    }
}

fn no_params_schema() -> serde_json::Value {
    dozer_capability::schema_of::<NoParams>()
}

fn navigate_schema() -> serde_json::Value {
    dozer_capability::schema_of::<PreviewNavigateParams>()
}

/// 读当前预览上下文(dozerd 的内存缓存)。
pub const GET_PREVIEW_CONTEXT: CapabilityToolSpec = CapabilityToolSpec {
    decl: CapabilityDecl {
        exec: ExecLocation::Cached,
        ..decl("get_preview_context", "preview", CapabilityPolicy::ReadOnly)
    },
    description: "返回用户当前在 Dozer 预览面板里看的文件路径和光标/选中范围;想知道用户正在看哪段代码时调用。",
    params_schema: no_params_schema,
};

/// 在预览里滚动/选中一段代码(GUI 执行)。
pub const PREVIEW_NAVIGATE: CapabilityToolSpec = CapabilityToolSpec {
    decl: CapabilityDecl {
        exec: ExecLocation::Gui(GuiExec {
            // 一次性导航,允许并发(与 P3 的注册表一致)。
            concurrency: Concurrency::Parallel,
            timeout_ms: dozer_model::PREVIEW_COMMAND_TIMEOUT_MS,
            mutating: false,
            cancellable: false,
        }),
        ..decl("preview_navigate", "preview", CapabilityPolicy::ReadOnly)
    },
    description: "让 Dozer 预览滚动/选中到指定文件的某段代码(只读导航,不写入)。line/column 为 1-based;再给 end_line/end_column 则选中范围。",
    params_schema: navigate_schema,
};

/// 本面板全部声明(顺序即注册表里的顺序)。
pub const SPECS: &[&CapabilityToolSpec] = &[&GET_PREVIEW_CONTEXT, &PREVIEW_NAVIGATE];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_name_this_panels_tools() {
        let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
        assert_eq!(names, ["get_preview_context", "preview_navigate"]);
        for spec in SPECS {
            assert_eq!(spec.decl.panel, "files");
            assert_eq!((spec.params_schema)()["type"], "object");
        }
    }
}
