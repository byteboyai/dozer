//! 声明驱动的工具路由(P6):工具定义来自面板库的 `CapabilityToolSpec`,
//! 处理器仍是 `DozerMcpServer` 的方法。
//!
//! `route!` 把一个 `async fn(&self[, Parameters<P>])` 包成 `ToolRoute`;处理器
//! 的返回类型沿用 [`ToolFuture`]。这样面板库只声明"是什么",`dozer-mcp` 只留
//! "怎么做"。

use dozer_capability::CapabilityToolSpec;
use rmcp::model::{JsonObject, Tool};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;

/// 处理器函数的统一返回类型(与 `local_tools` 同形)。
pub(crate) type ToolFuture<'a> =
    Pin<Box<dyn Future<Output = Result<rmcp::model::CallToolResult, rmcp::ErrorData>> + Send + 'a>>;

/// 声明的工具定义(名字/描述/参数 schema)。
pub(crate) fn tool(spec: &CapabilityToolSpec) -> Tool {
    let schema = match (spec.params_schema)() {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    };
    Tool::new(spec.decl.name, spec.description, schema)
}

/// 把一个 `DozerMcpServer` 的异步方法注册成一条工具路由。
///
/// - `route!(spec, method, Params)` → `Parameters<Params>` 版本;
/// - `route!(spec, method)` → 只有 `&self` 的无参数版本。
macro_rules! route {
    ($spec:expr, $method:ident, $params:ty) => {{
        fn call<'a>(
            server: &'a $crate::server::DozerMcpServer,
            rmcp::handler::server::wrapper::Parameters(params): rmcp::handler::server::wrapper::Parameters<$params>,
        ) -> $crate::capability_routes::ToolFuture<'a> {
            Box::pin(async move {
                server
                    .$method(rmcp::handler::server::wrapper::Parameters(params))
                    .await
            })
        }
        rmcp::handler::server::router::tool::ToolRoute::new(
            $crate::capability_routes::tool(&$spec),
            call,
        )
    }};
    ($spec:expr, $method:ident) => {{
        fn call<'a>(
            server: &'a $crate::server::DozerMcpServer,
        ) -> $crate::capability_routes::ToolFuture<'a> {
            Box::pin(async move { server.$method().await })
        }
        rmcp::handler::server::router::tool::ToolRoute::new(
            $crate::capability_routes::tool(&$spec),
            call,
        )
    }};
}

pub(crate) use route;

#[cfg(test)]
mod tests {
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[allow(dead_code)]
    struct Sample {
        /// 一个字段的说明
        a: String,
        #[serde(default)]
        b: Option<u32>,
    }

    #[test]
    fn schema_of_matches_rmcp() {
        let rmcp = rmcp::handler::server::common::schema_for_input::<Sample>().unwrap();
        assert_eq!(
            dozer_capability::schema_of::<Sample>(),
            serde_json::Value::Object((*rmcp).clone())
        );
    }

    #[test]
    fn empty_schema_matches_rmcp() {
        let rmcp = rmcp::handler::server::common::schema_for_empty_input();
        assert_eq!(
            dozer_capability::empty_schema(),
            serde_json::Value::Object((*rmcp).clone())
        );
    }

    #[test]
    fn no_params_schema_matches_rmcp() {
        let rmcp = rmcp::handler::server::common::schema_for_input::<dozer_capability::NoParams>()
            .unwrap();
        assert_eq!(
            dozer_capability::NoParams::schema(),
            serde_json::Value::Object((*rmcp).clone())
        );
    }
}
