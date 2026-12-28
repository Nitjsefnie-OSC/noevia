//! sbstndalton/noevia#2115, #2117: the inference gate.
//!
//! The gate is the only published entry to the chat engine router. Web, Diary and every other
//! client of the router reach it through the gate, which forwards each request unchanged but first
//! asks the admission scheduler (`inference-admission`) whether a request that may load or run on a
//! model can go now, must wait, or is refused. It counts every forwarded generation until its
//! response body ends, so it knows exactly what is in flight; it unloads only an idle model, and
//! only while another model waits; and it is the only process that asks the router to unload.
//!
//! Clients that make several requests for one chat turn take a lease first
//! (`POST /gate/v1/leases`, an event stream that reports the queue position until the lease is
//! granted) and send it in `X-Noevia-Lease` on every request of the turn; the lease keeps their
//! model from being switched away between requests. Clients without a lease are admitted per
//! request with a short residency grace.
//!
//! Gate endpoints (everything else is the router's API):
//! - `GET /gate/v1/health`, `GET /gate/v1/status` (model ids, counts and times; never request
//!   content), `GET /gate/v1/metrics` (text exposition format);
//! - `POST /gate/v1/leases` `{model, holder?, max_wait_ms?}` and `DELETE /gate/v1/leases/{lease}`;
//! - `GET /internal/queue` (global counts for every lane) and `GET /internal/queue?ticket=<id>` (one
//!   waiting request: `state`, `position`, `etaS`), the same on `GET /gate/v1/queue`; see `queue.rs`
//!   for the request class (`X-Noevia-Class`) and ticket (`X-Noevia-Ticket`) headers. Waiting work
//!   is served by class, `user > agent > background`, then in arrival order; a running generation is
//!   never cancelled. Agents and background jobs yield to people by polling the web server's
//!   `GET /api/inference/queue`: `waiting > 0` means somebody is queued, so pause between steps;
//! - `GET /gate/v1/events` and `GET /gate/v1/state`: the live status of a request and of the engine
//!   (`INFERENCE_GATE_LIVE_STATUS`; no such routes when it is off), see `live.rs`;
//! - `GET /gate/v1/agent-status`, admin only: the always-online agent's status (counts only,
//!   rebuilt from the file `GATE_AGENT_STATUS_FILE` names; no such route when it is unset), see
//!   `agent_status.rs`;
//! - the maintenance hold (sbstndalton/noevia#2187), admin only: `POST /gate/v1/maintenance`
//!   `{reason?, wait_ms?, idle_ttl_ms?}`, `POST /gate/v1/maintenance/{hold}/renew` `{reason?}` and
//!   `DELETE /gate/v1/maintenance/{hold}` (see leases.rs).
//!
//! The maintenance hold is the one exclusion a preset write, a calibration, an auto-tune or a
//! throughput sweep takes: the gate is its only authority, so every client of the router (web,
//! Diary, the Rust front) respects the same hold. It is granted only while nothing runs (no
//! request in flight, no lease, nobody queued, no switch or reload); while it is held, a request
//! or lease without it waits for its end (bounded by its wait limit, then `maintenance_held`), and
//! unloads (but an admin force) and preset reloads without it are refused `engine_busy`; exempt
//! work and `autoload=false` reads, which never take the slot, run as before. The holder's own
//! requests carry it in `X-Noevia-Maintenance` and are scheduled as if there were no hold. A hold
//! ends when it is released, or once its holder has neither renewed nor used it for its idle limit
//! (60 s by default), so a holder that died pauses the engine for at most that long.
//!
//! Names are resolved as the router resolves them (an alias is its model). A request that asks the
//! router not to load a model that is not resident cannot use the slot and is passed on. A
//! session generation (`x-conversation-id`) whose client leaves may go on in the router for a
//! later resume, so its model is held for `GATE_SESSION_HOLD_SECONDS`, and a resume
//! (`GET /v1/stream`) counts as work on the session's model. The hold ends early when the session
//! is stopped (`DELETE /v1/stream`) or its generation ends (a resume reaches its end, or the
//! router's session lookup reports it done or gone), and is renewed while the router reports the
//! generation still running. A preset reload holds every new
//! admission until the router has answered it; only an admin force unload passes meanwhile. Unloads and reloads run to their end on their own
//! task, whatever happens to the client that asked.
//!
//! Request headers the gate reads and removes: `X-Noevia-Lease`, `X-Noevia-Maintenance`, `X-Noevia-Max-Wait-Ms` (a shorter
//! wait than the configured maximum), `X-Noevia-Client` (a short label for logs) and
//! `X-Noevia-Gate-Admin` (the admin token: needed to unload a model that is in use, which is
//! logged).

mod agent_status;
mod body_json;
pub mod clear_kept;
pub mod env;
pub(crate) mod eof_watch;
mod forward;
pub mod identity;
mod leases;
pub mod live;
pub mod prefill_policy;
mod queue;
mod respond;
pub mod scheduled_wake;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use axum::Router;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use inference_admission::{
    Action, Arrival, ArrivalMeta, Config, Grant, HoldKey, LeaseKey, Priority, QueuePolicy, Refusal,
    Scheduler, Ticket, UnloadOutcome, WaitKind, WaiterKey,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Notify, Semaphore};

/// Every fixed route of the gate, printed at startup so that the binary keeps each one as text.
/// The release check (`deploy/tools/check-service-binaries.sh`) looks for them in the built image,
/// and a path used only as a match pattern can be compiled away.
pub const ROUTES: [&str; 15] = [
    "/gate/v1",
    "/gate/v1/agent-status",
    "/gate/v1/clear-kept",
    "/gate/v1/events",
    "/gate/v1/health",
    "/gate/v1/leases",
    "/gate/v1/maintenance",
    "/gate/v1/metrics",
    "/gate/v1/queue",
    "/gate/v1/scheduled-wake",
    "/gate/v1/state",
    "/gate/v1/status",
    "/gate/v1/user-active",
    "/gate/v1/user-waiting",
    "/internal/queue",
];

/// How long after an accepted stop a router that has no row for the session is believed to have
/// stopped it.
const STOP_GRACE: Duration = Duration::from_secs(1);

/// Seconds between the gate's lookups of its detached sessions.
pub const SESSION_CHECK_SECONDS: u64 = 5;

/// The gate's configuration.
#[derive(Clone)]
pub struct GateConfig {
    pub listen: SocketAddr,
    /// The router's base URL, `http://host:port` without a trailing slash.
    pub upstream: String,
    /// Needed to unload a model in use or force a preset reload while busy. `None`: never allowed.
    pub admin_token: Option<String>,
    /// The file the mind loop keeps its status in (`GATE_AGENT_STATUS_FILE`, absolute path), served
    /// rebuilt at `GET /gate/v1/agent-status`. `None`: the route does not exist.
    pub agent_status_file: Option<std::path::PathBuf>,
    /// `POST /gate/v1/scheduled-wake`. `None`: the route does not exist.
    pub scheduled_wake: Option<scheduled_wake::ScheduledWake>,
    /// `GET /gate/v1/events` and `GET /gate/v1/state` (`INFERENCE_GATE_LIVE_STATUS`). `None`: the
    /// routes do not exist and requests are forwarded and logged as without them. While it is on, a
    /// ticket opens a feed, so no log line carries one.
    pub live_status: Option<live::LiveStatus>,
    /// Optional Ed25519 signing identity loaded from `INFERENCE_GATE_IDENTITY_KEY_FILE`.
    /// When set, health and owner-activity responses carrying a valid `x-noevia-gate-nonce`
    /// header are signed with `x-noevia-gate-sig` and `x-noevia-gate-pubkey` (`noevia#4143`).
    pub identity_key: Option<Arc<identity::IdentityKey>>,
    pub admission: Config,
    /// Largest request body read (bytes).
    pub max_body_bytes: usize,
    /// Most request-body bytes buffered at once across all requests.
    pub max_buffered_bytes: usize,
    /// Longest a client may take to send its body.
    pub body_timeout: Duration,
    /// Longest the router may take to answer a forwarded request's headers (it loads models
    /// before answering).
    pub header_timeout: Duration,
    /// How often the router's listing is read while nothing changes.
    pub listing_idle_interval: Duration,
    /// How often it is read while a switch runs or work waits.
    pub listing_busy_interval: Duration,
    /// How often the scheduler's clock advances on its own.
    pub tick: Duration,
    /// How often a lease request's event stream reports its position.
    pub lease_event_interval: Duration,
    /// Longest a client may take to send a request's headers.
    pub header_read_timeout: Duration,
    /// Most client connections served at once; more are closed at once.
    pub max_connections: usize,
    /// Longest the router may take to answer a preset reload (no new work is admitted meanwhile).
    pub reload_timeout: Duration,
    /// The period of the timer that asks the router whether held detached session generations
    /// still run (the timer always ticks; a tick does nothing while no hold exists).
    pub session_check_interval: Duration,
    /// A maintenance hold ends this long after its holder last renewed or used it, unless the
    /// holder asked for another limit (1 s to 10 min).
    pub maintenance_idle: Duration,
    /// The class of a request that names none (or none it may use): `background` unless set
    /// (`INFERENCE_GATE_DEFAULT_CLASS`).
    pub default_class: Priority,
    /// Credentials bound to a lane. `user` is honoured only with the user token
    /// (`INFERENCE_GATE_USER_TOKEN`, held by the web server for chat turns); `agent` with the agent
    /// token (`INFERENCE_GATE_AGENT_TOKEN`, for agents) or the user token. A lane whose token is not
    /// set cannot be asked for in a header at all: such a request is served as the default class.
    /// Neither is ever logged.
    pub user_token: Option<String>,
    pub agent_token: Option<String>,
    /// The Hermes instance's own agent credential (`INFERENCE_GATE_HERMES_AGENT_TOKEN`): the agent
    /// ceiling, like the shared agent token, and it may read the people-waiting count. Its own
    /// secret, so the Hermes instance can be revoked alone (unset: its requests fall to
    /// `background` and the count answers 403). Never logged; its log label is `hermes-agent`.
    pub hermes_agent_token: Option<String>,
    /// When true (`INFERENCE_GATE_REQUIRE_TOKEN=1`), any request that can load, unload, reload,
    /// lease, resume, stop, or run a model must carry a valid lane token (`x-noevia-class-token`)
    /// or the admin token (`x-noevia-gate-admin`), else 401 `token_required` (noevia#4178).
    /// Model downloads and deletion require the admin token in this mode (noevia#4180).
    pub require_token: bool,
    /// Binding owner rule: automated/background callers (non-user, non-Hermes, non-hold) must
    /// never trigger a GPU model load or evict the active GPU model.
    pub automated_no_load: bool,
    /// Opt-in model name that always means "the chat model loaded right now"
    /// (`INFERENCE_GATE_ACTIVE_MODEL_ALIAS`, unset = off). A request naming it never loads or
    /// swaps a model, whatever its lane. A person's chat may wake one that is asleep, and queues
    /// like a request that names the model. It never stands for a model in
    /// `admission.not_chat` (`INFERENCE_GATE_NON_CHAT_MODELS`, required with it).
    pub active_model_alias: Option<String>,
    /// Optional sampler reasoning token budget applied when original requested effort is `"low"`
    /// on scoped models/lanes and caller did not specify a budget (`GATE_LOW_REASONING_BUDGET_TOKENS`).
    pub low_reasoning_budget_tokens: Option<u32>,
    /// Optional explicit set of canonical model IDs to scope `low_reasoning_budget_tokens` to
    /// (`GATE_LOW_REASONING_BUDGET_MODELS`). When empty, defaults to `Lane::HermesAgent` on
    /// templates without `enable_thinking`.
    pub low_reasoning_budget_models: HashSet<String>,
    /// Opt-in soft decode budget (seconds) applied to non-user (`Agent` / `Background`) streaming
    /// SSE completions while a `Priority::User` waiter is queued
    /// (`INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_SECS`, default `0` = disabled).
    pub user_queued_decode_budget_secs: u64,
    /// Soft decode chunk/token budget applied while a `Priority::User` waiter is queued and
    /// `user_queued_decode_budget_secs > 0` (`INFERENCE_GATE_USER_QUEUED_DECODE_BUDGET_TOKENS`,
    /// default `128`).
    pub user_queued_decode_budget_tokens: u64,
    /// Extra grace window (seconds) to let an open `tool_calls` delta finish before yielding
    /// (`INFERENCE_GATE_USER_QUEUED_TOOL_GRACE_SECS`, default `3`).
    pub user_queued_tool_grace_secs: u64,
    /// Whether `Lane::HermesAgent` requests keep `preserve_reasoning` enabled (`GATE_HERMES_PRESERVE_REASONING`,
    /// default `true`). When `false`, injects `chat_template_kwargs.preserve_reasoning = false`
    /// per-request only for `Lane::HermesAgent` on templates supporting `supports_preserve_reasoning`.
    pub hermes_preserve_reasoning: bool,
    /// Opt-in lane-to-slot affinity (`INFERENCE_GATE_LANE_SLOT_AFFINITY`, default `false`).
    pub lane_slot_affinity: bool,
    /// Optional validated `<lane>=<slot>` map (`INFERENCE_GATE_LANE_SLOT_MAP`). When empty and
    /// `lane_slot_affinity` is true without explicit env var, defaults to `user=0,hermes-agent=1`.
    pub lane_slot_map: prefill_policy::LaneSlotMap,
    /// Opt-in numeric-only cache-stat fields on `gate.done` (`INFERENCE_GATE_LOG_CACHE_STATS`,
    /// default `false`).
    pub log_cache_stats: bool,
    /// Opt-in fail-closed `X-Noevia-No-Persist: 1` emission upstream
    /// (`INFERENCE_GATE_EMIT_NO_PERSIST`, default `false`).
    pub emit_no_persist: bool,
    /// Clients (`X-Noevia-Client`) whose background requests do not wait for the owner hold
    /// (`GATE_OWNER_HOLD_EXEMPT_CLIENTS`, default none).
    pub hold_exempt_clients: Vec<String>,
    /// Opt-in peer EOF/RST watcher poll interval in milliseconds (`INFERENCE_GATE_EOF_WATCH_MS`,
    /// default `0` = disabled; enabled range `50..=500`).
    pub eof_watch_ms: u64,
    /// Slots per model and the starvation limit (`INFERENCE_GATE_SLOTS`,
    /// `INFERENCE_GATE_MAX_BACKGROUND_WAIT_S`).
    pub policy: QueuePolicy,
    /// Optional observer invoked for structured gate log events (used by tests; `None` in
    /// production).
    pub log_sink: Option<LogSink>,
}

/// Callback invoked for structured gate log events (used by tests).
pub type LogSink = Arc<dyn Fn(&serde_json::Value) + Send + Sync>;

impl std::fmt::Debug for GateConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GateConfig")
            .field("listen", &self.listen)
            .field("upstream", &self.upstream)
            .field("admin_token", &self.admin_token.as_ref().map(|_| "<set>"))
            .field(
                "identity_key",
                &self.identity_key.as_ref().map(|k| k.pubkey_hex()),
            )
            .field("admission", &self.admission)
            .field("max_body_bytes", &self.max_body_bytes)
            .field("max_buffered_bytes", &self.max_buffered_bytes)
            .finish_non_exhaustive()
    }
}

impl GateConfig {
    /// Production defaults around a listen address and an upstream.
    pub fn defaults(listen: SocketAddr, upstream: String) -> Self {
        Self {
            listen,
            upstream,
            admin_token: None,
            agent_status_file: None,
            scheduled_wake: None,
            live_status: None,
            identity_key: None,
            admission: Config::default(),
            max_body_bytes: 64 * 1024 * 1024,
            max_buffered_bytes: 256 * 1024 * 1024,
            body_timeout: Duration::from_secs(60),
            header_timeout: Duration::from_secs(900),
            listing_idle_interval: Duration::from_secs(5),
            listing_busy_interval: Duration::from_millis(500),
            tick: Duration::from_millis(100),
            lease_event_interval: Duration::from_secs(3),
            header_read_timeout: Duration::from_secs(30),
            max_connections: 512,
            reload_timeout: Duration::from_secs(120),
            session_check_interval: Duration::from_secs(SESSION_CHECK_SECONDS),
            maintenance_idle: Duration::from_secs(60),
            default_class: Priority::Background,
            user_token: None,
            agent_token: None,
            hermes_agent_token: None,
            require_token: false,
            automated_no_load: false,
            active_model_alias: None,
            low_reasoning_budget_tokens: None,
            low_reasoning_budget_models: HashSet::new(),
            hermes_preserve_reasoning: true,
            user_queued_decode_budget_secs: 0,
            user_queued_decode_budget_tokens: 128,
            user_queued_tool_grace_secs: 3,
            lane_slot_affinity: false,
            lane_slot_map: prefill_policy::LaneSlotMap::default_map(),
            log_cache_stats: false,
            emit_no_persist: false,
            hold_exempt_clients: Vec::new(),
            eof_watch_ms: 0,
            policy: QueuePolicy::default(),
            log_sink: None,
        }
    }
}

/// `http://host:port` (no credentials, path, query or fragment), normalised without a trailing
/// slash; `None` for anything else.
pub fn upstream_base(raw: &str) -> Option<String> {
    let uri: axum::http::Uri = raw.parse().ok()?;
    if uri.scheme_str() != Some("http") {
        return None;
    }
    let authority = uri.authority()?;
    if authority.as_str().contains('@') || authority.port_u16().is_none() {
        return None;
    }
    let path = uri.path();
    if !(path.is_empty() || path == "/") || uri.query().is_some() || raw.contains('#') {
        return None;
    }
    Some(format!("http://{}", authority.as_str()))
}

/// How a waiter's wait ended.
#[derive(Debug)]
enum Outcome {
    Granted(Grant, u64),
    Rejected(Refusal),
}

/// Per-waiter metadata kept for `gate.grant` log lines.
pub(crate) struct WaiterLog {
    pub(crate) class: Priority,
    pub(crate) client: String,
    pub(crate) by_hold: bool,
    pub(crate) owner_hold: bool,
    /// The live status of a wait for a lease (a request keeps its own).
    pub(crate) turn: Option<live::Turn>,
}

struct Inner {
    sched: Scheduler,
    waiters: HashMap<WaiterKey, oneshot::Sender<Outcome>>,
    waiter_log: HashMap<WaiterKey, WaiterLog>,
    lease_by_hash: HashMap<[u8; 32], LeaseKey>,
    hash_by_lease: HashMap<LeaseKey, [u8; 32]>,
    lane_by_lease: HashMap<LeaseKey, queue::Lane>,
    gate_refusals: BTreeMap<&'static str, u64>,
    router_was_up: Option<bool>,
    /// Conversation id to the model its session runs on, as admitted (bounded, oldest first out).
    sessions: Sessions,
    /// Buffered-body KiB held by requests waiting in the queue.
    queued_kib: usize,
    /// The token hash of the maintenance hold, while one is held (the token itself is never kept).
    hold: Option<([u8; 32], HoldKey)>,
    /// Requests and lease requests waiting out another client's maintenance hold (outside the
    /// scheduler's queue, so counted here against its waiter limit).
    hold_waiters: usize,
    /// Tickets of admitted requests whose answer has not started yet (the model is loading or
    /// reading the prompt).
    prefill: HashSet<String>,
    /// The people-waiting endpoint's rate window: (start in ms, requests in it).
    uw_windows: [(u64, u32); 3],
    /// Per-model runtime capabilities learned from `/models` `status.args` and `/props` JSON
    /// (vision/mmproj, tool support, preserve_reasoning, effective context size).
    model_caps: HashMap<String, ModelRuntimeCaps>,
    /// 60s negative cache for failed/timed-out/oversized `/props` runtime-cap probes.
    props_neg_until: HashMap<String, Instant>,
    /// Monotonic counter incremented on every runtime-cap invalidation so in-flight `/props`
    /// probes cannot write stale data or poison `props_neg_until` across unloads/reloads.
    caps_epoch: u64,
    /// Canonical model ids with a background `/props` refresh currently in flight.
    props_refreshing: HashSet<String>,
    /// Active gate-assigned slot reservations per canonical model id (`slot -> refcount`).
    slot_busy: HashMap<String, BTreeMap<usize, usize>>,
    /// Per-model generation incremented whenever `slot_busy[canon]` is cleared on unload/reload,
    /// preventing stale RAII `SlotLease` drops from decrementing post-reload reservations.
    slot_busy_gen: HashMap<String, u64>,
    /// Global generation incremented when all `slot_busy` state is cleared.
    slot_busy_global_gen: u64,
}

/// Upper bound on parsed `total_slots` from `/props` (matches `INFERENCE_GATE_SLOTS` max).
pub(crate) const MAX_MODEL_TOTAL_SLOTS: usize = 64;

/// Cached per-model runtime capabilities used for H3 capability checks and H6 per-request
/// `preserve_reasoning` handling. Authoritative `/props` values are stored separately from
/// heuristic `/models` `status.args` parses so periodic `/models` polls can never overwrite
/// `/props` facts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModelRuntimeCaps {
    pub(crate) props_observed: bool,
    pub(crate) props_has_vision: Option<bool>,
    pub(crate) props_ctx_size: Option<u32>,
    pub(crate) props_total_slots: Option<usize>,
    pub(crate) listing_has_vision: Option<bool>,
    pub(crate) listing_ctx_size: Option<u32>,
    pub(crate) supports_tools: Option<bool>,
    pub(crate) supports_preserve_reasoning: bool,
}

impl ModelRuntimeCaps {
    pub(crate) fn effective_has_vision(&self) -> Option<bool> {
        self.props_has_vision.or(self.listing_has_vision)
    }

    pub(crate) fn effective_ctx_size(&self) -> Option<u32> {
        self.props_ctx_size.or(self.listing_ctx_size)
    }

    pub(crate) fn effective_total_slots(&self) -> usize {
        self.props_total_slots.unwrap_or(1).max(1)
    }
}

/// Most conversation ids remembered.
const MAX_SESSIONS: usize = 4096;

/// The conversation-id-to-model map: bounded, the oldest entry is forgotten first.
#[derive(Default)]
pub(crate) struct Sessions {
    map: HashMap<String, String>,
    order: std::collections::VecDeque<String>,
}

impl Sessions {
    pub(crate) fn remember(&mut self, conv_id: &str, model: &str) {
        if self
            .map
            .insert(conv_id.to_owned(), model.to_owned())
            .is_none()
        {
            self.order.push_back(conv_id.to_owned());
            while self.order.len() > MAX_SESSIONS {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }
    }

    pub(crate) fn model(&self, conv_id: &str) -> Option<&str> {
        self.map.get(conv_id).map(String::as_str)
    }

    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}

pub(crate) struct Gate {
    cfg: GateConfig,
    start: Instant,
    inner: Mutex<Inner>,
    client: Client<HttpConnector, Body>,
    buffer: Arc<Semaphore>,
    buffer_unit: usize,
    buffer_permits: usize,
    kick: Notify,
    /// Woken when the maintenance hold ends (released or expired).
    pub(crate) hold_ended: Notify,
    /// Signals whether at least one `Priority::User` waiter is currently queued/blocked.
    user_waiting_tx: tokio::sync::watch::Sender<bool>,
    /// One listing read at a time for names the last listing does not know; holds the number of
    /// the last such read that ended.
    unknown_read: tokio::sync::Mutex<u64>,
    /// How many such reads have started, also those whose caller left before they ended.
    unknown_reads: AtomicU64,
    /// Cached per-model `reasoning_effort` template capabilities (10 min TTL; cleared on unload/reload).
    pub(crate) effort_caps: chat_template_caps::reasoning_effort::EffortCapsCache,
    /// The live status feeds; `None` while they are switched off.
    pub(crate) live: Option<Arc<live::Live>>,
}

impl Gate {
    fn new(cfg: GateConfig) -> Arc<Self> {
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(Duration::from_secs(5)));
        connector.set_nodelay(true);
        let client = Client::builder(hyper_util::rt::TokioExecutor::new())
            .pool_idle_timeout(Duration::from_secs(30))
            .build(connector);
        // Buffered bytes are counted in KiB permits (a semaphore holds at most u32::MAX), rounded
        // up as each body's need is, so a body of the full buffer size always fits.
        let buffer_unit = 1024;
        let permits = cfg
            .max_buffered_bytes
            .div_ceil(buffer_unit)
            .clamp(1, Semaphore::MAX_PERMITS);
        let start = Instant::now();
        Arc::new(Self {
            live: cfg
                .live_status
                .clone()
                .map(|limits| live::Live::new(limits, start)),
            inner: Mutex::new(Inner {
                sched: {
                    let mut sched = Scheduler::new(cfg.admission.clone());
                    sched.set_policy(cfg.policy);
                    sched
                },
                waiters: HashMap::new(),
                waiter_log: HashMap::new(),
                lease_by_hash: HashMap::new(),
                hash_by_lease: HashMap::new(),
                lane_by_lease: HashMap::new(),
                gate_refusals: BTreeMap::new(),
                router_was_up: None,
                sessions: Sessions::default(),
                queued_kib: 0,
                hold: None,
                hold_waiters: 0,
                prefill: HashSet::new(),
                uw_windows: [(0, 0); 3],
                model_caps: HashMap::new(),
                props_neg_until: HashMap::new(),
                caps_epoch: 0,
                props_refreshing: HashSet::new(),
                slot_busy: HashMap::new(),
                slot_busy_gen: HashMap::new(),
                slot_busy_global_gen: 0,
            }),
            cfg,
            start,
            client,
            buffer: Arc::new(Semaphore::new(permits)),
            buffer_unit,
            buffer_permits: permits,
            kick: Notify::new(),
            hold_ended: Notify::new(),
            user_waiting_tx: tokio::sync::watch::channel(false).0,
            unknown_read: tokio::sync::Mutex::new(0),
            unknown_reads: AtomicU64::new(0),
            effort_caps: chat_template_caps::reasoning_effort::EffortCapsCache::new(),
        })
    }

    fn now(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Runs `f` on the scheduler, then advances it and carries out its actions.
    fn with<R>(self: &Arc<Self>, f: impl FnOnce(&mut Inner, u64) -> R) -> R {
        let now = self.now();
        let mut inner = self.lock();
        let result = f(&mut inner, now);
        self.pump(&mut inner, now);
        result
    }

    fn pump(self: &Arc<Self>, inner: &mut Inner, now: u64) {
        let router_up = !inner.sched.router_down();
        if inner.router_was_up != Some(router_up) {
            if inner.router_was_up == Some(false) && router_up {
                self.clear_runtime_caps_locked(inner);
            }
            if inner.router_was_up.is_some() {
                log(
                    if router_up {
                        "gate.router_up"
                    } else {
                        "gate.router_down"
                    },
                    &[],
                );
            }
            inner.router_was_up = Some(router_up);
        }
        for action in inner.sched.poll(now) {
            match action {
                Action::Unload { model } => {
                    log("gate.switch", &[("unload", model.as_str().into())]);
                    let gate = Arc::clone(self);
                    tokio::spawn(async move { gate.unload_for_switch(model).await });
                }
                Action::Granted {
                    waiter,
                    grant,
                    waited_ms,
                } => {
                    let mut wlog = inner.waiter_log.remove(&waiter);
                    if let (Grant::Lease(k), Some(turn)) =
                        (&grant, wlog.as_mut().and_then(|w| w.turn.take()))
                    {
                        turn.leased(*k);
                    }
                    let model = match &grant {
                        Grant::Request(t) => Some(t.model.clone()),
                        Grant::Lease(k) => inner.sched.lease_model(*k).map(str::to_owned),
                    };
                    let class = match &grant {
                        Grant::Request(t) => t.class,
                        Grant::Lease(k) => inner
                            .sched
                            .lease_class(*k)
                            .or_else(|| wlog.as_ref().map(|w| w.class))
                            .unwrap_or_default(),
                    };
                    let (client, owner_hold) = match &wlog {
                        Some(w) => (w.client.as_str(), w.owner_hold),
                        None => ("relay", false),
                    };
                    let ticket = match &grant {
                        Grant::Request(t) => t.claimed.as_deref(),
                        Grant::Lease(k) => inner.sched.lease_ticket(*k),
                    };
                    let mut fields: Vec<(&str, serde_json::Value)> = vec![
                        ("model", model.unwrap_or_default().into()),
                        ("waited_ms", waited_ms.into()),
                        ("class", class.as_str().into()),
                        ("client", client.into()),
                        ("owner_hold", owner_hold.into()),
                    ];
                    if let Some(ticket) = ticket.filter(|_| self.logs_tickets()) {
                        fields.push(("ticket", ticket.into()));
                    }
                    self.emit_log("gate.grant", &fields);
                    let undeliverable = match inner.waiters.remove(&waiter) {
                        Some(tx) => tx.send(Outcome::Granted(grant, waited_ms)).err(),
                        None => Some(Outcome::Granted(grant, waited_ms)),
                    };
                    // The waiter's client is gone: give back what it was granted.
                    if let Some(Outcome::Granted(grant, _)) = undeliverable {
                        match grant {
                            Grant::Request(ticket) => inner.sched.finish(now, &ticket),
                            Grant::Lease(lease) => {
                                inner.sched.cancel_lease(lease);
                                forget_lease(inner, lease);
                            }
                        }
                    }
                }
                Action::Rejected {
                    waiter,
                    refusal,
                    waited_ms,
                } => {
                    if let Some(turn) = inner.waiter_log.remove(&waiter).and_then(|w| w.turn) {
                        turn.refused(refusal);
                    }
                    log(
                        "gate.refuse",
                        &[
                            ("code", refusal.code().into()),
                            ("waited_ms", waited_ms.into()),
                        ],
                    );
                    if let Some(tx) = inner.waiters.remove(&waiter) {
                        let _ = tx.send(Outcome::Rejected(refusal));
                    }
                }
                Action::LeaseEnded { lease, end } => {
                    log(
                        "gate.lease_end",
                        &[("end", format!("{end:?}").to_lowercase().into())],
                    );
                    forget_lease(inner, lease);
                }
                Action::HoldEnded { hold, end } => {
                    log(
                        "gate.maintenance_end",
                        &[("end", format!("{end:?}").to_lowercase().into())],
                    );
                    if inner.hold.is_some_and(|(_, key)| key == hold) {
                        inner.hold = None;
                    }
                    self.hold_ended.notify_waiters();
                }
            }
        }
        if inner.sched.owner_hold_active(now) {
            for (waiter, entry) in &mut inner.waiter_log {
                if !entry.by_hold && inner.sched.waits_for_owner_hold(now, *waiter) {
                    entry.owner_hold = true;
                }
            }
        }
        let user_waiting = inner.sched.user_waiting() > 0;
        self.user_waiting_tx.send_if_modified(|cur| {
            if *cur == user_waiting {
                false
            } else {
                *cur = user_waiting;
                true
            }
        });
    }

    pub(crate) fn subscribe_user_waiting(&self) -> tokio::sync::watch::Receiver<bool> {
        self.user_waiting_tx.subscribe()
    }

    /// Atomically chooses and reserves a slot for `lane` on canonical `model`, respecting
    /// `INFERENCE_GATE_RESERVE_USER_SLOT` and current `slot_busy` state.
    ///
    /// Always returns an RAII [`SlotLease`] whenever `decision.assigned` is `Some(slot)` so the
    /// reservation is released on every path (including `Arrival::Pass`, errors, early returns,
    /// retries, future cancellation, and streaming body drop).
    pub(crate) fn reserve_slot(
        self: &Arc<Self>,
        canon: &str,
        lane: prefill_policy::AffinityLane,
    ) -> (prefill_policy::SlotDecision, Option<SlotLease>) {
        let mut inner = self.lock();
        let total_slots = inner
            .model_caps
            .get(canon)
            .and_then(|c| c.props_total_slots)
            .map(|observed| {
                if self.cfg.policy.slots > 0 {
                    observed.min(self.cfg.policy.slots)
                } else {
                    observed
                }
            });
        let busy = inner.slot_busy.get(canon).cloned().unwrap_or_default();
        let decision = prefill_policy::choose_slot(
            self.cfg.lane_slot_affinity,
            &self.cfg.lane_slot_map,
            self.cfg.policy.reserve_user_slot,
            total_slots,
            lane,
            &busy,
        );
        let lease = decision.assigned.map(|slot| {
            *inner
                .slot_busy
                .entry(canon.to_owned())
                .or_default()
                .entry(slot)
                .or_insert(0) += 1;
            let model_gen = *inner.slot_busy_gen.get(canon).unwrap_or(&0);
            let global_gen = inner.slot_busy_global_gen;
            SlotLease {
                gate: Arc::clone(self),
                model: canon.to_owned(),
                slot,
                model_gen,
                global_gen,
            }
        });
        (decision, lease)
    }

    /// Current active reservation count for `(canon, slot)` (used by tests).
    #[cfg(test)]
    pub(crate) fn slot_busy_count(&self, canon: &str, slot: usize) -> usize {
        self.lock()
            .slot_busy
            .get(canon)
            .and_then(|m| m.get(&slot).copied())
            .unwrap_or(0)
    }

    /// Clears `slot_busy` entries for `canon` and advances its generation.
    fn clear_slot_busy_locked(inner: &mut Inner, canon: &str) {
        inner.slot_busy.remove(canon);
        let gen = inner.slot_busy_gen.entry(canon.to_owned()).or_insert(0);
        *gen = gen.wrapping_add(1);
    }

    /// Clears all `slot_busy` entries and advances the global generation.
    fn clear_all_slot_busy_locked(inner: &mut Inner) {
        inner.slot_busy.clear();
        inner.slot_busy_global_gen = inner.slot_busy_global_gen.wrapping_add(1);
    }

    /// Adds `x-noevia-no-persist: 1` to internal gate-to-router control requests when
    /// `INFERENCE_GATE_EMIT_NO_PERSIST=1` (no-op when OFF).
    fn maybe_with_no_persist(
        &self,
        builder: axum::http::request::Builder,
    ) -> axum::http::request::Builder {
        if self.cfg.emit_no_persist {
            builder.header(prefill_policy::NO_PERSIST_HEADER, "1")
        } else {
            builder
        }
    }

    fn count_refusal(self: &Arc<Self>, refusal: Refusal) {
        let mut inner = self.lock();
        *inner.gate_refusals.entry(refusal.code()).or_insert(0) += 1;
    }

    /// Asks the router to unload an idle model for a switch, and reports the answer.
    async fn unload_for_switch(self: Arc<Self>, model: String) {
        let outcome = self.post_unload(&model).await;
        if matches!(outcome, UnloadOutcome::Accepted | UnloadOutcome::NotRunning) {
            self.invalidate_model_caps(&model);
        }
        self.with(|inner, now| inner.sched.unload_result(now, &model, outcome));
        self.kick.notify_one();
    }

    async fn post_unload(&self, model: &str) -> UnloadOutcome {
        let body = serde_json::json!({ "model": model }).to_string();
        let uri = format!("{}/models/unload", self.cfg.upstream);
        let request = self
            .maybe_with_no_persist(
                axum::http::Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("content-type", "application/json"),
            )
            .body(Body::from(body));
        let Ok(request) = request else {
            return UnloadOutcome::Failed;
        };
        match tokio::time::timeout(Duration::from_secs(30), self.client.request(request)).await {
            Ok(Ok(response)) => unload_outcome(response.status().as_u16()),
            _ => UnloadOutcome::Failed,
        }
    }

    /// True when `model` is strictly `RowStatus::Loaded` with `Switch::Idle`.
    /// Used to guarantee `GET /props?model=<id>&autoload=false` never runs during `Loading`,
    /// `Sleeping`, `Unloaded`, or `Switch::Unloading`/`Maintenance`.
    pub(crate) fn is_model_loaded(&self, model: &str) -> bool {
        let inner = self.lock();
        let canon = inner.sched.canon(model);
        inner.sched.is_strictly_loaded(&canon)
    }

    /// Canonical model id from the scheduler.
    pub(crate) fn canon_model(&self, model: &str) -> String {
        self.lock().sched.canon(model)
    }

    pub(crate) fn model_runtime_caps(&self, canon: &str) -> ModelRuntimeCaps {
        self.lock()
            .model_caps
            .get(canon)
            .cloned()
            .unwrap_or_default()
    }

    /// Merge heuristic `/models` `status.args` capabilities without ever overwriting
    /// authoritative `/props` values.
    pub(crate) fn merge_listing_caps(
        &self,
        canon: &str,
        has_vision: Option<bool>,
        ctx_size: Option<u32>,
    ) {
        let mut inner = self.lock();
        let entry = inner.model_caps.entry(canon.to_owned()).or_default();
        if has_vision.is_some() {
            entry.listing_has_vision = has_vision;
        }
        if ctx_size.is_some() {
            entry.listing_ctx_size = ctx_size;
        }
    }

    /// Merge authoritative `/props` capabilities only when `captured_epoch` is still current
    /// and `canon` is still strictly loaded (`Switch::Idle` and `RowStatus::Loaded`).
    pub(crate) fn merge_props_caps_if_current(
        &self,
        canon: &str,
        update: ModelRuntimeCaps,
        captured_epoch: u64,
    ) -> bool {
        let mut inner = self.lock();
        if inner.caps_epoch != captured_epoch || !inner.sched.is_strictly_loaded(canon) {
            return false;
        }
        inner.props_neg_until.remove(canon);
        let entry = inner.model_caps.entry(canon.to_owned()).or_default();
        entry.props_observed = true;
        if update.props_has_vision.is_some() {
            entry.props_has_vision = update.props_has_vision;
        }
        if update.props_ctx_size.is_some() {
            entry.props_ctx_size = update.props_ctx_size;
        }
        entry.props_total_slots = update.props_total_slots;
        if update.supports_tools.is_some() {
            entry.supports_tools = update.supports_tools;
        }
        if update.supports_preserve_reasoning {
            entry.supports_preserve_reasoning = true;
        }
        let total_slots = entry.effective_total_slots();
        inner.sched.set_model_total_slots(canon, total_slots);
        true
    }

    fn clear_runtime_caps_locked(&self, inner: &mut Inner) {
        self.effort_caps.clear();
        inner.caps_epoch = inner.caps_epoch.wrapping_add(1);
        for entry in inner.model_caps.values_mut() {
            entry.props_observed = false;
            entry.props_has_vision = None;
            entry.props_ctx_size = None;
            entry.props_total_slots = None;
            entry.supports_tools = None;
            entry.supports_preserve_reasoning = false;
        }
        inner.props_neg_until.clear();
        inner.sched.clear_all_model_total_slots();
    }

    fn invalidate_non_loaded_caps_locked(
        &self,
        inner: &mut Inner,
        listing: &inference_admission::Listing,
    ) {
        let mut stale: HashSet<String> = HashSet::new();
        for (id, entry) in &inner.model_caps {
            let has_props = entry.props_observed
                || entry.props_has_vision.is_some()
                || entry.props_ctx_size.is_some()
                || entry.props_total_slots.is_some()
                || entry.supports_tools.is_some()
                || entry.supports_preserve_reasoning;
            if has_props && listing.status_of(id) != Some(inference_admission::RowStatus::Loaded) {
                stale.insert(id.clone());
            }
        }
        for id in inner.props_neg_until.keys() {
            if listing.status_of(id) != Some(inference_admission::RowStatus::Loaded) {
                stale.insert(id.clone());
            }
        }
        if stale.is_empty() {
            return;
        }
        inner.caps_epoch = inner.caps_epoch.wrapping_add(1);
        for id in stale {
            self.effort_caps.invalidate(&id);
            if let Some(entry) = inner.model_caps.get_mut(&id) {
                entry.props_observed = false;
                entry.props_has_vision = None;
                entry.props_ctx_size = None;
                entry.props_total_slots = None;
                entry.supports_tools = None;
                entry.supports_preserve_reasoning = false;
            }
            inner.props_neg_until.remove(&id);
            inner.sched.clear_model_total_slots(&id);
            Self::clear_slot_busy_locked(inner, &id);
        }
    }

    pub(crate) fn invalidate_model_caps(&self, canon: &str) {
        self.effort_caps.invalidate(canon);
        let mut inner = self.lock();
        inner.caps_epoch = inner.caps_epoch.wrapping_add(1);
        inner.model_caps.remove(canon);
        inner.props_neg_until.remove(canon);
        inner.sched.clear_model_total_slots(canon);
        Self::clear_slot_busy_locked(&mut inner, canon);
    }

    pub(crate) fn clear_model_caps(&self) {
        self.effort_caps.clear();
        let mut inner = self.lock();
        inner.caps_epoch = inner.caps_epoch.wrapping_add(1);
        inner.model_caps.clear();
        inner.props_neg_until.clear();
        inner.sched.clear_all_model_total_slots();
        Self::clear_all_slot_busy_locked(&mut inner);
    }

    /// Probe `GET /props?model=<canon>&autoload=false` if `/props` runtime caps have not yet been
    /// observed for `canon` (even when `effort_caps` holds a partial 400-retry entry). Bounded by
    /// 1 s timeout, 256 KiB cap, and 60 s negative cache; never triggers a load, never probes
    /// unless strictly loaded, and discards results if invalidated mid-flight.
    pub(crate) async fn ensure_runtime_props(&self, model: &str) -> ModelRuntimeCaps {
        use chat_template_caps::reasoning_effort::{encode_query_component, EffortCaps};
        use http_body_util::BodyExt as _;

        let canon = self.canon_model(model);
        let captured_epoch = {
            let inner = self.lock();
            if let Some(mc) = inner.model_caps.get(&canon) {
                if mc.props_observed {
                    return mc.clone();
                }
            }
            if inner
                .props_neg_until
                .get(&canon)
                .is_some_and(|until| Instant::now() < *until)
            {
                return inner.model_caps.get(&canon).cloned().unwrap_or_default();
            }
            if !inner.sched.is_strictly_loaded(&canon) {
                return inner.model_caps.get(&canon).cloned().unwrap_or_default();
            }
            inner.caps_epoch
        };
        let encoded = encode_query_component(&canon);
        let uri = format!("{}/props?model={encoded}&autoload=false", self.cfg.upstream);
        let probe = async {
            let req = self
                .maybe_with_no_persist(axum::http::Request::builder().method(Method::GET).uri(uri))
                .body(Body::empty())
                .ok()?;
            let resp = self.client.request(req).await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let collected = http_body_util::Limited::new(resp.into_body(), 256 * 1024)
                .collect()
                .await
                .ok()?;
            let val: serde_json::Value = serde_json::from_slice(&collected.to_bytes()).ok()?;
            let effort = EffortCaps::from_props_json(&val);
            let runtime = parse_props_runtime_caps(&val);
            Some((effort, runtime))
        };
        match tokio::time::timeout(Duration::from_secs(1), probe).await {
            Ok(Some((maybe_caps, runtime))) => {
                if self.merge_props_caps_if_current(&canon, runtime, captured_epoch) {
                    if let Some(caps) = maybe_caps {
                        self.effort_caps.insert(canon.clone(), caps);
                    }
                }
            }
            _ => {
                let mut inner = self.lock();
                if inner.caps_epoch == captured_epoch && inner.sched.is_strictly_loaded(&canon) {
                    inner
                        .props_neg_until
                        .insert(canon.clone(), Instant::now() + Duration::from_secs(60));
                }
            }
        }
        self.model_runtime_caps(&canon)
    }

    /// Fetch and cache `EffortCaps` from `GET /props?model=<id>&autoload=false` ONLY when `model`
    /// is strictly loaded, under a single 1 s total timeout with 60 s negative caching on failure,
    /// guarded by `caps_epoch` against mid-flight invalidations.
    pub(crate) async fn fetch_effort_caps(
        &self,
        model: &str,
    ) -> Option<chat_template_caps::reasoning_effort::EffortCaps> {
        use chat_template_caps::reasoning_effort::{
            encode_query_component, CacheLookup, EffortCaps,
        };
        use http_body_util::BodyExt as _;

        let canon = self.canon_model(model);
        match self.effort_caps.lookup(&canon) {
            CacheLookup::Hit(cached) => return Some(cached),
            CacheLookup::NegativeHit => return None,
            CacheLookup::Miss => {}
        }
        let captured_epoch = {
            let inner = self.lock();
            if !inner.sched.is_strictly_loaded(&canon) {
                return None;
            }
            inner.caps_epoch
        };
        let encoded = encode_query_component(&canon);
        let uri = format!("{}/props?model={encoded}&autoload=false", self.cfg.upstream);
        let probe = async {
            let req = self
                .maybe_with_no_persist(
                    axum::http::Request::builder()
                        .method(axum::http::Method::GET)
                        .uri(uri),
                )
                .body(Body::empty())
                .ok()?;
            let resp = self.client.request(req).await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let collected = http_body_util::Limited::new(resp.into_body(), 256 * 1024)
                .collect()
                .await
                .ok()?;
            let val: serde_json::Value = serde_json::from_slice(&collected.to_bytes()).ok()?;
            let effort = EffortCaps::from_props_json(&val);
            let runtime = parse_props_runtime_caps(&val);
            Some((effort, runtime))
        };
        match tokio::time::timeout(Duration::from_secs(1), probe).await {
            Ok(Some((maybe_caps, runtime))) => {
                if self.merge_props_caps_if_current(&canon, runtime, captured_epoch) {
                    if let Some(caps) = maybe_caps {
                        self.effort_caps.insert(canon, caps.clone());
                        Some(caps)
                    } else {
                        self.effort_caps.insert_negative(canon);
                        None
                    }
                } else {
                    None
                }
            }
            _ => {
                let mut inner = self.lock();
                if inner.caps_epoch == captured_epoch && inner.sched.is_strictly_loaded(&canon) {
                    inner
                        .props_neg_until
                        .insert(canon.clone(), Instant::now() + Duration::from_secs(60));
                    drop(inner);
                    self.effort_caps.insert_negative(canon);
                }
                None
            }
        }
    }

    /// The router's listing poller runs at once.
    pub(crate) fn kick(&self) {
        self.kick.notify_one();
    }

    /// Asks the router about the sessions `ids` (one answer for each, in order): `None` when it could
    /// not be asked or did not answer as expected.
    async fn lookup_states(self: &Arc<Self>, ids: &[String]) -> Option<Vec<SessionState>> {
        let body = serde_json::json!({ "conversation_ids": ids }).to_string();
        let request = self
            .maybe_with_no_persist(
                axum::http::Request::builder()
                    .method(Method::POST)
                    .uri(format!("{}/v1/streams/lookup", self.cfg.upstream))
                    .header("content-type", "application/json"),
            )
            .body(Body::from(body));
        let Ok(request) = request else {
            return None;
        };
        let Ok(Ok(response)) =
            tokio::time::timeout(Duration::from_secs(5), self.client.request(request)).await
        else {
            return None;
        };
        if !response.status().is_success() {
            return None;
        }
        use http_body_util::BodyExt;
        let limited = http_body_util::Limited::new(response.into_body(), 1024 * 1024);
        let Ok(Ok(collected)) =
            tokio::time::timeout(Duration::from_secs(5), limited.collect()).await
        else {
            return None;
        };
        session_states(&collected.to_bytes(), ids)
    }

    /// Asks the router which held detached session generations still run. Only an explicit
    /// answer counts: a generation reported running has its hold renewed, one reported done
    /// (`is_done: true`, which the router keeps listed for minutes) releases its hold. An id the
    /// answer leaves out, an empty answer or a failed read change nothing: the router leaves out
    /// sessions it could not ask about, so absence is not proof of an end, and each such hold
    /// ends on its own. Answers are applied only to the hold they were asked about (its number),
    /// never to one made since. Called on every tick of the check timer; it returns at once
    /// while no hold exists.
    async fn check_sessions(self: &Arc<Self>) {
        let held = {
            let now = self.now();
            self.lock().sched.held_sessions(now)
        };
        if held.is_empty() {
            return;
        }
        let ids: Vec<String> = held.iter().map(|(c, _)| c.clone()).collect();
        let Some(states) = self.lookup_states(&ids).await else {
            return;
        };
        let mut released = Vec::new();
        self.with(|inner, now| {
            for ((conv_id, generation), state) in held.iter().zip(states) {
                match state {
                    SessionState::Running => {
                        inner.sched.extend_session(now, conv_id, *generation);
                    }
                    SessionState::Done => {
                        if inner.sched.release_session_generation(conv_id, *generation) {
                            if let Some(model) = inner.sessions.model(conv_id) {
                                released.push(model.to_owned());
                            }
                        }
                    }
                    SessionState::Unknown => {}
                }
            }
        });
        for model in released {
            log(
                "gate.session_release",
                &[("model", model.into()), ("why", "ended".into())],
            );
        }
        self.kick.notify_one();
    }

    /// The session `conv_id` was stopped or its generation ended: its hold ends now.
    /// After the router accepted a stop: the session keeps its slot until the router says the
    /// generation ended (the cancel is asynchronous). Asks about that session every quarter second:
    /// `done` ends the hold at once; a router that has forgotten the stopped session (no row) or cannot be asked is taken
    /// to have stopped it after [`STOP_GRACE`]; one that says `running` keeps the hold. Whatever
    /// this does not settle in ten seconds, the regular check (or the hold running out) does.
    pub(crate) async fn confirm_stopped(self: &Arc<Self>, conv_id: &str) {
        let started = tokio::time::Instant::now();
        let ids = [conv_id.to_owned()];
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let still = {
                let now = self.now();
                self.lock()
                    .sched
                    .held_sessions(now)
                    .iter()
                    .any(|(c, _)| c == conv_id)
            };
            if !still {
                return;
            }
            let state = self
                .lookup_states(&ids)
                .await
                .and_then(|states| states.first().copied());
            match state {
                Some(SessionState::Done) => {}
                // No row, or a router that cannot be asked: the accepted stop is believed after
                // the grace. Only an explicit `running` keeps the hold.
                Some(SessionState::Unknown) | None if started.elapsed() >= STOP_GRACE => {}
                _ => continue,
            }
            self.end_session(conv_id, "stopped");
            return;
        }
    }

    pub(crate) fn end_session(self: &Arc<Self>, conv_id: &str, why: &'static str) {
        let model = self.with(|inner, _| {
            if inner.sched.release_session(conv_id) {
                inner.sessions.model(conv_id).map(str::to_owned)
            } else {
                None
            }
        });
        if let Some(model) = model {
            log(
                "gate.session_release",
                &[("model", model.into()), ("why", why.into())],
            );
            self.kick.notify_one();
        }
    }

    /// Reads the router's listing once and feeds it to the scheduler. A refused or failed
    /// connection marks the router unreachable at once; a slow or malformed answer counts as one
    /// failed listing (several in a row mark it unreachable).
    /// `true`: the router answered with a listing.
    pub(crate) async fn refresh_listing(self: &Arc<Self>) -> bool {
        enum Read {
            Listing(inference_admission::Listing),
            Unreachable,
            Failed,
        }
        // Numbered before the read starts, so an answer that arrives late is judged by when it
        // was asked for.
        let ticket = self.lock().sched.listing_requested();
        let uri = format!("{}/models", self.cfg.upstream);
        let request = self
            .maybe_with_no_persist(axum::http::Request::builder().method(Method::GET).uri(uri))
            .body(Body::empty());
        let read = match request {
            Ok(request) => {
                match tokio::time::timeout(Duration::from_secs(5), self.client.request(request))
                    .await
                {
                    Ok(Ok(response)) if response.status().is_success() => {
                        use http_body_util::BodyExt;
                        let limited =
                            http_body_util::Limited::new(response.into_body(), 8 * 1024 * 1024);
                        match tokio::time::timeout(Duration::from_secs(5), limited.collect()).await
                        {
                            Ok(Ok(collected)) => {
                                let raw = collected.to_bytes();
                                match inference_admission::parse_listing(&raw) {
                                    Some(listing) => {
                                        let parsed_caps = parse_listing_runtime_caps(&raw);
                                        for (id, has_vision, ctx_size) in parsed_caps {
                                            self.merge_listing_caps(&id, has_vision, ctx_size);
                                        }
                                        Read::Listing(listing)
                                    }
                                    None => Read::Failed,
                                }
                            }
                            _ => Read::Failed,
                        }
                    }
                    Ok(Err(err)) if err.is_connect() => Read::Unreachable,
                    _ => Read::Failed,
                }
            }
            Err(_) => Read::Failed,
        };
        let read_ok = matches!(read, Read::Listing(_));
        let mut spawn_props_for: Option<String> = None;
        self.with(|inner, now| match read {
            Read::Listing(listing) => {
                let applied = ticket > inner.sched.listing_ticket();
                if applied {
                    self.invalidate_non_loaded_caps_locked(inner, &listing);
                }
                inner.sched.observe_at(ticket, listing);
                if applied && (self.cfg.policy.reserve_user_slot || self.cfg.lane_slot_affinity) {
                    if let Some(holder) = inner.sched.strictly_loaded_holder().map(str::to_owned) {
                        let observed = inner
                            .model_caps
                            .get(&holder)
                            .is_some_and(|mc| mc.props_observed);
                        let neg_cached = inner
                            .props_neg_until
                            .get(&holder)
                            .is_some_and(|until| Instant::now() < *until);
                        if !observed && !neg_cached && !inner.props_refreshing.contains(&holder) {
                            inner.props_refreshing.insert(holder.clone());
                            spawn_props_for = Some(holder);
                        }
                    }
                }
            }
            Read::Unreachable => inner.sched.router_unreachable(now),
            Read::Failed => inner.sched.listing_failed(now),
        });
        if let Some(holder) = spawn_props_for {
            let gate = Arc::clone(self);
            tokio::spawn(async move {
                struct PropsRefreshGuard {
                    gate: Arc<Gate>,
                    canon: String,
                }
                impl Drop for PropsRefreshGuard {
                    fn drop(&mut self) {
                        self.gate.lock().props_refreshing.remove(&self.canon);
                    }
                }
                let _guard = PropsRefreshGuard {
                    gate: Arc::clone(&gate),
                    canon: holder.clone(),
                };
                let _ = gate.ensure_runtime_props(&holder).await;
                gate.with(|_, _| ());
            });
        }
        read_ok
    }

    /// `model` names a model or alias the router lists; reads the listing again once when the
    /// last one does not know it (a model added since). Such reads are shared
    /// (sbstndalton/noevia#2133): a request that arrives while one runs uses the next read that
    /// starts after it arrived, so a burst of unknown names is at most two router probes, and one
    /// more for each caller that leaves during its read.
    pub(crate) async fn known(self: &Arc<Self>, model: &str) -> bool {
        if self.lock().sched.knows(model) {
            return true;
        }
        let arrived = self.unknown_reads.load(Ordering::Acquire);
        let mut ended = self.unknown_read.lock().await;
        // A read started after this request arrived has ended: use it. One whose caller left never
        // gets to store its number.
        if *ended <= arrived {
            let number = self.unknown_reads.fetch_add(1, Ordering::AcqRel) + 1;
            self.refresh_listing().await;
            *ended = number;
        }
        self.lock().sched.knows(model)
    }

    /// [`Self::known`] for a request that waits at most `limit`; `None` when the listing takes longer
    /// (sbstndalton/noevia#4510). The read goes on without the request, so the next one has its answer.
    pub(crate) async fn known_within(
        self: &Arc<Self>,
        model: &str,
        limit: Duration,
    ) -> Option<bool> {
        if self.lock().sched.knows(model) {
            return Some(true);
        }
        let (gate, name) = (Arc::clone(self), model.to_owned());
        let mut read = Box::pin(async move { gate.known(&name).await });
        match tokio::time::timeout(limit, &mut read).await {
            Ok(known) => Some(known),
            Err(_) => {
                tokio::spawn(read);
                None
            }
        }
    }

    /// Reads the listing again when it does not list `name`, or when none was read yet.
    pub(crate) async fn read_listing_for(self: &Arc<Self>, name: &str) {
        if self.lock().sched.listing_ticket() == 0 {
            self.refresh_listing().await;
        }
        let _ = self.known(name).await;
    }

    fn admin(&self, headers: &HeaderMap) -> bool {
        let Some(token) = self.cfg.admin_token.as_deref() else {
            return false;
        };
        let mut values = headers.get_all("x-noevia-gate-admin").iter();
        let (Some(given), None) = (values.next(), values.next()) else {
            return false;
        };
        use subtle::ConstantTimeEq;
        let a = Sha256::digest(given.as_bytes());
        let b = Sha256::digest(token.as_bytes());
        a.as_slice().ct_eq(b.as_slice()).into()
    }

    /// Whether the caller proved a configured lane token or the admin token (noevia#4178).
    pub(crate) fn has_valid_token(&self, headers: &HeaderMap) -> bool {
        crate::queue::lane_of_request(self, headers) != crate::queue::Lane::Unproven
            || self.admin(headers)
    }
}

/// What a session lookup says about one conversation id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionState {
    /// A row for it is not done (a row without `is_done` counts as running).
    Running,
    /// Every row for it is done.
    Done,
    /// No row for it: the router may not have been able to ask (no change).
    Unknown,
}

/// Reads the router's session lookup answer (an array of `{conversation_id, is_done}`) for each
/// of `asked` (the router keys per-model variants as `<id>::<model>`). `None`: not a usable
/// answer.
pub(crate) fn session_states(answer: &[u8], asked: &[String]) -> Option<Vec<SessionState>> {
    let rows = serde_json::from_slice::<serde_json::Value>(answer).ok()?;
    let rows: Vec<(&str, bool)> = rows
        .as_array()?
        .iter()
        .filter_map(|row| {
            let id = row.get("conversation_id")?.as_str()?;
            let done = row
                .get("is_done")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            Some((id, done))
        })
        .collect();
    Some(
        asked
            .iter()
            .map(|id| {
                let mine: Vec<bool> = rows
                    .iter()
                    .filter(|(row_id, _)| {
                        *row_id == id.as_str()
                            || row_id
                                .strip_prefix(id.as_str())
                                .is_some_and(|rest| rest.starts_with("::"))
                    })
                    .map(|(_, done)| *done)
                    .collect();
                if mine.is_empty() {
                    SessionState::Unknown
                } else if mine.iter().all(|done| *done) {
                    SessionState::Done
                } else {
                    SessionState::Running
                }
            })
            .collect(),
    )
}

/// The scheduler's reading of the router's answer to an unload. Any answer means the router is
/// up; only a missing answer (`UnloadOutcome::Failed`, decided by the caller) suggests otherwise.
pub(crate) fn unload_outcome(status: u16) -> UnloadOutcome {
    match status {
        200..=299 => UnloadOutcome::Accepted,
        // The router answers 400 "model is not running" (or not found) when nothing is there.
        400 | 404 => UnloadOutcome::NotRunning,
        _ => UnloadOutcome::Refused,
    }
}

fn forget_lease(inner: &mut Inner, lease: LeaseKey) {
    inner.lane_by_lease.remove(&lease);
    if let Some(hash) = inner.hash_by_lease.remove(&lease) {
        inner.lease_by_hash.remove(&hash);
    }
}

/// Formats one JSON log object. Model ids, codes, counts and times only: never request content.
pub(crate) fn log_object(event: &str, fields: &[(&str, serde_json::Value)]) -> serde_json::Value {
    let mut line = serde_json::Map::new();
    line.insert("event".into(), event.into());
    for (key, value) in fields {
        line.insert((*key).to_owned(), value.clone());
    }
    serde_json::Value::Object(line)
}

/// One JSON log line. Model ids, codes, counts and times only: never request content.
pub(crate) fn log(event: &str, fields: &[(&str, serde_json::Value)]) {
    println!("{}", log_object(event, fields));
}

impl Gate {
    /// With the live status on, a ticket opens the feed of its request, so it stays out of the log.
    pub(crate) fn logs_tickets(&self) -> bool {
        self.live.is_none()
    }

    pub(crate) fn emit_log(&self, event: &str, fields: &[(&str, serde_json::Value)]) {
        let obj = log_object(event, fields);
        if let Some(sink) = &self.cfg.log_sink {
            sink(&obj);
        }
        println!("{obj}");
    }
}

/// A request in flight: counted until it is dropped (its response body ended or its client left).
/// A session request (one with a conversation id) whose client left before its answer ended may
/// go on generating in the router for a later resume, so its model is then held for the session
/// hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinishKind {
    /// Dropped before the response ended (client went away).
    ClientGone,
    /// Response body reached its end.
    Completed,
    /// Upstream failed or answered with a buffered error before streaming.
    UpstreamEnded,
    /// Terminated early by the gate's user-queued soft decode budget so a waiting user is
    /// admitted without holding the session slot.
    Preempted,
}

impl FinishKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::ClientGone => "client_gone",
            Self::Completed => "completed",
            Self::UpstreamEnded => "upstream_ended",
            Self::Preempted => "preempted",
        }
    }
}

/// Phase at which a client disconnect occurred, emitted on `gate.client_gone`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientGonePhase {
    /// Client disconnected while awaiting upstream response headers.
    AwaitHeaders,
    /// Client disconnected after upstream response headers arrived, before stream end.
    Streaming,
}

impl ClientGonePhase {
    const fn as_str(self) -> &'static str {
        match self {
            Self::AwaitHeaders => "await_headers",
            Self::Streaming => "streaming",
        }
    }
}

/// Whether the logged client label came from a valid single `X-Noevia-Client` header or the
/// default fallback (`"relay"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientSource {
    Header,
    Default,
}

impl ClientSource {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::Default => "default",
        }
    }
}

pub(crate) struct InflightGuard {
    gate: Arc<Gate>,
    ticket: Option<Ticket>,
    /// The request's class, authenticated lane, client label and ticket id, and when it was
    /// admitted (the gate's clock).
    class: Priority,
    lane: queue::Lane,
    client: String,
    client_source: ClientSource,
    ticket_id: Option<String>,
    admitted_at: u64,
    /// The conversation id of a session generation.
    session: Option<String>,
    /// The conversation id of a resume: its end means the generation ended.
    resume_of: Option<String>,
    /// Whether this request is a chat/completion path eligible for user-queued decode budgeting.
    allow_decode_budget: bool,
    /// Authenticated/effective lane label for cache-stat logging.
    affinity_lane: prefill_policy::AffinityLane,
    /// Gate-reserved RAII slot lease released automatically on drop.
    reserved_slot: Option<SlotLease>,
    /// Requested `id_slot` sent upstream (for `INFERENCE_GATE_LOG_CACHE_STATS`).
    slot_requested: Option<usize>,
    /// Numeric-only prompt-cache stats parsed from the upstream response.
    cache_stats: prefill_policy::CacheStats,
    phase: ClientGonePhase,
    finish: FinishKind,
    /// Keeps the per-connection EOF/RST watcher active until this guarded request ends or drops.
    eof_watch: Option<eof_watch::EofWatchGuard>,
    /// Its live status, while that is switched on.
    live: Option<live::LiveCall>,
}

impl InflightGuard {
    pub(crate) fn new(gate: Arc<Gate>, ticket: Ticket) -> Self {
        let admitted_at = gate.now();
        Self {
            gate,
            ticket: Some(ticket),
            class: Priority::default(),
            lane: queue::Lane::Unproven,
            client: "relay".to_owned(),
            client_source: ClientSource::Default,
            ticket_id: None,
            admitted_at,
            session: None,
            resume_of: None,
            allow_decode_budget: false,
            affinity_lane: prefill_policy::AffinityLane::Background,
            reserved_slot: None,
            slot_requested: None,
            cache_stats: prefill_policy::CacheStats::default(),
            phase: ClientGonePhase::AwaitHeaders,
            finish: FinishKind::ClientGone,
            eof_watch: None,
            live: None,
        }
    }

    /// Starts the live status of this chat request, followed (`turn`) or not.
    pub(crate) fn begin_live(&mut self, turn: Option<live::Turn>) {
        if let (Some(live), Some(ticket)) = (&self.gate.live, &self.ticket) {
            let inner = self.gate.lock();
            self.live = Some(live.run(&inner.sched, &ticket.model, ticket.class, turn));
        }
    }

    pub(crate) fn live(&mut self) -> Option<&mut live::LiveCall> {
        self.live.as_mut()
    }

    pub(crate) fn live_ref(&self) -> Option<&live::LiveCall> {
        self.live.as_ref()
    }

    /// Whether this request runs at `Priority::User` — either by its request class or by its
    /// scheduler ticket (e.g., a `Priority::User`-leased turn that omitted `x-noevia-class: user`).
    fn is_user_priority(&self) -> bool {
        self.class == Priority::User
            || self
                .ticket
                .as_ref()
                .is_some_and(|t| t.class == Priority::User)
    }

    /// Whether this request is eligible for opt-in soft decode preemption when a user queues.
    ///
    /// Returns `false` for both `Priority::User` (owner turns, including user-leased turns without
    /// a repeated class header) and `Lane::HermesAgent` (Novie is never preempted mid-reply).
    /// Returns `true` only for lower automated (`Lane::Agent`) and `Background`/`Unproven` lanes.
    pub(crate) fn is_preemptible(&self) -> bool {
        !self.is_user_priority() && self.lane != queue::Lane::HermesAgent
    }

    /// Marks this request as a chat/completion response eligible for the opt-in user-queued soft
    /// decode budget (when enabled and preemptible).
    pub(crate) fn enable_decode_budget(&mut self) {
        if self.is_preemptible() && self.gate.cfg.user_queued_decode_budget_secs > 0 {
            self.allow_decode_budget = true;
        }
    }

    /// Returns `(watch_rx, budget_secs, budget_tokens, tool_grace_secs)` when decode budgeting is
    /// active for this request; `None` when disabled (default) or ineligible.
    pub(crate) fn decode_budget_params(
        &self,
    ) -> Option<(tokio::sync::watch::Receiver<bool>, u64, u64, u64)> {
        if !self.allow_decode_budget
            || !self.is_preemptible()
            || self.gate.cfg.user_queued_decode_budget_secs == 0
        {
            return None;
        }
        Some((
            self.gate.subscribe_user_waiting(),
            self.gate.cfg.user_queued_decode_budget_secs,
            self.gate.cfg.user_queued_decode_budget_tokens,
            self.gate.cfg.user_queued_tool_grace_secs,
        ))
    }

    /// Records the authenticated/effective request lane (used to exempt `Lane::HermesAgent` from
    /// soft decode preemption).
    pub(crate) fn with_lane(mut self, lane: queue::Lane) -> Self {
        self.lane = lane;
        self
    }

    /// Records the request's class and ticket id: its service time feeds the wait estimates, and
    /// its ticket reads `prefill` until its answer starts.
    pub(crate) fn with_meta(mut self, meta: ArrivalMeta) -> Self {
        self.class = meta.class;
        if let Some(id) = meta.ticket {
            self.gate.lock().prefill.insert(id.clone());
            self.ticket_id = Some(id);
        }
        self
    }

    /// Records the already-sanitised `X-Noevia-Client` label and its source for `gate.done`.
    pub(crate) fn with_client(mut self, client: String, client_source: ClientSource) -> Self {
        self.client = client;
        self.client_source = client_source;
        self
    }

    /// Sets the effective affinity lane label for cache-stat logging.
    pub(crate) fn set_affinity_lane(&mut self, lane: prefill_policy::AffinityLane) {
        self.affinity_lane = lane;
    }

    /// Attaches an RAII [`SlotLease`] so `Drop` releases it back to `Inner::slot_busy`.
    pub(crate) fn set_slot_lease(&mut self, lease: SlotLease) {
        self.reserved_slot = Some(lease);
    }

    /// Stores the `id_slot` requested upstream (for `INFERENCE_GATE_LOG_CACHE_STATS`).
    pub(crate) fn set_slot_requested(&mut self, slot: Option<usize>) {
        self.slot_requested = slot;
    }

    /// Stores numeric-only cache statistics parsed from the upstream response.
    pub(crate) fn set_cache_stats(&mut self, stats: prefill_policy::CacheStats) {
        self.cache_stats = stats;
    }

    /// Whether `INFERENCE_GATE_LOG_CACHE_STATS` is active for this gate.
    pub(crate) fn log_cache_stats(&self) -> bool {
        self.gate.cfg.log_cache_stats
    }

    /// Attaches the per-connection EOF/RST watcher guard so it stays active through retries and
    /// response streaming until this `InflightGuard` completes or drops.
    pub(crate) fn attach_eof_watch(&mut self, guard: eof_watch::EofWatchGuard) {
        self.eof_watch = Some(guard);
    }

    /// Upstream response headers arrived; any subsequent client drop occurs in `streaming`.
    pub(crate) fn mark_headers_received(&mut self) {
        self.phase = ClientGonePhase::Streaming;
    }

    /// The router answered: the request is no longer in its prefill.
    pub(crate) fn mark_streaming(&mut self) {
        if let Some(id) = self.ticket_id.as_deref() {
            self.gate.lock().prefill.remove(id);
        }
        if let Some(live) = self.live.as_mut() {
            live.word(None);
        }
    }

    /// The model the request runs on.
    pub(crate) fn model(&self) -> Option<&str> {
        self.ticket.as_ref().map(|t| t.model.as_str())
    }

    /// Marks the request as a generation of the resumable session `conv_id`.
    pub(crate) fn set_session(&mut self, conv_id: String) {
        self.session = Some(conv_id);
    }

    /// Marks the request as a resume of session `conv_id`.
    pub(crate) fn set_resume_of(&mut self, conv_id: String) {
        self.resume_of = Some(conv_id);
    }

    /// The router did not answer the resume with the session's event stream (for example the
    /// offset was lost, or the owning model is loading): its end says nothing about the
    /// generation.
    pub(crate) fn clear_resume_of(&mut self) {
        self.resume_of = None;
    }

    /// The response body reached its end.
    pub(crate) fn complete(&mut self) {
        self.finish = FinishKind::Completed;
    }

    /// The upstream failed or returned a buffered error before streaming; the client did not abort.
    pub(crate) fn mark_upstream_ended(&mut self) {
        if self.finish != FinishKind::Completed {
            self.finish = FinishKind::UpstreamEnded;
        }
    }

    /// The gate terminated this stream early because a user was queued and the soft decode budget
    /// expired; `drop` releases the slot immediately without activating a `hold_session`.
    pub(crate) fn mark_preempted(&mut self) {
        if self.finish != FinishKind::Completed {
            self.finish = FinishKind::Preempted;
        }
    }
}

/// Standalone RAII lease for one count in `Inner::slot_busy[model][slot]`.
///
/// Released on every exit path (normal completion, early return, error, future cancellation,
/// retry, or client disconnect). Carries the `(model_gen, global_gen)` captured at acquisition
/// so a stale lease dropped after an unload/reload cannot decrement a post-reload reservation.
pub(crate) struct SlotLease {
    gate: Arc<Gate>,
    model: String,
    slot: usize,
    model_gen: u64,
    global_gen: u64,
}

impl Drop for SlotLease {
    fn drop(&mut self) {
        let mut inner = self.gate.lock();
        if inner.slot_busy_global_gen != self.global_gen {
            return;
        }
        let cur_model_gen = *inner.slot_busy_gen.get(&self.model).unwrap_or(&0);
        if cur_model_gen != self.model_gen {
            return;
        }
        if let Some(slots) = inner.slot_busy.get_mut(&self.model) {
            if let Some(count) = slots.get_mut(&self.slot) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    slots.remove(&self.slot);
                }
            }
            if slots.is_empty() {
                inner.slot_busy.remove(&self.model);
            }
        }
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        let _ = self.reserved_slot.take();
        let live = self.live.take();
        if let Some(ticket) = self.ticket.take() {
            let completed = self.finish == FinishKind::Completed;
            let client_gone = self.finish == FinishKind::ClientGone;
            let preempted = self.finish == FinishKind::Preempted;
            let detached = if completed || preempted {
                None
            } else {
                self.session.take()
            };
            let total_ms = self.gate.with(|inner, now| {
                inner.sched.finish(now, &ticket);
                if let Some(id) = &self.ticket_id {
                    inner.prefill.remove(id);
                }
                let elapsed = now.saturating_sub(self.admitted_at);
                if completed {
                    inner.sched.record_service(self.class, elapsed);
                }
                if let Some(conv_id) = &detached {
                    inner.sched.hold_session(now, conv_id, &ticket.model);
                }
                elapsed
            });
            // Only now: whoever reads that it is over finds the slot free.
            if let Some(live) = live {
                live.conclude(self.finish);
            }
            if client_gone {
                let gone_fields: Vec<(&str, serde_json::Value)> = vec![
                    ("class", ticket.class.as_str().into()),
                    ("client", self.client.as_str().into()),
                    ("client_source", self.client_source.as_str().into()),
                    ("model", ticket.model.as_str().into()),
                    ("phase", self.phase.as_str().into()),
                    ("elapsed_ms", total_ms.into()),
                ];
                self.gate.emit_log("gate.client_gone", &gone_fields);
            }
            let mut done_fields: Vec<(&str, serde_json::Value)> = vec![
                ("class", ticket.class.as_str().into()),
                ("client", self.client.as_str().into()),
                ("client_source", self.client_source.as_str().into()),
                ("model", ticket.model.as_str().into()),
                ("total_ms", total_ms.into()),
                ("client_gone", client_gone.into()),
                ("finish", self.finish.as_str().into()),
            ];
            if preempted {
                done_fields.push(("yielded_for_user", true.into()));
            }
            if let Some(id) = self
                .ticket_id
                .as_deref()
                .filter(|_| self.gate.logs_tickets())
            {
                done_fields.push(("ticket", id.into()));
            }
            if self.gate.cfg.log_cache_stats {
                let opt_u64 = |v: Option<u64>| match v {
                    Some(n) => serde_json::Value::from(n),
                    None => serde_json::Value::Null,
                };
                let opt_usize = |v: Option<usize>| match v {
                    Some(n) => serde_json::Value::from(n as u64),
                    None => serde_json::Value::Null,
                };
                let opt_f64 = |v: Option<f64>| match v.filter(|x| x.is_finite()) {
                    Some(n) => serde_json::Number::from_f64(n)
                        .map_or(serde_json::Value::Null, serde_json::Value::Number),
                    None => serde_json::Value::Null,
                };
                done_fields.push(("lane", self.affinity_lane.label().into()));
                done_fields.push(("slot_requested", opt_usize(self.slot_requested)));
                done_fields.push(("slot_served", opt_usize(self.cache_stats.slot_served)));
                done_fields.push(("prompt_tokens", opt_u64(self.cache_stats.prompt_tokens)));
                done_fields.push(("cache_n", opt_u64(self.cache_stats.cache_n)));
                done_fields.push(("prefill_ms", opt_f64(self.cache_stats.prefill_ms)));
                done_fields.push(("decode_ms", opt_f64(self.cache_stats.decode_ms)));
                done_fields.push((
                    "cache_hit_ratio",
                    opt_f64(self.cache_stats.cache_hit_ratio()),
                ));
            }
            self.gate.emit_log("gate.done", &done_fields);
            // The generation reached its end (directly or through a resume): no hold is needed.
            if completed || preempted {
                let why = if preempted { "preempted" } else { "ended" };
                for conv_id in [self.session.take(), self.resume_of.take()]
                    .into_iter()
                    .flatten()
                {
                    self.gate.end_session(&conv_id, why);
                }
            }
            if detached.is_some() {
                log(
                    "gate.session_hold",
                    &[("model", ticket.model.as_str().into())],
                );
            }
        }
    }
}

/// A waiter: cancelled when dropped before its answer arrived (its client went away). An answer
/// that arrived but was never read is given back.
pub(crate) struct WaitGuard {
    gate: Arc<Gate>,
    key: WaiterKey,
    rx: Option<oneshot::Receiver<Outcome>>,
}

impl WaitGuard {
    async fn wait(&mut self, limit: Duration) -> Option<Outcome> {
        let rx = self.rx.as_mut()?;
        let outcome = tokio::time::timeout(limit, rx).await.ok()?.ok();
        if outcome.is_some() {
            self.rx = None;
        }
        outcome
    }
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        let Some(mut rx) = self.rx.take() else {
            return;
        };
        let key = self.key;
        self.gate.with(|inner, now| {
            inner.waiters.remove(&key);
            inner.waiter_log.remove(&key);
            inner.sched.cancel(key);
            if let Ok(Outcome::Granted(grant, _)) = rx.try_recv() {
                match grant {
                    Grant::Request(ticket) => inner.sched.finish(now, &ticket),
                    Grant::Lease(lease) => {
                        inner.sched.cancel_lease(lease);
                        forget_lease(inner, lease);
                    }
                }
            }
        });
    }
}

/// Serves the gate on `listener` until `shutdown` completes.
pub async fn run(
    listener: tokio::net::TcpListener,
    config: GateConfig,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    run_with_splitter(listener, config, shutdown, eof_watch::split_peer_probe).await
}

fn spawn_unwatched_connection(
    app: Router,
    stream: tokio::net::TcpStream,
    header_read_timeout: Duration,
    graceful: &hyper_util::server::graceful::GracefulShutdown,
    permit: tokio::sync::OwnedSemaphorePermit,
) {
    let service = hyper_util::service::TowerToHyperService::new(app);
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(header_read_timeout);
    let connection = builder.serve_connection(hyper_util::rt::TokioIo::new(stream), service);
    let watched = graceful.watch(connection);
    tokio::spawn(async move {
        let _ = watched.await;
        drop(permit);
    });
}

fn record_eof_watch_dup_failure(
    gate: &Gate,
    dup_backoff: &mut eof_watch::DupBackoff,
    fallback: &'static str,
) -> Duration {
    let total = {
        let mut inner = gate.lock();
        let entry = inner
            .gate_refusals
            .entry("eof_watch_dup_failed")
            .or_insert(0);
        *entry += 1;
        *entry
    };
    let (backoff, maybe_count) = dup_backoff.on_failure(std::time::Instant::now());
    if let Some(count) = maybe_count {
        let backoff_ms =
            u64::try_from(backoff.as_millis()).unwrap_or(eof_watch::DUP_BACKOFF_MAX_MS);
        gate.emit_log(
            "gate.eof_watch_dup_failed",
            &[
                ("count", count.into()),
                ("total", total.into()),
                ("backoff_ms", backoff_ms.into()),
                ("fallback", fallback.into()),
            ],
        );
    }
    backoff
}

async fn run_with_splitter(
    listener: tokio::net::TcpListener,
    mut config: GateConfig,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    split_probe: impl Fn(tokio::net::TcpStream) -> std::io::Result<eof_watch::PeerSplit>,
) -> std::io::Result<()> {
    let requested_eof_watch_ms = config.eof_watch_ms;
    config.eof_watch_ms = eof_watch::clamp_eof_watch_ms(requested_eof_watch_ms);
    let gate = Gate::new(config);
    if requested_eof_watch_ms != gate.cfg.eof_watch_ms {
        gate.emit_log(
            "gate.eof_watch_ms_clamped",
            &[
                ("requested", requested_eof_watch_ms.into()),
                ("effective", gate.cfg.eof_watch_ms.into()),
            ],
        );
    }
    gate.refresh_listing().await;
    let ticker = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(gate.cfg.tick);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                gate.with(|_, _| ());
                if let Some(live) = &gate.live {
                    live.sweep(&gate.lock());
                }
            }
        })
    };
    let session_checker = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(gate.cfg.session_check_interval);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                gate.check_sessions().await;
            }
        })
    };
    let poller = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            loop {
                let busy = {
                    let inner = gate.lock();
                    inner.sched.switching()
                        || inner.sched.waiting() > 0
                        || inner.sched.router_down()
                        || inner.sched.owner_activity_unknown()
                };
                let wait = if busy {
                    gate.cfg.listing_busy_interval
                } else {
                    gate.cfg.listing_idle_interval
                };
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = gate.kick.notified() => {}
                }
                gate.refresh_listing().await;
            }
        })
    };
    let start_fields = gate_start_fields(&gate.cfg);
    log("gate.start", &start_fields);
    let app = Router::new().fallback(handle).with_state(Arc::clone(&gate));
    // Served connection by connection so that a client must send its headers in time and the
    // number of open connections is bounded (one past the limit is closed at once).
    let connections = Arc::new(Semaphore::new(
        gate.cfg.max_connections.clamp(1, Semaphore::MAX_PERMITS),
    ));
    let graceful = hyper_util::server::graceful::GracefulShutdown::new();
    let mut dup_backoff = eof_watch::DupBackoff::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let stream = match accepted {
                    Ok((stream, _)) => stream,
                    Err(_) => {
                        // Out of descriptors or a transient accept error: back off briefly.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let Ok(permit) = Arc::clone(&connections).try_acquire_owned() else {
                    *gate.lock().gate_refusals.entry("connection_limit").or_insert(0) += 1;
                    drop(stream);
                    continue;
                };
                let _ = stream.set_nodelay(true);
                let eof_watch_ms = gate.cfg.eof_watch_ms;
                if eof_watch_ms == 0 {
                    spawn_unwatched_connection(
                        app.clone(),
                        stream,
                        gate.cfg.header_read_timeout,
                        &graceful,
                        permit,
                    );
                } else {
                    match split_probe(stream) {
                        Ok(eof_watch::PeerSplit::Watched(stream, probe)) => {
                            dup_backoff.on_success();
                            let handle = eof_watch::EofWatchHandle::new();
                            let service = InjectEofWatch {
                                inner: hyper_util::service::TowerToHyperService::new(app.clone()),
                                handle: handle.clone(),
                            };
                            let mut builder = hyper::server::conn::http1::Builder::new();
                            builder
                                .timer(hyper_util::rt::TokioTimer::new())
                                .header_read_timeout(gate.cfg.header_read_timeout);
                            let connection = builder
                                .serve_connection(hyper_util::rt::TokioIo::new(stream), service);
                            let watched = graceful.watch(connection);
                            let poll_interval = Duration::from_millis(eof_watch_ms);
                            tokio::spawn(async move {
                                tokio::select! {
                                    _ = watched => {}
                                    () = eof_watch::watch_peer_eof(probe, handle, poll_interval) => {}
                                }
                                drop(permit);
                            });
                        }
                        Ok(eof_watch::PeerSplit::Unwatched(stream)) => {
                            let backoff =
                                record_eof_watch_dup_failure(&gate, &mut dup_backoff, "unwatched");
                            // Prefer serving the connection unwatched over dropping a healthy peer.
                            spawn_unwatched_connection(
                                app.clone(),
                                stream,
                                gate.cfg.header_read_timeout,
                                &graceful,
                                permit,
                            );
                            tokio::select! {
                                () = tokio::time::sleep(backoff) => {}
                                () = &mut shutdown => break,
                            }
                        }
                        Err(_) => {
                            let backoff =
                                record_eof_watch_dup_failure(&gate, &mut dup_backoff, "dropped");
                            drop(permit);
                            tokio::select! {
                                () = tokio::time::sleep(backoff) => {}
                                () = &mut shutdown => break,
                            }
                        }
                    }
                }
            }
            () = &mut shutdown => break,
        }
    }
    drop(listener);
    // Open event streams would hold a graceful shutdown forever: bounded.
    let _ = tokio::time::timeout(Duration::from_secs(10), graceful.shutdown()).await;
    ticker.abort();
    poller.abort();
    session_checker.abort();
    Ok(())
}

struct InjectEofWatch<S> {
    inner: S,
    handle: eof_watch::EofWatchHandle,
}

impl<S, B> hyper::service::Service<hyper::Request<B>> for InjectEofWatch<S>
where
    S: hyper::service::Service<hyper::Request<B>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn call(&self, mut req: hyper::Request<B>) -> Self::Future {
        req.extensions_mut().insert(self.handle.clone());
        self.inner.call(req)
    }
}

async fn handle(State(gate): State<Arc<Gate>>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    if path == "/gate/v1" || path.starts_with("/gate/v1/") {
        return leases::gate_endpoint(gate, request).await;
    }
    if path == "/internal/queue" && request.method() == Method::GET {
        return queue::queue_endpoint(&gate, request.headers(), request.uri().query());
    }
    forward::proxy(gate, request).await
}

/// Buffered-body KiB held by queued requests, given back when the wait ends however it ends.
struct QueuedBytes {
    gate: Arc<Gate>,
    kib: usize,
}

impl Drop for QueuedBytes {
    fn drop(&mut self) {
        let mut inner = self.gate.lock();
        inner.queued_kib = inner.queued_kib.saturating_sub(self.kib);
    }
}

/// The class of an admitted request with the ticket the scheduler gave it (`None` when the ticket it
/// named was not free: such a request is not tracked by it).
fn claimed_meta(meta: &ArrivalMeta, ticket: &inference_admission::Ticket) -> ArrivalMeta {
    ArrivalMeta {
        ticket: ticket.claimed.clone(),
        ..meta.clone()
    }
}

/// Admits a request that may load or run on `model` (waiting if it must), or refuses it.
/// `Ok(None)`: it cannot load or use the slot and is forwarded without being counted.
/// `following`: `model` is the active-model alias, so the guard names the model it was admitted
/// on; whether the request may wake that model.
/// `body_kib` is its buffered body: waiting requests may hold at most half of the gate's body
/// buffer, so they can never starve the requests already admitted.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn admit_request(
    gate: &Arc<Gate>,
    model: &str,
    autoload: bool,
    lease: Option<LeaseKey>,
    max_wait_ms: u64,
    body_kib: usize,
    by_hold: Option<HoldKey>,
    meta: ArrivalMeta,
    lane: queue::Lane,
    client: &str,
    client_source: ClientSource,
    following: Option<bool>,
    turn: Option<&live::Turn>,
) -> Result<Option<InflightGuard>, Refusal> {
    let wait = Duration::from_millis(max_wait_ms.min(gate.cfg.admission.max_wait_ms));
    let started = tokio::time::Instant::now();
    if following.is_none() {
        match gate.known_within(model, wait).await {
            Some(true) => {}
            Some(false) => return Err(Refusal::ModelNotFound),
            None => return Err(Refusal::EngineUnavailable),
        }
    }
    let queued_cap = gate.buffer_permits / 2;
    let (arrival, rx, queued_bytes, claimed_ticket) = loop {
        if gate.cfg.policy.reserve_user_slot || gate.cfg.lane_slot_affinity {
            let runs_on = match following {
                None => Some(model.to_owned()),
                Some(_) => gate.lock().sched.loaded_chat_model().map(str::to_owned),
            };
            if let Some(runs_on) = runs_on.filter(|m| gate.is_model_loaded(m)) {
                let _ = gate.ensure_runtime_props(&runs_on).await;
            }
        }
        // Time spent reading the listing or waiting out a maintenance hold counts against the
        // request's wait limit.
        let left = wait_left(max_wait_ms, started);
        let attempt = gate.with(|inner, now| {
            let claimed_ticket = meta
                .ticket
                .as_deref()
                .filter(|t| lease.is_none() && !inner.sched.ticket_in_use(t))
                .map(str::to_owned);
            let mut arrival = if let Some(may_wake) = following {
                inner
                    .sched
                    .arrive_following(now, may_wake, left, by_hold, meta.ticket.as_deref())
            } else if autoload {
                inner.sched.arrive_meta(
                    now,
                    model,
                    WaitKind::Request,
                    lease,
                    left,
                    by_hold,
                    meta.clone(),
                )
            } else {
                inner
                    .sched
                    .arrive_without_autoload_meta(now, model, lease, left, by_hold, &meta)
            };
            let mut queued_bytes = None;
            // The current hold's own requests are not counted against the queued share: other
            // clients waiting out the hold may fill it, and must not lock the holder out.
            let holder = by_hold.is_some_and(|k| inner.sched.hold_live(now, k));
            if let Arrival::Queued { waiter, .. } = &arrival {
                if !holder && inner.queued_kib.saturating_add(body_kib) > queued_cap {
                    inner.sched.cancel(*waiter);
                    arrival = Arrival::Refused(Refusal::GateBusy);
                } else {
                    inner.queued_kib += body_kib;
                    queued_bytes = Some(QueuedBytes {
                        gate: Arc::clone(gate),
                        kib: body_kib,
                    });
                    inner.waiter_log.insert(
                        *waiter,
                        WaiterLog {
                            class: meta.class,
                            client: client.to_owned(),
                            by_hold: by_hold.is_some(),
                            owner_hold: by_hold.is_none()
                                && inner.sched.waits_for_owner_hold(now, *waiter),
                            turn: None,
                        },
                    );
                    if let Some(turn) = turn {
                        turn.queued(*waiter);
                    }
                }
            }
            let rx = match &arrival {
                Arrival::Queued { waiter, .. } => {
                    let (tx, rx) = oneshot::channel();
                    inner.waiters.insert(*waiter, tx);
                    Some(rx)
                }
                _ => None,
            };
            (arrival, rx, queued_bytes, claimed_ticket)
        });
        if !matches!(attempt.0, Arrival::Refused(Refusal::MaintenanceHeld)) {
            break attempt;
        }
        // Another client holds the engine for maintenance: wait for its end, then ask again. The
        // wait is counted like a queued one (body KiB, waiter limit) so waiting requests cannot
        // take the buffer the holder's own requests need.
        let Some(_waiting) = HoldWaiter::take(gate, body_kib) else {
            gate.count_refusal(Refusal::GateBusy);
            return Err(Refusal::GateBusy);
        };
        if let Some(turn) = turn {
            turn.held();
        }
        if !wait_for_hold_end(gate, wait.saturating_sub(started.elapsed())).await {
            gate.count_refusal(Refusal::MaintenanceHeld);
            return Err(Refusal::MaintenanceHeld);
        }
    };
    match arrival {
        Arrival::Pass => Ok(None),
        Arrival::Admitted(inference_admission::Admission::Request(ticket)) => {
            let meta = claimed_meta(&meta, &ticket);
            Ok(Some(
                InflightGuard::new(Arc::clone(gate), ticket)
                    .with_meta(meta)
                    .with_lane(lane)
                    .with_client(client.to_owned(), client_source),
            ))
        }
        Arrival::Admitted(inference_admission::Admission::Lease(_)) => Err(Refusal::InvalidLease),
        Arrival::Refused(refusal) => Err(refusal),
        Arrival::Queued { waiter, position } => {
            let _queued_bytes = queued_bytes;
            let mut fields: Vec<(&str, serde_json::Value)> = vec![
                ("model", model.into()),
                ("position", position.into()),
                ("class", meta.class.as_str().into()),
                ("client", client.into()),
            ];
            if let Some(id) = claimed_ticket.as_deref().filter(|_| gate.logs_tickets()) {
                fields.push(("ticket", id.into()));
            }
            gate.emit_log("gate.queue", &fields);
            let mut guard = WaitGuard {
                gate: Arc::clone(gate),
                key: waiter,
                rx,
            };
            // The scheduler answers by the deadline; the extra second only guards against a
            // stalled clock.
            let limit = Duration::from_millis(max_wait_ms.min(gate.cfg.admission.max_wait_ms))
                + Duration::from_secs(1);
            match guard.wait(limit).await {
                Some(Outcome::Granted(Grant::Request(ticket), _)) => {
                    let meta = claimed_meta(&meta, &ticket);
                    Ok(Some(
                        InflightGuard::new(Arc::clone(gate), ticket)
                            .with_meta(meta)
                            .with_lane(lane)
                            .with_client(client.to_owned(), client_source),
                    ))
                }
                Some(Outcome::Granted(Grant::Lease(lease), _)) => {
                    gate.with(|inner, _| {
                        inner.sched.cancel_lease(lease);
                        forget_lease(inner, lease);
                    });
                    Err(Refusal::InvalidLease)
                }
                Some(Outcome::Rejected(refusal)) => Err(refusal),
                None => Err(Refusal::QueueTimeout),
            }
        }
    }
}

/// A request or lease request waiting out a maintenance hold: counted in the queued body KiB and
/// against the waiter limit until it is dropped.
pub(crate) struct HoldWaiter {
    gate: Arc<Gate>,
    kib: usize,
}

impl HoldWaiter {
    /// `None` when the queued body share or the waiter limit is used up (the caller answers
    /// `gate_busy`, as for a full queue).
    pub(crate) fn take(gate: &Arc<Gate>, kib: usize) -> Option<Self> {
        let mut inner = gate.lock();
        let waiters = inner.sched.waiting().saturating_add(inner.hold_waiters);
        if inner.queued_kib.saturating_add(kib) > gate.buffer_permits / 2
            || waiters >= gate.cfg.admission.max_waiters
        {
            return None;
        }
        inner.queued_kib += kib;
        inner.hold_waiters += 1;
        Some(HoldWaiter {
            gate: Arc::clone(gate),
            kib,
        })
    }
}

impl Drop for HoldWaiter {
    fn drop(&mut self) {
        let mut inner = self.gate.lock();
        inner.queued_kib = inner.queued_kib.saturating_sub(self.kib);
        inner.hold_waiters = inner.hold_waiters.saturating_sub(1);
    }
}

/// Waits until no maintenance hold is held, for at most `limit`. `false`: one is still held.
pub(crate) async fn wait_for_hold_end(gate: &Arc<Gate>, limit: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        // Registered before the check, so an end between the check and the wait is not missed.
        let ended = gate.hold_ended.notified();
        tokio::pin!(ended);
        ended.as_mut().enable();
        if !gate.lock().sched.held() {
            return true;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return false;
        }
        // The idle expiry is noticed on a tick: wake at least that often.
        let nap = (deadline - now).min(gate.cfg.tick.max(Duration::from_millis(10)) * 5);
        tokio::select! {
            () = &mut ended => {}
            () = tokio::time::sleep(nap) => {}
        }
    }
}

/// Parses `X-Noevia-Maintenance`: absent (`false`), or exactly one 32-character lowercase hex token
/// that names the live maintenance hold (`true`).
pub(crate) fn hold_from_headers(
    gate: &Arc<Gate>,
    headers: &HeaderMap,
) -> Result<Option<HoldKey>, Refusal> {
    let mut values = headers.get_all("x-noevia-maintenance").iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(Refusal::InvalidHold);
    }
    let token = value.to_str().map_err(|_| Refusal::InvalidHold)?;
    if !valid_token(token) {
        return Err(Refusal::InvalidHold);
    }
    let hash = token_hash(token);
    let now = gate.now();
    let inner = gate.lock();
    match inner.hold {
        // The key, not a flag: the scheduler compares it with the hold held when the request is
        // admitted, which may have changed while it waited.
        Some((held, key)) if held == hash && inner.sched.hold_live(now, key) => Ok(Some(key)),
        // Another live hold: this token is not it.
        Some((_, key)) if inner.sched.hold_live(now, key) => Err(Refusal::HoldUnknown),
        // No hold at all (the gate restarted, or the hold ended): a well-formed token names nothing,
        // so the request is admitted as anyone's would be.
        _ => Ok(None),
    }
}

/// Hashes a lease token for lookup (the token itself is never stored).
pub(crate) fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Parses `X-Noevia-Lease`: absent, or exactly one 32-character lowercase hex token that names a
/// live lease.
pub(crate) fn lease_from_headers(
    gate: &Arc<Gate>,
    headers: &HeaderMap,
) -> Result<Option<LeaseKey>, Refusal> {
    let mut values = headers.get_all("x-noevia-lease").iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(Refusal::InvalidLease);
    }
    let token = value.to_str().map_err(|_| Refusal::InvalidLease)?;
    if !valid_token(token) {
        return Err(Refusal::InvalidLease);
    }
    let hash = token_hash(token);
    let inner = gate.lock();
    inner
        .lease_by_hash
        .get(&hash)
        .copied()
        .map(Some)
        .ok_or(Refusal::LeaseUnknown)
}

pub(crate) fn valid_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What is left of a wait limit that began at `since`, at least 1 ms.
pub(crate) fn wait_left(max_wait_ms: u64, since: tokio::time::Instant) -> u64 {
    let waited = u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX);
    max_wait_ms.saturating_sub(waited).max(1)
}

/// `X-Noevia-Max-Wait-Ms`: absent (the configured maximum) or 1 to 86 400 000.
pub(crate) fn max_wait_from_headers(gate: &Gate, headers: &HeaderMap) -> Result<u64, Refusal> {
    let mut values = headers.get_all("x-noevia-max-wait-ms").iter();
    let Some(value) = values.next() else {
        return Ok(gate.cfg.admission.max_wait_ms);
    };
    if values.next().is_some() {
        return Err(Refusal::InvalidWait);
    }
    let parsed = value
        .to_str()
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| (1..=86_400_000).contains(v))
        .ok_or(Refusal::InvalidWait)?;
    Ok(parsed.min(gate.cfg.admission.max_wait_ms))
}

pub(crate) fn valid_client_label(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 24
        && v.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// A short client label for logs (`[a-z0-9-]`, at most 24 characters), or `relay`, paired with
/// whether it came from a valid single `X-Noevia-Client` header or the default fallback.
/// Repeated headers are ambiguous and fall back to `("relay", ClientSource::Default)`.
pub(crate) fn client_label_with_source(headers: &HeaderMap) -> (String, ClientSource) {
    match crate::queue::single(headers, "x-noevia-client").filter(|v| valid_client_label(v)) {
        Some(label) => (label.to_owned(), ClientSource::Header),
        None => ("relay".to_owned(), ClientSource::Default),
    }
}

/// A short client label for logs (`[a-z0-9-]`, at most 24 characters), or `relay`.
/// Repeated headers are ambiguous and fall back to `relay`.
pub(crate) fn client_label(headers: &HeaderMap) -> String {
    client_label_with_source(headers).0
}

fn parse_props_runtime_caps(v: &serde_json::Value) -> ModelRuntimeCaps {
    let props_has_vision = v
        .get("modalities")
        .and_then(|m| m.get("vision"))
        .and_then(serde_json::Value::as_bool);
    let caps = v
        .get("chat_template_caps")
        .and_then(serde_json::Value::as_object);
    let supports_tools = caps
        .and_then(|c| c.get("supports_tools"))
        .and_then(serde_json::Value::as_bool);
    let supports_preserve_reasoning = caps
        .and_then(|c| c.get("supports_preserve_reasoning"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let props_ctx_size = v
        .get("default_generation_settings")
        .and_then(|d| d.get("n_ctx"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0);
    let props_total_slots = v
        .get("total_slots")
        .and_then(serde_json::Value::as_u64)
        .filter(|&n| (1..=MAX_MODEL_TOTAL_SLOTS as u64).contains(&n))
        .and_then(|n| usize::try_from(n).ok());
    ModelRuntimeCaps {
        props_observed: true,
        props_has_vision,
        props_ctx_size,
        props_total_slots,
        listing_has_vision: None,
        listing_ctx_size: None,
        supports_tools,
        supports_preserve_reasoning,
    }
}

fn parse_listing_runtime_caps(body: &[u8]) -> Vec<(String, Option<bool>, Option<u32>)> {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(data) = val.get("data").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in data.iter().take(inference_admission::listing::MAX_ROWS) {
        let Some(id) = item.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let args: Option<Vec<&str>> = item
            .get("status")
            .and_then(|s| s.get("args"))
            .and_then(serde_json::Value::as_array)
            .map(|a| a.iter().filter_map(serde_json::Value::as_str).collect());
        let mut has_vision = None;
        let mut ctx_size = None;
        if let Some(ref args) = args {
            let mmproj = args
                .iter()
                .any(|a| *a == "--mmproj" || *a == "-mm" || a.starts_with("--mmproj="));
            has_vision = Some(mmproj);
            let flag_u32 = |names: &[&str]| -> Option<u32> {
                for (i, arg) in args.iter().enumerate() {
                    for name in names {
                        if *arg == *name {
                            if let Some(v) = args.get(i + 1).and_then(|s| s.parse::<u32>().ok()) {
                                return Some(v);
                            }
                        } else if let Some(rest) = arg.strip_prefix(&format!("{name}=")) {
                            if let Ok(v) = rest.parse::<u32>() {
                                return Some(v);
                            }
                        }
                    }
                }
                None
            };
            let ctx = flag_u32(&["--ctx-size", "-c"]).filter(|&n| n > 0);
            let unified = args.iter().any(|a| *a == "--kv-unified" || *a == "-kvu");
            let parallel = flag_u32(&["--parallel", "-np"]).unwrap_or(1).max(1);
            ctx_size = ctx.map(|c| if unified { c } else { (c / parallel).max(1) });
        }
        if has_vision.is_some() || ctx_size.is_some() {
            out.push((id.to_owned(), has_vision, ctx_size));
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn upstream_base_accepts_only_plain_http_host_port() {
        assert_eq!(
            upstream_base("http://router:8080").as_deref(),
            Some("http://router:8080")
        );
        assert_eq!(
            upstream_base("http://router:8080/").as_deref(),
            Some("http://router:8080")
        );
        for bad in [
            "https://router:8080",
            "http://router",
            "http://a:b@router:8080",
            "http://router:8080/v1",
            "http://router:8080/?x=1",
            "router:8080",
            "",
        ] {
            assert!(upstream_base(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn unload_answers_map_to_outcomes() {
        assert_eq!(unload_outcome(200), UnloadOutcome::Accepted);
        assert_eq!(unload_outcome(400), UnloadOutcome::NotRunning);
        assert_eq!(unload_outcome(404), UnloadOutcome::NotRunning);
        assert_eq!(unload_outcome(500), UnloadOutcome::Refused);
        assert_eq!(unload_outcome(503), UnloadOutcome::Refused);
    }

    #[test]
    fn session_lookups_release_only_on_an_explicit_done() {
        use SessionState::{Done, Running, Unknown};
        let asked: Vec<String> = ["c1", "c2", "c3", "c4", "c5", "c6"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let answer = br#"[
            {"conversation_id":"c1","is_done":false},
            {"conversation_id":"c2","is_done":true},
            {"conversation_id":"c3::route-code","is_done":false},
            {"conversation_id":"c40","is_done":true},
            {"conversation_id":"c5"},
            {"conversation_id":"c6::a","is_done":true},
            {"conversation_id":"c6::b","is_done":false}
        ]"#;
        assert_eq!(
            session_states(answer, &asked),
            Some(vec![Running, Done, Running, Unknown, Running, Running])
        );
        assert_eq!(session_states(b"[]", &asked), Some(vec![Unknown; 6]));
        assert_eq!(session_states(b"{}", &asked), None);
        assert_eq!(session_states(b"not json", &asked), None);
    }

    #[test]
    fn parse_props_total_slots_valid_and_fail_closed() {
        use serde_json::json;
        for valid in [1usize, 2, 4, MAX_MODEL_TOTAL_SLOTS] {
            let caps = parse_props_runtime_caps(&json!({ "total_slots": valid }));
            assert_eq!(caps.props_total_slots, Some(valid));
            assert_eq!(caps.effective_total_slots(), valid);
        }
        for bad in [
            json!({}),
            json!({ "total_slots": 0 }),
            json!({ "total_slots": -1 }),
            json!({ "total_slots": "2" }),
            json!({ "total_slots": 2.5 }),
            json!({ "total_slots": true }),
            json!({ "total_slots": null }),
            json!({ "total_slots": {} }),
            json!({ "total_slots": [] }),
            json!({ "total_slots": MAX_MODEL_TOTAL_SLOTS + 1 }),
            json!({ "total_slots": 1_000_000 }),
        ] {
            let caps = parse_props_runtime_caps(&bad);
            assert_eq!(caps.props_total_slots, None, "bad={bad}");
            assert_eq!(caps.effective_total_slots(), 1, "bad={bad}");
        }
    }

    #[test]
    fn tokens_are_32_lowercase_hex() {
        assert!(valid_token("0123456789abcdef0123456789abcdef"));
        assert!(!valid_token("0123456789ABCDEF0123456789abcdef"));
        assert!(!valid_token("0123456789abcdef"));
        assert!(!valid_token("0123456789abcdef0123456789abcdeg"));
    }

    #[test]
    fn client_labels_are_sanitised() {
        let mut h = HeaderMap::new();
        assert_eq!(client_label(&h), "relay");
        h.insert("x-noevia-client", "web".parse().unwrap());
        assert_eq!(client_label(&h), "web");
        h.insert("x-noevia-client", "Web\"x".parse().unwrap());
        assert_eq!(client_label(&h), "relay");
    }

    #[test]
    fn client_labels_enforce_length_cap_and_charset() {
        let mut h = HeaderMap::new();
        let max_ok = "a".repeat(24);
        h.insert("x-noevia-client", max_ok.parse().unwrap());
        assert_eq!(client_label(&h), max_ok);
        h.insert("x-noevia-client", "a".repeat(25).parse().unwrap());
        assert_eq!(client_label(&h), "relay");
        h.insert("x-noevia-client", "".parse().unwrap());
        assert_eq!(client_label(&h), "relay");
        h.insert("x-noevia-client", "web_ui".parse().unwrap());
        assert_eq!(client_label(&h), "relay");
        h.insert(
            "x-noevia-client",
            axum::http::HeaderValue::from_bytes(b"web\xc3\xa9").unwrap(),
        );
        assert_eq!(client_label(&h), "relay");
        h.insert(
            "x-noevia-client",
            axum::http::HeaderValue::from_bytes(b"web\t1").unwrap(),
        );
        assert_eq!(client_label(&h), "relay");
        h.insert("x-noevia-client", "web".parse().unwrap());
        h.append("x-noevia-client", "other".parse().unwrap());
        assert_eq!(client_label(&h), "relay");
    }

    #[test]
    fn client_label_with_source_reports_header_vs_default() {
        let mut h = HeaderMap::new();
        assert_eq!(
            client_label_with_source(&h),
            ("relay".to_owned(), ClientSource::Default)
        );
        h.insert("x-noevia-client", "relay".parse().unwrap());
        assert_eq!(
            client_label_with_source(&h),
            ("relay".to_owned(), ClientSource::Header)
        );
        h.insert("x-noevia-client", "web-ui".parse().unwrap());
        assert_eq!(
            client_label_with_source(&h),
            ("web-ui".to_owned(), ClientSource::Header)
        );
        h.append("x-noevia-client", "other".parse().unwrap());
        assert_eq!(
            client_label_with_source(&h),
            ("relay".to_owned(), ClientSource::Default)
        );
        h.remove("x-noevia-client");
        h.insert("x-noevia-client", "BAD_CLIENT".parse().unwrap());
        assert_eq!(
            client_label_with_source(&h),
            ("relay".to_owned(), ClientSource::Default)
        );
        h.insert("x-noevia-client", "".parse().unwrap());
        assert_eq!(
            client_label_with_source(&h),
            ("relay".to_owned(), ClientSource::Default)
        );
    }

    #[test]
    fn finish_kind_and_phase_strings_are_exact() {
        assert_eq!(FinishKind::ClientGone.as_str(), "client_gone");
        assert_eq!(FinishKind::Completed.as_str(), "completed");
        assert_eq!(FinishKind::UpstreamEnded.as_str(), "upstream_ended");
        assert_eq!(FinishKind::Preempted.as_str(), "preempted");
        assert_eq!(ClientGonePhase::AwaitHeaders.as_str(), "await_headers");
        assert_eq!(ClientGonePhase::Streaming.as_str(), "streaming");
        assert_eq!(ClientSource::Header.as_str(), "header");
        assert_eq!(ClientSource::Default.as_str(), "default");
    }
}

#[cfg(test)]
mod route_list {
    use super::ROUTES;

    #[test]
    fn every_route_in_the_source_is_listed() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut seen = 0;
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "/-_".contains(c);
        for entry in std::fs::read_dir(src).into_iter().flatten().flatten() {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            for part in text.split('"') {
                let route = (part.starts_with("/gate/v1") || part.starts_with("/internal/"))
                    && !part.ends_with('/')
                    && part.chars().all(plain);
                if route {
                    assert!(ROUTES.contains(&part), "add {part} to ROUTES");
                    seen += 1;
                }
            }
        }
        assert!(seen > ROUTES.len(), "the sources were not read: {seen}");
    }
}

fn gate_start_fields(cfg: &GateConfig) -> Vec<(&'static str, serde_json::Value)> {
    let mut start_fields: Vec<(&'static str, serde_json::Value)> = vec![
        ("max_wait_ms", cfg.admission.max_wait_ms.into()),
        ("fair_hold_ms", cfg.admission.fair_hold_ms.into()),
        ("max_waiters", cfg.admission.max_waiters.into()),
        ("admin", cfg.admin_token.is_some().into()),
        ("default_class", cfg.default_class.as_str().into()),
        ("user_token", cfg.user_token.is_some().into()),
        ("agent_token", cfg.agent_token.is_some().into()),
        (
            "hermes_agent_token",
            cfg.hermes_agent_token.is_some().into(),
        ),
        ("require_token", cfg.require_token.into()),
        ("slots", cfg.policy.slots.into()),
        ("reserve_user_slot", cfg.policy.reserve_user_slot.into()),
        (
            "user_queued_decode_budget_secs",
            cfg.user_queued_decode_budget_secs.into(),
        ),
        (
            "user_queued_decode_budget_tokens",
            cfg.user_queued_decode_budget_tokens.into(),
        ),
        (
            "user_queued_tool_grace_secs",
            cfg.user_queued_tool_grace_secs.into(),
        ),
    ];
    start_fields.push(("lane_slot_affinity", cfg.lane_slot_affinity.into()));
    start_fields.push(("lane_slot_map_entries", cfg.lane_slot_map.len().into()));
    start_fields.push(("log_cache_stats", cfg.log_cache_stats.into()));
    start_fields.push(("emit_no_persist", cfg.emit_no_persist.into()));
    start_fields.push(("eof_watch_ms", cfg.eof_watch_ms.into()));
    start_fields.push(("live_status", cfg.live_status.is_some().into()));
    start_fields.push(("hold_exempt_clients", cfg.hold_exempt_clients.len().into()));
    start_fields
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod slot_lease_tests {
    #[test]
    fn gate_start_fields_always_includes_strict_flag_states() {
        let mut cfg = GateConfig::defaults(
            "127.0.0.1:0".parse().unwrap(),
            "http://127.0.0.1:1".to_owned(),
        );
        let fields_off: std::collections::HashMap<&str, serde_json::Value> =
            gate_start_fields(&cfg).into_iter().collect();
        for (k, want) in [
            ("reserve_user_slot", serde_json::json!(false)),
            ("lane_slot_affinity", serde_json::json!(false)),
            ("lane_slot_map_entries", serde_json::json!(2)),
            ("log_cache_stats", serde_json::json!(false)),
            ("emit_no_persist", serde_json::json!(false)),
            ("eof_watch_ms", serde_json::json!(0)),
            ("hold_exempt_clients", serde_json::json!(0)),
        ] {
            assert_eq!(
                fields_off.get(k),
                Some(&want),
                "OFF gate.start must always include {k}={want}"
            );
        }
        cfg.emit_no_persist = true;
        cfg.lane_slot_affinity = true;
        cfg.log_cache_stats = true;
        cfg.policy.reserve_user_slot = true;
        cfg.eof_watch_ms = 100;
        cfg.hold_exempt_clients = vec!["novie-heartbeat".to_owned()];
        let fields_on: std::collections::HashMap<&str, serde_json::Value> =
            gate_start_fields(&cfg).into_iter().collect();
        for (k, want) in [
            ("reserve_user_slot", serde_json::json!(true)),
            ("lane_slot_affinity", serde_json::json!(true)),
            ("lane_slot_map_entries", serde_json::json!(2)),
            ("log_cache_stats", serde_json::json!(true)),
            ("emit_no_persist", serde_json::json!(true)),
            ("eof_watch_ms", serde_json::json!(100)),
            ("hold_exempt_clients", serde_json::json!(1)),
        ] {
            assert_eq!(
                fields_on.get(k),
                Some(&want),
                "ON gate.start must include {k}={want}"
            );
        }
    }
    use super::*;

    #[test]
    fn slot_lease_releases_on_drop_and_ignores_stale_post_reload_drop() {
        let mut cfg = GateConfig::defaults(
            "127.0.0.1:0".parse().unwrap(),
            "http://127.0.0.1:1".to_owned(),
        );
        cfg.lane_slot_affinity = true;
        cfg.policy.reserve_user_slot = true;
        cfg.lane_slot_map = prefill_policy::LaneSlotMap::default_map();
        let gate = Gate::new(cfg);

        {
            let mut inner = gate.lock();
            inner
                .model_caps
                .entry("m".to_owned())
                .or_default()
                .props_total_slots = Some(2);
        }

        // Repeat reserve + drop (simulating Arrival::Pass or cancelled futures) 10 times.
        for _ in 0..10 {
            let (dec, lease) = gate.reserve_slot("m", prefill_policy::AffinityLane::User);
            assert_eq!(dec.assigned, Some(0));
            assert!(lease.is_some());
            assert_eq!(gate.slot_busy_count("m", 0), 1);
            drop(lease);
            assert_eq!(gate.slot_busy_count("m", 0), 0);
        }

        // Hold lease across invalidate_model_caps (unload/reload); stale drop must NOT decrement
        // the post-reload reservation!
        let (dec1, stale_lease) = gate.reserve_slot("m", prefill_policy::AffinityLane::User);
        assert_eq!(dec1.assigned, Some(0));
        assert_eq!(gate.slot_busy_count("m", 0), 1);

        gate.invalidate_model_caps("m");
        assert_eq!(gate.slot_busy_count("m", 0), 0);

        {
            let mut inner = gate.lock();
            inner
                .model_caps
                .entry("m".to_owned())
                .or_default()
                .props_total_slots = Some(2);
        }
        let (dec2, fresh_lease) = gate.reserve_slot("m", prefill_policy::AffinityLane::User);
        assert_eq!(dec2.assigned, Some(0));
        assert_eq!(gate.slot_busy_count("m", 0), 1);

        drop(stale_lease);
        assert_eq!(
            gate.slot_busy_count("m", 0),
            1,
            "stale pre-reload lease must not decrement post-reload count"
        );
        drop(fresh_lease);
        assert_eq!(gate.slot_busy_count("m", 0), 0);

        // Same isolation for clear_model_caps (Class::Reload).
        {
            let mut inner = gate.lock();
            inner
                .model_caps
                .entry("m".to_owned())
                .or_default()
                .props_total_slots = Some(2);
        }
        let (_d1, stale_global) = gate.reserve_slot("m", prefill_policy::AffinityLane::User);
        assert_eq!(gate.slot_busy_count("m", 0), 1);
        gate.clear_model_caps();
        assert_eq!(gate.slot_busy_count("m", 0), 0);
        {
            let mut inner = gate.lock();
            inner
                .model_caps
                .entry("m".to_owned())
                .or_default()
                .props_total_slots = Some(2);
        }
        let (_d2, fresh_global) = gate.reserve_slot("m", prefill_policy::AffinityLane::User);
        assert_eq!(gate.slot_busy_count("m", 0), 1);
        drop(stale_global);
        assert_eq!(gate.slot_busy_count("m", 0), 1);
        drop(fresh_global);
        assert_eq!(gate.slot_busy_count("m", 0), 0);
    }
    #[tokio::test]
    async fn run_with_splitter_unwatched_fallback_serves_counts_and_rate_limits() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let logs: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
            std::sync::Arc::default();
        let sink_logs = std::sync::Arc::clone(&logs);
        let mut cfg = GateConfig::defaults(addr, "http://127.0.0.1:1".to_owned());
        cfg.eof_watch_ms = 50;
        cfg.listing_idle_interval = std::time::Duration::from_secs(60);
        cfg.log_sink = Some(std::sync::Arc::new(move |val| {
            sink_logs.lock().unwrap().push(val.clone());
        }));
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = run_with_splitter(
                listener,
                cfg,
                async move {
                    let _ = stopped.await;
                },
                |stream| Ok(eof_watch::PeerSplit::Unwatched(stream)),
            )
            .await;
        });

        // Two separate connections: both must be served 200 OK (unwatched fallback, never dropped).
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .build()
            .unwrap();
        let r1 = client
            .get(format!("http://{addr}/gate/v1/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status().as_u16(), 200);
        let r2 = client
            .get(format!("http://{addr}/gate/v1/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status().as_u16(), 200);
        let status: serde_json::Value = serde_json::from_str(&r2.text().await.unwrap()).unwrap();
        assert_eq!(
            status
                .get("gate_refusals")
                .and_then(|r| r.get("eof_watch_dup_failed")),
            Some(&serde_json::json!(2))
        );

        let _ = stop.send(());
        let _ = task.await;

        let captured = logs.lock().unwrap();
        let dup_logs: Vec<&serde_json::Value> = captured
            .iter()
            .filter(|e| e["event"] == "gate.eof_watch_dup_failed")
            .collect();
        // Second failure within DUP_LOG_INTERVAL must be rate-limited.
        assert_eq!(dup_logs.len(), 1);
        let ev = dup_logs.first().copied().unwrap();
        assert_eq!(ev.get("count"), Some(&serde_json::json!(1)));
        assert_eq!(ev.get("total"), Some(&serde_json::json!(1)));
        assert_eq!(ev.get("fallback"), Some(&serde_json::json!("unwatched")));
        let backoff_ms = ev
            .get("backoff_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap();
        assert!(
            (eof_watch::DUP_BACKOFF_MIN_MS..=eof_watch::DUP_BACKOFF_MAX_MS).contains(&backoff_ms),
            "backoff_ms out of bounds: {backoff_ms}"
        );
    }

    #[tokio::test]
    async fn run_clamps_programmatic_eof_watch_ms_and_logs_clamp_event() {
        for (requested, expected_effective, expect_event) in [
            (0u64, 0u64, false),
            (1, 50, true),
            (49, 50, true),
            (50, 50, false),
            (500, 500, false),
            (9999, 500, true),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let logs: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
                std::sync::Arc::default();
            let sink_logs = std::sync::Arc::clone(&logs);
            let mut cfg = GateConfig::defaults(addr, "http://127.0.0.1:1".to_owned());
            cfg.eof_watch_ms = requested;
            cfg.listing_idle_interval = std::time::Duration::from_secs(60);
            cfg.log_sink = Some(std::sync::Arc::new(move |val| {
                sink_logs.lock().unwrap().push(val.clone());
            }));
            let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
            let task = tokio::spawn(async move {
                let _ = run(listener, cfg, async move {
                    let _ = stopped.await;
                })
                .await;
            });
            let _ = reqwest::get(format!("http://{addr}/gate/v1/health"))
                .await
                .unwrap();
            let _ = stop.send(());
            let _ = task.await;

            let captured = logs.lock().unwrap();
            let clamp_events: Vec<&serde_json::Value> = captured
                .iter()
                .filter(|e| e["event"] == "gate.eof_watch_ms_clamped")
                .collect();
            if expect_event {
                assert_eq!(clamp_events.len(), 1, "requested={requested}");
                assert_eq!(
                    clamp_events.first().and_then(|e| e.get("requested")),
                    Some(&serde_json::json!(requested))
                );
                assert_eq!(
                    clamp_events.first().and_then(|e| e.get("effective")),
                    Some(&serde_json::json!(expected_effective))
                );
            } else {
                assert!(clamp_events.is_empty(), "requested={requested}");
            }
        }
    }
}
