//! Shared conversations panel: workspace state, messages, service-backed updates,
//! summary polling, list/detail views, review data and protocol resources.
//! Products inject presentation and desktop facilities through neutral adapters.
pub const CONVERSATIONS_OWNER: &str = "dozer.conversations";
#[cfg(feature = "capabilities")]
pub mod capabilities;

#[cfg(feature = "ui")]
pub mod assets;
#[cfg(feature = "ui")]
pub mod filter;
#[cfg(feature = "ui")]
pub mod i18n;
#[cfg(feature = "ui")]
pub mod linked;
#[cfg(feature = "ui")]
pub mod review;
#[cfg(feature = "ui")]
pub mod snapshot;

#[cfg(all(test, feature = "ui"))]
mod task3_tests;

#[cfg(feature = "ui")]
pub mod adapter;
#[cfg(feature = "ui")]
pub mod detail;
#[cfg(feature = "ui")]
pub mod state;
#[cfg(feature = "ui")]
pub mod summary;
#[cfg(feature = "ui")]
pub mod summary_view;
#[cfg(feature = "ui")]
pub mod update;
#[cfg(feature = "ui")]
pub mod view;
#[cfg(feature = "ui")]
pub use state::WorkspaceState;
#[cfg(feature = "ui")]
pub use update::Message;
#[cfg(all(test, feature = "ui"))]
mod fakes;

/// Neutral panel logging, with the existing conversations target.
#[cfg(feature = "ui")]
pub mod log {
    pub fn debug(message: &str, detail: &str) {
        tracing::debug!(target:"dozer::panel::conversations","{message}: {detail}");
    }
    pub fn warn(message: &str, detail: &str) {
        tracing::warn!(target:"dozer::panel::conversations","{message}: {detail}");
    }
}
