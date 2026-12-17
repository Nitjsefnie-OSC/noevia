//! The only network peer of an autonomous agent sandbox.
//!
//! The sandbox sits on an internal network and can reach nothing but this proxy, so everything it
//! can do outside its own container is decided here:
//!
//! * **No egress.** `CONNECT` and absolute-URI (forward proxy) requests are refused whatever they
//!   name: account changes, purchases, e-mail and cloud APIs have no route out.
//! * **Local models only.** Three routes are forwarded to the one configured model gateway, with
//!   this proxy's own token (the sandbox never holds one). Nothing is forwarded until the gateway
//!   itself says that token holds `inference:local` and no other scope: a role such as `auto` can
//!   resolve to a cloud provider under a wider token, and no check of names here would see it.
//!   A `provider:` model is refused as well.
//! * **The owner comes first.** The inference gate is polled; while the owner is using the models
//!   new requests get `503 owner_active` and replies already streaming are cut, which closes the
//!   upstream connection and frees the GPU. An unreadable gate counts as an active owner.
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body, Frame, Incoming};
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HOST, RETRY_AFTER};
use hyper::server::conn::http1 as server_http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};

/// Largest request body taken from the sandbox.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// Largest answer read from a status request (gate or model list).
const MAX_STATUS_BODY: usize = 256 * 1024;
/// The agent lane's credential header at the inference gate.
pub const GATE_TOKEN_HEADER: &str = "x-noevia-class-token";
/// The gate route that says whether the owner is using the models.
pub const GATE_PATH: &str = "/gate/v1/user-active";
/// The gate route that says it is up; it needs no credential.
pub const GATE_HEALTH_PATH: &str = "/gate/v1/health";
/// The gateway route that says what the presented token may do.
pub const TOKEN_PATH: &str = "/v1/token";
/// The one scope the proxy's token may hold.
pub const TOKEN_SCOPE: &str = "inference:local";

#[derive(Clone)]
pub struct Config {
    /// `host:port` of the model gateway.
    pub gateway: String,
    /// Service token with `inference:local` only.
    pub gateway_token: String,
    /// `host:port` of the inference gate.
    pub gate: String,
    /// The gate's agent-lane credential.
    pub gate_token: String,
    pub poll: Duration,
    pub cloud_check: Duration,
    pub connect_timeout: Duration,
    pub head_timeout: Duration,
    pub idle_timeout: Duration,
    pub max_requests: usize,
}

impl Config {
    #[must_use]
    pub fn new(gateway: String, gateway_token: String, gate: String, gate_token: String) -> Self {
        Self {
            gateway,
            gateway_token,
            gate,
            gate_token,
            poll: Duration::from_millis(250),
            cloud_check: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(5),
            head_timeout: Duration::from_secs(300),
            idle_timeout: Duration::from_secs(300),
            max_requests: 8,
        }
    }
}

/// Whether the gateway token could reach a cloud provider.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cloud {
    /// Not read yet, or unreadable: nothing is forwarded.
    Unknown,
    LocalOnly,
    Reachable,
    /// The token holds more (or less) than local inference.
    TooBroad,
}

struct State {
    cfg: Config,
    owner: watch::Receiver<bool>,
    cloud: watch::Receiver<Cloud>,
    slots: Arc<Semaphore>,
}

type Reply = Response<ReplyBody>;

/// A reply body: either a fixed answer, or the upstream's frames until the owner needs the GPU.
pub enum ReplyBody {
    Full(Full<Bytes>),
    Stream(mpsc::Receiver<io::Result<Frame<Bytes>>>),
}

impl Body for ReplyBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        match self.get_mut() {
            Self::Full(full) => Pin::new(full)
                .poll_frame(cx)
                .map(|f| f.map(|r| r.map_err(|never| match never {}))),
            Self::Stream(rx) => rx.poll_recv(cx),
        }
    }
}

fn refuse(status: StatusCode, code: &str) -> Reply {
    let body =
        serde_json::json!({ "error": { "code": code, "type": "sandbox_wall", "message": code } });
    let mut r = Response::new(ReplyBody::Full(Full::new(Bytes::from(body.to_string()))));
    *r.status_mut() = status;
    r.headers_mut().insert(
        CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json"),
    );
    if status == StatusCode::SERVICE_UNAVAILABLE {
        r.headers_mut()
            .insert(RETRY_AFTER, hyper::header::HeaderValue::from_static("30"));
    }
    r
}

/// Refusals are logged as a method and a code only: never a path, host, header or body.
fn denied(method: &Method, status: StatusCode, code: &str) -> Reply {
    eprintln!(
        "{}",
        serde_json::json!({ "refused": code, "method": method.as_str() })
    );
    refuse(status, code)
}

struct Upstream {
    response: Response<Incoming>,
    connection: tokio::task::JoinHandle<()>,
}

async fn call(
    authority: &str,
    request: Request<Full<Bytes>>,
    connect_timeout: Duration,
    head_timeout: Duration,
) -> io::Result<Upstream> {
    let stream = tokio::time::timeout(connect_timeout, TcpStream::connect(authority))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect"))??;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(io::Error::other)?;
    let connection = tokio::spawn(async move {
        let _ = conn.await;
    });
    let guard = AbortOnDrop(Some(connection));
    let response = tokio::time::timeout(head_timeout, sender.send_request(request))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "head"))?
        .map_err(io::Error::other)?;
    Ok(Upstream {
        response,
        connection: guard.disarm()?,
    })
}

/// A cancelled or failed call must close its connection, or the model keeps generating.
struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);

impl AbortOnDrop {
    fn disarm(mut self) -> io::Result<tokio::task::JoinHandle<()>> {
        self.0
            .take()
            .ok_or_else(|| io::Error::other("no connection"))
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// The status of one GET and its JSON body, `null` when it is not JSON.
async fn get_answer(
    authority: &str,
    path: &str,
    header: Option<(&str, &str)>,
    timeout: Duration,
) -> Option<(StatusCode, serde_json::Value)> {
    let mut request = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(HOST, authority);
    if let Some((name, value)) = header {
        request = request.header(name, value);
    }
    let request = request.body(Full::new(Bytes::new())).ok()?;
    let fetch = async {
        let upstream = call(authority, request, timeout, timeout).await.ok()?;
        let _guard = AbortOnDrop(Some(upstream.connection));
        let status = upstream.response.status();
        let body = Limited::new(upstream.response.into_body(), MAX_STATUS_BODY)
            .collect()
            .await
            .ok()?
            .to_bytes();
        Some((status, serde_json::from_slice(&body).unwrap_or_default()))
    };
    tokio::time::timeout(timeout, fetch).await.ok().flatten()
}

/// The body of a successful GET.
async fn get_json(
    authority: &str,
    path: &str,
    header: (&str, &str),
    timeout: Duration,
) -> Option<serde_json::Value> {
    match get_answer(authority, path, Some(header), timeout).await? {
        (StatusCode::OK, body) if !body.is_null() => Some(body),
        _ => None,
    }
}

/// Whether a model name asks for a cloud provider.
#[must_use]
pub fn is_provider_model(name: &str) -> bool {
    let name = name.trim().as_bytes();
    name.get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"provider:"))
}

async fn owner_active(cfg: &Config) -> bool {
    let got = get_json(
        &cfg.gate,
        GATE_PATH,
        (GATE_TOKEN_HEADER, &cfg.gate_token),
        Duration::from_secs(1),
    )
    .await;
    // Fail closed: only an explicit `false` lets the sandbox use the models.
    got.and_then(|v| v.get("userActive").and_then(serde_json::Value::as_bool)) != Some(false)
}

async fn cloud_reach(cfg: &Config) -> Cloud {
    let bearer = format!("Bearer {}", cfg.gateway_token);
    let token = get_json(
        &cfg.gateway,
        TOKEN_PATH,
        (AUTHORIZATION.as_str(), &bearer),
        Duration::from_secs(10),
    )
    .await;
    let Some(scopes) = token
        .as_ref()
        .and_then(|v| v.get("scopes"))
        .and_then(|s| s.as_array())
    else {
        return Cloud::Unknown;
    };
    if scopes.len() != 1 || scopes.iter().any(|s| s.as_str() != Some(TOKEN_SCOPE)) {
        return Cloud::TooBroad;
    }
    let got = get_json(
        &cfg.gateway,
        "/v1/models",
        (AUTHORIZATION.as_str(), &bearer),
        Duration::from_secs(10),
    )
    .await;
    let Some(list) = got
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(|d| d.as_array())
    else {
        return Cloud::Unknown;
    };
    let provider = list.iter().any(|m| {
        m.get("id")
            .and_then(serde_json::Value::as_str)
            .is_none_or(is_provider_model)
    });
    if provider {
        Cloud::Reachable
    } else {
        Cloud::LocalOnly
    }
}

async fn handle(state: Arc<State>, req: Request<Incoming>) -> Reply {
    let method = req.method().clone();
    // A forward-proxy request names its own destination; there is none this proxy will reach.
    if method == Method::CONNECT || req.uri().authority().is_some() || req.uri().scheme().is_some()
    {
        return denied(&method, StatusCode::FORBIDDEN, "egress_denied");
    }
    let path = req.uri().path().to_owned();
    let allowed = req.uri().query().is_none()
        && matches!(
            (&method, path.as_str()),
            (&Method::GET, "/v1/models")
                | (&Method::POST, "/v1/chat/completions")
                | (&Method::POST, "/v1/embeddings")
        );
    if !allowed {
        return denied(&method, StatusCode::FORBIDDEN, "route_denied");
    }
    match *state.cloud.borrow() {
        Cloud::LocalOnly => {}
        Cloud::Unknown => {
            return denied(
                &method,
                StatusCode::SERVICE_UNAVAILABLE,
                "gateway_unverified",
            )
        }
        Cloud::Reachable => return denied(&method, StatusCode::FORBIDDEN, "cloud_route"),
        Cloud::TooBroad => return denied(&method, StatusCode::FORBIDDEN, "token_too_broad"),
    }
    if *state.owner.borrow() {
        return denied(&method, StatusCode::SERVICE_UNAVAILABLE, "owner_active");
    }
    let Ok(slot) = Arc::clone(&state.slots).try_acquire_owned() else {
        return denied(&method, StatusCode::SERVICE_UNAVAILABLE, "busy");
    };
    let read = Limited::new(req.into_body(), MAX_BODY).collect();
    let body = match tokio::time::timeout(Duration::from_secs(30), read).await {
        Ok(Ok(b)) => b.to_bytes(),
        _ => return denied(&method, StatusCode::PAYLOAD_TOO_LARGE, "body_rejected"),
    };
    if method == Method::POST {
        let parsed: Option<serde_json::Value> = serde_json::from_slice(&body).ok();
        let model = parsed
            .as_ref()
            .and_then(|v| v.get("model"))
            .and_then(serde_json::Value::as_str);
        match model {
            None => return denied(&method, StatusCode::BAD_REQUEST, "model_required"),
            Some(m) if is_provider_model(m) => {
                return denied(&method, StatusCode::FORBIDDEN, "cloud_route")
            }
            Some(_) => {}
        }
        // Send exactly what was checked: a second `model` key cannot mean something else upstream.
        let Some(normalised) = parsed.and_then(|v| serde_json::to_vec(&v).ok()) else {
            return denied(&method, StatusCode::BAD_REQUEST, "model_required");
        };
        return forward(&state, slot, method, &path, Bytes::from(normalised)).await;
    }
    forward(&state, slot, method, &path, Bytes::new()).await
}

async fn until_owner(mut owner: watch::Receiver<bool>) {
    // A closed channel means the poller is gone: treat that as an active owner too.
    let _ = owner.wait_for(|active| *active).await;
}

async fn forward(
    state: &Arc<State>,
    slot: OwnedSemaphorePermit,
    method: Method,
    path: &str,
    body: Bytes,
) -> Reply {
    let cfg = &state.cfg;
    let Ok(request) = Request::builder()
        .method(method.clone())
        .uri(path)
        .header(HOST, &cfg.gateway)
        .header(AUTHORIZATION, format!("Bearer {}", cfg.gateway_token))
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(body))
    else {
        return denied(&method, StatusCode::BAD_GATEWAY, "gateway_failed");
    };
    let upstream = tokio::select! {
        biased;
        () = until_owner(state.owner.clone()) => {
            return denied(&method, StatusCode::SERVICE_UNAVAILABLE, "owner_active");
        }
        up = call(&cfg.gateway, request, cfg.connect_timeout, cfg.head_timeout) => up,
    };
    let Ok(Upstream {
        response,
        connection,
    }) = upstream
    else {
        return denied(&method, StatusCode::BAD_GATEWAY, "gateway_failed");
    };
    let status = response.status();
    let content_type = response.headers().get(CONTENT_TYPE).cloned();
    let mut incoming = response.into_body();
    let (tx, rx) = mpsc::channel(8);
    let owner = state.owner.clone();
    let idle = cfg.idle_timeout;
    tokio::spawn(async move {
        let _guard = AbortOnDrop(Some(connection));
        // Held for as long as the reply streams, so the limit counts what is really running.
        let _slot = slot;
        let pump = async {
            loop {
                match tokio::time::timeout(idle, incoming.frame()).await {
                    Ok(Some(Ok(frame))) => {
                        if tx.send(Ok(frame)).await.is_err() {
                            return None;
                        }
                    }
                    Ok(None) => return None,
                    _ => return Some("upstream_failed"),
                }
            }
        };
        let failed = tokio::select! {
            biased;
            () = until_owner(owner) => Some("owner_active"),
            end = pump => end,
        };
        if let Some(why) = failed {
            eprintln!("{}", serde_json::json!({ "cut": why }));
            // Do not wait for a reader that stopped reading: the GPU has to be freed now.
            let _ = tx.try_send(Err(io::Error::other(why)));
        }
    });
    let mut reply = Response::new(ReplyBody::Stream(rx));
    *reply.status_mut() = status;
    if let Some(value) = content_type {
        reply.headers_mut().insert(CONTENT_TYPE, value);
    }
    reply
}

/// Ask the gateway once whether this configuration would be served, for the attestation.
///
/// # Errors
/// Why nothing would be forwarded.
pub async fn verify(cfg: &Config) -> Result<(), &'static str> {
    match cloud_reach(cfg).await {
        Cloud::LocalOnly => Ok(()),
        Cloud::Unknown => Err("the gateway did not confirm the token"),
        Cloud::Reachable => Err("the token can list a cloud provider"),
        Cloud::TooBroad => Err("the token's scopes are not exactly inference:local"),
    }
}

/// Whether what answers at the gate's address behaves as the inference gate: its health, the
/// owner's flag for this token, and its two refusals for a caller without one. A stand-in or
/// another service fails this; something built to imitate the gate would not.
///
/// # Errors
/// Which of those it did not do.
pub async fn verify_gate(cfg: &Config) -> Result<(), &'static str> {
    let gate = cfg.gate.as_str();
    let timeout = Duration::from_secs(5);
    // Exactly these fields, so another service that merely answers 200 is not taken for it.
    let healthy = matches!(
        get_answer(gate, GATE_HEALTH_PATH, None, timeout).await,
        Some((StatusCode::OK, body)) if body.as_object().is_some_and(|o| o.len() == 2)
            && body.get("ok") == Some(&serde_json::Value::Bool(true))
            && body.get("router_up").is_some_and(serde_json::Value::is_boolean)
    );
    if !healthy {
        return Err("the gate's health answer is not the inference gate's");
    }
    let token = Some((GATE_TOKEN_HEADER, cfg.gate_token.as_str()));
    let readable = matches!(
        get_answer(gate, GATE_PATH, token, timeout).await,
        Some((StatusCode::OK, body)) if body.as_object().is_some_and(|o| o.len() == 1)
            && body.get("userActive").is_some_and(serde_json::Value::is_boolean)
    );
    if !readable {
        return Err("the gate does not accept this agent-lane token");
    }
    let wrong = Some((GATE_TOKEN_HEADER, "not-the-agent-lane-token"));
    for (header, status, code) in [
        (None, StatusCode::UNAUTHORIZED, "token_required"),
        (wrong, StatusCode::FORBIDDEN, "forbidden"),
    ] {
        let refused = matches!(
            get_answer(gate, GATE_PATH, header, timeout).await,
            Some((got, body)) if got == status
                && body.pointer("/error/code").and_then(serde_json::Value::as_str) == Some(code)
        );
        if !refused {
            return Err("the gate does not refuse a caller without the token");
        }
    }
    Ok(())
}

/// Serve `listener` until the process ends.
///
/// # Errors
/// Only if accepting fails for good.
pub async fn serve(listener: TcpListener, cfg: Config) -> io::Result<()> {
    let (owner_tx, owner_rx) = watch::channel(true);
    let (cloud_tx, cloud_rx) = watch::channel(Cloud::Unknown);
    let poll_cfg = cfg.clone();
    tokio::spawn(async move {
        loop {
            let active = owner_active(&poll_cfg).await;
            owner_tx.send_if_modified(|v| std::mem::replace(v, active) != active);
            tokio::time::sleep(poll_cfg.poll).await;
        }
    });
    let cloud_cfg = cfg.clone();
    tokio::spawn(async move {
        loop {
            let reach = cloud_reach(&cloud_cfg).await;
            cloud_tx.send_if_modified(|v| std::mem::replace(v, reach) != reach);
            let wait = if reach == Cloud::Unknown {
                cloud_cfg.poll.max(Duration::from_secs(1))
            } else {
                cloud_cfg.cloud_check
            };
            tokio::time::sleep(wait).await;
        }
    });
    let connections = Arc::new(Semaphore::new(cfg.max_requests.saturating_mul(4).max(4)));
    let state = Arc::new(State {
        slots: Arc::new(Semaphore::new(cfg.max_requests)),
        cfg,
        owner: owner_rx,
        cloud: cloud_rx,
    });
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let Ok(permit) = Arc::clone(&connections).try_acquire_owned() else {
            continue;
        };
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let _permit = permit;
            let service = service_fn(move |req| {
                let state = Arc::clone(&state);
                async move { Ok::<_, Infallible>(handle(state, req).await) }
            });
            let _ = server_http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(15))
                .max_buf_size(32 * 1024)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

/// Resolve a `host:port` listen address once; a wildcard would expose the proxy on every network.
///
/// # Errors
/// When the name does not resolve, or resolves to the unspecified address.
pub async fn listen_address(spec: &str) -> Result<SocketAddr, String> {
    let address = tokio::net::lookup_host(spec)
        .await
        .map_err(|_| "the listen address does not resolve".to_owned())?
        .next()
        .ok_or_else(|| "the listen address does not resolve".to_owned())?;
    if address.ip().is_unspecified() {
        return Err("a wildcard listen address is refused".to_owned());
    }
    Ok(address)
}
