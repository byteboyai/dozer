//! 同源 Project 面板库(S5a):Dozer 与 Digger 共用的项目信息面板状态、更新与视图。
//!
//! 依赖闭包**不含** `dozer-app` / `dozer-client` / `dozer-core`(见 spec §5)。产品专属语义经注入
//! 提供,见 [`adapter`];请求追踪 / 激活上下文 / 提示发件箱来自共享的 `dozer-panel-host`。
//!
//! 库只持有面板自身的渲染态([`WorkspaceState`])与视图 / 更新逻辑;项目名、git 快照、共享记忆
//! 都经 [`dozer_services`] 的 `ProjectService` / `MemoryService` 取数,库不碰磁盘上的项目注册表。

#[cfg(feature = "capabilities")]
pub mod capabilities;

#[cfg(feature = "ui")]
pub mod adapter;
#[cfg(feature = "ui")]
pub mod delete;
pub mod dir;
#[cfg(feature = "ui")]
pub mod disk;
#[cfg(feature = "ui")]
pub mod i18n;
#[cfg(feature = "ui")]
pub mod links;
#[cfg(feature = "ui")]
pub mod memory_web;
#[cfg(feature = "ui")]
pub mod meta;
#[cfg(feature = "ui")]
pub mod rules;
#[cfg(feature = "ui")]
pub mod scaffold;
#[cfg(feature = "ui")]
pub mod state;
#[cfg(feature = "ui")]
pub mod update;
#[cfg(feature = "ui")]
pub mod view;

#[cfg(all(test, feature = "ui"))]
mod fakes;
#[cfg(all(test, feature = "ui"))]
mod tests;

#[cfg(feature = "ui")]
pub use rules::{RuleDraft, RuleMessage, request_rules_refresh};
#[cfg(feature = "ui")]
pub use state::*;
#[cfg(feature = "ui")]
pub use update::*;

/// 面板日志:中性薄封装(`tracing` 直接打,不引 `dozer-core`)。
#[cfg(feature = "ui")]
pub mod log {
    /// 调试级一行日志。
    pub fn debug(message: &str, detail: &str) {
        tracing::debug!(target: "dozer::panel::project", "{message}: {detail}");
    }

    /// 警告级一行日志。
    pub fn warn(message: &str, detail: &str) {
        tracing::warn!(target: "dozer::panel::project", "{message}: {detail}");
    }
}

/// 面板 owner id:`locales/`(随库)。
pub const PROJECT_OWNER: &str = "dozer.project";
