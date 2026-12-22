//! MCP 工具特性分组(S6e-1)。未开启的工具不出现在 `tools/list` 里,
//! 调用它们得到"未知工具"。

/// 工具分组。`Default`/`none()` 全关,`all()` 全开。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct McpFeatures {
    pub memory: bool,
    pub summary: bool,
    pub todos: bool,
    pub preview: bool,
    pub file_edit: bool,
    pub browser: bool,
    /// Git Log 面板能力(P5):`git_log_list` / `git_log_files` / `git_log_selection`。
    pub git_log: bool,
    /// SSH 面板能力(spec `2026-12-22-ssh-agent-tools-design.md`):`ssh_*`。
    pub ssh: bool,
}

impl McpFeatures {
    pub fn all() -> Self {
        Self {
            memory: true,
            summary: true,
            todos: true,
            preview: true,
            file_edit: true,
            browser: true,
            git_log: true,
            ssh: true,
        }
    }

    pub fn none() -> Self {
        Self::default()
    }

    /// 当前开启的工具名(与服务器注册的工具一一对应)。
    ///
    /// 名单来自 `crate::registry::DECLS`(注册表是唯一清单),顺序沿用此前的
    /// 手写清单,`tools_list_golden.json` 兜住对外行为不变。
    pub fn tool_names(self) -> Vec<&'static str> {
        let groups = [
            (self.memory, "memory"),
            (self.summary, "summary"),
            (self.todos, "todos"),
            (self.preview, "preview"),
            (self.file_edit, "file_edit"),
            (self.browser, "browser"),
            (self.git_log, "git_log"),
            (self.ssh, "ssh"),
        ];
        let mut names = Vec::new();
        for (enabled, group) in groups {
            if enabled {
                names.extend(crate::registry::names_in_group(group));
            }
        }
        names
    }

    /// 全部工具名(忽略开关),供测试核对覆盖完备性。
    pub fn all_tool_names() -> Vec<&'static str> {
        Self::all().tool_names()
    }
}
