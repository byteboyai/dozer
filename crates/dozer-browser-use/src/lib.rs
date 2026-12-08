//! Browser Use contracts.
//!
//! - [`v2`] is the versioned, engine-neutral Browser Use schema (typed actions,
//!   snapshot refs, budgets, operation status and structured errors). It also owns the
//!   fixed page scripts the v2 path injects (`observe_v2.js`, `locator_v2.js`,
//!   `select_option.js`), loaded from [`observe`] and [`locate`].
//! - [`legacy`] is the schema v1 wire behind the `browser_use` MCP tool, kept only so the
//!   old 12-action calls keep working. It is not part of the v2 capability promise. It is
//!   engine-independent as a wire, but its DOM scripts (`dom.js`) are what a build
//!   without the CEF backend runs (synthetic DOM events); with CEF the host turns legacy
//!   click/fill/scroll into engine input (see `input_prepare.js`).
//!
//! `legacy` no longer implies "WebKit only"; use [`v2`] for new work.

pub mod ax;
pub mod capture;
pub mod drag;
pub mod legacy;
pub mod locate;
pub mod observe;
pub mod takeover;
pub mod v2;
pub mod wait;

#[doc(hidden)]
pub use legacy::*;
