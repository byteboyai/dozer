//! Files 面板(预览上下文 / 预览导航 / 精确定位与修改)给 agent 的能力声明。
//!
//! P6:从 `dozer-mcp` 的 `#[tool]` 搬来,只有"是什么";处理器仍在 `dozer-mcp` /
//! `dozerd`,`locate_in_file` / `apply_precise_edit` 还有进程内实现(helper profile)。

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

/// `locate_in_file` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct LocateInFileParams {
    pub path: String,
    pub query: String,
}

/// `apply_precise_edit` 的参数。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ApplyPreciseEditParams {
    pub path: String,
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
    pub expected_text: String,
    pub new_text: String,
    pub summary: String,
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

fn locate_schema() -> serde_json::Value {
    dozer_capability::schema_of::<LocateInFileParams>()
}

fn edit_schema() -> serde_json::Value {
    dozer_capability::schema_of::<ApplyPreciseEditParams>()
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

/// 在文件里定位一段文字(L1)。
pub const LOCATE_IN_FILE: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("locate_in_file", "preview", CapabilityPolicy::ReadOnly),
    description: "在项目内某个文本文件里搜索一段文字,返回精确坐标(1-based 行列)。唯一匹配才算定位成功;多处匹配会把候选全部列出,重新传更长/更具体的 query 缩小范围。调用 apply_precise_edit 前应该先用这个工具拿到准确坐标,不要自己数行号。",
    params_schema: locate_schema,
};

/// 精确替换一段区间(L1,可能写盘)。
pub const APPLY_PRECISE_EDIT: CapabilityToolSpec = CapabilityToolSpec {
    decl: decl("apply_precise_edit", "file_edit", CapabilityPolicy::Write),
    description: "精确替换项目内某文本文件 [start_line,start_col]~[end_line,end_col] 区间(1-based,半开区间 [start,end),end 是最后一个替换字符之后的位置)的内容。expected_text 必须是这段区间当前的原样内容(用 locate_in_file 拿到坐标后紧跟着读到的那段文字),不一致会返回 conflict 并附带磁盘上的真实内容,不会写入;整篇重写就把区间设成整个文件。summary 必填,一句话说明这次改了什么。",
    params_schema: edit_schema,
};

/// 本面板全部声明(顺序即注册表里的顺序)。
pub const SPECS: &[&CapabilityToolSpec] = &[
    &GET_PREVIEW_CONTEXT,
    &PREVIEW_NAVIGATE,
    &LOCATE_IN_FILE,
    &APPLY_PRECISE_EDIT,
];

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_capability::Layer;

    #[test]
    fn specs_name_this_panels_tools() {
        let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
        assert_eq!(
            names,
            [
                "get_preview_context",
                "preview_navigate",
                "locate_in_file",
                "apply_precise_edit"
            ]
        );
        for spec in SPECS {
            assert_eq!(spec.decl.panel, "files");
            assert_eq!((spec.params_schema)()["type"], "object");
        }
        assert_eq!(LOCATE_IN_FILE.decl.exec.layer(), Layer::L1);
        assert_eq!(APPLY_PRECISE_EDIT.decl.exec.layer(), Layer::L1);
    }
}
