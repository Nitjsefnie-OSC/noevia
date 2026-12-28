//! Strictly opt-in per-endpoint 3-state MCP circuit breaker (`CLOSED -> OPEN -> HALF-OPEN`)
//! and structured, secret-free fault-persistence metadata.
//!
//! Runtime activation is gated by `NOEVIA_MCP_CIRCUIT_BREAKER` matching strictly `"1"`.
//! When unset, empty, `"0"`, `"true"`, or any other value, the breaker is 100% OFF:
//! no global table is allocated, no breaker state is mutated, and no retries occur.

use crate::{chat::FutureResult, transport::Endpoint, Control, Fault};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::OsStr,
    fmt,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;

/// Environment variable that opts into the MCP circuit breaker.
/// Must equal `"1"` exactly (no trimming, no `"true"` alias).
pub const ENV_MCP_CIRCUIT_BREAKER: &str = "NOEVIA_MCP_CIRCUIT_BREAKER";

/// Consecutive transport / timeout / 5xx failures required to trip `CLOSED -> OPEN`.
pub const DEFAULT_FAILURE_THRESHOLD: u32 = 3;

/// Base cooldown duration after tripping `CLOSED -> OPEN`.
pub const DEFAULT_BASE_COOLDOWN: Duration = Duration::from_secs(30);

/// Maximum exponential backoff cooldown (`30s -> 60s -> 120s` cap).
pub const DEFAULT_MAX_COOLDOWN: Duration = Duration::from_secs(120);

/// Maximum distinct endpoints tracked per tenant partition (LRU eviction beyond cap).
pub const MAX_TRACKED_ENDPOINTS: usize = 256;

/// Maximum distinct tenant partitions tracked concurrently (LRU eviction beyond cap).
pub const MAX_TRACKED_TENANTS: usize = 256;

/// Minimum initial caller deadline required before a `Fault::Deadline` is attributed
/// as an upstream endpoint timeout (prevents tiny remaining caller budgets from tripping
/// an endpoint circuit).
pub const MIN_TIMEOUT_FOR_CIRCUIT_TRIP: Duration = Duration::from_millis(250);

/// Inclusive bounds for Full-Jitter single retry on strictly read-only idempotent calls.
pub const RETRY_JITTER_MIN: Duration = Duration::from_millis(100);
pub const RETRY_JITTER_MAX: Duration = Duration::from_millis(400);

/// Pure strict matcher for `NOEVIA_MCP_CIRCUIT_BREAKER`: only exact `"1"` enables it.
pub fn circuit_breaker_enabled_from_value(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Pure strict `OsStr` matcher for `NOEVIA_MCP_CIRCUIT_BREAKER`.
pub fn circuit_breaker_enabled_from_os(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

/// Returns `true` iff `NOEVIA_MCP_CIRCUIT_BREAKER` is set to exact `"1"`.
pub fn circuit_breaker_enabled() -> bool {
    circuit_breaker_enabled_from_os(std::env::var_os(ENV_MCP_CIRCUIT_BREAKER).as_deref())
}

/// Call mutability / replay-safety classification supplied statically by trusted code
/// (never by server annotations or model arguments).
///
/// Defaults fail-closed to [`CallSafety::MutatingOrUnknown`] so automatic network replay
/// never occurs unless explicitly opted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CallSafety {
    /// Known read-only and idempotent (e.g. `tools/list`, or an owner-registered tool
    /// explicitly opted in to safe automatic replay). Eligible for at most one jittered
    /// retry on transient 502/503/504 or transport failure when the circuit breaker is enabled.
    ReadOnlyIdempotent,
    /// Mutating or unknown replay safety (default for `Session::call`, `McpTool`,
    /// `initialize`, and `close`). NEVER automatically retried.
    #[default]
    MutatingOrUnknown,
}

/// Observable circuit state for an endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}

/// Structured persistence classification for MCP failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultPersistence {
    /// Short-lived transport, timeout, or transient upstream 5xx fault.
    Transient,
    /// Client 4xx, redirect/unexpected status, JSON-RPC schema/protocol error,
    /// capacity/invalid input, or cancellation.
    Permanent,
    /// Endpoint circuit is open (or half-open probe already in flight); failed fast locally.
    CircuitOpen,
}

/// Machine-readable, secret-free metadata describing an MCP failure.
///
/// Never includes endpoint hostnames, URLs, query parameters, tenant IDs, or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FaultMetadata {
    pub fault: &'static str,
    pub persistence: FaultPersistence,
    pub retryable: bool,
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub circuit_state: Option<CircuitState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

impl FaultMetadata {
    pub fn circuit_open(err: &CircuitOpenError) -> Self {
        let retry_after_ms = err
            .retry_after
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        Self {
            fault: fault_code(err.fault()),
            persistence: FaultPersistence::CircuitOpen,
            retryable: false,
            reason: err.reason(),
            http_status: None,
            circuit_state: Some(err.state),
            retry_after_ms,
        }
    }

    pub fn from_transport_fault(
        fault: Fault,
        safety: CallSafety,
        circuit_state: Option<CircuitState>,
    ) -> Self {
        let circuit_is_open = matches!(circuit_state, Some(CircuitState::Open));
        match fault {
            Fault::Transport => Self {
                fault: fault_code(fault),
                persistence: FaultPersistence::Transient,
                retryable: safety == CallSafety::ReadOnlyIdempotent && !circuit_is_open,
                reason: "transport_error",
                http_status: None,
                circuit_state,
                retry_after_ms: None,
            },
            Fault::Deadline => Self {
                fault: fault_code(fault),
                persistence: FaultPersistence::Transient,
                retryable: false,
                reason: "request_timeout",
                http_status: None,
                circuit_state,
                retry_after_ms: None,
            },
            Fault::Cancelled => Self {
                fault: fault_code(fault),
                persistence: FaultPersistence::Permanent,
                retryable: false,
                reason: "cancelled",
                http_status: None,
                circuit_state,
                retry_after_ms: None,
            },
            Fault::Capacity => Self {
                fault: fault_code(fault),
                persistence: FaultPersistence::Permanent,
                retryable: false,
                reason: "capacity_exceeded",
                http_status: None,
                circuit_state,
                retry_after_ms: None,
            },
            Fault::Protocol => Self {
                fault: fault_code(fault),
                persistence: FaultPersistence::Permanent,
                retryable: false,
                reason: "protocol_or_schema_error",
                http_status: None,
                circuit_state,
                retry_after_ms: None,
            },
            Fault::Invalid => Self {
                fault: fault_code(fault),
                persistence: FaultPersistence::Permanent,
                retryable: false,
                reason: "invalid_request",
                http_status: None,
                circuit_state,
                retry_after_ms: None,
            },
            Fault::CircuitOpen => Self {
                fault: fault_code(fault),
                persistence: FaultPersistence::CircuitOpen,
                retryable: false,
                reason: "endpoint_circuit_open",
                http_status: None,
                circuit_state: circuit_state.or(Some(CircuitState::Open)),
                retry_after_ms: None,
            },
            Fault::CircuitHalfOpenBusy => Self {
                fault: fault_code(fault),
                persistence: FaultPersistence::CircuitOpen,
                retryable: false,
                reason: "endpoint_half_open_probe_busy",
                http_status: None,
                circuit_state: circuit_state.or(Some(CircuitState::HalfOpen)),
                retry_after_ms: None,
            },
            other => Self {
                fault: fault_code(other),
                persistence: FaultPersistence::Permanent,
                retryable: false,
                reason: "operation_refused",
                http_status: None,
                circuit_state,
                retry_after_ms: None,
            },
        }
    }

    pub fn from_http_status(
        status: u16,
        safety: CallSafety,
        circuit_state: Option<CircuitState>,
    ) -> Self {
        let circuit_is_open = matches!(circuit_state, Some(CircuitState::Open));
        if is_transient_retryable_status(status) {
            Self {
                fault: fault_code(Fault::Transport),
                persistence: FaultPersistence::Transient,
                retryable: safety == CallSafety::ReadOnlyIdempotent && !circuit_is_open,
                reason: "upstream_transient_5xx",
                http_status: Some(status),
                circuit_state,
                retry_after_ms: None,
            }
        } else if is_server_5xx(status) {
            let persistence = if status == 500 {
                FaultPersistence::Transient
            } else {
                FaultPersistence::Permanent
            };
            Self {
                fault: fault_code(Fault::Transport),
                persistence,
                retryable: false,
                reason: "upstream_5xx",
                http_status: Some(status),
                circuit_state,
                retry_after_ms: None,
            }
        } else if (400..=499).contains(&status) {
            Self {
                fault: fault_code(Fault::Transport),
                persistence: FaultPersistence::Permanent,
                retryable: false,
                reason: "client_4xx",
                http_status: Some(status),
                circuit_state,
                retry_after_ms: None,
            }
        } else if (300..=399).contains(&status) {
            Self {
                fault: fault_code(Fault::Transport),
                persistence: FaultPersistence::Permanent,
                retryable: false,
                reason: "unexpected_redirect",
                http_status: Some(status),
                circuit_state,
                retry_after_ms: None,
            }
        } else {
            Self {
                fault: fault_code(Fault::Transport),
                persistence: FaultPersistence::Permanent,
                retryable: false,
                reason: "unexpected_http_status",
                http_status: Some(status),
                circuit_state,
                retry_after_ms: None,
            }
        }
    }

    pub fn protocol_with_status(
        fault: Fault,
        status: u16,
        circuit_state: Option<CircuitState>,
    ) -> Self {
        let mut meta =
            Self::from_transport_fault(fault, CallSafety::MutatingOrUnknown, circuit_state);
        meta.http_status = Some(status);
        meta
    }

    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_else(|_| {
            serde_json::json!({
                "fault": self.fault,
                "persistence": self.persistence,
                "retryable": self.retryable,
                "reason": self.reason,
            })
        })
    }
}

/// Rich MCP operation error pairing the crate `Fault` with structured `FaultMetadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpError {
    pub fault: Fault,
    pub metadata: FaultMetadata,
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.metadata.to_json_value())
    }
}

impl std::error::Error for McpError {}

pub fn is_server_5xx(status: u16) -> bool {
    (500..=599).contains(&status)
}

pub fn is_transient_retryable_status(status: u16) -> bool {
    matches!(status, 502..=504)
}

fn fault_code(fault: Fault) -> &'static str {
    match fault {
        Fault::Invalid => "invalid",
        Fault::Unauthorized => "unauthorized",
        Fault::Forbidden => "forbidden",
        Fault::Missing => "missing",
        Fault::Conflict => "conflict",
        Fault::Capacity => "capacity",
        Fault::Cancelled => "cancelled",
        Fault::Deadline => "deadline",
        Fault::Database => "database",
        Fault::Transport => "transport",
        Fault::Protocol => "protocol",
        Fault::Unavailable => "unavailable",
        Fault::CircuitOpen => "circuit_open",
        Fault::CircuitHalfOpenBusy => "circuit_half_open_busy",
    }
}

/// Hashed, secret-free tenant partition key.
///
/// Domain-separates explicit tenant scopes (`Some(user_id)`) from unscoped internal
/// calls (`None`) so no tenant ID string can collide with the unscoped sentinel, and
/// never exposes tenant identifiers in `Debug` output.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct TenantKey([u8; 32]);

impl TenantKey {
    pub fn from_scope(tenant_scope: Option<&str>) -> Self {
        let mut hasher = Sha256::new();
        match tenant_scope {
            Some(scope) => {
                hasher.update(b"tenant\0");
                hasher.update(scope.as_bytes());
            }
            None => {
                hasher.update(b"unscoped\0");
            }
        }
        let digest = hasher.finalize();
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&digest);
        Self(bytes)
    }
}

impl fmt::Debug for TenantKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, ..] = self.0;
        write!(f, "TenantKey({a:02x}{b:02x}{c:02x}{d:02x}..)")
    }
}

/// Tenant-partitioned, normalized, secret-free endpoint identity for circuit breaking.
///
/// Keyed strictly by `TenantKey` plus SHA-256 of canonical `(tenant, scheme, host,
/// port_or_default, path)`. Strips userinfo, query strings (which may carry API keys/tokens),
/// fragments, and never inspects private HTTP headers. Fixed 64-byte footprint prevents
/// memory amplification and guarantees hostnames/secrets/user IDs never appear in logs.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct EndpointKey {
    tenant: TenantKey,
    endpoint: [u8; 32],
}

impl EndpointKey {
    pub fn from_url(url: &Url) -> Self {
        Self::from_url_for_tenant(url, None)
    }

    pub fn from_url_for_tenant(url: &Url, tenant_scope: Option<&str>) -> Self {
        let tenant = TenantKey::from_scope(tenant_scope);
        let scheme = url.scheme().to_ascii_lowercase();
        let host = url.host_str().unwrap_or("").to_ascii_lowercase();
        let port = url.port_or_known_default().unwrap_or(0);
        let path = url.path();

        let mut hasher = Sha256::new();
        hasher.update(tenant.0);
        hasher.update([0u8]);
        hasher.update(scheme.as_bytes());
        hasher.update([0u8]);
        hasher.update(host.as_bytes());
        hasher.update([0u8]);
        hasher.update(port.to_be_bytes());
        hasher.update([0u8]);
        hasher.update(path.as_bytes());
        let digest = hasher.finalize();
        let mut endpoint = [0u8; 32];
        endpoint.copy_from_slice(&digest);
        Self { tenant, endpoint }
    }

    pub fn from_endpoint(endpoint: &Endpoint) -> Self {
        Self::from_endpoint_for_tenant(endpoint, None)
    }

    pub fn from_endpoint_for_tenant(endpoint: &Endpoint, tenant_scope: Option<&str>) -> Self {
        Self::from_url_for_tenant(endpoint.url(), tenant_scope)
    }

    pub fn tenant(&self) -> TenantKey {
        self.tenant
    }
}

impl fmt::Debug for EndpointKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [ta, tb, ..] = self.tenant.0;
        let [ea, eb, ec, ed, ..] = self.endpoint;
        write!(
            f,
            "EndpointKey(t={ta:02x}{tb:02x}..,e={ea:02x}{eb:02x}{ec:02x}{ed:02x}..)"
        )
    }
}

/// Injectable monotonic clock so all circuit breaker transitions are deterministic in tests.
pub trait Clock: Send + Sync {
    fn now(&self) -> Duration;
}

/// Production monotonic clock anchored at process-local `Instant::now()`.
pub struct MonotonicClock {
    origin: Instant,
}

impl MonotonicClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for MonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for MonotonicClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// Injectable cancellation-aware sleeper for read-only jittered retries.
pub trait Sleeper: Send + Sync {
    fn sleep<'a>(&'a self, duration: Duration, control: &'a Control) -> FutureResult<'a, ()>;
}

/// Production Tokio sleeper polling `Control` every <= 50 ms so cancellation aborts promptly.
#[derive(Default)]
pub struct TokioSleeper;

impl Sleeper for TokioSleeper {
    fn sleep<'a>(&'a self, duration: Duration, control: &'a Control) -> FutureResult<'a, ()> {
        Box::pin(async move {
            let start = Instant::now();
            loop {
                control.check()?;
                let elapsed = start.elapsed();
                if elapsed >= duration {
                    return Ok(());
                }
                let remaining_sleep = duration.saturating_sub(elapsed);
                let remaining_budget = control.remaining()?;
                if remaining_budget.is_zero() {
                    control.check()?;
                    return Err(Fault::Deadline);
                }
                let step = remaining_sleep
                    .min(remaining_budget)
                    .min(Duration::from_millis(50));
                tokio::time::sleep(step).await;
            }
        })
    }
}

/// Configuration for [`CircuitBreaker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitBreakerConfig {
    pub failure_threshold: u32,
    pub base_cooldown: Duration,
    pub max_cooldown: Duration,
    /// Maximum tracked endpoints per tenant partition.
    pub max_tracked_endpoints: usize,
    /// Maximum tracked tenant partitions globally.
    pub max_tracked_tenants: usize,
    pub retry_jitter_min: Duration,
    pub retry_jitter_max: Duration,
}

impl Default for CircuitBreakerConfig {
    fn default() -> Self {
        Self {
            failure_threshold: DEFAULT_FAILURE_THRESHOLD,
            base_cooldown: DEFAULT_BASE_COOLDOWN,
            max_cooldown: DEFAULT_MAX_COOLDOWN,
            max_tracked_endpoints: MAX_TRACKED_ENDPOINTS,
            max_tracked_tenants: MAX_TRACKED_TENANTS,
            retry_jitter_min: RETRY_JITTER_MIN,
            retry_jitter_max: RETRY_JITTER_MAX,
        }
    }
}

/// Returned immediately when a call is rejected by an `OPEN` circuit or busy `HALF-OPEN` probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitOpenError {
    pub state: CircuitState,
    pub retry_after: Option<Duration>,
    pub half_open_busy: bool,
}

impl CircuitOpenError {
    pub fn reason(&self) -> &'static str {
        if self.half_open_busy {
            "endpoint_half_open_probe_busy"
        } else {
            "endpoint_circuit_open"
        }
    }

    pub fn fault(&self) -> Fault {
        if self.half_open_busy {
            Fault::CircuitHalfOpenBusy
        } else {
            Fault::CircuitOpen
        }
    }
}

impl fmt::Display for CircuitOpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.reason())
    }
}

impl std::error::Error for CircuitOpenError {}

#[derive(Debug, Clone, Copy)]
enum EntryState {
    Closed {
        consecutive_failures: u32,
    },
    Open {
        opened_at: Duration,
        cooldown: Duration,
    },
    HalfOpen {
        previous_cooldown: Duration,
        probe_in_flight: bool,
        probe_id: u64,
    },
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    state: EntryState,
    last_used_seq: u64,
}

struct TenantBucket {
    entries: HashMap<EndpointKey, Entry>,
    last_used_seq: u64,
}

impl TenantBucket {
    fn new(seq: u64) -> Self {
        Self {
            entries: HashMap::new(),
            last_used_seq: seq,
        }
    }

    fn has_active_probe(&self) -> bool {
        self.entries.values().any(|e| {
            matches!(
                e.state,
                EntryState::HalfOpen {
                    probe_in_flight: true,
                    ..
                }
            )
        })
    }

    fn evict_if_full(&mut self, incoming: EndpointKey, max_entries: usize) {
        let cap = max_entries.max(1);
        if self.entries.contains_key(&incoming) || self.entries.len() < cap {
            return;
        }
        // Prefer evicting the least-recently-used entry in THIS tenant's bucket
        // that is not actively probing. Never affects any other tenant.
        let victim = self
            .entries
            .iter()
            .filter(|(_, e)| {
                !matches!(
                    e.state,
                    EntryState::HalfOpen {
                        probe_in_flight: true,
                        ..
                    }
                )
            })
            .min_by_key(|(_, e)| e.last_used_seq)
            .map(|(k, _)| *k)
            .or_else(|| {
                self.entries
                    .iter()
                    .min_by_key(|(_, e)| e.last_used_seq)
                    .map(|(k, _)| *k)
            });
        if let Some(key) = victim {
            self.entries.remove(&key);
        }
    }
}

struct Table {
    tenants: HashMap<TenantKey, TenantBucket>,
    seq: u64,
    next_probe_id: u64,
}

impl Table {
    fn new() -> Self {
        Self {
            tenants: HashMap::new(),
            seq: 0,
            next_probe_id: 1,
        }
    }

    fn bump_seq(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    fn alloc_probe_id(&mut self) -> u64 {
        let id = self.next_probe_id;
        self.next_probe_id = self.next_probe_id.wrapping_add(1).max(1);
        id
    }

    fn get_entry(&self, key: &EndpointKey) -> Option<&Entry> {
        self.tenants.get(&key.tenant)?.entries.get(key)
    }

    fn get_entry_mut(&mut self, key: &EndpointKey, seq: u64) -> Option<&mut Entry> {
        let bucket = self.tenants.get_mut(&key.tenant)?;
        bucket.last_used_seq = seq;
        bucket.entries.get_mut(key)
    }

    fn ensure_tenant_bucket(&mut self, tenant: TenantKey, seq: u64, max_tenants: usize) {
        let cap = max_tenants.max(1);
        if self.tenants.contains_key(&tenant) {
            if let Some(bucket) = self.tenants.get_mut(&tenant) {
                bucket.last_used_seq = seq;
            }
            return;
        }
        if self.tenants.len() >= cap {
            let victim = self
                .tenants
                .iter()
                .filter(|(_, b)| !b.has_active_probe())
                .min_by_key(|(_, b)| b.last_used_seq)
                .map(|(k, _)| *k)
                .or_else(|| {
                    self.tenants
                        .iter()
                        .min_by_key(|(_, b)| b.last_used_seq)
                        .map(|(k, _)| *k)
                });
            if let Some(victim_key) = victim {
                self.tenants.remove(&victim_key);
            }
        }
        self.tenants.insert(tenant, TenantBucket::new(seq));
    }
}

/// Process-local, tenant-partitioned, bounded per-endpoint 3-state MCP circuit breaker.
pub struct CircuitBreaker {
    config: CircuitBreakerConfig,
    clock: Arc<dyn Clock>,
    table: Mutex<Table>,
    jitter_state: AtomicU64,
}

impl CircuitBreaker {
    pub fn new(config: CircuitBreakerConfig, clock: Arc<dyn Clock>) -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0x517c_c1b7_2722_0a95, |d| {
                u64::try_from(d.as_nanos() & u128::from(u64::MAX)).unwrap_or(0x517c_c1b7_2722_0a95)
            });
        Self::with_seed(config, clock, seed)
    }

    pub fn with_seed(config: CircuitBreakerConfig, clock: Arc<dyn Clock>, seed: u64) -> Self {
        let normalized = CircuitBreakerConfig {
            failure_threshold: config.failure_threshold.max(1),
            base_cooldown: config.base_cooldown,
            max_cooldown: config.max_cooldown.max(config.base_cooldown),
            max_tracked_endpoints: config.max_tracked_endpoints.max(1),
            max_tracked_tenants: config.max_tracked_tenants.max(1),
            retry_jitter_min: config.retry_jitter_min,
            retry_jitter_max: config.retry_jitter_max.max(config.retry_jitter_min),
        };
        Self {
            config: normalized,
            clock,
            table: Mutex::new(Table::new()),
            jitter_state: AtomicU64::new(seed ^ 0x9e37_79b9_7f4a_7c15),
        }
    }

    pub fn config(&self) -> CircuitBreakerConfig {
        self.config
    }

    /// Computes a Full-Jitter delay within `[retry_jitter_min, retry_jitter_max]`.
    pub fn next_retry_delay(&self) -> Duration {
        let min_ms = u64::try_from(self.config.retry_jitter_min.as_millis()).unwrap_or(u64::MAX);
        let max_ms = u64::try_from(self.config.retry_jitter_max.as_millis()).unwrap_or(u64::MAX);
        if max_ms <= min_ms {
            return Duration::from_millis(min_ms);
        }
        let span = max_ms.saturating_sub(min_ms).saturating_add(1);
        let mut z = self
            .jitter_state
            .fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        Duration::from_millis(min_ms.saturating_add(z % span))
    }

    /// Total number of tracked endpoints across all tenant partitions.
    pub fn tracked_count(&self) -> usize {
        self.lock_table()
            .tenants
            .values()
            .map(|b| b.entries.len())
            .sum()
    }

    /// Number of tracked endpoints inside a specific tenant partition.
    pub fn tracked_count_for_tenant(&self, tenant: TenantKey) -> usize {
        self.lock_table()
            .tenants
            .get(&tenant)
            .map_or(0, |b| b.entries.len())
    }

    /// Number of active tenant partitions currently tracked.
    pub fn tracked_tenants(&self) -> usize {
        self.lock_table().tenants.len()
    }

    /// Returns the effective circuit state for `key` at the current clock instant.
    pub fn state_of(&self, key: EndpointKey) -> CircuitState {
        let now = self.clock.now();
        let table = self.lock_table();
        let Some(entry) = table.get_entry(&key) else {
            return CircuitState::Closed;
        };
        match entry.state {
            EntryState::Closed { .. } => CircuitState::Closed,
            EntryState::Open {
                opened_at,
                cooldown,
            } => {
                if now >= opened_at.saturating_add(cooldown) {
                    CircuitState::HalfOpen
                } else {
                    CircuitState::Open
                }
            }
            EntryState::HalfOpen { .. } => CircuitState::HalfOpen,
        }
    }

    /// Returns `true` if the endpoint is currently tracked and `OPEN` (cooldown not elapsed).
    pub fn is_open(&self, key: EndpointKey) -> bool {
        self.state_of(key) == CircuitState::Open
    }

    /// Returns `true` if best-effort teardown should skip opening a socket (circuit is `OPEN`
    /// or `HALF-OPEN` with an active probe already in flight).
    pub fn should_skip_teardown(&self, key: EndpointKey) -> bool {
        let now = self.clock.now();
        let table = self.lock_table();
        let Some(entry) = table.get_entry(&key) else {
            return false;
        };
        match entry.state {
            EntryState::Closed { .. } => false,
            EntryState::Open {
                opened_at,
                cooldown,
            } => now < opened_at.saturating_add(cooldown),
            EntryState::HalfOpen {
                probe_in_flight, ..
            } => probe_in_flight,
        }
    }

    /// Checks whether a previously admitted `CLOSED` call should abort before sending a
    /// delayed retry because concurrent traffic moved the circuit out of `CLOSED`.
    pub fn check_retry_allowed(
        &self,
        key: EndpointKey,
    ) -> std::result::Result<(), CircuitOpenError> {
        let now = self.clock.now();
        let table = self.lock_table();
        let Some(entry) = table.get_entry(&key) else {
            return Ok(());
        };
        match entry.state {
            EntryState::Closed { .. } => Ok(()),
            EntryState::Open {
                opened_at,
                cooldown,
            } => {
                let ready_at = opened_at.saturating_add(cooldown);
                if now < ready_at {
                    Err(CircuitOpenError {
                        state: CircuitState::Open,
                        retry_after: Some(ready_at.saturating_sub(now)),
                        half_open_busy: false,
                    })
                } else {
                    Err(CircuitOpenError {
                        state: CircuitState::HalfOpen,
                        retry_after: None,
                        half_open_busy: true,
                    })
                }
            }
            EntryState::HalfOpen { .. } => Err(CircuitOpenError {
                state: CircuitState::HalfOpen,
                retry_after: None,
                half_open_busy: true,
            }),
        }
    }

    /// Attempts to admit a single request to `key`.
    ///
    /// - `CLOSED`: always admits.
    /// - `OPEN` before cooldown: fails fast immediately with [`CircuitOpenError`].
    /// - `OPEN` once cooldown has elapsed: transitions to `HALF-OPEN` and admits **one** probe.
    /// - `HALF-OPEN` with an active probe: fails fast immediately without opening a socket.
    /// - `HALF-OPEN` with no active probe (e.g. previous probe cancelled/dropped): admits one probe.
    pub fn try_acquire(
        self: &Arc<Self>,
        key: EndpointKey,
    ) -> std::result::Result<CircuitPermit, CircuitOpenError> {
        let now = self.clock.now();
        let mut table = self.lock_table();
        let seq = table.bump_seq();

        if let Some(entry) = table.get_entry_mut(&key, seq) {
            entry.last_used_seq = seq;
            match entry.state {
                EntryState::Closed { .. } => {
                    return Ok(CircuitPermit {
                        breaker: Arc::clone(self),
                        key,
                        probe_id: None,
                        resolved: false,
                    });
                }
                EntryState::Open {
                    opened_at,
                    cooldown,
                } => {
                    let ready_at = opened_at.saturating_add(cooldown);
                    if now < ready_at {
                        return Err(CircuitOpenError {
                            state: CircuitState::Open,
                            retry_after: Some(ready_at.saturating_sub(now)),
                            half_open_busy: false,
                        });
                    }
                    let probe_id = table.alloc_probe_id();
                    if let Some(slot) = table.get_entry_mut(&key, seq) {
                        slot.state = EntryState::HalfOpen {
                            previous_cooldown: cooldown,
                            probe_in_flight: true,
                            probe_id,
                        };
                        slot.last_used_seq = seq;
                    }
                    return Ok(CircuitPermit {
                        breaker: Arc::clone(self),
                        key,
                        probe_id: Some(probe_id),
                        resolved: false,
                    });
                }
                EntryState::HalfOpen {
                    previous_cooldown,
                    probe_in_flight,
                    ..
                } => {
                    if probe_in_flight {
                        return Err(CircuitOpenError {
                            state: CircuitState::HalfOpen,
                            retry_after: None,
                            half_open_busy: true,
                        });
                    }
                    let probe_id = table.alloc_probe_id();
                    if let Some(slot) = table.get_entry_mut(&key, seq) {
                        slot.state = EntryState::HalfOpen {
                            previous_cooldown,
                            probe_in_flight: true,
                            probe_id,
                        };
                        slot.last_used_seq = seq;
                    }
                    return Ok(CircuitPermit {
                        breaker: Arc::clone(self),
                        key,
                        probe_id: Some(probe_id),
                        resolved: false,
                    });
                }
            }
        }

        table.ensure_tenant_bucket(key.tenant, seq, self.config.max_tracked_tenants);
        if let Some(bucket) = table.tenants.get_mut(&key.tenant) {
            bucket.last_used_seq = seq;
            bucket.evict_if_full(key, self.config.max_tracked_endpoints);
            bucket.entries.insert(
                key,
                Entry {
                    state: EntryState::Closed {
                        consecutive_failures: 0,
                    },
                    last_used_seq: seq,
                },
            );
        }
        Ok(CircuitPermit {
            breaker: Arc::clone(self),
            key,
            probe_id: None,
            resolved: false,
        })
    }

    fn record_success(&self, key: EndpointKey, probe_id: Option<u64>) -> CircuitState {
        let mut table = self.lock_table();
        let seq = table.bump_seq();
        let Some(entry) = table.get_entry_mut(&key, seq) else {
            return CircuitState::Closed;
        };
        entry.last_used_seq = seq;
        match (&mut entry.state, probe_id) {
            (
                EntryState::HalfOpen {
                    probe_id: active_id,
                    ..
                },
                Some(id),
            ) if *active_id == id => {
                entry.state = EntryState::Closed {
                    consecutive_failures: 0,
                };
                CircuitState::Closed
            }
            (
                EntryState::Closed {
                    consecutive_failures,
                },
                None,
            ) => {
                *consecutive_failures = 0;
                CircuitState::Closed
            }
            (EntryState::Closed { .. }, _) => CircuitState::Closed,
            (EntryState::Open { .. }, _) => CircuitState::Open,
            (EntryState::HalfOpen { .. }, _) => CircuitState::HalfOpen,
        }
    }

    fn record_failure(&self, key: EndpointKey, probe_id: Option<u64>) -> CircuitState {
        let now = self.clock.now();
        let mut table = self.lock_table();
        let seq = table.bump_seq();
        let Some(entry) = table.get_entry_mut(&key, seq) else {
            return CircuitState::Closed;
        };
        entry.last_used_seq = seq;
        match (&mut entry.state, probe_id) {
            (
                EntryState::HalfOpen {
                    previous_cooldown,
                    probe_id: active_id,
                    ..
                },
                Some(id),
            ) if *active_id == id => {
                let next_cooldown = previous_cooldown
                    .saturating_mul(2)
                    .max(self.config.base_cooldown)
                    .min(self.config.max_cooldown);
                entry.state = EntryState::Open {
                    opened_at: now,
                    cooldown: next_cooldown,
                };
                CircuitState::Open
            }
            (
                EntryState::Closed {
                    consecutive_failures,
                },
                None,
            ) => {
                *consecutive_failures = consecutive_failures.saturating_add(1);
                if *consecutive_failures >= self.config.failure_threshold {
                    entry.state = EntryState::Open {
                        opened_at: now,
                        cooldown: self.config.base_cooldown,
                    };
                    CircuitState::Open
                } else {
                    CircuitState::Closed
                }
            }
            (EntryState::Closed { .. }, _) => CircuitState::Closed,
            (EntryState::Open { .. }, _) => CircuitState::Open,
            (EntryState::HalfOpen { .. }, _) => CircuitState::HalfOpen,
        }
    }

    fn release_probe(&self, key: EndpointKey, probe_id: u64) -> CircuitState {
        let mut table = self.lock_table();
        let seq = table.bump_seq();
        let Some(entry) = table.get_entry_mut(&key, seq) else {
            return CircuitState::Closed;
        };
        entry.last_used_seq = seq;
        match &mut entry.state {
            EntryState::HalfOpen {
                probe_in_flight,
                probe_id: active_id,
                ..
            } if *active_id == probe_id => {
                *probe_in_flight = false;
                CircuitState::HalfOpen
            }
            EntryState::Closed { .. } => CircuitState::Closed,
            EntryState::Open { .. } => CircuitState::Open,
            EntryState::HalfOpen { .. } => CircuitState::HalfOpen,
        }
    }

    fn lock_table(&self) -> std::sync::MutexGuard<'_, Table> {
        self.table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// RAII lease returned by [`CircuitBreaker::try_acquire`].
///
/// If a `HALF-OPEN` probe task is cancelled or panics before calling `record_success`,
/// `record_failure`, or `record_non_tripping`, [`Drop`] releases the in-flight probe lease
/// so the circuit can never wedge permanently.
pub struct CircuitPermit {
    breaker: Arc<CircuitBreaker>,
    key: EndpointKey,
    probe_id: Option<u64>,
    resolved: bool,
}

impl CircuitPermit {
    pub fn is_half_open_probe(&self) -> bool {
        self.probe_id.is_some()
    }

    pub fn key(&self) -> EndpointKey {
        self.key
    }

    pub fn record_success(mut self) -> CircuitState {
        self.resolved = true;
        self.breaker.record_success(self.key, self.probe_id)
    }

    pub fn record_failure(mut self) -> CircuitState {
        self.resolved = true;
        self.breaker.record_failure(self.key, self.probe_id)
    }

    /// Used for non-tripping outcomes (e.g. HTTP 4xx, JSON-RPC schema errors, cancellation):
    /// does not increment or reset failure counts and cleanly releases any `HALF-OPEN`
    /// probe lease.
    pub fn record_non_tripping(mut self) -> CircuitState {
        self.resolved = true;
        if let Some(id) = self.probe_id {
            self.breaker.release_probe(self.key, id)
        } else {
            self.breaker.state_of(self.key)
        }
    }
}

impl Drop for CircuitPermit {
    fn drop(&mut self) {
        if !self.resolved {
            if let Some(id) = self.probe_id {
                let _ = self.breaker.release_probe(self.key, id);
            }
        }
    }
}

static GLOBAL_BREAKER: OnceLock<Arc<CircuitBreaker>> = OnceLock::new();

/// Returns the process-wide shared circuit breaker ONLY when `NOEVIA_MCP_CIRCUIT_BREAKER == "1"`.
/// When OFF (default), returns `None` without initializing or allocating `GLOBAL_BREAKER`.
pub fn maybe_global_breaker() -> Option<Arc<CircuitBreaker>> {
    if !circuit_breaker_enabled() {
        return None;
    }
    Some(Arc::clone(GLOBAL_BREAKER.get_or_init(|| {
        Arc::new(CircuitBreaker::new(
            CircuitBreakerConfig::default(),
            Arc::new(MonotonicClock::new()),
        ))
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeClock {
        now: Mutex<Duration>,
    }

    impl FakeClock {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                now: Mutex::new(Duration::ZERO),
            })
        }

        fn advance(&self, delta: Duration) {
            let mut guard = self
                .now
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = guard.saturating_add(delta);
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            *self
                .now
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }
    }

    fn parse_key(raw: &str) -> Result<EndpointKey, url::ParseError> {
        Ok(EndpointKey::from_url(&Url::parse(raw)?))
    }

    fn parse_tenant_key(raw: &str, tenant: &str) -> Result<EndpointKey, url::ParseError> {
        Ok(EndpointKey::from_url_for_tenant(
            &Url::parse(raw)?,
            Some(tenant),
        ))
    }

    #[test]
    fn env_flag_is_strictly_opt_in_only_exact_one() {
        assert!(!circuit_breaker_enabled_from_value(None));
        assert!(!circuit_breaker_enabled_from_value(Some("")));
        assert!(!circuit_breaker_enabled_from_value(Some("0")));
        assert!(!circuit_breaker_enabled_from_value(Some("true")));
        assert!(!circuit_breaker_enabled_from_value(Some("TRUE")));
        assert!(!circuit_breaker_enabled_from_value(Some("yes")));
        assert!(!circuit_breaker_enabled_from_value(Some(" 1")));
        assert!(!circuit_breaker_enabled_from_value(Some("1 ")));
        assert!(!circuit_breaker_enabled_from_value(Some("2")));
        assert!(circuit_breaker_enabled_from_value(Some("1")));

        assert!(!circuit_breaker_enabled_from_os(None));
        assert!(!circuit_breaker_enabled_from_os(Some(OsStr::new("true"))));
        assert!(circuit_breaker_enabled_from_os(Some(OsStr::new("1"))));
    }

    #[test]
    fn endpoint_key_strips_secrets_normalizes_defaults_and_never_leaks_in_debug(
    ) -> Result<(), url::ParseError> {
        let k_plain = parse_key("https://mcp.example.com/v1/mcp")?;
        let k_query_secret =
            parse_key("https://mcp.example.com/v1/mcp?api_key=qa-secret-token&x=1")?;
        let k_userinfo_frag =
            parse_key("https://alice:qa-secret-pass@MCP.EXAMPLE.COM:443/v1/mcp#section")?;
        let k_other_path = parse_key("https://mcp.example.com/v1/other")?;
        let k_other_port = parse_key("https://mcp.example.com:8443/v1/mcp")?;
        let k_http_default = parse_key("http://mcp.example.com/v1/mcp")?;
        let k_http_80 = parse_key("http://mcp.example.com:80/v1/mcp")?;
        let k_tenant_a = parse_tenant_key("https://mcp.example.com/v1/mcp", "tenant-alice")?;
        let k_tenant_b = parse_tenant_key("https://mcp.example.com/v1/mcp", "tenant-bob")?;
        let k_tenant_unscoped_literal =
            parse_tenant_key("https://mcp.example.com/v1/mcp", "unscoped")?;

        assert_eq!(k_plain, k_query_secret);
        assert_eq!(k_plain, k_userinfo_frag);
        assert_eq!(k_http_default, k_http_80);
        assert_ne!(k_plain, k_other_path);
        assert_ne!(k_plain, k_other_port);
        assert_ne!(k_plain, k_http_default);
        assert_ne!(k_tenant_a, k_tenant_b);
        assert_ne!(k_tenant_a, k_plain);
        assert_ne!(k_tenant_unscoped_literal, k_plain);

        let dbg = format!(
            "{k_userinfo_frag:?} {k_tenant_a:?} {:?}",
            k_tenant_a.tenant()
        );
        assert!(!dbg.contains("mcp.example.com"));
        assert!(!dbg.contains("alice"));
        assert!(!dbg.contains("tenant-alice"));
        assert!(!dbg.contains("qa-secret"));
        assert!(dbg.starts_with("EndpointKey("));
        Ok(())
    }

    #[test]
    fn tenant_isolation_prevents_cross_tenant_trip_and_lru_eviction(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig {
                max_tracked_endpoints: 4,
                max_tracked_tenants: 8,
                ..CircuitBreakerConfig::default()
            },
            clock,
            19,
        ));
        let shared_url = "https://mcp.example.com/rpc";
        let key_a = parse_tenant_key(shared_url, "tenant-a")?;
        let key_b = parse_tenant_key(shared_url, "tenant-b")?;

        // Tenant B tracks its endpoint (1 failure, stays CLOSED) and another open endpoint.
        let key_b_open = parse_tenant_key("https://mcp.example.com/b-only", "tenant-b")?;
        for _ in 0..3 {
            let _ = breaker.try_acquire(key_b_open)?.record_failure();
        }
        assert_eq!(breaker.state_of(key_b_open), CircuitState::Open);

        // Tenant A trips OPEN on the shared URL.
        for _ in 0..3 {
            let _ = breaker.try_acquire(key_a)?.record_failure();
        }
        assert_eq!(breaker.state_of(key_a), CircuitState::Open);
        assert!(breaker.try_acquire(key_a).is_err());

        // Tenant B on the exact same URL remains CLOSED and completely unaffected.
        assert_eq!(breaker.state_of(key_b), CircuitState::Closed);
        assert_eq!(
            breaker.try_acquire(key_b)?.record_success(),
            CircuitState::Closed
        );

        // Tenant A floods 200 distinct URLs: Tenant A's bucket stays capped at 4 and
        // NEVER evicts Tenant B's entries.
        for i in 0..200u32 {
            let k = parse_tenant_key(&format!("https://mcp.example.com/churn/{i}"), "tenant-a")?;
            let _ = breaker.try_acquire(k)?.record_success();
        }
        assert_eq!(breaker.tracked_count_for_tenant(key_a.tenant()), 4);
        assert_eq!(breaker.tracked_count_for_tenant(key_b.tenant()), 2);
        assert_eq!(breaker.state_of(key_b_open), CircuitState::Open);
        assert_eq!(breaker.tracked_tenants(), 2);
        Ok(())
    }

    #[test]
    fn tenant_table_caps_total_tenants_with_lru_eviction() -> Result<(), Box<dyn std::error::Error>>
    {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig {
                max_tracked_endpoints: 4,
                max_tracked_tenants: 3,
                ..CircuitBreakerConfig::default()
            },
            clock,
            23,
        ));
        for i in 0..20u32 {
            let k = parse_tenant_key("https://mcp.example.com/rpc", &format!("tenant-{i}"))?;
            let _ = breaker.try_acquire(k)?.record_success();
        }
        assert_eq!(breaker.tracked_tenants(), 3);
        Ok(())
    }

    #[test]
    fn fault_metadata_consistency_and_http_status_classification() {
        // When a failure trips the breaker to OPEN, retryable must be false (never contradictory).
        let tripped_503 = FaultMetadata::from_http_status(
            503,
            CallSafety::ReadOnlyIdempotent,
            Some(CircuitState::Open),
        );
        assert_eq!(tripped_503.persistence, FaultPersistence::Transient);
        assert!(!tripped_503.retryable);
        assert_eq!(tripped_503.circuit_state, Some(CircuitState::Open));

        let tripped_transport = FaultMetadata::from_transport_fault(
            Fault::Transport,
            CallSafety::ReadOnlyIdempotent,
            Some(CircuitState::Open),
        );
        assert!(!tripped_transport.retryable);
        assert_eq!(tripped_transport.circuit_state, Some(CircuitState::Open));

        let closed_503 = FaultMetadata::from_http_status(
            503,
            CallSafety::ReadOnlyIdempotent,
            Some(CircuitState::Closed),
        );
        assert!(closed_503.retryable);

        // Non-4xx statuses must not be mislabeled as client_4xx.
        let redir = FaultMetadata::from_http_status(
            302,
            CallSafety::ReadOnlyIdempotent,
            Some(CircuitState::Closed),
        );
        assert_eq!(redir.persistence, FaultPersistence::Permanent);
        assert_eq!(redir.reason, "unexpected_redirect");
        assert!(!redir.retryable);

        let info = FaultMetadata::from_http_status(
            103,
            CallSafety::ReadOnlyIdempotent,
            Some(CircuitState::Closed),
        );
        assert_eq!(info.persistence, FaultPersistence::Permanent);
        assert_eq!(info.reason, "unexpected_http_status");
        assert!(!info.retryable);

        let client = FaultMetadata::from_http_status(
            404,
            CallSafety::ReadOnlyIdempotent,
            Some(CircuitState::Closed),
        );
        assert_eq!(client.persistence, FaultPersistence::Permanent);
        assert_eq!(client.reason, "client_4xx");

        // Fault::CircuitOpen vs Fault::CircuitHalfOpenBusy preserve distinct reasons in Display.
        assert!(Fault::CircuitOpen
            .to_string()
            .contains("\"reason\":\"endpoint_circuit_open\""));
        assert!(Fault::CircuitOpen
            .to_string()
            .contains("\"circuit_state\":\"open\""));
        assert!(Fault::CircuitHalfOpenBusy
            .to_string()
            .contains("\"reason\":\"endpoint_half_open_probe_busy\""));
        assert!(Fault::CircuitHalfOpenBusy
            .to_string()
            .contains("\"circuit_state\":\"half_open\""));
    }

    #[test]
    fn state_machine_closed_open_half_open_backoff_and_recovery(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock.clone(),
            42,
        ));
        let key = parse_key("https://mcp.example.com/rpc")?;

        // 2 failures keep circuit CLOSED; a success resets consecutive failures.
        assert_eq!(breaker.state_of(key), CircuitState::Closed);
        assert_eq!(
            breaker.try_acquire(key)?.record_failure(),
            CircuitState::Closed
        );
        assert_eq!(
            breaker.try_acquire(key)?.record_failure(),
            CircuitState::Closed
        );
        assert_eq!(
            breaker.try_acquire(key)?.record_success(),
            CircuitState::Closed
        );

        // 3 consecutive failures trip CLOSED -> OPEN for 30s.
        assert_eq!(
            breaker.try_acquire(key)?.record_failure(),
            CircuitState::Closed
        );
        assert_eq!(
            breaker.try_acquire(key)?.record_failure(),
            CircuitState::Closed
        );
        assert_eq!(
            breaker.try_acquire(key)?.record_failure(),
            CircuitState::Open
        );
        assert_eq!(breaker.state_of(key), CircuitState::Open);

        // Calls during 30s cooldown fail fast without admission.
        clock.advance(Duration::from_secs(29));
        let rejected = breaker.try_acquire(key).err().ok_or("expected open")?;
        assert_eq!(rejected.state, CircuitState::Open);
        assert_eq!(rejected.retry_after, Some(Duration::from_secs(1)));
        assert!(!rejected.half_open_busy);
        assert_eq!(rejected.fault(), Fault::CircuitOpen);
        let meta = FaultMetadata::circuit_open(&rejected);
        assert_eq!(meta.persistence, FaultPersistence::CircuitOpen);
        assert!(!meta.retryable);
        assert_eq!(meta.reason, "endpoint_circuit_open");

        // Cooldown elapses -> HALF-OPEN admits exactly 1 probe; concurrent caller fails fast.
        clock.advance(Duration::from_secs(1));
        assert_eq!(breaker.state_of(key), CircuitState::HalfOpen);
        let probe1 = breaker.try_acquire(key)?;
        assert!(probe1.is_half_open_probe());
        let busy = breaker.try_acquire(key).err().ok_or("expected busy")?;
        assert_eq!(busy.state, CircuitState::HalfOpen);
        assert!(busy.half_open_busy);
        assert_eq!(busy.fault(), Fault::CircuitHalfOpenBusy);
        assert_eq!(busy.reason(), "endpoint_half_open_probe_busy");

        // Probe 1 fails -> re-opens with doubled cooldown (60s).
        assert_eq!(probe1.record_failure(), CircuitState::Open);
        clock.advance(Duration::from_secs(59));
        assert!(breaker.try_acquire(key).is_err());

        // After 60s -> Probe 2 fails -> re-opens with doubled cooldown (120s).
        clock.advance(Duration::from_secs(1));
        let probe2 = breaker.try_acquire(key)?;
        assert!(probe2.is_half_open_probe());
        assert_eq!(probe2.record_failure(), CircuitState::Open);
        clock.advance(Duration::from_secs(119));
        assert!(breaker.try_acquire(key).is_err());

        // After 120s -> Probe 3 fails -> re-opens capped at 120s (not 240s).
        clock.advance(Duration::from_secs(1));
        let probe3 = breaker.try_acquire(key)?;
        assert_eq!(probe3.record_failure(), CircuitState::Open);
        clock.advance(Duration::from_secs(119));
        assert!(breaker.try_acquire(key).is_err());
        clock.advance(Duration::from_secs(1));

        // Probe 4 succeeds -> resets to CLOSED with base cooldown 30s restored.
        let probe4 = breaker.try_acquire(key)?;
        assert!(probe4.is_half_open_probe());
        assert_eq!(probe4.record_success(), CircuitState::Closed);
        assert_eq!(breaker.state_of(key), CircuitState::Closed);

        // Next 3 failures open for base 30s again (not 120s).
        for _ in 0..3 {
            let _ = breaker.try_acquire(key)?.record_failure();
        }
        let fresh_open = breaker.try_acquire(key).err().ok_or("expected open")?;
        assert_eq!(fresh_open.retry_after, Some(Duration::from_secs(30)));
        Ok(())
    }

    #[test]
    fn half_open_raii_guard_releases_lease_on_drop_and_panic(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock.clone(),
            7,
        ));
        let key = parse_key("https://mcp.example.com/probe-drop")?;

        for _ in 0..3 {
            let _ = breaker.try_acquire(key)?.record_failure();
        }
        clock.advance(Duration::from_secs(30));

        // Acquire half-open probe and drop without resolving (simulates cancelled future).
        {
            let probe = breaker.try_acquire(key)?;
            assert!(probe.is_half_open_probe());
            assert!(breaker.try_acquire(key).is_err());
        }

        // Verify stack unwind (panic inside a probe) also releases the RAII half-open lease.
        let unwind_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let probe_for_panic = breaker.try_acquire(key);
            assert!(probe_for_panic
                .as_ref()
                .is_ok_and(CircuitPermit::is_half_open_probe));
            assert!(breaker.try_acquire(key).is_err());
            let _held = probe_for_panic;
            std::panic::resume_unwind(Box::new("simulated probe unwind"));
        }));
        assert!(unwind_result.is_err());

        // Next caller must immediately be admitted as the replacement probe (never wedged).
        let replacement = breaker.try_acquire(key)?;
        assert!(replacement.is_half_open_probe());

        // Explicit non-tripping release (e.g., 4xx/cancel) also frees the slot without re-opening.
        assert_eq!(replacement.record_non_tripping(), CircuitState::HalfOpen);
        let final_probe = breaker.try_acquire(key)?;
        assert!(final_probe.is_half_open_probe());
        assert_eq!(final_probe.record_success(), CircuitState::Closed);
        Ok(())
    }

    #[test]
    fn bounded_table_evicts_lru_and_caps_memory() -> Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig {
                max_tracked_endpoints: 4,
                ..CircuitBreakerConfig::default()
            },
            clock,
            99,
        ));

        let mut keys = Vec::new();
        for i in 0..6u32 {
            keys.push(parse_key(&format!("https://mcp.example.com/ep/{i}"))?);
        }

        let k0 = *keys.first().ok_or("k0")?;
        let k1 = *keys.get(1).ok_or("k1")?;
        let k2 = *keys.get(2).ok_or("k2")?;
        let k3 = *keys.get(3).ok_or("k3")?;
        let k4 = *keys.get(4).ok_or("k4")?;
        let k5 = *keys.get(5).ok_or("k5")?;

        for _ in 0..3 {
            let _ = breaker.try_acquire(k0)?.record_failure();
        }
        for k in [k1, k2, k3] {
            for _ in 0..3 {
                let _ = breaker.try_acquire(k)?.record_failure();
            }
        }
        assert_eq!(breaker.tracked_count(), 4);

        // Touch k0 (rejected attempt still bumps recency) so k1 is now the LRU entry.
        assert!(breaker.try_acquire(k0).is_err());

        // Insert k4 -> k1 must be evicted, k0 retained as OPEN, table capped at 4.
        let _ = breaker.try_acquire(k4)?.record_success();
        assert_eq!(breaker.tracked_count(), 4);
        assert_eq!(breaker.state_of(k0), CircuitState::Open);
        assert_eq!(breaker.state_of(k1), CircuitState::Closed);

        // Flood with many distinct endpoints: table size never exceeds cap.
        let _ = breaker.try_acquire(k5)?.record_success();
        for i in 10..200u32 {
            let k = parse_key(&format!("https://mcp.example.com/flood/{i}"))?;
            let _ = breaker.try_acquire(k)?.record_success();
        }
        assert_eq!(breaker.tracked_count(), 4);
        Ok(())
    }

    #[test]
    fn retry_jitter_stays_within_100_to_400_ms_bounds() {
        let clock = FakeClock::new();
        let breaker = CircuitBreaker::with_seed(CircuitBreakerConfig::default(), clock, 12345);
        let mut seen_distinct = std::collections::HashSet::new();
        for _ in 0..64 {
            let delay = breaker.next_retry_delay();
            assert!(delay >= RETRY_JITTER_MIN);
            assert!(delay <= RETRY_JITTER_MAX);
            seen_distinct.insert(delay);
        }
        assert!(seen_distinct.len() > 1);
    }

    #[test]
    fn stale_closed_permit_cannot_overwrite_open_circuit() -> Result<(), Box<dyn std::error::Error>>
    {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock.clone(),
            5,
        ));
        let key = parse_key("https://mcp.example.com/race")?;

        let p1 = breaker.try_acquire(key)?;
        let p2 = breaker.try_acquire(key)?;
        let p3 = breaker.try_acquire(key)?;
        let stale = breaker.try_acquire(key)?;

        assert_eq!(p1.record_failure(), CircuitState::Closed);
        assert_eq!(p2.record_failure(), CircuitState::Closed);
        assert_eq!(p3.record_failure(), CircuitState::Open);

        clock.advance(Duration::from_secs(10));
        assert_eq!(stale.record_failure(), CircuitState::Open);
        let err = breaker.try_acquire(key).err().ok_or("expected open")?;
        assert_eq!(err.retry_after, Some(Duration::from_secs(20)));
        Ok(())
    }
}
