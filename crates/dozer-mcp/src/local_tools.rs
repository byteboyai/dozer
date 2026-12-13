//! helper profile 的进程内工具(spec §7.5 的 L1):不经 dozerd、不看会话,
//! 直接在调用方进程里定位与编辑文件。工具名、描述、参数 schema 与 full profile
//! 取自同一份面板声明,保证两个 profile 看到的是同一个工具定义。

use crate::server::{ApplyPreciseEditParams, DozerMcpServer, LocateInFileParams};
use dozer_file_edit::{ApplyEditInput, LocateError};
use rmcp::ErrorData as McpError;
use rmcp::handler::server::router::tool::ToolRoute;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use serde_json::json;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

dozer_core::scope!(LOG, module, "local_tools");

/// 项目根:自 `cwd` 向上找第一个含 `.git`(目录或文件)的祖先;找不到就用
/// `cwd` 本身。这里刻意不引 bytegit——这条函数只需要"有没有";`dozer-mcp`
/// 因为 `git_log_*`(P5)本来就链接了 bytegit,与此无关。
pub fn project_root_from_cwd(cwd: &Path) -> PathBuf {
    for ancestor in cwd.ancestors() {
        if ancestor.join(".git").exists() {
            return ancestor.to_path_buf();
        }
    }
    cwd.to_path_buf()
}

/// 本次调用的项目根。工作目录拿不到时明确报错,不猜。
fn project_root(server: &DozerMcpServer) -> Result<PathBuf, McpError> {
    let cwd = server
        .cwd()
        .ok_or_else(|| McpError::internal_error("无法确定工作目录", None))?;
    Ok(project_root_from_cwd(cwd))
}

type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<CallToolResult, McpError>> + Send + 'a>>;

/// `locate_in_file` 的进程内实现。回包与 full 路径同形。
pub fn local_locate<'a>(
    server: &'a DozerMcpServer,
    Parameters(LocateInFileParams { path, query }): Parameters<LocateInFileParams>,
) -> ToolFuture<'a> {
    Box::pin(async move {
        let root = project_root(server)?;
        let (matches, complete, limit_reason, revision) =
            match dozer_file_edit::locate_in_file_report(&root, &path, &query) {
                Ok(report) => (
                    report.matches,
                    report.complete,
                    report.limit_reason,
                    report.revision,
                ),
                // 与 dozerd 同口径:超出预算要明说,其余错误降级为空匹配。
                Err(LocateError::Limit(reason)) => {
                    return Err(McpError::internal_error(reason, None));
                }
                Err(error) => {
                    dozer_core::plain_warn!(
                        dozer_core::log::Component::Mcp,
                        LOG,
                        "locate_in_file 失败: {error:?}, path={path}"
                    );
                    (Vec::new(), true, None, None)
                }
            };
        let matches = matches
            .into_iter()
            .map(|m| {
                json!({
                    "start_line": m.start_line,
                    "start_col": m.start_col,
                    "end_line": m.end_line,
                    "end_col": m.end_col,
                    "context": m.context,
                })
            })
            .collect::<Vec<_>>();
        Ok(CallToolResult::structured(json!({
            "matches": matches,
            "complete": complete,
            "limit_reason": limit_reason,
            "revision": revision,
        })))
    })
}

/// `apply_precise_edit` 的进程内实现。回包形状与 full 路径一致,只是
/// `history_id` 恒为 `null`(独立运行不记编辑历史,spec O8)。
pub fn local_apply<'a>(
    server: &'a DozerMcpServer,
    Parameters(params): Parameters<ApplyPreciseEditParams>,
) -> ToolFuture<'a> {
    Box::pin(async move {
        let root = project_root(server)?;
        let input = ApplyEditInput {
            start_line: params.start_line,
            start_col: params.start_col,
            end_line: params.end_line,
            end_col: params.end_col,
            expected_text: params.expected_text,
            new_text: params.new_text,
        };
        let value = match dozer_file_edit::apply_precise_edit(&root, &params.path, input) {
            Ok(Ok(applied)) => json!({
                "kind": "applied",
                "new_start_line": applied.new_start_line,
                "new_start_col": applied.new_start_col,
                "new_end_line": applied.new_end_line,
                "new_end_col": applied.new_end_col,
                "history_id": serde_json::Value::Null,
            }),
            Ok(Err(actual_text)) => json!({
                "kind": "conflict",
                "actual_text": actual_text,
            }),
            Err(error) => outcome_for(error),
        };
        Ok(CallToolResult::structured(value))
    })
}

/// `LocateError` → 回包 kind,映射与 `dozerd` 的 `MutationOutcome` 分支一致。
fn outcome_for(error: LocateError) -> serde_json::Value {
    match error {
        LocateError::OutOfBounds | LocateError::SymlinkRejected => {
            json!({ "kind": "path_out_of_bounds" })
        }
        LocateError::NotFound => json!({ "kind": "not_found" }),
        LocateError::UnsupportedFile(reason)
        | LocateError::Io(reason)
        | LocateError::Limit(reason)
        | LocateError::Unwritable(reason) => json!({
            "kind": "unwritable",
            "reason": reason,
        }),
        LocateError::EmptyQuery => {
            unreachable!("apply_precise_edit 不会产生 EmptyQuery")
        }
    }
}

/// helper 的两条路由。名字/描述/schema 取自面板库的声明,处理器换成进程内实现。
pub fn local_routes() -> Vec<ToolRoute<DozerMcpServer>> {
    use crate::capability_routes::tool;
    use dozer_panel_files::capabilities::{APPLY_PRECISE_EDIT, LOCATE_IN_FILE};
    vec![
        ToolRoute::new(tool(&LOCATE_IN_FILE), local_locate),
        ToolRoute::new(tool(&APPLY_PRECISE_EDIT), local_apply),
    ]
}
