//! Git Log 面板的能力声明与类型(spec `2026-12-11-panel-capability-mcp-design.md`
//! §8 阶段 4,首个新增消费者)。
//!
//! 三个工具:
//!
//! - `git_log_list` / `git_log_files`:在 MCP 进程内用 bytegit 读仓库(L1),
//!   没有 dozerd、没有 GUI 也能用;
//! - `git_log_selection`:问 GUI"用户在 Git Log 面板里选中了哪个提交"(L3),
//!   走通用能力总线,不新增线上类型。
//!
//! 声明、描述与参数 schema 都在这里;读历史的实现在 [`history`]。

pub mod history;

use dozer_capability::{
    CapabilityDecl, CapabilityPolicy, CapabilityToolSpec, Concurrency, ExecLocation, GuiExec,
};
use serde::{Deserialize, Serialize};

/// `git_log_selection` 等 GUI 应答的上限,与「用户在面板里点一下」的体感匹配。
pub const SELECTION_TIMEOUT_MS: u64 = 5_000;

/// `git_log_list` 的参数。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ListParams {
    /// 最多返回多少条;默认 20,夹在 1..=200。
    #[serde(default)]
    pub max_count: Option<u32>,
    /// 只看改动过这个路径(相对仓库根)的提交。
    #[serde(default)]
    pub path: Option<String>,
}

/// `git_log_files` 的参数。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FilesParams {
    /// 40 位完整提交 id(不接受短 id)。
    pub commit: String,
}

/// 用户在 Git Log 面板里选中的一个提交。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedCommit {
    pub id: String,
    pub short_id: String,
    pub summary: String,
    /// 作者名;不输出邮箱(个人信息)。
    pub author: Option<String>,
    /// 作者时间,Unix 秒。
    pub time_unix: i64,
}

/// `git_log_selection` 的应答。没有选中时 `selected` 为 `null`,`reason`
/// 说明为什么(面板没开、显示的是别的项目、还没选…)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub selected: Option<SelectedCommit>,
    pub selected_file: Option<String>,
    pub reason: Option<String>,
}

const fn decl(name: &'static str, policy: CapabilityPolicy, exec: ExecLocation) -> CapabilityDecl {
    CapabilityDecl {
        name,
        panel: "git_log",
        group: "git_log",
        policy,
        exec,
        requires_session: false,
    }
}

fn list_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "max_count": {
                "type": "integer",
                "minimum": 1,
                "maximum": 200,
                "description": "最多返回多少条提交,默认 20,上限 200。"
            },
            "path": {
                "type": "string",
                "description": "只看改动过这个路径的提交;路径相对仓库根,按字面匹配(不跟踪重命名)。"
            }
        },
        "additionalProperties": false
    })
}

fn files_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "commit": {
                "type": "string",
                "description": "40 位完整提交 id(短 id 不接受)。"
            }
        },
        "required": ["commit"],
        "additionalProperties": false
    })
}

fn selection_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}

/// `git_log_list`:从 HEAD 起按时间倒序读提交历史。
pub const LIST: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl(
        "git_log_list",
        CapabilityPolicy::ReadOnly,
        ExecLocation::Local,
    ),
    description: "读取当前项目(仓库)的提交历史,从 HEAD 起按时间倒序。返回 id(完整 40 位)、short_id、父提交、作者名、作者时间(Unix 秒)、summary 与 body(首行以外的说明,超长会截断并标记)。max_count 默认 20、上限 200;path 只看改动过该路径的提交,路径相对仓库根、按字面匹配、不跟踪重命名。工作目录在仓库子目录里也可以,路径一律相对仓库根。需要某个提交的代码差异时用 git show,本工具不返回 diff。",
    params_schema: list_schema,
};

/// `git_log_files`:一个提交改动了哪些文件。
pub const FILES: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl(
        "git_log_files",
        CapabilityPolicy::ReadOnly,
        ExecLocation::Local,
    ),
    description: "读一个提交:info(说明首行 summary、正文 body、author、time_unix、parents)与它改动的文件:path(相对仓库根)与 change(added/modified/deleted/renamed/copied/type_change)。commit 必须是 40 位完整提交 id(可从 git_log_list 或 git_log_selection 得到);合并提交相对第一父提交;不做重命名检测;超过 500 个文件会截断并标记 truncated。",
    params_schema: files_schema,
};

/// `git_log_selection`:问 GUI 用户在 Git Log 面板里选中了哪个提交。
pub const SELECTION: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl(
        "git_log_selection",
        CapabilityPolicy::ReadOnly,
        ExecLocation::Gui(GuiExec {
            concurrency: Concurrency::Parallel,
            timeout_ms: SELECTION_TIMEOUT_MS,
            mutating: false,
            cancellable: false,
        }),
    ),
    description: "返回用户此刻在 Dozer 的 Git Log 面板里选中的提交,以及选中的文件(若选中了)。想在用户正在看的那段历史旁边做事时先调它,再拿返回的 id 调 git_log_files。没有选中时 selected 为 null,reason 说明原因(面板没开、面板显示的是别的项目、还没选中、项目尚未载入)。",
    params_schema: selection_schema,
};

/// 全部三条声明,供注册表按声明顺序追加。
pub const SPECS: [&CapabilityToolSpec; 3] = [&LIST, &FILES, &SELECTION];

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_capability::Layer;

    #[test]
    fn specs_are_read_only_git_log_capabilities_with_object_schemas() {
        let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
        assert_eq!(
            names,
            ["git_log_list", "git_log_files", "git_log_selection"]
        );
        for spec in SPECS {
            assert_eq!((spec.decl.panel, spec.decl.group), ("git_log", "git_log"));
            assert_eq!(spec.decl.policy, CapabilityPolicy::ReadOnly);
            assert!(!spec.decl.requires_session);
            assert_eq!((spec.params_schema)()["type"], "object");
        }
        assert_eq!(LIST.decl.exec.layer(), Layer::L1);
        assert_eq!(FILES.decl.exec.layer(), Layer::L1);
        assert_eq!(SELECTION.decl.exec.layer(), Layer::L3);
        assert_eq!(
            (FILES.params_schema)()["required"],
            serde_json::json!(["commit"])
        );
    }
}
