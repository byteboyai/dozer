//! T4 CEF host probe: winit + native NSView child + Bytehost CEF runtime.
//!
//! The probe owns only GUI-thread integration: window creation, scheduler wiring,
//! JSONL evidence and DevTools commands. CEF initialization, per-scope profiles,
//! native child surfaces, target lifecycle and the message pump live in
//! `bytehost-browser-cef::runtime`. Results go to `PROBE_REPORT` (JSONL).

mod multitarget;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytehost_browser_cef::core::{
    BrowserEvent, EventEnvelope, ProfileScope, TabId, TargetId, TargetIdentity,
};
use bytehost_browser_cef::profile::profile_paths;
use bytehost_browser_cef::runtime::{CefRuntime, CefRuntimeConfig, DevToolsResult};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

#[derive(Debug, Clone, Copy)]
enum UserEvent {
    Pump,
}

#[derive(Default)]
struct Report {
    file: Option<std::fs::File>,
}

impl Report {
    fn record(&mut self, kind: &str, payload: serde_json::Value) {
        let line = serde_json::json!({
            "ts_ms": now_ms(),
            "event": kind,
            "data": payload,
        });
        println!("PROBE {line}");
        if let Some(file) = self.file.as_mut() {
            use std::io::Write as _;
            let _ = writeln!(file, "{line}");
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn devtools_succeeded(body: &serde_json::Value) -> bool {
    body.get("result").is_some_and(serde_json::Value::is_object)
        && body.get("error").is_none()
        && body.pointer("/result/exceptionDetails").is_none()
}

type PumpSlot = Arc<Mutex<Option<Instant>>>;

struct App {
    report: Report,
    runtime: Option<CefRuntime>,
    window: Option<Window>,
    proxy: EventLoopProxy<UserEvent>,
    pump: PumpSlot,
    target: Option<TargetIdentity>,
    started: Option<Instant>,
    exiting_at: Option<Instant>,
    next_tick: Option<Instant>,
    probed: bool,
    js: String,
    screenshot_dir: Option<PathBuf>,
    multi: Option<multitarget::MultiTargetProbe>,
    ready_methods: HashSet<String>,
    screenshot_saved: bool,
}

const REQUIRED_CDP_METHODS: &[&str] = &[
    "Page.enable",
    "Network.enable",
    "Runtime.evaluate",
    "Page.getFrameTree",
    "Target.getTargets",
    "Accessibility.getFullAXTree",
    "Page.captureScreenshot",
];

fn checks_complete(
    methods: &HashSet<String>,
    screenshot_saved: bool,
    multi_complete: bool,
) -> bool {
    screenshot_saved
        && multi_complete
        && REQUIRED_CDP_METHODS
            .iter()
            .all(|method| methods.contains(*method))
}

impl App {
    fn probe_complete(&self) -> bool {
        checks_complete(
            &self.ready_methods,
            self.screenshot_saved,
            self.multi.as_ref().is_none_or(|multi| multi.complete()),
        )
    }

    fn exit_after(&self) -> Option<Instant> {
        std::env::var("PROBE_EXIT_AFTER_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .and_then(|ms| self.started.map(|start| start + Duration::from_millis(ms)))
    }

    fn service(&mut self) {
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        runtime.pump();
        let events = runtime.drain_events();
        let results = runtime.drain_devtools_results();
        let dt_events = runtime.drain_devtools_events();
        let mut probe_ready = false;
        for event in events {
            if matches!(
                &event.event,
                BrowserEvent::NavigationReady { is_main: true, .. }
            ) && event.identity.as_ref() == self.target.as_ref()
            {
                probe_ready = true;
            }
            self.report_event(event);
        }
        for result in results {
            self.report_devtools_result(result);
        }
        for event in dt_events {
            if matches!(
                event.method.as_str(),
                "Network.loadingFailed" | "Inspector.targetCrashed" | "Page.loadEventFired"
            ) {
                self.report.record(
                    "devtools_event",
                    serde_json::json!({
                        "method": event.method,
                        "body": event.params.chars().take(2048).collect::<String>(),
                    }),
                );
            }
        }
        let initial_checks_complete =
            checks_complete(&self.ready_methods, self.screenshot_saved, true);
        if let (Some(multi), Some(runtime), Some(window)) =
            (&mut self.multi, &self.runtime, &self.window)
        {
            multi.tick(runtime, window, &mut self.report, initial_checks_complete);
        }
        if probe_ready && !self.probed {
            self.probed = true;
            if let (Some(runtime), Some(target)) = (self.runtime.as_ref(), self.target.as_ref()) {
                send_probe(runtime, &target.target, &self.js);
            }
        }
    }

    fn report_event(&mut self, event: EventEnvelope) {
        let target = event
            .identity
            .as_ref()
            .map(|identity| identity.target.as_str().to_owned());
        match event.event {
            BrowserEvent::TargetCreated { tab } => {
                self.report.record(
                    "target_created",
                    serde_json::json!({ "tab": tab.as_str(), "target": target }),
                );
            }
            BrowserEvent::TargetClosed { tab } => {
                self.report.record(
                    "target_closed",
                    serde_json::json!({ "tab": tab.as_str(), "target": target }),
                );
            }
            BrowserEvent::NavigationStarted { url, is_main } => {
                self.report.record(
                    "load_start",
                    serde_json::json!({ "url": url, "is_main": is_main, "target": target }),
                );
            }
            BrowserEvent::NavigationReady {
                url,
                is_main,
                document,
                http_status,
            } => {
                self.report.record(
                    "load_end",
                    serde_json::json!({
                        "url": url,
                        "is_main": is_main,
                        "http_status": http_status,
                        "document": document.as_str(),
                        "target": target,
                    }),
                );
            }
            BrowserEvent::NavigationFailed {
                url,
                is_main,
                code,
                message,
            } => {
                self.report.record(
                    "load_error",
                    serde_json::json!({
                        "url": url, "is_main": is_main, "code": code, "text": message,
                        "target": target,
                    }),
                );
            }
            BrowserEvent::TitleChanged { title } => {
                self.report.record(
                    "title",
                    serde_json::json!({ "title": title, "target": target }),
                );
            }
            BrowserEvent::UrlChanged { url, is_main } => {
                self.report.record(
                    "address",
                    serde_json::json!({ "url": url, "is_main": is_main, "target": target }),
                );
            }
            BrowserEvent::RendererCrashed => {
                self.report
                    .record("renderer_crashed", serde_json::json!({ "target": target }));
            }
            BrowserEvent::ProviderUnavailable { reason } => {
                self.report.record(
                    "provider_unavailable",
                    serde_json::json!({ "reason": reason }),
                );
            }
            other => {
                self.report.record(
                    "event",
                    serde_json::json!({ "event": format!("{other:?}"), "target": target }),
                );
            }
        }
    }

    fn report_devtools_result(&mut self, result: DevToolsResult) {
        let method = result.method.clone();
        let parsed = serde_json::from_str::<serde_json::Value>(&result.body).ok();
        if let (Some(multi), Some(body)) = (&mut self.multi, &parsed) {
            multi.result(result.id, body, &mut self.report);
        }
        let success = parsed.as_ref().is_some_and(devtools_succeeded);
        if success && let Some(method) = method.as_ref() {
            self.ready_methods.insert(method.clone());
        }
        let failure = parsed.as_ref().and_then(|body| {
            body.get("error")
                .or_else(|| body.pointer("/result/exceptionDetails"))
        });
        self.report.record(
            "devtools_result",
            serde_json::json!({
                "id": result.id,
                "method": method,
                "success": i32::from(success),
                "failure": failure,
                "bytes": result.body.len(),
                "body": if result.body.len() <= 8192
                    || (method.as_deref() == Some("Accessibility.getFullAXTree")
                        && result.body.len() <= 256 * 1024)
                    || (method.as_deref() == Some("Page.getFrameTree")
                        && result.body.len() <= 64 * 1024)
                {
                    Some(result.body.clone())
                } else {
                    None
                },
            }),
        );
        if success
            && method.as_deref() == Some("Page.captureScreenshot")
            && let Some(dir) = self.screenshot_dir.clone()
        {
            self.screenshot_saved |= write_screenshot(&mut self.report, &result.body, &dir);
        }
    }

    fn begin_exit(&mut self, event_loop: &ActiveEventLoop, reason: &str) {
        if self.exiting_at.is_some() {
            return;
        }
        self.report
            .record("exit", serde_json::json!({ "reason": reason }));
        if let (Some(runtime), Some(target)) = (self.runtime.as_ref(), self.target.as_ref()) {
            let _ = runtime.close_target(&target.target);
        }
        self.exiting_at = Some(Instant::now() + Duration::from_millis(400));
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(400),
        ));
    }

    fn shutdown(&mut self) {
        // CloseBrowser on a windowed CEF child asks the host to close the
        // top-level window. Winit defers CloseRequested, so the run loop has
        // already ended when we get here; drop the window inside an explicit
        // autorelease pool so the released CEF child view actually deallocs and
        // CEF delivers WindowDestroyed/OnBeforeClose.
        let window = self.window.take();
        #[cfg(target_os = "macos")]
        objc2::rc::autoreleasepool(|_| drop(window));
        #[cfg(not(target_os = "macos"))]
        drop(window);
        if let Some(runtime) = self.runtime.take() {
            self.report
                .record("shutdown_drain_start", serde_json::json!({}));
            match runtime.shutdown() {
                Ok(report) => self.report.record(
                    "shutdown_complete",
                    serde_json::json!({
                        "remaining_targets": report.remaining_targets,
                        "drain_ms": report.drain_ms,
                        "shutdown_ms": report.shutdown_ms,
                    }),
                ),
                Err(error) => {
                    self.report.record(
                        "shutdown_error",
                        serde_json::json!({
                            "code": error.code(), "message": error.message,
                            "detail": error.detail,
                        }),
                    );
                    // A failed drain intentionally leaves CEF loaded. Do not
                    // unwind through live FFI objects or pretend shutdown passed.
                    std::process::exit(70);
                }
            }
        }
    }
}

fn send_probe(runtime: &CefRuntime, target: &TargetId, js: &str) {
    let _ = runtime.send_devtools(target, "Page.enable", None);
    let _ = runtime.send_devtools(target, "Network.enable", None);
    let evaluate = serde_json::json!({
        "expression": js,
        "returnByValue": true,
        "awaitPromise": true,
    });
    let _ = runtime.send_devtools(target, "Runtime.evaluate", Some(&evaluate));
    let _ = runtime.send_devtools(target, "Page.getFrameTree", None);
    let _ = runtime.send_devtools(target, "Target.getTargets", None);
    let screenshot = serde_json::json!({ "format": "png" });
    let _ = runtime.send_devtools(target, "Page.captureScreenshot", Some(&screenshot));
    let _ = runtime.send_devtools(target, "Accessibility.getFullAXTree", None);
}

fn write_screenshot(report: &mut Report, body: &str, dir: &std::path::Path) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        report.record(
            "screenshot_error",
            serde_json::json!({ "reason": "invalid json" }),
        );
        return false;
    };
    let Some(data) = value
        .get("result")
        .and_then(|result| result.get("data"))
        .and_then(|data| data.as_str())
    else {
        report.record("screenshot_error", serde_json::json!({ "body": value }));
        return false;
    };
    use base64::Engine as _;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        report.record(
            "screenshot_error",
            serde_json::json!({ "reason": "bad base64" }),
        );
        return false;
    };
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(format!("probe-{}.png", now_ms()));
    match std::fs::write(&path, &bytes) {
        Ok(()) => {
            report.record(
                "screenshot",
                serde_json::json!({ "path": path, "bytes": bytes.len() }),
            );
            true
        }
        Err(error) => {
            report.record(
                "screenshot_error",
                serde_json::json!({ "reason": error.to_string() }),
            );
            false
        }
    }
}

fn window_parent_view(window: &Window) -> Result<usize, String> {
    let handle = window
        .window_handle()
        .map_err(|error| format!("window handle: {error}"))?;
    match handle.as_raw() {
        RawWindowHandle::AppKit(appkit) => Ok(appkit.ns_view.as_ptr() as usize),
        other => Err(format!("unexpected raw handle: {other:?}")),
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        self.started = Some(Instant::now());
        self.next_tick = Some(Instant::now() + Duration::from_millis(500));
        let window = match event_loop.create_window(
            Window::default_attributes()
                .with_title("CEF Probe")
                .with_inner_size(LogicalSize::new(1100.0, 800.0)),
        ) {
            Ok(window) => window,
            Err(error) => {
                self.report.record(
                    "fatal",
                    serde_json::json!({ "reason": format!("create window: {error}") }),
                );
                event_loop.exit();
                return;
            }
        };
        let parent = match window_parent_view(&window) {
            Ok(parent) => parent,
            Err(reason) => {
                self.report
                    .record("fatal", serde_json::json!({ "reason": reason }));
                event_loop.exit();
                return;
            }
        };

        let data_root = std::env::var("PROBE_PROFILE")
            .ok()
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("dozer-cef-probe-profile"));
        let _ = std::fs::create_dir_all(&data_root);
        // PROBE_SCOPE=project:<key> exercises a project request context (the
        // Dozer GUI path); the default Global scope keeps older fixtures intact.
        let scope = match std::env::var("PROBE_SCOPE") {
            Ok(value) => match value.strip_prefix("project:") {
                Some(key) => ProfileScope::project(key).expect("PROBE_SCOPE project key"),
                None if value == "global" => ProfileScope::Global,
                None => panic!("invalid PROBE_SCOPE: expected global or project:<key>"),
            },
            Err(_) => ProfileScope::Global,
        };
        let scheduler = {
            let pump = self.pump.clone();
            let proxy = self.proxy.clone();
            Arc::new(move |delay_ms: i64| {
                *pump.lock().expect("pump") =
                    Some(Instant::now() + Duration::from_millis(delay_ms.max(0) as u64));
                let _ = proxy.send_event(UserEvent::Pump);
            })
        };
        let config = CefRuntimeConfig {
            data_root: data_root.clone(),
            framework_dir: std::env::var("PROBE_FRAMEWORK_PATH")
                .ok()
                .map(PathBuf::from),
            helper_path: std::env::var("PROBE_HELPER_PATH").ok().map(PathBuf::from),
            log_file: std::env::var("PROBE_LOG_FILE").ok().map(PathBuf::from),
            no_sandbox: std::env::var("PROBE_NO_SANDBOX").is_ok(),
            persist_session_cookies: true,
            user_agent: None,
            scheduler,
            navigation_policy: None,
        };
        let mut runtime = match CefRuntime::initialize(config) {
            Ok(runtime) => runtime,
            Err(error) => {
                self.report.record(
                    "fatal",
                    serde_json::json!({ "reason": format!("CEF initialize: {error}") }),
                );
                event_loop.exit();
                return;
            }
        };
        let profile = profile_paths(&data_root, &scope).root;
        self.report.record(
            "initialize",
            serde_json::json!({
                "ok": 1,
                "provider": runtime.provider_version().as_str(),
                "session": runtime.session().as_str(),
                "profile": profile,
                "scope": scope.storage_segment(),
                "sandbox": std::env::var("PROBE_NO_SANDBOX").is_err(),
                "keychain_mode": if std::env::args().any(|arg| arg == "--use-mock-keychain") { "mock" } else { "system" },
                "external_message_pump": 1,
            }),
        );

        let url = std::env::var("PROBE_URL").unwrap_or_else(|_| "about:blank".into());
        let tab = TabId::new("tab-1").expect("tab id");
        match runtime.create_target(parent, scope, tab, &url) {
            Ok(target) => {
                self.report.record(
                    "create_target",
                    serde_json::json!({
                        "ok": 1,
                        "target": target.identity.target.as_str(),
                        "generation": target.identity.generation.get(),
                        "url": url,
                    }),
                );
                self.target = Some(target.identity);
            }
            Err(error) => {
                self.report.record(
                    "fatal",
                    serde_json::json!({ "reason": format!("create target: {error}") }),
                );
                // Initialization succeeded: retain ownership so main's common
                // shutdown path runs even when target creation was rejected.
                self.runtime = Some(runtime);
                self.window = Some(window);
                event_loop.exit();
                return;
            }
        }
        self.runtime = Some(runtime);
        self.window = Some(window);
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(100),
        ));
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if window.id() != window_id {
            return;
        }
        match event {
            WindowEvent::CloseRequested => self.begin_exit(event_loop, "close_requested"),
            WindowEvent::Resized(_) => {
                if let (Some(runtime), Some(target)) = (self.runtime.as_ref(), self.target.as_ref())
                {
                    let _ = runtime.resize(target);
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: UserEvent) {
        self.service();
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(100),
        ));
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let deadline = *self.pump.lock().expect("pump");
        if let Some(at) = deadline
            && now >= at
        {
            *self.pump.lock().expect("pump") = None;
            self.service();
        }

        if let Some(at) = self.next_tick
            && now >= at
        {
            self.next_tick = Some(now + Duration::from_millis(500));
            self.service();
        }

        if self.exiting_at.is_none()
            && std::env::var_os("PROBE_FINISH_ON_READY").is_some()
            && self.probe_complete()
        {
            self.begin_exit(event_loop, "checks_complete");
        }
        if self.exiting_at.is_none()
            && let Some(at) = self.exit_after()
            && now >= at
        {
            self.begin_exit(event_loop, "PROBE_EXIT_AFTER_MS");
        }
        if let Some(at) = self.exiting_at
            && now >= at
        {
            event_loop.exit();
            return;
        }

        let mut wake = *self.pump.lock().expect("pump");
        for candidate in [self.exiting_at, self.exit_after(), self.next_tick]
            .into_iter()
            .flatten()
        {
            wake = Some(wake.map_or(candidate, |current| current.min(candidate)));
        }
        if let Some(at) = wake {
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                at.max(now + Duration::from_millis(1)),
            ));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

fn main() {
    let report_file = std::env::var("PROBE_REPORT")
        .ok()
        .map(PathBuf::from)
        .and_then(|path| {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::File::create(path).ok()
        });
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            eprintln!("PROBE fatal: winit event loop: {error}");
            std::process::exit(4);
        }
    };
    let proxy = event_loop.create_proxy();
    let mut app = App {
        report: Report { file: report_file },
        runtime: None,
        window: None,
        proxy,
        pump: Arc::new(Mutex::new(None)),
        target: None,
        started: None,
        exiting_at: None,
        next_tick: None,
        probed: false,
        js: std::env::var("PROBE_JS").unwrap_or_else(|_| {
            if let Ok(path) = std::env::var("PROBE_JS_FILE") {
                return std::fs::read_to_string(path).expect("PROBE_JS_FILE");
            }
            "JSON.stringify({title:document.title,url:location.href,cookie:document.cookie,ls:Object.keys(localStorage),body:(document.body&&document.body.innerText||'').slice(0,400)})".into()
        }),
        screenshot_dir: std::env::var("PROBE_SCREENSHOT_DIR").ok().map(PathBuf::from),
        multi: std::env::var_os("PROBE_MULTI_TARGET").map(|_| multitarget::MultiTargetProbe::new()),
        ready_methods: HashSet::new(),
        screenshot_saved: false,
    };
    if let Err(error) = event_loop.run_app(&mut app) {
        eprintln!("PROBE fatal: winit run: {error}");
    }
    app.shutdown();
}

#[cfg(test)]
mod evidence_tests {
    use super::{REQUIRED_CDP_METHODS, checks_complete, devtools_succeeded};
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn completion_waits_for_screenshot_all_methods_and_child_close_checks() {
        let methods: HashSet<String> = REQUIRED_CDP_METHODS
            .iter()
            .map(|method| (*method).into())
            .collect();
        assert!(checks_complete(&methods, true, true));
        assert!(!checks_complete(&methods, false, true));
        assert!(!checks_complete(&methods, true, false));
        for method in REQUIRED_CDP_METHODS {
            let mut missing = methods.clone();
            missing.remove(*method);
            assert!(!checks_complete(&missing, true, true));
        }
    }

    #[test]
    fn cdp_result_is_not_success_when_protocol_or_script_failed() {
        for body in [
            json!({"id": 1, "error": {"code": -32000, "message": "failed"}}),
            json!({"id": 1, "result": {"exceptionDetails": {"text": "ReferenceError"}}}),
            json!({"id": 1}),
            json!({"id": 1, "result": null}),
        ] {
            assert!(!devtools_succeeded(&body));
        }
    }

    #[test]
    fn successful_response_does_not_confuse_page_data_with_protocol_error() {
        assert!(devtools_succeeded(&json!({"id": 1, "result": {}})));
        assert!(devtools_succeeded(&json!({"id": 1, "result": {
            "result": {"type": "string", "value": "error"}
        }})));
    }
}
