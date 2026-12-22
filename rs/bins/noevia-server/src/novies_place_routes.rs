//! Read-only static workspace handler for "Novie's Place" (`/app/novies-place/`).
//!
//! Shows the page Novie wrote from one local file (`snapshot.json`), put there out-of-band by
//! `deploy/novies-place/receive.sh`. Zero outbound egress, zero writes, zero service-token access.
//!
//! Owner decision: never refuse, show in parts. Whatever the file holds is shown; only a file over
//! [`MAX_FILE_BYTES`] (the receiver refuses it first) or one that is not a plain file is not read.
//!
//! Security layers:
//! 1. Auth: owner browser cookie session only (`gate_embedded_blocking`, `Role::Admin`,
//!    `Credential::Session`); `GET`/`HEAD` only; strict path validation.
//! 2. Filesystem: `openat` + `O_DIRECTORY | O_NOFOLLOW` on base dir, `O_RDONLY | O_NOFOLLOW |
//!    O_NONBLOCK` on the file, `fstat` regular-file and size checks on the same fd (no TOCTOU).
//! 3. Conversion ([`page`]): only allowlisted tags and attributes are written, all text is escaped,
//!    `<style>` blocks pass a strict filter, and the document envelope is Noevia's own.
//! 4. Response headers: `Content-Security-Policy: sandbox; ...` directly in HTTP headers so
//!    even direct top-level navigation stays isolated on an opaque origin.
//! 5. Text that looks like a password or key ([`secrets`]) is covered. It is sent only when the
//!    owner's request asks for it (`show=<snapshot id>`) and is never logged.
//!
//! Diary-taint note: intentionally NOT gated on `egress::refuse_if_tenant_tainted` because this
//! handler performs zero outbound requests and zero writes.

mod page;
mod secrets;

use crate::{identity, App};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use rustix::fs::{fstat, openat, FileType, Mode, OFlags, CWD};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Enable switch (`1` to enable; unset, empty, or `0` = off).
pub const ENABLE_ENV: &str = "NOEVIA_WORKSPACE_NOVIE_PLACE";
/// Absolute directory path containing `snapshot.json` (mounted `:ro`).
pub const DIR_ENV: &str = "NOEVIA_WORKSPACE_NOVIE_PLACE_DIR";
/// Route prefix owned by this module.
pub const PREFIX: &str = "/app/novies-place";
pub const SNAPSHOT_PATH: &str = "/app/novies-place/";
pub const META_PATH: &str = "/app/novies-place/meta";
pub const WORKSPACE_ID: &str = "novies-place";

/// The page and its caption in one file, so a new page never shows with an old caption.
pub const SNAPSHOT_FILE: &str = "snapshot.json";

/// Disk safety only, 8 MiB. `deploy/novies-place/receive.sh` enforces the same number before it
/// replaces the old page. No other limit refuses anything.
pub const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
/// Total `<style>` CSS applied (16 KiB); further blocks are counted, not applied.
pub const MAX_STYLE_BYTES: usize = 16_384;
/// Maximum age before a valid snapshot is marked `stale` (7 days).
pub const STALE_AFTER_SECS: i64 = 7 * 86_400;
/// Maximum future skew for `generated_at` (5 minutes); later times fall back to the file time.
pub const FUTURE_SKEW_SECS: i64 = 5 * 60;
/// Maximum `class` tokens on a single element.
const MAX_CLASS_TOKENS: usize = 16;
/// Maximum `class` token length.
const MAX_CLASS_TOKEN_LEN: usize = 40;
pub const CSP_SNAPSHOT: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";
pub const CSP_META: &str = "default-src 'none'; frame-ancestors 'none'";
pub const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), interest-cohort=(), usb=(), serial=(), hid=(), bluetooth=()";
pub const HSTS: &str = "max-age=31536000; includeSubDomains";

const HDR_WORKSPACE: &str = "x-noevia-workspace";
const HDR_SNAPSHOT_STATE: &str = "x-noevia-snapshot-state";

const EMPTY_HTML: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><title>Novie&#39;s Place</title><style>body{margin:0;padding:24px;font-family:system-ui,-apple-system,sans-serif;background:#f7f7f5;color:#4a4f55;line-height:1.5}</style></head><body><main><p>No snapshot yet. The next visit will appear here.</p></main></body></html>";
const INVALID_HTML: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><title>Novie&#39;s Place</title><style>body{margin:0;padding:24px;font-family:system-ui,-apple-system,sans-serif;background:#f7f7f5;color:#4a4f55;line-height:1.5}</style></head><body><main><p>The latest snapshot could not be shown safely.</p></main></body></html>";

/// True for `/app/novies-place` and anything under `/app/novies-place/`.
pub fn owns(path: &str) -> bool {
    path == PREFIX || path.starts_with("/app/novies-place/")
}

/// Parse `NOEVIA_WORKSPACE_NOVIE_PLACE` and `NOEVIA_WORKSPACE_NOVIE_PLACE_DIR`.
/// Default is off (`None`). Malformed values refuse startup.
pub fn parse_config(
    enabled_raw: Option<&str>,
    dir_raw: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let enabled = enabled_raw.map(str::trim).unwrap_or("");
    match enabled {
        "" | "0" => Ok(None),
        "1" => {
            let dir = dir_raw.map(str::trim).unwrap_or("");
            if dir.is_empty() {
                return Err(format!("{DIR_ENV}: required when {ENABLE_ENV}=1"));
            }
            if dir.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'\\') {
                return Err(format!(
                    "{DIR_ENV}: contains forbidden control characters or backslash"
                ));
            }
            let path = Path::new(dir);
            if !path.is_absolute() {
                return Err(format!("{DIR_ENV}: must be an absolute path"));
            }
            if path.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(format!("{DIR_ENV}: must not contain .. components"));
            }
            Ok(Some(path.to_path_buf()))
        }
        _ => Err(format!("{ENABLE_ENV}: expected 0, 1, or empty")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotState {
    Ok,
    Stale,
    Missing,
    Invalid,
}

impl SnapshotState {
    fn as_str(self) -> &'static str {
        match self {
            SnapshotState::Ok => "ok",
            SnapshotState::Stale => "stale",
            SnapshotState::Missing => "missing",
            SnapshotState::Invalid => "invalid",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaResponse {
    pub state: SnapshotState,
    pub caption: Option<String>,
    pub generated_at: Option<String>,
    pub object_count: Option<u64>,
    pub cap: Option<u64>,
    pub age_seconds: Option<i64>,
    /// Changes with every new snapshot.
    pub snapshot: Option<String>,
    /// How many parts the page has; `?parts=N` returns parts 1 to N.
    pub parts: usize,
    /// Bytes of script and frame content (and unknown fields of the file) that are not shown.
    pub hidden_bytes: usize,
    /// Style blocks that were not applied.
    pub styles_dropped: usize,
    /// Places covered because they look like a password or key, the caption included.
    pub covered: usize,
}

impl MetaResponse {
    fn empty(state: SnapshotState) -> Self {
        Self {
            state,
            caption: None,
            generated_at: None,
            object_count: None,
            cap: None,
            age_seconds: None,
            snapshot: None,
            parts: 0,
            hidden_bytes: 0,
            styles_dropped: 0,
            covered: 0,
        }
    }
}

/// What the file holds. Fields that are missing or of the wrong type are simply absent.
#[derive(Default)]
struct Stored {
    html: String,
    caption: Option<String>,
    generated_at: Option<(String, i64)>,
    object_count: Option<u64>,
    cap: Option<u64>,
    /// Text in fields this version does not know, in bytes.
    unknown_bytes: usize,
}

/// One converted snapshot. Everything a request needs comes from the same one.
struct Snapshot {
    id: String,
    page: page::Page,
    caption: Option<String>,
    caption_covered: Option<String>,
    covered: usize,
    generated_at: Option<(String, i64)>,
    object_count: Option<u64>,
    cap: Option<u64>,
    hidden_bytes: usize,
}

impl Snapshot {
    fn may_show(&self, want: &Wanted) -> bool {
        want.show.as_deref() == Some(self.id.as_str())
    }
}

type SnapshotHash = [u8; 32];

struct CachedSnapshot {
    hash: SnapshotHash,
    snapshot: Arc<Snapshot>,
}

static SNAPSHOT_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedSnapshot>>> = OnceLock::new();
/// One cold-cache conversion at a time: the SPA asks for the snapshot and its meta together.
static CONVERT_LOCK: Mutex<()> = Mutex::new(());
/// Directories converted, one entry per real conversion (tests only).
#[cfg(test)]
static CONVERT_RUNS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static LAST_LOGGED_STATE: OnceLock<Mutex<HashMap<PathBuf, (SnapshotState, &'static str)>>> =
    OnceLock::new();

fn log_state_change(dir: &Path, state: SnapshotState, reason: &'static str, bytes: usize) {
    let map = LAST_LOGGED_STATE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = match map.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let next = (state, reason);
    if guard.get(dir).copied() == Some(next) {
        return;
    }
    guard.insert(dir.to_path_buf(), next);
    eprintln!(
        "[novies-place] state={} reason={} bytes={bytes}",
        state.as_str(),
        reason
    );
}

fn cache_get(dir: &Path, hash: SnapshotHash) -> Option<Arc<Snapshot>> {
    let map = SNAPSHOT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let guard = map.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard
        .get(dir)
        .filter(|entry| entry.hash == hash)
        .map(|entry| Arc::clone(&entry.snapshot))
}

/// The converted snapshot for these bytes, converting them at most once across concurrent callers.
fn converted(dir: &Path, hash: SnapshotHash, bytes: Vec<u8>) -> Arc<Snapshot> {
    if let Some(hit) = cache_get(dir, hash) {
        return hit;
    }
    let _one_at_a_time = CONVERT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = cache_get(dir, hash) {
        return hit;
    }
    #[cfg(test)]
    CONVERT_RUNS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(dir.to_path_buf());
    let map = SNAPSHOT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    // Free the old page first: only one large page is in memory at a time.
    map.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(dir);
    let id = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let snapshot = Arc::new(convert(id, bytes));
    map.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(
            dir.to_path_buf(),
            CachedSnapshot {
                hash,
                snapshot: Arc::clone(&snapshot),
            },
        );
    snapshot
}

fn convert(id: String, bytes: Vec<u8>) -> Snapshot {
    let stored = read_envelope(bytes);
    let page = page::build(&stored.html);
    let caption = stored.caption.as_deref().and_then(clean_caption);
    let (caption_covered, caption_places) = match caption.as_deref().map(secrets::covered) {
        Some((text, places)) => (Some(text), places),
        None => (None, 0),
    };
    Snapshot {
        id,
        covered: page.covered() + caption_places,
        hidden_bytes: page.hidden_bytes + stored.unknown_bytes,
        page,
        caption,
        caption_covered,
        generated_at: stored.generated_at,
        object_count: stored.object_count,
        cap: stored.cap,
    }
}

/// Bad bytes become a visible replacement character; nothing is refused.
fn lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}

/// The JSON envelope `{"snapshot_html": "...", "caption": "...", ...}`. A file that is not one is
/// taken as the page itself, so a damaged file still shows its words.
fn read_envelope(bytes: Vec<u8>) -> Stored {
    let text = lossy(bytes);
    let text = match text.strip_prefix('\u{FEFF}') {
        Some(rest) => rest.to_owned(),
        None => text,
    };
    let mut parsed = serde_json::from_str::<Value>(&text);
    if parsed.is_err() {
        parsed = serde_json::from_str::<Value>(&repair_json(&text));
    }
    let mut map = match parsed {
        Ok(Value::Object(map)) if map.get("snapshot_html").is_some_and(Value::is_string) => map,
        _ => {
            return Stored {
                html: text,
                ..Stored::default()
            }
        }
    };
    drop(text);
    let mut take = |key: &str| match map.remove(key) {
        Some(Value::String(s)) => Some(s),
        _ => None,
    };
    let html = take("snapshot_html").unwrap_or_default();
    let caption = take("caption");
    let generated_at = take("generated_at").and_then(|ts| {
        let ts = ts.trim().to_owned();
        parse_rfc3339_utc_secs(&ts).map(|epoch| (ts, epoch))
    });
    let object_count = map.remove("object_count").and_then(|v| v.as_u64());
    let cap = map.remove("cap").and_then(|v| v.as_u64());
    Stored {
        html,
        caption,
        generated_at,
        object_count,
        cap,
        unknown_bytes: map
            .values()
            .filter(|v| !v.is_null())
            .map(|v| v.to_string().len())
            .sum(),
    }
}

/// Second try for JSON a strict reader refuses over details that do not matter here: raw line breaks
/// inside a string, an unknown escape, half of a surrogate pair.
fn repair_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    let mut in_string = false;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let mut used = c.len_utf8();
        match c {
            '"' => {
                in_string = !in_string;
                out.push(c);
            }
            '\\' if in_string => {
                let b = rest.as_bytes();
                let hex = |from: usize| {
                    rest.get(from..from + 4)
                        .filter(|h| h.bytes().all(|d| d.is_ascii_hexdigit()))
                        .and_then(|h| u32::from_str_radix(h, 16).ok())
                };
                match b.get(1) {
                    Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => used = 2,
                    Some(b'u') if hex(2).is_some() => {
                        let first = hex(2).unwrap_or_default();
                        let pair = (0xD800..0xDC00).contains(&first)
                            && rest.get(6..8) == Some("\\u")
                            && hex(8).is_some_and(|low| (0xDC00..0xE000).contains(&low));
                        used = if pair { 12 } else { 6 };
                        if !pair && (0xD800..0xE000).contains(&first) {
                            out.push('\u{FFFD}');
                            rest = rest.get(used..).unwrap_or_default();
                            continue;
                        }
                    }
                    _ => out.push('\\'), // a lone backslash is meant as itself
                }
                out.push_str(rest.get(..used).unwrap_or_default());
            }
            c if in_string && (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
        rest = rest.get(used..).unwrap_or_default();
    }
    out
}

/// One line of plain text; the shell shortens it on screen only.
fn clean_caption(raw: &str) -> Option<String> {
    let line: String = raw
        .chars()
        .filter(|c| !is_bidi_or_line_sep(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

/// What a request asks to see: `?parts=N&show=<snapshot id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    parts: usize,
    /// The snapshot whose covered text the owner tapped to show. It names one snapshot so that the
    /// next one Novie sends arrives covered again.
    show: Option<String>,
}

/// Any value works: a number out of range means the nearest part, anything else the first one.
fn wanted(query: Option<&str>) -> Wanted {
    let mut out = Wanted {
        parts: 1,
        show: None,
    };
    for (key, value) in query
        .unwrap_or_default()
        .split('&')
        .filter_map(|p| p.split_once('='))
    {
        match key {
            "parts" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                out.parts = value.parse().unwrap_or(usize::MAX).max(1);
            }
            "show" => out.show = Some(value.to_owned()),
            _ => {}
        }
    }
    out
}

fn apply_common_headers(h: &mut HeaderMap) {
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        header::HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        header::HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static(PERMISSIONS_POLICY),
    );
    h.insert(
        header::STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static(HSTS),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    h.insert(header::VARY, HeaderValue::from_static("Cookie"));
    h.insert(
        header::HeaderName::from_static(HDR_WORKSPACE),
        HeaderValue::from_static(WORKSPACE_ID),
    );
}

fn apply_snapshot_headers(h: &mut HeaderMap, state: SnapshotState) {
    apply_common_headers(h);
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP_SNAPSHOT),
    );
    h.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    h.insert(
        header::HeaderName::from_static(HDR_SNAPSHOT_STATE),
        HeaderValue::from_static(state.as_str()),
    );
}

fn apply_meta_headers(h: &mut HeaderMap) {
    apply_common_headers(h);
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP_META),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
}

fn text_response(
    status: StatusCode,
    content_type: &'static str,
    body: Vec<u8>,
    is_head: bool,
    meta_headers: bool,
    snapshot_state: Option<SnapshotState>,
) -> Response<Body> {
    let len = body.len();
    let payload = if is_head {
        Body::empty()
    } else {
        Body::from(body)
    };
    let mut res = Response::new(payload);
    *res.status_mut() = status;
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(v) = HeaderValue::from_str(&len.to_string()) {
        h.insert(header::CONTENT_LENGTH, v);
    }
    if meta_headers {
        apply_meta_headers(h);
    } else if let Some(state) = snapshot_state {
        apply_snapshot_headers(h, state);
    } else {
        apply_meta_headers(h);
    }
    res
}

fn json_error(status: StatusCode, msg: &'static str, is_head: bool) -> Response<Body> {
    let body = serde_json::json!({ "error": msg }).to_string().into_bytes();
    text_response(
        status,
        "application/json; charset=utf-8",
        body,
        is_head,
        true,
        None,
    )
}

fn path_has_forbidden_bytes(s: &str) -> bool {
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b < 0x20 || b == 0x7f || b == b'\\' {
            return true;
        }
        if b == b'.' && bytes.get(i + 1) == Some(&b'.') {
            return true;
        }
        if b == b'%' {
            let h1 = bytes.get(i + 1).copied().map(|c| c.to_ascii_lowercase());
            let h2 = bytes.get(i + 2).copied().map(|c| c.to_ascii_lowercase());
            if matches!(
                (h1, h2),
                (Some(b'2'), Some(b'e'))
                    | (Some(b'2'), Some(b'f'))
                    | (Some(b'5'), Some(b'c'))
                    | (Some(b'0'), Some(b'0'))
            ) {
                return true;
            }
        }
    }
    false
}

/// Validate that the raw URI path and query carry no traversal/encoding/control tricks
/// and match WHATWG pathname normalization exactly.
pub fn validate_request_path(req: &Request<Body>) -> Result<&str, &'static str> {
    let raw_path = req.uri().path();
    if path_has_forbidden_bytes(raw_path) {
        return Err("bad path");
    }
    if let Some(pq) = req.uri().path_and_query() {
        if path_has_forbidden_bytes(pq.as_str()) {
            return Err("bad path");
        }
    }
    if identity::whatwg_pathname_of(req.uri()).as_deref() != Some(raw_path) {
        return Err("bad path");
    }
    Ok(raw_path)
}

/// Serve `/app/novies-place`, `/app/novies-place/`, and `/app/novies-place/meta`.
pub async fn serve(app: &Arc<App>, dir: &Path, req: Request<Body>) -> Response<Body> {
    let is_head = req.method() == Method::HEAD;
    let path = match validate_request_path(&req) {
        Ok(p) => p.to_owned(),
        Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg, is_head),
    };
    let method = req.method().clone();
    let want = wanted(req.uri().query());
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now_ms = identity::now_ms();
    let who =
        match tokio::task::spawn_blocking(move || layer.gate_embedded_blocking(&creds, now_ms))
            .await
        {
            Ok(Ok(id)) => id,
            Ok(Err(rejection)) => {
                let mut res = rejection.into_response();
                apply_meta_headers(res.headers_mut());
                return res;
            }
            Err(_) => {
                let mut res = identity::Rejection::Unavailable.into_response();
                apply_meta_headers(res.headers_mut());
                return res;
            }
        };
    if who.user.role != server_auth::Role::Admin
        || !matches!(who.credential, server_auth::Credential::Session { .. })
    {
        return json_error(StatusCode::FORBIDDEN, "owner only", is_head);
    }
    if method != Method::GET && method != Method::HEAD {
        let mut res = json_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "method not allowed",
            is_head,
        );
        res.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return res;
    }
    match path.as_str() {
        PREFIX => {
            let mut res = Response::new(Body::empty());
            *res.status_mut() = StatusCode::PERMANENT_REDIRECT;
            res.headers_mut()
                .insert(header::LOCATION, HeaderValue::from_static(SNAPSHOT_PATH));
            apply_meta_headers(res.headers_mut());
            res
        }
        SNAPSHOT_PATH | META_PATH => {
            let dir_owned = dir.to_path_buf();
            let now = now_secs();
            let is_page = path == SNAPSHOT_PATH;
            let answer = tokio::task::spawn_blocking(move || {
                let view = load_snapshot_view(&dir_owned, now);
                let body = if is_page {
                    view.html(&want).into_bytes()
                } else {
                    serde_json::to_vec(&view.meta(&want))
                        .unwrap_or_else(|_| b"{\"state\":\"invalid\"}".to_vec())
                };
                (body, view.state, view.reason, view.file_bytes)
            })
            .await;
            let (body, state, reason, file_bytes) = answer.unwrap_or_else(|_| {
                let state = SnapshotState::Invalid;
                let body = if is_page {
                    INVALID_HTML.as_bytes().to_vec()
                } else {
                    b"{\"state\":\"invalid\"}".to_vec()
                };
                (body, state, "join_error", 0)
            });
            log_state_change(dir, state, reason, file_bytes);
            let content_type = if is_page {
                "text/html; charset=utf-8"
            } else {
                "application/json; charset=utf-8"
            };
            text_response(
                StatusCode::OK,
                content_type,
                body,
                is_head,
                !is_page,
                is_page.then_some(state),
            )
        }
        _ => json_error(StatusCode::NOT_FOUND, "not found", is_head),
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

enum ReadResult {
    Ok(Vec<u8>, i64),
    Missing,
    Invalid(&'static str),
}

fn open_dir_no_symlinks(dir: &Path) -> Result<rustix::fd::OwnedFd, &'static str> {
    if !dir.is_absolute() {
        return Err("dir_invalid");
    }
    let mut cur = openat(
        CWD,
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| "dir_open_failed")?;
    for comp in dir.components() {
        match comp {
            Component::RootDir | Component::CurDir => continue,
            Component::ParentDir | Component::Prefix(_) => return Err("dir_invalid"),
            Component::Normal(seg) => {
                cur = openat(
                    &cur,
                    seg,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|err| match err {
                    rustix::io::Errno::NOENT => "dir_missing",
                    rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => "dir_symlink",
                    _ => "dir_open_failed",
                })?;
            }
        }
    }
    Ok(cur)
}

fn read_file_no_follow(dirfd: &rustix::fd::OwnedFd, name: &str, max_bytes: usize) -> ReadResult {
    let fd = match openat(
        dirfd,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return ReadResult::Missing,
        Err(rustix::io::Errno::LOOP) => return ReadResult::Invalid("symlink"),
        Err(_) => return ReadResult::Invalid("open_failed"),
    };
    let st = match fstat(&fd) {
        Ok(st) => st,
        Err(_) => return ReadResult::Invalid("fstat_failed"),
    };
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return ReadResult::Invalid("not_regular_file");
    }
    if st.st_nlink != 1 {
        return ReadResult::Invalid("hardlink");
    }
    if st.st_size < 0 || (st.st_size as u64) > (max_bytes as u64) {
        return ReadResult::Invalid("oversize");
    }
    let cap = st.st_size as usize;
    let mut file = File::from(fd);
    let mut buf = Vec::with_capacity(cap);
    if file
        .by_ref()
        .take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .is_err()
    {
        return ReadResult::Invalid("read_failed");
    }
    if buf.len() > max_bytes {
        return ReadResult::Invalid("oversize");
    }
    ReadResult::Ok(buf, st.st_mtime)
}

struct LoadedView {
    state: SnapshotState,
    reason: &'static str,
    snapshot: Option<Arc<Snapshot>>,
    age_seconds: Option<i64>,
    file_bytes: usize,
}

impl LoadedView {
    fn without_page(state: SnapshotState, reason: &'static str) -> Self {
        Self {
            state,
            reason,
            snapshot: None,
            age_seconds: None,
            file_bytes: 0,
        }
    }

    fn html(&self, want: &Wanted) -> String {
        match &self.snapshot {
            Some(s) => s.page.serve(want.parts, s.may_show(want)),
            None if self.state == SnapshotState::Missing => EMPTY_HTML.to_owned(),
            None => INVALID_HTML.to_owned(),
        }
    }

    fn meta(&self, want: &Wanted) -> MetaResponse {
        let Some(s) = &self.snapshot else {
            return MetaResponse::empty(self.state);
        };
        let caption = if s.may_show(want) {
            &s.caption
        } else {
            &s.caption_covered
        };
        MetaResponse {
            state: self.state,
            caption: caption.clone(),
            generated_at: s.generated_at.as_ref().map(|(ts, _)| ts.clone()),
            object_count: s.object_count,
            cap: s.cap,
            age_seconds: self.age_seconds,
            snapshot: Some(s.id.clone()),
            parts: s.page.parts(),
            hidden_bytes: s.hidden_bytes,
            styles_dropped: s.page.styles_dropped,
            covered: s.covered,
        }
    }
}

fn load_snapshot_view(dir: &Path, now_sec: i64) -> LoadedView {
    let missing = |why| LoadedView::without_page(SnapshotState::Missing, why);
    let invalid = |why| LoadedView::without_page(SnapshotState::Invalid, why);
    let dirfd = match open_dir_no_symlinks(dir) {
        Ok(fd) => fd,
        Err("dir_missing") => return missing("dir_missing"),
        Err(why) => return invalid(why),
    };
    let (bytes, mtime_sec) = match read_file_no_follow(&dirfd, SNAPSHOT_FILE, MAX_FILE_BYTES) {
        ReadResult::Missing => return missing("snapshot_missing"),
        ReadResult::Invalid(why) => return invalid(why),
        ReadResult::Ok(b, m) => (b, m),
    };
    let file_bytes = bytes.len();
    let hash: SnapshotHash = Sha256::digest(&bytes).into();
    let snapshot = converted(dir, hash, bytes);
    let written = snapshot
        .generated_at
        .as_ref()
        .map(|(_, epoch)| *epoch)
        .filter(|epoch| *epoch <= now_sec.saturating_add(FUTURE_SKEW_SECS))
        .unwrap_or(mtime_sec);
    let age_seconds = now_sec.saturating_sub(written).max(0);
    let (state, reason) = if age_seconds > STALE_AFTER_SECS {
        (SnapshotState::Stale, "stale")
    } else {
        (SnapshotState::Ok, "ok")
    };
    LoadedView {
        state,
        reason,
        snapshot: Some(snapshot),
        age_seconds: Some(age_seconds),
        file_bytes,
    }
}

fn is_bidi_or_line_sep(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Parse an RFC3339 timestamp (`YYYY-MM-DDTHH:MM:SS(.frac)?(Z|[+-]HH:MM)`) into Unix epoch seconds.
pub fn parse_rfc3339_utc_secs(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    let parse_digits = |start: usize, len: usize| -> Option<i64> {
        let slice = b.get(start..start + len)?;
        if !slice.iter().all(|c| c.is_ascii_digit()) {
            return None;
        }
        std::str::from_utf8(slice).ok()?.parse().ok()
    };
    if b.get(4) != Some(&b'-')
        || b.get(7) != Some(&b'-')
        || !matches!(b.get(10), Some(b'T') | Some(b't'))
        || b.get(13) != Some(&b':')
        || b.get(16) != Some(&b':')
    {
        return None;
    }
    let year = parse_digits(0, 4)?;
    let month = parse_digits(5, 2)?;
    let day = parse_digits(8, 2)?;
    let hour = parse_digits(11, 2)?;
    let minute = parse_digits(14, 2)?;
    let second = parse_digits(17, 2)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }
    let max_day = days_in_month(year, month);
    if day > max_day {
        return None;
    }
    let mut idx = 19usize;
    if b.get(idx) == Some(&b'.') {
        idx += 1;
        let frac_start = idx;
        while b.get(idx).is_some_and(|c| c.is_ascii_digit()) {
            idx += 1;
        }
        if idx == frac_start || idx - frac_start > 9 {
            return None;
        }
    }
    let offset_secs = match b.get(idx) {
        Some(b'Z') | Some(b'z') if idx + 1 == b.len() => 0i64,
        Some(sign @ (b'+' | b'-')) if idx + 6 == b.len() && b.get(idx + 3) == Some(&b':') => {
            let oh = parse_digits(idx + 1, 2)?;
            let om = parse_digits(idx + 4, 2)?;
            if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
                return None;
            }
            let total = oh * 3600 + om * 60;
            if *sign == b'+' {
                total
            } else {
                -total
            }
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second - offset_secs)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// ---------------------------------------------------------------------------
// Filters for attribute values and CSS, and output escaping (used by `page`)
// ---------------------------------------------------------------------------

fn valid_lang(s: &str) -> bool {
    let t = s.trim();
    (2..=12).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
}

fn valid_class_token(tok: &str) -> bool {
    !tok.is_empty()
        && tok.len() <= MAX_CLASS_TOKEN_LEN
        && tok
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn sanitize_class_attr(val: &str) -> Option<String> {
    let mut out = Vec::new();
    for tok in val.split_ascii_whitespace() {
        if out.len() >= MAX_CLASS_TOKENS {
            break;
        }
        if valid_class_token(tok) && secrets::secret_ranges(tok).is_empty() {
            out.push(tok);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out.join(" "))
    }
}

fn valid_iso_datetime(s: &str) -> bool {
    let t = s.trim();
    let b = t.as_bytes();
    if b.len() < 10 {
        return false;
    }
    let is_digits = |start: usize, len: usize| -> bool {
        b.get(start..start + len)
            .is_some_and(|sl| sl.iter().all(|c| c.is_ascii_digit()))
    };
    if !is_digits(0, 4)
        || b.get(4) != Some(&b'-')
        || !is_digits(5, 2)
        || b.get(7) != Some(&b'-')
        || !is_digits(8, 2)
    {
        return false;
    }
    if b.len() == 10 {
        return true;
    }
    if !matches!(b.get(10), Some(b'T') | Some(b't') | Some(b' '))
        || !is_digits(11, 2)
        || b.get(13) != Some(&b':')
        || !is_digits(14, 2)
    {
        return false;
    }
    let mut idx = 16usize;
    if b.get(idx) == Some(&b':') {
        if !is_digits(idx + 1, 2) {
            return false;
        }
        idx += 3;
        if b.get(idx) == Some(&b'.') {
            idx += 1;
            let start = idx;
            while b.get(idx).is_some_and(|c| c.is_ascii_digit()) {
                idx += 1;
            }
            if idx == start || idx - start > 9 {
                return false;
            }
        }
    }
    match b.get(idx) {
        None => true,
        Some(b'Z') | Some(b'z') => idx + 1 == b.len(),
        Some(b'+' | b'-') => {
            let Some(rest) = b.get(idx + 1..) else {
                return false;
            };
            if rest.len() == 4 {
                rest.iter().all(|c| c.is_ascii_digit())
            } else if let [a, c, b':', d, e] = rest {
                a.is_ascii_digit() && c.is_ascii_digit() && d.is_ascii_digit() && e.is_ascii_digit()
            } else {
                false
            }
        }
        _ => false,
    }
}

fn escape_html_text(s: &str, out: &mut String) {
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if is_bidi_or_line_sep(ch) {
            continue;
        }
        if (ch as u32) < 0x20 && !matches!(ch, '\0' | '\t' | '\n' | '\r') {
            continue;
        }
        match ch {
            '\0' => out.push('\u{FFFD}'),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' => out.push('\n'),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn escape_html_attr(s: &str, out: &mut String) {
    for ch in s.chars() {
        if ch == '\0' || is_bidi_or_line_sep(ch) {
            continue;
        }
        if (ch as u32) < 0x20 || ch == '\x7f' {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
}

/// Strip CSS comments (`/* ... */`); returns `None` if an unclosed comment is present.
fn strip_css_comments(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes.get(i) == Some(&b'*') && bytes.get(i + 1) == Some(&b'/') {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return None;
            }
            out.push(' ');
        } else {
            let ch = raw.get(i..)?.chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Some(out)
}

/// Validate and sanitize a single `<style>` block. Returns `None` if anything disallowed appears.
fn sanitize_style_block(raw: &str) -> Option<String> {
    if raw.len() > MAX_STYLE_BYTES {
        return None;
    }
    if raw
        .bytes()
        .any(|b| b == 0 || (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r')) || b == 0x7f)
    {
        return None;
    }
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let stripped = strip_css_comments(&normalized)?;
    if stripped.len() > MAX_STYLE_BYTES {
        return None;
    }
    if stripped.contains('\\') || stripped.contains('<') || stripped.contains("-->") {
        return None;
    }
    // Check both lowered text and whitespace-collapsed lowered text to stop `url (` or `@ import`.
    let lower = stripped.to_ascii_lowercase();
    let compact: String = lower.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    const FORBIDDEN_CSS: &[&str] = &[
        "@import",
        "@font-face",
        "@namespace",
        "@charset",
        "url(",
        "image(",
        "image-set(",
        "src(",
        "cross-fade(",
        "expression(",
        "behavior:",
        "-moz-binding",
        "javascript:",
        "vbscript:",
        "data:",
        "http://",
        "https://",
    ];
    if FORBIDDEN_CSS
        .iter()
        .any(|pat| lower.contains(pat) || compact.contains(pat))
    {
        return None;
    }
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(test)]
#[path = "novies_place_routes/tests.rs"]
mod tests;
