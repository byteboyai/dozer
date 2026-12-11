//! `Message::Search` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_search_ui(&mut self, msg: search::Message) {
        match msg {
            search::Message::SearchResults(project_id, result) => {
                self.search_results(project_id, result)
            }
            search::Message::TextInputMenuOpen(target) => {
                self.update(Message::TextInputMenuOpen(crate::app::TextInputTarget {
                    id: target.id,
                    secure: target.secure,
                }));
            }
            msg => {
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let Some(project_id) = self.active_project_id else {
                    return;
                };
                self.with_focused_project(move |ws, _io| {
                    let emit = move |m| {
                        let _ = proxy.send_event(Message::Search(m));
                    };
                    search::update(&mut ws.search, msg, project_id, &handle, emit);
                });
            }
        }
    }
}
