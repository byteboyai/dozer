//! Conversations 面板(会话总结)给 agent 的能力声明(P6:搬自 `dozer-mcp` 的 `#[tool]`)。
//!
//! 只有"是什么",处理器仍在 `dozer-mcp` / `dozerd`。

use dozer_capability::{CapabilityDecl, CapabilityPolicy, CapabilityToolSpec, ExecLocation};

/// `submit_session_summary` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SubmitSessionSummaryParams {
    pub title: String,
    pub summary: String,
}

fn summary_schema() -> serde_json::Value {
    dozer_capability::schema_of::<SubmitSessionSummaryParams>()
}

/// 提交本次会话的总结(必须与会话绑定,没有会话时不列出,spec §7.4)。
pub const SUBMIT_SESSION_SUMMARY: CapabilityToolSpec = CapabilityToolSpec {
    decl: CapabilityDecl {
        name: "submit_session_summary",
        panel: "conversations",
        group: "summary",
        policy: CapabilityPolicy::Write,
        exec: ExecLocation::Daemon,
        requires_session: true,
    },
    description: "提交本次会话的总结:一个简短标题和不超过 200 字的摘要；涉及多个事件时使用编号分项列出，语言保持简练明确。仅在被要求总结当前会话时调用一次,不要在其他场景主动调用。",
    params_schema: summary_schema,
};

/// 本面板全部声明。
pub const SPECS: &[&CapabilityToolSpec] = &[&SUBMIT_SESSION_SUMMARY];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_name_this_panels_tools() {
        let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
        assert_eq!(names, ["submit_session_summary"]);
        for spec in SPECS {
            assert_eq!(
                (spec.decl.panel, spec.decl.group),
                ("conversations", "summary")
            );
            assert!(spec.decl.requires_session);
            assert_eq!((spec.params_schema)()["type"], "object");
        }
    }
}
