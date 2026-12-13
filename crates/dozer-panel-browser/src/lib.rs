//! 同源浏览器面板库:Dozer 与 Digger 共用的页签 / 地址栏状态机与文案。
//!
//! 依赖闭包**不含** `dozer-app` / `dozer-client` / `dozer-core` / `wry` / `winit`。库只产出纯数据
//! (如 [`adapter::BrowserWebviewSpec`]),wry 池与真正的导航执行留在宿主。
//!
//! P6:界面部分在 `ui` feature、给 agent 的 29 个能力声明在 `capabilities` feature。

#[cfg(feature = "capabilities")]
pub mod capabilities;

#[cfg(feature = "ui")]
pub mod adapter;
#[cfg(feature = "ui")]
mod addr_focus;
#[cfg(feature = "ui")]
mod autocomplete;
#[cfg(feature = "ui")]
pub mod bookmarks;
#[cfg(feature = "ui")]
mod find;
#[cfg(feature = "ui")]
pub mod i18n;
#[cfg(feature = "ui")]
mod scope;
#[cfg(feature = "ui")]
mod state;
#[cfg(feature = "ui")]
mod tabs;
#[cfg(feature = "ui")]
mod update;
#[cfg(feature = "ui")]
mod view;

/// 面板 owner id:`locales/`(随库)。
pub const WEB_OWNER: &str = "dozer.web";

#[cfg(feature = "ui")]
pub use adapter::{
    BrowserAvailability, BrowserDisplay, BrowserRegion, TAB_TOOLTIP_DELAY, TabView, chrome_top_px,
};
#[cfg(feature = "ui")]
pub use addr_focus::{CaptureAddrFocus, addr_field_id, take_addr_focused};
#[cfg(feature = "ui")]
pub use bookmarks::{BookmarkStatus, bookmark_status};
#[cfg(feature = "ui")]
pub use find::{
    CaptureFindFocus, FindRequest, find_bar_extra_px, find_bar_height_px, find_field_id,
    take_find_focused,
};
#[cfg(feature = "ui")]
pub use state::{AgentState, State};
#[cfg(feature = "ui")]
pub use tabs::{BrowserTab, Tabs};
#[cfg(feature = "ui")]
pub use update::{Message, NavAction, request_bookmarks_refresh, update};
#[cfg(feature = "ui")]
pub use view::view;

#[cfg(all(test, feature = "ui"))]
mod testing;
#[cfg(all(test, feature = "ui"))]
mod tests;
#[cfg(all(test, feature = "ui"))]
mod view_tests;
