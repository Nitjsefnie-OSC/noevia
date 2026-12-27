//! The admission state machine. See the crate docs for the rules; each public method documents
//! the part it implements. Every method takes `now`, a monotonic millisecond clock of the caller.

use crate::config::Config;
use crate::listing::Listing;
use crate::priority::{ArrivalMeta, Priority, QueuePolicy};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// A request or lease request waiting for the chat slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WaiterKey(pub u64);

/// A granted lease: the chat slot is held for one model across several requests (a chat turn
/// with tool rounds) until it is released or runs out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LeaseKey(pub u64);

/// Why the gate answers a request itself instead of forwarding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Refusal {
    /// Too many requests are already waiting.
    QueueFull,
    /// The chat slot did not become free within the wait limit.
    QueueTimeout,
    /// The engine router does not answer.
    EngineUnavailable,
    /// An unload did not finish in time; no other model is let in until it does.
    SwitchStuck,
    /// The lease is not (or no longer) known.
    LeaseUnknown,
    /// The lease holds another model.
    LeaseModelMismatch,
    /// An unload of a model that is in use, without an admin force.
    ModelInUse,
    /// A model switch or unload is in progress, or work is in flight (maintenance).
    EngineBusy,
    InvalidPath,
    InvalidJson,
    InvalidModel,
    InvalidLease,
    InvalidWait,
    BodyTooLarge,
    BodyTimeout,
    /// The gate's buffer for request bodies is full.
    GateBusy,
    /// The request asked for an admin force without the admin token.
    AdminRequired,
    /// The router lists no model or alias of that name.
    ModelNotFound,
    /// The query string is too long or has too many keys to be checked.
    InvalidQuery,
    /// A maintenance hold is held by another client (a preset write, a calibration or an
    /// auto-tune): new work waits for its end, up to its wait limit, then gets this.
    MaintenanceHeld,
    /// The maintenance hold named by the request is not (or no longer) held.
    HoldUnknown,
    /// The maintenance hold header is not valid.
    InvalidHold,
    /// The method/path (or auto-loading metadata read) is not in the gate's client allow-list.
    PathNotAllowed,
    /// Strict lane-token mode (`INFERENCE_GATE_REQUIRE_TOKEN`) refused a request without a valid token.
    TokenRequired,
    /// Automated or background caller cannot trigger a GPU model load when no GPU model is loaded.
    AutomatedLoadDenied,
    /// Opt-in pinned brain protection (`INFERENCE_GATE_PINNED_MODEL`) refused a switch to another
    /// chat model or an unload of the pinned brain without break-glass approval.
    PinnedModelProtected,
}

impl Refusal {
    /// Stable machine-readable code (clients branch on it).
    pub fn code(self) -> &'static str {
        match self {
            Self::QueueFull => "inference_queue_full",
            Self::QueueTimeout => "inference_queue_timeout",
            Self::EngineUnavailable => "engine_unavailable",
            Self::SwitchStuck => "engine_switch_stuck",
            Self::LeaseUnknown => "lease_unknown",
            Self::LeaseModelMismatch => "lease_model_mismatch",
            Self::ModelInUse => "model_in_use",
            Self::EngineBusy => "engine_busy",
            Self::InvalidPath => "invalid_path",
            Self::InvalidJson => "invalid_json",
            Self::InvalidModel => "invalid_model",
            Self::InvalidLease => "invalid_lease",
            Self::InvalidWait => "invalid_wait",
            Self::BodyTooLarge => "body_too_large",
            Self::BodyTimeout => "body_timeout",
            Self::GateBusy => "gate_busy",
            Self::AdminRequired => "admin_required",
            Self::ModelNotFound => "model_not_found",
            Self::InvalidQuery => "invalid_query",
            Self::MaintenanceHeld => "maintenance_held",
            Self::HoldUnknown => "maintenance_hold_unknown",
            Self::InvalidHold => "invalid_hold",
            Self::PathNotAllowed => "path_not_allowed",
            Self::TokenRequired => "token_required",
            Self::AutomatedLoadDenied => "automated_load_denied",
            Self::PinnedModelProtected => "pinned_model_protected",
        }
    }

    /// The HTTP status the gate answers with.
    pub fn http_status(self) -> u16 {
        match self {
            Self::QueueFull
            | Self::QueueTimeout
            | Self::SwitchStuck
            | Self::GateBusy
            | Self::MaintenanceHeld => 503,
            Self::EngineUnavailable => 502,
            Self::LeaseUnknown | Self::ModelInUse | Self::EngineBusy | Self::HoldUnknown => 409,
            Self::LeaseModelMismatch
            | Self::InvalidPath
            | Self::InvalidJson
            | Self::InvalidModel
            | Self::InvalidLease
            | Self::InvalidWait
            | Self::InvalidQuery
            | Self::InvalidHold => 400,
            Self::ModelNotFound => 404,
            Self::BodyTooLarge => 413,
            Self::BodyTimeout => 408,
            Self::AdminRequired | Self::PathNotAllowed => 403,
            Self::TokenRequired => 401,
            Self::AutomatedLoadDenied | Self::PinnedModelProtected => 409,
        }
    }

    /// Whether the same request may succeed later without changes.
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::QueueFull
                | Self::QueueTimeout
                | Self::EngineUnavailable
                | Self::SwitchStuck
                | Self::LeaseUnknown
                | Self::ModelInUse
                | Self::EngineBusy
                | Self::GateBusy
                | Self::MaintenanceHeld
                | Self::AutomatedLoadDenied
        )
    }

    /// Plain text for people.
    pub fn message(self) -> &'static str {
        match self {
            Self::QueueFull => "Too many requests are waiting for the local model. Try again shortly.",
            Self::QueueTimeout => "Another chat was still using the local model. Try again when it has finished.",
            Self::EngineUnavailable => "The local model engine is not answering. Try again shortly.",
            Self::SwitchStuck => "The local model engine is still releasing the previous model. Try again shortly.",
            Self::LeaseUnknown => "This chat's turn on the local model has ended. Start the request again.",
            Self::LeaseModelMismatch => "The request names another model than its turn on the local model.",
            Self::ModelInUse => "The model is answering a request. Unload it when it is idle, or unload it anyway as an admin.",
            Self::EngineBusy => "The local model engine is busy switching or answering. Try again shortly.",
            Self::InvalidPath => "The request path is not valid.",
            Self::InvalidJson => "The request body is not valid JSON.",
            Self::InvalidModel => "The request does not name a valid model.",
            Self::InvalidLease => "The lease header is not valid.",
            Self::InvalidWait => "The wait limit is not valid.",
            Self::BodyTooLarge => "The request body is too large.",
            Self::BodyTimeout => "The request body did not arrive in time.",
            Self::GateBusy => "The inference gate is busy. Try again shortly.",
            Self::AdminRequired => "Unloading a model that is in use needs an admin.",
            Self::ModelNotFound => "The local model engine has no model of that name.",
            Self::InvalidQuery => "The request query is too long, has too many parameters, or gives one parameter two different values.",
            Self::MaintenanceHeld => "Model settings are being changed or measured. Try again shortly.",
            Self::HoldUnknown => "The maintenance hold has ended. Take a new one before changing models.",
            Self::InvalidHold => "The maintenance hold header is not valid.",
            Self::PathNotAllowed => "This endpoint is not exposed through the inference gate.",
            Self::TokenRequired => "A valid inference lane token is required.",
            Self::AutomatedLoadDenied => "Automated callers cannot load or switch GPU models when no GPU model is resident.",
            Self::PinnedModelProtected => "The pinned brain model is protected from model switches and unloads.",
        }
    }
}

/// Whether a waiter wants one request run or a lease granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitKind {
    Request,
    Lease,
}

/// One admitted request; handed back to [`Scheduler::finish`] when it ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub model: String,
    pub lease: Option<LeaseKey>,
    /// A request that asked the router not to load anything (`autoload=false`): when it ends it
    /// leaves no residency grace, so a client polling such reads never keeps its model from a
    /// switch.
    pub read_only: bool,
    /// The ticket id this generation holds (it is unique among running generations, waiting
    /// requests and leases); given back when the generation ends ([`Scheduler::finish`]).
    pub claimed: Option<String>,
    /// The admitted class of this request (used to maintain the sticky owner-session hold).
    pub class: Priority,
}

/// What an admission gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admission {
    Request(Ticket),
    Lease(LeaseKey),
}

/// The answer to [`Scheduler::arrive`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arrival {
    Admitted(Admission),
    /// Waiting; `position` is the 1-based place of its model's group in the queue.
    Queued {
        waiter: WaiterKey,
        position: usize,
    },
    Refused(Refusal),
    /// Cannot load or use the slot (it names a model that is not resident and asks the router
    /// not to load it): forwarded without admission; the router answers it.
    Pass,
}

/// What a waiter is given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Grant {
    Request(Ticket),
    Lease(LeaseKey),
}

/// Why a lease ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseEnd {
    Released,
    Idle,
    HardLimit,
    /// An admin forced its model out, forced a preset reload, or its model was restarted under it.
    Forced,
}

/// Work for the caller, drained by [`Scheduler::poll`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Ask the router to unload this idle model (`POST /models/unload`) and report the answer
    /// through [`Scheduler::unload_result`].
    Unload {
        model: String,
    },
    Granted {
        waiter: WaiterKey,
        grant: Grant,
        waited_ms: u64,
    },
    Rejected {
        waiter: WaiterKey,
        refusal: Refusal,
        waited_ms: u64,
    },
    LeaseEnded {
        lease: LeaseKey,
        end: LeaseEnd,
    },
    /// A maintenance hold ended on its own (it expired); a release is reported by its caller.
    HoldEnded {
        hold: HoldKey,
        end: HoldEnd,
    },
}

/// The router's answer to an unload the scheduler asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnloadOutcome {
    /// Accepted; the process is stopping (the listing shows when it is gone).
    Accepted,
    /// The model was not running (already gone).
    NotRunning,
    /// The router answered with an error: it is up, and nothing is known to have changed.
    Refused,
    /// No answer at all: nothing is known to have changed.
    Failed,
}

/// What a request for "the loaded chat model" can do now (see [`Scheduler::arrive_following`]).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Follow {
    /// This model is loaded (or asleep, when the request may wake it).
    Run(String),
    /// A model someone asked for by name is on its way, or an unload or reload is under way.
    Wait,
    /// No chat model is loaded and none is coming.
    Nothing,
}

#[derive(Clone, Debug)]
struct Waiter {
    /// Empty for a waiter in [`Scheduler::followers`]: it has no model until it is admitted.
    model: String,
    kind: WaitKind,
    arrived: u64,
    deadline: u64,
    class: Priority,
    ticket: Option<String>,
    /// See [`ArrivalMeta::hold_exempt`].
    hold_exempt: bool,
}

#[derive(Clone, Debug)]
struct Group {
    model: String,
    first: u64,
    waiters: Vec<WaiterKey>,
}

#[derive(Clone, Debug)]
struct Lease {
    model: String,
    active: u32,
    last: u64,
    created: u64,
    /// The class the lease was granted in: a background lease gives way to a person who waits.
    class: Priority,
    /// The ticket of the request that took the lease: generations under it may carry that ticket
    /// and no other.
    ticket: Option<String>,
    /// Whether this lease's model was resident at grant time, observed resident in a subsequent
    /// listing, or already finished a request under this lease (noevia#3027). A fresh listing
    /// showing a once-resident leased model non-resident means the router dropped it, so the lease
    /// ends rather than silently reloading the model on its next use.
    seen_resident: bool,
}

/// A detached session generation holding its model (see [`Scheduler::hold_session`]).
#[derive(Clone, Debug)]
struct SessionHold {
    model: String,
    until: u64,
    /// The hold is never extended past this.
    cap: u64,
    /// Numbers holds, so an answer about an older generation never ends a newer hold.
    generation: u64,
}

/// Sticky hold after a user-class turn finishes: agent and background work wait so they never
/// evict the owner session's KV prompt cache.
#[derive(Clone, Debug)]
struct OwnerHold {
    model: String,
    until: u64,
}

/// A maintenance hold (see [`Scheduler::begin_hold`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HoldKey(pub u64);

/// Why a maintenance hold ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldEnd {
    Released,
    /// Its holder neither renewed it nor used it for its idle limit.
    Expired,
}

#[derive(Clone, Debug)]
struct Hold {
    key: HoldKey,
    since: u64,
    last: u64,
    idle_ms: u64,
    reason: String,
}

/// What `GET /gate/v1/status` shows of a maintenance hold: its reason (the holder's text for
/// people, never request content) and times.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct HoldStatus {
    pub reason: String,
    pub held_ms: u64,
    pub idle_ttl_ms: u64,
}

/// Most session holds tracked one by one; past this a hold falls back to a plain residency hold
/// of its model (which cannot be released early).
const MAX_SESSION_HOLDS: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Switch {
    Idle,
    /// `attempt` counts unload requests for this switch (re-probes of a stuck one included).
    Unloading {
        model: String,
        since: u64,
        attempt: u32,
    },
    Stuck {
        model: String,
        since: u64,
        attempt: u32,
    },
    /// A preset reload is running: the router may unload any model, so nothing new is admitted.
    Maintenance {
        since: u64,
    },
}

/// How often a stuck unload is asked for again before only an admin force or the listing ends it.
const STUCK_RETRIES: u32 = 3;
/// Consecutive failed listings (without a connection error) before the router counts as down.
const LISTING_FAILURES_FOR_DOWN: u32 = 3;
/// After the router refused an unload, the next switch attempt waits this long.
const REFUSED_UNLOAD_BACKOFF_MS: u64 = 2_000;
/// The longest a maintenance state can last if its end is never reported.
const MAINTENANCE_CAP_MS: u64 = 10 * 60 * 1000;

/// Running totals, for the gate's metrics.
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Counters {
    pub arrivals: u64,
    pub admitted: u64,
    pub queued: u64,
    pub granted: u64,
    pub rejected: BTreeMap<&'static str, u64>,
    pub switches: u64,
    pub unloads_refused: u64,
    pub unloads_forced: u64,
    pub leases_granted: u64,
    pub leases_ended: u64,
    pub wait_count: u64,
    pub wait_total_ms: u64,
    pub wait_max_ms: u64,
    pub finish_without_admission: u64,
}

/// What one waiting request is told (see [`Scheduler::waiter_status`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaiterStatus {
    /// `queued`, or `switching` while the model it needs is being swapped in.
    pub state: &'static str,
    /// 1 is next, counting every waiter ahead of it in service order, whatever its class.
    pub position: usize,
    pub eta_ms: Option<u64>,
    /// The class the request came in as.
    pub lane: Priority,
}

/// The queue as a whole (see [`Scheduler::queue_status`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueStatus {
    pub waiting: usize,
    /// Waiters of the `user` class: people. Only the gate's `user` credential makes one, so this
    /// is a trusted signal that background work should give way.
    pub user_waiting: usize,
    pub running: usize,
    pub swapping: bool,
    pub eta_ms: Option<u64>,
    /// Whether the sticky owner-session hold is active (or owner activity is unknown, fail-closed).
    pub owner_hold: bool,
    /// Milliseconds remaining in the sticky owner-session hold (`0` when inactive).
    pub owner_hold_remaining_ms: u64,
}

/// A queued group, as reported.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct QueuedGroup {
    pub model: String,
    pub waiters: usize,
    pub waited_ms: u64,
}

/// The scheduler's state, as reported by `GET /gate/v1/status`. Model ids, counts and times only.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Status {
    pub holder: Option<String>,
    pub switch: &'static str,
    pub switch_model: Option<String>,
    pub in_flight: BTreeMap<String, u32>,
    pub leases: usize,
    pub queue: Vec<QueuedGroup>,
    pub router_up: bool,
    /// Detached session generations holding their model.
    pub session_holds: usize,
    /// Whether the sticky owner-session hold is active (or owner activity is unknown, fail-closed).
    pub owner_hold: bool,
    /// Milliseconds remaining in the sticky owner-session hold (`0` when inactive).
    pub owner_hold_remaining_ms: u64,
    pub counters: Counters,
}

/// The admission scheduler. See the crate docs.
#[derive(Clone, Debug)]
pub struct Scheduler {
    cfg: Config,
    holder: Option<String>,
    switch: Switch,
    in_flight: BTreeMap<String, u32>,
    leases: BTreeMap<LeaseKey, Lease>,
    waiters: BTreeMap<WaiterKey, Waiter>,
    queue: VecDeque<Group>,
    /// Waiting `user` requests for "the loaded chat model", oldest first, with whether each may
    /// wake a sleeping one. They are in no group, so they can never cause a switch.
    followers: Vec<(WaiterKey, bool)>,
    next_key: u64,
    listing: Option<Listing>,
    small: BTreeSet<String>,
    router_down_since: Option<u64>,
    listing_failures: u32,
    switch_backoff_until: u64,
    grace_until: BTreeMap<String, u64>,
    /// Conversation id to the hold of its detached generation.
    session_holds: BTreeMap<String, SessionHold>,
    /// Active sticky owner-session hold (set/reset by user-class turns).
    owner_hold: Option<OwnerHold>,
    /// User-class generations currently in flight per model.
    user_in_flight: BTreeMap<String, u32>,
    /// Explicit fail-closed override when owner activity cannot be determined.
    owner_activity_unknown: bool,
    /// Listing reads started so far. A listing is known by the number its read was started
    /// with, so a listing whose read started before a model's last work (or before an unload
    /// was asked for) is stale for it, however late its answer arrives.
    epoch: u64,
    /// The read number of the listing applied last; an older answer is ignored.
    listing_ticket: u64,
    /// The read number current when the running unload was asked for.
    switch_epoch: u64,
    /// The read number current when the last preset reload ended: an older listing says what was loaded
    /// before it.
    reload_epoch: u64,
    touched_at: BTreeMap<String, u64>,
    /// The maintenance hold, if one is held.
    hold: Option<Hold>,
    actions: Vec<Action>,
    counters: Counters,
    policy: QueuePolicy,
    /// Per-model observed engine slot counts (`total_slots` from `/props`).
    model_total_slots: BTreeMap<String, usize>,
    /// Requests running on a model without a lease (leases count on their own).
    unleased: BTreeMap<String, u32>,
    /// Ticket ids held by running generations.
    generation_tickets: std::collections::BTreeSet<String>,
    /// Recent service times (ms) of completed requests, per class, newest last.
    service: BTreeMap<Priority, VecDeque<u64>>,
    /// How long the last model switch took (ms), as far as the scheduler's clock could tell.
    swap_ms: Option<u64>,
    /// The latest `now` any call carried.
    clock: u64,
}

/// Completed requests kept per class for the service-time average.
const SERVICE_SAMPLES: usize = 16;

impl Scheduler {
    /// A scheduler with nothing known about the engine yet.
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            holder: None,
            switch: Switch::Idle,
            in_flight: BTreeMap::new(),
            leases: BTreeMap::new(),
            waiters: BTreeMap::new(),
            queue: VecDeque::new(),
            followers: Vec::new(),
            next_key: 1,
            listing: None,
            small: BTreeSet::new(),
            router_down_since: None,
            listing_failures: 0,
            switch_backoff_until: 0,
            grace_until: BTreeMap::new(),
            session_holds: BTreeMap::new(),
            owner_hold: None,
            user_in_flight: BTreeMap::new(),
            owner_activity_unknown: false,
            epoch: 0,
            listing_ticket: 0,
            switch_epoch: 0,
            reload_epoch: 0,
            touched_at: BTreeMap::new(),
            hold: None,
            actions: Vec::new(),
            counters: Counters::default(),
            policy: QueuePolicy::default(),
            model_total_slots: BTreeMap::new(),
            unleased: BTreeMap::new(),
            generation_tickets: std::collections::BTreeSet::new(),
            service: BTreeMap::new(),
            swap_ms: None,
            clock: 0,
        }
    }

    /// Sets how waiting work is ordered and how many requests run at once on the resident model.
    pub fn set_policy(&mut self, policy: QueuePolicy) {
        self.policy = policy;
    }

    pub fn policy(&self) -> QueuePolicy {
        self.policy
    }

    /// Records the observed engine slot count (`total_slots` from `/props`) for `model`.
    /// Values are clamped to at least `1` so a model can never starve all callers.
    pub fn set_model_total_slots(&mut self, model: &str, total_slots: usize) {
        let id = self.canon(model);
        self.model_total_slots.insert(id, total_slots.max(1));
    }

    /// Clears the recorded engine slot count for `model` (falls back to `1` until observed again).
    pub fn clear_model_total_slots(&mut self, model: &str) {
        let id = self.canon(model);
        self.model_total_slots.remove(&id);
    }

    /// Clears all recorded engine slot counts.
    pub fn clear_all_model_total_slots(&mut self) {
        self.model_total_slots.clear();
    }

    /// The observed engine slot count for `model`, defaulting to `1` when unobserved.
    pub fn model_total_slots(&self, model: &str) -> usize {
        let id = self.canon(model);
        self.model_total_slots.get(&id).copied().unwrap_or(1).max(1)
    }

    /// The read number of the listing applied last (`0` before any listing).
    pub fn listing_ticket(&self) -> u64 {
        self.listing_ticket
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The configured opt-in pinned brain model (`INFERENCE_GATE_PINNED_MODEL`), if any.
    pub fn pinned_model(&self) -> Option<&str> {
        self.cfg.pinned_model.as_deref()
    }

    /// Whether `model` (resolving router aliases) is the configured pinned brain model.
    pub fn is_pinned_model(&self, model: &str) -> bool {
        self.cfg
            .pinned_model
            .as_deref()
            .is_some_and(|p| self.canon(p) == self.canon(model))
    }

    /// True when `pinned_model` is enabled and `model` names a DIFFERENT non-exempt model
    /// (neither the pinned brain nor an exempt model via `GATE_EXEMPT_MODELS` / router
    /// `--embedding`/`--rerank`). Non-exempt `INFERENCE_GATE_NON_CHAT_MODELS` are intentionally
    /// NOT bypassed here because on a `--models-max 1` router they still consume the chat slot
    /// and would cause `llama-server` LRU eviction of the pinned brain.
    pub fn blocks_model_for_pinned(&self, model: &str) -> bool {
        let Some(pinned) = self.cfg.pinned_model.as_deref() else {
            return false;
        };
        let id = self.canon(model);
        if self.canon(pinned) == id || self.exempt(&id) {
            return false;
        }
        true
    }

    /// The id the router resolves `name` to (an alias names its model); `name` itself when the
    /// last listing does not know it.
    pub fn canon(&self, name: &str) -> String {
        self.listing
            .as_ref()
            .and_then(|l| l.canonical(name))
            .unwrap_or(name)
            .to_owned()
    }

    /// Whether the last listing knows `name` as a model id or alias (`true` before any listing).
    pub fn knows(&self, name: &str) -> bool {
        self.listing
            .as_ref()
            .is_none_or(|l| l.canonical(name).is_some())
    }

    /// Whether the last listing names `name` as a model id or alias (`false` before any listing).
    pub fn lists(&self, name: &str) -> bool {
        self.listing
            .as_ref()
            .is_some_and(|l| l.canonical(name).is_some())
    }

    /// Whether `model` (an id or alias) never takes the chat slot.
    pub fn exempt(&self, model: &str) -> bool {
        if self.cfg.exempt.contains(model) {
            return true;
        }
        let id = self.canon(model);
        if self.cfg.exempt.contains(&id) || self.small.contains(&id) {
            return true;
        }
        self.listing
            .as_ref()
            .and_then(|l| l.row(&id))
            .is_some_and(|row| row.aliases.iter().any(|a| self.cfg.exempt.contains(a)))
    }

    /// The chat model holding the slot, if any.
    pub fn holder(&self) -> Option<&str> {
        self.holder.as_deref()
    }

    /// The chat model strictly in `RowStatus::Loaded` and not currently unloading/switching.
    /// Returns `None` during `Switch::Unloading`/`Switch::Stuck`/`Switch::Maintenance`, or when
    /// the observed router listing reports the holder as `Loading`, `Sleeping`, or `Unloaded`.
    pub fn strictly_loaded_holder(&self) -> Option<&str> {
        if !matches!(self.switch, Switch::Idle) {
            return None;
        }
        let holder = self.holder.as_deref()?;
        let listing = self.listing.as_ref()?;
        if listing.status_of(holder) != Some(crate::RowStatus::Loaded) {
            return None;
        }
        Some(holder)
    }

    /// [`Scheduler::strictly_loaded_holder`], unless it is a model that is not for chat
    /// ([`Config::not_chat`]).
    pub fn loaded_chat_model(&self) -> Option<&str> {
        self.strictly_loaded_holder().filter(|h| !self.not_chat(h))
    }

    /// Every model of the last listing that takes the chat slot, with its state and whether it is one
    /// to chat with ([`Config::not_chat`]); embedding and reranking models are left out. `None`:
    /// nothing is known yet.
    pub fn slot_rows(&self) -> Option<Vec<(String, crate::RowStatus, bool)>> {
        let rows = &self.listing.as_ref()?.rows;
        Some(
            rows.iter()
                .filter(|r| !self.exempt(&r.id))
                .map(|r| (r.id.clone(), r.status, !self.not_chat(&r.id)))
                .collect(),
        )
    }

    /// Whether `model` (id or alias) is strictly `RowStatus::Loaded` and ready without a load/wake.
    pub fn is_strictly_loaded(&self, model: &str) -> bool {
        let id = self.canon(model);
        if self.strictly_loaded_holder() == Some(id.as_str()) {
            return true;
        }
        self.exempt(&id)
            && self
                .listing
                .as_ref()
                .is_some_and(|l| l.status_of(&id) == Some(crate::RowStatus::Loaded))
    }

    /// The state of `model` (id or alias) in the last listing.
    pub fn row_status(&self, model: &str) -> Option<crate::RowStatus> {
        self.listing.as_ref()?.status_of(model)
    }

    /// The class of every lease on a model that takes the chat slot.
    pub fn lease_classes(&self) -> impl Iterator<Item = Priority> + '_ {
        self.leases
            .values()
            .filter(|l| !self.exempt(&l.model))
            .map(|l| l.class)
    }

    /// Whether the engine is actively transitioning (unloading/stuck/maintenance, or a chat model
    /// is currently in `RowStatus::Loading`).
    pub fn is_transitioning(&self) -> bool {
        if self.switching() {
            return true;
        }
        self.holder.as_deref().is_some_and(|h| {
            self.listing
                .as_ref()
                .is_some_and(|l| l.status_of(h) == Some(crate::RowStatus::Loading))
        })
    }

    /// Requests in flight on `model` (an id or alias).
    pub fn in_flight(&self, model: &str) -> u32 {
        let id = self.canon(model);
        self.in_flight.get(&id).copied().unwrap_or(0)
    }

    /// The model a lease holds.
    pub fn lease_model(&self, lease: LeaseKey) -> Option<&str> {
        self.leases.get(&lease).map(|l| l.model.as_str())
    }

    /// The admitted class of a live lease, if any.
    pub fn lease_class(&self, lease: LeaseKey) -> Option<Priority> {
        self.leases.get(&lease).map(|l| l.class)
    }

    /// Marks whether owner activity is currently unknown (fail-closed: treated as owner active).
    pub fn set_owner_activity_unknown(&mut self, unknown: bool) {
        self.owner_activity_unknown = unknown;
    }

    /// Whether owner activity is unknown (explicitly marked, or router probe failing/unreachable
    /// while the owner hold is enabled). Fail-closed: treated as owner active.
    pub fn owner_activity_unknown(&self) -> bool {
        self.owner_activity_unknown
            || (self.cfg.owner_hold_ms > 0 && (self.listing_failures > 0 || self.router_down()))
    }

    /// Whether any non-exempt `user`-class request or lease is currently active.
    fn user_active(&self) -> bool {
        self.user_in_flight
            .iter()
            .any(|(m, n)| *n > 0 && !self.exempt(m))
            || self
                .leases
                .values()
                .any(|l| l.class == Priority::User && !self.exempt(&l.model))
    }

    /// Whether the sticky owner-session hold is active at `now` (blocking agent and background
    /// admissions so they wait instead of evicting the owner's prompt cache). Fails closed when
    /// owner activity is unknown.
    pub fn owner_hold_active(&self, now: u64) -> bool {
        if self.cfg.owner_hold_ms == 0 {
            return false;
        }
        self.owner_activity_unknown()
            || self.user_active()
            || self.user_waiting() > 0
            || self.owner_hold.as_ref().is_some_and(|h| now < h.until)
    }

    /// Whether the owner hold (`hold`: it is active) stops a request that is not a person's.
    fn hold_stops(&self, hold: bool, hold_exempt: bool, model: &str) -> bool {
        hold && !(hold_exempt && self.exemption_counts(model))
    }

    /// An exempt request goes on only on a model that is loaded and awake in the last listing (one asked for
    /// after the last preset reload), while no person waits, whatever its class, and while the owner's
    /// activity is known.
    fn exemption_counts(&self, model: &str) -> bool {
        self.strictly_loaded_holder() == Some(model)
            && self.listing_ticket > self.reload_epoch
            && self.user_waiting() == 0
            && !self.owner_activity_unknown()
    }

    fn held_back(&self, waiter: &Waiter, hold: bool) -> bool {
        waiter.class != Priority::User && self.hold_stops(hold, waiter.hold_exempt, &waiter.model)
    }

    /// Whether the owner hold would stop a background request for the loaded model now: the rule for
    /// arriving requests, for a client that asks first. It is about the hold only: `false` is no promise of
    /// a slot, and a request under a lease is always stopped by the hold.
    pub fn owner_hold_stops(&self, now: u64, hold_exempt: bool) -> bool {
        let model = self.holder.as_deref().unwrap_or_default();
        self.hold_stops(self.owner_hold_active(now), hold_exempt, model)
    }

    /// Whether `waiter` waits for the owner hold at `now`.
    pub fn waits_for_owner_hold(&self, now: u64, waiter: WaiterKey) -> bool {
        self.waiters
            .get(&waiter)
            .is_some_and(|w| self.held_back(w, self.owner_hold_active(now)))
    }

    /// Whether a person is using the models now or just did: the owner hold, and, with the hold
    /// switched off, a running or queued `user` request. Unknown activity counts as busy.
    pub fn owner_busy(&self, now: u64) -> bool {
        self.owner_activity_unknown()
            || self.user_active()
            || self.user_waiting() > 0
            || self.owner_hold_active(now)
    }

    /// Milliseconds remaining in the sticky owner-session hold at `now` (`0` when inactive).
    pub fn owner_hold_remaining_ms(&self, now: u64) -> u64 {
        if self.cfg.owner_hold_ms == 0 {
            return 0;
        }
        let timed = self
            .owner_hold
            .as_ref()
            .map_or(0, |h| h.until.saturating_sub(now));
        if self.owner_activity_unknown() || self.user_active() || self.user_waiting() > 0 {
            timed.max(self.cfg.owner_hold_ms)
        } else {
            timed
        }
    }

    fn refresh_owner_hold(&mut self, now: u64, model: &str) {
        if self.cfg.owner_hold_ms == 0 || self.exempt(model) {
            return;
        }
        let until = now.saturating_add(self.cfg.owner_hold_ms);
        let next_until = match &self.owner_hold {
            Some(existing) if existing.model == model => existing.until.max(until),
            _ => until,
        };
        self.owner_hold = Some(OwnerHold {
            model: model.to_owned(),
            until: next_until,
        });
    }

    /// Whether the switch is stuck on an unload.
    pub fn stuck(&self) -> bool {
        matches!(self.switch, Switch::Stuck { .. })
    }

    /// Whether the router is currently considered unreachable.
    pub fn router_down(&self) -> bool {
        self.router_down_since.is_some()
    }

    /// Whether an unload (by the scheduler or an admin) is in progress or stuck.
    pub fn switching(&self) -> bool {
        !matches!(self.switch, Switch::Idle)
    }

    /// The model being unloaded or stuck, if any.
    pub fn switch_model(&self) -> Option<&str> {
        match &self.switch {
            Switch::Idle | Switch::Maintenance { .. } => None,
            Switch::Unloading { model, .. } | Switch::Stuck { model, .. } => Some(model),
        }
    }

    /// Whether a preset reload is running.
    pub fn in_maintenance(&self) -> bool {
        matches!(self.switch, Switch::Maintenance { .. })
    }

    /// Waiters in the queue.
    pub fn waiting(&self) -> usize {
        self.waiters.len()
    }

    /// The models of the queued groups, front first.
    pub fn queued_models(&self) -> Vec<String> {
        self.group_order(self.clock)
            .into_iter()
            .filter_map(|i| self.queue.get(i).map(|g| g.model.clone()))
            .collect()
    }

    /// A waiter's 1-based group position (groups in service order: best class first, then
    /// arrival), or `None` when it no longer waits.
    pub fn position(&self, waiter: WaiterKey) -> Option<usize> {
        let at = self
            .queue
            .iter()
            .position(|g| g.waiters.contains(&waiter))?;
        self.group_order(self.clock)
            .iter()
            .position(|i| *i == at)
            .map(|i| i + 1)
    }

    /// The class a waiter is served as at `now`: its own, one up for every starvation limit it has
    /// waited (so background reaches the `user` class after twice the limit, and then goes by
    /// arrival like any request there).
    fn effective(&self, waiter: &Waiter, now: u64) -> Priority {
        let limit = self.policy.max_background_wait_ms.max(1);
        waiter
            .class
            .promoted_by(now.saturating_sub(waiter.arrived) / limit)
    }

    /// The sort key of a waiter: best class first, then arrival (older first), then its key.
    fn waiter_key(&self, key: WaiterKey, now: u64) -> (std::cmp::Reverse<Priority>, u64, u64) {
        self.waiters.get(&key).map_or(
            (std::cmp::Reverse(Priority::Background), u64::MAX, key.0),
            |w| (std::cmp::Reverse(self.effective(w, now)), w.arrived, key.0),
        )
    }

    /// Indices into the queue, in the order the groups are served: by the group's best waiter (best
    /// class, then the oldest arrival among those), so no model is served ahead of an older request of
    /// the same class only because of where its group sits in the queue. During an active owner hold,
    /// groups with `user` waiters rank ahead of non-user groups and by their `user` waiters alone, so
    /// aged background waiters cannot reorder user groups.
    fn group_order(&self, now: u64) -> Vec<usize> {
        let hold = self.owner_hold_active(now);
        let fallback = (std::cmp::Reverse(Priority::Background), u64::MAX, 0);
        let mut order: Vec<usize> = (0..self.queue.len()).collect();
        order.sort_by_key(|i| {
            let Some(group) = self.queue.get(*i) else {
                return (1u8, fallback);
            };
            if hold {
                if let Some(user_key) = group
                    .waiters
                    .iter()
                    .filter(|k| {
                        self.waiters
                            .get(k)
                            .is_some_and(|w| w.class == Priority::User)
                    })
                    .map(|k| self.waiter_key(*k, now))
                    .min()
                {
                    return (0u8, user_key);
                }
                let other_key = group
                    .waiters
                    .iter()
                    .map(|k| self.waiter_key(*k, now))
                    .min()
                    .unwrap_or(fallback);
                return (1u8, other_key);
            }
            (
                0u8,
                group
                    .waiters
                    .iter()
                    .map(|k| self.waiter_key(*k, now))
                    .min()
                    .unwrap_or(fallback),
            )
        });
        order
    }

    /// A group's waiters in the order they are admitted: best class first, arrival order within a
    /// class.
    fn group_waiters(&self, group: &Group, now: u64) -> Vec<WaiterKey> {
        let mut keys: Vec<WaiterKey> = group.waiters.clone();
        keys.sort_by_key(|k| self.waiter_key(*k, now));
        keys
    }

    /// The ticket a request may hold: the one it named when nothing known uses it (and, under a
    /// lease, when it is the ticket of the request that took the lease and no generation holds it).
    /// Checked and, by the caller, taken within one `&mut self` call, so two requests naming the
    /// same ticket cannot both get it.
    fn claimable(&self, ticket: Option<&str>, lease: Option<LeaseKey>) -> Option<String> {
        let ticket = ticket?;
        let ok = match lease {
            Some(key) => {
                self.lease_ticket(key) == Some(ticket) && !self.generation_tickets.contains(ticket)
            }
            None => !self.ticket_in_use(ticket),
        };
        ok.then(|| ticket.to_owned())
    }

    /// The ticket the request that took `lease` named, if any.
    pub fn lease_ticket(&self, lease: LeaseKey) -> Option<&str> {
        self.leases.get(&lease)?.ticket.as_deref()
    }

    /// Whether `ticket` names a request the scheduler knows now: one that waits or one that holds
    /// a lease.
    pub fn ticket_in_use(&self, ticket: &str) -> bool {
        self.generation_tickets.contains(ticket)
            || self
                .waiters
                .values()
                .any(|w| w.ticket.as_deref() == Some(ticket))
            || self
                .leases
                .values()
                .any(|l| l.ticket.as_deref() == Some(ticket))
    }

    /// Waiters that are people (the `user` class as they arrived, before any aging).
    pub fn user_waiting(&self) -> usize {
        self.waiters
            .values()
            .filter(|w| w.class == Priority::User)
            .count()
    }

    /// Slots `model` uses: one per generation that is running (leased or not, and whether or not
    /// its lease still exists: a lease released or expired under a running generation does not free
    /// its slot), one per lease between generations, and one per detached session generation the
    /// router may still be running for a resume. A slot is free only when what held it has ended.
    fn slot_use(&self, model: &str) -> usize {
        let running =
            usize::try_from(self.in_flight.get(model).copied().unwrap_or(0)).unwrap_or(usize::MAX);
        let idle_leases = self
            .leases
            .values()
            .filter(|l| l.model == model && l.active == 0)
            .count();
        let detached = self
            .session_holds
            .values()
            .filter(|h| h.model == model && self.clock < h.until)
            .count();
        running.saturating_add(idle_leases).saturating_add(detached)
    }

    /// Effective slot cap for a request of `class` on canonical `model`.
    /// Returns `0` when unlimited (legacy `reserve_user_slot = false && policy.slots == 0`, or exempt).
    /// When `reserve_user_slot = true`, derives `total` from the model's observed `total_slots`
    /// (capped by `policy.slots` when `policy.slots > 0`, defaulting to `1` when unobserved), and
    /// caps non-user classes at `max(1, total - 1)` so one slot stays reserved for `Priority::User`
    /// whenever `total >= 2`.
    fn effective_slots_for(&self, model: &str, class: Priority) -> usize {
        if self.exempt(model) {
            return 0;
        }
        if !self.policy.reserve_user_slot {
            return self.policy.slots;
        }
        let observed = self
            .model_total_slots
            .get(model)
            .copied()
            .unwrap_or(1)
            .max(1);
        let total = if self.policy.slots == 0 {
            observed
        } else {
            self.policy.slots.min(observed).max(1)
        };
        if class == Priority::User {
            total
        } else {
            total.saturating_sub(1).max(1)
        }
    }

    /// `model` is an id (callers canonicalise first).
    fn active(&self, model: &str) -> bool {
        self.in_flight.get(model).is_some_and(|n| *n > 0)
            || self.leases.values().any(|l| l.model == model)
    }

    fn in_grace(&self, model: &str, now: u64) -> bool {
        self.grace_until
            .get(model)
            .is_some_and(|&until| now < until)
            || self
                .session_holds
                .values()
                .any(|h| h.model == model && now < h.until)
    }

    /// A group for another model has waited past the fair hold: the holder takes no new work.
    fn draining(&self, now: u64) -> bool {
        let Some(holder) = self.holder.as_deref() else {
            return false;
        };
        self.queue
            .iter()
            .any(|g| g.model != holder && now.saturating_sub(g.first) >= self.cfg.fair_hold_ms)
    }

    fn next(&mut self) -> u64 {
        let key = self.next_key;
        self.next_key = self.next_key.wrapping_add(1).max(1);
        key
    }

    fn reject_count(&mut self, refusal: Refusal) {
        *self.counters.rejected.entry(refusal.code()).or_insert(0) += 1;
    }

    fn refuse(&mut self, refusal: Refusal) -> Arrival {
        self.reject_count(refusal);
        Arrival::Refused(refusal)
    }

    fn lease_capacity_left(&self) -> bool {
        let queued_leases = self
            .waiters
            .values()
            .filter(|w| w.kind == WaitKind::Lease)
            .count();
        self.leases.len() + queued_leases < self.cfg.max_leases
    }

    /// A request (or lease request) that may load or run on `model` (an id or alias) arrives.
    ///
    /// - A request carrying a live lease for `model` always runs (its turn continues), even while
    ///   the router is thought to be down (its own forward then fails if it really is).
    /// - An exempt model runs at once and never takes the slot.
    /// - With the slot free and no queue, or on the holder while no other model waits (or while
    ///   the holder is busy and the fair hold has not passed), it runs at once.
    /// - Otherwise it joins its model's group in the queue, for at most `max_wait_ms` (capped by
    ///   the configured maximum).
    pub fn arrive(
        &mut self,
        now: u64,
        model: &str,
        kind: WaitKind,
        lease: Option<LeaseKey>,
        max_wait_ms: u64,
    ) -> Arrival {
        self.arrive_by(now, model, kind, lease, max_wait_ms, None)
    }

    /// [`Scheduler::arrive`] for a request that may (`hold_key`, the hold it names) or may not carry the maintenance
    /// hold. While a hold is held, chat work without it is refused at once with
    /// [`Refusal::MaintenanceHeld`], which the caller waits out (bounded by the request's wait
    /// limit) and then asks again. Nothing is queued meanwhile, so the queue only ever holds the
    /// holder's own work. Exempt work (embedding and reranking models beside the chat model) never
    /// takes the slot and runs as before, as it did under core's in-process hold. A request that
    /// names a live lease continues its turn. Work of the holder is scheduled as if no hold
    /// existed, and counts as the hold's use (it renews it).
    pub fn arrive_by(
        &mut self,
        now: u64,
        model: &str,
        kind: WaitKind,
        lease: Option<LeaseKey>,
        max_wait_ms: u64,
        hold_key: Option<HoldKey>,
    ) -> Arrival {
        self.arrive_meta(
            now,
            model,
            kind,
            lease,
            max_wait_ms,
            hold_key,
            ArrivalMeta::default(),
        )
    }

    /// [`Scheduler::arrive_by`] for a request with a class and an optional ticket id. Which waiter
    /// goes next when the slot frees is decided by class first, arrival second (see
    /// [`Scheduler::set_policy`]); a request that runs at once is never held back by its class.
    #[allow(clippy::too_many_arguments)]
    pub fn arrive_meta(
        &mut self,
        now: u64,
        model: &str,
        kind: WaitKind,
        lease: Option<LeaseKey>,
        max_wait_ms: u64,
        hold_key: Option<HoldKey>,
        meta: ArrivalMeta,
    ) -> Arrival {
        self.clock = self.clock.max(now);
        // The hold the request names counts only while it is the one held now.
        let by_hold = self.is_holder(hold_key);
        self.counters.arrivals += 1;
        let id = self.canon(model);
        let model = id.as_str();
        let ticket = self.claimable(meta.ticket.as_deref(), lease);
        if let Some(key) = lease {
            let Some(held) = self.leases.get(&key) else {
                return self.refuse(Refusal::LeaseUnknown);
            };
            if held.model != model || kind == WaitKind::Lease {
                return self.refuse(Refusal::LeaseModelMismatch);
            }
            // The lease was granted for its model as it was then: a preset reload, an unload of
            // that model or another model taking the slot may restart it, and whatever approved
            // the lease no longer holds. The lease ends and the caller asks again.
            // Defence in depth (noevia#3027): today non-forced reload/unload refuse while a lease
            // is live and forced ones end leases up front, so `in_maintenance()` and
            // `switch_model() == Some(model)` guard against future state-machine paths, while
            // `!resident` also catches a `small`/exempt model that loses exempt status while
            // another model holds the slot.
            let resident = self.exempt(model) || self.holder.as_deref() == Some(model);
            if self.in_maintenance() || self.switch_model() == Some(model) || !resident {
                self.end_leases(|k, _| k == key, LeaseEnd::Forced);
                return self.refuse(Refusal::LeaseUnknown);
            }
            // A background lease gives way to a person who waits: its next generation is refused
            // (retryable) rather than riding along on the lease it already holds.
            if self
                .leases
                .get(&key)
                .is_some_and(|l| l.class == Priority::Background)
                && !self.exempt(model)
                && self.user_waiting() > 0
            {
                return self.refuse(Refusal::EngineBusy);
            }
            // During a sticky owner-session hold, non-user leases do not start new generations on
            // the chat slot (retryable refusal rather than evicting the owner's prompt cache).
            if self
                .leases
                .get(&key)
                .is_some_and(|l| l.class != Priority::User)
                && !self.exempt(model)
                && !by_hold
                && self.owner_hold_active(now)
            {
                return self.refuse(Refusal::EngineBusy);
            }
            // With a slot limit a generation under a lease may start only if the model has a slot for
            // it: the lease's own idle slot counts as one, every running generation and every
            // detached session generation as another, so a generation that outlived its client
            // (the lease being kept) still blocks the next one.
            let lease_class = self
                .leases
                .get(&key)
                .map(|l| l.class.max(meta.class))
                .unwrap_or(meta.class);
            let slot_cap = self.effective_slots_for(model, lease_class);
            if slot_cap > 0 {
                let own_idle = usize::from(self.leases.get(&key).is_some_and(|l| l.active == 0));
                if self.slot_use(model).saturating_sub(own_idle) >= slot_cap {
                    return self.refuse(Refusal::EngineBusy);
                }
            }
            let Some(held) = self.leases.get_mut(&key) else {
                return self.refuse(Refusal::LeaseUnknown);
            };
            let class = held.class.max(meta.class);
            held.active += 1;
            held.last = now;
            return self.admit_request(now, model, Some(key), class, ticket, false);
        }
        if self.blocks_model_for_pinned(model) {
            return self.refuse(Refusal::PinnedModelProtected);
        }
        if self.router_down() {
            return self.refuse(Refusal::EngineUnavailable);
        }
        // A maintenance hold: chat work of other clients gets no slot until it ends (the caller
        // waits it out). Exempt work never takes the slot and runs as before.
        if self.hold.is_some() && !self.exempt(model) {
            if !by_hold {
                // Not counted: the caller waits and asks again; it counts a final refusal itself.
                return Arrival::Refused(Refusal::MaintenanceHeld);
            }
            self.touch_hold(now);
        }
        // A preset reload may restart any model: chat work queues behind it (below); exempt work,
        // which never queues, is refused until it ends.
        if self.in_maintenance() && self.exempt(model) {
            return self.refuse(Refusal::EngineBusy);
        }
        if self.exempt(model) {
            return match kind {
                WaitKind::Request => {
                    self.admit_request(now, model, None, meta.class, ticket.clone(), false)
                }
                WaitKind::Lease => self.admit_lease(now, model, meta.class, ticket.clone()),
            };
        }
        if self.stuck() {
            return self.refuse(Refusal::SwitchStuck);
        }
        // Background work gives way to a person who waits: it does not ride along on the holder
        // before its next generation, it takes its place in the queue behind them.
        let yields = meta.class == Priority::Background && self.user_waiting() > 0;
        // During a sticky owner-session hold (or unknown owner activity, fail-closed), agent and
        // background requests and leases WAIT in the queue so they never evict the owner's cache.
        // An exempt request queues too; the next poll grants it if it has a slot.
        let held_for_owner =
            !by_hold && meta.class != Priority::User && self.owner_hold_active(now);
        if !yields && !held_for_owner && self.may_admit_now(now, model, meta.class, by_hold) {
            self.holder = Some(model.to_owned());
            return match kind {
                WaitKind::Request => {
                    self.admit_request(now, model, None, meta.class, ticket.clone(), false)
                }
                WaitKind::Lease => self.admit_lease(now, model, meta.class, ticket.clone()),
            };
        }
        if self.waiters.len() >= self.cfg.max_waiters
            || (kind == WaitKind::Lease && !self.lease_capacity_left())
        {
            return self.refuse(Refusal::QueueFull);
        }
        let key = WaiterKey(self.next());
        let wait = max_wait_ms.clamp(1, self.cfg.max_wait_ms);
        self.waiters.insert(
            key,
            Waiter {
                model: model.to_owned(),
                kind,
                arrived: now,
                deadline: now.saturating_add(wait),
                class: meta.class,
                ticket,
                hold_exempt: meta.hold_exempt && kind == WaitKind::Request,
            },
        );
        match self.queue.iter().position(|g| g.model == model) {
            Some(index) => {
                if let Some(group) = self.queue.get_mut(index) {
                    group.waiters.push(key);
                }
            }
            None => {
                self.queue.push_back(Group {
                    model: model.to_owned(),
                    first: now,
                    waiters: vec![key],
                });
            }
        }
        let position = self.position(key).unwrap_or(self.queue.len());
        self.counters.queued += 1;
        Arrival::Queued {
            waiter: key,
            position,
        }
    }

    /// A request that names `model` but asks the router not to load it (`autoload=false`). It
    /// never queues and never causes a switch:
    /// - with a live lease it is handled like any request of that lease;
    /// - when the model is resident here (the holder, or an exempt model the router lists as
    ///   resident) it is admitted and counted at once, even while other models wait (it runs on
    ///   the loaded model and loads nothing), and leaves no residency grace when it ends.
    ///   This bypasses the fair hold on purpose: such a request can never cause a switch, so
    ///   queueing it would only make it wait for, and then trigger, a needless unload. The cost
    ///   is that overlapping `autoload=false` generations on the holder keep it busy longer;
    ///   clients use `autoload=false` for cheap reads. It is
    ///   refused while the router is unreachable, a preset reload runs or its model is being
    ///   unloaded;
    /// - otherwise it cannot load or use the slot and is passed to the router, which answers that
    ///   the model is not loaded.
    pub fn arrive_without_autoload(
        &mut self,
        now: u64,
        model: &str,
        lease: Option<LeaseKey>,
        max_wait_ms: u64,
    ) -> Arrival {
        self.arrive_without_autoload_by(now, model, lease, max_wait_ms, None)
    }

    /// [`Scheduler::arrive_without_autoload`] for a request that may (`hold_key`, the hold it names) carry the
    /// maintenance hold. Such a request loads nothing and never switches, so a hold does not stop
    /// it (core's in-process hold did not either); the holder's use renews the hold.
    pub fn arrive_without_autoload_by(
        &mut self,
        now: u64,
        model: &str,
        lease: Option<LeaseKey>,
        max_wait_ms: u64,
        hold_key: Option<HoldKey>,
    ) -> Arrival {
        self.arrive_without_autoload_meta(
            now,
            model,
            lease,
            max_wait_ms,
            hold_key,
            &ArrivalMeta::default(),
        )
    }

    /// R2-H2: Atomic non-queueing lease admission for restricted automated callers.
    ///
    /// - Exempt models (resident NPU / small sidecars) use normal lease admission.
    /// - Non-exempt models NEVER queue behind `owner_hold`, waiting `User`s, pending switches, or
    ///   maintenance holds, and NEVER return `Arrival::Queued` or `Refusal::MaintenanceHeld`
    ///   (so they cannot trigger `lease_after_hold` or a deferred eviction later).
    /// - Grants immediately ONLY when `model` is `strictly_loaded_holder()` with nothing pending;
    ///   otherwise refuses with `EngineUnavailable`, `EngineBusy`, `QueueFull`, or
    ///   `AutomatedLoadDenied`.
    pub fn arrive_lease_no_load(
        &mut self,
        now: u64,
        model: &str,
        hold_key: Option<HoldKey>,
        meta: ArrivalMeta,
    ) -> Arrival {
        let id = self.canon(model);
        if self.exempt(&id) {
            return self.arrive_meta(
                now,
                &id,
                WaitKind::Lease,
                None,
                self.cfg.max_wait_ms,
                hold_key,
                meta,
            );
        }
        self.counters.arrivals += 1;
        if self.router_down() {
            return self.refuse(Refusal::EngineUnavailable);
        }
        if self.hold.is_some() || self.in_maintenance() || self.is_transitioning() {
            return self.refuse(Refusal::EngineBusy);
        }
        if self.strictly_loaded_holder() != Some(id.as_str()) {
            return self.refuse(Refusal::AutomatedLoadDenied);
        }
        if self.user_waiting() > 0
            || self.owner_hold_active(now)
            || !self.queue.is_empty()
            || !self.may_admit_now(now, &id, meta.class, false)
        {
            return self.refuse(Refusal::EngineBusy);
        }
        if !self.lease_capacity_left() {
            return self.refuse(Refusal::QueueFull);
        }
        let ticket = self.claimable(meta.ticket.as_deref(), None);
        self.admit_lease(now, &id, meta.class, ticket)
    }

    /// [`Scheduler::arrive_without_autoload_by`] for a request with a class: a background one gives
    /// way to a person who waits, like every other path.
    pub fn arrive_without_autoload_meta(
        &mut self,
        now: u64,
        model: &str,
        lease: Option<LeaseKey>,
        max_wait_ms: u64,
        hold_key: Option<HoldKey>,
        meta: &ArrivalMeta,
    ) -> Arrival {
        // The hold the request names counts only while it is the one held now.
        let by_hold = self.is_holder(hold_key);
        let id = self.canon(model);
        if lease.is_some() {
            // The class and ticket go with it: a leased generation is claimed and yields like any other.
            return self.arrive_meta(
                now,
                &id,
                WaitKind::Request,
                lease,
                max_wait_ms,
                hold_key,
                meta.clone(),
            );
        }
        let resident_here = self.holder.as_deref() == Some(id.as_str())
            || (self.exempt(&id)
                && self
                    .listing
                    .as_ref()
                    .and_then(|l| l.status_of(&id))
                    .is_some_and(|s| s.resident()));
        self.counters.arrivals += 1;
        if !resident_here {
            return Arrival::Pass;
        }
        if self.router_down() {
            return self.refuse(Refusal::EngineUnavailable);
        }
        if self.in_maintenance() || self.switch_model() == Some(id.as_str()) {
            return self.refuse(Refusal::EngineBusy);
        }
        if meta.class == Priority::Background && !self.exempt(&id) && self.user_waiting() > 0 {
            return self.refuse(Refusal::EngineBusy);
        }
        if !by_hold
            && meta.class != Priority::User
            && !self.exempt(&id)
            && self.hold_stops(self.owner_hold_active(now), meta.hold_exempt, &id)
        {
            return self.refuse(Refusal::EngineBusy);
        }
        // A request that loads nothing still takes a slot on a model with a slot limit.
        let slot_cap = self.effective_slots_for(&id, meta.class);
        if slot_cap > 0 && self.slot_use(&id) >= slot_cap {
            return self.refuse(Refusal::EngineBusy);
        }
        if by_hold {
            self.touch_hold(now);
        }
        let ticket = self.claimable(meta.ticket.as_deref(), None);
        self.admit_request(now, &id, None, meta.class, ticket, true)
    }

    /// A person's request for "whatever chat model is loaded" (the gate's active-model alias)
    /// arrives. It waits for a slot like a request that names the model, but it never loads a
    /// model and never causes a switch: when a switch someone else asked for happens while it
    /// waits, it runs on the new model. With no chat model loaded and none on its way it is
    /// refused (`automated_load_denied`). `may_wake`: a sleeping model counts as loaded.
    ///
    /// The ticket of the admission names the model it was admitted on.
    pub fn arrive_following(
        &mut self,
        now: u64,
        may_wake: bool,
        max_wait_ms: u64,
        hold_key: Option<HoldKey>,
        ticket: Option<&str>,
    ) -> Arrival {
        self.clock = self.clock.max(now);
        self.counters.arrivals += 1;
        if self.router_down() {
            return self.refuse(Refusal::EngineUnavailable);
        }
        if self.hold.is_some() {
            if !self.is_holder(hold_key) {
                // Not counted, as in `arrive_meta`: the caller waits and asks again.
                return Arrival::Refused(Refusal::MaintenanceHeld);
            }
            self.touch_hold(now);
        }
        if self.stuck() {
            return self.refuse(Refusal::SwitchStuck);
        }
        let ticket = self.claimable(ticket, None);
        match self.follow(now, may_wake) {
            Follow::Nothing => return self.refuse(Refusal::AutomatedLoadDenied),
            Follow::Run(model)
                if self.followers.is_empty()
                    && self.follower_fits(now, &model, (now, u64::MAX)) =>
            {
                return self.admit_request(now, &model, None, Priority::User, ticket, false);
            }
            Follow::Run(_) | Follow::Wait => {}
        }
        if self.waiters.len() >= self.cfg.max_waiters {
            return self.refuse(Refusal::QueueFull);
        }
        let key = WaiterKey(self.next());
        self.waiters.insert(
            key,
            Waiter {
                model: String::new(),
                kind: WaitKind::Request,
                arrived: now,
                deadline: now.saturating_add(max_wait_ms.clamp(1, self.cfg.max_wait_ms)),
                class: Priority::User,
                ticket,
                hold_exempt: false,
            },
        );
        self.followers.push((key, may_wake));
        self.counters.queued += 1;
        Arrival::Queued {
            waiter: key,
            position: self.followers.len(),
        }
    }

    fn follow(&self, now: u64, may_wake: bool) -> Follow {
        if self.switching() {
            return Follow::Wait;
        }
        let named_waits = self.next_eligible_group(now).is_some();
        let holder = self.holder.as_deref().filter(|h| !self.not_chat(h));
        let Some(holder) = holder else {
            return if named_waits {
                Follow::Wait
            } else {
                Follow::Nothing
            };
        };
        let status = self.listing.as_ref().and_then(|l| l.status_of(holder));
        match status {
            Some(crate::RowStatus::Loaded) => Follow::Run(holder.to_owned()),
            Some(crate::RowStatus::Sleeping) if may_wake => Follow::Run(holder.to_owned()),
            Some(crate::RowStatus::Loading) => Follow::Wait,
            // A request that names a model is loading or waking it, or did since the last listing.
            _ if named_waits || self.active(holder) || self.listing_is_older_than(holder) => {
                Follow::Wait
            }
            _ => Follow::Nothing,
        }
    }

    /// Whether `model` is one the active-model alias never stands for.
    fn not_chat(&self, model: &str) -> bool {
        self.exempt(model)
            || self
                .cfg
                .not_chat
                .iter()
                .any(|name| self.canon(name) == model)
    }

    /// Whether a follower (`age`: its arrival and key) may start on the holder `model`. It is held
    /// to the rules of a `user` request that names the model: a free slot, people in arrival
    /// order, and another model's turn when someone ahead of it waits for that one.
    fn follower_fits(&self, now: u64, model: &str, age: (u64, u64)) -> bool {
        let slot_cap = self.effective_slots_for(model, Priority::User);
        if slot_cap > 0 && self.slot_use(model) >= slot_cap {
            return false;
        }
        let hold = self.owner_hold_active(now);
        let mine = (std::cmp::Reverse(Priority::User), age.0, age.1);
        let ahead = |group: &Group| {
            group.waiters.iter().any(|k| {
                self.waiters
                    .get(k)
                    .is_some_and(|w| !hold || w.class == Priority::User)
                    && self.waiter_key(*k, now) < mine
            })
        };
        if self.queue.iter().any(|g| g.model == model && ahead(g)) {
            return false;
        }
        !self.queue.iter().any(|g| g.model != model && ahead(g))
            || ((self.active(model) || self.in_grace(model, now)) && !self.draining(now))
    }

    fn serve_followers(&mut self, now: u64) {
        for (key, may_wake) in self.followers.clone() {
            let Some(arrived) = self.waiters.get(&key).map(|w| w.arrived) else {
                continue;
            };
            let model = match self.follow(now, may_wake) {
                Follow::Run(model) if self.follower_fits(now, &model, (arrived, key.0)) => model,
                Follow::Run(_) | Follow::Wait => continue,
                Follow::Nothing => {
                    self.reject(now, key, Refusal::AutomatedLoadDenied);
                    continue;
                }
            };
            self.followers.retain(|(k, _)| *k != key);
            if let Some(waiter) = self.waiters.get_mut(&key) {
                waiter.model.clone_from(&model);
            }
            self.touch(&model);
            self.grant(now, key);
        }
    }

    fn has_user_waiter(&self, group: &Group) -> bool {
        group.waiters.iter().any(|k| {
            self.waiters
                .get(k)
                .is_some_and(|w| w.class == Priority::User)
        })
    }

    /// `by_hold`: work of the holder of the maintenance hold, which the owner hold does not stop.
    fn may_admit_now(&self, now: u64, model: &str, class: Priority, by_hold: bool) -> bool {
        if self.switching() {
            return false;
        }
        let owner_hold = !by_hold && self.owner_hold_active(now);
        if owner_hold && class != Priority::User {
            return false;
        }
        match self.holder.as_deref() {
            None => {
                if owner_hold {
                    !self.waiters.values().any(|w| w.class == Priority::User)
                } else {
                    self.queue.is_empty()
                }
            }
            Some(holder) if holder == model => {
                // With a slot limit, a full model keeps new work in the gate's priority queue, and
                // work already queued for the model goes first (it is ordered by class there).
                // During an owner hold, a new user turn bypasses queued non-user waiters so it
                // lands directly on the warm slot.
                let slot_cap = self.effective_slots_for(holder, class);
                let queued_same_model =
                    if owner_hold || (self.policy.reserve_user_slot && class == Priority::User) {
                        self.queue
                            .iter()
                            .any(|g| g.model == holder && self.has_user_waiter(g))
                    } else {
                        self.queue.iter().any(|g| g.model == holder)
                    };
                if slot_cap > 0 && (self.slot_use(holder) >= slot_cap || queued_same_model) {
                    return false;
                }
                if owner_hold {
                    let other_user_waits = self
                        .queue
                        .iter()
                        .any(|g| g.model != holder && self.has_user_waiter(g));
                    return !other_user_waits
                        || ((self.active(holder) || self.in_grace(holder, now))
                            && !self.draining(now));
                }
                let others_wait = self.queue.iter().any(|g| g.model != holder);
                // Work in flight, a live lease or the residency grace keeps the holder's next
                // calls riding along until the fair hold has passed.
                !others_wait
                    || ((self.active(holder) || self.in_grace(holder, now)) && !self.draining(now))
            }
            Some(_) => false,
        }
    }

    fn touch(&mut self, model: &str) {
        self.touched_at.insert(model.to_owned(), self.epoch);
    }

    fn admit_request(
        &mut self,
        now: u64,
        model: &str,
        lease: Option<LeaseKey>,
        class: Priority,
        claimed: Option<String>,
        read_only: bool,
    ) -> Arrival {
        self.touch(model);
        if let Some(ticket) = &claimed {
            self.generation_tickets.insert(ticket.clone());
        }
        *self.in_flight.entry(model.to_owned()).or_insert(0) += 1;
        if class == Priority::User && !read_only {
            *self.user_in_flight.entry(model.to_owned()).or_insert(0) += 1;
            self.refresh_owner_hold(now, model);
        }
        if lease.is_none() {
            *self.unleased.entry(model.to_owned()).or_insert(0) += 1;
        }
        self.counters.admitted += 1;
        Arrival::Admitted(Admission::Request(Ticket {
            model: model.to_owned(),
            lease,
            read_only,
            claimed,
            class,
        }))
    }

    fn admit_lease(
        &mut self,
        now: u64,
        model: &str,
        class: Priority,
        ticket: Option<String>,
    ) -> Arrival {
        if self.leases.len() >= self.cfg.max_leases {
            return self.refuse(Refusal::QueueFull);
        }
        let key = self.create_lease(now, model, class, ticket);
        self.counters.admitted += 1;
        Arrival::Admitted(Admission::Lease(key))
    }

    fn create_lease(
        &mut self,
        now: u64,
        model: &str,
        class: Priority,
        ticket: Option<String>,
    ) -> LeaseKey {
        self.touch(model);
        let seen_resident = self
            .listing
            .as_ref()
            .and_then(|l| l.status_of(model))
            .is_some_and(|s| s.resident());
        let key = LeaseKey(self.next());
        self.leases.insert(
            key,
            Lease {
                model: model.to_owned(),
                active: 0,
                last: now,
                created: now,
                class,
                ticket,
                seen_resident,
            },
        );
        if class == Priority::User {
            self.refresh_owner_hold(now, model);
        }
        self.counters.leases_granted += 1;
        key
    }

    /// An admitted request ended (completed, failed or its client went away). A request without
    /// a lease leaves its model the residency grace.
    pub fn finish(&mut self, now: u64, ticket: &Ticket) {
        self.clock = self.clock.max(now);
        if let Some(claimed) = &ticket.claimed {
            self.generation_tickets.remove(claimed);
        }
        match self.in_flight.get_mut(&ticket.model) {
            Some(count) if *count > 0 => {
                *count -= 1;
                if *count == 0 {
                    self.in_flight.remove(&ticket.model);
                }
            }
            _ => {
                self.counters.finish_without_admission += 1;
                return;
            }
        }
        if ticket.class == Priority::User && !ticket.read_only {
            if let Some(count) = self.user_in_flight.get_mut(&ticket.model) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.user_in_flight.remove(&ticket.model);
                }
            }
            if !self.exempt(&ticket.model) {
                self.refresh_owner_hold(now, &ticket.model);
            }
        }
        if ticket.lease.is_none() {
            if let Some(count) = self.unleased.get_mut(&ticket.model) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.unleased.remove(&ticket.model);
                }
            }
        }
        self.touch(&ticket.model);
        match ticket.lease {
            Some(key) => {
                if let Some(lease) = self.leases.get_mut(&key) {
                    lease.active = lease.active.saturating_sub(1);
                    lease.last = now;
                    lease.seen_resident = true;
                }
            }
            None => {
                if !ticket.read_only && !self.exempt(&ticket.model) {
                    self.extend_grace(
                        &ticket.model,
                        now.saturating_add(self.cfg.residency_grace_ms),
                    );
                }
            }
        }
    }

    fn extend_grace(&mut self, model: &str, until: u64) {
        let entry = self.grace_until.entry(model.to_owned()).or_insert(0);
        *entry = (*entry).max(until);
    }

    /// A session generation (conversation `conv_id`) on `model` lost its client before its
    /// answer ended: the router may go on generating it for a later resume, so the model is held
    /// for the session hold (never switched away meanwhile; the fair hold still stops new work
    /// riding along). The hold is tracked per conversation and numbered: a new generation of the
    /// same conversation replaces it with a fresh hold (new number, hold and cap from now), as
    /// the router replaces the session. [`Scheduler::release_session`] ends it early (an
    /// explicit stop, or the generation ended), [`Scheduler::release_session_generation`] ends it
    /// only if it is still the hold of that number (a lookup answer about it), and
    /// [`Scheduler::extend_session`] renews it while the router still runs the generation, up to
    /// the lease hard limit after it began.
    pub fn hold_session(&mut self, now: u64, conv_id: &str, model: &str) {
        let id = self.canon(model);
        if self.exempt(&id) {
            return;
        }
        let until = now.saturating_add(self.cfg.session_hold_ms);
        if !self.session_holds.contains_key(conv_id)
            && self.session_holds.len() >= MAX_SESSION_HOLDS
        {
            self.extend_grace(&id, until);
            return;
        }
        let cap = now.saturating_add(self.cfg.session_hold_ms.max(self.cfg.lease_hard_ms));
        let generation = self.next();
        self.session_holds.insert(
            conv_id.to_owned(),
            SessionHold {
                model: id,
                until,
                cap,
                generation,
            },
        );
    }

    /// The router still runs the detached generation of `conv_id` whose hold has number
    /// `generation`: the hold is renewed for another session hold (never past its cap).
    /// `false`: no live hold of that number.
    pub fn extend_session(&mut self, now: u64, conv_id: &str, generation: u64) -> bool {
        let hold_ms = self.cfg.session_hold_ms;
        match self.session_holds.get_mut(conv_id) {
            Some(hold) if now < hold.until && hold.generation == generation => {
                hold.until = hold.until.max(now.saturating_add(hold_ms)).min(hold.cap);
                true
            }
            _ => false,
        }
    }

    /// The session `conv_id` was stopped or its generation ended: its hold ends now. `false`: no
    /// such hold.
    pub fn release_session(&mut self, conv_id: &str) -> bool {
        self.session_holds.remove(conv_id).is_some()
    }

    /// The router reports the generation whose hold has number `generation` done: that hold
    /// ends now. A hold made since (a newer generation) is kept. `false`: no hold of that number.
    pub fn release_session_generation(&mut self, conv_id: &str, generation: u64) -> bool {
        if self
            .session_holds
            .get(conv_id)
            .is_some_and(|h| h.generation == generation)
        {
            self.session_holds.remove(conv_id);
            true
        } else {
            false
        }
    }

    /// The live session holds: conversation id and hold number.
    pub fn held_sessions(&self, now: u64) -> Vec<(String, u64)> {
        self.session_holds
            .iter()
            .filter(|(_, h)| now < h.until)
            .map(|(c, h)| (c.clone(), h.generation))
            .collect()
    }

    /// The model a live session hold keeps, if any.
    pub fn session_hold_model(&self, now: u64, conv_id: &str) -> Option<&str> {
        self.session_holds
            .get(conv_id)
            .filter(|h| now < h.until)
            .map(|h| h.model.as_str())
    }

    /// A stream resume (`GET /v1/stream`) of a session on `model` (the holder when the session's
    /// model is not known). It runs on that model without loading anything, so it is counted in
    /// flight when the model is resident here and no unload of it is under way; `None`: not
    /// counted (the router answers it, typically that the stream is gone).
    pub fn attach(&mut self, model: Option<&str>) -> Option<Ticket> {
        let id = match model {
            Some(model) => self.canon(model),
            None => self.holder.clone()?,
        };
        if self.switch_model() == Some(id.as_str()) {
            return None;
        }
        let resident = self.holder.as_deref() == Some(id.as_str())
            || (self.exempt(&id)
                && self
                    .listing
                    .as_ref()
                    .and_then(|l| l.status_of(&id))
                    .is_some_and(|s| s.resident()));
        if !resident {
            return None;
        }
        self.touch(&id);
        *self.in_flight.entry(id.clone()).or_insert(0) += 1;
        *self.unleased.entry(id.clone()).or_insert(0) += 1;
        Some(Ticket {
            model: id,
            lease: None,
            read_only: false,
            claimed: None,
            class: Priority::Background,
        })
    }

    /// The client ends its lease. Its requests still in flight keep counting until they end.
    pub fn release_lease(&mut self, lease: LeaseKey) -> bool {
        self.release_lease_at(self.clock, lease)
    }

    /// The client ends its lease at `now`. A user-class lease refreshes the sticky owner-session
    /// hold so background work waits for the configured hold duration after the turn finishes.
    pub fn release_lease_at(&mut self, now: u64, lease: LeaseKey) -> bool {
        self.clock = self.clock.max(now);
        if let Some(removed) = self.leases.remove(&lease) {
            self.counters.leases_ended += 1;
            if removed.class == Priority::User && !self.exempt(&removed.model) {
                self.refresh_owner_hold(self.clock, &removed.model);
            }
            true
        } else {
            false
        }
    }

    /// Gives back a lease whose grant was never delivered to its client (does not extend an
    /// owner-session hold).
    pub fn cancel_lease(&mut self, lease: LeaseKey) -> bool {
        if self.leases.remove(&lease).is_some() {
            self.counters.leases_ended += 1;
            true
        } else {
            false
        }
    }

    /// A waiter's client went away.
    pub fn cancel(&mut self, waiter: WaiterKey) {
        if self.waiters.remove(&waiter).is_none() {
            return;
        }
        for group in &mut self.queue {
            group.waiters.retain(|w| *w != waiter);
        }
        self.queue.retain(|g| !g.waiters.is_empty());
        self.followers.retain(|(k, _)| *k != waiter);
    }

    /// A read of the router's listing starts; its answer goes to [`Scheduler::observe_at`] with
    /// the returned number.
    pub fn listing_requested(&mut self) -> u64 {
        self.epoch = self.epoch.saturating_add(1);
        self.epoch
    }

    /// A listing read just now (both steps at once).
    pub fn observe(&mut self, listing: Listing) {
        let ticket = self.listing_requested();
        self.observe_at(ticket, listing);
    }

    /// The router answered the listing read numbered `ticket`.
    pub fn observe_at(&mut self, ticket: u64, listing: Listing) {
        self.router_down_since = None;
        self.listing_failures = 0;
        if ticket <= self.listing_ticket {
            // A read that started before the listing already applied: older news.
            return;
        }
        self.listing_ticket = ticket;
        self.small = listing
            .rows
            .iter()
            .filter(|r| r.small)
            .map(|r| r.id.clone())
            .collect();
        // noevia#3027: track residency of leased models and end any once-resident lease whose
        // model a fresh listing (started after its last touch) reports non-resident, so a
        // router-side crash/restart cannot reuse the old lease across an unchecked lazy reload.
        for lease in self.leases.values_mut() {
            if listing
                .status_of(&lease.model)
                .is_some_and(|s| s.resident())
            {
                lease.seen_resident = true;
            }
        }
        let departed_leases: Vec<LeaseKey> = self
            .leases
            .iter()
            .filter(|(_, lease)| {
                let touched = self.touched_at.get(&lease.model).copied().unwrap_or(0);
                lease.seen_resident
                    && ticket > touched
                    && !listing
                        .status_of(&lease.model)
                        .is_some_and(|s| s.resident())
            })
            .map(|(k, _)| *k)
            .collect();
        if !departed_leases.is_empty() {
            self.end_leases(|k, _| departed_leases.contains(&k), LeaseEnd::Forced);
        }
        if let Some(model) = self.switch_model().map(str::to_owned) {
            // Only a read started after the unload was asked for can show the model gone.
            let gone = ticket > self.switch_epoch
                && !listing.status_of(&model).is_some_and(|s| s.resident());
            if gone {
                if let Switch::Unloading { since, .. } = &self.switch {
                    self.swap_ms = Some(self.clock.saturating_sub(*since));
                }
                self.switch = Switch::Idle;
                if self.holder.as_deref() == Some(model.as_str()) && !self.active(&model) {
                    self.holder = None;
                }
            }
        }
        if !self.switching() && self.holder.is_none() {
            let resident = listing
                .rows
                .iter()
                .find(|r| r.status.resident() && !self.exempt(&r.id));
            if let Some(row) = resident {
                self.holder = Some(row.id.clone());
            }
        }
        self.listing = Some(listing);
    }

    /// The router could not be reached at all (a connection was refused or failed).
    pub fn router_unreachable(&mut self, now: u64) {
        self.router_down_since.get_or_insert(now);
    }

    /// A listing failed without a connection error (a slow or malformed answer). Only several in
    /// a row count as the router being down, so one slow listing never fails a turn.
    pub fn listing_failed(&mut self, now: u64) {
        self.listing_failures = self.listing_failures.saturating_add(1);
        if self.listing_failures >= LISTING_FAILURES_FOR_DOWN {
            self.router_unreachable(now);
        }
    }

    /// The router answered an unload this scheduler asked for.
    pub fn unload_result(&mut self, now: u64, model: &str, outcome: UnloadOutcome) {
        if self.switch_model() != Some(model) {
            return;
        }
        match outcome {
            UnloadOutcome::Accepted => {}
            UnloadOutcome::NotRunning => {
                self.switch = Switch::Idle;
                if self.holder.as_deref() == Some(model) && !self.active(model) {
                    self.holder = None;
                }
            }
            UnloadOutcome::Refused => {
                // The router is up but did not unload: try the switch again a little later.
                self.switch = Switch::Idle;
                self.switch_backoff_until = now.saturating_add(REFUSED_UNLOAD_BACKOFF_MS);
            }
            UnloadOutcome::Failed => {
                self.switch = Switch::Idle;
                self.router_unreachable(now);
            }
        }
    }

    /// An explicit unload (`POST /models/unload`, `DELETE /models`) of `model` (an id or alias).
    /// Refused while the model is in use unless `force` (the caller checked the admin token). On
    /// `Ok`, the caller forwards the unload and reports the answer through
    /// [`Scheduler::unload_result`] (it must, whatever happens to its client). When the model holds
    /// the chat slot, new chat work waits until the listing shows it gone; an exempt or
    /// non-resident model never blocks chat admission.
    pub fn admin_unload(&mut self, now: u64, model: &str, force: bool) -> Result<(), Refusal> {
        self.admin_unload_by(now, model, force, None)
    }

    /// [`Scheduler::admin_unload`] for a request that may (`hold_key`, the hold it names) carry the maintenance hold.
    /// While a hold is held, an unload without it is refused [`Refusal::EngineBusy`] unless it is
    /// an admin force (the memory watchdog's last resort). During a preset reload only an admin
    /// force passes (sbstndalton/noevia#2133): a reload loads models, the moment memory runs
    /// short, so the last resort must not wait it out. It leaves the reload's maintenance state
    /// as it is, so nothing new is admitted until the reload ends.
    pub fn admin_unload_by(
        &mut self,
        now: u64,
        model: &str,
        force: bool,
        hold_key: Option<HoldKey>,
    ) -> Result<(), Refusal> {
        self.admin_unload_with_break_glass(now, model, force, hold_key, false)
    }

    /// Like [`Scheduler::admin_unload_by`], with explicit `allow_pinned` break-glass control for
    /// unloading the configured pinned brain model (`INFERENCE_GATE_PINNED_MODEL`).
    pub fn admin_unload_with_break_glass(
        &mut self,
        now: u64,
        model: &str,
        force: bool,
        hold_key: Option<HoldKey>,
        allow_pinned: bool,
    ) -> Result<(), Refusal> {
        if !allow_pinned && self.is_pinned_model(model) {
            self.counters.unloads_refused += 1;
            self.reject_count(Refusal::PinnedModelProtected);
            return Err(Refusal::PinnedModelProtected);
        }
        // The hold the request names counts only while it is the one held now.
        let by_hold = self.is_holder(hold_key);
        if self.hold.is_some() {
            if by_hold {
                self.touch_hold(now);
            } else if !force {
                self.counters.unloads_refused += 1;
                self.reject_count(Refusal::EngineBusy);
                return Err(Refusal::EngineBusy);
            }
        }
        let id = self.canon(model);
        let model = id.as_str();
        if self.router_down() {
            self.reject_count(Refusal::EngineUnavailable);
            return Err(Refusal::EngineUnavailable);
        }
        let same = self.switch_model() == Some(model);
        let reloading = self.in_maintenance();
        let refused = if reloading {
            !force
        } else {
            self.switching() && !(same && force)
        };
        if refused {
            self.counters.unloads_refused += 1;
            self.reject_count(Refusal::EngineBusy);
            return Err(Refusal::EngineBusy);
        }
        let owner_held_here = !self.exempt(model) && self.owner_hold_active(now);
        if !force && (self.active(model) || (!by_hold && owner_held_here)) {
            self.counters.unloads_refused += 1;
            self.reject_count(Refusal::ModelInUse);
            return Err(Refusal::ModelInUse);
        }
        if force {
            if self.owner_hold.as_ref().is_some_and(|h| h.model == model) {
                self.owner_hold = None;
            }
            if self.active(model) {
                self.counters.unloads_forced += 1;
                self.end_leases(|_, l| l.model == model, LeaseEnd::Forced);
            }
        }
        let holds_slot = self.holder.as_deref() == Some(model)
            || (!self.exempt(model)
                && self
                    .listing
                    .as_ref()
                    .and_then(|l| l.status_of(model))
                    .is_some_and(|s| s.resident()));
        if !same && holds_slot && !reloading {
            self.switch_epoch = self.epoch;
            self.switch = Switch::Unloading {
                model: model.to_owned(),
                since: now,
                attempt: 1,
            };
        }
        Ok(())
    }

    /// A router preset reload starts. The router unloads every model whose preset changed, busy or
    /// not, so it is allowed only while nothing is in flight, no lease is live and no switch runs
    /// (an admin may force it past work in flight; that ends every live lease). On `Ok` the scheduler is in maintenance: no
    /// new work is admitted (it queues) until [`Scheduler::end_maintenance`], which the caller must
    /// report however the reload ends.
    pub fn begin_maintenance(&mut self, now: u64, force: bool) -> Result<(), Refusal> {
        self.begin_maintenance_by(now, force, None)
    }

    /// [`Scheduler::begin_maintenance`] for a reload that may (`hold_key`, the hold it names) carry the maintenance
    /// hold. While a hold is held, a reload without it is refused [`Refusal::EngineBusy`], even an
    /// admin force: the holder is changing or measuring the models the reload would restart.
    pub fn begin_maintenance_by(
        &mut self,
        now: u64,
        force: bool,
        hold_key: Option<HoldKey>,
    ) -> Result<(), Refusal> {
        // The hold the request names counts only while it is the one held now.
        let by_hold = self.is_holder(hold_key);
        if self.hold.is_some() {
            if !by_hold {
                self.reject_count(Refusal::EngineBusy);
                return Err(Refusal::EngineBusy);
            }
            self.touch_hold(now);
        }
        if self.router_down() {
            self.reject_count(Refusal::EngineUnavailable);
            return Err(Refusal::EngineUnavailable);
        }
        let busy = !self.in_flight.is_empty()
            || !self.leases.is_empty()
            || (!by_hold && self.owner_hold_active(now));
        if self.switching() || (busy && !force) {
            self.reject_count(Refusal::EngineBusy);
            return Err(Refusal::EngineBusy);
        }
        // A forced reload may restart any model, so no lease outlives it: each was approved for
        // its model as it was loaded before the reload.
        if force {
            self.owner_hold = None;
            self.end_leases(|_, _| true, LeaseEnd::Forced);
        }
        self.switch = Switch::Maintenance { since: now };
        Ok(())
    }

    /// Ends the leases `which` picks, as `end`, and reports each.
    fn end_leases(&mut self, which: impl Fn(LeaseKey, &Lease) -> bool, end: LeaseEnd) {
        let ended: Vec<LeaseKey> = self
            .leases
            .iter()
            .filter(|(k, l)| which(**k, l))
            .map(|(k, _)| *k)
            .collect();
        for lease in ended {
            self.leases.remove(&lease);
            self.counters.leases_ended += 1;
            self.actions.push(Action::LeaseEnded { lease, end });
        }
    }

    /// The preset reload ended (answered, failed or timed out).
    pub fn end_maintenance(&mut self) {
        if self.in_maintenance() {
            self.switch = Switch::Idle;
            self.reload_epoch = self.epoch;
        }
    }

    /// Takes the maintenance hold: the one exclusion that a preset write, a calibration, an
    /// auto-tune or a throughput sweep needs (sbstndalton/noevia#2187). It is granted only while
    /// nothing runs: no request in flight, no live lease, nobody queued, no switch, unload or
    /// preset reload under way and no detached session generation held
    /// ([`Refusal::EngineBusy`]); and only one is held at a time ([`Refusal::MaintenanceHeld`]).
    ///
    /// While it is held, work that does not carry it gets no slot (see [`Scheduler::arrive_by`]).
    /// It ends by [`Scheduler::end_hold`], or on its own once its holder has neither renewed
    /// ([`Scheduler::renew_hold`]) nor used it for `idle_ms` (at least 1 ms), so a holder that
    /// died never pauses the engine for longer than that; [`Scheduler::poll`] then reports
    /// [`Action::HoldEnded`]. There is no hard limit: a calibration may run for hours while it
    /// keeps renewing.
    pub fn begin_hold(&mut self, now: u64, idle_ms: u64, reason: &str) -> Result<HoldKey, Refusal> {
        if self.hold.is_some() {
            return Err(Refusal::MaintenanceHeld);
        }
        let live_sessions = self.session_holds.values().any(|h| now < h.until);
        // Exempt work (embedding and reranking models beside the chat model) never takes the slot
        // and runs while a hold is held, so it does not keep one from being taken either.
        let chat_in_flight = self
            .in_flight
            .iter()
            .any(|(model, n)| *n > 0 && !self.exempt(model));
        let chat_leases = self.leases.values().any(|l| !self.exempt(&l.model));
        if self.switching()
            || chat_in_flight
            || chat_leases
            || !self.waiters.is_empty()
            || live_sessions
        {
            return Err(Refusal::EngineBusy);
        }
        let key = HoldKey(self.next());
        self.hold = Some(Hold {
            key,
            since: now,
            last: now,
            idle_ms: idle_ms.max(1),
            reason: reason.to_owned(),
        });
        Ok(key)
    }

    /// The holder of `key` is still at work: its idle time starts again, and its reason changes
    /// when `reason` is given. `false`: that hold is not held (released or expired).
    pub fn renew_hold(&mut self, now: u64, key: HoldKey, reason: Option<&str>) -> bool {
        match self.hold.as_mut() {
            Some(hold) if hold.key == key && now.saturating_sub(hold.last) < hold.idle_ms => {
                hold.last = now;
                if let Some(reason) = reason {
                    reason.clone_into(&mut hold.reason);
                }
                true
            }
            _ => false,
        }
    }

    /// The holder gives the hold `key` back. `false`: it was not held.
    pub fn end_hold(&mut self, key: HoldKey) -> bool {
        if self.hold.as_ref().is_some_and(|h| h.key == key) {
            self.hold = None;
            true
        } else {
            false
        }
    }

    /// Whether the hold `key` is held (and not past its idle limit at `now`).
    pub fn hold_live(&self, now: u64, key: HoldKey) -> bool {
        self.hold
            .as_ref()
            .is_some_and(|h| h.key == key && now.saturating_sub(h.last) < h.idle_ms)
    }

    /// Whether a maintenance hold is held.
    pub fn held(&self) -> bool {
        self.hold.is_some()
    }

    /// The maintenance hold for `GET /gate/v1/status`, if one is held.
    pub fn hold_status(&self, now: u64) -> Option<HoldStatus> {
        self.hold.as_ref().map(|h| HoldStatus {
            reason: h.reason.clone(),
            held_ms: now.saturating_sub(h.since),
            idle_ttl_ms: h.idle_ms,
        })
    }

    /// Whether `key` names the hold held now (a released hold's key never matches a later one).
    fn is_holder(&self, key: Option<HoldKey>) -> bool {
        key.is_some_and(|k| self.hold.as_ref().is_some_and(|h| h.key == k))
    }

    fn touch_hold(&mut self, now: u64) {
        if let Some(hold) = self.hold.as_mut() {
            hold.last = hold.last.max(now);
        }
    }

    /// Advances time: ends leases, refuses expired waiters, notices a stuck unload, and when the
    /// holder is idle and another model waits, asks for its unload or grants the next group.
    /// Returns the actions for the caller.
    pub fn poll(&mut self, now: u64) -> Vec<Action> {
        self.clock = self.clock.max(now);
        self.session_holds.retain(|_, h| now < h.until);
        if self.owner_hold.as_ref().is_some_and(|h| now >= h.until) {
            self.owner_hold = None;
        }
        if let Some(hold) = self
            .hold
            .take_if(|h| now.saturating_sub(h.last) >= h.idle_ms)
        {
            self.actions.push(Action::HoldEnded {
                hold: hold.key,
                end: HoldEnd::Expired,
            });
        }
        self.expire_leases(now);
        if let Some(since) = self.router_down_since {
            if now.saturating_sub(since) >= self.cfg.router_down_grace_ms {
                self.reject_all(now, Refusal::EngineUnavailable);
            }
        }
        let expired: Vec<WaiterKey> = self
            .waiters
            .iter()
            .filter(|(_, w)| now >= w.deadline)
            .map(|(k, _)| *k)
            .collect();
        for key in expired {
            self.reject(now, key, Refusal::QueueTimeout);
        }
        match &self.switch {
            Switch::Unloading {
                model,
                since,
                attempt,
            } if now.saturating_sub(*since) >= self.cfg.unload_timeout_ms => {
                self.switch = Switch::Stuck {
                    model: model.clone(),
                    since: now,
                    attempt: *attempt,
                };
            }
            // A stuck unload is asked for again (bounded) while its model is idle: the first
            // request may never have reached the router.
            Switch::Stuck {
                model,
                since,
                attempt,
            } if *attempt < STUCK_RETRIES
                && now.saturating_sub(*since) >= self.cfg.unload_timeout_ms
                && !self.active(model) =>
            {
                let model = model.clone();
                self.switch_epoch = self.epoch;
                self.switch = Switch::Unloading {
                    model: model.clone(),
                    since: now,
                    attempt: attempt.saturating_add(1),
                };
                self.actions.push(Action::Unload { model });
            }
            Switch::Maintenance { since } if now.saturating_sub(*since) >= MAINTENANCE_CAP_MS => {
                self.switch = Switch::Idle;
            }
            _ => {}
        }
        if self.stuck() {
            self.reject_all(now, Refusal::SwitchStuck);
        }
        self.clear_departed_holder(now);
        if !self.switching() && !self.router_down() {
            self.advance_queue(now);
        }
        std::mem::take(&mut self.actions)
    }

    fn expire_leases(&mut self, now: u64) {
        let ended: Vec<(LeaseKey, LeaseEnd)> = self
            .leases
            .iter()
            .filter_map(|(key, lease)| {
                if now.saturating_sub(lease.created) >= self.cfg.lease_hard_ms {
                    Some((*key, LeaseEnd::HardLimit))
                } else if lease.active == 0
                    && now.saturating_sub(lease.last) >= self.cfg.lease_idle_ms
                {
                    Some((*key, LeaseEnd::Idle))
                } else {
                    None
                }
            })
            .collect();
        for (lease, end) in ended {
            if let Some(removed) = self.leases.remove(&lease) {
                if removed.class == Priority::User
                    && !self.exempt(&removed.model)
                    && self.cfg.owner_hold_ms > 0
                {
                    let until = removed.last.saturating_add(self.cfg.owner_hold_ms);
                    if now < until {
                        let next_until = match &self.owner_hold {
                            Some(existing) if existing.model == removed.model => {
                                existing.until.max(until)
                            }
                            _ => until,
                        };
                        self.owner_hold = Some(OwnerHold {
                            model: removed.model,
                            until: next_until,
                        });
                    }
                }
            }
            self.counters.leases_ended += 1;
            self.actions.push(Action::LeaseEnded { lease, end });
        }
    }

    /// The holder is idle and the router lists it as not resident (it went away): the slot is
    /// free without an unload.
    fn clear_departed_holder(&mut self, now: u64) {
        let Some(holder) = self.holder.clone() else {
            return;
        };
        if self.switching() || self.active(&holder) || self.in_grace(&holder, now) {
            return;
        }
        // Only a listing read after the model's last work can show that it went away.
        if self.listing_is_older_than(&holder) {
            return;
        }
        let resident = self
            .listing
            .as_ref()
            .and_then(|l| l.status_of(&holder))
            .is_some_and(|s| s.resident());
        if self.listing.is_some() && !resident {
            self.holder = None;
        }
    }

    /// Whether the last listing was asked for before `model`'s last work began or ended.
    fn listing_is_older_than(&self, model: &str) -> bool {
        self.listing_ticket <= self.touched_at.get(model).copied().unwrap_or(0)
    }

    fn advance_queue(&mut self, now: u64) {
        // A lease waiter that cannot be granted (the lease cap is full) is refused before it picks the front
        // group: a group chosen for a waiter that is then refused would serve its younger waiters ahead of an
        // older waiter of another model.
        while let Some(key) = self.unservable_front(now) {
            self.reject(now, key, Refusal::QueueFull);
        }
        self.serve_followers(now);
        self.advance_front(now);
    }

    /// The best waiter of the front group when this poll would serve that group, it asks for a lease and the
    /// lease cap is reached: the waiter [`Self::grant_group`] would refuse.
    fn next_eligible_group(&self, now: u64) -> Option<usize> {
        let hold = self.owner_hold_active(now);
        self.group_order(now).into_iter().find(|&index| {
            self.queue.get(index).is_some_and(|g| {
                g.waiters.iter().any(|k| {
                    self.waiters
                        .get(k)
                        .is_some_and(|w| !self.held_back(w, hold))
                })
            })
        })
    }

    fn unservable_front(&self, now: u64) -> Option<WaiterKey> {
        let hold = self.owner_hold_active(now);
        let index = self.next_eligible_group(now)?;
        let group = self.queue.get(index)?;
        if self.holder.as_deref().is_some_and(|h| h != group.model) {
            return None;
        }
        let key = self.group_waiters(group, now).into_iter().find(|k| {
            self.waiters
                .get(k)
                .is_some_and(|w| !self.held_back(w, hold))
        })?;
        let waiter = self.waiters.get(&key)?;
        (matches!(waiter.kind, WaitKind::Lease) && self.leases.len() >= self.cfg.max_leases)
            .then_some(key)
    }

    fn advance_front(&mut self, now: u64) {
        let Some(index) = self.next_eligible_group(now) else {
            return;
        };
        let Some(front) = self.queue.get(index).map(|g| g.model.clone()) else {
            return;
        };
        match self.holder.clone() {
            None => self.grant_group(now, index),
            Some(holder) if holder == front => self.grant_group(now, index),
            Some(holder) => {
                if self.is_pinned_model(&holder) {
                    if let Some(group) = self.queue.get(index).cloned() {
                        for key in group.waiters {
                            self.reject(now, key, Refusal::PinnedModelProtected);
                        }
                    }
                    return;
                }
                if self.active(&holder)
                    || self.in_grace(&holder, now)
                    || now < self.switch_backoff_until
                {
                    return;
                }
                self.counters.switches += 1;
                self.switch_epoch = self.epoch;
                self.switch = Switch::Unloading {
                    model: holder.clone(),
                    since: now,
                    attempt: 1,
                };
                self.actions.push(Action::Unload { model: holder });
            }
        }
    }

    fn grant_group(&mut self, now: u64, index: usize) {
        let Some(group) = self.queue.get(index).cloned() else {
            return;
        };
        let hold = self.owner_hold_active(now);
        // With a slot limit only as many waiters as there are free slots for their class go; the best class first.
        let mut used = self.slot_use(&group.model);
        let mut served: Vec<WaiterKey> = Vec::new();
        for key in self.group_waiters(&group, now) {
            let Some(waiter) = self.waiters.get(&key) else {
                continue;
            };
            if self.held_back(waiter, hold) {
                continue;
            }
            let slot_cap = self.effective_slots_for(&group.model, waiter.class);
            if slot_cap > 0 && used >= slot_cap {
                continue;
            }
            served.push(key);
            used = used.saturating_add(1);
        }
        if served.is_empty() {
            return;
        }
        self.holder = Some(group.model.clone());
        self.touch(&group.model);
        if let Some(g) = self.queue.get_mut(index) {
            g.waiters.retain(|k| !served.contains(k));
        }
        if self.queue.get(index).is_some_and(|g| g.waiters.is_empty()) {
            let _ = self.queue.remove(index);
        }
        for key in served {
            self.grant(now, key);
        }
    }

    /// Takes a waiter out of the waiting room and grants it a slot on its model.
    fn grant(&mut self, now: u64, key: WaiterKey) {
        let Some(waiter) = self.waiters.remove(&key) else {
            return;
        };
        let waited_ms = now.saturating_sub(waiter.arrived);
        let grant = match waiter.kind {
            WaitKind::Request => {
                *self.in_flight.entry(waiter.model.clone()).or_insert(0) += 1;
                if waiter.class == Priority::User {
                    *self.user_in_flight.entry(waiter.model.clone()).or_insert(0) += 1;
                    self.refresh_owner_hold(now, &waiter.model);
                }
                *self.unleased.entry(waiter.model.clone()).or_insert(0) += 1;
                if let Some(ticket) = &waiter.ticket {
                    self.generation_tickets.insert(ticket.clone());
                }
                Grant::Request(Ticket {
                    model: waiter.model.clone(),
                    lease: None,
                    read_only: false,
                    claimed: waiter.ticket.clone(),
                    class: waiter.class,
                })
            }
            WaitKind::Lease => {
                if self.leases.len() >= self.cfg.max_leases {
                    self.reject_count(Refusal::QueueFull);
                    self.actions.push(Action::Rejected {
                        waiter: key,
                        refusal: Refusal::QueueFull,
                        waited_ms,
                    });
                    return;
                }
                Grant::Lease(self.create_lease(
                    now,
                    &waiter.model,
                    waiter.class,
                    waiter.ticket.clone(),
                ))
            }
        };
        self.counters.granted += 1;
        self.counters.wait_count += 1;
        self.counters.wait_total_ms = self.counters.wait_total_ms.saturating_add(waited_ms);
        self.counters.wait_max_ms = self.counters.wait_max_ms.max(waited_ms);
        self.actions.push(Action::Granted {
            waiter: key,
            grant,
            waited_ms,
        });
    }

    fn reject(&mut self, now: u64, key: WaiterKey, refusal: Refusal) {
        let Some(waiter) = self.waiters.remove(&key) else {
            return;
        };
        for group in &mut self.queue {
            group.waiters.retain(|w| *w != key);
        }
        self.queue.retain(|g| !g.waiters.is_empty());
        self.followers.retain(|(k, _)| *k != key);
        self.reject_count(refusal);
        self.actions.push(Action::Rejected {
            waiter: key,
            refusal,
            waited_ms: now.saturating_sub(waiter.arrived),
        });
    }

    fn reject_all(&mut self, now: u64, refusal: Refusal) {
        let keys: Vec<WaiterKey> = self.waiters.keys().copied().collect();
        for key in keys {
            self.reject(now, key, refusal);
        }
    }

    /// A request of `class` ran for `service_ms` from admission to the end of its answer: it feeds
    /// the wait estimates (the last [`SERVICE_SAMPLES`] per class).
    pub fn record_service(&mut self, class: Priority, service_ms: u64) {
        let samples = self.service.entry(class).or_default();
        samples.push_back(service_ms);
        while samples.len() > SERVICE_SAMPLES {
            samples.pop_front();
        }
    }

    /// The mean service time of `class`, if any request of it completed.
    fn average_ms(&self, class: Priority) -> Option<u64> {
        let samples = self.service.get(&class).filter(|s| !s.is_empty())?;
        let sum: u64 = samples.iter().fold(0, |a, b| a.saturating_add(*b));
        sum.checked_div(u64::try_from(samples.len()).ok()?)
    }

    /// The mean service time over every class.
    fn average_any_ms(&self) -> Option<u64> {
        let (sum, count) = self
            .service
            .values()
            .flatten()
            .fold((0_u64, 0_u64), |(s, c), v| (s.saturating_add(*v), c + 1));
        sum.checked_div(count)
    }

    /// Chat requests running now (embedding and other exempt models excluded).
    fn running(&self) -> usize {
        self.in_flight
            .iter()
            .filter(|(model, _)| !self.exempt(model))
            .map(|(_, n)| usize::try_from(*n).unwrap_or(usize::MAX))
            .fold(0, usize::saturating_add)
    }

    /// Every waiter in the order it will be served (group order, then class and arrival within
    /// the group).
    fn service_order(&self, now: u64) -> Vec<WaiterKey> {
        let mut order: Vec<WaiterKey> = self.followers.iter().map(|(k, _)| *k).collect();
        for index in self.group_order(now) {
            if let Some(group) = self.queue.get(index) {
                order.extend(self.group_waiters(group, now));
            }
        }
        order
    }

    /// The model a waiter waits for: for a follower, the one that holds the slot now.
    fn model_waited_for<'a>(&'a self, waiter: &'a Waiter) -> &'a str {
        if waiter.model.is_empty() {
            self.holder.as_deref().unwrap_or("")
        } else {
            &waiter.model
        }
    }

    /// Milliseconds until the waiter at `at` in `order` starts, estimated from the recent service
    /// times; `None` when an estimate it needs has no data yet. The running work counts for one
    /// average request, each waiter ahead for the average of its class (waiters of the same model
    /// run beside each other when there is no slot limit), and a model switch for the last one
    /// measured.
    fn eta_at(&self, order: &[WaiterKey], at: usize) -> Option<u64> {
        let me = order.get(at).and_then(|k| self.waiters.get(k))?;
        let model = self.model_waited_for(me);
        let mut total: u64 = 0;
        let resident = self.holder.as_deref() == Some(model);
        let slot_cap = self.effective_slots_for(model, me.class);
        let full = slot_cap > 0 && self.slot_use(model) >= slot_cap;
        if self.running() > 0 && (!resident || full) {
            total = total.saturating_add(self.average_any_ms()?);
        }
        if !resident && self.holder.is_some() {
            total = total.saturating_add(self.swap_ms.unwrap_or(0));
        }
        for key in order.get(..at)? {
            let Some(ahead) = self.waiters.get(key) else {
                continue;
            };
            if slot_cap == 0 && self.model_waited_for(ahead) == model {
                continue;
            }
            total = total.saturating_add(
                self.average_ms(ahead.class)
                    .or_else(|| self.average_any_ms())?,
            );
        }
        Some(total)
    }

    /// What the request carrying `ticket` can be told while it waits, or `None` when no waiter has
    /// that ticket (it is running, done or never queued).
    pub fn waiter_status(&self, now: u64, ticket: &str) -> Option<WaiterStatus> {
        let order = self.service_order(now);
        let at = order.iter().position(|k| {
            self.waiters
                .get(k)
                .is_some_and(|w| w.ticket.as_deref() == Some(ticket))
        })?;
        let waiter = order.get(at).and_then(|k| self.waiters.get(k))?;
        let swapping = matches!(self.switch, Switch::Unloading { .. })
            && self.holder.as_deref() != Some(waiter.model.as_str());
        Some(WaiterStatus {
            state: if swapping { "switching" } else { "queued" },
            position: at + 1,
            eta_ms: self.eta_at(&order, at),
            lane: waiter.class,
        })
    }

    /// The place of `waiter` in the service order (1 is next) and the milliseconds until it starts, as in
    /// [`Self::waiter_status`]; `None` when it no longer waits.
    pub fn waiter_place(&self, now: u64, waiter: WaiterKey) -> Option<(usize, Option<u64>)> {
        let order = self.service_order(now);
        let at = order.iter().position(|k| *k == waiter)?;
        Some((at + 1, self.eta_at(&order, at)))
    }

    /// Counts for every lane, and the estimate for the last waiter to start. Nothing about models
    /// or about whose requests they are.
    pub fn queue_status(&self, now: u64) -> QueueStatus {
        let order = self.service_order(now);
        QueueStatus {
            waiting: order.len(),
            user_waiting: self.user_waiting(),
            running: self.running(),
            swapping: matches!(self.switch, Switch::Unloading { .. }),
            eta_ms: order
                .len()
                .checked_sub(1)
                .and_then(|at| self.eta_at(&order, at)),
            owner_hold: self.owner_hold_active(now),
            owner_hold_remaining_ms: self.owner_hold_remaining_ms(now),
        }
    }

    /// The state for `GET /gate/v1/status`.
    pub fn status(&self, now: u64) -> Status {
        Status {
            holder: self.holder.clone(),
            switch: match self.switch {
                Switch::Idle => "idle",
                Switch::Unloading { .. } => "unloading",
                Switch::Stuck { .. } => "stuck",
                Switch::Maintenance { .. } => "maintenance",
            },
            switch_model: self.switch_model().map(str::to_owned),
            in_flight: self.in_flight.clone(),
            leases: self.leases.len(),
            queue: self
                .queue
                .iter()
                .map(|g| QueuedGroup {
                    model: g.model.clone(),
                    waiters: g.waiters.len(),
                    waited_ms: now.saturating_sub(g.first),
                })
                .chain(
                    self.followers
                        .first()
                        .and_then(|(k, _)| self.waiters.get(k))
                        .map(|oldest| QueuedGroup {
                            model: self.model_waited_for(oldest).to_owned(),
                            waiters: self.followers.len(),
                            waited_ms: now.saturating_sub(oldest.arrived),
                        }),
                )
                .collect(),
            router_up: !self.router_down(),
            session_holds: self.session_holds.len(),
            owner_hold: self.owner_hold_active(now),
            owner_hold_remaining_ms: self.owner_hold_remaining_ms(now),
            counters: self.counters.clone(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod arrive_lease_check_tests {
    use super::*;
    use crate::listing::{ModelRow, RowStatus};

    fn listing(rows: &[(&str, RowStatus)]) -> Listing {
        Listing {
            rows: rows
                .iter()
                .map(|(id, status)| ModelRow {
                    id: (*id).to_owned(),
                    status: *status,
                    small: false,
                    aliases: Vec::new(),
                })
                .collect(),
        }
    }

    fn granted_lease(a: Arrival) -> LeaseKey {
        match a {
            Arrival::Admitted(Admission::Lease(k)) => k,
            other => panic!("expected lease admission, got {other:?}"),
        }
    }

    /// noevia#3027: directly exercises the defence-in-depth `in_maintenance()` branch of the
    /// lease-use check in `arrive_by` (unreachable via normal flows because non-forced maintenance
    /// refuses while leases exist and forced maintenance ends leases first).
    #[test]
    fn arrive_ends_lease_when_in_maintenance() {
        let mut s = Scheduler::new(Config::default());
        s.observe(listing(&[("route-code", crate::RowStatus::Loaded)]));
        let key = granted_lease(s.arrive(0, "route-code", WaitKind::Lease, None, 1_000));
        // Simulate a state where maintenance is active alongside an unended lease.
        s.switch = Switch::Maintenance { since: 1 };
        assert_eq!(
            s.arrive(2, "route-code", WaitKind::Request, Some(key), 1_000),
            Arrival::Refused(Refusal::LeaseUnknown)
        );
        assert!(s.lease_model(key).is_none());
        let actions = s.poll(3);
        assert!(actions.contains(&Action::LeaseEnded {
            lease: key,
            end: LeaseEnd::Forced,
        }));
    }

    /// noevia#3027: directly exercises the defence-in-depth `switch_model() == Some(model)`
    /// branch of the lease-use check in `arrive_by` (both `Unloading` and `Stuck`).
    #[test]
    fn arrive_ends_lease_when_model_is_switching() {
        for make_switch in [
            || Switch::Unloading {
                model: "route-code".to_owned(),
                since: 1,
                attempt: 1,
            },
            || Switch::Stuck {
                model: "route-code".to_owned(),
                since: 1,
                attempt: 1,
            },
        ] {
            let mut s = Scheduler::new(Config::default());
            s.observe(listing(&[("route-code", crate::RowStatus::Loaded)]));
            let key = granted_lease(s.arrive(0, "route-code", WaitKind::Lease, None, 1_000));
            s.switch = make_switch();
            assert_eq!(
                s.arrive(2, "route-code", WaitKind::Request, Some(key), 1_000),
                Arrival::Refused(Refusal::LeaseUnknown)
            );
            assert!(s.lease_model(key).is_none());
            let actions = s.poll(3);
            assert!(actions.contains(&Action::LeaseEnded {
                lease: key,
                end: LeaseEnd::Forced,
            }));
        }
    }

    /// noevia#3027: directly exercises the `!resident` branch of the lease-use check in
    /// `arrive_by` when a non-exempt leased model no longer holds the slot.
    #[test]
    fn arrive_ends_lease_when_holder_no_longer_matches() {
        let mut s = Scheduler::new(Config::default());
        s.observe(listing(&[("route-code", crate::RowStatus::Loaded)]));
        let key = granted_lease(s.arrive(0, "route-code", WaitKind::Lease, None, 1_000));
        s.holder = Some("route-smart".to_owned());
        assert_eq!(
            s.arrive(2, "route-code", WaitKind::Request, Some(key), 1_000),
            Arrival::Refused(Refusal::LeaseUnknown)
        );
        assert!(s.lease_model(key).is_none());
        let actions = s.poll(3);
        assert!(actions.contains(&Action::LeaseEnded {
            lease: key,
            end: LeaseEnd::Forced,
        }));
    }

    #[test]
    fn automated_load_denied_status_code_and_retryable() {
        assert_eq!(Refusal::AutomatedLoadDenied.http_status(), 409);
        assert_eq!(Refusal::AutomatedLoadDenied.code(), "automated_load_denied");
        assert!(Refusal::AutomatedLoadDenied.retryable());
        assert!(!Refusal::AutomatedLoadDenied.message().is_empty());
    }

    #[test]
    fn strictly_loaded_holder_rejects_loading_sleeping_and_unloading() {
        let mut s_load = Scheduler::new(Config::default());
        s_load.observe(listing(&[("m-load", crate::RowStatus::Loading)]));
        assert_eq!(s_load.holder(), Some("m-load"));
        assert_eq!(s_load.strictly_loaded_holder(), None);
        assert!(!s_load.is_strictly_loaded("m-load"));
        assert!(s_load.is_transitioning());

        let mut s_sleep = Scheduler::new(Config::default());
        s_sleep.observe(listing(&[("m-sleep", crate::RowStatus::Sleeping)]));
        assert_eq!(s_sleep.holder(), Some("m-sleep"));
        assert_eq!(s_sleep.strictly_loaded_holder(), None);
        assert!(!s_sleep.is_strictly_loaded("m-sleep"));
        assert!(!s_sleep.is_transitioning());

        let mut s_ok = Scheduler::new(Config::default());
        s_ok.observe(listing(&[("m-ok", crate::RowStatus::Loaded)]));
        assert_eq!(s_ok.strictly_loaded_holder(), Some("m-ok"));
        assert!(s_ok.is_strictly_loaded("m-ok"));
        assert!(!s_ok.is_transitioning());

        // Starting an unload makes strictly_loaded_holder None and is_transitioning true
        let _ = s_ok.admin_unload(30, "m-ok", false);
        assert_eq!(s_ok.strictly_loaded_holder(), None);
        assert!(s_ok.is_transitioning());

        // R2-H2: unobserved listing (None) must fail closed even when holder is set
        let mut s_unobs = Scheduler::new(Config::default());
        let _ = s_unobs.arrive(0, "m-unobs", WaitKind::Request, None, 1000);
        assert_eq!(s_unobs.holder(), Some("m-unobs"));
        assert_eq!(s_unobs.strictly_loaded_holder(), None);
        assert!(!s_unobs.is_strictly_loaded("m-unobs"));
    }

    #[test]
    fn arrive_lease_no_load_never_queues_behind_owner_hold_waiter_or_maintenance() {
        let cfg = Config {
            owner_hold_ms: 60_000,
            ..Config::default()
        };
        let mut s = Scheduler::new(cfg);
        s.observe(listing(&[
            ("nemo", crate::RowStatus::Loaded),
            ("qwen", crate::RowStatus::Unloaded),
        ]));
        // 1. User request activates owner_hold on nemo
        let u_meta = ArrivalMeta {
            class: Priority::User,
            ticket: None,
            ..Default::default()
        };
        let a_meta = ArrivalMeta {
            class: Priority::Agent,
            ticket: None,
            ..Default::default()
        };
        let Arrival::Admitted(Admission::Request(req_key)) = s.arrive_meta(
            100,
            "nemo",
            WaitKind::Request,
            None,
            1000,
            None,
            u_meta.clone(),
        ) else {
            panic!("user request should admit");
        };
        s.finish(110, &req_key);
        assert!(s.owner_hold_active(120));
        // Automated lease while owner_hold is active MUST refuse EngineBusy (never queue!)
        assert_eq!(
            s.arrive_lease_no_load(120, "nemo", None, a_meta.clone()),
            Arrival::Refused(Refusal::EngineBusy)
        );
        assert_eq!(s.waiters.len(), 0);

        // 2. Maintenance hold active -> EngineBusy (never MaintenanceHeld / lease_after_hold!)
        let hold = s.begin_hold(70_000, 60_000, "test").unwrap();
        assert_eq!(
            s.arrive_lease_no_load(70_010, "nemo", None, a_meta.clone()),
            Arrival::Refused(Refusal::EngineBusy)
        );
        assert!(s.end_hold(hold));

        // 3. Unloaded side model -> AutomatedLoadDenied (never evicts!)
        assert_eq!(
            s.arrive_lease_no_load(70_030, "qwen", None, a_meta.clone()),
            Arrival::Refused(Refusal::AutomatedLoadDenied)
        );

        // 4. Clean idle loaded model -> admitted immediately!
        assert!(matches!(
            s.arrive_lease_no_load(70_040, "nemo", None, a_meta),
            Arrival::Admitted(Admission::Lease(_))
        ));
    }

    #[test]
    fn pinned_model_blocks_other_chat_models_and_protects_unload_without_break_glass() {
        assert_eq!(Refusal::PinnedModelProtected.http_status(), 409);
        assert_eq!(
            Refusal::PinnedModelProtected.code(),
            "pinned_model_protected"
        );
        assert!(!Refusal::PinnedModelProtected.retryable());

        let cfg = Config {
            pinned_model: Some("brain".into()),
            exempt: ["embed-side".into()].into_iter().collect(),
            not_chat: ["non-chat-only".into()].into_iter().collect(),
            ..Config::default()
        };
        let mut s = Scheduler::new(cfg);
        s.observe(listing(&[
            ("brain", crate::RowStatus::Loaded),
            ("other", crate::RowStatus::Unloaded),
            ("embed-side", crate::RowStatus::Loaded),
            ("non-chat-only", crate::RowStatus::Unloaded),
        ]));

        // Requests and leases for another chat model are refused before queueing or emitting Action::Unload.
        assert_eq!(
            s.arrive(10, "other", WaitKind::Request, None, 1000),
            Arrival::Refused(Refusal::PinnedModelProtected)
        );
        assert_eq!(
            s.arrive(11, "other", WaitKind::Lease, None, 1000),
            Arrival::Refused(Refusal::PinnedModelProtected)
        );
        // Non-exempt `not_chat` models are ALSO refused so they cannot slip past `--models-max 1`
        // and LRU-evict the pinned brain or fail lease residency checks.
        assert_eq!(
            s.arrive(12, "non-chat-only", WaitKind::Request, None, 1000),
            Arrival::Refused(Refusal::PinnedModelProtected)
        );
        assert_eq!(
            s.arrive(13, "non-chat-only", WaitKind::Lease, None, 1000),
            Arrival::Refused(Refusal::PinnedModelProtected)
        );
        assert!(s.poll(14).is_empty());

        // Requests for the pinned brain succeed unimpeded.
        let Arrival::Admitted(Admission::Request(t)) =
            s.arrive(15, "brain", WaitKind::Request, None, 1000)
        else {
            panic!("pinned model request must admit");
        };
        s.finish(20, &t);

        // Truly exempt models pass cleanly (requests AND leases) without evicting the pinned brain.
        let Arrival::Admitted(Admission::Request(et)) =
            s.arrive(25, "embed-side", WaitKind::Request, None, 1000)
        else {
            panic!("exempt model request must admit");
        };
        s.finish(26, &et);
        let Arrival::Admitted(Admission::Lease(el)) =
            s.arrive(27, "embed-side", WaitKind::Lease, None, 1000)
        else {
            panic!("exempt model lease must admit");
        };
        let Arrival::Admitted(Admission::Request(elt)) =
            s.arrive(28, "embed-side", WaitKind::Request, Some(el), 1000)
        else {
            panic!("exempt model leased request must admit without lease_unknown");
        };
        s.finish(29, &elt);
        s.release_lease(el);
        assert_eq!(s.holder(), Some("brain"));
        assert!(s.poll(29).is_empty());

        // Admin unload without break-glass is refused even with force=true.
        assert_eq!(
            s.admin_unload(30, "brain", true),
            Err(Refusal::PinnedModelProtected)
        );
        // Break-glass unload is permitted.
        assert_eq!(
            s.admin_unload_with_break_glass(31, "brain", true, None, true),
            Ok(())
        );
    }
}
