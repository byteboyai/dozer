pub mod agent_paths;
pub mod browser_capability;
pub mod bundle;
pub mod guidance;
pub mod log;
pub mod managed_block;
pub mod paths;
pub mod protocol;
/// 互斥锁毒化恢复。依赖 `log_warn!`,故只在 `logging` feature 下提供
/// (唯一消费方 dozerd 本来就开着它)。
#[cfg(feature = "logging")]
pub mod sync;
pub use dozer_browser_use as browser_use;
