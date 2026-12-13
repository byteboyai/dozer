//! 同源 Files 面板库(S5b-1):Dozer 与 Digger 共用的文件树数据层、文件系统层与视图层。
//!
//! 依赖闭包**不含** `dozer-app` / `dozer-client` / `dozer-core`。产品专属语义经注入提供,见 [`adapter`];
//! 请求追踪 / 激活上下文 / 提示发件箱来自共享的 `dozer-panel-host`。

#[cfg(feature = "capabilities")]
pub mod capabilities;

#[cfg(feature = "ui")]
pub mod adapter;
#[cfg(feature = "ui")]
pub mod dialogs;
#[cfg(feature = "ui")]
pub mod external_apps;
#[cfg(feature = "ui")]
pub mod fs;
#[cfg(feature = "ui")]
pub mod git_status;
#[cfg(feature = "ui")]
pub mod i18n;
#[cfg(feature = "ui")]
pub mod menu;
#[cfg(feature = "ui")]
pub mod state;
#[cfg(feature = "ui")]
pub mod tree;
#[cfg(feature = "ui")]
pub mod update;
#[cfg(feature = "ui")]
pub mod view;

#[cfg(feature = "ui")]
pub use state::{FilesToolbarTarget, GitInfo, Message};

/// 面板 owner id(spec §5):`locales/`(随库)。
pub const FILES_OWNER: &str = "dozer.files";

#[cfg(all(test, feature = "ui"))]
mod tests;
