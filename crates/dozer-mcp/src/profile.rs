//! MCP 的发行 profile(spec §7.5 的三层):
//! - `helper`:L1,只有进程内的工具(`git_log_*`),不需要会话/dozerd/GUI。
//! - `daemon`:L1 + L2,给没有在 Dozer 里拉起的外部 agent 操作待办与记忆。
//! - `full`:默认,现有全部工具(含 L3 的预览/GUI/浏览器)。
//! - `group-chat`:群聊 agent 专用,只开放 `add_todo` / `list_todos`;按工作目录
//!   归属项目(同 daemon 的外部渠道),不要求会话环境变量。

use dozer_capability::Layer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpProfile {
    /// L1:独立运行,只提供 `ExecLocation::Local` 的能力。
    Helper,
    /// L1 + L2:外部 agent 连着 dozerd 操作 Dozer。
    Daemon,
    /// 现状:按 `McpFeatures` 开关提供全部工具。
    Full,
    /// 群聊专用最小面:只放行 `add_todo` 与 `list_todos`。
    GroupChat,
}

impl McpProfile {
    /// 命令行取值。故意不接受别名:`--profile HELPER` 这类拼写错误要报错,
    /// 不能静默回落到 full。
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "helper" => Ok(Self::Helper),
            "daemon" => Ok(Self::Daemon),
            "full" => Ok(Self::Full),
            "group-chat" => Ok(Self::GroupChat),
            other => Err(format!(
                "未知 profile \"{other}\",可选: helper|daemon|full|group-chat"
            )),
        }
    }

    /// 该 profile 是否提供某个工具。层次判定读注册表,不另维护名单。
    pub fn allows(self, name: &str) -> bool {
        match self {
            Self::Full => true,
            Self::Helper => crate::registry::layer_of(name) == Some(Layer::L1),
            Self::Daemon => matches!(crate::registry::layer_of(name), Some(Layer::L1 | Layer::L2)),
            Self::GroupChat => matches!(name, "add_todo" | "list_todos"),
        }
    }
}
