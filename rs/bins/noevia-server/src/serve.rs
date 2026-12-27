//! The front's HTTP/1.1 accept loop (sbstndalton/noevia#1246, #1247).
//!
//! axum::serve has no header or idle timeouts and no connection cap, so connections are served
//! with hyper directly:
//! - every request carries [`Conn`] (peer AND local address, as Node's `req.socket`), which the
//!   code-network guard reads before any dispatch;
//! - [`Limits::header_read`]: the request line and headers must arrive within it from when the
//!   connection starts waiting for them (hyper's header_read_timeout), so a half-sent request is
//!   closed (Node: headersTimeout);
//! - [`Limits::keep_alive_idle`]: a keep-alive connection with no request in flight and nothing
//!   read for this long is closed (Node: keepAliveTimeout, 5 s). A streaming response (SSE)
//!   counts as in flight until its body ends or is dropped;
//! - [`Limits::download_stall`]: an answer marked [`Download`] whose reader takes nothing for this long is cut, and
//!   what its body holds is freed. hyper does not poll the body of a stalled reader, so the connection's own loop
//!   watches the writes;
//! - [`Limits::max_connections`]: no more are accepted until one closes (they wait in the
//!   kernel's backlog).

use crate::App;
use axum::body::Body;
use axum::extract::connect_info::Connected;
use axum::http::{Request, Response};
use axum::serve::IncomingStream;
use axum::Router;
use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt;

/// The connection a request arrived on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conn {
    pub peer: SocketAddr,
    /// `None` only when the OS could not report it; the guard then refuses (fails closed).
    pub local: Option<SocketAddr>,
}

impl Connected<IncomingStream<'_, TcpListener>> for Conn {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Conn {
            peer: *stream.remote_addr(),
            local: stream.io().local_addr().ok(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub header_read: Duration,
    pub keep_alive_idle: Duration,
    pub max_connections: usize,
    pub download_stall: Duration,
}

/// An extension of an answer whose body holds something others wait for (an export's file and place): its reader must
/// keep taking it ([`Limits::download_stall`]).
#[derive(Clone, Copy, Debug)]
pub struct Download;

/// The kernel's send buffer of a [`Download`]. It takes more only once a third of it is free, so with the usual
/// megabytes a slow but steady reader would look stalled for minutes; with this, about 3 KB/s are enough.
/// It stays for later answers on the connection: once set, the kernel no longer sizes the buffer by itself.
const DOWNLOAD_SEND_BUFFER: usize = 256 * 1024;

impl Default for Limits {
    fn default() -> Self {
        Limits {
            header_read: Duration::from_secs(30),
            keep_alive_idle: Duration::from_secs(5),
            max_connections: 4096,
            download_stall: Duration::from_secs(60),
        }
    }
}

/// Per-connection activity: requests in flight and the last time anything happened.
struct Activity {
    start: Instant,
    in_flight: AtomicUsize,
    last_ms: AtomicU64,
    waiting_keepalive: AtomicBool,
    /// The answer being sent is a [`Download`].
    download: AtomicBool,
    /// The last time the reader took something, or the answer began.
    taken_ms: AtomicU64,
}

impl Activity {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
    fn touch(&self) {
        self.last_ms.store(self.now_ms(), Ordering::Relaxed);
    }
    fn answer(&self, download: bool) {
        self.taken();
        self.download.store(download, Ordering::Relaxed);
    }
    fn taken(&self) {
        self.taken_ms.store(self.now_ms(), Ordering::Relaxed);
    }
    fn stalled(&self, bound: Duration) -> bool {
        let last = Duration::from_millis(self.taken_ms.load(Ordering::Relaxed));
        self.download.load(Ordering::Relaxed) && self.start.elapsed().saturating_sub(last) >= bound
    }
    fn idle_for(&self) -> Duration {
        let last = Duration::from_millis(self.last_ms.load(Ordering::Relaxed));
        self.start.elapsed().saturating_sub(last)
    }
}

/// Marks a request in flight until the response body ends or is dropped.
struct InFlight(Arc<Activity>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.touch();
        self.0.waiting_keepalive.store(true, Ordering::Relaxed);
        self.0.in_flight.fetch_sub(1, Ordering::Relaxed);
    }
}

struct TrackedBody {
    inner: Body,
    _flight: InFlight,
}

impl HttpBody for TrackedBody {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// The socket, noting successful reads and writes for the inactivity deadline.
struct TrackedIo {
    inner: TcpStream,
    activity: Arc<Activity>,
    /// The send buffer is [`DOWNLOAD_SEND_BUFFER`].
    small: bool,
}

impl TrackedIo {
    fn before_write(&mut self) {
        if !self.small && self.activity.download.load(Ordering::Relaxed) {
            self.small = true;
            let _ = rustix::net::sockopt::set_socket_send_buffer_size(
                &self.inner,
                DOWNLOAD_SEND_BUFFER,
            );
        }
    }
    fn wrote(&self, result: &Poll<std::io::Result<usize>>) {
        if matches!(result, Poll::Ready(Ok(n)) if *n > 0) {
            self.activity.touch();
            self.activity.taken();
        }
    }
}

impl AsyncRead for TrackedIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.inner).poll_read(cx, buf);
        if buf.filled().len() > before {
            self.activity.touch();
            self.activity
                .waiting_keepalive
                .store(false, Ordering::Relaxed);
        }
        r
    }
}

impl AsyncWrite for TrackedIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.before_write();
        let result = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.wrote(&result);
        result
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        self.before_write();
        let result = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
        self.wrote(&result);
        result
    }
    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

/// Serves `app` on `listener` until `shutdown` resolves; then stops accepting and lets open
/// connections finish their current request (the caller bounds how long).
pub async fn serve(
    listener: TcpListener,
    app: Arc<App>,
    limits: Limits,
    shutdown: impl Future<Output = ()> + Send + 'static,
) {
    serve_router(listener, crate::router(app), limits, shutdown).await;
}
/// Same bounded accept loop for a dedicated native service. The supplied router
/// must enforce the code-network guard before dispatch using its injected Conn.
pub async fn serve_router(
    listener: TcpListener,
    router: Router,
    limits: Limits,
    shutdown: impl Future<Output = ()> + Send + 'static,
) {
    serve_router_with_socket_timeout(listener, router, limits, None, shutdown).await;
}

/// A dedicated listener may enforce inactivity even while a request is active.
pub async fn serve_router_with_socket_timeout(
    listener: TcpListener,
    router: Router,
    limits: Limits,
    socket_timeout: Option<Duration>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) {
    let max = limits
        .max_connections
        .clamp(1, tokio::sync::Semaphore::MAX_PERMITS);
    let permits = Arc::new(tokio::sync::Semaphore::new(max));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown.await;
        let _ = stop_tx.send(true);
    });
    let mut stop = stop_rx.clone();
    accept_loop(
        &listener,
        &permits,
        &router,
        limits,
        &stop_rx,
        &mut stop,
        socket_timeout,
    )
    .await;
    drop(listener);
    // Every connection holds a permit until it closes: wait for all of them.
    let _ = permits
        .acquire_many(u32::try_from(max).unwrap_or(u32::MAX))
        .await;
}

async fn accept_loop(
    listener: &TcpListener,
    permits: &Arc<tokio::sync::Semaphore>,
    router: &Router,
    limits: Limits,
    stop_rx: &tokio::sync::watch::Receiver<bool>,
    stop: &mut tokio::sync::watch::Receiver<bool>,
    socket_timeout: Option<Duration>,
) {
    loop {
        let permit = tokio::select! {
            p = Arc::clone(permits).acquire_owned() => match p { Ok(p) => p, Err(_) => return },
            () = stopped(stop) => return,
        };
        let (stream, peer) = tokio::select! {
            r = listener.accept() => match r {
                Ok(a) => a,
                Err(_) => {
                    // EMFILE and the like: back off instead of spinning.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            () = stopped(stop) => return,
        };
        let _ = stream.set_nodelay(true);
        let conn = Conn {
            peer,
            local: stream.local_addr().ok(),
        };
        let router = router.clone();
        let stop = stop_rx.clone();
        tokio::spawn(async move {
            serve_connection(stream, conn, router, limits, stop, socket_timeout).await;
            drop(permit);
        });
    }
}

async fn serve_connection(
    stream: TcpStream,
    conn: Conn,
    router: Router,
    limits: Limits,
    mut stop: tokio::sync::watch::Receiver<bool>,
    socket_timeout: Option<Duration>,
) {
    let activity = Arc::new(Activity {
        start: Instant::now(),
        in_flight: AtomicUsize::new(0),
        last_ms: AtomicU64::new(0),
        waiting_keepalive: AtomicBool::new(false),
        download: AtomicBool::new(false),
        taken_ms: AtomicU64::new(0),
    });
    let io = TrackedIo {
        inner: stream,
        activity: Arc::clone(&activity),
        small: false,
    };
    let act = Arc::clone(&activity);
    let svc = hyper::service::service_fn(move |mut req: Request<Incoming>| {
        let router = router.clone();
        act.in_flight.fetch_add(1, Ordering::Relaxed);
        act.touch();
        // The connection may have sent a [`Download`] before; its limit is not this request's.
        act.download.store(false, Ordering::Relaxed);
        let flight = InFlight(Arc::clone(&act));
        let act = Arc::clone(&act);
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(conn));
        async move {
            let res: Response<Body> = match router.oneshot(req.map(Body::new)).await {
                Ok(r) => r,
                Err(e) => match e {},
            };
            act.answer(res.extensions().get::<Download>().is_some());
            Ok::<_, Infallible>(res.map(|inner| TrackedBody {
                inner,
                _flight: flight,
            }))
        }
    });
    let connection = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(limits.header_read)
        .keep_alive(true)
        .serve_connection(TokioIo::new(io), svc)
        // A WebSocket upgrade is relayed only by workspace_proxy.rs (the Hermes workspace); every other
        // route still answers an Upgrade request as an ordinary request. Once a connection is upgraded
        // this loop's timeouts end with it: the relay bounds its own lifetime.
        .with_upgrades();
    tokio::pin!(connection);
    let tick = (limits.keep_alive_idle / 4).max(Duration::from_millis(10));
    let mut closing = false;
    loop {
        tokio::select! {
            _ = connection.as_mut() => return,
            _ = tokio::time::sleep(tick) => {
                if socket_timeout.is_some_and(|bound| activity.idle_for() >= bound) { return; }
                if activity.stalled(limits.download_stall) { return; }
                if !closing && (socket_timeout.is_none() || activity.waiting_keepalive.load(Ordering::Relaxed)) && activity.in_flight.load(Ordering::Relaxed) == 0
                    && activity.idle_for() >= limits.keep_alive_idle
                {
                    closing = true;
                    connection.as_mut().graceful_shutdown();
                }
            }
            () = stopped(&mut stop), if !closing => {
                closing = true;
                connection.as_mut().graceful_shutdown();
            }
        }
    }
}

/// Resolves once the stop flag is set (or its sender is gone).
async fn stopped(rx: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = rx.wait_for(|s| *s).await.map(|_| ());
}
