//! 面板能力的声明类型(spec `2026-12-11-panel-capability-mcp-design.md` §4)。
//!
//! 纯数据,不带实现:一个能力"是什么、在哪儿执行、需要什么审批"都在这里
//! 声明,处理器在各自的 crate 里。因此本 crate **不得**依赖 `dozer-core` /
//! `dozerd` / GUI 依赖(iced、bytehost、wry),只有 serde 与 serde_json
//! (后者只为声明里的参数 schema)。

/// 能力对工作区的副作用等级,决定默认审批策略(spec §6)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityPolicy {
    /// 只读:不写工作区、不产生外部影响。
    ReadOnly,
    /// 写:改动工作区内容,不需要逐次审批。
    Write,
    /// 需要审批:默认要求用户确认后才执行。
    NeedsApproval,
}

/// GUI 执行能力在项目内的并发约束。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Concurrency {
    /// 同一项目同时只允许一条在执行(浏览器 v2 协议的语义)。
    SerialPerProject,
    /// 同一项目可并行。
    Parallel,
}

/// `Gui` 执行位置的参数:总线按它决定排队、超时与结果语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuiExec {
    pub concurrency: Concurrency,
    /// 请求超时(毫秒)。
    pub timeout_ms: u64,
    /// 是否可能改动外部状态。已下发而 GUI 失联时据它判
    /// `unknown_after_dispatch`(绝不重放)。
    pub mutating: bool,
    /// 是否支持 `operation_id` 查询/取消。
    pub cancellable: bool,
}

/// 能力在哪儿执行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecLocation {
    /// 在调用方进程内执行,不连 dozerd、不连 GUI(helper profile 的两个文件工具)。
    Local,
    /// 在 dozerd 里执行。
    Daemon,
    /// 读 dozerd 的内存缓存(如预览上下文)。
    Cached,
    /// 必须转给 GUI 执行(预览导航、浏览器操作)。
    Gui(GuiExec),
}

impl ExecLocation {
    /// 执行位置对应的 MCP 层。三层是逐层叠加的契约,见 spec §7.5。
    pub const fn layer(self) -> Layer {
        match self {
            Self::Local => Layer::L1,
            Self::Daemon => Layer::L2,
            Self::Cached | Self::Gui(_) => Layer::L3,
        }
    }
}

/// MCP 的三层:每上一层包含下一层的全部能力,`L1 < L2 < L3`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// 独立本地:没有会话、没有 dozerd、没有 GUI 也能用。
    L1,
    /// 连着 dozerd:需要守护进程与项目归属。
    L2,
    /// 连着 GUI:需要在界面里执行(缓存读、界面动作)。
    L3,
}

/// 一条能力的声明。注册表是一张 `&[CapabilityDecl]` 静态表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapabilityDecl {
    /// MCP tool 名。
    pub name: &'static str,
    /// 与 `PanelKind` 的面板名一致(`files`、`git_log`、`todo`…)。
    pub panel: &'static str,
    /// `McpFeatures` 的开关组:`memory|summary|todos|preview|file_edit|browser|git_log`。
    pub group: &'static str,
    pub policy: CapabilityPolicy,
    pub exec: ExecLocation,
    /// 需要 Dozer 会话才能成立(没有会话环境时不列出,spec §7.4)。
    pub requires_session: bool,
}

/// 注册表外的能力(不走 `#[tool]` 宏)要自带的工具定义。
///
/// 描述与参数 schema 跟着声明一起放在能力所属的 crate 里,`dozer-mcp` 只负责
/// 把它们注册成动态路由(spec §4.1 的 `params_schema` 落地形态)。
#[derive(Debug, Clone, Copy)]
pub struct CapabilityToolSpec {
    pub decl: CapabilityDecl,
    pub description: &'static str,
    pub params_schema: fn() -> serde_json::Value,
}

/// 无参数工具(处理器只有 `&self`)的 schema,与 rmcp 3.8.0 的
/// `schema_for_empty_input()` 逐字相同。
#[cfg(feature = "schema")]
pub fn empty_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {},
    })
}

/// 与 rmcp 3.8.0 的 `schema_for_input` 同一做法:draft 2020-12,校验根类型是
/// `object`,并去掉根上的 `title`/`description`(包装类型名与文档对 agent 是噪音)。
///
/// 声明里的 `params_schema` 用它生成,所以 `tools/list` 的 `inputSchema` 在
/// 迁移前后逐字相同(黄金文件兜住)。
#[cfg(feature = "schema")]
pub fn schema_of<T: schemars::JsonSchema>() -> serde_json::Value {
    let settings = schemars::generate::SchemaSettings::draft2020_12();
    let schema = settings.into_generator().into_root_schema_for::<T>();
    let serde_json::Value::Object(mut object) =
        serde_json::to_value(schema).expect("schema 必须能序列化成 JSON")
    else {
        panic!("schema 序列化结果必须是 JSON object");
    };
    match object.get("type") {
        Some(serde_json::Value::String(root)) if root == "object" => {}
        other => panic!(
            "MCP 要求工具 inputSchema 的根类型是 object,实际是 {other:?}(检查参数类型是不是 struct)"
        ),
    }
    object.remove("title");
    object.remove("description");
    serde_json::Value::Object(object)
}

/// 无参数工具共用的参数类型(只有 serde/schemars 派生,没有字段)。
///
/// 多个面板的"无参数"工具都用这同一个类型,这样 `dozer_mcp::server::NoParams`
/// 的旧调用点(测试)不用区分是哪个面板的。
#[cfg(feature = "schema")]
#[derive(
    Debug, Clone, Copy, Default, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
pub struct NoParams {}

#[cfg(feature = "schema")]
impl NoParams {
    /// 这个参数类型的 schema(无属性)。
    pub fn schema() -> serde_json::Value {
        schema_of::<Self>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_of_each_exec_location() {
        assert_eq!(ExecLocation::Local.layer(), Layer::L1);
        assert_eq!(ExecLocation::Daemon.layer(), Layer::L2);
        assert_eq!(ExecLocation::Cached.layer(), Layer::L3);
        assert_eq!(
            ExecLocation::Gui(GuiExec {
                concurrency: Concurrency::SerialPerProject,
                timeout_ms: 1,
                mutating: false,
                cancellable: false,
            })
            .layer(),
            Layer::L3
        );
    }

    #[test]
    fn layers_are_ordered() {
        assert!(Layer::L1 < Layer::L2);
        assert!(Layer::L2 < Layer::L3);
    }

    #[test]
    fn policy_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&CapabilityPolicy::NeedsApproval).unwrap(),
            "\"needs_approval\""
        );
    }
}
