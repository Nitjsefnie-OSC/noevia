//! Whether Node is provably absent: the runtime proof the Node-only acknowledgements and the front-only
//! embedding owner need before they act without Node (chat executor slice 2, sbstndalton/noevia#3259).
//!
//! Node answers on one loopback address (`config.upstream`). "Absent" is a claim that nothing can still act
//! for Node, so it is deliberately hard to reach:
//! - a Node PROCESS anywhere in this pid namespace (the web container: the supervisor starts Node beside this
//!   front) means Node is there, whatever address it listens on and whether it listens yet: never absent
//!   (sbstndalton/noevia#3274). A process table that cannot be read proves nothing. Only with no Node process
//!   does the address count;
//! - a connection that is ACCEPTED means Node (or something) is there: never absent;
//! - a connection that is REFUSED means no listener. The first refusal only starts a clock: a Node that is
//!   shutting down closes its listener first and may still finish a write it already had in flight (a grant
//!   redeemed up to [`SETTLE`] earlier is still honoured by its own 2 s dispatch window), so absence is
//!   proven only once the refusals have lasted [`SETTLE`] with no accepted connection in between;
//! - a timeout, a reset, an unreachable network or any other error proves nothing: not absent, and the clock
//!   is cleared.
//!
//! Refusals must be CONSECUTIVE. A background sampler (started on first use, one look every [`POLL`]) keeps the
//! clock, so a run of refusals is continuous by construction; a gap of more than [`GAP`] between two refusals
//! (a stalled sampler, a Node that listened in between) starts the run over, an accepted connect or any other
//! outcome clears it, and a reading whose latest look is older than [`GAP`] proves nothing. A stale first
//! refusal followed by one fresh refusal is therefore never "absent".
//!
//! The probe is a bare TCP connect that is closed at once (no bytes sent). It never logs. A caller that cannot
//! wait (a user's revoke) treats "not yet proven" as "Node may be there" and fails as it always did, so the
//! user's retry succeeds (the first call only starts the sampler); [`NodePresence::confirm_absent`] waits for
//! a caller that can (a worker's start).
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::time::Instant;

/// sbstndalton/noevia#3332 (strict `^1$`, off by default): start the Node-absence sampler eagerly at
/// server startup so the settle clock finishes before the first revoke, and attach `Retry-After: 3`
/// on pending-revocation 503 responses while absence is not yet proven. Inert unless
/// `NOEVIA_RUST_APPROVAL_REVOKE` or `NOEVIA_RUST_EMBEDDING_OWNER` reads the proof (#3346).
pub const EAGER_SWITCH: &str = "NOEVIA_RUST_NODE_PRESENCE_EAGER";
/// Printed once at startup when [`EAGER_SWITCH`] is on (no secrets).
pub const EAGER_STARTUP_LOG: &str = "noevia-server: Node-absence sampler starts eagerly at boot and pending revocations send Retry-After: 3 (NOEVIA_RUST_NODE_PRESENCE_EAGER=1)";
/// Retry-After seconds sent on a pending-revocation 503 under [`EAGER_SWITCH`] (ceil of [`SETTLE`]).
pub const RETRY_AFTER_SECS: &str = "3";

/// A strict `^1$` switch (the slice 2 switches): unset, empty or `0` is off, exactly `1` is on, anything else
/// refuses the start without echoing the value.
pub fn parse_strict(name: &str, raw: Option<&str>) -> Result<bool, String> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{name} must be unset, 0 or 1")),
    }
}

/// Where the process table is read (Linux `/proc`, this pid namespace).
pub const PROC: &str = "/proc";

/// The executable names a Node process runs under.
const NODE_NAMES: [&str; 2] = ["node", "nodejs"];

fn is_node_name(path_or_name: &str) -> bool {
    let base = path_or_name.rsplit('/').next().unwrap_or(path_or_name);
    NODE_NAMES.contains(&base)
}

/// Whether the process table under `root` lists a Node process: by its name (`comm`), the program it was
/// started as (`cmdline`'s first word) or its executable (`exe`, where it may be read). `None` when the table
/// cannot be read, or one entry fails for any reason but the process having ended: nothing is proven then.
fn node_process(root: &Path) -> Option<bool> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries {
        let entry = entry.ok()?;
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let dir = entry.path();
        let comm = match std::fs::read_to_string(dir.join("comm")) {
            Ok(c) => c,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        if is_node_name(comm.trim_end_matches('\n')) {
            return Some(true);
        }
        let cmdline = match std::fs::read(dir.join("cmdline")) {
            Ok(c) => c,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let argv0 = cmdline.split(|b| *b == 0).next().unwrap_or_default();
        if is_node_name(&String::from_utf8_lossy(argv0)) {
            return Some(true);
        }
        // Another user's executable link is not readable; the name and the command line already spoke.
        if let Ok(exe) = std::fs::read_link(dir.join("exe")) {
            if exe.to_str().is_some_and(is_node_name) {
                return Some(true);
            }
        }
    }
    Some(false)
}

/// How long refusals must have lasted before Node counts as absent: past the 2 s grant dispatch window
/// (rust-approval-registry.cjs DISPATCH_WINDOW_MS) and the turn-fence trust window, plus a margin.
pub const SETTLE: Duration = Duration::from_millis(2_500);
/// One connect attempt; a loopback refusal is immediate, so anything slower is "no answer".
pub const CONNECT: Duration = Duration::from_millis(250);
/// How often [`NodePresence::confirm_absent`] asks again.
const POLL: Duration = Duration::from_millis(250);

/// Refusals further apart than this are not "continuous": the sampler looks every [`POLL`] and a look takes at
/// most [`CONNECT`], so a longer silence between two refusals means Node may have been up in between (or the
/// sampler stalled), and the settle clock starts afresh. A reading older than this proves nothing either.
const GAP: Duration = Duration::from_millis(750);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    /// Node's listener accepted a connection.
    Present,
    /// Nothing listens (refused).
    Refused,
    /// No answer in time or another error: nothing is proven either way.
    Unknown,
}

#[derive(Debug, Default)]
struct Clock {
    /// What the latest look saw (`None`: nothing looked yet).
    last_look: Option<Look>,
    /// When the current run of consecutive refusals began.
    since: Option<Instant>,
    /// The latest refusal of that run.
    last: Option<Instant>,
}

#[derive(Debug)]
struct Shared {
    addr: String,
    /// The process table (`/proc`; a fake one in tests).
    procs: PathBuf,
    settle: Duration,
    clock: Mutex<Clock>,
}

impl Shared {
    /// One look at the process table and, when it lists no Node, one connect attempt; recorded in the clock.
    async fn look(&self) {
        let process = node_process(&self.procs);
        let seen = match process {
            Some(false) => Some(
                tokio::time::timeout(
                    CONNECT,
                    crate::egress::tcp_connect_host_port_checked(&self.addr),
                )
                .await,
            ),
            _ => None,
        };
        let Ok(mut clock) = self.clock.lock() else {
            return;
        };
        let Some(seen) = seen else {
            // A Node process (present), or a table that could not be read (proves nothing).
            *clock = Clock {
                last_look: Some(if process == Some(true) {
                    Look::Present
                } else {
                    Look::Unknown
                }),
                ..Clock::default()
            };
            return;
        };
        match seen {
            // Accepted: Node is there.
            Ok(Ok(_)) => {
                *clock = Clock {
                    last_look: Some(Look::Present),
                    ..Clock::default()
                };
            }
            Ok(Err(e)) if e.kind() == ErrorKind::ConnectionRefused => {
                let now = Instant::now();
                // Only CONSECUTIVE refusals count: a long silence since the last one starts the run over.
                let stale = clock.last.is_none_or(|last| now.duration_since(last) > GAP);
                if stale || clock.since.is_none() {
                    clock.since = Some(now);
                }
                clock.last = Some(now);
                clock.last_look = Some(Look::Refused);
            }
            // No answer in time or any other error: nothing is proven.
            _ => {
                *clock = Clock {
                    last_look: Some(Look::Unknown),
                    ..Clock::default()
                };
            }
        }
    }

    /// Whether the refusals seen so far were continuous (no look more than [`GAP`] apart), the latest one is
    /// fresh, and they have lasted the settle time.
    fn is_absent(&self, clock: &Clock) -> bool {
        let now = Instant::now();
        match (clock.last_look, clock.since, clock.last) {
            (Some(Look::Refused), Some(since), Some(last)) => {
                now.duration_since(last) <= GAP && last.duration_since(since) >= self.settle
            }
            _ => false,
        }
    }

    fn absent_now(&self) -> bool {
        let Ok(clock) = self.clock.lock() else {
            return false;
        };
        self.is_absent(&clock)
    }

    /// Not proven absent, and the latest look did not see Node answering.
    fn absence_unproven(&self) -> bool {
        let Ok(clock) = self.clock.lock() else {
            return false;
        };
        !self.is_absent(&clock) && clock.last_look != Some(Look::Present)
    }

    /// `Some(false)` when Node answered (or the look proved nothing): waiting for refusals is pointless.
    fn refusing(&self) -> Option<bool> {
        let clock = self.clock.lock().ok()?;
        clock.last_look.map(|l| l == Look::Refused)
    }
}

#[derive(Debug)]
pub struct NodePresence {
    shared: std::sync::Arc<Shared>,
    /// Whether a background sampler keeps the clock (the real wiring); tests of the clock itself drive it by hand.
    auto: bool,
    started: std::sync::atomic::AtomicBool,
}

impl NodePresence {
    /// `authority`: `host:port` of Node's listener (`config.upstream.authority()`). The process table is
    /// [`PROC`].
    pub fn new(authority: &str) -> Self {
        Self::with_settle(authority, SETTLE, Path::new(PROC))
    }

    /// `procs`: the process table to read (tests give an empty or fake one, so that the build host's own
    /// processes do not count).
    #[doc(hidden)]
    pub fn with_settle(authority: &str, settle: Duration, procs: &Path) -> Self {
        Self::build(authority, settle, procs, true)
    }

    /// No sampler: the caller drives looks with [`NodePresence::sample_once`] (tests of the clock).
    #[doc(hidden)]
    pub fn manual(authority: &str, settle: Duration, procs: &Path) -> Self {
        Self::build(authority, settle, procs, false)
    }

    fn build(authority: &str, settle: Duration, procs: &Path, auto: bool) -> Self {
        Self {
            shared: std::sync::Arc::new(Shared {
                addr: authority.to_owned(),
                procs: procs.to_owned(),
                settle,
                clock: Mutex::new(Clock::default()),
            }),
            auto,
            started: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// The `host:port` this looks at.
    #[doc(hidden)]
    pub fn authority(&self) -> &str {
        &self.shared.addr
    }

    /// One look at the listener (no sampler involved).
    #[doc(hidden)]
    pub async fn sample_once(&self) {
        self.shared.look().await;
    }

    /// The reading from the looks so far, without looking.
    #[doc(hidden)]
    pub fn reading(&self) -> bool {
        self.shared.absent_now()
    }

    /// Starts the one background sampler on first use (inside a runtime): it looks every [`POLL`] for as long
    /// as this value lives, so the refusals it counts are consecutive by construction, and nobody has to wait
    /// for the settle time inside a request.
    fn ensure_sampler(&self) {
        if !self.auto || self.started.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let weak = std::sync::Arc::downgrade(&self.shared);
        tokio::spawn(async move {
            loop {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                shared.look().await;
                drop(shared);
                tokio::time::sleep(POLL).await;
            }
        });
    }

    /// Whether absence is still unproven but may yet be proven: not proven absent, and the latest look did not
    /// see Node answering (nothing looked yet, a refusal run still settling, or a look that proved nothing).
    /// `false` once Node answered: a pending revocation then waits on Node itself, not on the settle clock, so a
    /// `Retry-After` would promise a retry that is no likelier to succeed (sbstndalton/noevia#3346).
    pub fn absence_unproven(&self) -> bool {
        self.shared.absence_unproven()
    }

    /// Starts the background sampler eagerly (inside a Tokio runtime). Idempotent: safe to call at boot
    /// (sbstndalton/noevia#3332) and again on later [`NodePresence::proven_absent`] / [`NodePresence::confirm_absent`]
    /// calls. Does not weaken [`SETTLE`] or [`GAP`]: a listening Node still resets the clock to present.
    pub fn start(&self) {
        self.ensure_sampler();
    }

    /// `true` only when the listener has been refusing, look after look with no gap, for the whole settle time.
    /// Never waits: unless [`NodePresence::start`] already warmed the sampler, the first call only starts it
    /// (the first refusal starts the clock), so a caller that cannot wait (a user's revoke) fails "pending"
    /// and its retry succeeds.
    pub async fn proven_absent(&self) -> bool {
        self.ensure_sampler();
        self.shared.absent_now()
    }

    /// [`NodePresence::confirm_absent`], then one more look of its own, taken right now (sbstndalton/noevia#3275).
    /// The sampler's reading may be up to [`GAP`] old, so a Node that started listening since its latest look would
    /// still read as absent; a work proof (the embedding owner's, before every batch and every publication) must
    /// not act on that. A loopback refusal is immediate, so this costs one connect; an accepted connect clears the
    /// clock for every reader at once.
    pub async fn confirm_absent_now(&self, wait: Duration) -> bool {
        if !self.confirm_absent(wait).await {
            return false;
        }
        self.shared.look().await;
        self.shared.absent_now()
    }

    /// Waits up to `wait` for [`NodePresence::proven_absent`]; gives up at once when Node answers (or a look
    /// proved nothing): only refusals are worth waiting on.
    pub async fn confirm_absent(&self, wait: Duration) -> bool {
        self.ensure_sampler();
        let end = Instant::now() + wait;
        loop {
            if self.shared.absent_now() {
                return true;
            }
            if self.shared.refusing() == Some(false) || Instant::now() >= end {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Real sockets, real (short) time: a paused clock would fire the connect timeout before the loopback
    /// handshake is polled.
    const FAST: Duration = Duration::from_millis(300);

    /// An empty process table: no Node process, so only the address speaks (the clock tests).
    fn no_procs() -> PathBuf {
        let d = std::env::temp_dir().join(format!("qa-node-presence-procs-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A fake process table with one process: its `comm` and `cmdline`.
    fn procs_with(tag: &str, comm: &str, cmdline: &[u8]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("qa-node-presence-{tag}-{}", std::process::id()));
        let p = d.join("4242");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("comm"), comm).unwrap();
        std::fs::write(p.join("cmdline"), cmdline).unwrap();
        std::fs::create_dir_all(d.join("self")).unwrap();
        d
    }

    /// A loopback port held for the whole test (sbstndalton/noevia-rs#872): bound with `SO_REUSEADDR` but never
    /// listening, so a connect to it is refused, no ephemeral bind elsewhere (a parallel test, another process)
    /// is handed it, and the test itself can listen on it, and stop, as often as it likes. A port that was
    /// bound and closed again was free for anyone: a parallel test's listener took it, and "refused" accepted.
    struct Port {
        _held: tokio::net::TcpSocket,
        addr: String,
    }

    impl Port {
        fn new() -> Self {
            let held = tokio::net::TcpSocket::new_v4().unwrap();
            held.set_reuseaddr(true).unwrap();
            held.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            let addr = held.local_addr().unwrap().to_string();
            Self { _held: held, addr }
        }

        /// Node listening on this port, until the returned value is dropped.
        async fn listen(&self) -> Listening {
            Listening(Some(
                tokio::net::TcpListener::bind(&self.addr).await.unwrap(),
            ))
        }
    }

    /// Node's listener. Dropping it stops listening with `shutdown`, not with `close` alone
    /// (sbstndalton/noevia-rs#872): a parallel test that spawns a process (the real `node` process test below)
    /// forks this whole test process, and until the child's exec its copy of every descriptor keeps a merely
    /// closed listener open, still accepting and still holding the port. `shutdown` acts on the socket itself,
    /// so every copy stops listening at once.
    struct Listening(Option<tokio::net::TcpListener>);

    impl Drop for Listening {
        fn drop(&mut self) {
            if let Some(Ok(listener)) = self.0.take().map(|l| l.into_std()) {
                let socket = std::net::TcpStream::from(std::os::fd::OwnedFd::from(listener));
                let _ = socket.shutdown(std::net::Shutdown::Both);
            }
        }
    }

    #[test]
    fn the_switches_are_strict() {
        for off in [None, Some(""), Some("0")] {
            assert_eq!(parse_strict("X", off), Ok(false));
        }
        assert_eq!(parse_strict("X", Some("1")), Ok(true));
        for bad in ["true", "on", "2", " 1", "1 ", "01", "secret-val"] {
            let e = parse_strict("X", Some(bad)).unwrap_err();
            assert!(e.contains('X') && !e.contains("secret-val"), "{e}");
        }
    }

    /// A manual clock: looks are taken by hand, so "consecutive" is exact.
    fn manual(settle: Duration) -> (Port, NodePresence) {
        let port = Port::new();
        let p = NodePresence::manual(&port.addr, settle, &no_procs());
        (port, p)
    }

    #[tokio::test]
    async fn refusals_prove_absence_only_after_the_settle_time() {
        let (_port, p) = manual(FAST);
        p.sample_once().await; // the first refusal starts the clock
        assert!(!p.reading());
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            p.sample_once().await;
        }
        assert!(p.reading(), "refusals every 100 ms for 400 ms");
    }

    /// The stale-timer case: one refusal, a long gap (Node was up, or nothing looked), then a refusal. That is NOT
    /// a settle time of continuous refusals.
    #[tokio::test]
    async fn a_stale_refusal_does_not_count_towards_the_settle_time() {
        let (_port, p) = manual(FAST);
        p.sample_once().await;
        tokio::time::sleep(FAST + GAP + Duration::from_millis(100)).await;
        p.sample_once().await;
        assert!(
            !p.reading(),
            "a stale first refusal plus one fresh one is not absent"
        );
        // The run began again at the fresh refusal and has to last the settle time from there.
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            p.sample_once().await;
        }
        assert!(p.reading());
    }

    /// A reading is only as good as its latest look: when nothing has looked for longer than the gap, absence is
    /// not claimed (a stalled sampler is never proof).
    #[tokio::test]
    async fn an_old_reading_proves_nothing() {
        let (_port, p) = manual(Duration::ZERO);
        p.sample_once().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        p.sample_once().await;
        assert!(p.reading());
        tokio::time::sleep(GAP + Duration::from_millis(100)).await;
        assert!(!p.reading());
    }

    /// Node restarts (listens, then goes away again) while looks are sparse: the first outage's clock must not
    /// carry over into the second.
    #[tokio::test]
    async fn a_node_restart_does_not_carry_the_absence_clock_over() {
        let port = Port::new();
        let l = port.listen().await;
        let p = NodePresence::manual(&port.addr, FAST, &no_procs());
        drop(l);
        p.sample_once().await; // first outage: clock starts
                               // Node is back on the same port for a while (nobody looks), then goes away again.
        let l = port.listen().await;
        tokio::time::sleep(FAST + GAP).await;
        drop(l);
        p.sample_once().await;
        assert!(!p.reading(), "the second outage starts its own clock");
        // An accepted connect in between clears the run as well, however soon it is followed by refusals.
        let l = port.listen().await;
        p.sample_once().await;
        drop(l);
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            p.sample_once().await;
        }
        assert!(
            p.reading(),
            "refusals only after the accept: the clock ran from there"
        );
        let l = port.listen().await;
        p.sample_once().await;
        assert!(!p.reading(), "accepted: present at once");
        drop(l);
    }

    /// The real wiring: the sampler counts the refusals, nobody waits inside a request, and a Node that answers
    /// is never absent.
    #[tokio::test]
    async fn the_sampler_proves_absence_without_a_caller_waiting() {
        let port = Port::new();
        let p = NodePresence::with_settle(&port.addr, FAST, &no_procs());
        // The first ask only starts the sampler: nothing proven, and it does not wait.
        let began = std::time::Instant::now();
        assert!(!p.proven_absent().await);
        assert!(began.elapsed() < Duration::from_millis(100));
        tokio::time::sleep(FAST + Duration::from_millis(400)).await;
        assert!(
            p.proven_absent().await,
            "a later ask (the user's retry) is proven"
        );
    }

    #[tokio::test]
    async fn an_accepted_connection_is_never_absent_and_resets_the_clock() {
        let port = Port::new();
        let l = port.listen().await;
        let p = NodePresence::with_settle(&port.addr, FAST, &no_procs());
        assert!(!p.proven_absent().await);
        assert!(!p.confirm_absent(Duration::from_secs(2)).await);
        drop(l);
        // (A confirm that starts before the sampler's next look still sees the old "answering" reading.)
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(p.confirm_absent(Duration::from_secs(3)).await);
        // It comes back on the same port: present, and the next outage starts the clock afresh.
        let l = port.listen().await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!p.proven_absent().await);
        drop(l);
        tokio::time::sleep(Duration::from_millis(400)).await;
        let began = std::time::Instant::now();
        assert!(p.confirm_absent(Duration::from_secs(3)).await);
        assert!(
            p.reading(),
            "a new outage is proven again after its own settle time: {:?}",
            began.elapsed()
        );
    }

    /// The embedding takeover waits with `confirm_absent`: a Node that comes back while it waits ends the proof
    /// (never absent).
    #[tokio::test]
    async fn a_node_coming_back_during_the_wait_ends_the_proof() {
        let port = std::sync::Arc::new(Port::new());
        let p = NodePresence::with_settle(&port.addr, Duration::from_millis(1_200), &no_procs());
        let back = std::sync::Arc::clone(&port);
        let node = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            back.listen().await
        });
        assert!(
            !p.confirm_absent(Duration::from_secs(3)).await,
            "Node came back before the settle time"
        );
        drop(node.await.unwrap());
    }

    /// `confirm_absent` does not wait out its budget on a Node that answers.
    #[tokio::test]
    async fn confirm_absent_returns_at_once_when_node_answers() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let p = NodePresence::with_settle(&l.local_addr().unwrap().to_string(), FAST, &no_procs());
        let began = std::time::Instant::now();
        assert!(!p.confirm_absent(Duration::from_secs(5)).await);
        assert!(began.elapsed() < Duration::from_millis(1_000));
    }

    #[tokio::test]
    async fn a_malformed_address_proves_nothing() {
        let p = NodePresence::with_settle("not an address", Duration::ZERO, &no_procs());
        for _ in 0..3 {
            assert!(!p.proven_absent().await);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!p.confirm_absent(Duration::from_millis(500)).await);
    }

    #[tokio::test]
    async fn confirm_absent_waits_out_the_settle_time_within_its_budget() {
        let port = Port::new();
        let p = NodePresence::with_settle(&port.addr, FAST, &no_procs());
        assert!(p.confirm_absent(Duration::from_secs(3)).await);
        let other = Port::new();
        let q = NodePresence::with_settle(&other.addr, Duration::from_secs(30), &no_procs());
        assert!(!q.confirm_absent(Duration::from_millis(600)).await);
    }

    #[tokio::test]
    async fn eager_start_proves_absence_before_first_check() {
        // Without start(), the first proven_absent() only starts the sampler and returns false even after waiting.
        let (lp, ep) = (Port::new(), Port::new());
        let lazy = NodePresence::with_settle(&lp.addr, FAST, &no_procs());
        tokio::time::sleep(FAST + Duration::from_millis(350)).await;
        assert!(
            !lazy.proven_absent().await,
            "lazy sampler must not be absent on first check"
        );

        // With start(), the sampler runs from boot so the very first proven_absent() after SETTLE is true.
        let eager = NodePresence::with_settle(&ep.addr, FAST, &no_procs());
        eager.start();
        eager.start(); // idempotent
        assert!(
            !eager.proven_absent().await,
            "settle window must still hold before SETTLE elapses"
        );
        tokio::time::sleep(FAST + Duration::from_millis(350)).await;
        assert!(
            eager.proven_absent().await,
            "first check after SETTLE must be absent when eagerly started"
        );
    }

    /// #3346: `absence_unproven` (the Retry-After decision) holds only while absence may still be proven.
    #[tokio::test]
    async fn absence_is_unproven_only_until_proven_or_node_answers() {
        let port = Port::new();
        let l = port.listen().await;
        let p = NodePresence::manual(&port.addr, FAST, &no_procs());
        assert!(p.absence_unproven(), "nothing looked yet");
        p.sample_once().await;
        assert!(!p.absence_unproven(), "Node answered: not pending absence");
        drop(l);
        p.sample_once().await;
        assert!(p.absence_unproven(), "refusals are still settling");
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            p.sample_once().await;
        }
        assert!(p.reading());
        assert!(!p.absence_unproven(), "proven absent: nothing pending");
        let q = NodePresence::manual("not an address", FAST, &no_procs());
        q.sample_once().await;
        assert!(
            q.absence_unproven(),
            "a look that proved nothing leaves it unproven"
        );
    }

    /// #3275: a Node that started listening after the latest look still reads absent from the cached clock;
    /// the work proof's own look sees it, and from then on nobody reads it as absent.
    #[tokio::test]
    async fn a_fresh_look_sees_a_node_that_came_back_since_the_latest_sample() {
        let port = Port::new();
        let p = NodePresence::manual(&port.addr, FAST, &no_procs());
        p.sample_once().await;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            p.sample_once().await;
        }
        assert!(
            p.confirm_absent_now(Duration::ZERO).await,
            "still refused: proven"
        );
        let node = port.listen().await;
        assert!(p.reading(), "the cached reading has not seen Node yet");
        assert!(
            !p.confirm_absent_now(Duration::ZERO).await,
            "the fresh look sees the listener"
        );
        assert!(!p.reading(), "and clears the clock for every reader");
        drop(node);
    }

    #[tokio::test]
    async fn eager_start_never_marks_listening_node_absent() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let eager = NodePresence::with_settle(&addr, FAST, &no_procs());
        eager.start();
        tokio::time::sleep(FAST + Duration::from_millis(350)).await;
        assert!(
            !eager.proven_absent().await,
            "a listening Node must never be marked absent"
        );
    }

    /// sbstndalton/noevia#3274: Node bound to another address or port, or not listening yet, still runs as a
    /// process in this pid namespace: never absent, however long the configured address refuses. A real child
    /// process named `node` (a shell script of that name: the kernel names a script's process after the
    /// script), read from the real process table.
    #[tokio::test]
    async fn a_node_process_that_does_not_listen_at_the_address_is_never_absent() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("qa-node-presence-bin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let node = dir.join("node");
        std::fs::write(&node, "#!/bin/sh\nsleep 20\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut child = std::process::Command::new(&node).spawn().unwrap();
        // Wait until the kernel lists it under that name (the exec has happened).
        let comm = format!("/proc/{}/comm", child.id());
        for _ in 0..50 {
            if std::fs::read_to_string(&comm).is_ok_and(|c| c.trim_end() == "node") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(std::fs::read_to_string(&comm).unwrap().trim_end(), "node");
        let port = Port::new();
        let p = NodePresence::new(&port.addr);
        let absent = p.confirm_absent(SETTLE + Duration::from_secs(1)).await;
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&node);
        assert!(!absent, "a running Node process is never absent");
    }

    /// The process table decides before the address: a Node listed by name or by the program it was started
    /// as is present; with none listed, refusals prove absence as before; an unreadable table proves nothing.
    #[tokio::test]
    async fn the_process_table_decides_before_the_address() {
        let held = Port::new();
        let port = &held.addr;
        for (tag, comm, cmdline) in [
            ("comm", "node\n", b"node\0server/index.cjs\0".as_slice()),
            (
                "argv0",
                "noevia-core\n",
                b"/usr/local/bin/node\0server/index.cjs\0".as_slice(),
            ),
            ("nodejs", "nodejs\n", b"nodejs\0".as_slice()),
        ] {
            let p = NodePresence::manual(port, Duration::ZERO, &procs_with(tag, comm, cmdline));
            for _ in 0..3 {
                p.sample_once().await;
            }
            assert!(!p.reading(), "{tag}: a Node process is present");
            assert!(!p.absence_unproven(), "{tag}: present, not pending");
        }
        let other = procs_with("other", "sleep\n", b"/usr/bin/sleep\x0030\0");
        let p = NodePresence::manual(port, Duration::ZERO, &other);
        p.sample_once().await;
        p.sample_once().await;
        assert!(
            p.reading(),
            "no Node process and a refusing address: absent"
        );
        let gone =
            std::env::temp_dir().join(format!("qa-node-presence-none-{}", std::process::id()));
        let p = NodePresence::manual(port, Duration::ZERO, &gone);
        for _ in 0..3 {
            p.sample_once().await;
        }
        assert!(!p.reading(), "an unreadable process table proves nothing");
        assert!(p.absence_unproven());
    }
}
