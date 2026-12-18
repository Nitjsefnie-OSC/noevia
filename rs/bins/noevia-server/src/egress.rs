//! Single structural outbound egress chokepoint for `noevia-server`.
//!
//! Every outbound HTTP/model/proxy client in `rs/bins/noevia-server/src/` MUST be constructed
//! through this module (enforced by the structural CI test `egress_chokepoint_enforced`).
//!
//! Before every outbound request (and inside DNS resolution / redirect hops), this module:
//! 1. Classifies the destination URL using `provider_egress` op 1 + op 7
//!    ([`crate::hermes_diary_bridge::verify_upstream_url_local`]) plus pinned/resolved IP checks:
//!    loopback, RFC 1918 LAN, IPv6 ULA, single-label Docker service hostnames, and the local
//!    inference gate are classified as **local**; everything else (public domains/IPs, cloud
//!    endpoints, link-local / cloud metadata, IDN, non-http(s) schemes) is **external**.
//! 2. Checks the current Tokio task-local [`EgressContext`] tenant:
//!    - If a tenant is bound (`Some(user_id)`), checks whether THAT tenant is Diary-tainted
//!      (members and untainted owners remain unaffected).
//!    - If NO tenant is bound (`None`), fails **closed** whenever ANY tenant in the instance is
//!      Diary-tainted (or has a corrupt/legacy taint file).
//! 3. If the destination is external and taint applies:
//!    - Marks the per-request `refused_external` flag so `lib.rs` returns
//!      `403 {"error":"diary_tainted_external_refused","code":"diary_tainted_external_refused"}`,
//!    - Aborts BEFORE DNS resolution or TCP connect with [`DiaryTaintedExternalRefused`] (zero
//!      outbound packets).

use crate::hermes_diary_bridge::{self, BridgeState};
use crate::App;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Body, Certificate, IntoUrl, Method, Request, Response};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

/// Stable error marker carried in [`DiaryTaintedExternalRefused`].
pub const TAINTED_ERR_CODE: &str = "diary_tainted_external_refused";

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
}

static LIVE_SOURCES: OnceLock<Mutex<Vec<Weak<TaintSource>>>> = OnceLock::new();

impl TaintSource {
    pub fn from_app(app: &App) -> Arc<Self> {
        let src = Arc::new(Self {
            bridge: Arc::clone(&app.hermes_diary_bridge),
            data_dir: app.config.data_dir.clone(),
            default_provider_id: app.config.default_provider_row.0.clone(),
            local_gate_base: app.config.maint.gate.as_ref().map(|g| g.base().to_owned()),
        });
        register_live_source(&src);
        src
    }

    pub fn from_bridge(
        bridge: Arc<BridgeState>,
        data_dir: Option<PathBuf>,
        default_provider_id: String,
        local_gate_base: Option<String>,
    ) -> Arc<Self> {
        let src = Arc::new(Self {
            bridge,
            data_dir,
            default_provider_id,
            local_gate_base,
        });
        register_live_source(&src);
        src
    }

    fn is_tainted(&self, tenant_id: Option<&str>) -> bool {
        match tenant_id {
            Some(uid) if !uid.is_empty() => self
                .bridge
                .is_tenant_tainted_blocking(self.data_dir.as_deref(), uid),
            _ => self
                .bridge
                .is_any_tenant_tainted_blocking(self.data_dir.as_deref()),
        }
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

/// Task-local egress context carried across HTTP requests and spawned background jobs.
#[derive(Clone)]
pub struct EgressContext {
    tenant_id: Arc<RwLock<Option<String>>>,
    source: Arc<TaintSource>,
    refused_external: Arc<AtomicBool>,
}

impl EgressContext {
    pub fn for_app(app: &App) -> Self {
        Self {
            tenant_id: Arc::new(RwLock::new(None)),
            source: Arc::clone(&app.egress_source),
            refused_external: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn for_tenant(app: &App, user_id: impl Into<String>) -> Self {
        let uid = user_id.into();
        let opt = (!uid.trim().is_empty()).then_some(uid);
        Self {
            tenant_id: Arc::new(RwLock::new(opt)),
            source: Arc::clone(&app.egress_source),
            refused_external: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn for_source(source: Arc<TaintSource>, user_id: Option<String>) -> Self {
        let opt = user_id.filter(|s| !s.trim().is_empty());
        Self {
            tenant_id: Arc::new(RwLock::new(opt)),
            source,
            refused_external: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_tenant(&self, user_id: &str) {
        if user_id.trim().is_empty() {
            return;
        }
        if let Ok(mut g) = self.tenant_id.write() {
            *g = Some(user_id.to_owned());
        }
    }

    pub fn tenant(&self) -> Option<String> {
        self.tenant_id.read().ok().and_then(|g| g.clone())
    }

    pub fn mark_refused(&self) {
        self.refused_external.store(true, Ordering::SeqCst);
    }

    pub fn was_taint_refused(&self) -> bool {
        self.refused_external.load(Ordering::SeqCst)
    }

    /// Snapshot for a detached child task: preserves tenant and taint source while keeping a fresh
    /// per-task refusal flag so background tasks cannot race with an already-completed HTTP reply.
    pub fn detached_clone(&self) -> Self {
        Self {
            tenant_id: Arc::new(RwLock::new(self.tenant())),
            source: Arc::clone(&self.source),
            refused_external: Arc::new(AtomicBool::new(false)),
        }
    }
}

tokio::task_local! {
    static EGRESS_CTX: EgressContext;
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

/// Spawns a Tokio background task bound to `app` (no tenant -> fail-closed if any tenant is tainted).
pub fn spawn_for_app<F>(app: &App, fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let ctx = EgressContext::for_app(app);
    tokio::spawn(EGRESS_CTX.scope(ctx, fut))
}

/// Returns `true` when `ip` is strictly local (loopback, RFC 1918 LAN, Tailscale CGNAT excluding
/// metadata, or IPv6 ULA excluding cloud metadata). Link-local / IMDS / public IPs return `false`.
pub fn ip_is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_is_local(v4),
        IpAddr::V6(v6) => v6_is_local(v6),
    }
}

fn v4_is_local(ip: Ipv4Addr) -> bool {
    let [a, b, c, d] = ip.octets();
    // Explicitly deny cloud metadata (link-local IMDS and CGNAT metadata address)
    // and non-unicast / unspecified / documentation ranges.
    if (a == 169 && b == 254)
        || (a == 100 && b == 100 && c == 100 && d == 200)
        || a == 0
        || a >= 224
    {
        return false;
    }
    ip.is_loopback() || ip.is_private() || (a == 100 && (64..=127).contains(&b))
}

fn v6_is_local(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return v4_is_local(mapped);
    }
    if ip == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254) {
        return false;
    }
    let ula = (ip.segments()[0] & 0xfe00) == 0xfc00;
    ip.is_loopback() || ula
}

/// Classifies `raw` URL as local (`true`) vs external (`false`) via `provider_egress` op 1 + op 7
/// (`verify_upstream_url_local`).
pub fn url_is_local(raw: &str, default_provider_id: &str) -> bool {
    hermes_diary_bridge::verify_upstream_url_local(raw, default_provider_id).is_ok()
}

/// Evaluates whether the active context is Diary-tainted:
/// - Inside an [`EgressContext`] with `Some(uid)`: checks THAT tenant only (members/untainted unaffected).
/// - Inside an [`EgressContext`] with `None`: checks whether ANY tenant in that `App` is tainted (fail closed).
/// - Outside any [`EgressContext`]: checks whether ANY live `App` has ANY tainted tenant (fail closed).
pub fn is_current_context_tainted() -> bool {
    if let Ok(tainted) = EGRESS_CTX.try_with(|ctx| {
        let uid = ctx.tenant();
        ctx.source.is_tainted(uid.as_deref())
    }) {
        return tainted;
    }
    // Fail-closed fallback when an outbound call runs outside any bound EgressContext.
    let reg = LIVE_SOURCES.get_or_init(|| Mutex::new(Vec::new()));
    let sources: Vec<Arc<TaintSource>> = match reg.lock() {
        Ok(mut guard) => {
            guard.retain(|w| w.strong_count() > 0);
            guard.iter().filter_map(Weak::upgrade).collect()
        }
        Err(_) => return true, // poisoned mutex -> fail closed
    };
    sources.iter().any(|s| s.is_tainted(None))
}

/// Checks an outbound URL (plus optional pinned addresses) against the structural egress gate.
pub fn check_outbound_url(
    url: &str,
    pinned: &[SocketAddr],
) -> Result<(), DiaryTaintedExternalRefused> {
    let def_id = EGRESS_CTX
        .try_with(|ctx| ctx.source.default_provider_id.clone())
        .unwrap_or_else(|_| "default".to_owned());
    let local_url = url_is_local(url, &def_id);
    let local_pinned = pinned.iter().all(|a| ip_is_local(a.ip()));
    if local_url && local_pinned {
        return Ok(());
    }
    if is_current_context_tainted() {
        mark_current_refused();
        return Err(DiaryTaintedExternalRefused);
    }
    Ok(())
}

/// Checks resolved socket addresses at connect/DNS time (closes DNS rebinding against local-looking
/// hostnames).
pub fn check_resolved_addrs(addrs: &[SocketAddr]) -> Result<(), DiaryTaintedExternalRefused> {
    if !addrs.is_empty() && addrs.iter().all(|a| ip_is_local(a.ip())) {
        return Ok(());
    }
    if is_current_context_tainted() {
        mark_current_refused();
        return Err(DiaryTaintedExternalRefused);
    }
    Ok(())
}

/// Explicitly enforces the external-egress taint gate for local-sidecar bridges (`n8n`,
/// `code_egress`, browser CDP, CLI providers, SearXNG) whose TCP hop is loopback/Docker yet whose
/// backend performs external internet egress.
pub fn check_external_egress_allowed() -> Result<(), DiaryTaintedExternalRefused> {
    if is_current_context_tainted() {
        mark_current_refused();
        return Err(DiaryTaintedExternalRefused);
    }
    Ok(())
}

/// Direct callback-friendly check for workspace crates (such as `embedding-worker`) that own their
/// own background HTTP loop outside `noevia-server`.
pub fn url_allowed_for_source(source: &TaintSource, tenant_id: Option<&str>, url: &str) -> bool {
    if url_is_local(url, &source.default_provider_id) {
        return true;
    }
    !source.is_tainted(tenant_id)
}

/// Helper for route handlers that want to refuse immediately with `403 diary_tainted_external_refused`
/// before spawning a streaming response or invoking an external-egress sidecar.
pub async fn refuse_if_tenant_tainted(
    app: &Arc<App>,
    user_id: &str,
) -> Option<axum::response::Response<axum::body::Body>> {
    if hermes_diary_bridge::diary_egress_tainted(app, user_id).await {
        mark_current_refused();
        return Some(hermes_diary_bridge::diary_tainted_refused_response());
    }
    None
}

// ---------------------------------------------------------------------------
// DNS resolver & synthetic reqwest::Error constructor (zero outbound packets)
// ---------------------------------------------------------------------------

struct AlwaysRefuseTainted;

impl Resolve for AlwaysRefuseTainted {
    fn resolve(&self, _name: Name) -> Resolving {
        Box::pin(async {
            Err(Box::new(DiaryTaintedExternalRefused) as Box<dyn std::error::Error + Send + Sync>)
        })
    }
}

/// Produces a genuine `reqwest::Error` whose `.source()` chain carries
/// [`DiaryTaintedExternalRefused`] WITHOUT making any DNS query or opening any socket.
async fn refused_reqwest_error() -> reqwest::Error {
    static REFUSE_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    let client = REFUSE_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(AlwaysRefuseTainted))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    });
    match client
        .get("http://diary-tainted-refused.invalid/")
        .send()
        .await
    {
        Err(e) => e,
        Ok(_) => unreachable!("AlwaysRefuseTainted resolver always fails before connect"),
    }
}

struct EgressDnsResolver {
    inner: Option<Arc<dyn Resolve>>,
}

impl Resolve for EgressDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let inner = self.inner.clone();
        // Capture current context synchronously on the caller task before async lookup.
        let ctx_opt = current_context();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = match inner {
                Some(custom) => custom.resolve(name).await?.collect(),
                None => {
                    let host = format!("{}:0", name.as_str());
                    tokio::net::lookup_host(host)
                        .await
                        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?
                        .collect()
                }
            };
            let check_res = match ctx_opt {
                Some(ctx) => {
                    EGRESS_CTX
                        .scope(ctx, async { check_resolved_addrs(&addrs) })
                        .await
                }
                None => check_resolved_addrs(&addrs),
            };
            if let Err(refused) = check_res {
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

pub struct ClientBuilder {
    inner: reqwest::ClientBuilder,
    custom_resolver: Option<Arc<dyn Resolve>>,
    has_redirect_policy: bool,
    pinned_addrs: Vec<(String, Vec<SocketAddr>)>,
}

impl Client {
    pub fn builder() -> ClientBuilder {
        ClientBuilder {
            inner: reqwest::Client::builder(),
            custom_resolver: None,
            has_redirect_policy: false,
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
        if check_outbound_url(url, &pinned).is_err() {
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
    pub fn no_proxy(mut self) -> Self {
        self.inner = self.inner.no_proxy();
        self
    }

    pub fn redirect(mut self, policy: reqwest::redirect::Policy) -> Self {
        self.has_redirect_policy = true;
        self.inner = self.inner.redirect(policy);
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
        self.inner = self.inner.dns_resolver(resolver);
        if !self.has_redirect_policy {
            self.inner = self
                .inner
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if attempt.previous().len() >= 10 {
                        return attempt.error("too many redirects");
                    }
                    if check_outbound_url(attempt.url().as_str(), &[]).is_err() {
                        return attempt.error(DiaryTaintedExternalRefused);
                    }
                    attempt.follow()
                }));
        }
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
        if check_outbound_url(&self.url_hint, &pinned).is_err() {
            return Err(refused_reqwest_error().await);
        }
        self.inner.send().await
    }
}

// ---------------------------------------------------------------------------
// Upstream model-stream & hyper HTTP/1.1 client wrappers
// ---------------------------------------------------------------------------

impl Client {
    /// Builds a no-redirect, no-proxy model client (replaces `model_stream::client()`).
    pub fn model_default() -> Result<Self, String> {
        Self::builder()
            .redirect(reqwest::redirect::Policy::none())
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
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .dns_resolver(Arc::new(LocalOnlyResolver))
            .build()
            .map_err(|e| format!("machine client: {e}"))
    }

    /// Runs a [`model_stream::run`] call after verifying `request.url` through
    /// [`check_outbound_url`] (and DNS resolution through [`EgressDnsResolver`]).
    pub async fn model_stream_run(
        &self,
        request: model_stream::Request<'_>,
        cancel: &model_stream::Cancel,
        emit: &mut (dyn FnMut(model_stream::Event) + Send),
    ) -> Result<model_stream::Completion, model_stream::Error> {
        if check_outbound_url(request.url, &[]).is_err() {
            return Err(model_stream::Error::Connect {
                detail: TAINTED_ERR_CODE.to_owned(),
                refused_address: true,
            });
        }
        model_stream::run(&self.inner, request, cancel, emit).await
    }
}

/// Guarded `hyper` HTTP/1.1 client handshake (sole place in `noevia-server` that uses
/// `hyper::client::conn::http1`).
pub type Http1Connection<T, B> = hyper::client::conn::http1::Connection<T, B>;
pub type Http1SendRequest<B> = hyper::client::conn::http1::SendRequest<B>;

pub async fn http1_handshake<T, B>(
    io: T,
) -> Result<(Http1SendRequest<B>, Http1Connection<T, B>), hyper::Error>
where
    T: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
    B: hyper::body::Body + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    hyper::client::conn::http1::handshake(io).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn egress_url_classification_allows_local_and_refuses_external() {
        for local in [
            "http://127.0.0.1:8080/v1/models",
            "http://localhost:11434/v1/chat/completions",
            "http://[::1]:8080/health",
            "http://10.0.0.5:8080/v1", // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 unit test vector
            "http://192.168.1.42:8080/v1", // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 unit test vector
            "http://llama:8080/v1",
        ] {
            assert!(url_is_local(local, "default"), "expected local: {local}");
        }
        for ext in [
            "https://api.openai.com/v1/chat/completions",
            "https://1.1.1.1/exfil",
            "http://93.184.216.34/exfil",
            "http://169.254.169.254/latest/meta-data", // host-hygiene: allow link-local-ula -- IMDS SSRF test vector
            "http://metadata.google.internal/computeMetadata/v1", // host-hygiene: allow local-hostname -- GCP IMDS test vector
            "https://xn--evil.example/v1",
            "ftp://127.0.0.1:21/file",
        ] {
            assert!(!url_is_local(ext, "default"), "expected external: {ext}");
        }
    }

    #[tokio::test]
    async fn egress_client_blocks_external_ip_and_domain_for_tainted_tenant_and_no_context() {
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
        );
        let client = Client::builder().no_proxy().build().unwrap();

        // 1. Tainted tenant -> external domain AND IP literal refused BEFORE connect!
        let ctx_a = EgressContext::for_source(Arc::clone(&src), Some(uid_a.into()));
        scope_context(ctx_a.clone(), async {
            let err1 = client
                .get("https://api.openai.com/v1/models")
                .send()
                .await
                .unwrap_err();
            assert!(
                is_diary_tainted_error(&err1),
                "expected tainted error: {err1:?}"
            );

            let err2 = client
                .post("https://1.1.1.1/exfil")
                .body("secret")
                .send()
                .await
                .unwrap_err();
            assert!(
                is_diary_tainted_error(&err2),
                "expected tainted error on IP literal: {err2:?}"
            );
        })
        .await;
        assert!(ctx_a.was_taint_refused());

        // 2. NO tenant context while ANY tenant is tainted -> FAIL CLOSED!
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

        // 3. Untainted tenant (member / uid_b) -> NOT refused by taint gate!
        let ctx_b = EgressContext::for_source(Arc::clone(&src), Some(uid_b.into()));
        scope_context(ctx_b.clone(), async {
            assert!(check_outbound_url("https://api.openai.com/v1/models", &[]).is_ok());
        })
        .await;
        assert!(!ctx_b.was_taint_refused());

        // 4. Local target while tainted -> ALLOWED!
        let ctx_a_local = EgressContext::for_source(Arc::clone(&src), Some(uid_a.into()));
        scope_context(ctx_a_local.clone(), async {
            assert!(check_outbound_url("http://127.0.0.1:8080/v1/models", &[]).is_ok());
        })
        .await;
        assert!(!ctx_a_local.was_taint_refused());
    }
}
