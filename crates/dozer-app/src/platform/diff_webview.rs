//! 文件历史弹窗 diff 子视图的创建路径(Tier2 Task1):`dozer://` 协议、IPC 处理、
//! 可见性这些安全/行为细节只有这一份。

use std::sync::{Arc, Mutex};

use winit::window::Window;

dozer_core::scope!(LOG, module, "platform");

/// 按统一策略创建 diff 子 webview:只认 `dozer://` 协议,原始 IPC 文本交给
/// `on_ipc` 做协议解析/归属校验。
fn create_diff_webview(
    window: &Arc<Window>,
    url: String,
    bounds: wry::Rect,
    allowed_files: Arc<Mutex<dozer_panel_preview::assets::AllowedFiles>>,
    on_ipc: impl Fn(&str) + Send + 'static,
) -> Result<wry::WebView, String> {
    let root = crate::assets::assets_root();
    wry::WebViewBuilder::new()
        .with_url(&url)
        .with_bounds(bounds)
        .with_visible(true)
        .with_custom_protocol("dozer".into(), move |_id, request| {
            let allowed = allowed_files.lock().expect("allowed_files 锁");
            let reply =
                crate::assets::handle_protocol(&root, &allowed, None, &request.uri().to_string());
            wry::http::Response::builder()
                .status(reply.status)
                .header("Content-Type", reply.mime)
                .body(std::borrow::Cow::Owned(reply.body))
                .unwrap()
        })
        .with_ipc_handler(move |req| on_ipc(req.body().as_str()))
        .build_as_child(window)
        .map_err(|e| e.to_string())
}

/// 创建内置面板页面(git-commit-content)的 diff 子 webview:页面发来的是
/// 固定单槽面板的裸事件(不套 editor 信封),这里只关心 `ready` 握手。
pub(crate) fn build_git_commit_webview(
    window: &Arc<Window>,
    url: String,
    bounds: wry::Rect,
    allowed_files: Arc<Mutex<dozer_panel_preview::assets::AllowedFiles>>,
    log_label: &'static str,
    on_ready: impl Fn() + Send + 'static,
) -> Result<wry::WebView, String> {
    create_diff_webview(window, url, bounds, allowed_files, move |body| {
        match crate::extensions::git_log::parse_git_commit_event(body) {
            Ok(crate::extensions::git_log::GitCommitWebviewEvent::Ready) => on_ready(),
            Ok(_) => {}
            Err(error) => {
                dozer_core::log_warn!(LOG, %error, "无法解析 {} diff IPC", log_label);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    /// 弹窗必须走这里创建 diff webview:重新抄一份 builder 会让
    /// 协议/IPC 校验出现第二份实现(本 Task 要消除的正是这个)。没有廉价夹具能
    /// 真建 wry 子视图,用源码扫描钉住委派关系。
    #[test]
    fn the_history_overlay_delegates_to_the_shared_builder() {
        for (name, source, entry) in [(
            "file_history_overlay.rs",
            include_str!("file_history_overlay.rs"),
            "diff_webview::build_git_commit_webview(",
        )] {
            assert!(source.contains(entry), "{name} 必须调用共用的 {entry}");
            for forbidden in [
                "WebViewBuilder::new()",
                "with_custom_protocol(",
                "with_ipc_handler(",
            ] {
                assert!(
                    !source.contains(forbidden),
                    "{name} 里不得再出现 {forbidden}(应只留在 diff_webview.rs)"
                );
            }
        }
    }
}
