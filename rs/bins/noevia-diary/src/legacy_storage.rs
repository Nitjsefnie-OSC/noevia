//! Diary S5a/S5b (`DIARY_RUST_LEGACY_STORAGE=1`): native async-pooled local, WebDAV, and S3
//! storage backends, route handlers for non-managed tenants, and `POST /api/storage-import`.
//!
//! Switch convention (strict):
//! - unset / `""` / `"0"` => OFF (default: byte-identical to pre-S5a/S5b; non-managed tenants,
//!   `POST /api/local-exchange`, and `POST /api/storage-import` decline/proxy to Python unchanged).
//! - `"1"` => ON.
//! - any other value (including non-UTF-8 `OsStr`) => refuse startup with exit code 2 without
//!   echoing the invalid value.
//!
//! Managed tenants are never intercepted here except `POST /api/storage-import`, which answers
//! Python's exact `409` already-active / `503` backup-pending / `400` / `401` / `410` contract.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Method, Response};
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, Timelike, Utc};
use diary_answer::deadline::{Budget, AUX_STEP_DEADLINE_S};
use diary_answer::exchange::{answer_messages, Answered, Exchange, ExchangeError};
use diary_answer::model::Client;
use diary_answer::search::{IndexSearch, Shared};
use diary_core::assembler::ContextError;
use diary_core::assembler::{Assembler, Store, StoreError};
use diary_core::llm;
use diary_core::pipeline::{
    Aux, AuxBudget, AuxReply, Failed, Journal as ExchangeJournal, NativeWriteUnavailable, Pipeline,
};
use diary_core::streaming;
use diary_corpus_backend::guard::{LegacyWriteGuard, MigrationGate, MOVED_TRANSACTION};
use diary_corpus_backend::http::{HttpRequest, HttpResponse, Transport};
use diary_corpus_backend::local::LocalBackend;
use diary_corpus_backend::s3::{Hooks as S3Hooks, S3Backend, S3Config};
use diary_corpus_backend::volume::tenant_volume;
use diary_corpus_backend::webdav::{WebDavBackend, WebDavConfig};
use diary_corpus_backend::{
    CorpusBackend, Entry as BackendEntry, Error as BackendError, Put, PutOutcome,
};
use diary_corpus_write as cw;
use diary_retrieval::index::{Options as RetrievalOptions, Retriever};
use diary_retrieval::Publication;
use diary_storage_backoff::GateKind;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::corpus::{self, Layout, MonthItem};
use crate::exchange::{self, EntryTarget, Frames, Parsed, Setup, INVALID_ENTRY};
use crate::front::Front;
use crate::py;
use crate::server::{self, App, MAX_STORAGE_HEADER_LEN};
use crate::storage_gate::Gate;
use crate::workspace::{self, BLOCKED_ERROR, MAX_FILE, MAX_FILES};
use crate::write::{self, PyVal};
use crate::writes::{self, AppendReq, EditReq, ImportReq};

/// Strict switch enabling native `POST /api/local-exchange` and non-managed storage backends.
pub const SWITCH: &str = "DIARY_RUST_LEGACY_STORAGE";

/// Static error message for any invalid `DIARY_RUST_LEGACY_STORAGE` value (never echoes input).
pub const INVALID_SWITCH_MSG: &str =
    "invalid DIARY_RUST_LEGACY_STORAGE value (expected unset, empty, 0, or 1)";

const STORAGE_CREDENTIAL_REQUIRED: &str = "storage_credential_required";
const LOGIN_REJECTED_MSG: &str =
    "Storage login rejected. Check your storage credentials in Settings \u{2192} Diary & storage.";
const UPSTREAM_MSG: &str =
    "The storage server returned an error or could not be reached. Try again shortly.";
const TENANT_CACHE_CAP: usize = 128;
const TENANT_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const CONCURRENT_REMOTE_READS: usize = 6;
const DEFAULT_HTTP_TIMEOUT_S: u64 = 60;
const BODY_DEADLINE: Duration = Duration::from_secs(30);
const TOO_LARGE: &[u8] = br#"{"detail":"request body too large"}"#;
const BODY_TIMEOUT: &[u8] = br#"{"detail":"The request body did not arrive in time."}"#;
const EDIT_QUEUED: &str =
    "Correction is queued but could not be saved yet. It will retry when storage is available.";
const MALFORMED: &str = "The entry cannot be edited safely: malformed or missing block";
const MANAGED_DEBOUNCE_S: f64 = 3.0;
const IMPORT_INVALID_REQUEST: &str = "Invalid import request";
const IMPORT_ALREADY_ACTIVE: &str = "The app diary is already active. Reload to see it.";
const IMPORT_PENDING_WRITES: &str = "Finish pending diary writes before importing.";
const IMPORT_SOURCE_CHANGED: &str = "Source files changed. Review a fresh import preview.";
const IMPORT_VERIFY_CHANGED: &str =
    "Source files changed during verification. Try a fresh preview.";
const IMPORT_MISSING_OR_WRONG_IDENTITY: &str =
    "App Diary storage is missing or has the wrong identity. Restore its backup before continuing.";
const IMPORT_TENANT_MISMATCH: &str = "App Diary tenant identity mismatch.";
const IMPORT_INCOMPLETE_ACTIVATION: &str =
    "App Diary activation is incomplete. Restore or review the staged database.";
const IMPORT_ALREADY_EXISTS: &str = "App diary already exists; automatic merge is refused";

const BACKOFF_LOGIN_PREFIX: &str = "noevia:storage_backoff:login:";
const BACKOFF_THROTTLE_PREFIX: &str = "noevia:storage_backoff:throttle:";
const TRANSPORT_ERR_MARKER: &str = "noevia:storage_transport";

// ------------------------------------------------------------------------------- Strict switch

/// Strict parser for `DIARY_RUST_LEGACY_STORAGE`.
pub fn parse_switch(raw: Option<&str>) -> Result<bool, &'static str> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(INVALID_SWITCH_MSG),
    }
}

/// Strict `OsStr` parser for `DIARY_RUST_LEGACY_STORAGE`. Rejects non-UTF-8 without echoing.
pub fn parse_switch_os(raw: Option<&OsStr>) -> Result<bool, &'static str> {
    match raw {
        None => Ok(false),
        Some(v) => match v.to_str() {
            Some(s) => parse_switch(Some(s)),
            None => Err(INVALID_SWITCH_MSG),
        },
    }
}

/// Read and validate `DIARY_RUST_LEGACY_STORAGE` from the process environment.
pub fn from_env() -> Result<bool, &'static str> {
    parse_switch_os(std::env::var_os(SWITCH).as_deref())
}

// ------------------------------------------------------------------------------- Routes

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyRoute {
    Months,
    Day,
    Files,
    ReadFile,
    StorageStatus,
    ExternalSources,
    WorkspaceExport,
    PutFile,
    Directory,
    Append,
    Edit,
    ExternalImport,
    ChatCompletions,
    StorageImport,
}

impl LegacyRoute {
    pub fn reads_body(self) -> bool {
        matches!(
            self,
            Self::ReadFile
                | Self::PutFile
                | Self::Directory
                | Self::Append
                | Self::Edit
                | Self::ExternalImport
                | Self::ChatCompletions
                | Self::StorageImport
        )
    }

    pub fn is_write(self) -> bool {
        matches!(
            self,
            Self::PutFile
                | Self::Directory
                | Self::Append
                | Self::Edit
                | Self::ExternalImport
                | Self::StorageImport
        )
    }

    /// Routes whose 401 uses FastAPI's `{"detail": "unauthorized"}`.
    pub fn uses_detail_401(self) -> bool {
        matches!(
            self,
            Self::Files
                | Self::ReadFile
                | Self::StorageStatus
                | Self::WorkspaceExport
                | Self::PutFile
                | Self::Directory
                | Self::StorageImport
        )
    }
}

/// Match `(method, decoded_path)` against the S5a/S5b legacy storage & import routes.
pub fn match_route(method: &Method, path: &str) -> Option<LegacyRoute> {
    match (method.as_str(), path) {
        ("GET", "/api/months") => Some(LegacyRoute::Months),
        ("GET", "/api/day") => Some(LegacyRoute::Day),
        ("GET", "/api/files") => Some(LegacyRoute::Files),
        ("POST", "/api/file") => Some(LegacyRoute::ReadFile),
        ("GET", "/api/storage-status") => Some(LegacyRoute::StorageStatus),
        ("GET", "/api/external-sources") => Some(LegacyRoute::ExternalSources),
        ("GET", "/api/workspace-export") => Some(LegacyRoute::WorkspaceExport),
        ("PUT", "/api/file") => Some(LegacyRoute::PutFile),
        ("POST", "/api/directory") => Some(LegacyRoute::Directory),
        ("POST", "/api/entries/append") => Some(LegacyRoute::Append),
        ("POST", "/api/entries/edit") => Some(LegacyRoute::Edit),
        ("POST", "/api/external-sources/import") => Some(LegacyRoute::ExternalImport),
        ("POST", "/v1/chat/completions") => Some(LegacyRoute::ChatCompletions),
        ("POST", "/api/storage-import") => Some(LegacyRoute::StorageImport),
        _ => None,
    }
}

// ------------------------------------------------------------------------------- Pooled Gated HTTP Transport

/// Async-backed, connection-pooled, redirect-refusing, gate-checked HTTP transport for
/// `WebDavBackend` and `S3Backend`.
pub struct GatedHttpTransport {
    client: reqwest::Client,
    handle: tokio::runtime::Handle,
    origin: String,
    root_paths: Vec<String>,
    gate: Gate,
}

impl GatedHttpTransport {
    pub fn new(
        origin: String,
        root_paths: Vec<String>,
        gate: Gate,
        timeout: Duration,
        handle: tokio::runtime::Handle,
    ) -> Result<Self, BackendError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .pool_max_idle_per_host(12)
            .pool_idle_timeout(Duration::from_secs(60))
            .connect_timeout(timeout)
            .read_timeout(timeout)
            .timeout(timeout)
            .build()
            .map_err(|_| BackendError::Runtime(TRANSPORT_ERR_MARKER.into()))?;
        Ok(Self {
            client,
            handle,
            origin,
            root_paths,
            gate,
        })
    }

    fn build_url(
        &self,
        path: &str,
        query: &[(String, String)],
    ) -> Result<reqwest::Url, BackendError> {
        let mut full = format!("{}{}", self.origin, path);
        if !query.is_empty() {
            full.push('?');
            for (idx, (k, v)) in query.iter().enumerate() {
                if idx > 0 {
                    full.push('&');
                }
                full.push_str(&s3_sign::uri_encode(k));
                full.push('=');
                full.push_str(&s3_sign::uri_encode(v));
            }
        }
        reqwest::Url::parse(&full).map_err(|_| BackendError::Runtime(TRANSPORT_ERR_MARKER.into()))
    }
}

impl Transport for GatedHttpTransport {
    fn send(
        &self,
        request: &HttpRequest,
        read_limit: Option<usize>,
    ) -> Result<HttpResponse, BackendError> {
        if let Ok(Some(blocked)) = self.gate.check_blocked() {
            let prefix = match blocked.kind {
                Some(GateKind::Login) => BACKOFF_LOGIN_PREFIX,
                _ => BACKOFF_THROTTLE_PREFIX,
            };
            return Err(BackendError::Runtime(format!(
                "{prefix}{}",
                blocked.retry_after
            )));
        }
        let method = reqwest::Method::from_bytes(request.method.as_bytes())
            .map_err(|_| BackendError::Runtime(TRANSPORT_ERR_MARKER.into()))?;
        let url = self.build_url(&request.path, &request.query)?;
        let mut req_builder = self.client.request(method, url);
        for (k, v) in &request.headers {
            // Skip explicit Host so reqwest/hyper emits a single canonical Host matching the URL.
            if k.eq_ignore_ascii_case("host") {
                continue;
            }
            req_builder = req_builder.header(k.as_str(), v.as_str());
        }
        if !request.body.is_empty() {
            req_builder = req_builder.body(request.body.clone());
        }
        let max_bytes = read_limit.unwrap_or(64 * 1024 * 1024);
        let is_root = self
            .root_paths
            .iter()
            .any(|r| r.trim_end_matches('/') == request.path.trim_end_matches('/'));
        let gate = self.gate.clone();
        self.handle.block_on(async move {
            let mut resp = req_builder
                .send()
                .await
                .map_err(|_| BackendError::Runtime(TRANSPORT_ERR_MARKER.into()))?;
            let status = resp.status().as_u16();
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let _ = gate.record_status(status, retry_after.as_deref(), is_root);
            // Refuse compressed responses: reqwest has decompression disabled and we requested
            // `Accept-Encoding: identity`.
            if let Some(enc) = resp
                .headers()
                .get("content-encoding")
                .and_then(|v| v.to_str().ok())
            {
                let trimmed = enc.trim();
                if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("identity") {
                    return Err(BackendError::Runtime(TRANSPORT_ERR_MARKER.into()));
                }
            }
            let headers: Vec<(String, String)> = resp
                .headers()
                .iter()
                .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
                .collect();
            let mut body = Vec::new();
            let cap = max_bytes.saturating_add(1);
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|_| BackendError::Runtime(TRANSPORT_ERR_MARKER.into()))?
            {
                let remaining = cap.saturating_sub(body.len());
                if remaining == 0 {
                    break;
                }
                let take = chunk.len().min(remaining);
                if let Some(slice) = chunk.get(..take) {
                    body.extend_from_slice(slice);
                }
                if body.len() >= cap {
                    break;
                }
            }
            Ok(HttpResponse {
                status,
                headers,
                body,
            })
        })
    }
}

// ------------------------------------------------------------------------------- Storage failure mapping

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageFailure {
    LoginRejected,
    Throttled(u64),
    Upstream,
    Unavailable(String),
}

impl StorageFailure {
    pub fn into_response(self) -> Response<Body> {
        match self {
            Self::LoginRejected => server::json_response(
                424,
                &json!({
                    "detail": LOGIN_REJECTED_MSG,
                    "code": "storageLoginRejected",
                }),
            ),
            Self::Throttled(seconds) => {
                let msg = format!(
                    "Storage is busy and asked us to slow down. Try again in about {seconds} seconds."
                );
                let mut resp = server::json_response(
                    503,
                    &json!({
                        "detail": msg,
                        "code": "storageThrottled",
                        "retryAfter": seconds,
                    }),
                );
                if let Ok(val) = HeaderValue::from_str(&seconds.to_string()) {
                    resp.headers_mut().insert("retry-after", val);
                }
                resp
            }
            Self::Upstream => server::json_response(
                502,
                &json!({
                    "detail": UPSTREAM_MSG,
                    "code": "storageUpstream",
                }),
            ),
            Self::Unavailable(msg) => server::detail(503, &msg),
        }
    }
}

pub fn classify_backend_error(err: &BackendError, gate: Option<&Gate>) -> Option<StorageFailure> {
    match err {
        BackendError::StorageUnavailable(msg) => Some(StorageFailure::Unavailable(msg.clone())),
        BackendError::Runtime(msg) => {
            if msg.starts_with(BACKOFF_LOGIN_PREFIX) {
                Some(StorageFailure::LoginRejected)
            } else if let Some(rest) = msg.strip_prefix(BACKOFF_THROTTLE_PREFIX) {
                Some(StorageFailure::Throttled(
                    rest.parse::<u64>().unwrap_or(60).max(1),
                ))
            } else if msg == TRANSPORT_ERR_MARKER
                || msg.contains("storage endpoint redirected")
                || msg.contains("S3 returned invalid listing pagination")
            {
                Some(StorageFailure::Upstream)
            } else {
                None
            }
        }
        BackendError::Http { status } => match *status {
            401 | 403 => Some(StorageFailure::LoginRejected),
            429 => Some(StorageFailure::Throttled(
                gate.map_or(60, |g| g.retry_after_secs(None)),
            )),
            _ => Some(StorageFailure::Upstream),
        },
        BackendError::StorageReply(_) | BackendError::Xml(_) => Some(StorageFailure::Upstream),
        _ => None,
    }
}

fn is_transient_backend_error(err: &BackendError) -> bool {
    match err {
        BackendError::StorageUnavailable(_) | BackendError::Os { .. } => true,
        BackendError::Http { status } => {
            // `corpus_store.py::is_transient_failure`: only 429 and 5xx. A per-path 401/403 is not an
            // outage (a gate-blocked login surfaces as BACKOFF_LOGIN_PREFIX below) and must not stall
            // the queue forever.
            *status == 429 || *status >= 500
        }
        BackendError::Runtime(msg) => {
            msg == TRANSPORT_ERR_MARKER
                || msg.starts_with(BACKOFF_LOGIN_PREFIX)
                || msg.starts_with(BACKOFF_THROTTLE_PREFIX)
        }
        _ => false,
    }
}

// ------------------------------------------------------------------------------- LegacyBackend + LegacyWriteGuard

/// Cross-process + re-entrant per-tenant migration lock matching `managed_storage.py::migration_lock`.
pub struct FileMigrationGate {
    tenant_root: PathBuf,
}

impl FileMigrationGate {
    pub fn new(tenant_root: PathBuf) -> Self {
        Self { tenant_root }
    }

    fn process_lock(&self) -> Arc<Mutex<()>> {
        static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
        let map = LOCKS.get_or_init(Mutex::default);
        let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(self.tenant_root.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }
}

thread_local! {
    static MIGRATION_DEPTH: RefCell<HashMap<PathBuf, usize>> = RefCell::new(HashMap::new());
}

impl MigrationGate for FileMigrationGate {
    fn locked<R>(&self, f: &mut dyn FnMut() -> Result<R, BackendError>) -> Result<R, BackendError> {
        let already =
            MIGRATION_DEPTH.with(|d| d.borrow().get(&self.tenant_root).copied().unwrap_or(0));
        if already > 0 {
            MIGRATION_DEPTH.with(|d| {
                *d.borrow_mut().entry(self.tenant_root.clone()).or_insert(0) += 1;
            });
            struct ReentrantDrop(PathBuf);
            impl Drop for ReentrantDrop {
                fn drop(&mut self) {
                    MIGRATION_DEPTH.with(|d| {
                        let mut map = d.borrow_mut();
                        if let Some(v) = map.get_mut(&self.0) {
                            *v = v.saturating_sub(1);
                            if *v == 0 {
                                map.remove(&self.0);
                            }
                        }
                    });
                }
            }
            let _dec = ReentrantDrop(self.tenant_root.clone());
            return f();
        }
        let proc_lock = self.process_lock();
        let _proc_guard = proc_lock.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(&self.tenant_root).map_err(|e| BackendError::Os {
            errno: e.raw_os_error().unwrap_or(0),
            filename: None,
            filename2: None,
        })?;
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.tenant_root.join("managed-diary.lock"))
            .map_err(|e| BackendError::Os {
                errno: e.raw_os_error().unwrap_or(0),
                filename: None,
                filename2: None,
            })?;
        lock_file.lock().map_err(|e| BackendError::Os {
            errno: e.raw_os_error().unwrap_or(0),
            filename: None,
            filename2: None,
        })?;
        MIGRATION_DEPTH.with(|d| {
            d.borrow_mut().insert(self.tenant_root.clone(), 1);
        });
        struct DepthDrop(PathBuf);
        impl Drop for DepthDrop {
            fn drop(&mut self) {
                MIGRATION_DEPTH.with(|d| {
                    d.borrow_mut().remove(&self.0);
                });
            }
        }
        let _depth = DepthDrop(self.tenant_root.clone());
        let res = f();
        drop(lock_file);
        res
    }

    fn active(&self) -> Result<bool, BackendError> {
        Ok(is_managed_tenant_root(&self.tenant_root))
    }
}

enum RawLegacyBackend {
    Local(Arc<LocalBackend>),
    WebDav {
        inner: Arc<WebDavBackend<GatedHttpTransport>>,
        gate: Gate,
    },
    S3 {
        inner: Arc<S3Backend<GatedHttpTransport>>,
        gate: Gate,
    },
}

impl RawLegacyBackend {
    fn as_corpus_backend(&self) -> &dyn CorpusBackend {
        match self {
            Self::Local(b) => b.as_ref(),
            Self::WebDav { inner, .. } => inner.as_ref(),
            Self::S3 { inner, .. } => inner.as_ref(),
        }
    }

    fn gate(&self) -> Option<&Gate> {
        match self {
            Self::Local(_) => None,
            Self::WebDav { gate, .. } | Self::S3 { gate, .. } => Some(gate),
        }
    }

    fn is_remote(&self) -> bool {
        !matches!(self, Self::Local(_))
    }
}

impl CorpusBackend for RawLegacyBackend {
    fn get(&self, path: &str) -> Result<Option<(Vec<u8>, Option<String>)>, BackendError> {
        self.as_corpus_backend().get(path)
    }

    fn get_text(&self, path: &str) -> Result<Option<(String, Option<String>)>, BackendError> {
        self.as_corpus_backend().get_text(path)
    }

    fn bounded(&self) -> bool {
        self.as_corpus_backend().bounded()
    }

    fn get_bounded(
        &self,
        path: &str,
        limit: i64,
    ) -> Result<Option<(Vec<u8>, Option<String>)>, BackendError> {
        self.as_corpus_backend().get_bounded(path, limit)
    }

    fn put(&self, path: &str, data: &[u8], put: &Put) -> Result<PutOutcome, BackendError> {
        self.as_corpus_backend().put(path, data, put)
    }

    fn can_create_directory(&self) -> bool {
        self.as_corpus_backend().can_create_directory()
    }

    fn create_directory(&self, path: &str) -> Result<(), BackendError> {
        self.as_corpus_backend().create_directory(path)
    }

    fn exists(&self, path: &str) -> Result<bool, BackendError> {
        self.as_corpus_backend().exists(path)
    }

    fn list_dir(&self, path: &str) -> Result<Vec<BackendEntry>, BackendError> {
        self.as_corpus_backend().list_dir(path)
    }

    fn close(&self) {
        self.as_corpus_backend().close();
    }
}

pub struct LegacyBackend {
    guard: LegacyWriteGuard<RawLegacyBackend, FileMigrationGate>,
}

impl LegacyBackend {
    fn guarded(raw: RawLegacyBackend, tenant_root: PathBuf) -> Self {
        Self {
            guard: LegacyWriteGuard::new(raw, FileMigrationGate::new(tenant_root)),
        }
    }

    pub fn as_corpus_backend(&self) -> &dyn CorpusBackend {
        &self.guard
    }

    pub fn gate(&self) -> Option<&Gate> {
        self.guard.backend.gate()
    }

    pub fn is_remote(&self) -> bool {
        self.guard.backend.is_remote()
    }

    pub fn reset_login_gate(&self) {
        if let Some(g) = self.gate() {
            let _ = g.reset_login();
        }
    }

    pub fn write_transaction<R>(
        &self,
        body: &mut dyn FnMut() -> Result<R, BackendError>,
    ) -> Result<R, BackendError> {
        self.guard.write_transaction(body)
    }

    pub fn migration_locked<R>(
        &self,
        mut f: impl FnMut() -> Result<R, BackendError>,
    ) -> Result<R, BackendError> {
        self.guard.managed.locked(&mut f)
    }

    pub fn managed_active(&self) -> Result<bool, BackendError> {
        self.guard.managed.active()
    }

    pub fn get_text(&self, path: &str) -> Result<Option<(String, Option<String>)>, BackendError> {
        self.guard.get_text(path)
    }

    pub fn put(&self, path: &str, data: &[u8], put: &Put) -> Result<PutOutcome, BackendError> {
        self.guard.put(path, data, put)
    }

    pub fn list_dir(&self, path: &str) -> Result<Vec<BackendEntry>, BackendError> {
        self.guard.list_dir(path)
    }

    pub fn can_create_directory(&self) -> bool {
        self.guard.can_create_directory()
    }

    pub fn create_directory(&self, path: &str) -> Result<(), BackendError> {
        self.guard.create_directory(path)
    }

    pub fn close(&self) {
        self.guard.close();
    }

    pub fn classify(&self, err: &BackendError) -> Option<StorageFailure> {
        classify_backend_error(err, self.gate())
    }
}

fn origin_of_webdav(base_url: &str) -> Result<(String, String), BackendError> {
    let parsed = reqwest::Url::parse(base_url)
        .map_err(|_| BackendError::Value("WebDAV base_url is not a valid URL".into()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(BackendError::Value(
            "WebDAV base_url must use http or https".into(),
        ));
    }
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| BackendError::Value("WebDAV base_url has no host".into()))?;
    let origin = match parsed.port() {
        Some(p) => format!("{}://{host}:{p}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    };
    let root_path = format!("{}/", parsed.path().trim_end_matches('/'));
    Ok((origin, root_path))
}

fn build_webdav_backend(
    gates_db: PathBuf,
    base_url: &str,
    username: &str,
    password: &str,
    timeout: Duration,
    handle: tokio::runtime::Handle,
) -> Result<RawLegacyBackend, BackendError> {
    let (origin, root_path) = origin_of_webdav(base_url)?;
    let gate = Gate::for_parts(gates_db, &["webdav", base_url, username, password]);
    let transport =
        GatedHttpTransport::new(origin, vec![root_path], gate.clone(), timeout, handle)?;
    let cfg = WebDavConfig {
        base_url: base_url.to_owned(),
        username: username.to_owned(),
        password: password.to_owned(),
    };
    let sleep = Box::new(|secs: f64| {
        if let Ok(d) = Duration::try_from_secs_f64(secs.max(0.0)) {
            std::thread::sleep(d);
        }
    });
    let inner = WebDavBackend::new(&cfg, transport, sleep)?;
    Ok(RawLegacyBackend::WebDav {
        inner: Arc::new(inner),
        gate,
    })
}

fn build_s3_backend(
    gates_db: PathBuf,
    cfg: S3Config,
    timeout: Duration,
    handle: tokio::runtime::Handle,
) -> Result<RawLegacyBackend, BackendError> {
    let ep = diary_corpus_backend::s3::endpoint(&cfg.endpoint_url)?;
    let gate = Gate::for_parts(
        gates_db,
        &[
            "s3",
            &ep.base,
            &cfg.access_key,
            &cfg.secret_key,
            &cfg.session_token,
        ],
    );
    let transport = GatedHttpTransport::new(ep.base, Vec::new(), gate.clone(), timeout, handle)?;
    let hooks = S3Hooks {
        amz_date: Box::new(|| Utc::now().format("%Y%m%dT%H%M%SZ").to_string()),
        probe_id: Box::new(|| {
            crate::write::uuid4()
                .unwrap_or_else(|_| "00000000000040008000000000000000".into())
                .replace('-', "")
        }),
        sleep: Box::new(|secs: f64| {
            if let Ok(d) = Duration::try_from_secs_f64(secs.max(0.0)) {
                std::thread::sleep(d);
            }
        }),
    };
    let inner = S3Backend::new(&cfg, transport, hooks)?;
    Ok(RawLegacyBackend::S3 {
        inner: Arc::new(inner),
        gate,
    })
}

// ------------------------------------------------------------------------------- Legacy Layout & Journal

#[derive(Debug, Clone)]
pub struct LegacyLayout {
    pub remote_root: String,
    pub layout: Layout,
}

impl LegacyLayout {
    pub fn join(&self, parts: &[&str]) -> String {
        let mut all = Vec::with_capacity(parts.len() + 1);
        if !self.remote_root.is_empty() {
            all.push(self.remote_root.as_str());
        }
        all.extend_from_slice(parts);
        corpus::join(&all)
    }

    pub fn document_path(&self, day: NaiveDate) -> String {
        let inner = corpus::document_path(&self.layout, day);
        self.join(&[&inner])
    }

    pub fn index_path(&self) -> String {
        let inner = corpus::index_path(&self.layout);
        self.join(&[&inner])
    }
}

/// Write-ahead journal in `users/<uid>/index.db` matching Python `agent/journal.py`.
struct LegacyJournal {
    db_path: PathBuf,
}

#[derive(Debug, Clone)]
struct JournalRow {
    rowid: i64,
    id: String,
    kind: String,
    payload: Value,
    attempts: i64,
}

impl LegacyJournal {
    fn open(db_path: PathBuf) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.busy_timeout(Duration::from_secs(10))
            .map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS journal (
                 id TEXT PRIMARY KEY,
                 created_at TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 payload TEXT NOT NULL,
                 applied INTEGER NOT NULL DEFAULT 0,
                 applied_at TEXT,
                 attempts INTEGER NOT NULL DEFAULT 0,
                 last_error TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_journal_unapplied ON journal(applied, created_at);
             CREATE TABLE IF NOT EXISTS dirty_documents (
                 document TEXT PRIMARY KEY
             );",
        )
        .map_err(|e| e.to_string())?;
        Ok(Self { db_path })
    }

    fn conn(&self) -> Result<Connection, String> {
        let conn = Connection::open(&self.db_path).map_err(|e| e.to_string())?;
        conn.busy_timeout(Duration::from_secs(10))
            .map_err(|e| e.to_string())?;
        conn.execute_batch("PRAGMA synchronous=FULL;")
            .map_err(|e| e.to_string())?;
        Ok(conn)
    }

    fn mark_dirty(&self, document: &str) -> Result<(), String> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT OR IGNORE INTO dirty_documents (document) VALUES (?)",
            [document],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn clear_dirty(&self, document: &str) -> Result<(), String> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM dirty_documents WHERE document = ?", [document])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn is_dirty(&self, document: &str) -> Result<bool, String> {
        let conn = self.conn()?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM dirty_documents WHERE document = ?",
                [document],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(found.is_some())
    }

    fn enqueue(&self, kind: &str, payload: &str) -> Result<String, String> {
        let id = crate::write::uuid4().map_err(|e| e.into_message())?;
        let created = Utc::now().format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string();
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO journal (id, created_at, kind, payload, applied, attempts) VALUES (?, ?, ?, ?, 0, 0)",
            params![id, created, kind, payload],
        )
        .map_err(|e| e.to_string())?;
        Ok(id)
    }

    fn mark_applied(&self, id: &str) -> Result<(), String> {
        let now = Utc::now().format("%Y-%m-%dT%H:%M:%S%.6f+00:00").to_string();
        let conn = self.conn()?;
        conn.execute(
            "UPDATE journal SET applied = 1, applied_at = ?, last_error = NULL WHERE id = ?",
            params![now, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn dirty_documents(&self) -> Result<Vec<String>, String> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare("SELECT document FROM dirty_documents")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    fn has_exchange(&self) -> Result<bool, String> {
        let conn = self.conn()?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM journal WHERE kind = 'exchange' LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(found.is_some())
    }

    #[cfg(test)]
    fn is_applied(&self, id: &str) -> Result<bool, String> {
        let conn = self.conn()?;
        let applied: Option<i64> = conn
            .query_row("SELECT applied FROM journal WHERE id = ?", [id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(applied.unwrap_or(0) != 0)
    }

    /// Retired by [`Self::quarantine`]: `applied = 1` so replay skips it, but nothing was written
    /// (sbstndalton/noevia#3561, #2377).
    fn is_quarantined(&self, id: &str) -> Result<bool, String> {
        let conn = self.conn()?;
        let row: Option<(i64, Option<String>)> = conn
            .query_row(
                "SELECT applied, last_error FROM journal WHERE id = ?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(row.is_some_and(|(applied, err)| {
            applied != 0 && err.is_some_and(|e| e.starts_with("quarantined:"))
        }))
    }

    /// Applied for real: `applied = 1` and not set aside by a quarantine (sbstndalton/noevia#3561).
    fn is_saved(&self, id: &str) -> Result<bool, String> {
        let conn = self.conn()?;
        let row: Option<(i64, Option<String>)> = conn
            .query_row(
                "SELECT applied, last_error FROM journal WHERE id = ?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(row.is_some_and(|(applied, err)| {
            applied != 0 && !err.is_some_and(|e| e.starts_with("quarantined:"))
        }))
    }

    fn record_failure(&self, id: &str, err: &str, transient: bool) -> Result<(), String> {
        let conn = self.conn()?;
        let truncated: String = err.chars().take(500).collect();
        if transient {
            conn.execute(
                "UPDATE journal SET last_error = ? WHERE id = ?",
                params![truncated, id],
            )
            .map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "UPDATE journal SET attempts = attempts + 1, last_error = ? WHERE id = ?",
                params![truncated, id],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn quarantine(&self, id: &str, err: &str) -> Result<(), String> {
        let now = Utc::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let msg = if err.starts_with("quarantined:") {
            err.to_owned()
        } else {
            format!("quarantined: {err}")
        };
        let truncated: String = msg.chars().take(2000).collect();
        let conn = self.conn()?;
        conn.execute(
            "UPDATE journal SET applied = 1, applied_at = ?, attempts = attempts + 1, last_error = ? WHERE id = ?",
            params![now, truncated, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn pending_count(&self) -> Result<i64, String> {
        let conn = self.conn()?;
        conn.query_row("SELECT COUNT(*) FROM journal WHERE applied = 0", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())
    }

    fn pending_entries(&self) -> Result<Vec<JournalRow>, String> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT rowid, id, kind, payload, attempts FROM journal WHERE applied = 0 ORDER BY rowid ASC LIMIT 100",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let raw: String = r.get(3)?;
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    raw,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            let (rowid, id, kind, raw, attempts) = row.map_err(|e| e.to_string())?;
            let payload = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
            out.push(JournalRow {
                rowid,
                id,
                kind,
                payload,
                attempts,
            });
        }
        Ok(out)
    }

    fn unapplied_after_with_xid(
        &self,
        after_rowid: i64,
        xid: &str,
    ) -> Result<Vec<JournalRow>, String> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT rowid, id, kind, payload, attempts FROM journal WHERE applied = 0 AND rowid > ? ORDER BY rowid ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([after_rowid], |r| {
                let raw: String = r.get(3)?;
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    raw,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            let (rowid, id, kind, raw, attempts) = row.map_err(|e| e.to_string())?;
            if let Ok(payload) = serde_json::from_str::<Value>(&raw) {
                if payload.get("xid").and_then(Value::as_str) == Some(xid) {
                    out.push(JournalRow {
                        rowid,
                        id,
                        kind,
                        payload,
                        attempts,
                    });
                }
            }
        }
        Ok(out)
    }

    /// Any still-unapplied `exchange_edit` for `xid`, however deep in the queue (no `LIMIT`).
    fn has_unapplied_edit(&self, xid: &str) -> Result<bool, String> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT payload FROM journal WHERE applied = 0 AND kind = 'exchange_edit' ORDER BY rowid ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for raw in rows {
            let raw = raw.map_err(|e| e.to_string())?;
            if serde_json::from_str::<Value>(&raw)
                .ok()
                .is_some_and(|p| p.get("xid").and_then(Value::as_str) == Some(xid))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

// ------------------------------------------------------------------------------- Cached Legacy Tenant State

pub struct LegacyTenantState {
    pub uid: String,
    pub tenant_root: PathBuf,
    pub index_db_path: PathBuf,
    pub backend: Arc<LegacyBackend>,
    pub layout: LegacyLayout,
    pub settings: Map<String, Value>,
    /// Exact Python `corpus_settings(st.cfg)` map stored in `managed-diary.db` `meta.settings` on activation.
    pub activation_settings: Map<String, Value>,
    pub write_lock: Mutex<()>,
    pub recover_lock: Mutex<()>,
    pub recovered: AtomicBool,
    pub transient_until: Mutex<Option<Instant>>,
    /// Set (under `write_lock`) by `close_tenant_state`; a closed state never commits again.
    pub closed: AtomicBool,
}

/// Python `StoreClosed` message (`corpus_store.py::serialized`).
const STORE_CLOSED: &str = "store is closed";

/// Why a serialized legacy write did not run.
#[derive(Debug)]
enum TxnError {
    /// `StoreClosed`: the tenant state was evicted or deleted (a `CorpusError` in Python).
    Closed,
    /// `LegacyWriteGuard::write_transaction` refused (managed storage is active) or its lock failed.
    Guard(BackendError),
}

impl LegacyTenantState {
    /// Python `@serialized`: take `write_lock`, refuse a closed store, then run `body` inside
    /// `LegacyWriteGuard::write_transaction`, so nothing is enqueued once managed storage is active.
    fn serialized<R>(&self, body: impl FnOnce() -> R) -> Result<R, TxnError> {
        let _write = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.serialized_locked(body)
    }

    /// As `serialized`, for a caller that already holds `write_lock`.
    fn serialized_locked<R>(&self, body: impl FnOnce() -> R) -> Result<R, TxnError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(TxnError::Closed);
        }
        let mut body = Some(body);
        self.backend
            .write_transaction(&mut || match body.take() {
                Some(f) => Ok(f()),
                None => Err(BackendError::Runtime(
                    "write transaction body already ran".into(),
                )),
            })
            .map_err(TxnError::Guard)
    }
}

struct CacheEntry {
    state: Arc<LegacyTenantState>,
    last_used: Instant,
    order: u64,
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<String, CacheEntry>,
    tick: u64,
}

fn close_tenant_state(st: &LegacyTenantState) {
    let _lock = st.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    st.closed.store(true, Ordering::SeqCst);
    st.backend.close();
}

/// Bounded LRU + TTL cache of non-managed tenant states (matching Python `_tenant_states`).
#[derive(Default)]
pub struct LegacyTenantCache {
    inner: Mutex<CacheInner>,
    build_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl LegacyTenantCache {
    pub fn build_lock(&self, key: &str) -> Arc<Mutex<()>> {
        let mut locks = self.build_locks.lock().unwrap_or_else(|e| e.into_inner());
        locks
            .entry(key.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Drop build locks no caller holds whose state is no longer cached (expired, evicted, failed
    /// builds), so the map stays bounded by the cache plus in-flight builds.
    fn prune_build_locks(&self, inner: &CacheInner) {
        let mut locks = self.build_locks.lock().unwrap_or_else(|e| e.into_inner());
        locks.retain(|k, l| inner.entries.contains_key(k) || Arc::strong_count(l) > 1);
    }

    #[cfg(test)]
    fn build_lock_count(&self) -> usize {
        self.build_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn get(&self, key: &str) -> Option<Arc<LegacyTenantState>> {
        let expired = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let entry = guard.entries.get(key)?;
            if now.duration_since(entry.last_used) > TENANT_CACHE_TTL {
                let st = guard.entries.remove(key).map(|e| e.state);
                self.prune_build_locks(&guard);
                st
            } else {
                guard.tick += 1;
                let tick = guard.tick;
                let entry = guard.entries.get_mut(key)?;
                entry.last_used = now;
                entry.order = tick;
                return Some(entry.state.clone());
            }
        };
        if let Some(st) = expired {
            close_tenant_state(&st);
        }
        None
    }

    pub fn insert(
        &self,
        key: String,
        state: Arc<LegacyTenantState>,
    ) -> Vec<Arc<LegacyTenantState>> {
        let mut evicted = Vec::new();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        guard.tick += 1;
        let tick = guard.tick;
        if let Some(old) = guard.entries.insert(
            key,
            CacheEntry {
                state,
                last_used: now,
                order: tick,
            },
        ) {
            evicted.push(old.state);
        }
        let expired: Vec<String> = guard
            .entries
            .iter()
            .filter(|(_, e)| now.duration_since(e.last_used) > TENANT_CACHE_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        for k in expired {
            if let Some(old) = guard.entries.remove(&k) {
                evicted.push(old.state);
            }
        }
        while guard.entries.len() > TENANT_CACHE_CAP {
            let oldest = guard
                .entries
                .iter()
                .min_by_key(|(_, e)| e.order)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    if let Some(old) = guard.entries.remove(&k) {
                        evicted.push(old.state);
                    }
                }
                None => break,
            }
        }
        self.prune_build_locks(&guard);
        evicted
    }

    /// Close and drop all cached states for `uid` (called on tenant deletion).
    pub fn evict_tenant(&self, uid: &str) {
        let prefix = format!("{}:", uid.to_ascii_lowercase());
        let doomed: Vec<Arc<LegacyTenantState>> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .entries
                .keys()
                .filter(|k| k.starts_with(&prefix))
                .cloned()
                .collect();
            let doomed = keys
                .into_iter()
                .filter_map(|k| guard.entries.remove(&k).map(|e| e.state))
                .collect();
            self.prune_build_locks(&guard);
            doomed
        };
        for st in doomed {
            close_tenant_state(&st);
        }
    }
}

// ------------------------------------------------------------------------------- Managed detection & resolution

/// Read-only check: is `root` (`users/<uid>`) on active app-managed storage? Never creates files.
pub fn is_managed_tenant_root(root: &Path) -> bool {
    if root.join("managed-diary.active").exists() {
        return true;
    }
    let db = root.join("managed-diary.db");
    if !db.is_file() {
        return false;
    }
    let Ok(conn) = crate::managed::open_ro(&db) else {
        return false;
    };
    conn.query_row("SELECT value FROM meta WHERE key='active'", [], |r| {
        r.get::<_, String>(0)
    })
    .optional()
    .ok()
    .flatten()
    .as_deref()
        == Some("1")
}

/// Read-only check: is `uid` on active app-managed storage? Never creates files or directories.
pub fn is_managed_tenant(data_root: &Path, uid: &str) -> bool {
    is_managed_tenant_root(&data_root.join("users").join(uid))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn sorted_json_string(val: &Value) -> String {
    match val {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> =
                map.iter().map(|(k, v)| (k, canonical_sort(v))).collect();
            serde_json::to_string(&sorted).unwrap_or_default()
        }
        _ => serde_json::to_string(&canonical_sort(val)).unwrap_or_default(),
    }
}

fn canonical_sort(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for k in keys {
                if let Some(v) = map.get(k) {
                    out.insert(k.clone(), canonical_sort(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonical_sort).collect()),
        _ => val.clone(),
    }
}

/// Port of `_storage_credential(descriptor, user_id)`: returns `(credential_key, credential_missing)`.
fn storage_credential(
    app: &App,
    descriptor: Option<&Map<String, Value>>,
    user_id: &str,
) -> Result<(Option<String>, bool), Box<Response<Body>>> {
    let Some(desc) = descriptor else {
        return Ok((None, false));
    };
    let kind = desc.get("kind").and_then(Value::as_str).unwrap_or("");
    if !matches!(kind, "nextcloud" | "webdav" | "s3") || !desc.contains_key("secretRef") {
        return Ok((None, false));
    }
    let Some(ref_val) = desc.get("secretRef").and_then(Value::as_str) else {
        return Err(Box::new(server::detail(400, "invalid storage descriptor")));
    };
    let valid_ref = ref_val.is_empty()
        || (ref_val.len() == 32
            && ref_val
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    if !valid_ref {
        return Err(Box::new(server::detail(400, "invalid storage descriptor")));
    }
    let secret_val = desc.get("secret").unwrap_or(&Value::Null);
    let secret_truthy = match secret_val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    };
    let secret = match secret_val {
        Value::String(s) => s.as_str(),
        _ if secret_truthy => {
            return Err(Box::new(server::detail(400, "invalid storage descriptor")));
        }
        _ => "",
    };
    if !secret.is_empty()
        && !app.tenant_key.is_empty()
        && !tenant_assertion::secret_ref_matches(&app.tenant_key, user_id, secret, ref_val)
    {
        return Err(Box::new(server::detail(400, "invalid storage descriptor")));
    }
    let mut keyed = Map::new();
    for (k, v) in desc {
        if k != "secret" {
            keyed.insert(k.clone(), v.clone());
        }
    }
    let key_str = sorted_json_string(&Value::Object(keyed));
    Ok((Some(key_str), !ref_val.is_empty() && secret.is_empty()))
}

fn s3_region(raw: Option<&Value>) -> String {
    let text = raw.and_then(Value::as_str).unwrap_or("");
    let cleaned = py::strip(text).to_lowercase();
    let ok = (1..=32).contains(&cleaned.len())
        && cleaned
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        cleaned
    } else {
        "us-east-1".to_owned()
    }
}

struct BuiltLegacyLayout {
    layout: LegacyLayout,
    settings: Map<String, Value>,
    activation_settings: Map<String, Value>,
}

fn base_activation_settings(base: &corpus::BaseCorpus) -> Map<String, Value> {
    [
        ("monthly_prefix", &base.monthly_prefix),
        ("entry_layout", &base.entry_layout),
        ("entries_prefix", &base.entries_prefix),
        ("index_file", &base.index_file),
        ("month_file_template", &base.month_file_template),
        ("index_enabled", &base.index_enabled),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_null())
    .map(|(k, v)| (k.to_owned(), v.clone()))
    .collect()
}

fn build_legacy_layout(
    app: &App,
    remote_root: String,
    force_empty_monthly_prefix: bool,
) -> Option<BuiltLegacyLayout> {
    let mut base = app.corpus.clone();
    if force_empty_monthly_prefix {
        base.monthly_prefix = Value::String(String::new());
    }
    let empty = Map::new();
    let layout = corpus::layout_for(&base, &empty, true)?;
    let mut settings = Map::new();
    settings.insert(
        "monthly_prefix".into(),
        Value::String(layout.monthly_prefix.clone()),
    );
    settings.insert(
        "entry_layout".into(),
        Value::String(if layout.daily { "daily" } else { "monthly" }.into()),
    );
    settings.insert(
        "entries_prefix".into(),
        Value::String(layout.entries_prefix.clone()),
    );
    settings.insert(
        "index_file".into(),
        Value::String(layout.index_file.clone()),
    );
    settings.insert(
        "month_file_template".into(),
        Value::String(layout.month_file_template.clone()),
    );
    settings.insert("index_enabled".into(), Value::Bool(layout.index_enabled));
    let activation_settings = if !app.export.settings.is_empty() {
        let mut act = Map::new();
        for key in diary_corpus_backend::snapshot::SETTING_KEYS {
            if let Some(val) = app.export.settings.get(key) {
                if !val.is_null() {
                    act.insert(key.to_owned(), val.clone());
                }
            }
        }
        if force_empty_monthly_prefix {
            act.insert("monthly_prefix".into(), Value::String(String::new()));
        }
        act
    } else {
        // `diary_migration.corpus_settings(cfg)`: only the configured (non-None) raw values,
        // never the resolved layout defaults; S3 has already forced `monthly_prefix` to "".
        base_activation_settings(&base)
    };
    Some(BuiltLegacyLayout {
        layout: LegacyLayout {
            remote_root: remote_root.trim_matches('/').to_owned(),
            layout,
        },
        settings,
        activation_settings,
    })
}

enum ResolveResult {
    /// Tenant is on active managed storage -> leave to existing managed paths.
    Managed,
    /// Fresh empty account or unsupported config -> decline to Python.
    Decline,
    /// Direct HTTP response (400/401/403/410/413/428/503).
    Respond(Response<Body>),
    /// Resolved non-managed tenant state.
    Ready {
        state: Arc<LegacyTenantState>,
        descriptor: Option<Map<String, Value>>,
    },
}

/// A decline, or in standalone mode (no child to decline to) a fixed 503.
fn standalone_or_decline(app: &App) -> ResolveResult {
    if app.standalone {
        ResolveResult::Respond(crate::standalone::unserved(server::Unserved::Unavailable))
    } else {
        ResolveResult::Decline
    }
}

fn resolve_tenant(
    app: &App,
    route: LegacyRoute,
    headers: &HeaderMap,
    asserted: bool,
    recover: bool,
    handle: tokio::runtime::Handle,
) -> ResolveResult {
    let header_uid = server::header(headers, "x-cowork-user-id");
    let raw_uid = if header_uid.is_empty() {
        app.legacy_user_id.clone()
    } else {
        header_uid.clone()
    };
    if !server::is_uuid(&raw_uid) {
        return ResolveResult::Decline;
    }
    let uid = raw_uid.to_ascii_lowercase();
    if app.writers.is_fenced(&uid) && !app.writers.is_deleted_natively(&uid) {
        return ResolveResult::Decline;
    }
    // Check managed status BEFORE touching legacy paths so managed tenants remain untouched.
    if is_managed_tenant(&app.data_root, &uid) {
        return ResolveResult::Managed;
    }

    // Auth check (exact status shape per route).
    match server::check_auth(app, headers) {
        Err(()) => return ResolveResult::Respond(server::internal_error()),
        Ok(false) => {
            return ResolveResult::Respond(if route == LegacyRoute::ChatCompletions {
                server::json_response(
                    401,
                    &json!({"error": {"message": "unauthorized", "type": "auth_error"}}),
                )
            } else if route.uses_detail_401() {
                server::detail(401, "unauthorized")
            } else {
                server::error(401, "unauthorized")
            });
        }
        Ok(true) => {}
    }
    if !app.tenant_key.is_empty() && !asserted {
        return ResolveResult::Respond(server::detail(401, "tenant assertion required"));
    }
    if app.writers.is_deleted_natively(&uid) {
        return ResolveResult::Respond(server::detail(410, "tenant deleted"));
    }

    let storage_header = server::header(headers, "x-cowork-storage");
    if storage_header.len() > MAX_STORAGE_HEADER_LEN {
        return ResolveResult::Respond(server::detail(413, "X-Cowork-Storage header too large"));
    }
    let descriptor = if app.standalone {
        match crate::standalone::storage_descriptor(&storage_header) {
            Ok(d) => d,
            Err(()) => {
                return ResolveResult::Respond(server::detail(400, "invalid storage descriptor"))
            }
        }
    } else {
        match server::strict_descriptor(&storage_header) {
            Ok(d) => d,
            Err(()) => return ResolveResult::Decline,
        }
    };
    let (credential_key, credential_missing) =
        match storage_credential(app, descriptor.as_ref(), &uid) {
            Ok(v) => v,
            Err(resp) => return ResolveResult::Respond(*resp),
        };
    if server::header(headers, "x-cowork-storage-blocked") == "1" {
        return ResolveResult::Respond(server::detail(
            403,
            "The original storage endpoint is not approved. Ask an administrator to review the connection.",
        ));
    }

    let volumes_env = std::env::var("DIARY_LOCAL_VOLUMES").ok();
    let volume = match tenant_volume(volumes_env.as_deref(), &uid) {
        Ok(v) => v,
        Err(BackendError::StorageUnavailable(msg)) => {
            return ResolveResult::Respond(server::detail(503, &msg));
        }
        Err(_) => {
            return ResolveResult::Respond(server::detail(
                503,
                "Dedicated Diary storage configuration is invalid.",
            ));
        }
    };

    let storage_key = if let Some(ref vol) = volume {
        sorted_json_string(vol)
    } else if let Some(ref ck) = credential_key {
        ck.clone()
    } else {
        storage_header.clone()
    };
    let key_hash = sha256_hex(storage_key.as_bytes());
    let state_key = format!("{uid}:{}", key_hash.get(..16).unwrap_or(&key_hash));

    let legacy_owner = server::header(headers, "x-cowork-legacy-owner") == "1"
        || (!app.legacy_user_id.is_empty() && uid == app.legacy_user_id.to_ascii_lowercase());
    if legacy_owner {
        // Hand legacy-owner requests to Python so deployment-level CORPUS_BACKEND/WebDAV/config
        // and source_db -> tenant_db snapshotting run without prematurely creating index.db.
        // Standalone mode has no Python: a fixed 503 (no state is built, nothing is written).
        if app.standalone {
            return ResolveResult::Respond(crate::standalone::legacy_owner_unavailable());
        }
        return ResolveResult::Decline;
    }

    let state = if let Some(cached) = app.legacy_tenants.get(&state_key) {
        cached
    } else {
        let build_lock = app.legacy_tenants.build_lock(&state_key);
        let _build_guard = build_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = app.legacy_tenants.get(&state_key) {
            cached
        } else {
            if credential_missing && volume.is_none() {
                return ResolveResult::Respond(server::json_response(
                    428,
                    &json!({"detail": {"code": STORAGE_CREDENTIAL_REQUIRED}}),
                ));
            }
            let tenant_root = app.data_root.join("users").join(&uid);
            let tenant_db = tenant_root.join("index.db");
            let kind = descriptor
                .as_ref()
                .and_then(|d| d.get("kind"))
                .and_then(Value::as_str);

            // Fresh empty local accounts without remote storage or volume are auto-activated as
            // managed by Python: decline so Python handles initial onboarding.
            let is_remote_desc = matches!(kind, Some("nextcloud" | "webdav" | "s3"));
            let default_local_root = tenant_root.join("corpus");
            let has_local_files = default_local_root
                .read_dir()
                .ok()
                .is_some_and(|mut it| it.next().is_some());
            // Standalone: Python's rule (any non-local kind is not fresh, and is served from the
            // tenant's local corpus below); a fresh tenant here was not activated (503).
            let not_fresh_kind = if app.standalone {
                !crate::standalone::descriptor_allows_fresh(&storage_header)
            } else {
                is_remote_desc
            };
            let fresh =
                volume.is_none() && !tenant_db.exists() && !not_fresh_kind && !has_local_files;
            if fresh {
                return standalone_or_decline(app);
            }

            let gates_db = app.data_root.join("storage-gates.db");
            let timeout = Duration::from_secs(DEFAULT_HTTP_TIMEOUT_S);
            let (raw_backend, remote_root, force_empty_monthly) = if let Some(ref vol) = volume {
                let root = vol.get("root").and_then(Value::as_str).unwrap_or("");
                let prefix = vol.get("prefix").and_then(Value::as_str).unwrap_or("");
                let reader_uid = vol
                    .get("reader_uid")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let lb = match LocalBackend::open(root, Some(uid.as_str()), reader_uid) {
                    Ok(b) => b,
                    Err(BackendError::StorageUnavailable(msg)) => {
                        return ResolveResult::Respond(server::detail(503, &msg));
                    }
                    Err(_) => {
                        return ResolveResult::Respond(server::detail(
                            503,
                            "Dedicated Diary storage is unavailable; restore its configured volume.",
                        ));
                    }
                };
                (
                    RawLegacyBackend::Local(Arc::new(lb)),
                    prefix.to_owned(),
                    false,
                )
            } else if matches!(kind, Some("nextcloud" | "webdav")) {
                let desc = match descriptor.as_ref() {
                    Some(d) => d,
                    None => return ResolveResult::Decline,
                };
                let base_url = desc.get("baseUrl").and_then(Value::as_str).unwrap_or("");
                let username = desc.get("username").and_then(Value::as_str).unwrap_or("");
                let secret = desc.get("secret").and_then(Value::as_str).unwrap_or("");
                let corpus_root = desc.get("corpusRoot").and_then(Value::as_str).unwrap_or("");
                let wb = match build_webdav_backend(
                    gates_db, base_url, username, secret, timeout, handle,
                ) {
                    Ok(b) => b,
                    Err(_) => {
                        return ResolveResult::Respond(StorageFailure::Upstream.into_response())
                    }
                };
                (wb, corpus_root.to_owned(), false)
            } else if kind == Some("s3") {
                let desc = match descriptor.as_ref() {
                    Some(d) => d,
                    None => return ResolveResult::Decline,
                };
                let s3_cfg = S3Config {
                    endpoint_url: desc
                        .get("baseUrl")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    bucket: desc
                        .get("bucket")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    access_key: desc
                        .get("username")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    secret_key: desc
                        .get("secret")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    region: s3_region(desc.get("region")),
                    prefix: desc
                        .get("corpusRoot")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    session_token: String::new(),
                };
                let sb = match build_s3_backend(gates_db, s3_cfg, timeout, handle) {
                    Ok(b) => b,
                    Err(_) => {
                        return ResolveResult::Respond(StorageFailure::Upstream.into_response())
                    }
                };
                (sb, String::new(), true)
            } else {
                let lb = match LocalBackend::open(
                    default_local_root.to_string_lossy().as_ref(),
                    None,
                    None,
                ) {
                    Ok(b) => b,
                    Err(_) => return standalone_or_decline(app),
                };
                (RawLegacyBackend::Local(Arc::new(lb)), String::new(), false)
            };

            let Some(BuiltLegacyLayout {
                layout,
                settings,
                activation_settings,
            }) = build_legacy_layout(app, remote_root, force_empty_monthly)
            else {
                return if app.standalone {
                    ResolveResult::Respond(crate::standalone::unserved(server::Unserved::Settings))
                } else {
                    ResolveResult::Decline
                };
            };
            if LegacyJournal::open(tenant_db.clone()).is_err() {
                return standalone_or_decline(app);
            }
            let backend = LegacyBackend::guarded(raw_backend, tenant_root.clone());
            let state = Arc::new(LegacyTenantState {
                uid: uid.clone(),
                tenant_root,
                index_db_path: tenant_db,
                backend: Arc::new(backend),
                layout,
                settings,
                activation_settings,
                write_lock: Mutex::new(()),
                recover_lock: Mutex::new(()),
                recovered: AtomicBool::new(false),
                transient_until: Mutex::new(None),
                closed: AtomicBool::new(false),
            });
            let evicted = app.legacy_tenants.insert(state_key, state.clone());
            drop(_build_guard);
            for old in evicted {
                if !Arc::ptr_eq(&old, &state) {
                    close_tenant_state(&old);
                }
            }
            state
        }
    };

    if server::header(headers, "x-cowork-storage-retry") == "1" {
        state.backend.reset_login_gate();
    }
    if recover {
        recover_state(app, &state);
    }
    ResolveResult::Ready { state, descriptor }
}

// ------------------------------------------------------------------------------- Bounded parallel helpers

/// Run `f` over `items` with at most `max_workers` concurrent threads, preserving input order.
fn parallel_map<T, R, F>(items: Vec<T>, max_workers: usize, f: F) -> Vec<R>
where
    T: Send,
    R: Send,
    F: Fn(T) -> R + Sync,
{
    let n = items.len();
    if n == 0 {
        return Vec::new();
    }
    let workers = max_workers.clamp(1, n);
    if workers == 1 {
        return items.into_iter().map(f).collect();
    }
    let queue: Mutex<VecDeque<(usize, T)>> = Mutex::new(items.into_iter().enumerate().collect());
    let results: Mutex<Vec<Option<R>>> = Mutex::new((0..n).map(|_| None).collect());
    let f_ref = &f;
    let q_ref = &queue;
    let r_ref = &results;
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(move || loop {
                let next = {
                    let mut q = q_ref.lock().unwrap_or_else(|e| e.into_inner());
                    q.pop_front()
                };
                let Some((idx, item)) = next else {
                    break;
                };
                let val = f_ref(item);
                let mut res = r_ref.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = res.get_mut(idx) {
                    *slot = Some(val);
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .flatten()
        .collect()
}

// ------------------------------------------------------------------------------- Corpus reads

fn list_months_legacy(state: &LegacyTenantState) -> Result<Vec<MonthItem>, corpus::ListError> {
    if state.layout.layout.daily {
        return Ok(list_daily_months_parallel(&state.backend, &state.layout));
    }
    let _ = corpus::list_monthly_from_entries(std::iter::empty(), &state.layout.layout)?;
    let dir = state.layout.join(&[&state.layout.layout.monthly_prefix]);
    let Ok(entries) = state.backend.list_dir(&dir) else {
        return Ok(Vec::new());
    };
    corpus::list_monthly_from_entries(
        entries.iter().map(|e| (e.name.as_str(), e.is_dir)),
        &state.layout.layout,
    )
}

/// Parallelized `_list_daily_months`: fetches year directories concurrently (up to 6) and
/// candidate month directories concurrently (up to 6) over the keepalive HTTP pool.
pub fn list_daily_months_parallel(
    backend: &Arc<LegacyBackend>,
    layout: &LegacyLayout,
) -> Vec<MonthItem> {
    let entries_root = layout.join(&[&layout.layout.entries_prefix]);
    let Ok(years) = backend.list_dir(&entries_root) else {
        return Vec::new();
    };
    let year_dirs: Vec<(u32, String)> = years
        .into_iter()
        .filter_map(|e| {
            if !e.is_dir || e.name.len() != 4 || !e.name.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let year: u32 = e.name.parse().ok()?;
            if !(2000..=2100).contains(&year) {
                return None;
            }
            let path = if e.path.is_empty() {
                layout.join(&[&layout.layout.entries_prefix, &e.name])
            } else {
                e.path
            };
            Some((year, path))
        })
        .collect();

    let workers = if backend.is_remote() {
        CONCURRENT_REMOTE_READS
    } else {
        1
    };

    // Wave 1: list all year directories concurrently.
    let year_listings = parallel_map(year_dirs, workers, |(year, ypath)| {
        let res = backend.list_dir(&ypath);
        (year, res)
    });

    let mut month_candidates: Vec<(u32, u32, &'static str, String)> = Vec::new();
    for (year, listing) in year_listings {
        let Ok(month_entries) = listing else {
            continue;
        };
        for m_entry in month_entries {
            if !m_entry.is_dir {
                continue;
            }
            let Some(m_idx) = corpus::MONTHS.iter().position(|mn| *mn == m_entry.name) else {
                continue;
            };
            let month_num = m_idx as u32 + 1;
            let month_name = corpus::month_name(month_num);
            let mpath = if m_entry.path.is_empty() {
                layout.join(&[&layout.layout.entries_prefix, &year.to_string(), month_name])
            } else {
                m_entry.path
            };
            month_candidates.push((year, month_num, month_name, mpath));
        }
    }

    // Wave 2: check each month directory for daily `.md` files concurrently.
    let checked = parallel_map(
        month_candidates,
        workers,
        |(year, month_num, month_name, mpath)| {
            let has_daily = backend.list_dir(&mpath).ok().is_some_and(|items| {
                items.iter().any(|item| {
                    !item.is_dir && corpus::daily_name(&item.name, month_name, year).is_some()
                })
            });
            has_daily.then(|| MonthItem {
                id: format!("{year:04}-{month_num:02}"),
                label: format!("{month_name} {year}"),
                file: mpath,
            })
        },
    );

    let mut months: Vec<MonthItem> = checked.into_iter().flatten().collect();
    months.sort_by(|a, b| a.id.cmp(&b.id));
    months
}

fn read_month_text_legacy(
    backend: &Arc<LegacyBackend>,
    layout: &LegacyLayout,
    year: i32,
    month: u32,
    include_xids: bool,
) -> String {
    if !layout.layout.daily {
        let Some(day) = NaiveDate::from_ymd_opt(year, month, 1) else {
            return String::new();
        };
        let path = layout.document_path(day);
        let Ok(Some((text, _))) = backend.get_text(&path) else {
            return String::new();
        };
        if text.is_empty() {
            return String::new();
        }
        let rendered = if include_xids {
            text
        } else {
            cw::strip_markers(&text)
        };
        // Python strips every document before joining, so a month text never ends in the file newline.
        return py::strip(&rendered).to_owned();
    }
    let mname = corpus::month_name(month);
    let year_str = year.to_string();
    let month_dir = layout.join(&[&layout.layout.entries_prefix, &year_str, mname]);
    let Ok(entries) = backend.list_dir(&month_dir) else {
        return String::new();
    };
    let max_day = corpus::days_in_month(year, month);
    let mut dated: Vec<(u32, String)> = Vec::new();
    for entry in entries {
        if entry.is_dir {
            continue;
        }
        let Some(day_num) = corpus::daily_name(&entry.name, mname, year as u32) else {
            continue;
        };
        if (1..=max_day).contains(&day_num) {
            let path = if entry.path.is_empty() {
                let Some(d) = NaiveDate::from_ymd_opt(year, month, day_num) else {
                    continue;
                };
                layout.document_path(d)
            } else {
                entry.path
            };
            dated.push((day_num, path));
        }
    }
    dated.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let paths: Vec<String> = dated.into_iter().map(|(_, p)| p).collect();
    let workers = if backend.is_remote() {
        CONCURRENT_REMOTE_READS
    } else {
        1
    };
    let texts = parallel_map(paths, workers, |p| backend.get_text(&p));
    let mut parts = Vec::new();
    for res in texts {
        match res {
            Ok(Some((text, _))) if !text.is_empty() => {
                let rendered = if include_xids {
                    text
                } else {
                    cw::strip_markers(&text)
                };
                let trimmed = py::strip(&rendered);
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_owned());
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    parts.join("\n\n")
}

fn day_text_legacy(
    backend: &LegacyBackend,
    layout: &LegacyLayout,
    day: NaiveDate,
    max_chars: i64,
    include_markers: bool,
) -> String {
    let path = layout.document_path(day);
    let Ok(Some((text, _))) = backend.get_text(&path) else {
        return String::new();
    };
    corpus::format_day_text(&text, day, max_chars, include_markers)
}

fn standing_sections_legacy(
    backend: &LegacyBackend,
    layout: &LegacyLayout,
    max_chars: i64,
) -> String {
    if !layout.layout.index_enabled {
        return String::new();
    }
    let idx_path = layout.index_path();
    let text = backend.get_text(&idx_path).ok().flatten().map(|(t, _)| t);
    match diary_index_transform::parse_index(text.as_deref()).and_then(|idx| idx.render()) {
        Ok(rendered) => crate::answer_store::cap_standing(rendered, max_chars),
        Err(_) => crate::answer_store::empty_standing_sections_text(max_chars),
    }
}

fn memory_text_legacy(backend: &LegacyBackend, layout: &LegacyLayout) -> String {
    let mut texts: BTreeMap<String, String> = BTreeMap::new();
    for folder in ["", "AI Memory", "memory", "Memory", "context", "Context"] {
        let dir = layout.join(&[folder]);
        let Ok(entries) = backend.list_dir(&dir) else {
            continue;
        };
        for item in entries.into_iter().take(40) {
            if item.is_dir
                || item.name.is_empty()
                || item.name.contains('/')
                || item.name.starts_with('.')
                || !item.name.to_ascii_lowercase().ends_with(".md")
            {
                continue;
            }
            if folder.is_empty()
                && !matches!(
                    item.name.to_ascii_lowercase().as_str(),
                    "memory.md" | "context.md" | "instructions.md"
                )
            {
                continue;
            }
            let rel = if folder.is_empty() {
                item.name.clone()
            } else {
                format!("{folder}/{}", item.name)
            };
            let full = layout.join(&[&rel]);
            if let Ok(Some((content, _))) = backend.get_text(&full) {
                if !content.is_empty() && content.len() <= MAX_FILE {
                    texts.insert(rel, diary_core::pyconv::slice(&content, None, Some(4000)));
                }
            }
            if texts.len() >= 8 {
                return crate::local_exchange::reference_text(&texts, "");
            }
        }
    }
    crate::local_exchange::reference_text(&texts, "")
}

// ------------------------------------------------------------------------------- Workspace reads

fn parse_modified(val: &Value) -> Option<f64> {
    match val {
        Value::Null | Value::Bool(_) => None,
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite() && *v > 0.0),
        Value::String(s) => {
            if let Ok(f) = s.trim().parse::<f64>() {
                if f.is_finite() && f > 0.0 {
                    return Some(f);
                }
            }
            if let Ok(dt) = DateTime::parse_from_rfc2822(s.trim()) {
                return Some(dt.timestamp() as f64);
            }
            if let Ok(dt) = DateTime::parse_from_rfc3339(s.trim()) {
                return Some(dt.timestamp() as f64 + f64::from(dt.timestamp_subsec_nanos()) * 1e-9);
            }
            None
        }
        _ => None,
    }
}

#[derive(Serialize)]
struct LegacyFileEntry {
    path: String,
    name: String,
    #[serde(rename = "isDir")]
    is_dir: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    modified: Option<f64>,
}

fn handle_files(state: &LegacyTenantState, path: &str) -> Response<Body> {
    if let Err(msg) = workspace::safe_path(path, true) {
        return server::detail(400, msg);
    }
    let target = state.layout.join(&[path]);
    let entries = match state.backend.list_dir(&target) {
        Ok(e) => e,
        Err(err) => {
            if let Some(f) = state.backend.classify(&err) {
                return f.into_response();
            }
            return server::internal_error();
        }
    };
    let mut out = Vec::new();
    for item in entries {
        if item.name.is_empty() || item.name.contains('/') || item.name.starts_with('.') {
            continue;
        }
        let rel = if path.is_empty() {
            item.name.clone()
        } else {
            format!("{path}/{}", item.name)
        };
        if item.is_dir || item.name.to_ascii_lowercase().ends_with(".md") {
            let modified = parse_modified(&item.lastmod);
            out.push(LegacyFileEntry {
                path: rel,
                name: item.name,
                is_dir: item.is_dir,
                modified,
            });
        }
        if out.len() > MAX_FILES {
            return server::detail(413, "This folder has too many files; choose a subfolder");
        }
    }
    server::json_response(200, &json!({ "files": out }))
}

fn handle_read_file(state: &LegacyTenantState, body: &Map<String, Value>) -> Response<Body> {
    let path = match body.get("path") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return server::detail(400, "Invalid path"),
    };
    if let Err(msg) = workspace::safe_path(&path, false) {
        return server::detail(400, msg);
    }
    let full = state.layout.join(&[&path]);
    let text = match state.backend.get_text(&full) {
        Ok(opt) => opt.map(|(t, _)| t),
        Err(err) => {
            if let Some(f) = state.backend.classify(&err) {
                return f.into_response();
            }
            return server::internal_error();
        }
    };
    if text.as_ref().is_some_and(|t| t.len() > MAX_FILE) {
        return server::detail(413, "File exceeds the 512 KiB editor limit");
    }
    let version = text.as_ref().map(|t| workspace::sha256_hex(t.as_bytes()));
    server::json_response(
        200,
        &json!({
            "path": path,
            "content": text,
            "version": version,
        }),
    )
}

fn handle_storage_status(
    state: &LegacyTenantState,
    descriptor: Option<&Map<String, Value>>,
) -> Response<Body> {
    let storage = descriptor.filter(|s| !s.is_empty());
    if let Some(s) = storage {
        if s.get("kind").and_then(Value::as_str) == Some("blocked") {
            return server::json_response(
                200,
                &json!({
                    "mode": "legacy",
                    "backup": "failed",
                    "lastBackedUp": null,
                    "retryAt": null,
                    "error": BLOCKED_ERROR,
                }),
            );
        }
    }
    let dest = match storage.map_or(Ok(None), workspace::destination) {
        Ok(d) => d,
        Err(()) => return server::decline(),
    };
    let managed_db = state.tenant_root.join("managed-diary.db");
    if let Some(ref dest_key) = dest {
        if managed_db.is_file() {
            if let Ok(conn) = crate::managed::open_ro(&managed_db) {
                let generation: i64 = conn
                    .query_row("SELECT value FROM meta WHERE key='generation'", [], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()
                    .ok()
                    .flatten()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                type BackupRow = (i64, Option<f64>, Option<f64>, Option<String>);
                let row: Option<BackupRow> = conn
                    .query_row(
                        "SELECT generation,last_success,retry_at,error FROM backups WHERE destination=?",
                        [dest_key],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()
                    .ok()
                    .flatten();
                if let Some((row_gen, last_ok, retry_at, error)) = row {
                    let failed = error.as_deref().is_some_and(|e| !e.is_empty());
                    let backup = if failed {
                        "failed"
                    } else if row_gen != generation {
                        "pending"
                    } else {
                        "complete"
                    };
                    return server::json_response(
                        200,
                        &json!({
                            "mode": "legacy",
                            "backup": backup,
                            "lastBackedUp": last_ok,
                            "retryAt": if failed { retry_at } else { None },
                            "error": error,
                        }),
                    );
                }
            }
        }
        return server::json_response(
            200,
            &json!({
                "mode": "legacy",
                "backup": "pending",
                "lastBackedUp": null,
                "retryAt": null,
                "error": null,
            }),
        );
    }
    server::json_response(
        200,
        &json!({
            "mode": "legacy",
            "backup": "not_configured",
            "lastBackedUp": null,
            "retryAt": null,
            "error": null,
        }),
    )
}

fn handle_workspace_export(app: &App, state: &LegacyTenantState) -> Response<Body> {
    if app.export.implementation != "rust" {
        return server::decline();
    }
    let _write = state.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    if state.closed.load(Ordering::SeqCst) {
        return server::detail(503, STORE_CLOSED);
    }
    let locked_snap = state.backend.migration_locked(|| {
        if state.backend.managed_active()? {
            return Err(BackendError::Value(MOVED_TRANSACTION.into()));
        }
        let journal =
            LegacyJournal::open(state.index_db_path.clone()).map_err(BackendError::Runtime)?;
        if journal.pending_count().unwrap_or(1) != 0 {
            return Err(BackendError::Value(
                "Finish pending Diary writes before exporting.".into(),
            ));
        }
        let first = diary_corpus_backend::snapshot::snapshot(
            state.backend.as_corpus_backend(),
            &state.layout.remote_root,
            true,
        )?;
        let second = diary_corpus_backend::snapshot::snapshot(
            state.backend.as_corpus_backend(),
            &state.layout.remote_root,
            true,
        )?;
        if first.1.fingerprint != second.1.fingerprint {
            return Err(BackendError::Value(
                "Stored files changed during export. Retry when other writers have finished."
                    .into(),
            ));
        }
        Ok(first)
    });
    let (files, report) = match locked_snap {
        Ok(v) => v,
        Err(BackendError::Value(msg)) => return server::detail(409, &msg),
        Err(err) => {
            if let Some(f) = state.backend.classify(&err) {
                return f.into_response();
            }
            return server::detail(409, workspace::EXPORT_ERROR);
        }
    };
    let settings_text = serde_json::to_string(&state.settings).unwrap_or_else(|_| "{}".into());
    let mut metadata = Vec::with_capacity(files.len());
    let mut bodies = Vec::new();
    for (path, data) in files {
        metadata.push(json!({"path": path, "bytes": data.len()}));
        bodies.extend_from_slice(&data);
    }
    let header = format!(
        "{{\"settings\":{settings_text},\"directories\":{},\"files\":{}}}",
        serde_json::to_string(&report.directories).unwrap_or_else(|_| "[]".into()),
        serde_json::to_string(&metadata).unwrap_or_else(|_| "[]".into()),
    );
    if header.len() > 16 * 1024 * 1024 {
        return server::detail(409, workspace::EXPORT_ERROR);
    }
    let mut frame = Vec::with_capacity(header.len() + bodies.len() + 64);
    frame.extend_from_slice(diary_workspace_export::MAGIC);
    frame.extend_from_slice(&(header.len() as u32).to_be_bytes());
    frame.extend_from_slice(header.as_bytes());
    frame.extend_from_slice(&bodies);
    drop(bodies);
    match diary_workspace_export::export(frame.as_slice()) {
        Ok(zip) => Response::builder()
            .status(200)
            .header("content-type", "application/zip")
            .header(
                "content-disposition",
                "attachment; filename=\"noevia-workspace.zip\"",
            )
            .header("cache-control", "no-store")
            .header("x-content-type-options", "nosniff")
            .body(Body::from(zip))
            .unwrap_or_default(),
        Err(_) => server::detail(409, workspace::EXPORT_ERROR),
    }
}

// ------------------------------------------------------------------------------- Guarded write & journal replay

fn guarded_write<F>(
    state: &LegacyTenantState,
    path: &str,
    mut transform: F,
) -> Result<(), BackendError>
where
    F: FnMut(Option<&str>) -> Result<(String, bool), BackendError>,
{
    for attempt in 0..5u32 {
        let current = state.backend.get_text(path)?;
        let (current_text, current_etag) = match current {
            Some((t, e)) => (Some(t), e),
            None => (None, None),
        };
        let (next_text, changed) = transform(current_text.as_deref())?;
        if !changed {
            return Ok(());
        }
        let put_opts = if let Some(ref etag) = current_etag {
            Put {
                if_match: Some(etag.clone()),
                if_none_match: "*".into(),
                max_retries: 1,
            }
        } else {
            Put {
                if_match: None,
                if_none_match: "*".into(),
                max_retries: 1,
            }
        };
        let outcome = state.backend.put(path, next_text.as_bytes(), &put_opts)?;
        if outcome.ok {
            return Ok(());
        }
        if matches!(outcome.status, 412 | 409 | 405) {
            std::thread::sleep(Duration::from_millis(200 * u64::from(attempt + 1)));
            continue;
        }
        return Err(BackendError::Http {
            status: outcome.status,
        });
    }
    Err(BackendError::Runtime("conditional write conflict".into()))
}

fn seed_scaffold(state: &LegacyTenantState) -> Result<(), BackendError> {
    let seeds = [
        (
            state.layout.layout.entries_prefix.as_str(),
            "Diary entries are saved in the configured daily or monthly layout.\n",
        ),
        (
            "AI Memory",
            "Keep durable diary memory and context as Markdown files here.\n",
        ),
        (
            "Raw Sources",
            "Keep original reference material for your diary here.\n",
        ),
    ];
    for (folder, seed) in seeds {
        let readme_path = state.layout.join(&[folder, "README.md"]);
        guarded_write(state, &readme_path, |current| match current {
            None => Ok((seed.to_owned(), true)),
            Some(existing) => Ok((existing.to_owned(), false)),
        })?;
    }
    Ok(())
}

fn apply_journal_row(
    state: &LegacyTenantState,
    journal: &LegacyJournal,
    row: &JournalRow,
) -> Result<(), BackendError> {
    match row.kind.as_str() {
        "exchange" => {
            let doc = row
                .payload
                .get("document")
                .and_then(Value::as_str)
                .ok_or_else(|| BackendError::Value("missing document".into()))?;
            let xid = row
                .payload
                .get("xid")
                .and_then(Value::as_str)
                .ok_or_else(|| BackendError::Value("missing xid".into()))?;
            let day_str = row
                .payload
                .get("day")
                .and_then(Value::as_str)
                .ok_or_else(|| BackendError::Value("missing day".into()))?;
            let day = NaiveDate::parse_from_str(day_str, "%Y-%m-%d")
                .map_err(|_| BackendError::Value("invalid day".into()))?;
            let sub_header = row
                .payload
                .get("sub_header")
                .and_then(Value::as_str)
                .unwrap_or("");
            let body = row
                .payload
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("");
            let scaffold = row
                .payload
                .get("scaffold")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            guarded_write(state, doc, |current| {
                if let Some(text) = current.filter(|t| cw::has_marker(t, xid)) {
                    return Ok((text.to_owned(), false));
                }
                let next = cw::append_to_month_text(current, day, sub_header, body)
                    .ok_or_else(|| BackendError::Value("invalid day".into()))?;
                Ok((next, true))
            })?;
            if scaffold {
                seed_scaffold(state)?;
            }
            Ok(())
        }
        "exchange_edit" => {
            let xid = row
                .payload
                .get("xid")
                .and_then(Value::as_str)
                .ok_or_else(|| BackendError::Value("missing xid".into()))?;
            let new_me = row
                .payload
                .get("new_me")
                .and_then(Value::as_str)
                .ok_or_else(|| BackendError::Value("missing new_me".into()))?;
            let new_claude = row
                .payload
                .get("new_claude")
                .and_then(Value::as_str)
                .ok_or_else(|| BackendError::Value("missing new_claude".into()))?;
            let month = row.payload.get("month").and_then(Value::as_str);
            let Some((doc, _)) = find_document_with_xid_checked(state, xid, month)? else {
                return Err(BackendError::Value(format!(
                    "no corpus document contains exchange {xid}"
                )));
            };
            // `corpus_store.py::_apply_exchange_edit` marks the target dirty before writing, so an edit
            // queued by another runtime (or replayed after a crash) still gets reindexed.
            journal.mark_dirty(&doc).map_err(BackendError::Runtime)?;
            guarded_write(state, &doc, |current| {
                let Some(text) = current else {
                    return Err(BackendError::Value(format!(
                        "no corpus document contains exchange {xid}"
                    )));
                };
                let edited = cw::replace_exchange_text(text, xid, new_me, new_claude)
                    .ok_or_else(|| BackendError::Value(MALFORMED.into()))?;
                Ok((edited.clone(), edited != text))
            })
        }
        "index_month" => {
            if !state.layout.layout.index_enabled {
                return Ok(());
            }
            let month = row
                .payload
                .get("month")
                .and_then(Value::as_str)
                .unwrap_or("");
            let label = row
                .payload
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("");
            let idx_path = state.layout.index_path();
            guarded_write(state, &idx_path, |current| {
                let mut idx = diary_index_transform::parse_index(current)
                    .map_err(|e| BackendError::Value(e.to_string()))?;
                let changed = diary_index_transform::register_month(&mut idx, label, month)
                    .map_err(|e| BackendError::Value(e.to_string()))?;
                if changed {
                    let rendered = idx
                        .render()
                        .map_err(|e| BackendError::Value(e.to_string()))?;
                    Ok((rendered, true))
                } else {
                    Ok((current.unwrap_or("").to_owned(), false))
                }
            })
        }
        "index_update" => {
            if !state.layout.layout.index_enabled {
                return Ok(());
            }
            let oq = crate::index_support::sanitize_index_ops(
                row.payload.get("open_questions").unwrap_or(&Value::Null),
            );
            let tl = crate::index_support::sanitize_index_ops(
                row.payload.get("timeline").unwrap_or(&Value::Null),
            );
            let today = row
                .payload
                .get("today")
                .and_then(Value::as_str)
                .unwrap_or("");
            let oq_ops = crate::index_support::to_edit_ops(&oq)
                .map_err(|e| BackendError::Value(e.to_owned()))?;
            let tl_ops = crate::index_support::to_edit_ops(&tl)
                .map_err(|e| BackendError::Value(e.to_owned()))?;
            let idx_path = state.layout.index_path();
            guarded_write(state, &idx_path, |current| {
                let mut idx = diary_index_transform::parse_index(current)
                    .map_err(|e| BackendError::Value(e.to_string()))?;
                let changed =
                    diary_index_transform::apply_index_edits(&mut idx, &oq_ops, &tl_ops, today)
                        .map_err(|e| BackendError::Value(e.to_string()))?;
                if changed {
                    let rendered = idx
                        .render()
                        .map_err(|e| BackendError::Value(e.to_string()))?;
                    Ok((rendered, true))
                } else {
                    Ok((current.unwrap_or("").to_owned(), false))
                }
            })
        }
        other => Err(BackendError::Value(format!(
            "unknown journal kind: {other}"
        ))),
    }
}

fn is_permanent_apply_error(row: &JournalRow, err: &BackendError) -> bool {
    if is_transient_backend_error(err) {
        return false;
    }
    if matches!(err, BackendError::Value(_)) {
        return true;
    }
    if row.attempts + 1 >= 20 {
        return true;
    }
    !matches!(
        row.kind.as_str(),
        "exchange" | "exchange_edit" | "index_month" | "index_update"
    )
}

/// `corpus_store.py::apply_pending` (`@serialized`): the caller holds `write_lock`; the pass runs
/// inside the (re-entrant) `LegacyWriteGuard` transaction and is skipped on a closed store or once
/// managed storage is active.
#[cfg(test)]
fn apply_pending_locked(state: &LegacyTenantState) {
    let _ = state.serialized_locked(|| apply_pending_txn(state));
}

fn apply_pending_txn(state: &LegacyTenantState) {
    // Python `if not force and self._clock() < self._transient_until: return 0`: during the
    // transient-failure cooldown NOTHING is applied, so a newer row can never overtake an older
    // pending one (strict FIFO by rowid).
    let in_cooldown = {
        let guard = state
            .transient_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.is_some_and(|until| Instant::now() < until)
    };
    if in_cooldown {
        return;
    }
    let Ok(journal) = LegacyJournal::open(state.index_db_path.clone()) else {
        return;
    };
    let Ok(rows) = journal.pending_entries() else {
        return;
    };
    let mut quarantined_this_pass: HashSet<String> = HashSet::new();
    for row in rows {
        if quarantined_this_pass.contains(&row.id) {
            continue;
        }
        match apply_journal_row(state, &journal, &row) {
            Ok(()) => {
                let _ = journal.mark_applied(&row.id);
                *state
                    .transient_until
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
            Err(err) => {
                if is_permanent_apply_error(&row, &err) {
                    let reason = err.message().unwrap_or_else(|| err.py_type());
                    let _ = journal.quarantine(&row.id, reason);
                    quarantined_this_pass.insert(row.id.clone());
                    if let Some(xid) = row
                        .payload
                        .get("xid")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        if let Ok(dependents) = journal.unapplied_after_with_xid(row.rowid, xid) {
                            let dep_msg = format!("quarantined: depends on quarantined {}", row.id);
                            for dep in dependents {
                                if quarantined_this_pass.insert(dep.id.clone()) {
                                    let _ = journal.quarantine(&dep.id, &dep_msg);
                                }
                            }
                        }
                    }
                } else {
                    let transient = is_transient_backend_error(&err);
                    let reason = err.message().unwrap_or_else(|| err.py_type());
                    let _ = journal.record_failure(&row.id, reason, transient);
                    if transient {
                        *state
                            .transient_until
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) =
                            Some(Instant::now() + Duration::from_secs(30));
                    }
                    // Preserve FIFO ordering: an older failed entry must not be overtaken by a newer one.
                    break;
                }
            }
        }
    }
}

struct DirectPublication;

impl Publication for DirectPublication {
    fn run(
        &self,
        write: &mut dyn FnMut() -> diary_retrieval::Result<()>,
    ) -> diary_retrieval::Result<()> {
        write()
    }
}

/// Best-effort reindex of dirty documents into `users/<uid>/index.db` when an embedder is configured.
fn reindex_dirty_legacy(app: &App, state: &LegacyTenantState) {
    let Some(embedder) = app.save_embedder.get() else {
        return;
    };
    let Ok(journal) = LegacyJournal::open(state.index_db_path.clone()) else {
        return;
    };
    let Ok(dirty) = journal.dirty_documents() else {
        return;
    };
    if dirty.is_empty() {
        return;
    }
    let Ok(mut retriever) = Retriever::open(
        &state.index_db_path,
        Shared(embedder.clone()),
        DirectPublication,
        RetrievalOptions::default(),
    ) else {
        return;
    };
    for doc in dirty {
        let text = match state.backend.get_text(&doc) {
            Ok(Some((t, _))) => Some(t),
            Ok(None) => None,
            Err(_) => continue,
        };
        if retriever.reindex_file(&doc, text.as_deref()).is_ok() && !retriever.pending_embeddings()
        {
            let _ = journal.clear_dirty(&doc);
        }
    }
}

fn recover_state(app: &App, state: &LegacyTenantState) {
    if state.recovered.load(Ordering::SeqCst) {
        return;
    }
    let _rec = state.recover_lock.lock().unwrap_or_else(|e| e.into_inner());
    if state.recovered.load(Ordering::SeqCst) {
        return;
    }
    if matches!(
        state.serialized(|| apply_pending_txn(state)),
        Err(TxnError::Closed)
    ) {
        return;
    }
    reindex_dirty_legacy(app, state);
    state.recovered.store(true, Ordering::SeqCst);
}

// ------------------------------------------------------------------------------- Write routes

fn handle_put_file(
    app: &App,
    state: &LegacyTenantState,
    body: &Map<String, Value>,
) -> Response<Body> {
    let path = match body.get("path") {
        Some(Value::String(s)) => s.as_str(),
        _ => return server::detail(400, "Invalid path"),
    };
    if let Err(msg) = workspace::safe_path(path, false) {
        return server::detail(400, msg);
    }
    let content = match body.get("content") {
        Some(Value::String(s)) if s.len() <= MAX_FILE && body.contains_key("version") => s,
        _ => return server::detail(400, "Content and base version required; maximum 512 KiB"),
    };
    let full = state.layout.join(&[path]);
    let _write = state.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    if state.closed.load(Ordering::SeqCst) {
        return server::detail(503, STORE_CLOSED);
    }
    let current_pair = match state.backend.get_text(&full) {
        Ok(p) => p,
        Err(err) => {
            if let Some(f) = state.backend.classify(&err) {
                return f.into_response();
            }
            return server::internal_error();
        }
    };
    let (current, etag) = match current_pair {
        Some((t, e)) => (Some(t), e),
        None => (None, None),
    };
    let current_ver = current
        .as_ref()
        .map(|t| Value::String(workspace::sha256_hex(t.as_bytes())))
        .unwrap_or(Value::Null);
    if body.get("version") != Some(&current_ver) {
        return server::detail(
            409,
            "File changed elsewhere. Reopen it before saving; your draft has been kept.",
        );
    }
    if current.as_deref() == Some(content.as_str()) {
        return server::json_response(
            200,
            &json!({
                "path": path,
                "content": content,
                "version": workspace::sha256_hex(content.as_bytes()),
            }),
        );
    }
    if current.is_some() && etag.as_deref().is_none_or(str::is_empty) {
        return server::detail(
            409,
            "Storage did not return a version; refusing an unguarded overwrite",
        );
    }
    let Ok(journal) = LegacyJournal::open(state.index_db_path.clone()) else {
        return server::internal_error();
    };
    let was_dirty = journal.is_dirty(&full).unwrap_or(false);
    let _ = journal.mark_dirty(&full);
    let put_opts = Put {
        if_match: etag,
        if_none_match: "*".into(),
        max_retries: 5,
    };
    match state.backend.put(&full, content.as_bytes(), &put_opts) {
        Ok(outcome) if outcome.ok => {
            drop(_write);
            reindex_dirty_legacy(app, state);
            server::json_response(
                200,
                &json!({
                    "path": path,
                    "content": content,
                    "version": workspace::sha256_hex(content.as_bytes()),
                }),
            )
        }
        Ok(outcome) => server::detail(
            if outcome.status == 412 { 409 } else { 502 },
            "Storage write failed or conflicted; your draft has been kept",
        ),
        Err(BackendError::Os { errno: 20 | 21, .. }) => {
            if !was_dirty {
                let _ = journal.clear_dirty(&full);
            }
            server::detail(
                409,
                "A directory or file already occupies this path; your draft has been kept",
            )
        }
        Err(err) => {
            if let Some(f) = state.backend.classify(&err) {
                return f.into_response();
            }
            server::internal_error()
        }
    }
}

fn handle_directory(state: &LegacyTenantState, body: &Map<String, Value>) -> Response<Body> {
    let path = match body.get("path") {
        None => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return server::detail(400, "Invalid path"),
    };
    if let Err(msg) = workspace::safe_path(path, true) {
        return server::detail(400, msg);
    }
    if path.is_empty() {
        return server::detail(405, "The diary root already exists");
    }
    if !state.backend.can_create_directory() {
        return server::detail(405, "Directory creation requires server-local storage");
    }
    let full = state.layout.join(&[path]);
    let _write = state.write_lock.lock().unwrap_or_else(|e| e.into_inner());
    if state.closed.load(Ordering::SeqCst) {
        return server::detail(503, STORE_CLOSED);
    }
    match state.backend.create_directory(&full) {
        Ok(()) => server::json_response(200, &json!({ "path": path, "isDir": true })),
        Err(BackendError::Os { errno: 17, .. }) => {
            server::detail(405, "A file or directory already exists at this path")
        }
        Err(BackendError::Os { errno: 2 | 20, .. }) | Err(BackendError::NotADirectory(_)) => {
            server::detail(409, "Parent directory does not exist")
        }
        Err(err) => {
            if let Some(f) = state.backend.classify(&err) {
                return f.into_response();
            }
            server::internal_error()
        }
    }
}

/// Why `log_exchange_legacy` recorded nothing.
#[derive(Debug)]
enum LogError {
    /// A Python `CorpusError` (journal trouble, `StoreClosed`): the route answers 503 with it.
    Corpus(String),
    /// The `LegacyWriteGuard` refused (managed storage active): a Python `RuntimeError`.
    Guard(BackendError),
}

impl LogError {
    fn message(&self) -> String {
        match self {
            Self::Corpus(msg) => msg.clone(),
            Self::Guard(err) => err
                .message()
                .map(str::to_owned)
                .unwrap_or_else(|| err.py_type().to_owned()),
        }
    }
}

/// `CorpusStore.log_exchange` (`@serialized`): enqueue + apply under `write_lock` AND the
/// `LegacyWriteGuard` transaction, so a tenant that moved to managed storage gets no row queued.
fn log_exchange_legacy(
    state: &LegacyTenantState,
    day: NaiveDate,
    now: NaiveTime,
    sub_header: &str,
    me_text: &str,
    claude_text: &str,
    explicit_xid: Option<&str>,
) -> Result<(String, String), LogError> {
    match state.serialized(|| {
        log_exchange_txn(
            state,
            day,
            now,
            sub_header,
            me_text,
            claude_text,
            explicit_xid,
        )
    }) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(msg)) => Err(LogError::Corpus(msg)),
        Err(TxnError::Closed) => Err(LogError::Corpus(STORE_CLOSED.into())),
        Err(TxnError::Guard(err)) => Err(LogError::Guard(err)),
    }
}

fn log_exchange_txn(
    state: &LegacyTenantState,
    day: NaiveDate,
    now: NaiveTime,
    sub_header: &str,
    me_text: &str,
    claude_text: &str,
    explicit_xid: Option<&str>,
) -> Result<(String, String), String> {
    let journal = LegacyJournal::open(state.index_db_path.clone())?;
    let xid = match explicit_xid {
        Some(x) => x.to_owned(),
        None => crate::write::uuid4().map_err(|e| e.into_message())?,
    };
    let document = state.layout.document_path(day);
    if explicit_xid.is_some() {
        if let Ok(Some((existing, _))) = state.backend.get_text(&document) {
            if cw::has_marker(&existing, &xid) {
                return Ok((xid, document));
            }
        }
    }
    let month = corpus::month_filename(&state.layout.layout, day);
    let label = format!("{} {}", corpus::month_name(day.month()), day.year());
    let header_text = if py::strip(sub_header).is_empty() {
        format!("{:02}:{:02}", now.hour(), now.minute())
    } else {
        format!(
            "{:02}:{:02} \u{2014} {}",
            now.hour(),
            now.minute(),
            py::strip(sub_header)
        )
    };
    let body = cw::render_exchange(me_text, claude_text, &xid);
    let scaffold = !journal.has_exchange()?
        && list_months_legacy(state)
            .map(|m| m.is_empty())
            .unwrap_or(false);
    let day_iso = day.format("%Y-%m-%d").to_string();
    let payload = write::py_json(&[
        ("scaffold", PyVal::Bool(scaffold)),
        ("xid", PyVal::Str(&xid)),
        ("day", PyVal::Str(&day_iso)),
        ("sub_header", PyVal::Str(&header_text)),
        ("body", PyVal::Str(&body)),
        ("month", PyVal::Str(&month)),
        ("document", PyVal::Str(&document)),
        ("month_label", PyVal::Str(&label)),
    ]);
    journal.mark_dirty(&document)?;
    let exchange_jid = journal.enqueue("exchange", &payload)?;
    if state.layout.layout.index_enabled && !state.layout.layout.daily {
        let idx_path = state.layout.index_path();
        journal.mark_dirty(&idx_path)?;
        let mp = write::py_json(&[("month", PyVal::Str(&month)), ("label", PyVal::Str(&label))]);
        journal.enqueue("index_month", &mp)?;
    }
    apply_pending_txn(state);
    if journal.is_quarantined(&exchange_jid)? {
        // sbstndalton/noevia#3561, #2377: set aside, never written; returning Ok would let
        // /api/append answer 202 "queued", /api/external-sources/import answer 200 "imported",
        // and chat logging report a saved exchange.
        return Err(crate::writes::QUARANTINED.to_owned());
    }
    Ok((xid, document))
}

fn handle_append(app: &App, state: &LegacyTenantState, req: &AppendReq) -> Response<Body> {
    let (xid, document) = match log_exchange_legacy(
        state,
        req.day,
        req.now.time(),
        py::strip(&req.title),
        &req.text,
        "",
        Some(&req.request_id),
    ) {
        Ok(v) => v,
        Err(LogError::Corpus(msg)) => return server::error(503, &msg),
        // Python lets the guard's RuntimeError escape the route: an internal error, never `202 queued`.
        Err(LogError::Guard(_)) => return server::internal_error(),
    };
    let confirmed = state
        .backend
        .get_text(&document)
        .ok()
        .flatten()
        .is_some_and(|(t, _)| cw::has_marker(&t, &xid));
    let day_iso = req.day.format("%Y-%m-%d").to_string();
    if !confirmed {
        return server::json_response(
            202,
            &json!({
                "ok": true,
                "queued": true,
                "xid": xid,
                "day": day_iso,
                "document": document,
            }),
        );
    }
    reindex_dirty_legacy(app, state);
    server::json_response(
        200,
        &json!({
            "ok": true,
            "queued": false,
            "xid": xid,
            "day": day_iso,
            "document": document,
        }),
    )
}

fn find_document_with_xid_checked(
    state: &LegacyTenantState,
    xid: &str,
    month_hint: Option<&str>,
) -> Result<Option<(String, String)>, BackendError> {
    let mut scan_error: Option<BackendError> = None;
    let candidates: Vec<(i32, u32)> = if let Some(m) = month_hint {
        let Some((y, mo)) = m.split_once('-') else {
            return Ok(None);
        };
        let (Ok(yi), Ok(mi)) = (y.parse::<i32>(), mo.parse::<u32>()) else {
            return Ok(None);
        };
        vec![(yi, mi)]
    } else {
        let mut months = list_months_legacy(state)
            .map_err(|_| BackendError::Value("invalid month template".into()))?;
        months.reverse();
        months
            .into_iter()
            .filter_map(|m| {
                let (y, mo) = m.id.split_once('-')?;
                Some((y.parse().ok()?, mo.parse().ok()?))
            })
            .collect()
    };

    for (year, month) in candidates {
        if !state.layout.layout.daily {
            let Some(day) = NaiveDate::from_ymd_opt(year, month, 1) else {
                continue;
            };
            let path = state.layout.document_path(day);
            match state.backend.get_text(&path) {
                Ok(Some((text, _))) => {
                    if cw::has_marker(&text, xid) {
                        return Ok(Some((path, text)));
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    if scan_error.is_none() {
                        scan_error = Some(err);
                    }
                }
            }
        } else {
            let mname = corpus::month_name(month);
            let ystr = year.to_string();
            let dir = state
                .layout
                .join(&[&state.layout.layout.entries_prefix, &ystr, mname]);
            let entries = match state.backend.list_dir(&dir) {
                Ok(e) => e,
                Err(err) => {
                    if scan_error.is_none() {
                        scan_error = Some(err);
                    }
                    continue;
                }
            };
            let mut dated: Vec<(u32, String)> = entries
                .into_iter()
                .filter_map(|e| {
                    if e.is_dir {
                        return None;
                    }
                    let d = corpus::daily_name(&e.name, mname, year as u32)?;
                    let p = if e.path.is_empty() {
                        let nd = NaiveDate::from_ymd_opt(year, month, d)?;
                        state.layout.document_path(nd)
                    } else {
                        e.path
                    };
                    Some((d, p))
                })
                .collect();
            dated.sort_by_key(|(d, _)| std::cmp::Reverse(*d));
            for (_, path) in dated {
                match state.backend.get_text(&path) {
                    Ok(Some((text, _))) => {
                        if cw::has_marker(&text, xid) {
                            return Ok(Some((path, text)));
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        if scan_error.is_none() {
                            scan_error = Some(err);
                        }
                    }
                }
            }
        }
    }
    if let Some(err) = scan_error {
        return Err(err);
    }
    Ok(None)
}

fn find_document_with_xid(
    state: &LegacyTenantState,
    xid: &str,
    month_hint: Option<&str>,
) -> Option<(String, String)> {
    find_document_with_xid_checked(state, xid, month_hint)
        .ok()
        .flatten()
}

fn handle_edit(app: &App, state: &LegacyTenantState, req: &EditReq) -> Response<Body> {
    if let Err(reply) = writes::edit_validate(req) {
        return server::reply(reply);
    }
    let xid = py::strip(&req.xid);
    // `CorpusStore.edit_exchange` is `@serialized`: the lookup, enqueue and apply all run under
    // `write_lock` and the `LegacyWriteGuard` transaction, so nothing is queued once the tenant moved.
    let (doc, day_iso, new_hash) = match state.serialized(|| edit_txn(state, xid, req)) {
        Ok(Ok(done)) => done,
        Ok(Err(resp)) => return *resp,
        // `StoreClosed` is a `CorpusError` without "queued": Python answers 404 with its message.
        Err(TxnError::Closed) => return server::error(404, STORE_CLOSED),
        // The guard's RuntimeError reaches the route's generic handler.
        Err(TxnError::Guard(_)) => return server::error(502, "edit failed"),
    };
    reindex_dirty_legacy(app, state);
    server::json_response(
        200,
        &json!({
            "ok": true,
            "document": doc,
            "day": day_iso,
            "hash": new_hash,
        }),
    )
}

/// The serialized body of `handle_edit`: `Ok((document, day, new hash))` once applied.
fn edit_txn(
    state: &LegacyTenantState,
    xid: &str,
    req: &EditReq,
) -> Result<(String, String, String), Box<Response<Body>>> {
    let Some((doc, original)) = find_document_with_xid(state, xid, req.month.as_deref()) else {
        return Err(Box::new(server::error(
            404,
            &format!("no corpus document contains exchange {xid}"),
        )));
    };
    let Some(edited) = cw::replace_exchange_text(&original, xid, &req.me, &req.assistant) else {
        return Err(Box::new(server::error(404, MALFORMED)));
    };

    let current_hash = cw::exchange_hash(Some(&original), xid).unwrap_or_default();
    let current_text = cw::exchange_text(Some(&original), xid).unwrap_or_default();
    let new_hash = cw::exchange_hash(Some(&edited), xid).unwrap_or_default();
    let Ok(journal) = LegacyJournal::open(state.index_db_path.clone()) else {
        return Err(Box::new(server::error(502, "edit failed")));
    };
    if let Some(ref base_hash) = req.base_hash {
        let wanted = py::strip(base_hash).to_lowercase();
        if current_hash != wanted || journal.has_unapplied_edit(xid).unwrap_or(false) {
            return Err(Box::new(server::json_response(
                409,
                &json!({
                    "error": "The entry changed since it was opened; reload and retry",
                    "conflict": true,
                    "current_hash": current_hash,
                    "current_text": current_text,
                }),
            )));
        }
    }
    let day_iso = diary_corpus_parse::parse_diary(&original)
        .into_iter()
        .find(|d| {
            d.subsections
                .iter()
                .any(|s| s.exchanges.iter().any(|e| e.xid.as_deref() == Some(xid)))
        })
        .and_then(|d| d.date)
        .unwrap_or_default();
    let payload = if let Some(month) = req.month.as_deref().filter(|m| !m.is_empty()) {
        write::py_json(&[
            ("xid", PyVal::Str(xid)),
            ("new_me", PyVal::Str(&req.me)),
            ("new_claude", PyVal::Str(&req.assistant)),
            ("month", PyVal::Str(month)),
        ])
    } else {
        write::py_json(&[
            ("xid", PyVal::Str(xid)),
            ("new_me", PyVal::Str(&req.me)),
            ("new_claude", PyVal::Str(&req.assistant)),
        ])
    };
    let _ = journal.mark_dirty(&doc);
    let Ok(jid) = journal.enqueue("exchange_edit", &payload) else {
        return Err(Box::new(server::error(502, "edit failed")));
    };
    apply_pending_txn(state);
    match journal.is_quarantined(&jid) {
        // sbstndalton/noevia#3561, #2377: set aside (block vanished or malformed); never 200 saved.
        Ok(true) => return Err(Box::new(server::error(404, MALFORMED))),
        Ok(false) => {}
        Err(_) => return Err(Box::new(server::error(502, "edit failed"))),
    }
    match journal.is_saved(&jid) {
        Ok(true) => {}
        Ok(false) => return Err(Box::new(server::error(503, EDIT_QUEUED))),
        Err(_) => return Err(Box::new(server::error(502, "edit failed"))),
    }
    Ok((doc, day_iso, new_hash))
}

fn handle_external_import(app: &App, state: &LegacyTenantState, req: &ImportReq) -> Response<Body> {
    let Some(sources) = app.external_sources.as_ref() else {
        return server::decline();
    };
    if !sources.iter().any(|s| s == &req.source_path) {
        return server::detail(400, "source path is not configured");
    }
    let Ok(Some(target)) =
        diary_core::external_sources::resolve_import_target(&req.source_path, &req.rel_path)
    else {
        return server::detail(404, "file not found in source");
    };
    let raw = match std::fs::File::open(&target).and_then(|f| {
        use std::io::Read;
        let mut buf = Vec::new();
        f.take(2 * 1024 * 1024 + 1).read_to_end(&mut buf)?;
        Ok(buf)
    }) {
        Ok(b) => b,
        Err(_) => return server::detail(400, "file unreadable (not UTF-8 text or not accessible)"),
    };
    if raw.len() > 2 * 1024 * 1024 {
        return server::detail(413, "Source file exceeds 2 MiB");
    }
    let Ok(text) = String::from_utf8(raw) else {
        return server::detail(400, "file unreadable (not UTF-8 text or not accessible)");
    };
    if py::strip(&text).is_empty() {
        return server::detail(400, "file is empty");
    }
    let (inferred, method) = diary_core::external_sources::infer_date(&target);
    let day = inferred.unwrap_or_else(|| chrono::Local::now().date_naive());
    let fname = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let noon = NaiveTime::from_hms_opt(12, 0, 0).unwrap_or(NaiveTime::MIN);
    let saved = state.serialized(|| {
        apply_pending_txn(state);
        let differs_from = match already_imported_legacy(state, day, &text)? {
            corpus::Prior::Same(xid, queued) => return Ok((xid, true, queued, None)),
            corpus::Prior::New(differs_from) => differs_from,
        };
        let note = differs_from.as_ref().map_or("", |_| corpus::DIFFERS_NOTE);
        let topic = format!("Imported: {fname}{note}");
        log_exchange_txn(state, day, noon, &topic, &text, "", None)
            .map(|(xid, _)| (xid, false, false, differs_from))
    });
    let Ok(Ok((xid, duplicate, queued, differs_from))) = saved else {
        return server::detail(502, "import failed; check the Diary service log");
    };
    reindex_dirty_legacy(app, state);
    let mut reply = Map::new();
    reply.insert("imported".into(), json!(!duplicate));
    reply.insert("xid".into(), json!(xid));
    reply.insert("day".into(), json!(day.format("%Y-%m-%d").to_string()));
    reply.insert(
        "date_source".into(),
        json!(if inferred.is_some() { method } else { "today" }),
    );
    if duplicate {
        reply.insert("duplicate".into(), json!(true));
    }
    if queued {
        reply.insert("queued".into(), json!(true));
    }
    if let Some(others) = differs_from {
        reply.insert("differs".into(), json!(true));
        reply.insert("differs_from".into(), json!(others));
    }
    server::json_response(200, &Value::Object(reply))
}

/// `corpus::prior_import` over the legacy journal and documents. `Err`: one is unreadable, so
/// nothing may be written.
fn already_imported_legacy(
    state: &LegacyTenantState,
    day: NaiveDate,
    text: &str,
) -> Result<corpus::Prior, String> {
    let journal = LegacyJournal::open(state.index_db_path.clone())?;
    let rows: Vec<Value> = journal
        .pending_entries()?
        .into_iter()
        .filter(|row| row.kind == "exchange")
        .map(|row| row.payload)
        .collect();
    let read = |path: &str| {
        state
            .backend
            .get_text(&state.layout.join(&[path]))
            .map(|found| found.map(|(text, _)| text))
            .map_err(|e| e.py_type().to_owned())
    };
    let corrupt = || "journal row without xid".to_owned();
    corpus::prior_import(&state.layout.layout, day, text, &rows, read, corrupt)
}

// ------------------------------------------------------------------------------- Non-managed POST /v1/chat/completions

struct LegacyContextStore<'a> {
    state: &'a LegacyTenantState,
    memory: String,
    standing: String,
}

impl Store for LegacyContextStore<'_> {
    fn day_text(&self, day: NaiveDate, max_chars: i64) -> Result<String, StoreError> {
        Ok(day_text_legacy(
            &self.state.backend,
            &self.state.layout,
            day,
            max_chars,
            false,
        ))
    }

    fn standing_sections_text(&self, max_chars: i64) -> Result<String, StoreError> {
        if !self.state.layout.layout.index_enabled {
            return Ok(String::new());
        }
        Ok(crate::answer_store::cap_standing(
            self.standing.clone(),
            max_chars,
        ))
    }

    fn memory_text(&self) -> String {
        self.memory.clone()
    }
}

struct LegacyExchangeJournal<'a> {
    state: &'a LegacyTenantState,
    now: NaiveTime,
}

impl ExchangeJournal for LegacyExchangeJournal<'_> {
    fn log_exchange(
        &mut self,
        day: &str,
        sub_header: &str,
        me_text: &str,
        claude_text: &str,
    ) -> Result<String, (bool, String)> {
        let Ok(day) = NaiveDate::parse_from_str(day, "%Y-%m-%d") else {
            return Err((false, format!("invalid day {day:?}")));
        };
        log_exchange_legacy(
            self.state,
            day,
            self.now,
            sub_header,
            me_text,
            claude_text,
            None,
        )
        .map(|(xid, _)| xid)
        .map_err(|e| (false, e.message()))
    }

    fn index_enabled(&self) -> bool {
        self.state.layout.layout.index_enabled
    }

    fn standing_sections_text(&mut self, max_chars: i64) -> Result<String, Failed> {
        Ok(standing_sections_legacy(
            &self.state.backend,
            &self.state.layout,
            max_chars,
        ))
    }

    fn update_standing_sections(
        &mut self,
        open_questions: &Value,
        timeline: &Value,
        today: &str,
    ) -> Result<Option<String>, Failed> {
        if !self.state.layout.layout.index_enabled {
            return Ok(None);
        }
        let oq = crate::index_support::sanitize_index_ops(open_questions);
        let tl = crate::index_support::sanitize_index_ops(timeline);
        if oq.is_empty() && tl.is_empty() {
            return Ok(None);
        }
        let state = self.state;
        // `CorpusStore.update_standing_sections` is `@serialized`: refuse before enqueueing when the
        // store is closed or the tenant moved to managed storage.
        state
            .serialized(|| standing_sections_txn(state, &oq, &tl, today))
            .map_err(|_| Failed)?
    }
}

fn standing_sections_txn(
    state: &LegacyTenantState,
    oq: &[Value],
    tl: &[Value],
    today: &str,
) -> Result<Option<String>, Failed> {
    let journal = LegacyJournal::open(state.index_db_path.clone()).map_err(|_| Failed)?;
    let idx_path = state.layout.index_path();
    let _ = journal.mark_dirty(&idx_path);
    let oq_json = serde_json::to_string(oq).map_err(|_| Failed)?;
    let tl_json = serde_json::to_string(tl).map_err(|_| Failed)?;
    let payload = write::py_json(&[
        ("open_questions", PyVal::Raw(&oq_json)),
        ("timeline", PyVal::Raw(&tl_json)),
        ("today", PyVal::Str(today)),
    ]);
    let jid = journal
        .enqueue("index_update", &payload)
        .map_err(|_| Failed)?;
    apply_pending_txn(state);
    Ok(Some(jid))
}

struct LegacyAux<'a> {
    client: &'a Client,
    exchange: &'a Budget,
    handle: tokio::runtime::Handle,
}

impl Aux for LegacyAux<'_> {
    fn call(&mut self, budget: AuxBudget, system: &str, prompt: &str) -> Result<AuxReply, Failed> {
        let messages =
            json!([{"role": "system", "content": system}, {"role": "user", "content": prompt}]);
        let maintenance = Budget::new(Some(AUX_STEP_DEADLINE_S), None);
        let b = match budget {
            AuxBudget::Exchange => self.exchange,
            AuxBudget::Maintenance => &maintenance,
        };
        let client = self.client;
        let reply = self
            .handle
            .block_on(b.run(false, Some(AUX_STEP_DEADLINE_S), |p| async move {
                client
                    .chat(&messages, 0.1, Some(2048), None, Some(&p))
                    .await
            }));
        match reply {
            Ok(Ok(r)) => Ok(AuxReply {
                text: r.content,
                truncated: r.truncated,
            }),
            _ => Err(Failed),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_legacy_exchange(
    app: &App,
    setup: &Setup,
    main: &Client,
    aux: &Client,
    state: &LegacyTenantState,
    parsed: &Parsed,
    now: DateTime<FixedOffset>,
    day: NaiveDate,
    session_turns: &mut Vec<Value>,
    mut emit: Option<&mut (dyn FnMut(Value) + Send)>,
) -> Result<Map<String, Value>, ExchangeError> {
    let send = |e: Value, emit: &mut Option<&mut (dyn FnMut(Value) + Send)>| {
        if let Some(f) = emit.as_mut() {
            f(e);
        }
    };
    send(
        json!({"type": "status", "text": "Reading diary entries and memory…"}),
        &mut emit,
    );
    let (memory, standing) = tokio::task::block_in_place(|| {
        reindex_dirty_legacy(app, state);
        (
            memory_text_legacy(&state.backend, &state.layout),
            standing_sections_legacy(&state.backend, &state.layout, 0),
        )
    });
    let pipeline = Pipeline {
        templates: setup.templates.clone(),
    };
    let messages = tokio::task::block_in_place(|| {
        // noevia#2979: no search, no answer. `open` creates a new tenant's missing index tables.
        let unavailable = || ExchangeError::Context(ContextError::SearchUnavailable);
        let embedder = app.save_embedder.get().ok_or_else(unavailable)?;
        let retriever = Retriever::open(
            &state.index_db_path,
            Shared(embedder.clone()),
            DirectPublication,
            RetrievalOptions {
                adopt_on_read: false,
                ..RetrievalOptions::default()
            },
        )
        .map_err(|_| unavailable())?;
        let search = IndexSearch {
            retriever: Mutex::new(retriever),
        };
        let store = LegacyContextStore {
            state,
            memory,
            standing,
        };
        let assembler = Assembler {
            store: &store,
            search: Some(&search),
            cfg: &setup.settings.cfg,
            system_prompt: setup.system_prompt.text().unwrap_or_default(),
            local_reference: String::new(),
        };
        let ex = Exchange {
            assembler: &assembler,
            main,
            aux,
            pipeline: &pipeline,
            max_answer_tokens: setup.settings.max_answer_tokens,
        };
        ex.context(&parsed.last, session_turns, day, &parsed.extra, None)
    })?;
    let budget = Budget::new(None, None);
    send(
        json!({"type": "status", "text": "Generating companion response…"}),
        &mut emit,
    );
    let answered: Answered = {
        let forward: Option<&mut (dyn FnMut(Value) + Send)> = match emit.as_mut() {
            Some(f) => Some(&mut **f),
            None => None,
        };
        answer_messages(
            main,
            setup.settings.max_answer_tokens,
            &messages,
            &budget,
            forward,
        )
        .await?
    };
    let Answered {
        visible, truncated, ..
    } = answered;
    let handle = tokio::runtime::Handle::current();
    let outcome = tokio::task::block_in_place(|| {
        let mut aux_model = LegacyAux {
            client: aux,
            exchange: &budget,
            handle,
        };
        let mut journal = LegacyExchangeJournal {
            state,
            now: now.time(),
        };
        let mut progress = |e: Value| {
            if let Some(f) = emit.as_mut() {
                f(e);
            }
        };
        pipeline.log_exchange(
            &mut aux_model,
            &mut journal,
            &parsed.last,
            &visible,
            "",
            &day.to_string(),
            &mut progress,
        )
    })
    .map_err(|NativeWriteUnavailable| ExchangeError::NativeWriteUnavailable)?;
    if outcome.decision == "logged" {
        tokio::task::block_in_place(|| reindex_dirty_legacy(app, state));
    }
    if matches!(outcome.decision, "logged" | "skipped") {
        session_turns.push(json!({"role": "user", "content": parsed.last}));
        session_turns.push(json!({"role": "companion", "content": visible}));
    }
    let mut result = Map::new();
    result.insert(
        "reply".into(),
        json!(if truncated {
            llm::with_shortened_note(&visible)
        } else {
            visible
        }),
    );
    result.insert("reasoning".into(), json!(""));
    result.insert("decision".into(), json!(outcome.decision));
    result.insert("xid".into(), json!(outcome.xid));
    result.insert("reason".into(), json!(outcome.reason));
    if truncated {
        result.insert("truncated".into(), json!(true));
    }
    Ok(result)
}

async fn handle_chat_completions(
    app: Arc<App>,
    state: Arc<LegacyTenantState>,
    bytes: &[u8],
    headers: &HeaderMap,
) -> Option<Response<Body>> {
    let setup = app
        .legacy_exchange
        .get()
        .or_else(|| app.exchange.get())
        .cloned()?;
    let trace = exchange::trace_requested(headers);
    let parsed = exchange::parse(bytes, trace)?;
    if let Some(resp) = parsed.before_tenant_state() {
        return Some(resp);
    }
    let (now, day) = match &parsed.entry {
        EntryTarget::At(n, d) => (*n, *d),
        EntryTarget::Invalid => {
            if !parsed.stream {
                let sess = app.sessions.get(&state.uid, &parsed.session_id);
                exchange::seed(&sess, &parsed.prior);
            }
            return Some(server::detail(400, INVALID_ENTRY));
        }
    };
    let main_model = exchange::served(&app, false).await;
    let aux_model = exchange::served(&app, true).await;
    let main = exchange::client(&app, &setup, false, main_model)?;
    let aux = exchange::client(&app, &setup, true, aux_model)?;

    if parsed.stream {
        let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(streaming::QUEUE_LIMIT);
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel::<Option<Value>>();
        let handle = tokio::runtime::Handle::current();
        let frames = tx.clone();
        handle.spawn(async move {
            let _ = frames.send(Bytes::from(streaming::STATUS_FRAME)).await;
            loop {
                let next = tokio::time::timeout(
                    Duration::from_secs(streaming::KEEP_ALIVE_AFTER_S),
                    events_rx.recv(),
                )
                .await;
                let frame = match next {
                    Err(_) => streaming::KEEP_ALIVE_FRAME.to_owned(),
                    Ok(None | Some(None)) => break,
                    Ok(Some(Some(event))) => streaming::frame(&event),
                };
                if frames.send(Bytes::from(frame)).await.is_err() {
                    while let Some(Some(_)) = events_rx.recv().await {}
                    break;
                }
            }
        });
        drop(tx);
        let worker = handle.clone();
        let app2 = app.clone();
        handle.spawn_blocking(move || {
            recover_state(&app2, &state);
            let session = app2.sessions.get(&state.uid, &parsed.session_id);
            exchange::seed(&session, &parsed.prior);
            let mut turns = session.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let sink = events_tx.clone();
            let mut emit = |e: Value| {
                if streaming::shown(&e) {
                    let _ = sink.send(Some(e));
                }
            };
            let res = worker.block_on(run_legacy_exchange(
                &app2,
                &setup,
                &main,
                &aux,
                &state,
                &parsed,
                now,
                day,
                &mut turns,
                Some(&mut emit),
            ));
            let last = match &res {
                Ok(r) => {
                    if matches!(
                        r.get("decision").and_then(Value::as_str),
                        Some("logged" | "skipped")
                    ) && turns.len() >= 2
                    {
                        let added = turns.get(turns.len() - 2..).unwrap_or_default().to_vec();
                        let mut shared = session.lock().unwrap_or_else(|e| e.into_inner());
                        shared.extend(added);
                        let excess = shared
                            .len()
                            .saturating_sub(diary_answer::exchange::SESSION_TURNS);
                        shared.drain(..excess);
                    }
                    vec![streaming::result_event(r), streaming::done_event()]
                }
                Err(e) => vec![exchange::failure_event(e)],
            };
            for e in last {
                let _ = events_tx.send(Some(e));
            }
            let _ = events_tx.send(None);
        });
        let mut resp = Response::builder().status(200);
        for (k, v) in streaming::HEADERS {
            resp = resp.header(k, v);
        }
        return Some(resp.body(Body::new(Frames(rx))).unwrap_or_default());
    }

    let app_rec = app.clone();
    let state_rec = state.clone();
    let _ = tokio::task::spawn_blocking(move || recover_state(&app_rec, &state_rec)).await;
    let session = app.sessions.get(&state.uid, &parsed.session_id);
    exchange::seed(&session, &parsed.prior);
    let mut turns = session.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let res = run_legacy_exchange(
        &app, &setup, &main, &aux, &state, &parsed, now, day, &mut turns, None,
    )
    .await;
    match res {
        Ok(r) => {
            if matches!(
                r.get("decision").and_then(Value::as_str),
                Some("logged" | "skipped")
            ) && turns.len() >= 2
            {
                let added = turns.get(turns.len() - 2..).unwrap_or_default().to_vec();
                let mut shared = session.lock().unwrap_or_else(|e| e.into_inner());
                shared.extend(added);
                let excess = shared
                    .len()
                    .saturating_sub(diary_answer::exchange::SESSION_TURNS);
                shared.drain(..excess);
            }
            Some(exchange::completion(&r))
        }
        Err(e) => Some(exchange::failure_response(&e)),
    }
}

// ------------------------------------------------------------------------------- Query & Dispatch

fn query_param(query: &[u8], name: &str) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(query);
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let dk = url_decode_query(k);
        if dk == name {
            return Some(url_decode_query(v));
        }
    }
    None
}

fn url_decode_query(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        if b == b'%' {
            let h = bytes.get(i + 1).and_then(|c| (*c as char).to_digit(16));
            let l = bytes.get(i + 2).and_then(|c| (*c as char).to_digit(16));
            if let (Some(h), Some(l)) = (h, l) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn dispatch_blocking(
    app: &App,
    route: LegacyRoute,
    query: &[u8],
    state: &LegacyTenantState,
    descriptor: Option<&Map<String, Value>>,
    body: Option<&Map<String, Value>>,
) -> Response<Body> {
    match route {
        LegacyRoute::Months => match list_months_legacy(state) {
            Ok(months) => server::json_response(200, &json!({ "months": months })),
            Err(_) => server::decline(),
        },
        LegacyRoute::Day => {
            if let Some(month) = query_param(query, "month").filter(|m| !m.is_empty()) {
                let valid = month.len() == 7
                    && month.as_bytes().get(4) == Some(&b'-')
                    && month
                        .bytes()
                        .enumerate()
                        .all(|(i, b)| i == 4 || b.is_ascii_digit());
                if !valid {
                    return server::error(400, "month must be YYYY-MM");
                }
                let year: i32 = month.get(..4).and_then(|s| s.parse().ok()).unwrap_or(0);
                let mon: u32 = month.get(5..7).and_then(|s| s.parse().ok()).unwrap_or(0);
                if !(1..=12).contains(&mon) {
                    return server::error(400, "month out of range");
                }
                let log = read_month_text_legacy(&state.backend, &state.layout, year, mon, true);
                return server::json_response(
                    200,
                    &json!({
                        "month": month,
                        "log": log,
                        "standing": "",
                    }),
                );
            }
            let tz = query_param(query, "tz");
            let day = server::today_for_tz(tz.as_deref());
            let today_log = day_text_legacy(&state.backend, &state.layout, day, 12_000, true);
            let standing = standing_sections_legacy(&state.backend, &state.layout, 4_000);
            server::json_response(
                200,
                &json!({
                    "day": day.format("%Y-%m-%d").to_string(),
                    "today_log": today_log,
                    "standing": standing,
                }),
            )
        }
        LegacyRoute::Files => {
            let path = query_param(query, "path").unwrap_or_default();
            handle_files(state, &path)
        }
        LegacyRoute::ReadFile => match body {
            Some(map) => handle_read_file(state, map),
            None => server::decline(),
        },
        LegacyRoute::StorageStatus => handle_storage_status(state, descriptor),
        LegacyRoute::ExternalSources => match app.external_sources.as_ref() {
            Some(paths) => server::external_sources_response(paths),
            None => server::decline(),
        },
        LegacyRoute::WorkspaceExport => handle_workspace_export(app, state),
        LegacyRoute::PutFile => match body {
            Some(map) => handle_put_file(app, state, map),
            None => server::decline(),
        },
        LegacyRoute::Directory => match body {
            Some(map) => handle_directory(state, map),
            None => server::decline(),
        },
        LegacyRoute::Append => match body {
            Some(map) => match writes::append_validate(map) {
                Ok(req) => handle_append(app, state, &req),
                Err(reply) => server::reply(reply),
            },
            None => server::decline(),
        },
        LegacyRoute::Edit => match body {
            Some(map) => match writes::edit_model(map) {
                Some(req) => handle_edit(app, state, &req),
                None => server::decline(),
            },
            None => server::decline(),
        },
        LegacyRoute::ExternalImport => match body {
            Some(map) => match writes::import_model(map) {
                Some(req) => handle_external_import(app, state, &req),
                None => server::decline(),
            },
            None => server::decline(),
        },
        LegacyRoute::ChatCompletions | LegacyRoute::StorageImport => server::decline(),
    }
}

// ------------------------------------------------------------------------------- S5b: POST /api/storage-import

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManagedCheck {
    Inactive,
    Active,
    Unavailable(&'static str),
}

/// Inspect `users/<uid>` for managed activation state and marker/identity consistency, matching
/// Python `ManagedCorpusBackend.__init__` and `ManagedCorpusBackend.active()`. Read-only; never
/// creates files.
fn check_managed_state(tenant_root: &Path, uid: &str) -> ManagedCheck {
    let marker = tenant_root.join("managed-diary.active");
    let db_path = tenant_root.join("managed-diary.db");
    let marker_exists = marker.exists();
    if marker_exists {
        let Ok(identity) = std::fs::read(&marker) else {
            return ManagedCheck::Unavailable(IMPORT_MISSING_OR_WRONG_IDENTITY);
        };
        if !db_path.is_file() || identity != uid.as_bytes() {
            return ManagedCheck::Unavailable(IMPORT_MISSING_OR_WRONG_IDENTITY);
        }
    }
    if db_path.is_file() {
        let Ok((has_meta, tenant, active)) = probe_managed_db(&db_path) else {
            return if marker_exists {
                ManagedCheck::Unavailable(IMPORT_INCOMPLETE_ACTIVATION)
            } else {
                ManagedCheck::Inactive
            };
        };
        if has_meta {
            if let Some(ref existing) = tenant {
                if existing != uid {
                    return ManagedCheck::Unavailable(IMPORT_TENANT_MISMATCH);
                }
            }
            if active.as_deref() == Some("1") {
                return ManagedCheck::Active;
            }
            if marker_exists {
                return ManagedCheck::Unavailable(IMPORT_INCOMPLETE_ACTIVATION);
            }
        } else if marker_exists {
            return ManagedCheck::Unavailable(IMPORT_INCOMPLETE_ACTIVATION);
        }
    }
    ManagedCheck::Inactive
}

type ManagedProbe = (bool, Option<String>, Option<String>);

/// Read `meta` presence, `meta.tenant` and `meta.active` of an existing `managed-diary.db`.
/// Read-only first; a hot rollback journal left by a writer that died mid-transaction (which a
/// read-only handle may not roll back) is recovered through one read-write open of the existing
/// file, never created here (`managed_storage.py` `db()` mode=rw, `backup::pending`).
fn probe_managed_db(db_path: &Path) -> rusqlite::Result<ManagedProbe> {
    let probe = |conn: &Connection| -> rusqlite::Result<ManagedProbe> {
        let has_meta = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='meta'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !has_meta {
            return Ok((false, None, None));
        }
        let meta = |key: &str| -> rusqlite::Result<Option<String>> {
            conn.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
                .optional()
        };
        Ok((true, meta("tenant")?, meta("active")?))
    };
    let read = |flags: rusqlite::OpenFlags| -> rusqlite::Result<ManagedProbe> {
        let conn = Connection::open_with_flags(
            db_path,
            flags | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(30))?;
        probe(&conn)
    };
    match read(rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK =>
        {
            read(rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        }
        other => other,
    }
}

/// A validated `fingerprint` of `POST /api/storage-import`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ImportFingerprint {
    /// A JSON string; compared with the snapshot fingerprint.
    Text(String),
    /// A JSON integer whose `str()` matches the pattern: Python compares the `int` with the
    /// snapshot's `str` fingerprint, which never matches (409 "Source files changed").
    NonText,
}

fn is_fingerprint_text(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Validate `POST /api/storage-import` JSON body, matching Python `api_storage_import`:
/// - must be a JSON object
/// - if `"fingerprint"` is present, `str(body["fingerprint"])` must match `^[0-9a-f]{64}$`.
///
/// Only a 64-digit JSON integer literal can coerce to a match (`str()` of a float, a bool or
/// `None` never does), and such a number does not fit `f64` exactly, so the literal text is
/// re-read from `raw` (the last duplicate key wins, as in `json.loads`).
fn parse_storage_import_request(
    val: &Value,
    raw: &[u8],
) -> Result<Option<ImportFingerprint>, Box<Response<Body>>> {
    let invalid = || Box::new(server::detail(400, IMPORT_INVALID_REQUEST));
    let Some(map) = val.as_object() else {
        return Err(invalid());
    };
    match map.get("fingerprint") {
        None => Ok(None),
        Some(Value::String(s)) if is_fingerprint_text(s) => {
            Ok(Some(ImportFingerprint::Text(s.clone())))
        }
        Some(Value::Number(_)) => {
            let literal =
                serde_json::from_slice::<BTreeMap<String, Box<serde_json::value::RawValue>>>(raw)
                    .ok()
                    .and_then(|m| m.get("fingerprint").map(|v| v.get().trim().to_owned()));
            match literal {
                Some(text) if is_fingerprint_text(&text) => Ok(Some(ImportFingerprint::NonText)),
                _ => Err(invalid()),
            }
        }
        Some(_) => Err(invalid()),
    }
}

enum ActivateError {
    BackupUncertain,
    Conflict(String),
    Unavailable(&'static str),
    Internal,
}

fn remove_sqlite_files(db_path: &Path) {
    let _ = std::fs::remove_file(db_path);
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut p = db_path.as_os_str().to_os_string();
        p.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(p));
    }
}

/// Atomically populate `managed-diary.db` with `files`, `directories`, and `meta` (`active = 1`)
/// and write/fsync `managed-diary.active`. Rolls back and cleans up on any error so a half-activated
/// managed DB is never left behind. Caller holds the tenant writer slot and `FileMigrationGate`.
fn activate_managed(
    tenant_root: &Path,
    uid: &str,
    files: &BTreeMap<String, Vec<u8>>,
    settings: &Map<String, Value>,
    directories: &[String],
) -> Result<(), ActivateError> {
    for path in files.keys() {
        if !crate::managed::safe_key(path) {
            return Err(ActivateError::Conflict("Invalid corpus path".into()));
        }
    }
    for dir in directories {
        if !crate::managed::safe_key(dir) {
            return Err(ActivateError::Conflict("Invalid corpus path".into()));
        }
    }
    std::fs::create_dir_all(tenant_root).map_err(|_| ActivateError::Internal)?;
    let marker = tenant_root.join("managed-diary.active");
    let db_path = tenant_root.join("managed-diary.db");
    if marker.exists() {
        let ok_marker = db_path.is_file()
            && std::fs::read(&marker)
                .ok()
                .is_some_and(|b| b == uid.as_bytes());
        if !ok_marker {
            return Err(ActivateError::Unavailable(IMPORT_MISSING_OR_WRONG_IDENTITY));
        }
    }
    let db_existed = db_path.exists();
    let mut conn = Connection::open(&db_path).map_err(|_| ActivateError::Internal)?;
    let mut marker_created = false;
    let mut commit_attempted = false;
    let res: Result<(), ActivateError> = (|| {
        conn.busy_timeout(Duration::from_secs(30))
            .map_err(|_| ActivateError::Internal)?;
        conn.execute_batch("PRAGMA synchronous=FULL;")
            .map_err(|_| ActivateError::Internal)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| ActivateError::Internal)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS files(path TEXT PRIMARY KEY, data BLOB NOT NULL, version TEXT NOT NULL, updated REAL NOT NULL);
             CREATE TABLE IF NOT EXISTS directories(path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS workspace_imports(fingerprint TEXT PRIMARY KEY, destination TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS workspace_index_outbox(path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS backups(destination TEXT PRIMARY KEY, generation INTEGER NOT NULL DEFAULT -1,
                 last_success REAL, retry_at REAL NOT NULL DEFAULT 0, failures INTEGER NOT NULL DEFAULT 0, error TEXT);",
        )
        .map_err(|_| ActivateError::Internal)?;
        let backup_pending: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM meta WHERE key='backup_effect_pending')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(true);
        if backup_pending {
            return Err(ActivateError::BackupUncertain);
        }
        let existing_tenant: Option<String> = tx
            .query_row("SELECT value FROM meta WHERE key='tenant'", [], |r| {
                r.get(0)
            })
            .optional()
            .unwrap_or(None);
        if let Some(ref existing) = existing_tenant {
            if existing != uid {
                return Err(ActivateError::Unavailable(IMPORT_TENANT_MISMATCH));
            }
        }
        let existing_active: Option<String> = tx
            .query_row("SELECT value FROM meta WHERE key='active'", [], |r| {
                r.get(0)
            })
            .optional()
            .unwrap_or(None);
        if existing_active.as_deref() == Some("1") {
            return Err(ActivateError::Conflict(IMPORT_ALREADY_ACTIVE.into()));
        }
        if marker.exists() {
            return Err(ActivateError::Unavailable(IMPORT_INCOMPLETE_ACTIVATION));
        }
        let has_files: bool = tx
            .query_row("SELECT EXISTS(SELECT 1 FROM files LIMIT 1)", [], |r| {
                r.get(0)
            })
            .unwrap_or(true);
        if has_files {
            return Err(ActivateError::Conflict(IMPORT_ALREADY_EXISTS.into()));
        }

        let now = write::now_epoch();
        let now_str = write::py_float(now).unwrap_or_else(|| now.to_string());
        let due_str = write::py_float(now + MANAGED_DEBOUNCE_S)
            .unwrap_or_else(|| (now + MANAGED_DEBOUNCE_S).to_string());
        let settings_json =
            diary_corpus_backend::py::dumps_sorted(&Value::Object(settings.clone()));

        tx.execute(
            "INSERT OR REPLACE INTO meta VALUES (?1, ?2)",
            params!["tenant", uid],
        )
        .map_err(|_| ActivateError::Internal)?;
        for (path, data) in files {
            let version = sha256_hex(data);
            tx.execute(
                "INSERT INTO files VALUES (?1, ?2, ?3, ?4)",
                params![path, data.as_slice(), version, now],
            )
            .map_err(|_| ActivateError::Internal)?;
        }
        for directory in directories {
            tx.execute("INSERT INTO directories VALUES (?1)", params![directory])
                .map_err(|_| ActivateError::Internal)?;
        }
        for (k, v) in [
            ("snapshot_time", now_str.as_str()),
            ("settings", settings_json.as_str()),
            ("generation", "1"),
            ("due", due_str.as_str()),
            ("active", "1"),
        ] {
            tx.execute("INSERT OR REPLACE INTO meta VALUES (?1, ?2)", params![k, v])
                .map_err(|_| ActivateError::Internal)?;
        }

        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&marker)
                .map_err(|_| ActivateError::Internal)?;
            marker_created = true;
            f.write_all(uid.as_bytes())
                .and_then(|()| f.flush())
                .and_then(|()| f.sync_all())
                .map_err(|_| ActivateError::Internal)?;
            if let Ok(dir) = std::fs::File::open(tenant_root) {
                let _ = dir.sync_all();
            }
        }

        commit_attempted = true;
        tx.commit().map_err(|_| ActivateError::Internal)?;
        Ok(())
    })();
    if res.is_err() {
        drop(conn);
        if undo_failed_activation(
            tenant_root,
            uid,
            marker_created,
            db_existed,
            commit_attempted,
        ) {
            return Ok(());
        }
    }
    res
}

/// Clean up after `activate_managed` failed; returns `true` when the activation is durable after
/// all. A failed COMMIT may still have made `active = 1` durable, so before undoing anything the
/// database is read back: an active database never loses its marker. When that read fails the
/// outcome is unknown and both are kept, which reads as an incomplete activation (503, review the
/// staged database) instead of a guess. A removed marker is made durable by an fsync of the
/// tenant directory.
fn undo_failed_activation(
    tenant_root: &Path,
    uid: &str,
    marker_created: bool,
    db_existed: bool,
    commit_attempted: bool,
) -> bool {
    let marker = tenant_root.join("managed-diary.active");
    let db_path = tenant_root.join("managed-diary.db");
    if commit_attempted {
        match probe_managed_db(&db_path) {
            Ok((true, Some(tenant), Some(active))) if tenant == uid && active == "1" => {
                return true;
            }
            Ok(_) => {}
            Err(_) => {
                eprintln!(
                    "noevia-diary: storage import commit outcome unknown; activation left for review"
                );
                return false;
            }
        }
    }
    if marker_created {
        let _ = std::fs::remove_file(&marker);
        if let Ok(dir) = std::fs::File::open(tenant_root) {
            let _ = dir.sync_all();
        }
    }
    if !db_existed {
        remove_sqlite_files(&db_path);
    }
    false
}

/// If `managed-index.db` already exists (rare on fresh cutover; Python normally creates it on
/// first managed open with `dirty_on_recover=True`), drain any outbox entries and mark all
/// imported `.md` documents dirty in a single batched transaction.
fn sync_existing_managed_index(
    tenant_root: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    held: &write::WriteGuard<'_>,
) -> Result<(), &'static str> {
    let managed_idx = tenant_root.join("managed-index.db");
    if !managed_idx.is_file() {
        return Ok(());
    }
    let journal = write::Journal::open(&managed_idx, held).map_err(|_| "index journal open")?;
    let managed_db = tenant_root.join("managed-diary.db");
    let conn = Connection::open_with_flags(
        &managed_db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| "managed database open")?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|_| "managed database open")?;
    let outbox: Vec<String> = conn
        .prepare("SELECT path FROM workspace_index_outbox")
        .and_then(|mut s| {
            s.query_map([], |r| r.get::<_, String>(0))
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        })
        .map_err(|_| "index outbox read")?;
    for path in outbox {
        // An outbox row is removed only once its document is marked dirty, so a failure leaves
        // it for the next managed open to drain.
        journal.mark_dirty(&path).map_err(|_| "index outbox mark")?;
        conn.execute(
            "DELETE FROM workspace_index_outbox WHERE path = ?1",
            [&path],
        )
        .map_err(|_| "index outbox clear")?;
    }
    let docs: Vec<String> = files
        .keys()
        .filter(|p| p.to_ascii_lowercase().ends_with(".md"))
        .cloned()
        .collect();
    if !docs.is_empty() {
        journal
            .mark_dirty_batch(&docs)
            .map_err(|_| "index mark imported")?;
    }
    Ok(())
}

fn handle_storage_import_already_active(
    app: &App,
    tenant_root: &Path,
    uid: &str,
) -> Response<Body> {
    match app
        .writers
        .with_lock_as(uid, None, app.write_wait, |_held| {
            let gate = FileMigrationGate::new(tenant_root.to_path_buf());
            let mut result = None;
            let lock_res = gate.locked(&mut || {
                // Python order: managed construction (marker, identity, activation) before the
                // backup intent, so a schema-less database never reads as backup-uncertain.
                let managed = check_managed_state(tenant_root, uid);
                if let ManagedCheck::Unavailable(msg) = managed {
                    result = Some(server::detail(503, msg));
                    return Ok(());
                }
                if crate::backup::pending(tenant_root) {
                    result = Some(crate::backup::uncertain());
                    return Ok(());
                }
                result = Some(match managed {
                    ManagedCheck::Active => server::detail(409, IMPORT_ALREADY_ACTIVE),
                    ManagedCheck::Unavailable(msg) => server::detail(503, msg),
                    ManagedCheck::Inactive => server::decline(),
                });
                Ok(())
            });
            match lock_res {
                Ok(()) => result.unwrap_or_else(server::internal_error),
                Err(_) => server::internal_error(),
            }
        }) {
        Ok(resp) => resp,
        Err(write::Refused::Busy) => server::reply(workspace::Reply::Busy),
        Err(write::Refused::Fenced) => {
            if app.writers.is_deleted_natively(uid) {
                server::detail(410, "tenant deleted")
            } else {
                server::decline()
            }
        }
    }
}

enum StorageImportStep {
    Respond(Response<Body>),
    Activated { file_count: usize },
}

fn perform_storage_import(
    app: &App,
    state: &LegacyTenantState,
    fingerprint: Option<&ImportFingerprint>,
) -> (Response<Body>, bool) {
    let locked_result = app
        .writers
        .with_lock_as(&state.uid, None, app.write_wait, |held| {
            let write_guard = state.write_lock.lock().unwrap_or_else(|e| e.into_inner());
            let step = state.backend.migration_locked(|| {
                let managed = check_managed_state(&state.tenant_root, &state.uid);
                if let ManagedCheck::Unavailable(msg) = managed {
                    return Ok(StorageImportStep::Respond(server::detail(503, msg)));
                }
                if crate::backup::pending(&state.tenant_root) {
                    return Ok(StorageImportStep::Respond(crate::backup::uncertain()));
                }
                match managed {
                    ManagedCheck::Unavailable(msg) => {
                        return Ok(StorageImportStep::Respond(server::detail(503, msg)));
                    }
                    ManagedCheck::Active => {
                        return Ok(StorageImportStep::Respond(server::detail(
                            409,
                            IMPORT_ALREADY_ACTIVE,
                        )));
                    }
                    ManagedCheck::Inactive => {}
                }
                if state.closed.load(Ordering::SeqCst) {
                    return Ok(StorageImportStep::Respond(server::detail(
                        503,
                        STORE_CLOSED,
                    )));
                }
                let journal = LegacyJournal::open(state.index_db_path.clone())
                    .map_err(BackendError::Runtime)?;
                if journal.pending_count().unwrap_or(1) != 0 {
                    return Ok(StorageImportStep::Respond(server::detail(
                        409,
                        IMPORT_PENDING_WRITES,
                    )));
                }
                let (files, report) = diary_corpus_backend::snapshot::snapshot(
                    state.backend.as_corpus_backend(),
                    &state.layout.remote_root,
                    false,
                )?;
                let Some(expected_fp) = fingerprint else {
                    return Ok(StorageImportStep::Respond(server::json_response(
                        200,
                        &report.to_json(),
                    )));
                };
                if !matches!(expected_fp, ImportFingerprint::Text(fp) if *fp == report.fingerprint)
                {
                    return Ok(StorageImportStep::Respond(server::detail(
                        409,
                        IMPORT_SOURCE_CHANGED,
                    )));
                }
                let (verified, second) = diary_corpus_backend::snapshot::snapshot(
                    state.backend.as_corpus_backend(),
                    &state.layout.remote_root,
                    false,
                )?;
                if second.fingerprint != report.fingerprint {
                    return Ok(StorageImportStep::Respond(server::detail(
                        409,
                        IMPORT_VERIFY_CHANGED,
                    )));
                }
                match activate_managed(
                    &state.tenant_root,
                    &state.uid,
                    &verified,
                    &state.activation_settings,
                    &second.directories,
                ) {
                    Ok(()) => {
                        // Activation is already durable, so the import still succeeds; an index
                        // step that failed is reported by a static code only (no paths).
                        if let Err(code) =
                            sync_existing_managed_index(&state.tenant_root, &verified, held)
                        {
                            eprintln!("noevia-diary: storage import index sync deferred: {code}");
                        }
                        state.closed.store(true, Ordering::SeqCst);
                        state.backend.close();
                        Ok(StorageImportStep::Activated {
                            file_count: files.len(),
                        })
                    }
                    Err(ActivateError::BackupUncertain) => {
                        Ok(StorageImportStep::Respond(crate::backup::uncertain()))
                    }
                    Err(ActivateError::Conflict(msg)) => {
                        Ok(StorageImportStep::Respond(server::detail(409, &msg)))
                    }
                    Err(ActivateError::Unavailable(msg)) => {
                        Ok(StorageImportStep::Respond(server::detail(503, msg)))
                    }
                    Err(ActivateError::Internal) => {
                        Ok(StorageImportStep::Respond(server::internal_error()))
                    }
                }
            });
            drop(write_guard);
            match step {
                Ok(StorageImportStep::Respond(resp)) => (resp, false),
                Ok(StorageImportStep::Activated { file_count }) => {
                    app.legacy_tenants.evict_tenant(&state.uid);
                    crate::recovery::unserve(app, &state.uid);
                    app.writers.note_native_write(&state.uid);
                    (
                        server::json_response(
                            200,
                            &json!({
                                "imported": true,
                                "fileCount": file_count,
                            }),
                        ),
                        true,
                    )
                }
                Err(BackendError::Value(msg)) => (server::detail(409, &msg), false),
                Err(err) => {
                    if let Some(f) = state.backend.classify(&err) {
                        (f.into_response(), false)
                    } else {
                        (server::internal_error(), false)
                    }
                }
            }
        });
    match locked_result {
        Ok(res) => res,
        Err(write::Refused::Busy) => (server::reply(workspace::Reply::Busy), false),
        Err(write::Refused::Fenced) => (
            if app.writers.is_deleted_natively(&state.uid) {
                server::detail(410, "tenant deleted")
            } else {
                server::decline()
            },
            false,
        ),
    }
}

async fn handle_storage_import_request(
    front: Option<&Arc<Front>>,
    app: &Arc<App>,
    headers: &HeaderMap,
    asserted: bool,
    uid: &str,
    body_bytes: &[u8],
) -> Option<Response<Body>> {
    let val = match serde_json::from_slice::<Value>(body_bytes) {
        Ok(v) => v,
        Err(_) => return None,
    };
    let fingerprint = match parse_storage_import_request(&val, body_bytes) {
        Ok(fp) => fp,
        Err(resp) => return Some(*resp),
    };
    let handle = tokio::runtime::Handle::current();
    let app_b = app.clone();
    let headers_b = headers.clone();
    let uid_b = uid.to_owned();
    let outcome = tokio::task::spawn_blocking(move || -> Option<(Response<Body>, bool)> {
        let storage_header = server::header(&headers_b, "x-cowork-storage");
        if storage_header.len() > MAX_STORAGE_HEADER_LEN {
            return Some((
                server::detail(413, "X-Cowork-Storage header too large"),
                false,
            ));
        }
        let descriptor = match server::strict_descriptor(&storage_header) {
            Ok(d) => d,
            Err(()) => return None,
        };
        if let Err(resp) = storage_credential(&app_b, descriptor.as_ref(), &uid_b) {
            return Some((*resp, false));
        }
        if app_b.writers.is_deleted_natively(&uid_b) {
            return Some((server::detail(410, "tenant deleted"), false));
        }
        let tenant_root = app_b.data_root.join("users").join(&uid_b);
        let managed = check_managed_state(&tenant_root, &uid_b);
        if let ManagedCheck::Unavailable(msg) = managed {
            return Some((server::detail(503, msg), false));
        }
        if crate::backup::pending(&tenant_root) {
            return Some((crate::backup::uncertain(), false));
        }
        match managed {
            ManagedCheck::Unavailable(msg) => return Some((server::detail(503, msg), false)),
            ManagedCheck::Active => {
                let resp = handle_storage_import_already_active(&app_b, &tenant_root, &uid_b);
                return Some((resp, false));
            }
            ManagedCheck::Inactive => {}
        }
        match resolve_tenant(
            &app_b,
            LegacyRoute::StorageImport,
            &headers_b,
            asserted,
            true,
            handle,
        ) {
            ResolveResult::Managed => {
                let resp = handle_storage_import_already_active(&app_b, &tenant_root, &uid_b);
                Some((resp, false))
            }
            ResolveResult::Decline => None,
            ResolveResult::Respond(resp) => Some((resp, false)),
            ResolveResult::Ready { state, .. } => {
                Some(perform_storage_import(&app_b, &state, fingerprint.as_ref()))
            }
        }
    })
    .await
    .ok()??;
    let (resp, activated) = outcome;
    if activated {
        if let Some(f) = front {
            f.forget(uid);
        }
    }
    if resp.status().as_u16() == 421 && resp.headers().contains_key(server::DECLINE_HEADER) {
        None
    } else {
        Some(resp)
    }
}

fn raw_json(status: u16, body: &'static [u8]) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap_or_default()
}

/// True when a non-managed tenant is a brand-new local account with no existing corpus,
/// index DB, dedicated volume, or non-local storage descriptor (Python auto-activates managed:
/// `not (storage and storage.get("kind") != "local")`). A malformed or non-object
/// `X-Cowork-Storage` never counts as fresh (#3378 R2).
pub(crate) fn is_fresh_tenant(
    app: &App,
    uid: &str,
    storage_header: &str,
    legacy_owner_hdr: bool,
) -> bool {
    let legacy_owner = legacy_owner_hdr
        || (!app.legacy_user_id.is_empty() && uid == app.legacy_user_id.to_ascii_lowercase());
    if legacy_owner {
        return false;
    }
    if !crate::standalone::descriptor_allows_fresh(storage_header) {
        return false;
    }
    let volumes_env = std::env::var("DIARY_LOCAL_VOLUMES").ok();
    if !matches!(tenant_volume(volumes_env.as_deref(), uid), Ok(None)) {
        return false;
    }
    let tenant_root = app.data_root.join("users").join(uid);
    if tenant_root.join("index.db").exists() {
        return false;
    }
    let corpus_dir = tenant_root.join("corpus");
    let has_local_files = std::fs::read_dir(&corpus_dir)
        .ok()
        .is_some_and(|mut it| it.next().is_some());
    !has_local_files
}

/// Activate an empty app-managed diary for a fresh standalone tenant (mirrors Python
/// `_build_tenant_state_locked` calling `managed.activate({}, corpus_settings(cfg))`).
/// Caller holds the tenant writer slot.
pub(crate) fn activate_empty_managed_tenant(app: &App, uid: &str) -> Result<(), &'static str> {
    let tenant_root = app.data_root.join("users").join(uid);
    let gate = FileMigrationGate::new(tenant_root.clone());
    let mut result: Result<(), &'static str> = Ok(());
    gate.locked(&mut || {
        if is_managed_tenant_root(&tenant_root) {
            return Ok(());
        }
        let settings = base_activation_settings(&app.corpus);
        let empty_files = BTreeMap::new();
        result = match activate_managed(&tenant_root, uid, &empty_files, &settings, &[]) {
            Ok(()) | Err(ActivateError::Conflict(_)) => Ok(()),
            Err(_) => Err("activate_failed"),
        };
        Ok(())
    })
    .map_err(|_| "migration_lock")?;
    result
}

/// Handle a non-managed tenant request from `front::public` when `DIARY_RUST_LEGACY_STORAGE=1`.
/// Returns `None` for managed tenants, fresh accounts, or declined requests (leaving `buffered`
/// intact for downstream managed routes or child forwarding).
#[allow(clippy::too_many_arguments)]
pub async fn handle_front(
    front: &Arc<Front>,
    app: &Arc<App>,
    route: LegacyRoute,
    query: &[u8],
    headers: &HeaderMap,
    asserted: bool,
    buffered: &mut Option<Bytes>,
    stream: &mut Option<Body>,
) -> Option<Response<Body>> {
    // Fast-path check: only take UUID tenants (and non-managed tenants for non-import routes).
    let header_uid = server::header(headers, "x-cowork-user-id");
    let raw_uid = if header_uid.is_empty() {
        app.legacy_user_id.clone()
    } else {
        header_uid
    };
    if !server::is_uuid(&raw_uid) {
        if app.standalone && route == LegacyRoute::StorageImport {
            match server::check_auth(app, headers) {
                Err(()) => return Some(server::internal_error()),
                Ok(false) => return Some(server::detail(401, "unauthorized")),
                Ok(true) => {}
            }
            return Some(server::detail(400, "missing or invalid X-Cowork-User-ID"));
        }
        return None;
    }
    let uid = raw_uid.to_ascii_lowercase();
    let deleted_natively = app.writers.is_deleted_natively(&uid);
    if app.writers.is_fenced(&uid) && !deleted_natively {
        return None;
    }
    if route != LegacyRoute::StorageImport && is_managed_tenant(&app.data_root, &uid) {
        return None;
    }

    // For body-bearing routes, read the JSON body only after confirming auth (unless already buffered).
    let body_bytes = if route.reads_body() {
        match server::check_auth(app, headers) {
            Err(()) => return Some(server::internal_error()),
            Ok(false) => {
                return Some(if route == LegacyRoute::ChatCompletions {
                    server::json_response(
                        401,
                        &json!({"error": {"message": "unauthorized", "type": "auth_error"}}),
                    )
                } else if route.uses_detail_401() {
                    server::detail(401, "unauthorized")
                } else {
                    server::error(401, "unauthorized")
                });
            }
            Ok(true) => {}
        }
        if !app.tenant_key.is_empty() && !asserted {
            return Some(server::detail(401, "tenant assertion required"));
        }
        // Storage import answers 410 only after its X-Cowork-Storage checks (Python
        // `_tenant_state`: 413/400 before 410), in `handle_storage_import_request`.
        if deleted_natively && route != LegacyRoute::StorageImport {
            return Some(server::detail(410, "tenant deleted"));
        }
        let bytes = match (buffered.take(), stream.take()) {
            (Some(b), _) => b,
            (None, Some(s)) => {
                match tokio::time::timeout(BODY_DEADLINE, axum::body::to_bytes(s, server::MAX_BODY))
                    .await
                {
                    Ok(Ok(b)) => b,
                    Ok(Err(_)) => return Some(raw_json(413, TOO_LARGE)),
                    Err(_) => return Some(raw_json(408, BODY_TIMEOUT)),
                }
            }
            (None, None) => Bytes::new(),
        };
        *buffered = Some(bytes.clone());
        Some(bytes)
    } else {
        None
    };

    if route == LegacyRoute::StorageImport {
        return handle_storage_import_request(
            Some(front),
            app,
            headers,
            asserted,
            &uid,
            body_bytes.as_deref().unwrap_or_default(),
        )
        .await;
    }

    let parsed_json: Option<Map<String, Value>> =
        if route.reads_body() && route != LegacyRoute::ChatCompletions {
            match serde_json::from_slice::<Value>(body_bytes.as_deref().unwrap_or_default()) {
                Ok(Value::Object(map)) => Some(map),
                // Let FastAPI produce exact 422 validation payload for malformed write/read bodies.
                _ if app.standalone => return Some(crate::standalone::invalid_body_422()),
                _ => return None,
            }
        } else {
            None
        };

    let recover = !matches!(
        route,
        LegacyRoute::StorageStatus | LegacyRoute::WorkspaceExport | LegacyRoute::ChatCompletions
    );
    let handle = tokio::runtime::Handle::current();
    let (app_r, headers_r) = (app.clone(), headers.clone());
    let resolved = tokio::task::spawn_blocking(move || {
        resolve_tenant(&app_r, route, &headers_r, asserted, recover, handle)
    })
    .await
    .ok()?;
    let (state, descriptor) = match resolved {
        ResolveResult::Managed | ResolveResult::Decline => return None,
        ResolveResult::Respond(resp) => return Some(resp),
        ResolveResult::Ready { state, descriptor } => (state, descriptor),
    };

    if route == LegacyRoute::ChatCompletions {
        let bytes = body_bytes.unwrap_or_default();
        return handle_chat_completions(app.clone(), state, &bytes, headers).await;
    }

    let app2 = app.clone();
    let q = query.to_vec();
    let resp = tokio::task::spawn_blocking(move || {
        dispatch_blocking(
            &app2,
            route,
            &q,
            &state,
            descriptor.as_ref(),
            parsed_json.as_ref(),
        )
    })
    .await
    .ok()?;
    if resp.status().as_u16() == 421 && resp.headers().contains_key(server::DECLINE_HEADER) {
        None
    } else {
        Some(resp)
    }
}

/// Handle a non-managed tenant request from `server::handle` when `DIARY_RUST_LEGACY_STORAGE=1`.
pub async fn handle_server(
    app: &Arc<App>,
    route: LegacyRoute,
    query: &[u8],
    headers: &HeaderMap,
    asserted: bool,
    bytes: Option<Bytes>,
) -> Option<Response<Body>> {
    let header_uid = server::header(headers, "x-cowork-user-id");
    let raw_uid = if header_uid.is_empty() {
        app.legacy_user_id.clone()
    } else {
        header_uid
    };
    if !server::is_uuid(&raw_uid) {
        return None;
    }
    let uid = raw_uid.to_ascii_lowercase();
    let deleted_natively = app.writers.is_deleted_natively(&uid);
    if app.writers.is_fenced(&uid) && !deleted_natively {
        return None;
    }
    if route == LegacyRoute::StorageImport {
        match server::check_auth(app, headers) {
            Err(()) => return Some(server::internal_error()),
            Ok(false) => return Some(server::detail(401, "unauthorized")),
            Ok(true) => {}
        }
        if !app.tenant_key.is_empty() && !asserted {
            return Some(server::detail(401, "tenant assertion required"));
        }
        return handle_storage_import_request(
            None,
            app,
            headers,
            asserted,
            &uid,
            bytes.as_deref().unwrap_or_default(),
        )
        .await;
    }
    if is_managed_tenant(&app.data_root, &uid) {
        return None;
    }
    let parsed_json: Option<Map<String, Value>> =
        if route.reads_body() && route != LegacyRoute::ChatCompletions {
            match serde_json::from_slice::<Value>(bytes.as_deref().unwrap_or_default()) {
                Ok(Value::Object(map)) => Some(map),
                _ => return None,
            }
        } else {
            None
        };
    let recover = !matches!(
        route,
        LegacyRoute::StorageStatus | LegacyRoute::WorkspaceExport | LegacyRoute::ChatCompletions
    );
    let handle = tokio::runtime::Handle::current();
    let (app_r, headers_r) = (app.clone(), headers.clone());
    let resolved = tokio::task::spawn_blocking(move || {
        resolve_tenant(&app_r, route, &headers_r, asserted, recover, handle)
    })
    .await
    .ok()?;
    let (state, descriptor) = match resolved {
        ResolveResult::Managed | ResolveResult::Decline => return None,
        ResolveResult::Respond(resp) => return Some(resp),
        ResolveResult::Ready { state, descriptor } => (state, descriptor),
    };
    if route == LegacyRoute::ChatCompletions {
        let raw = bytes.unwrap_or_default();
        return handle_chat_completions(app.clone(), state, &raw, headers).await;
    }
    let app2 = app.clone();
    let q = query.to_vec();
    let resp = tokio::task::spawn_blocking(move || {
        dispatch_blocking(
            &app2,
            route,
            &q,
            &state,
            descriptor.as_ref(),
            parsed_json.as_ref(),
        )
    })
    .await
    .ok()?;
    if resp.status().as_u16() == 421 && resp.headers().contains_key(server::DECLINE_HEADER) {
        None
    } else {
        Some(resp)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::config;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::Router;
    use chrono::TimeZone;
    use std::sync::atomic::AtomicUsize;
    use tempfile::TempDir;

    fn b64url_json(v: &Value) -> String {
        use std::fmt::Write;
        let bytes = serde_json::to_vec(v).unwrap();
        const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        let mut i = 0;
        while i < bytes.len() {
            let b0 = bytes[i];
            let b1 = bytes.get(i + 1).copied().unwrap_or(0);
            let b2 = bytes.get(i + 2).copied().unwrap_or(0);
            let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
            let _ = out.write_char(TBL[((n >> 18) & 63) as usize] as char);
            let _ = out.write_char(TBL[((n >> 12) & 63) as usize] as char);
            if i + 1 < bytes.len() {
                let _ = out.write_char(TBL[((n >> 6) & 63) as usize] as char);
            }
            if i + 2 < bytes.len() {
                let _ = out.write_char(TBL[(n & 63) as usize] as char);
            }
            i += 3;
        }
        out
    }

    fn test_app(data_root: &Path, entry_layout: &str) -> Arc<App> {
        let cfg = config::parse(
            &json!({
                "port": 0,
                "control_token": "ctl",
                "forward_secret": "sec",
                "auth_token": "tok",
                "tenant_key": "",
                "data_root": data_root.to_str().unwrap(),
                "legacy_user_id": "",
                "corpus": {
                    "monthly_prefix": "",
                    "entry_layout": entry_layout,
                    "entries_prefix": "Entries",
                    "index_file": "INDEX.md",
                    "month_file_template": "{year}-{month02}.md",
                    "index_enabled": true
                },
                "llm": {
                    "main": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_CHAT_MODEL", "fallback_setting_key": ""},
                    "aux": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_AUX_MODEL", "fallback_setting_key": ""}
                }
            })
            .to_string(),
        )
        .unwrap();
        Arc::new(App::new(cfg).with_legacy_storage(true))
    }

    fn make_headers(uid: &str, storage: Option<&Value>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", "Bearer tok".parse().unwrap());
        h.insert("x-cowork-user-id", uid.parse().unwrap());
        h.insert("content-type", "application/json".parse().unwrap());
        if let Some(s) = storage {
            h.insert("x-cowork-storage", b64url_json(s).parse().unwrap());
        }
        h
    }

    async fn read_json(resp: Response<Body>) -> (u16, Value) {
        let st = resp.status().as_u16();
        let b = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        (st, serde_json::from_slice(&b).unwrap())
    }

    #[test]
    fn strict_switch_validation_and_no_echo() {
        assert_eq!(parse_switch(None), Ok(false));
        assert_eq!(parse_switch(Some("")), Ok(false));
        assert_eq!(parse_switch(Some("0")), Ok(false));
        assert_eq!(parse_switch(Some("1")), Ok(true));
        for bad in ["2", "true", "on", "yes", " 1", "1 ", "00", "secret-val!"] {
            assert_eq!(parse_switch(Some(bad)), Err(INVALID_SWITCH_MSG));
        }
        assert!(!INVALID_SWITCH_MSG.contains("secret-val!"));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw = OsStr::from_bytes(b"secret-\xff-invalid");
            assert_eq!(parse_switch_os(Some(raw)), Err(INVALID_SWITCH_MSG));
            assert!(!INVALID_SWITCH_MSG.contains("secret"));
        }
    }

    #[test]
    fn storage_import_route_matched_in_s5b() {
        assert_eq!(
            match_route(&Method::POST, "/api/storage-import"),
            Some(LegacyRoute::StorageImport)
        );
        assert!(LegacyRoute::StorageImport.reads_body());
        assert!(LegacyRoute::StorageImport.is_write());
        assert!(LegacyRoute::StorageImport.uses_detail_401());
        assert_eq!(
            match_route(&Method::GET, "/api/months"),
            Some(LegacyRoute::Months)
        );
        assert_eq!(
            match_route(&Method::PUT, "/api/file"),
            Some(LegacyRoute::PutFile)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_backend_reads_writes_append_edit_and_security() {
        let tmp = TempDir::new().unwrap();
        let uid = "44444444-4444-4444-8444-444444444444";
        let corpus_dir = tmp.path().join("users").join(uid).join("corpus");
        std::fs::create_dir_all(&corpus_dir).unwrap();
        std::fs::write(corpus_dir.join("seed.md"), "# Seed\n").unwrap();

        // Plant an outside file + symlink escaping the corpus root.
        let outside = tmp.path().join("outside-secret.md");
        std::fs::write(&outside, "TOP SECRET").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, corpus_dir.join("escape.md")).unwrap();

        let app = test_app(tmp.path(), "monthly");
        let headers = make_headers(uid, Some(&json!({"kind": "local"})));

        // Storage status -> mode: legacy
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::StorageStatus, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(val["mode"], "legacy");
        assert_eq!(val["backup"], "not_configured");

        // GET /api/files hides escaping symlink
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        let names: Vec<&str> = val["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"seed.md"));
        assert!(!names.contains(&"escape.md"));

        // Path traversal rejected with 400
        let (st, _) = read_json(
            handle_server(
                &app,
                LegacyRoute::ReadFile,
                b"",
                &headers,
                false,
                Some(Bytes::from(
                    json!({"path": "../outside-secret.md"}).to_string(),
                )),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 400);

        // Create directory + write file + read back
        let (st, val) = read_json(
            handle_server(
                &app,
                LegacyRoute::Directory,
                b"",
                &headers,
                false,
                Some(Bytes::from(json!({"path": "notes"}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(val["isDir"], true);

        let (st, val) = read_json(
            handle_server(
                &app,
                LegacyRoute::PutFile,
                b"",
                &headers,
                false,
                Some(Bytes::from(
                    json!({"path": "notes/alpha.md", "content": "# Alpha\n", "version": null})
                        .to_string(),
                )),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        let v1 = val["version"].as_str().unwrap().to_owned();

        // Conflict on stale version -> 409
        let (st, _) = read_json(
            handle_server(
                &app,
                LegacyRoute::PutFile,
                b"",
                &headers,
                false,
                Some(Bytes::from(
                    json!({"path": "notes/alpha.md", "content": "# Beta\n", "version": "stale"})
                        .to_string(),
                )),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 409);

        // Update with matching version -> 200
        let (st, _) = read_json(
            handle_server(
                &app,
                LegacyRoute::PutFile,
                b"",
                &headers,
                false,
                Some(Bytes::from(
                    json!({"path": "notes/alpha.md", "content": "# Beta\n", "version": v1})
                        .to_string(),
                )),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);

        // Append entry + edit entry + verify GET /api/months & GET /api/day
        let req_id = "11111111-2222-4333-8444-555555555555";
        let now_iso = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        let (st, val) = read_json(
            handle_server(
                &app,
                LegacyRoute::Append,
                b"",
                &headers,
                false,
                Some(Bytes::from(
                    json!({
                        "text": "First synthetic local note.",
                        "title": "Test Note",
                        "requestId": req_id,
                        "entryTime": now_iso,
                    })
                    .to_string(),
                )),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200, "append failed: {val}");
        assert_eq!(val["ok"], true);
        assert_eq!(val["queued"], false);
        assert_eq!(val["xid"], req_id);

        // Edit entry
        let (st, val) = read_json(
            handle_server(
                &app,
                LegacyRoute::Edit,
                b"",
                &headers,
                false,
                Some(Bytes::from(
                    json!({
                        "xid": req_id,
                        "me": "Edited synthetic local note.",
                        "assistant": "",
                    })
                    .to_string(),
                )),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200, "edit failed: {val}");
        assert_eq!(val["ok"], true);

        // GET /api/months & GET /api/day
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Months, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(val["months"].as_array().unwrap().len(), 1);

        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Day, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert!(val["today_log"]
            .as_str()
            .unwrap()
            .contains("Edited synthetic local note."));
    }

    type MockFileStore = Arc<Mutex<BTreeMap<String, (Vec<u8>, String)>>>;
    type MockForcedStatus = Arc<Mutex<Option<(u16, Option<String>)>>>;

    #[derive(Clone)]
    struct MockDavState {
        files: MockFileStore,
        dirs: Arc<Mutex<HashSet<String>>>,
        force_status: MockForcedStatus,
        propfind_delay_ms: u64,
        propfind_count: Arc<AtomicUsize>,
        in_flight_propfind: Arc<AtomicUsize>,
        max_in_flight_propfind: Arc<AtomicUsize>,
    }

    async fn mock_dav_handler(
        State(st): State<MockDavState>,
        req: axum::http::Request<Body>,
    ) -> Response<Body> {
        let method = req.method().as_str().to_owned();
        let path = req.uri().path().to_owned();
        let headers = req.headers().clone();
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap_or_default();

        if let Some((code, retry)) = st.force_status.lock().unwrap().clone() {
            let mut b = Response::builder().status(code);
            if let Some(ra) = retry {
                b = b.header("retry-after", ra);
            }
            if (300..400).contains(&code) {
                b = b.header("location", "http://169.254.169.254/latest/meta-data/");
            }
            return b.body(Body::empty()).unwrap();
        }

        let rel = path
            .strip_prefix("/dav/")
            .unwrap_or("")
            .trim_matches('/')
            .to_owned();
        // Simple percent-decode for spaces in daily file names
        let rel = url_decode_query(&rel.replace('+', "%2B"));

        match method.as_str() {
            "PROPFIND" => {
                st.propfind_count.fetch_add(1, Ordering::SeqCst);
                let active = st.in_flight_propfind.fetch_add(1, Ordering::SeqCst) + 1;
                st.max_in_flight_propfind
                    .fetch_max(active, Ordering::SeqCst);
                if st.propfind_delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(st.propfind_delay_ms)).await;
                }
                st.in_flight_propfind.fetch_sub(1, Ordering::SeqCst);
                let dirs = st.dirs.lock().unwrap();
                let files = st.files.lock().unwrap();
                if !rel.is_empty() && !dirs.contains(&rel) {
                    return Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Body::empty())
                        .unwrap();
                }
                let prefix = if rel.is_empty() {
                    String::new()
                } else {
                    format!("{rel}/")
                };
                let mut xml =
                    String::from(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">"#);
                let self_href = if rel.is_empty() {
                    "/dav/".to_owned()
                } else {
                    format!("/dav/{rel}/")
                };
                xml.push_str(&format!(
                    "<d:response><d:href>{self_href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                ));
                let mut seen_dirs = HashSet::new();
                for d in dirs.iter() {
                    if let Some(rest) = d.strip_prefix(&prefix) {
                        if !rest.is_empty()
                            && !rest.contains('/')
                            && seen_dirs.insert(rest.to_owned())
                        {
                            let enc = rest.replace(' ', "%20");
                            let href = format!("/dav/{prefix}{enc}/").replace(' ', "%20");
                            xml.push_str(&format!(
                                "<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                            ));
                        }
                    }
                }
                for (f, (_, etag)) in files.iter() {
                    if let Some(rest) = f.strip_prefix(&prefix) {
                        if !rest.is_empty() && !rest.contains('/') {
                            let href = format!("/dav/{prefix}{rest}").replace(' ', "%20");
                            xml.push_str(&format!(
                                "<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:getetag>{etag}</d:getetag><d:getlastmodified>Fri, 27 Nov 2026 12:00:00 GMT</d:getlastmodified><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                            ));
                        }
                    }
                }
                xml.push_str("</d:multistatus>");
                Response::builder()
                    .status(207)
                    .header("content-type", "application/xml")
                    .body(Body::from(xml))
                    .unwrap()
            }
            "GET" => {
                let files = st.files.lock().unwrap();
                match files.get(&rel) {
                    Some((data, etag)) => Response::builder()
                        .status(200)
                        .header("etag", etag.as_str())
                        .body(Body::from(data.clone()))
                        .unwrap(),
                    None => Response::builder().status(404).body(Body::empty()).unwrap(),
                }
            }
            "HEAD" => {
                let files = st.files.lock().unwrap();
                if files.contains_key(&rel) {
                    Response::builder().status(200).body(Body::empty()).unwrap()
                } else {
                    Response::builder().status(404).body(Body::empty()).unwrap()
                }
            }
            "MKCOL" => {
                let mut dirs = st.dirs.lock().unwrap();
                if dirs.insert(rel) {
                    Response::builder().status(201).body(Body::empty()).unwrap()
                } else {
                    Response::builder().status(405).body(Body::empty()).unwrap()
                }
            }
            "PUT" => {
                let mut files = st.files.lock().unwrap();
                let cur_etag = files.get(&rel).map(|(_, e)| e.clone());
                if let Some(im) = headers.get("if-match").and_then(|v| v.to_str().ok()) {
                    if cur_etag.as_deref() != Some(im) {
                        return Response::builder().status(412).body(Body::empty()).unwrap();
                    }
                }
                if headers.get("if-none-match").and_then(|v| v.to_str().ok()) == Some("*")
                    && cur_etag.is_some()
                {
                    return Response::builder().status(412).body(Body::empty()).unwrap();
                }
                let etag = format!("\"{}\"", sha256_hex(&body));
                let created = cur_etag.is_none();
                files.insert(rel, (body.to_vec(), etag.clone()));
                Response::builder()
                    .status(if created { 201 } else { 204 })
                    .header("etag", etag)
                    .body(Body::empty())
                    .unwrap()
            }
            _ => Response::builder().status(405).body(Body::empty()).unwrap(),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn webdav_backend_parallel_months_writes_and_error_parity() {
        let tmp = TempDir::new().unwrap();
        let mut dirs = HashSet::new();
        for d in [
            "Entries",
            "Entries/2025",
            "Entries/2025/October",
            "Entries/2025/November",
            "Entries/2026",
            "Entries/2026/January",
            "Entries/2026/February",
        ] {
            dirs.insert(d.to_owned());
        }
        let mut files = BTreeMap::new();
        for (p, body) in [
            ("Entries/2025/October/October 1, 2025.md", "## Wednesday, October 1, 2025\n\n### 09:00\n\n**Me:** Oct note\n\n<!-- xid:a1 -->\n"),
            ("Entries/2025/November/November 2, 2025.md", "## Sunday, November 2, 2025\n\n### 09:00\n\n**Me:** Nov note\n\n<!-- xid:a2 -->\n"),
            ("Entries/2026/January/January 3, 2026.md", "## Saturday, January 3, 2026\n\n### 09:00\n\n**Me:** Jan note\n\n<!-- xid:a3 -->\n"),
            ("Entries/2026/February/February 4, 2026.md", "## Wednesday, February 4, 2026\n\n### 09:00\n\n**Me:** Feb note\n\n<!-- xid:a4 -->\n"),
        ] {
            files.insert(p.to_owned(), (body.as_bytes().to_vec(), "\"e1\"".to_owned()));
        }
        let dav_state = MockDavState {
            files: Arc::new(Mutex::new(files)),
            dirs: Arc::new(Mutex::new(dirs)),
            force_status: Arc::new(Mutex::new(None)),
            propfind_delay_ms: 40,
            propfind_count: Arc::new(AtomicUsize::new(0)),
            in_flight_propfind: Arc::new(AtomicUsize::new(0)),
            max_in_flight_propfind: Arc::new(AtomicUsize::new(0)),
        };
        let router = Router::new()
            .fallback(mock_dav_handler)
            .with_state(dav_state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app = test_app(tmp.path(), "daily");
        let uid = "55555555-5555-4555-8555-555555555555";
        let storage_desc = json!({
            "kind": "webdav",
            "baseUrl": format!("http://127.0.0.1:{port}/dav"),
            "username": "alice",
            "secret": "pw123",
            "corpusRoot": ""
        });
        let headers = make_headers(uid, Some(&storage_desc));

        // 7 PROPFINDs (root -> 2 years -> 4 months) execute concurrently across waves;
        // verify deterministic in-flight concurrency rather than brittle wall-clock timing.
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Months, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        let ids: Vec<&str> = val["months"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["2025-10", "2025-11", "2026-01", "2026-02"]);
        assert_eq!(dav_state.propfind_count.load(Ordering::SeqCst), 7);
        let max_in_flight = dav_state.max_in_flight_propfind.load(Ordering::SeqCst);
        assert!(
            max_in_flight >= 2,
            "expected parallelized PROPFINDs (max_in_flight >= 2), got {max_in_flight}"
        );

        // PUT /api/file + GET /api/files + POST /api/file
        let (st, _) = read_json(
            handle_server(
                &app,
                LegacyRoute::PutFile,
                b"",
                &headers,
                false,
                Some(Bytes::from(
                    json!({"path": "memo.md", "content": "# WebDAV Memo\n", "version": null})
                        .to_string(),
                )),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);

        let (st, val) = read_json(
            handle_server(
                &app,
                LegacyRoute::ReadFile,
                b"",
                &headers,
                false,
                Some(Bytes::from(json!({"path": "memo.md"}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(val["content"], "# WebDAV Memo\n");

        // Error parity: 302 redirect -> 502 storageUpstream
        *dav_state.force_status.lock().unwrap() = Some((302, None));
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 502);
        assert_eq!(val["code"], "storageUpstream");

        // 500 -> 502 storageUpstream
        *dav_state.force_status.lock().unwrap() = Some((500, None));
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 502);
        assert_eq!(val["code"], "storageUpstream");

        // 429 -> 503 storageThrottled + Retry-After
        *dav_state.force_status.lock().unwrap() = Some((429, Some("15".into())));
        let resp = handle_server(&app, LegacyRoute::Files, b"", &headers, false, None)
            .await
            .unwrap();
        assert_eq!(resp.headers().get("retry-after").unwrap(), "15");
        let (st, val) = read_json(resp).await;
        assert_eq!(st, 503);
        assert_eq!(val["code"], "storageThrottled");
        assert_eq!(val["retryAfter"], 15);

        // 401 on a fresh credential -> 424 storageLoginRejected
        let uid2 = "55555555-5555-4555-8555-555555555556";
        let storage_desc2 = json!({
            "kind": "webdav",
            "baseUrl": format!("http://127.0.0.1:{port}/dav"),
            "username": "bob",
            "secret": "wrongpw",
            "corpusRoot": ""
        });
        let headers2 = make_headers(uid2, Some(&storage_desc2));
        *dav_state.force_status.lock().unwrap() = Some((401, None));
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers2, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 424);
        assert_eq!(val["code"], "storageLoginRejected");

        // secretRef without secret on uncached tenant -> 428 storage_credential_required
        let uid3 = "55555555-5555-4555-8555-555555555557";
        let secret_ref_desc = json!({
            "kind": "webdav",
            "baseUrl": format!("http://127.0.0.1:{port}/dav"),
            "username": "carol",
            "secretRef": "0123456789abcdef0123456789abcdef",
            "corpusRoot": ""
        });
        let headers3 = make_headers(uid3, Some(&secret_ref_desc));
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers3, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 428);
        assert_eq!(val["detail"]["code"], STORAGE_CREDENTIAL_REQUIRED);

        srv.abort();
    }

    #[derive(Clone)]
    struct MockS3State {
        objects: MockFileStore,
        saw_sigv4: Arc<AtomicBool>,
        force_status: Arc<Mutex<Option<u16>>>,
    }

    async fn mock_s3_handler(
        State(st): State<MockS3State>,
        req: axum::http::Request<Body>,
    ) -> Response<Body> {
        let method = req.method().as_str().to_owned();
        let path = req.uri().path().to_owned();
        let query = req.uri().query().unwrap_or("").to_owned();
        let headers = req.headers().clone();
        let body = axum::body::to_bytes(req.into_body(), 1024 * 1024)
            .await
            .unwrap_or_default();

        if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
            if auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIA_TEST/")
                && auth.contains("/us-east-1/s3/aws4_request")
                && headers.contains_key("x-amz-date")
                && headers.contains_key("x-amz-content-sha256")
            {
                st.saw_sigv4.store(true, Ordering::SeqCst);
            }
        }
        if let Some(code) = *st.force_status.lock().unwrap() {
            return Response::builder()
                .status(code)
                .body(Body::empty())
                .unwrap();
        }
        let key = url_decode_query(
            &path
                .strip_prefix("/diary-bucket/")
                .unwrap_or("")
                .replace('+', "%2B"),
        );

        match method.as_str() {
            "GET" if query.contains("list-type=2") => {
                let prefix = query_param(query.as_bytes(), "prefix").unwrap_or_default();
                let objs = st.objects.lock().unwrap();
                let mut xml = String::from(
                    r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><IsTruncated>false</IsTruncated>"#,
                );
                let mut common_prefixes = HashSet::new();
                for (k, (_, etag)) in objs.iter() {
                    if let Some(rest) = k.strip_prefix(&prefix) {
                        if let Some((dir, _)) = rest.split_once('/') {
                            let cp = format!("{prefix}{dir}/");
                            if common_prefixes.insert(cp.clone()) {
                                xml.push_str(&format!(
                                    "<CommonPrefixes><Prefix>{cp}</Prefix></CommonPrefixes>"
                                ));
                            }
                        } else if !rest.is_empty() {
                            xml.push_str(&format!(
                                "<Contents><Key>{k}</Key><ETag>{etag}</ETag><LastModified>2026-11-27T12:00:00.000Z</LastModified></Contents>"
                            ));
                        }
                    }
                }
                xml.push_str("</ListBucketResult>");
                Response::builder()
                    .status(200)
                    .header("content-type", "application/xml")
                    .body(Body::from(xml))
                    .unwrap()
            }
            "GET" => {
                let objs = st.objects.lock().unwrap();
                match objs.get(&key) {
                    Some((data, etag)) => Response::builder()
                        .status(200)
                        .header("etag", etag.as_str())
                        .body(Body::from(data.clone()))
                        .unwrap(),
                    None => Response::builder().status(404).body(Body::empty()).unwrap(),
                }
            }
            "HEAD" => {
                let objs = st.objects.lock().unwrap();
                match objs.get(&key) {
                    Some((_, etag)) => Response::builder()
                        .status(200)
                        .header("etag", etag.as_str())
                        .body(Body::empty())
                        .unwrap(),
                    None => Response::builder().status(404).body(Body::empty()).unwrap(),
                }
            }
            "PUT" => {
                let mut objs = st.objects.lock().unwrap();
                let cur = objs.get(&key).map(|(_, e)| e.clone());
                if headers.get("if-none-match").and_then(|v| v.to_str().ok()) == Some("*")
                    && cur.is_some()
                {
                    return Response::builder().status(412).body(Body::empty()).unwrap();
                }
                if let Some(im) = headers.get("if-match").and_then(|v| v.to_str().ok()) {
                    if cur.as_deref() != Some(im) {
                        return Response::builder().status(412).body(Body::empty()).unwrap();
                    }
                }
                let etag = format!("\"{}\"", sha256_hex(&body));
                objs.insert(key, (body.to_vec(), etag.clone()));
                Response::builder()
                    .status(200)
                    .header("etag", etag)
                    .body(Body::empty())
                    .unwrap()
            }
            "DELETE" => {
                let mut objs = st.objects.lock().unwrap();
                objs.remove(&key);
                Response::builder().status(204).body(Body::empty()).unwrap()
            }
            _ => Response::builder().status(405).body(Body::empty()).unwrap(),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn s3_backend_sigv4_reads_writes_and_error_parity() {
        let tmp = TempDir::new().unwrap();
        let mut objects = BTreeMap::new();
        objects.insert(
            "2026-11.md".to_owned(),
            (
                b"## Friday, November 27, 2026\n\n### 08:00\n\n**Me:** S3 synthetic entry\n\n<!-- xid:s3-1 -->\n".to_vec(),
                "\"etag-s3-1\"".to_owned(),
            ),
        );
        let s3_state = MockS3State {
            objects: Arc::new(Mutex::new(objects)),
            saw_sigv4: Arc::new(AtomicBool::new(false)),
            force_status: Arc::new(Mutex::new(None)),
        };
        let router = Router::new()
            .fallback(mock_s3_handler)
            .with_state(s3_state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app = test_app(tmp.path(), "monthly");
        let uid = "66666666-6666-4666-8666-666666666666";
        let storage_desc = json!({
            "kind": "s3",
            "baseUrl": format!("http://127.0.0.1:{port}"),
            "bucket": "diary-bucket",
            "username": "AKIA_TEST",
            "secret": "SECRET_KEY_TEST",
            "region": "us-east-1",
            "corpusRoot": ""
        });
        let headers = make_headers(uid, Some(&storage_desc));

        // GET /api/months
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Months, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert!(s3_state.saw_sigv4.load(Ordering::SeqCst));
        assert_eq!(val["months"][0]["id"], "2026-11");

        // GET /api/files
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(val["files"][0]["path"], "2026-11.md");

        // PUT /api/file (runs conditional-write probe + creates object + cleans up probe)
        let (st, _) = read_json(
            handle_server(
                &app,
                LegacyRoute::PutFile,
                b"",
                &headers,
                false,
                Some(Bytes::from(
                    json!({"path": "s3-note.md", "content": "# Hello S3\n", "version": null})
                        .to_string(),
                )),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert!(s3_state.objects.lock().unwrap().contains_key("s3-note.md"));

        // POST /api/directory on S3 -> 405
        let (st, _) = read_json(
            handle_server(
                &app,
                LegacyRoute::Directory,
                b"",
                &headers,
                false,
                Some(Bytes::from(json!({"path": "sub"}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 405);

        // 403 -> 424 storageLoginRejected
        *s3_state.force_status.lock().unwrap() = Some(403);
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 424);
        assert_eq!(val["code"], "storageLoginRejected");

        // 500 -> 502 storageUpstream
        *s3_state.force_status.lock().unwrap() = Some(500);
        let (st, val) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 502);
        assert_eq!(val["code"], "storageUpstream");

        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn managed_tenant_is_never_intercepted_by_legacy_storage() {
        let tmp = TempDir::new().unwrap();
        let uid = "77777777-7777-4777-8777-777777777777";
        let root = tmp.path().join("users").join(uid);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("managed-diary.active"), uid).unwrap();
        let app = test_app(tmp.path(), "monthly");
        let headers = make_headers(uid, None);
        let resp = handle_server(&app, LegacyRoute::Months, b"", &headers, false, None).await;
        assert!(resp.is_none(), "managed tenant must fall through untouched");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn off_mode_declines_non_managed_tenant_unchanged() {
        let tmp = TempDir::new().unwrap();
        let uid = "88888888-8888-4888-8888-888888888888";
        let corpus_dir = tmp.path().join("users").join(uid).join("corpus");
        std::fs::create_dir_all(&corpus_dir).unwrap();
        std::fs::write(corpus_dir.join("2026-11.md"), "# Note\n").unwrap();
        let cfg = config::parse(
            &json!({
                "port": 0,
                "control_token": "ctl",
                "forward_secret": "sec",
                "auth_token": "tok",
                "tenant_key": "",
                "data_root": tmp.path().to_str().unwrap(),
                "legacy_user_id": "",
                "corpus": {
                    "monthly_prefix": "",
                    "entry_layout": "monthly",
                    "entries_prefix": "Entries",
                    "index_file": "INDEX.md",
                    "month_file_template": "{year}-{month02}.md",
                    "index_enabled": false
                },
                "llm": {
                    "main": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_CHAT_MODEL", "fallback_setting_key": ""},
                    "aux": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_AUX_MODEL", "fallback_setting_key": ""}
                }
            })
            .to_string(),
        )
        .unwrap();
        let app = Arc::new(App::new(cfg).with_legacy_storage(false));
        let req = axum::http::Request::builder()
            .method("GET")
            .uri("/api/months")
            .header("x-noevia-diary-forward", "sec")
            .header("authorization", "Bearer tok")
            .header("x-cowork-user-id", uid)
            .header("x-cowork-storage", b64url_json(&json!({"kind": "local"})))
            .body(Body::empty())
            .unwrap();
        let resp = crate::server::handle(app, req).await;
        assert_eq!(resp.status().as_u16(), 421);
        assert_eq!(
            resp.headers().get(crate::server::DECLINE_HEADER).unwrap(),
            "1"
        );
    }

    fn test_app_cfg(
        data_root: &Path,
        tenant_key: &str,
        legacy_user_id: &str,
        llm_url: &str,
    ) -> Arc<App> {
        let cfg = config::parse(
            &json!({
                "port": 0,
                "control_token": "ctl",
                "forward_secret": "sec",
                "auth_token": "tok",
                "tenant_key": tenant_key,
                "data_root": data_root.to_str().unwrap(),
                "legacy_user_id": legacy_user_id,
                "corpus": {
                    "monthly_prefix": "",
                    "entry_layout": "monthly",
                    "entries_prefix": "Entries",
                    "index_file": "INDEX.md",
                    "month_file_template": "{year}-{month02}.md",
                    "index_enabled": false
                },
                "llm": {
                    "main": {"base_url": llm_url, "chat_model": "stub", "setting_key": "LLM_CHAT_MODEL", "fallback_setting_key": ""},
                    "aux": {"base_url": llm_url, "chat_model": "stub", "setting_key": "LLM_AUX_MODEL", "fallback_setting_key": ""},
                    "aux_prefers_main": true,
                    "configured": "stub"
                }
            })
            .to_string(),
        )
        .unwrap();
        Arc::new(App::new(cfg).with_legacy_storage(true))
    }

    fn test_legacy_state(tmp: &TempDir, uid: &str, index_enabled: bool) -> Arc<LegacyTenantState> {
        let tenant_root = tmp.path().join("users").join(uid);
        let corpus_dir = tenant_root.join("corpus");
        std::fs::create_dir_all(&corpus_dir).unwrap();
        let tenant_db = tenant_root.join("index.db");
        LegacyJournal::open(tenant_db.clone()).unwrap();
        let lb = LocalBackend::open(corpus_dir.to_str().unwrap(), None, None).unwrap();
        let backend =
            LegacyBackend::guarded(RawLegacyBackend::Local(Arc::new(lb)), tenant_root.clone());
        let layout = LegacyLayout {
            remote_root: String::new(),
            layout: Layout {
                daily: false,
                monthly_prefix: String::new(),
                entries_prefix: "Entries".into(),
                index_file: "INDEX.md".into(),
                month_file_template: "{year}-{month02}.md".into(),
                index_enabled,
            },
        };
        Arc::new(LegacyTenantState {
            uid: uid.to_owned(),
            tenant_root,
            index_db_path: tenant_db,
            backend: Arc::new(backend),
            layout,
            settings: Map::new(),
            activation_settings: Map::new(),
            write_lock: Mutex::new(()),
            recover_lock: Mutex::new(()),
            recovered: AtomicBool::new(false),
            transient_until: Mutex::new(None),
            closed: AtomicBool::new(false),
        })
    }

    #[test]
    fn r1_cross_runtime_exchange_edit_journal_shape_and_replay() {
        let tmp = TempDir::new().unwrap();
        let uid = "11111111-1111-4111-8111-111111111111";
        let state = test_legacy_state(&tmp, uid, false);
        let app = test_app_cfg(tmp.path(), "", "", "http://127.0.0.1:9/v1");
        let day = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        let now = NaiveTime::from_hms_opt(9, 30, 0).unwrap();

        let (xid, doc) =
            log_exchange_legacy(&state, day, now, "Morning", "old me", "old claude", None).unwrap();

        // 1. Python -> Rust: enqueue a Python-shaped exchange_edit ({xid, new_me, new_claude, month}, NO document)
        let journal = LegacyJournal::open(state.index_db_path.clone()).unwrap();
        let py_payload = json!({
            "xid": xid,
            "new_me": "python edited me",
            "new_claude": "python edited claude",
            "month": "2026-11"
        })
        .to_string();
        let jid_py = journal.enqueue("exchange_edit", &py_payload).unwrap();
        journal.clear_dirty(&doc).unwrap();
        assert!(!journal.is_dirty(&doc).unwrap());
        {
            let _w = state.write_lock.lock().unwrap();
            apply_pending_locked(&state);
        }
        assert!(journal.is_applied(&jid_py).unwrap());
        // `_apply_exchange_edit` marks the target dirty on replay (`corpus_store.py:608`).
        assert!(
            journal.is_dirty(&doc).unwrap(),
            "replayed edit must mark its document dirty"
        );
        let (text, _) = state.backend.get_text(&doc).unwrap().unwrap();
        assert!(text.contains("python edited me"), "got: {text}");
        assert!(text.contains("python edited claude"), "got: {text}");

        // 2. Rust -> Python: handle_edit must store Python's exact payload shape
        let req = EditReq {
            xid: xid.clone(),
            me: "rust edited me".into(),
            assistant: "rust edited claude".into(),
            month: Some("2026-11".into()),
            base_hash: None,
        };
        let resp = handle_edit(&app, &state, &req);
        assert_eq!(resp.status().as_u16(), 200);
        let conn = Connection::open(&state.index_db_path).unwrap();
        let last_payload: String = conn
            .query_row(
                "SELECT payload FROM journal WHERE kind = 'exchange_edit' ORDER BY rowid DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let parsed: Value = serde_json::from_str(&last_payload).unwrap();
        assert_eq!(parsed["xid"], xid);
        assert_eq!(parsed["new_me"], "rust edited me");
        assert_eq!(parsed["new_claude"], "rust edited claude");
        assert_eq!(parsed["month"], "2026-11");
        assert!(
            parsed.get("document").is_none(),
            "must not write legacy document field"
        );
        assert!(parsed.get("me").is_none(), "must not write legacy me field");
        assert!(
            parsed.get("claude").is_none(),
            "must not write legacy claude field"
        );
    }

    #[test]
    fn r1_replay_orders_by_rowid_asc_not_created_at() {
        let tmp = TempDir::new().unwrap();
        let uid = "22222222-2222-4222-8222-222222222222";
        let state = test_legacy_state(&tmp, uid, false);
        let day = NaiveDate::from_ymd_opt(2026, 11, 21).unwrap();
        let now = NaiveTime::from_hms_opt(10, 0, 0).unwrap();
        let (xid, doc) =
            log_exchange_legacy(&state, day, now, "Topic", "initial", "reply", None).unwrap();

        // Insert row 1 with a LATER created_at, and row 2 with an EARLIER created_at (clock step-back).
        let conn = Connection::open(&state.index_db_path).unwrap();
        conn.execute(
            "INSERT INTO journal (id, created_at, kind, payload, applied, attempts) VALUES (?, ?, 'exchange_edit', ?, 0, 0)",
            params![
                "edit-first",
                "2026-11-21T12:00:00+00:00",
                json!({"xid": xid, "new_me": "first edit", "new_claude": "c1", "month": "2026-11"}).to_string()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO journal (id, created_at, kind, payload, applied, attempts) VALUES (?, ?, 'exchange_edit', ?, 0, 0)",
            params![
                "edit-second",
                "2026-11-21T11:00:00+00:00",
                json!({"xid": xid, "new_me": "second edit wins", "new_claude": "c2", "month": "2026-11"}).to_string()
            ],
        )
        .unwrap();
        {
            let _w = state.write_lock.lock().unwrap();
            apply_pending_locked(&state);
        }
        let (text, _) = state.backend.get_text(&doc).unwrap().unwrap();
        assert!(
            text.contains("second edit wins"),
            "rowid ASC must let second edit win: {text}"
        );
        assert!(!text.contains("first edit"));
    }

    #[test]
    fn r1_quarantine_marks_applied_1_and_quarantines_dependent_xid_and_only_429_5xx_transient() {
        // `corpus_store.py::is_transient_failure`: 429 and 5xx only; a per-path 401/403 is not an
        // outage (it would otherwise stall the FIFO queue forever behind a 30 s cooldown).
        assert!(!is_transient_backend_error(&BackendError::Http {
            status: 401
        }));
        assert!(!is_transient_backend_error(&BackendError::Http {
            status: 403
        }));
        assert!(is_transient_backend_error(&BackendError::Http {
            status: 429
        }));
        assert!(is_transient_backend_error(&BackendError::Http {
            status: 503
        }));
        assert!(is_transient_backend_error(&BackendError::Runtime(format!(
            "{BACKOFF_LOGIN_PREFIX}60"
        ))));

        let tmp = TempDir::new().unwrap();
        let uid = "33333333-3333-4333-8333-333333333333";
        let state = test_legacy_state(&tmp, uid, false);
        let journal = LegacyJournal::open(state.index_db_path.clone()).unwrap();

        // Bad exchange (invalid day -> Value error -> permanent -> quarantine)
        let bad_id = journal
            .enqueue(
                "exchange",
                &json!({
                    "xid": "xid-bad",
                    "day": "not-a-date",
                    "sub_header": "10:00",
                    "body": "bad",
                    "document": "2026-11.md"
                })
                .to_string(),
            )
            .unwrap();
        // Dependent exchange_edit sharing xid-bad
        let dep_id = journal
            .enqueue(
                "exchange_edit",
                &json!({
                    "xid": "xid-bad",
                    "new_me": "updated",
                    "new_claude": "updated",
                    "month": "2026-11"
                })
                .to_string(),
            )
            .unwrap();
        // Unrelated valid exchange must still apply
        let good_body = cw::render_exchange("good me", "good claude", "xid-good");
        let good_id = journal
            .enqueue(
                "exchange",
                &json!({
                    "xid": "xid-good",
                    "day": "2026-11-22",
                    "sub_header": "10:05",
                    "body": good_body,
                    "document": "2026-11.md"
                })
                .to_string(),
            )
            .unwrap();

        {
            let _w = state.write_lock.lock().unwrap();
            apply_pending_locked(&state);
        }

        assert_eq!(journal.pending_count().unwrap(), 0);
        let conn = Connection::open(&state.index_db_path).unwrap();
        let (bad_applied, bad_err): (i64, String) = conn
            .query_row(
                "SELECT applied, last_error FROM journal WHERE id = ?",
                [&bad_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(bad_applied, 1);
        assert!(bad_err.starts_with("quarantined:"), "got: {bad_err}");

        let (dep_applied, dep_err): (i64, String) = conn
            .query_row(
                "SELECT applied, last_error FROM journal WHERE id = ?",
                [&dep_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(dep_applied, 1);
        assert!(
            dep_err.starts_with("quarantined:") && dep_err.contains(&bad_id),
            "dependent must reference quarantined parent, got: {dep_err}"
        );
        assert!(journal.is_applied(&good_id).unwrap());
        let (text, _) = state.backend.get_text("2026-11.md").unwrap().unwrap();
        assert!(cw::has_marker(&text, "xid-good"));
        assert!(journal.is_applied(&bad_id).unwrap());
        assert!(journal.is_quarantined(&bad_id).unwrap());
        assert!(!journal.is_saved(&bad_id).unwrap());
        assert!(journal.is_applied(&dep_id).unwrap());
        assert!(journal.is_quarantined(&dep_id).unwrap());
        assert!(!journal.is_saved(&dep_id).unwrap());
        assert!(journal.is_saved(&good_id).unwrap());
        assert!(!journal.is_quarantined(&good_id).unwrap());
    }

    #[tokio::test]
    async fn r_3561_quarantined_append_returns_503_not_202_queued() {
        let tmp = TempDir::new().unwrap();
        let uid = "35610000-0000-4000-8000-000000000001";
        let state = test_legacy_state(&tmp, uid, false);
        let app = test_app_cfg(tmp.path(), "", "", "http://127.0.0.1:9/v1");
        let journal = LegacyJournal::open(state.index_db_path.clone()).unwrap();

        let poison_xid = "35610001-1111-4111-8111-111111111111";
        // Poison an older pending row sharing `poison_xid` so apply_pending_txn quarantines it
        // permanently and cascades quarantine to the append's own newly-enqueued row.
        journal
            .enqueue(
                "exchange",
                &json!({
                    "xid": poison_xid,
                    "day": "not-a-date",
                    "sub_header": "09:00",
                    "body": "bad",
                    "document": "2026-11.md"
                })
                .to_string(),
            )
            .unwrap();

        let day = NaiveDate::from_ymd_opt(2026, 11, 22).unwrap();
        let now = NaiveTime::from_hms_opt(9, 15, 0).unwrap();
        let req = AppendReq {
            text: "synthetic quarantined note".into(),
            title: "Note".into(),
            request_id: poison_xid.into(),
            now: FixedOffset::east_opt(0)
                .unwrap()
                .from_utc_datetime(&day.and_time(now)),
            day,
        };
        let resp = handle_append(&app, &state, &req);
        assert_eq!(
            resp.status().as_u16(),
            503,
            "quarantined append must return 503, never 202 queued"
        );
        let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["error"], crate::writes::QUARANTINED);
        assert!(
            state
                .backend
                .get_text("2026-11.md")
                .unwrap()
                .is_none_or(|(t, _)| !cw::has_marker(&t, poison_xid)),
            "quarantined append must not be written to storage"
        );

        // A normal append after quarantine still saves (200, queued=false).
        let ok_req = AppendReq {
            text: "synthetic normal note".into(),
            title: "Note".into(),
            request_id: "35610002-2222-4222-8222-222222222222".into(),
            now: FixedOffset::east_opt(0)
                .unwrap()
                .from_utc_datetime(&day.and_time(now)),
            day,
        };
        let ok_resp = handle_append(&app, &state, &ok_req);
        assert_eq!(ok_resp.status().as_u16(), 200);
        let ok_body = axum::body::to_bytes(ok_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let ok_parsed: Value = serde_json::from_slice(&ok_body).unwrap();
        assert_eq!(ok_parsed["queued"], false);

        // A genuinely queued append (during transient cooldown, not quarantined) still answers 202.
        *state.transient_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(60));
        let queued_req = AppendReq {
            text: "synthetic transient queued note".into(),
            title: "Note".into(),
            request_id: "35610003-3333-4333-8333-333333333333".into(),
            now: FixedOffset::east_opt(0)
                .unwrap()
                .from_utc_datetime(&day.and_time(now)),
            day,
        };
        let q_resp = handle_append(&app, &state, &queued_req);
        assert_eq!(q_resp.status().as_u16(), 202);
        let q_body = axum::body::to_bytes(q_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let q_parsed: Value = serde_json::from_slice(&q_body).unwrap();
        assert_eq!(q_parsed["queued"], true);
    }

    #[tokio::test]
    async fn r_3561_quarantined_edit_returns_404_not_200_saved() {
        let tmp = TempDir::new().unwrap();
        let uid = "35610000-0000-4000-8000-000000000002";
        let state = test_legacy_state(&tmp, uid, false);
        let app = test_app_cfg(tmp.path(), "", "", "http://127.0.0.1:9/v1");
        let day = NaiveDate::from_ymd_opt(2026, 11, 22).unwrap();
        let now = NaiveTime::from_hms_opt(10, 0, 0).unwrap();

        let (xid, doc) = log_exchange_legacy(
            &state,
            day,
            now,
            "Topic",
            "original synthetic me",
            "original synthetic claude",
            None,
        )
        .unwrap();

        // Seed a poisoned pending row sharing `xid` so edit_txn's pre-check finds the existing
        // exchange, enqueues `exchange_edit`, and apply_pending_txn quarantines the edit row.
        let journal = LegacyJournal::open(state.index_db_path.clone()).unwrap();
        journal
            .enqueue(
                "exchange",
                &json!({
                    "xid": xid,
                    "day": "not-a-date",
                    "sub_header": "10:05",
                    "body": "bad",
                    "document": doc
                })
                .to_string(),
            )
            .unwrap();

        let req = EditReq {
            xid: xid.clone(),
            me: "edited synthetic me".into(),
            assistant: "edited synthetic claude".into(),
            month: Some("2026-11".into()),
            base_hash: None,
        };
        let resp = handle_edit(&app, &state, &req);
        assert_eq!(
            resp.status().as_u16(),
            404,
            "quarantined edit must return 404, never 200 saved"
        );
        let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["error"], MALFORMED);

        let conn = Connection::open(&state.index_db_path).unwrap();
        let edit_jid: String = conn
            .query_row(
                "SELECT id FROM journal WHERE kind = 'exchange_edit' ORDER BY rowid DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(journal.is_applied(&edit_jid).unwrap());
        assert!(journal.is_quarantined(&edit_jid).unwrap());
        assert!(!journal.is_saved(&edit_jid).unwrap());

        let (text, _) = state.backend.get_text(&doc).unwrap().unwrap();
        assert!(text.contains("original synthetic me"));
        assert!(!text.contains("edited synthetic me"));

        // A clean follow-up edit succeeds (200) and marks is_saved=true.
        let ok_resp = handle_edit(&app, &state, &req);
        assert_eq!(ok_resp.status().as_u16(), 200);
        let (after, _) = state.backend.get_text(&doc).unwrap().unwrap();
        assert!(after.contains("edited synthetic me"));
    }

    #[test]
    fn r2_legacy_write_guard_refuses_writes_and_export_after_managed_activates() {
        let tmp = TempDir::new().unwrap();
        let uid = "44444444-4444-4444-8444-444444444444";
        let state = test_legacy_state(&tmp, uid, false);
        let put = Put {
            if_match: None,
            if_none_match: "*".into(),
            max_retries: 1,
        };
        assert!(state.backend.put("note.md", b"before", &put).unwrap().ok);

        // Activate managed storage.
        std::fs::write(state.tenant_root.join("managed-diary.active"), uid).unwrap();

        // In-flight legacy put and create_directory must be refused.
        let err_put = state.backend.put("note2.md", b"after", &put).unwrap_err();
        assert!(
            err_put.to_string().contains("Diary moved into the app"),
            "unexpected error: {err_put}"
        );
        assert!(state.backend.get_text("note2.md").unwrap().is_none());
        let err_dir = state.backend.create_directory("SubDir").unwrap_err();
        assert!(
            err_dir.to_string().contains("Diary moved into the app"),
            "unexpected error: {err_dir}"
        );

        // Export under migration_lock must also refuse with 409 once managed activates.
        let cfg = config::parse(
            &json!({
                "port": 0,
                "control_token": "ctl",
                "forward_secret": "sec",
                "auth_token": "tok",
                "tenant_key": "",
                "data_root": tmp.path().to_str().unwrap(),
                "legacy_user_id": "",
                "corpus": {
                    "monthly_prefix": "",
                    "entry_layout": "monthly",
                    "entries_prefix": "Entries",
                    "index_file": "INDEX.md",
                    "month_file_template": "{year}-{month02}.md",
                    "index_enabled": false
                },
                "llm": {
                    "main": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_CHAT_MODEL", "fallback_setting_key": ""},
                    "aux": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_AUX_MODEL", "fallback_setting_key": ""}
                }
            })
            .to_string(),
        )
        .unwrap();
        let mut exp_app = App::new(cfg).with_legacy_storage(true);
        exp_app.export.implementation = "rust".into();
        let exp_app = Arc::new(exp_app);
        let exp_resp = handle_workspace_export(&exp_app, &state);
        assert_eq!(exp_resp.status().as_u16(), 409);

        // Journaled writes refuse BEFORE enqueueing anything into index.db (Python `@serialized`
        // runs the whole body inside `LegacyWriteGuard.write_transaction`).
        let rows = |db: &Path| -> i64 {
            Connection::open(db)
                .unwrap()
                .query_row("SELECT COUNT(*) FROM journal", [], |r| r.get(0))
                .unwrap()
        };
        let day = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        let now = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
        let refused = log_exchange_legacy(&state, day, now, "T", "me", "claude", None);
        assert!(
            matches!(&refused, Err(LogError::Guard(err)) if err.to_string().contains("no new write was queued")),
            "log_exchange must be refused by the guard, got {refused:?}"
        );
        assert_eq!(rows(&state.index_db_path), 0, "log_exchange enqueued a row");

        let app = test_app_cfg(tmp.path(), "", "", "http://127.0.0.1:9/v1");
        let append = AppendReq {
            text: "a note".into(),
            title: "Note".into(),
            request_id: "55555555-5555-4555-8555-555555555555".into(),
            now: FixedOffset::east_opt(0)
                .unwrap()
                .from_utc_datetime(&day.and_time(now)),
            day,
        };
        let resp = handle_append(&app, &state, &append);
        assert_eq!(resp.status().as_u16(), 500, "never a false 202 queued");
        assert_eq!(rows(&state.index_db_path), 0, "append enqueued a row");

        let edit = EditReq {
            xid: "66666666-6666-4666-8666-666666666666".into(),
            me: "edited".into(),
            assistant: "edited".into(),
            month: Some("2026-11".into()),
            base_hash: None,
        };
        let resp = handle_edit(&app, &state, &edit);
        assert_eq!(resp.status().as_u16(), 502);
        assert_eq!(rows(&state.index_db_path), 0, "edit enqueued a row");

        let mut ej = LegacyExchangeJournal { state: &state, now };
        assert!(ej.log_exchange("2026-11-23", "T", "me", "claude").is_err());
        assert_eq!(
            rows(&state.index_db_path),
            0,
            "chat exchange enqueued a row"
        );
    }

    #[test]
    fn r3_cooldown_returns_immediately_and_keeps_fifo() {
        let tmp = TempDir::new().unwrap();
        let uid = "77777777-7777-4777-8777-777777777777";
        let state = test_legacy_state(&tmp, uid, false);
        let app = test_app_cfg(tmp.path(), "", "", "http://127.0.0.1:9/v1");
        let day = NaiveDate::from_ymd_opt(2026, 11, 24).unwrap();
        let now = NaiveTime::from_hms_opt(9, 0, 0).unwrap();
        let (xid, doc) =
            log_exchange_legacy(&state, day, now, "Topic", "orig me", "orig claude", None).unwrap();
        let journal = LegacyJournal::open(state.index_db_path.clone()).unwrap();

        // An OLDER edit is still pending while a transient-failure cooldown is active.
        let older = journal
            .enqueue(
                "exchange_edit",
                &json!({"xid": xid, "new_me": "older edit", "new_claude": "c-old", "month": "2026-11"})
                    .to_string(),
            )
            .unwrap();
        *state.transient_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(30));

        // A NEWER edit must not jump ahead of it: queued (503), nothing applied.
        let req = EditReq {
            xid: xid.clone(),
            me: "newer edit".into(),
            assistant: "c-new".into(),
            month: Some("2026-11".into()),
            base_hash: None,
        };
        assert_eq!(handle_edit(&app, &state, &req).status().as_u16(), 503);
        // A NEWER append must not jump ahead either.
        let (xid2, _) =
            log_exchange_legacy(&state, day, now, "Later", "later me", "", None).unwrap();
        assert!(!journal.is_applied(&older).unwrap());
        assert_eq!(journal.pending_count().unwrap(), 3);
        let (text, _) = state.backend.get_text(&doc).unwrap().unwrap();
        assert!(
            text.contains("orig me")
                && !text.contains("older edit")
                && !text.contains("newer edit")
        );
        assert!(
            !cw::has_marker(&text, &xid2),
            "newer append overtook an older pending row"
        );

        // After the cooldown everything applies strictly in rowid order: the newer edit wins.
        *state.transient_until.lock().unwrap() = None;
        {
            let _w = state.write_lock.lock().unwrap();
            apply_pending_locked(&state);
        }
        assert_eq!(journal.pending_count().unwrap(), 0);
        let (text, _) = state.backend.get_text(&doc).unwrap().unwrap();
        assert!(
            text.contains("newer edit") && !text.contains("older edit"),
            "got: {text}"
        );
        assert!(cw::has_marker(&text, &xid2));
    }

    #[test]
    fn r3_closed_state_refuses_commits_and_build_locks_are_pruned() {
        let tmp = TempDir::new().unwrap();
        let uid = "88888888-8888-4888-8888-888888888888";
        let state = test_legacy_state(&tmp, uid, false);
        let cache = LegacyTenantCache::default();
        let key = format!("{uid}:0123456789abcdef");
        {
            let lock = cache.build_lock(&key);
            let _g = lock.lock().unwrap();
            cache.insert(key.clone(), state.clone());
        }
        // A failed build (never inserted) leaves a lock that the next insert prunes.
        drop(cache.build_lock("99999999-9999-4999-8999-999999999999:feedface"));
        assert_eq!(cache.build_lock_count(), 2);
        cache.insert(key.clone(), state.clone());
        assert_eq!(cache.build_lock_count(), 1);

        cache.evict_tenant(uid);
        assert!(cache.get(&key).is_none());
        assert_eq!(
            cache.build_lock_count(),
            0,
            "eviction must prune build locks"
        );
        assert!(state.closed.load(Ordering::SeqCst));

        // A request still holding the evicted state cannot commit.
        let day = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let now = NaiveTime::from_hms_opt(9, 0, 0).unwrap();
        let refused = log_exchange_legacy(&state, day, now, "T", "me", "c", None);
        assert!(
            matches!(&refused, Err(LogError::Corpus(msg)) if msg == STORE_CLOSED),
            "closed store must refuse, got {refused:?}"
        );
        let journal = LegacyJournal::open(state.index_db_path.clone()).unwrap();
        assert_eq!(journal.pending_count().unwrap(), 0);
        let app = test_app_cfg(tmp.path(), "", "", "http://127.0.0.1:9/v1");
        let body = json!({"path": "x.md", "content": "x", "version": null});
        let resp = handle_put_file(&app, &state, body.as_object().unwrap());
        assert_eq!(resp.status().as_u16(), 503);
        assert!(!state.tenant_root.join("corpus").join("x.md").exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r2_delete_forwarded_with_native_delete_off_still_evicts_legacy_cache() {
        let tmp = TempDir::new().unwrap();
        let uid = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        let state = test_legacy_state(&tmp, uid, false);
        let app = test_app_cfg(tmp.path(), "", "", "http://127.0.0.1:9/v1");
        let key = format!("{uid}:0123456789abcdef");
        app.legacy_tenants.insert(key.clone(), state.clone());

        // Unauthenticated: Python answers; the cache is left alone.
        let mut bad = HeaderMap::new();
        bad.insert("authorization", HeaderValue::from_static("Bearer wrong"));
        bad.insert("x-cowork-user-id", HeaderValue::from_static(uid));
        crate::tenant_delete::evict_legacy_before_forward(&app, &bad, false).await;
        assert!(app.legacy_tenants.get(&key).is_some());

        let mut headers = HeaderMap::new();
        headers.insert("authorization", HeaderValue::from_static("Bearer tok"));
        headers.insert("x-cowork-user-id", HeaderValue::from_static(uid));
        crate::tenant_delete::evict_legacy_before_forward(&app, &headers, false).await;
        assert!(app.legacy_tenants.get(&key).is_none());
        assert!(state.closed.load(Ordering::SeqCst));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r2_tenant_delete_evicts_legacy_cache_even_when_declining_to_python() {
        let tmp = TempDir::new().unwrap();
        let uid = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let state = test_legacy_state(&tmp, uid, false);
        let app = test_app_cfg(tmp.path(), "", "", "http://127.0.0.1:9/v1");
        let key = format!("{uid}:0123456789abcdef");
        app.legacy_tenants.insert(key.clone(), state);
        assert!(app.legacy_tenants.get(&key).is_some());

        let front = Arc::new(crate::front::Front::new("ctl".into(), "sec".into(), 9));
        let mut headers = HeaderMap::new();
        headers.insert("authorization", HeaderValue::from_static("Bearer tok"));
        headers.insert("x-cowork-user-id", HeaderValue::from_static(uid));
        let resp = crate::tenant_delete::handle(&front, &app, &headers, false).await;
        assert!(
            resp.is_none(),
            "non-writer legacy tenant should decline DELETE to Python"
        );
        assert!(
            app.legacy_tenants.get(&key).is_none(),
            "legacy_tenants cache must be evicted even when DELETE declines to Python"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r3_undecodable_storage_header_and_legacy_owner_decline_cleanly() {
        let tmp = TempDir::new().unwrap();
        let uid = "55555555-5555-4555-8555-555555555555";
        let corpus_dir = tmp.path().join("users").join(uid).join("corpus");
        std::fs::create_dir_all(&corpus_dir).unwrap();
        std::fs::write(
            corpus_dir.join("2026-11.md"),
            "# Existing
",
        )
        .unwrap();
        let app = test_app_cfg(tmp.path(), "", "", "http://127.0.0.1:9/v1");

        // 1. Undecodable X-Cowork-Storage must decline (421), NOT fall back to local corpus.
        let req = axum::http::Request::builder()
            .method("GET")
            .uri("/api/months")
            .header("x-noevia-diary-forward", "sec")
            .header("authorization", "Bearer tok")
            .header("x-cowork-user-id", uid)
            .header("x-cowork-storage", "!!!not-valid-base64url!!!")
            .body(Body::empty())
            .unwrap();
        let resp = crate::server::handle(app.clone(), req).await;
        assert_eq!(resp.status().as_u16(), 421);
        assert_eq!(
            resp.headers().get(crate::server::DECLINE_HEADER).unwrap(),
            "1"
        );

        // 2. Legacy-owner header must decline (421) WITHOUT creating index.db.
        let uid2 = "66666666-6666-4666-8666-666666666666";
        let req2 = axum::http::Request::builder()
            .method("GET")
            .uri("/api/months")
            .header("x-noevia-diary-forward", "sec")
            .header("authorization", "Bearer tok")
            .header("x-cowork-user-id", uid2)
            .header("x-cowork-legacy-owner", "1")
            .body(Body::empty())
            .unwrap();
        let resp2 = crate::server::handle(app, req2).await;
        assert_eq!(resp2.status().as_u16(), 421);
        assert_eq!(
            resp2.headers().get(crate::server::DECLINE_HEADER).unwrap(),
            "1"
        );
        assert!(
            !tmp.path()
                .join("users")
                .join(uid2)
                .join("index.db")
                .exists(),
            "legacy-owner decline must not create index.db prematurely"
        );
    }

    #[test]
    fn r3_scaffold_parity_and_explicit_xid_dedupe() {
        let tmp = TempDir::new().unwrap();
        let uid = "77777777-7777-4777-8777-777777777777";
        let state = test_legacy_state(&tmp, uid, true);
        let day = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        let now = NaiveTime::from_hms_opt(8, 0, 0).unwrap();

        let (xid, _) = log_exchange_legacy(
            &state,
            day,
            now,
            "First",
            "hello",
            "world",
            Some("req-explicit-1"),
        )
        .unwrap();
        assert_eq!(xid, "req-explicit-1");

        // Exact Python _scaffold files and copy:
        assert_eq!(
            state
                .backend
                .get_text("Entries/README.md")
                .unwrap()
                .unwrap()
                .0,
            "Diary entries are saved in the configured daily or monthly layout.
"
        );
        assert_eq!(
            state
                .backend
                .get_text("AI Memory/README.md")
                .unwrap()
                .unwrap()
                .0,
            "Keep durable diary memory and context as Markdown files here.
"
        );
        assert_eq!(
            state
                .backend
                .get_text("Raw Sources/README.md")
                .unwrap()
                .unwrap()
                .0,
            "Keep original reference material for your diary here.
"
        );

        // Verify seed_scaffold itself does NOT create INDEX.md even when index_enabled is true:
        let tmp2 = TempDir::new().unwrap();
        let state2 = test_legacy_state(&tmp2, uid, true);
        seed_scaffold(&state2).unwrap();
        assert!(
            state2.backend.get_text("INDEX.md").unwrap().is_none(),
            "seed_scaffold must not create INDEX.md"
        );

        // Pre-enqueue explicit_xid dedupe: calling again with same explicit_xid adds 0 journal rows.
        let conn = Connection::open(&state.index_db_path).unwrap();
        let before: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM journal WHERE kind = 'exchange'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let (xid2, _) = log_exchange_legacy(
            &state,
            day,
            now,
            "First",
            "hello",
            "world",
            Some("req-explicit-1"),
        )
        .unwrap();
        assert_eq!(xid2, "req-explicit-1");
        let after: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM journal WHERE kind = 'exchange'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            before, after,
            "explicit_xid dedupe must skip duplicate journal enqueue"
        );
    }

    #[test]
    fn a_repeat_import_is_found_saved_or_queued() {
        let tmp = TempDir::new().unwrap();
        let state = test_legacy_state(&tmp, "88888888-8888-4888-8888-888888888888", false);
        let day = NaiveDate::from_ymd_opt(2026, 8, 15).unwrap();
        let noon = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
        // (skipped as (xid, queued), or the entries a new one differs from)
        let find = |text: &str| match already_imported_legacy(&state, day, text).unwrap() {
            corpus::Prior::Same(xid, queued) => Ok((xid, queued)),
            corpus::Prior::New(differs_from) => Err(differs_from),
        };
        assert_eq!(find("synthetic note"), Err(None));
        let (xid, _) = log_exchange_legacy(
            &state,
            day,
            noon,
            "Imported: a.md",
            "synthetic note\r\nline two",
            "",
            None,
        )
        .unwrap();
        assert_eq!(find("synthetic note\nline two"), Ok((xid.clone(), false)));
        assert_eq!(
            find("synthetic note\nline three"),
            Err(Some(vec![xid.clone()]))
        );
        let body = cw::render_exchange("queued note", "", "abc-1");
        LegacyJournal::open(state.index_db_path.clone())
            .unwrap()
            .enqueue(
                "exchange",
                &json!({"xid": "abc-1", "day": "2026-08-15", "body": body}).to_string(),
            )
            .unwrap();
        assert_eq!(find("queued note"), Ok(("abc-1".to_owned(), true)));
        assert_eq!(
            find("another note"),
            Err(Some(vec!["abc-1".to_owned(), xid]))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r3_non_streaming_chat_runs_recover_state() {
        let tmp = TempDir::new().unwrap();
        let uid = "99999999-9999-4999-8999-999999999999";
        let state = test_legacy_state(&tmp, uid, false);
        let pending_body = cw::render_exchange("pending me", "pending claude", "xid-pending-rec");
        let journal = LegacyJournal::open(state.index_db_path.clone()).unwrap();
        let jid = journal
            .enqueue(
                "exchange",
                &json!({
                    "xid": "xid-pending-rec",
                    "day": "2026-11-24",
                    "sub_header": "09:00",
                    "body": pending_body,
                    "document": "2026-11.md"
                })
                .to_string(),
            )
            .unwrap();
        assert!(!journal.is_applied(&jid).unwrap());

        let router = Router::new()
            .route(
                "/v1/models",
                axum::routing::get(|| async {
                    server::json_response(200, &json!({"object": "list", "data": [{"id": "stub"}]}))
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(|| async {
                    server::json_response(
                        200,
                        &json!({
                            "id": "cmpl-rec",
                            "choices": [{
                                "index": 0,
                                "message": {"role": "assistant", "content": "SKIP"},
                                "finish_reason": "stop"
                            }]
                        }),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app = test_app_cfg(tmp.path(), "", "", &format!("http://{addr}/v1"));
        let mut templates = Map::new();
        templates.insert(
            "skip_classifier".into(),
            json!("LOG or SKIP: {user_message}"),
        );
        templates.insert("summarizer".into(), json!("Summarize: {assistant_message}"));
        templates.insert("index_maintenance".into(), json!("SKIP"));
        templates.insert("index_edit".into(), json!("{}"));
        let _ = app.legacy_exchange.set(Arc::new(crate::exchange::Setup {
            settings: diary_operator::server_config::ExchangeSettings {
                cfg: json!({"context": {"max_today_tokens": 1000, "max_standing_tokens": 1000}}),
                timeout_s: 10.0,
                max_retries: 1,
                max_answer_tokens: 256,
                reasoning_tokens: 0,
            },
            templates,
            system_prompt: crate::exchange::Prompt::Text("You are a companion.".into()),
        }));

        let body = json!({
            "messages": [{"role": "user", "content": "Hello"}],
            "stream": false
        });
        let resp = handle_chat_completions(
            app,
            state.clone(),
            body.to_string().as_bytes(),
            &HeaderMap::new(),
        )
        .await
        .expect("response");
        // noevia#2979: this app has no embedder, so there is no search and the exchange is
        // refused with nothing saved. Recovery has run before that.
        assert_eq!(resp.status().as_u16(), 503);
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"]["code"], "context_unavailable");
        assert!(!state
            .backend
            .get_text("2026-11.md")
            .unwrap()
            .unwrap()
            .0
            .contains("Hello"));
        assert!(
            journal.is_applied(&jid).unwrap(),
            "non-streaming chat turn must run recover_state and replay pending journal"
        );
        let (text, _) = state.backend.get_text("2026-11.md").unwrap().unwrap();
        assert!(cw::has_marker(&text, "xid-pending-rec"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r4_unasserted_legacy_user_rejected_before_buffering_and_non_string_secret_400() {
        let tmp = TempDir::new().unwrap();
        let legacy_uid = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let app = test_app_cfg(
            tmp.path(),
            "super-secret-tenant-key",
            legacy_uid,
            "http://127.0.0.1:9/v1",
        );
        let front = Arc::new(crate::front::Front::new("ctl".into(), "sec".into(), 9));

        // 1. Unasserted DIARY_LEGACY_USER_ID + DIARY_TENANT_KEY must return 401 BEFORE reading stream.
        let mut headers = HeaderMap::new();
        headers.insert("authorization", HeaderValue::from_static("Bearer tok"));
        let mut buffered: Option<Bytes> = None;
        let mut stream: Option<Body> = Some(Body::from("should-never-be-buffered"));
        let resp = handle_front(
            &front,
            &app,
            LegacyRoute::PutFile,
            b"",
            &headers,
            false,
            &mut buffered,
            &mut stream,
        )
        .await
        .expect("401 response");
        assert_eq!(resp.status().as_u16(), 401);
        assert!(buffered.is_none(), "must reject before buffering body");
        assert!(stream.is_some(), "must not consume body stream");

        // 2. Non-string secret in storage descriptor -> 400 matching server::descriptor_ok.
        let mut desc = Map::new();
        desc.insert("kind".into(), json!("webdav"));
        desc.insert(
            "secretRef".into(),
            json!("0123456789abcdef0123456789abcdef"),
        );
        desc.insert("secret".into(), json!(12345));
        let err = storage_credential(&app, Some(&desc), legacy_uid).unwrap_err();
        assert_eq!(err.status().as_u16(), 400);
    }

    // ------------------------------------------------------------------------------- S5b: POST /api/storage-import tests

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn s5b_local_storage_import_parity_eviction_and_guard_refusal() {
        let tmp = TempDir::new().unwrap();
        let uid = "b1111111-1111-4111-8111-111111111101";
        let tenant_root = tmp.path().join("users").join(uid);
        let corpus_dir = tenant_root.join("corpus");
        std::fs::create_dir_all(corpus_dir.join("Entries/2026/January")).unwrap();
        std::fs::create_dir_all(corpus_dir.join("noevia-backups/objects")).unwrap();
        std::fs::write(
            corpus_dir.join("Entries/2026/January/January 4, 2026.md"),
            "## Sunday, January 4, 2026\n\n### 09:00\n\n**Me:** Local entry\n",
        )
        .unwrap();
        std::fs::write(corpus_dir.join("welcome.md"), "# Welcome\n").unwrap();
        std::fs::write(corpus_dir.join(".hidden-note"), "hidden-bytes").unwrap();
        std::fs::write(
            corpus_dir.join("noevia-backups/objects/skip.bin"),
            "skip-me",
        )
        .unwrap();

        let app = test_app(tmp.path(), "daily");
        let headers = make_headers(uid, Some(&json!({"kind": "local"})));

        // Prime legacy cache and keep an Arc to simulate an in-flight legacy writer.
        let (st, status_before) = read_json(
            handle_server(&app, LegacyRoute::StorageStatus, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(status_before["mode"], "legacy");

        let cached_key = {
            let g = app.legacy_tenants.inner.lock().unwrap();
            g.entries
                .keys()
                .find(|k| k.starts_with(uid))
                .unwrap()
                .clone()
        };
        let held_legacy = app.legacy_tenants.get(&cached_key).unwrap();
        assert!(!held_legacy.closed.load(Ordering::SeqCst));

        // 1. Preview (no fingerprint)
        let (st, preview) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(preview["fileCount"], 3);
        let fp1 = preview["fingerprint"].as_str().unwrap().to_owned();
        assert_eq!(fp1.len(), 64);
        let paths: Vec<&str> = preview["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"Entries/2026/January/January 4, 2026.md"));
        assert!(paths.contains(&"welcome.md"));
        assert!(paths.contains(&".hidden-note"));
        assert!(!paths.iter().any(|p| p.contains("noevia-backups")));
        assert!(!is_managed_tenant(tmp.path(), uid));

        // 2. Source changed between preview and apply -> 409, NOT activated
        std::fs::write(corpus_dir.join("welcome.md"), "# Welcome v2\n").unwrap();
        let (st, changed) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from(json!({"fingerprint": fp1}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 409);
        assert_eq!(changed["detail"], IMPORT_SOURCE_CHANGED);
        assert!(!is_managed_tenant(tmp.path(), uid));

        // 3. Fresh preview + apply -> 200 {imported: true, fileCount: 3}
        let (st, preview2) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        let fp2 = preview2["fingerprint"].as_str().unwrap().to_owned();
        let (st, applied) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from(json!({"fingerprint": fp2}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(applied, json!({"imported": true, "fileCount": 3}));

        // 4. Verify activation marker, managed-diary.db contents/meta, and original files intact
        assert_eq!(
            std::fs::read(tenant_root.join("managed-diary.active")).unwrap(),
            uid.as_bytes()
        );
        let db = crate::managed::open_ro(&tenant_root.join("managed-diary.db")).unwrap();
        let active: String = db
            .query_row("SELECT value FROM meta WHERE key='active'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(active, "1");
        let tenant_meta: String = db
            .query_row("SELECT value FROM meta WHERE key='tenant'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(tenant_meta, uid);
        let gen: String = db
            .query_row("SELECT value FROM meta WHERE key='generation'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(gen, "1");
        let file_count: i64 = db
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(file_count, 3);
        let (managed, _settings) = crate::managed::ready(&tenant_root, uid)
            .unwrap()
            .expect("managed::ready after activation");
        assert_eq!(
            managed.get_text("welcome.md").unwrap().as_deref(),
            Some("# Welcome v2\n")
        );
        assert_eq!(
            std::fs::read_to_string(corpus_dir.join("welcome.md")).unwrap(),
            "# Welcome v2\n"
        );

        // 5. Cached legacy state closed & evicted; subsequent legacy writes refused
        assert!(held_legacy.closed.load(Ordering::SeqCst));
        assert!(app.legacy_tenants.get(&cached_key).is_none());
        let put_err = held_legacy
            .backend
            .put("welcome.md", b"late", &Put::default())
            .unwrap_err();
        assert_eq!(
            put_err.message(),
            Some(diary_corpus_backend::guard::MOVED_PUT)
        );
        let txn_err = held_legacy
            .backend
            .write_transaction(&mut || Ok(()))
            .unwrap_err();
        assert_eq!(txn_err.message(), Some(MOVED_TRANSACTION));
        assert!(matches!(
            held_legacy.serialized(|| ()),
            Err(TxnError::Closed)
        ));

        // 6. Repeat POST /api/storage-import -> 409 already active (even with blocked header or missing secret)
        let mut blocked_headers = make_headers(
            uid,
            Some(&json!({
                "kind": "webdav",
                "baseUrl": "http://127.0.0.1:9/dav",
                "username": "u",
                "secretRef": "0123456789abcdef0123456789abcdef",
                "corpusRoot": ""
            })),
        );
        blocked_headers.insert("x-cowork-storage-blocked", HeaderValue::from_static("1"));
        let (st, again) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &blocked_headers,
                false,
                Some(Bytes::from(json!({"fingerprint": fp2}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 409);
        assert_eq!(again["detail"], IMPORT_ALREADY_ACTIVE);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn s5b_mock_webdav_storage_import_parity() {
        let tmp = TempDir::new().unwrap();
        let uid = "b2222222-2222-4222-8222-222222222202";
        let files: MockFileStore = Arc::new(Mutex::new(BTreeMap::from([
            (
                "Entries/2026/March/March 7, 2026.md".into(),
                (
                    b"## Saturday, March 7, 2026\n\nDAV note\n".to_vec(),
                    "\"e1\"".into(),
                ),
            ),
            (
                "welcome.md".into(),
                (b"# WebDAV Welcome\n".to_vec(), "\"e2\"".into()),
            ),
            (
                "noevia-backups/manifests/old.json".into(),
                (b"{}".to_vec(), "\"e3\"".into()),
            ),
        ])));
        let dirs = Arc::new(Mutex::new(HashSet::from([
            "Entries".to_owned(),
            "Entries/2026".to_owned(),
            "Entries/2026/March".to_owned(),
            "noevia-backups".to_owned(),
            "noevia-backups/manifests".to_owned(),
        ])));
        let dav_state = MockDavState {
            files,
            dirs,
            force_status: Arc::new(Mutex::new(None)),
            propfind_delay_ms: 0,
            propfind_count: Arc::new(AtomicUsize::new(0)),
            in_flight_propfind: Arc::new(AtomicUsize::new(0)),
            max_in_flight_propfind: Arc::new(AtomicUsize::new(0)),
        };
        let router = Router::new()
            .fallback(mock_dav_handler)
            .with_state(dav_state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app = test_app(tmp.path(), "daily");
        let headers = make_headers(
            uid,
            Some(&json!({
                "kind": "webdav",
                "baseUrl": format!("http://127.0.0.1:{port}/dav"),
                "username": "alice",
                "secret": "pass",
                "corpusRoot": ""
            })),
        );

        let (st, preview) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(preview["fileCount"], 2);
        let fp = preview["fingerprint"].as_str().unwrap().to_owned();

        let (st, applied) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from(json!({"fingerprint": fp}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(applied, json!({"imported": true, "fileCount": 2}));

        let tenant_root = tmp.path().join("users").join(uid);
        let (managed, _) = crate::managed::ready(&tenant_root, uid).unwrap().unwrap();
        assert_eq!(
            managed.get_text("welcome.md").unwrap().as_deref(),
            Some("# WebDAV Welcome\n")
        );
        assert!(managed
            .get_text("noevia-backups/manifests/old.json")
            .unwrap()
            .is_none());

        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn s5b_mock_s3_storage_import_parity() {
        let tmp = TempDir::new().unwrap();
        let uid = "b3333333-3333-4333-8333-333333333303";
        let objects: MockFileStore = Arc::new(Mutex::new(BTreeMap::from([
            (
                "Entries/2026/March/March 7, 2026.md".into(),
                (b"## S3 Entry\n".to_vec(), "\"s1\"".into()),
            ),
            (
                "notes.md".into(),
                (b"# S3 Notes\n".to_vec(), "\"s2\"".into()),
            ),
            (
                "noevia-backups/skip.json".into(),
                (b"{}".to_vec(), "\"s3\"".into()),
            ),
        ])));
        let saw_sigv4 = Arc::new(AtomicBool::new(false));
        let s3_state = MockS3State {
            objects,
            saw_sigv4: saw_sigv4.clone(),
            force_status: Arc::new(Mutex::new(None)),
        };
        let router = Router::new().fallback(mock_s3_handler).with_state(s3_state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app = test_app(tmp.path(), "daily");
        let headers = make_headers(
            uid,
            Some(&json!({
                "kind": "s3",
                "baseUrl": format!("http://127.0.0.1:{port}"),
                "bucket": "diary-bucket",
                "username": "AKIA_TEST",
                "secret": "s3-secret-synthetic",
                "region": "us-east-1",
                "corpusRoot": ""
            })),
        );

        let (st, preview) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(preview["fileCount"], 2);
        assert!(saw_sigv4.load(Ordering::SeqCst));
        let fp = preview["fingerprint"].as_str().unwrap().to_owned();

        let (st, applied) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from(json!({"fingerprint": fp}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(applied, json!({"imported": true, "fileCount": 2}));

        let tenant_root = tmp.path().join("users").join(uid);
        let (managed, settings) = crate::managed::ready(&tenant_root, uid).unwrap().unwrap();
        assert_eq!(
            settings.get("monthly_prefix").and_then(Value::as_str),
            Some("")
        );
        assert_eq!(
            managed.get_text("notes.md").unwrap().as_deref(),
            Some("# S3 Notes\n")
        );

        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn s5b_mid_import_failure_rolls_back_and_leaves_legacy_usable() {
        #[derive(Clone)]
        struct FailOnNthGetDav {
            base: MockDavState,
            get_count: Arc<AtomicUsize>,
            fail_on_get: Arc<AtomicUsize>,
            mutate_on_get: Arc<AtomicUsize>,
        }
        async fn flaky_dav(
            State(st): State<FailOnNthGetDav>,
            req: axum::http::Request<Body>,
        ) -> Response<Body> {
            if req.method().as_str() == "GET" {
                let n = st.get_count.fetch_add(1, Ordering::SeqCst) + 1;
                let fail_at = st.fail_on_get.load(Ordering::SeqCst);
                if fail_at > 0 && n == fail_at {
                    return Response::builder()
                        .status(StatusCode::BAD_GATEWAY)
                        .body(Body::empty())
                        .unwrap();
                }
                let mut_at = st.mutate_on_get.load(Ordering::SeqCst);
                if mut_at > 0 && n == mut_at {
                    st.base.files.lock().unwrap().insert(
                        "welcome.md".into(),
                        (b"# Mutated mid-verify\n".to_vec(), "\"e99\"".into()),
                    );
                }
            }
            mock_dav_handler(State(st.base), req).await
        }

        let tmp = TempDir::new().unwrap();
        let uid = "b4444444-4444-4444-8444-444444444404";
        let base = MockDavState {
            files: Arc::new(Mutex::new(BTreeMap::from([(
                "welcome.md".into(),
                (b"# Stable\n".to_vec(), "\"e1\"".into()),
            )]))),
            dirs: Arc::new(Mutex::new(HashSet::new())),
            force_status: Arc::new(Mutex::new(None)),
            propfind_delay_ms: 0,
            propfind_count: Arc::new(AtomicUsize::new(0)),
            in_flight_propfind: Arc::new(AtomicUsize::new(0)),
            max_in_flight_propfind: Arc::new(AtomicUsize::new(0)),
        };
        let get_count = Arc::new(AtomicUsize::new(0));
        let fail_on_get = Arc::new(AtomicUsize::new(3));
        let mutate_on_get = Arc::new(AtomicUsize::new(0));
        let router = Router::new()
            .fallback(flaky_dav)
            .with_state(FailOnNthGetDav {
                base: base.clone(),
                get_count: get_count.clone(),
                fail_on_get: fail_on_get.clone(),
                mutate_on_get: mutate_on_get.clone(),
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let app = test_app(tmp.path(), "daily");
        let headers = make_headers(
            uid,
            Some(&json!({
                "kind": "webdav",
                "baseUrl": format!("http://127.0.0.1:{port}/dav"),
                "username": "alice",
                "secret": "pass",
                "corpusRoot": ""
            })),
        );

        let (st, preview) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        let fp = preview["fingerprint"].as_str().unwrap().to_owned();

        // Apply fails mid-verification with 502 storageUpstream -> NOT activated, legacy still usable
        let (st, err) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from(json!({"fingerprint": fp}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 502);
        assert_eq!(err["code"], "storageUpstream");
        let tenant_root = tmp.path().join("users").join(uid);
        assert!(!tenant_root.join("managed-diary.active").exists());
        assert!(!tenant_root.join("managed-diary.db").exists());
        assert!(!is_managed_tenant(tmp.path(), uid));

        // Legacy storage is still 100% usable
        let (st, files_resp) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(files_resp["files"][0]["name"], "welcome.md");

        // Now test mutation between snapshot 1 and verification snapshot 2 -> 409 IMPORT_VERIFY_CHANGED
        fail_on_get.store(0, Ordering::SeqCst);
        get_count.store(0, Ordering::SeqCst);
        mutate_on_get.store(2, Ordering::SeqCst);
        let (st, v_err) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from(json!({"fingerprint": fp}).to_string())),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 409);
        assert_eq!(v_err["detail"], IMPORT_VERIFY_CHANGED);
        assert!(!tenant_root.join("managed-diary.active").exists());
        assert!(!is_managed_tenant(tmp.path(), uid));

        // Direct activate_managed rollback check: invalid key leaves no DB and no marker
        let mut bad_files = BTreeMap::new();
        bad_files.insert("../escape.md".to_owned(), b"nope".to_vec());
        let res = activate_managed(&tenant_root, uid, &bad_files, &Map::new(), &[]);
        assert!(matches!(res, Err(ActivateError::Conflict(_))));
        assert!(!tenant_root.join("managed-diary.active").exists());
        assert!(!tenant_root.join("managed-diary.db").exists());

        srv.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn s5b_guards_pending_journal_backup_auth_tombstone_428_bad_body_and_off_decline() {
        let tmp = TempDir::new().unwrap();
        let uid = "b5555555-5555-4555-8555-555555555505";
        let tenant_root = tmp.path().join("users").join(uid);
        let corpus_dir = tenant_root.join("corpus");
        std::fs::create_dir_all(&corpus_dir).unwrap();
        std::fs::write(corpus_dir.join("seed.md"), "# Seed\n").unwrap();

        let app_keyed = test_app_cfg(tmp.path(), "s5b-tenant-key", "", "http://127.0.0.1:9/v1");
        let front = Arc::new(crate::front::Front::new("ctl".into(), "sec".into(), 9));

        // 1. Auth 401 BEFORE body buffering
        let mut no_auth = HeaderMap::new();
        no_auth.insert("x-cowork-user-id", uid.parse().unwrap());
        let mut buffered: Option<Bytes> = None;
        let mut stream: Option<Body> = Some(Body::from("never-read"));
        let resp = handle_front(
            &front,
            &app_keyed,
            LegacyRoute::StorageImport,
            b"",
            &no_auth,
            true,
            &mut buffered,
            &mut stream,
        )
        .await
        .unwrap();
        assert_eq!(resp.status().as_u16(), 401);
        assert!(buffered.is_none());
        assert!(stream.is_some());

        // 2. Missing X-Cowork-Tenant-Assertion 401 BEFORE body buffering
        let headers_keyed = make_headers(uid, Some(&json!({"kind": "local"})));
        let mut buffered: Option<Bytes> = None;
        let mut stream: Option<Body> = Some(Body::from("never-read"));
        let resp = handle_front(
            &front,
            &app_keyed,
            LegacyRoute::StorageImport,
            b"",
            &headers_keyed,
            false,
            &mut buffered,
            &mut stream,
        )
        .await
        .unwrap();
        assert_eq!(resp.status().as_u16(), 401);
        assert!(buffered.is_none());
        assert!(stream.is_some());

        // 3. Invalid request body -> 400 Invalid import request
        let app = test_app(tmp.path(), "daily");
        let headers = make_headers(uid, Some(&json!({"kind": "local"})));
        for bad in [
            b"[]" as &[u8],
            b"null",
            br#"{"fingerprint":null}"#,
            br#"{"fingerprint":""}"#,
            br#"{"fingerprint":"not-hex"}"#,
            br#"{"fingerprint":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}"#,
        ] {
            let (st, val) = read_json(
                handle_server(
                    &app,
                    LegacyRoute::StorageImport,
                    b"",
                    &headers,
                    false,
                    Some(Bytes::copy_from_slice(bad)),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(st, 400, "body={:?}", String::from_utf8_lossy(bad));
            assert_eq!(val["detail"], IMPORT_INVALID_REQUEST);
        }

        // 4. 428 storage_credential_required when secretRef has no secret and not cached
        let uid_428 = "b5555555-5555-4555-8555-555555555506";
        let headers_428 = make_headers(
            uid_428,
            Some(&json!({
                "kind": "webdav",
                "baseUrl": "http://127.0.0.1:9/dav",
                "username": "bob",
                "secretRef": "0123456789abcdef0123456789abcdef",
                "corpusRoot": ""
            })),
        );
        let (st, val) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers_428,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 428);
        assert_eq!(val["detail"]["code"], STORAGE_CREDENTIAL_REQUIRED);

        // 5. Pending journal -> 409 Finish pending diary writes before importing.
        let (st, _) = read_json(
            handle_server(&app, LegacyRoute::Files, b"", &headers, false, None)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 200);
        let journal = LegacyJournal::open(tenant_root.join("index.db")).unwrap();
        let jid = journal
            .enqueue(
                "exchange",
                &json!({"xid": "x-pend", "day": "2026-11-28", "user": "hi", "assistant": "ok"})
                    .to_string(),
            )
            .unwrap();
        let (st, val) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 409);
        assert_eq!(val["detail"], IMPORT_PENDING_WRITES);
        journal.mark_applied(&jid).unwrap();

        // 6. Backup-pending -> 503 crate::backup::uncertain()
        {
            let conn = Connection::open(tenant_root.join("managed-diary.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT OR REPLACE INTO meta VALUES ('backup_effect_pending', '{}');",
            )
            .unwrap();
        }
        let (st, val) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 503);
        assert_eq!(
            val["detail"],
            "Diary backup settlement is uncertain. Saving and deletion remain paused."
        );
        std::fs::remove_file(tenant_root.join("managed-diary.db")).unwrap();

        // 7. S2b tombstone -> 410 tenant deleted (when authenticated; 401 when unauthenticated)
        let uid_del = "b5555555-5555-4555-8555-555555555507";
        app.writers.mark_deleted_natively(uid_del).unwrap();
        let headers_del = make_headers(uid_del, Some(&json!({"kind": "local"})));
        let (st, val) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &headers_del,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 410);
        assert_eq!(val["detail"], "tenant deleted");
        let mut unauth_del = HeaderMap::new();
        unauth_del.insert("x-cowork-user-id", uid_del.parse().unwrap());
        let (st, _) = read_json(
            handle_server(
                &app,
                LegacyRoute::StorageImport,
                b"",
                &unauth_del,
                false,
                Some(Bytes::from_static(b"{}")),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(st, 401);

        // 8. OFF-path (DIARY_RUST_LEGACY_STORAGE=0) -> 421 decline untouched
        let cfg_off = config::parse(
            &json!({
                "port": 0,
                "control_token": "ctl",
                "forward_secret": "sec",
                "auth_token": "tok",
                "tenant_key": "",
                "data_root": tmp.path().to_str().unwrap(),
                "legacy_user_id": "",
                "corpus": {
                    "monthly_prefix": "",
                    "entry_layout": "daily",
                    "entries_prefix": "Entries",
                    "index_file": "INDEX.md",
                    "month_file_template": "{year}-{month02}.md",
                    "index_enabled": true
                },
                "llm": {
                    "main": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_CHAT_MODEL", "fallback_setting_key": ""},
                    "aux": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_AUX_MODEL", "fallback_setting_key": ""}
                }
            })
            .to_string(),
        )
        .unwrap();
        let app_off = Arc::new(App::new(cfg_off));
        let req = axum::http::Request::builder()
            .method(Method::POST)
            .uri("/api/storage-import")
            .header(server::FORWARD_HEADER, "sec")
            .header("authorization", "Bearer tok")
            .header("x-cowork-user-id", uid)
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let resp = server::handle(app_off, req).await;
        assert_eq!(resp.status().as_u16(), 421);
        assert_eq!(
            resp.headers()
                .get(server::DECLINE_HEADER)
                .map(|v| v.as_bytes()),
            Some(b"1".as_slice())
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn s5b_closes_748_residuals_workspace_export_and_recover_state_closed() {
        let tmp = TempDir::new().unwrap();
        let uid = "b6666666-6666-4666-8666-666666666606";
        let tenant_root = tmp.path().join("users").join(uid);
        let corpus_dir = tenant_root.join("corpus");
        std::fs::create_dir_all(&corpus_dir).unwrap();
        std::fs::write(corpus_dir.join("seed.md"), "# Seed\n").unwrap();

        let cfg = config::parse(
            &json!({
                "port": 0,
                "control_token": "ctl",
                "forward_secret": "sec",
                "auth_token": "tok",
                "tenant_key": "",
                "data_root": tmp.path().to_str().unwrap(),
                "legacy_user_id": "",
                "workspace_export": {"impl": "rust", "binary": "", "settings": {}},
                "corpus": {
                    "monthly_prefix": "",
                    "entry_layout": "daily",
                    "entries_prefix": "Entries",
                    "index_file": "INDEX.md",
                    "month_file_template": "{year}-{month02}.md",
                    "index_enabled": true
                },
                "llm": {
                    "main": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_CHAT_MODEL", "fallback_setting_key": ""},
                    "aux": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_AUX_MODEL", "fallback_setting_key": ""}
                }
            })
            .to_string(),
        )
        .unwrap();
        let app = Arc::new(App::new(cfg).with_legacy_storage(true));
        let headers = make_headers(uid, Some(&json!({"kind": "local"})));
        let handle = tokio::runtime::Handle::current();
        let state =
            match resolve_tenant(&app, LegacyRoute::Files, &headers, false, false, handle) {
                ResolveResult::Ready { state, .. } => Some(state),
                _ => None,
            }
            .expect("expected Ready");

        // Mark a dirty doc, close the state, then verify both residuals.
        let journal = LegacyJournal::open(state.index_db_path.clone()).unwrap();
        journal.mark_dirty("seed.md").unwrap();
        close_tenant_state(&state);

        // Residual 1: handle_workspace_export refuses closed store with 503 STORE_CLOSED.
        let (st, val) = read_json(handle_workspace_export(&app, &state)).await;
        assert_eq!(st, 503);
        assert_eq!(val["detail"], STORE_CLOSED);

        // Residual 2: recover_state skips reindex_dirty_legacy and leaves recovered=false when closed.
        recover_state(&app, &state);
        assert!(!state.recovered.load(Ordering::SeqCst));
        assert!(journal.is_dirty("seed.md").unwrap());
    }

    // ---------------------------------------------------------- #3374: S5b pre-flip-ON residuals

    fn preflip_seed_tenant(tmp: &Path, uid: &str) -> PathBuf {
        let tenant_root = tmp.join("users").join(uid);
        let corpus_dir = tenant_root.join("corpus");
        std::fs::create_dir_all(&corpus_dir).unwrap();
        std::fs::write(corpus_dir.join("seed.md"), "# Seed\n").unwrap();
        tenant_root
    }

    async fn preflip_import(app: &Arc<App>, headers: &HeaderMap, body: &[u8]) -> (u16, Value) {
        read_json(
            handle_server(
                app,
                LegacyRoute::StorageImport,
                b"",
                headers,
                false,
                Some(Bytes::copy_from_slice(body)),
            )
            .await
            .unwrap(),
        )
        .await
    }

    /// Neon R1: an empty or schema-less `managed-diary.db` is construction in progress, not an
    /// uncertain backup: without a marker the import proceeds, with one it is an incomplete
    /// activation (Python checks the managed construction before the backup intent).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preflip_schema_less_managed_db_is_not_backup_uncertain() {
        let tmp = TempDir::new().unwrap();
        let app = test_app(tmp.path(), "daily");
        for (i, schema) in [None, Some("CREATE TABLE other(x INTEGER)")]
            .into_iter()
            .enumerate()
        {
            let uid = format!("c3374000-0000-4000-8000-00000000000{i}");
            let tenant_root = preflip_seed_tenant(tmp.path(), &uid);
            let db = tenant_root.join("managed-diary.db");
            match schema {
                None => std::fs::write(&db, b"").unwrap(),
                Some(sql) => Connection::open(&db).unwrap().execute_batch(sql).unwrap(),
            }
            assert!(!crate::backup::pending(&tenant_root));
            let headers = make_headers(&uid, Some(&json!({"kind": "local"})));
            let (st, preview) = preflip_import(&app, &headers, b"{}").await;
            assert_eq!(st, 200, "schema={schema:?} body={preview}");
            assert_eq!(preview["fileCount"], 1);

            std::fs::write(tenant_root.join("managed-diary.active"), uid.as_bytes()).unwrap();
            let (st, val) = preflip_import(&app, &headers, b"{}").await;
            assert_eq!(st, 503, "schema={schema:?}");
            assert_eq!(val["detail"], IMPORT_INCOMPLETE_ACTIVATION);
        }
    }

    /// Neon R2: a hot rollback journal left by a writer killed mid-transaction is rolled back
    /// through a non-creating read-write open, so the committed `active = 1` is read.
    #[test]
    fn preflip_check_managed_state_recovers_a_hot_journal() {
        let uid = "c3374000-0000-4000-8000-000000000010";
        let (src, copy) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let db = "managed-diary.db";
        {
            let c = Connection::open(src.path().join(db)).unwrap();
            c.execute_batch(
                "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE pad(b BLOB);",
            )
            .unwrap();
            c.execute(
                "INSERT INTO meta VALUES ('tenant', ?1), ('active', '1')",
                [uid],
            )
            .unwrap();
        }
        {
            let c = Connection::open(src.path().join(db)).unwrap();
            c.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA cache_size=1; BEGIN IMMEDIATE;")
                .unwrap();
            c.execute("UPDATE meta SET value='0' WHERE key='active'", [])
                .unwrap();
            for _ in 0..64 {
                c.execute("INSERT INTO pad(b) VALUES(zeroblob(8192))", [])
                    .unwrap();
            }
            let journal = format!("{db}-journal");
            assert!(src.path().join(&journal).exists());
            std::fs::copy(src.path().join(db), copy.path().join(db)).unwrap();
            std::fs::copy(src.path().join(&journal), copy.path().join(&journal)).unwrap();
            c.execute_batch("ROLLBACK").unwrap();
        }
        std::fs::write(copy.path().join("managed-diary.active"), uid.as_bytes()).unwrap();
        let ro = crate::managed::open_ro(&copy.path().join(db)).unwrap();
        let refused = ro.query_row("SELECT count(*) FROM meta", [], |r| r.get::<_, i64>(0));
        assert!(matches!(
            refused,
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK
        ));
        drop(ro);
        assert_eq!(check_managed_state(copy.path(), uid), ManagedCheck::Active);
        assert!(!copy.path().join(format!("{db}-journal")).exists());
    }

    /// Neon R3 / Opus R4: after a failed COMMIT the database is read back before any cleanup.
    #[test]
    fn preflip_failed_activation_keeps_a_durable_marker_and_rolls_back_otherwise() {
        let uid = "c3374000-0000-4000-8000-000000000020";
        let seed = |root: &Path, active: Option<&str>| {
            let c = Connection::open(root.join("managed-diary.db")).unwrap();
            c.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);")
                .unwrap();
            c.execute("INSERT INTO meta VALUES ('tenant', ?1)", [uid])
                .unwrap();
            if let Some(v) = active {
                c.execute("INSERT INTO meta VALUES ('active', ?1)", [v])
                    .unwrap();
            }
            std::fs::write(root.join("managed-diary.active"), uid.as_bytes()).unwrap();
        };
        let has = |root: &Path, name: &str| root.join(name).exists();

        // COMMIT reported an error but `active = 1` is on disk: activation stands, marker kept.
        let dir = TempDir::new().unwrap();
        seed(dir.path(), Some("1"));
        assert!(undo_failed_activation(dir.path(), uid, true, false, true));
        assert!(has(dir.path(), "managed-diary.active"));
        assert!(has(dir.path(), "managed-diary.db"));
        assert_eq!(check_managed_state(dir.path(), uid), ManagedCheck::Active);

        // Nothing committed: the marker and the new database are removed.
        let dir = TempDir::new().unwrap();
        seed(dir.path(), None);
        assert!(!undo_failed_activation(dir.path(), uid, true, false, true));
        assert!(!has(dir.path(), "managed-diary.active"));
        assert!(!has(dir.path(), "managed-diary.db"));

        // A pre-existing database is never removed, only the marker this attempt wrote.
        let dir = TempDir::new().unwrap();
        seed(dir.path(), Some("0"));
        assert!(!undo_failed_activation(dir.path(), uid, true, true, true));
        assert!(!has(dir.path(), "managed-diary.active"));
        assert!(has(dir.path(), "managed-diary.db"));

        // Outcome unreadable: keep both, which reads as an incomplete activation.
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("managed-diary.db"),
            b"not a database, only bytes",
        )
        .unwrap();
        std::fs::write(dir.path().join("managed-diary.active"), uid.as_bytes()).unwrap();
        assert!(!undo_failed_activation(dir.path(), uid, true, false, true));
        assert!(has(dir.path(), "managed-diary.active"));
        assert!(has(dir.path(), "managed-diary.db"));
        assert_eq!(
            check_managed_state(dir.path(), uid),
            ManagedCheck::Unavailable(IMPORT_INCOMPLETE_ACTIVATION)
        );
    }

    /// Opus R1: `str(body["fingerprint"])` coerces a 64-digit JSON integer into a match; every
    /// other non-string still answers 400.
    #[test]
    fn preflip_fingerprint_coerces_only_a_64_digit_integer() {
        let parse = |raw: &str| {
            let val: Value = serde_json::from_str(raw).unwrap();
            parse_storage_import_request(&val, raw.as_bytes()).map_err(|r| r.status().as_u16())
        };
        let digits = "1".repeat(64);
        let hex = "a".repeat(64);
        assert_eq!(parse("{}"), Ok(None));
        assert_eq!(
            parse(&format!(r#"{{"fingerprint":"{hex}"}}"#)),
            Ok(Some(ImportFingerprint::Text(hex.clone())))
        );
        assert_eq!(
            parse(&format!(r#"{{"fingerprint":"{digits}"}}"#)),
            Ok(Some(ImportFingerprint::Text(digits.clone())))
        );
        assert_eq!(
            parse(&format!(r#"{{"fingerprint": {digits} }}"#)),
            Ok(Some(ImportFingerprint::NonText))
        );
        // The last duplicate key wins, as in json.loads.
        assert_eq!(
            parse(&format!(r#"{{"fingerprint":"x","fingerprint":{digits}}}"#)),
            Ok(Some(ImportFingerprint::NonText))
        );
        for bad in [
            format!(r#"{{"fingerprint":{}}}"#, "1".repeat(63)),
            format!(r#"{{"fingerprint":{}}}"#, "1".repeat(65)),
            format!(r#"{{"fingerprint":-{}}}"#, "1".repeat(63)),
            r#"{"fingerprint":1e63}"#.into(),
            r#"{"fingerprint":1.5}"#.into(),
            r#"{"fingerprint":0}"#.into(),
            r#"{"fingerprint":true}"#.into(),
            r#"{"fingerprint":null}"#.into(),
            format!(r#"{{"fingerprint":["{hex}"]}}"#),
            format!(r#"{{"fingerprint":{{"v":"{hex}"}}}}"#),
        ] {
            assert_eq!(parse(&bad), Err(400), "body={bad}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preflip_numeric_fingerprint_is_a_409_and_never_activates() {
        let tmp = TempDir::new().unwrap();
        let uid = "c3374000-0000-4000-8000-000000000030";
        preflip_seed_tenant(tmp.path(), uid);
        let app = test_app(tmp.path(), "daily");
        let headers = make_headers(uid, Some(&json!({"kind": "local"})));
        let body = format!(r#"{{"fingerprint":{}}}"#, "1".repeat(64));
        let (st, val) = preflip_import(&app, &headers, body.as_bytes()).await;
        assert_eq!(st, 409);
        assert_eq!(val["detail"], IMPORT_SOURCE_CHANGED);
        assert!(!is_managed_tenant(tmp.path(), uid));
    }

    /// Opus R2: with no `workspace_export.settings`, `meta.settings` holds only the configured
    /// `corpus.<key>` values (`diary_migration.corpus_settings`), not resolved layout defaults.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preflip_activation_settings_store_only_configured_keys() {
        let base = corpus::BaseCorpus {
            entry_layout: Value::String("daily".into()),
            index_enabled: Value::Bool(false),
            ..corpus::BaseCorpus::default()
        };
        let only: Map<String, Value> = base_activation_settings(&base);
        assert_eq!(
            Value::Object(only),
            json!({"entry_layout": "daily", "index_enabled": false})
        );

        let tmp = TempDir::new().unwrap();
        let uid = "c3374000-0000-4000-8000-000000000040";
        let tenant_root = preflip_seed_tenant(tmp.path(), uid);
        let cfg = config::parse(
            &json!({
                "port": 0,
                "control_token": "ctl",
                "forward_secret": "sec",
                "auth_token": "tok",
                "tenant_key": "",
                "data_root": tmp.path().to_str().unwrap(),
                "legacy_user_id": "",
                "corpus": {"entry_layout": "daily", "index_enabled": false},
                "llm": {
                    "main": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_CHAT_MODEL", "fallback_setting_key": ""},
                    "aux": {"base_url": "http://127.0.0.1:9/v1", "chat_model": "stub", "setting_key": "LLM_AUX_MODEL", "fallback_setting_key": ""}
                }
            })
            .to_string(),
        )
        .unwrap();
        let app = Arc::new(App::new(cfg).with_legacy_storage(true));
        let headers = make_headers(uid, Some(&json!({"kind": "local"})));
        let (st, preview) = preflip_import(&app, &headers, b"{}").await;
        assert_eq!(st, 200, "{preview}");
        let fp = preview["fingerprint"].as_str().unwrap().to_owned();
        let (st, done) = preflip_import(
            &app,
            &headers,
            json!({"fingerprint": fp}).to_string().as_bytes(),
        )
        .await;
        assert_eq!(st, 200, "{done}");
        assert_eq!(done["imported"], true);
        let stored: String = Connection::open(tenant_root.join("managed-diary.db"))
            .unwrap()
            .query_row("SELECT value FROM meta WHERE key='settings'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&stored).unwrap(),
            json!({"entry_layout": "daily", "index_enabled": false})
        );
    }

    /// Opus R5: for a natively deleted tenant, X-Cowork-Storage answers 413 / 400 before 410
    /// (Python `_tenant_state`), while auth 401 still comes first and before body buffering.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preflip_deleted_tenant_checks_storage_header_before_410() {
        let tmp = TempDir::new().unwrap();
        let uid = "c3374000-0000-4000-8000-000000000050";
        let app = test_app(tmp.path(), "daily");
        app.writers.mark_deleted_natively(uid).unwrap();
        let front = Arc::new(crate::front::Front::new("ctl".into(), "sec".into(), 9));

        let mut no_auth = HeaderMap::new();
        no_auth.insert("x-cowork-user-id", uid.parse().unwrap());
        let mut buffered: Option<Bytes> = None;
        let mut stream: Option<Body> = Some(Body::from("{}"));
        let resp = handle_front(
            &front,
            &app,
            LegacyRoute::StorageImport,
            b"",
            &no_auth,
            false,
            &mut buffered,
            &mut stream,
        )
        .await
        .unwrap();
        assert_eq!(resp.status().as_u16(), 401);
        assert!(buffered.is_none() && stream.is_some());

        let mut too_large = make_headers(uid, None);
        too_large.insert(
            "x-cowork-storage",
            "a".repeat(MAX_STORAGE_HEADER_LEN + 1).parse().unwrap(),
        );
        let (st, val) = preflip_import(&app, &too_large, b"{}").await;
        assert_eq!(st, 413);
        assert_eq!(val["detail"], "X-Cowork-Storage header too large");
        let mut buffered: Option<Bytes> = None;
        let mut stream: Option<Body> = Some(Body::from("{}"));
        let resp = handle_front(
            &front,
            &app,
            LegacyRoute::StorageImport,
            b"",
            &too_large,
            false,
            &mut buffered,
            &mut stream,
        )
        .await
        .unwrap();
        assert_eq!(resp.status().as_u16(), 413);

        let bad_ref = make_headers(
            uid,
            Some(
                &json!({"kind": "webdav", "baseUrl": "http://127.0.0.1:9/dav", "username": "u", "secretRef": "not-a-ref"}),
            ),
        );
        let (st, val) = preflip_import(&app, &bad_ref, b"{}").await;
        assert_eq!(st, 400);
        assert_eq!(val["detail"], "invalid storage descriptor");

        let ok = make_headers(uid, Some(&json!({"kind": "local"})));
        let (st, val) = preflip_import(&app, &ok, b"{}").await;
        assert_eq!(st, 410);
        assert_eq!(val["detail"], "tenant deleted");
        let (st, val) = preflip_import(&app, &ok, br#"{"fingerprint":null}"#).await;
        assert_eq!(st, 400, "the body is validated before 410, as in Python");
        assert_eq!(val["detail"], IMPORT_INVALID_REQUEST);
    }
}
