//! The HTTP listeners, the upstream client and streaming.
//!
//! Two surfaces. The web one is served under [`MOUNT`] only, so a reverse proxy can hand `/hermes/*` of the web origin to this
//! process unchanged. Order per request: switch, pause, route allowlist, sign-in, body (bounded),
//! the decisions in [`crate::gateway`], then one fresh connection to that account's instance. No
//! proxy settings, no name lookup, no redirects: the address comes from the operator's table.
//!
//! The phone one ([`serve_phone`], off by default) serves Hermes's unprefixed paths and accepts an
//! `nvh_` app key and nothing else. Keys are made and revoked at [`MOUNT`]`/app-keys` on the web
//! surface, by a browser session only. Both surfaces refuse requests from the Hermes host.
//!
//! An approval answer is sent only after [`crate::ledger::Ledger::claim`] grants it.
//!
//! Ids in Hermes's answer are saved to the ledger before the bytes that carry them reach the client.
//! Log lines hold the status, the route, the derived profile and how the user signed in; never a
//! header value, a body or a key.

use crate::api_keys::PresentedKey;
use crate::approvals::{self, carries_prompts};
use crate::body::MAX_BODY_BYTES;
use crate::egress::WebChoice;
use crate::gateway::{
    may_manage_app_keys, AccountPolicy, InboundRequest, Prepared, Refusal, UpstreamRequest,
};
use crate::headers::{filter_response_headers, valid_session_id};
use crate::identity::{AuthVia, AuthenticatedUser, ProfileName, Role};
use crate::ids::{body_names_ids, from_json, SseScanner};
use crate::key_store::{IssueError, KeyInfo, MAX_LABEL_CHARS};
use crate::ledger::{Claim, Kind};
use crate::login::{LoginRefusal, Signed};
use crate::phone::peer_on_tailnet;
use crate::routes::{self, Route, SessionOp};
use crate::settings::{Live, Phone};
use bytes::Bytes;
use http_body::{Frame, SizeHint};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{HeaderName, HeaderValue, AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, HOST};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use server_auth::Creds;
use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::{TcpListener, TcpSocket};
use tokio::sync::{mpsc, oneshot, Semaphore};
use tokio::time::{sleep, timeout};

/// The only path prefix served.
pub const MOUNT: &str = "/hermes";

/// Largest answer buffered to read ids from it.
const MAX_BUFFERED_RESPONSE: usize = 32 * 1024 * 1024;

/// Making a key needs a sign-in (password or passkey) no older than this.
pub const FRESH_SIGN_IN_MS: i64 = 5 * 60 * 1000;

/// Which listener a request arrived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// The web origin: [`MOUNT`], Noevia's browser session or device token.
    Web,
    /// Phone apps: unprefixed paths, `nvh_` key only.
    Phone,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub header_read: Duration,
    pub body_read: Duration,
    pub connect: Duration,
    /// Until the instance's response headers (a non-streamed turn can run for minutes).
    pub response_head: Duration,
    /// Longest silence inside a response.
    pub idle: Duration,
    /// Longest a response may last.
    pub total: Duration,
    /// Requests in flight per account.
    pub per_account: usize,
    pub connections: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            header_read: Duration::from_secs(15),
            body_read: Duration::from_secs(30),
            connect: Duration::from_secs(5),
            response_head: Duration::from_secs(600),
            idle: Duration::from_secs(300),
            total: Duration::from_secs(1800),
            per_account: 8,
            connections: 256,
        }
    }
}

pub struct Service {
    /// `None` when the switch is off: every request is 404.
    live: Option<Live>,
    limits: Limits,
    in_flight: Mutex<HashMap<ProfileName, usize>>,
}

impl Service {
    pub fn new(live: Option<Live>, limits: Limits) -> Arc<Service> {
        Arc::new(Service {
            live,
            limits,
            in_flight: Mutex::new(HashMap::new()),
        })
    }

    fn live(&self) -> Option<&Live> {
        self.live.as_ref()
    }
}

/// One of an account's requests in flight, released when dropped.
struct Slot {
    service: Arc<Service>,
    profile: ProfileName,
}

impl Slot {
    fn take(service: &Arc<Service>, profile: &ProfileName) -> Option<Slot> {
        let mut map = service.in_flight.lock().ok()?;
        let count = map.entry(profile.clone()).or_insert(0);
        if *count >= service.limits.per_account {
            return None;
        }
        *count += 1;
        Some(Slot {
            service: Arc::clone(service),
            profile: profile.clone(),
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut map) = self.service.in_flight.lock() {
            if let Some(count) = map.get_mut(&self.profile) {
                *count = count.saturating_sub(1);
            }
        }
    }
}

/// The upstream connection's driver, stopped with whatever holds it.
struct Connection(tokio::task::JoinHandle<()>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub enum Body {
    Full(Option<Bytes>),
    /// The pieces, and why the answer was cut, if it was. The reason has its own channel: behind a client that reads
    /// slowly the pieces' queue is full, and a cut that finds no room there would end the answer as if it were whole.
    Stream(mpsc::Receiver<Bytes>, oneshot::Receiver<&'static str>),
}

impl http_body::Body for Body {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        match self.get_mut() {
            Body::Full(data) => Poll::Ready(data.take().map(|d| Ok(Frame::data(d)))),
            // The reason is sent before the pieces' sender goes, so it is there once they have ended.
            Body::Stream(rx, cut) => rx.poll_recv(cx).map(|next| match next {
                Some(data) => Some(Ok(Frame::data(data))),
                None => cut.try_recv().ok().map(|why| Err(io::Error::other(why))),
            }),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Body::Full(data) => SizeHint::with_exact(data.as_ref().map_or(0, |d| d.len() as u64)),
            Body::Stream(..) => SizeHint::default(),
        }
    }
}

fn reply(status: u16, body: Bytes) -> Response<Body> {
    let mut res = Response::new(Body::Full(Some(body)));
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    secure(&mut res);
    res.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    res
}

fn secure(res: &mut Response<Body>) {
    let headers = res.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
}

fn error(status: u16, code: &'static str) -> Response<Body> {
    reply(status, Bytes::from(format!("{{\"error\":\"{code}\"}}")))
}

fn refusal(r: &Refusal) -> Response<Body> {
    let code = match r {
        Refusal::Disabled | Refusal::NotFound => "not_found",
        Refusal::Unauthenticated => "unauthorized",
        Refusal::BadHeader(_) => "refused_header",
        Refusal::BadBody(_) => "refused_body",
        Refusal::NotProvisioned => "not_provisioned",
        Refusal::Unavailable => "unavailable",
    };
    error(r.status(), code)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn login_refusal(why: LoginRefusal) -> Response<Body> {
    let (status, code) = match why {
        LoginRefusal::Unauthorized => (401, "unauthorized"),
        LoginRefusal::Csrf => (403, "invalid_csrf"),
        LoginRefusal::BrowserOnly => (403, "browser_session_required"),
        LoginRefusal::Unavailable => (503, "unavailable"),
    };
    eprintln!("hermes-gateway: refused {status} {code}");
    error(status, code)
}

/// Noevia's own sign-in for the web surface.
async fn web_sign_in(
    service: &Arc<Service>,
    req: &Request<Incoming>,
) -> Result<Signed, LoginRefusal> {
    let creds = Creds::from_headers(
        req.method().as_str(),
        req.headers()
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_bytes())),
    );
    let service = Arc::clone(service);
    let pathname = req.uri().path().to_string();
    tokio::task::spawn_blocking(move || {
        service
            .live()
            .ok_or(LoginRefusal::Unavailable)?
            .login
            .authenticate(&creds, &pathname, now_ms())
    })
    .await
    .unwrap_or(Err(LoginRefusal::Unavailable))
}

/// The phone surface: exactly one `Authorization: Bearer nvh_…`. Cookies, device tokens and the
/// instances' own keys mean nothing here.
async fn app_sign_in(
    service: &Arc<Service>,
    req: &Request<Incoming>,
) -> Result<Signed, LoginRefusal> {
    let mut values = req.headers().get_all(AUTHORIZATION).iter();
    let presented = match (values.next(), values.next()) {
        (Some(value), None) => value
            .to_str()
            .ok()
            .and_then(|v| v.strip_prefix("Bearer "))
            .and_then(PresentedKey::parse),
        _ => None,
    }
    .ok_or(LoginRefusal::Unauthorized)?;
    let service = Arc::clone(service);
    tokio::task::spawn_blocking(move || {
        let live = service.live().ok_or(LoginRefusal::Unavailable)?;
        let phone = live.phone.as_ref().ok_or(LoginRefusal::Unavailable)?;
        let matched = phone
            .keys
            .authenticate(&phone.hasher, &presented, now_ms())
            .map_err(|_| LoginRefusal::Unavailable)?
            .ok_or(LoginRefusal::Unauthorized)?;
        if !live
            .login
            .key_still_valid(&matched.account, matched.credential_epoch)?
        {
            return Err(LoginRefusal::Unauthorized);
        }
        Ok(Signed {
            user: AuthenticatedUser {
                account: matched.account,
                // An app key never carries admin powers.
                role: Role::Member,
                via: AuthVia::HermesAppKey {
                    key_id: matched.key_id,
                },
            },
            session: None,
        })
    })
    .await
    .unwrap_or(Err(LoginRefusal::Unavailable))
}

async fn read_body(service: &Service, body: Incoming) -> Result<Bytes, Failure> {
    match timeout(
        service.limits.body_read,
        Limited::new(body, MAX_BODY_BYTES).collect(),
    )
    .await
    {
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(e)) if e.is::<http_body_util::LengthLimitError>() => Err((413, "body_too_large")),
        Ok(Err(_)) => Err((400, "bad_body")),
        Err(_) => Err((408, "body_timeout")),
    }
}

fn key_json(info: &KeyInfo, epoch: i64, now: i64) -> serde_json::Value {
    serde_json::json!({
        "id": info.id,
        "label": info.label,
        "created_at": info.created_at_ms,
        "expires_at": info.expires_at_ms,
        "last_used_at": info.last_used_at_ms,
        "active": info.revoked_at_ms.is_none() && info.expires_at_ms > now && info.credential_epoch == epoch,
    })
}

fn label_of(body: &[u8]) -> Option<String> {
    let object: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(body).ok()?;
    if object.len() != 1 {
        return None;
    }
    let label = object.get("label")?.as_str()?.trim();
    let ok = !label.is_empty()
        && label.chars().count() <= MAX_LABEL_CHARS
        && !label.chars().any(char::is_control);
    ok.then(|| label.to_string())
}

/// `GET|POST {MOUNT}/app-keys`, `DELETE {MOUNT}/app-keys/{id}`: the signed-in user's own keys.
/// The gate has already applied CSRF and origin rules to the writes.
async fn manage_keys(
    service: &Arc<Service>,
    phone: &Phone,
    tail: &str,
    req: Request<Incoming>,
) -> Response<Body> {
    let signed = match web_sign_in(service, &req).await {
        Ok(signed) => signed,
        Err(why) => return login_refusal(why),
    };
    let (Some(session), true) = (signed.session, may_manage_app_keys(&signed.user)) else {
        return error(403, "browser_session_required");
    };
    let account = signed.user.account.clone();
    let now = now_ms();
    let method = req.method().clone();
    let id = tail.strip_prefix('/');
    match (method, id) {
        (Method::GET, None) if tail.is_empty() => match phone.keys.list(&account) {
            Ok(keys) => {
                let keys: Vec<_> = keys
                    .iter()
                    .map(|k| key_json(k, session.credential_epoch, now))
                    .collect();
                reply(
                    200,
                    Bytes::from(serde_json::json!({ "keys": keys }).to_string()),
                )
            }
            Err(_) => error(503, "unavailable"),
        },
        (Method::POST, None) if tail.is_empty() => {
            if now.saturating_sub(session.created_at_ms) > FRESH_SIGN_IN_MS {
                return error(403, "sign_in_again");
            }
            let body = match read_body(service, req.into_body()).await {
                Ok(body) => body,
                Err((status, code)) => return error(status, code),
            };
            let Some(label) = label_of(&body) else {
                return error(400, "refused_body");
            };
            match phone.keys.issue(
                &phone.hasher,
                &account,
                session.credential_epoch,
                &label,
                now,
            ) {
                Ok((key, info)) => {
                    eprintln!("hermes-gateway: app key made id={}", info.id);
                    // The only time the key leaves the gateway.
                    let mut answer = key_json(&info, session.credential_epoch, now);
                    if let Some(object) = answer.as_object_mut() {
                        object.insert("key".into(), key.expose_once().into());
                    }
                    reply(201, Bytes::from(answer.to_string()))
                }
                Err(IssueError::TooMany) => error(409, "too_many_keys"),
                Err(IssueError::Unavailable) => error(503, "unavailable"),
            }
        }
        (Method::DELETE, Some(id)) => match phone.keys.revoke(&account, id, now) {
            Ok(true) => {
                eprintln!("hermes-gateway: app key revoked id={id:.8}");
                reply(200, Bytes::from_static(b"{\"revoked\":true}"))
            }
            Ok(false) => refusal(&Refusal::NotFound),
            Err(_) => error(503, "unavailable"),
        },
        _ => refusal(&Refusal::NotFound),
    }
}

/// Answers one request that arrived on `surface` from `peer`.
pub async fn handle(
    service: Arc<Service>,
    surface: Surface,
    peer: IpAddr,
    req: Request<Incoming>,
) -> Response<Body> {
    let Some(live) = service.live() else {
        return refusal(&Refusal::Disabled);
    };
    if surface == Surface::Phone && live.phone.is_none() {
        return refusal(&Refusal::Disabled);
    }
    // Nothing on the Hermes host may speak for a user.
    if matches!(peer, IpAddr::V4(ip) if live.agent_addrs.contains(&ip)) {
        eprintln!("hermes-gateway: refused 403 agent_host");
        return error(403, "agent_host");
    }
    if surface == Surface::Phone && !peer_on_tailnet(peer) {
        eprintln!("hermes-gateway: refused 403 not_tailnet");
        return error(403, "not_tailnet");
    }
    // A pause file that cannot be checked counts as present.
    if live
        .pause_file
        .as_ref()
        .is_some_and(|p| !matches!(p.try_exists(), Ok(false)))
    {
        return error(503, "paused");
    }
    let full_path = req.uri().path().to_string();
    let path = match surface {
        Surface::Web => full_path.strip_prefix(MOUNT).filter(|p| p.starts_with('/')),
        Surface::Phone => Some(full_path.as_str()),
    };
    let Some(path) = path else {
        return refusal(&Refusal::NotFound);
    };
    if surface == Surface::Web {
        if let Some(tail) = path
            .strip_prefix("/app-keys")
            .filter(|t| t.is_empty() || t.starts_with('/'))
        {
            return match live.phone.as_ref() {
                Some(phone) => manage_keys(&service, phone, tail, req).await,
                None => refusal(&Refusal::NotFound),
            };
        }
    }
    let method = req.method().as_str().to_string();
    match routes::classify(&method, path) {
        Err(_) => return refusal(&Refusal::NotFound),
        Ok(route) if route.is_local() => {
            return reply(200, Bytes::from_static(b"{\"status\":\"ok\"}"))
        }
        Ok(_) => {}
    }

    let signed = match surface {
        Surface::Web => web_sign_in(&service, &req).await,
        Surface::Phone => app_sign_in(&service, &req).await,
    };
    let user: AuthenticatedUser = match signed {
        Ok(signed) => signed.user,
        Err(why) => return login_refusal(why),
    };

    let (parts, body) = req.into_parts();
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_string(),
                server_auth::request::latin1(v.as_bytes()),
            )
        })
        .collect();
    let body = match read_body(&service, body).await {
        Ok(body) => body,
        Err((status, code)) => return error(status, code),
    };

    let mut policy = AccountPolicy::default();
    if surface == Surface::Phone {
        policy.web_cap = WebChoice::Blocked;
    }
    let prepared = live.gateway.prepare(
        InboundRequest {
            method: &method,
            path,
            query: parts.uri.query(),
            headers: &headers,
            body: &body,
        },
        Some(&user),
        policy,
        &live.ledger,
    );
    let upstream = match prepared {
        Ok(Prepared::Forward(upstream)) => upstream,
        Ok(Prepared::Local(_)) => return refusal(&Refusal::NotFound),
        Err(why) => {
            // {:?} escapes anything a client put into a header or field name; cut so that name
            // cannot flood the log.
            let shown: String = format!("{why:?}").chars().take(120).collect();
            eprintln!("hermes-gateway: refused {} {shown}", why.status());
            return refusal(&why);
        }
    };
    let Some(slot) = Slot::take(&service, &upstream.scope.profile) else {
        return error(429, "too_many_requests");
    };
    let label = upstream.route.label();
    let profile = upstream.scope.profile.clone();
    let res = match forward(&service, upstream, slot).await {
        Ok(res) => res,
        Err((status, code)) => {
            if code.starts_with("approval_") {
                eprintln!("hermes-gateway: refused {status} {code}");
            }
            error(status, code)
        }
    };
    eprintln!(
        "hermes-gateway: {} {label} profile={} via={:?}",
        res.status().as_u16(),
        profile.as_str(),
        user.via
    );
    res
}

type Failure = (u16, &'static str);

const UNREACHABLE: Failure = (502, "upstream_unreachable");
const BAD_ANSWER: Failure = (502, "upstream_bad_response");
const NOT_SAVED: Failure = (503, "ownership_not_saved");

async fn forward(
    service: &Arc<Service>,
    upstream: UpstreamRequest,
    slot: Slot,
) -> Result<Response<Body>, Failure> {
    let live = service.live().ok_or(UNREACHABLE)?;
    let limits = service.limits;

    let socket = TcpSocket::new_v4().map_err(|_| UNREACHABLE)?;
    if let Some(source) = live.upstream_source {
        socket.bind((source, 0).into()).map_err(|_| UNREACHABLE)?;
    }
    let stream = timeout(limits.connect, socket.connect(upstream.target.into()))
        .await
        .map_err(|_| UNREACHABLE)?
        .map_err(|_| UNREACHABLE)?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| UNREACHABLE)?;
    let connection = Connection(tokio::spawn(async move {
        let _ = conn.await;
    }));

    let uri = match &upstream.query {
        Some(query) => format!("{}?{query}", upstream.path),
        None => upstream.path.clone(),
    };
    let method = Method::from_bytes(upstream.method.as_bytes()).map_err(|_| UNREACHABLE)?;
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(HOST, upstream.target.to_string())
        .body(Full::new(Bytes::from(upstream.body.unwrap_or_default())))
        .map_err(|_| UNREACHABLE)?;
    for (name, value) in &upstream.headers {
        let mut value = HeaderValue::from_str(value).map_err(|_| (400, "refused_header"))?;
        value.set_sensitive(matches!(*name, "authorization" | "x-hermes-session-key"));
        request
            .headers_mut()
            .insert(HeaderName::from_static(name), value);
    }
    // Claimed only once there is a connection to send on. From here the answer is used up, whatever
    // the instance says: an unanswered prompt times out as a refusal.
    if let Some(answer) = &upstream.approval {
        let Route::Run { id, .. } = &upstream.route else {
            return Err((503, "unavailable"));
        };
        let claim = live
            .ledger
            .claim(&upstream.scope.profile, id, answer, now_ms())
            .map_err(|_| (503, "unavailable"))?;
        match claim {
            Claim::Granted => eprintln!(
                "hermes-gateway: approval answered run={id} choice={}",
                answer.choice
            ),
            Claim::Unseen => return Err((409, "approval_not_seen")),
            Claim::Answered => return Err((409, "approval_already_answered")),
            Claim::Expired => return Err((410, "approval_expired")),
            Claim::Stale => return Err((409, "approval_stale")),
            Claim::NotOffered => return Err((409, "approval_choice_not_offered")),
        }
    }
    let response = timeout(limits.response_head, sender.send_request(request))
        .await
        .map_err(|_| (504, "upstream_timeout"))?
        .map_err(|_| UNREACHABLE)?;

    let (head, incoming) = response.into_parts();
    let status = head.status;
    // A 401 here means the instance's key does not match: that is ours to fix, not the user's
    // sign-in. Redirects are never followed or passed on.
    if status.is_informational() || status.is_redirection() || status == StatusCode::UNAUTHORIZED {
        return Err(BAD_ANSWER);
    }
    let media = head
        .headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    // This answers on the web origin, so only data types pass (never HTML or script).
    if media != "application/json" && media != "text/event-stream" {
        return if status.is_success() {
            Err(BAD_ANSWER)
        } else {
            Ok(error(status.as_u16(), "upstream_error"))
        };
    }

    let received: Vec<(String, String)> = head
        .headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    let mut passed = filter_response_headers(&received);
    passed.retain(|(n, v)| n != "x-hermes-session-id" || valid_session_id(v));

    let profile = upstream.scope.profile.clone();
    let route = upstream.route;
    if status.is_success() {
        let from_header: Vec<(Kind, String)> = passed
            .iter()
            .filter(|(n, _)| n == "x-hermes-session-id")
            .map(|(_, v)| (Kind::Session, v.clone()))
            .collect();
        live.ledger
            .record(&profile, &from_header)
            .map_err(|_| NOT_SAVED)?;
        match &route {
            Route::Session {
                id,
                op: SessionOp::Delete,
            } => live
                .ledger
                .forget(&profile, Kind::Session, id)
                .map_err(|_| NOT_SAVED)?,
            Route::DeleteResponse { id } => live
                .ledger
                .forget(&profile, Kind::Response, id)
                .map_err(|_| NOT_SAVED)?,
            _ => {}
        }
    }

    let streamed = media == "text/event-stream";
    let read_ids = body_names_ids(&route) || carries_prompts(&route);
    let body = if !streamed && status.is_success() && body_names_ids(&route) {
        let collected = timeout(
            limits.total,
            Limited::new(incoming, MAX_BUFFERED_RESPONSE).collect(),
        )
        .await
        .map_err(|_| (504, "upstream_timeout"))?
        .map_err(|_| BAD_ANSWER)?
        .to_bytes();
        let document = serde_json::from_slice(&collected).map_err(|_| BAD_ANSWER)?;
        live.ledger
            .record(&profile, &from_json(&route, &document))
            .map_err(|_| NOT_SAVED)?;
        live.ledger
            .saw(&profile, &approvals::from_json(&route, &document), now_ms())
            .map_err(|_| NOT_SAVED)?;
        Body::Full(Some(collected))
    } else {
        let scanner = (streamed && status.is_success() && read_ids).then(|| SseScanner::new(route));
        let (tx, rx) = mpsc::channel(8);
        let (cut, was_cut) = oneshot::channel();
        let mut pump = Pump {
            incoming,
            tx,
            scanner,
            profile,
            slot,
            _connection: connection,
        };
        tokio::spawn(async move {
            if let Some(why) = pump.run().await {
                let _ = cut.send(why);
            }
        });
        Body::Stream(rx, was_cut)
    };

    let mut res = Response::new(body);
    *res.status_mut() = status;
    for (name, value) in passed {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            res.headers_mut().insert(name, value);
        }
    }
    secure(&mut res);
    if streamed {
        res.headers_mut().insert(
            HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        );
    }
    Ok(res)
}

struct Pump {
    incoming: Incoming,
    tx: mpsc::Sender<Bytes>,
    scanner: Option<SseScanner>,
    profile: ProfileName,
    slot: Slot,
    _connection: Connection,
}

impl Pump {
    /// Passes the answer on frame by frame. Ends when the instance ends, the client leaves, the response
    /// goes quiet or runs too long, or an id cannot be saved; says why when that cut the answer. Leaving closes the
    /// upstream connection; it does not stop a run (stop is an explicit request).
    async fn run(&mut self) -> Option<&'static str> {
        let limits = self.slot.service.limits;
        let deadline = sleep(limits.total);
        tokio::pin!(deadline);
        loop {
            let next = tokio::select! {
                () = self.tx.closed() => return None,
                () = &mut deadline => return Some("response too long"),
                next = timeout(limits.idle, self.incoming.frame()) => next,
            };
            let data = match next {
                Ok(None) => return None,
                Ok(Some(Ok(frame))) => match frame.into_data() {
                    Ok(data) => data,
                    Err(_) => continue, // trailers are not passed on
                },
                Ok(Some(Err(_))) => return Some("upstream failed"),
                Err(_) => return Some("upstream went quiet"),
            };
            if let Some(scanner) = self.scanner.as_mut() {
                let found = scanner.feed(&data);
                let saved = self.slot.service.live().is_some_and(|live| {
                    live.ledger.record(&self.profile, &found.ids).is_ok()
                        && live
                            .ledger
                            .saw(&self.profile, &found.prompts, now_ms())
                            .is_ok()
                });
                if !saved {
                    return Some("ownership not saved");
                }
            }
            // A client that stops reading does not hold the stream open for ever.
            if !matches!(timeout(limits.idle, self.tx.send(data)).await, Ok(Ok(()))) {
                return Some("client stopped reading");
            }
        }
    }
}

/// Accepts web-surface connections until the process ends.
pub async fn serve(listener: TcpListener, service: Arc<Service>) {
    accept(listener, service, Surface::Web).await;
}

/// Accepts phone-app connections until the process ends.
pub async fn serve_phone(listener: TcpListener, service: Arc<Service>) {
    accept(listener, service, Surface::Phone).await;
}

async fn accept(listener: TcpListener, service: Arc<Service>, surface: Surface) {
    let permits = Arc::new(Semaphore::new(service.limits.connections));
    loop {
        let Ok(permit) = Arc::clone(&permits).acquire_owned().await else {
            return;
        };
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                eprintln!("hermes-gateway: accept failed: {}", e.kind());
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let service = Arc::clone(&service);
        tokio::spawn(async move {
            let header_read = service.limits.header_read;
            let peer = peer.ip();
            let handler = service_fn(move |req| {
                let service = Arc::clone(&service);
                async move { Ok::<_, Infallible>(handle(service, surface, peer, req).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(header_read)
                .serve_connection(TokioIo::new(stream), handler)
                .await;
            drop(permit);
        });
    }
}
