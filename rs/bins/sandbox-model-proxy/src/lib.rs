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
use ed25519_dalek::{Signature, VerifyingKey};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body, Frame, Incoming};
use hyper::header::HeaderMap;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HOST, RETRY_AFTER};
use hyper::server::conn::http1 as server_http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch, OwnedSemaphorePermit, Semaphore};

/// Largest request body taken from the sandbox.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// Largest answer read from a status request (gate or model list).
const MAX_STATUS_BODY: usize = 256 * 1024;
/// The agent lane's credential header at the inference gate.
pub const GATE_TOKEN_HEADER: &str = "x-noevia-class-token";
/// The client-label header sent on every inference-gate call.
pub const GATE_CLIENT_HEADER: &str = "x-noevia-client";
/// Static client label identifying sandbox-model-proxy in inference-gate logs.
pub const GATE_CLIENT_LABEL: &str = "sandbox-proxy";
/// The gate route that says whether the owner is using the models.
pub const GATE_PATH: &str = "/gate/v1/user-active";
/// The gate route that says it is up; it needs no credential.
pub const GATE_HEALTH_PATH: &str = "/gate/v1/health";
/// Domain separation prefix for gate identity challenge signatures (`noevia#4143`).
pub const GATE_IDENTITY_DOMAIN: &[u8] = b"noevia-gate-v1\n";
/// Request header carrying the per-call CSPRNG challenge nonce (64 lowercase hex chars).
pub const GATE_NONCE_HEADER: &str = "x-noevia-gate-nonce";
/// Response header carrying the Ed25519 signature over `domain || nonce || "\n" || body`.
pub const GATE_SIG_HEADER: &str = "x-noevia-gate-sig";
/// Response header carrying the gate's Ed25519 public key (64 lowercase hex chars).
pub const GATE_PUBKEY_HEADER: &str = "x-noevia-gate-pubkey";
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
    /// Optional pinned Ed25519 public key of the real inference gate (`SMP_GATE_PUBKEY`).
    /// When set, every `/gate/v1/health` and `/gate/v1/user-active` check sends a fresh nonce
    /// and fails closed if the signature is missing, invalid, or bound to another nonce/body.
    pub gate_pubkey: Option<[u8; 32]>,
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
            gate_pubkey: None,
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
    /// The frames, and why the reply was cut, if it was. The reason has its own channel: behind a reader that stopped
    /// reading the frames' queue is full, and a cut that finds no room there would end the reply as if it were whole.
    Stream(
        mpsc::Receiver<Frame<Bytes>>,
        oneshot::Receiver<&'static str>,
    ),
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
            // The reason is sent before the frames' sender goes, so it is there once they have ended.
            Self::Stream(rx, cut) => rx.poll_recv(cx).map(|next| match next {
                Some(frame) => Some(Ok(frame)),
                None => cut.try_recv().ok().map(|why| Err(io::Error::other(why))),
            }),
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

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

fn decode_hex_fixed<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    let (pairs, remainder) = s.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    for (slot, &[hi, lo]) in out.iter_mut().zip(pairs) {
        *slot = (hex_nibble(hi)? << 4) | hex_nibble(lo)?;
    }
    Some(out)
}

fn encode_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        if let (Some(&hi), Some(&lo)) = (
            DIGITS.get(usize::from(b >> 4)),
            DIGITS.get(usize::from(b & 0x0f)),
        ) {
            out.push(char::from(hi));
            out.push(char::from(lo));
        }
    }
    out
}

/// Parse a pinned Ed25519 gate public key (`SMP_GATE_PUBKEY`): exactly 64 lowercase hex chars
/// decoding to a valid verifying key.
///
/// # Errors
/// Returns a static message when the value is malformed or not a valid Ed25519 public key.
pub fn parse_gate_pubkey(raw: &str) -> Result<[u8; 32], &'static str> {
    let bytes =
        decode_hex_fixed::<32>(raw).ok_or("SMP_GATE_PUBKEY must be 64 lowercase hex characters")?;
    let key = VerifyingKey::from_bytes(&bytes)
        .map_err(|_| "SMP_GATE_PUBKEY is not a valid Ed25519 key")?;
    if key.is_weak() {
        return Err("SMP_GATE_PUBKEY is a weak small-order Ed25519 key");
    }
    Ok(bytes)
}

fn fresh_nonce() -> Option<String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).ok()?;
    Some(encode_hex(&bytes))
}

fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    first.to_str().ok()
}

/// Verify the gate's Ed25519 identity signature over `GATE_IDENTITY_DOMAIN || nonce || "\n" || body`.
/// Always verifies against the pinned `pubkey`, never the header value alone, and rejects missing,
/// duplicate, malformed, wrong-key, wrong-nonce, or tampered-body responses.
#[must_use]
pub fn verify_gate_signature(
    pubkey: &[u8; 32],
    nonce: &str,
    body: &[u8],
    headers: &HeaderMap,
) -> bool {
    let expected_hex = encode_hex(pubkey);
    let Some(got_pk) = single_header(headers, GATE_PUBKEY_HEADER) else {
        return false;
    };
    if got_pk != expected_hex {
        return false;
    }
    let Some(sig_hex) = single_header(headers, GATE_SIG_HEADER) else {
        return false;
    };
    let Some(sig_bytes) = decode_hex_fixed::<64>(sig_hex) else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(pubkey) else {
        return false;
    };
    let sig = Signature::from_bytes(&sig_bytes);
    let mut payload = Vec::with_capacity(GATE_IDENTITY_DOMAIN.len() + nonce.len() + 1 + body.len());
    payload.extend_from_slice(GATE_IDENTITY_DOMAIN);
    payload.extend_from_slice(nonce.as_bytes());
    payload.push(b'\n');
    payload.extend_from_slice(body);
    key.verify_strict(&payload, &sig).is_ok()
}

/// The status, response headers and raw body bytes of one GET.
async fn get_raw(
    authority: &str,
    path: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
) -> Option<(StatusCode, HeaderMap, Bytes)> {
    let mut request = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(HOST, authority);
    for &(name, value) in headers {
        request = request.header(name, value);
    }
    let request = request.body(Full::new(Bytes::new())).ok()?;
    let fetch = async {
        let upstream = call(authority, request, timeout, timeout).await.ok()?;
        let _guard = AbortOnDrop(Some(upstream.connection));
        let status = upstream.response.status();
        let resp_headers = upstream.response.headers().clone();
        let body = Limited::new(upstream.response.into_body(), MAX_STATUS_BODY)
            .collect()
            .await
            .ok()?
            .to_bytes();
        Some((status, resp_headers, body))
    };
    tokio::time::timeout(timeout, fetch).await.ok().flatten()
}

/// The status of one GET and its JSON body, `null` when it is not JSON.
async fn get_answer(
    authority: &str,
    path: &str,
    header: Option<(&str, &str)>,
    timeout: Duration,
) -> Option<(StatusCode, serde_json::Value)> {
    let headers: Vec<(&str, &str)> = header.into_iter().collect();
    let (status, _, body) = get_raw(authority, path, &headers, timeout).await?;
    Some((status, serde_json::from_slice(&body).unwrap_or_default()))
}

enum GateAnswer {
    Ok(serde_json::Value),
    BadIdentity,
    Other,
}

/// Fetch a 200 JSON response from the inference gate. When `cfg.gate_pubkey` is set, sends a
/// fresh CSPRNG nonce and verifies the Ed25519 signature over the exact raw response bytes.
async fn get_verified_gate_json(
    cfg: &Config,
    path: &str,
    header: Option<(&str, &str)>,
    timeout: Duration,
) -> GateAnswer {
    let mut headers: Vec<(&str, &str)> = vec![(GATE_CLIENT_HEADER, GATE_CLIENT_LABEL)];
    if let Some(h) = header {
        headers.push(h);
    }
    let nonce = if cfg.gate_pubkey.is_some() {
        let Some(n) = fresh_nonce() else {
            return GateAnswer::BadIdentity;
        };
        Some(n)
    } else {
        None
    };
    if let Some(ref n) = nonce {
        headers.push((GATE_NONCE_HEADER, n.as_str()));
    }
    let Some((status, resp_headers, body)) = get_raw(&cfg.gate, path, &headers, timeout).await
    else {
        return GateAnswer::Other;
    };
    if status != StatusCode::OK {
        return GateAnswer::Other;
    }
    if let (Some(ref pubkey), Some(ref n)) = (cfg.gate_pubkey, nonce) {
        if !verify_gate_signature(pubkey, n, &body, &resp_headers) {
            return GateAnswer::BadIdentity;
        }
    }
    match serde_json::from_slice(&body) {
        Ok(value) => GateAnswer::Ok(value),
        Err(_) => GateAnswer::Other,
    }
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
    let got = get_verified_gate_json(
        cfg,
        GATE_PATH,
        Some((GATE_TOKEN_HEADER, &cfg.gate_token)),
        Duration::from_secs(1),
    )
    .await;
    // Fail closed: only a verified explicit `false` lets the sandbox use the models.
    match got {
        GateAnswer::Ok(v) => {
            v.get("userActive").and_then(serde_json::Value::as_bool) != Some(false)
        }
        GateAnswer::BadIdentity | GateAnswer::Other => true,
    }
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
    let (cut, was_cut) = oneshot::channel();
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
                        if tx.send(frame).await.is_err() {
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
            // Never waits for a reader that stopped reading: the GPU has to be freed now.
            let _ = cut.send(why);
        }
    });
    let mut reply = Response::new(ReplyBody::Stream(rx, was_cut));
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
    let healthy = match get_verified_gate_json(cfg, GATE_HEALTH_PATH, None, timeout).await {
        GateAnswer::BadIdentity => {
            return Err("the gate's identity signature is missing or invalid")
        }
        GateAnswer::Ok(body) => {
            body.as_object().is_some_and(|o| o.len() == 2)
                && body.get("ok") == Some(&serde_json::Value::Bool(true))
                && body
                    .get("router_up")
                    .is_some_and(serde_json::Value::is_boolean)
        }
        GateAnswer::Other => false,
    };
    if !healthy {
        return Err("the gate's health answer is not the inference gate's");
    }
    let token = Some((GATE_TOKEN_HEADER, cfg.gate_token.as_str()));
    let readable = match get_verified_gate_json(cfg, GATE_PATH, token, timeout).await {
        GateAnswer::BadIdentity => {
            return Err("the gate's identity signature is missing or invalid")
        }
        GateAnswer::Ok(body) => {
            body.as_object().is_some_and(|o| o.len() == 1)
                && body
                    .get("userActive")
                    .is_some_and(serde_json::Value::is_boolean)
        }
        GateAnswer::Other => false,
    };
    if !readable {
        return Err("the gate does not accept this agent-lane token");
    }
    let wrong = Some((GATE_TOKEN_HEADER, "not-the-agent-lane-token"));
    for (header, status, code) in [
        (None, StatusCode::UNAUTHORIZED, "token_required"),
        (wrong, StatusCode::FORBIDDEN, "forbidden"),
    ] {
        let mut headers = vec![(GATE_CLIENT_HEADER, GATE_CLIENT_LABEL)];
        if let Some(h) = header {
            headers.push(h);
        }
        let refused = matches!(
            get_raw(gate, GATE_PATH, &headers, timeout)
                .await
                .map(|(st, _, body)| {
                    (
                        st,
                        serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default(),
                    )
                }),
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod identity_tests {
    use super::*;
    use hyper::header::HeaderValue;

    #[test]
    fn parse_gate_pubkey_rejects_invalid_and_weak_keys() {
        // RFC 8032 test vector 1 public key (valid, non-weak).
        let valid = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        assert!(parse_gate_pubkey(valid).is_ok());

        // Malformed inputs.
        assert!(parse_gate_pubkey("").is_err());
        assert!(parse_gate_pubkey(&"aa".repeat(31)).is_err());
        assert!(parse_gate_pubkey(&"aa".repeat(33)).is_err());
        assert!(parse_gate_pubkey(&valid.to_ascii_uppercase()).is_err());
        assert!(parse_gate_pubkey(&"zz".repeat(32)).is_err());

        // Small-order (identity) Ed25519 point: y = 1 (LE), sign = 0.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        assert_eq!(
            parse_gate_pubkey(&encode_hex(&identity)),
            Err("SMP_GATE_PUBKEY is a weak small-order Ed25519 key")
        );
    }

    #[test]
    fn verify_gate_signature_rejects_duplicate_headers() {
        // RFC 8032 vector 1 key & deterministic signature helper via verifying known header rules.
        let pk_hex = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        let pk = parse_gate_pubkey(pk_hex).unwrap();
        let nonce = "ab".repeat(32);
        let body = br#"{"userActive":false}"#;
        let fake_sig = "11".repeat(64);

        let mut dup_pk = HeaderMap::new();
        dup_pk.insert(GATE_PUBKEY_HEADER, HeaderValue::from_str(pk_hex).unwrap());
        dup_pk.append(GATE_PUBKEY_HEADER, HeaderValue::from_str(pk_hex).unwrap());
        dup_pk.insert(GATE_SIG_HEADER, HeaderValue::from_str(&fake_sig).unwrap());
        assert!(!verify_gate_signature(&pk, &nonce, body, &dup_pk));

        let mut dup_sig = HeaderMap::new();
        dup_sig.insert(GATE_PUBKEY_HEADER, HeaderValue::from_str(pk_hex).unwrap());
        dup_sig.insert(GATE_SIG_HEADER, HeaderValue::from_str(&fake_sig).unwrap());
        dup_sig.append(GATE_SIG_HEADER, HeaderValue::from_str(&fake_sig).unwrap());
        assert!(!verify_gate_signature(&pk, &nonce, body, &dup_sig));
    }
}
