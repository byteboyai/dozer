//! CEF/CDP screenshot decoding, budget enforcement and artifact naming.
//!
//! `Page.captureScreenshot` is a host-side CDP call; this module only turns the
//! reply into bounded, typed facts plus a deterministic artifact name. It never
//! touches the filesystem and never trusts page-supplied data. Pixels are not
//! represented here beyond the decoded byte vector the caller writes out.
//!
//! This lives in the contract crate rather than beside `CefBackend` because the
//! CEF module is feature-gated and `CefBackend` cannot be constructed without a
//! real engine and an iced event loop, so nothing left there is unit-testable.

use serde::Deserialize;

use crate::v2::{BrowserErrorV2, CaptureFormatV2, CaptureKindV2, ErrorClassV2};

/// Device-pixel size read from the image header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dimensions {
    pub width: u32,
    pub height: u32,
}

/// Why a `Page.captureScreenshot` reply yielded no image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureDecodeError {
    /// The body was not JSON, or carried neither `result` nor `error`.
    InvalidReply,
    /// CDP returned `{"error":{..}}`. `page_not_ready` marks the transient
    /// target/document states an agent can wait out; everything else is a
    /// provider fault.
    Engine {
        page_not_ready: bool,
        cdp_code: Option<i64>,
    },
    /// `result.data` was missing, empty, or decoded to zero bytes.
    EmptyData,
    MalformedBase64,
}

#[derive(Debug, Deserialize)]
struct ScreenshotReply {
    #[serde(default)]
    result: Option<ScreenshotResult>,
    #[serde(default)]
    error: Option<CdpErrorBody>,
}

#[derive(Debug, Deserialize)]
struct ScreenshotResult {
    #[serde(default)]
    data: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CdpErrorBody {
    #[serde(default)]
    code: Option<i64>,
    #[serde(default)]
    message: Option<String>,
}

/// Engine messages that mean "the target or document moved under us", so the
/// caller reports a retryable page state instead of a provider fault.
///
/// Deliberately conservative: only needles that unambiguously describe target or
/// document transience. Capture-specific visibility failures are not listed yet
/// because the exact wording has not been observed on the pinned engine; adding
/// a guess here would let an agent retry-loop on a permanent fault.
const PAGE_NOT_READY_NEEDLES: [&str; 4] = [
    "Cannot find context",
    "Execution context was destroyed",
    "No frame",
    "Inspected target navigated or closed",
];

/// Decode a raw `Page.captureScreenshot` reply body into image bytes.
pub fn decode_screenshot(body: &str) -> Result<Vec<u8>, CaptureDecodeError> {
    use base64::Engine as _;

    let reply: ScreenshotReply =
        serde_json::from_str(body).map_err(|_| CaptureDecodeError::InvalidReply)?;
    if let Some(error) = reply.error {
        let message = error.message.unwrap_or_default();
        return Err(CaptureDecodeError::Engine {
            page_not_ready: PAGE_NOT_READY_NEEDLES
                .iter()
                .any(|needle| message.contains(needle)),
            cdp_code: error.code,
        });
    }
    let Some(data) = reply.result.and_then(|result| result.data) else {
        return Err(CaptureDecodeError::InvalidReply);
    };
    if data.is_empty() {
        return Err(CaptureDecodeError::EmptyData);
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|_| CaptureDecodeError::MalformedBase64)?;
    if bytes.is_empty() {
        return Err(CaptureDecodeError::EmptyData);
    }
    Ok(bytes)
}

/// Read the pixel size out of a PNG IHDR or JPEG SOFn header.
///
/// `None` when the header is absent or truncated: a missing size is reported as
/// missing, never guessed, and never confused with a CSS size.
pub fn image_dimensions(bytes: &[u8], format: CaptureFormatV2) -> Option<Dimensions> {
    match format {
        CaptureFormatV2::Png => png_dimensions(bytes),
        CaptureFormatV2::Jpeg => jpeg_dimensions(bytes),
    }
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// PNG: 8-byte signature, then IHDR as the first chunk (4-byte length, `IHDR`,
/// then width and height as big-endian u32).
fn png_dimensions(bytes: &[u8]) -> Option<Dimensions> {
    if bytes.len() < 24 || bytes[..8] != PNG_SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    Some(Dimensions {
        width: u32::from_be_bytes(bytes[16..20].try_into().ok()?),
        height: u32::from_be_bytes(bytes[20..24].try_into().ok()?),
    })
}

/// True for SOF0..SOF15 except DHT (C4), JPG (C8) and DAC (CC), which share the
/// marker range but are not start-of-frame.
fn is_sof_marker(marker: u8) -> bool {
    matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
}

/// JPEG: scan segments from after SOI. Standalone markers (RSTn, SOI, EOI) carry
/// no length; every other segment is `FF <marker> <len:2> <payload>`, and a SOF
/// payload is `<precision:1> <height:2> <width:2>`.
fn jpeg_dimensions(bytes: &[u8]) -> Option<Dimensions> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut cursor = 2usize;
    while cursor + 1 < bytes.len() {
        // Fill bytes (FF) can pad between segments.
        if bytes[cursor] != 0xFF {
            cursor += 1;
            continue;
        }
        let marker = bytes[cursor + 1];
        if marker == 0xFF {
            cursor += 1;
            continue;
        }
        if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            cursor += 2;
            continue;
        }
        if cursor + 3 >= bytes.len() {
            return None;
        }
        let length = u16::from_be_bytes([bytes[cursor + 2], bytes[cursor + 3]]) as usize;
        if length < 2 {
            return None;
        }
        if is_sof_marker(marker) {
            if cursor + 8 >= bytes.len() {
                return None;
            }
            return Some(Dimensions {
                height: u16::from_be_bytes([bytes[cursor + 5], bytes[cursor + 6]]) as u32,
                width: u16::from_be_bytes([bytes[cursor + 7], bytes[cursor + 8]]) as u32,
            });
        }
        cursor += 2 + length;
    }
    None
}

/// CDP `Page.captureScreenshot` parameters for one capture.
///
/// Pure so the exact wire shape is pinned by a unit test rather than only by an
/// engine run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaptureSpec {
    pub kind: CaptureKindV2,
    pub format: CaptureFormatV2,
    /// JPEG only; clamped to 1..=100 and dropped entirely for PNG.
    pub quality: Option<u8>,
    /// `false` reads back from the renderer instead of copying the compositor
    /// surface, which is what a hidden or backgrounded target needs.
    pub from_surface: bool,
    /// Explicit clip in CSS pixels, used instead of `captureBeyondViewport` when
    /// the caller already knows the rectangle (element capture, or an engine
    /// that cannot capture beyond the viewport).
    pub clip: Option<(f64, f64, f64, f64)>,
}

/// Build the CDP params for `spec`.
///
/// [`CaptureKindV2::Element`] is not wired yet and is rejected by the caller
/// before a spec is built; it falls through to the viewport shape here so the
/// function stays total.
pub fn capture_params(spec: &CaptureSpec) -> serde_json::Value {
    let mut params = serde_json::Map::new();
    params.insert("format".into(), serde_json::json!(spec.format.cdp()));
    match spec.clip {
        Some((x, y, width, height)) => {
            params.insert(
                "clip".into(),
                serde_json::json!({ "x": x, "y": y, "width": width, "height": height, "scale": 1 }),
            );
            params.insert("captureBeyondViewport".into(), serde_json::json!(false));
        }
        None => {
            let beyond = matches!(spec.kind, CaptureKindV2::FullPage);
            params.insert("captureBeyondViewport".into(), serde_json::json!(beyond));
        }
    }
    params.insert("fromSurface".into(), serde_json::json!(spec.from_surface));
    if spec.format == CaptureFormatV2::Jpeg
        && let Some(quality) = spec.quality
    {
        params.insert("quality".into(), serde_json::json!(quality.clamp(1, 100)));
    }
    serde_json::Value::Object(params)
}

/// Budget verdict for a decoded capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureBudget {
    Fits,
    /// The caller must fail with an actionable error carrying both numbers.
    /// Over-budget captures are never cropped, downscaled or silently retried:
    /// a picture that is not the picture that was asked for is worse than an
    /// error the agent can act on.
    Over {
        actual: usize,
        limit: usize,
    },
}

pub fn check_budget(actual: usize, limit: usize) -> CaptureBudget {
    if actual <= limit {
        CaptureBudget::Fits
    } else {
        CaptureBudget::Over { actual, limit }
    }
}

/// The typed rejection for [`CaptureBudget::Over`], shared by the producer and
/// the MCP tool so the two cannot drift apart.
///
/// Both numbers ride in the message *and* in `detail`: an agent reading only the
/// text still learns what to lower, and one parsing `detail` need not scrape the
/// sentence. `unsupported_capability` rather than `internal` because nothing was
/// malformed — the picture asked for does not fit the budget asked for, and the
/// retry policy is `Never` so the agent changes a parameter instead of resending.
pub fn over_budget_error(actual: usize, limit: usize) -> BrowserErrorV2 {
    let mut error = BrowserErrorV2::new(
        ErrorClassV2::UnsupportedCapability,
        format!(
            "Capture is {actual} bytes, over the {limit}-byte budget; \
             use capture=viewport, or format=jpeg"
        ),
    );
    error.detail = Some(serde_json::json!({ "actual_bytes": actual, "limit_bytes": limit }));
    error
}

/// Longest side, in device pixels, the engine can render for one capture. Measured
/// on the pinned engine: an 8000 CSS px page at DPR 2 (16 100 px) is captured in
/// well under a second, a 12 000 CSS px one (24 100 px) never answers and the
/// request runs out its whole budget.
pub const MAX_CAPTURE_EDGE_PX: u64 = 16_384;

/// Device-pixel size a full-page capture would have, read from a raw
/// `Page.getLayoutMetrics` reply (`cssContentSize` scaled by the viewport's
/// device-pixel ratio). `None` when the reply has no usable size: the caller
/// then captures anyway rather than refuse on a guess.
pub fn full_page_pixels(body: &str) -> Option<(u64, u64)> {
    let reply: serde_json::Value = serde_json::from_str(body).ok()?;
    let result = reply.get("result")?;
    let content = result.get("cssContentSize")?;
    let width = content.get("width")?.as_f64()?;
    let height = content.get("height")?.as_f64()?;
    let device = result
        .pointer("/layoutViewport/clientWidth")
        .and_then(serde_json::Value::as_f64);
    let css = result
        .pointer("/cssLayoutViewport/clientWidth")
        .and_then(serde_json::Value::as_f64);
    let scale = match (device, css) {
        (Some(device), Some(css)) if device > 0.0 && css > 0.0 => device / css,
        _ => 1.0,
    };
    if !(width > 0.0 && height > 0.0) {
        return None;
    }
    Some((
        (width * scale).ceil() as u64,
        (height * scale).ceil() as u64,
    ))
}

/// Refuse a full-page capture the engine cannot render, up front and with the
/// numbers, instead of letting it stall for the whole request budget. Never
/// crops: a cropped "full page" would silently lose the bottom of the page.
pub fn check_full_page_pixels(width: u64, height: u64) -> Result<(), BrowserErrorV2> {
    if width <= MAX_CAPTURE_EDGE_PX && height <= MAX_CAPTURE_EDGE_PX {
        return Ok(());
    }
    let mut error = BrowserErrorV2::new(
        ErrorClassV2::UnsupportedCapability,
        format!(
            "Full-page capture would be {width}x{height} pixels, over the \
             {MAX_CAPTURE_EDGE_PX}-pixel limit per side; use capture=viewport after \
             scrolling, or capture=element"
        ),
    );
    error.detail = Some(serde_json::json!({
        "width_px": width,
        "height_px": height,
        "limit_px": MAX_CAPTURE_EDGE_PX,
    }));
    Err(error)
}

/// Inputs for one artifact name. A struct because `scope_segment`/`request_id`
/// would otherwise be adjacent `&str` parameters that the compiler cannot tell
/// apart when transposed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactNameSpec<'a> {
    pub now_ms: u64,
    pub kind: CaptureKindV2,
    pub format: CaptureFormatV2,
    /// `Scope::storage_segment()`: `global` or `project-p7`.
    pub scope_segment: &'a str,
    /// Hashed, never embedded verbatim: `RequestId` is only length-validated, so
    /// it may contain `/`, `..` or control characters.
    pub request_id: &'a str,
}

/// Build `<stamp>-<scope>-<kind>-<request hash>.<ext>`, e.g.
/// `20261124T093012Z-project-p7-viewport-3f9a1c2b9d41e07f.png`.
///
/// Sortable (leading UTC stamp, so lexicographic order is chronological),
/// collision-free and idempotent per request (a duplicate report rewrites the
/// same file instead of leaking a second one), and free of secrets by
/// construction: no URL, no page title, no page text, no verbatim request id.
pub fn artifact_name(spec: &ArtifactNameSpec) -> String {
    format!(
        "{}-{}-{}-{:016x}.{}",
        utc_stamp(spec.now_ms),
        spec.scope_segment,
        kind_segment(spec.kind),
        fnv1a(spec.request_id.as_bytes()),
        spec.format.extension(),
    )
}

/// The relative id that crosses the wire: `screenshots/<file name>`.
///
/// Never absolute. The consumer derives its own root and opens this through a
/// sandboxed root, so a hostile value cannot escape the artifact area.
pub fn artifact_id(file_name: &str) -> String {
    format!("{ARTIFACT_DIR}/{file_name}")
}

/// Directory name under `v2::artifacts_root`, and the prefix of every wire id.
pub const ARTIFACT_DIR: &str = "screenshots";

/// Wire segment for a capture kind. Pinned against the serde name by a test so
/// the file names and the protocol vocabulary cannot drift apart.
fn kind_segment(kind: CaptureKindV2) -> &'static str {
    match kind {
        CaptureKindV2::Viewport => "viewport",
        CaptureKindV2::FullPage => "full_page",
        CaptureKindV2::Element => "element",
    }
}

/// `YYYYMMDDTHHMMSSZ` from epoch milliseconds.
///
/// Pure civil-from-days arithmetic: the workspace has no `chrono`/`time`
/// dependency and a file name is not a reason to add one.
pub fn utc_stamp(now_ms: u64) -> String {
    const MS_PER_DAY: u64 = 86_400_000;
    let days = (now_ms / MS_PER_DAY) as i64;
    let rem = now_ms % MS_PER_DAY;
    let (hour, min, sec) = (
        rem / 3_600_000,
        (rem % 3_600_000) / 60_000,
        (rem % 60_000) / 1_000,
    );
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}{month:02}{day:02}T{hour:02}{min:02}{sec:02}Z")
}

/// Days since 1970-01-01 to proleptic Gregorian (y, m, d). Howard Hinnant's
/// `civil_from_days`; valid for any date the 64-bit day count can express.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// One file in the artifact directory, as seen by the sweeper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactEntry {
    pub name: String,
    pub mtime: std::time::SystemTime,
    pub len: u64,
}

/// Bounds for the screenshot artifact area. Unbounded growth here is a disk leak
/// driven by an agent, so all three caps apply on every write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtifactRetention {
    pub max_files: usize,
    pub max_bytes: u64,
    /// Floor rather than a tight bound: the daemon caches terminal results and
    /// `browser_v2_operation` can re-serve a capture long after it was produced,
    /// so the artifact must still be readable then.
    pub max_age: std::time::Duration,
}

impl Default for ArtifactRetention {
    fn default() -> Self {
        Self {
            max_files: 64,
            // 8x the per-capture product cap.
            max_bytes: 64 * 1024 * 1024,
            max_age: std::time::Duration::from_secs(30 * 60),
        }
    }
}

/// Names to delete so the directory satisfies `policy` once the caller has
/// written the one new artifact it is about to produce. Returned oldest-first,
/// since artifact names are time-sortable.
///
/// Callers sweep immediately before writing, so one file slot is reserved and
/// the observable steady state is exactly `max_files`. Only files matching this
/// module's own name shape are considered, which means an unrelated file dropped
/// into the directory is never removed. The byte cap applies to the entries
/// given: the new file's size is bounded separately by
/// [`crate::v2::SCREENSHOT_BYTES`].
pub fn plan_artifact_sweep(
    entries: &[ArtifactEntry],
    now: std::time::SystemTime,
    policy: ArtifactRetention,
) -> Vec<String> {
    let mut candidates: Vec<&ArtifactEntry> = entries
        .iter()
        .filter(|entry| is_artifact_name(&entry.name))
        .collect();
    // Newest first; the name is time-sortable so it breaks mtime ties (a coarse
    // filesystem clock) deterministically.
    candidates.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| b.name.cmp(&a.name)));

    let keep_files = policy.max_files.saturating_sub(1);
    let mut kept = 0usize;
    let mut kept_bytes = 0u64;
    let mut delete = Vec::new();
    for entry in candidates {
        let age = now.duration_since(entry.mtime).unwrap_or_default();
        let over_age = age > policy.max_age;
        let over_count = kept >= keep_files;
        let over_bytes = kept_bytes.saturating_add(entry.len) > policy.max_bytes;
        if over_age || over_count || over_bytes {
            delete.push(entry.name.clone());
            continue;
        }
        kept += 1;
        kept_bytes += entry.len;
    }
    delete.sort();
    delete
}

/// True for names this module produces: a 15-byte UTC stamp followed by `-`, and
/// a known image extension.
///
/// A transient `<name>.part` write fails the extension test, so a half-written
/// file is never mistaken for an artifact — and never swept out from under the
/// writer either.
pub fn is_artifact_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    // 16 stamp bytes, then the separating '-'.
    if bytes.len() < 17 || bytes[8] != b'T' || bytes[15] != b'Z' || bytes[16] != b'-' {
        return false;
    }
    let digits_ok = bytes[..8]
        .iter()
        .chain(&bytes[9..15])
        .all(u8::is_ascii_digit);
    if !digits_ok {
        return false;
    }
    matches!(
        name.rsplit_once('.').map(|(_, ext)| ext),
        Some("png") | Some("jpeg")
    )
}

/// FNV-1a 64-bit. `DefaultHasher` is not stable across Rust versions and must
/// never feed a file name, where a change would silently orphan every artifact.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::CaptureFormatV2::{Jpeg, Png};
    use crate::v2::CaptureKindV2::{Element, FullPage, Viewport};
    use base64::Engine as _;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    /// Smallest valid-shaped PNG header: signature + IHDR with a 3x5 image.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = PNG_SIGNATURE.to_vec();
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[0u8; 5]);
        bytes
    }

    /// Minimal JPEG: SOI, an APP0 segment, then SOF0 carrying 7x11.
    fn jpeg_header(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8];
        bytes.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
        bytes.extend_from_slice(&[0u8; 14]);
        bytes.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&[0u8; 3]);
        bytes.extend_from_slice(&[0xFF, 0xD9]);
        bytes
    }

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn decode_screenshot_extracts_base64_data() {
        let body = format!(r#"{{"id":7,"result":{{"data":"{}"}}}}"#, b64(&[1, 2, 3, 4]));
        assert_eq!(decode_screenshot(&body).unwrap(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn decode_screenshot_classifies_engine_errors() {
        let transient =
            r#"{"id":1,"error":{"code":-32000,"message":"Cannot find context for specified id"}}"#;
        assert_eq!(
            decode_screenshot(transient),
            Err(CaptureDecodeError::Engine {
                page_not_ready: true,
                cdp_code: Some(-32000),
            })
        );

        let permanent = r#"{"id":1,"error":{"code":-32601,"message":"Method not found"}}"#;
        assert_eq!(
            decode_screenshot(permanent),
            Err(CaptureDecodeError::Engine {
                page_not_ready: false,
                cdp_code: Some(-32601),
            })
        );
    }

    #[test]
    fn decode_screenshot_rejects_garbage() {
        assert_eq!(
            decode_screenshot("not json"),
            Err(CaptureDecodeError::InvalidReply)
        );
        assert_eq!(
            decode_screenshot("{}"),
            Err(CaptureDecodeError::InvalidReply)
        );
        assert_eq!(
            decode_screenshot(r#"{"id":1,"result":{}}"#),
            Err(CaptureDecodeError::InvalidReply)
        );
        assert_eq!(
            decode_screenshot(r#"{"id":1,"result":{"data":""}}"#),
            Err(CaptureDecodeError::EmptyData)
        );
        assert_eq!(
            decode_screenshot(r#"{"id":1,"result":{"data":"!!not base64!!"}}"#),
            Err(CaptureDecodeError::MalformedBase64)
        );
    }

    #[test]
    fn image_dimensions_reads_png_ihdr() {
        let bytes = png_header(2560, 1600);
        assert_eq!(
            image_dimensions(&bytes, Png),
            Some(Dimensions {
                width: 2560,
                height: 1600
            })
        );
        // A JPEG header is not a PNG, and vice versa.
        assert_eq!(image_dimensions(&bytes, Jpeg), None);
        assert_eq!(image_dimensions(&jpeg_header(7, 11), Png), None);
    }

    #[test]
    fn image_dimensions_reads_jpeg_sof0() {
        assert_eq!(
            image_dimensions(&jpeg_header(1280, 800), Jpeg),
            Some(Dimensions {
                width: 1280,
                height: 800
            })
        );
    }

    #[test]
    fn image_dimensions_returns_none_when_truncated() {
        let full = png_header(640, 480);
        assert_eq!(image_dimensions(&full[..20], Png), None);
        assert_eq!(image_dimensions(&[], Png), None);
        assert_eq!(image_dimensions(&[0xFF, 0xD8], Jpeg), None);
        // A JPEG whose SOF payload is cut off must not read past the end.
        let cut = &jpeg_header(7, 11)[..12];
        assert_eq!(image_dimensions(cut, Jpeg), None);
    }

    #[test]
    fn capture_params_match_cdp_for_viewport_and_full_page() {
        let viewport = capture_params(&CaptureSpec {
            kind: Viewport,
            format: Png,
            quality: None,
            from_surface: true,
            clip: None,
        });
        assert_eq!(
            viewport,
            serde_json::json!({
                "format": "png",
                "captureBeyondViewport": false,
                "fromSurface": true,
            })
        );

        let full_page = capture_params(&CaptureSpec {
            kind: FullPage,
            format: Jpeg,
            quality: Some(70),
            from_surface: false,
            clip: None,
        });
        assert_eq!(
            full_page,
            serde_json::json!({
                "format": "jpeg",
                "captureBeyondViewport": true,
                "fromSurface": false,
                "quality": 70,
            })
        );

        // An explicit clip replaces captureBeyondViewport rather than adding to it.
        let clipped = capture_params(&CaptureSpec {
            kind: Element,
            format: Png,
            quality: None,
            from_surface: true,
            clip: Some((1.0, 2.0, 3.0, 4.0)),
        });
        assert_eq!(
            clipped,
            serde_json::json!({
                "format": "png",
                "clip": { "x": 1.0, "y": 2.0, "width": 3.0, "height": 4.0, "scale": 1 },
                "captureBeyondViewport": false,
                "fromSurface": true,
            })
        );
    }

    #[test]
    fn capture_params_clamps_jpeg_quality_and_drops_it_for_png() {
        let clamped = capture_params(&CaptureSpec {
            kind: Viewport,
            format: Jpeg,
            quality: Some(200),
            from_surface: true,
            clip: None,
        });
        assert_eq!(clamped["quality"], serde_json::json!(100));

        let png = capture_params(&CaptureSpec {
            kind: Viewport,
            format: Png,
            quality: Some(80),
            from_surface: true,
            clip: None,
        });
        assert!(png.get("quality").is_none(), "PNG must not carry quality");
    }

    #[test]
    fn budget_rejects_instead_of_cropping() {
        assert_eq!(check_budget(1024, 1024), CaptureBudget::Fits);
        assert_eq!(check_budget(0, 1024), CaptureBudget::Fits);
        assert_eq!(
            check_budget(1025, 1024),
            CaptureBudget::Over {
                actual: 1025,
                limit: 1024
            }
        );
    }

    fn metrics(css_w: f64, css_h: f64, css_view: f64, device_view: f64) -> String {
        serde_json::json!({"result": {
            "cssContentSize": {"width": css_w, "height": css_h},
            "cssLayoutViewport": {"clientWidth": css_view, "clientHeight": 800.0},
            "layoutViewport": {"clientWidth": device_view, "clientHeight": 1600.0},
        }})
        .to_string()
    }

    #[test]
    fn full_page_size_scales_css_content_by_the_device_ratio() {
        assert_eq!(
            full_page_pixels(&metrics(626.0, 8050.0, 626.0, 1252.0)),
            Some((1252, 16100))
        );
        // No viewport sizes: assume 1:1 rather than refuse on a guess.
        let bare =
            serde_json::json!({"result": {"cssContentSize": {"width": 10.0, "height": 20.5}}});
        assert_eq!(full_page_pixels(&bare.to_string()), Some((10, 21)));
    }

    #[test]
    fn full_page_size_is_none_for_unusable_replies() {
        assert_eq!(full_page_pixels("not json"), None);
        assert_eq!(full_page_pixels("{\"error\":{\"code\":-32601}}"), None);
        assert_eq!(full_page_pixels(&metrics(0.0, 100.0, 626.0, 1252.0)), None);
    }

    #[test]
    fn full_page_capture_over_limit_reports_crop_or_refusal() {
        // 8000 CSS px at DPR 2 fits (the engine renders it); 12 000 does not.
        assert!(check_full_page_pixels(1252, 16_100).is_ok());
        assert!(check_full_page_pixels(1252, MAX_CAPTURE_EDGE_PX).is_ok());
        let error = check_full_page_pixels(1252, 24_100).unwrap_err();
        assert_eq!(error.class, ErrorClassV2::UnsupportedCapability);
        assert_eq!(
            error.class.retry_policy(),
            crate::v2::RetryPolicyV2::Never,
            "the same request would be refused again"
        );
        assert!(error.message.contains("1252x24100"), "{}", error.message);
        assert!(
            error.message.contains("capture=element"),
            "{}",
            error.message
        );
        let detail = error.detail.expect("detail");
        assert_eq!(detail["height_px"], serde_json::json!(24_100));
        assert_eq!(detail["limit_px"], serde_json::json!(MAX_CAPTURE_EDGE_PX));
        // A wide page is refused on the same terms.
        assert!(check_full_page_pixels(20_000, 100).is_err());
    }

    #[test]
    fn over_budget_error_names_both_numbers_and_is_not_retryable() {
        let error = over_budget_error(4096, 1024);
        assert_eq!(error.class, ErrorClassV2::UnsupportedCapability);
        assert_eq!(
            error.class.retry_policy(),
            crate::v2::RetryPolicyV2::Never,
            "resending the same request would produce the same rejection"
        );
        assert_eq!(
            error.message,
            "Capture is 4096 bytes, over the 1024-byte budget; use capture=viewport, or format=jpeg"
        );
        let detail = error.detail.expect("detail");
        assert_eq!(detail["actual_bytes"], serde_json::json!(4096));
        assert_eq!(detail["limit_bytes"], serde_json::json!(1024));
    }

    #[test]
    fn artifact_name_is_sortable_scoped_and_free_of_request_text() {
        const NOW_MS: u64 = 1_795_512_612_000;
        const REQUEST: &str = "0d6f0f1a-2b3c-4d5e-8f90-112233445566";
        let name = artifact_name(&ArtifactNameSpec {
            now_ms: NOW_MS,
            kind: Viewport,
            format: Png,
            scope_segment: "project-p7",
            request_id: REQUEST,
        });
        assert_eq!(
            name,
            format!(
                "20261124T093012Z-project-p7-viewport-{:016x}.png",
                fnv1a(REQUEST.as_bytes())
            )
        );
        assert!(is_artifact_name(&name));

        // Idempotent: the same request always maps to the same file.
        let again = artifact_name(&ArtifactNameSpec {
            now_ms: NOW_MS,
            kind: Viewport,
            format: Png,
            scope_segment: "project-p7",
            request_id: REQUEST,
        });
        assert_eq!(name, again);

        // A hostile request id cannot escape the artifact directory.
        let hostile = artifact_name(&ArtifactNameSpec {
            now_ms: 0,
            kind: FullPage,
            format: Jpeg,
            scope_segment: "global",
            request_id: "../../etc/passwd",
        });
        assert!(!hostile.contains('/'), "{hostile}");
        assert!(!hostile.contains(".."), "{hostile}");
        assert!(hostile.contains("-global-full_page-"), "{hostile}");
        assert!(hostile.ends_with(".jpeg"));

        // Distinct requests differ even when they share a second and scope.
        let a = artifact_name(&ArtifactNameSpec {
            now_ms: 5_000,
            kind: Viewport,
            format: Png,
            scope_segment: "global",
            request_id: "aaaaaaaa-1",
        });
        let b = artifact_name(&ArtifactNameSpec {
            now_ms: 5_000,
            kind: Viewport,
            format: Png,
            scope_segment: "global",
            request_id: "aaaaaaaa-2",
        });
        assert_ne!(a, b);
    }

    #[test]
    fn artifact_id_is_relative_and_namespaced() {
        assert_eq!(artifact_id("shot.png"), "screenshots/shot.png");
        assert!(!artifact_id("shot.png").starts_with('/'));
    }

    #[test]
    fn kind_segments_agree_with_the_wire_names() {
        for kind in [Viewport, FullPage, Element] {
            let wire = serde_json::to_value(kind).unwrap();
            assert_eq!(wire.as_str().unwrap(), kind_segment(kind));
        }
    }

    #[test]
    fn utc_stamp_matches_known_instants() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(1_000), "19700101T000001Z");
        assert_eq!(utc_stamp(86_399_999), "19700101T235959Z");
        // 2001-09-09T01:46:40Z, the well-known billion-second mark.
        assert_eq!(utc_stamp(1_000_000_000_000), "20010909T014640Z");
        // A month boundary in a non-leap year: 2026-02-28 is followed by 03-01.
        assert_eq!(utc_stamp(1_772_323_200_000), "20260301T000000Z");
        assert_eq!(utc_stamp(1_795_512_612_000), "20261124T093012Z");
    }

    fn entry(name: &str, secs: u64, len: u64) -> ArtifactEntry {
        ArtifactEntry {
            name: name.into(),
            mtime: at(secs),
            len,
        }
    }

    fn stamp_name(index: u8) -> String {
        format!("19700101T0000{index:02}Z-global-viewport-{index:016x}.png")
    }

    #[test]
    fn plan_artifact_sweep_applies_count_byte_and_age_caps() {
        let policy = ArtifactRetention::default();
        let now = at(10_000);
        // Recent enough that the age cap stays out of the way: a sweep test that
        // accidentally trips every cap at once proves nothing about any of them.
        let recent = |index: u8, total: u8| 10_000 - u64::from(total - index);

        // Count cap: one slot is reserved for the file about to be written.
        let entries: Vec<_> = (0..65u8)
            .map(|i| entry(&stamp_name(i), recent(i, 65), 10))
            .collect();
        let delete = plan_artifact_sweep(&entries, now, policy);
        assert_eq!(delete.len(), 65 - (policy.max_files - 1));
        assert_eq!(delete[0], stamp_name(0), "oldest goes first");

        // Byte cap alone.
        let few_big: Vec<_> = (0..4u8)
            .map(|i| entry(&stamp_name(i), recent(i, 4), 30 * 1024 * 1024))
            .collect();
        let delete = plan_artifact_sweep(
            &few_big,
            now,
            ArtifactRetention {
                max_bytes: 64 * 1024 * 1024,
                ..policy
            },
        );
        assert_eq!(delete.len(), 2, "30 MiB x 2 fits, the third does not");
        assert_eq!(delete[0], stamp_name(0));

        // Age cap alone.
        let aged = vec![
            entry(&stamp_name(1), 10_000 - 60, 10),
            entry(&stamp_name(2), 10_000 - 3_600, 10),
        ];
        let delete = plan_artifact_sweep(&aged, now, policy);
        assert_eq!(delete, vec![stamp_name(2)], "only the stale one goes");
    }

    #[test]
    fn plan_artifact_sweep_keeps_newest_when_mtimes_tie() {
        // All entries share an mtime: the time-sortable name breaks the tie, so
        // the verdict does not depend on a coarse filesystem clock.
        let entries: Vec<_> = (0..4u8).map(|i| entry(&stamp_name(i), 500, 10)).collect();
        let delete = plan_artifact_sweep(
            &entries,
            at(600),
            ArtifactRetention {
                max_files: 3,
                ..ArtifactRetention::default()
            },
        );
        assert_eq!(delete, vec![stamp_name(0), stamp_name(1)]);
    }

    #[test]
    fn plan_artifact_sweep_ignores_foreign_files() {
        let entries = vec![
            entry("notes.txt", 1, 10),
            entry("download.bin", 1, 10),
            entry(
                "20261124T093012Z-global-viewport-0000000000000001.png.part",
                1,
                10,
            ),
            entry("short.png", 1, 10),
            entry(
                "19700101T000001Zx-global-viewport-0000000000000001.png",
                1,
                10,
            ),
        ];
        assert!(plan_artifact_sweep(&entries, at(10_000), ArtifactRetention::default()).is_empty());
    }

    #[test]
    fn plan_artifact_sweep_on_empty_input_is_a_noop() {
        assert!(plan_artifact_sweep(&[], at(1), ArtifactRetention::default()).is_empty());
    }

    #[test]
    fn artifact_name_shape_is_recognized_and_part_files_are_not() {
        assert!(is_artifact_name(
            "20261124T093012Z-project-p7-viewport-0123456789abcdef.png"
        ));
        assert!(is_artifact_name(
            "20261124T093012Z-project-p7-viewport-0123456789abcdef.jpeg"
        ));
        assert!(!is_artifact_name(
            "20261124T093012Z-project-p7-viewport-0123456789abcdef.png.part"
        ));
        assert!(!is_artifact_name(
            "20261124T093012Z-project-p7-viewport-0123456789abcdef.gif"
        ));
        assert!(!is_artifact_name(""));
    }

    #[test]
    fn fnv1a_matches_the_reference_vectors() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a(b"foobar"), 0x8594_4171_f739_67e8);
    }
}
