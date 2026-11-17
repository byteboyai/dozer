//! CEF subprocess only. No winit, NSApplication, GUI state, profile or browser init.

use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args().any(|arg| arg == "--probe-load-sandbox-library") {
        // Isolate dyld/Library-Validation without initializing CEF or a GUI.
        bytehost_browser_cef::runtime::CefRuntime::load_sandbox_library();
        eprintln!(
            "PROBE sandbox library loaded; sandbox initialization and CEF execution not tested"
        );
        return ExitCode::SUCCESS;
    }
    match bytehost_browser_cef::runtime::CefRuntime::run_subprocess() {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("CEF probe helper failed: {error}");
            ExitCode::from(64)
        }
    }
}
