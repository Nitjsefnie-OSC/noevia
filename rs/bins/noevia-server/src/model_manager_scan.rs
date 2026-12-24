//! #2304: exact GET folder scan policy.
//! Under `NOEVIA_RUST_MODEL_MANAGER_SCAN=1`, this front owns the generation-fenced in-process
//! scan cache ([`ScanCache`]) and single-flight background refresh, and skips Node's
//! `/internal/model-manager-scan/*` and `/internal/auto-roles/invalidate` bridges.
//! When unset, empty or `0` (default), Core remains the single generation-fenced scan cache.
use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{header, HeaderValue, Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use js_json::{wtf16, JValue};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
pub const PATH: &str = "/api/model-manager/models";
/// Strict opt-in switch: `1` enables the native in-process scan cache and Node-free scan paths;
/// unset, empty or `0` keeps the Core scan-cache bridge; any other value refuses startup.
pub const SWITCH: &str = "NOEVIA_RUST_MODEL_MANAGER_SCAN";
/// Startup line printed once when `NOEVIA_RUST_MODEL_MANAGER_SCAN=1` (no secrets).
pub const STARTUP_LOG: &str =
    "noevia-server: Rust owns the model-manager scan cache and Node-free scan paths (NOEVIA_RUST_MODEL_MANAGER_SCAN=1)";
const PREFIX: &str = "/internal/model-manager-scan/";
const CAP: usize = 8 * 1024 * 1024;
const STALE_MS: i64 = 5000;

/// Strict opt-in parser for [`SWITCH`]: unset, empty or `0` is off; `1` is on; any other value
/// refuses startup without echoing the invalid value.
pub fn parse_switch(raw: Option<&str>) -> Result<bool, String> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{SWITCH} must be unset, 0 or 1")),
    }
}

struct CacheEntry {
    at_ms: i64,
    body: JValue,
    entry_id: u64,
}

#[derive(Default)]
struct CacheInner {
    generation: u64,
    next_entry_id: u64,
    entry: Option<CacheEntry>,
    refresh_in_flight: bool,
}

/// Point-in-time view of [`ScanCache`] used for generation-fenced publish and entry-fenced refresh.
#[derive(Clone)]
pub struct Snapshot {
    pub generation: u64,
    pub entry_id: Option<u64>,
    pub now_ms: i64,
    pub hit: Option<(i64, JValue)>,
}

/// In-process generation-fenced folder-scan cache matching Core `models.cjs`'s `modelScanCache`
/// and single-flight `refreshModelScan`.
#[derive(Default)]
pub struct ScanCache {
    inner: Mutex<CacheInner>,
}

// Never leak cached body contents into diagnostics.
impl std::fmt::Debug for ScanCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f.debug_struct("ScanCache")
            .field("generation", &inner.generation)
            .field("has_entry", &inner.entry.is_some())
            .field("refresh_in_flight", &inner.refresh_in_flight)
            .finish()
    }
}

struct RefreshGuard(Arc<ScanCache>);

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        self.0.finish_refresh();
    }
}

impl ScanCache {
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_at(identity::now_ms())
    }

    pub fn snapshot_at(&self, now_ms: i64) -> Snapshot {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (entry_id, hit) = match inner.entry.as_ref() {
            Some(e) => (Some(e.entry_id), Some((e.at_ms, e.body.clone()))),
            None => (None, None),
        };
        Snapshot {
            generation: inner.generation,
            entry_id,
            now_ms,
            hit,
        }
    }

    /// Conditionally publish `body` iff `generation` still matches `expected_generation`.
    /// Rejects non-object/non-array payloads and payloads exceeding [`CAP`].
    pub fn publish(&self, expected_generation: u64, body: JValue) -> bool {
        self.publish_at(expected_generation, body, identity::now_ms())
    }

    pub fn publish_at(&self, expected_generation: u64, body: JValue, at_ms: i64) -> bool {
        if !matches!(body, JValue::Obj(_) | JValue::Arr(_)) {
            return false;
        }
        if !wtf16::stringify(&body).is_some_and(|s| s.len() <= CAP) {
            return false;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.generation != expected_generation {
            return false;
        }
        inner.next_entry_id = inner.next_entry_id.wrapping_add(1).max(1);
        let entry_id = inner.next_entry_id;
        inner.entry = Some(CacheEntry {
            at_ms,
            body,
            entry_id,
        });
        true
    }

    /// Clear the cached scan and advance the generation so any pre-clear in-flight scan is
    /// discarded on completion (#796).
    pub fn clear(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.generation = inner.generation.wrapping_add(1);
        inner.entry = None;
    }

    pub fn generation(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
    }

    /// Claim the single in-flight refresh slot iff both `generation` and `entry_id` still match.
    pub(crate) fn try_start_refresh(
        &self,
        expected_generation: u64,
        expected_entry_id: Option<u64>,
    ) -> Option<u64> {
        let expected_entry_id = expected_entry_id?;
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.generation != expected_generation {
            return None;
        }
        if inner.entry.as_ref().map(|e| e.entry_id) != Some(expected_entry_id) {
            return None;
        }
        if inner.refresh_in_flight {
            return None;
        }
        inner.refresh_in_flight = true;
        Some(inner.generation)
    }

    /// Claim the single in-flight slot to fill an EMPTY cache (no entry yet, no refresh running).
    pub(crate) fn try_start_fill(&self) -> Option<u64> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if inner.entry.is_some() || inner.refresh_in_flight {
            return None;
        }
        inner.refresh_in_flight = true;
        Some(inner.generation)
    }

    /// Fill an empty cache from the loader in the background (one at a time). `false` when there is
    /// no loader, the cache already holds a scan, or a fill is already running.
    pub(crate) fn spawn_fill(cache: Arc<ScanCache>, loader: Loader) -> bool {
        if !loader.configured() {
            return false;
        }
        let Some(generation) = cache.try_start_fill() else {
            return false;
        };
        tokio::spawn(Self::run_scan(cache, loader, generation));
        true
    }

    async fn run_scan(cache: Arc<ScanCache>, loader: Loader, generation: u64) {
        let _guard = RefreshGuard(Arc::clone(&cache));
        if let Some((status, Some(body))) = loader
            .get_bounded("/api/v1/models", "", SECTIONS_WAIT)
            .await
        {
            if status.is_success() && matches!(body, JValue::Obj(_) | JValue::Arr(_)) {
                let _ = cache.publish(generation, body);
            }
        }
    }

    fn finish_refresh(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.refresh_in_flight = false;
    }

    /// Spawn one bounded background refresh if the entry is still current and no refresh is active.
    pub(crate) fn spawn_refresh(
        cache: Arc<ScanCache>,
        loader: Loader,
        expected_generation: u64,
        expected_entry_id: Option<u64>,
    ) -> bool {
        if !loader.configured() {
            return false;
        }
        let Some(generation) = cache.try_start_refresh(expected_generation, expected_entry_id)
        else {
            return false;
        };
        tokio::spawn(Self::run_scan(cache, loader, generation));
        true
    }
}

/// The folder scan's files from the front's in-process cache, for a hot path that must never wait on
/// the model manager (core reads its `modelScanCache` the same way): `None` without a cached, non-empty
/// scan. An empty cache is filled, and a stale entry refreshed, in the background.
pub(crate) fn cached_models(app: &App) -> Option<Vec<JValue>> {
    let loader = &app.config.model_manager_scan;
    let snap = app.model_scan_cache.snapshot();
    let Some((at_ms, body)) = snap.hit else {
        ScanCache::spawn_fill(Arc::clone(&app.model_scan_cache), loader.clone());
        return None;
    };
    if snap.now_ms.saturating_sub(at_ms) > STALE_MS {
        ScanCache::spawn_refresh(
            Arc::clone(&app.model_scan_cache),
            loader.clone(),
            snap.generation,
            snap.entry_id,
        );
    }
    match body.get("models") {
        JValue::Arr(items) if !items.is_empty() => Some(items.clone()),
        _ => None,
    }
}
#[derive(Clone)]
pub struct Loader {
    base: Option<String>,
    token: Option<String>,
    client: crate::egress::Client,
}
// Config is Debug, but neither the configured URL nor its token may enter diagnostics.
impl std::fmt::Debug for Loader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Loader")
            .field("configured", &self.base.is_some())
            .finish_non_exhaustive()
    }
}
impl Loader {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        Ok(Self {
            base: get("MODEL_LOADER_URL")
                .filter(|v| !v.is_empty())
                .map(|v| v.trim_end_matches('/').to_owned()),
            token: get("MODEL_LOADER_TOKEN").filter(|v| !v.is_empty()),
            // A connection per request, as the model-manager proxy does: one kept open across a
            // stall of either host is dead without either side being told, and the next read would
            // wait out its whole limit on it and answer 502 (sbstndalton/noevia#2828).
            client: crate::egress::Client::builder()
                .no_redirects()
                .no_proxy()
                .pool_max_idle_per_host(0)
                .build()
                .map_err(|_| "model scan client unavailable".to_owned())?,
        })
    }
    pub(crate) fn configured(&self) -> bool {
        self.base.is_some()
    }

    async fn get(&self, query: &str) -> Option<(StatusCode, bool, JValue)> {
        let (status, body) = self
            .get_bounded("/api/v1/models", query, Duration::from_secs(600))
            .await?;
        Some((status, status.is_success(), body?))
    }

    pub(crate) async fn idle_unload(&self) -> Option<(StatusCode, Option<JValue>)> {
        self.get_bounded("/api/v1/idle-unload", "", Duration::from_secs(30))
            .await
    }

    async fn get_bounded(
        &self,
        path: &str,
        query: &str,
        timeout: Duration,
    ) -> Option<(StatusCode, Option<JValue>)> {
        self.send_bounded(Method::GET, path, query, timeout).await
    }

    async fn send_bounded(
        &self,
        method: Method,
        path: &str,
        query: &str,
        timeout: Duration,
    ) -> Option<(StatusCode, Option<JValue>)> {
        self.send_bounded_with_body(method, path, query, None, timeout)
            .await
    }

    async fn send_bounded_with_body(
        &self,
        method: Method,
        path: &str,
        query: &str,
        body: Option<String>,
        timeout: Duration,
    ) -> Option<(StatusCode, Option<JValue>)> {
        let base = self.base.as_ref()?;
        let endpoint = if query.is_empty() {
            format!("{base}{path}")
        } else {
            format!("{base}{path}?{query}")
        };
        let url = reqwest::Url::parse(&endpoint).ok()?;
        // Node fetch refuses userinfo; never silently turn a URL into Basic credentials.
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let mut request = self
            .client
            .request(method, url)
            .header(header::CONTENT_TYPE, "application/json")
            .timeout(timeout);
        if let Some(body) = body {
            request = request.body(body);
        }
        if let Some(token) = &self.token {
            let mut value = HeaderValue::from_str(token).ok()?;
            value.set_sensitive(true);
            request = request.header("x-model-loader-token", value);
        }
        let mut res = request.send().await.ok()?;
        let status = res.status();
        if [301, 302, 303, 307, 308].contains(&status.as_u16())
            && res.headers().contains_key(header::LOCATION)
        {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = res.chunk().await.ok()? {
            if chunk.len() > CAP.saturating_sub(bytes.len()) {
                return Some((status, None));
            }
            bytes.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&bytes);
        let value = wtf16::parse(&text).unwrap_or_else(|_| JValue::Str(text.into_owned()));
        Some((status, Some(value)))
    }

    /// Core's `models.cjs` `sidecarLoadedAmong` probe: `GET /api/v1/backends` (4 s timeout),
    /// returning the `backends` array of a 2xx answer, else `None`.
    pub async fn backends(&self) -> Option<Vec<JValue>> {
        let (status, body) = self
            .get_bounded("/api/v1/backends", "", Duration::from_secs(4))
            .await?;
        match body?.get("backends") {
            JValue::Arr(backends) if status.is_success() => Some(backends.clone()),
            _ => None,
        }
    }

    /// Engine Live: the body of a 2xx `GET /api/v1/devices` with a `devices` array, else `None`
    /// (also what a model manager without the route answers).
    pub(crate) async fn devices(&self) -> Option<JValue> {
        let (status, body) = self
            .get_bounded("/api/v1/devices", "", Duration::from_secs(3))
            .await?;
        body.filter(|b| status.is_success() && matches!(b.get("devices"), JValue::Arr(_)))
    }

    /// Engine Live: the body of a 2xx `GET /api/v1/engine-slots` with an `engines` array, else `None`
    /// (also what a model manager without the route answers).
    pub(crate) async fn engine_slots(&self) -> Option<JValue> {
        let (status, body) = self
            .get_bounded("/api/v1/engine-slots", "", Duration::from_secs(2))
            .await?;
        body.filter(|b| status.is_success() && matches!(b.get("engines"), JValue::Arr(_)))
    }

    /// Core's `embedding-service.cjs` status probe: `GET /api/v1/embedding-service` (4 s timeout),
    /// returning the JSON body of a 2xx answer with `managed: true`, else `None`.
    pub async fn embedding_service(&self) -> Option<JValue> {
        let (status, body) = self
            .get_bounded("/api/v1/embedding-service", "", Duration::from_secs(4))
            .await?;
        let body = body?;
        (status.is_success() && body.get("managed").as_bool() == Some(true)).then_some(body)
    }

    /// Core's freshFolderScan: `GET /api/v1/models` now, the `models` array of a 2xx answer, else `None`.
    pub async fn fresh_scan(&self) -> Option<Vec<JValue>> {
        let (status, body) = self
            .get_bounded("/api/v1/models", "", SECTIONS_WAIT)
            .await?;
        match body?.get("models") {
            JValue::Arr(models) if status.is_success() => Some(models.clone()),
            _ => None,
        }
    }

    /// `GET /api/v1/sections`, as Core's presetSections (server/routes/models.cjs): `None` without a
    /// loader, on a non-2xx answer or when `sections` is not an array. An entry is a name or an
    /// object; `hasFile` counts only as a JSON boolean.
    pub async fn sections(&self) -> Option<Sections> {
        let (status, body) = self
            .get_bounded("/api/v1/sections", "", SECTIONS_WAIT)
            .await?;
        let body = body?;
        let JValue::Arr(items) = body.get("sections") else {
            return None;
        };
        if !status.is_success() {
            return None;
        }
        let sections = items
            .iter()
            .map(|x| match x {
                JValue::Str(name) => Section {
                    name: Some(name.to_string()),
                    has_file: None,
                },
                other => Section {
                    name: other.get("name").as_str().map(str::to_owned),
                    has_file: match other.get("hasFile") {
                        JValue::Bool(b) => Some(*b),
                        _ => None,
                    },
                },
            })
            .collect();
        let revision = match body.get("revision") {
            JValue::Str(r) if !r.is_empty() => Some(r.to_string()),
            _ => None,
        };
        Some(Sections { sections, revision })
    }

    /// `DELETE /api/v1/sections/{name}?baseRevision=`; `true` on a 2xx answer, `false` on anything
    /// else, including no answer.
    pub async fn delete_section(&self, name: &str, base_revision: Option<&str>) -> bool {
        let path = format!("/api/v1/sections/{}", encode_component(name));
        let query = base_revision
            .map(|r| format!("baseRevision={}", encode_component(r)))
            .unwrap_or_default();
        matches!(
            self.send_bounded(Method::DELETE, &path, &query, SECTIONS_WAIT)
                .await,
            Some((status, _)) if status.is_success()
        )
    }

    /// Core's removePresetSection: only a section the loader lists is ever deleted, under the revision it
    /// listed, and with `only_without_file` one the loader does not say has no file is kept
    /// (`has_file: Some(true)` when it says it has one). Never fails; `removed` is false for no loader,
    /// no listing, no such section or a refused delete.
    pub async fn remove_section(&self, name: &str, only_without_file: bool) -> Removal {
        let none = Removal {
            removed: false,
            has_file: None,
        };
        if !self.configured() || name.is_empty() {
            return none;
        }
        let Some(listing) = self.sections().await else {
            return none;
        };
        let Some(section) = listing
            .sections
            .iter()
            .find(|s| s.name.as_deref() == Some(name))
        else {
            return none;
        };
        if only_without_file && section.has_file != Some(false) {
            return Removal {
                removed: false,
                has_file: (section.has_file == Some(true)).then_some(true),
            };
        }
        Removal {
            removed: self.delete_section(name, listing.revision.as_deref()).await,
            has_file: None,
        }
    }

    /// `POST /api/v1/models/delete` with `includeFiles: true` for a single models-folder key.
    pub(crate) async fn delete_files(&self, key: &str) -> Option<(StatusCode, Option<JValue>)> {
        if !self.configured()
            || key.is_empty()
            || key.starts_with('/')
            || key.contains('\0')
            || key.matches('/').count() > 4
        {
            return None;
        }
        if key
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        {
            return None;
        }
        let body = serde_json::json!({ "models": [key], "includeFiles": true }).to_string();
        self.send_bounded_with_body(
            Method::POST,
            "/api/v1/models/delete",
            "",
            Some(body),
            Duration::from_secs(600),
        )
        .await
    }
}

const SECTIONS_WAIT: Duration = Duration::from_secs(15);

/// One models.ini section as the loader lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: Option<String>,
    pub has_file: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sections {
    pub sections: Vec<Section>,
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    pub removed: bool,
    pub has_file: Option<bool>,
}

/// JavaScript's encodeURIComponent: everything but letters, digits and `-_.!~*'()` is escaped.
pub(crate) fn encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
fn error(status: StatusCode, message: &str) -> Response<Body> {
    reply::error(status, message, true)
}
fn unavailable() -> Response<Body> {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Model scan cache is unavailable. Try again shortly.",
    )
}
fn answer(status: StatusCode, body: &JValue, cached: bool) -> Response<Body> {
    let Some(text) = wtf16::stringify(body) else {
        return unavailable();
    };
    let mut res = reply::json_text(status, text, true);
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if cached {
        res.headers_mut()
            .insert("x-model-scan", HeaderValue::from_static("cached"));
    }
    res
}
pub(crate) fn opaque<'a>(v: &'a JValue, key: &str) -> Option<&'a str> {
    v.get(key).as_str().filter(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
/// Core's `clear` op (#2550): its cached folder scan is dropped and a new generation starts, as
/// Core's own `/api/models/*` writes and its auto-tune resume bridge do. `false`: Core did not
/// confirm (an older Core has no such op).
pub async fn clear(app: &App) -> bool {
    if app.config.model_manager_scan_native {
        app.model_scan_cache.clear();
        return true;
    }
    tokio::time::timeout(
        crate::auto_roles_routes::CORE_CACHE_LIMIT,
        cache(app, "clear", &serde_json::json!({})),
    )
    .await
    .is_ok_and(|v| v.is_some_and(|v| v.get("cleared") == &JValue::Bool(true)))
}
pub(crate) async fn cache(app: &App, op: &str, body: &serde_json::Value) -> Option<JValue> {
    let (status, bytes) = app
        .config
        .research
        .node_call(&format!("{PREFIX}{op}"), body, Duration::from_secs(5))
        .await?;
    if status != 200 || bytes.len() > CAP + 4096 {
        return None;
    }
    wtf16::parse(std::str::from_utf8(&bytes).ok()?).ok()
}
fn detail(body: JValue) -> JValue {
    if matches!(body, JValue::Obj(_) | JValue::Arr(_)) {
        body
    } else {
        let text = if body.truthy() {
            js_json::to_js_string(&body).unwrap_or_default()
        } else {
            String::new()
        };
        JValue::obj([("error", JValue::Str(text))])
    }
}
pub async fn serve(
    app: &Arc<App>,
    conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    if path != PATH || req.method() != Method::GET {
        return app.proxy.forward(conn.peer, req).await;
    }
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let gate = Arc::clone(&app.identity);
    let id = match tokio::task::spawn_blocking(move || {
        gate.gate_blocking(&creds, PATH, identity::now_ms())
    })
    .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(r)) => return r.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    if id.user.role != server_auth::Role::Admin {
        return error(
            StatusCode::FORBIDDEN,
            "Administrator required for model management",
        );
    }
    let loader = &app.config.model_manager_scan;
    if !loader.configured() {
        return error(
            StatusCode::NOT_FOUND,
            "Model management service is not configured",
        );
    }
    enum SnapshotFence {
        None,
        Native(u64),
        Legacy(JValue),
    }
    let query = parts.uri.query().unwrap_or("");
    // A nonempty query bypasses the shared cache entirely. A bare '?' has URL.search == ''.
    let snapshot = if query.is_empty() {
        if app.config.model_manager_scan_native {
            let snap = app.model_scan_cache.snapshot();
            if let Some((at_ms, body)) = snap.hit {
                if snap.now_ms.saturating_sub(at_ms) > STALE_MS {
                    ScanCache::spawn_refresh(
                        Arc::clone(&app.model_scan_cache),
                        loader.clone(),
                        snap.generation,
                        snap.entry_id,
                    );
                }
                return answer(StatusCode::OK, &body, true);
            }
            SnapshotFence::Native(snap.generation)
        } else {
            let Some(value) = cache(app, "snapshot", &serde_json::json!({})).await else {
                return unavailable();
            };
            if opaque(&value, "token").is_none() || opaque(&value, "entryToken").is_none() {
                return unavailable();
            }
            let hit = value.get("hit");
            if !matches!(hit, JValue::Null) {
                if !matches!(hit, JValue::Obj(_)) || matches!(hit.get("body"), JValue::Undefined) {
                    return unavailable();
                }
                let (Some(now), Some(at)) = (value.get("now").as_num(), hit.get("at").as_num())
                else {
                    return unavailable();
                };
                if !now.is_finite() || !at.is_finite() {
                    return unavailable();
                }
                if now - at > 5000.0 {
                    // The owner merely schedules its existing single in-flight refresher if this
                    // exact cache entry is still current; it never chooses public freshness policy.
                    if let Some(token) = opaque(&value, "entryToken").map(str::to_owned) {
                        let app = Arc::clone(app);
                        tokio::spawn(async move {
                            let _ =
                                cache(&app, "refresh", &serde_json::json!({"token":token})).await;
                        });
                    }
                }
                return answer(StatusCode::OK, hit.get("body"), true);
            }
            SnapshotFence::Legacy(value)
        }
    } else {
        SnapshotFence::None
    };
    let Some((status, ok, body)) = loader.get(query).await else {
        return error(
            StatusCode::BAD_GATEWAY,
            "The model management service is not responding.",
        );
    };
    let body = detail(body);
    if ok {
        match snapshot {
            SnapshotFence::None => {}
            SnapshotFence::Native(generation) => {
                // Publication is conditional and best effort. An intervening clear/write advances
                // the generation so a stale pre-clear scan is discarded (#796).
                let _ = app.model_scan_cache.publish(generation, body.clone());
            }
            SnapshotFence::Legacy(snapshot) => {
                // Publication is conditional and best effort. A restarted owner or intervening write
                // cannot accept the old epoch/generation. Never retry against a new instance/token.
                if let Some(json) = wtf16::stringify(&body) {
                    let _ = cache(
                        app,
                        "publish",
                        &serde_json::json!({"token":opaque(&snapshot,"token"),"bodyJson":json}),
                    )
                    .await;
                }
            }
        }
        answer(status, &body, false)
    } else {
        let reason = if body.get("detail").truthy() {
            body.get("detail").clone()
        } else if body.get("error").truthy() {
            body.get("error").clone()
        } else {
            JValue::Str("Model management request failed.".into())
        };
        answer(status, &JValue::obj([("error", reason)]), false)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    #[test]
    fn config_diagnostics_never_print_loader_url_or_credentials() {
        let loader = Loader::from_lookup(|key| match key {
            "MODEL_LOADER_URL" => Some(
                "http://synthetic-user:synthetic-password@synthetic-loader.invalid/private-target"
                    .into(),
            ),
            "MODEL_LOADER_TOKEN" => Some("must-stay-private".into()),
            _ => None,
        })
        .expect("synthetic loader config");
        let diagnostic = format!("{loader:?}");
        assert!(diagnostic.contains("configured: true"));
        assert!(!diagnostic.contains("synthetic-loader"));
        assert!(!diagnostic.contains("synthetic-user"));
        assert!(!diagnostic.contains("synthetic-password"));
        assert!(!diagnostic.contains("private-target"));
        assert!(!diagnostic.contains("must-stay-private"));
    }

    #[test]
    fn parse_switch_is_strict_and_never_echoes_invalid_values() {
        assert_eq!(parse_switch(None), Ok(false));
        assert_eq!(parse_switch(Some("")), Ok(false));
        assert_eq!(parse_switch(Some("0")), Ok(false));
        assert_eq!(parse_switch(Some("1")), Ok(true));
        for bad in ["true", "rust", "yes", "on", "2", "secret-token-value"] {
            let err = parse_switch(Some(bad)).expect_err("invalid switch value must fail");
            assert!(err.contains(SWITCH), "error must name switch: {err}");
            assert!(!err.contains(bad), "error must not echo raw value: {err}");
        }
    }

    #[test]
    fn scan_cache_enforces_generation_entry_single_flight_and_debug_safety() {
        let cache = ScanCache::default();
        let snap0 = cache.snapshot_at(10_000);
        assert_eq!(snap0.generation, 0);
        assert!(snap0.hit.is_none());
        assert!(snap0.entry_id.is_none());

        // Non-object/non-array payloads are rejected.
        assert!(!cache.publish_at(snap0.generation, JValue::Str("nope".into()), 10_000));
        assert!(!cache.publish_at(snap0.generation, JValue::Null, 10_000));

        // Oversized payloads (> CAP) are rejected.
        let oversized = JValue::obj([("models", JValue::Str("x".repeat(CAP)))]);
        assert!(!cache.publish_at(snap0.generation, oversized, 10_000));

        // Clear advances generation and rejects stale publication (#796).
        cache.clear();
        assert!(!cache.publish_at(
            snap0.generation,
            JValue::obj([("models", JValue::Arr(vec![]))]),
            10_001,
        ));
        assert!(cache.snapshot_at(10_002).hit.is_none());

        // Publishing on the current generation succeeds and hides body in Debug.
        let snap1 = cache.snapshot_at(10_002);
        let body = JValue::obj([(
            "models",
            JValue::Arr(vec![JValue::Str("private-model-name".into())]),
        )]);
        assert!(cache.publish_at(snap1.generation, body.clone(), 10_002));
        let dbg = format!("{cache:?}");
        assert!(dbg.contains("has_entry: true"));
        assert!(!dbg.contains("private-model-name"));

        let snap2 = cache.snapshot_at(15_003);
        assert_eq!(snap2.hit, Some((10_002, body)));
        // Single-flight refresh claims once, refuses duplicate and stale entry_id.
        assert_eq!(
            cache.try_start_refresh(snap2.generation, Some(999_999)),
            None
        );
        assert_eq!(
            cache.try_start_refresh(snap2.generation, snap2.entry_id),
            Some(snap2.generation)
        );
        assert_eq!(
            cache.try_start_refresh(snap2.generation, snap2.entry_id),
            None
        );
        cache.finish_refresh();
        // Publishing a new entry invalidates the previous entry_id for refresh.
        assert!(cache.publish_at(
            snap2.generation,
            JValue::obj([("models", JValue::Arr(vec![]))]),
            15_004,
        ));
        assert_eq!(
            cache.try_start_refresh(snap2.generation, snap2.entry_id),
            None
        );
    }
}
