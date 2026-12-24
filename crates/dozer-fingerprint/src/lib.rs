//! `dozerd` 实际依赖内容的指纹。只改界面的发版指纹不变,GUI 就不必提示重启守护进程。
//!
//! 输入范围(见 `closure.rs`):从 `dozerd` 出发沿正式依赖(不含 dev-dependencies)走到的全部
//! 本仓库 crate 的源码,以及这些依赖用到的外部包版本。范围由清单与 `Cargo.lock` 推出,不手写。

/// 构建这份代码时的 `dozerd` 指纹。
pub const DOZERD: &str = env!("DOZERD_FINGERPRINT");

#[cfg(test)]
mod closure;
