//! Hardened single-upstream HTTP/1.1 ingress forwarder for the isolated Crawl4AI bridge.
//!
//! Security properties:
//! - Wildcard bind addresses (`0.0.0.0`, `::`, `[::]`, `*`, unspecified) are refused before bind.
//! - Concurrency is bounded by a `tokio::sync::Semaphore`; connections past the cap get `503`.
//! - Transient `accept()` errors back off instead of spinning CPU.
//! - Overall per-connection timeout (`sum_of_timeouts + 10s`) wraps `serve_connection` so a
//!   non-reading client can never pin a permit indefinitely.
//! - Raw wire head is bounded to 16 KiB (`max_buf_size(16 * 1024)`) and inspected before Hyper
//!   so duplicate `Content-Length` (conflicting or identical), `CL+TE`, and `obs-fold` are
//!   rejected even where HTTP/1.1 parsers normalize them.
//! - Explicit header, request-body, upstream-connect, and upstream-response timeouts.
//! - Shared-secret header (`x-noevia-crawl-ingress-token`) checked in constant time; missing or
//!   wrong token returns `401`. Caller auth headers are stripped before reaching upstream.
//! - Optional upstream bearer token (`CRAWL4AI_API_TOKEN`) is injected as `Authorization: Bearer`.
//! - Only exact origin-form `POST /crawl` and bodyless `GET /health` (no query string, no
//!   absolute-form URI, no body on `/health`) are forwarded to the single fixed upstream.

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{HeaderName, HeaderValue, AUTHORIZATION, CONTENT_LENGTH, TRANSFER_ENCODING};
use hyper::server::conn::http1 as server_http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

/// Shared-secret header between `web` and the `crawl-egress` ingress forwarder.
pub const INGRESS_TOKEN_HEADER: &str = "x-noevia-crawl-ingress-token";
pub const DEFAULT_INGRESS_BODY_CAP: usize = 4 * 1024 * 1024;
pub const DEFAULT_INGRESS_MAX_CONNS: usize = 32;
pub const DEFAULT_INGRESS_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
pub const DEFAULT_INGRESS_BODY_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_INGRESS_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const DEFAULT_INGRESS_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);
pub const DEFAULT_INGRESS_CONN_SLACK: Duration = Duration::from_secs(10);
pub const DEFAULT_INGRESS_MAX_BUF_SIZE: usize = 16 * 1024;

/// Configuration for the hardened single-upstream ingress forwarder.
#[derive(Debug, Clone)]
pub struct IngressConfig {
    pub upstream: String,
    pub ingress_token: String,
    pub upstream_bearer_token: Option<String>,
    pub max_connections: usize,
    pub body_cap: usize,
    pub header_timeout: Duration,
    pub body_timeout: Duration,
    pub connect_timeout: Duration,
    pub response_timeout: Duration,
    pub accept_error_backoff: Duration,
    pub conn_timeout_slack: Duration,
}

impl IngressConfig {
    pub fn new(
        upstream: String,
        ingress_token: String,
        upstream_bearer_token: Option<String>,
    ) -> Result<Self, String> {
        validate_secret_token(&ingress_token, "ingress token")?;
        if let Some(ref up_tok) = upstream_bearer_token {
            validate_secret_token(up_tok, "ingress upstream token")?;
        }
        if upstream.trim().is_empty() {
            return Err("ingress upstream must be non-empty".into());
        }
        Ok(Self {
            upstream: upstream.trim().to_owned(),
            ingress_token,
            upstream_bearer_token,
            max_connections: DEFAULT_INGRESS_MAX_CONNS,
            body_cap: DEFAULT_INGRESS_BODY_CAP,
            header_timeout: DEFAULT_INGRESS_HEADER_TIMEOUT,
            body_timeout: DEFAULT_INGRESS_BODY_TIMEOUT,
            connect_timeout: DEFAULT_INGRESS_CONNECT_TIMEOUT,
            response_timeout: DEFAULT_INGRESS_RESPONSE_TIMEOUT,
            accept_error_backoff: DEFAULT_ACCEPT_ERROR_BACKOFF,
            conn_timeout_slack: DEFAULT_INGRESS_CONN_SLACK,
        })
    }

    /// Overall per-connection deadline (sum of phase timeouts + slack) so a client that stalls
    /// reading the response can never pin a concurrency permit indefinitely.
    pub fn conn_timeout(&self) -> Duration {
        self.header_timeout
            .saturating_add(self.body_timeout)
            .saturating_add(self.connect_timeout)
            .saturating_add(self.response_timeout)
            .saturating_add(self.conn_timeout_slack)
    }
}

/// Validate a shared-secret token: at least 16 printable ASCII bytes with no spaces or controls.
pub fn validate_secret_token(token: &str, label: &str) -> Result<(), String> {
    if token.len() < 16 || token.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err(format!(
            "{label} must be at least 16 printable ASCII bytes without spaces"
        ));
    }
    Ok(())
}

/// Refuse wildcard binds (`0.0.0.0`, `::`, `[::]`, `*`, or any resolved unspecified IP).
pub fn validate_ingress_bind(raw_bind: &str, resolved: SocketAddr) -> Result<(), String> {
    let trimmed = raw_bind.trim();
    if trimmed.is_empty()
        || trimmed == "*"
        || trimmed == "0.0.0.0"
        || trimmed == "::"
        || trimmed == "[::]"
        || resolved.ip().is_unspecified()
    {
        return Err("ingress listener refuses wildcard bind address".into());
    }
    Ok(())
}

/// Constant-time byte slice comparison so ingress token checks do not leak timing info.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff: u8 = if a.len() == b.len() { 0 } else { 1 };
    for i in 0..max_len {
        let ab = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= ab ^ bb;
    }
    diff == 0
}

fn plain_response(status: StatusCode, body: &'static [u8]) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from_static(body)));
    *r.status_mut() = status;
    r
}

enum RawHeadError {
    TooLarge,
    BadFraming,
    IoOrTimeout,
}

async fn read_raw_head(stream: &mut TcpStream) -> Result<Vec<u8>, RawHeadError> {
    let mut head = Vec::with_capacity(1024);
    while head.len() < DEFAULT_INGRESS_MAX_BUF_SIZE {
        let b = stream
            .read_u8()
            .await
            .map_err(|_| RawHeadError::IoOrTimeout)?;
        head.push(b);
        if head.ends_with(b"\r\n\r\n") {
            validate_raw_framing(&head)?;
            return Ok(head);
        }
    }
    Err(RawHeadError::TooLarge)
}

/// Inspect raw wire headers BEFORE handing the stream to Hyper so duplicate `Content-Length`
/// (even identical values), comma-separated `Content-Length`, `CL+TE` smuggling, and `obs-fold`
/// are strictly rejected regardless of HTTP/1.1 parser normalization.
fn validate_raw_framing(head: &[u8]) -> Result<(), RawHeadError> {
    let text = std::str::from_utf8(head).map_err(|_| RawHeadError::BadFraming)?;
    let header_block = text
        .strip_suffix("\r\n\r\n")
        .ok_or(RawHeadError::BadFraming)?;
    let mut lines = header_block.split("\r\n");
    // Skip request line (validated by Hyper + handle_request).
    let _req_line = lines.next().ok_or(RawHeadError::BadFraming)?;
    let mut cl_count = 0usize;
    let mut has_te = false;
    for line in lines {
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err(RawHeadError::BadFraming);
        }
        let Some((name, val)) = line.split_once(':') else {
            return Err(RawHeadError::BadFraming);
        };
        let trimmed_name = name.trim();
        if trimmed_name.eq_ignore_ascii_case("content-length") {
            cl_count += 1;
            if cl_count > 1 || val.contains(',') {
                return Err(RawHeadError::BadFraming);
            }
        } else if trimmed_name.eq_ignore_ascii_case("transfer-encoding") {
            has_te = true;
        }
    }
    if cl_count > 0 && has_te {
        return Err(RawHeadError::BadFraming);
    }
    Ok(())
}

async fn write_raw_error(stream: &mut TcpStream, status_line: &[u8], body: &[u8]) {
    let msg = [
        b"HTTP/1.1 ".as_slice(),
        status_line,
        b"\r\nContent-Length: ",
        body.len().to_string().as_bytes(),
        b"\r\nConnection: close\r\n\r\n",
        body,
    ]
    .concat();
    let _ = tokio::time::timeout(Duration::from_secs(1), stream.write_all(&msg)).await;
    let _ = stream.shutdown().await;
}

/// Replays the already-read HTTP head bytes before streaming the rest of the TCP socket into Hyper.
struct PrefixIo {
    head: Vec<u8>,
    pos: usize,
    stream: TcpStream,
}

impl PrefixIo {
    fn new(head: Vec<u8>, stream: TcpStream) -> Self {
        Self {
            head,
            pos: 0,
            stream,
        }
    }
}

impl AsyncRead for PrefixIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(rem) = self.head.get(self.pos..) {
            if !rem.is_empty() {
                let n = rem.len().min(buf.remaining());
                if let Some(chunk) = rem.get(..n) {
                    buf.put_slice(chunk);
                    self.pos += n;
                    return Poll::Ready(Ok(()));
                }
            }
        }
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// Run the single-upstream HTTP/1.1 ingress forwarder loop on an already-bound listener.
pub async fn serve_ingress(listener: TcpListener, config: IngressConfig) {
    let cfg = Arc::new(config);
    let max_conns = cfg.max_connections.max(1);
    let sem = Arc::new(Semaphore::new(max_conns));
    loop {
        let (mut stream, _) = match listener.accept().await {
            Ok(pair) => pair,
            Err(_) => {
                tokio::time::sleep(cfg.accept_error_backoff).await;
                continue;
            }
        };
        let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
            tokio::spawn(async move {
                write_raw_error(
                    &mut stream,
                    b"503 Service Unavailable",
                    b"connection cap hit",
                )
                .await;
            });
            continue;
        };
        let cfg = Arc::clone(&cfg);
        let header_timeout = cfg.header_timeout;
        let conn_timeout = cfg.conn_timeout();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = tokio::time::timeout(conn_timeout, async move {
                let head = match tokio::time::timeout(header_timeout, read_raw_head(&mut stream))
                    .await
                {
                    Ok(Ok(h)) => h,
                    Ok(Err(RawHeadError::TooLarge)) => {
                        write_raw_error(
                            &mut stream,
                            b"431 Request Header Fields Too Large",
                            b"headers too large",
                        )
                        .await;
                        return;
                    }
                    Ok(Err(RawHeadError::BadFraming)) => {
                        write_raw_error(
                            &mut stream,
                            b"400 Bad Request",
                            b"ambiguous framing headers",
                        )
                        .await;
                        return;
                    }
                    Ok(Err(RawHeadError::IoOrTimeout)) | Err(_) => {
                        let _ = stream.shutdown().await;
                        return;
                    }
                };
                let io = TokioIo::new(PrefixIo::new(head, stream));
                let svc = service_fn(move |req: Request<Incoming>| {
                    let cfg = Arc::clone(&cfg);
                    async move { Ok::<_, std::convert::Infallible>(handle_request(req, &cfg).await) }
                });
                let _ = server_http1::Builder::new()
                    .keep_alive(false)
                    .max_buf_size(DEFAULT_INGRESS_MAX_BUF_SIZE)
                    .timer(TokioTimer::new())
                    .header_read_timeout(header_timeout)
                    .serve_connection(io, svc)
                    .await;
            })
            .await;
        });
    }
}

async fn handle_request(req: Request<Incoming>, cfg: &IngressConfig) -> Response<Full<Bytes>> {
    // 1. Constant-time shared-secret check (exactly one header value matching ingress_token).
    let header_name = HeaderName::from_static(INGRESS_TOKEN_HEADER);
    let mut token_vals = req.headers().get_all(&header_name).iter();
    let Some(first_tok) = token_vals.next() else {
        return plain_response(StatusCode::UNAUTHORIZED, b"missing ingress token");
    };
    if token_vals.next().is_some() || !ct_eq(first_tok.as_bytes(), cfg.ingress_token.as_bytes()) {
        return plain_response(StatusCode::UNAUTHORIZED, b"invalid ingress token");
    }

    // 2. Origin-form exact route and method validation.
    let uri = req.uri();
    if uri.scheme().is_some() || uri.authority().is_some() {
        return plain_response(
            StatusCode::BAD_REQUEST,
            b"origin-form request target required",
        );
    }
    let raw_target = uri.to_string();
    let method = req.method().clone();
    let is_health = match (method.clone(), raw_target.as_str()) {
        (Method::POST, "/crawl") => false,
        (Method::GET, "/health") => true,
        _ => return plain_response(StatusCode::FORBIDDEN, b"ingress route refused"),
    };

    // 2b. Defense-in-depth framing check in case handle_request is ever invoked directly.
    if req.headers().get_all(CONTENT_LENGTH).iter().count() > 1
        || (req.headers().contains_key(CONTENT_LENGTH)
            && req.headers().contains_key(TRANSFER_ENCODING))
    {
        return plain_response(StatusCode::BAD_REQUEST, b"ambiguous framing headers");
    }

    // 3. Enforce no body on GET /health (reject Transfer-Encoding or non-zero Content-Length).
    if is_health {
        if req.headers().contains_key(TRANSFER_ENCODING) {
            return plain_response(StatusCode::BAD_REQUEST, b"body not allowed on /health");
        }
        if let Some(cl) = req.headers().get(CONTENT_LENGTH) {
            let zero = cl.to_str().ok().and_then(|s| s.trim().parse::<u64>().ok()) == Some(0);
            if !zero {
                return plain_response(StatusCode::BAD_REQUEST, b"body not allowed on /health");
            }
        }
    }

    let content_type = req.headers().get(hyper::header::CONTENT_TYPE).cloned();
    let accept = req.headers().get(hyper::header::ACCEPT).cloned();

    // 4. Read request body with explicit body timeout and size cap.
    let body_cap = if is_health { 0 } else { cfg.body_cap };
    let body = match tokio::time::timeout(
        cfg.body_timeout,
        Limited::new(req.into_body(), body_cap).collect(),
    )
    .await
    {
        Ok(Ok(collected)) => collected.to_bytes(),
        Ok(Err(_)) => {
            if is_health {
                return plain_response(StatusCode::BAD_REQUEST, b"body not allowed on /health");
            }
            return plain_response(StatusCode::PAYLOAD_TOO_LARGE, b"body too large");
        }
        Err(_) => return plain_response(StatusCode::REQUEST_TIMEOUT, b"request body timeout"),
    };
    if is_health && !body.is_empty() {
        return plain_response(StatusCode::BAD_REQUEST, b"body not allowed on /health");
    }

    // 5. Connect + HTTP/1.1 handshake to the single fixed upstream with connect timeout.
    let (mut sender, driver) = match tokio::time::timeout(cfg.connect_timeout, async {
        let conn = tokio::net::TcpStream::connect(cfg.upstream.as_str())
            .await
            .map_err(|_| ())?;
        hyper::client::conn::http1::handshake(TokioIo::new(conn))
            .await
            .map_err(|_| ())
    })
    .await
    {
        Ok(Ok(pair)) => pair,
        Ok(Err(())) => {
            return plain_response(StatusCode::BAD_GATEWAY, b"upstream unavailable");
        }
        Err(_) => {
            return plain_response(StatusCode::GATEWAY_TIMEOUT, b"upstream connect timeout");
        }
    };
    tokio::spawn(async move {
        let _ = driver.await;
    });

    // 6. Build clean forwarded request: strip ingress secret and caller Authorization, inject
    //    configured upstream bearer token if present.
    let mut out_req = Request::builder()
        .method(method)
        .uri(raw_target.as_str())
        .header(hyper::header::HOST, cfg.upstream.as_str());
    if !is_health {
        if let Some(ct) = content_type {
            out_req = out_req.header(hyper::header::CONTENT_TYPE, ct);
        }
    }
    if let Some(ac) = accept {
        out_req = out_req.header(hyper::header::ACCEPT, ac);
    }
    if let Some(ref bearer) = cfg.upstream_bearer_token {
        let val = format!("Bearer {bearer}");
        if let Ok(hv) = HeaderValue::from_str(&val) {
            out_req = out_req.header(AUTHORIZATION, hv);
        }
    }
    let Ok(out_req) = out_req.body(Full::new(body)) else {
        return plain_response(StatusCode::BAD_REQUEST, b"bad request");
    };

    // 7. Send request + collect capped upstream response within response timeout.
    let up_result = tokio::time::timeout(cfg.response_timeout, async {
        let up_res = sender
            .send_request(out_req)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let status = up_res.status();
        let up_ct = up_res.headers().get(hyper::header::CONTENT_TYPE).cloned();
        let up_body = Limited::new(up_res.into_body(), cfg.body_cap)
            .collect()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?
            .to_bytes();
        Ok::<_, StatusCode>((status, up_ct, up_body))
    })
    .await;

    let (status, up_ct, up_body) = match up_result {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(code)) => return plain_response(code, b"upstream request failed"),
        Err(_) => return plain_response(StatusCode::GATEWAY_TIMEOUT, b"upstream response timeout"),
    };

    let mut resp = Response::new(Full::new(up_body));
    *resp.status_mut() = status;
    if let Some(ct) = up_ct {
        resp.headers_mut().insert(hyper::header::CONTENT_TYPE, ct);
    }
    resp
}
