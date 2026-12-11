//! `Message::Usage` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_usage_ui(&mut self, msg: usage::Message) {
        match msg {
            msg @ (usage::Message::Loaded(project_id, ..)
            | usage::Message::LoadFailed(project_id, ..)) => {
                self.with_project(project_id, move |ws, _io| {
                    usage::update(&mut ws.usage, msg);
                });
            }
            // `ToggleListCollapse`/`CollapseHover` 不再经 `Message::Usage` 上桌:
            // 面板 view 的 `[adapter::PanelDisplay]`(见 extensions/usage.rs)直接把
            // 折叠按钮点击/悬停映射成顶层 `Message::TogglePanelListCollapse` /
            // `Message::Hover`,不进本分支。库 `update` 对这两个变体保 `unreachable!`
            // 维持 match 穷尽。
            msg => {
                self.with_focused_project(|ws, _io| {
                    usage::update(&mut ws.usage, msg);
                });
            }
        }
    }
}
