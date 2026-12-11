//! `Message::CodeHealth` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_codehealth_ui(&mut self, msg: codehealth::Message) {
        match msg {
            msg @ (codehealth::Message::Loaded(..)
            | codehealth::Message::LoadFailed(..)
            | codehealth::Message::AsyncResult(..)) => {
                let project_id = msg.result_project().expect("codehealth result project");
                self.with_project(project_id, move |ws, _io| {
                    codehealth::update(&mut ws.codehealth, msg);
                });
            }
            msg @ codehealth::Message::Scanned(project_id, ..) => {
                self.with_project(project_id, move |ws, _io| {
                    codehealth::update(&mut ws.codehealth, msg);
                });
            }
            codehealth::Message::ScanRequested => {
                self.code_health_request_scan();
            }
            codehealth::Message::ContentRetry => {
                self.codehealth_webview.clear_failed();
            }
            msg => {
                self.with_focused_project(|ws, _io| {
                    codehealth::update(&mut ws.codehealth, msg);
                });
            }
        }
    }
}
