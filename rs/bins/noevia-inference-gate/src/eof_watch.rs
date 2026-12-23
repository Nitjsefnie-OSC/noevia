//! Opt-in, ownership-safe peer EOF/RST watcher for active `Class::Model` requests.
//!
//! Works around the `hyper` 1.11.1 `mid_message_detect_eof` blind spot: when any unread byte
//! (trailing whitespace, pipelined request bytes, etc.) remains in hyper's connection buffer after
//! the request body is consumed, hyper stops polling the accepted socket for read readiness and
//! misses subsequent client FIN/RST indefinitely.
//!
//! Design:
//! - Default OFF (`INFERENCE_GATE_EOF_WATCH_MS=0`): when disabled, this module is never called,
//!   no fd is duplicated, and connection handling is identical to upstream.
//! - Zero `unsafe` code (`unsafe_code = "forbid"` in workspace lints) and zero extra crates: uses
//!   a cloned non-blocking `std::net::TcpStream` (`F_DUPFD_CLOEXEC`) via `AsFd::try_clone_to_owned`
//!   on Unix so hyper's `TcpStream` is never deregistered or lost on `EMFILE`.
//! - Unwatched fallback on dup failure: if duplicating the fd fails (e.g. `EMFILE`/`ENFILE`), the
//!   original stream is returned intact so the gate degrades gracefully to unwatched serving while
//!   counting `eof_watch_dup_failed`, logging rate-limited counts only, and applying bounded
//!   jittered accept-loop backoff (`5..=50 ms`).
//! - Pipelined unread bytes (`> 8 KiB` ahead of FIN): on Unix, the watcher lazily registers the
//!   duplicated fd with `tokio::io::unix::AsyncFd` (`Interest::READABLE | Interest::ERROR`), which
//!   uses Linux `EPOLLRDHUP` (via `mio`) to detect peer `FIN`/`HUP`/`ERR` even when arbitrarily many
//!   unread pipelined bytes sit in the kernel receive queue ahead of `FIN`, without ever consuming
//!   a byte. Non-blocking `MSG_PEEK` (`classify_peek_result`) runs alongside as a secondary check
//!   and as the non-Unix fallback.
//! - Lifecycle: the watcher future runs inside `tokio::select!` in the connection task itself —
//!   never as a detached spawned task — so both the watcher and the cloned fd are dropped
//!   synchronously when the connection completes or cancels.
//! - Active-only polling: idle keep-alive connections and non-model routes hold `active == 0`, so
//!   the watcher stays parked on a `Notify` with zero timer wakeups, zero epoll registrations for
//!   connections that never issue `Class::Model`, and zero syscalls.
//! - Half-close semantics: matches hyper's default (`allow_half_close = false`), where peer FIN
//!   (`SHUT_WR`, `SHUT_RDWR`, or `close()` — indistinguishable on the wire) after the full request
//!   body means the client is gone.
//! - Remaining limits:
//!   - Non-Unix platforms fall back to `MSG_PEEK` polling, which cannot see a `FIN` queued behind
//!     unread bytes in the kernel receive queue.
//!   - Silent dead peers that send neither `FIN` nor `RST` (e.g. power loss or blackholed NAT) are
//!     not detected until TCP keepalive or upstream timeout.
//!   - Behind a reverse proxy that does not forward peer `FIN`/`CloseWrite`, only the proxy-to-gate
//!     socket leg is observable.
//!   - If a client pipelines more data than the kernel `SO_RCVBUF` before closing, a clean `FIN`
//!     only arrives once the peer resets or the receive queue drains.
//! - Resource note: when enabled, each accepted connection uses +1 file descriptor for the cloned
//!   probe handle while the connection is open.

use std::io::ErrorKind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::Notify;

/// Minimum accept-loop backoff after a peer-probe dup failure (milliseconds).
pub(crate) const DUP_BACKOFF_MIN_MS: u64 = 5;
/// Maximum accept-loop backoff after a peer-probe dup failure (milliseconds).
pub(crate) const DUP_BACKOFF_MAX_MS: u64 = 50;
/// Minimum interval between rate-limited `gate.eof_watch_dup_failed` log lines.
pub(crate) const DUP_LOG_INTERVAL: Duration = Duration::from_secs(30);
/// Cap on exponential backoff step shift (`5 * 2^4 = 80`, clamped to `50 ms`).
const DUP_BACKOFF_MAX_ATTEMPT: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerState {
    Open,
    Closed,
}

/// Result of attempting to attach a duplicate peer-probe fd to an accepted connection.
pub(crate) enum PeerSplit {
    /// Probe fd duplicated cleanly; serve with the peer EOF/RST watcher active.
    Watched(TcpStream, PeerProbe),
    /// Dup failed (e.g. `EMFILE`/`ENFILE`) or non-blocking setup failed; serve the original stream
    /// without the EOF watch rather than dropping the connection.
    Unwatched(TcpStream),
}

/// Normalizes a programmatic `GateConfig.eof_watch_ms` value to `0` (disabled) or
/// `EOF_WATCH_MIN_MS..=EOF_WATCH_MAX_MS`, matching the strict env parser bounds.
pub(crate) fn clamp_eof_watch_ms(ms: u64) -> u64 {
    if ms == 0 {
        0
    } else {
        ms.clamp(crate::env::EOF_WATCH_MIN_MS, crate::env::EOF_WATCH_MAX_MS)
    }
}

/// Computes a bounded jittered exponential backoff in `5..=50 ms`.
///
/// The floor rises with `attempt` (`5, 5, 10, 20, 25 ms`) and the ceiling doubles up to `50 ms`
/// (`5, 10, 20, 40, 50 ms`). `jitter_byte` selects uniformly within `[floor, ceiling]`.
pub(crate) fn compute_dup_backoff_ms(attempt: u32, jitter_byte: u8) -> u64 {
    let shift = attempt.min(DUP_BACKOFF_MAX_ATTEMPT);
    let ceiling = DUP_BACKOFF_MIN_MS
        .saturating_mul(1u64 << shift)
        .min(DUP_BACKOFF_MAX_MS);
    let floor = (ceiling / 2).max(DUP_BACKOFF_MIN_MS);
    let span = ceiling.saturating_sub(floor);
    floor + (span.saturating_mul(u64::from(jitter_byte))) / 255
}

/// Tracks consecutive peer-probe dup failures for bounded jittered backoff and rate-limited
/// counts-only logging.
pub(crate) struct DupBackoff {
    consecutive_failures: u32,
    pending_log_count: u64,
    last_log: Option<Instant>,
    jitter_state: u64,
}

impl DupBackoff {
    pub(crate) fn new() -> Self {
        Self {
            consecutive_failures: 0,
            pending_log_count: 0,
            last_log: None,
            jitter_state: 0x9e37_79b9_7f4a_7c15,
        }
    }

    pub(crate) fn on_success(&mut self) {
        self.consecutive_failures = 0;
    }

    fn next_jitter_byte(&mut self, now: Instant) -> u8 {
        let mix = u64::from(now.elapsed().subsec_nanos()) ^ self.jitter_state;
        let mut x = mix.wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        self.jitter_state = x;
        (x & 0xff) as u8
    }

    /// Records a dup failure, returning `(backoff_duration, Some(count_since_last_log))` when a
    /// rate-limited summary log should be emitted.
    pub(crate) fn on_failure(&mut self, now: Instant) -> (Duration, Option<u64>) {
        let jitter = self.next_jitter_byte(now);
        self.on_failure_with_jitter(now, jitter)
    }

    pub(crate) fn on_failure_with_jitter(
        &mut self,
        now: Instant,
        jitter_byte: u8,
    ) -> (Duration, Option<u64>) {
        let attempt = self.consecutive_failures;
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.pending_log_count = self.pending_log_count.saturating_add(1);
        let backoff = Duration::from_millis(compute_dup_backoff_ms(attempt, jitter_byte));
        let emit = self
            .last_log
            .is_none_or(|prev| now.saturating_duration_since(prev) >= DUP_LOG_INTERVAL);
        let count_to_log = if emit {
            self.last_log = Some(now);
            let n = self.pending_log_count;
            self.pending_log_count = 0;
            Some(n)
        } else {
            None
        };
        (backoff, count_to_log)
    }
}

/// Owned duplicate of the accepted client socket used exclusively for non-blocking `EPOLLRDHUP` /
/// `MSG_PEEK` checks. Held directly by `watch_peer_eof` inside the connection task so it closes
/// synchronously with the connection.
pub(crate) struct PeerProbe(std::net::TcpStream);

impl PeerProbe {
    #[cfg(test)]
    pub(crate) fn from_std(stream: std::net::TcpStream) -> Self {
        Self(stream)
    }

    pub(crate) fn peek_state(&self) -> PeerState {
        probe_peer_closed(&self.0)
    }
}

/// Splits an accepted `tokio::net::TcpStream` into the stream for hyper plus an independent
/// non-blocking `PeerProbe` sharing the underlying socket description via `F_DUPFD_CLOEXEC`.
///
/// On Unix, uses `AsFd::try_clone_to_owned` so hyper's stream is never deregistered from tokio's
/// reactor and is returned untouched (`PeerSplit::Unwatched`) if duplication fails under `EMFILE`.
#[cfg(unix)]
pub(crate) fn split_peer_probe(stream: TcpStream) -> std::io::Result<PeerSplit> {
    use std::os::fd::AsFd;
    let Ok(dup_fd) = stream.as_fd().try_clone_to_owned() else {
        return Ok(PeerSplit::Unwatched(stream));
    };
    let probe = std::net::TcpStream::from(dup_fd);
    if probe.set_nonblocking(true).is_err() {
        return Ok(PeerSplit::Unwatched(stream));
    }
    Ok(PeerSplit::Watched(stream, PeerProbe(probe)))
}

#[cfg(not(unix))]
pub(crate) fn split_peer_probe(stream: TcpStream) -> std::io::Result<PeerSplit> {
    let std_stream = stream.into_std()?;
    match std_stream.try_clone() {
        Ok(probe) => {
            if probe.set_nonblocking(true).is_err() {
                drop(probe);
                let tokio_stream = TcpStream::from_std(std_stream)?;
                return Ok(PeerSplit::Unwatched(tokio_stream));
            }
            let tokio_stream = TcpStream::from_std(std_stream)?;
            Ok(PeerSplit::Watched(tokio_stream, PeerProbe(probe)))
        }
        Err(_) => {
            let tokio_stream = TcpStream::from_std(std_stream)?;
            Ok(PeerSplit::Unwatched(tokio_stream))
        }
    }
}

/// Pure classifier for a non-blocking `TcpStream::peek` result.
/// Never consumes bytes from the kernel receive queue.
pub(crate) fn classify_peek_result(res: std::io::Result<usize>) -> PeerState {
    match res {
        // Peer sent FIN (SHUT_RDWR, SHUT_WR, or close()). Matches hyper's allow_half_close=false.
        Ok(0) => PeerState::Closed,
        // Unread bytes still in the kernel receive queue (e.g. pipelined request bytes not yet
        // moved into hyper's buffer). Never consume them and never treat them as disconnect.
        Ok(_) => PeerState::Open,
        // Healthy idle/in-flight connection or signal interruption: retry on the next tick.
        Err(ref err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
            PeerState::Open
        }
        // Peer reset or broken pipe (RST / ECONNRESET / EPIPE / ENOTCONN).
        Err(ref err)
            if matches!(
                err.kind(),
                ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::NotConnected
            ) =>
        {
            PeerState::Closed
        }
        // Any unexpected error fails open so a healthy request is never killed spuriously.
        Err(_) => PeerState::Open,
    }
}

/// Non-destructively checks whether the peer has closed (FIN) or reset (RST/EPIPE) the socket.
/// Never consumes bytes from the kernel receive queue.
pub(crate) fn probe_peer_closed(stream: &std::net::TcpStream) -> PeerState {
    let mut byte = [0u8; 1];
    classify_peek_result(stream.peek(&mut byte))
}

struct EofWatchState {
    active: AtomicUsize,
    became_active: Notify,
}

/// Per-connection handle stored in HTTP request extensions so `Class::Model` requests can opt in
/// to peer EOF/RST watching while active (queue wait, header wait, 400 retry, and response body).
#[derive(Clone)]
pub(crate) struct EofWatchHandle(Arc<EofWatchState>);

impl EofWatchHandle {
    pub(crate) fn new() -> Self {
        Self(Arc::new(EofWatchState {
            active: AtomicUsize::new(0),
            became_active: Notify::new(),
        }))
    }

    /// Marks a `Class::Model` request active on this connection and wakes the watcher if parked.
    pub(crate) fn enter(&self) -> EofWatchGuard {
        self.0.active.fetch_add(1, Ordering::SeqCst);
        self.0.became_active.notify_one();
        EofWatchGuard(Arc::clone(&self.0))
    }

    pub(crate) fn is_active(&self) -> bool {
        self.0.active.load(Ordering::SeqCst) > 0
    }
}

/// RAII guard keeping the per-connection EOF watcher active until the `Class::Model` request
/// finishes or is dropped (held across `WaitGuard`, `InflightGuard`, retries, `GuardedBody`, and
/// `ProxyBody` for `Arrival::Pass`).
pub(crate) struct EofWatchGuard(Arc<EofWatchState>);

impl Drop for EofWatchGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Resolves once the peer closes/resets while a `Class::Model` request is active on this
/// connection. Parks on `Notify` with zero timer wakeups whenever `active == 0`.
///
/// On Unix, lazily wraps the duplicated probe socket in `tokio::io::unix::AsyncFd` with
/// `Interest::READABLE | Interest::ERROR` so Linux `EPOLLRDHUP` catches peer `FIN`/`RST` even when
/// `> 8 KiB` of unread pipelined bytes sit ahead of `FIN` in the kernel receive queue.
#[cfg(unix)]
pub(crate) async fn watch_peer_eof(
    probe: PeerProbe,
    handle: EofWatchHandle,
    poll_interval: Duration,
) {
    use tokio::io::unix::AsyncFd;
    use tokio::io::{Interest, Ready};

    let mut probe_opt = Some(probe);
    let mut async_fd: Option<AsyncFd<PeerProbe>> = None;
    let mut register_failed = false;

    loop {
        // Enable notification before reading `is_active()` so an `enter()` racing with parking
        // cannot lose its wakeup.
        let notified = handle.0.became_active.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !handle.is_active() {
            notified.await;
            continue;
        }

        if async_fd.is_none() && !register_failed {
            if let Some(p) = probe_opt.take() {
                // Fast check before epoll registration.
                if p.peek_state() == PeerState::Closed {
                    if handle.is_active() {
                        return;
                    }
                    probe_opt = Some(p);
                    continue;
                }
                // Deprecated since tokio 1.53.3 in favour of an `unsafe` constructor, which this
                // workspace forbids. The rule that constructor states holds here: `PeerProbe` owns
                // its socket until it is dropped and `as_raw_fd` always returns that one descriptor.
                #[allow(deprecated)]
                let registered = AsyncFd::with_interest(p, Interest::READABLE | Interest::ERROR);
                match registered {
                    Ok(fd) => async_fd = Some(fd),
                    Err(_) => {
                        // Registration failed on this fd; fail open rather than risking false
                        // cancellation of a healthy request.
                        register_failed = true;
                        std::future::pending::<()>().await;
                    }
                }
            }
        }

        let Some(fd) = async_fd.as_ref() else {
            std::future::pending::<()>().await;
            continue;
        };

        // Always re-check non-blocking MSG_PEEK first (catches immediate ECONNRESET / FIN).
        if fd.get_ref().peek_state() == PeerState::Closed {
            if handle.is_active() {
                return;
            }
            continue;
        }

        // Wait for EPOLLRDHUP / EPOLLHUP / EPOLLERR / EPOLLIN, with `poll_interval` as a safety
        // tick (only active while a Class::Model request is in flight).
        tokio::select! {
            ready_res = fd.ready(Interest::READABLE | Interest::ERROR) => {
                match ready_res {
                    Ok(mut guard) => {
                        let ready = guard.ready();
                        if ready.is_read_closed() || ready.is_error() {
                            if handle.is_active() {
                                return;
                            }
                            continue;
                        }
                        // Unread bytes (e.g. healthy pipelined Req 2) keep the socket readable
                        // without consuming anything; check MSG_PEEK and clear only READABLE so
                        // we park until the next kernel edge (such as EPOLLRDHUP on FIN).
                        if fd.get_ref().peek_state() == PeerState::Closed {
                            if handle.is_active() {
                                return;
                            }
                            continue;
                        }
                        guard.clear_ready_matching(Ready::READABLE);
                    }
                    Err(_) => {
                        tokio::time::sleep(poll_interval).await;
                    }
                }
            }
            () = tokio::time::sleep(poll_interval) => {}
        }
    }
}

#[cfg(not(unix))]
pub(crate) async fn watch_peer_eof(
    probe: PeerProbe,
    handle: EofWatchHandle,
    poll_interval: Duration,
) {
    loop {
        // Enable notification before reading `is_active()` so an `enter()` racing with parking
        // cannot lose its wakeup.
        let notified = handle.0.became_active.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !handle.is_active() {
            notified.await;
            continue;
        }
        match probe.peek_state() {
            PeerState::Closed => {
                if handle.is_active() {
                    return;
                }
            }
            PeerState::Open => {
                tokio::time::sleep(poll_interval).await;
            }
        }
    }
}

#[cfg(unix)]
impl std::os::fd::AsRawFd for PeerProbe {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.0.as_raw_fd()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::io::{Error, Read, Write};
    use std::net::{Shutdown, TcpListener};

    fn socket_pair() -> (std::net::TcpStream, std::net::TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = std::net::TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        server.set_nonblocking(true).unwrap();
        client.set_nonblocking(true).unwrap();
        (server, client)
    }

    #[test]
    fn classify_peek_result_covers_every_error_kind_arm() {
        assert_eq!(classify_peek_result(Ok(0)), PeerState::Closed);
        assert_eq!(classify_peek_result(Ok(1)), PeerState::Open);
        assert_eq!(classify_peek_result(Ok(1024)), PeerState::Open);

        assert_eq!(
            classify_peek_result(Err(Error::from(ErrorKind::WouldBlock))),
            PeerState::Open
        );
        assert_eq!(
            classify_peek_result(Err(Error::from(ErrorKind::Interrupted))),
            PeerState::Open
        );
        assert_eq!(
            classify_peek_result(Err(Error::from(ErrorKind::ConnectionReset))),
            PeerState::Closed
        );
        assert_eq!(
            classify_peek_result(Err(Error::from(ErrorKind::BrokenPipe))),
            PeerState::Closed
        );
        assert_eq!(
            classify_peek_result(Err(Error::from(ErrorKind::NotConnected))),
            PeerState::Closed
        );
        assert_eq!(
            classify_peek_result(Err(Error::from(ErrorKind::Other))),
            PeerState::Open
        );
        assert_eq!(
            classify_peek_result(Err(Error::from(ErrorKind::TimedOut))),
            PeerState::Open
        );
        assert_eq!(
            classify_peek_result(Err(Error::from(ErrorKind::PermissionDenied))),
            PeerState::Open
        );
    }

    #[test]
    fn clamp_eof_watch_ms_enforces_env_bounds() {
        assert_eq!(clamp_eof_watch_ms(0), 0);
        assert_eq!(clamp_eof_watch_ms(1), crate::env::EOF_WATCH_MIN_MS);
        assert_eq!(clamp_eof_watch_ms(49), crate::env::EOF_WATCH_MIN_MS);
        assert_eq!(clamp_eof_watch_ms(50), 50);
        assert_eq!(clamp_eof_watch_ms(250), 250);
        assert_eq!(clamp_eof_watch_ms(500), 500);
        assert_eq!(clamp_eof_watch_ms(501), crate::env::EOF_WATCH_MAX_MS);
        assert_eq!(clamp_eof_watch_ms(u64::MAX), crate::env::EOF_WATCH_MAX_MS);
    }

    #[test]
    fn dup_backoff_is_bounded_capped_rate_limited_and_resets() {
        for attempt in 0..20 {
            for j in [0u8, 64, 128, 255] {
                let ms = compute_dup_backoff_ms(attempt, j);
                assert!(
                    (DUP_BACKOFF_MIN_MS..=DUP_BACKOFF_MAX_MS).contains(&ms),
                    "attempt={attempt} jitter={j} ms={ms}"
                );
            }
        }
        assert_eq!(compute_dup_backoff_ms(0, 0), 5);
        assert_eq!(compute_dup_backoff_ms(0, 255), 5);
        assert_eq!(compute_dup_backoff_ms(1, 0), 5);
        assert_eq!(compute_dup_backoff_ms(1, 255), 10);
        assert_eq!(compute_dup_backoff_ms(2, 0), 10);
        assert_eq!(compute_dup_backoff_ms(2, 255), 20);
        assert_eq!(compute_dup_backoff_ms(3, 0), 20);
        assert_eq!(compute_dup_backoff_ms(3, 255), 40);
        assert_eq!(compute_dup_backoff_ms(4, 0), 25);
        assert_eq!(compute_dup_backoff_ms(4, 255), 50);
        assert_eq!(compute_dup_backoff_ms(u32::MAX, 255), 50);

        let t0 = Instant::now();
        let mut tracker = DupBackoff::new();
        let (b1, log1) = tracker.on_failure_with_jitter(t0, 255);
        assert_eq!(b1, Duration::from_millis(5));
        assert_eq!(log1, Some(1));

        // Within log interval: suppressed, count accumulates, backoff ramps.
        let (b2, log2) = tracker.on_failure_with_jitter(t0 + Duration::from_secs(1), 255);
        assert_eq!(b2, Duration::from_millis(10));
        assert_eq!(log2, None);

        let (b3, log3) = tracker.on_failure_with_jitter(t0 + Duration::from_secs(2), 255);
        assert_eq!(b3, Duration::from_millis(20));
        assert_eq!(log3, None);

        // After log interval: emits accumulated count (2 suppressed + this one = 3).
        let (b4, log4) = tracker.on_failure_with_jitter(t0 + DUP_LOG_INTERVAL, 255);
        assert_eq!(b4, Duration::from_millis(40));
        assert_eq!(log4, Some(3));

        // Success resets consecutive failure backoff floor back to attempt 0.
        tracker.on_success();
        let (b5, log5) =
            tracker.on_failure_with_jitter(t0 + DUP_LOG_INTERVAL + Duration::from_secs(1), 255);
        assert_eq!(b5, Duration::from_millis(5));
        assert_eq!(log5, None);
    }

    #[test]
    fn probe_reports_open_for_would_block_and_preserves_unread_bytes() {
        let (mut server, mut client) = socket_pair();
        assert_eq!(probe_peer_closed(&server), PeerState::Open);

        client.write_all(b"Z").unwrap();
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(probe_peer_closed(&server), PeerState::Open);
        // The unread byte must NOT have been consumed by peek.
        let mut buf = [0u8; 4];
        let n = server.read(&mut buf).unwrap();
        assert_eq!(buf.get(..n), Some(b"Z".as_slice()));

        // Still open after consuming the byte while peer has not closed.
        assert_eq!(probe_peer_closed(&server), PeerState::Open);

        // Peer sends FIN -> Closed.
        client.shutdown(Shutdown::Both).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        loop {
            if probe_peer_closed(&server) == PeerState::Closed {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "FIN not observed");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn probe_reports_closed_on_rst_from_unread_client_buffer() {
        let (mut server, client) = socket_pair();
        // Put unread bytes into client recv buffer; closing without reading sends a TCP RST.
        server.write_all(b"unread").unwrap();
        std::thread::sleep(Duration::from_millis(10));
        drop(client);
        // Wait for the loopback RST packet to arrive, then assert the VERY FIRST peek reports
        // Closed (Linux clears sk_err on the first recv, so a loop would hide ignoring ECONNRESET
        // by seeing Ok(0) on poll #2).
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(probe_peer_closed(&server), PeerState::Closed);
    }

    #[tokio::test]
    async fn watcher_stays_parked_when_idle_and_fires_when_active_peer_closes() {
        let (server, client) = socket_pair();
        let handle = EofWatchHandle::new();
        let watch_handle = handle.clone();
        let probe = PeerProbe::from_std(server);

        let mut watcher = tokio::spawn(watch_peer_eof(
            probe,
            watch_handle,
            Duration::from_millis(50),
        ));

        // Idle connection: peer closes while no Class::Model request is active -> watcher must
        // stay parked (does not cancel idle keep-alive/non-model connections).
        client.shutdown(Shutdown::Both).unwrap();
        let idle_res = tokio::time::timeout(Duration::from_millis(150), &mut watcher).await;
        assert!(idle_res.is_err(), "watcher must not fire while idle");

        // Enter and immediately drop before polling: remains parked if active dropped cleanly.
        {
            let _g = handle.enter();
        }
        let clean_res = tokio::time::timeout(Duration::from_millis(100), &mut watcher).await;
        assert!(
            clean_res.is_err(),
            "watcher must not fire after active guard already dropped"
        );

        // Now hold guard active: watcher wakes and detects peer close promptly.
        let _active = handle.enter();
        tokio::time::timeout(Duration::from_millis(500), watcher)
            .await
            .expect("watcher must detect peer close while active")
            .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watcher_detects_fin_behind_large_unread_buffer_without_consuming_bytes() {
        let (mut server, mut client) = socket_pair();
        // Write 64 KiB of unread bytes (well above hyper's 8 KiB read_buf) and stay open first.
        let payload = vec![b'P'; 64 * 1024];
        client.write_all(&payload).unwrap();
        client.flush().unwrap();

        let handle = EofWatchHandle::new();
        let _active = handle.enter();
        let probe = PeerProbe::from_std(server.try_clone().unwrap());
        let mut watcher = tokio::spawn(watch_peer_eof(
            probe,
            handle.clone(),
            Duration::from_millis(500),
        ));

        // Peer still open: watcher must NOT fire even with 64 KiB unread.
        let still_open = tokio::time::timeout(Duration::from_millis(120), &mut watcher).await;
        assert!(
            still_open.is_err(),
            "watcher must stay open while peer has not sent FIN"
        );

        // Now peer sends FIN behind the 64 KiB unread buffer -> EPOLLRDHUP must fire promptly
        // (well before the 500 ms fallback tick).
        client.shutdown(Shutdown::Write).unwrap();
        tokio::time::timeout(Duration::from_millis(250), watcher)
            .await
            .expect("watcher must detect FIN queued behind 64 KiB unread bytes")
            .unwrap();

        // Every single byte must remain unconsumed in the kernel receive queue.
        let mut drained = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match server.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => drained.extend_from_slice(buf.get(..n).unwrap()),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => {
                    unreachable!("unexpected read error: {e}");
                }
            }
        }
        assert_eq!(drained.len(), payload.len());
        assert!(drained.iter().all(|&b| b == b'P'));
    }
}
