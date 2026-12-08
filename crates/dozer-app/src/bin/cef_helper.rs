//! Dozer CEF subprocess entry. Never initializes GUI, database, Tokio or PTY.

use std::process::ExitCode;

fn main() -> ExitCode {
    match bytehost_browser_cef::runtime::CefRuntime::run_subprocess() {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => {
            // The helper never initializes logging: stderr is its only channel and
            // the parent GUI process collects it. This is CLI output, not app log.
            eprintln!("dozer-cef-helper: {error}"); // cli-output
            ExitCode::from(64)
        }
    }
}
