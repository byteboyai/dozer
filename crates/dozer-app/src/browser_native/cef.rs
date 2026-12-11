//! CEF-backed browser panel adapter (`--features cef-browser`).
//!
//! Owns only host policy: tab→target mapping, scope choice, geometry, visibility,
//! focus and identity-preserving GUI events. CEF lifecycle lives in
//! `bytehost-browser-cef::runtime`; no engine handle escapes this module.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytehost_browser_cef::core::{
    BrowserEvent, EventEnvelope, ProfileScope, TabId, TargetIdentity,
};
use bytehost_browser_cef::runtime::{CefRuntime, CefRuntimeConfig, DevToolsEvent, PendingDialog};
use dozer_core::browser_use;
use winit::event_loop::EventLoopProxy;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use super::{ClearReceipt, Context, pending_wipe};
use crate::app::Message;
use crate::extensions::browser;
use crate::preview::WebviewSpec;

mod crash;
mod opener;
mod timed;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TargetKey {
    context: Context,
    tab: usize,
}

/// Bounded diagnostic history per target. Queries paginate over this ring.
const DIAGNOSTICS_CAP: usize = 256;
const DIAGNOSTICS_MESSAGE_CAP: usize = 4_000;
const DIAGNOSTICS_URL_CAP: usize = 2_048;
const NETWORK_REQUEST_CAP: usize = 512;

struct DiagnosticEntry {
    at_ms: u64,
    kind: &'static str,
    message: String,
    url: Option<String>,
    detail: Option<String>,
    /// Request records only; see [`browser_use::v2::DiagnosticV2`].
    status: Option<u16>,
    duration_ms: Option<u64>,
    resource_type: Option<String>,
}

impl DiagnosticEntry {
    fn new(at_ms: u64, kind: &'static str, message: String) -> Self {
        Self {
            at_ms,
            kind,
            message,
            url: None,
            detail: None,
            status: None,
            duration_ms: None,
            resource_type: None,
        }
    }
}

/// A successful request at least this slow is worth a ring slot.
const SLOW_REQUEST_MS: u64 = 1_000;
/// One console call can be reported through two CDP channels a few ms apart.
const CONSOLE_DEDUPE_WINDOW_MS: u64 = 250;
const CONSOLE_RECENT_CAP: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConsoleChannel {
    Runtime,
    Log,
}

struct RecentConsole {
    at_ms: u64,
    text: String,
    channel: ConsoleChannel,
}

/// What `Network.*` events tell about one request, enough to summarise it when
/// it ends. Never headers, bodies or cookies.
#[derive(Default)]
struct RequestMeta {
    resource_type: Option<String>,
    /// CDP monotonic seconds of the request start.
    started: Option<f64>,
    status: Option<u16>,
    status_text: Option<String>,
    /// Already summarised (an error status is recorded at the response, see `ingest`): the
    /// `at_ms` of that entry, so a later `loadingFinished` can refine its duration.
    recorded: Option<u64>,
}

#[derive(Default)]
struct DiagnosticsBuffer {
    entries: VecDeque<DiagnosticEntry>,
    dropped: u64,
    requests_total: u64,
    /// requestId -> (url, method); only used to label request records.
    requests: HashMap<String, (String, String)>,
    request_meta: HashMap<String, RequestMeta>,
    request_order: VecDeque<String>,
    recent_console: VecDeque<RecentConsole>,
}

impl DiagnosticsBuffer {
    fn push(&mut self, entry: DiagnosticEntry) {
        if self.entries.len() >= DIAGNOSTICS_CAP {
            self.entries.pop_front();
            self.dropped += 1;
        }
        self.entries.push_back(entry);
    }

    fn remember_request(&mut self, id: &str, url: String, method: String) {
        if self.requests.contains_key(id) {
            // Redirects reuse the id; keep the latest url/method in place.
            self.requests.insert(id.to_owned(), (url, method));
            return;
        }
        self.requests_total += 1;
        while self.requests.len() >= NETWORK_REQUEST_CAP {
            match self.request_order.pop_front() {
                Some(old) => {
                    self.requests.remove(&old);
                    self.request_meta.remove(&old);
                }
                None => break,
            }
        }
        self.requests.insert(id.to_owned(), (url, method));
        self.request_order.push_back(id.to_owned());
    }

    fn request(&self, id: &str) -> Option<(String, String)> {
        self.requests.get(id).cloned()
    }

    /// Record a console message from either CDP channel. One console call can
    /// arrive through both `Runtime.consoleAPICalled` and `Log.entryAdded`; the
    /// second report of the same text from the *other* channel within a few
    /// milliseconds is the echo and is dropped. Two reports from the same
    /// channel are two real calls and both count.
    fn push_console(&mut self, entry: DiagnosticEntry, channel: ConsoleChannel) {
        let text = entry
            .message
            .split_once("] ")
            .map_or(entry.message.as_str(), |(_, text)| text)
            .to_owned();
        let now = entry.at_ms;
        self.recent_console
            .retain(|recent| now.saturating_sub(recent.at_ms) <= CONSOLE_DEDUPE_WINDOW_MS);
        if let Some(index) = self
            .recent_console
            .iter()
            .position(|recent| recent.channel != channel && recent.text == text)
        {
            self.recent_console.remove(index);
            return;
        }
        if self.recent_console.len() >= CONSOLE_RECENT_CAP {
            self.recent_console.pop_front();
        }
        self.recent_console.push_back(RecentConsole {
            at_ms: now,
            text,
            channel,
        });
        self.push(entry);
    }

    /// A request ended (`loadingFinished`/`loadingFailed`): summarise it.
    fn finish_request(
        &mut self,
        id: &str,
        end_ts: Option<f64>,
        failure: Option<String>,
        at_ms: u64,
    ) {
        let Some((url, method)) = self.request(id) else {
            return;
        };
        if let Some(recorded_at) = self.request_meta.get(id).and_then(|meta| meta.recorded) {
            // Recorded when the response arrived (time to response); the total is better.
            if let (Some(start), Some(end)) = (
                self.request_meta.get(id).and_then(|meta| meta.started),
                end_ts,
            ) && end >= start
                && let Some(entry) = self.entries.iter_mut().rev().find(|entry| {
                    entry.at_ms == recorded_at
                        && entry.kind == "request_failed"
                        && entry.url.as_deref() == Some(url.as_str())
                })
            {
                entry.duration_ms = Some(((end - start) * 1000.0).round() as u64);
            }
            return;
        }
        let meta = self.request_meta.get(id);
        let duration_ms = match (meta.and_then(|meta| meta.started), end_ts) {
            (Some(start), Some(end)) if end >= start => {
                Some(((end - start) * 1000.0).round() as u64)
            }
            _ => None,
        };
        let status = meta.and_then(|meta| meta.status);
        let resource_type = meta.and_then(|meta| meta.resource_type.clone());
        let (kind, message) = match failure {
            Some(message) => ("request_failed", message),
            None => match status {
                Some(status) if status >= 400 => {
                    let text = meta
                        .and_then(|meta| meta.status_text.as_deref())
                        .filter(|text| !text.is_empty());
                    let message = match text {
                        Some(text) => format!("HTTP {status} {text}"),
                        None => format!("HTTP {status}"),
                    };
                    ("request_failed", message)
                }
                _ if duration_ms.is_some_and(|ms| ms >= SLOW_REQUEST_MS) => (
                    "request_slow",
                    format!("slow response ({} ms)", duration_ms.unwrap_or_default()),
                ),
                // A fast success is the normal case: not worth a ring slot.
                _ => return,
            },
        };
        let mut entry = DiagnosticEntry::new(
            at_ms,
            kind,
            truncate_chars(message, DIAGNOSTICS_MESSAGE_CAP),
        );
        entry.url = Some(url);
        entry.detail = Some(method);
        entry.status = status;
        entry.duration_ms = duration_ms;
        entry.resource_type = resource_type;
        self.push(entry);
    }

    /// Fold one CDP event into the ring. Only the fields needed for diagnosis are
    /// read: request/response headers, cookies and bodies are never looked at.
    fn ingest(&mut self, method: &str, params: &serde_json::Value, at_ms: u64) {
        match method {
            "Runtime.consoleAPICalled" => {
                let level = params
                    .get("type")
                    .and_then(|value| value.as_str())
                    .unwrap_or("log");
                let text = console_text(params);
                if text.is_empty() {
                    return;
                }
                let frame = params
                    .get("stackTrace")
                    .and_then(|value| value.get("callFrames"))
                    .and_then(|value| value.as_array())
                    .and_then(|frames| frames.first());
                let mut entry = DiagnosticEntry::new(
                    at_ms,
                    "console",
                    truncate_chars(format!("[{level}] {text}"), DIAGNOSTICS_MESSAGE_CAP),
                );
                entry.url = frame
                    .and_then(|frame| frame.get("url"))
                    .and_then(|value| value.as_str())
                    .filter(|url| !url.is_empty())
                    .map(redact_url);
                entry.detail = frame
                    .and_then(|frame| frame.get("lineNumber"))
                    .and_then(|value| value.as_u64())
                    .map(|line| format!("line {}", line + 1));
                self.push_console(entry, ConsoleChannel::Runtime);
            }
            "Runtime.exceptionThrown" => {
                let details = params.get("exceptionDetails");
                let message = details
                    .and_then(|details| details.get("exception"))
                    .and_then(|exception| exception.get("description"))
                    .and_then(|value| value.as_str())
                    .or_else(|| {
                        details
                            .and_then(|details| details.get("text"))
                            .and_then(|value| value.as_str())
                    })
                    .unwrap_or("page error");
                let mut entry = DiagnosticEntry::new(
                    at_ms,
                    "page_error",
                    truncate_chars(message.to_owned(), DIAGNOSTICS_MESSAGE_CAP),
                );
                entry.url = details
                    .and_then(|details| details.get("url"))
                    .and_then(|value| value.as_str())
                    .filter(|url| !url.is_empty())
                    .map(redact_url);
                entry.detail = details
                    .and_then(|details| details.get("lineNumber"))
                    .and_then(|value| value.as_u64())
                    .map(|line| format!("line {}", line + 1));
                self.push(entry);
            }
            "Log.entryAdded" => {
                let entry = params.get("entry");
                let text = entry
                    .and_then(|entry| entry.get("text"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                if text.is_empty() {
                    return;
                }
                let level = entry
                    .and_then(|entry| entry.get("level"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("info");
                let source = entry
                    .and_then(|entry| entry.get("source"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("log");
                let line = entry
                    .and_then(|entry| entry.get("lineNumber"))
                    .and_then(|value| value.as_u64());
                let mut diagnostic = DiagnosticEntry::new(
                    at_ms,
                    "console",
                    truncate_chars(format!("[{level}] {text}"), DIAGNOSTICS_MESSAGE_CAP),
                );
                diagnostic.url = entry
                    .and_then(|entry| entry.get("url"))
                    .and_then(|value| value.as_str())
                    .filter(|url| !url.is_empty())
                    .map(redact_url);
                diagnostic.detail = Some(match line {
                    Some(line) => format!("source={source} line {line}"),
                    None => format!("source={source}"),
                });
                self.push_console(diagnostic, ConsoleChannel::Log);
            }
            "Network.requestWillBeSent" => {
                let Some(id) = params.get("requestId").and_then(|value| value.as_str()) else {
                    return;
                };
                let request = params.get("request");
                let url = request
                    .and_then(|request| request.get("url"))
                    .and_then(|value| value.as_str())
                    .map(redact_url)
                    .unwrap_or_default();
                let method = request
                    .and_then(|request| request.get("method"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("GET")
                    .to_owned();
                self.remember_request(id, url, method);
                // A redirect reuses the id: the new hop starts a fresh record.
                self.request_meta.insert(
                    id.to_owned(),
                    RequestMeta {
                        resource_type: params
                            .get("type")
                            .and_then(|value| value.as_str())
                            .map(str::to_owned),
                        started: params.get("timestamp").and_then(|value| value.as_f64()),
                        ..RequestMeta::default()
                    },
                );
            }
            "Network.responseReceived" => {
                let Some(id) = params.get("requestId").and_then(|value| value.as_str()) else {
                    return;
                };
                let Some(meta) = self.request_meta.get_mut(id) else {
                    return;
                };
                let response = params.get("response");
                meta.status = response
                    .and_then(|response| response.get("status"))
                    .and_then(|value| value.as_u64())
                    .and_then(|status| u16::try_from(status).ok());
                meta.status_text = response
                    .and_then(|response| response.get("statusText"))
                    .and_then(|value| value.as_str())
                    .map(|text| truncate_chars(text.to_owned(), 80));
                if meta.resource_type.is_none() {
                    meta.resource_type = params
                        .get("type")
                        .and_then(|value| value.as_str())
                        .map(str::to_owned);
                }
                // An error status is known now. `loadingFinished` only arrives once the page
                // consumed the body, so a `fetch()` whose Response is dropped would otherwise
                // never show up.
                if meta.status.is_some_and(|status| status >= 400) {
                    let end = params.get("timestamp").and_then(|value| value.as_f64());
                    self.finish_request(id, end, None, at_ms);
                    if let Some(meta) = self.request_meta.get_mut(id) {
                        meta.recorded = Some(at_ms);
                    }
                }
            }
            "Network.loadingFinished" => {
                let Some(id) = params.get("requestId").and_then(|value| value.as_str()) else {
                    return;
                };
                let end = params.get("timestamp").and_then(|value| value.as_f64());
                self.finish_request(id, end, None, at_ms);
            }
            "Network.loadingFailed" => {
                let Some(id) = params.get("requestId").and_then(|value| value.as_str()) else {
                    return;
                };
                let error = params
                    .get("errorText")
                    .and_then(|value| value.as_str())
                    .unwrap_or("request failed");
                let message = match params.get("blockedReason").and_then(|value| value.as_str()) {
                    Some(reason) => format!("{error} ({reason})"),
                    None => error.to_owned(),
                };
                let end = params.get("timestamp").and_then(|value| value.as_f64());
                self.finish_request(id, end, Some(message), at_ms);
            }
            _ => {}
        }
    }
}

/// Entries matching `filter` inside `[since_ms, until_ms)`, newest first.
/// `network` covers both request kinds; `request_failed` only failures.
fn select_entries<'a>(
    entries: &'a VecDeque<DiagnosticEntry>,
    filter: Option<&str>,
    since_ms: Option<u64>,
    until_ms: Option<u64>,
) -> Vec<&'a DiagnosticEntry> {
    let mut matching: Vec<&DiagnosticEntry> = entries
        .iter()
        .filter(|entry| match filter {
            Some("console") => entry.kind == "console",
            Some("page_error") => entry.kind == "page_error",
            Some("request_failed") => entry.kind == "request_failed",
            Some("request_slow") => entry.kind == "request_slow",
            Some("network") => entry.kind.starts_with("request_"),
            _ => true,
        })
        .filter(|entry| since_ms.is_none_or(|since| entry.at_ms >= since))
        .filter(|entry| until_ms.is_none_or(|until| entry.at_ms < until))
        .collect();
    matching.reverse(); // newest first
    matching
}

const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "token",
    "access_token",
    "id_token",
    "refresh_token",
    "auth",
    "authorization",
    "code",
    "session",
    "sessionid",
    "session_id",
    "password",
    "passwd",
    "secret",
    "key",
    "api_key",
    "apikey",
    "sig",
    "signature",
    "credential",
    "credentials",
    "jwt",
];

fn is_sensitive_query_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    SENSITIVE_QUERY_KEYS
        .iter()
        .any(|candidate| key == *candidate)
}

fn truncate_chars(mut text: String, cap: usize) -> String {
    if text.chars().count() <= cap {
        return text;
    }
    let cut = text
        .char_indices()
        .nth(cap)
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    text.truncate(cut);
    text.push('…');
    text
}

/// Strip userinfo, the fragment, and credential-bearing query values before a
/// URL enters the diagnostic ring. Bodies/headers are never read at all.
fn redact_url(raw: &str) -> String {
    let mut text = raw.trim().to_owned();
    if let Some((head, _)) = text.split_once('#') {
        text = head.to_owned();
    }
    let (base, query) = match text.split_once('?') {
        Some((base, query)) => (base.to_owned(), Some(query.to_owned())),
        None => (text, None),
    };
    let base = match base.split_once("://") {
        Some((scheme, rest)) => match rest.split_once('@') {
            Some((_, host)) => format!("{scheme}://{host}"),
            None => base,
        },
        None => base,
    };
    let mut out = base;
    if let Some(query) = query {
        let redacted: Vec<String> = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((key, _)) if is_sensitive_query_key(key) => format!("{key}=redacted"),
                _ => pair.to_owned(),
            })
            .collect();
        out.push('?');
        out.push_str(&redacted.join("&"));
    }
    truncate_chars(out, DIAGNOSTICS_URL_CAP)
}

fn console_text(params: &serde_json::Value) -> String {
    let mut parts = Vec::new();
    if let Some(args) = params.get("args").and_then(|args| args.as_array()) {
        for arg in args {
            let text = arg
                .get("value")
                .map(|value| match value {
                    serde_json::Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .or_else(|| {
                    arg.get("description")
                        .and_then(|value| value.as_str())
                        .map(str::to_owned)
                })
                .or_else(|| {
                    arg.get("unserializableValue")
                        .and_then(|value| value.as_str())
                        .map(str::to_owned)
                })
                .or_else(|| {
                    arg.get("type")
                        .and_then(|value| value.as_str())
                        .map(|kind| format!("[{kind}]"))
                })
                .unwrap_or_default();
            parts.push(text);
        }
    }
    truncate_chars(parts.join(" "), DIAGNOSTICS_MESSAGE_CAP)
}

/// GUI message retains the owner and complete engine identity until consumption.
#[derive(Debug, Clone)]
pub struct CefPageEvent {
    pub context: Context,
    pub tab: usize,
    pub identity: TargetIdentity,
    pub page: CefPageUpdate,
}

#[derive(Debug, Clone)]
pub enum CefPageUpdate {
    Title(String),
    Navigated(String),
}

struct CreationFailure {
    url: String,
    message: String,
    retry_at: Option<Instant>,
}

impl CreationFailure {
    fn blocks(&self, url: &str, now: Instant) -> bool {
        self.url == url && self.retry_at.is_none_or(|deadline| now < deadline)
    }
}

struct PendingObservation {
    command: browser_use::BrowserCommand,
    identity: TargetIdentity,
    deadline: Instant,
}

/// A v2 observation waiting for its page payload.
struct PendingV2Observe {
    command: browser_use::BrowserCommand,
    identity: TargetIdentity,
    key: TargetKey,
    document_id: String,
    snapshot_id: String,
    deadline: Instant,
}

/// A decoded v2 observation waiting for its host-side AX tree.
struct PendingV2Ax {
    command: browser_use::BrowserCommand,
    key: TargetKey,
    observation: browser_use::v2::ObservationV2,
    deadline: Instant,
}

/// Drop the native observations waiting on `key`, returning the DevTools id to
/// cancel and the failure to report for each.
fn end_native_observations(
    pending: &mut HashMap<i32, PendingNativeObserve>,
    key: TargetKey,
) -> Vec<(i32, browser_use::v2::BrowserResultV2)> {
    let ids: Vec<i32> = pending
        .iter()
        .filter(|(_, pending)| pending.key == key)
        .map(|(id, _)| *id)
        .collect();
    ids.into_iter()
        .filter_map(|id| pending.remove(&id).map(|pending| (id, pending)))
        .map(|(id, pending)| {
            let result = browser_use::v2::BrowserResultV2::failure(
                &pending.request,
                browser_use::v2::OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(
                    browser_use::v2::ErrorClassV2::TargetUnavailable,
                    "The tab closed or crashed before the observation completed",
                ),
            );
            (id, result)
        })
        .collect()
}

/// Native v2 observe waiting for its page payload.
struct PendingNativeObserve {
    request: browser_use::v2::BrowserRequestV2,
    identity: TargetIdentity,
    key: TargetKey,
    document_id: String,
    snapshot_id: String,
    target: browser_use::v2::TargetRef,
    deadline: Instant,
}

#[derive(Clone)]
enum NativeInputAction {
    Click {
        click_count: u8,
        button: String,
        /// CDP modifier bits, see [`browser_use::v2::modifier_mask`].
        modifiers: u8,
    },
    Hover,
    Fill(String),
    Type {
        text: String,
        submit: bool,
    },
    PressKey(String),
    Check(bool),
    Select(Vec<String>),
    Scroll {
        delta_x: i32,
        delta_y: i32,
    },
}

/// Native v2 click/fill waiting for its locator reply.
struct PendingNativeInput {
    request: browser_use::v2::BrowserRequestV2,
    identity: TargetIdentity,
    key: TargetKey,
    target: browser_use::v2::TargetRef,
    document_id: String,
    action: NativeInputAction,
    deadline: Instant,
    offset_x: f64,
    offset_y: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UploadStage {
    Locate,
    SetFiles,
}

/// Native v2 process-backed download? Not here; see upload below.
#[derive(Clone)]
struct FrameNode {
    id: String,
    parent_id: Option<String>,
    depth: u32,
    url: String,
    origin: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FramesAwait {
    Tree,
    World,
    Owner,
    Box,
    Evaluate,
}

/// Native v2 frame tree walk, including cross-origin frames (isolated worlds).
#[derive(Clone)]
struct CdpChildSession {
    frame_id: String,
    session_id: String,
    url: String,
}

struct PendingNativeFrames {
    request: browser_use::v2::BrowserRequestV2,
    identity: TargetIdentity,
    key: TargetKey,
    target: browser_use::v2::TargetRef,
    deadline: Instant,
    frames: Vec<FrameNode>,
    index: usize,
    results: Vec<browser_use::v2::FrameV2>,
    await_stage: FramesAwait,
    context_id: Option<i64>,
    offset: Option<browser_use::v2::PointV2>,
    oopif: bool,
}

const FRAME_OBSERVE_SCRIPT: &str = r#"(function () {
  var MAX = 80;
  var roleOf = function (el) {
    var named = el.getAttribute('role');
    if (named) return named;
    var tag = el.tagName;
    if (tag === 'BUTTON') return 'button';
    if (tag === 'A') return 'link';
    if (tag === 'SELECT') return 'combobox';
    if (tag === 'TEXTAREA') return 'textbox';
    if (tag === 'INPUT') {
      if (el.type === 'checkbox') return 'checkbox';
      if (el.type === 'radio') return 'radio';
      if (el.type === 'file') return 'file';
      return 'textbox';
    }
    if (tag === 'H1' || tag === 'H2' || tag === 'H3') return 'heading';
    return 'generic';
  };
  var nameOf = function (el) {
    var value = el.getAttribute('aria-label') || el.getAttribute('title') ||
      el.innerText || el.value || '';
    return String(value).replace(/\s+/g, ' ').trim().slice(0, 120);
  };
  var visible = function (el) {
    var rect = el.getBoundingClientRect();
    var style = getComputedStyle(el);
    return rect.width > 1 && rect.height > 1 && style.display !== 'none' &&
      style.visibility !== 'hidden' && Number(style.opacity || 1) > 0;
  };
  var elements = [];
  var all = document.querySelectorAll(
    'a,button,input,select,textarea,[role],[contenteditable="true"]');
  for (var i = 0; i < all.length && elements.length < MAX; i += 1) {
    var el = all[i];
    if (!visible(el)) continue;
    var rect = el.getBoundingClientRect();
    elements.push({
      role: roleOf(el),
      name: nameOf(el),
      tag: el.tagName.toLowerCase(),
      x: rect.x,
      y: rect.y,
      width: rect.width,
      height: rect.height,
      visible: true,
      enabled: !el.disabled,
      editable: el.isContentEditable || el.tagName === 'INPUT' || el.tagName === 'TEXTAREA'
    });
  }
  return {
    title: document.title || '',
    url: location.href,
    origin: location.origin,
    text: (document.body ? document.body.innerText : '').slice(0, 4000),
    elements: elements,
    viewport: {
      width: window.innerWidth,
      height: window.innerHeight,
      scroll_x: Math.round(window.scrollX),
      scroll_y: Math.round(window.scrollY)
    }
  };
})()"#;

fn collect_frames(
    tree: &serde_json::Value,
    parent: Option<&str>,
    depth: u32,
    out: &mut Vec<FrameNode>,
) {
    let Some(frame) = tree.get("frame") else {
        return;
    };
    let Some(id) = frame.get("id").and_then(|value| value.as_str()) else {
        return;
    };
    out.push(FrameNode {
        id: id.to_owned(),
        parent_id: parent.map(str::to_owned),
        depth,
        url: frame
            .get("url")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned(),
        origin: frame
            .get("securityOrigin")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned(),
    });
    if let Some(children) = tree.get("childFrames").and_then(|value| value.as_array()) {
        for child in children {
            collect_frames(child, Some(id), depth + 1, out);
        }
    }
}

fn frame_depth(parents: Option<&HashMap<String, String>>, parent: Option<&str>) -> u32 {
    let Some(mut current) = parent.map(str::to_owned) else {
        return 0;
    };
    let mut depth = 1;
    let mut guard = 0;
    while let Some(parents) = parents {
        match parents.get(&current) {
            Some(next) if !next.is_empty() => {
                depth += 1;
                current = next.clone();
            }
            _ => break,
        }
        guard += 1;
        if guard > 32 {
            break;
        }
    }
    depth
}

/// Native v2 upload: resolve the file input, then hand it the validated paths.
struct PendingNativeUpload {
    request: browser_use::v2::BrowserRequestV2,
    identity: TargetIdentity,
    key: TargetKey,
    target: browser_use::v2::TargetRef,
    document_id: String,
    files: Vec<String>,
    stage: UploadStage,
    deadline: Instant,
}

/// Native v2 observe waiting for its AX tree.
struct PendingNativeAx {
    request: browser_use::v2::BrowserRequestV2,
    key: TargetKey,
    target: browser_use::v2::TargetRef,
    document_id: String,
    observation: browser_use::v2::ObservationV2,
    deadline: Instant,
}

/// Native v2 capture waiting for its `Page.captureScreenshot` reply.
///
/// A capture is a read: unlike [`PendingNativeInput`] it is never cancelled by a
/// user takeover, and completing one must not clear the re-observe requirement
/// because it yields no refs the agent could act on.
struct PendingNativeCapture {
    request: browser_use::v2::BrowserRequestV2,
    identity: TargetIdentity,
    key: TargetKey,
    target: browser_use::v2::TargetRef,
    document_id: String,
    kind: browser_use::v2::CaptureKindV2,
    format: browser_use::v2::CaptureFormatV2,
    /// `LimitsV2::screenshot_bytes`, already clamped at dispatch.
    limit: usize,
    deadline: Instant,
}

/// A full-page capture waiting for `Page.getLayoutMetrics`: the page size decides
/// whether the engine can render it at all, see [`browser_use::capture::check_full_page_pixels`].
struct PendingCaptureProbe {
    request: browser_use::v2::BrowserRequestV2,
    identity: TargetIdentity,
    key: TargetKey,
    document_id: String,
    kind: browser_use::v2::CaptureKindV2,
    format: browser_use::v2::CaptureFormatV2,
    quality: Option<u8>,
    deadline: Instant,
}

/// Element capture waiting for the locator reply (rect) before the engine shot.
struct PendingNativeElementCapture {
    request: browser_use::v2::BrowserRequestV2,
    identity: TargetIdentity,
    key: TargetKey,
    target: browser_use::v2::TargetRef,
    document_id: String,
    format: browser_use::v2::CaptureFormatV2,
    quality: Option<u8>,
    offset_x: f64,
    offset_y: f64,
    deadline: Instant,
}

/// A click/fill/scroll command waiting for its resolve/validate reply.
struct PendingInput {
    command: browser_use::BrowserCommand,
    identity: TargetIdentity,
    deadline: Instant,
}

/// Control-ownership change for one browser tab, forwarded to the panel UI.
#[derive(Debug, Clone)]
pub struct CefTakeoverEvent {
    pub context: Context,
    pub tab: usize,
    pub state: browser_use::takeover::TakeoverState,
}

/// Conservative auth-challenge probe: existence/visibility only, never values.
/// Password fields and well-known CAPTCHA/Turnstile containers mark the page
/// as needing the person. Injected user scripts are not involved.
const AUTH_PROBE_SCRIPT: &str = r#"(function () {
  var visible = function (el) {
    if (!el) return false;
    var r = el.getBoundingClientRect();
    var s = getComputedStyle(el);
    return r.width > 2 && r.height > 2 && s.display !== 'none' &&
      s.visibility !== 'hidden' && Number(s.opacity || 1) > 0;
  };
  var password = document.querySelector('input[type="password"]');
  if (visible(password)) return { auth: 'password' };
  var nodes = document.querySelectorAll(
    'iframe[src*="recaptcha"],iframe[src*="hcaptcha"],iframe[src*="turnstile"],' +
    'iframe[src*="challenges.cloudflare.com"],.g-recaptcha,.h-captcha,.cf-turnstile,' +
    '[id*="captcha"],[class*="captcha"]'
  );
  for (var i = 0; i < nodes.length; i += 1) {
    if (visible(nodes[i])) return { auth: 'captcha' };
  }
  return null;
})()"#;

/// `net::ERR_CERT_*` (-200..=-219). The interstitial offers "proceed anyway", a security
/// decision that belongs to the person, so the target waits for them instead of the agent.
fn is_certificate_error(code: i32) -> bool {
    (-219..=-200).contains(&code)
}

/// Whether the page that just became ready is the interstitial of the navigation that failed
/// with a certificate error (it keeps the target waiting); any other page ends the wait.
fn cert_hold_applies(held_url: Option<&String>, ready_url: &str) -> bool {
    held_url.is_some_and(|held| held == ready_url)
}

/// A new main-frame navigation means the certificate interstitial was left: the person
/// chose "Proceed" (which loads the very URL that failed, so comparing URLs cannot tell)
/// or went elsewhere. If the page fails the same way again, the failure re-arms the hold.
fn release_cert_hold(
    holds: &mut HashMap<TargetKey, String>,
    challenges: &mut HashMap<TargetKey, String>,
    key: TargetKey,
    url: &str,
    is_main: bool,
) {
    if !is_main || url.starts_with("chrome-error:") || holds.remove(&key).is_none() {
        return;
    }
    if challenges
        .get(&key)
        .is_some_and(|reason| reason == "certificate_error")
    {
        challenges.remove(&key);
    }
}

/// Real user input observed by the AppKit event monitor. Provider input via
/// CDP never becomes an NSEvent, so agent events cannot bump these counters.
#[derive(Default)]
struct UserInputSignal {
    parent: usize,
    views: Vec<(usize, TargetKey)>,
    /// Pages the person cannot see; a key must never reach one.
    unseen: Vec<usize>,
    seq: HashMap<TargetKey, u64>,
}

#[cfg(target_os = "macos")]
type EventMonitor = objc2::rc::Retained<objc2::runtime::AnyObject>;
#[cfg(not(target_os = "macos"))]
type EventMonitor = std::convert::Infallible;

/// Why a navigation could not reach the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavigateNowError {
    /// The panel is not on screen, so the tab has no live target.
    NotOnScreen,
    /// The engine refused (or lost) the target.
    Failed(String),
}

pub struct CefBackend {
    runtime: Option<CefRuntime>,
    proxy: EventLoopProxy<Message>,
    targets: HashMap<TargetKey, TargetIdentity>,
    tab_by_target: HashMap<String, (Context, usize)>,
    gate: EngineGate,
    current: Option<Context>,
    window_height: f32,
    last_rect: (f32, f32, f32, f32),
    last_scale: f64,
    last_find: Option<(usize, String)>,
    last_url: HashMap<TargetKey, String>,
    autotest_url: Option<String>,
    autotest_shot: Option<PathBuf>,
    autotest_user_input: bool,
    autotest_user_input_delay: Duration,
    /// Dev/acceptance only (`DOZER_CEF_AUTOTEST_RETRY_FILE`): when this file appears, press
    /// "Retry" once and delete it. Lets a script drive the unavailable -> retry path
    /// (synthetic clicks cannot reach iced widgets). Not a user-facing switch.
    autotest_retry_file: Option<PathBuf>,
    /// Dev/acceptance only (`DOZER_CEF_AUTOTEST_CLEAR_FILE`): when this file appears its content
    /// (`global` or a project key such as `p1`) names a scope to clear, then it is deleted.
    autotest_clear_file: Option<PathBuf>,
    /// Dev/acceptance only (`DOZER_CEF_AUTOTEST_USER_INPUT_FILE`): every time this file appears,
    /// deliver one synthetic NSEvent click through `sendEvent` and delete it. Lets a script time
    /// the "user" input while a wait/drag/click is in flight. Synthetic: it proves the takeover
    /// state machine and cancellation, never real hardware input.
    autotest_user_input_file: Option<PathBuf>,
    autotest_user_input_sent: bool,
    autotest_user_input_at: Option<Instant>,
    autotest_captured: bool,
    autotest_pending: bool,
    autotest_attempts: u8,
    pending_legacy: HashMap<i32, PendingObservation>,
    pending_input: HashMap<i32, PendingInput>,
    pending_v2_observe: HashMap<i32, PendingV2Observe>,
    pending_v2_ax: HashMap<i32, PendingV2Ax>,
    pending_native: HashMap<i32, PendingNativeObserve>,
    pending_native_ax: HashMap<i32, PendingNativeAx>,
    pending_native_input: HashMap<i32, PendingNativeInput>,
    pending_native_upload: HashMap<i32, PendingNativeUpload>,
    /// `wait` probes in flight, and waits sleeping until their next poll.
    pending_native_wait: HashMap<i32, timed::PendingNativeWait>,
    idle_native_waits: Vec<timed::PendingNativeWait>,
    /// `drag` resolving an end (reply pending), and drags pacing mouse events.
    pending_native_drag: HashMap<i32, timed::PendingNativeDrag>,
    moving_native_drags: Vec<timed::PendingNativeDrag>,
    pending_native_frames: HashMap<i32, PendingNativeFrames>,
    /// Flat-session OOPIF children, keyed by frame id.
    sessions: HashMap<TargetKey, HashMap<String, CdpChildSession>>,
    /// frameId -> parentFrameId from Page.frameAttached.
    frame_parents: HashMap<TargetKey, HashMap<String, String>>,
    pending_native_capture: HashMap<i32, PendingNativeCapture>,
    pending_capture_probe: HashMap<i32, PendingCaptureProbe>,
    /// Targets with native file-chooser interception on, and until when.
    chooser_armed: HashMap<TargetKey, Instant>,
    pending_native_element_capture: HashMap<i32, PendingNativeElementCapture>,
    pending_auth_probe: HashMap<i32, (TargetKey, Instant)>,
    auth_challenges: HashMap<TargetKey, String>,
    /// Targets waiting on a certificate-error interstitial, with the URL that failed.
    cert_holds: HashMap<TargetKey, String>,
    takeover: HashMap<TargetKey, browser_use::takeover::TakeoverTracker>,
    /// Per-process identity prefix so target refs from an earlier GUI process
    /// can never match a restarted one.
    instance: String,
    user_input: Arc<Mutex<UserInputSignal>>,
    user_input_seen: HashMap<TargetKey, u64>,
    monitor: Option<EventMonitor>,
    documents: HashMap<TargetKey, String>,
    /// Snapshot id of the latest observation per target. Both the legacy
    /// `observe_v2` bridge and the native v2 observe path must update this;
    /// otherwise the refs they return are rejected as stale.
    last_snapshot: HashMap<TargetKey, String>,
    diagnostics: HashMap<TargetKey, DiagnosticsBuffer>,
    /// Same-process child frame -> isolated world context.
    frame_contexts: HashMap<TargetKey, HashMap<String, i64>>,
    /// Same-process child frame -> owner content-box origin.
    frame_offsets: HashMap<TargetKey, HashMap<String, browser_use::v2::PointV2>>,
    next_snapshot: u64,
    create_failures: HashMap<TargetKey, CreationFailure>,
    closing: HashSet<TargetKey>,
    /// DevTools ids a blocking `clear_scope_storage` is waiting for, and their replies.
    clear_waiting: HashSet<i32>,
    clear_results: HashMap<i32, String>,
    /// Origins each context loaded this run (cookie-less storage cannot be found any other
    /// way, see `clear_scope_storage`).
    visited_origins: HashMap<Context, HashSet<String>>,
    shutting_down: bool,
    detached: HashSet<String>,
    visible: HashSet<TargetKey>,
    /// The tab each context showed last, for requests that name no target.
    last_active: HashMap<Context, usize>,
    background: BackgroundRender,
    /// Which tab opened which popup tab (`target=_blank` / `window.open`).
    openers: opener::OpenerTracker,
    /// Tabs whose renderer process died (see `crash.rs`).
    crashed: crash::CrashTracker<TargetKey>,
}

impl CefBackend {
    /// Reconcile against ALL owned tabs, not the visible surface list.
    pub fn reconcile_tabs(&mut self, inventory: &[(Context, usize)]) {
        self.create_failures
            .retain(|key, _| inventory.contains(&(key.context, key.tab)));
        let removed = retired_targets(&self.targets, inventory);
        for key in removed {
            self.closing.insert(key);
            self.cancel_pending(key);
            self.takeover.remove(&key);
            self.auth_challenges.remove(&key);
            self.cert_holds.remove(&key);
            self.background.forget(&key);
            self.detach_surface(&key);
        }
    }

    fn cancel_pending(&mut self, key: TargetKey) {
        let probe_ids: Vec<i32> = self
            .pending_auth_probe
            .iter()
            .filter(|(_, (probe_key, _))| *probe_key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in probe_ids {
            self.pending_auth_probe.remove(&id);
            if let Some(runtime) = &self.runtime {
                runtime.cancel_devtools(id);
            }
        }
        let cancelled: Vec<i32> = self
            .pending_legacy
            .iter()
            .filter(|(_, pending)| {
                let command = &pending.command;
                command.tab_id == Some(key.tab)
                    && key.context.project_id == Some(command.project_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in cancelled {
            if let Some(pending) = self.pending_legacy.remove(&id) {
                let command = pending.command;
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let _ = self.proxy.send_event(Message::BrowserCommandCompleted(
                    browser_use::BrowserOutcome::error(
                        &command,
                        "target_closed",
                        "Browser target closed",
                    ),
                ));
            }
        }
        let cancelled_v2: Vec<i32> = self
            .pending_v2_observe
            .iter()
            .filter(|(_, pending)| {
                pending.command.tab_id == Some(key.tab)
                    && key.context.project_id == Some(pending.command.project_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in cancelled_v2 {
            if let Some(pending) = self.pending_v2_observe.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let _ = self.proxy.send_event(Message::BrowserCommandCompleted(
                    browser_use::BrowserOutcome::error(
                        &pending.command,
                        "context_changed",
                        "The tab closed or crashed before the observation completed; observe again",
                    ),
                ));
            }
        }
        let cancelled_ax: Vec<i32> = self
            .pending_v2_ax
            .iter()
            .filter(|(_, pending)| {
                pending.command.tab_id == Some(key.tab)
                    && key.context.project_id == Some(pending.command.project_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in cancelled_ax {
            if let Some(pending) = self.pending_v2_ax.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let _ = self.proxy.send_event(Message::BrowserCommandCompleted(
                    browser_use::BrowserOutcome::error(
                        &pending.command,
                        "context_changed",
                        "The tab closed or crashed before the observation completed; observe again",
                    ),
                ));
            }
        }
        for (id, result) in end_native_observations(&mut self.pending_native, key) {
            if let Some(runtime) = &self.runtime {
                runtime.cancel_devtools(id);
            }
            let _ = self
                .proxy
                .send_event(Message::BrowserV2ResultReady(Box::new(result)));
        }
        let native_ax_ids: Vec<i32> = self
            .pending_native_ax
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in native_ax_ids {
            if let Some(pending) = self.pending_native_ax.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Failed,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::TargetUnavailable,
                        "The tab closed or crashed before the observation completed",
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        let native_input_ids: Vec<i32> = self
            .pending_native_input
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in native_input_ids {
            if let Some(pending) = self.pending_native_input.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Failed,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::TargetUnavailable,
                        "The tab closed or crashed before the input was dispatched",
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        let upload_ids: Vec<i32> = self
            .pending_native_upload
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in upload_ids {
            if let Some(pending) = self.pending_native_upload.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Failed,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::TargetUnavailable,
                        "The tab closed or crashed before the upload was dispatched",
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        let frames_ids: Vec<i32> = self
            .pending_native_frames
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in frames_ids {
            if let Some(pending) = self.pending_native_frames.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Failed,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::TargetUnavailable,
                        "The tab closed or crashed before the frame tree was read",
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        let element_capture_ids: Vec<i32> = self
            .pending_native_element_capture
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in element_capture_ids {
            if let Some(pending) = self.pending_native_element_capture.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Failed,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::TargetUnavailable,
                        "The tab closed or crashed before the element capture completed",
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        self.cancel_timed(
            key,
            browser_use::v2::ErrorClassV2::TargetUnavailable,
            "The tab closed or crashed before the operation completed",
            false,
        );
        let probe_ids: Vec<i32> = self
            .pending_capture_probe
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in probe_ids {
            if let Some(pending) = self.pending_capture_probe.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Failed,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::TargetUnavailable,
                        "The tab closed or crashed before the capture completed",
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        let native_capture_ids: Vec<i32> = self
            .pending_native_capture
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in native_capture_ids {
            if let Some(pending) = self.pending_native_capture.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Failed,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::TargetUnavailable,
                        "The tab closed or crashed before the capture completed",
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
    }

    fn detach_surface(&mut self, key: &TargetKey) {
        let surface =
            self.runtime
                .as_ref()
                .zip(self.targets.get(key))
                .and_then(|(runtime, identity)| {
                    runtime
                        .view_handle(&identity.target)
                        .ok()
                        .filter(|handle| *handle != 0)
                        .map(|handle| (identity.target.as_str().to_owned(), handle))
                });
        if let Some((target, handle)) = surface
            && self.detached.insert(target)
        {
            // Detach at most once: OnBeforeClose can arrive on a later pump,
            // and the pointer is invalid as soon as removeFromSuperview runs.
            detach_view(handle);
        }
        // Pending creates have no view yet; TargetCreated retries teardown.
    }

    pub fn accepts_event(&mut self, event: &CefPageEvent) -> bool {
        let key = TargetKey {
            context: event.context,
            tab: event.tab,
        };
        if !event_matches(&self.targets, &self.closing, event) {
            return false;
        }
        if let CefPageUpdate::Navigated(url) = &event.page {
            // Acknowledge only at consumption, alongside the panel update. This
            // avoids navigating back to a stale spec before this queued event.
            self.last_url.insert(key, url.clone());
            if let Some(origin) = origin_of(url) {
                self.visited_origins
                    .entry(key.context)
                    .or_default()
                    .insert(origin);
            }
        }
        true
    }

    pub fn shutdown(&mut self) {
        // `window_event` still runs `sync_previews` after the close handler, and
        // re-initializing CEF there segfaults (2026-12-07).
        self.gate.close();
        self.remove_user_input_monitor();
        if self.runtime.is_none() {
            return;
        }
        self.shutting_down = true;
        let deadline = Instant::now() + Duration::from_secs(5);
        // `removeFromSuperview` releases the CEF child view, but AppKit only
        // deallocs it when an autorelease pool drains. During normal event-loop
        // iterations the run loop drains one; during this synchronous shutdown
        // (especially from `ApplicationHandler::exiting`, i.e. Cmd+Q) nothing
        // does, so OnBeforeClose never arrives, CEF shutdown is skipped and the
        // cookie/profile flush is lost. Drain a pool around each teardown pass.
        let teardown = |this: &mut Self| {
            this.poll();
            let keys: Vec<TargetKey> = this.targets.keys().copied().collect();
            for key in &keys {
                this.detach_surface(key);
            }
            this.poll();
        };
        loop {
            #[cfg(target_os = "macos")]
            objc2::rc::autoreleasepool(|_| teardown(self));
            #[cfg(not(target_os = "macos"))]
            teardown(self);
            let pending = self.runtime.as_ref().is_some_and(|r| r.pending_creation());
            if self.targets.is_empty() && !pending {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            // CEF 只在宿主主动泵消息循环(`self.poll()`)时推进,异步回调没有
            // 可等待的通知源;这里是协作让出 10ms,整体受上面的 `deadline` 限住。
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(runtime) = self.runtime.take() {
            // Do not call shutdown while any child is still attached: it would
            // invoke the default close-host-window path. Failed teardown has an
            // explicit fatal outcome instead of continuing or ignoring it.
            if !runtime.targets().is_empty() || runtime.pending_creation() {
                let message =
                    "CEF shutdown failed: native surfaces did not close; process exit required";
                dozer_core::log_error!(super::LOG, "{message}");
                // Fatal exit path: mirror the log line to stderr so the failure is
                // visible even when the log sink is already gone; then exit.
                eprintln!("{message}"); // cli-output
                std::mem::forget(runtime);
                std::process::exit(70);
            }
            match runtime.shutdown() {
                Ok(report) => dozer_core::log_info!(
                    super::LOG,
                    "CEF shutdown_complete: remaining_targets={} drain_ms={} shutdown_ms={}",
                    report.remaining_targets,
                    report.drain_ms,
                    report.shutdown_ms
                ),
                Err(error) => {
                    dozer_core::log_error!(super::LOG, "CEF shutdown_error: {error}");
                    // Fatal exit path: mirror to stderr before exiting.
                    eprintln!("CEF shutdown_error: {error}"); // cli-output
                    std::process::exit(70);
                }
            }
        }
    }

    pub fn new(proxy: EventLoopProxy<Message>) -> Self {
        Self {
            runtime: None,
            proxy,
            targets: HashMap::new(),
            tab_by_target: HashMap::new(),
            gate: EngineGate::default(),
            current: None,
            window_height: 0.0,
            last_rect: (0.0, 0.0, 0.0, 0.0),
            last_scale: 1.0,
            last_find: None,
            last_url: HashMap::new(),
            autotest_url: std::env::var("DOZER_CEF_AUTOTEST_URL").ok(),
            autotest_user_input: std::env::var_os("DOZER_CEF_AUTOTEST_USER_INPUT").is_some(),
            autotest_retry_file: std::env::var_os("DOZER_CEF_AUTOTEST_RETRY_FILE")
                .map(PathBuf::from),
            autotest_clear_file: std::env::var_os("DOZER_CEF_AUTOTEST_CLEAR_FILE")
                .map(PathBuf::from),
            autotest_user_input_delay: std::env::var("DOZER_CEF_AUTOTEST_USER_INPUT")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .map(Duration::from_millis)
                .unwrap_or(Duration::from_millis(3000)),
            autotest_user_input_file: std::env::var_os("DOZER_CEF_AUTOTEST_USER_INPUT_FILE")
                .map(PathBuf::from),
            autotest_user_input_sent: false,
            autotest_user_input_at: None,
            autotest_shot: std::env::var("DOZER_CEF_AUTOTEST_SHOT")
                .ok()
                .map(PathBuf::from),
            autotest_captured: false,
            autotest_pending: std::env::var("DOZER_CEF_AUTOTEST_URL").is_ok(),
            autotest_attempts: 0,
            pending_legacy: HashMap::new(),
            pending_input: HashMap::new(),
            pending_v2_observe: HashMap::new(),
            pending_v2_ax: HashMap::new(),
            pending_native: HashMap::new(),
            pending_native_ax: HashMap::new(),
            pending_native_input: HashMap::new(),
            pending_native_wait: HashMap::new(),
            idle_native_waits: Vec::new(),
            pending_native_drag: HashMap::new(),
            moving_native_drags: Vec::new(),
            pending_native_upload: HashMap::new(),
            pending_native_frames: HashMap::new(),
            sessions: HashMap::new(),
            frame_parents: HashMap::new(),
            pending_native_capture: HashMap::new(),
            pending_capture_probe: HashMap::new(),
            chooser_armed: HashMap::new(),
            pending_native_element_capture: HashMap::new(),
            pending_auth_probe: HashMap::new(),
            auth_challenges: HashMap::new(),
            cert_holds: HashMap::new(),
            takeover: HashMap::new(),
            instance: uuid::Uuid::new_v4().simple().to_string(),
            user_input: Arc::new(Mutex::new(UserInputSignal::default())),
            user_input_seen: HashMap::new(),
            monitor: None,
            documents: HashMap::new(),
            last_snapshot: HashMap::new(),
            diagnostics: HashMap::new(),
            frame_contexts: HashMap::new(),
            frame_offsets: HashMap::new(),
            next_snapshot: 0,
            create_failures: HashMap::new(),
            closing: HashSet::new(),
            clear_waiting: HashSet::new(),
            clear_results: HashMap::new(),
            visited_origins: HashMap::new(),
            shutting_down: false,
            detached: HashSet::new(),
            openers: opener::OpenerTracker::default(),
            crashed: crash::CrashTracker::default(),
            visible: HashSet::new(),
            last_active: HashMap::new(),
            background: BackgroundRender::default(),
        }
    }

    pub fn sync(
        &mut self,
        window: &Window,
        context: Context,
        specs: &[WebviewSpec],
        rect: (f32, f32, f32, f32),
        scale: f64,
    ) -> Result<(), String> {
        if let Some(file) = &self.autotest_retry_file
            && file.exists()
            && std::fs::remove_file(file).is_ok()
        {
            dozer_core::log_info!(super::LOG, "CEF autotest: retry requested via file");
            self.retry_engine();
        }
        if let Some(file) = &self.autotest_clear_file
            && let Ok(text) = std::fs::read_to_string(file)
            && std::fs::remove_file(file).is_ok()
        {
            let scope = match text.trim() {
                "global" => Some(browser_use::v2::Scope::Global),
                project => browser_use::v2::ProjectKey::new(project)
                    .ok()
                    .map(|project| browser_use::v2::Scope::Project { project }),
            };
            match scope.map(|scope| self.clear_scope_storage(&scope)) {
                Some(Ok(())) => dozer_core::log_info!(super::LOG, "CEF autotest: clear ok"),
                Some(Err((class, message))) => dozer_core::log_error!(
                    super::LOG,
                    "CEF autotest: clear failed: {} {message}",
                    class.code()
                ),
                None => dozer_core::log_error!(super::LOG, "CEF autotest: bad clear scope"),
            }
        }
        let scale_factor = window.scale_factor();
        let logical = window.inner_size().to_logical::<f32>(scale_factor);
        let height_changed = self.window_height != logical.height;
        self.window_height = logical.height;
        self.current = Some(context);

        // Do not start CEF (and its 3-5 helper processes) while the browser panel
        // has no tabs. The runtime is initialized on the first real surface.
        if self.gate.closed || (self.runtime.is_none() && specs.is_empty()) {
            return Ok(());
        }
        if self.runtime.is_none() && self.gate.may_initialize() {
            self.try_initialize();
        }
        // Create at most one target per frame: CEF creation is serialized and the
        // harness must keep mapping deterministic until multi-create is verified.
        let parent = parent_view(window)?;
        self.ensure_user_input_monitor(parent);
        let Some(runtime) = self.runtime.as_ref() else {
            return Ok(());
        };
        if !runtime.pending_creation() {
            for spec in specs {
                let key = TargetKey {
                    context,
                    tab: spec.id,
                };
                if self.targets.contains_key(&key)
                    || self
                        .create_failures
                        .get(&key)
                        .is_some_and(|failure| failure.blocks(&spec.url, Instant::now()))
                {
                    continue;
                }
                let scope = match context {
                    Context { home: true, .. } => ProfileScope::Global,
                    Context {
                        project_id: Some(project_id),
                        home: false,
                    } => ProfileScope::project(format!("p{project_id}"))
                        .map_err(|error| error.to_string())?,
                    Context { .. } => return Ok(()),
                };
                let tab =
                    TabId::new(format!("tab-{}", spec.id)).map_err(|error| error.to_string())?;
                let url = if spec.url.trim().is_empty() {
                    "about:blank"
                } else {
                    spec.url.as_str()
                };
                match runtime.create_target(parent, scope, tab, url) {
                    Ok(target) => {
                        self.tab_by_target.insert(
                            target.identity.target.as_str().to_owned(),
                            (context, spec.id),
                        );
                        dozer_core::log_info!(
                            super::LOG,
                            "CEF target created: tab={} target={} generation={}",
                            spec.id,
                            target.identity.target,
                            target.identity.generation
                        );
                        self.targets.insert(key, target.identity.clone());
                        if self.openers.claim(key, &spec.url, Instant::now()) {
                            dozer_core::log_info!(
                                super::LOG,
                                "CEF popup tab linked to its opener: tab={}",
                                spec.id
                            );
                        }
                        self.last_url.insert(key, spec.url.clone());
                        self.create_failures.remove(&key);
                        break; // Only one asynchronous create may be pending.
                    }
                    Err(error) => {
                        let message = error.to_string();
                        let changed = self
                            .create_failures
                            .get(&key)
                            .is_none_or(|old| old.url != spec.url || old.message != message);
                        if changed {
                            dozer_core::log_error!(super::LOG, "CEF page creation failed: {error}");
                            let _ = self.proxy.send_event(Message::Toast(
                                crate::extensions::toast::Message::Push {
                                    scope: super::LOG,
                                    level: crate::extensions::toast::Level::Error,
                                    text: dozer_model::LocalizedText::keyed(
                                        crate::i18n::HOST_OWNER,
                                        "web.create_failed",
                                        "Unable to open this page. Reload to try again.",
                                    ),
                                    key: Some("web.create_failed".into()),
                                },
                            ));
                        }
                        self.create_failures.insert(
                            key,
                            CreationFailure {
                                url: spec.url.clone(),
                                message,
                                retry_at: (error.class
                                    == bytehost_browser_cef::core::ErrorClass::ProviderUnavailable)
                                    .then(|| Instant::now() + Duration::from_millis(500)),
                            },
                        );
                        // Still synchronize old surfaces, including hiding the
                        // previous project's page. A failed create is not a frame abort.
                        break;
                    }
                }
            }
        }

        // URL changes from the address bar/back-forward state feed navigation.
        for spec in specs {
            let key = TargetKey {
                context,
                tab: spec.id,
            };
            let Some(identity) = self.targets.get(&key) else {
                continue;
            };
            let previous = self.last_url.get(&key);
            if self.autotest_url.is_none()
                && !spec.url.trim().is_empty()
                && previous.is_some_and(|previous| !urls_equivalent(previous, &spec.url))
                && let Err(error) = runtime.navigate(identity, &spec.url)
            {
                dozer_core::log_error!(super::LOG, "CEF 导航失败: {error}");
            }
            self.last_url.insert(key, spec.url.clone());
        }

        // Visibility/geometry for the active context; other contexts park hidden.
        let rect_changed = rect != self.last_rect || scale != self.last_scale || height_changed;
        for (key, identity) in &self.targets {
            if self.closing.contains(key) || self.detached.contains(identity.target.as_str()) {
                continue;
            }
            let spec = if key.context == context {
                specs.iter().find(|spec| spec.id == key.tab)
            } else {
                None
            };
            let visible = !self.closing.contains(key) && spec.is_some_and(|spec| spec.visible);
            if visible != self.visible.contains(key) {
                dozer_core::log_info!(
                    super::LOG,
                    "CEF surface visible: tab={} visible={visible} detached={}",
                    key.tab,
                    self.detached.contains(identity.target.as_str())
                );
            }
            let rendering = !visible && self.background.is_active(key, Instant::now());
            let _ = runtime.set_hidden(identity, !visible && !rendering);
            if !visible && self.visible.remove(key) {
                let _ = runtime.set_focus(identity, false);
            } else if visible {
                self.visible.insert(*key);
                self.last_active.insert(key.context, key.tab);
            }
            if let Ok(handle) = runtime.view_handle(&identity.target) {
                if rendering {
                    set_view_offscreen(handle, rect, self.window_height);
                } else {
                    set_view_visible(handle, visible);
                    if visible {
                        set_view_frame(handle, rect, self.window_height);
                    }
                }
            }
        }
        self.refresh_user_input_views();
        if rect_changed {
            for (key, identity) in &self.targets {
                if key.context == context {
                    let _ = runtime.resize(identity);
                }
            }
            dozer_core::log_info!(
                super::LOG,
                "CEF surface rect: x={} y={} w={} h={} scale={}",
                rect.0,
                rect.1,
                rect.2,
                rect.3,
                scale
            );
            self.last_rect = rect;
            self.last_scale = scale;
        }
        self.poll();
        self.maybe_autotest_user_input();
        Ok(())
    }

    /// Run `initialize`, record the outcome in the gate and tell the panel.
    fn try_initialize(&mut self) {
        match self.initialize() {
            Ok(()) => {
                if let Some(status) = self.gate.record_ready() {
                    dozer_core::log_info!(super::LOG, "CEF 初始化成功(重试后恢复可用)");
                    self.announce(status);
                }
            }
            Err(error) => {
                dozer_core::log_error!(super::LOG, "CEF 初始化失败: {error}");
                let status = self.gate.record_failure(error);
                self.announce(status);
            }
        }
    }

    fn announce(&self, status: CefEngineStatus) {
        let _ = self.proxy.send_event(Message::BrowserEngineStatus(status));
    }

    /// The panel's "Retry". At most one rebuild per recorded failure: with no
    /// recorded failure (healthy, or a retry already consumed it) this is a
    /// no-op returning `false`. Initializes right away rather than waiting for
    /// the next `sync`, which is skipped while the panel has no tab.
    pub fn retry_engine(&mut self) -> bool {
        if self.runtime.is_some() || !self.gate.retry() {
            return false;
        }
        dozer_core::log_info!(super::LOG, "CEF 引擎重试");
        self.try_initialize();
        true
    }

    fn initialize(&mut self) -> Result<(), InitError> {
        let helper = helper_path().map_err(InitError::HelperMissing)?;
        let exe =
            std::env::current_exe().map_err(|error| InitError::StartFailed(error.to_string()))?;
        framework_path_check(&exe)?;
        let data_root = dozer_core::paths::state_dir();
        // Before CEF touches the profile root: refuse a profile a newer Dozer owns.
        let profiles_root = data_root.join("browser/cef/profiles");
        // 上次「清除站点数据」登记的整目录删除,必须赶在 CEF 打开 profile 之前做。
        let (queue_file, _) = pending_wipe::paths(&data_root);
        let wipe = pending_wipe::apply(&queue_file, &profiles_root, pending_wipe::process_alive);
        if !wipe.wiped.is_empty() {
            dozer_core::log_info!(
                super::LOG,
                "已按上次的清除请求删除浏览器数据目录: {:?}",
                wipe.wiped
            );
        }
        if !wipe.dropped.is_empty() {
            dozer_core::log_warn!(
                super::LOG,
                "忽略不安全的清除登记项(没有删除任何东西): {:?}",
                wipe.dropped
            );
        }
        if !wipe.kept.is_empty() {
            dozer_core::log_warn!(
                super::LOG,
                "浏览器数据目录删除失败,下次启动重试: {:?}",
                wipe.kept
            );
        }
        if wipe.skipped_in_use {
            dozer_core::log_warn!(
                super::LOG,
                "另一个 Dozer 正在使用浏览器 profile,本次跳过登记的清除"
            );
        }
        if wipe.corrupt {
            dozer_core::log_warn!(super::LOG, "清除登记文件损坏,原样保留,没有删除任何东西");
        }
        match check_profile_root(&profiles_root, RUNNING_CEF_VERSION) {
            ProfileCheck::IncompatibleNewer { found_format } => {
                return Err(InitError::ProfileNewer { found_format });
            }
            ProfileCheck::Corrupt(reason) => return Err(InitError::ProfileCorrupt(reason)),
            ProfileCheck::UpgradedFrom(previous) => {
                dozer_core::log_info!(
                    super::LOG,
                    "浏览器 profile 由 CEF {previous} 升级到 {RUNNING_CEF_VERSION}(旧标记已备份为 {PROFILE_MARKER}.bak)"
                );
            }
            ProfileCheck::Fresh | ProfileCheck::Compatible => {}
        }
        let framework = std::env::var("DOZER_CEF_FRAMEWORK").ok().map(PathBuf::from);
        let scheduler = {
            let proxy = self.proxy.clone();
            // 延迟参数不用:每次唤醒都发一帧,由 `poll` 里的泵统一处理。
            Arc::new(move |_delay_ms: i64| {
                let _ = proxy.send_event(Message::BrowserCefPump);
            })
        };
        let runtime = CefRuntime::initialize(CefRuntimeConfig {
            data_root,
            framework_dir: framework,
            helper_path: Some(helper),
            log_file: Some(dozer_core::paths::logs_dir().join("dozer-cef.log")),
            no_sandbox: false,
            persist_session_cookies: true,
            user_agent: None,
            max_download_bytes: std::env::var("DOZER_CEF_MAX_DOWNLOAD_BYTES")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(bytehost_browser_cef::runtime::DEFAULT_MAX_DOWNLOAD_BYTES),
            scheduler,
            navigation_policy: None,
        })
        .map_err(|error| InitError::StartFailed(error.to_string()))?;
        self.runtime = Some(runtime);
        Ok(())
    }

    /// Navigate this tab's engine target right now, even when the panel is off
    /// screen. `sync` learns URLs from the visible webview specs only, so without
    /// this a `navigate` on a hidden panel updates the tab list while the engine
    /// stays on its old page.
    pub fn navigate_now(&mut self, tab: usize, url: &str) -> Result<(), NavigateNowError> {
        let Some(runtime) = self.runtime.as_ref() else {
            return Err(NavigateNowError::NotOnScreen);
        };
        let Some(context) = self.current else {
            return Err(NavigateNowError::NotOnScreen);
        };
        let key = TargetKey { context, tab };
        let Some(identity) = self.targets.get(&key).cloned() else {
            return Err(NavigateNowError::NotOnScreen);
        };
        runtime
            .navigate(&identity, url)
            .map_err(|error| NavigateNowError::Failed(error.to_string()))?;
        self.create_failures.remove(&key);
        // The next `sync` must not treat this as a fresh URL change.
        self.last_url.insert(key, url.to_owned());
        if !self.visible.contains(&key) {
            // A hidden page still has to load and run scripts for the observe
            // that follows; the engine renders it off screen until it goes idle.
            self.background
                .touch(key, background_render_until(Instant::now(), 0));
            let _ = runtime.set_hidden(&identity, false);
            if let Ok(handle) = runtime.view_handle(&identity.target) {
                set_view_offscreen(handle, self.last_rect, self.window_height);
            }
        }
        Ok(())
    }

    /// Keep the hidden page a request is about rendering until it has been idle.
    fn render_in_background(&mut self, request: &browser_use::v2::BrowserRequestV2) {
        // A capture of a hidden page is refused either way.
        if matches!(request.action, browser_use::v2::ActionV2::Screenshot { .. }) {
            return;
        }
        let Ok((key, identity, _)) = self.resolve_native_target(request, "acting") else {
            return;
        };
        if self.visible.contains(&key) {
            return;
        }
        let budget = request.deadline_ms.saturating_sub(browser_use::now_ms());
        self.background
            .touch(key, background_render_until(Instant::now(), budget));
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        let _ = runtime.set_hidden(&identity, false);
        if let Ok(handle) = runtime.view_handle(&identity.target) {
            set_view_offscreen(handle, self.last_rect, self.window_height);
        }
    }

    /// Hide the background pages nobody has used for a while.
    fn expire_background_render(&mut self) {
        let expired = self.background.take_expired(Instant::now());
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        for key in expired {
            if self.visible.contains(&key) {
                continue;
            }
            let Some(identity) = self.targets.get(&key) else {
                continue;
            };
            let _ = runtime.set_hidden(identity, true);
            if let Ok(handle) = runtime.view_handle(&identity.target) {
                set_view_visible(handle, false);
            }
        }
    }

    /// How long until a background page is due to be hidden again.
    fn background_render_wake(&self) -> Option<Duration> {
        self.background
            .next_expiry()
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    pub fn poll(&mut self) {
        self.expire_background_render();
        self.drain_user_input();
        self.update_chooser_interception();
        let (events, results, devtools_events) = {
            let Some(runtime) = self.runtime.as_ref() else {
                return;
            };
            runtime.pump();
            (
                runtime.drain_events(),
                runtime.drain_devtools_results(),
                runtime.drain_devtools_events(),
            )
        };
        for event in events {
            self.route_event(event);
        }
        for result in &results {
            if result.method.is_some() && result.body.contains("\"error\"") {
                dozer_core::log_info!(
                    super::LOG,
                    "CEF devtools error: method={:?} session={:?} body={}",
                    result.method,
                    result.session_id,
                    &result.body[..result.body.len().min(240)]
                );
            }
        }
        for result in results {
            self.route_devtools(&result);
        }
        for event in devtools_events {
            self.route_devtools_event(event);
        }
        self.poll_native_timed();
        let expired: Vec<_> = self
            .pending_legacy
            .iter()
            .filter(|(_, pending)| Instant::now() >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            if let Some(pending) = self.pending_legacy.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let _ = self.proxy.send_event(Message::BrowserCommandCompleted(browser_use::BrowserOutcome::error(
                    &pending.command, "page_not_ready", "Page did not answer observe in time; observe again after navigation settles")));
            }
        }
        let expired_input: Vec<_> = self
            .pending_input
            .iter()
            .filter(|(_, pending)| Instant::now() >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_input {
            if let Some(pending) = self.pending_input.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                if let Some(key) = self
                    .targets
                    .iter()
                    .find(|(_, identity)| **identity == pending.identity)
                    .map(|(key, _)| *key)
                {
                    apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
                        tracker.agent_finished()
                    });
                }
                let _ = self.proxy.send_event(Message::BrowserCommandCompleted(
                    browser_use::BrowserOutcome::error(
                        &pending.command,
                        "page_not_ready",
                        "Page did not answer input resolution in time; observe again after it settles",
                    ),
                ));
            }
        }
        let expired_v2: Vec<_> = self
            .pending_v2_observe
            .iter()
            .filter(|(_, pending)| Instant::now() >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_v2 {
            if let Some(pending) = self.pending_v2_observe.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let _ = self.proxy.send_event(Message::BrowserCommandCompleted(
                    browser_use::BrowserOutcome::error(
                        &pending.command,
                        "page_not_ready",
                        "Page did not answer the observation in time; observe again",
                    ),
                ));
            }
        }
        let expired_ax: Vec<_> = self
            .pending_v2_ax
            .iter()
            .filter(|(_, pending)| Instant::now() >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_ax {
            if let Some(pending) = self.pending_v2_ax.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let _ = self.proxy.send_event(Message::BrowserCommandCompleted(
                    browser_use::BrowserOutcome::error(
                        &pending.command,
                        "page_not_ready",
                        "AX tree did not answer in time; observe again",
                    ),
                ));
            }
        }
        let expired_native: Vec<_> = self
            .pending_native
            .iter()
            .filter(|(_, pending)| Instant::now() >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_native {
            if let Some(pending) = self.pending_native.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let message = self
                    .dialog_hint(&pending.key)
                    .unwrap_or_else(|| "Observation expired; observe again".to_owned());
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Expired,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::Timeout,
                        &message,
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        let expired_native_input: Vec<_> = self
            .pending_native_input
            .iter()
            .filter(|(_, pending)| Instant::now() >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_native_input {
            if let Some(pending) = self.pending_native_input.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let message = self
                    .dialog_hint(&pending.key)
                    .unwrap_or_else(|| "Input resolution expired; observe again".to_owned());
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Expired,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::Timeout,
                        &message,
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        let expired_native_ax: Vec<_> = self
            .pending_native_ax
            .iter()
            .filter(|(_, pending)| Instant::now() >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_native_ax {
            if let Some(pending) = self.pending_native_ax.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let message = self
                    .dialog_hint(&pending.key)
                    .unwrap_or_else(|| "AX tree did not answer in time; observe again".to_owned());
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Expired,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::Timeout,
                        &message,
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        let expired_probe: Vec<_> = self
            .pending_capture_probe
            .iter()
            .filter(|(_, pending)| Instant::now() >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_probe {
            if let Some(pending) = self.pending_capture_probe.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let message = self
                    .dialog_hint(&pending.key)
                    .unwrap_or_else(|| "Capture expired; screenshot again".to_owned());
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Expired,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::Timeout,
                        &message,
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        let expired_native_capture: Vec<_> = self
            .pending_native_capture
            .iter()
            .filter(|(_, pending)| Instant::now() >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_native_capture {
            if let Some(pending) = self.pending_native_capture.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let message = self
                    .dialog_hint(&pending.key)
                    .unwrap_or_else(|| "Capture expired; screenshot again".to_owned());
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Expired,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::Timeout,
                        &message,
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        if !self.shutting_down
            && self.autotest_pending
            && let (Some(runtime), Some(context), Some(url)) = (
                self.runtime.as_ref(),
                self.current,
                self.autotest_url.clone(),
            )
            && let Some((key, identity)) =
                self.targets.iter().find(|(key, _)| key.context == context)
            && runtime
                .targets()
                .iter()
                .any(|target| target.identity.target == identity.target)
        {
            match runtime.navigate(identity, &url) {
                Ok(()) => {
                    self.autotest_pending = false;
                    dozer_core::log_info!(super::LOG, "CEF autotest navigate: {url}");
                    self.last_url.insert(*key, url);
                }
                Err(error) => {
                    if self.autotest_attempts < 3 {
                        dozer_core::log_error!(super::LOG, "CEF autotest navigate failed: {error}");
                    }
                }
            }
        }
    }

    /// Record CDP events into the per-target diagnostic ring. Only the fields
    /// needed for diagnosis are read: headers, bodies and credentials never
    /// enter this path.
    fn route_devtools_event(&mut self, event: DevToolsEvent) {
        let Some(target) = event.target else { return };
        let Some(key) = self
            .targets
            .iter()
            .find(|(_, identity)| identity.target == target)
            .map(|(key, _)| *key)
        else {
            return;
        };
        let params: serde_json::Value =
            serde_json::from_str(&event.params).unwrap_or(serde_json::Value::Null);
        if event.method == "Input.dragIntercepted" {
            if let Some(data) = params.get("data") {
                self.note_drag_intercepted(&target, data.clone());
            }
            return;
        }
        if event.method == "Page.fileChooserOpened" {
            dozer_core::log_info!(
                super::LOG,
                "CEF file chooser cancelled for the page: tab={}",
                key.tab
            );
            self.host_note(
                key,
                "[warning] A file chooser opened by the page during an agent action was \
                 cancelled; attach files with browser_v2_upload",
            );
            return;
        }
        if event.method == "Inspector.targetCrashed" {
            dozer_core::log_warn!(
                super::LOG,
                "CEF renderer crashed: tab={}; in-flight operations end as target_unavailable",
                key.tab
            );
            // A dead renderer never answers DevTools: end what is in flight now and refuse new
            // work until a new document commits (crash.rs).
            self.crashed.mark(key);
            self.cancel_pending(key);
            return;
        }
        let at_ms = browser_use::now_ms();
        let buffer = self.diagnostics.entry(key).or_default();
        match event.method.as_str() {
            "Runtime.consoleAPICalled"
            | "Runtime.exceptionThrown"
            | "Log.entryAdded"
            | "Network.requestWillBeSent"
            | "Network.responseReceived"
            | "Network.loadingFinished"
            | "Network.loadingFailed" => buffer.ingest(&event.method, &params, at_ms),
            "Target.attachedToTarget" => {
                let session = params
                    .get("sessionId")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let info = params.get("targetInfo");
                let kind = info
                    .and_then(|info| info.get("type"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let target_id = info
                    .and_then(|info| info.get("targetId"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let url = info
                    .and_then(|info| info.get("url"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                if kind == "iframe" && !session.is_empty() && !target_id.is_empty() {
                    self.sessions.entry(key).or_default().insert(
                        target_id.to_owned(),
                        CdpChildSession {
                            frame_id: target_id.to_owned(),
                            session_id: session.to_owned(),
                            url: url.to_owned(),
                        },
                    );
                    if let (Some(runtime), Some(identity)) =
                        (self.runtime.as_ref(), self.targets.get(&key))
                    {
                        let _ = runtime.send_devtools_in_session(
                            &identity.target,
                            session,
                            "Runtime.runIfWaitingForDebugger",
                            None,
                        );
                    }
                }
                dozer_core::log_info!(
                    super::LOG,
                    "CEF attached target: session={session} type={kind} target={target_id} url={url}"
                );
            }
            "Target.detachedFromTarget" => {
                let session = params
                    .get("sessionId")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                if let Some(sessions) = self.sessions.get_mut(&key) {
                    sessions.retain(|_, child| child.session_id != session);
                }
                dozer_core::log_info!(super::LOG, "CEF detached target: session={session}");
            }
            "Page.frameAttached" => {
                let frame = params
                    .get("frameId")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let parent = params
                    .get("parentFrameId")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                if !frame.is_empty() {
                    self.frame_parents
                        .entry(key)
                        .or_default()
                        .insert(frame.to_owned(), parent.to_owned());
                }
                dozer_core::log_info!(
                    super::LOG,
                    "CEF frame attached: frame={frame} parent={parent}"
                );
            }
            "Page.frameDetached" => {
                let frame = params
                    .get("frameId")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                if !frame.is_empty() {
                    if let Some(parents) = self.frame_parents.get_mut(&key) {
                        parents.remove(frame);
                    }
                    if let Some(sessions) = self.sessions.get_mut(&key) {
                        sessions.remove(frame);
                    }
                }
                dozer_core::log_info!(super::LOG, "CEF frame detached: frame={frame}");
            }
            _ => {}
        }
    }

    /// A line from the host itself (not the page) in the target's diagnostics, so
    /// an agent reading them learns what the host did on its behalf.
    fn host_note(&mut self, key: TargetKey, message: &str) {
        let mut entry = DiagnosticEntry::new(browser_use::now_ms(), "console", message.to_owned());
        entry.detail = Some("source=dozer-host".to_owned());
        self.diagnostics.entry(key).or_default().push(entry);
    }

    /// Turn chooser interception on while an agent action runs on a target and off
    /// shortly after it, see [`chooser_step`]. Runs before each poll drains results,
    /// so the command that enables it is queued ahead of the action's input events.
    fn update_chooser_interception(&mut self) {
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        let now = Instant::now();
        for (key, identity) in &self.targets {
            let state = self
                .takeover
                .get(key)
                .map(|tracker| tracker.state())
                .unwrap_or_default();
            let agent = state == browser_use::takeover::TakeoverState::AgentOperating;
            let person = matches!(
                state,
                browser_use::takeover::TakeoverState::UserTakingOver
                    | browser_use::takeover::TakeoverState::AwaitingUser
            );
            let armed = self.chooser_armed.get(key).copied();
            match chooser_step(agent, person, armed, now) {
                ChooserStep::Arm | ChooserStep::Refresh => {
                    if armed.is_none() {
                        let _ = runtime.send_devtools(
                            &identity.target,
                            "Page.setInterceptFileChooserDialog",
                            Some(&chooser_intercept_params(true)),
                        );
                    }
                    self.chooser_armed.insert(*key, now + CHOOSER_GRACE);
                }
                ChooserStep::Disarm => {
                    let _ = runtime.send_devtools(
                        &identity.target,
                        "Page.setInterceptFileChooserDialog",
                        Some(&chooser_intercept_params(false)),
                    );
                    self.chooser_armed.remove(key);
                }
                ChooserStep::Keep => {}
            }
        }
    }

    /// The dialog hint for a target of this backend, see [`dialog_block_message`].
    fn dialog_hint(&self, key: &TargetKey) -> Option<String> {
        let identity = self.targets.get(key)?;
        let runtime = self.runtime.as_ref()?;
        dialog_block_message(&runtime.pending_dialogs(), &identity.target)
    }

    fn diagnostics_report(
        &self,
        key: &TargetKey,
        filter: Option<&str>,
        page: u32,
        since_ms: Option<u64>,
        until_ms: Option<u64>,
    ) -> browser_use::v2::DiagnosticsV2 {
        use browser_use::v2::{DIAGNOSTICS_PAGE_SIZE, DiagnosticV2, DiagnosticsV2};
        let empty = DiagnosticsBuffer::default();
        let buffer = self.diagnostics.get(key).unwrap_or(&empty);
        let matching = select_entries(&buffer.entries, filter, since_ms, until_ms);
        let start = (page as usize).saturating_mul(DIAGNOSTICS_PAGE_SIZE);
        let entries = matching
            .iter()
            .skip(start)
            .take(DIAGNOSTICS_PAGE_SIZE)
            .map(|entry| DiagnosticV2 {
                at_ms: entry.at_ms,
                kind: entry.kind.to_owned(),
                message: entry.message.clone(),
                url: entry.url.clone(),
                detail: entry.detail.clone(),
                status: entry.status,
                duration_ms: entry.duration_ms,
                resource_type: entry.resource_type.clone(),
            })
            .collect();
        DiagnosticsV2 {
            entries,
            dropped: buffer.dropped,
            truncated: matching.len() > start + DIAGNOSTICS_PAGE_SIZE,
            requests: buffer.requests_total,
        }
    }

    fn route_devtools(&mut self, result: &bytehost_browser_cef::runtime::DevToolsResult) {
        if self.clear_waiting.remove(&result.id) {
            self.clear_results.insert(result.id, result.body.clone());
            return;
        }
        if result.method.as_deref() == Some("Runtime.evaluate")
            && let Some((key, deadline)) = self.pending_auth_probe.remove(&result.id)
        {
            self.finish_auth_probe(key, deadline, &result.body);
            return;
        }
        if let Some(pending) = self.pending_native.remove(&result.id) {
            self.continue_native(pending, &result.body);
            return;
        }
        if let Some(pending) = self.pending_native_input.remove(&result.id) {
            let result = self.finish_native_input(pending, &result.body);
            let _ = self
                .proxy
                .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            return;
        }
        if let Some(pending) = self.pending_native_wait.remove(&result.id) {
            self.continue_native_wait(pending, &result.body);
            return;
        }
        if let Some(pending) = self.pending_native_drag.remove(&result.id) {
            self.continue_native_drag(pending, &result.body);
            return;
        }
        if let Some(pending) = self.pending_native_upload.remove(&result.id) {
            if let Some(result) = self.continue_native_upload(pending, &result.body) {
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
            return;
        }
        if let Some(pending) = self.pending_native_frames.remove(&result.id) {
            if let Some(result) = self.continue_native_frames(pending, &result.body) {
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
            return;
        }
        if let Some(pending) = self.pending_native_ax.remove(&result.id) {
            let result = self.finish_native_ax(pending, &result.body);
            let _ = self
                .proxy
                .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            return;
        }
        if let Some(pending) = self.pending_native_element_capture.remove(&result.id) {
            if let Some(result) = self.continue_native_element_capture(pending, &result.body) {
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
            return;
        }
        if let Some(pending) = self.pending_capture_probe.remove(&result.id) {
            if let Some(outcome) = self.continue_capture_probe(pending, &result.body) {
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(outcome)));
            }
            return;
        }
        if let Some(pending) = self.pending_native_capture.remove(&result.id) {
            let outcome = self.finish_native_capture(&pending, &result.body);
            let _ = self
                .proxy
                .send_event(Message::BrowserV2ResultReady(Box::new(outcome)));
            return;
        }
        if let Some(pending) = self.pending_v2_observe.remove(&result.id) {
            if let Some(outcome) = self.continue_v2_observe(pending, &result.body) {
                let _ = self
                    .proxy
                    .send_event(Message::BrowserCommandCompleted(outcome));
            }
            return;
        }
        if let Some(pending) = self.pending_v2_ax.remove(&result.id) {
            let outcome = self.finish_v2_ax(pending, &result.body);
            let _ = self
                .proxy
                .send_event(Message::BrowserCommandCompleted(outcome));
            return;
        }
        if result.method.as_deref() == Some("Runtime.evaluate")
            && let Some(pending) = self.pending_input.remove(&result.id)
        {
            let key = self
                .targets
                .iter()
                .find(|(_, identity)| **identity == pending.identity)
                .map(|(key, _)| *key);
            let outcome = self.finish_input(&pending, &result.body);
            if let Some(key) = key {
                apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
                    tracker.agent_finished()
                });
            }
            let _ = self
                .proxy
                .send_event(Message::BrowserCommandCompleted(outcome));
            return;
        }
        if result.method.as_deref() == Some("Runtime.evaluate")
            && let Some(pending) = self.pending_legacy.remove(&result.id)
        {
            let command = pending.command;
            let ready = self.runtime.as_ref().is_some_and(|runtime| {
                runtime
                    .targets()
                    .iter()
                    .any(|target| target.identity == pending.identity && !target.loading)
            });
            let outcome = if Instant::now() >= pending.deadline
                || command.expires_at_ms <= browser_use::now_ms()
                || !ready
            {
                browser_use::BrowserOutcome::error(
                    &command,
                    "page_not_ready",
                    "Observe expired or the page changed during evaluation; observe again",
                )
            } else {
                match evaluate_payload(&result.body) {
                    Ok(value) => browser_use::decode_dom_result(&command, &value),
                    Err(error) => {
                        // Only engine diagnostics: never log page text or exception
                        // stacks here (the GUI log is persisted on disk).
                        dozer_core::log_debug!(
                            super::LOG,
                            "CEF evaluate failed: code={} cdp_code={:?}",
                            error.code,
                            error.cdp_code
                        );
                        browser_use::BrowserOutcome::error(&command, error.code, error.message)
                    }
                }
            };
            let _ = self
                .proxy
                .send_event(Message::BrowserCommandCompleted(outcome));
            return;
        }
        // Cancelled commands may complete late. Never reinterpret their body
        // as autotest output or log page content after ownership was released.
        if self.shutting_down || (self.autotest_url.is_none() && self.autotest_shot.is_none()) {
            return;
        }
        dozer_core::log_info!(
            super::LOG,
            "CEF devtools result: id={} method={:?} bytes={}",
            result.id,
            result.method,
            result.body.len()
        );
        match result.method.as_deref() {
            Some("Runtime.evaluate") => {
                dozer_core::log_info!(super::LOG, "CEF autotest evaluate: {}", result.body);
            }
            Some("Page.captureScreenshot") => {
                let Some(path) = self.autotest_shot.as_ref() else {
                    return;
                };
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&result.body) else {
                    return;
                };
                let Some(data) = value
                    .get("result")
                    .and_then(|result| result.get("data"))
                    .and_then(|data| data.as_str())
                else {
                    return;
                };
                use base64::Engine as _;
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                    let _ =
                        std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
                    match std::fs::write(path, &bytes) {
                        Ok(()) => dozer_core::log_info!(
                            super::LOG,
                            "CEF autotest screenshot: {} ({} bytes)",
                            path.display(),
                            bytes.len()
                        ),
                        Err(error) => dozer_core::log_error!(
                            super::LOG,
                            "CEF autotest screenshot failed: {error}"
                        ),
                    }
                }
            }
            _ => {}
        }
    }

    fn route_event(&mut self, event: EventEnvelope) {
        let Some(identity) = event.identity.as_ref() else {
            return;
        };
        let Some((event_context, tab)) = self.tab_by_target.get(identity.target.as_str()).copied()
        else {
            return;
        };
        let context = event_context;
        let key = TargetKey { context, tab };
        if self.targets.get(&key) != Some(identity) {
            return;
        }
        if matches!(event.event, BrowserEvent::TargetClosed { .. }) {
            self.targets.remove(&key);
            self.tab_by_target.remove(identity.target.as_str());
            self.documents.remove(&key);
            self.last_snapshot.remove(&key);
            self.diagnostics.remove(&key);
            self.frame_contexts.remove(&key);
            self.frame_offsets.remove(&key);
            self.auth_challenges.remove(&key);
            self.cert_holds.remove(&key);
            self.last_url.remove(&key);
            self.closing.remove(&key);
            self.crashed.clear(&key);
            self.visible.remove(&key);
            self.chooser_armed.remove(&key);
            self.openers.forget(&key);
            self.detached.remove(identity.target.as_str());
            self.cancel_pending(key);
            return;
        }
        if matches!(event.event, BrowserEvent::TargetCreated { .. })
            && (self.closing.contains(&key) || self.shutting_down)
        {
            self.detach_surface(&key);
            return;
        }
        if self.shutting_down || self.closing.contains(&key) {
            return;
        }
        if let BrowserEvent::NavigationFailed {
            url,
            is_main: true,
            code,
            ..
        } = &event.event
            && is_certificate_error(*code)
        {
            dozer_core::log_info!(
                super::LOG,
                "CEF certificate error: tab={} code={code}; waiting for the person",
                key.tab
            );
            self.cert_holds.insert(key, url.to_string());
            self.auth_challenges
                .insert(key, "certificate_error".to_owned());
            apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
                tracker.awaiting_user()
            });
        }
        match event.event {
            // 页面请求新页签/新窗口(`target="_blank"` / 用户手势 `window.open`)。
            // 原生新标签已被运行时拦截;这里转成面板的新页签请求,与 WebKit 路径的
            // `Message::BrowserNewWindow` 同一条通路(`update.rs` 按 `is_home()` 路由)。
            BrowserEvent::NewTabRequested { url } => {
                let opener = target_ref_for(&self.instance, identity);
                self.openers
                    .record_request(event_context, &url, opener, Instant::now());
                let _ = self.proxy.send_event(Message::BrowserCefNewWindow {
                    context: event_context,
                    url,
                });
            }
            BrowserEvent::NavigationStarted { url, is_main } => {
                release_cert_hold(
                    &mut self.cert_holds,
                    &mut self.auth_challenges,
                    key,
                    &url,
                    is_main,
                );
                dozer_core::log_info!(
                    super::LOG,
                    "CEF navigation started: tab={tab} main={is_main} url={url}"
                );
            }
            BrowserEvent::TargetCreated { .. } => {
                if let Some(runtime) = self.runtime.as_ref()
                    && let Ok(handle) = runtime.view_handle(&identity.target)
                {
                    dozer_core::log_info!(
                        super::LOG,
                        "CEF target view: tab={tab} view={handle:#x}"
                    );
                }
                // Enable diagnostics here, not right after create: the
                // DevTools agent only accepts domain commands once
                // OnAfterCreated has published the browser.
                if let Some(runtime) = self.runtime.as_ref() {
                    for method in [
                        "Runtime.enable",
                        "Log.enable",
                        "Network.enable",
                        // `Inspector.targetCrashed` is how a dead renderer shows up here.
                        "Inspector.enable",
                    ] {
                        if let Err(error) = runtime.send_devtools(&identity.target, method, None) {
                            dozer_core::log_error!(
                                super::LOG,
                                "CEF diagnostics {method} failed: {error}"
                            );
                        }
                    }
                    // CEF 156 attaches an OOPIF target and detaches it ~2ms
                    // later even with waitForDebuggerOnStart +
                    // runIfWaitingForDebugger, and the page session's frame
                    // tree excludes it. Flat sessions stay available in the
                    // seam but auto-attach is disabled until CEF supports it.
                    let _ = runtime.send_devtools(&identity.target, "Page.enable", None);
                }
            }
            BrowserEvent::NavigationReady {
                url,
                is_main: true,
                document,
                ..
            } => {
                self.documents.insert(key, document.to_string());
                self.crashed.clear(&key);
                self.last_snapshot.remove(&key);
                dozer_core::log_info!(super::LOG, "CEF navigation ready: tab={tab} url={url}");
                if cert_hold_applies(self.cert_holds.get(&key), &url) {
                    // The certificate interstitial of the failed navigation: keep waiting
                    // for the person; probing it would find no login field and release.
                } else {
                    self.cert_holds.remove(&key);
                    self.start_auth_probe(key, identity);
                }
                if let (Some(path), Some(runtime)) =
                    (self.autotest_shot.clone(), self.runtime.as_ref())
                    && !self.autotest_captured
                {
                    self.autotest_captured = true;
                    let _ = runtime.send_devtools(&identity.target, "Page.enable", None);
                    let _ = runtime.send_devtools(
                        &identity.target,
                        "Runtime.evaluate",
                        Some(&serde_json::json!({
                            "expression": "JSON.stringify({title:document.title,url:location.href,body:(document.body&&document.body.innerText||'').slice(0,200)})",
                            "returnByValue": true,
                        })),
                    );
                    let _ = runtime.send_devtools(
                        &identity.target,
                        "Page.captureScreenshot",
                        Some(&serde_json::json!({"format": "png"})),
                    );
                    let _ = path;
                }
                let _ = self
                    .proxy
                    .send_event(Message::BrowserCefEvent(CefPageEvent {
                        context,
                        tab,
                        identity: identity.clone(),
                        page: CefPageUpdate::Navigated(url),
                    }));
            }
            BrowserEvent::UrlChanged { url, is_main: true } => {
                let _ = self
                    .proxy
                    .send_event(Message::BrowserCefEvent(CefPageEvent {
                        context,
                        tab,
                        identity: identity.clone(),
                        page: CefPageUpdate::Navigated(url),
                    }));
            }
            BrowserEvent::TitleChanged { title } => {
                dozer_core::log_info!(super::LOG, "CEF title: tab={tab} title={title}");
                let _ = self
                    .proxy
                    .send_event(Message::BrowserCefEvent(CefPageEvent {
                        context,
                        tab,
                        identity: identity.clone(),
                        page: CefPageUpdate::Title(title),
                    }));
            }
            BrowserEvent::NavigationFailed {
                url,
                message,
                is_main: true,
                code,
            } if code != -3 => {
                let _ = self.proxy.send_event(Message::Toast(
                    crate::extensions::toast::Message::Push {
                        scope: super::LOG,
                        level: crate::extensions::toast::Level::Warning,
                        text: dozer_model::LocalizedText::keyed(
                            crate::i18n::HOST_OWNER,
                            "web.nav_failed",
                            "The page failed to load: {url}",
                        )
                        .with_arg("url", format!("{url} ({message})")),
                        key: Some("web.nav_failed".into()),
                    },
                ));
            }
            BrowserEvent::RendererCrashed => {
                dozer_core::log_warn!(
                    super::LOG,
                    "CEF renderer crashed: tab={tab}; in-flight operations end as target_unavailable"
                );
                // A dead renderer never answers DevTools: end what is in flight now and refuse
                // new work until a new document commits (crash.rs).
                self.crashed.mark(key);
                self.cancel_pending(key);
                let _ = self.proxy.send_event(Message::Toast(
                    crate::extensions::toast::Message::Push {
                        scope: super::LOG,
                        level: crate::extensions::toast::Level::Error,
                        text: dozer_model::LocalizedText::keyed(
                            crate::i18n::HOST_OWNER,
                            "web.renderer_crashed",
                            "The browser page crashed. Reload to recover.",
                        ),
                        key: Some("web.renderer_crashed".into()),
                    },
                ));
            }
            _ => {}
        }
    }

    /// Wipe ALL site data of one scope (cookies, localStorage, IndexedDB, caches, ...).
    /// A human action: it is deliberately NOT reachable from `run_v2`/MCP (an agent must not be
    /// able to log the user out); the panel UI (P1 Task 5) is the only caller.
    ///
    /// Mechanism (measured 2026-12-05, see `scripts/cef/run-clear-scope-acceptance.py`):
    /// CEF 156 exposes no "clear site data" API and `bytehost-browser-cef` keeps each scope's
    /// `RequestContext` private for the whole run, so deleting `profiles/project-<key>` while
    /// it is open would corrupt live SQLite files and be recreated from memory. We therefore
    /// go through the DevTools of one live target of the scope (`Network.clearBrowserCookies`,
    /// `Network.clearBrowserCache`, `Storage.clearDataForOrigin(all)` per origin), which acts on
    /// the target's own storage partition only. `Storage.clearDataForOrigin` has no wildcard
    /// (`"*"` is rejected as an invalid URL), so origins are the union of the scope's open
    /// pages, every origin the scope loaded this run and `http(s)://<domain>` of every cookie
    /// (`Network.getAllCookies`). KNOWN GAP: cookie-less localStorage/IndexedDB of a site that
    /// was neither open, nor visited this run, nor left a cookie is not found; closing it needs
    /// a bytehost API to drop a scope's context and delete its directory.
    ///
    /// Order differs from the plan on purpose: the only conduit to the profile is a live
    /// target, so targets close AFTER the wipe, and pages are first sent to `about:blank` so
    /// no script re-writes storage between wipe and close: (1) cancel the scope's pending
    /// agent operations (they fail with `target_unavailable`), mark its targets closing so new
    /// operations cannot resolve them, (2) blank the pages, (3) wipe, (4) close the targets
    /// (panel tabs recreate them against the empty profile), (5) drop snapshots/documents so
    /// old refs go stale. Other scopes are never touched. Blocks the UI thread up to ~15 s.
    pub fn clear_scope_storage(
        &mut self,
        scope: &browser_use::v2::Scope,
    ) -> Result<(), (browser_use::v2::ErrorClassV2, String)> {
        use browser_use::v2::ErrorClassV2;
        let Some(context) = context_for_scope(scope) else {
            return Err((ErrorClassV2::InvalidParams, "Invalid project scope".into()));
        };
        if self.runtime.is_none() {
            return Err((
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized".into(),
            ));
        }
        let keys = keys_in_context(&self.targets, context);
        run_clear_sequence(self, context, &keys)
    }

    /// The scope badge menu's confirmed "clear site data" (the panel's active scope: `None` =
    /// the home page's Global scope, `Some(id)` = project `p<id>`). Panel UI is the only caller.
    pub fn clear_panel_scope(&mut self, project_id: Option<i64>) -> Result<ClearReceipt, String> {
        let scope = match project_id {
            None => browser_use::v2::Scope::Global,
            Some(id) => browser_use::v2::Scope::Project {
                project: browser_use::v2::ProjectKey::new(format!("p{id}"))
                    .map_err(|error| format!("{error:?}"))?,
            },
        };
        // 先登记「下次启动删整目录」:当场清理只清得到有 cookie 的站点。登记失败不挡当场清理。
        let (queue_file, _) = pending_wipe::paths(&dozer_core::paths::state_dir());
        let receipt = match pending_wipe::queue(
            &queue_file,
            &pending_wipe::segment_for_panel_scope(project_id),
        ) {
            Ok(()) => ClearReceipt::RestartCleanupQueued,
            Err(error) => {
                dozer_core::log_warn!(super::LOG, "无法登记重启后的站点数据清理: {error}");
                ClearReceipt::RestartCleanupUnavailable
            }
        };
        self.clear_scope_storage(&scope)
            .map(|()| receipt)
            .map_err(|(class, message)| format!("{}: {message}", class.code()))
    }

    pub fn nav(&mut self, tab: usize, action: browser::NavAction) {
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        let Some(context) = self.current else {
            return;
        };
        let key = TargetKey { context, tab };
        if matches!(action, browser::NavAction::Refresh) {
            self.create_failures.remove(&key);
        }
        let Some(identity) = self.targets.get(&key).cloned() else {
            return;
        };
        let result = match action {
            browser::NavAction::Back => runtime.go_back(&identity),
            browser::NavAction::Forward => runtime.go_forward(&identity),
            browser::NavAction::Refresh => runtime.reload(&identity),
        };
        if let Err(error) = result {
            dozer_core::log_error!(super::LOG, "CEF 导航失败: {error}");
        }
    }

    /// The context and panel tab id an engine target belongs to, wherever that
    /// context is on screen or not.
    pub fn tab_for_target(&self, target_ref: &str) -> Option<(Context, usize)> {
        self.tab_by_target.get(target_suffix(target_ref)).copied()
    }

    pub fn focus(&mut self, tab: usize) -> bool {
        let Some(runtime) = self.runtime.as_ref() else {
            return false;
        };
        let Some(context) = self.current else {
            return false;
        };
        let Some(identity) = self.targets.get(&TargetKey { context, tab }) else {
            return false;
        };
        runtime.set_focus(identity, true).is_ok()
    }

    fn start_auth_probe(&mut self, key: TargetKey, identity: &TargetIdentity) {
        let state = self
            .takeover
            .get(&key)
            .map(|tracker| tracker.state())
            .unwrap_or_default();
        if matches!(
            state,
            browser_use::takeover::TakeoverState::UserTakingOver
                | browser_use::takeover::TakeoverState::AgentOperating
        ) {
            return;
        }
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        let params = serde_json::json!({
            "expression": AUTH_PROBE_SCRIPT,
            "returnByValue": true,
            "awaitPromise": false,
            "timeout": 1000,
        });
        if let Ok(id) = runtime.send_devtools(&identity.target, "Runtime.evaluate", Some(&params)) {
            self.pending_auth_probe
                .insert(id, (key, Instant::now() + Duration::from_millis(1500)));
        }
    }

    fn finish_auth_probe(&mut self, key: TargetKey, deadline: Instant, body: &str) {
        if Instant::now() >= deadline {
            return;
        }
        let reason = evaluate_payload(body)
            .ok()
            .and_then(|payload| serde_json::from_str::<serde_json::Value>(&payload).ok())
            .and_then(|value| {
                value
                    .get("auth")
                    .and_then(|auth| auth.as_str())
                    .map(str::to_owned)
            });
        let state = self
            .takeover
            .get(&key)
            .map(|tracker| tracker.state())
            .unwrap_or_default();
        use browser_use::takeover::TakeoverState;
        match (reason, state) {
            (Some(_), TakeoverState::UserTakingOver | TakeoverState::AgentOperating) => {}
            (Some(reason), _) => {
                dozer_core::log_info!(
                    super::LOG,
                    "CEF auth challenge: tab={} reason={reason}",
                    key.tab
                );
                self.auth_challenges.insert(key, reason);
                apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
                    tracker.awaiting_user()
                });
            }
            (None, TakeoverState::AwaitingUser) => {
                self.auth_challenges.remove(&key);
                apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
                    tracker.observed()
                });
            }
            (None, _) => {}
        }
    }

    /// Panel "hand back to Agent": drop user ownership but keep the write gate
    /// until the agent observes the page again.
    pub fn resume_agent(&mut self, tab: usize) {
        let Some(context) = self.current else {
            return;
        };
        let key = TargetKey { context, tab };
        self.auth_challenges.remove(&key);
        self.cert_holds.remove(&key);
        apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
            tracker.resume_by_user()
        });
    }

    fn ensure_user_input_monitor(&mut self, parent: usize) {
        self.user_input.lock().unwrap().parent = parent;
        if self.monitor.is_some() {
            return;
        }
        #[cfg(target_os = "macos")]
        {
            let proxy = self.proxy.clone();
            self.monitor = install_event_monitor(Arc::clone(&self.user_input), move || {
                let _ = proxy.send_event(Message::BrowserFindShortcut);
            });
        }
    }

    fn refresh_user_input_views(&self) {
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        let views: Vec<(usize, TargetKey)> = self
            .visible
            .iter()
            .filter_map(|key| {
                let identity = self.targets.get(key)?;
                let handle = runtime.view_handle(&identity.target).ok()?;
                (handle != 0).then_some((handle, *key))
            })
            .collect();
        let unseen: Vec<usize> = self
            .targets
            .iter()
            .filter(|(key, _)| !self.visible.contains(key))
            .filter_map(|(_, identity)| runtime.view_handle(&identity.target).ok())
            .filter(|handle| *handle != 0)
            .collect();
        let mut signal = self.user_input.lock().unwrap();
        signal.views = views;
        signal.unseen = unseen;
    }

    fn drain_user_input(&mut self) {
        let updates: Vec<(TargetKey, u64)> = {
            let signal = self.user_input.lock().unwrap();
            signal.seq.iter().map(|(key, seq)| (*key, *seq)).collect()
        };
        for (key, seq) in updates {
            let seen = self.user_input_seen.entry(key).or_insert(0);
            if seq > *seen {
                *seen = seq;
                self.note_user_input(key);
            }
        }
    }

    /// Real input reached the page. Cancel unexecuted writes and require a
    /// fresh observation before the agent may write again.
    fn note_user_input(&mut self, key: TargetKey) {
        let interrupted = self.takeover.get(&key).is_some_and(|tracker| {
            tracker.state() == browser_use::takeover::TakeoverState::AgentOperating
        });
        apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
            tracker.user_input();
        });
        dozer_core::log_info!(
            super::LOG,
            "CEF user takeover: tab={} ctx={:?} interrupted={interrupted} state={:?}",
            key.tab,
            key.context,
            self.takeover.get(&key).map(|tracker| tracker.state())
        );
        let native_ids: Vec<i32> = self
            .pending_native_input
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in native_ids {
            if let Some(pending) = self.pending_native_input.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let result = browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    browser_use::v2::OperationStateV2::Failed,
                    browser_use::v2::BrowserErrorV2::new(
                        browser_use::v2::ErrorClassV2::UserInterrupted,
                        "The person took over the page; observe again before writing",
                    ),
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
        // A wait is cancelled too: the person owns the page now, so do not keep
        // polling it. A drag in flight puts its button back up first.
        self.cancel_timed(
            key,
            browser_use::v2::ErrorClassV2::UserInterrupted,
            "The person took over the page; observe again before continuing",
            false,
        );
        let legacy_ids: Vec<i32> = self
            .pending_input
            .iter()
            .filter(|(_, pending)| {
                pending.command.tab_id == Some(key.tab)
                    && key.context.project_id == Some(pending.command.project_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in legacy_ids {
            if let Some(pending) = self.pending_input.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let _ = self.proxy.send_event(Message::BrowserCommandCompleted(
                    browser_use::BrowserOutcome::error(
                        &pending.command,
                        "user_interrupted",
                        "The person took over the page; observe again before writing",
                    ),
                ));
            }
        }
    }

    /// Isolated acceptance only: deliver one real AppKit mouse-down through
    /// `NSApplication.sendEvent` so the local monitor sees a user event. Never
    /// enabled in normal runs (env-gated).
    fn maybe_autotest_user_input(&mut self) {
        let by_file = self
            .autotest_user_input_file
            .as_ref()
            .is_some_and(|file| file.exists());
        if !by_file && (!self.autotest_user_input || self.autotest_user_input_sent) {
            return;
        }
        #[cfg(target_os = "macos")]
        {
            use objc2::MainThreadMarker;
            use objc2_app_kit::{
                NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSView,
            };
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let views = self.user_input.lock().unwrap().views.clone();
            let ready = views
                .iter()
                .any(|(_, key)| self.documents.contains_key(key));
            if !ready {
                return;
            }
            let at = *self
                .autotest_user_input_at
                .get_or_insert_with(|| Instant::now() + self.autotest_user_input_delay);
            if !by_file && Instant::now() < at {
                return;
            }
            for (handle, _) in views {
                if handle == 0 {
                    continue;
                }
                let view = unsafe { &*(handle as *const NSView) };
                let Some(window) = view.window() else {
                    continue;
                };
                let bounds = view.bounds();
                let center = objc2_foundation::NSPoint::new(
                    bounds.size.width / 2.0,
                    bounds.size.height / 2.0,
                );
                let location = view.convertPoint_toView(center, None);
                let event = {
                    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                        NSEventType::LeftMouseDown,
                        location,
                        NSEventModifierFlags::empty(),
                        0.0,
                        window.windowNumber(),
                        None,
                        1,
                        1,
                        0.0,
                    )
                };
                let Some(event) = event else {
                    continue;
                };
                {
                    NSApplication::sharedApplication(mtm).sendEvent(&event);
                    let up = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                        NSEventType::LeftMouseUp,
                        location,
                        NSEventModifierFlags::empty(),
                        0.0,
                        window.windowNumber(),
                        None,
                        1,
                        1,
                        0.0,
                    );
                    if let Some(up) = up {
                        NSApplication::sharedApplication(mtm).sendEvent(&up);
                    }
                }
                self.autotest_user_input_sent = true;
                if by_file && let Some(file) = &self.autotest_user_input_file {
                    let _ = std::fs::remove_file(file);
                }
                dozer_core::log_info!(
                    super::LOG,
                    "CEF autotest user input: synthetic NSEvent click"
                );
                break;
            }
        }
    }

    fn remove_user_input_monitor(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(monitor) = self.monitor.take()
            && objc2::MainThreadMarker::new().is_some()
        {
            unsafe { objc2_app_kit::NSEvent::removeMonitor(&monitor) };
        }
    }

    pub fn find(&mut self, tab: usize, query: &str, backwards: bool) -> bool {
        let Some(runtime) = self.runtime.as_ref() else {
            return false;
        };
        let Some(context) = self.current else {
            return false;
        };
        let Some(identity) = self.targets.get(&TargetKey { context, tab }) else {
            return false;
        };
        let find_next = self
            .last_find
            .as_ref()
            .is_some_and(|(last_tab, last)| *last_tab == tab && last == query);
        self.last_find = Some((tab, query.to_owned()));
        runtime
            .find(identity, query, !backwards, false, find_next)
            .is_ok()
    }

    pub fn clear_find(&mut self, tab: usize) {
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        let Some(context) = self.current else {
            return;
        };
        self.last_find = None;
        if let Some(identity) = self.targets.get(&TargetKey { context, tab }) {
            let _ = runtime.stop_finding(identity, true);
        }
    }

    pub fn zoom_all(&mut self, scale: f64) {
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        // CEF zoom levels: 0 = 100%, +1 = 120%.
        let level = (scale.max(0.1).ln() / 1.2_f64.ln()).clamp(-8.0, 8.0);
        for identity in self.targets.values() {
            let _ = runtime.set_zoom(identity, level);
        }
    }

    /// Legacy Browser Use adapter: only `observe` is bridged to CEF for now.
    /// Click/fill stay unsupported until the v2 engine-input path (T5).
    pub fn observe_legacy(
        &mut self,
        command: &browser_use::BrowserCommand,
    ) -> Option<browser_use::BrowserOutcome> {
        let error = |code: &str, message: &str| {
            Some(browser_use::BrowserOutcome::error(command, code, message))
        };
        if command.expires_at_ms <= browser_use::now_ms() {
            return error("timeout", "Command expired before execution");
        }
        let Some(context) = self.current else {
            return error("browser_unavailable", "No active browser context");
        };
        let Some(tab) = command.tab_id else {
            return error("invalid_params", "observe requires tab_id");
        };
        let key = TargetKey { context, tab };
        if self.create_failures.contains_key(&key) {
            return error(
                "target_creation_failed",
                "This page could not be created; reload to retry",
            );
        }
        let Some(identity) = self.targets.get(&key).cloned() else {
            return error(
                "page_not_ready",
                "Page target is being created; observe again after it settles",
            );
        };
        let Some(script) = browser_use::dom_script(&command.action, command.expires_at_ms) else {
            return error("unsupported_action", "Unsupported browser operation");
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return error("browser_unavailable", "CEF runtime is not initialized");
        };
        // Reject before queuing CDP into a navigation without an execution
        // context; CEF can otherwise defer that evaluate until the load ends.
        if runtime
            .targets()
            .iter()
            .find(|target| target.identity == identity)
            .is_none_or(|target| target.loading)
        {
            return error(
                "page_not_ready",
                "Page is navigating; observe again after it settles",
            );
        }
        let params = serde_json::json!({
            "expression": script,
            "returnByValue": true,
            "awaitPromise": true,
            "timeout": 1000,
        });
        match runtime.send_devtools(&identity.target, "Runtime.evaluate", Some(&params)) {
            Ok(id) => {
                self.pending_legacy.insert(
                    id,
                    PendingObservation {
                        command: command.clone(),
                        identity: identity.clone(),
                        deadline: Instant::now()
                            + Duration::from_millis(
                                2000.min(
                                    command.expires_at_ms.saturating_sub(browser_use::now_ms()),
                                ),
                            ),
                    },
                );
                None
            }
            Err(error_value) => error("browser_unavailable", &error_value.to_string()),
        }
    }

    /// Transitional engine-input adapter for legacy click/fill/scroll (T5).
    ///
    /// The page script only resolves the selector, checks document identity and
    /// returns the element center; the host dispatches real CDP `Input.*`
    /// events. It never calls `el.click()`, assigns `value` or fires synthetic
    /// input/change events.
    pub fn input_legacy(
        &mut self,
        command: &browser_use::BrowserCommand,
    ) -> Option<browser_use::BrowserOutcome> {
        let error = |code: &str, message: &str| {
            Some(browser_use::BrowserOutcome::error(command, code, message))
        };
        if command.expires_at_ms <= browser_use::now_ms() {
            return error("timeout", "Command expired before execution");
        }
        let Some(context) = self.current else {
            return error("browser_unavailable", "No active browser context");
        };
        let Some(tab) = command.tab_id else {
            return error("invalid_params", "input requires tab_id");
        };
        let key = TargetKey { context, tab };
        if self.create_failures.contains_key(&key) {
            return error(
                "target_creation_failed",
                "This page could not be created; reload to retry",
            );
        }
        let Some(identity) = self.targets.get(&key).cloned() else {
            return error(
                "page_not_ready",
                "Page target is being created; observe again after it settles",
            );
        };
        if self
            .takeover
            .get(&key)
            .is_some_and(|tracker| tracker.can_write().is_err())
        {
            return error(
                "user_interrupted",
                "The person is using this page; observe again before writing",
            );
        }
        let Some(script) =
            browser_use::input_prepare_script(&command.action, command.expires_at_ms)
        else {
            return error("unsupported_action", "Unsupported browser operation");
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return error("browser_unavailable", "CEF runtime is not initialized");
        };
        if runtime
            .targets()
            .iter()
            .find(|target| target.identity == identity)
            .is_none_or(|target| target.loading)
        {
            return error(
                "page_not_ready",
                "Page is navigating; observe again after it settles",
            );
        }
        if !apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
            tracker.agent_started()
        }) {
            return error(
                "user_interrupted",
                "The person is using this page; observe again before writing",
            );
        }
        let params = serde_json::json!({
            "expression": script,
            "returnByValue": true,
            "awaitPromise": false,
            "timeout": 1000,
        });
        match runtime.send_devtools(&identity.target, "Runtime.evaluate", Some(&params)) {
            Ok(id) => {
                self.pending_input.insert(
                    id,
                    PendingInput {
                        command: command.clone(),
                        identity,
                        deadline: Instant::now()
                            + Duration::from_millis(
                                2000.min(
                                    command.expires_at_ms.saturating_sub(browser_use::now_ms()),
                                ),
                            ),
                    },
                );
                None
            }
            Err(error_value) => {
                apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
                    tracker.agent_finished()
                });
                error("browser_unavailable", &error_value.to_string())
            }
        }
    }

    /// Dispatch the engine input described by an `input_legacy` prepare reply.
    fn finish_input(&self, pending: &PendingInput, body: &str) -> browser_use::BrowserOutcome {
        let command = &pending.command;
        if Instant::now() >= pending.deadline || command.expires_at_ms <= browser_use::now_ms() {
            return browser_use::BrowserOutcome::error(
                command,
                "page_not_ready",
                "Input resolution expired; observe again",
            );
        }
        if self
            .targets
            .values()
            .all(|identity| identity != &pending.identity)
        {
            return browser_use::BrowserOutcome::error(
                command,
                "context_changed",
                "The tab closed before input was dispatched; observe again",
            );
        }
        let payload = match evaluate_payload(body).and_then(|value| {
            serde_json::from_str::<serde_json::Value>(&value).map_err(|_| EvaluateError {
                code: "invalid_result",
                message: "CEF input resolution returned invalid JSON",
                cdp_code: None,
            })
        }) {
            Ok(payload) => payload,
            Err(error) => {
                return browser_use::BrowserOutcome::error(command, error.code, error.message);
            }
        };
        if payload.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
            let code = payload
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("script_error");
            let message = payload
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Browser input was rejected by the page");
            return browser_use::BrowserOutcome::error(command, code, message);
        }
        let Some(runtime) = self.runtime.as_ref() else {
            return browser_use::BrowserOutcome::error(
                command,
                "browser_unavailable",
                "CEF runtime is not initialized",
            );
        };
        let dispatch = match &command.action {
            browser_use::BrowserAction::Click { .. }
            | browser_use::BrowserAction::ClickRef { .. } => {
                let x = payload.get("x").and_then(serde_json::Value::as_f64);
                let y = payload.get("y").and_then(serde_json::Value::as_f64);
                match (x, y) {
                    (Some(x), Some(y)) => {
                        dispatch_click(runtime, &pending.identity, x, y, ClickParams::plain_left())
                    }
                    _ => Err("CEF input resolution returned no click point".to_owned()),
                }
            }
            browser_use::BrowserAction::Fill { text, .. } => runtime
                .send_devtools(
                    &pending.identity.target,
                    "Input.insertText",
                    Some(&serde_json::json!({ "text": text })),
                )
                .map(|_| ())
                .map_err(|error| error.to_string()),
            browser_use::BrowserAction::Scroll { x, y, .. } => {
                let cx = payload.get("cx").and_then(serde_json::Value::as_f64);
                let cy = payload.get("cy").and_then(serde_json::Value::as_f64);
                match (cx, cy) {
                    (Some(cx), Some(cy)) => runtime
                        .send_devtools(
                            &pending.identity.target,
                            "Input.dispatchMouseEvent",
                            Some(&serde_json::json!({
                                "type": "mouseWheel",
                                "x": cx,
                                "y": cy,
                                "deltaX": x,
                                "deltaY": y,
                            })),
                        )
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                    _ => Err("CEF input resolution returned no scroll point".to_owned()),
                }
            }
            _ => Err("CEF input resolution for an unsupported action".to_owned()),
        };
        match dispatch {
            Ok(()) => browser_use::BrowserOutcome::success(
                command,
                serde_json::json!({
                    "status": "dispatched",
                    "document_id": payload
                        .get("document_id")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default(),
                }),
            ),
            Err(error_value) => {
                dozer_core::log_error!(super::LOG, "CEF input dispatch failed: {error_value}");
                browser_use::BrowserOutcome::error(
                    command,
                    "browser_unavailable",
                    "Could not dispatch engine input",
                )
            }
        }
    }

    /// v2 observation through the legacy transport (T7 first slice).
    ///
    /// Uses the host-tracked document identity, a per-observation snapshot id,
    /// the fixed v2 script and the host-side AX tree. Refs are returned but not
    /// yet accepted by click/fill, which still use CSS selectors.
    pub fn observe_v2(
        &mut self,
        command: &browser_use::BrowserCommand,
    ) -> Option<browser_use::BrowserOutcome> {
        let error = |code: &str, message: &str| {
            Some(browser_use::BrowserOutcome::error(command, code, message))
        };
        if command.expires_at_ms <= browser_use::now_ms() {
            return error("timeout", "Command expired before execution");
        }
        let Some(context) = self.current else {
            return error("browser_unavailable", "No active browser context");
        };
        let Some(tab) = command.tab_id else {
            return error("invalid_params", "observe_v2 requires tab_id");
        };
        let key = TargetKey { context, tab };
        if self.create_failures.contains_key(&key) {
            return error(
                "target_creation_failed",
                "This page could not be created; reload to retry",
            );
        }
        let Some(identity) = self.targets.get(&key).cloned() else {
            return error(
                "page_not_ready",
                "Page target is being created; observe again after it settles",
            );
        };
        let Some(document_id) = self.documents.get(&key).cloned() else {
            return error(
                "page_not_ready",
                "Page document is not ready; reload or navigate before observing",
            );
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return error("browser_unavailable", "CEF runtime is not initialized");
        };
        if runtime
            .targets()
            .iter()
            .find(|target| target.identity == identity)
            .is_none_or(|target| target.loading)
        {
            return error(
                "page_not_ready",
                "Page is navigating; observe again after it settles",
            );
        }
        self.next_snapshot += 1;
        let snapshot_id = format!("snap-{}-{}", identity.target, self.next_snapshot);
        let limits = browser_use::v2::LimitsV2::default();
        let script = browser_use::observe::observation_script(limits, &snapshot_id);
        let params = serde_json::json!({
            "expression": script,
            "returnByValue": true,
            "awaitPromise": false,
            "timeout": 1000,
        });
        match runtime.send_devtools(&identity.target, "Runtime.evaluate", Some(&params)) {
            Ok(id) => {
                self.pending_v2_observe.insert(
                    id,
                    PendingV2Observe {
                        command: command.clone(),
                        identity,
                        key,
                        document_id,
                        snapshot_id,
                        deadline: Instant::now()
                            + Duration::from_millis(
                                2000.min(
                                    command.expires_at_ms.saturating_sub(browser_use::now_ms()),
                                ),
                            ),
                    },
                );
                None
            }
            Err(error_value) => error("browser_unavailable", &error_value.to_string()),
        }
    }

    /// Decode the page payload, then fetch the host-side AX tree.
    fn continue_v2_observe(
        &mut self,
        pending: PendingV2Observe,
        body: &str,
    ) -> Option<browser_use::BrowserOutcome> {
        let command = &pending.command;
        if Instant::now() >= pending.deadline || command.expires_at_ms <= browser_use::now_ms() {
            return Some(browser_use::BrowserOutcome::error(
                command,
                "page_not_ready",
                "Observation expired; observe again",
            ));
        }
        if self
            .targets
            .values()
            .all(|identity| identity != &pending.identity)
        {
            return Some(browser_use::BrowserOutcome::error(
                command,
                "context_changed",
                "The tab closed before the observation completed; observe again",
            ));
        }
        let page_json = match evaluate_payload(body) {
            Ok(page_json) => page_json,
            Err(error) => {
                return Some(browser_use::BrowserOutcome::error(
                    command,
                    error.code,
                    error.message,
                ));
            }
        };
        let target = target_ref_for(&self.instance, &pending.identity);
        let seed = match browser_use::observe::ObservationSeed::new(
            target,
            pending.document_id.clone(),
            pending.snapshot_id.clone(),
            false,
        ) {
            Ok(seed) => seed,
            Err(_) => {
                return Some(browser_use::BrowserOutcome::error(
                    command,
                    "invalid_result",
                    "Observation identity could not be built",
                ));
            }
        };
        let observation = match browser_use::observe::decode_observation(
            &page_json,
            &seed,
            browser_use::v2::LimitsV2::default(),
        ) {
            Ok(observation) => observation,
            Err(error) => {
                dozer_core::log_debug!(super::LOG, "CEF observe_v2 decode failed: {error}");
                return Some(browser_use::BrowserOutcome::error(
                    command,
                    "invalid_result",
                    "CEF observation payload could not be decoded",
                ));
            }
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return Some(browser_use::BrowserOutcome::error(
                command,
                "browser_unavailable",
                "CEF runtime is not initialized",
            ));
        };
        let deadline = Instant::now()
            + Duration::from_millis(
                1000.min(command.expires_at_ms.saturating_sub(browser_use::now_ms())),
            );
        match runtime.send_devtools(
            &pending.identity.target,
            "Accessibility.getFullAXTree",
            Some(&serde_json::json!({})),
        ) {
            Ok(id) => {
                self.pending_v2_ax.insert(
                    id,
                    PendingV2Ax {
                        command: pending.command,
                        key: pending.key,
                        observation,
                        deadline,
                    },
                );
                None
            }
            Err(_) => Some(observation_outcome(&pending.command, &observation)),
        }
    }

    fn finish_v2_ax(&mut self, pending: PendingV2Ax, body: &str) -> browser_use::BrowserOutcome {
        let mut observation = pending.observation;
        if Instant::now() < pending.deadline {
            match browser_use::ax::decode_ax_tree(body, browser_use::ax::MAX_AX_NODES) {
                Ok(nodes) => observation.accessibility = nodes,
                Err(error) => {
                    dozer_core::log_debug!(super::LOG, "CEF AX decode failed: {error}");
                }
            }
        }
        self.last_snapshot
            .insert(pending.key, observation.snapshot_id.clone());
        observation_outcome(&pending.command, &observation)
    }

    /// Engine input for snapshot refs produced by `observe_v2`.
    ///
    /// The host validates target/generation, the current document (including the
    /// per-frame document prefix) and the last snapshot before the page checks
    /// connectivity and returns the element center. The actual click/fill is
    /// still CDP `Input.*`.
    pub fn ref_action(
        &mut self,
        command: &browser_use::BrowserCommand,
    ) -> Option<browser_use::BrowserOutcome> {
        let error = |code: &str, message: &str| {
            Some(browser_use::BrowserOutcome::error(command, code, message))
        };
        if command.expires_at_ms <= browser_use::now_ms() {
            return error("timeout", "Command expired before execution");
        }
        let Some(context) = self.current else {
            return error("browser_unavailable", "No active browser context");
        };
        let Some(tab) = command.tab_id else {
            return error("invalid_params", "ref actions require tab_id");
        };
        let key = TargetKey { context, tab };
        if self.create_failures.contains_key(&key) {
            return error(
                "target_creation_failed",
                "This page could not be created; reload to retry",
            );
        }
        let Some(identity) = self.targets.get(&key).cloned() else {
            return error(
                "page_not_ready",
                "Page target is being created; observe again after it settles",
            );
        };
        let element = match &command.action {
            browser_use::BrowserAction::ClickRef { element }
            | browser_use::BrowserAction::FillRef { element, .. } => element,
            _ => return error("unsupported_action", "Unsupported ref operation"),
        };
        let Some(main_document) = self.documents.get(&key).cloned() else {
            return error(
                "page_not_ready",
                "Page document is not ready; reload or navigate before acting",
            );
        };
        if let Some((code, message)) = ref_mismatch(
            &self.instance,
            &identity,
            &main_document,
            self.last_snapshot.get(&key).map(String::as_str),
            element,
        ) {
            return error(code, message);
        }
        let Some(runtime) = self.runtime.as_ref() else {
            return error("browser_unavailable", "CEF runtime is not initialized");
        };
        if runtime
            .targets()
            .iter()
            .find(|target| target.identity == identity)
            .is_none_or(|target| target.loading)
        {
            return error(
                "page_not_ready",
                "Page is navigating; observe again after it settles",
            );
        }
        let intent =
            matches!(command.action, browser_use::BrowserAction::FillRef { .. }).then_some("fill");
        let locator = browser_use::v2::LocatorV2::ElementRef {
            element: element.clone(),
        };
        let script =
            browser_use::locate::locator_script_for(&locator, &element.snapshot_id, intent);
        let params = serde_json::json!({
            "expression": script,
            "returnByValue": true,
            "awaitPromise": false,
            "timeout": 1000,
        });
        match runtime.send_devtools(&identity.target, "Runtime.evaluate", Some(&params)) {
            Ok(id) => {
                self.pending_input.insert(
                    id,
                    PendingInput {
                        command: command.clone(),
                        identity,
                        deadline: Instant::now()
                            + Duration::from_millis(
                                2000.min(
                                    command.expires_at_ms.saturating_sub(browser_use::now_ms()),
                                ),
                            ),
                    },
                );
                None
            }
            Err(error_value) => error("browser_unavailable", &error_value.to_string()),
        }
    }

    /// Native v2 Browser Use: execute an observe request end to end.
    ///
    /// Only `Observe` is wired in this slice; other actions return a typed
    /// unsupported_capability result. The target comes from the request or, when
    /// unambiguous, from the active scope's only live target.
    pub fn run_v2(
        &mut self,
        request: &browser_use::v2::BrowserRequestV2,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{ActionV2, ErrorClassV2, OperationStateV2};
        let fail = |status: OperationStateV2, class: ErrorClassV2, message: &str| {
            Some(browser_use::v2::BrowserResultV2::failure(
                request,
                status,
                browser_use::v2::BrowserErrorV2::new(class, message),
            ))
        };
        if matches!(request.action, ActionV2::TabList) {
            let context = match &request.scope {
                browser_use::v2::Scope::Project { project } => project
                    .as_str()
                    .strip_prefix('p')
                    .and_then(|id| id.parse::<i64>().ok())
                    .map(|project_id| Context {
                        project_id: Some(project_id),
                        home: false,
                    }),
                browser_use::v2::Scope::Global => Some(Context {
                    project_id: None,
                    home: true,
                }),
            };
            let Some(context) = context else {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::InvalidParams,
                    "Invalid project scope",
                );
            };
            if !scope_available(&self.targets, self.current, context) {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::ProjectUnavailable,
                    "The requested project has no open browser page",
                );
            }
            let Some(runtime) = self.runtime.as_ref() else {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::ProviderUnavailable,
                    "CEF runtime is not initialized",
                );
            };
            let live = runtime.targets();
            let mut tabs = Vec::new();
            for (key, identity) in &self.targets {
                if key.context != context {
                    continue;
                }
                let info = live.iter().find(|target| target.identity == *identity);
                let takeover_state = self
                    .takeover
                    .get(key)
                    .map(|tracker| tracker.state().code().to_owned())
                    .unwrap_or_else(|| {
                        browser_use::takeover::TakeoverState::Idle.code().to_owned()
                    });
                tabs.push(browser_use::v2::TabInfoV2 {
                    tab_id: format!("tab-{}", key.tab),
                    target: target_ref_for(&self.instance, identity),
                    url: info.map(|target| target.url.clone()).unwrap_or_default(),
                    title: info.map(|target| target.title.clone()).unwrap_or_default(),
                    active: default_tab_flag(
                        *key,
                        &self.last_active,
                        info.map(|target| target.active).unwrap_or(false),
                    ),
                    state: takeover_state,
                    opener: self.openers.opener_of(key).cloned(),
                });
            }
            tabs.sort_by(|left, right| left.tab_id.cmp(&right.tab_id));
            let operation_id: String = request.request_id.clone().into();
            return Some(browser_use::v2::BrowserResultV2 {
                schema_version: browser_use::v2::SCHEMA_VERSION,
                request_id: request.request_id.clone(),
                operation_id: Some(operation_id),
                status: OperationStateV2::Completed,
                target: None,
                document_id: None,
                observation: None,
                capture: None,
                tabs: Some(tabs),
                dialogs: None,
                popups: None,
                diagnostics: None,
                downloads: None,
                frames: None,
                error: None,
                finished_at_ms: Some(browser_use::now_ms()),
            });
        }
        if matches!(
            request.action,
            ActionV2::DialogList | ActionV2::DialogHandle { .. }
        ) {
            let context = match &request.scope {
                browser_use::v2::Scope::Project { project } => project
                    .as_str()
                    .strip_prefix('p')
                    .and_then(|id| id.parse::<i64>().ok())
                    .map(|project_id| Context {
                        project_id: Some(project_id),
                        home: false,
                    }),
                browser_use::v2::Scope::Global => Some(Context {
                    project_id: None,
                    home: true,
                }),
            };
            let Some(context) = context else {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::InvalidParams,
                    "Invalid project scope",
                );
            };
            if !scope_available(&self.targets, self.current, context) {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::ProjectUnavailable,
                    "The requested project has no open browser page",
                );
            }
            let Some(runtime) = self.runtime.as_ref() else {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::ProviderUnavailable,
                    "CEF runtime is not initialized",
                );
            };
            // A dialog/popup may only be reported or answered by the project
            // that owns its target; ids are not global capabilities.
            let target_ref_of = |target: &str| {
                self.targets
                    .iter()
                    .find(|(key, identity)| {
                        key.context == context && identity.target.as_str() == target
                    })
                    .map(|(_, identity)| target_ref_for(&self.instance, identity))
            };
            if let ActionV2::DialogHandle {
                dialog_id,
                accept,
                prompt_text,
            } = &request.action
            {
                let pending = runtime.pending_dialogs();
                let Some(dialog) = pending.iter().find(|dialog| &dialog.dialog_id == dialog_id)
                else {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::InvalidParams,
                        "The dialog is not pending (already answered or expired)",
                    );
                };
                if target_ref_of(dialog.target.as_str()).is_none() {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::TargetUnavailable,
                        "The dialog does not belong to this project",
                    );
                }
                if let Err(error) =
                    runtime.respond_dialog(dialog_id, *accept, prompt_text.as_deref())
                {
                    return fail(
                        OperationStateV2::Failed,
                        map_cef_error_class(error.class),
                        &error.message,
                    );
                }
            }
            let dialogs = runtime
                .pending_dialogs()
                .into_iter()
                .filter_map(|dialog| {
                    Some(browser_use::v2::DialogV2 {
                        target: target_ref_of(dialog.target.as_str())?,
                        dialog_id: dialog.dialog_id,
                        kind: dialog.kind,
                        message: dialog.message,
                        default_prompt: dialog.default_prompt,
                        is_reload: dialog.is_reload,
                        opened_at_ms: dialog.opened_at_ms,
                    })
                })
                .collect::<Vec<_>>();
            let popups = runtime
                .popup_records()
                .into_iter()
                .filter_map(|popup| {
                    let opener = match popup.opener {
                        Some(opener) => Some(target_ref_of(opener.as_str())?),
                        None => None,
                    };
                    Some(browser_use::v2::PopupV2 {
                        url: popup.url,
                        opener,
                        at_ms: popup.at_ms,
                    })
                })
                .collect::<Vec<_>>();
            let operation_id: String = request.request_id.clone().into();
            return Some(browser_use::v2::BrowserResultV2 {
                schema_version: browser_use::v2::SCHEMA_VERSION,
                request_id: request.request_id.clone(),
                operation_id: Some(operation_id),
                status: OperationStateV2::Completed,
                target: None,
                document_id: None,
                observation: None,
                capture: None,
                tabs: None,
                dialogs: Some(dialogs),
                popups: Some(popups),
                diagnostics: None,
                downloads: None,
                frames: None,
                error: None,
                finished_at_ms: Some(browser_use::now_ms()),
            });
        }
        if matches!(
            request.action,
            ActionV2::DownloadList | ActionV2::DownloadCancel { .. }
        ) {
            let context = match &request.scope {
                browser_use::v2::Scope::Project { project } => project
                    .as_str()
                    .strip_prefix('p')
                    .and_then(|id| id.parse::<i64>().ok())
                    .map(|project_id| Context {
                        project_id: Some(project_id),
                        home: false,
                    }),
                browser_use::v2::Scope::Global => Some(Context {
                    project_id: None,
                    home: true,
                }),
            };
            let Some(context) = context else {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::InvalidParams,
                    "Invalid project scope",
                );
            };
            if !scope_available(&self.targets, self.current, context) {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::ProjectUnavailable,
                    "The requested project has no open browser page",
                );
            }
            let Some(runtime) = self.runtime.as_ref() else {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::ProviderUnavailable,
                    "CEF runtime is not initialized",
                );
            };
            let target_ref_of = |target: &str| {
                self.targets
                    .iter()
                    .find(|(key, identity)| {
                        key.context == context && identity.target.as_str() == target
                    })
                    .map(|(_, identity)| target_ref_for(&self.instance, identity))
            };
            if let ActionV2::DownloadCancel { download_id } = &request.action {
                let owned = runtime.downloads().iter().any(|download| {
                    &download.download_id == download_id
                        && download
                            .target
                            .as_ref()
                            .is_some_and(|target| target_ref_of(target.as_str()).is_some())
                });
                if !owned {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::TargetUnavailable,
                        "The download does not belong to this project",
                    );
                }
                if let Err(error) = runtime.cancel_download(download_id) {
                    return fail(
                        OperationStateV2::Failed,
                        map_cef_error_class(error.class),
                        &error.message,
                    );
                }
            }
            let downloads = runtime
                .downloads()
                .into_iter()
                .filter_map(|download| {
                    let target = match &download.target {
                        Some(target) => Some(target_ref_of(target.as_str())?),
                        None => None,
                    };
                    Some(browser_use::v2::DownloadV2 {
                        download_id: download.download_id,
                        target,
                        url: download.url,
                        suggested_name: download.suggested_name,
                        path: download.path,
                        state: download.state,
                        received_bytes: download.received_bytes,
                        total_bytes: download.total_bytes,
                        percent: download.percent,
                        started_at_ms: download.started_at_ms,
                        updated_at_ms: download.updated_at_ms,
                        interrupt_reason: download.interrupt_reason,
                    })
                })
                .collect::<Vec<_>>();
            let operation_id: String = request.request_id.clone().into();
            return Some(browser_use::v2::BrowserResultV2 {
                schema_version: browser_use::v2::SCHEMA_VERSION,
                request_id: request.request_id.clone(),
                operation_id: Some(operation_id),
                status: OperationStateV2::Completed,
                target: None,
                document_id: None,
                observation: None,
                capture: None,
                tabs: None,
                dialogs: None,
                popups: None,
                diagnostics: None,
                downloads: Some(downloads),
                frames: None,
                error: None,
                finished_at_ms: Some(browser_use::now_ms()),
            });
        }
        self.render_in_background(request);
        match &request.action {
            ActionV2::Navigate { url, .. } => {
                return self.navigate_v2(request, url);
            }
            ActionV2::Upload { target, files } => {
                return self.start_native_upload(request, target, files);
            }
            ActionV2::FrameList => {
                return self.start_native_frames(request);
            }
            ActionV2::Click {
                target,
                click_count,
                button,
                modifiers,
            } => {
                let button = button.as_deref().unwrap_or("left");
                if !matches!(button, "left" | "right" | "middle") {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::InvalidParams,
                        "button must be left, right or middle",
                    );
                }
                if *click_count == 0 || *click_count > 3 {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::InvalidParams,
                        "click_count must be between 1 and 3",
                    );
                }
                let modifiers = match browser_use::v2::modifier_mask(modifiers) {
                    Ok(mask) => mask,
                    Err(message) => {
                        return fail(
                            OperationStateV2::Failed,
                            ErrorClassV2::InvalidParams,
                            &message,
                        );
                    }
                };
                return self.start_native_input(
                    request,
                    target,
                    NativeInputAction::Click {
                        click_count: *click_count,
                        button: button.into(),
                        modifiers,
                    },
                );
            }
            ActionV2::Hover { target } => {
                return self.start_native_input(request, target, NativeInputAction::Hover);
            }
            ActionV2::Wait {
                condition,
                timeout_ms,
            } => {
                return self.start_native_wait(request, condition, *timeout_ms);
            }
            ActionV2::Drag { from, to } => {
                return self.start_native_drag(request, from, to);
            }
            ActionV2::Fill {
                target,
                text,
                replace,
            } => {
                if !*replace {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::UnsupportedCapability,
                        "Only replace=true fill is wired in the native v2 path",
                    );
                }
                return self.start_native_input(
                    request,
                    target,
                    NativeInputAction::Fill(text.clone()),
                );
            }
            ActionV2::Type {
                target,
                text,
                submit,
            } => {
                return self.start_native_input(
                    request,
                    target,
                    NativeInputAction::Type {
                        text: text.clone(),
                        submit: *submit,
                    },
                );
            }
            ActionV2::PressKey { keys, target } => {
                return match target {
                    Some(target) => self.start_native_input(
                        request,
                        target,
                        NativeInputAction::PressKey(keys.clone()),
                    ),
                    None => self.start_native_press_key(request, keys),
                };
            }
            ActionV2::Check { target, checked } => {
                return self.start_native_input(
                    request,
                    target,
                    NativeInputAction::Check(*checked),
                );
            }
            ActionV2::SelectOption { target, values } => {
                return self.start_native_input(
                    request,
                    target,
                    NativeInputAction::Select(values.clone()),
                );
            }
            ActionV2::Scroll { target, x, y } => {
                return match target {
                    Some(target) => self.start_native_input(
                        request,
                        target,
                        NativeInputAction::Scroll {
                            delta_x: *x,
                            delta_y: *y,
                        },
                    ),
                    None => self.start_native_scroll(request, *x, *y),
                };
            }
            ActionV2::Observe { .. } => {}
            ActionV2::Diagnostics {
                filter,
                page,
                since_ms,
                until_ms,
            } => {
                if let Some(filter) = filter.as_deref()
                    && !matches!(
                        filter,
                        "console" | "page_error" | "request_failed" | "request_slow" | "network"
                    )
                {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::InvalidParams,
                        "Unknown diagnostics filter; use console, page_error, request_failed, request_slow or network",
                    );
                }
                if let (Some(since), Some(until)) = (since_ms, until_ms)
                    && since >= until
                {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::InvalidParams,
                        "since_ms must be earlier than until_ms",
                    );
                }
                let Some(target_ref) = request.target.as_ref() else {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::InvalidParams,
                        "Diagnostics requires an explicit target",
                    );
                };
                let Some((key, identity)) = self
                    .targets
                    .iter()
                    .find(|(_, identity)| target_matches(&self.instance, identity, target_ref))
                    .map(|(key, identity)| (*key, identity.clone()))
                else {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::TargetUnavailable,
                        "The target is not available",
                    );
                };
                let report = self.diagnostics_report(
                    &key,
                    filter.as_deref(),
                    page.unwrap_or(0),
                    *since_ms,
                    *until_ms,
                );
                let operation_id: String = request.request_id.clone().into();
                return Some(browser_use::v2::BrowserResultV2 {
                    schema_version: browser_use::v2::SCHEMA_VERSION,
                    request_id: request.request_id.clone(),
                    operation_id: Some(operation_id),
                    status: OperationStateV2::Completed,
                    target: Some(target_ref_for(&self.instance, &identity)),
                    document_id: self.documents.get(&key).cloned(),
                    observation: None,
                    capture: None,
                    tabs: None,
                    dialogs: None,
                    popups: None,
                    diagnostics: Some(report),
                    downloads: None,
                    frames: None,
                    error: None,
                    finished_at_ms: Some(browser_use::now_ms()),
                });
            }
            ActionV2::Screenshot {
                capture,
                target,
                format,
                quality,
            } => {
                // A locator target on a screenshot *is* an element capture, which
                // `capture.rs` refuses to build a spec for.
                if *capture == browser_use::v2::CaptureKindV2::Element && target.is_none() {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::InvalidParams,
                        "Element capture needs a CSS locator",
                    );
                }
                if *capture != browser_use::v2::CaptureKindV2::Element && target.is_some() {
                    return fail(
                        OperationStateV2::Failed,
                        ErrorClassV2::UnsupportedCapability,
                        "Only element capture accepts a locator",
                    );
                }
                return self.start_native_capture(
                    request,
                    *capture,
                    target.as_ref(),
                    *format,
                    *quality,
                );
            }
            _ => {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::UnsupportedCapability,
                    "This action is not wired in the native v2 path",
                );
            }
        }
        let (key, identity, document_id) = match self.resolve_native_target(request, "observing") {
            Ok(resolved) => resolved,
            Err((class, message)) => return fail(OperationStateV2::Failed, class, &message),
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                OperationStateV2::Failed,
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        self.next_snapshot += 1;
        let snapshot_id = format!("snap-{}-{}", identity.target, self.next_snapshot);
        let limits = request.limits.unwrap_or_default().clamped();
        let script = browser_use::observe::observation_script_with(
            limits,
            &snapshot_id,
            browser_use::observe::ObservePolicy::from_action(&request.action),
        );
        let params = serde_json::json!({
            "expression": script,
            "returnByValue": true,
            "awaitPromise": false,
            "timeout": 1000,
        });
        let target = target_ref_for(&self.instance, &identity);
        match runtime.send_devtools(&identity.target, "Runtime.evaluate", Some(&params)) {
            Ok(id) => {
                let deadline = Instant::now()
                    + Duration::from_millis(
                        2000.min(request.deadline_ms.saturating_sub(browser_use::now_ms())),
                    );
                self.pending_native.insert(
                    id,
                    PendingNativeObserve {
                        request: request.clone(),
                        identity,
                        key,
                        document_id,
                        snapshot_id,
                        target,
                        deadline,
                    },
                );
                None
            }
            Err(error) => {
                dozer_core::log_error!(super::LOG, "CEF v2 observe dispatch failed: {error}");
                fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::ProviderUnavailable,
                    "Could not dispatch the observation",
                )
            }
        }
    }

    /// v2 navigation: dispatch to the engine now and report completion of the
    /// dispatch. The document changes, so no `document_id` is reported; the
    /// caller waits or observes next.
    fn navigate_v2(
        &mut self,
        request: &browser_use::v2::BrowserRequestV2,
        url: &str,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{BrowserErrorV2, BrowserResultV2, ErrorClassV2, OperationStateV2};
        let fail = |class: ErrorClassV2, message: String| {
            Some(BrowserResultV2::failure(
                request,
                OperationStateV2::Failed,
                BrowserErrorV2::new(class, message),
            ))
        };
        if !bytehost_webview::browse::allows_browse_navigation(url) {
            return fail(
                ErrorClassV2::NavigationDenied,
                "URL is not allowed by the browser navigation policy".into(),
            );
        }
        let (key, identity, _) = match self.resolve_native_target(request, "navigating") {
            Ok(resolved) => resolved,
            Err((class, message)) => return fail(class, message),
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized".into(),
            );
        };
        if let Err(error) = runtime.navigate(&identity, url) {
            return fail(map_cef_error_class(error.class), error.message);
        }
        self.create_failures.remove(&key);
        // Pin the new URL so the next `sync` does not navigate it a second time.
        self.last_url.insert(key, url.to_owned());
        Some(browser_use::v2::BrowserResultV2 {
            schema_version: browser_use::v2::SCHEMA_VERSION,
            request_id: request.request_id.clone(),
            operation_id: Some(request.request_id.clone().into()),
            status: OperationStateV2::Completed,
            target: Some(target_ref_for(&self.instance, &identity)),
            document_id: None,
            observation: None,
            capture: None,
            tabs: None,
            dialogs: None,
            popups: None,
            diagnostics: None,
            downloads: None,
            frames: None,
            error: None,
            finished_at_ms: Some(browser_use::now_ms()),
        })
    }

    fn continue_native(&mut self, pending: PendingNativeObserve, body: &str) {
        use browser_use::v2::{BrowserResultV2, ErrorClassV2, OperationStateV2};
        let request = &pending.request;
        let fail = |status: OperationStateV2, class: ErrorClassV2, message: &str| {
            let result = BrowserResultV2::failure(
                request,
                status,
                browser_use::v2::BrowserErrorV2::new(class, message),
            );
            let _ = self
                .proxy
                .send_event(Message::BrowserV2ResultReady(Box::new(result)));
        };
        if Instant::now() >= pending.deadline || request.deadline_ms <= browser_use::now_ms() {
            return fail(
                OperationStateV2::Expired,
                ErrorClassV2::Timeout,
                "Observation expired; observe again",
            );
        }
        if self
            .targets
            .values()
            .all(|identity| identity != &pending.identity)
        {
            return fail(
                OperationStateV2::Failed,
                ErrorClassV2::TargetUnavailable,
                "The tab closed before the observation completed",
            );
        }
        let page_json = match evaluate_payload(body) {
            Ok(page_json) => page_json,
            Err(error) => {
                return fail(
                    OperationStateV2::Failed,
                    if error.code == "page_not_ready" {
                        ErrorClassV2::PageNotReady
                    } else {
                        ErrorClassV2::Internal
                    },
                    error.message,
                );
            }
        };
        let seed = match browser_use::observe::ObservationSeed::new(
            pending.target.clone(),
            pending.document_id.clone(),
            pending.snapshot_id.clone(),
            false,
        ) {
            Ok(seed) => seed,
            Err(_) => {
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::Internal,
                    "Observation identity could not be built",
                );
            }
        };
        let limits = request.limits.unwrap_or_default().clamped();
        let policy = browser_use::observe::ObservePolicy::from_action(&request.action);
        let include_accessibility = browser_use::observe::include_accessibility(&request.action);
        let observation = match browser_use::observe::decode_observation_with(
            &page_json, &seed, limits, policy,
        ) {
            Ok(observation) => observation,
            Err(error) => {
                dozer_core::log_debug!(super::LOG, "CEF v2 observe decode failed: {error}");
                return fail(
                    OperationStateV2::Failed,
                    ErrorClassV2::Internal,
                    "Observation payload could not be decoded",
                );
            }
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                OperationStateV2::Failed,
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        if !include_accessibility {
            // A person-visible page needs the element list, not a second tree;
            // skipping the AX round trip is most of the saved output.
            if !self.auth_challenges.contains_key(&pending.key) {
                apply_takeover(&mut self.takeover, &self.proxy, pending.key, |tracker| {
                    tracker.observed()
                });
            }
            let result = complete_native_observation(
                &mut self.last_snapshot,
                &pending.request,
                pending.target,
                &pending.document_id,
                pending.key,
                observation,
            );
            let _ = self
                .proxy
                .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            return;
        }
        let deadline = Instant::now()
            + Duration::from_millis(
                1000.min(request.deadline_ms.saturating_sub(browser_use::now_ms())),
            );
        match runtime.send_devtools(
            &pending.identity.target,
            "Accessibility.getFullAXTree",
            Some(&serde_json::json!({})),
        ) {
            Ok(id) => {
                self.pending_native_ax.insert(
                    id,
                    PendingNativeAx {
                        request: pending.request,
                        key: pending.key,
                        target: pending.target,
                        document_id: pending.document_id,
                        observation,
                        deadline,
                    },
                );
            }
            Err(error) => {
                // The observation is still usable, just without AX nodes; leave
                // a trace so an empty `accessibility` can be told apart from a
                // page that genuinely has no AX tree.
                dozer_core::log_debug!(
                    super::LOG,
                    "CEF v2 AX dispatch failed, returning observation without AX: {error}"
                );
                let result = complete_native_observation(
                    &mut self.last_snapshot,
                    &pending.request,
                    pending.target,
                    &pending.document_id,
                    pending.key,
                    observation,
                );
                let _ = self
                    .proxy
                    .send_event(Message::BrowserV2ResultReady(Box::new(result)));
            }
        }
    }

    fn finish_native_ax(
        &mut self,
        pending: PendingNativeAx,
        body: &str,
    ) -> browser_use::v2::BrowserResultV2 {
        let mut observation = pending.observation;
        // A login/CAPTCHA page must not be unlocked merely by observing it.
        if !self.auth_challenges.contains_key(&pending.key) {
            apply_takeover(&mut self.takeover, &self.proxy, pending.key, |tracker| {
                tracker.observed()
            });
        }
        if Instant::now() < pending.deadline {
            match browser_use::ax::decode_ax_tree(body, browser_use::ax::MAX_AX_NODES) {
                Ok(nodes) => observation.accessibility = nodes,
                Err(error) => {
                    dozer_core::log_debug!(super::LOG, "CEF v2 AX decode failed: {error}");
                }
            }
        }
        complete_native_observation(
            &mut self.last_snapshot,
            &pending.request,
            pending.target,
            &pending.document_id,
            pending.key,
            observation,
        )
    }

    /// Resolve a request's scope and target ref to a live, settled target with a
    /// known document: the shared front half of every native v2 action.
    ///
    /// Background projects are allowed — the scope only has to own a retained
    /// target with a known document, the user does not need to be on that tab.
    /// `verb` only feeds the not-ready message, so each action tells the agent
    /// what to retry.
    fn resolve_native_target(
        &self,
        request: &browser_use::v2::BrowserRequestV2,
        verb: &str,
    ) -> Result<(TargetKey, TargetIdentity, String), (browser_use::v2::ErrorClassV2, String)> {
        use browser_use::v2::ErrorClassV2;
        type Resolved = (TargetKey, TargetIdentity, String);
        let fail =
            |class: ErrorClassV2, message: &str| -> Result<Resolved, (ErrorClassV2, String)> {
                Err((class, message.to_owned()))
            };
        let context = match &request.scope {
            browser_use::v2::Scope::Project { project } => project
                .as_str()
                .strip_prefix('p')
                .and_then(|id| id.parse::<i64>().ok())
                .map(|project_id| Context {
                    project_id: Some(project_id),
                    home: false,
                }),
            browser_use::v2::Scope::Global => Some(Context {
                project_id: None,
                home: true,
            }),
        };
        let Some(context) = context else {
            return fail(ErrorClassV2::InvalidParams, "Invalid project scope");
        };
        let candidates: Vec<(TargetKey, TargetIdentity)> = self
            .targets
            .iter()
            .filter(|(key, _)| key.context == context && !self.closing.contains(key))
            .map(|(key, identity)| (*key, identity.clone()))
            .collect();
        let (key, identity) = match &request.target {
            Some(target) => match candidates
                .into_iter()
                .find(|(_, identity)| target_matches(&self.instance, identity, target))
            {
                Some(found) => found,
                None => {
                    return fail(
                        ErrorClassV2::TargetUnavailable,
                        "The requested target is no longer available",
                    );
                }
            },
            None => match candidates.len() {
                1 => candidates.into_iter().next().unwrap(),
                0 => {
                    return fail(
                        ErrorClassV2::TargetUnavailable,
                        "No browser target exists in this scope",
                    );
                }
                _ => {
                    return fail(
                        ErrorClassV2::AmbiguousTarget,
                        "Multiple targets exist; pass an explicit target ref",
                    );
                }
            },
        };
        if self.crashed.is_crashed(&key) {
            return fail(
                ErrorClassV2::TargetUnavailable,
                "The page's renderer crashed; navigate or reload the tab to recover",
            );
        }
        let Some(document_id) = self.documents.get(&key).cloned() else {
            return fail(
                ErrorClassV2::PageNotReady,
                &format!("Page document is not ready; navigate before {verb}"),
            );
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        // A dialog stops the renderer: nothing sent now would be answered, so say
        // so at once instead of letting the command wait out its whole budget.
        if let Some(message) = dialog_block_message(&runtime.pending_dialogs(), &identity.target) {
            return fail(ErrorClassV2::PageNotReady, &message);
        }
        if runtime
            .targets()
            .iter()
            .find(|target| target.identity == identity)
            .is_none_or(|target| target.loading)
        {
            return fail(
                ErrorClassV2::PageNotReady,
                "Page is navigating; observe again after it settles",
            );
        }
        Ok((key, identity, document_id))
    }

    fn start_native_frames(
        &mut self,
        request: &browser_use::v2::BrowserRequestV2,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{ErrorClassV2, OperationStateV2};
        let fail = |class: ErrorClassV2, message: &str| {
            Some(browser_use::v2::BrowserResultV2::failure(
                request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(class, message),
            ))
        };
        let (key, identity, _document_id) =
            match self.resolve_native_target(request, "listing frames") {
                Ok(resolved) => resolved,
                Err((class, message)) => return fail(class, &message),
            };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        match runtime.send_devtools(&identity.target, "Page.getFrameTree", None) {
            Ok(id) => {
                self.pending_native_frames.insert(
                    id,
                    PendingNativeFrames {
                        request: request.clone(),
                        target: target_ref_for(&self.instance, &identity),
                        identity,
                        key,
                        deadline: Instant::now()
                            + Duration::from_millis(
                                3000.min(request.deadline_ms.saturating_sub(browser_use::now_ms())),
                            ),
                        frames: Vec::new(),
                        index: 0,
                        results: Vec::new(),
                        await_stage: FramesAwait::Tree,
                        context_id: None,
                        offset: None,
                        oopif: false,
                    },
                );
                None
            }
            Err(error) => {
                dozer_core::log_error!(super::LOG, "CEF v2 frame tree failed: {error}");
                fail(
                    ErrorClassV2::ProviderUnavailable,
                    "Could not read the frame tree",
                )
            }
        }
    }

    fn continue_native_frames(
        &mut self,
        mut pending: PendingNativeFrames,
        body: &str,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{ErrorClassV2, OperationStateV2};
        if Instant::now() >= pending.deadline
            || pending.request.deadline_ms <= browser_use::now_ms()
        {
            return Some(browser_use::v2::BrowserResultV2::failure(
                &pending.request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(
                    ErrorClassV2::Timeout,
                    "The frame tree did not finish in time",
                ),
            ));
        }
        let value: serde_json::Value =
            serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
        if pending.await_stage == FramesAwait::Tree {
            if let Some(error) = value.get("error") {
                let message = error
                    .get("message")
                    .and_then(|message| message.as_str())
                    .unwrap_or("Page.getFrameTree failed")
                    .to_owned();
                return Some(browser_use::v2::BrowserResultV2::failure(
                    &pending.request,
                    OperationStateV2::Failed,
                    browser_use::v2::BrowserErrorV2::new(ErrorClassV2::Internal, message),
                ));
            }
            if let Some(tree) = value.pointer("/result/frameTree") {
                collect_frames(tree, None, 0, &mut pending.frames);
            }
            if let Some(sessions) = self.sessions.get(&pending.key) {
                let parents = self.frame_parents.get(&pending.key);
                for session in sessions.values() {
                    if pending
                        .frames
                        .iter()
                        .any(|frame| frame.id == session.frame_id)
                    {
                        continue;
                    }
                    let parent = parents
                        .and_then(|parents| parents.get(&session.frame_id))
                        .cloned();
                    let depth = frame_depth(parents, parent.as_deref());
                    pending.frames.push(FrameNode {
                        id: session.frame_id.clone(),
                        parent_id: parent,
                        depth,
                        url: session.url.clone(),
                        origin: String::new(),
                    });
                }
            }
            pending.index = 0;
            return self.advance_frames(pending);
        }
        if let Some(error) = value.get("error") {
            if pending.oopif && matches!(pending.await_stage, FramesAwait::Owner | FramesAwait::Box)
            {
                pending.offset = None;
                return self.send_frames_evaluate(pending);
            }
            let message = error
                .get("message")
                .and_then(|message| message.as_str())
                .unwrap_or("frame stage failed")
                .to_owned();
            self.mark_frame_unavailable(&mut pending, message);
            return self.advance_frames(pending);
        }
        match pending.await_stage {
            FramesAwait::World => {
                let context = value
                    .pointer("/result/executionContextId")
                    .and_then(|context| context.as_i64());
                match context {
                    Some(context) => {
                        pending.context_id = Some(context);
                        self.send_frames_owner(pending)
                    }
                    None => {
                        self.mark_frame_unavailable(
                            &mut pending,
                            "The cross-origin frame did not expose an isolated world".to_owned(),
                        );
                        self.advance_frames(pending)
                    }
                }
            }
            FramesAwait::Owner => {
                let node = value
                    .pointer("/result/backendNodeId")
                    .and_then(|node| node.as_i64());
                match node {
                    Some(node) => self.send_frames_box(pending, node),
                    None => {
                        if pending.oopif {
                            pending.offset = None;
                            self.send_frames_evaluate(pending)
                        } else {
                            self.mark_frame_unavailable(
                                &mut pending,
                                "The frame owner node was not found".to_owned(),
                            );
                            self.advance_frames(pending)
                        }
                    }
                }
            }
            FramesAwait::Box => {
                pending.offset = value
                    .pointer("/result/model/content")
                    .and_then(|content| content.as_array())
                    .and_then(|content| {
                        Some(browser_use::v2::PointV2 {
                            x: content.first()?.as_f64()?.round() as i32,
                            y: content.get(1)?.as_f64()?.round() as i32,
                        })
                    });
                self.send_frames_evaluate(pending)
            }
            FramesAwait::Evaluate => {
                let frame = self.build_frame(&pending, &value);
                if frame.status == "loaded" {
                    if let Some(context) = pending.context_id {
                        self.frame_contexts
                            .entry(pending.key)
                            .or_default()
                            .insert(frame.frame_id.clone(), context);
                    }
                    if let Some(offset) = frame.offset.clone() {
                        // DOM.getBoxModel reports the owner iframe's box in the
                        // main frame's viewport for same-process frames at any
                        // depth (measured with a depth-2 data: frame under a
                        // same-origin frame: adding the parent's offset as well
                        // double counts and misses the button), so the owner box
                        // is already the page origin of the frame's content.
                        self.frame_offsets
                            .entry(pending.key)
                            .or_default()
                            .insert(frame.frame_id.clone(), offset);
                    }
                }
                pending.results.push(frame);
                pending.index += 1;
                self.advance_frames(pending)
            }
            FramesAwait::Tree => unreachable!(),
        }
    }

    fn advance_frames(
        &mut self,
        mut pending: PendingNativeFrames,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        loop {
            if pending.index >= pending.frames.len() {
                return Some(self.finish_frames(&pending));
            }
            let frame = pending.frames[pending.index].clone();
            pending.context_id = None;
            pending.offset = None;
            let runtime = self.runtime.as_ref()?;
            let sent = if frame.depth == 0 {
                pending.await_stage = FramesAwait::Evaluate;
                runtime.send_devtools(
                    &pending.identity.target,
                    "Runtime.evaluate",
                    Some(&frame_eval_params(None)),
                )
            } else {
                pending.await_stage = FramesAwait::World;
                runtime.send_devtools(
                    &pending.identity.target,
                    "Page.createIsolatedWorld",
                    Some(&serde_json::json!({
                        "frameId": frame.id,
                        "worldName": "dozer-frame",
                        "grantUniveralAccess": false,
                    })),
                )
            };
            match sent {
                Ok(id) => {
                    self.pending_native_frames.insert(id, pending);
                    return None;
                }
                Err(error) => {
                    pending
                        .results
                        .push(unavailable_frame(&frame, error.to_string(), None));
                    pending.index += 1;
                }
            }
        }
    }

    fn send_frames_owner(
        &mut self,
        mut pending: PendingNativeFrames,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        let frame = pending.frames[pending.index].clone();
        pending.await_stage = FramesAwait::Owner;
        let runtime = self.runtime.as_ref()?;
        match runtime.send_devtools(
            &pending.identity.target,
            "DOM.getFrameOwner",
            Some(&serde_json::json!({"frameId": frame.id})),
        ) {
            Ok(id) => {
                self.pending_native_frames.insert(id, pending);
                None
            }
            Err(error) => {
                self.mark_frame_unavailable(&mut pending, error.to_string());
                self.advance_frames(pending)
            }
        }
    }

    fn send_frames_box(
        &mut self,
        mut pending: PendingNativeFrames,
        backend_node: i64,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        pending.await_stage = FramesAwait::Box;
        let runtime = self.runtime.as_ref()?;
        match runtime.send_devtools(
            &pending.identity.target,
            "DOM.getBoxModel",
            Some(&serde_json::json!({"backendNodeId": backend_node})),
        ) {
            Ok(id) => {
                self.pending_native_frames.insert(id, pending);
                None
            }
            Err(error) => {
                self.mark_frame_unavailable(&mut pending, error.to_string());
                self.advance_frames(pending)
            }
        }
    }

    fn send_frames_evaluate(
        &mut self,
        mut pending: PendingNativeFrames,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        pending.await_stage = FramesAwait::Evaluate;
        let runtime = self.runtime.as_ref()?;
        match runtime.send_devtools(
            &pending.identity.target,
            "Runtime.evaluate",
            Some(&frame_eval_params(pending.context_id)),
        ) {
            Ok(id) => {
                self.pending_native_frames.insert(id, pending);
                None
            }
            Err(error) => {
                self.mark_frame_unavailable(&mut pending, error.to_string());
                self.advance_frames(pending)
            }
        }
    }

    fn mark_frame_unavailable(&self, pending: &mut PendingNativeFrames, reason: String) {
        let frame = pending.frames.get(pending.index).cloned();
        let offset = pending.offset.clone();
        match frame {
            Some(frame) => pending
                .results
                .push(unavailable_frame(&frame, reason, offset)),
            None => pending.results.push(browser_use::v2::FrameV2 {
                frame_id: String::new(),
                parent_id: None,
                depth: 0,
                url: String::new(),
                origin: String::new(),
                status: "unavailable".to_owned(),
                reason: Some(reason),
                title: None,
                text: None,
                elements: Vec::new(),
                viewport: None,
                offset,
            }),
        }
        pending.index += 1;
    }

    fn build_frame(
        &self,
        pending: &PendingNativeFrames,
        value: &serde_json::Value,
    ) -> browser_use::v2::FrameV2 {
        let Some(node) = pending.frames.get(pending.index) else {
            return browser_use::v2::FrameV2 {
                frame_id: String::new(),
                parent_id: None,
                depth: 0,
                url: String::new(),
                origin: String::new(),
                status: "unavailable".to_owned(),
                reason: Some("frame disappeared".to_owned()),
                title: None,
                text: None,
                elements: Vec::new(),
                viewport: None,
                offset: None,
            };
        };
        let Some(payload) = value.pointer("/result/result/value") else {
            return unavailable_frame(
                node,
                "frame returned no value".to_owned(),
                pending.offset.clone(),
            );
        };
        let text = payload
            .get("text")
            .and_then(|text| text.as_str())
            .unwrap_or_default()
            .to_owned();
        let url = payload
            .get("url")
            .and_then(|url| url.as_str())
            .filter(|url| !url.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| node.url.clone());
        let origin = payload
            .get("origin")
            .and_then(|origin| origin.as_str())
            .filter(|origin| !origin.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| node.origin.clone());
        let title = payload
            .get("title")
            .and_then(|title| title.as_str())
            .filter(|title| !title.is_empty())
            .map(str::to_owned);
        let elements = payload
            .get("elements")
            .and_then(|elements| elements.as_array())
            .map(|elements| {
                elements
                    .iter()
                    .filter_map(|element| {
                        Some(browser_use::v2::FrameElementV2 {
                            role: element.get("role")?.as_str()?.to_owned(),
                            name: element.get("name")?.as_str()?.to_owned(),
                            tag: element.get("tag")?.as_str()?.to_owned(),
                            x: element.get("x")?.as_f64()?.round() as i32,
                            y: element.get("y")?.as_f64()?.round() as i32,
                            width: element.get("width")?.as_f64()?.round() as i32,
                            height: element.get("height")?.as_f64()?.round() as i32,
                            visible: element
                                .get("visible")
                                .and_then(|visible| visible.as_bool())
                                .unwrap_or(true),
                            enabled: element
                                .get("enabled")
                                .and_then(|enabled| enabled.as_bool())
                                .unwrap_or(true),
                            editable: element
                                .get("editable")
                                .and_then(|editable| editable.as_bool())
                                .unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let viewport = payload.get("viewport").and_then(|viewport| {
            Some(browser_use::v2::ViewportV2 {
                width: u32::try_from(viewport.get("width")?.as_u64()?).ok()?,
                height: u32::try_from(viewport.get("height")?.as_u64()?).ok()?,
                scroll_x: i32::try_from(viewport.get("scroll_x")?.as_i64()?).ok()?,
                scroll_y: i32::try_from(viewport.get("scroll_y")?.as_i64()?).ok()?,
            })
        });
        browser_use::v2::FrameV2 {
            frame_id: node.id.clone(),
            parent_id: node.parent_id.clone(),
            depth: node.depth,
            url,
            origin,
            status: "loaded".to_owned(),
            reason: None,
            title,
            text: Some(text),
            elements,
            viewport,
            offset: pending.offset.clone(),
        }
    }

    fn finish_frames(&self, pending: &PendingNativeFrames) -> browser_use::v2::BrowserResultV2 {
        let operation_id: String = pending.request.request_id.clone().into();
        browser_use::v2::BrowserResultV2 {
            schema_version: browser_use::v2::SCHEMA_VERSION,
            request_id: pending.request.request_id.clone(),
            operation_id: Some(operation_id),
            status: browser_use::v2::OperationStateV2::Completed,
            target: Some(pending.target.clone()),
            document_id: self.documents.get(&pending.key).cloned(),
            observation: None,
            capture: None,
            tabs: None,
            dialogs: None,
            popups: None,
            diagnostics: None,
            downloads: None,
            frames: Some(pending.results.clone()),
            error: None,
            finished_at_ms: Some(browser_use::now_ms()),
        }
    }

    fn start_native_upload(
        &mut self,
        request: &browser_use::v2::BrowserRequestV2,
        action_target: &browser_use::v2::ActionTargetV2,
        files: &[String],
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{ErrorClassV2, OperationStateV2};
        let fail = |class: ErrorClassV2, message: &str| {
            Some(browser_use::v2::BrowserResultV2::failure(
                request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(class, message),
            ))
        };
        if action_target.frame != "main" {
            return fail(
                ErrorClassV2::UnsupportedCapability,
                "Uploads are wired in the main frame only",
            );
        }
        let browser_use::v2::LocatorV2::Css { selector } = &action_target.locator else {
            return fail(
                ErrorClassV2::UnsupportedCapability,
                "Uploads accept a CSS selector in this slice",
            );
        };
        if files.is_empty() {
            return fail(ErrorClassV2::InvalidParams, "No files were supplied");
        }
        if files.len() > 8 {
            return fail(
                ErrorClassV2::InvalidParams,
                "At most 8 files can be uploaded at once",
            );
        }
        let (key, identity, document_id) = match self.resolve_native_target(request, "uploading") {
            Ok(resolved) => resolved,
            Err((class, message)) => return fail(class, &message),
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        if !apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
            tracker.agent_started()
        }) {
            return fail(
                ErrorClassV2::UserInterrupted,
                "The person is using this page; observe again before writing",
            );
        }
        let selector = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".to_owned());
        let expression = format!(
            "(() => {{ const el = document.querySelector({selector}); \
             if (!el || el.tagName !== 'INPUT' || el.type !== 'file') return null; return el; }})()"
        );
        let params = serde_json::json!({
            "expression": expression,
            "returnByValue": false,
            "awaitPromise": false,
            "timeout": 1000,
        });
        match runtime.send_devtools(&identity.target, "Runtime.evaluate", Some(&params)) {
            Ok(id) => {
                let deadline = Instant::now()
                    + Duration::from_millis(
                        2000.min(request.deadline_ms.saturating_sub(browser_use::now_ms())),
                    );
                self.pending_native_upload.insert(
                    id,
                    PendingNativeUpload {
                        request: request.clone(),
                        identity: identity.clone(),
                        key,
                        target: target_ref_for(&self.instance, &identity),
                        document_id,
                        files: files.to_vec(),
                        stage: UploadStage::Locate,
                        deadline,
                    },
                );
                None
            }
            Err(error) => {
                dozer_core::log_error!(super::LOG, "CEF v2 upload dispatch failed: {error}");
                apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
                    tracker.agent_finished()
                });
                fail(
                    ErrorClassV2::ProviderUnavailable,
                    "Could not dispatch the upload",
                )
            }
        }
    }

    fn continue_native_upload(
        &mut self,
        mut pending: PendingNativeUpload,
        body: &str,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{BrowserResultV2, ErrorClassV2, OperationStateV2};
        if Instant::now() >= pending.deadline
            || pending.request.deadline_ms <= browser_use::now_ms()
        {
            return self.native_upload_failure(
                &pending,
                ErrorClassV2::Timeout,
                "The upload did not finish in time".to_owned(),
            );
        }
        let value: serde_json::Value =
            serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
        if let Some(error) = value.get("error") {
            let message = error
                .get("message")
                .and_then(|message| message.as_str())
                .unwrap_or("The engine rejected the upload")
                .to_owned();
            return self.native_upload_failure(&pending, ErrorClassV2::InvalidParams, message);
        }
        match pending.stage {
            UploadStage::Locate => {
                let object_id = value
                    .pointer("/result/result/objectId")
                    .and_then(|object| object.as_str())
                    .map(str::to_owned);
                let Some(object_id) = object_id else {
                    return self.native_upload_failure(
                        &pending,
                        ErrorClassV2::NotInteractable,
                        "The selector does not resolve to a file input".to_owned(),
                    );
                };
                let Some(runtime) = self.runtime.as_ref() else {
                    return self.native_upload_failure(
                        &pending,
                        ErrorClassV2::ProviderUnavailable,
                        "CEF runtime is not initialized".to_owned(),
                    );
                };
                // DOM.setFileInputFiles works on a RemoteObject, but enabling
                // the domain keeps older engines from rejecting the call.
                let _ = runtime.send_devtools(&pending.identity.target, "DOM.enable", None);
                let params = serde_json::json!({
                    "files": &pending.files,
                    "objectId": object_id,
                });
                match runtime.send_devtools(
                    &pending.identity.target,
                    "DOM.setFileInputFiles",
                    Some(&params),
                ) {
                    Ok(id) => {
                        pending.stage = UploadStage::SetFiles;
                        self.pending_native_upload.insert(id, pending);
                        None
                    }
                    Err(error) => {
                        dozer_core::log_error!(
                            super::LOG,
                            "CEF v2 upload setFileInputFiles failed: {error}"
                        );
                        self.native_upload_failure(
                            &pending,
                            ErrorClassV2::ProviderUnavailable,
                            "Could not hand the files to the page".to_owned(),
                        )
                    }
                }
            }
            UploadStage::SetFiles => {
                let operation_id: String = pending.request.request_id.clone().into();
                let result = BrowserResultV2 {
                    schema_version: browser_use::v2::SCHEMA_VERSION,
                    request_id: pending.request.request_id.clone(),
                    operation_id: Some(operation_id),
                    status: OperationStateV2::Completed,
                    target: Some(pending.target.clone()),
                    document_id: Some(pending.document_id.clone()),
                    observation: None,
                    capture: None,
                    tabs: None,
                    dialogs: None,
                    popups: None,
                    diagnostics: None,
                    downloads: None,
                    frames: None,
                    error: None,
                    finished_at_ms: Some(browser_use::now_ms()),
                };
                self.finish_native_upload(&pending, result)
            }
        }
    }

    fn finish_native_upload(
        &mut self,
        pending: &PendingNativeUpload,
        result: browser_use::v2::BrowserResultV2,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        apply_takeover(&mut self.takeover, &self.proxy, pending.key, |tracker| {
            tracker.agent_finished()
        });
        Some(result)
    }

    fn native_upload_failure(
        &mut self,
        pending: &PendingNativeUpload,
        class: browser_use::v2::ErrorClassV2,
        message: String,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        let result = browser_use::v2::BrowserResultV2::failure(
            &pending.request,
            browser_use::v2::OperationStateV2::Failed,
            browser_use::v2::BrowserErrorV2::new(class, message),
        );
        self.finish_native_upload(pending, result)
    }

    /// Where an input's locator resolves: the isolated-world context of a
    /// same-process child frame (or none for the main frame) and the owner
    /// offset that turns frame coordinates into page coordinates. An element
    /// ref is validated against the target, document and snapshot first.
    fn resolve_action_frame(
        &self,
        key: &TargetKey,
        identity: &TargetIdentity,
        document_id: &str,
        action_target: &browser_use::v2::ActionTargetV2,
    ) -> Result<(Option<i64>, f64, f64), (browser_use::v2::ErrorClassV2, String)> {
        use browser_use::v2::ErrorClassV2;
        let frame = action_target.frame.as_str();
        match &action_target.locator {
            browser_use::v2::LocatorV2::ElementRef { element } => {
                // A ref carries its frame (`main` or the same-origin frame id
                // observe stamped on it). The page resolves it in the main world
                // and reports page coordinates, so no frame context or owner
                // offset is needed.
                if let Some(message) = ref_frame_conflict(frame, element) {
                    return Err((ErrorClassV2::InvalidParams, message));
                }
                if let Some((code, message)) = ref_mismatch(
                    &self.instance,
                    identity,
                    document_id,
                    self.last_snapshot.get(key).map(String::as_str),
                    element,
                ) {
                    let class = match code {
                        "stale_snapshot" => ErrorClassV2::StaleDocument,
                        _ => ErrorClassV2::StaleElement,
                    };
                    return Err((class, message.to_owned()));
                }
                Ok((None, 0.0, 0.0))
            }
            _ if frame == "main" => Ok((None, 0.0, 0.0)),
            _ => {
                let Some(context) = self
                    .frame_contexts
                    .get(key)
                    .and_then(|contexts| contexts.get(frame))
                    .copied()
                else {
                    return Err((
                        ErrorClassV2::InvalidParams,
                        "Unknown or unsupported frame; call browser_v2_frames first and use a same-process frame id"
                            .to_owned(),
                    ));
                };
                let Some(offset) = self
                    .frame_offsets
                    .get(key)
                    .and_then(|offsets| offsets.get(frame))
                    .cloned()
                else {
                    return Err((
                        ErrorClassV2::InvalidParams,
                        "The frame offset is unknown; call browser_v2_frames first".to_owned(),
                    ));
                };
                Ok((Some(context), offset.x as f64, offset.y as f64))
            }
        }
    }

    fn start_native_input(
        &mut self,
        request: &browser_use::v2::BrowserRequestV2,
        action_target: &browser_use::v2::ActionTargetV2,
        input: NativeInputAction,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{ErrorClassV2, OperationStateV2};
        let fail = |class: ErrorClassV2, message: &str| {
            Some(browser_use::v2::BrowserResultV2::failure(
                request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(class, message),
            ))
        };
        let (key, identity, document_id) = match self.resolve_native_target(request, "acting") {
            Ok(resolved) => resolved,
            Err((class, message)) => return fail(class, &message),
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        let (context_id, offset_x, offset_y) =
            match self.resolve_action_frame(&key, &identity, &document_id, action_target) {
                Ok(frame) => frame,
                Err((class, message)) => return fail(class, &message),
            };
        if !apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
            tracker.agent_started()
        }) {
            return fail(
                ErrorClassV2::UserInterrupted,
                "The person is using this page; observe again before writing",
            );
        }
        let snapshot = self.last_snapshot.get(&key).cloned().unwrap_or_default();
        let intent = match &input {
            NativeInputAction::Fill(_) => Some("fill"),
            NativeInputAction::Type { .. } => Some("type"),
            NativeInputAction::Check(_) => Some("check"),
            NativeInputAction::Select(_) => Some("select"),
            NativeInputAction::PressKey(_) => Some("focus"),
            NativeInputAction::Click { .. }
            | NativeInputAction::Hover
            | NativeInputAction::Scroll { .. } => None,
        };
        let script =
            browser_use::locate::locator_script_for(&action_target.locator, &snapshot, intent);
        let mut params = serde_json::json!({
            "expression": script,
            "returnByValue": true,
            "awaitPromise": false,
            "timeout": 1000,
        });
        if let Some(context_id) = context_id {
            params["contextId"] = serde_json::json!(context_id);
        }
        let target = target_ref_for(&self.instance, &identity);
        match runtime.send_devtools(&identity.target, "Runtime.evaluate", Some(&params)) {
            Ok(id) => {
                let deadline = Instant::now()
                    + Duration::from_millis(
                        2000.min(request.deadline_ms.saturating_sub(browser_use::now_ms())),
                    );
                self.pending_native_input.insert(
                    id,
                    PendingNativeInput {
                        request: request.clone(),
                        identity,
                        key,
                        target,
                        document_id,
                        action: input,
                        deadline,
                        offset_x,
                        offset_y,
                    },
                );
                None
            }
            Err(error) => {
                dozer_core::log_error!(super::LOG, "CEF v2 input dispatch failed: {error}");
                apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
                    tracker.agent_finished()
                });
                fail(
                    ErrorClassV2::ProviderUnavailable,
                    "Could not dispatch the input",
                )
            }
        }
    }

    /// Dispatch a write that has no locator (page-level key or wheel). The
    /// target/document identity is still pinned and the takeover gate applies;
    /// there is no locator reply to wait for, so the result completes here.
    fn start_native_unlocated_input<F>(
        &mut self,
        request: &browser_use::v2::BrowserRequestV2,
        verb: &str,
        dispatch: F,
    ) -> Option<browser_use::v2::BrowserResultV2>
    where
        F: FnOnce(&CefRuntime, &TargetIdentity) -> Result<(), String>,
    {
        use browser_use::v2::{BrowserResultV2, ErrorClassV2, OperationStateV2};
        let fail = |class: ErrorClassV2, message: &str| {
            Some(BrowserResultV2::failure(
                request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(class, message),
            ))
        };
        let (key, identity, document_id) = match self.resolve_native_target(request, verb) {
            Ok(resolved) => resolved,
            Err((class, message)) => return fail(class, &message),
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        if !apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
            tracker.agent_started()
        }) {
            return fail(
                ErrorClassV2::UserInterrupted,
                "The person is using this page; observe again before writing",
            );
        }
        if let Err(error) = dispatch(runtime, &identity) {
            dozer_core::log_error!(super::LOG, "CEF v2 input dispatch failed: {error}");
            apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
                tracker.agent_finished()
            });
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "Could not dispatch the input",
            );
        }
        apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
            tracker.agent_finished()
        });
        let operation_id: String = request.request_id.clone().into();
        Some(BrowserResultV2 {
            schema_version: browser_use::v2::SCHEMA_VERSION,
            request_id: request.request_id.clone(),
            operation_id: Some(operation_id),
            status: OperationStateV2::Completed,
            target: Some(target_ref_for(&self.instance, &identity)),
            document_id: Some(document_id),
            observation: None,
            capture: None,
            tabs: None,
            dialogs: None,
            popups: None,
            diagnostics: None,
            downloads: None,
            frames: None,
            error: None,
            finished_at_ms: Some(browser_use::now_ms()),
        })
    }

    fn start_native_press_key(
        &mut self,
        request: &browser_use::v2::BrowserRequestV2,
        keys: &str,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        self.start_native_unlocated_input(request, "pressing a key", |runtime, identity| {
            dispatch_key_chord(runtime, identity, keys)
        })
    }

    fn start_native_scroll(
        &mut self,
        request: &browser_use::v2::BrowserRequestV2,
        delta_x: i32,
        delta_y: i32,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        self.start_native_unlocated_input(request, "scrolling", |runtime, identity| {
            // Page-level scroll has no element under a chosen point; dispatch
            // at the top-left content corner, which routes to the document.
            dispatch_wheel(
                runtime,
                identity,
                10.0,
                10.0,
                f64::from(delta_x),
                f64::from(delta_y),
            )
        })
    }

    fn finish_native_input(
        &mut self,
        pending: PendingNativeInput,
        body: &str,
    ) -> browser_use::v2::BrowserResultV2 {
        let key = pending.key;
        let result = self.finish_native_input_inner(&pending, body);
        // A takeover that happened while the write was in flight must not be
        // cleared by the agent finishing.
        apply_takeover(&mut self.takeover, &self.proxy, key, |tracker| {
            tracker.agent_finished()
        });
        result
    }

    fn finish_native_input_inner(
        &self,
        pending: &PendingNativeInput,
        body: &str,
    ) -> browser_use::v2::BrowserResultV2 {
        use browser_use::v2::{BrowserResultV2, ErrorClassV2, OperationStateV2};
        let fail = |class: ErrorClassV2, message: &str| {
            BrowserResultV2::failure(
                &pending.request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(class, message),
            )
        };
        if Instant::now() >= pending.deadline
            || pending.request.deadline_ms <= browser_use::now_ms()
        {
            return fail(
                ErrorClassV2::Timeout,
                "Input resolution expired; observe again",
            );
        }
        if self
            .targets
            .values()
            .all(|identity| identity != &pending.identity)
        {
            return fail(
                ErrorClassV2::TargetUnavailable,
                "The tab closed before the input was dispatched",
            );
        }
        let payload = match evaluate_payload(body) {
            Ok(payload) => payload,
            Err(error) => {
                return fail(
                    if error.code == "page_not_ready" {
                        ErrorClassV2::PageNotReady
                    } else {
                        ErrorClassV2::Internal
                    },
                    error.message,
                );
            }
        };
        let located = match browser_use::locate::decode_locator_result(&payload) {
            Ok(located) => located,
            Err(error) => {
                dozer_core::log_debug!(
                    super::LOG,
                    "CEF element locator failed: code={} message={}",
                    error.code,
                    error.message
                );
                let class = match error.code.as_str() {
                    "not_interactable" => ErrorClassV2::NotInteractable,
                    "ambiguous_target" => ErrorClassV2::AmbiguousTarget,
                    "not_found" => ErrorClassV2::ElementNotFound,
                    "stale_snapshot" => ErrorClassV2::StaleDocument,
                    "stale_element" => ErrorClassV2::StaleElement,
                    "unsupported_element" => ErrorClassV2::UnsupportedCapability,
                    _ => ErrorClassV2::Internal,
                };
                return fail(class, &error.message);
            }
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        let dispatch = match &pending.action {
            NativeInputAction::Click {
                click_count,
                button,
                modifiers,
            } => dispatch_click(
                runtime,
                &pending.identity,
                located.x + pending.offset_x,
                located.y + pending.offset_y,
                ClickParams {
                    click_count: *click_count,
                    button,
                    modifiers: *modifiers,
                },
            ),
            NativeInputAction::Hover => dispatch_hover(
                runtime,
                &pending.identity,
                located.x + pending.offset_x,
                located.y + pending.offset_y,
            ),
            NativeInputAction::Fill(text) => insert_text(runtime, &pending.identity, text),
            NativeInputAction::Type { text, submit } => {
                insert_text(runtime, &pending.identity, text).and_then(|_| {
                    if *submit {
                        dispatch_key_chord(runtime, &pending.identity, "Enter")
                    } else {
                        Ok(())
                    }
                })
            }
            NativeInputAction::PressKey(keys) => {
                dispatch_key_chord(runtime, &pending.identity, keys)
            }
            NativeInputAction::Check(desired) => {
                if located.role == "radio" && !*desired {
                    return fail(
                        ErrorClassV2::UnsupportedCapability,
                        "A radio cannot be unchecked by clicking",
                    );
                }
                if located.checked == *desired {
                    // Already in the requested state: a click would flip it.
                    Ok(())
                } else {
                    dispatch_click(
                        runtime,
                        &pending.identity,
                        located.x + pending.offset_x,
                        located.y + pending.offset_y,
                        ClickParams::plain_left(),
                    )
                }
            }
            NativeInputAction::Select(values) => {
                if values.is_empty() {
                    return fail(
                        ErrorClassV2::InvalidParams,
                        "Select needs at least one option value",
                    );
                }
                if !located.multiple && values.len() != 1 {
                    return fail(
                        ErrorClassV2::InvalidParams,
                        "A single-select needs exactly one option value",
                    );
                }
                if let Some(missing) = values
                    .iter()
                    .find(|value| !located.options.iter().any(|option| option == *value))
                {
                    return fail(
                        ErrorClassV2::InvalidParams,
                        &format!("No option has the value {missing}"),
                    );
                }
                if located.selector.is_empty() {
                    return fail(
                        ErrorClassV2::UnsupportedCapability,
                        "The select element cannot be re-found for its value change",
                    );
                }
                let script = browser_use::locate::select_option_script(&located.selector, values);
                runtime
                    .send_devtools(
                        &pending.identity.target,
                        "Runtime.evaluate",
                        Some(&serde_json::json!({
                            "expression": script,
                            "returnByValue": true,
                            "awaitPromise": false,
                            "timeout": 1000,
                        })),
                    )
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }
            NativeInputAction::Scroll { delta_x, delta_y } => dispatch_wheel(
                runtime,
                &pending.identity,
                located.x + pending.offset_x,
                located.y + pending.offset_y,
                f64::from(*delta_x),
                f64::from(*delta_y),
            ),
        };
        if let Err(error) = dispatch {
            dozer_core::log_error!(super::LOG, "CEF v2 input dispatch failed: {error}");
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "Could not dispatch the input",
            );
        }
        let operation_id: String = pending.request.request_id.clone().into();
        BrowserResultV2 {
            schema_version: browser_use::v2::SCHEMA_VERSION,
            request_id: pending.request.request_id.clone(),
            operation_id: Some(operation_id),
            status: OperationStateV2::Completed,
            target: Some(pending.target.clone()),
            document_id: Some(pending.document_id.clone()),
            observation: None,
            capture: None,
            tabs: None,
            dialogs: None,
            popups: None,
            diagnostics: None,
            downloads: None,
            frames: None,
            error: None,
            finished_at_ms: Some(browser_use::now_ms()),
        }
    }

    /// Dispatch a viewport or full-page capture.
    ///
    /// The pixels come back on the devtools result path, so this only pins the
    /// target, the budget and the deadline. A capture is a read: it neither asks
    /// the takeover tracker for permission nor updates it.
    fn continue_native_element_capture(
        &mut self,
        pending: PendingNativeElementCapture,
        body: &str,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{BrowserResultV2, ErrorClassV2, OperationStateV2};
        let fail = |class: ErrorClassV2, message: &str| {
            Some(BrowserResultV2::failure(
                &pending.request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(class, message),
            ))
        };
        if Instant::now() >= pending.deadline
            || pending.request.deadline_ms <= browser_use::now_ms()
        {
            return fail(
                ErrorClassV2::Timeout,
                "Element resolution expired; screenshot again",
            );
        }
        let payload = match evaluate_payload(body) {
            Ok(payload) => payload,
            Err(error) => {
                return fail(
                    if error.code == "page_not_ready" {
                        ErrorClassV2::PageNotReady
                    } else {
                        ErrorClassV2::Internal
                    },
                    error.message,
                );
            }
        };
        let located = match browser_use::locate::decode_locator_result(&payload) {
            Ok(located) => located,
            Err(error) => {
                let class = match error.code.as_str() {
                    "not_interactable" => ErrorClassV2::NotInteractable,
                    "ambiguous_target" => ErrorClassV2::AmbiguousTarget,
                    "not_found" => ErrorClassV2::ElementNotFound,
                    "stale_snapshot" => ErrorClassV2::StaleDocument,
                    "stale_element" => ErrorClassV2::StaleElement,
                    "unsupported_element" => ErrorClassV2::UnsupportedCapability,
                    _ => ErrorClassV2::Internal,
                };
                return fail(class, "The page rejected the element");
            }
        };
        if located.width <= 0.0 || located.height <= 0.0 {
            return fail(
                ErrorClassV2::NotInteractable,
                "The element has no visible box",
            );
        }
        let spec = browser_use::capture::CaptureSpec {
            kind: browser_use::v2::CaptureKindV2::Element,
            format: pending.format,
            quality: pending.quality,
            from_surface: self.visible.contains(&pending.key),
            // `located.x/y` is the element's center (the click point).
            clip: Some((
                located.x - located.width / 2.0 + pending.offset_x,
                located.y - located.height / 2.0 + pending.offset_y,
                located.width,
                located.height,
            )),
        };
        let params = browser_use::capture::capture_params(&spec);
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        let _ = runtime.send_devtools(&pending.identity.target, "Page.enable", None);
        match runtime.send_devtools(
            &pending.identity.target,
            "Page.captureScreenshot",
            Some(&params),
        ) {
            Ok(id) => {
                let limits = pending.request.limits.unwrap_or_default().clamped();
                let deadline = Instant::now()
                    + Duration::from_millis(
                        pending
                            .request
                            .deadline_ms
                            .saturating_sub(browser_use::now_ms())
                            .min(browser_use::v2::CAPTURE_TIMEOUT_MS),
                    );
                self.pending_native_capture.insert(
                    id,
                    PendingNativeCapture {
                        request: pending.request.clone(),
                        identity: pending.identity,
                        key: pending.key,
                        target: pending.target,
                        document_id: pending.document_id,
                        kind: browser_use::v2::CaptureKindV2::Element,
                        format: pending.format,
                        limit: limits.screenshot_bytes,
                        deadline,
                    },
                );
                None
            }
            Err(error) => {
                dozer_core::log_error!(
                    super::LOG,
                    "CEF v2 element capture dispatch failed: {error}"
                );
                fail(
                    ErrorClassV2::ProviderUnavailable,
                    "Could not capture the element",
                )
            }
        }
    }

    fn start_native_capture(
        &mut self,
        request: &browser_use::v2::BrowserRequestV2,
        kind: browser_use::v2::CaptureKindV2,
        action_target: Option<&browser_use::v2::ActionTargetV2>,
        format: Option<browser_use::v2::CaptureFormatV2>,
        quality: Option<u8>,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{ErrorClassV2, OperationStateV2};
        let fail = |class: ErrorClassV2, message: &str| {
            Some(browser_use::v2::BrowserResultV2::failure(
                request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(class, message),
            ))
        };
        let format = format.unwrap_or_default();
        if quality.is_some() && format == browser_use::v2::CaptureFormatV2::Png {
            return fail(
                ErrorClassV2::InvalidParams,
                "quality applies to jpeg captures only",
            );
        }
        let (key, identity, document_id) = match self.resolve_native_target(request, "capturing") {
            Ok(resolved) => resolved,
            Err((class, message)) => return fail(class, &message),
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        // A hidden tab has no picture of its own to take: the engine's
        // read-back of a hidden view grabs whatever is on screen at its place,
        // i.e. the page of the *visible* tab (measured: a parked blue tab came
        // back red). Refuse instead of handing the agent another page's pixels.
        if let Some((class, message)) = hidden_capture_refusal(self.visible.contains(&key)) {
            return fail(class, message);
        }
        if kind == browser_use::v2::CaptureKindV2::Element {
            let Some(action_target) = action_target else {
                return fail(
                    ErrorClassV2::InvalidParams,
                    "Element capture needs a CSS locator",
                );
            };
            if action_target.frame != "main" {
                let Some(context) = self
                    .frame_contexts
                    .get(&key)
                    .and_then(|contexts| contexts.get(&action_target.frame))
                    .copied()
                else {
                    return fail(
                        ErrorClassV2::InvalidParams,
                        "Unknown or unsupported frame; call browser_v2_frames first",
                    );
                };
                let Some(offset) = self
                    .frame_offsets
                    .get(&key)
                    .and_then(|offsets| offsets.get(&action_target.frame))
                    .cloned()
                else {
                    return fail(
                        ErrorClassV2::InvalidParams,
                        "The frame offset is unknown; call browser_v2_frames first",
                    );
                };
                let snapshot = self.last_snapshot.get(&key).cloned().unwrap_or_default();
                let script = browser_use::locate::locator_script_for(
                    &action_target.locator,
                    &snapshot,
                    None,
                );
                let params = serde_json::json!({
                    "expression": script,
                    "returnByValue": true,
                    "awaitPromise": false,
                    "timeout": 1000,
                    "contextId": context,
                });
                return match runtime.send_devtools(
                    &identity.target,
                    "Runtime.evaluate",
                    Some(&params),
                ) {
                    Ok(id) => {
                        self.pending_native_element_capture.insert(
                            id,
                            PendingNativeElementCapture {
                                request: request.clone(),
                                target: target_ref_for(&self.instance, &identity),
                                identity,
                                key,
                                document_id,
                                format,
                                quality,
                                offset_x: offset.x as f64,
                                offset_y: offset.y as f64,
                                deadline: Instant::now()
                                    + Duration::from_millis(2000.min(
                                        request.deadline_ms.saturating_sub(browser_use::now_ms()),
                                    )),
                            },
                        );
                        None
                    }
                    Err(error) => {
                        dozer_core::log_error!(
                            super::LOG,
                            "CEF v2 element capture dispatch failed: {error}"
                        );
                        fail(
                            ErrorClassV2::ProviderUnavailable,
                            "Could not resolve the element",
                        )
                    }
                };
            }
            let snapshot = self.last_snapshot.get(&key).cloned().unwrap_or_default();
            let script =
                browser_use::locate::locator_script_for(&action_target.locator, &snapshot, None);
            let params = serde_json::json!({
                "expression": script,
                "returnByValue": true,
                "awaitPromise": false,
                "timeout": 1000,
            });
            return match runtime.send_devtools(&identity.target, "Runtime.evaluate", Some(&params))
            {
                Ok(id) => {
                    self.pending_native_element_capture.insert(
                        id,
                        PendingNativeElementCapture {
                            request: request.clone(),
                            target: target_ref_for(&self.instance, &identity),
                            identity,
                            key,
                            document_id,
                            format,
                            quality,
                            offset_x: 0.0,
                            offset_y: 0.0,
                            deadline: Instant::now()
                                + Duration::from_millis(2000.min(
                                    request.deadline_ms.saturating_sub(browser_use::now_ms()),
                                )),
                        },
                    );
                    None
                }
                Err(error) => {
                    dozer_core::log_error!(
                        super::LOG,
                        "CEF v2 element capture dispatch failed: {error}"
                    );
                    fail(
                        ErrorClassV2::ProviderUnavailable,
                        "Could not resolve the element",
                    )
                }
            };
        }
        if kind == browser_use::v2::CaptureKindV2::FullPage {
            // The size decides whether the engine can render it at all: ask first.
            let _ = runtime.send_devtools(&identity.target, "Page.enable", None);
            return match runtime.send_devtools(&identity.target, "Page.getLayoutMetrics", None) {
                Ok(id) => {
                    self.pending_capture_probe.insert(
                        id,
                        PendingCaptureProbe {
                            request: request.clone(),
                            identity,
                            key,
                            document_id,
                            kind,
                            format,
                            quality,
                            deadline: Instant::now() + Duration::from_millis(3000),
                        },
                    );
                    None
                }
                Err(error) => {
                    dozer_core::log_error!(super::LOG, "CEF v2 capture probe failed: {error}");
                    fail(
                        ErrorClassV2::ProviderUnavailable,
                        "Could not dispatch the capture",
                    )
                }
            };
        }
        self.dispatch_page_capture(PendingCaptureProbe {
            request: request.clone(),
            identity,
            key,
            document_id,
            kind,
            format,
            quality,
            deadline: Instant::now(),
        })
    }

    /// The page size reply of a full-page capture: refuse a page the engine
    /// cannot render, otherwise take the picture.
    fn continue_capture_probe(
        &mut self,
        pending: PendingCaptureProbe,
        body: &str,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{BrowserResultV2, ErrorClassV2, OperationStateV2};
        if Instant::now() >= pending.deadline
            || pending.request.deadline_ms <= browser_use::now_ms()
        {
            return Some(BrowserResultV2::failure(
                &pending.request,
                OperationStateV2::Expired,
                browser_use::v2::BrowserErrorV2::new(
                    ErrorClassV2::Timeout,
                    "Capture expired; screenshot again",
                ),
            ));
        }
        if self
            .targets
            .values()
            .all(|identity| identity != &pending.identity)
        {
            return Some(BrowserResultV2::failure(
                &pending.request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(
                    ErrorClassV2::TargetUnavailable,
                    "The tab closed before the capture completed",
                ),
            ));
        }
        if let Some((width, height)) = browser_use::capture::full_page_pixels(body) {
            dozer_core::log_info!(
                super::LOG,
                "CEF full-page capture size: {width}x{height} device px"
            );
            if let Err(error) = browser_use::capture::check_full_page_pixels(width, height) {
                return Some(BrowserResultV2::failure(
                    &pending.request,
                    OperationStateV2::Failed,
                    error,
                ));
            }
        }
        self.dispatch_page_capture(pending)
    }

    /// Send `Page.captureScreenshot` for a viewport or full-page capture.
    ///
    /// `job.deadline` is unused here: the capture's own budget is computed from the
    /// request, see below.
    fn dispatch_page_capture(
        &mut self,
        job: PendingCaptureProbe,
    ) -> Option<browser_use::v2::BrowserResultV2> {
        use browser_use::v2::{ErrorClassV2, OperationStateV2};
        let PendingCaptureProbe {
            request,
            identity,
            key,
            document_id,
            kind,
            format,
            quality,
            ..
        } = job;
        let request = &request;
        let fail = |class: ErrorClassV2, message: &str| {
            Some(browser_use::v2::BrowserResultV2::failure(
                request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(class, message),
            ))
        };
        let Some(runtime) = self.runtime.as_ref() else {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        };
        // Only a visible tab gets here, so the compositor surface is the right
        // thing to copy.
        let spec = browser_use::capture::CaptureSpec {
            kind,
            format,
            quality,
            from_surface: true,
            clip: None,
        };
        let params = browser_use::capture::capture_params(&spec);
        let target = target_ref_for(&self.instance, &identity);
        // Full-page resizes the widget and waits on a compositor readback, so the
        // budget is the request's own (the MCP side already grants the longer
        // capture timeout for it) rather than the tight observe budget.
        let budget_ms = request
            .deadline_ms
            .saturating_sub(browser_use::now_ms())
            .min(browser_use::v2::CAPTURE_TIMEOUT_MS);
        // `Page.captureScreenshot` needs the Page domain on this engine; the
        // autotest capture path enables it for the same reason. The reply is
        // dropped because nothing about the capture depends on it.
        let _ = runtime.send_devtools(&identity.target, "Page.enable", None);
        match runtime.send_devtools(&identity.target, "Page.captureScreenshot", Some(&params)) {
            Ok(id) => {
                let limit = request
                    .limits
                    .unwrap_or_default()
                    .clamped()
                    .screenshot_bytes;
                self.pending_native_capture.insert(
                    id,
                    PendingNativeCapture {
                        request: request.clone(),
                        identity,
                        key,
                        target,
                        document_id,
                        kind,
                        format,
                        limit,
                        deadline: Instant::now() + Duration::from_millis(budget_ms),
                    },
                );
                None
            }
            Err(error) => {
                dozer_core::log_error!(super::LOG, "CEF v2 capture dispatch failed: {error}");
                fail(
                    ErrorClassV2::ProviderUnavailable,
                    "Could not dispatch the capture",
                )
            }
        }
    }

    /// Turn a `Page.captureScreenshot` reply into a stored artifact plus the
    /// metadata that crosses the wire. Pixels never ride the UDS text frame: the
    /// consumer re-opens the artifact through its own sandboxed root.
    fn finish_native_capture(
        &self,
        pending: &PendingNativeCapture,
        body: &str,
    ) -> browser_use::v2::BrowserResultV2 {
        use browser_use::v2::{BrowserResultV2, CaptureV2, ErrorClassV2, OperationStateV2};
        let fail = |class: ErrorClassV2, message: &str| {
            BrowserResultV2::failure(
                &pending.request,
                OperationStateV2::Failed,
                browser_use::v2::BrowserErrorV2::new(class, message),
            )
        };
        if Instant::now() >= pending.deadline
            || pending.request.deadline_ms <= browser_use::now_ms()
        {
            return fail(ErrorClassV2::Timeout, "Capture expired; screenshot again");
        }
        if self
            .targets
            .values()
            .all(|identity| identity != &pending.identity)
        {
            return fail(
                ErrorClassV2::TargetUnavailable,
                "The tab closed before the capture completed",
            );
        }
        let bytes = match browser_use::capture::decode_screenshot(body) {
            Ok(bytes) => bytes,
            Err(browser_use::capture::CaptureDecodeError::Engine {
                page_not_ready: true,
                ..
            }) => {
                return fail(
                    ErrorClassV2::PageNotReady,
                    "The page moved during the capture; screenshot again",
                );
            }
            Err(browser_use::capture::CaptureDecodeError::Engine { cdp_code, .. }) => {
                // Engine diagnostics only: the reply body is image data.
                dozer_core::log_debug!(
                    super::LOG,
                    "CEF v2 capture rejected by the engine: cdp_code={cdp_code:?}"
                );
                return fail(
                    ErrorClassV2::ProviderUnavailable,
                    "The engine could not produce the capture",
                );
            }
            Err(error) => {
                dozer_core::log_debug!(super::LOG, "CEF v2 capture reply undecodable: {error:?}");
                return fail(
                    ErrorClassV2::Internal,
                    "The capture reply could not be decoded",
                );
            }
        };
        // Over budget is a typed rejection carrying both numbers: a picture that
        // is not the picture asked for is worse than an error the agent can act
        // on, so nothing here crops or downsamples.
        if let browser_use::capture::CaptureBudget::Over { actual, limit } =
            browser_use::capture::check_budget(bytes.len(), pending.limit)
        {
            return BrowserResultV2::failure(
                &pending.request,
                OperationStateV2::Failed,
                browser_use::capture::over_budget_error(actual, limit),
            );
        }
        let dimensions = browser_use::capture::image_dimensions(&bytes, pending.format);
        let request_id: String = pending.request.request_id.clone().into();
        let scope_segment = pending.request.scope.storage_segment();
        let root = browser_use::v2::screenshots_root(&dozer_core::paths::state_dir());
        let name_spec = browser_use::capture::ArtifactNameSpec {
            now_ms: browser_use::now_ms(),
            kind: pending.kind,
            format: pending.format,
            scope_segment: &scope_segment,
            request_id: &request_id,
        };
        let artifact = match store_capture(&root, &name_spec, &bytes) {
            Ok(artifact) => artifact,
            Err(error) => {
                dozer_core::log_error!(super::LOG, "CEF v2 capture could not be stored: {error}");
                return fail(
                    ErrorClassV2::Internal,
                    "The capture could not be stored; screenshot again",
                );
            }
        };
        BrowserResultV2 {
            schema_version: browser_use::v2::SCHEMA_VERSION,
            request_id: pending.request.request_id.clone(),
            operation_id: Some(request_id),
            status: OperationStateV2::Completed,
            target: Some(pending.target.clone()),
            document_id: Some(pending.document_id.clone()),
            observation: None,
            capture: Some(CaptureV2 {
                kind: pending.kind,
                format: pending.format,
                mime: pending.format.mime().to_owned(),
                bytes: bytes.len(),
                width: dimensions.map(|size| size.width),
                height: dimensions.map(|size| size.height),
                artifact,
                frame_id: Some("main".to_owned()),
                truncated: None,
            }),
            tabs: None,
            dialogs: None,
            popups: None,
            diagnostics: None,
            downloads: None,
            frames: None,
            error: None,
            finished_at_ms: Some(browser_use::now_ms()),
        }
    }

    pub fn hide_all(&mut self) {
        self.current = None;
        self.visible.clear();
        if let Some(runtime) = self.runtime.as_ref() {
            for (key, identity) in &self.targets {
                let rendering = self.background.is_active(key, Instant::now());
                let _ = runtime.set_focus(identity, false);
                let _ = runtime.set_hidden(identity, !rendering);
                if let Ok(handle) = runtime.view_handle(&identity.target) {
                    if rendering {
                        set_view_offscreen(handle, self.last_rect, self.window_height);
                    } else {
                        set_view_visible(handle, false);
                    }
                }
            }
        }
        self.refresh_user_input_views();
    }

    pub fn poll_stalled(&mut self) {
        self.poll();
    }
}

/// What to tell a command that cannot run, or ran out of time, because a
/// JavaScript dialog is blocking the page. The renderer is stopped inside the
/// dialog, so no DevTools command is answered until it is answered; naming the
/// dialog lets the agent act on it instead of retrying a command that cannot
/// succeed. The dialog's own text is page content and stays in `browser_v2_dialogs`.
fn dialog_block_message(
    dialogs: &[PendingDialog],
    target: &bytehost_browser_cef::core::TargetId,
) -> Option<String> {
    let dialog = dialogs.iter().find(|dialog| &dialog.target == target)?;
    Some(format!(
        "A JavaScript {} dialog (dialog_id {}) is blocking this page; answer it with \
         browser_v2_dialog, then retry",
        dialog.kind, dialog.dialog_id
    ))
}

/// How long after the last agent action a file chooser is still treated as the
/// agent's: the click is dispatched first, the page asks for the chooser a few
/// milliseconds later.
const CHOOSER_GRACE: Duration = Duration::from_millis(1500);

#[derive(Debug, PartialEq, Eq)]
enum ChooserStep {
    /// Start intercepting: an agent action began.
    Arm,
    /// Still the agent's action (or its grace): push the deadline out.
    Refresh,
    /// Stop intercepting: the person is here, or the grace ran out.
    Disarm,
    /// Nothing to change.
    Keep,
}

/// A native file chooser is intercepted (and cancelled for the page) only while an
/// agent action runs: the agent cannot use a native dialog and one left open would
/// pile up unseen, but a person clicking "choose file" in the panel must still get
/// the real chooser.
fn chooser_step(
    agent_operating: bool,
    person_present: bool,
    armed_until: Option<Instant>,
    now: Instant,
) -> ChooserStep {
    match armed_until {
        Some(_) if person_present => ChooserStep::Disarm,
        Some(_) if agent_operating => ChooserStep::Refresh,
        Some(until) if now >= until => ChooserStep::Disarm,
        Some(_) => ChooserStep::Keep,
        None if agent_operating && !person_present => ChooserStep::Arm,
        None => ChooserStep::Keep,
    }
}

/// `cancel: true` makes the page see the same `cancel` event a dismissed chooser
/// gives, instead of a chooser that never answers.
fn chooser_intercept_params(enabled: bool) -> serde_json::Value {
    if enabled {
        serde_json::json!({"enabled": true, "cancel": true})
    } else {
        serde_json::json!({"enabled": false})
    }
}

/// How long a background page keeps rendering after the agent's last request on it.
const BACKGROUND_RENDER_IDLE: Duration = Duration::from_secs(30);

/// Until when a request keeps its page rendering. The deadline comes from the wire, so it
/// is capped: an absurd one must not overflow the clock.
fn background_render_until(now: Instant, budget_ms: u64) -> Instant {
    let budget = budget_ms.min(browser_use::v2::MAX_COMMAND_TIMEOUT_MS);
    now + Duration::from_millis(budget) + BACKGROUND_RENDER_IDLE
}

/// Hidden pages an agent is using. A hidden page runs no animation frames and drops wheel
/// input, so while one is in use it is kept rendering off screen instead.
#[derive(Default)]
struct BackgroundRender {
    until: HashMap<TargetKey, Instant>,
}

impl BackgroundRender {
    fn touch(&mut self, key: TargetKey, until: Instant) {
        let slot = self.until.entry(key).or_insert(until);
        *slot = (*slot).max(until);
    }

    fn is_active(&self, key: &TargetKey, now: Instant) -> bool {
        self.until.get(key).is_some_and(|until| now < *until)
    }

    fn take_expired(&mut self, now: Instant) -> Vec<TargetKey> {
        let expired: Vec<_> = self
            .until
            .iter()
            .filter(|(_, until)| now >= **until)
            .map(|(key, _)| *key)
            .collect();
        for key in &expired {
            self.until.remove(key);
        }
        expired
    }

    fn next_expiry(&self) -> Option<Instant> {
        self.until.values().min().copied()
    }

    fn forget(&mut self, key: &TargetKey) {
        self.until.remove(key);
    }
}

/// Where a page's popup belongs: the browser that owns the page, not the one on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupDestination {
    Home,
    Project(i64),
}

pub fn popup_destination(context: Context) -> PopupDestination {
    match context.project_id {
        Some(project_id) if !context.home => PopupDestination::Project(project_id),
        _ => PopupDestination::Home,
    }
}

/// Whether requests for `wanted` can be served: it is on screen, or it is a project that
/// still holds a page from earlier. The global (home) scope must be on screen.
fn scope_available(
    targets: &HashMap<TargetKey, TargetIdentity>,
    current: Option<Context>,
    wanted: Context,
) -> bool {
    current == Some(wanted) || (!wanted.home && targets.keys().any(|key| key.context == wanted))
}

/// The tab a request without a target lands on: the one the person saw last, on screen or
/// not. The engine calls every rendering tab "active", so it only decides before any tab of
/// the context has been shown.
fn default_tab_flag(
    key: TargetKey,
    last_active: &HashMap<Context, usize>,
    engine_active: bool,
) -> bool {
    last_active
        .get(&key.context)
        .map_or(engine_active, |tab| *tab == key.tab)
}

/// Why a capture of this tab must be refused, if it must. Only a visible tab has
/// pixels of its own; see the comment at the call site.
fn hidden_capture_refusal(visible: bool) -> Option<(browser_use::v2::ErrorClassV2, &'static str)> {
    (!visible).then_some((
        browser_use::v2::ErrorClassV2::TargetUnavailable,
        "This tab is not on screen (it is behind another tab, another project is in front, \
         or its panel is collapsed), so a screenshot would not show its page; for a background \
         tab of this project use select_tab, otherwise ask the person to show it, then capture again",
    ))
}

fn retired_targets(
    targets: &HashMap<TargetKey, TargetIdentity>,
    inventory: &[(Context, usize)],
) -> Vec<TargetKey> {
    let live: HashSet<TargetKey> = inventory
        .iter()
        .map(|&(context, tab)| TargetKey { context, tab })
        .collect();
    targets
        .keys()
        .filter(|key| !live.contains(key))
        .copied()
        .collect()
}

fn event_matches(
    targets: &HashMap<TargetKey, TargetIdentity>,
    closing: &HashSet<TargetKey>,
    event: &CefPageEvent,
) -> bool {
    let key = TargetKey {
        context: event.context,
        tab: event.tab,
    };
    !closing.contains(&key) && targets.get(&key) == Some(&event.identity)
}

fn urls_equivalent(a: &str, b: &str) -> bool {
    match (url::Url::parse(a.trim()), url::Url::parse(b.trim())) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.trim() == b.trim(),
    }
}

fn parent_view(window: &Window) -> Result<usize, String> {
    let handle = window
        .window_handle()
        .map_err(|error| format!("window handle: {error}"))?;
    match handle.as_raw() {
        RawWindowHandle::AppKit(appkit) => Ok(appkit.ns_view.as_ptr() as usize),
        other => Err(format!("unexpected raw handle: {other:?}")),
    }
}

/// Profile format this build reads and writes. Bump only when the on-disk profile
/// layout changes in a way an older build cannot use; a marker with a larger value
/// is refused (see [`check_profile_root`]).
const PROFILE_FORMAT: u32 = 1;
/// CEF version this build runs (`scripts/cef/runtime-manifest.json` `cache_version`;
/// a test keeps the two equal).
const RUNNING_CEF_VERSION: &str = "156.0.30";
/// Marker file name, a direct child of `<state>/browser/cef/profiles/`. It is a FILE next
/// to the `system`/`global`/`project-*` directories, not a nested profile directory.
const PROFILE_MARKER: &str = ".dozer-profile.json";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ProfileMarker {
    format: u32,
    cef_version: String,
    written_by: String,
}

/// Result of inspecting the profiles root before CEF starts.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ProfileCheck {
    /// No marker: first run, or a profile from a build that predates markers.
    Fresh,
    Compatible,
    /// Same format, different CEF version; carries the previous `cef_version`.
    UpgradedFrom(String),
    /// Marker `format` is greater than [`PROFILE_FORMAT`]: nothing was written.
    IncompatibleNewer {
        found_format: u32,
    },
    /// Marker exists but is not valid JSON of the expected shape: nothing was written.
    Corrupt(String),
}

/// Inspect (and, when safe, update) the profile format marker in `profiles_root`.
///
/// `Fresh` writes the marker. `Compatible`/`UpgradedFrom` rewrite it with the running CEF
/// and Dozer version, after copying the previous marker to `<marker>.bak`.
/// `IncompatibleNewer` and `Corrupt` never write: an old build must not stamp over (and
/// thereby bless) a profile a newer one owns, and a damaged marker is evidence to keep.
/// A marker write failure is logged, not fatal: browsing works, only the upgrade/rollback
/// guard is missing for this run.
fn check_profile_root(profiles_root: &std::path::Path, running_cef: &str) -> ProfileCheck {
    let marker_path = profiles_root.join(PROFILE_MARKER);
    let existing = match std::fs::read_to_string(&marker_path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return ProfileCheck::Corrupt(error.to_string()),
    };
    let current = ProfileMarker {
        format: PROFILE_FORMAT,
        cef_version: running_cef.to_owned(),
        written_by: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let outcome = match existing {
        None => ProfileCheck::Fresh,
        Some(text) => match serde_json::from_str::<ProfileMarker>(&text) {
            Err(error) => return ProfileCheck::Corrupt(error.to_string()),
            Ok(found) if found.format > PROFILE_FORMAT => {
                return ProfileCheck::IncompatibleNewer {
                    found_format: found.format,
                };
            }
            Ok(found) if found.cef_version == running_cef => ProfileCheck::Compatible,
            Ok(found) => ProfileCheck::UpgradedFrom(found.cef_version),
        },
    };
    if let Err(error) = write_profile_marker(
        profiles_root,
        &marker_path,
        &current,
        !matches!(outcome, ProfileCheck::Fresh),
    ) {
        dozer_core::log_warn!(
            super::LOG,
            "无法写入浏览器 profile 标记 {}: {error}",
            marker_path.display()
        );
    }
    outcome
}

fn write_profile_marker(
    profiles_root: &std::path::Path,
    marker_path: &std::path::Path,
    marker: &ProfileMarker,
    back_up_previous: bool,
) -> std::io::Result<()> {
    std::fs::create_dir_all(profiles_root)?;
    if back_up_previous {
        std::fs::copy(
            marker_path,
            profiles_root.join(format!("{PROFILE_MARKER}.bak")),
        )?;
    }
    let tmp = profiles_root.join(format!("{PROFILE_MARKER}.tmp"));
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(marker).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, marker_path)
}

/// Framework binary path relative to `Contents/Frameworks`, as cef-rs'
/// `LibraryLoader` joins it.
const FRAMEWORK_RELATIVE_PATH: &str =
    "Chromium Embedded Framework.framework/Chromium Embedded Framework";

/// Why CEF cannot be started. Surfaced as the init error string, so the
/// panel can show it instead of the process aborting.
#[derive(Debug, Clone, PartialEq, Eq)]
enum InitError {
    FrameworkMissing {
        path: PathBuf,
    },
    FrameworkUnreadable {
        path: PathBuf,
        reason: String,
    },
    HelperMissing(String),
    /// The profile marker says a newer Dozer wrote this profile.
    ProfileNewer {
        found_format: u32,
    },
    /// The profile marker exists but cannot be parsed; it is left untouched.
    ProfileCorrupt(String),
    /// `CefRuntime::initialize` (or `current_exe`) failed for another reason.
    StartFailed(String),
}

impl InitError {
    /// `dozer.web` locale key the panel shows for this failure.
    fn reason_key(&self) -> &'static str {
        match self {
            Self::FrameworkMissing { .. } => "engine.framework_missing",
            Self::FrameworkUnreadable { .. } => "engine.framework_unreadable",
            Self::HelperMissing(_) => "engine.helper_missing",
            Self::ProfileNewer { .. } => "engine.profile_newer",
            Self::ProfileCorrupt(_) => "engine.profile_corrupt",
            Self::StartFailed(_) => "engine.init_failed",
        }
    }
}

/// Engine availability as reported to the panel (via `Message::BrowserEngineStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CefEngineStatus {
    Ready,
    Unavailable {
        reason_key: &'static str,
        detail: String,
    },
}

/// Init-failure bookkeeping. A failed init is sticky (no per-frame retry loop)
/// until `retry`, which clears it exactly once; a retry while healthy or while
/// no failure is recorded is refused, so two clicks cannot build two runtimes.
#[derive(Default)]
struct EngineGate {
    failure: Option<InitError>,
    announced_unavailable: bool,
    closed: bool,
}

impl EngineGate {
    fn may_initialize(&self) -> bool {
        !self.closed && self.failure.is_none()
    }

    /// The app is exiting: no initialization or retry from here on.
    fn close(&mut self) {
        self.closed = true;
        self.failure = None;
    }

    fn record_failure(&mut self, error: InitError) -> CefEngineStatus {
        let status = CefEngineStatus::Unavailable {
            reason_key: error.reason_key(),
            detail: error.to_string(),
        };
        self.failure = Some(error);
        self.announced_unavailable = true;
        status
    }

    /// `Some(Ready)` only when the panel was previously told it is unavailable.
    fn record_ready(&mut self) -> Option<CefEngineStatus> {
        self.failure = None;
        std::mem::take(&mut self.announced_unavailable).then_some(CefEngineStatus::Ready)
    }

    /// Clear the recorded failure so the next init attempt may run. `false`
    /// when there is nothing to retry (already healthy / retry already taken).
    fn retry(&mut self) -> bool {
        self.failure.take().is_some()
    }
}

impl std::fmt::Display for InitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FrameworkMissing { path } => write!(
                f,
                "CEF framework is missing at {}; build the app with DOZER_CEF=1 or reinstall",
                path.display()
            ),
            Self::FrameworkUnreadable { path, reason } => write!(
                f,
                "CEF framework at {} is not readable: {reason}",
                path.display()
            ),
            Self::HelperMissing(message) | Self::StartFailed(message) => f.write_str(message),
            Self::ProfileNewer { found_format } => write!(
                f,
                "browser profile format {found_format} was written by a newer Dozer (this build supports {PROFILE_FORMAT}); \
                 not writing to it. Update Dozer or restore the pre-upgrade profile backup"
            ),
            Self::ProfileCorrupt(reason) => write!(
                f,
                "browser profile marker is unreadable ({reason}); left untouched. \
                 Restore the profile backup or remove {PROFILE_MARKER} to start fresh"
            ),
        }
    }
}

/// Check the framework binary exists and is readable BEFORE calling
/// `CefRuntime::initialize`. cef-rs' `LibraryLoader::new` does
/// `canonicalize().unwrap()` on this exact path (exe parent joined with
/// `../Frameworks/...`), so a missing framework otherwise panics and aborts
/// the whole GUI (SIGABRT), which cannot be caught. The path is computed the
/// same way the loader does so the two never disagree.
fn framework_path_check(exe: &std::path::Path) -> Result<PathBuf, InitError> {
    let candidate = exe
        .parent()
        .ok_or_else(|| InitError::FrameworkMissing {
            path: exe.to_path_buf(),
        })?
        .join("../Frameworks")
        .join(FRAMEWORK_RELATIVE_PATH);
    let resolved = candidate
        .canonicalize()
        .map_err(|_| InitError::FrameworkMissing {
            path: candidate.clone(),
        })?;
    match std::fs::File::open(&resolved) {
        Ok(file) => match file.metadata() {
            Ok(meta) if meta.is_file() => Ok(resolved),
            _ => Err(InitError::FrameworkUnreadable {
                path: resolved,
                reason: "not a regular file".to_owned(),
            }),
        },
        Err(error) => Err(InitError::FrameworkUnreadable {
            path: resolved,
            reason: error.to_string(),
        }),
    }
}

fn context_for_scope(scope: &browser_use::v2::Scope) -> Option<Context> {
    match scope {
        browser_use::v2::Scope::Project { project } => project
            .as_str()
            .strip_prefix('p')
            .and_then(|id| id.parse::<i64>().ok())
            .map(|project_id| Context {
                project_id: Some(project_id),
                home: false,
            }),
        browser_use::v2::Scope::Global => Some(Context {
            project_id: None,
            home: true,
        }),
    }
}

/// Targets of exactly one context, ordered by tab so the anchor choice is deterministic.
fn keys_in_context(
    targets: &HashMap<TargetKey, TargetIdentity>,
    context: Context,
) -> Vec<TargetKey> {
    let mut keys: Vec<TargetKey> = targets
        .keys()
        .filter(|key| key.context == context)
        .copied()
        .collect();
    keys.sort_by_key(|key| key.tab);
    keys
}

/// `scheme://host[:port]` of an http(s) URL, the shape `Storage.clearDataForOrigin` takes.
fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    (!authority.is_empty()).then(|| format!("{scheme}://{authority}"))
}

/// Origins implied by one cookie `domain` (leading dot stripped; both schemes, since a cookie
/// does not say which one stored the data).
fn origins_for_cookie_domain(domain: &str) -> [String; 2] {
    let host = domain.trim_start_matches('.');
    [format!("https://{host}"), format!("http://{host}")]
}

/// The steps `clear_scope_storage` performs, behind a trait so the ORDER is unit-testable.
trait ClearHost {
    /// Fail the scope's pending operations and stop new ones from resolving its targets.
    fn cancel_pending_and_mark_closing(&mut self, keys: &[TargetKey]);
    /// Send every page to `about:blank` so no script writes storage during the wipe.
    fn blank_pages(&mut self, keys: &[TargetKey]) -> Result<(), String>;
    /// Wipe through the anchor target's DevTools; must verify the cookie jar is empty.
    fn wipe(&mut self, context: Context, anchor: TargetKey) -> Result<(), String>;
    fn close_targets(&mut self, keys: &[TargetKey]);
    /// Drop documents/snapshots/frames so old refs cannot resolve.
    fn invalidate_refs(&mut self, keys: &[TargetKey]);
}

fn run_clear_sequence<H: ClearHost>(
    host: &mut H,
    context: Context,
    keys: &[TargetKey],
) -> Result<(), (browser_use::v2::ErrorClassV2, String)> {
    use browser_use::v2::ErrorClassV2;
    let Some(anchor) = keys.first().copied() else {
        return Err((
            ErrorClassV2::TargetUnavailable,
            "No browser target exists in this scope; open a tab in it first".into(),
        ));
    };
    host.cancel_pending_and_mark_closing(keys);
    let outcome = host
        .blank_pages(keys)
        .and_then(|()| host.wipe(context, anchor));
    // Close and invalidate even when the wipe failed: the pages were already blanked and the
    // scope's refs no longer describe anything.
    host.close_targets(keys);
    host.invalidate_refs(keys);
    outcome.map_err(|message| (ErrorClassV2::Internal, message))
}

impl CefBackend {
    /// Pump until every id has a reply (or `timeout`); returns replies in `ids` order.
    fn clear_await(
        &mut self,
        ids: &[i32],
        timeout: Duration,
    ) -> Result<Vec<serde_json::Value>, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if ids.iter().all(|id| self.clear_results.contains_key(id)) {
                return ids
                    .iter()
                    .map(|id| {
                        let body = self.clear_results.remove(id).unwrap_or_default();
                        let value: serde_json::Value =
                            serde_json::from_str(&body).map_err(|error| error.to_string())?;
                        match value.get("error") {
                            Some(error) => Err(format!("DevTools error: {error}")),
                            None => Ok(value["result"].clone()),
                        }
                    })
                    .collect();
            }
            if Instant::now() >= deadline {
                for id in ids {
                    self.clear_waiting.remove(id);
                    self.clear_results.remove(id);
                    if let Some(runtime) = &self.runtime {
                        runtime.cancel_devtools(*id);
                    }
                }
                return Err("timed out waiting for the browser".into());
            }
            self.poll();
            // 同上:CEF 的 `clearBrowsingData` 结果只能靠泵消息循环收到,
            // 5ms 让出 + 外层 `deadline` 兜底。
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn clear_send(
        &mut self,
        key: TargetKey,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<i32, String> {
        let identity = self
            .targets
            .get(&key)
            .cloned()
            .ok_or_else(|| "target is gone".to_owned())?;
        let runtime = self
            .runtime
            .as_ref()
            .ok_or("CEF runtime is not initialized")?;
        let id = runtime
            .send_devtools(&identity.target, method, params.as_ref())
            .map_err(|error| error.to_string())?;
        self.clear_waiting.insert(id);
        Ok(id)
    }

    fn clear_cookie_domains(&mut self, anchor: TargetKey) -> Result<Vec<String>, String> {
        let id = self.clear_send(anchor, "Network.getAllCookies", None)?;
        let reply = self.clear_await(&[id], Duration::from_secs(5))?;
        Ok(reply[0]["cookies"]
            .as_array()
            .map(|cookies| {
                cookies
                    .iter()
                    .filter_map(|cookie| cookie["domain"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default())
    }
}

impl ClearHost for CefBackend {
    fn cancel_pending_and_mark_closing(&mut self, keys: &[TargetKey]) {
        for key in keys {
            self.closing.insert(*key);
            self.cancel_pending(*key);
            // Waits and drags live in their own tables (`timed.rs`): without this an in-flight
            // `browser_v2_wait` would run to its own deadline against the dying page.
            self.cancel_timed(
                *key,
                browser_use::v2::ErrorClassV2::Cancelled,
                "The scope's site data is being cleared",
                true,
            );
            self.takeover.remove(key);
            self.auth_challenges.remove(key);
        }
    }

    fn blank_pages(&mut self, keys: &[TargetKey]) -> Result<(), String> {
        let mut ids = Vec::new();
        for key in keys {
            ids.push(self.clear_send(
                *key,
                "Page.navigate",
                Some(serde_json::json!({"url": "about:blank"})),
            )?);
        }
        self.clear_await(&ids, Duration::from_secs(5)).map(|_| ())
    }

    fn wipe(&mut self, context: Context, anchor: TargetKey) -> Result<(), String> {
        let mut origins: HashSet<String> = self
            .visited_origins
            .get(&context)
            .cloned()
            .unwrap_or_default();
        // Open pages' origins were recorded when their navigation was acknowledged; the last
        // URL covers a page that navigated but whose event is still queued.
        for key in keys_in_context(&self.targets, context) {
            if let Some(origin) = self.last_url.get(&key).and_then(|url| origin_of(url)) {
                origins.insert(origin);
            }
        }
        for domain in self.clear_cookie_domains(anchor)? {
            origins.extend(origins_for_cookie_domain(&domain));
        }
        let mut ids = vec![
            self.clear_send(anchor, "Network.clearBrowserCookies", None)?,
            self.clear_send(anchor, "Network.clearBrowserCache", None)?,
        ];
        let mut sorted: Vec<String> = origins.into_iter().collect();
        sorted.sort();
        for origin in &sorted {
            ids.push(self.clear_send(
                anchor,
                "Storage.clearDataForOrigin",
                Some(serde_json::json!({"origin": origin, "storageTypes": "all"})),
            )?);
        }
        // An origin that is not a valid URL (e.g. a bare IP cookie domain with a port we do not
        // know) answers with a DevTools error; that is not a failed wipe, the jar check below is.
        let deadline = Instant::now() + Duration::from_secs(10);
        for id in ids {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if let Err(error) = self.clear_await(&[id], remaining.max(Duration::from_millis(50)))
                && error.starts_with("timed out")
            {
                return Err(error);
            }
        }
        let left = self.clear_cookie_domains(anchor)?;
        if left.is_empty() {
            dozer_core::log_info!(
                super::LOG,
                "CEF scope storage cleared: context={context:?} origins={}",
                sorted.len()
            );
            Ok(())
        } else {
            Err(format!("{} cookies survived the wipe", left.len()))
        }
    }

    fn close_targets(&mut self, keys: &[TargetKey]) {
        // Same teardown as `reconcile_tabs`/`shutdown`: detaching the native view is what makes
        // CEF close the browser (calling `close_target` on a view-hosted browser is not used
        // anywhere else and may take the host-window close path). Drain an autorelease pool per
        // pass or AppKit never deallocs the view and `OnBeforeClose` does not arrive.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let pass = |this: &mut Self| {
                this.poll();
                for key in keys {
                    if this.targets.contains_key(key) {
                        this.detach_surface(key);
                    }
                }
                this.poll();
            };
            #[cfg(target_os = "macos")]
            objc2::rc::autoreleasepool(|_| pass(self));
            #[cfg(not(target_os = "macos"))]
            pass(self);
            if !keys.iter().any(|key| self.targets.contains_key(key)) {
                break;
            }
            if Instant::now() >= deadline {
                dozer_core::log_error!(super::LOG, "CEF clear: targets did not close in time");
                break;
            }
            // 同上:`on_before_close` 由 CEF 消息循环派发,这里 10ms 让出,
            // 上限是 `deadline`(超时会记 error,不会静默)。
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn invalidate_refs(&mut self, keys: &[TargetKey]) {
        for key in keys {
            self.documents.remove(key);
            self.last_snapshot.remove(key);
            self.frame_contexts.remove(key);
            self.frame_offsets.remove(key);
            self.last_url.remove(key);
        }
    }
}

fn helper_path() -> Result<PathBuf, String> {
    if let Ok(path) = std::env::var("DOZER_CEF_HELPER") {
        let path = PathBuf::from(path);
        if path.exists() {
            return Ok(path);
        }
        return Err(format!(
            "DOZER_CEF_HELPER does not exist: {}",
            path.display()
        ));
    }
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let frameworks = exe
        .parent()
        .and_then(|macos| macos.parent())
        .map(|contents| contents.join("Frameworks"))
        .ok_or_else(|| "cannot derive bundle Frameworks directory".to_owned())?;
    let helper = frameworks.join("Dozer CEF Helper.app/Contents/MacOS/Dozer CEF Helper");
    if helper.exists() {
        Ok(helper)
    } else {
        Err(format!(
            "CEF helper is missing at {}; build the app with DOZER_CEF=1",
            helper.display()
        ))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct EvaluateError {
    code: &'static str,
    message: &'static str,
    cdp_code: Option<i64>,
}

/// Decode a CDP `Runtime.evaluate` reply.
///
/// `returnByValue` keeps a page-returned *string* as a JSON string, but
/// `dom.js` returns an object, so the reply carries a JSON object under
/// `result.result.value` and has to be serialized back for `decode_dom_result`.
/// Anything else is classified: engine errors during navigation (`page_not_ready`)
/// are retryable, page-script exceptions (`page_error`) are not a provider fault,
/// and malformed replies are `invalid_result`.
/// Finish a native observation by recording the snapshot its refs belong to,
/// then building the completed result.
///
/// Both the AX and AX-dispatch-failure completion paths must go through this
/// function. The legacy `observe_v2` bridge already wrote `last_snapshot`; when
/// the native path forgot, every ref returned by `browser_v2_observe` was
/// immediately rejected as stale.
fn complete_native_observation(
    last_snapshot: &mut std::collections::HashMap<TargetKey, String>,
    request: &browser_use::v2::BrowserRequestV2,
    target: browser_use::v2::TargetRef,
    document_id: &str,
    key: TargetKey,
    observation: browser_use::v2::ObservationV2,
) -> browser_use::v2::BrowserResultV2 {
    last_snapshot.insert(key, observation.snapshot_id.clone());
    native_result(request, target, document_id, observation)
}

fn native_result(
    request: &browser_use::v2::BrowserRequestV2,
    target: browser_use::v2::TargetRef,
    document_id: &str,
    observation: browser_use::v2::ObservationV2,
) -> browser_use::v2::BrowserResultV2 {
    let operation_id: String = request.request_id.clone().into();
    browser_use::v2::BrowserResultV2 {
        schema_version: browser_use::v2::SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some(operation_id),
        status: browser_use::v2::OperationStateV2::Completed,
        target: Some(target),
        document_id: Some(document_id.to_owned()),
        observation: Some(observation),
        capture: None,
        tabs: None,
        dialogs: None,
        popups: None,
        diagnostics: None,
        downloads: None,
        frames: None,
        error: None,
        finished_at_ms: Some(browser_use::now_ms()),
    }
}

/// Write one capture into the bounded artifact area and return its wire id.
///
/// The sweep runs immediately before the write, so the directory's observable
/// steady state is exactly the retention cap and unbounded agent-driven growth
/// is impossible. The bytes land as `<name>.part` and are renamed into place:
/// `is_artifact_name` rejects that suffix, so neither a concurrent sweep nor a
/// reader can ever see a half-written artifact.
fn store_capture(
    root: &std::path::Path,
    spec: &browser_use::capture::ArtifactNameSpec,
    bytes: &[u8],
) -> std::io::Result<String> {
    use browser_use::capture::{
        ArtifactEntry, ArtifactRetention, artifact_name, is_artifact_name, plan_artifact_sweep,
    };
    std::fs::create_dir_all(root)?;
    let entries: Vec<ArtifactEntry> = std::fs::read_dir(root)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_artifact_name(&name) {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            Some(ArtifactEntry {
                name,
                mtime: metadata.modified().ok()?,
                len: metadata.len(),
            })
        })
        .collect();
    for name in plan_artifact_sweep(
        &entries,
        std::time::SystemTime::now(),
        ArtifactRetention::default(),
    ) {
        // Failing to delete only leaves the area slightly over budget; the write
        // below is what the agent is waiting on.
        let _ = std::fs::remove_file(root.join(&name));
    }
    let name = artifact_name(spec);
    let part = root.join(format!("{name}.part"));
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, root.join(&name))?;
    Ok(browser_use::capture::artifact_id(&name))
}

/// Host-side ref validation before any side effect.
/// The engine-side target name inside a v2 target ref (`<instance>:target-2`
/// -> `target-2`), which is what `tab_by_target` is keyed by.
fn target_suffix(target_ref: &str) -> &str {
    target_ref
        .split_once(':')
        .map(|(_, rest)| rest)
        .unwrap_or(target_ref)
}

fn target_ref_for(instance: &str, identity: &TargetIdentity) -> browser_use::v2::TargetRef {
    browser_use::v2::TargetRef {
        target_id: format!("{instance}:{}", identity.target.as_str()),
        generation: identity.generation.get(),
    }
}

fn frame_eval_params(context_id: Option<i64>) -> serde_json::Value {
    let mut params = serde_json::json!({
        "expression": FRAME_OBSERVE_SCRIPT,
        "returnByValue": true,
        "awaitPromise": false,
        "timeout": 1000,
    });
    if let Some(context_id) = context_id {
        params["contextId"] = serde_json::json!(context_id);
    }
    params
}

fn unavailable_frame(
    frame: &FrameNode,
    reason: String,
    offset: Option<browser_use::v2::PointV2>,
) -> browser_use::v2::FrameV2 {
    browser_use::v2::FrameV2 {
        frame_id: frame.id.clone(),
        parent_id: frame.parent_id.clone(),
        depth: frame.depth,
        url: frame.url.clone(),
        origin: frame.origin.clone(),
        status: "unavailable".to_owned(),
        reason: Some(reason),
        title: None,
        text: None,
        elements: Vec::new(),
        viewport: None,
        offset,
    }
}

/// Map the CEF seam's error taxonomy onto the v2 wire. Dialog answering only
/// produces a handful of classes; anything else is an internal fault.
fn map_cef_error_class(
    class: bytehost_browser_cef::core::ErrorClass,
) -> browser_use::v2::ErrorClassV2 {
    use browser_use::v2::ErrorClassV2;
    use bytehost_browser_cef::core::ErrorClass;
    match class {
        ErrorClass::InvalidParams => ErrorClassV2::InvalidParams,
        ErrorClass::UnsupportedCapability => ErrorClassV2::UnsupportedCapability,
        ErrorClass::ProjectUnavailable => ErrorClassV2::ProjectUnavailable,
        ErrorClass::TargetUnavailable => ErrorClassV2::TargetUnavailable,
        ErrorClass::ProviderUnavailable => ErrorClassV2::ProviderUnavailable,
        ErrorClass::Timeout => ErrorClassV2::Timeout,
        ErrorClass::Cancelled => ErrorClassV2::Cancelled,
        ErrorClass::UserInterrupted => ErrorClassV2::UserInterrupted,
        ErrorClass::Forbidden => ErrorClassV2::NavigationDenied,
        _ => ErrorClassV2::Internal,
    }
}

fn target_matches(
    instance: &str,
    identity: &TargetIdentity,
    target: &browser_use::v2::TargetRef,
) -> bool {
    target.generation == identity.generation.get()
        && target.target_id == format!("{instance}:{}", identity.target.as_str())
}

/// A ref belongs to one frame; the action's frame must be that frame.
fn ref_frame_conflict(
    action_frame: &str,
    element: &browser_use::v2::ElementRefV2,
) -> Option<String> {
    (action_frame != element.frame_id).then(|| {
        format!(
            "The element ref belongs to frame {}, not {action_frame}",
            element.frame_id
        )
    })
}

fn ref_mismatch(
    instance: &str,
    identity: &TargetIdentity,
    main_document: &str,
    last_snapshot: Option<&str>,
    element: &browser_use::v2::ElementRefV2,
) -> Option<(&'static str, &'static str)> {
    if !target_matches(instance, identity, &element.target) {
        return Some((
            "stale_element",
            "Element ref belongs to a different target generation; observe again",
        ));
    }
    let document_ok = if element.frame_id == "main" {
        element.document_id == main_document
    } else {
        element
            .document_id
            .starts_with(&format!("{main_document}:{}:", element.frame_id))
    };
    if !document_ok {
        return Some(("stale_element", "The page changed; observe_v2 again"));
    }
    if last_snapshot != Some(element.snapshot_id.as_str()) {
        return Some((
            "stale_snapshot",
            "Element ref belongs to an older snapshot; observe_v2 again",
        ));
    }
    None
}

fn observation_outcome(
    command: &browser_use::BrowserCommand,
    observation: &browser_use::v2::ObservationV2,
) -> browser_use::BrowserOutcome {
    match serde_json::to_value(observation) {
        Ok(value) => browser_use::BrowserOutcome::success(command, value),
        Err(_) => browser_use::BrowserOutcome::error(
            command,
            "invalid_result",
            "Observation could not be serialized",
        ),
    }
}

/// What a click presses: how many times, with which button and held keys.
struct ClickParams<'a> {
    click_count: u8,
    button: &'a str,
    /// CDP modifier bits (Alt=1, Ctrl=2, Meta=4, Shift=8).
    modifiers: u8,
}

impl ClickParams<'static> {
    const fn plain_left() -> Self {
        Self {
            click_count: 1,
            button: "left",
            modifiers: 0,
        }
    }
}

/// The three `Input.dispatchMouseEvent` payloads of a click. The held keys go
/// on every one of them so the page sees them on `mousedown` and `mouseup`.
fn click_events(x: f64, y: f64, click: &ClickParams) -> Result<[serde_json::Value; 3], String> {
    let pressed_buttons = match click.button {
        "left" => 1,
        "right" => 2,
        "middle" => 4,
        other => return Err(format!("unsupported mouse button {other}")),
    };
    let events = [
        ("mouseMoved", "none", 0, 0),
        (
            "mousePressed",
            click.button,
            pressed_buttons,
            click.click_count,
        ),
        ("mouseReleased", click.button, 0, click.click_count),
    ];
    Ok(events.map(|(event_type, event_button, buttons, count)| {
        serde_json::json!({
            "type": event_type,
            "x": x,
            "y": y,
            "button": event_button,
            "buttons": buttons,
            "clickCount": count,
            "modifiers": click.modifiers,
        })
    }))
}

/// Dispatch a real click through the engine input pipeline.
fn dispatch_click(
    runtime: &CefRuntime,
    identity: &TargetIdentity,
    x: f64,
    y: f64,
    click: ClickParams,
) -> Result<(), String> {
    for params in click_events(x, y, &click)? {
        runtime
            .send_devtools(&identity.target, "Input.dispatchMouseEvent", Some(&params))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Move the engine pointer to an element without pressing a button.
fn dispatch_hover(
    runtime: &CefRuntime,
    identity: &TargetIdentity,
    x: f64,
    y: f64,
) -> Result<(), String> {
    let params = serde_json::json!({
        "type": "mouseMoved",
        "x": x,
        "y": y,
        "button": "none",
        "buttons": 0,
    });
    runtime
        .send_devtools(&identity.target, "Input.dispatchMouseEvent", Some(&params))
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Dispatch a wheel event at a page point. `delta_y` is positive to scroll down.
fn dispatch_wheel(
    runtime: &CefRuntime,
    identity: &TargetIdentity,
    x: f64,
    y: f64,
    delta_x: f64,
    delta_y: f64,
) -> Result<(), String> {
    let params = serde_json::json!({
        "type": "mouseWheel",
        "x": x,
        "y": y,
        "button": "none",
        "buttons": 0,
        "deltaX": delta_x,
        "deltaY": delta_y,
    });
    runtime
        .send_devtools(&identity.target, "Input.dispatchMouseEvent", Some(&params))
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn insert_text(runtime: &CefRuntime, identity: &TargetIdentity, text: &str) -> Result<(), String> {
    runtime
        .send_devtools(
            &identity.target,
            "Input.insertText",
            Some(&serde_json::json!({ "text": text })),
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
}

struct KeyDescriptor {
    key: String,
    code: String,
    virtual_key: i32,
    text: Option<String>,
}

/// Parse `Control+A`, `Meta+Shift+Tab`, `Enter` and similar into the CDP
/// modifier mask and key name. A lone printable character is a key too.
fn parse_key_chord(keys: &str) -> Result<(i32, String), String> {
    let trimmed = keys.trim();
    if trimmed.is_empty() {
        return Err("keys is empty".into());
    }
    let parts: Vec<&str> = trimmed.split('+').collect();
    let mut modifiers = 0;
    for part in &parts[..parts.len().saturating_sub(1)] {
        modifiers |= match part.to_ascii_lowercase().as_str() {
            "alt" | "option" => 1,
            "ctrl" | "control" => 2,
            "meta" | "cmd" | "command" | "super" => 4,
            "shift" => 8,
            other => return Err(format!("unknown key modifier {other}")),
        };
    }
    let key = parts[parts.len() - 1].trim();
    if key.is_empty() {
        return Err("keys is empty".into());
    }
    Ok((modifiers, key.to_string()))
}

fn key_descriptor(name: &str, modifiers: i32) -> Result<KeyDescriptor, String> {
    let fixed = |key: &str, code: &str, virtual_key: i32, text: Option<&str>| KeyDescriptor {
        key: key.into(),
        code: code.into(),
        virtual_key,
        text: text.map(str::to_string),
    };
    let descriptor = match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => fixed("Enter", "Enter", 13, Some("\r")),
        "tab" => fixed("Tab", "Tab", 9, None),
        "escape" | "esc" => fixed("Escape", "Escape", 27, None),
        "backspace" => fixed("Backspace", "Backspace", 8, None),
        "delete" | "del" => fixed("Delete", "Delete", 46, None),
        "arrowleft" | "left" => fixed("ArrowLeft", "ArrowLeft", 37, None),
        "arrowup" | "up" => fixed("ArrowUp", "ArrowUp", 38, None),
        "arrowright" | "right" => fixed("ArrowRight", "ArrowRight", 39, None),
        "arrowdown" | "down" => fixed("ArrowDown", "ArrowDown", 40, None),
        "home" => fixed("Home", "Home", 36, None),
        "end" => fixed("End", "End", 35, None),
        "pageup" => fixed("PageUp", "PageUp", 33, None),
        "pagedown" => fixed("PageDown", "PageDown", 34, None),
        "space" => fixed(" ", "Space", 32, Some(" ")),
        _ => {
            let mut chars = name.chars();
            let ch = chars.next().ok_or_else(|| "keys is empty".to_string())?;
            if chars.next().is_some() {
                return Err(format!("unsupported key {name}"));
            }
            if ch.is_ascii_alphabetic() {
                let upper = ch.to_ascii_uppercase();
                let shifted = modifiers & 8 != 0;
                let key = if shifted {
                    upper.to_string()
                } else {
                    ch.to_ascii_lowercase().to_string()
                };
                KeyDescriptor {
                    key: key.clone(),
                    code: format!("Key{upper}"),
                    virtual_key: i32::from(upper as u8),
                    text: Some(key),
                }
            } else if ch.is_ascii_digit() {
                KeyDescriptor {
                    key: ch.to_string(),
                    code: format!("Digit{ch}"),
                    virtual_key: i32::from(ch as u8),
                    text: Some(ch.to_string()),
                }
            } else if ch.is_ascii() {
                KeyDescriptor {
                    key: ch.to_string(),
                    code: String::new(),
                    virtual_key: 0,
                    text: Some(ch.to_string()),
                }
            } else {
                return Err(format!("unsupported key {name}"));
            }
        }
    };
    Ok(descriptor)
}

/// Press and release one key chord through the engine input pipeline.
fn dispatch_key_chord(
    runtime: &CefRuntime,
    identity: &TargetIdentity,
    keys: &str,
) -> Result<(), String> {
    let (modifiers, name) = parse_key_chord(keys)?;
    let descriptor = key_descriptor(&name, modifiers)?;
    let mut down = serde_json::json!({
        "type": "keyDown",
        "key": descriptor.key,
        "code": descriptor.code,
        "windowsVirtualKeyCode": descriptor.virtual_key,
        "nativeVirtualKeyCode": descriptor.virtual_key,
        "modifiers": modifiers,
    });
    if let Some(text) = descriptor.text {
        // Ctrl/Meta chords are shortcuts, not text insertion; the browser
        // handles them on keyDown without a `text` payload.
        if modifiers & (2 | 4) == 0 {
            down["text"] = serde_json::json!(text);
            down["unmodifiedText"] = serde_json::json!(text);
        }
    }
    let up = serde_json::json!({
        "type": "keyUp",
        "key": descriptor.key,
        "code": descriptor.code,
        "windowsVirtualKeyCode": descriptor.virtual_key,
        "nativeVirtualKeyCode": descriptor.virtual_key,
        "modifiers": modifiers,
    });
    runtime
        .send_devtools(&identity.target, "Input.dispatchKeyEvent", Some(&down))
        .map_err(|error| error.to_string())?;
    runtime
        .send_devtools(&identity.target, "Input.dispatchKeyEvent", Some(&up))
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn evaluate_payload(body: &str) -> Result<String, EvaluateError> {
    let invalid = |message| EvaluateError {
        code: "invalid_result",
        message,
        cdp_code: None,
    };
    let reply = serde_json::from_str::<serde_json::Value>(body)
        .map_err(|_| invalid("CEF evaluate reply was not JSON"))?;
    if let Some(error) = reply.get("error") {
        let cdp_code = error.get("code").and_then(|code| code.as_i64());
        let engine_message = error
            .get("message")
            .and_then(|message| message.as_str())
            .unwrap_or_default();
        let page_not_ready = [
            "Cannot find context",
            "Execution context was destroyed",
            "No frame",
            "Inspected target navigated or closed",
            "Script execution timed out",
            "Execution was terminated",
        ]
        .iter()
        .any(|needle| engine_message.contains(needle));
        return Err(EvaluateError {
            code: if page_not_ready {
                "page_not_ready"
            } else {
                "cdp_error"
            },
            message: if page_not_ready {
                "Page had no execution context yet; observe again after it settles"
            } else {
                "CEF rejected the evaluate request"
            },
            cdp_code,
        });
    }
    if reply.pointer("/result/exceptionDetails").is_some() {
        return Err(EvaluateError {
            code: "page_error",
            message: "Page script failed during observe; re-observe after the page settles",
            cdp_code: None,
        });
    }
    let Some(result) = reply.pointer("/result/result") else {
        return Err(invalid("CEF evaluate reply had no result"));
    };
    match result.get("value") {
        Some(serde_json::Value::String(text)) => Ok(text.clone()),
        Some(value @ (serde_json::Value::Object(_) | serde_json::Value::Array(_))) => {
            serde_json::to_string(value)
                .map_err(|_| invalid("CEF evaluate value could not be serialized"))
        }
        _ => Err(invalid("CEF evaluate returned no serializable value")),
    }
}

/// Apply a takeover transition and forward the new state to the panel UI.
fn apply_takeover<R>(
    takeover: &mut HashMap<TargetKey, browser_use::takeover::TakeoverTracker>,
    proxy: &EventLoopProxy<Message>,
    key: TargetKey,
    f: impl FnOnce(&mut browser_use::takeover::TakeoverTracker) -> R,
) -> R {
    let before = takeover
        .get(&key)
        .map(|tracker| tracker.state())
        .unwrap_or_default();
    let result = f(takeover.entry(key).or_default());
    let after = takeover
        .get(&key)
        .map(|tracker| tracker.state())
        .unwrap_or_default();
    if before != after {
        let _ = proxy.send_event(Message::BrowserTakeover(CefTakeoverEvent {
            context: key.context,
            tab: key.tab,
            state: after,
        }));
    }
    result
}

/// ⌘F, and nothing else held: the find bar's chord inside a page. `others` is Control,
/// Option or Shift.
fn is_find_chord(chars: &str, command: bool, others: bool) -> bool {
    command && !others && chars.eq_ignore_ascii_case("f")
}

/// ⌘Q, and nothing else held.
fn is_quit_chord(chars: &str, command: bool, others: bool) -> bool {
    command && !others && chars.eq_ignore_ascii_case("q")
}

/// Install an AppKit local monitor that records real user input inside the
/// visible CEF views. CDP/provider input never passes through this monitor.
///
/// It also takes ⌘F from a focused page: the Edit menu's Find… only enables itself for
/// the WebKit pool's views, so without this nothing opens the find bar over CEF.
#[cfg(target_os = "macos")]
fn install_event_monitor(
    signal: Arc<Mutex<UserInputSignal>>,
    on_find: impl Fn() + 'static,
) -> Option<EventMonitor> {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView};
    use std::ptr::NonNull;

    MainThreadMarker::new()?;
    let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        let raw = event.as_ptr();
        unsafe {
            let Some(mtm) = MainThreadMarker::new() else {
                return raw;
            };
            let event = event.as_ref();
            let kind = event.r#type();
            let is_key = kind == NSEventType::KeyDown || kind == NSEventType::FlagsChanged;
            let is_mouse = kind == NSEventType::LeftMouseDown
                || kind == NSEventType::RightMouseDown
                || kind == NSEventType::OtherMouseDown
                || kind == NSEventType::ScrollWheel;
            if !is_key && !is_mouse {
                return raw;
            }
            let Some(window) = event.window(mtm) else {
                return raw;
            };
            let window_ptr = Retained::as_ptr(&window) as usize;
            let (views, unseen) = {
                let signal = signal.lock().unwrap();
                (signal.views.clone(), signal.unseen.clone())
            };
            // Keys go wherever AppKit's first responder is. Asking for it also covers
            // the person clicking straight into a page, which the host never hears of.
            let responder = is_key
                .then(|| window.firstResponder())
                .flatten()
                .and_then(|responder| responder.downcast::<NSView>().ok());
            // An off-screen page is a live view and can take focus by itself
            // (`window.focus()`, a navigation). Take it back before the key is
            // dispatched, so it lands in the app the person is looking at.
            if let Some(responder) = responder.as_ref() {
                for handle in unseen {
                    let view = &*(handle as *const NSView);
                    if responder.isDescendantOf(view) {
                        window.makeFirstResponder(view.superview().as_deref().map(|v| &**v));
                        return raw;
                    }
                }
            }
            let mut focused_page = None;
            let key = {
                let point = event.locationInWindow();
                views.into_iter().find_map(|(handle, key)| {
                    if handle == 0 {
                        return None;
                    }
                    let view = &*(handle as *const NSView);
                    if view.isHiddenOrHasHiddenAncestor() {
                        return None;
                    }
                    if view.window().map(|w| Retained::as_ptr(&w) as usize) != Some(window_ptr) {
                        return None;
                    }
                    if is_key {
                        let owns = responder
                            .as_ref()
                            .is_some_and(|responder| responder.isDescendantOf(view));
                        if owns {
                            focused_page = Some(handle);
                        }
                        return owns.then_some(key);
                    }
                    let point = view.convertPoint_fromView(point, None);
                    let bounds = view.bounds();
                    (point.x >= bounds.origin.x
                        && point.x <= bounds.origin.x + bounds.size.width
                        && point.y >= bounds.origin.y
                        && point.y <= bounds.origin.y + bounds.size.height)
                        .then_some(key)
                })
            };
            if let Some(key) = key {
                *signal.lock().unwrap().seq.entry(key).or_insert(0) += 1;
            }
            // Only key-down events carry characters; asking a flags event raises.
            if let Some(handle) = focused_page
                && kind == NSEventType::KeyDown
            {
                let flags = event.modifierFlags();
                let others = flags.intersects(
                    NSEventModifierFlags::Control
                        | NSEventModifierFlags::Option
                        | NSEventModifierFlags::Shift,
                );
                let chars = event
                    .charactersIgnoringModifiers()
                    .map(|chars| chars.to_string())
                    .unwrap_or_default();
                let command = flags.contains(NSEventModifierFlags::Command);
                // A page sees a key before the menu does, and a hung renderer never
                // hands it back: take focus away so Quit reaches the menu.
                if is_quit_chord(&chars, command, others) {
                    let view = &*(handle as *const NSView);
                    window.makeFirstResponder(view.superview().as_deref().map(|v| &**v));
                    return raw;
                }
                if is_find_chord(&chars, command, others) {
                    // The find field is the app's own: it needs the keyboard back.
                    let view = &*(handle as *const NSView);
                    window.makeFirstResponder(view.superview().as_deref().map(|v| &**v));
                    on_find();
                    return std::ptr::null_mut();
                }
            }
        }
        raw
    });
    let mask = NSEventMask::LeftMouseDown
        | NSEventMask::RightMouseDown
        | NSEventMask::OtherMouseDown
        | NSEventMask::ScrollWheel
        | NSEventMask::KeyDown
        | NSEventMask::FlagsChanged;
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) }
}

/// Render a page without showing it: the view stays un-hidden but sits outside the window.
/// Keys must never reach a page the person cannot see, so focus is handed back first.
#[cfg(target_os = "macos")]
fn set_view_offscreen(handle: usize, rect: (f32, f32, f32, f32), window_height: f32) {
    use objc2_app_kit::NSView;
    if handle == 0 {
        return;
    }
    unsafe {
        let view = &*(handle as *const NSView);
        if let Some(window) = view.window() {
            let holds_focus = window
                .firstResponder()
                .and_then(|responder| responder.downcast::<NSView>().ok())
                .is_some_and(|responder| responder.isDescendantOf(view));
            if holds_focus {
                window.makeFirstResponder(view.superview().as_deref().map(|parent| &**parent));
            }
        }
    }
    let (width, height) = if rect.2 > 0.0 && rect.3 > 0.0 {
        (rect.2, rect.3)
    } else {
        (1280.0, 800.0)
    };
    set_view_visible(handle, true);
    set_view_frame(
        handle,
        (-width - 10_000.0, 0.0, width, height),
        window_height,
    );
}

#[cfg(not(target_os = "macos"))]
fn set_view_offscreen(_handle: usize, _rect: (f32, f32, f32, f32), _window_height: f32) {}

#[cfg(target_os = "macos")]
fn set_view_visible(handle: usize, visible: bool) {
    use objc2_app_kit::NSView;
    if handle == 0 {
        return;
    }
    unsafe {
        let view = &*(handle as *const NSView);
        view.setHidden(!visible);
    }
}

#[cfg(target_os = "macos")]
fn set_view_frame(handle: usize, rect: (f32, f32, f32, f32), window_height: f32) {
    use objc2_app_kit::NSView;
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    if handle == 0 || window_height <= 0.0 {
        return;
    }
    unsafe {
        let view = &*(handle as *const NSView);
        let Some(parent) = view.superview() else {
            return;
        };
        // Frames use the PARENT's coordinate system. Winit's content view is
        // flipped (top-left origin); inverting y again moves the page over the
        // browser toolbar. Only bottom-left parents need that conversion.
        // Theme geometry already includes UI scaling and is in AppKit points.
        let (x, y, width, height) =
            native_view_rect(rect, parent.bounds().size.height, parent.isFlipped());
        let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
        view.setFrame(frame);
    }
}

fn native_view_rect(
    rect: (f32, f32, f32, f32),
    parent_height: f64,
    parent_flipped: bool,
) -> (f64, f64, f64, f64) {
    let (x, y, width, height) = rect;
    let (x, y, width, height) = (x as f64, y as f64, width as f64, height as f64);
    let y = if parent_flipped {
        y
    } else {
        parent_height - y - height
    };
    (x, y, width, height)
}

#[cfg(not(target_os = "macos"))]
fn set_view_visible(_handle: usize, _visible: bool) {}

#[cfg(not(target_os = "macos"))]
fn set_view_frame(_handle: usize, _rect: (f32, f32, f32, f32), _window_height: f32) {}

impl Drop for CefBackend {
    fn drop(&mut self) {
        // Explicit exit normally drained everything already. Keep a diagnostic
        // fallback for initialization failures or an unexpected runner drop.
        self.shutdown();
    }
}

#[cfg(target_os = "macos")]
fn detach_view(handle: usize) {
    use objc2_app_kit::NSView;
    if handle != 0 {
        unsafe {
            (&*(handle as *const NSView)).removeFromSuperview();
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn detach_view(_handle: usize) {}

#[cfg(test)]
mod tests {
    use super::*;
    use bytehost_browser_cef::core::{
        BrowserSessionId, ProviderVersion, TargetGeneration, TargetId,
    };

    #[test]
    fn strips_the_instance_from_a_v2_target_ref() {
        assert_eq!(target_suffix("4f2a:target-2"), "target-2");
        assert_eq!(target_suffix("target-2"), "target-2");
        assert_eq!(target_suffix(""), "");
    }

    fn fake_exe(root: &std::path::Path) -> PathBuf {
        let macos = root.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        macos.join("dozer")
    }

    #[test]
    fn a_closed_gate_never_initializes_again() {
        let mut gate = EngineGate::default();
        gate.record_failure(InitError::StartFailed("boom".into()));
        gate.close();
        assert!(!gate.may_initialize());
        assert!(!gate.retry());
        assert!(!gate.may_initialize());
    }

    #[test]
    fn missing_framework_is_refused_before_the_loader_runs() {
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_exe(dir.path());
        let error = framework_path_check(&exe).unwrap_err();
        assert!(matches!(error, InitError::FrameworkMissing { .. }));
        let text = error.to_string();
        assert!(text.contains("Chromium Embedded Framework"), "{text}");
        assert!(text.contains("DOZER_CEF=1"), "{text}");
    }

    #[test]
    fn present_framework_passes_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_exe(dir.path());
        let binary = dir
            .path()
            .join("Contents/Frameworks")
            .join(FRAMEWORK_RELATIVE_PATH);
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"x").unwrap();
        assert!(framework_path_check(&exe).is_ok());
    }

    #[test]
    fn framework_directory_without_binary_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_exe(dir.path());
        std::fs::create_dir_all(
            dir.path()
                .join("Contents/Frameworks/Chromium Embedded Framework.framework"),
        )
        .unwrap();
        assert!(framework_path_check(&exe).is_err());
    }

    #[test]
    fn framework_path_check_works_through_a_symlinked_exe() {
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_exe(dir.path());
        std::fs::write(&exe, b"x").unwrap();
        let link_dir = tempfile::tempdir().unwrap();
        let link = link_dir.path().join("dozer");
        std::os::unix::fs::symlink(&exe, &link).unwrap();
        // The loader resolves relative to the exe's parent as given (it does
        // not follow the exe symlink), so a symlink elsewhere has no
        // Frameworks sibling and must be refused rather than abort.
        assert!(framework_path_check(&link).is_err());
    }

    fn marker_json(format: u32, cef: &str) -> String {
        format!(r#"{{"format":{format},"cef_version":"{cef}","written_by":"0.0.1"}}"#)
    }

    #[test]
    fn profile_fresh_root_writes_marker() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("profiles");
        assert_eq!(check_profile_root(&root, "156.0.30"), ProfileCheck::Fresh);
        let written: ProfileMarker =
            serde_json::from_str(&std::fs::read_to_string(root.join(PROFILE_MARKER)).unwrap())
                .unwrap();
        assert_eq!(written.format, PROFILE_FORMAT);
        assert_eq!(written.cef_version, "156.0.30");
        assert_eq!(written.written_by, env!("CARGO_PKG_VERSION"));
        assert!(!root.join(format!("{PROFILE_MARKER}.bak")).exists());
    }

    #[test]
    fn profile_same_version_is_compatible() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        assert_eq!(check_profile_root(&root, "156.0.30"), ProfileCheck::Fresh);
        assert_eq!(
            check_profile_root(&root, "156.0.30"),
            ProfileCheck::Compatible
        );
    }

    #[test]
    fn profile_older_cef_version_is_upgraded_and_backed_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let old = marker_json(1, "154.0.34");
        std::fs::write(root.join(PROFILE_MARKER), &old).unwrap();
        assert_eq!(
            check_profile_root(&root, "156.0.30"),
            ProfileCheck::UpgradedFrom("154.0.34".into())
        );
        // The previous marker survives verbatim as the backup; the live one is updated.
        assert_eq!(
            std::fs::read_to_string(root.join(format!("{PROFILE_MARKER}.bak"))).unwrap(),
            old
        );
        let now: ProfileMarker =
            serde_json::from_str(&std::fs::read_to_string(root.join(PROFILE_MARKER)).unwrap())
                .unwrap();
        assert_eq!(now.cef_version, "156.0.30");
        assert_eq!(
            check_profile_root(&root, "156.0.30"),
            ProfileCheck::Compatible
        );
    }

    #[test]
    fn profile_newer_format_is_refused_and_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let newer = marker_json(PROFILE_FORMAT + 1, "999.0.0");
        std::fs::write(root.join(PROFILE_MARKER), &newer).unwrap();
        assert_eq!(
            check_profile_root(&root, "156.0.30"),
            ProfileCheck::IncompatibleNewer {
                found_format: PROFILE_FORMAT + 1
            }
        );
        assert_eq!(
            std::fs::read_to_string(root.join(PROFILE_MARKER)).unwrap(),
            newer
        );
        assert!(!root.join(format!("{PROFILE_MARKER}.bak")).exists());
    }

    #[test]
    fn profile_corrupt_marker_is_treated_as_incompatible_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        for garbage in ["not json", "{}", r#"{"format":"one"}"#, ""] {
            std::fs::write(root.join(PROFILE_MARKER), garbage).unwrap();
            assert!(matches!(
                check_profile_root(&root, "156.0.30"),
                ProfileCheck::Corrupt(_)
            ));
            assert_eq!(
                std::fs::read_to_string(root.join(PROFILE_MARKER)).unwrap(),
                garbage
            );
            assert!(!root.join(format!("{PROFILE_MARKER}.bak")).exists());
        }
    }

    #[test]
    fn profile_running_cef_version_matches_the_runtime_manifest() {
        let manifest: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../scripts/cef/runtime-manifest.json"
        ))
        .unwrap();
        assert_eq!(manifest["cache_version"], RUNNING_CEF_VERSION);
    }

    #[test]
    fn profile_errors_map_to_their_own_keys() {
        assert_eq!(
            InitError::ProfileNewer { found_format: 2 }.reason_key(),
            "engine.profile_newer"
        );
        assert_eq!(
            InitError::ProfileCorrupt("x".into()).reason_key(),
            "engine.profile_corrupt"
        );
        let text = InitError::ProfileNewer { found_format: 2 }.to_string();
        assert!(text.contains("format 2"), "{text}");
    }

    #[derive(Default)]
    struct FakeClearHost {
        trail: Vec<&'static str>,
        fail_wipe: bool,
    }

    impl ClearHost for FakeClearHost {
        fn cancel_pending_and_mark_closing(&mut self, _: &[TargetKey]) {
            self.trail.push("cancel");
        }
        fn blank_pages(&mut self, _: &[TargetKey]) -> Result<(), String> {
            self.trail.push("blank");
            Ok(())
        }
        fn wipe(&mut self, _: Context, _: TargetKey) -> Result<(), String> {
            self.trail.push("wipe");
            if self.fail_wipe {
                Err("cookies survived".into())
            } else {
                Ok(())
            }
        }
        fn close_targets(&mut self, _: &[TargetKey]) {
            self.trail.push("close");
        }
        fn invalidate_refs(&mut self, _: &[TargetKey]) {
            self.trail.push("invalidate");
        }
    }

    fn project_context(id: i64) -> Context {
        Context {
            project_id: Some(id),
            home: false,
        }
    }

    fn key(context: Context, tab: usize) -> TargetKey {
        TargetKey { context, tab }
    }

    #[test]
    fn clear_scope_cancels_pending_then_closes_targets_then_clears() {
        let context = project_context(1);
        let mut host = FakeClearHost::default();
        run_clear_sequence(&mut host, context, &[key(context, 1), key(context, 2)]).unwrap();
        // Pending ops are cancelled first; the wipe runs on a still-live target and only then
        // do the targets close and the refs drop.
        assert_eq!(
            host.trail,
            ["cancel", "blank", "wipe", "close", "invalidate"]
        );
    }

    #[test]
    fn clear_scope_still_closes_and_invalidates_when_the_wipe_fails() {
        let context = project_context(1);
        let mut host = FakeClearHost {
            fail_wipe: true,
            ..FakeClearHost::default()
        };
        let error = run_clear_sequence(&mut host, context, &[key(context, 1)]).unwrap_err();
        assert_eq!(error.0, browser_use::v2::ErrorClassV2::Internal);
        assert_eq!(
            host.trail,
            ["cancel", "blank", "wipe", "close", "invalidate"]
        );
    }

    #[test]
    fn clear_scope_without_a_target_fails_before_touching_anything() {
        let mut host = FakeClearHost::default();
        let error = run_clear_sequence(&mut host, project_context(1), &[]).unwrap_err();
        assert_eq!(error.0, browser_use::v2::ErrorClassV2::TargetUnavailable);
        assert!(host.trail.is_empty());
    }

    #[test]
    fn clear_scope_leaves_other_scopes_untouched() {
        let one = project_context(1);
        let two = project_context(2);
        let home = Context {
            project_id: None,
            home: true,
        };
        let mut targets = HashMap::new();
        for (context, tab) in [(one, 2), (one, 1), (two, 1), (home, 1)] {
            targets.insert(
                key(context, tab),
                TargetIdentity::new(
                    ProviderVersion::new("cef-test").unwrap(),
                    ProfileScope::Global,
                    BrowserSessionId::new("session").unwrap(),
                    TargetId::new(format!("t-{}-{tab}", one == context)).unwrap(),
                    TargetGeneration::new(1),
                ),
            );
        }
        // Only the scope's own targets are selected, in tab order.
        assert_eq!(keys_in_context(&targets, one), [key(one, 1), key(one, 2)]);
        assert_eq!(keys_in_context(&targets, two), [key(two, 1)]);
        assert_eq!(keys_in_context(&targets, home), [key(home, 1)]);
        assert_eq!(
            context_for_scope(&browser_use::v2::Scope::Global),
            Some(home)
        );
        assert_eq!(
            context_for_scope(&browser_use::v2::Scope::Project {
                project: browser_use::v2::ProjectKey::new("p2").unwrap()
            }),
            Some(two)
        );
    }

    #[test]
    fn clear_scope_origins_are_derived_from_urls_and_cookie_domains() {
        assert_eq!(
            origin_of("http://127.0.0.1:8080/a/b?c#d").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            origin_of("https://user@example.com/x").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(origin_of("about:blank"), None);
        assert_eq!(origin_of("file:///tmp/x"), None);
        assert_eq!(
            origins_for_cookie_domain(".example.com"),
            ["https://example.com", "http://example.com"]
        );
    }

    #[test]
    fn init_failure_sets_unavailable_with_reason() {
        let mut gate = EngineGate::default();
        assert!(gate.may_initialize());
        let status = gate.record_failure(InitError::FrameworkMissing {
            path: PathBuf::from("/x/Chromium Embedded Framework"),
        });
        match status {
            CefEngineStatus::Unavailable { reason_key, detail } => {
                assert_eq!(reason_key, "engine.framework_missing");
                assert!(
                    detail.contains("/x/Chromium Embedded Framework"),
                    "{detail}"
                );
            }
            CefEngineStatus::Ready => panic!("a failure must not report Ready"),
        }
        // Sticky: no per-frame re-initialization until an explicit retry.
        assert!(!gate.may_initialize());
    }

    #[test]
    fn every_init_error_maps_to_a_distinct_localized_key() {
        let keys: std::collections::HashSet<_> = [
            InitError::FrameworkMissing {
                path: PathBuf::new(),
            },
            InitError::FrameworkUnreadable {
                path: PathBuf::new(),
                reason: String::new(),
            },
            InitError::HelperMissing(String::new()),
            InitError::ProfileNewer { found_format: 2 },
            InitError::ProfileCorrupt(String::new()),
            InitError::StartFailed(String::new()),
        ]
        .iter()
        .map(InitError::reason_key)
        .collect();
        assert_eq!(keys.len(), 6);
    }

    #[test]
    fn retry_during_retry_creates_one_runtime() {
        let mut gate = EngineGate::default();
        gate.record_failure(InitError::StartFailed("boom".into()));
        // First click consumes the failure and is allowed to rebuild once...
        assert!(gate.retry());
        // ...a second click before the outcome is recorded is refused.
        assert!(!gate.retry());
        assert!(gate.may_initialize());
    }

    #[test]
    fn retry_without_a_failure_is_refused() {
        let mut gate = EngineGate::default();
        assert!(!gate.retry());
    }

    #[test]
    fn recovery_is_announced_only_after_an_announced_failure() {
        let mut gate = EngineGate::default();
        // Healthy first start: nothing to tell the panel.
        assert_eq!(gate.record_ready(), None);
        gate.record_failure(InitError::StartFailed("boom".into()));
        assert!(gate.retry());
        assert_eq!(gate.record_ready(), Some(CefEngineStatus::Ready));
        // Not repeated.
        assert_eq!(gate.record_ready(), None);
    }

    #[test]
    fn failed_creation_waits_for_backoff_or_an_explicit_retry() {
        let now = Instant::now();
        let failure = CreationFailure {
            url: "https://example.test/".into(),
            message: "unsupported".into(),
            retry_at: None,
        };
        assert!(failure.blocks("https://example.test/", now + Duration::from_secs(30)));
        assert!(!failure.blocks("https://other.test/", now));
        let transient = CreationFailure {
            retry_at: Some(now + Duration::from_millis(500)),
            ..failure
        };
        assert!(transient.blocks("https://example.test/", now));
        assert!(!transient.blocks("https://example.test/", now + Duration::from_millis(500)));
    }

    #[test]
    fn ref_validation_pins_generation_document_and_snapshot() {
        let current = identity(
            Context {
                project_id: Some(1),
                home: false,
            },
            7,
        );
        let element = browser_use::v2::ElementRefV2 {
            target: target_ref_for("inst", &current),
            frame_id: "main".into(),
            document_id: "doc-1".into(),
            snapshot_id: "snap-1".into(),
            node_id: "n1".into(),
        };
        assert!(ref_mismatch("inst", &current, "doc-1", Some("snap-1"), &element).is_none());
        assert_eq!(
            ref_mismatch("inst", &current, "doc-2", Some("snap-1"), &element)
                .unwrap()
                .0,
            "stale_element"
        );
        assert_eq!(
            ref_mismatch("inst", &current, "doc-1", Some("snap-0"), &element)
                .unwrap()
                .0,
            "stale_snapshot"
        );
        let iframe = browser_use::v2::ElementRefV2 {
            frame_id: "frame-1".into(),
            document_id: "doc-1:frame-1:tok".into(),
            ..element.clone()
        };
        assert!(ref_mismatch("inst", &current, "doc-1", Some("snap-1"), &iframe).is_none());
        assert_eq!(
            ref_mismatch("inst", &current, "doc-2", Some("snap-1"), &iframe)
                .unwrap()
                .0,
            "stale_element"
        );
        let other = identity(
            Context {
                project_id: Some(1),
                home: false,
            },
            8,
        );
        assert_eq!(
            ref_mismatch("other", &current, "doc-1", Some("snap-1"), &element)
                .unwrap()
                .0,
            "stale_element"
        );
        assert_eq!(
            ref_mismatch("inst", &other, "doc-1", Some("snap-1"), &element)
                .unwrap()
                .0,
            "stale_element"
        );
    }

    #[test]
    fn modifier_bits_follow_cdp_mask() {
        let mask = browser_use::v2::modifier_mask(&["shift".to_owned(), "alt".to_owned()]).unwrap();
        assert_eq!(mask, 9);
        let events = click_events(
            10.0,
            20.0,
            &ClickParams {
                click_count: 1,
                button: "left",
                modifiers: mask,
            },
        )
        .unwrap();
        // The keys ride on the move, the press and the release alike.
        for event in &events {
            assert_eq!(event["modifiers"], 9, "{event}");
        }
        assert_eq!(events[1]["type"], "mousePressed");
        assert_eq!(events[2]["type"], "mouseReleased");
        // A plain click carries no modifier bits.
        let plain = click_events(1.0, 2.0, &ClickParams::plain_left()).unwrap();
        assert!(plain.iter().all(|event| event["modifiers"] == 0));
        assert!(
            click_events(
                1.0,
                2.0,
                &ClickParams {
                    click_count: 1,
                    button: "wheel",
                    modifiers: 0
                }
            )
            .is_err()
        );
    }

    fn frame_ref(frame_id: &str, document_id: &str) -> browser_use::v2::ElementRefV2 {
        let current = identity(project(1), 7);
        browser_use::v2::ElementRefV2 {
            target: target_ref_for("inst", &current),
            frame_id: frame_id.into(),
            document_id: document_id.into(),
            snapshot_id: "snap-1".into(),
            node_id: "n3".into(),
        }
    }

    #[test]
    fn ref_in_child_frame_resolves_with_page_coordinates() {
        // A ref in a child frame is accepted for that frame only; it never needs
        // a frame context or owner offset because the page reports absolute
        // coordinates for it.
        let element = frame_ref("frame-1", "doc-1:frame-1:12.5:http://h/f.html");
        assert_eq!(ref_frame_conflict("frame-1", &element), None);
        assert!(ref_frame_conflict("main", &element).is_some());
        assert!(ref_frame_conflict("frame-2", &element).is_some());
        let nested = frame_ref("frame-1-1", "doc-1:frame-1-1:9.5:http://h/g.html");
        assert_eq!(ref_frame_conflict("frame-1-1", &nested), None);
        assert!(ref_frame_conflict("frame-1", &nested).is_some());
        // The host still pins target, main document and snapshot for it.
        let current = identity(project(1), 7);
        assert!(ref_mismatch("inst", &current, "doc-1", Some("snap-1"), &element).is_none());
    }

    #[test]
    fn ref_in_child_frame_is_rejected_after_frame_navigates() {
        let current = identity(project(1), 7);
        let element = frame_ref("frame-1", "doc-1:frame-1:12.5:http://h/f.html");
        // The whole page navigated: the main-document prefix no longer matches.
        assert_eq!(
            ref_mismatch("inst", &current, "doc-2", Some("snap-1"), &element)
                .unwrap()
                .0,
            "stale_element"
        );
        // A ref minted for another frame's document is not this frame's.
        let other = frame_ref("frame-2", "doc-1:frame-1:12.5:http://h/f.html");
        assert_eq!(
            ref_mismatch("inst", &current, "doc-1", Some("snap-1"), &other)
                .unwrap()
                .0,
            "stale_element"
        );
        // When only the child frame navigates the host cannot see it; the page
        // does: the locator script compares the frame's current document token
        // with the tail of the ref's document id and answers stale_element.
        let script = browser_use::locate::locator_script(
            &browser_use::v2::LocatorV2::ElementRef { element },
            "snap-1",
        );
        assert!(script.contains("The frame changed since the observation"));
        assert!(script.contains("performance.timeOrigin"));
    }

    #[test]
    fn native_page_stays_below_toolbar_in_flipped_parent() {
        let rect = (63.0, 130.0, 541.0, 790.0);
        assert_eq!(
            native_view_rect(rect, 949.0, true),
            (63.0, 130.0, 541.0, 790.0)
        );
        assert_eq!(
            native_view_rect(rect, 949.0, false),
            (63.0, 29.0, 541.0, 790.0)
        );
        // Resizing the window must not move a top-left-origin page over chrome.
        assert_eq!(
            native_view_rect(rect, 1100.0, true),
            (63.0, 130.0, 541.0, 790.0)
        );
        assert_eq!(
            native_view_rect(rect, 1100.0, false),
            (63.0, 180.0, 541.0, 790.0)
        );
    }

    #[test]
    fn evaluate_payload_decodes_object_results_from_dom_js() {
        // `dom.js` returns an object; `returnByValue` puts that object (not a
        // JSON string) in `result.result.value`.
        let body = r#"{"id":7,"result":{"result":{"type":"object","value":{"ok":true,"data":{"title":"page"}}}}}"#;
        let payload = evaluate_payload(body).expect("object payload");
        let decoded: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(decoded["ok"], true);
        assert_eq!(decoded["data"]["title"], "page");

        // The wry path serialized the same object to a string; keep accepting it.
        let body = r#"{"result":{"result":{"type":"string","value":"{\"ok\":false,\"code\":\"stale_document\"}"}}}"#;
        assert_eq!(
            evaluate_payload(body).expect("string payload"),
            r#"{"ok":false,"code":"stale_document"}"#
        );
    }

    #[test]
    fn evaluate_payload_classifies_engine_and_page_failures() {
        let not_ready = evaluate_payload(
            r#"{"id":1,"error":{"code":-32000,"message":"Cannot find context with specified id"}}"#,
        )
        .unwrap_err();
        assert_eq!(not_ready.code, "page_not_ready");
        assert_eq!(not_ready.cdp_code, Some(-32000));

        let other = evaluate_payload(
            r#"{"id":2,"error":{"code":-32601,"message":"'Runtime.evaluate' wasn't found"}}"#,
        )
        .unwrap_err();
        assert_eq!(other.code, "cdp_error");
        assert_eq!(other.cdp_code, Some(-32601));

        let page_error = evaluate_payload(
            r#"{"result":{"result":{"type":"object","subtype":"error"},"exceptionDetails":{"text":"Uncaught"}}}"#,
        )
        .unwrap_err();
        assert_eq!(page_error.code, "page_error");

        let undefined =
            evaluate_payload(r#"{"result":{"result":{"type":"undefined"}}}"#).unwrap_err();
        assert_eq!(undefined.code, "invalid_result");
        assert_eq!(
            evaluate_payload("not json").unwrap_err().code,
            "invalid_result"
        );
    }

    fn project(id: i64) -> Context {
        Context {
            project_id: Some(id),
            home: false,
        }
    }
    fn identity(context: Context, serial: u64) -> TargetIdentity {
        TargetIdentity::new(
            ProviderVersion::new("cef-156.0.30").unwrap(),
            if context.home {
                ProfileScope::Global
            } else {
                ProfileScope::project(format!("p{}", context.project_id.unwrap())).unwrap()
            },
            BrowserSessionId::new("session-1").unwrap(),
            TargetId::new(format!("target-{serial}")).unwrap(),
            TargetGeneration::new(serial),
        )
    }

    #[test]
    fn cancelling_a_tab_ends_only_its_native_observations() {
        use browser_use::v2::*;
        let pending = |tab: usize, id: &str| {
            let context = Context {
                project_id: Some(1),
                home: false,
            };
            let target = TargetRef {
                target_id: format!("inst:target-{tab}"),
                generation: 1,
            };
            PendingNativeObserve {
                request: BrowserRequestV2 {
                    schema_version: SCHEMA_VERSION,
                    request_id: RequestId::new(id).unwrap(),
                    scope: Scope::Project {
                        project: ProjectKey::new("p1").unwrap(),
                    },
                    target: Some(target.clone()),
                    action: ActionV2::Observe {
                        all_frames: false,
                        include_shadow_dom: false,
                        page: None,
                        visible_only: None,
                        max_elements: None,
                        include_accessibility: None,
                        max_text_chars: None,
                    },
                    deadline_ms: browser_use::now_ms() + 1_000,
                    expected_document: None,
                    limits: None,
                },
                identity: identity(context, tab as u64 + 1),
                key: TargetKey { context, tab },
                document_id: "doc-1".into(),
                snapshot_id: "snap-1".into(),
                target,
                deadline: Instant::now(),
            }
        };
        let mut waiting = HashMap::from([(7, pending(0, "closed")), (8, pending(1, "kept"))]);
        let ended = end_native_observations(
            &mut waiting,
            TargetKey {
                context: Context {
                    project_id: Some(1),
                    home: false,
                },
                tab: 0,
            },
        );
        assert_eq!(waiting.keys().copied().collect::<Vec<_>>(), vec![8]);
        let [(devtools_id, result)] = ended.as_slice() else {
            panic!("expected one ended observation, got {}", ended.len());
        };
        assert_eq!(*devtools_id, 7);
        assert_eq!(result.request_id, RequestId::new("closed").unwrap());
        assert_eq!(result.status, OperationStateV2::Failed);
        assert_eq!(
            result.error.as_ref().unwrap().class,
            ErrorClassV2::TargetUnavailable
        );
    }

    fn pending_dialog(serial: u64, kind: &str) -> PendingDialog {
        PendingDialog {
            dialog_id: format!("dialog-{serial}"),
            target: TargetId::new(format!("target-{serial}")).unwrap(),
            kind: kind.to_owned(),
            message: "page text that must not be echoed".to_owned(),
            default_prompt: None,
            is_reload: false,
            opened_at_ms: 1,
        }
    }

    #[test]
    fn commands_during_a_pending_dialog_fail_within_budget() {
        // The check is a pure lookup, so it answers at once instead of waiting
        // out the observe/input/capture budget.
        let dialogs = [pending_dialog(1, "alert")];
        let message = dialog_block_message(&dialogs, &TargetId::new("target-1").unwrap())
            .expect("a dialog on the target blocks it");
        assert!(
            message.contains("dialog-1") && message.contains("alert"),
            "{message}"
        );
        assert!(message.contains("browser_v2_dialog"), "{message}");
        assert!(
            !message.contains("page text that must not be echoed"),
            "the dialog's own text is page content"
        );
        // Another target of the same project is not blocked.
        assert_eq!(
            dialog_block_message(&dialogs, &TargetId::new("target-2").unwrap()),
            None
        );
    }

    #[test]
    fn queue_recovers_after_dialog_is_handled() {
        // Once the dialog is answered or auto-cancelled it is gone from the
        // runtime's pending list, and the same lookup stops blocking.
        let target = TargetId::new("target-1").unwrap();
        let mut dialogs = vec![pending_dialog(1, "confirm")];
        assert!(dialog_block_message(&dialogs, &target).is_some());
        dialogs.clear();
        assert_eq!(dialog_block_message(&dialogs, &target), None);
    }

    #[test]
    fn capture_after_park_reads_back_or_fails_clearly() {
        use browser_use::v2::{ErrorClassV2, RetryPolicyV2};
        assert!(
            hidden_capture_refusal(true).is_none(),
            "a visible tab is captured"
        );
        let (class, message) = hidden_capture_refusal(false).expect("a parked tab is refused");
        assert_eq!(class, ErrorClassV2::TargetUnavailable);
        assert_eq!(class.retry_policy(), RetryPolicyV2::Safe);
        // The tab can be hidden for three reasons and the person decides two of them.
        for hint in [
            "another tab",
            "another project",
            "panel is collapsed",
            "select_tab",
        ] {
            assert!(message.contains(hint), "{hint}: {message}");
        }
    }

    fn console_api(text: &str) -> serde_json::Value {
        serde_json::json!({"type": "log", "args": [{"type": "string", "value": text}]})
    }

    fn log_entry(text: &str) -> serde_json::Value {
        serde_json::json!({"entry": {"text": text, "level": "info", "source": "console-api"}})
    }

    fn messages(buffer: &DiagnosticsBuffer) -> Vec<&str> {
        buffer.entries.iter().map(|e| e.message.as_str()).collect()
    }

    #[test]
    fn console_message_is_not_counted_twice() {
        // CEF can report one console call through both Runtime.consoleAPICalled and
        // Log.entryAdded; whichever arrives first is kept, the echo is dropped.
        for order in [true, false] {
            let mut buffer = DiagnosticsBuffer::default();
            let runtime = ("Runtime.consoleAPICalled", console_api("hello"), 1_000);
            let log = ("Log.entryAdded", log_entry("hello"), 1_040);
            let events = if order {
                [runtime, log]
            } else {
                [log, runtime]
            };
            for (method, params, at) in events {
                buffer.ingest(method, &params, at);
            }
            assert_eq!(
                messages(&buffer).len(),
                1,
                "order={order}: {:?}",
                messages(&buffer)
            );
        }
    }

    #[test]
    fn a_message_logged_twice_by_the_page_still_counts_twice() {
        // Regression: de-duplication only pairs *different* channels.
        let mut buffer = DiagnosticsBuffer::default();
        buffer.ingest("Runtime.consoleAPICalled", &console_api("twice"), 1_000);
        buffer.ingest("Runtime.consoleAPICalled", &console_api("twice"), 1_001);
        assert_eq!(messages(&buffer).len(), 2);
        // Both echoed: each echo pairs with one original, still two entries.
        buffer.ingest("Log.entryAdded", &log_entry("twice"), 1_002);
        buffer.ingest("Log.entryAdded", &log_entry("twice"), 1_003);
        assert_eq!(messages(&buffer).len(), 2, "{:?}", messages(&buffer));
        // The same text long after is a new message, not an echo.
        buffer.ingest("Log.entryAdded", &log_entry("twice"), 5_000);
        assert_eq!(messages(&buffer).len(), 3);
    }

    fn net(buffer: &mut DiagnosticsBuffer, method: &str, params: serde_json::Value, at: u64) {
        buffer.ingest(method, &params, at);
    }

    fn request_sent(id: &str, url: &str, kind: &str, ts: f64) -> serde_json::Value {
        serde_json::json!({"requestId": id, "timestamp": ts, "type": kind,
            "request": {"url": url, "method": "GET",
                        "headers": {"Authorization": "Bearer SECRET-BEARER"},
                        "postData": "SECRET-POST-BODY"}})
    }

    fn response(id: &str, status: u16, ts: f64) -> serde_json::Value {
        serde_json::json!({"requestId": id, "timestamp": ts, "type": "Fetch",
            "response": {"url": "https://a.test/x", "status": status, "statusText": "Not Found",
                         "headers": {"Set-Cookie": "sid=SECRET-COOKIE", "X-Secret": "SECRET-HEADER"}}})
    }

    #[test]
    fn an_error_status_is_recorded_even_when_the_page_never_reads_the_body() {
        // `fetch('/x')` whose Response is dropped never gets `loadingFinished` (measured
        // 2026-12-06): the 404 must still show up, once.
        let mut buffer = DiagnosticsBuffer::default();
        net(
            &mut buffer,
            "Network.requestWillBeSent",
            request_sent("r1", "https://a.test/x", "Fetch", 10.0),
            1_000,
        );
        net(
            &mut buffer,
            "Network.responseReceived",
            response("r1", 404, 10.2),
            1_200,
        );
        let entry = buffer
            .entries
            .back()
            .expect("a 404 is recorded at the response");
        assert_eq!(entry.kind, "request_failed");
        assert_eq!(entry.status, Some(404));
        assert_eq!(entry.duration_ms, Some(200));
        net(
            &mut buffer,
            "Network.loadingFinished",
            serde_json::json!({"requestId": "r1", "timestamp": 10.25}),
            1_250,
        );
        assert_eq!(
            buffer.entries.len(),
            1,
            "loadingFinished must not record it again"
        );
        assert_eq!(
            buffer.entries.back().and_then(|entry| entry.duration_ms),
            Some(250),
            "the total duration refines the time-to-response"
        );
    }

    #[test]
    fn request_summary_carries_status_and_duration() {
        let mut buffer = DiagnosticsBuffer::default();
        net(
            &mut buffer,
            "Network.requestWillBeSent",
            request_sent("r1", "https://a.test/x", "Fetch", 10.0),
            1_000,
        );
        net(
            &mut buffer,
            "Network.responseReceived",
            response("r1", 404, 10.2),
            1_200,
        );
        net(
            &mut buffer,
            "Network.loadingFinished",
            serde_json::json!({"requestId": "r1", "timestamp": 10.25}),
            1_250,
        );
        let entry = buffer.entries.back().expect("a 404 is recorded");
        assert_eq!(entry.kind, "request_failed");
        assert_eq!(entry.status, Some(404));
        assert_eq!(entry.duration_ms, Some(250));
        assert_eq!(entry.resource_type.as_deref(), Some("Fetch"));
        assert_eq!(entry.url.as_deref(), Some("https://a.test/x"));
        assert!(entry.message.contains("404"), "{}", entry.message);

        // A transport failure carries the type and how long it ran, but no status.
        net(
            &mut buffer,
            "Network.requestWillBeSent",
            request_sent("r2", "https://a.test/y", "Image", 20.0),
            2_000,
        );
        net(
            &mut buffer,
            "Network.loadingFailed",
            serde_json::json!({"requestId": "r2", "timestamp": 20.5, "errorText": "net::ERR_FAILED"}),
            2_500,
        );
        let failed = buffer.entries.back().unwrap();
        assert_eq!((failed.status, failed.duration_ms), (None, Some(500)));
        assert_eq!(failed.resource_type.as_deref(), Some("Image"));
    }

    #[test]
    fn slow_successful_requests_are_summarised_and_fast_ones_are_not() {
        let mut buffer = DiagnosticsBuffer::default();
        for (id, finished) in [("fast", 30.2), ("slow", 31.6)] {
            let started = 30.0;
            net(
                &mut buffer,
                "Network.requestWillBeSent",
                request_sent(id, &format!("https://a.test/{id}"), "Fetch", started),
                3_000,
            );
            net(
                &mut buffer,
                "Network.responseReceived",
                response(id, 200, started + 0.1),
                3_100,
            );
            net(
                &mut buffer,
                "Network.loadingFinished",
                serde_json::json!({"requestId": id, "timestamp": finished}),
                4_600,
            );
        }
        assert_eq!(
            buffer.entries.len(),
            1,
            "only the slow one is worth a ring slot"
        );
        let entry = &buffer.entries[0];
        assert_eq!(entry.kind, "request_slow");
        assert_eq!((entry.status, entry.duration_ms), (Some(200), Some(1600)));
        assert_eq!(buffer.requests_total, 2, "both still count as requests");
    }

    #[test]
    fn time_filter_excludes_outside_range() {
        let mut buffer = DiagnosticsBuffer::default();
        for at in [100, 200, 300, 400] {
            buffer.ingest(
                "Runtime.consoleAPICalled",
                &console_api(&format!("m{at}")),
                at,
            );
        }
        let texts = |since, until| -> Vec<String> {
            select_entries(&buffer.entries, None, since, until)
                .iter()
                .map(|e| e.message.clone())
                .collect()
        };
        assert_eq!(
            texts(None, None),
            ["[log] m400", "[log] m300", "[log] m200", "[log] m100"]
        );
        // [since, until): since inclusive, until exclusive.
        assert_eq!(texts(Some(200), Some(400)), ["[log] m300", "[log] m200"]);
        assert_eq!(texts(Some(300), None), ["[log] m400", "[log] m300"]);
        assert_eq!(texts(None, Some(200)), ["[log] m100"]);
        assert!(texts(Some(500), None).is_empty());
        // The kind filter still composes with the window; `network` covers both
        // request kinds, `request_failed` only failures.
        buffer.push(DiagnosticEntry::new(250, "request_slow", "slow".into()));
        let kinds = |filter| -> Vec<&'static str> {
            select_entries(&buffer.entries, Some(filter), Some(200), Some(300))
                .iter()
                .map(|e| e.kind)
                .collect()
        };
        assert_eq!(kinds("network"), ["request_slow"]);
        assert!(kinds("request_failed").is_empty());
        assert_eq!(kinds("console"), ["console"]);
    }

    #[test]
    fn sensitive_url_values_stay_redacted_in_summaries() {
        let mut buffer = DiagnosticsBuffer::default();
        let url = "https://u:p@h.test/x?token=abc&keep=1#frag";
        net(
            &mut buffer,
            "Network.requestWillBeSent",
            request_sent("r1", url, "Image", 1.0),
            10,
        );
        net(
            &mut buffer,
            "Network.responseReceived",
            response("r1", 403, 1.1),
            11,
        );
        net(
            &mut buffer,
            "Network.loadingFinished",
            serde_json::json!({"requestId": "r1", "timestamp": 1.2}),
            12,
        );
        net(
            &mut buffer,
            "Network.requestWillBeSent",
            request_sent("r2", url, "Image", 2.0),
            20,
        );
        net(
            &mut buffer,
            "Network.loadingFailed",
            serde_json::json!({"requestId": "r2", "timestamp": 2.1, "errorText": "net::ERR_X"}),
            21,
        );
        assert_eq!(buffer.entries.len(), 2);
        for entry in &buffer.entries {
            assert_eq!(
                entry.url.as_deref(),
                Some("https://h.test/x?token=redacted&keep=1")
            );
        }
    }

    #[test]
    fn headers_and_bodies_are_never_collected() {
        let mut buffer = DiagnosticsBuffer::default();
        net(
            &mut buffer,
            "Network.requestWillBeSent",
            request_sent("r1", "https://a.test/x", "Fetch", 1.0),
            10,
        );
        net(
            &mut buffer,
            "Network.responseReceived",
            response("r1", 500, 1.1),
            11,
        );
        net(
            &mut buffer,
            "Network.loadingFinished",
            serde_json::json!({"requestId": "r1", "timestamp": 1.2}),
            12,
        );
        let report: String = buffer
            .entries
            .iter()
            .map(|e| {
                format!(
                    "{} {} {:?} {:?} {:?} {:?}",
                    e.kind, e.message, e.url, e.detail, e.status, e.resource_type
                )
            })
            .collect();
        for secret in [
            "SECRET-BEARER",
            "SECRET-POST-BODY",
            "SECRET-COOKIE",
            "SECRET-HEADER",
            "Authorization",
            "Set-Cookie",
        ] {
            assert!(!report.contains(secret), "{secret} leaked into {report}");
        }
        assert_eq!(buffer.entries.len(), 1);
    }

    #[test]
    fn file_chooser_is_intercepted_and_cancelled_for_the_page() {
        let now = Instant::now();
        // An agent action arms it; the person's input never does.
        assert_eq!(chooser_step(true, false, None, now), ChooserStep::Arm);
        assert_eq!(chooser_step(true, true, None, now), ChooserStep::Keep);
        assert_eq!(chooser_step(false, false, None, now), ChooserStep::Keep);
        // `cancel: true` is what gives the page its `cancel` event.
        assert_eq!(
            chooser_intercept_params(true),
            serde_json::json!({"enabled": true, "cancel": true})
        );
        assert_eq!(
            chooser_intercept_params(false),
            serde_json::json!({"enabled": false})
        );
    }

    #[test]
    fn pending_chooser_never_blocks_the_target_queue() {
        // Interception only ever *removes* a dialog: it is armed for the action and
        // its grace, never held, and the person disarms it at once.
        let now = Instant::now();
        let until = now + CHOOSER_GRACE;
        assert_eq!(
            chooser_step(true, false, Some(until), now),
            ChooserStep::Refresh
        );
        assert_eq!(
            chooser_step(false, false, Some(until), now),
            ChooserStep::Keep
        );
        assert_eq!(
            chooser_step(false, false, Some(until), until),
            ChooserStep::Disarm
        );
        assert_eq!(
            chooser_step(false, false, Some(until), until + Duration::from_secs(5)),
            ChooserStep::Disarm
        );
        // A person who starts typing/clicking mid-action gets the real chooser back.
        assert_eq!(
            chooser_step(true, true, Some(until), now),
            ChooserStep::Disarm
        );
    }

    #[test]
    fn url_normalization_preserves_path_query_and_fragment() {
        assert!(urls_equivalent(
            "https://EXAMPLE.test:443",
            "https://example.test/"
        ));
        for (a, b) in [
            ("https://example.test/docs", "https://example.test/docs/"),
            ("https://example.test/?q=a", "https://example.test/?q=a/"),
            (
                "https://example.test/#anchor",
                "https://example.test/#anchor/",
            ),
        ] {
            assert!(!urls_equivalent(a, b), "{a} must navigate to {b}");
        }
    }

    #[test]
    fn a_background_project_with_a_page_is_available() {
        let a = TargetKey {
            context: project(1),
            tab: 0,
        };
        let targets = HashMap::from([(a, identity(a.context, 1))]);
        assert!(scope_available(&targets, Some(project(2)), project(1)));
        assert!(scope_available(&targets, None, project(1)));
        // The project on screen counts even before its first page exists.
        assert!(scope_available(&targets, Some(project(2)), project(2)));
    }

    #[test]
    fn a_project_never_opened_stays_unavailable() {
        let a = TargetKey {
            context: project(1),
            tab: 0,
        };
        let targets = HashMap::from([(a, identity(a.context, 1))]);
        assert!(!scope_available(&targets, Some(project(2)), project(3)));
    }

    #[test]
    fn the_global_scope_still_needs_to_be_on_screen() {
        let home = Context {
            project_id: None,
            home: true,
        };
        let key = TargetKey {
            context: home,
            tab: 0,
        };
        let targets = HashMap::from([(key, identity(home, 1))]);
        assert!(!scope_available(&targets, Some(project(1)), home));
        assert!(scope_available(&targets, Some(home), home));
    }

    #[test]
    fn only_a_plain_command_f_opens_the_find_bar() {
        use super::is_find_chord;
        use super::is_quit_chord;
        assert!(is_quit_chord("q", true, false));
        assert!(!is_quit_chord("q", false, false), "typing q in the page");
        assert!(!is_quit_chord("q", true, true), "⌃⌘Q locks the screen");
        assert!(is_find_chord("f", true, false));
        assert!(is_find_chord("F", true, false), "caps lock");
        assert!(!is_find_chord("f", false, false), "typing f in the page");
        assert!(!is_find_chord("f", true, true), "⌃⌘F is full screen");
        assert!(!is_find_chord("g", true, false));
    }

    #[test]
    fn background_default_tab_is_the_one_last_shown() {
        let tab = |tab| TargetKey {
            context: project(1),
            tab,
        };
        let last = HashMap::from([(project(1), 1)]);
        assert!(default_tab_flag(tab(1), &last, false));
        // Rendering a sibling off screen makes the engine call it active too; the tab
        // the person saw stays the only default, on screen or not.
        assert!(!default_tab_flag(tab(0), &last, true));
        // Nothing shown yet: the engine's answer is all there is.
        assert!(default_tab_flag(tab(0), &HashMap::new(), true));
    }

    #[test]
    fn an_absurd_deadline_cannot_overflow_the_render_window() {
        let now = Instant::now();
        let cap = Duration::from_millis(browser_use::v2::MAX_COMMAND_TIMEOUT_MS);
        assert_eq!(
            background_render_until(now, u64::MAX),
            now + cap + BACKGROUND_RENDER_IDLE
        );
        assert_eq!(
            background_render_until(now, 1_000),
            now + Duration::from_secs(1) + BACKGROUND_RENDER_IDLE
        );
    }

    #[test]
    fn popup_goes_to_the_project_that_owns_the_page() {
        assert_eq!(popup_destination(project(7)), PopupDestination::Project(7));
        let home = Context {
            project_id: None,
            home: true,
        };
        assert_eq!(popup_destination(home), PopupDestination::Home);
    }

    #[test]
    fn background_render_lasts_until_idle_and_is_never_shortened() {
        let key = TargetKey {
            context: project(1),
            tab: 0,
        };
        let now = Instant::now();
        let at = |secs| now + Duration::from_secs(secs);
        let mut render = BackgroundRender::default();
        assert!(!render.is_active(&key, now));
        render.touch(key, at(60));
        // A shorter request that arrives later must not cut a longer one off.
        render.touch(key, at(10));
        assert!(render.is_active(&key, at(59)));
        assert!(!render.is_active(&key, at(60)));
        assert_eq!(render.next_expiry(), Some(at(60)));
    }

    #[test]
    fn expired_pages_are_returned_once() {
        let tab = |tab| TargetKey {
            context: project(1),
            tab,
        };
        let now = Instant::now();
        let mut render = BackgroundRender::default();
        render.touch(tab(0), now + Duration::from_secs(1));
        render.touch(tab(1), now + Duration::from_secs(100));
        assert_eq!(
            render.take_expired(now + Duration::from_secs(2)),
            vec![tab(0)]
        );
        assert!(render.take_expired(now + Duration::from_secs(2)).is_empty());
        render.forget(&tab(1));
        assert_eq!(render.next_expiry(), None);
    }

    #[test]
    fn hidden_tabs_and_background_projects_remain_owned() {
        let a = TargetKey {
            context: project(1),
            tab: 0,
        };
        let b = TargetKey {
            context: project(2),
            tab: 0,
        };
        let targets = HashMap::from([(a, identity(a.context, 1)), (b, identity(b.context, 2))]);
        // Ownership does not depend on the empty visible surface list when Web
        // is hidden, nor on which of these two projects is foreground.
        assert!(retired_targets(&targets, &[(a.context, 0), (b.context, 0)]).is_empty());
        assert_eq!(retired_targets(&targets, &[(b.context, 0)]), vec![a]);
        assert_eq!(retired_targets(&targets, &[(a.context, 0)]), vec![b]);
    }

    #[test]
    fn queued_events_keep_owner_and_full_generation_identity() {
        let a = TargetKey {
            context: project(1),
            tab: 0,
        };
        let b = TargetKey {
            context: project(2),
            tab: 0,
        };
        let targets = HashMap::from([(a, identity(a.context, 1)), (b, identity(b.context, 2))]);
        let mut event = CefPageEvent {
            context: a.context,
            tab: 0,
            identity: targets[&a].clone(),
            page: CefPageUpdate::Title("background A".into()),
        };
        assert!(event_matches(&targets, &HashSet::new(), &event));
        event.context = b.context;
        assert!(!event_matches(&targets, &HashSet::new(), &event));
        event.context = a.context;
        event.identity.generation = TargetGeneration::new(99);
        assert!(!event_matches(&targets, &HashSet::new(), &event));
        event.identity = targets[&a].clone();
        event.identity.session = BrowserSessionId::new("old-session").unwrap();
        assert!(!event_matches(&targets, &HashSet::new(), &event));
        event.identity = targets[&a].clone();
        assert!(!event_matches(&targets, &HashSet::from([a]), &event));
        assert!(!event_matches(&HashMap::new(), &HashSet::new(), &event));
    }

    #[test]
    fn stored_captures_land_whole_and_the_area_stays_at_its_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("screenshots");
        fn spec(now_ms: u64, request_id: &str) -> browser_use::capture::ArtifactNameSpec<'_> {
            browser_use::capture::ArtifactNameSpec {
                now_ms,
                kind: browser_use::v2::CaptureKindV2::Viewport,
                format: browser_use::v2::CaptureFormatV2::Png,
                scope_segment: "project-p7",
                request_id,
            }
        }
        std::fs::create_dir_all(&root).unwrap();
        // A file this module never named must survive every sweep, however old.
        std::fs::write(root.join("foreign.txt"), b"keep").unwrap();

        let id = store_capture(&root, &spec(1_795_512_612_000, "req-a"), b"png-bytes").unwrap();
        assert!(id.starts_with("screenshots/"), "{id}");
        assert!(!std::path::Path::new(&id).is_absolute(), "{id}");
        let name = id.rsplit_once('/').unwrap().1;
        assert_eq!(std::fs::read(root.join(name)).unwrap(), b"png-bytes");
        // The transient write is renamed into place, never left behind.
        assert!(!root.join(format!("{name}.part")).exists());

        // A re-reported request rewrites its own artifact instead of leaking a
        // second one, so a retry after an unknown result cannot fill the area.
        let again = store_capture(&root, &spec(1_795_512_612_000, "req-a"), b"second").unwrap();
        assert_eq!(again, id);
        assert_eq!(std::fs::read(root.join(name)).unwrap(), b"second");

        let cap = browser_use::capture::ArtifactRetention::default().max_files;
        let mut newest = String::new();
        for index in 0..cap + 3 {
            let id = store_capture(
                &root,
                &spec(1_795_512_612_000 + (index as u64 + 1) * 1_000, "req-sweep"),
                b"x",
            )
            .unwrap();
            newest = id.rsplit_once('/').unwrap().1.to_owned();
        }
        let artifacts: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().to_string_lossy().into_owned();
                browser_use::capture::is_artifact_name(&name).then_some(name)
            })
            .collect();
        assert_eq!(artifacts.len(), cap, "the steady state is exactly the cap");
        assert!(
            artifacts.contains(&newest),
            "the last capture is still there"
        );
        assert!(
            !artifacts.iter().any(|artifact| artifact == name),
            "the oldest capture was swept"
        );
        assert!(root.join("foreign.txt").exists());
    }

    #[test]
    fn diagnostic_urls_drop_credentials_and_sensitive_query_values() {
        let url = redact_url(
            "https://user:pass@example.test/path?ok=1&access_token=secret&sig=abc#fragment",
        );
        assert_eq!(
            url,
            "https://example.test/path?ok=1&access_token=redacted&sig=redacted"
        );
        assert!(!url.contains("user:pass"));
        assert!(!url.contains("secret"));
        assert!(!url.contains("fragment"));
    }

    #[test]
    fn diagnostic_urls_are_capped() {
        let long = format!(
            "https://example.test/{}",
            "a".repeat(DIAGNOSTICS_URL_CAP + 10)
        );
        let url = redact_url(&long);
        assert!(url.chars().count() <= DIAGNOSTICS_URL_CAP + 1, "{url}");
        assert!(url.ends_with('…'));
    }

    #[test]
    fn diagnostics_ring_bounds_and_counts_dropped_entries() {
        let mut buffer = DiagnosticsBuffer::default();
        for index in 0..(DIAGNOSTICS_CAP + 3) {
            buffer.push(DiagnosticEntry::new(
                index as u64,
                "console",
                format!("m{index}"),
            ));
        }
        assert_eq!(buffer.entries.len(), DIAGNOSTICS_CAP);
        assert_eq!(buffer.dropped, 3);
        assert_eq!(buffer.entries.front().unwrap().message, "m3");
        assert_eq!(
            buffer.entries.back().unwrap().message,
            format!("m{}", DIAGNOSTICS_CAP + 2)
        );
    }

    #[test]
    fn network_requests_are_bounded_and_redirects_do_not_double_count() {
        let mut buffer = DiagnosticsBuffer::default();
        buffer.remember_request("r1", "https://example.test/a".into(), "POST".into());
        buffer.remember_request("r1", "https://example.test/b".into(), "GET".into());
        assert_eq!(buffer.requests_total, 1);
        assert_eq!(
            buffer.request("r1"),
            Some(("https://example.test/b".into(), "GET".into()))
        );

        for index in 0..(NETWORK_REQUEST_CAP + 2) {
            buffer.remember_request(
                &format!("n{index}"),
                "https://example.test/".into(),
                "GET".into(),
            );
        }
        assert_eq!(buffer.requests.len(), NETWORK_REQUEST_CAP);
        assert_eq!(
            buffer.requests_total,
            (NETWORK_REQUEST_CAP + 3) as u64,
            "r1 plus every distinct new id"
        );
        assert!(buffer.request("r1").is_none(), "oldest ids are evicted");
    }

    #[test]
    fn console_text_flattens_values_and_descriptions() {
        let params = serde_json::json!({
            "args": [{"value": "hello"}, {"value": 42}, {"description": "Object"}]
        });
        assert_eq!(console_text(&params), "hello 42 Object");
    }

    #[test]
    fn completing_an_observation_records_the_snapshot_for_later_refs() {
        use browser_use::v2::{
            ActionV2, BrowserRequestV2, ObservationV2, ProjectKey, RequestId, SCHEMA_VERSION,
            Scope, TargetRef,
        };

        let key = TargetKey {
            context: Context {
                project_id: Some(1),
                home: false,
            },
            tab: 0,
        };
        let target = TargetRef {
            target_id: "inst:target-1".into(),
            generation: 3,
        };
        let request = BrowserRequestV2 {
            schema_version: SCHEMA_VERSION,
            request_id: RequestId::new("req-1").unwrap(),
            scope: Scope::Project {
                project: ProjectKey::new("p1").unwrap(),
            },
            target: Some(target.clone()),
            action: ActionV2::Observe {
                all_frames: false,
                include_shadow_dom: false,
                page: None,
                visible_only: None,
                max_elements: None,
                include_accessibility: None,
                max_text_chars: None,
            },
            deadline_ms: browser_use::now_ms() + 1_000,
            expected_document: None,
            limits: None,
        };
        let observation = |snapshot_id: &str| ObservationV2 {
            target: target.clone(),
            frame_id: "main".into(),
            document_id: "doc-1".into(),
            snapshot_id: snapshot_id.into(),
            url: "https://example.test/".into(),
            title: "test".into(),
            loading: false,
            viewport: Default::default(),
            frames: Vec::new(),
            text: None,
            elements: Vec::new(),
            truncated: Vec::new(),
            accessibility: Vec::new(),
            next_page: None,
        };

        let mut snapshots = std::collections::HashMap::new();
        let result = complete_native_observation(
            &mut snapshots,
            &request,
            target.clone(),
            "doc-1",
            key,
            observation("snap-1"),
        );
        assert_eq!(snapshots.get(&key).map(String::as_str), Some("snap-1"));
        assert_eq!(
            result.observation.as_ref().unwrap().snapshot_id,
            "snap-1",
            "the result and the recorded ref scope must agree"
        );

        // A second observation replaces the scope; refs from the first are stale.
        let _ = complete_native_observation(
            &mut snapshots,
            &request,
            target.clone(),
            "doc-1",
            key,
            observation("snap-2"),
        );
        assert_eq!(snapshots.get(&key).map(String::as_str), Some("snap-2"));
    }

    #[test]
    fn key_chords_parse_modifiers_and_named_keys() {
        assert_eq!(parse_key_chord("Enter").unwrap(), (0, "Enter".into()));
        assert_eq!(
            parse_key_chord("Meta+Shift+A").unwrap(),
            (4 | 8, "A".into())
        );
        assert_eq!(
            parse_key_chord("control+ArrowDown").unwrap(),
            (2, "ArrowDown".into())
        );
        assert!(parse_key_chord("   ").is_err());
        assert!(parse_key_chord("Hyper+A").unwrap_err().contains("modifier"));

        let enter = key_descriptor("Enter", 0).unwrap();
        assert_eq!((enter.key.as_str(), enter.virtual_key), ("Enter", 13));
        assert_eq!(enter.text.as_deref(), Some("\r"));
        let tap = key_descriptor("tab", 0).unwrap();
        assert_eq!((tap.code.as_str(), tap.virtual_key), ("Tab", 9));
        assert!(tap.text.is_none());
        let letter = key_descriptor("a", 0).unwrap();
        assert_eq!((letter.code.as_str(), letter.virtual_key), ("KeyA", 65));
        let shifted = key_descriptor("a", 8).unwrap();
        assert_eq!(shifted.key, "A");
        let digit = key_descriptor("7", 0).unwrap();
        assert_eq!((digit.code.as_str(), digit.virtual_key), ("Digit7", 55));
        assert!(key_descriptor("F13", 0).is_err());
        assert!(key_descriptor("不", 0).is_err());
    }

    #[test]
    fn awaiting_user_on_certificate_error() {
        // net::ERR_CERT_* range is a person's decision (proceed anyway), never the agent's.
        assert!(is_certificate_error(-202)); // AUTHORITY_INVALID
        assert!(is_certificate_error(-200));
        assert!(is_certificate_error(-219));
        assert!(!is_certificate_error(-3)); // aborted: not a failure to report
        assert!(!is_certificate_error(-105)); // name not resolved
        assert!(!is_certificate_error(-220));
        let mut tracker = browser_use::takeover::TakeoverTracker::default();
        tracker.awaiting_user();
        assert_eq!(
            tracker.state(),
            browser_use::takeover::TakeoverState::AwaitingUser
        );
        assert!(tracker.can_write().is_err());
    }

    #[test]
    fn awaiting_user_clears_when_the_page_navigates_away() {
        let held = "https://127.0.0.1:4433/".to_owned();
        // The interstitial for the failed navigation itself keeps the hold ...
        assert!(cert_hold_applies(Some(&held), "https://127.0.0.1:4433/"));
        // ... any other page, or no hold at all, does not.
        assert!(!cert_hold_applies(Some(&held), "http://127.0.0.1:8000/"));
        assert!(!cert_hold_applies(None, "https://127.0.0.1:4433/"));
        let mut tracker = browser_use::takeover::TakeoverTracker::default();
        tracker.awaiting_user();
        tracker.observed();
        assert_eq!(tracker.state(), browser_use::takeover::TakeoverState::Idle);
        assert!(tracker.can_write().is_ok());
    }

    #[test]
    fn leaving_the_certificate_interstitial_releases_the_hold_even_for_the_same_url() {
        let key = TargetKey {
            context: Context {
                project_id: Some(1),
                home: false,
            },
            tab: 0,
        };
        let url = "https://127.0.0.1:4433/";
        let held = || {
            (
                HashMap::from([(key, url.to_owned())]),
                HashMap::from([(key, "certificate_error".to_owned())]),
            )
        };
        // The interstitial itself and subframes leave the hold in place.
        for (nav_url, is_main) in [("chrome-error://chromewebdata/", true), (url, false)] {
            let (mut holds, mut challenges) = held();
            release_cert_hold(&mut holds, &mut challenges, key, nav_url, is_main);
            assert!(holds.contains_key(&key) && challenges.contains_key(&key));
        }
        // "Proceed" loads the very URL that failed.
        let (mut holds, mut challenges) = held();
        release_cert_hold(&mut holds, &mut challenges, key, url, true);
        assert!(holds.is_empty() && challenges.is_empty());
        // A login challenge that has nothing to do with certificates stays.
        let mut holds = HashMap::new();
        let mut challenges = HashMap::from([(key, "password".to_owned())]);
        release_cert_hold(&mut holds, &mut challenges, key, url, true);
        assert!(challenges.contains_key(&key));
    }

    #[test]
    fn awaiting_user_does_not_read_password_values() {
        // The login/captcha probe only checks that a visible field exists; it must
        // never read what the person typed into it.
        for forbidden in [
            ".value",
            "textContent",
            "innerText",
            "innerHTML",
            "autocomplete",
        ] {
            assert!(
                !AUTH_PROBE_SCRIPT.contains(forbidden),
                "auth probe must not touch {forbidden}"
            );
        }
        assert!(AUTH_PROBE_SCRIPT.contains("input[type=\"password\"]"));
    }
}
