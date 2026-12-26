//! Dozer 领域数据类型(线上 JSON 形状的唯一定义处;仅依赖 serde,spec 2026-10-09)。

mod agent;
mod capability;
mod conversation;
mod group_chat;
mod i18n;
pub mod links;
mod misc;
mod preview;
mod project;
mod runtime;
mod summary;
mod summary_text;
mod todo;
mod usage;

pub use agent::*;
pub use capability::*;
pub use conversation::*;
pub use group_chat::*;
pub use i18n::*;
pub use misc::*;
pub use preview::*;
pub use project::*;
pub use runtime::*;
pub use summary::*;
pub use summary_text::break_numbered_items;
pub use todo::*;
pub use usage::*;
