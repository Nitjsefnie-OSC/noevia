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
//!   a cloned non-blocking `std::net::TcpStream` (`F_DUPFD_CLOEXEC`) and `TcpStream::peek`, which
//!   issues non-blocking `recv(MSG_PEEK)` without consuming request bytes and without touching
//!   tokio's edge-triggered epoll registration on hyper's own `TcpStream`.
//! - Lifecycle: the watcher future runs inside `tokio::select!` in the connection task itself —
//!   never as a detached spawned task — so both the watcher and the cloned fd are dropped
//!   synchronously when the connection completes or cancels.
//! - Active-only polling: idle keep-alive connections and non-model routes hold `active == 0`, so
//!   the watcher stays parked on a `Notify` with zero timer wakeups and zero syscalls.
//! - Half-close semantics: matches hyper's default (`allow_half_close = false`), where peer FIN
//!   (`peek == Ok(0)`) after the full request body means the client is gone.
//! - Resource note: when enabled, each accepted connection uses +1 file descriptor for the cloned
//!   probe handle while the connection is open.

use std::io::ErrorKind;
use std::net::TcpStream as StdTcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerState {
    Open,
    Closed,
}

/// Owned duplicate of the accepted client socket used exclusively for non-blocking `MSG_PEEK`
/// checks. Held directly by `watch_peer_eof` inside the connection task so it closes synchronously
/// with the connection.
pub(crate) struct PeerProbe(StdTcpStream);

impl PeerProbe {
    #[cfg(test)]
    pub(crate) fn from_std(stream: StdTcpStream) -> Self {
        Self(stream)
    }

    pub(crate) fn peek_state(&self) -> PeerState {
        probe_peer_closed(&self.0)
    }
}

/// Splits an accepted `tokio::net::TcpStream` into the original stream for hyper plus an
/// independent non-blocking `PeerProbe` sharing the underlying socket description via
/// `std::net::TcpStream::try_clone`.
pub(crate) fn split_peer_probe(stream: TcpStream) -> std::io::Result<(TcpStream, PeerProbe)> {
    let std_stream = stream.into_std()?;
    let probe = std_stream.try_clone()?;
    probe.set_nonblocking(true)?;
    let tokio_stream = TcpStream::from_std(std_stream)?;
    Ok((tokio_stream, PeerProbe(probe)))
}

/// Non-destructively checks whether the peer has closed (FIN) or reset (RST/EPIPE) the socket.
/// Never consumes bytes from the kernel receive queue.
pub(crate) fn probe_peer_closed(stream: &StdTcpStream) -> PeerState {
    let mut byte = [0u8; 1];
    match stream.peek(&mut byte) {
        // Peer sent FIN (SHUT_RDWR, SHUT_WR, or close()). Matches hyper's allow_half_close=false.
        Ok(0) => PeerState::Closed,
        // Unread bytes still in the kernel receive queue (e.g. pipelined request bytes not yet
        // moved into hyper's buffer). Never consume them and never treat them as disconnect.
        Ok(_) => PeerState::Open,
        // Healthy idle or in-flight connection: nothing pending yet.
        Err(ref err) if err.kind() == ErrorKind::WouldBlock => PeerState::Open,
        // Signal interruption: retry on the next poll tick.
        Err(ref err) if err.kind() == ErrorKind::Interrupted => PeerState::Open,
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

struct EofWatchState {
    active: AtomicUsize,
    became_active: Notify,
}

/// Per-connection handle stored in HTTP request extensions so `Class::Model` requests can opt in
/// to peer EOF/RST watching while active (queue wait, header wait, 400 retry, and streaming body).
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

    fn is_active(&self) -> bool {
        self.0.active.load(Ordering::SeqCst) > 0
    }
}

/// RAII guard keeping the per-connection EOF watcher active until the `Class::Model` request
/// finishes or is dropped (held across `WaitGuard`, `InflightGuard`, retries, and `GuardedBody`).
pub(crate) struct EofWatchGuard(Arc<EofWatchState>);

impl Drop for EofWatchGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Resolves once the peer closes/resets while a `Class::Model` request is active on this
/// connection. Parks on `Notify` with zero timer wakeups whenever `active == 0`.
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
                // Re-check after the syscall so a request completing normally right as the peer
                // closed does not spuriously cancel the connection.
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener};

    fn socket_pair() -> (StdTcpStream, StdTcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = StdTcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        server.set_nonblocking(true).unwrap();
        client.set_nonblocking(true).unwrap();
        (server, client)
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
}
