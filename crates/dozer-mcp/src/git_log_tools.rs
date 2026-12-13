//! `git_log_*` 的动态工具路由(注册表外的能力,P5)。
//!
//! 这些工具没有 `#[tool]` 宏路由:名字、描述、参数 schema 来自
//! `dozer-git-log` 的声明,`dozer-mcp` 只把它们注册成 `ToolRoute`。`list` /
//! `files` 在所有 profile 下进程内执行(L1,不连 dozerd、不看会话)。

use crate::server::DozerMcpServer;
use dozer_capability::CapabilityToolSpec;
use dozer_git_log::history::HistoryError;
use dozer_git_log::{FilesParams, ListParams};
use rmcp::ErrorData as McpError;
use rmcp::handler::server::router::tool::ToolRoute;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, JsonObject, Tool};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;

type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<CallToolResult, McpError>> + Send + 'a>>;

/// 声明的工具定义(名字/描述/参数 schema)。
fn tool(spec: &CapabilityToolSpec) -> Tool {
    let schema = match (spec.params_schema)() {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    };
    Tool::new(spec.decl.name, spec.description, schema)
}

/// 本次调用的工作目录。拿不到时明确报错,不猜。
fn cwd(server: &DozerMcpServer) -> Result<std::path::PathBuf, McpError> {
    server
        .cwd()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| McpError::internal_error("无法确定工作目录", None))
}

fn history_error(error: HistoryError) -> McpError {
    match error {
        HistoryError::NotARepo | HistoryError::InvalidParams(_) => {
            McpError::invalid_params(error.to_string(), None)
        }
        HistoryError::Backend(_) => McpError::internal_error(error.to_string(), None),
    }
}

fn structured<T: serde::Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    let value = serde_json::to_value(value)
        .map_err(|error| McpError::internal_error(format!("{error}"), None))?;
    Ok(CallToolResult::structured(value))
}

/// `git_log_list`:进程内读提交历史。
pub fn git_log_list<'a>(
    server: &'a DozerMcpServer,
    Parameters(params): Parameters<ListParams>,
) -> ToolFuture<'a> {
    Box::pin(async move {
        let cwd = cwd(server)?;
        let listing =
            tokio::task::spawn_blocking(move || dozer_git_log::history::list(&cwd, &params))
                .await
                .map_err(|error| {
                    McpError::internal_error(format!("读取提交历史失败: {error}"), None)
                })?
                .map_err(history_error)?;
        structured(&listing)
    })
}

/// `git_log_files`:进程内读一个提交的改动文件。
pub fn git_log_files<'a>(
    server: &'a DozerMcpServer,
    Parameters(params): Parameters<FilesParams>,
) -> ToolFuture<'a> {
    Box::pin(async move {
        let cwd = cwd(server)?;
        let files =
            tokio::task::spawn_blocking(move || dozer_git_log::history::files(&cwd, &params))
                .await
                .map_err(|error| {
                    McpError::internal_error(format!("读取提交改动失败: {error}"), None)
                })?
                .map_err(history_error)?;
        structured(&files)
    })
}

/// `git_log_selection`:问 GUI 用户在 Git Log 面板里选中了哪个提交(L3,走
/// 通用能力总线,不新增线上类型)。
pub fn git_log_selection<'a>(server: &'a DozerMcpServer) -> ToolFuture<'a> {
    Box::pin(async move {
        use dozer_core::protocol::{CapabilityConcurrency, CapabilityRequest, CapabilityStatus};
        let (project_id, _agent) = server
            .resolve_project_and_agent()
            .await
            .map_err(|error| McpError::internal_error(error.to_string(), None))?;
        let now = dozer_core::browser_use::now_ms();
        let request = CapabilityRequest {
            request_id: format!("gitsel-{}-{now}", std::process::id()),
            project_id,
            capability: dozer_git_log::SELECTION.decl.name.into(),
            args: serde_json::json!({}),
            deadline_ms: now + dozer_git_log::SELECTION_TIMEOUT_MS,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: false,
        };
        let result = server
            .client()
            .run_capability(request)
            .await
            .map_err(|error| McpError::internal_error(error.to_string(), None))?;
        match result.status {
            CapabilityStatus::Ok => {
                let value = result
                    .value
                    .ok_or_else(|| McpError::internal_error("选中查询没有返回内容", None))?;
                Ok(CallToolResult::structured(value))
            }
            _ => Err(McpError::internal_error(
                result
                    .error
                    .map(|error| error.message)
                    .unwrap_or_else(|| "选中查询失败".into()),
                None,
            )),
        }
    })
}

/// `git_log_list` / `git_log_files` 的动态路由。
pub fn routes() -> Vec<ToolRoute<DozerMcpServer>> {
    vec![
        ToolRoute::new(tool(&dozer_git_log::LIST), git_log_list),
        ToolRoute::new(tool(&dozer_git_log::FILES), git_log_files),
        ToolRoute::new(tool(&dozer_git_log::SELECTION), git_log_selection),
    ]
}
