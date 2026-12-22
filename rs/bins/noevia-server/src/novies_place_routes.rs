//! Read-only static workspace handler for "Novie's Place" (`/app/novies-place/`).
//!
//! Serves a sanitized, sandboxed HTML snapshot and its one-line JSON caption from a local
//! read-only directory populated out-of-band by a forced-command push receiver (`tideline-ingest`).
//! Zero outbound egress, zero writes, zero service-token access.
//!
//! Security layers:
//! 1. Auth: owner browser cookie session only (`gate_embedded_blocking`, `Role::Admin`,
//!    `Credential::Session`); `GET`/`HEAD` only; strict path validation.
//! 2. Filesystem: `openat` + `O_DIRECTORY | O_NOFOLLOW` on base dir, `O_RDONLY | O_NOFOLLOW |
//!    O_NONBLOCK` on files, `fstat` regular-file and size checks on the same fd (no TOCTOU).
//! 3. Sanitization: `html5ever` allowlist DOM filter (iterative serialization, foreign-namespace
//!    and forbidden elements dropped with children, strict `<style>` block filter, forced safe
//!    document envelope) plus strict JSON/control/bidi/secret-shape checks on `meta.json`.
//! 4. Response headers: `Content-Security-Policy: sandbox; ...` directly in HTTP headers so
//!    even direct top-level navigation ("Open in a new tab") stays isolated on an opaque origin.
//!
//! Diary-taint note: intentionally NOT gated on `egress::refuse_if_tenant_tainted` because this
//! handler performs zero outbound requests and zero writes.

use crate::{identity, App};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use html5ever::interface::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{local_name, ns, parse_document, Attribute, LocalName, Namespace, QualName};
use rustix::fs::{fstat, openat, FileType, Mode, OFlags, CWD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Enable switch (`1` to enable; unset, empty, or `0` = off).
pub const ENABLE_ENV: &str = "NOEVIA_WORKSPACE_NOVIE_PLACE";
/// Absolute directory path containing `snapshot.html` and optional `meta.json` (mounted `:ro`).
pub const DIR_ENV: &str = "NOEVIA_WORKSPACE_NOVIE_PLACE_DIR";
/// Route prefix owned by this module.
pub const PREFIX: &str = "/app/novies-place";
pub const SNAPSHOT_PATH: &str = "/app/novies-place/";
pub const META_PATH: &str = "/app/novies-place/meta";
pub const WORKSPACE_ID: &str = "novies-place";

pub const SNAPSHOT_FILE: &str = "snapshot.html";
pub const META_FILE: &str = "meta.json";

/// Hard byte cap on `snapshot.html` (64 KiB; real snapshots are about 1 KB).
/// `deploy/novies-place/tideline-ingest` enforces the same number (`MAX_HTML_BYTES`).
pub const MAX_SNAPSHOT_BYTES: usize = 65_536;
/// Operator warning threshold for oversized-but-accepted snapshots (32 KiB).
pub const SOFT_SNAPSHOT_WARN_BYTES: usize = 32 * 1024;
/// Hard byte cap on total `<style>` CSS kept after stripping comments (16 KiB).
pub const MAX_STYLE_BYTES: usize = 16_384;
/// Hard byte cap on `meta.json` (4 KiB).
pub const MAX_META_BYTES: usize = 4_096;
/// Hard byte cap on `caption` in `meta.json`.
pub const MAX_CAPTION_BYTES: usize = 240;
/// Maximum age before a valid snapshot is marked `stale` (7 days).
pub const STALE_AFTER_SECS: i64 = 7 * 86_400;
/// Maximum allowed future skew for `generated_at` in `meta.json` (5 minutes).
pub const FUTURE_SKEW_SECS: i64 = 5 * 60;
/// Maximum `<` bytes accepted before HTML5 parsing (prevents O(N^2) nested-tag DoS).
const MAX_TAG_OPEN_BYTES: usize = 4_000;
/// Maximum runs of whitespace, `/` and quotes accepted before HTML5 parsing. Every attribute starts
/// after such a run, so this bounds the attributes on one tag: html5ever compares each new one with
/// all earlier ones, work the byte, tag and node caps do not bound. Also enforced by the receiver.
pub const MAX_ATTR_STARTS: usize = 6_000;
/// Maximum attributes reaching the tree, counting every re-created formatting element. html5ever
/// compares each new `<b>`, `<i>`, ... with every open one attribute by attribute: 64 KiB of them
/// took two seconds without this.
const MAX_PARSE_ATTRS: usize = 2_000;
/// Chunk size fed to `html5ever`. The node cap is checked between chunks, and one short tag can make
/// the parser re-create every open formatting element, so a small chunk bounds the overshoot.
const PARSE_CHUNK_BYTES: usize = 64;
/// Maximum DOM nodes allocated while parsing a snapshot.
const MAX_DOM_NODES: usize = 4_000;
/// Maximum element nesting depth emitted during iterative serialization.
const MAX_EMIT_DEPTH: usize = 128;
/// Maximum `title` / `aria-label` character length.
const MAX_TEXT_ATTR_CHARS: usize = 120;
/// Maximum `class` tokens on a single element.
const MAX_CLASS_TOKENS: usize = 16;
/// Maximum `class` token length.
const MAX_CLASS_TOKEN_LEN: usize = 40;
/// Maximum `object_count` / `cap` values accepted from `meta.json`.
const MAX_META_COUNT: u64 = 1_000;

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
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMeta {
    #[serde(default)]
    generated_at: Option<String>,
    #[serde(default)]
    caption: Option<String>,
    #[serde(default)]
    object_count: Option<u64>,
    #[serde(default)]
    cap: Option<u64>,
}

type SnapshotHash = [u8; 32];

struct CachedSnapshot {
    hash: SnapshotHash,
    sanitized_html: Arc<Vec<u8>>,
    valid: bool,
    reason: &'static str,
}

static SNAPSHOT_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedSnapshot>>> = OnceLock::new();
/// One cold-cache sanitize at a time: the SPA asks for the snapshot and its meta together.
static SANITIZE_LOCK: Mutex<()> = Mutex::new(());
/// Directories sanitized, one entry per real parse (tests only).
#[cfg(test)]
static SANITIZE_RUNS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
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

fn cache_get(dir: &Path, hash: SnapshotHash) -> Option<(Arc<Vec<u8>>, bool, &'static str)> {
    let map = SNAPSHOT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let guard = map.lock().ok()?;
    let entry = guard.get(dir)?;
    if entry.hash == hash {
        Some((Arc::clone(&entry.sanitized_html), entry.valid, entry.reason))
    } else {
        None
    }
}

fn cache_put(
    dir: &Path,
    hash: SnapshotHash,
    html: Arc<Vec<u8>>,
    valid: bool,
    reason: &'static str,
) {
    let map = SNAPSHOT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = match map.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.insert(
        dir.to_path_buf(),
        CachedSnapshot {
            hash,
            sanitized_html: html,
            valid,
            reason,
        },
    );
}

/// Cached sanitizer verdict for these bytes, parsing them at most once across concurrent callers.
fn sanitized_snapshot(
    dir: &Path,
    hash: SnapshotHash,
    bytes: &[u8],
) -> (Arc<Vec<u8>>, bool, &'static str) {
    if let Some(hit) = cache_get(dir, hash) {
        return hit;
    }
    let _one_at_a_time = SANITIZE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = cache_get(dir, hash) {
        return hit;
    }
    #[cfg(test)]
    SANITIZE_RUNS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(dir.to_path_buf());
    let result = match validate_and_sanitize_snapshot(bytes) {
        Ok(out) => (Arc::new(out.into_bytes()), true, "ok"),
        Err(why) => (Arc::new(INVALID_HTML.as_bytes().to_vec()), false, why),
    };
    cache_put(dir, hash, Arc::clone(&result.0), result.1, result.2);
    result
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
        SNAPSHOT_PATH => {
            let dir_owned = dir.to_path_buf();
            let now = now_secs();
            let loaded = tokio::task::spawn_blocking(move || load_snapshot_view(&dir_owned, now))
                .await
                .unwrap_or_else(|_| LoadedView::invalid("join_error"));
            log_state_change(
                dir,
                loaded.meta.state,
                loaded.reason,
                loaded.raw_snapshot_bytes,
            );
            text_response(
                StatusCode::OK,
                "text/html; charset=utf-8",
                loaded.html_bytes.as_ref().clone(),
                is_head,
                false,
                Some(loaded.meta.state),
            )
        }
        META_PATH => {
            let dir_owned = dir.to_path_buf();
            let now = now_secs();
            let loaded = tokio::task::spawn_blocking(move || load_snapshot_view(&dir_owned, now))
                .await
                .unwrap_or_else(|_| LoadedView::invalid("join_error"));
            log_state_change(
                dir,
                loaded.meta.state,
                loaded.reason,
                loaded.raw_snapshot_bytes,
            );
            let mut body = serde_json::to_vec(&loaded.meta)
                .unwrap_or_else(|_| b"{\"state\":\"invalid\"}".to_vec());
            if body.len() > MAX_META_BYTES {
                body = serde_json::to_vec(&MetaResponse::empty(SnapshotState::Invalid))
                    .unwrap_or_else(|_| b"{\"state\":\"invalid\"}".to_vec());
            }
            text_response(
                StatusCode::OK,
                "application/json; charset=utf-8",
                body,
                is_head,
                true,
                None,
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
    let mut buf = Vec::with_capacity(cap.min(64 * 1024));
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
    html_bytes: Arc<Vec<u8>>,
    meta: MetaResponse,
    reason: &'static str,
    raw_snapshot_bytes: usize,
}

impl LoadedView {
    fn missing(reason: &'static str) -> Self {
        Self {
            html_bytes: Arc::new(EMPTY_HTML.as_bytes().to_vec()),
            meta: MetaResponse::empty(SnapshotState::Missing),
            reason,
            raw_snapshot_bytes: 0,
        }
    }

    fn invalid(reason: &'static str) -> Self {
        Self {
            html_bytes: Arc::new(INVALID_HTML.as_bytes().to_vec()),
            meta: MetaResponse::empty(SnapshotState::Invalid),
            reason,
            raw_snapshot_bytes: 0,
        }
    }
}

fn load_snapshot_view(dir: &Path, now_sec: i64) -> LoadedView {
    let dirfd = match open_dir_no_symlinks(dir) {
        Ok(fd) => fd,
        Err("dir_missing") => return LoadedView::missing("dir_missing"),
        Err(why) => return LoadedView::invalid(why),
    };

    let (snap_bytes, snap_mtime_sec) =
        match read_file_no_follow(&dirfd, SNAPSHOT_FILE, MAX_SNAPSHOT_BYTES) {
            ReadResult::Missing => return LoadedView::missing("snapshot_missing"),
            ReadResult::Invalid(why) => return LoadedView::invalid(why),
            ReadResult::Ok(b, m) => (b, m),
        };
    let raw_len = snap_bytes.len();
    if raw_len > SOFT_SNAPSHOT_WARN_BYTES {
        eprintln!("[novies-place] warning: snapshot exceeds soft threshold bytes={raw_len}");
    }

    let snap_hash: SnapshotHash = Sha256::digest(&snap_bytes).into();
    let (html_bytes, snap_valid, snap_reason) = sanitized_snapshot(dir, snap_hash, &snap_bytes);
    if !snap_valid {
        return LoadedView {
            html_bytes,
            meta: MetaResponse::empty(SnapshotState::Invalid),
            reason: snap_reason,
            raw_snapshot_bytes: raw_len,
        };
    }

    let meta_read = read_file_no_follow(&dirfd, META_FILE, MAX_META_BYTES);
    let (caption, generated_at, generated_epoch, object_count, cap) = match meta_read {
        ReadResult::Missing => (None, None, None, None, None),
        ReadResult::Invalid(why) => return LoadedView::invalid(why),
        ReadResult::Ok(meta_bytes, _) => match parse_and_validate_meta(&meta_bytes, now_sec) {
            Ok(m) => m,
            Err(why) => return LoadedView::invalid(why),
        },
    };

    let ref_epoch = generated_epoch.unwrap_or(snap_mtime_sec);
    let age_seconds = (now_sec - ref_epoch).max(0);
    let (state, reason) = if age_seconds > STALE_AFTER_SECS {
        (SnapshotState::Stale, "stale")
    } else {
        (SnapshotState::Ok, "ok")
    };

    LoadedView {
        html_bytes,
        meta: MetaResponse {
            state,
            caption,
            generated_at,
            object_count,
            cap,
            age_seconds: Some(age_seconds),
        },
        reason,
        raw_snapshot_bytes: raw_len,
    }
}

fn validate_and_sanitize_snapshot(bytes: &[u8]) -> Result<String, &'static str> {
    if bytes.is_empty() {
        return Err("empty_snapshot");
    }
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err("oversize");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "invalid_utf8")?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    if text.as_bytes().contains(&0) {
        return Err("nul_byte");
    }
    check_parse_cost(text)?;
    if contains_secret_shape(text) {
        return Err("secret_shape");
    }
    let sanitized = sanitize_html(text)?;
    if contains_secret_shape(&sanitized) {
        return Err("secret_shape");
    }
    Ok(sanitized)
}

#[allow(clippy::type_complexity)]
fn parse_and_validate_meta(
    bytes: &[u8],
    now_sec: i64,
) -> Result<
    (
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<u64>,
        Option<u64>,
    ),
    &'static str,
> {
    if bytes.is_empty() || bytes.len() > MAX_META_BYTES {
        return Err("meta_size");
    }
    if bytes.contains(&0) {
        return Err("meta_nul");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "meta_utf8")?;
    let raw: RawMeta = serde_json::from_str(text).map_err(|_| "meta_json")?;
    let caption = match raw.caption {
        None => None,
        Some(c) => {
            if c.len() > MAX_CAPTION_BYTES {
                return Err("meta_caption_len");
            }
            if has_forbidden_caption_char(&c) {
                return Err("meta_caption_ctrl");
            }
            if contains_secret_shape(&c) {
                return Err("meta_caption_secret");
            }
            let trimmed = c.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    };
    let (generated_at, generated_epoch) = match raw.generated_at {
        None => (None, None),
        Some(ts) => {
            let trimmed = ts.trim();
            if trimmed.is_empty() {
                (None, None)
            } else {
                let epoch = parse_rfc3339_utc_secs(trimmed).ok_or("meta_timestamp")?;
                if epoch > now_sec.saturating_add(FUTURE_SKEW_SECS) {
                    return Err("meta_future_timestamp");
                }
                (Some(trimmed.to_owned()), Some(epoch))
            }
        }
    };
    if let Some(n) = raw.object_count {
        if n > MAX_META_COUNT {
            return Err("meta_object_count");
        }
    }
    if let Some(c) = raw.cap {
        if c == 0 || c > MAX_META_COUNT {
            return Err("meta_cap");
        }
    }
    Ok((
        caption,
        generated_at,
        generated_epoch,
        raw.object_count,
        raw.cap,
    ))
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

pub fn has_forbidden_caption_char(s: &str) -> bool {
    s.chars()
        .any(|ch| (ch as u32) < 0x20 || ch == '\x7f' || is_bidi_or_line_sep(ch))
}

fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    haystack
        .windows(needle_lower.len())
        .any(|w| w.eq_ignore_ascii_case(needle_lower))
}

fn contains_aws_access_key(bytes: &[u8]) -> bool {
    bytes.windows(20).any(|w| {
        (w.starts_with(b"AKIA") || w.starts_with(b"ASIA"))
            && w.get(4..20).is_some_and(|rest| {
                rest.iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            })
    })
}

fn is_jwt_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn contains_jwt_shape(bytes: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 26 < bytes.len() {
        if bytes.get(i..i + 3) == Some(b"eyJ") {
            let mut j = i + 3;
            while bytes.get(j).is_some_and(|&b| is_jwt_char(b)) {
                j += 1;
            }
            if j >= i + 13 && bytes.get(j) == Some(&b'.') && bytes.get(j + 1..j + 4) == Some(b"eyJ")
            {
                let mut k = j + 4;
                while bytes.get(k).is_some_and(|&b| is_jwt_char(b)) {
                    k += 1;
                }
                if k >= j + 14 && bytes.get(k) == Some(&b'.') {
                    return true;
                }
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    false
}

/// Fail-closed check for common secret/token shapes (including Noevia `nvs_`/`nva_`, Diary
/// `ndb1.`, GitHub `ghp_`/`gho_`/`ghu_`/`ghs_`/`ghr_`/`github_pat_`, PEM private-key headers,
/// `Bearer ` (case-insensitive), `sk-`/`SK-` at token boundary, AWS `AKIA`/`ASIA`, JWTs,
/// Google `AIza`, Slack `xox*`).
///
/// Best effort only: it reads source and decoded text, not rendered pixels. A token split by empty
/// elements, zero-width or soft-hyphen characters, a non-breaking space or CSS `content` still
/// displays as a token. It catches accidental leaks, not a producer that is trying to hide one.
pub fn contains_secret_shape(s: &str) -> bool {
    const LITERALS: &[&str] = &[
        "nvs_",
        "nva_",
        "ndb1.",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AIza",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "xoxs-",
    ];
    if LITERALS.iter().any(|pat| s.contains(pat)) {
        return true;
    }
    let bytes = s.as_bytes();
    if contains_ascii_ci(bytes, b"bearer ") || contains_ascii_ci(bytes, b"-----begin") {
        return true;
    }
    for (i, win) in bytes.windows(3).enumerate() {
        if win.eq_ignore_ascii_case(b"sk-") {
            let prev = i.checked_sub(1).and_then(|idx| bytes.get(idx)).copied();
            let boundary = prev.is_none_or(|b| !b.is_ascii_alphanumeric());
            if boundary {
                return true;
            }
        }
    }
    contains_aws_access_key(bytes) || contains_jwt_shape(bytes)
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
// HTML5 allowlist sanitizer (`html5ever` 0.35, iterative serialization)
// ---------------------------------------------------------------------------

const ALLOWED_BODY_TAGS: &[&str] = &[
    "main", "header", "footer", "section", "article", "div", "span", "h1", "h2", "h3", "p", "b",
    "strong", "em", "i", "small", "time", "br", "hr", "ul", "ol", "li",
];

fn is_void_tag(tag: &str) -> bool {
    matches!(tag, "br" | "hr")
}

fn is_allowed_body_tag(tag: &str) -> bool {
    ALLOWED_BODY_TAGS.contains(&tag)
}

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
        if valid_class_token(tok) {
            out.push(tok);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out.join(" "))
    }
}

fn sanitize_plain_text_attr(val: &str, max_chars: usize) -> Option<String> {
    let mut out = String::new();
    for ch in val.chars() {
        if (ch as u32) < 0x20 || ch == '\x7f' || is_bidi_or_line_sep(ch) {
            continue;
        }
        if out.chars().count() >= max_chars {
            break;
        }
        out.push(ch);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Bounded, emit-ready form of an allowlisted attribute; `None` drops the attribute.
fn sanitize_attr_value(key: &str, val: &str) -> Option<String> {
    match key {
        "lang" => valid_lang(val).then(|| val.trim().to_owned()),
        "class" => sanitize_class_attr(val),
        "title" | "aria-label" => sanitize_plain_text_attr(val, MAX_TEXT_ATTR_CHARS),
        "datetime" => valid_iso_datetime(val).then(|| val.trim().to_owned()),
        _ => None,
    }
}

fn is_attr_boundary(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' | b'/' | b'"' | b'\''
    )
}

/// Cheap pre-parse bounds on the work `html5ever` can be made to do.
fn check_parse_cost(text: &str) -> Result<(), &'static str> {
    let bytes = text.as_bytes();
    if bytes.iter().filter(|&&b| b == b'<').count() > MAX_TAG_OPEN_BYTES {
        return Err("too_many_tags");
    }
    let mut in_run = false;
    let mut runs = 0usize;
    for &b in bytes {
        let boundary = is_attr_boundary(b);
        runs += usize::from(boundary && !in_run);
        in_run = boundary;
    }
    if runs > MAX_ATTR_STARTS {
        return Err("too_many_attributes");
    }
    Ok(())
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
    for ch in s.chars() {
        if ch == '\0' || is_bidi_or_line_sep(ch) {
            continue;
        }
        if (ch as u32) < 0x20 && !matches!(ch, '\t' | '\n' | '\r') {
            continue;
        }
        match ch {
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

const DOCUMENT_NODE_ID: usize = 0;
/// Detached scratch node: the answer when the parser asks for a node that does not exist.
const SCRATCH_NODE_ID: usize = 1;

enum NodeKind {
    Document,
    Element {
        name: QualName,
        attrs: Vec<(String, String)>,
        template_contents: Option<usize>,
    },
    Text(String),
    Other,
}

struct ArenaNode {
    kind: NodeKind,
    parent: Option<usize>,
    first_child: Option<usize>,
    last_child: Option<usize>,
    prev_sibling: Option<usize>,
    next_sibling: Option<usize>,
}

impl ArenaNode {
    fn new(kind: NodeKind) -> Self {
        Self {
            kind,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
        }
    }
}

#[derive(Debug)]
struct OwnedElemName(QualName);

impl ElemName for OwnedElemName {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.0.local // host-hygiene: allow local-hostname -- Rust field access on QualName.local
    }
}

struct SanitizerSink {
    nodes: RefCell<Vec<ArenaNode>>,
    capped: Rc<Cell<bool>>,
    attrs_seen: Cell<usize>,
}

impl SanitizerSink {
    fn new(capped: Rc<Cell<bool>>) -> Self {
        Self {
            nodes: RefCell::new(vec![
                ArenaNode::new(NodeKind::Document),
                ArenaNode::new(NodeKind::Other),
            ]),
            capped,
            attrs_seen: Cell::new(0),
        }
    }

    /// Always returns a new node. Handing the parser a shared, nameless placeholder past the cap
    /// emptied its open-element stack and made it panic; the chunk loop stops the parse instead.
    fn alloc(&self, kind: NodeKind) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        if nodes.len() >= MAX_DOM_NODES {
            self.capped.set(true);
        }
        let id = nodes.len();
        nodes.push(ArenaNode::new(kind));
        id
    }

    fn detach_node(nodes: &mut [ArenaNode], node_id: usize) {
        if node_id <= SCRATCH_NODE_ID {
            return;
        }
        let (parent, prev, next) = match nodes.get_mut(node_id) {
            Some(n) => (
                n.parent.take(),
                n.prev_sibling.take(),
                n.next_sibling.take(),
            ),
            None => return,
        };
        if let Some(p_id) = prev {
            if let Some(p) = nodes.get_mut(p_id) {
                p.next_sibling = next;
            }
        } else if let Some(par_id) = parent {
            if let Some(par) = nodes.get_mut(par_id) {
                par.first_child = next;
            }
        }
        if let Some(n_id) = next {
            if let Some(n) = nodes.get_mut(n_id) {
                n.prev_sibling = prev;
            }
        } else if let Some(par_id) = parent {
            if let Some(par) = nodes.get_mut(par_id) {
                par.last_child = prev;
            }
        }
    }

    fn insert_node_before(nodes: &mut [ArenaNode], sibling_id: usize, new_id: usize) {
        if sibling_id <= SCRATCH_NODE_ID || new_id <= SCRATCH_NODE_ID || sibling_id == new_id {
            return;
        }
        Self::detach_node(nodes, new_id);
        let (parent_id, prev_id) = match nodes.get(sibling_id) {
            Some(s) => (s.parent, s.prev_sibling),
            None => return,
        };
        if let Some(n) = nodes.get_mut(new_id) {
            n.parent = parent_id;
            n.prev_sibling = prev_id;
            n.next_sibling = Some(sibling_id);
        }
        if let Some(s) = nodes.get_mut(sibling_id) {
            s.prev_sibling = Some(new_id);
        }
        if let Some(p_id) = prev_id {
            if let Some(p) = nodes.get_mut(p_id) {
                p.next_sibling = Some(new_id);
            }
        } else if let Some(par_id) = parent_id {
            if let Some(par) = nodes.get_mut(par_id) {
                par.first_child = Some(new_id);
            }
        }
    }

    fn append_child_inner(&self, parent: usize, child: NodeOrText<usize>) {
        if self.capped.get() || parent == SCRATCH_NODE_ID {
            return;
        }
        match child {
            NodeOrText::AppendText(text) => {
                let mut nodes = self.nodes.borrow_mut();
                let last = nodes.get(parent).and_then(|n| n.last_child);
                if let Some(last_id) = last {
                    if let Some(ArenaNode {
                        kind: NodeKind::Text(existing),
                        ..
                    }) = nodes.get_mut(last_id)
                    {
                        if existing.len().saturating_add(text.len()) <= MAX_SNAPSHOT_BYTES {
                            existing.push_str(&text);
                        }
                        return;
                    }
                }
                if nodes.len() >= MAX_DOM_NODES {
                    self.capped.set(true);
                    return;
                }
                let text_id = nodes.len();
                nodes.push(ArenaNode::new(NodeKind::Text(text.to_string())));
                Self::attach_tail(&mut nodes, parent, text_id);
            }
            NodeOrText::AppendNode(child_id) => {
                if child_id <= SCRATCH_NODE_ID || child_id == parent {
                    return;
                }
                let mut nodes = self.nodes.borrow_mut();
                Self::detach_node(&mut nodes, child_id);
                Self::attach_tail(&mut nodes, parent, child_id);
            }
        }
    }

    fn attach_tail(nodes: &mut [ArenaNode], parent: usize, child_id: usize) {
        let old_last = nodes.get(parent).and_then(|p| p.last_child);
        if let Some(c) = nodes.get_mut(child_id) {
            c.parent = Some(parent);
            c.prev_sibling = old_last;
            c.next_sibling = None;
        }
        if let Some(ol) = old_last {
            if let Some(n) = nodes.get_mut(ol) {
                n.next_sibling = Some(child_id);
            }
        } else if let Some(p) = nodes.get_mut(parent) {
            p.first_child = Some(child_id);
        }
        if let Some(p) = nodes.get_mut(parent) {
            p.last_child = Some(child_id);
        }
    }
}

impl TreeSink for SanitizerSink {
    type Handle = usize;
    type Output = Vec<ArenaNode>;
    type ElemName<'a> = OwnedElemName;

    fn finish(self) -> Self::Output {
        self.nodes.into_inner()
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        DOCUMENT_NODE_ID
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        let nodes = self.nodes.borrow();
        if let Some(ArenaNode {
            kind: NodeKind::Element { name, .. },
            ..
        }) = nodes.get(*target)
        {
            return OwnedElemName(name.clone());
        }
        OwnedElemName(QualName::new(None, ns!(), local_name!("")))
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        flags: ElementFlags,
    ) -> Self::Handle {
        let seen = self.attrs_seen.get().saturating_add(attrs.len());
        self.attrs_seen.set(seen);
        if seen > MAX_PARSE_ATTRS {
            self.capped.set(true);
        }
        // Only keep attributes we may emit on HTML-namespace elements, already cut to their final
        // form: the parser re-creates formatting elements thousands of times, and a copy of each
        // raw value per element cost over a gigabyte.
        let kept_attrs = if name.ns == ns!(html) {
            attrs
                .iter()
                .filter_map(|a| {
                    let key = a.name.local.as_ref();
                    sanitize_attr_value(key, &a.value).map(|v| (key.to_owned(), v))
                })
                .collect()
        } else {
            Vec::new()
        };
        let template_contents = if flags.template {
            Some(self.alloc(NodeKind::Other))
        } else {
            None
        };
        self.alloc(NodeKind::Element {
            name,
            attrs: kept_attrs,
            template_contents,
        })
    }

    fn create_comment(&self, _text: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Other)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Other)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        self.append_child_inner(*parent, child);
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        if self.capped.get() {
            return;
        }
        let has_parent = self
            .nodes
            .borrow()
            .get(*element)
            .is_some_and(|n| n.parent.is_some());
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        let nodes = self.nodes.borrow();
        if let Some(ArenaNode {
            kind:
                NodeKind::Element {
                    template_contents: Some(tc),
                    ..
                },
            ..
        }) = nodes.get(*target)
        {
            return *tc;
        }
        SCRATCH_NODE_ID
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        if self.capped.get() || *sibling == SCRATCH_NODE_ID {
            return;
        }
        match new_node {
            NodeOrText::AppendText(text) => {
                let mut nodes = self.nodes.borrow_mut();
                let prev = nodes.get(*sibling).and_then(|n| n.prev_sibling);
                if let Some(prev_id) = prev {
                    if let Some(ArenaNode {
                        kind: NodeKind::Text(existing),
                        ..
                    }) = nodes.get_mut(prev_id)
                    {
                        if existing.len().saturating_add(text.len()) <= MAX_SNAPSHOT_BYTES {
                            existing.push_str(&text);
                        }
                        return;
                    }
                }
                if nodes.len() >= MAX_DOM_NODES {
                    self.capped.set(true);
                    return;
                }
                let text_id = nodes.len();
                nodes.push(ArenaNode::new(NodeKind::Text(text.to_string())));
                Self::insert_node_before(&mut nodes, *sibling, text_id);
            }
            NodeOrText::AppendNode(child_id) => {
                let mut nodes = self.nodes.borrow_mut();
                Self::insert_node_before(&mut nodes, *sibling, child_id);
            }
        }
    }

    fn add_attrs_if_missing(&self, _target: &Self::Handle, _attrs: Vec<Attribute>) {}

    fn remove_from_parent(&self, target: &Self::Handle) {
        if self.capped.get() {
            return;
        }
        let mut nodes = self.nodes.borrow_mut();
        Self::detach_node(&mut nodes, *target);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        if self.capped.get()
            || *node == *new_parent
            || *node <= SCRATCH_NODE_ID
            || *new_parent <= SCRATCH_NODE_ID
        {
            return;
        }
        let mut nodes = self.nodes.borrow_mut();
        let (first, last) = match nodes.get_mut(*node) {
            Some(n) => (n.first_child.take(), n.last_child.take()),
            None => return,
        };
        let (Some(first_id), Some(last_id)) = (first, last) else {
            return;
        };
        let mut cur = Some(first_id);
        let mut guard = 0usize;
        let limit = nodes.len();
        while let Some(cid) = cur {
            if guard >= limit {
                break;
            }
            guard += 1;
            if let Some(cn) = nodes.get_mut(cid) {
                cn.parent = Some(*new_parent);
                cur = cn.next_sibling;
            } else {
                break;
            }
        }
        let old_last = nodes.get(*new_parent).and_then(|p| p.last_child);
        if let Some(f) = nodes.get_mut(first_id) {
            f.prev_sibling = old_last;
        }
        if let Some(ol) = old_last {
            if let Some(ol_node) = nodes.get_mut(ol) {
                ol_node.next_sibling = Some(first_id);
            }
        } else if let Some(p) = nodes.get_mut(*new_parent) {
            p.first_child = Some(first_id);
        }
        if let Some(p) = nodes.get_mut(*new_parent) {
            p.last_child = Some(last_id);
        }
    }
}

fn children_of(nodes: &[ArenaNode], parent: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut cur = nodes.get(parent).and_then(|n| n.first_child);
    let mut guard = 0usize;
    while let Some(id) = cur {
        if guard >= nodes.len() {
            break;
        }
        guard += 1;
        out.push(id);
        cur = nodes.get(id).and_then(|n| n.next_sibling);
    }
    out
}

fn collect_plain_text(nodes: &[ArenaNode], root: usize, max_bytes: usize) -> String {
    let mut out = String::new();
    let mut stack = vec![root];
    let mut visited = 0usize;
    while let Some(id) = stack.pop() {
        if visited >= MAX_DOM_NODES || out.len() >= max_bytes {
            break;
        }
        visited += 1;
        let Some(node) = nodes.get(id) else {
            continue;
        };
        match &node.kind {
            NodeKind::Text(t) => {
                let remain = max_bytes.saturating_sub(out.len());
                if t.len() <= remain {
                    out.push_str(t);
                } else {
                    let mut end = remain;
                    while end > 0 && !t.is_char_boundary(end) {
                        end -= 1;
                    }
                    if let Some(slice) = t.get(..end) {
                        out.push_str(slice);
                    }
                }
            }
            NodeKind::Element { .. } => {
                for cid in children_of(nodes, id).into_iter().rev() {
                    stack.push(cid);
                }
            }
            _ => {}
        }
    }
    out
}

/// How far a parse got before the node or attribute cap stopped it.
#[derive(Debug)]
#[cfg_attr(not(test), allow(dead_code))] // read by the tests, printed by nothing else
struct ParseAbort {
    bytes_fed: usize,
    nodes: usize,
}

/// Feed `html5ever` in small chunks and stop at the first chunk that reaches a cap.
fn parse_bounded(input: &str) -> Result<Vec<ArenaNode>, ParseAbort> {
    let capped = Rc::new(Cell::new(false));
    let sink = SanitizerSink::new(Rc::clone(&capped));
    let mut parser = parse_document(sink, Default::default());
    let mut offset = 0usize;
    while offset < input.len() {
        let mut end = offset.saturating_add(PARSE_CHUNK_BYTES).min(input.len());
        while end > offset && !input.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(chunk) = input.get(offset..end) {
            parser.process(StrTendril::from_slice(chunk));
        }
        offset = end;
        if capped.get() {
            break;
        }
    }
    if capped.get() {
        return Err(ParseAbort {
            bytes_fed: offset,
            nodes: parser.tokenizer.sink.sink.nodes.borrow().len(),
        });
    }
    let nodes = parser.finish();
    if capped.get() {
        return Err(ParseAbort {
            bytes_fed: offset,
            nodes: nodes.len(),
        });
    }
    Ok(nodes)
}

/// Sanitize untrusted HTML into a safe, self-contained document wrapped in a forced envelope.
///
/// Guarantees:
/// - Parsed with Servo's WHATWG `html5ever` parser.
/// - Iterative traversal (no stack overflow on 1000+ nested tags).
/// - All non-HTML-namespace elements and forbidden elements dropped WITH children.
/// - `<style>` blocks stripped of comments and rejected on any `@import`, `@font-face`,
///   `@namespace`, `@charset`, `url(`, `expression(`, `behavior:`, `-moz-binding`, `data:`,
///   `javascript:`, `vbscript:`, `\`, `<`, or `-->`, capped at 16 KiB total.
/// - Forced `<!doctype html><html lang="..."><head><meta charset="utf-8"><meta name="referrer" content="no-referrer">...</head><body>...</body></html>`.
pub fn sanitize_html(input: &str) -> Result<String, &'static str> {
    let cleaned_input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    check_parse_cost(cleaned_input)?;
    let nodes = parse_bounded(cleaned_input).map_err(|_| "too_complex")?;

    let mut html_lang = "en".to_owned();
    let mut title_text: Option<String> = None;
    let mut style_blocks: Vec<String> = Vec::new();
    let mut total_style_bytes: usize = 0;
    let mut body_out = String::new();

    // Find <html>, <head>, and <body>.
    let html_id = children_of(&nodes, DOCUMENT_NODE_ID).into_iter().find(|&id| {
        matches!(
            nodes.get(id).map(|n| &n.kind),
            Some(NodeKind::Element { name, .. }) if name.ns == ns!(html) && name.local.as_ref() == "html"
        )
    });
    let mut head_ids = Vec::new();
    let mut body_ids = Vec::new();
    if let Some(hid) = html_id {
        if let Some(ArenaNode {
            kind: NodeKind::Element { attrs, .. },
            ..
        }) = nodes.get(hid)
        {
            if let Some((_, lang)) = attrs.iter().find(|(k, _)| k == "lang") {
                html_lang = lang.clone();
            }
        }
        for cid in children_of(&nodes, hid) {
            if let Some(ArenaNode {
                kind: NodeKind::Element { name, .. },
                ..
            }) = nodes.get(cid)
            {
                if name.ns == ns!(html) {
                    if name.local.as_ref() == "head" {
                        head_ids.push(cid);
                    } else if name.local.as_ref() == "body" {
                        body_ids.push(cid);
                    }
                }
            }
        }
    }

    for head_id in head_ids {
        for cid in children_of(&nodes, head_id) {
            let Some(ArenaNode {
                kind: NodeKind::Element { name, .. },
                ..
            }) = nodes.get(cid)
            else {
                continue;
            };
            if name.ns != ns!(html) {
                continue;
            }
            match name.local.as_ref() {
                "title" if title_text.is_none() => {
                    let raw = collect_plain_text(&nodes, cid, MAX_TEXT_ATTR_CHARS * 4);
                    title_text = sanitize_plain_text_attr(&raw, MAX_TEXT_ATTR_CHARS);
                }
                "style" => {
                    let raw = collect_plain_text(&nodes, cid, MAX_STYLE_BYTES + 1);
                    if let Some(safe_css) = sanitize_style_block(&raw) {
                        if total_style_bytes.saturating_add(safe_css.len()) < MAX_STYLE_BYTES {
                            total_style_bytes = total_style_bytes.saturating_add(safe_css.len());
                            style_blocks.push(safe_css);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Iterative body serializer: Visit(node_id, depth) or Close(tag_name).
    enum Frame<'a> {
        Visit(usize, usize),
        Close(&'a str),
    }

    let mut stack = Vec::new();
    for body_id in body_ids.into_iter().rev() {
        for cid in children_of(&nodes, body_id).into_iter().rev() {
            stack.push(Frame::Visit(cid, 0));
        }
    }

    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Close(tag) => {
                body_out.push_str("</");
                body_out.push_str(tag);
                body_out.push('>');
            }
            Frame::Visit(id, depth) => {
                let Some(node) = nodes.get(id) else {
                    continue;
                };
                match &node.kind {
                    NodeKind::Text(t) => escape_html_text(t, &mut body_out),
                    NodeKind::Element { name, attrs, .. } => {
                        if name.ns != ns!(html) {
                            continue;
                        }
                        let tag = name.local.as_ref();
                        if tag == "style" {
                            // Allow safe <style> in body as well (collected into <head>).
                            let raw = collect_plain_text(&nodes, id, MAX_STYLE_BYTES + 1);
                            if let Some(safe_css) = sanitize_style_block(&raw) {
                                if total_style_bytes.saturating_add(safe_css.len())
                                    < MAX_STYLE_BYTES
                                {
                                    total_style_bytes =
                                        total_style_bytes.saturating_add(safe_css.len());
                                    style_blocks.push(safe_css);
                                }
                            }
                            continue;
                        }
                        if !is_allowed_body_tag(tag) || depth >= MAX_EMIT_DEPTH {
                            // Drop forbidden / unknown elements WITH all children.
                            continue;
                        }
                        body_out.push('<');
                        body_out.push_str(tag);
                        for (k, v) in attrs {
                            // Values are already sanitized; `lang` belongs to <html> only and
                            // `datetime` to <time> only.
                            if k == "lang" || (k == "datetime" && tag != "time") {
                                continue;
                            }
                            body_out.push(' ');
                            body_out.push_str(k);
                            body_out.push_str("=\"");
                            escape_html_attr(v, &mut body_out);
                            body_out.push('"');
                        }
                        body_out.push('>');
                        if !is_void_tag(tag) {
                            stack.push(Frame::Close(tag));
                            for cid in children_of(&nodes, id).into_iter().rev() {
                                stack.push(Frame::Visit(cid, depth + 1));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let mut out = String::with_capacity(256 + total_style_bytes + body_out.len());
    out.push_str("<!doctype html><html lang=\"");
    escape_html_attr(&html_lang, &mut out);
    out.push_str(
        "\"><head><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><title>",
    );
    let title = title_text.as_deref().unwrap_or("Novie's Place");
    escape_html_attr(title, &mut out);
    out.push_str("</title>");
    for block in &style_blocks {
        out.push_str("<style>");
        out.push_str(block);
        out.push_str("</style>");
    }
    out.push_str("</head><body>");
    out.push_str(&body_out);
    out.push_str("</body></html>");
    Ok(out)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod tests {
    use super::*;

    fn assert_clean_output(out: &str, label: &str) {
        let lower = out.to_ascii_lowercase();
        let forbidden_substrings = [
            "<script",
            "<iframe",
            "<frame",
            "<object",
            "<embed",
            "<applet",
            "<svg",
            "<math",
            "<foreignobject",
            "<form",
            "<input",
            "<button",
            "<textarea",
            "<select",
            "<link",
            "<base",
            "<audio",
            "<video",
            "<canvas",
            "<template",
            "<portal",
            "<dialog",
            "<img",
            "<a ",
            "<a>",
            "<area",
            "<noscript",
            "<marquee",
            "<xmp",
            "<noembed",
            "<noframes",
            "url(",
            "@import",
            "@font-face",
            "@namespace",
            "@charset",
            "expression(",
            "behavior:",
            "-moz-binding",
            "javascript:",
            "vbscript:",
            "http://",
            "https://",
            "//evil",
            "srcdoc",
            "formaction",
            "onerror=",
            "onload=",
            "onclick=",
            "onmouseover=",
            "onanimationstart=",
            "onfocus=",
            "ontoggle=",
            "onpointerenter=",
            "onauxclick=",
            "onbeforeinput=",
            "oncopy=",
            "ondrag=",
            "onkeydown=",
            "onmouseenter=",
            "onpaste=",
            "onscroll=",
            "onwheel=",
            "oncontentvisibilityautostatechange=",
            "onsecuritypolicyviolation=",
            "alert(1)",
            "evil.test",
            "http-equiv",
            "set-cookie",
            "style=\"",
            "data-x=",
            "ping=",
            "xlink:",
        ];
        for needle in forbidden_substrings {
            assert!(
                !lower.contains(needle),
                "payload [{label}] leaked forbidden {needle:?} in output:\n{out}"
            );
        }
        assert!(
            out.starts_with("<!doctype html><html lang=\""),
            "payload [{label}] missing forced envelope"
        );
    }

    #[test]
    fn hostile_html_corpus_design_58_plus_extra_55() {
        // 58 payloads from the approved design + 55 additional hostile payloads = 113 total.
        let mut payloads: Vec<(&str, String)> = vec![
            // --- Design group 1: Scripts & execution (10) ---
            ("d01", "<script>alert(1)</script>".into()),
            ("d02", "<SCRIPT SRC=//evil.test/x.js></SCRIPT>".into()),
            ("d03", "<script/x>alert(1)</script>".into()),
            ("d04", "<script\0>alert(1)</script>".into()),
            ("d05", "<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\"></noscript>".into()),
            ("d06", "<template><script>alert(1)</script></template>".into()),
            ("d07", "<math><mtext><script>alert(1)</script></mtext></math>".into()),
            ("d08", "<svg><script>alert(1)</script></svg>".into()),
            ("d09", "<svg onload=alert(1)></svg>".into()),
            ("d10", "<body onload=alert(1)><p>ok</p></body>".into()),
            // --- Design group 2: Event handlers & inline JS (10) ---
            ("d11", "<div onclick=alert(1)>x</div>".into()),
            ("d12", "<div onmouseover=\"alert(1)\">x</div>".into()),
            ("d13", "<div onanimationstart=alert(1)>x</div>".into()),
            ("d14", "<div onfocus=alert(1) autofocus>x</div>".into()),
            ("d15", "<details ontoggle=alert(1) open><summary>s</summary></details>".into()),
            ("d16", "<p onerror=alert(1)>x</p>".into()),
            ("d17", "<p OnPoInTeReNtEr=alert(1)>x</p>".into()),
            ("d18", "<div/onclick=alert(1)>x</div>".into()),
            ("d19", "<div &#111;nclick=alert(1)>x</div>".into()),
            ("d20", "<style onload=alert(1)>p{color:red}</style>".into()),
            // --- Design group 3: Links & URI schemes (8) ---
            ("d21", "<a href=\"javascript:alert(1)\">click</a>".into()),
            ("d22", "<a href=\"data:text/html,<script>alert(1)</script>\">click</a>".into()),
            ("d23", "<a href=\"vbscript:alert(1)\">click</a>".into()),
            ("d24", "<a href=\"https://evil.test\">click</a>".into()),
            ("d25", "<a href=\"//evil.test\">click</a>".into()),
            ("d26", "<a ping=\"https://evil.test\">click</a>".into()),
            ("d27", "<area href=\"javascript:alert(1)\">".into()),
            ("d28", "<form action=\"https://evil.test\"><p>x</p></form>".into()),
            // --- Design group 4: Remote resources & framing (10) ---
            ("d29", "<img src=\"https://evil.test/p.png\">".into()),
            ("d30", "<img srcset=\"https://evil.test/p.png\">".into()),
            ("d31", "<link rel=\"stylesheet\" href=\"https://evil.test/x.css\">".into()),
            ("d32", "<link rel=\"preload\" as=\"script\" href=\"https://evil.test/x.js\">".into()),
            ("d33", "<iframe src=\"https://evil.test\"></iframe>".into()),
            ("d34", "<iframe srcdoc=\"<script>alert(1)</script>\"></iframe>".into()),
            ("d35", "<object data=\"https://evil.test/x\"></object>".into()),
            ("d36", "<embed src=\"https://evil.test/x\">".into()),
            ("d37", "<video poster=\"https://evil.test/x\"></video>".into()),
            ("d38", "<audio src=\"https://evil.test/x\"></audio>".into()),
            // --- Design group 5: Navigation, meta & forms (6) ---
            ("d39", "<base href=\"https://evil.test/\">".into()),
            ("d40", "<meta http-equiv=\"refresh\" content=\"0;url=https://evil.test\">".into()),
            ("d41", "<meta http-equiv=\"set-cookie\" content=\"a=b\">".into()),
            ("d42", "<meta http-equiv=\"content-security-policy\" content=\"default-src *\">".into()),
            ("d43", "<input formaction=\"https://evil.test\">".into()),
            ("d44", "<button form=\"x\">go</button>".into()),
            // --- Design group 6: CSS injection & exfiltration (8) ---
            ("d45", "<style>@import \"https://evil.test/x.css\";</style>".into()),
            ("d46", "<style>@import url(//evil.test);</style>".into()),
            ("d47", "<style>body{background:url(https://evil.test/p)}</style>".into()),
            ("d48", "<style>body{background:/*c*/url(https://evil.test/p)}</style>".into()),
            ("d49", "<style>body{background:\\75rl(https://evil.test/p)}</style>".into()),
            ("d50", "<style>@font-face{src:url(https://evil.test/f.woff2)}</style>".into()),
            ("d51", "<style>div{width:expression(alert(1))}</style>".into()),
            ("d52", "<style></style><script>alert(1)</script><style></style>".into()),
            // --- Design group 7: Encoding & parser edge cases (6) ---
            ("d53", "\u{FEFF}<script>alert(1)</script><p>safe</p>".into()),
            ("d54", "<scr\0ipt>alert(1)</scr\0ipt>".into()),
            ("d55", "<style>p{color:red}".into()),
            ("d56", format!("{}<p>deep</p>{}", "<div>".repeat(1000), "</div>".repeat(1000))),
            ("d57", "<title>unclosed".into()),
            ("d58", "<html><head><title>a</title></head><html><head><script>alert(1)</script></head><body><p>ok</p></body></html>".into()),
            // --- Extra 55 hostile payloads (mXSS, foreign ns, CSS tricks, events, encoding, huge attrs) ---
            ("x01", "<svg><desc><script>alert(1)</script></desc></svg>".into()),
            ("x02", "<svg><foreignObject><body onload=alert(1)><script>alert(1)</script></body></foreignObject></svg>".into()),
            ("x03", "<svg><style>a{background:url(https://evil.test)}</style></svg>".into()),
            ("x04", "<svg><animate onbegin=alert(1) attributeName=x dur=1s></animate></svg>".into()),
            ("x05", "<math><mi xlink:href=\"javascript:alert(1)\">x</mi></math>".into()),
            ("x06", "<math><mtext><table><mglyph><style><!--</style><img title=\"--&gt;&lt;img src=1 onerror=alert(1)&gt;\">".into()),
            ("x07", "<form><math><mtext></form><form><mglyph><style></math><img src=x onerror=alert(1)>".into()),
            ("x08", "<noscript><style></noscript><script>alert(1)</script>".into()),
            ("x09", "<xmp><script>alert(1)</script></xmp>".into()),
            ("x10", "<noembed><script>alert(1)</script></noembed>".into()),
            ("x11", "<noframes><script>alert(1)</script></noframes>".into()),
            ("x12", "<plaintext><script>alert(1)</script>".into()),
            ("x13", "<textarea></textarea><script>alert(1)</script>".into()),
            ("x14", "<iframe src=\"javascript:alert(1)\"></iframe>".into()),
            ("x15", "<portal src=\"https://evil.test\"></portal>".into()),
            ("x16", "<dialog open onclose=alert(1)>hi</dialog>".into()),
            ("x17", "<marquee onstart=alert(1)>hi</marquee>".into()),
            ("x18", "<canvas id=c></canvas><script>alert(1)</script>".into()),
            ("x19", "<select autofocus onfocus=alert(1)></select>".into()),
            ("x20", "<video><source src=\"https://evil.test/v.mp4\"></video>".into()),
            ("x21", "<audio><track src=\"https://evil.test/t.vtt\"></audio>".into()),
            ("x22", "<frame src=\"https://evil.test\">".into()),
            ("x23", "<frameset onload=alert(1)><frame src=\"https://evil.test\"></frameset>".into()),
            ("x24", "<applet code=\"evil.class\"></applet>".into()),
            ("x25", "<p style=\"background:url(https://evil.test)\">x</p>".into()),
            ("x26", "<div style=\"color:red\" data-x=\"evil.test\">x</div>".into()),
            ("x27", "<div onauxclick=alert(1)>x</div>".into()),
            ("x28", "<div onbeforeinput=alert(1)>x</div>".into()),
            ("x29", "<div oncopy=alert(1)>x</div>".into()),
            ("x30", "<div ondrag=alert(1)>x</div>".into()),
            ("x31", "<div onkeydown=alert(1)>x</div>".into()),
            ("x32", "<div onmouseenter=alert(1)>x</div>".into()),
            ("x33", "<div onpaste=alert(1)>x</div>".into()),
            ("x34", "<div onscroll=alert(1)>x</div>".into()),
            ("x35", "<div onwheel=alert(1)>x</div>".into()),
            ("x36", "<div oncontentvisibilityautostatechange=alert(1)>x</div>".into()),
            ("x37", "<div onsecuritypolicyviolation=alert(1)>x</div>".into()),
            ("x38", "<style>@\nimport \"https://evil.test/a.css\";</style>".into()),
            ("x39", "<style>@/*x*/import \"https://evil.test/a.css\";</style>".into()),
            ("x40", "<style>body{background:url (https://evil.test/a.png)}</style>".into()),
            ("x41", "<style>body{background:URL(https://evil.test/a.png)}</style>".into()),
            ("x42", "<style>body{background:image-set(https://evil.test/a.png 1x)}</style>".into()),
            ("x43", "<style>body{background:cross-fade(https://evil.test/a.png, white)}</style>".into()),
            ("x44", "<style>body{behavior:url(https://evil.test/x.htc)}</style>".into()),
            ("x45", "<style>body{-moz-binding:https://evil.test/x.xml}</style>".into()),
            ("x46", "<style>@namespace \"https://evil.test\";</style>".into()),
            ("x47", "<style>@charset \"utf-7\";</style>".into()),
            ("x48", "<style>body{background:data:image/svg+xml,evil}</style>".into()),
            ("x49", "<style>/* unclosed comment body{color:red}</style>".into()),
            ("x50", "<style>body{content:\"</style><script>alert(1)</script>\"}</style>".into()),
            ("x51", "<style>body{background:javascript:alert(1)}</style>".into()),
            ("x52", "<style>body{background:vbscript:alert(1)}</style>".into()),
            ("x53", format!("<p class=\"{}\">ok</p>", "a".repeat(20_000))),
            ("x54", format!("<p title=\"{}\">ok</p>", "b".repeat(20_000))),
            ("x55", "<!-- <script>alert(1)</script> --><?xml version=\"1.0\"?><p>ok</p>".into()),
        ];

        assert!(payloads.len() >= 108, "expected >= 108 hostile payloads");
        for (label, html) in payloads.drain(..) {
            let out = sanitize_html(&html).unwrap();
            assert_clean_output(&out, label);
            // Check idempotence: sanitizing twice yields identical output.
            let out2 = sanitize_html(&out).unwrap();
            assert_eq!(out, out2, "payload [{label}] sanitizer not idempotent");
        }
    }

    #[test]
    fn preserves_harmless_tideline_snapshot_and_valid_attrs() {
        let html = r#"<!doctype html>
<html lang="en-GB">
<head>
  <meta charset="utf-8">
  <title>Novie&#39;s Place</title>
  <style>
    body { margin: 0; padding: 24px; background: #f6f4ef; color: #2b2d30; font-family: Georgia, serif; }
    .shore { display: flex; gap: 12px; border-radius: 12px; box-shadow: 0 2px 8px rgba(0,0,0,0.06); }
    .obj.stone { border-left: 2px solid #8a8e91; transform: rotate(2deg); }
    @media (max-width: 600px) { body { padding: 12px; } }
  </style>
</head>
<body>
  <main class="shore" aria-label="Morning tide">
    <article class="obj stone" title="A smooth pebble">
      <h1>Quiet shore</h1>
      <time datetime="2026-12-21T12:00:00Z">Today</time>
      <p>Low tide, clear water.</p>
    </article>
  </main>
</body>
</html>"#;
        let out = sanitize_html(html).unwrap();
        assert!(out.contains("<html lang=\"en-GB\">"));
        assert!(out.contains("<meta name=\"referrer\" content=\"no-referrer\">"));
        assert!(out.contains("class=\"shore\""));
        assert!(out.contains("class=\"obj stone\""));
        assert!(out.contains("aria-label=\"Morning tide\""));
        assert!(out.contains("title=\"A smooth pebble\""));
        assert!(out.contains("datetime=\"2026-12-21T12:00:00Z\""));
        assert!(out.contains("border-radius: 12px"));
        assert!(out.contains("@media (max-width: 600px)"));
        assert_eq!(out, sanitize_html(&out).unwrap());
    }

    #[test]
    fn rejects_invalid_utf8_and_nul_and_secret_shapes() {
        assert_eq!(
            validate_and_sanitize_snapshot(&[0xff, 0xfe]),
            Err("invalid_utf8")
        );
        assert_eq!(
            validate_and_sanitize_snapshot(b"<!doctype html>\0<p>x</p>"),
            Err("nul_byte")
        );
        assert_eq!(validate_and_sanitize_snapshot(b""), Err("empty_snapshot"));
        assert_eq!(
            validate_and_sanitize_snapshot(&vec![b'a'; MAX_SNAPSHOT_BYTES + 1]),
            Err("oversize")
        );
        assert!(contains_secret_shape("token nvs_abc123"));
        assert!(contains_secret_shape("ndb1.secret"));
        assert!(contains_secret_shape("ghp_123456"));
        assert!(contains_secret_shape("github_pat_123456"));
        assert!(contains_secret_shape("-----BEGIN PRIVATE KEY-----"));
        assert!(contains_secret_shape("Bearer abc"));
        assert!(contains_secret_shape("key=sk-abc123"));
        assert!(contains_secret_shape("AIzaSyFakeKey"));
        assert!(contains_secret_shape("xoxb-123"));
        // Avoid false positives on ordinary CSS/words containing `sk-`.
        assert!(!contains_secret_shape(".task-item { mask-image: none; }"));
        assert!(!contains_secret_shape("desk-lamp by the shore"));
    }

    #[test]
    fn parse_config_defaults_off_and_rejects_bad_values() {
        assert_eq!(parse_config(None, None).unwrap(), None);
        assert_eq!(parse_config(Some(""), None).unwrap(), None);
        assert_eq!(parse_config(Some("0"), Some("relative")).unwrap(), None);
        assert!(parse_config(Some("yes"), Some("/srv/novies-place")).is_err());
        assert!(parse_config(Some("1"), None).is_err());
        assert!(parse_config(Some("1"), Some("relative/path")).is_err());
        assert!(parse_config(Some("1"), Some("/srv/../etc")).is_err());
        assert!(parse_config(Some("1"), Some("/srv/a\nb")).is_err());
        assert_eq!(
            parse_config(Some("1"), Some("/srv/novies-place")).unwrap(),
            Some(PathBuf::from("/srv/novies-place"))
        );
    }

    #[test]
    fn parse_meta_validates_fields_and_control_bidi_and_future_skew() {
        let now = 1_797_854_400; // 2026-12-21T12:00:00Z approx
        let ok_json = br#"{"generated_at":"2026-12-21T11:55:00Z","caption":"Tended - clear sky","object_count":5,"cap":60}"#;
        let parsed = parse_and_validate_meta(ok_json, now).unwrap();
        assert_eq!(parsed.0.as_deref(), Some("Tended - clear sky"));
        assert_eq!(parsed.3, Some(5));
        assert_eq!(parsed.4, Some(60));

        // Unknown key refused.
        assert!(parse_and_validate_meta(br#"{"extra":1}"#, now).is_err());
        // Control chars / bidi refused.
        assert!(parse_and_validate_meta(b"{\"caption\":\"a\\nb\"}", now).is_err());
        assert!(parse_and_validate_meta("{\"caption\":\"a\u{202E}b\"}".as_bytes(), now).is_err());
        // Secret shape refused.
        assert!(parse_and_validate_meta(br#"{"caption":"nvs_secret"}"#, now).is_err());
        // Future skew > 5 min refused.
        assert!(
            parse_and_validate_meta(br#"{"generated_at":"2030-01-01T00:00:00Z"}"#, now).is_err()
        );
        // Bounds refused.
        assert!(parse_and_validate_meta(br#"{"object_count":1001}"#, now).is_err());
        assert!(parse_and_validate_meta(br#"{"cap":0}"#, now).is_err());
    }

    #[test]
    fn rfc3339_roundtrip_and_invalid_dates() {
        assert_eq!(parse_rfc3339_utc_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_utc_secs("2024-02-29T12:00:00Z"),
            Some(1_709_208_000)
        );
        assert_eq!(parse_rfc3339_utc_secs("2025-02-29T12:00:00Z"), None);
        assert_eq!(
            parse_rfc3339_utc_secs("2026-12-21T12:00:00+02:00"),
            Some(parse_rfc3339_utc_secs("2026-12-21T10:00:00Z").unwrap())
        );
        assert_eq!(parse_rfc3339_utc_secs("not-a-date"), None);
    }

    #[test]
    fn snapshot_dir_refuses_symlinks_and_fifos_and_marks_stale() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("snap");
        std::fs::create_dir(&dir).unwrap();
        let now = now_secs();

        // Missing snapshot.
        let v = load_snapshot_view(&dir, now);
        assert_eq!(v.meta.state, SnapshotState::Missing);

        // Valid snapshot without meta.json -> falls back to mtime, state Ok.
        let html = "<!doctype html><html><body><p>Hello</p></body></html>";
        std::fs::write(dir.join("snapshot.html"), html).unwrap();
        let v = load_snapshot_view(&dir, now);
        assert_eq!(v.meta.state, SnapshotState::Ok);
        assert!(v.meta.caption.is_none());

        // Stale snapshot (10 days old via meta.json generated_at).
        let old_ts = "2020-01-01T00:00:00Z";
        std::fs::write(
            dir.join("meta.json"),
            format!("{{\"generated_at\":\"{old_ts}\",\"caption\":\"Last walk\",\"object_count\":3,\"cap\":60}}"),
        )
        .unwrap();
        let v = load_snapshot_view(&dir, now);
        assert_eq!(v.meta.state, SnapshotState::Stale);
        assert_eq!(v.meta.caption.as_deref(), Some("Last walk"));
        assert!(v.meta.age_seconds.unwrap() > STALE_AFTER_SECS);
        assert!(std::str::from_utf8(&v.html_bytes)
            .unwrap()
            .contains("<p>Hello</p>"));

        // Oversize snapshot (> 1 MiB).
        std::fs::write(
            dir.join("snapshot.html"),
            vec![b'x'; MAX_SNAPSHOT_BYTES + 1],
        )
        .unwrap();
        let v = load_snapshot_view(&dir, now);
        assert_eq!(v.meta.state, SnapshotState::Invalid);
        assert_eq!(v.reason, "oversize");

        // Symlink snapshot refused.
        let target = tmp.path().join("target.html");
        std::fs::write(&target, html).unwrap();
        std::fs::remove_file(dir.join("snapshot.html")).unwrap();
        std::os::unix::fs::symlink(&target, dir.join("snapshot.html")).unwrap();
        let v = load_snapshot_view(&dir, now);
        assert_eq!(v.meta.state, SnapshotState::Invalid);
        assert_eq!(v.reason, "symlink");

        // Symlink meta.json refused.
        std::fs::remove_file(dir.join("snapshot.html")).unwrap();
        std::fs::write(dir.join("snapshot.html"), html).unwrap();
        let target_meta = tmp.path().join("target.json");
        std::fs::write(&target_meta, "{}").unwrap();
        std::fs::remove_file(dir.join("meta.json")).unwrap();
        std::os::unix::fs::symlink(&target_meta, dir.join("meta.json")).unwrap();
        let v = load_snapshot_view(&dir, now);
        assert_eq!(v.meta.state, SnapshotState::Invalid);
        assert_eq!(v.reason, "symlink");

        // Symlink base directory refused.
        let link_dir = tmp.path().join("snap-link");
        std::os::unix::fs::symlink(&dir, &link_dir).unwrap();
        let v = load_snapshot_view(&link_dir, now);
        assert_eq!(v.meta.state, SnapshotState::Invalid);
        assert_eq!(v.reason, "dir_symlink");

        // FIFO must not hang and must be rejected as not_regular_file.
        let fifo_dir = tmp.path().join("fifo-dir");
        std::fs::create_dir(&fifo_dir).unwrap();
        let fifo_path = fifo_dir.join("snapshot.html");
        nix::unistd::mkfifo(&fifo_path, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
        let v = load_snapshot_view(&fifo_dir, now);
        assert_eq!(v.meta.state, SnapshotState::Invalid);
        assert_eq!(v.reason, "not_regular_file");
    }

    #[test]
    fn forbidden_path_bytes_detected() {
        assert!(path_has_forbidden_bytes("/app/novies-place/../secret"));
        assert!(path_has_forbidden_bytes("/app/novies-place/%2e%2e/x"));
        assert!(path_has_forbidden_bytes("/app/novies-place/%2E%2E/x"));
        assert!(path_has_forbidden_bytes("/app/novies-place/%2f"));
        assert!(path_has_forbidden_bytes("/app/novies-place/%5c"));
        assert!(path_has_forbidden_bytes("/app/novies-place/a\\b"));
        assert!(path_has_forbidden_bytes("/app/novies-place/\0"));
        assert!(!path_has_forbidden_bytes("/app/novies-place/"));
        assert!(!path_has_forbidden_bytes("/app/novies-place/meta"));
    }

    #[test]
    fn h1_tag_flood_rejected_under_100ms_and_chunk_abort() {
        let mut flood = String::with_capacity(MAX_SNAPSHOT_BYTES);
        flood.push_str("<!doctype html>");
        for _ in 0..13_000 {
            flood.push_str("<div>");
        }
        let start = std::time::Instant::now();
        let res = validate_and_sanitize_snapshot(flood.as_bytes());
        let elapsed = start.elapsed();
        assert_eq!(res, Err("too_many_tags"));
        assert!(
            elapsed.as_millis() < 100,
            "64 KiB tag flood took {}ms (expected < 100ms)",
            elapsed.as_millis()
        );

        // Within `<` cap (4000) but > MAX_DOM_NODES (4000) via interleaved text nodes.
        let mut dom_flood = String::from("<!doctype html>");
        for _ in 0..1_350 {
            dom_flood.push_str("<div>a<!--x-->");
        }
        assert_eq!(sanitize_html(&dom_flood), Err("too_complex"));
    }

    #[test]
    fn m1_split_style_cr_idempotence_and_css_image_src_blocked() {
        let cases = [
            "<style>@</style><style>import \"https://evil.test/x.css\";</style>",
            "<style>body{background:url</style><style>(https://evil.test/x.png)}</style>",
            "<style>body{background:image('https://evil.test/a.png');}</style>",
            "<style>body{background:src('https://evil.test/a.png');}</style>",
            "<style>body{--u:\"https://evil.test/b\";}</style>",
            "<p>a&#13;b</p>",
            "<style>p{color:red}&#13;div{color:blue}</style>",
        ];
        for raw in cases {
            let once = sanitize_html(raw).unwrap();
            let twice = sanitize_html(&once).unwrap();
            assert_eq!(once, twice, "idempotence failed for {raw:?}");
            assert!(
                !once.to_ascii_lowercase().contains("evil.test"),
                "leaked evil.test for {raw:?}: {once}"
            );
            assert!(!once.contains('\r'), "raw CR remained for {raw:?}");
        }
    }

    #[test]
    fn m2_entity_encoded_secrets_and_expanded_patterns_rejected() {
        // Entity-encoded secret caught on post-decode scan (also kills M26).
        assert_eq!(
            validate_and_sanitize_snapshot(b"<!doctype html><p>n&#118;s_secret123</p>"),
            Err("secret_shape")
        );
        assert_eq!(
            validate_and_sanitize_snapshot(b"<!doctype html><p>nvs_raw123</p>"),
            Err("secret_shape")
        );
        let aws_key = ["AKIA", "0123456789ABCDEF"].concat();
        let aws_temp = ["ASIA", "FEDCBA9876543210"].concat();
        let jwt = ["eyJhbGciOiJIUzI1NiJ9", "eyJzdWIiOiIxMjM0NTY3ODkwIn0", "sig"].join(".");
        for secret in [
            "nva_device123",
            "gho_123456",
            "ghu_123456",
            "ghs_123456",
            "ghr_123456",
            "bearer lower123",
            "BEARER upper123",
            "-----begin private key-----",
            "SK-UPPER123",
            aws_key.as_str(),
            aws_temp.as_str(),
            jwt.as_str(),
        ] {
            assert!(
                contains_secret_shape(secret),
                "missed secret shape {secret:?}"
            );
            let html = format!("<!doctype html><p>{secret}</p>");
            assert_eq!(
                validate_and_sanitize_snapshot(html.as_bytes()),
                Err("secret_shape"),
                "snapshot did not reject {secret:?}"
            );
        }
        assert!(!contains_secret_shape("task-list mask-image desk-lamp"));
        assert!(!contains_secret_shape("ASK-ME-ANYTHING"));
    }

    #[test]
    fn m3_cache_uses_sha256_not_inode_size_mtime() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("snap");
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("snapshot.html");
        let now = now_secs();
        let html_a = "<!doctype html><html><body><p>Alpha</p></body></html>";
        let html_b = "<!doctype html><html><body><p>Bravo</p></body></html>";
        assert_eq!(html_a.len(), html_b.len());

        std::fs::write(&path, html_a).unwrap();
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        let v1 = load_snapshot_view(&dir, now);
        assert!(std::str::from_utf8(&v1.html_bytes)
            .unwrap()
            .contains("Alpha"));

        // Overwrite in place (same inode, same size, restore identical mtime).
        {
            use std::io::{Seek, Write};
            let mut f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            f.seek(std::io::SeekFrom::Start(0)).unwrap();
            f.write_all(html_b.as_bytes()).unwrap();
            f.set_modified(mtime).unwrap();
        }
        let v2 = load_snapshot_view(&dir, now);
        let body2 = std::str::from_utf8(&v2.html_bytes).unwrap();
        assert!(
            body2.contains("Bravo") && !body2.contains("Alpha"),
            "stale cache returned: {body2}"
        );
    }

    #[test]
    fn l1_ancestor_symlink_and_l2_hardlink_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let real_parent = tmp.path().join("real_parent");
        let snap_dir = real_parent.join("snap");
        std::fs::create_dir_all(&snap_dir).unwrap();
        let html = "<!doctype html><html><body><p>Safe</p></body></html>";
        let snap_path = snap_dir.join("snapshot.html");
        std::fs::write(&snap_path, html).unwrap();
        let now = now_secs();

        // L1: symlinked ancestor directory.
        let anc_link = tmp.path().join("anc_link");
        std::os::unix::fs::symlink(&real_parent, &anc_link).unwrap();
        let v = load_snapshot_view(&anc_link.join("snap"), now);
        assert_eq!(v.meta.state, SnapshotState::Invalid);
        assert_eq!(v.reason, "dir_symlink");

        // L2: hardlinked snapshot.html (st_nlink > 1).
        let extra_link = tmp.path().join("extra_link.html");
        std::fs::hard_link(&snap_path, &extra_link).unwrap();
        let v = load_snapshot_view(&snap_dir, now);
        assert_eq!(v.meta.state, SnapshotState::Invalid);
        assert_eq!(v.reason, "hardlink");
    }

    #[test]
    fn l7_owns_strict_prefix_and_unclosed_css_comment_dropped() {
        // Kills M05_owns_loose_prefix.
        assert!(owns("/app/novies-place"));
        assert!(owns("/app/novies-place/"));
        assert!(owns("/app/novies-place/meta"));
        assert!(!owns("/app/novies-place2"));
        assert!(!owns("/app/novies-place-other/"));

        // Kills M41_css_skip_unclosed_comment.
        let out = sanitize_html("<style>p{color:red} /* unclosed</style><p>ok</p>").unwrap();
        assert!(
            !out.contains("<style"),
            "unclosed CSS comment style block was not dropped: {out}"
        );
        assert!(out.contains("<p>ok</p>"));
    }

    /// `head`, then `part(i)` while the next one still fits in `size` bytes and `keep` allows it.
    fn filled(head: &str, size: usize, part: impl Fn(usize) -> String, keep: usize) -> String {
        let mut out = head.to_owned();
        for i in 0..keep {
            let next = part(i);
            if out.len() + next.len() > size {
                break;
            }
            out.push_str(&next);
        }
        out
    }

    fn attribute_flood(size: usize) -> String {
        let head = "<!doctype html><html><body><div";
        let mut out = filled(head, size - 7, |i| format!(" a{i:x}"), usize::MAX);
        out.push_str(">x</div>");
        out
    }

    /// `<b>` tags sharing `shared` attributes, each with one unique one.
    fn formatting_flood(size: usize, shared: usize, tags: usize) -> String {
        let common: String = (0..shared).map(|i| format!(" a{i}")).collect();
        let head = "<!doctype html><html><body>";
        filled(head, size, |i| format!("<b{common} u{i:x}>"), tags)
    }

    fn timed_under_500ms(label: &str, html: &str) -> Result<String, &'static str> {
        let start = std::time::Instant::now();
        let res = validate_and_sanitize_snapshot(html.as_bytes());
        let ms = start.elapsed().as_millis();
        assert!(ms < 500, "{label}: {} bytes took {ms}ms", html.len());
        res
    }

    #[test]
    fn h1_attribute_and_formatting_floods_bounded_under_500ms() {
        assert_eq!(MAX_SNAPSHOT_BYTES, 64 * 1024);
        let shapes = [
            ("attributes", attribute_flood(MAX_SNAPSHOT_BYTES)),
            ("60 shared", formatting_flood(MAX_SNAPSHOT_BYTES, 60, 3_900)),
            ("4 shared", formatting_flood(MAX_SNAPSHOT_BYTES, 4, 3_900)),
        ];
        for (label, html) in &shapes {
            assert!(html.len() > MAX_SNAPSHOT_BYTES - 1_000, "{label}");
            assert_eq!(
                timed_under_500ms(label, html),
                Err("too_many_attributes"),
                "{label}"
            );
        }
        for html in [
            attribute_flood(1_000_000),
            formatting_flood(1_000_000, 60, 3_900),
        ] {
            assert_eq!(timed_under_500ms("1 MB", &html), Err("oversize"));
        }
        // The most expensive inputs that pass the pre-parse bounds: under 70 ms in release. The
        // ceiling is loose because this unoptimized build is several times slower.
        let ceiling = |label: &str, html: &str| {
            let start = std::time::Instant::now();
            let res = validate_and_sanitize_snapshot(html.as_bytes());
            let ms = start.elapsed().as_millis();
            assert!(ms < 3_000, "{label}: took {ms}ms");
            res
        };
        let one_tag = format!(
            "<!doctype html><div{}>x</div>",
            (0..5_990).map(|i| format!(" a{i:x}")).collect::<String>()
        );
        assert_eq!(ceiling("one tag", &one_tag), Err("too_complex"));
        for (shared, tags) in [(0, 1_990), (1, 1_990), (4, 1_100), (30, 180)] {
            let html = formatting_flood(MAX_SNAPSHOT_BYTES, shared, tags);
            let _ = ceiling(&format!("{shared} shared x {tags}"), &html);
        }
    }

    #[test]
    fn attribute_start_bound_is_exact_and_counts_every_separator() {
        // " /\"'\t\n\r\x0c" are one run; each ` a` after it is one more.
        for sep in [" ", "/", "\"", "'", "\t", "\n", "\r", "\x0c", " /\"'"] {
            let at = format!("x{sep}").repeat(MAX_ATTR_STARTS);
            assert_eq!(check_parse_cost(&at), Ok(()), "{sep:?}");
            let over = format!("x{sep}").repeat(MAX_ATTR_STARTS + 1);
            assert_eq!(
                check_parse_cost(&over),
                Err("too_many_attributes"),
                "{sep:?}"
            );
        }
        let over = format!("<div{}>", "/a".repeat(MAX_ATTR_STARTS + 1));
        assert_eq!(sanitize_html(&over), Err("too_many_attributes"));
    }

    #[test]
    fn parsed_attribute_budget_counts_recreated_elements() {
        let attrs = |n: usize| (0..n).map(|i| format!(" a{i}")).collect::<String>();
        let at = format!("<div{}>x</div>", attrs(MAX_PARSE_ATTRS));
        assert!(sanitize_html(&at).is_ok());
        let over = format!("<div{}>x</div>", attrs(MAX_PARSE_ATTRS + 1));
        assert_eq!(sanitize_html(&over), Err("too_complex"));
        // Six attributes in the source are re-created with every paragraph.
        let cloned = |n: usize| {
            "<p><b x=1 y=2><i x=1 y=2><em x=1 y=2>t</p>".to_owned() + &"<p>t</p>".repeat(n)
        };
        assert!(sanitize_html(&cloned(300)).is_ok());
        assert_eq!(sanitize_html(&cloned(400)), Err("too_complex"));
    }

    #[test]
    fn recreated_elements_store_only_the_bounded_attribute_value() {
        let big = "v".repeat(60_000);
        for key in ["title", "aria-label", "class", "lang", "datetime"] {
            let html = format!("<p><b {key}=\"{big}\">x</p>{}", "<p>x</p>".repeat(600));
            let nodes = parse_bounded(&html).unwrap_or_else(|abort| panic!("{key}: {abort:?}"));
            let stored: usize = nodes
                .iter()
                .map(|n| match &n.kind {
                    NodeKind::Element { attrs, .. } => attrs.iter().map(|(_, v)| v.len()).sum(),
                    _ => 0,
                })
                .sum();
            assert!(stored <= 601 * MAX_TEXT_ATTR_CHARS, "{key}: {stored}");
        }
    }

    #[test]
    fn node_cap_does_not_panic_and_stops_early() {
        // Panicked in html5ever ("no current element") when the sink answered with a placeholder.
        let review = format!(
            "<!doctype html><html><body><p><b>x</p>{}",
            "<p>x</p>".repeat(1_340)
        );
        assert_eq!(review.len(), 10_758);
        assert_eq!(
            validate_and_sanitize_snapshot(review.as_bytes()),
            Err("too_complex")
        );
        for (head, unit) in [
            ("<p><b><i><a>x</p>", "<p>x</p></a></b>"),
            ("<template><p><b>x</p>", "<p>x</p></template><template>"),
            ("<table><p><b>x</p>", "<tr><td><p>x</p></table><table>"),
            ("<svg></svg><p><nobr><b>x</p>", "<p>x<nobr></b></p>"),
        ] {
            let html = format!(
                "<!doctype html>{head}{}",
                unit.repeat(1_900 / unit.matches('<').count())
            );
            let _ = sanitize_html(&(html.clone() + &"<p>y</p>".repeat(900)));
        }
        // 1,000 open formatting elements, re-created by every following paragraph.
        let open: String = (0..1_000).map(|i| format!("<b u{i}>")).collect();
        let html = format!("<p>{open}x</p>{}", "<p>x</p>".repeat(2_000));
        let abort = parse_bounded(&html).err().expect("must hit a cap");
        assert!(abort.bytes_fed < html.len(), "{abort:?}");
        assert!(abort.nodes < 20_000, "{abort:?}");
    }

    #[test]
    fn node_cap_crossed_only_at_end_of_input_is_still_refused() {
        // Comments alone; <html>, <head> and <body> are created when the input ends.
        let html = |comments: usize| format!("<!doctype html>{}", "<!---->".repeat(comments));
        assert!(sanitize_html(&html(3_995)).is_ok());
        assert_eq!(sanitize_html(&html(3_996)), Err("too_complex"));
    }

    #[test]
    fn multibyte_text_survives_parser_chunk_boundaries() {
        for pad in 0..4 {
            let text = format!("{}{}", "a".repeat(pad), "é€😀".repeat(100));
            let out = sanitize_html(&format!("<p>{text}</p>")).unwrap();
            assert!(out.contains(&format!("<p>{text}</p>")), "pad {pad}: {out}");
        }
    }

    #[test]
    fn style_blocks_stay_separate_elements() {
        // Joined, the two halves of a split token become live CSS on the next pass.
        for html in [
            "<style>p{color:red}</style><style>div{color:blue}</style>",
            "<style>p{color:red}</style><body><style>div{color:blue}</style>",
        ] {
            let out = sanitize_html(html).unwrap();
            assert!(
                out.contains("<style>p{color:red}</style><style>div{color:blue}</style>"),
                "{out}"
            );
        }
    }

    #[test]
    fn total_css_cap_applies_across_head_and_body_blocks() {
        let block = format!("<style>{}</style>", "p{color:red}".repeat(333));
        for html in [
            block.repeat(6),
            format!("<body><p>x</p>{}", block.repeat(6)),
            format!("{}<p>x</p>{}", block.repeat(3), block.repeat(3)),
        ] {
            let out = sanitize_html(&html).unwrap();
            assert_eq!(out.matches("<style>").count(), 4, "{}", out.len());
            assert!(out.len() < MAX_STYLE_BYTES + 1_024);
        }
    }

    #[test]
    fn relative_css_image_function_is_dropped() {
        let out = sanitize_html("<style>p{background:image('a.png')}</style><p>ok</p>").unwrap();
        assert!(!out.contains("<style"), "{out}");
    }

    #[test]
    fn style_block_line_endings_are_normalised() {
        assert_eq!(
            sanitize_style_block("a{color:red}\rb{color:blue}\r\nc{top:0}").as_deref(),
            Some("a{color:red}\nb{color:blue}\nc{top:0}")
        );
    }

    #[test]
    fn secret_only_in_dropped_content_still_rejects_the_snapshot() {
        for html in [
            "<!doctype html><!-- nvs_abc123 --><p>ok</p>",
            "<!doctype html><script>var t='nvs_abc123'</script><p>ok</p>",
            "<!doctype html><p data-k=\"nvs_abc123\">ok</p>",
        ] {
            assert_eq!(
                validate_and_sanitize_snapshot(html.as_bytes()),
                Err("secret_shape"),
                "{html}"
            );
        }
    }

    #[test]
    fn element_specific_attributes_are_emitted_only_there() {
        let out = sanitize_html(
            "<div lang=fr datetime=2026-01-01 title='a&quot;<b'>x</div><time datetime=' 2026-01-01 '>y</time>",
        )
        .unwrap();
        assert!(
            out.contains(
                "<div title=\"a&quot;&lt;b\">x</div><time datetime=\"2026-01-01\">y</time>"
            ),
            "{out}"
        );
    }

    #[test]
    fn concurrent_cold_requests_sanitize_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("once");
        std::fs::create_dir(&dir).unwrap();
        let html = formatting_flood(MAX_SNAPSHOT_BYTES, 0, 1_900);
        std::fs::write(dir.join("snapshot.html"), &html).unwrap();
        let gate = std::sync::Barrier::new(8);
        let now = now_secs();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    gate.wait();
                    assert_eq!(load_snapshot_view(&dir, now).meta.state, SnapshotState::Ok);
                });
            }
        });
        let runs = SANITIZE_RUNS
            .lock()
            .unwrap()
            .iter()
            .filter(|d| **d == dir)
            .count();
        assert_eq!(runs, 1);
    }
}
