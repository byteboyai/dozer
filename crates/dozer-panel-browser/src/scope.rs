//! scope 徽标菜单、站点数据清理确认、一次性「浏览器已升级」说明条的面板状态。
//!
//! 面板只持有 UI 状态与「用户确认过」这一事实;真正的清理(宿主的 `clear_scope_storage`)与
//! 「已读」的持久化都在宿主,经 `take_clear_scope_request` / `Message::DismissMigrationNotice`
//! 的拦截完成(同 D2 的 `RetryEngine` 模式)。清理只能经这里的人类点击触发,不暴露给 MCP。

use crate::State;
use crate::find::find_bar_height_px;

/// 每条条带(说明条 / 菜单条)下方的留白,与查找条同值。
const STRIP_BOTTOM_PAD: f32 = 8.0;

/// 条带行高(与查找行同高,单行,文字过长会被裁)。
pub(crate) fn strip_height_px() -> f32 {
    find_bar_height_px()
}

/// 条带下方留白(视图用)。
pub(crate) fn strip_bottom_pad() -> f32 {
    STRIP_BOTTOM_PAD
}

impl State {
    /// 宿主说「检测到旧 WebKit 数据且用户还没读过」时置位。已在本次运行里关闭过就不再弹出,
    /// 即使宿主重复置位(跨重启的「已读」由宿主持久化,下次启动不会再置位)。
    pub fn set_migration_notice(&mut self, pending: bool) {
        if pending && self.migration_notice_dismissed {
            return;
        }
        self.migration_notice = pending;
    }

    pub fn migration_notice_visible(&self) -> bool {
        self.migration_notice
    }

    /// scope 菜单条是否展开。
    pub fn scope_menu_open(&self) -> bool {
        self.scope_menu_open
    }

    /// 是否处于「确认清除」态(只有先询问过,确认才生效)。
    pub fn clear_scope_confirming(&self) -> bool {
        self.clear_scope_confirming
    }

    /// 取走一次性的「用户已确认清除本范围站点数据」请求(消费即复位)。宿主在处理完
    /// `ClearScopeConfirm` 之后调用。
    pub fn take_clear_scope_request(&mut self) -> bool {
        std::mem::take(&mut self.clear_scope_request)
    }

    /// 迁移说明条与 scope 菜单条占用的额外高度(宿主的网页几何要让出,同查找条)。
    pub fn scope_strips_extra_px(&self, region_gap: f32) -> f32 {
        let rows = usize::from(self.migration_notice) + usize::from(self.scope_menu_open);
        rows as f32 * (strip_height_px() + STRIP_BOTTOM_PAD + region_gap.max(0.0))
    }

    /// 常驻 Agent 占用状态提示条占用的额外高度(宿主的网页几何要让出,同查找条);
    /// 无 Agent 占用时为 0。视图侧由 `agent_status_strip` 渲染同一几何。
    pub fn agent_status_extra_px(&self, region_gap: f32) -> f32 {
        if self.active_agent_state().is_active() {
            strip_height_px() + STRIP_BOTTOM_PAD + region_gap.max(0.0)
        } else {
            0.0
        }
    }

    pub(crate) fn toggle_scope_menu(&mut self) {
        self.scope_menu_open = !self.scope_menu_open;
        // 关菜单即丢掉未完成的确认,避免残留的确认态被后来的点击误触发。
        self.clear_scope_confirming = false;
    }

    pub(crate) fn ask_clear_scope(&mut self) {
        if self.scope_menu_open {
            self.clear_scope_confirming = true;
        }
    }

    pub(crate) fn cancel_clear_scope(&mut self) {
        self.clear_scope_confirming = false;
    }

    pub(crate) fn confirm_clear_scope(&mut self) {
        if self.clear_scope_confirming {
            self.clear_scope_request = true;
        }
        self.clear_scope_confirming = false;
        self.scope_menu_open = false;
    }

    pub(crate) fn dismiss_migration_notice(&mut self) {
        self.migration_notice = false;
        self.migration_notice_dismissed = true;
    }

    #[cfg(test)]
    pub(crate) fn test_set_scope_ui(&mut self, menu: bool, confirming: bool, notice: bool) {
        self.scope_menu_open = menu;
        self.clear_scope_confirming = confirming;
        self.migration_notice = notice;
    }
}
