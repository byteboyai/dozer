//! Browser Use contracts.
//!
//! - [`v2`] is the versioned, engine-neutral Browser Use schema (typed actions,
//!   snapshot refs, budgets, operation status and structured errors).
//! - [`legacy`] is the WebKit prototype wire (schema v1) kept for the existing
//!   GUI/daemon/MCP path only. It is not part of the v2 capability promise.
//!
//! Fixed DOM scripts live in `legacy` and are never used by the v2 path.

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
