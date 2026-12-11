//! Browser Use contracts.
//!
//! [`v2`] is the versioned, engine-neutral Browser Use schema (typed actions,
//! snapshot refs, budgets, operation status and structured errors). It also owns the
//! fixed page scripts the v2 path injects (`observe_v2.js`, `locator_v2.js`,
//! `select_option.js`), loaded from [`observe`] and [`locate`].
//!
//! The v1 wire (the `browser_use` MCP tool and its `BrowserAction`/`BrowserCommand`
//! types) was removed on 2026-12-11: there was never a released user, and the v2
//! schema covers tab management and history itself.

pub mod ax;
pub mod capture;
pub mod drag;
pub mod locate;
pub mod observe;
pub mod takeover;
pub mod v2;
pub mod wait;

/// Unix milliseconds. Shared by every layer that stamps a request, a result or an
/// observation; kept crate-wide so no module has to reach into another one.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
