//! Dozer CEF subprocess entry. Never initializes GUI, database, Tokio or PTY.

use std::process::ExitCode;

fn main() -> ExitCode {
    match bytehost_browser_cef::runtime::CefRuntime::run_subprocess() {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("dozer-cef-helper: {error}");
            ExitCode::from(64)
        }
    }
}
