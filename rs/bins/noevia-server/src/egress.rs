//! Single structural outbound egress chokepoint for `noevia-server`.
//!
//! Every outbound HTTP, model-stream, and `hyper` HTTP/1.1 client in `rs/bins/noevia-server/src/`
//! MUST be constructed through this module (enforced workspace-wide by `tests/egress_chokepoint.rs`).
//!
//! Before every outbound request, DNS lookup, TCP/HTTP1 connect, and redirect hop, this module:
//! 1. Classifies the destination URL using `provider_egress` op 1 + op 7
//!    ([`crate::hermes_diary_bridge::verify_upstream_url_local`]) plus pinned/resolved IP checks
//!    sharing [`crate::provider_deployment::ip_is_local`] (loopback + RFC 1918 + IPv6 ULA minus
//!    AWS IPv6 IMDS; CGNAT, link-local IMDS, and public IPs are external).
//!    When tainted, arbitrary `.internal`, `.local`, and single-label hostnames are NOT treated
//!    as local pre-DNS — only `localhost`, the Docker Desktop host alias, local IP literals, and
//!    explicitly configured local service hosts on [`TaintSource`] may resolve.
//! 2. Checks the current Tokio task-local [`EgressContext`] tenant off the async worker thread
//!    (via `tokio::task::spawn_blocking`, or lock-only preloaded RAM cache inside synchronous
//!    redirect callbacks):
//!    - Bound tenant (`Some(user_id)`): checks THAT tenant only (members/untainted owners unaffected).
//!    - Unbound / `Credential::Legacy` / anonymous (`None`): fails **closed** whenever ANY tenant
//!      in the instance is Diary-tainted or has a corrupt/legacy taint file.
//! 3. If the destination is external and taint applies:
//!    - Marks the per-request `refused_external` flag so `lib.rs` returns
//!      `403 {"error":"diary_tainted_external_refused","code":"diary_tainted_external_refused"}`,
//!    - Aborts BEFORE DNS resolution or TCP connect with [`DiaryTaintedExternalRefused`] (zero
//!      outbound packets).
//! 4. Enforces `.no_proxy()` unconditionally on every constructed client and wraps every redirect
//!    policy with the taint-aware hop guard.

use crate::hermes_diary_bridge::{self, BridgeState, LineageHeader};
use crate::provider_deployment::ip_is_local;
use crate::App;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Body, Certificate, IntoUrl, Method, Request, Response};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

/// Stable error marker carried in [`DiaryTaintedExternalRefused`].
pub const TAINTED_ERR_CODE: &str = "diary_tainted_external_refused";

/// How long a connection nobody uses may be taken up again. Servers close an idle one on their own (the inference gate
/// after 30 s, Node and llama-server after 5 s). A request written into a connection that is just being closed fails,
/// and it may not be sent again blindly, so an answer to a card given at that moment ended in an error. Well under
/// every server's own limit, that moment is never met.
pub const IDLE_REUSE: Duration = Duration::from_secs(2);

/// Error returned inside a `reqwest::Error` source chain (and by direct egress guards) whenever
/// an external outbound request is blocked because the tenant (or instance, when untagged) is
/// Diary-tainted.
#[derive(Debug, Clone, Copy)]
pub struct DiaryTaintedExternalRefused;

impl std::fmt::Display for DiaryTaintedExternalRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(TAINTED_ERR_CODE)
    }
}

impl std::error::Error for DiaryTaintedExternalRefused {}

/// Returns `true` if `err` or any error in its `.source()` chain is [`DiaryTaintedExternalRefused`].
pub fn is_diary_tainted_error(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        if e.is::<DiaryTaintedExternalRefused>() {
            return true;
        }
        // `std::io::Error::source()` delegates to `custom.source()` and skips `get_ref()`,
        // so inspect `io::Error::get_ref()` directly for wrapped `DiaryTaintedExternalRefused`.
        if let Some(io_err) = e.downcast_ref::<std::io::Error>() {
            if let Some(inner) = io_err.get_ref() {
                if inner.is::<DiaryTaintedExternalRefused>() {
                    return true;
                }
            }
        }
        cur = e.source();
    }
    false
}

/// Per-`App` taint source bound into every HTTP request and background job context.
#[derive(Clone)]
pub struct TaintSource {
    pub bridge: Arc<BridgeState>,
    pub data_dir: Option<PathBuf>,
    pub default_provider_id: String,
    pub local_gate_base: Option<String>,
    /// Explicitly operator-configured local service hostnames (lowercased) permitted pre-DNS
    /// when a tenant is tainted (e.g. compose service names from `INFERENCE_BASE_URL`,
    /// `MODEL_MANAGER_BASE_URL`, `DIARY_BASE_URL`, `NOEVIA_LEGACY_UPSTREAM`).
    pub allowed_local_hosts: Arc<Vec<String>>,
}

static LIVE_SOURCES: OnceLock<Mutex<Vec<Weak<TaintSource>>>> = OnceLock::new();

/// Verified caller credential class attached to [`EgressContext`].
/// In `token` mode, only explicit `ServiceToken`, `BrowserSession`, and `DeviceToken` callers
/// may be exempted from an unrelated token's taint; `Legacy` and `Unbound` always fail closed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CredentialScope {
    /// `nvs_*` service token (`device_grants.id`, 32 lowercase hex in v4).
    ServiceToken { token_id: String },
    /// Owner/member browser cookie (`Credential::Session`).
    BrowserSession,
    /// `nva_*` native device token (non-service `Credential::Device`).
    DeviceToken { grant_id: String },
    /// `UI_AUTH_TOKEN` legacy compatibility credential (always fails closed if any taint exists).
    Legacy,
    /// Server work nobody is signed in for, of a kind named in [`BackgroundJob`]. Not held up by one
    /// token's taint; a whole-account lock still stops it.
    Background { job: BackgroundJob },
    /// Anonymous or unbound background task (always fails closed if any taint exists).
    #[default]
    Unbound,
}

/// Background work that keeps running while a service token is Diary-tainted, unless
/// `NOEVIA_DIARY_BACKGROUND_JOBS=block`. A whole-account lock stops all of it.
///
/// [`BackgroundJob::OffsiteBackup`] is the owner's decision, not a proof. Every other entry needs a
/// test that reads a marked Diary through the bridge, runs the job against an external-classified
/// server and finds no marker in what was sent (`tests/hermes_diary/background_jobs.rs`; sign-in
/// renewal: the two brokers' own tests). Anything without that proof stays
/// [`CredentialScope::Unbound`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundJob {
    /// The provider status poll: `GET <provider>/models`, no body (provider_status.rs).
    ProviderStatus,
    /// MCP tool listing: fixed `initialize` / `tools/list` requests (mcp_discovery_backend.rs).
    ToolDiscovery,
    /// Renewing a stored sign-in: the request holds only the stored refresh token.
    SignInRefresh,
    /// The nightly off-site backup and its copy to Drive or S3, and nothing else. Its archive does
    /// hold the Diary, encrypted with the owner's backup key: the owner decided on 2026-12-22 that
    /// it keeps running.
    OffsiteBackup,
}

impl TaintSource {
    pub fn from_bridge(
        bridge: Arc<BridgeState>,
        data_dir: Option<PathBuf>,
        default_provider_id: String,
        local_gate_base: Option<String>,
        allowed_local_hosts: Vec<String>,
    ) -> Arc<Self> {
        if let Some(dir) = data_dir.as_deref() {
            bridge.preload_from_disk(dir);
        }
        let mut hosts: Vec<String> = allowed_local_hosts
            .into_iter()
            .map(|h| h.trim().trim_end_matches('.').to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .collect();
        hosts.sort();
        hosts.dedup();
        let src = Arc::new(Self {
            bridge,
            data_dir,
            default_provider_id,
            local_gate_base,
            allowed_local_hosts: Arc::new(hosts),
        });
        register_live_source(&src);
        src
    }

    pub fn is_tainted_blocking(&self, tenant_id: Option<&str>) -> bool {
        match tenant_id {
            Some(uid) if !uid.is_empty() => self
                .bridge
                .is_tenant_tainted_blocking(self.data_dir.as_deref(), uid),
            _ => self
                .bridge
                .is_any_tenant_tainted_blocking(self.data_dir.as_deref()),
        }
    }

    pub fn is_context_tainted_blocking(
        &self,
        tenant_id: Option<&str>,
        cred: &CredentialScope,
        lineage: &LineageHeader,
    ) -> bool {
        match tenant_id {
            Some(uid) if !uid.is_empty() => self.bridge.is_request_tainted_blocking(
                self.data_dir.as_deref(),
                uid,
                cred,
                lineage,
            ),
            _ => self
                .bridge
                .is_any_tenant_request_tainted_blocking(self.data_dir.as_deref(), cred),
        }
    }

    /// Lock-only RAM check (zero disk I/O — safe on sync callbacks inside Tokio async workers).
    pub fn is_tainted_ram_only(&self, tenant_id: Option<&str>) -> bool {
        match tenant_id {
            Some(uid) if !uid.is_empty() => self.bridge.is_tenant_tainted_ram_only(uid),
            _ => self.bridge.is_any_tenant_tainted_ram_only(),
        }
    }

    pub fn is_context_tainted_ram_only(
        &self,
        tenant_id: Option<&str>,
        cred: &CredentialScope,
        lineage: &LineageHeader,
    ) -> bool {
        match tenant_id {
            Some(uid) if !uid.is_empty() => {
                self.bridge.is_request_tainted_ram_only(uid, cred, lineage)
            }
            _ => self.bridge.is_any_tenant_request_tainted_ram_only(cred),
        }
    }

    /// Async taint check that runs disk verification via `tokio::task::spawn_blocking` (zero
    /// synchronous `std::fs` on Tokio async worker threads).
    pub async fn is_tainted_async(&self, tenant_id: Option<String>) -> bool {
        match tenant_id {
            Some(uid) if !uid.is_empty() => {
                self.bridge
                    .diary_egress_tainted(self.data_dir.clone(), uid)
                    .await
            }
            _ => {
                self.bridge
                    .is_any_tenant_tainted_async(self.data_dir.clone())
                    .await
            }
        }
    }

    pub async fn is_context_tainted_async(
        &self,
        tenant_id: Option<String>,
        cred: CredentialScope,
        lineage: LineageHeader,
    ) -> bool {
        match tenant_id {
            Some(uid) if !uid.is_empty() => {
                self.bridge
                    .is_request_tainted_async(self.data_dir.clone(), uid, cred, lineage)
                    .await
            }
            _ => {
                self.bridge
                    .is_any_tenant_request_tainted_async(self.data_dir.clone(), cred)
                    .await
            }
        }
    }
}

/// Extracts a hostname from an operator-configured URL if that URL is classified as local.
pub fn extract_local_host_from_url(raw: &str, default_provider_id: &str) -> Option<String> {
    if hermes_diary_bridge::verify_upstream_url_local(raw, default_provider_id).is_err() {
        return None;
    }
    let parsed = url::Url::parse(raw.trim()).ok()?;
    match parsed.host()? {
        url::Host::Domain(d) => Some(d.trim_end_matches('.').to_ascii_lowercase()),
        _ => None,
    }
}

fn register_live_source(src: &Arc<TaintSource>) {
    let reg = LIVE_SOURCES.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = reg.lock() {
        guard.retain(|w| w.strong_count() > 0);
        if !guard.iter().any(|w| {
            w.upgrade()
                .is_some_and(|existing| Arc::ptr_eq(&existing, src))
        }) {
            guard.push(Arc::downgrade(src));
        }
    }
}

fn live_sources_snapshot() -> Result<Vec<Arc<TaintSource>>, ()> {
    let reg = LIVE_SOURCES.get_or_init(|| Mutex::new(Vec::new()));
    match reg.lock() {
        Ok(mut guard) => {
            guard.retain(|w| w.strong_count() > 0);
            Ok(guard.iter().filter_map(Weak::upgrade).collect())
        }
        Err(_) => Err(()), // poisoned mutex -> fail closed
    }
}

/// Task-local egress context carried across HTTP requests and spawned background jobs.
#[derive(Clone)]
pub struct EgressContext {
    tenant_id: Arc<RwLock<Option<String>>>,
    credential_scope: Arc<RwLock<CredentialScope>>,
    lineage: Arc<RwLock<LineageHeader>>,
    source: Arc<TaintSource>,
    refused_external: Arc<AtomicBool>,
}

impl EgressContext {
    pub fn for_app(app: &App) -> Self {
        Self {
            tenant_id: Arc::new(RwLock::new(None)),
            credential_scope: Arc::new(RwLock::new(CredentialScope::Unbound)),
            lineage: Arc::new(RwLock::new(LineageHeader::Absent)),
            source: Arc::clone(&app.egress_source),
            refused_external: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Work for `user_id`. Started inside a request of the same account it keeps that request's
    /// credential and lineage ([`caller_scope`]), so a tainted token stays blocked and the owner's
    /// own work is not; anywhere else it is `Unbound`.
    pub fn for_tenant(app: &App, user_id: impl Into<String>) -> Self {
        Self::for_source(Arc::clone(&app.egress_source), Some(user_id.into()))
    }

    /// [`EgressContext::for_tenant`] for code that holds only the [`TaintSource`].
    pub fn for_source(source: Arc<TaintSource>, user_id: Option<String>) -> Self {
        let (scope, lineage) = caller_scope(&source, user_id.as_deref());
        Self::for_source_with_scope(source, user_id, scope, lineage)
    }

    pub fn for_source_with_scope(
        source: Arc<TaintSource>,
        user_id: Option<String>,
        scope: CredentialScope,
        lineage: LineageHeader,
    ) -> Self {
        let opt = user_id.filter(|s| !s.trim().is_empty());
        Self {
            tenant_id: Arc::new(RwLock::new(opt)),
            credential_scope: Arc::new(RwLock::new(scope)),
            lineage: Arc::new(RwLock::new(lineage)),
            source,
            refused_external: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Binds the tenant. A verified [`CredentialScope`] belongs to the tenant it was verified for,
    /// so moving a context to a different tenant falls back to `Unbound` (fail closed). The lineage
    /// header stays: it can only add taint.
    pub fn set_tenant(&self, user_id: &str) {
        if user_id.trim().is_empty() {
            return;
        }
        if let Ok(mut g) = self.tenant_id.write() {
            if g.as_deref().is_some_and(|prev| prev != user_id) {
                self.set_credential_scope(CredentialScope::Unbound);
            }
            *g = Some(user_id.to_owned());
        }
    }

    pub fn set_identity(&self, user_id: &str, scope: CredentialScope, lineage: LineageHeader) {
        if !user_id.trim().is_empty() {
            if let Ok(mut g) = self.tenant_id.write() {
                *g = Some(user_id.to_owned());
            }
        }
        if let Ok(mut g) = self.credential_scope.write() {
            *g = scope;
        }
        if let Ok(mut g) = self.lineage.write() {
            *g = lineage;
        }
    }

    pub fn set_credential_scope(&self, scope: CredentialScope) {
        if let Ok(mut g) = self.credential_scope.write() {
            *g = scope;
        }
    }

    pub fn set_lineage(&self, lineage: LineageHeader) {
        if let Ok(mut g) = self.lineage.write() {
            *g = lineage;
        }
    }

    pub fn tenant(&self) -> Option<String> {
        self.tenant_id.read().ok().and_then(|g| g.clone())
    }

    pub fn credential_scope(&self) -> CredentialScope {
        self.credential_scope
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or(CredentialScope::Unbound)
    }

    pub fn lineage(&self) -> LineageHeader {
        self.lineage
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or(LineageHeader::Malformed)
    }

    pub fn mark_refused(&self) {
        self.refused_external.store(true, Ordering::SeqCst);
    }

    pub fn was_taint_refused(&self) -> bool {
        self.refused_external.load(Ordering::SeqCst)
    }

    /// Snapshot for a detached child task: preserves tenant, credential scope, lineage, and taint
    /// source while keeping a fresh per-task refusal flag so background tasks cannot race with an
    /// already-completed HTTP reply.
    pub fn detached_clone(&self) -> Self {
        Self {
            tenant_id: Arc::new(RwLock::new(self.tenant())),
            credential_scope: Arc::new(RwLock::new(self.credential_scope())),
            lineage: Arc::new(RwLock::new(self.lineage())),
            source: Arc::clone(&self.source),
            refused_external: Arc::new(AtomicBool::new(false)),
        }
    }
}

tokio::task_local! {
    static EGRESS_CTX: EgressContext;
}

/// The context of the running task, or the one handed to this blocking-pool thread
/// ([`spawn_blocking_in_context`]).
fn ambient_context() -> Option<EgressContext> {
    current_context().or_else(crate::extraction::current_blocking_egress_context)
}

/// The verified credential and lineage of the request this code runs in, when that request belongs
/// to `tenant_id` on the same server state. Anything else (no request, another account, no
/// account) is `Unbound`: a credential never speaks for an account it was not verified for.
pub fn caller_scope(
    source: &TaintSource,
    tenant_id: Option<&str>,
) -> (CredentialScope, LineageHeader) {
    match (ambient_context(), tenant_id) {
        (Some(ctx), Some(uid))
            if Arc::ptr_eq(&ctx.source.bridge, &source.bridge)
                && ctx.tenant().as_deref() == Some(uid) =>
        {
            (ctx.credential_scope(), ctx.lineage())
        }
        _ => (CredentialScope::Unbound, LineageHeader::Absent),
    }
}

/// Runs `fut` inside an explicit [`EgressContext`].
pub async fn scope_context<F: Future>(ctx: EgressContext, fut: F) -> F::Output {
    EGRESS_CTX.scope(ctx, fut).await
}

/// Runs `fut` scoped to `app` with no specific tenant (fail-closed if any tenant is tainted).
pub async fn scope_app<F: Future>(app: &App, fut: F) -> F::Output {
    EGRESS_CTX.scope(EgressContext::for_app(app), fut).await
}

/// Runs `fut` scoped to `app` and a specific `user_id`.
pub async fn scope_tenant<F: Future>(app: &App, user_id: impl Into<String>, fut: F) -> F::Output {
    EGRESS_CTX
        .scope(EgressContext::for_tenant(app, user_id), fut)
        .await
}

/// Runs `fut` scoped to a [`TaintSource`] and optional `user_id`.
pub async fn scope_source<F: Future>(
    source: Arc<TaintSource>,
    user_id: Option<String>,
    fut: F,
) -> F::Output {
    EGRESS_CTX
        .scope(EgressContext::for_source(source, user_id), fut)
        .await
}

/// Sets the active tenant on the current task-local [`EgressContext`], if one is bound.
pub fn set_current_tenant(user_id: &str) {
    let _ = EGRESS_CTX.try_with(|ctx| ctx.set_tenant(user_id));
}

/// Sets the active [`CredentialScope`] on the current task-local [`EgressContext`], if bound.
pub fn set_current_credential_scope(scope: CredentialScope) {
    let _ = EGRESS_CTX.try_with(|ctx| ctx.set_credential_scope(scope));
}

/// Sets the active [`LineageHeader`] on the current task-local [`EgressContext`], if bound.
pub fn set_current_lineage(lineage: LineageHeader) {
    let _ = EGRESS_CTX.try_with(|ctx| ctx.set_lineage(lineage));
}

/// Marks the active task-local [`EgressContext`] as having refused an external call due to Diary taint.
pub fn mark_current_refused() {
    let _ = EGRESS_CTX.try_with(|ctx| ctx.mark_refused());
}

/// Returns a cloned handle to the current task-local [`EgressContext`], if bound.
pub fn current_context() -> Option<EgressContext> {
    EGRESS_CTX.try_with(Clone::clone).ok()
}

/// Spawns a Tokio task that inherits the current task-local [`EgressContext`] (if any).
pub fn spawn_in_context<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match current_context() {
        Some(ctx) => {
            let child = ctx.detached_clone();
            tokio::spawn(EGRESS_CTX.scope(child, fut))
        }
        None => tokio::spawn(fut),
    }
}

/// Spawns a Tokio background task bound to `app` and `user_id`.
pub fn spawn_for_tenant<F>(
    app: &App,
    user_id: impl Into<String>,
    fut: F,
) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let ctx = EgressContext::for_tenant(app, user_id);
    tokio::spawn(EGRESS_CTX.scope(ctx, fut))
}

/// Runs `f` on the blocking pool with the caller's [`EgressContext`] still reachable: a task-local
/// does not cross `spawn_blocking`, so work started from there would otherwise lose its caller.
pub fn spawn_blocking_in_context<F, R>(f: F) -> tokio::task::JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let ctx = ambient_context().map(|ctx| ctx.detached_clone());
    tokio::task::spawn_blocking(move || crate::extraction::with_blocking_egress_context(ctx, f))
}

/// Like [`spawn_for_tenant`] for one of the proven [`BackgroundJob`]s: a verified caller is kept
/// (so a tainted token cannot use the job as a way out), and without one the job runs as itself.
pub fn spawn_tenant_job<F>(
    app: &App,
    user_id: impl Into<String>,
    job: BackgroundJob,
    fut: F,
) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let ctx = EgressContext::for_tenant(app, user_id);
    if ctx.credential_scope() == CredentialScope::Unbound {
        ctx.set_credential_scope(CredentialScope::Background { job });
    }
    tokio::spawn(EGRESS_CTX.scope(ctx, fut))
}

/// Runs `fut` as one of the proven [`BackgroundJob`]s, with no account and no caller.
pub async fn scope_job<F: Future>(app: &App, job: BackgroundJob, fut: F) -> F::Output {
    let ctx = EgressContext::for_app(app);
    ctx.set_credential_scope(CredentialScope::Background { job });
    EGRESS_CTX.scope(ctx, fut).await
}

/// Spawns a Tokio background task bound to `app` (no tenant -> fail-closed if any tenant is tainted).
pub fn spawn_for_app<F>(app: &App, fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let ctx = EgressContext::for_app(app);
    tokio::spawn(EGRESS_CTX.scope(ctx, fut))
}

/// Spawns a Tokio background task bound to a [`TaintSource`] and optional `user_id`.
pub fn spawn_for_source<F>(
    source: Arc<TaintSource>,
    user_id: Option<String>,
    fut: F,
) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let ctx = EgressContext::for_source(source, user_id);
    tokio::spawn(EGRESS_CTX.scope(ctx, fut))
}

/// `scheme://authority` of `raw`, cut before its path, query or fragment. Only the authority decides
/// where a request goes; its bytes are kept as written, so an odd host (a percent sign, non-ASCII,
/// punycode) still reaches the classifier, which counts it as external.
fn origin_part(raw: &str) -> &str {
    let raw = raw.trim();
    let Some(start) = raw.find("://").map(|at| at + 3) else {
        return raw;
    };
    let end = raw
        .get(start..)
        .and_then(|rest| rest.find(['/', '\\', '?', '#']))
        .map_or(raw.len(), |at| start + at);
    raw.get(..end).unwrap_or(raw)
}

/// Classifies `raw` URL as local (`true`) vs external (`false`) via `provider_egress` op 1 + op 7
/// (`verify_upstream_url_local`, sharing `provider_deployment::ip_is_local`).
///
/// When `strict_domain` is `true` (used pre-DNS whenever a tenant/context is Diary-tainted, R5-4),
/// arbitrary `.internal`, `.local`, and single-label hostnames are NOT treated as local before
/// resolution — only `localhost`, the Docker Desktop host alias, local IP literals, and explicitly
/// operator-configured `allowed_local_hosts` pass.
pub fn url_is_local_strict(
    raw: &str,
    default_provider_id: &str,
    allowed_local_hosts: &[String],
    strict_domain: bool,
) -> bool {
    // The origin alone: a percent sign in the path or query (`/search?pattern=two%20words`) says
    // nothing about the host, and used to make a loopback address count as external.
    if hermes_diary_bridge::verify_upstream_url_local(origin_part(raw), default_provider_id)
        .is_err()
    {
        return false;
    }
    let Ok(parsed) = url::Url::parse(raw.trim()) else {
        return false;
    };
    match parsed.host() {
        Some(url::Host::Ipv4(v4)) => ip_is_local(IpAddr::V4(v4)),
        Some(url::Host::Ipv6(v6)) => ip_is_local(IpAddr::V6(v6)),
        Some(url::Host::Domain(d)) => {
            if !strict_domain {
                return true;
            }
            let host = d.trim_end_matches('.').to_ascii_lowercase();
            host == "localhost"
                || host == "host.docker.internal" // host-hygiene: allow local-hostname -- standard Docker Desktop host alias
                || allowed_local_hosts.iter().any(|h| h == &host)
        }
        None => false,
    }
}

/// Convenience locality check using default non-strict domain policy (for unit tests/classification).
pub fn url_is_local(raw: &str, default_provider_id: &str) -> bool {
    url_is_local_strict(raw, default_provider_id, &[], false)
}

/// Async taint check (runs disk verification off async workers via `spawn_blocking`, R5-7).
pub async fn is_current_context_tainted_async() -> bool {
    if let Some(ctx) = current_context() {
        let uid = ctx.tenant();
        let cred = ctx.credential_scope();
        let lineage = ctx.lineage();
        return ctx
            .source
            .is_context_tainted_async(uid, cred, lineage)
            .await;
    }
    let Ok(sources) = live_sources_snapshot() else {
        return true;
    };
    for src in sources {
        if src.is_tainted_async(None).await {
            return true;
        }
    }
    false
}

/// Lock-only RAM taint check (zero disk I/O — for strictly synchronous callbacks such as redirect
/// hop inspection where `spawn_blocking` cannot be awaited).
fn is_current_context_tainted_ram_only() -> bool {
    if let Ok(tainted) = EGRESS_CTX.try_with(|ctx| {
        let uid = ctx.tenant();
        let cred = ctx.credential_scope();
        let lineage = ctx.lineage();
        ctx.source
            .is_context_tainted_ram_only(uid.as_deref(), &cred, &lineage)
    }) {
        return tainted;
    }
    let Ok(sources) = live_sources_snapshot() else {
        return true;
    };
    sources.iter().any(|s| s.is_tainted_ram_only(None))
}

/// What counts as this server's own local services, for the work that asks. Work without a context (a task
/// that gives a model lease back, a renewal) is held to the same list as everybody else: with an empty one
/// even the server's own model engine was "outside" to it, and any Diary lock refused the call.
fn local_rules() -> (String, Arc<Vec<String>>) {
    match current_context() {
        Some(ctx) => (
            ctx.source.default_provider_id.clone(),
            Arc::clone(&ctx.source.allowed_local_hosts),
        ),
        None => shared_rules(&live_sources_snapshot().unwrap_or_default()),
    }
}

/// The rules all of `sources` agree on. A server has one; only tests have more in a process.
fn shared_rules(sources: &[Arc<TaintSource>]) -> (String, Arc<Vec<String>>) {
    let Some((first, rest)) = sources.split_first() else {
        return ("default".to_owned(), Arc::default());
    };
    let same_id = |s: &Arc<TaintSource>| s.default_provider_id == first.default_provider_id;
    let id = if rest.iter().all(same_id) {
        first.default_provider_id.clone()
    } else {
        "default".to_owned()
    };
    let everywhere = |h: &&String| rest.iter().all(|s| s.allowed_local_hosts.contains(h));
    let hosts = first.allowed_local_hosts.iter().filter(everywhere);
    (id, Arc::new(hosts.cloned().collect()))
}

/// Async outbound URL check (zero sync `std::fs` on async workers; enforces R5-4 strict pre-DNS
/// domain allowlist and R5-5 IPv6 IMDS/CGNAT rules).
pub async fn check_outbound_url_async(
    url: &str,
    pinned: &[SocketAddr],
) -> Result<(), DiaryTaintedExternalRefused> {
    let (def_id, allowed_hosts) = local_rules();
    // Fast path: if strictly local (IP literal / localhost / Docker host alias / configured
    // local service host) AND all pinned addrs are local, allow immediately without touching taint.
    let strictly_local = url_is_local_strict(url, &def_id, &allowed_hosts, true)
        && pinned.iter().all(|a| ip_is_local(a.ip()));
    if strictly_local {
        return Ok(());
    }
    if is_current_context_tainted_async().await {
        mark_current_refused();
        return Err(DiaryTaintedExternalRefused);
    }
    Ok(())
}

/// Synchronous outbound URL check (for non-async contexts / redirect hop callbacks; uses lock-only
/// RAM taint cache so it never blocks Tokio async workers on disk I/O).
pub fn check_outbound_url(
    url: &str,
    pinned: &[SocketAddr],
) -> Result<(), DiaryTaintedExternalRefused> {
    let (def_id, allowed_hosts) = local_rules();
    let strictly_local = url_is_local_strict(url, &def_id, &allowed_hosts, true)
        && pinned.iter().all(|a| ip_is_local(a.ip()));
    if strictly_local {
        return Ok(());
    }
    if is_current_context_tainted_ram_only() {
        mark_current_refused();
        return Err(DiaryTaintedExternalRefused);
    }
    Ok(())
}

/// Async check on resolved socket addresses at connect/DNS time (closes DNS rebinding).
pub async fn check_resolved_addrs_async(
    addrs: &[SocketAddr],
) -> Result<(), DiaryTaintedExternalRefused> {
    if !addrs.is_empty() && addrs.iter().all(|a| ip_is_local(a.ip())) {
        return Ok(());
    }
    if is_current_context_tainted_async().await {
        mark_current_refused();
        return Err(DiaryTaintedExternalRefused);
    }
    Ok(())
}

/// Async check for local-sidecar external-egress bridges (`n8n`, `hermes`, `code_egress`,
/// `cli-runner`, browser CDP, SearXNG) whose TCP/Unix hop is local yet whose backend performs
/// external internet egress.
pub async fn check_external_egress_allowed_async() -> Result<(), DiaryTaintedExternalRefused> {
    if is_current_context_tainted_async().await {
        mark_current_refused();
        return Err(DiaryTaintedExternalRefused);
    }
    Ok(())
}

/// Direct callback-friendly check for workspace crates (such as `embedding-worker` and
/// `local-search`) that own their own HTTP loop outside `noevia-server`.
pub fn url_allowed_for_source(source: &TaintSource, tenant_id: Option<&str>, url: &str) -> bool {
    if url_is_local_strict(
        url,
        &source.default_provider_id,
        &source.allowed_local_hosts,
        true,
    ) {
        return true;
    }
    !source.is_tainted_blocking(tenant_id)
}

/// Context-aware variant of [`url_allowed_for_source`] preserving `CredentialScope` and lineage.
pub fn url_allowed_for_source_ctx(
    source: &TaintSource,
    tenant_id: Option<&str>,
    cred: &CredentialScope,
    lineage: &LineageHeader,
    url: &str,
) -> bool {
    if url_is_local_strict(
        url,
        &source.default_provider_id,
        &source.allowed_local_hosts,
        true,
    ) {
        return true;
    }
    !source.is_context_tainted_blocking(tenant_id, cred, lineage)
}

/// Helper for route handlers that want to refuse immediately with `403 diary_tainted_external_refused`
/// before spawning a streaming response or invoking an external-egress sidecar.
pub async fn refuse_if_tenant_tainted(
    app: &Arc<App>,
    user_id: &str,
) -> Option<axum::response::Response<axum::body::Body>> {
    if hermes_diary_bridge::diary_egress_tainted_for_ctx(app, user_id).await {
        mark_current_refused();
        return Some(hermes_diary_bridge::diary_tainted_refused_response());
    }
    None
}

/// Guarded DNS lookup: refuses external hostnames BEFORE any OS DNS query when the active
/// context is Diary-tainted, and verifies resolved IPs afterwards.
pub async fn lookup_host(host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
    let trimmed = host.trim().trim_end_matches('.');
    let bracketed = if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]")
    } else {
        trimmed.to_owned()
    };
    let synthetic_url = format!("http://{bracketed}:{port}/");
    if check_outbound_url_async(&synthetic_url, &[]).await.is_err() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            DiaryTaintedExternalRefused,
        ));
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((trimmed, port)).await?.collect();
    if check_resolved_addrs_async(&addrs).await.is_err() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            DiaryTaintedExternalRefused,
        ));
    }
    Ok(addrs)
}

/// Where one of the server's own network names points (`egress`, in `CODE_EGRESS_HOST` and
/// `COWORK_CODE_NET_ADDR`). The Diary lock has no say here: the name comes from the operator's settings at
/// start, so asking for it can't carry anything out. Refusing it left the Code relay out of the sandbox's
/// reach, and could leave the code-network guard without an address to guard. Only for such names, never
/// for one from a person, a model or a stored setting (tests/egress_chokepoint.rs names the callers).
pub async fn lookup_own_name(host: &str) -> std::io::Result<Vec<IpAddr>> {
    let found = tokio::net::lookup_host((host.trim().trim_end_matches('.'), 0)).await?;
    Ok(found.map(|a| a.ip()).collect())
}

// ---------------------------------------------------------------------------
// DNS resolver & synthetic reqwest::Error constructor (zero outbound packets, no panic path)
// ---------------------------------------------------------------------------

struct AlwaysRefuseTainted;

impl Resolve for AlwaysRefuseTainted {
    fn resolve(&self, _name: Name) -> Resolving {
        Box::pin(async {
            Err(Box::new(DiaryTaintedExternalRefused) as Box<dyn std::error::Error + Send + Sync>)
        })
    }
}

/// Produces a genuine `reqwest::Error` carrying [`DiaryTaintedExternalRefused`] WITHOUT making
/// any OS DNS query, opening any socket, or having a panic/live-DNS fallback path (R5-7).
async fn refused_reqwest_error() -> reqwest::Error {
    static REFUSE_CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let maybe_client = REFUSE_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(AlwaysRefuseTainted))
            .build()
            .ok()
    });
    if let Some(client) = maybe_client {
        if let Err(e) = client
            .get("http://diary-tainted-refused.invalid/")
            .send()
            .await
        {
            return e;
        }
    }
    // Pure local syntax error fallback (never performs DNS or network I/O).
    match reqwest::Client::new().get("http://[invalid").build() {
        Err(e) => e,
        Ok(req) => {
            // Even if URL validation somehow changed, build on empty string fails synchronously.
            let _ = req;
            match reqwest::Client::new().get("").build() {
                Err(e) => e,
                Ok(_) => unreachable!("reqwest::RequestBuilder::build on empty URL always fails"),
            }
        }
    }
}

struct EgressDnsResolver {
    inner: Option<Arc<dyn Resolve>>,
}

impl Resolve for EgressDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let inner = self.inner.clone();
        let ctx_opt = current_context();
        Box::pin(async move {
            let name_str = name.as_str().to_owned();
            // Pre-DNS strict check (R5-4): refuse external / unallowlisted domain BEFORE OS DNS.
            let pre_url = format!("http://{name_str}/");
            let pre_ok = match ctx_opt.clone() {
                Some(ctx) => {
                    EGRESS_CTX
                        .scope(ctx, async { check_outbound_url_async(&pre_url, &[]).await })
                        .await
                }
                None => check_outbound_url_async(&pre_url, &[]).await,
            };
            if let Err(refused) = pre_ok {
                return Err(Box::new(refused) as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: Vec<SocketAddr> = match inner {
                Some(custom) => custom.resolve(name).await?.collect(),
                None => {
                    let host = format!("{name_str}:0");
                    tokio::net::lookup_host(host)
                        .await
                        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?
                        .collect()
                }
            };
            let post_ok = match ctx_opt {
                Some(ctx) => {
                    EGRESS_CTX
                        .scope(ctx, async { check_resolved_addrs_async(&addrs).await })
                        .await
                }
                None => check_resolved_addrs_async(&addrs).await,
            };
            if let Err(refused) = post_ok {
                return Err(Box::new(refused) as Box<dyn std::error::Error + Send + Sync>);
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

// ---------------------------------------------------------------------------
// Drop-in egress::Client / ClientBuilder / RequestBuilder wrappers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Client {
    inner: reqwest::Client,
    pinned_addrs: Arc<Vec<(String, Vec<SocketAddr>)>>,
}

#[derive(Clone, Copy, Debug)]
enum RedirectMode {
    None,
    MaxHops(usize),
}

pub struct ClientBuilder {
    inner: reqwest::ClientBuilder,
    custom_resolver: Option<Arc<dyn Resolve>>,
    redirect_mode: RedirectMode,
    pinned_addrs: Vec<(String, Vec<SocketAddr>)>,
}

impl Client {
    pub fn builder() -> ClientBuilder {
        ClientBuilder {
            inner: reqwest::Client::builder()
                .no_proxy()
                .pool_idle_timeout(IDLE_REUSE),
            custom_resolver: None,
            redirect_mode: RedirectMode::MaxHops(10),
            pinned_addrs: Vec::new(),
        }
    }

    pub fn new() -> Self {
        Self::builder().build().unwrap_or_else(|_| Self {
            inner: reqwest::Client::new(),
            pinned_addrs: Arc::new(Vec::new()),
        })
    }

    fn pinned_for_url(&self, url: &str) -> Vec<SocketAddr> {
        if self.pinned_addrs.is_empty() {
            return Vec::new();
        }
        let Ok(parsed) = reqwest::Url::parse(url) else {
            return Vec::new();
        };
        let Some(host) = parsed.host_str() else {
            return Vec::new();
        };
        self.pinned_addrs
            .iter()
            .filter(|(h, _)| h.eq_ignore_ascii_case(host))
            .flat_map(|(_, addrs)| addrs.iter().copied())
            .collect()
    }

    pub fn request<U: IntoUrl>(&self, method: Method, url: U) -> RequestBuilder {
        let url_hint = url.as_str().to_owned();
        let inner = self.inner.request(method, url);
        RequestBuilder {
            inner,
            url_hint,
            pinned_addrs: Arc::clone(&self.pinned_addrs),
        }
    }

    pub fn get<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::GET, url)
    }

    pub fn post<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::POST, url)
    }

    pub fn put<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::PUT, url)
    }

    pub fn patch<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::PATCH, url)
    }

    pub fn delete<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::DELETE, url)
    }

    pub fn head<U: IntoUrl>(&self, url: U) -> RequestBuilder {
        self.request(Method::HEAD, url)
    }

    pub async fn execute(&self, request: Request) -> Result<Response, reqwest::Error> {
        let url = request.url().as_str();
        let pinned = self.pinned_for_url(url);
        if check_outbound_url_async(url, &pinned).await.is_err() {
            return Err(refused_reqwest_error().await);
        }
        self.inner.execute(request).await
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientBuilder {
    /// `.no_proxy()` is ALWAYS enabled on every egress client (R5-5); kept as an explicit no-op
    /// for ergonomic call-site clarity.
    pub fn no_proxy(mut self) -> Self {
        self.inner = self.inner.no_proxy();
        self
    }

    /// Disables following HTTP redirects (`Policy::none()`).
    pub fn no_redirects(mut self) -> Self {
        self.redirect_mode = RedirectMode::None;
        self
    }

    /// Follows up to `max_hops` redirects, ALWAYS enforcing the Diary egress taint guard on every
    /// redirect target hop (R5-5: callers cannot pass an unguarded `reqwest::redirect::Policy`).
    pub fn max_redirects(mut self, max_hops: usize) -> Self {
        self.redirect_mode = RedirectMode::MaxHops(max_hops);
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.inner = self.inner.timeout(timeout);
        self
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.inner = self.inner.connect_timeout(timeout);
        self
    }

    pub fn pool_max_idle_per_host(mut self, max: usize) -> Self {
        self.inner = self.inner.pool_max_idle_per_host(max);
        self
    }

    pub fn user_agent<V>(mut self, value: V) -> Self
    where
        V: TryInto<HeaderValue>,
        V::Error: Into<axum::http::Error>,
    {
        self.inner = self.inner.user_agent(value);
        self
    }

    pub fn add_root_certificate(mut self, cert: Certificate) -> Self {
        self.inner = self.inner.add_root_certificate(cert);
        self
    }

    pub fn dns_resolver<R: Resolve + 'static>(mut self, resolver: Arc<R>) -> Self {
        self.custom_resolver = Some(resolver);
        self
    }

    pub fn resolve_to_addrs(mut self, domain: &str, addrs: &[SocketAddr]) -> Self {
        self.pinned_addrs.push((domain.to_owned(), addrs.to_vec()));
        self.inner = self.inner.resolve_to_addrs(domain, addrs);
        self
    }

    pub fn build(mut self) -> Result<Client, reqwest::Error> {
        let resolver = Arc::new(EgressDnsResolver {
            inner: self.custom_resolver.take(),
        });
        // Unconditionally enforce `.no_proxy()` on every client (R5-5).
        self.inner = self.inner.no_proxy().dns_resolver(resolver);
        self.inner = match self.redirect_mode {
            RedirectMode::None => self.inner.redirect(reqwest::redirect::Policy::none()),
            RedirectMode::MaxHops(max_hops) => {
                self.inner
                    .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                        if attempt.previous().len() >= max_hops {
                            return attempt.error("too many redirects");
                        }
                        if check_outbound_url(attempt.url().as_str(), &[]).is_err() {
                            return attempt.error(DiaryTaintedExternalRefused);
                        }
                        attempt.follow()
                    }))
            }
        };
        let inner = self.inner.build()?;
        Ok(Client {
            inner,
            pinned_addrs: Arc::new(self.pinned_addrs),
        })
    }
}

pub struct RequestBuilder {
    inner: reqwest::RequestBuilder,
    url_hint: String,
    pinned_addrs: Arc<Vec<(String, Vec<SocketAddr>)>>,
}

impl RequestBuilder {
    pub fn header<K, V>(mut self, key: K, value: V) -> Self
    where
        HeaderName: TryFrom<K>,
        <HeaderName as TryFrom<K>>::Error: Into<axum::http::Error>,
        HeaderValue: TryFrom<V>,
        <HeaderValue as TryFrom<V>>::Error: Into<axum::http::Error>,
    {
        self.inner = self.inner.header(key, value);
        self
    }

    pub fn headers(mut self, headers: HeaderMap) -> Self {
        self.inner = self.inner.headers(headers);
        self
    }

    pub fn bearer_auth<T: std::fmt::Display>(mut self, token: T) -> Self {
        self.inner = self.inner.bearer_auth(token);
        self
    }

    pub fn basic_auth<U, P>(mut self, username: U, password: Option<P>) -> Self
    where
        U: std::fmt::Display,
        P: std::fmt::Display,
    {
        self.inner = self.inner.basic_auth(username, password);
        self
    }

    pub fn query<T: serde::Serialize + ?Sized>(mut self, query: &T) -> Self {
        self.inner = self.inner.query(query);
        self
    }

    pub fn body<T: Into<Body>>(mut self, body: T) -> Self {
        self.inner = self.inner.body(body);
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.inner = self.inner.timeout(timeout);
        self
    }

    pub fn try_clone(&self) -> Option<Self> {
        Some(Self {
            inner: self.inner.try_clone()?,
            url_hint: self.url_hint.clone(),
            pinned_addrs: Arc::clone(&self.pinned_addrs),
        })
    }

    pub fn build(self) -> Result<Request, reqwest::Error> {
        self.inner.build()
    }

    pub async fn send(self) -> Result<Response, reqwest::Error> {
        let pinned: Vec<SocketAddr> = if self.pinned_addrs.is_empty() {
            Vec::new()
        } else if let Ok(parsed) = reqwest::Url::parse(&self.url_hint) {
            if let Some(host) = parsed.host_str() {
                self.pinned_addrs
                    .iter()
                    .filter(|(h, _)| h.eq_ignore_ascii_case(host))
                    .flat_map(|(_, addrs)| addrs.iter().copied())
                    .collect()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        if check_outbound_url_async(&self.url_hint, &pinned)
            .await
            .is_err()
        {
            return Err(refused_reqwest_error().await);
        }
        self.inner.send().await
    }
}

// ---------------------------------------------------------------------------
// Upstream model-stream & destination-checked hyper HTTP/1.1 connect+handshake
// ---------------------------------------------------------------------------

impl Client {
    /// Builds a no-redirect, no-proxy model client (replaces `model_stream::client()`).
    pub fn model_default() -> Result<Self, String> {
        Self::builder()
            .no_redirects()
            .no_proxy()
            .build()
            .map_err(|e| format!("model client: {e}"))
    }

    /// Builds a local-network-only client (replaces `model_stream::net::this_network_client()`),
    /// still enforced by the egress chokepoint.
    pub fn this_network() -> Result<Self, String> {
        struct LocalOnlyResolver;
        impl Resolve for LocalOnlyResolver {
            fn resolve(&self, name: Name) -> Resolving {
                Box::pin(async move {
                    let host = format!("{}:0", name.as_str());
                    let found =
                        tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host(host))
                            .await
                            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
                                Box::new(e)
                            })?
                            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
                                Box::new(e)
                            })?;
                    let all: Vec<SocketAddr> = found.collect();
                    if all.is_empty()
                        || !all
                            .iter()
                            .all(|a| model_stream::net::on_this_network(a.ip()))
                    {
                        return Err(Box::new(model_stream::net::NotOnThisNetwork)
                            as Box<dyn std::error::Error + Send + Sync>);
                    }
                    let addrs: Addrs = Box::new(all.into_iter());
                    Ok(addrs)
                })
            }
        }
        Self::builder()
            .no_redirects()
            .no_proxy()
            .dns_resolver(Arc::new(LocalOnlyResolver))
            .build()
            .map_err(|e| format!("machine client: {e}"))
    }

    /// Runs a [`model_stream::run`] call after verifying `request.url` through
    /// [`check_outbound_url_async`] (and DNS resolution through [`EgressDnsResolver`]).
    pub async fn model_stream_run(
        &self,
        request: model_stream::Request<'_>,
        cancel: &model_stream::Cancel,
        emit: &mut (dyn FnMut(model_stream::Event) + Send),
    ) -> Result<model_stream::Completion, model_stream::Error> {
        if check_outbound_url_async(request.url, &[]).await.is_err() {
            return Err(model_stream::Error::Connect {
                detail: TAINTED_ERR_CODE.to_owned(),
                refused_address: true,
            });
        }
        model_stream::run(&self.inner, request, cancel, emit).await
    }
}

pub type Http1Connection<T, B> = hyper::client::conn::http1::Connection<T, B>;
pub type Http1SendRequest<B> = hyper::client::conn::http1::SendRequest<B>;

/// Error returned by [`http1_connect_and_handshake`].
#[derive(Debug)]
pub enum Http1ConnectError {
    DiaryTainted,
    Connect(std::io::Error),
    Handshake(hyper::Error),
}

/// Destination-checked TCP connect + `hyper` HTTP/1.1 handshake (R5-2: sole place in
/// `noevia-server` constructing `hyper::client::conn::http1` connections).
///
/// Checks destination URL and resolved IPs against the structural egress policy BEFORE opening
/// a TCP socket. When `external_egress_sidecar` is `true` (e.g. `n8n` / `hermes` workspaces),
/// refuses whenever the active tenant (or instance when untagged) is Diary-tainted even though
/// the sidecar's TCP address is local/Docker.
pub async fn http1_connect_and_handshake<B>(
    host: &str,
    port: u16,
    external_egress_sidecar: bool,
) -> Result<
    (
        Http1SendRequest<B>,
        Http1Connection<hyper_util::rt::TokioIo<tokio::net::TcpStream>, B>,
    ),
    Http1ConnectError,
>
where
    B: hyper::body::Body + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    if external_egress_sidecar && check_external_egress_allowed_async().await.is_err() {
        return Err(Http1ConnectError::DiaryTainted);
    }
    let addrs = lookup_host(host, port).await.map_err(|e| {
        if is_diary_tainted_error(&e) {
            Http1ConnectError::DiaryTainted
        } else {
            Http1ConnectError::Connect(e)
        }
    })?;
    if addrs.is_empty() {
        return Err(Http1ConnectError::Connect(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "no resolved addresses",
        )));
    }
    let mut last_err = None;
    let mut connected = None;
    for addr in addrs {
        match tokio::net::TcpStream::connect(addr).await {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                connected = Some(s);
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    let Some(stream) = connected else {
        return Err(Http1ConnectError::Connect(last_err.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "connect failed")
        })));
    };
    hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
        .await
        .map_err(Http1ConnectError::Handshake)
}

/// Destination-checked TCP connect for raw loopback/local probes (health / node presence).
pub async fn tcp_connect_checked(addr: SocketAddr) -> std::io::Result<tokio::net::TcpStream> {
    if check_resolved_addrs_async(&[addr]).await.is_err() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            DiaryTaintedExternalRefused,
        ));
    }
    tokio::net::TcpStream::connect(addr).await
}

/// Destination-checked TCP connect for `"host:port"` / `"[ipv6]:port"` probe addresses (R5-2).
pub async fn tcp_connect_host_port_checked(
    host_port: &str,
) -> std::io::Result<tokio::net::TcpStream> {
    if let Ok(addr) = host_port.parse::<SocketAddr>() {
        return tcp_connect_checked(addr).await;
    }
    let trimmed = host_port.trim();
    let (host, port_str) = if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((h, p)) = rest.split_once("]:") else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid host:port",
            ));
        };
        (h, p)
    } else {
        let Some((h, p)) = trimmed.rsplit_once(':') else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid host:port",
            ));
        };
        (h, p)
    };
    let port: u16 = port_str
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid port"))?;
    let addrs = lookup_host(host, port).await?;
    let Some(first) = addrs.first().copied() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "no resolved addresses",
        ));
    };
    tokio::net::TcpStream::connect(first).await
}

/// Separate phase timings (milliseconds) for a single outbound HTTP GET exchange.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PhaseTimings {
    /// Name lookup duration in milliseconds (`0` for IP literals or before lookup starts).
    pub dns_ms: u64,
    /// TCP connect duration in milliseconds (`0` when connect was not reached).
    pub connect_ms: u64,
    /// HTTP handshake, request send, and response read duration in milliseconds.
    pub request_ms: u64,
}

/// Strictly code/enum-only transport failure classification for [`timed_get_capped`].
/// Never carries URLs, hostnames, IPs, credentials, or response body text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimedGetErrorKind {
    /// Invalid or unsupported URL or request headers.
    InvalidRequest,
    /// Blocked by Diary-taint egress policy before DNS or TCP connect.
    EgressRefused,
    /// DNS lookup failed or returned no addresses.
    DnsFailed,
    /// TCP connect failed (e.g., connection refused, unreachable).
    ConnectFailed,
    /// Overall deadline expired during DNS, TCP connect, or HTTP read.
    Timeout,
    /// HTTP/body transport error or response exceeded `max_bytes`.
    Io,
}

/// Outcome of [`timed_get_capped`], carrying separate DNS/connect/request timings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimedGetResult {
    Response {
        status: u16,
        body: Vec<u8>,
        timings: PhaseTimings,
    },
    Error {
        kind: TimedGetErrorKind,
        timings: PhaseTimings,
    },
}

fn duration_to_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn remaining_until(deadline_at: tokio::time::Instant) -> Option<Duration> {
    deadline_at
        .checked_duration_since(tokio::time::Instant::now())
        .filter(|d| !d.is_zero())
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

const HAPPY_EYEBALLS_STAGGER: Duration = Duration::from_millis(300);

fn is_restricted_timed_get_header(name: &HeaderName) -> bool {
    *name == reqwest::header::HOST
        || *name == reqwest::header::CONNECTION
        || *name == reqwest::header::CONTENT_LENGTH
        || *name == reqwest::header::TRANSFER_ENCODING
        || *name == reqwest::header::TE
        || *name == reqwest::header::TRAILER
        || *name == reqwest::header::UPGRADE
}

/// Interleaves IPv6 and IPv4 addresses (RFC 8305 §4), preserving the preferred first family
/// and relative order within each family.
fn interleave_address_families(addrs: &[SocketAddr]) -> Vec<SocketAddr> {
    let Some(first) = addrs.first() else {
        return Vec::new();
    };
    let prefer_v6 = first.is_ipv6();
    let mut primary = std::collections::VecDeque::new();
    let mut secondary = std::collections::VecDeque::new();
    for &addr in addrs {
        if addr.is_ipv6() == prefer_v6 {
            primary.push_back(addr);
        } else {
            secondary.push_back(addr);
        }
    }
    let mut ordered = Vec::with_capacity(addrs.len());
    while !primary.is_empty() || !secondary.is_empty() {
        if let Some(a) = primary.pop_front() {
            ordered.push(a);
        }
        if let Some(b) = secondary.pop_front() {
            ordered.push(b);
        }
    }
    ordered
}

/// Races connections across `addrs` using RFC 8305-style address-family interleaving and stagger.
/// Launches the next address immediately when all in-flight attempts fail, or after `stagger`
/// while an earlier attempt is still pending (e.g. a SYN-dropping first address). Dropping the
/// internal `FuturesUnordered` immediately cancels all losing connect futures once one wins or
/// `deadline_at` expires. Returns `Err(true)` on timeout and `Err(false)` when all attempts fail.
async fn connect_staggered<F, Fut, T, E>(
    addrs: &[SocketAddr],
    deadline_at: tokio::time::Instant,
    stagger: Duration,
    mut dial: F,
) -> Result<T, bool>
where
    F: FnMut(SocketAddr) -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let ordered = interleave_address_families(addrs);
    if ordered.is_empty() {
        return Err(false);
    }
    if ordered.len() == 1 {
        let Some(&only) = ordered.first() else {
            return Err(false);
        };
        let Some(rem) = remaining_until(deadline_at) else {
            return Err(true);
        };
        return match tokio::time::timeout(rem, dial(only)).await {
            Ok(Ok(stream)) => Ok(stream),
            Ok(Err(_)) => Err(false),
            Err(_) => Err(true),
        };
    }

    let mut pending = futures_util::stream::FuturesUnordered::new();
    let mut next_idx = 0usize;
    let mut stagger_at: Option<tokio::time::Instant> = None;

    loop {
        if pending.is_empty() {
            let Some(&addr) = ordered.get(next_idx) else {
                return Err(false);
            };
            if remaining_until(deadline_at).is_none() {
                return Err(true);
            }
            pending.push(dial(addr));
            next_idx += 1;
            stagger_at = (next_idx < ordered.len())
                .then(|| (tokio::time::Instant::now() + stagger).min(deadline_at));
        }

        let wait_until = match stagger_at {
            Some(at) if at < deadline_at => at,
            _ => deadline_at,
        };
        match tokio::time::timeout_at(wait_until, futures_util::StreamExt::next(&mut pending)).await
        {
            Ok(Some(Ok(stream))) => return Ok(stream),
            Ok(Some(Err(_))) | Ok(None) => {}
            Err(_) => {
                if tokio::time::Instant::now() >= deadline_at {
                    return Err(true);
                }
                if let Some(&addr) = ordered.get(next_idx) {
                    pending.push(dial(addr));
                    next_idx += 1;
                    stagger_at = (next_idx < ordered.len())
                        .then(|| (tokio::time::Instant::now() + stagger).min(deadline_at));
                } else {
                    stagger_at = None;
                }
            }
        }
    }
}

/// Destination-checked, no-redirect, no-proxy HTTP(S) GET with separate DNS lookup, TCP connect,
/// and HTTP request/read timing.
///
/// Enforces the exact same pre-DNS and post-DNS Diary-taint egress checks as [`Client`] and
/// [`lookup_host`], never follows redirects, never uses proxies, rejects restricted hop-by-hop
/// or framing headers and URL userinfo, and caps the response body at `max_bytes`. For `http://`,
/// reuses the single measured TCP connection for the HTTP/1.1 request (zero extra round-trips on
/// healthy requests).
pub async fn timed_get_capped(
    url: &str,
    headers: &[(HeaderName, HeaderValue)],
    deadline: Duration,
    max_bytes: usize,
) -> TimedGetResult {
    let deadline_at = tokio::time::Instant::now() + deadline;
    let mut timings = PhaseTimings::default();

    if headers
        .iter()
        .any(|(name, _)| is_restricted_timed_get_header(name))
    {
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::InvalidRequest,
            timings,
        };
    }

    let Ok(parsed) = reqwest::Url::parse(url) else {
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::InvalidRequest,
            timings,
        };
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::InvalidRequest,
            timings,
        };
    }
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::InvalidRequest,
            timings,
        };
    }
    let Some(port) = parsed.port_or_known_default() else {
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::InvalidRequest,
            timings,
        };
    };
    let Some(host) = parsed.host() else {
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::InvalidRequest,
            timings,
        };
    };

    // Pre-DNS egress check: zero outbound packets if Diary-tainted external destination.
    if check_outbound_url_async(url, &[]).await.is_err() {
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::EgressRefused,
            timings,
        };
    }

    // Phase 1: DNS lookup (0 ms for IP literals; timed egress::lookup_host for hostnames).
    let (domain_for_pin, addrs): (Option<String>, Vec<SocketAddr>) = match host {
        url::Host::Ipv4(v4) => {
            let addr = SocketAddr::new(IpAddr::V4(v4), port);
            if check_resolved_addrs_async(&[addr]).await.is_err() {
                return TimedGetResult::Error {
                    kind: TimedGetErrorKind::EgressRefused,
                    timings,
                };
            }
            (None, vec![addr])
        }
        url::Host::Ipv6(v6) => {
            let addr = SocketAddr::new(IpAddr::V6(v6), port);
            if check_resolved_addrs_async(&[addr]).await.is_err() {
                return TimedGetResult::Error {
                    kind: TimedGetErrorKind::EgressRefused,
                    timings,
                };
            }
            (None, vec![addr])
        }
        url::Host::Domain(domain) => {
            let Some(rem) = remaining_until(deadline_at) else {
                return TimedGetResult::Error {
                    kind: TimedGetErrorKind::Timeout,
                    timings,
                };
            };
            let dns_start = std::time::Instant::now();
            let resolved = tokio::time::timeout(rem, lookup_host(domain, port)).await;
            timings.dns_ms = duration_to_ms(dns_start.elapsed());
            match resolved {
                Err(_) => {
                    return TimedGetResult::Error {
                        kind: TimedGetErrorKind::Timeout,
                        timings,
                    };
                }
                Ok(Err(e)) if is_diary_tainted_error(&e) => {
                    return TimedGetResult::Error {
                        kind: TimedGetErrorKind::EgressRefused,
                        timings,
                    };
                }
                Ok(Err(_)) => {
                    return TimedGetResult::Error {
                        kind: TimedGetErrorKind::DnsFailed,
                        timings,
                    };
                }
                Ok(Ok(addrs)) if addrs.is_empty() => {
                    return TimedGetResult::Error {
                        kind: TimedGetErrorKind::DnsFailed,
                        timings,
                    };
                }
                Ok(Ok(addrs)) => (Some(domain.to_owned()), addrs),
            }
        }
    };

    if scheme == "https" {
        let ordered = interleave_address_families(&addrs);
        return timed_https_get_pinned(
            url,
            domain_for_pin.as_deref(),
            &ordered,
            headers,
            deadline_at,
            max_bytes,
            timings,
        )
        .await;
    }

    // Phase 2 (http://): RFC 8305-style staggered TCP connect over validated resolved addresses.
    let connect_start = std::time::Instant::now();
    let stream = match connect_staggered(
        &addrs,
        deadline_at,
        HAPPY_EYEBALLS_STAGGER,
        |addr| async move {
            let s = tokio::net::TcpStream::connect(addr).await?;
            let _ = s.set_nodelay(true);
            Ok::<_, std::io::Error>(s)
        },
    )
    .await
    {
        Ok(stream) => {
            timings.connect_ms = duration_to_ms(connect_start.elapsed());
            stream
        }
        Err(timed_out) => {
            timings.connect_ms = duration_to_ms(connect_start.elapsed());
            return TimedGetResult::Error {
                kind: if timed_out {
                    TimedGetErrorKind::Timeout
                } else {
                    TimedGetErrorKind::ConnectFailed
                },
                timings,
            };
        }
    };

    // Phase 3 (http://): HTTP/1.1 handshake, request send, and capped response read.
    let req_start = std::time::Instant::now();
    let Some(rem) = remaining_until(deadline_at) else {
        timings.request_ms = duration_to_ms(req_start.elapsed());
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::Timeout,
            timings,
        };
    };
    let (mut sender, conn) = match tokio::time::timeout(
        rem,
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)),
    )
    .await
    {
        Err(_) => {
            timings.request_ms = duration_to_ms(req_start.elapsed());
            return TimedGetResult::Error {
                kind: TimedGetErrorKind::Timeout,
                timings,
            };
        }
        Ok(Err(_)) => {
            timings.request_ms = duration_to_ms(req_start.elapsed());
            return TimedGetResult::Error {
                kind: TimedGetErrorKind::Io,
                timings,
            };
        }
        Ok(Ok(pair)) => pair,
    };
    let _conn_guard = AbortOnDrop(spawn_in_context(async move {
        let _ = conn.await;
    }));

    let target = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_owned(),
    };
    let Ok(uri) = hyper::Uri::builder().path_and_query(target).build() else {
        timings.request_ms = duration_to_ms(req_start.elapsed());
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::InvalidRequest,
            timings,
        };
    };
    let host_header = match (parsed.host_str(), parsed.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        (None, _) => {
            timings.request_ms = duration_to_ms(req_start.elapsed());
            return TimedGetResult::Error {
                kind: TimedGetErrorKind::InvalidRequest,
                timings,
            };
        }
    };
    let mut builder = hyper::Request::builder()
        .method(hyper::Method::GET)
        .uri(uri)
        .header(hyper::header::HOST, host_header)
        .header(hyper::header::CONNECTION, "close");
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    let Ok(req) = builder.body(http_body_util::Empty::<bytes::Bytes>::new()) else {
        timings.request_ms = duration_to_ms(req_start.elapsed());
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::InvalidRequest,
            timings,
        };
    };

    let Some(rem) = remaining_until(deadline_at) else {
        timings.request_ms = duration_to_ms(req_start.elapsed());
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::Timeout,
            timings,
        };
    };
    let resp = match tokio::time::timeout(rem, sender.send_request(req)).await {
        Err(_) => {
            timings.request_ms = duration_to_ms(req_start.elapsed());
            return TimedGetResult::Error {
                kind: TimedGetErrorKind::Timeout,
                timings,
            };
        }
        Ok(Err(_)) => {
            timings.request_ms = duration_to_ms(req_start.elapsed());
            return TimedGetResult::Error {
                kind: TimedGetErrorKind::Io,
                timings,
            };
        }
        Ok(Ok(r)) => r,
    };
    let status = resp.status().as_u16();
    let mut body = resp.into_body();
    let mut bytes = Vec::new();
    loop {
        let Some(rem) = remaining_until(deadline_at) else {
            timings.request_ms = duration_to_ms(req_start.elapsed());
            return TimedGetResult::Error {
                kind: TimedGetErrorKind::Timeout,
                timings,
            };
        };
        match tokio::time::timeout(rem, http_body_util::BodyExt::frame(&mut body)).await {
            Err(_) => {
                timings.request_ms = duration_to_ms(req_start.elapsed());
                return TimedGetResult::Error {
                    kind: TimedGetErrorKind::Timeout,
                    timings,
                };
            }
            Ok(None) => break,
            Ok(Some(Err(_))) => {
                timings.request_ms = duration_to_ms(req_start.elapsed());
                return TimedGetResult::Error {
                    kind: TimedGetErrorKind::Io,
                    timings,
                };
            }
            Ok(Some(Ok(frame))) => {
                if let Some(chunk) = frame.data_ref() {
                    if bytes.len().saturating_add(chunk.len()) > max_bytes {
                        timings.request_ms = duration_to_ms(req_start.elapsed());
                        return TimedGetResult::Error {
                            kind: TimedGetErrorKind::Io,
                            timings,
                        };
                    }
                    bytes.extend_from_slice(chunk);
                }
            }
        }
    }
    timings.request_ms = duration_to_ms(req_start.elapsed());
    TimedGetResult::Response {
        status,
        body: bytes,
        timings,
    }
}

async fn timed_https_get_pinned(
    url: &str,
    domain_for_pin: Option<&str>,
    addrs: &[SocketAddr],
    headers: &[(HeaderName, HeaderValue)],
    deadline_at: tokio::time::Instant,
    max_bytes: usize,
    mut timings: PhaseTimings,
) -> TimedGetResult {
    let Some(rem) = remaining_until(deadline_at) else {
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::Timeout,
            timings,
        };
    };
    let mut builder = Client::builder().no_redirects().no_proxy().timeout(rem);
    if let Some(domain) = domain_for_pin {
        builder = builder.resolve_to_addrs(domain, addrs);
    }
    let Ok(client) = builder.build() else {
        return TimedGetResult::Error {
            kind: TimedGetErrorKind::InvalidRequest,
            timings,
        };
    };
    let mut req = client.request(Method::GET, url);
    for (k, v) in headers {
        req = req.header(k.clone(), v.clone());
    }
    let req_start = std::time::Instant::now();
    let mut resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let elapsed = duration_to_ms(req_start.elapsed());
            let kind = if is_diary_tainted_error(&e) {
                TimedGetErrorKind::EgressRefused
            } else if e.is_timeout() {
                timings.request_ms = elapsed;
                TimedGetErrorKind::Timeout
            } else if e.is_connect() {
                timings.connect_ms = elapsed;
                TimedGetErrorKind::ConnectFailed
            } else {
                timings.request_ms = elapsed;
                TimedGetErrorKind::Io
            };
            return TimedGetResult::Error { kind, timings };
        }
    };
    let status = resp.status().as_u16();
    let mut bytes = Vec::new();
    loop {
        let Some(rem) = remaining_until(deadline_at) else {
            timings.request_ms = duration_to_ms(req_start.elapsed());
            return TimedGetResult::Error {
                kind: TimedGetErrorKind::Timeout,
                timings,
            };
        };
        match tokio::time::timeout(rem, resp.chunk()).await {
            Err(_) => {
                timings.request_ms = duration_to_ms(req_start.elapsed());
                return TimedGetResult::Error {
                    kind: TimedGetErrorKind::Timeout,
                    timings,
                };
            }
            Ok(Ok(None)) => break,
            Ok(Ok(Some(chunk))) => {
                if bytes.len().saturating_add(chunk.len()) > max_bytes {
                    timings.request_ms = duration_to_ms(req_start.elapsed());
                    return TimedGetResult::Error {
                        kind: TimedGetErrorKind::Io,
                        timings,
                    };
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(Err(_)) => {
                timings.request_ms = duration_to_ms(req_start.elapsed());
                return TimedGetResult::Error {
                    kind: TimedGetErrorKind::Io,
                    timings,
                };
            }
        }
    }
    timings.request_ms = duration_to_ms(req_start.elapsed());
    TimedGetResult::Response {
        status,
        body: bytes,
        timings,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn work_without_a_context_knows_the_local_hosts_every_server_here_agrees_on() {
        let source = |id: &str, hosts: &[&str]| {
            TaintSource::from_bridge(
                Arc::new(BridgeState::new()),
                None,
                id.into(),
                None,
                hosts.iter().map(|h| h.to_string()).collect(),
            )
        };
        let rules = |s: &[Arc<TaintSource>]| {
            let (id, hosts) = shared_rules(s);
            (id, hosts.to_vec())
        };
        let (a, b) = (source("qa", &["diary", "llama"]), source("qb", &["llama"]));
        assert_eq!(rules(&[]), ("default".to_owned(), vec![]));
        let both = vec!["diary".to_owned(), "llama".to_owned()];
        assert_eq!(rules(&[Arc::clone(&a)]), ("qa".to_owned(), both));
        let shared = ("default".to_owned(), vec!["llama".to_owned()]);
        assert_eq!(rules(&[a, b]), shared);
    }

    #[test]
    fn egress_url_classification_allows_local_and_refuses_external_imds_and_cgnat() {
        for local in [
            "http://127.0.0.1:8080/v1/models",
            "http://localhost:11434/v1/chat/completions",
            "http://[::1]:8080/health",
            // Text after the host never decides where the request goes.
            "http://127.0.0.1:8080/search?pattern=two%20words&format=xml",
            "http://localhost:8080/content/caf\u{e9}#a%2fb",
            "http://10.0.0.5:8080/v1", // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 unit test vector
            "http://192.168.1.42:8080/v1", // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 unit test vector
        ] {
            assert!(
                url_is_local_strict(local, "default", &[], true),
                "expected local: {local}"
            );
        }
        // R5-4: arbitrary single-label / .local / .internal are NOT local in strict pre-DNS mode
        // unless explicitly in `allowed_local_hosts`.
        for untrusted_local_like in [
            "http://llama:8080/v1",
            // web-tools-mcp sits on an internal network but fetches the internet: it must never
            // count as local for a Diary-tainted turn.
            "http://web-tools-mcp:8091/mcp",
            "http://secret.local:8080/v1", // host-hygiene: allow local-hostname -- negative R5-4 test vector
            "http://secret.internal:8080/v1", // host-hygiene: allow local-hostname -- negative R5-4 test vector
        ] {
            assert!(
                !url_is_local_strict(untrusted_local_like, "default", &[], true),
                "expected strict pre-DNS refusal for {untrusted_local_like}"
            );
        }
        assert!(url_is_local_strict(
            "http://llama:8080/v1",
            "default",
            &["llama".to_owned()],
            true
        ));
        // R5-5: AWS IPv6 IMDS, IPv4 IMDS, CGNAT, and public IPs/domains are ALL external.
        for ext in [
            "https://api.openai.com/v1/chat/completions",
            "https://1.1.1.1/exfil",
            "http://93.184.216.34/exfil",
            "http://[fd00:ec2::254]/latest/meta-data", // host-hygiene: allow link-local-ula -- R5-5 AWS IPv6 IMDS test vector
            "http://100.64.0.5:8080/v1", // host-hygiene: allow cgnat-tailnet -- R5-5 CGNAT consistency test vector
            "http://169.254.169.254/latest/meta-data", // host-hygiene: allow link-local-ula -- IMDS SSRF test vector
            "http://metadata.google.internal/computeMetadata/v1", // host-hygiene: allow local-hostname -- GCP IMDS test vector
            "https://xn--evil.example/v1",
            // An odd or disguised host stays external, whatever follows it.
            "http://127.0.0.1%2f.example.com/a",
            "http://%6cocalhost:8080/a",
            "http://127.0.0.1@example.com/a%20b",
            "http://example.com/127.0.0.1/a%20b",
            "http://example.com?@127.0.0.1/",
            "http://example.com\\@127.0.0.1/",
            "http://example.com#@localhost/",
            "http:/example.com/a%20b",
            "http:example.com/://127.0.0.1/",
            "ftp://127.0.0.1:21/file",
        ] {
            assert!(
                !url_is_local_strict(ext, "default", &[], false),
                "expected external: {ext}"
            );
            assert!(
                !url_is_local_strict(ext, "default", &[], true),
                "expected external (strict): {ext}"
            );
        }
    }

    #[tokio::test]
    async fn egress_client_blocks_external_ip_imds_and_domain_for_tainted_tenant_and_no_context() {
        let tmp = tempfile::tempdir().unwrap();
        let bridge = Arc::new(BridgeState::new());
        let uid_a = "00000000-0000-4000-8000-0000000000a1";
        let uid_b = "00000000-0000-4000-8000-0000000000b2";
        let now = 1_700_000_000_000i64;
        bridge.test_set_tenant_taint_times_for_verification(
            tmp.path(),
            uid_a,
            now,
            now + hermes_diary_bridge::MIN_TAINT_CLEAR_WAIT_MS,
        );
        let src = TaintSource::from_bridge(
            Arc::clone(&bridge),
            Some(tmp.path().to_path_buf()),
            "default".into(),
            None,
            Vec::new(),
        );
        let client = Client::builder().no_proxy().build().unwrap();

        let ctx_a = EgressContext::for_source(Arc::clone(&src), Some(uid_a.into()));
        scope_context(ctx_a.clone(), async {
            for target in [
                "https://api.openai.com/v1/models",
                "https://1.1.1.1/exfil",
                "http://[fd00:ec2::254]/latest/meta-data", // host-hygiene: allow link-local-ula -- R5-5 AWS IPv6 IMDS refusal test vector
                "http://100.64.0.5:8080/v1", // host-hygiene: allow cgnat-tailnet -- R5-5 CGNAT refusal test vector
                "http://secret.local:8080/exfil", // host-hygiene: allow local-hostname -- R5-4 strict pre-DNS refusal test vector
            ] {
                let err = client.get(target).send().await.unwrap_err();
                assert!(
                    is_diary_tainted_error(&err),
                    "expected tainted error for {target}: {err:?}"
                );
            }
        })
        .await;
        assert!(ctx_a.was_taint_refused());

        let ctx_none = EgressContext::for_source(Arc::clone(&src), None);
        scope_context(ctx_none.clone(), async {
            let err = client
                .get("https://1.1.1.1/exfil")
                .send()
                .await
                .unwrap_err();
            assert!(
                is_diary_tainted_error(&err),
                "no-tenant must fail closed: {err:?}"
            );
        })
        .await;
        assert!(ctx_none.was_taint_refused());

        let ctx_b = EgressContext::for_source(Arc::clone(&src), Some(uid_b.into()));
        scope_context(ctx_b.clone(), async {
            assert!(
                check_outbound_url_async("https://api.openai.com/v1/models", &[])
                    .await
                    .is_ok()
            );
        })
        .await;
        assert!(!ctx_b.was_taint_refused());

        let ctx_a_local = EgressContext::for_source(Arc::clone(&src), Some(uid_a.into()));
        scope_context(ctx_a_local.clone(), async {
            assert!(
                check_outbound_url_async("http://127.0.0.1:8080/v1/models", &[])
                    .await
                    .is_ok()
            );
        })
        .await;
        assert!(!ctx_a_local.was_taint_refused());
    }

    #[tokio::test]
    async fn timed_get_capped_rejects_restricted_headers_and_userinfo_for_both_schemes() {
        let restricted = [
            (reqwest::header::HOST, "override.invalid"),
            (reqwest::header::CONNECTION, "keep-alive"),
            (reqwest::header::CONTENT_LENGTH, "10"),
            (reqwest::header::TRANSFER_ENCODING, "chunked"),
            (reqwest::header::TE, "trailers"),
            (reqwest::header::TRAILER, "x-trailer"),
            (reqwest::header::UPGRADE, "h2c"),
        ];
        for base in ["http://127.0.0.1:1/probe", "https://127.0.0.1:1/probe"] {
            for (name, val) in &restricted {
                let hdrs = [(name.clone(), HeaderValue::from_static(val))];
                let res = timed_get_capped(base, &hdrs, Duration::from_secs(2), 1024).await;
                assert_eq!(
                    res,
                    TimedGetResult::Error {
                        kind: TimedGetErrorKind::InvalidRequest,
                        timings: PhaseTimings::default(),
                    },
                    "expected InvalidRequest for header {name} on {base}"
                );
            }
        }

        for url_with_userinfo in [
            "http://user@127.0.0.1:1/probe",
            "http://user:pass@127.0.0.1:1/probe",
            "http://:pass@127.0.0.1:1/probe",
            "https://user@127.0.0.1:1/probe",
            "https://user:pass@127.0.0.1:1/probe",
        ] {
            let res = timed_get_capped(url_with_userinfo, &[], Duration::from_secs(2), 1024).await;
            assert_eq!(
                res,
                TimedGetResult::Error {
                    kind: TimedGetErrorKind::InvalidRequest,
                    timings: PhaseTimings::default(),
                },
                "expected InvalidRequest for userinfo URL {url_with_userinfo}"
            );
        }
    }

    #[tokio::test]
    async fn timed_get_capped_enforces_diary_taint_refusal() {
        let tmp = tempfile::tempdir().unwrap();
        let bridge = Arc::new(BridgeState::new());
        let uid = "00000000-0000-4000-8000-0000000000c3";
        let now = 1_700_000_000_000i64;
        bridge.test_set_tenant_taint_times_for_verification(
            tmp.path(),
            uid,
            now,
            now + hermes_diary_bridge::MIN_TAINT_CLEAR_WAIT_MS,
        );
        let src = TaintSource::from_bridge(
            Arc::clone(&bridge),
            Some(tmp.path().to_path_buf()),
            "default".into(),
            None,
            Vec::new(),
        );

        let targets = [
            "https://api.openai.com/v1/models",
            "http://api.openai.com/v1/models",
            "http://1.1.1.1/exfil",
            "http://169.254.169.254/latest/meta-data", // host-hygiene: allow link-local-ula -- IMDS SSRF test vector
            "http://[fd00:ec2::254]/latest/meta-data", // host-hygiene: allow link-local-ula -- AWS IPv6 IMDS test vector
            "http://100.64.0.5:8080/v1", // host-hygiene: allow cgnat-tailnet -- CGNAT refusal test vector
            "http://secret.local:8080/exfil", // host-hygiene: allow local-hostname -- strict pre-DNS refusal test vector
            "http://[::ffff:1.1.1.1]:8080/exfil",
        ];
        for target in targets {
            let ctx = EgressContext::for_source(Arc::clone(&src), Some(uid.into()));
            let res = scope_context(
                ctx.clone(),
                timed_get_capped(target, &[], Duration::from_secs(2), 1024),
            )
            .await;
            assert_eq!(
                res,
                TimedGetResult::Error {
                    kind: TimedGetErrorKind::EgressRefused,
                    timings: PhaseTimings::default(),
                },
                "expected EgressRefused for {target}"
            );
            assert!(
                ctx.was_taint_refused(),
                "expected ctx.was_taint_refused() for {target}"
            );
        }
    }

    #[tokio::test]
    async fn interleave_address_families_and_staggered_connect_fallback() {
        let v6_a: SocketAddr = "[::1]:8080".parse().unwrap();
        let v6_b: SocketAddr = "[::1]:8081".parse().unwrap();
        let v4_a: SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let v4_b: SocketAddr = "127.0.0.1:8081".parse().unwrap();
        assert_eq!(
            interleave_address_families(&[v6_a, v6_b, v4_a, v4_b]),
            vec![v6_a, v4_a, v6_b, v4_b]
        );
        assert_eq!(
            interleave_address_families(&[v4_a, v4_b, v6_a]),
            vec![v4_a, v6_a, v4_b]
        );
        assert_eq!(interleave_address_families(&[v4_a, v4_b]), vec![v4_a, v4_b]);

        // 1. Blackholed first address (pends forever) falls back to live second address after
        //    stagger, well before the 5 s deadline, and drops the losing future immediately.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live_addr = listener.local_addr().unwrap();
        let blackhole_addr: SocketAddr = "[::1]:1".parse().unwrap();
        let losing_dropped = Arc::new(AtomicBool::new(false));
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let start = std::time::Instant::now();
        let deadline_at = tokio::time::Instant::now() + Duration::from_secs(5);
        let flag = Arc::clone(&losing_dropped);
        let connected = connect_staggered(
            &[blackhole_addr, live_addr],
            deadline_at,
            Duration::from_millis(50),
            move |addr| {
                let flag = Arc::clone(&flag);
                async move {
                    if addr == blackhole_addr {
                        let _guard = DropFlag(flag);
                        std::future::pending::<std::io::Result<tokio::net::TcpStream>>().await
                    } else {
                        tokio::net::TcpStream::connect(addr).await
                    }
                }
            },
        )
        .await;
        let elapsed = start.elapsed();
        assert!(
            connected.is_ok(),
            "expected fallback connect to live_addr to succeed"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "fallback should finish right after stagger, took {elapsed:?}"
        );
        assert!(
            losing_dropped.load(Ordering::SeqCst),
            "losing pending connect future must be dropped once winner connects"
        );

        // 2. Fast failure on first address launches second address immediately without stagger wait.
        let fast_start = std::time::Instant::now();
        let fast_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let fast_res = connect_staggered(
            &[blackhole_addr, live_addr],
            fast_deadline,
            Duration::from_secs(3),
            move |addr| async move {
                if addr == blackhole_addr {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionRefused,
                        "refused",
                    ))
                } else {
                    tokio::net::TcpStream::connect(addr).await
                }
            },
        )
        .await;
        assert!(fast_res.is_ok());
        assert!(
            fast_start.elapsed() < Duration::from_millis(500),
            "immediate refusal should not wait for stagger"
        );

        // 3. All addresses blackholed -> returns Err(true) (Timeout) at deadline.
        let tmo_deadline = tokio::time::Instant::now() + Duration::from_millis(120);
        let tmo_res = connect_staggered(
            &[blackhole_addr, live_addr],
            tmo_deadline,
            Duration::from_millis(40),
            |_addr| std::future::pending::<Result<(), ()>>(),
        )
        .await;
        assert_eq!(tmo_res, Err(true));
    }

    #[tokio::test]
    async fn timed_get_capped_handles_chunked_keepalive_max_bytes_and_double_slash_path() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 1. Chunked response with Connection: keep-alive completes without socket EOF.
        let chunked_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let chunked_addr = chunked_listener.local_addr().unwrap();
        let chunked_srv = tokio::spawn(async move {
            let (mut sock, _) = chunked_listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let resp = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
            let _ = sock.write_all(resp).await;
            // Hold socket open without EOF to prove chunked termination does not block on EOF.
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let t0 = std::time::Instant::now();
        let chunked_res = timed_get_capped(
            &format!("http://{chunked_addr}/chunked"),
            &[],
            Duration::from_secs(3),
            1024,
        )
        .await;
        chunked_srv.abort();
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "chunked keep-alive response should complete without waiting for EOF"
        );
        assert!(
            matches!(
                &chunked_res,
                TimedGetResult::Response { status: 200, body, .. } if body == b"hello world"
            ),
            "unexpected chunked response: {chunked_res:?}"
        );

        // 2. Response exceeding max_bytes returns TimedGetErrorKind::Io.
        let big_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let big_addr = big_listener.local_addr().unwrap();
        let big_srv = tokio::spawn(async move {
            let (mut sock, _) = big_listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let payload = "x".repeat(64);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let big_res = timed_get_capped(
            &format!("http://{big_addr}/big"),
            &[],
            Duration::from_secs(2),
            16,
        )
        .await;
        big_srv.abort();
        assert!(
            matches!(
                big_res,
                TimedGetResult::Error {
                    kind: TimedGetErrorKind::Io,
                    ..
                }
            ),
            "expected Io on max_bytes overflow, got {big_res:?}"
        );

        // 3. Leading `//` path (L2) succeeds and sends exact wire path + single Host header.
        let slash_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slash_addr = slash_listener.local_addr().unwrap();
        let captured_req = Arc::new(Mutex::new(String::new()));
        let captured_clone = Arc::clone(&captured_req);
        let slash_srv = tokio::spawn(async move {
            let (mut sock, _) = slash_listener.accept().await.unwrap();
            let mut req_buf = [0u8; 2048];
            let n = sock.read(&mut req_buf).await.unwrap_or(0);
            let text = String::from_utf8_lossy(req_buf.get(..n).unwrap_or_default()).into_owned();
            if let Ok(mut guard) = captured_clone.lock() {
                *guard = text;
            }
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}")
                .await;
        });
        let custom_hdr = [(
            HeaderName::from_static("x-model-loader-token"),
            HeaderValue::from_static("tok"),
        )];
        let slash_res = timed_get_capped(
            &format!("http://{slash_addr}//api/v1/setups?a=1"),
            &custom_hdr,
            Duration::from_secs(2),
            1024,
        )
        .await;
        let _ = slash_srv.await;
        assert!(
            matches!(
                &slash_res,
                TimedGetResult::Response { status: 200, body, .. } if body == br#"{"ok":true}"#
            ),
            "expected 200 on leading `//` path, got {slash_res:?}"
        );
        let wire = captured_req.lock().unwrap().clone();
        assert!(
            wire.starts_with("GET //api/v1/setups?a=1 HTTP/1.1\r\n"),
            "unexpected wire request line: {wire:?}"
        );
        let host_count = wire
            .lines()
            .filter(|l| l.to_ascii_lowercase().starts_with("host:"))
            .count();
        assert_eq!(host_count, 1, "expected exactly one Host header: {wire:?}");
    }
}
