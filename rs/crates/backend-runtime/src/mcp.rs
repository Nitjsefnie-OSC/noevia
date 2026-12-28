//! Native MCP HTTP session, initialization, tools/list and tools/call.
//! Neither transport nor server tool annotations grant execution/write authority.
pub use crate::mcp_circuit::{
    circuit_breaker_enabled, circuit_breaker_enabled_from_os, circuit_breaker_enabled_from_value,
    CallSafety, CircuitBreaker, CircuitBreakerConfig, CircuitOpenError, CircuitState, Clock,
    EndpointKey, FaultMetadata, FaultPersistence, McpError, MonotonicClock, Sleeper, TenantKey,
    DEFAULT_BASE_COOLDOWN, DEFAULT_FAILURE_THRESHOLD, DEFAULT_MAX_COOLDOWN,
    ENV_MCP_CIRCUIT_BREAKER, MAX_TRACKED_ENDPOINTS, MAX_TRACKED_TENANTS,
    MIN_TIMEOUT_FOR_CIRCUIT_TRIP, RETRY_JITTER_MAX, RETRY_JITTER_MIN,
};
use crate::{
    chat::FutureResult,
    mcp_circuit::{
        is_server_5xx, is_transient_retryable_status, maybe_global_breaker, CircuitPermit,
        TokioSleeper,
    },
    transport::{Endpoint, Response, Transport},
    Control, Fault, Result,
};
use reqwest::{
    header::{HeaderMap, HeaderValue},
    Method,
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

/// Transport abstraction allowing deterministic fault injection in tests while
/// production sessions route directly through [`Transport`].
pub trait McpTransport: Send + Sync {
    fn request<'a>(
        &'a self,
        endpoint: &'a Endpoint,
        method: Method,
        extra: HeaderMap,
        body: Option<Vec<u8>>,
        max: usize,
        control: &'a Control,
    ) -> FutureResult<'a, Response>;
}

impl McpTransport for Transport {
    fn request<'a>(
        &'a self,
        endpoint: &'a Endpoint,
        method: Method,
        extra: HeaderMap,
        body: Option<Vec<u8>>,
        max: usize,
        control: &'a Control,
    ) -> FutureResult<'a, Response> {
        Box::pin(async move {
            Transport::request(self, endpoint, method, extra, body, max, control).await
        })
    }
}

pub struct Session {
    endpoint: Endpoint,
    endpoint_key: Option<EndpointKey>,
    last_key: Option<EndpointKey>,
    transport: Arc<dyn McpTransport>,
    breaker: Option<Arc<CircuitBreaker>>,
    sleeper: Option<Arc<dyn Sleeper>>,
    session: Option<HeaderValue>,
    next: AtomicU64,
    initialized: bool,
    last_fault: Option<FaultMetadata>,
}

impl Session {
    /// Creates a new unscoped MCP session.
    ///
    /// Strictly opt-in: attaches the shared per-endpoint circuit breaker ONLY when
    /// `NOEVIA_MCP_CIRCUIT_BREAKER` is set to exact `"1"`. When OFF (default),
    /// allocates zero breaker state and performs zero retries.
    pub fn new(endpoint: Endpoint) -> Result<Self> {
        let breaker = maybe_global_breaker();
        Self::with_circuit_breaker_for_tenant(endpoint, None, breaker)
    }

    /// Creates a new tenant-partitioned MCP session (still strictly opt-in via
    /// `NOEVIA_MCP_CIRCUIT_BREAKER == "1"`).
    pub fn new_for_tenant(endpoint: Endpoint, tenant_scope: &str) -> Result<Self> {
        let breaker = maybe_global_breaker();
        Self::with_circuit_breaker_for_tenant(endpoint, Some(tenant_scope), breaker)
    }

    /// Creates a new unscoped MCP session with an explicit optional circuit breaker.
    pub fn with_circuit_breaker(
        endpoint: Endpoint,
        breaker: Option<Arc<CircuitBreaker>>,
    ) -> Result<Self> {
        Self::with_circuit_breaker_for_tenant(endpoint, None, breaker)
    }

    /// Creates a new MCP session with an explicit tenant partition and optional circuit breaker.
    pub fn with_circuit_breaker_for_tenant(
        endpoint: Endpoint,
        tenant_scope: Option<&str>,
        breaker: Option<Arc<CircuitBreaker>>,
    ) -> Result<Self> {
        let transport: Arc<dyn McpTransport> = Arc::new(Transport::new()?);
        Ok(Self::with_transport_and_breaker_for_tenant(
            endpoint,
            tenant_scope,
            transport,
            breaker,
            None,
        ))
    }

    /// Creates an unscoped session with an injectable transport, optional circuit breaker,
    /// and optional sleeper (for deterministic fault-injection tests).
    pub fn with_transport_and_breaker(
        endpoint: Endpoint,
        transport: Arc<dyn McpTransport>,
        breaker: Option<Arc<CircuitBreaker>>,
        sleeper: Option<Arc<dyn Sleeper>>,
    ) -> Self {
        Self::with_transport_and_breaker_for_tenant(endpoint, None, transport, breaker, sleeper)
    }

    /// Creates a tenant-partitioned session with an injectable transport, optional circuit
    /// breaker, and optional sleeper.
    pub fn with_transport_and_breaker_for_tenant(
        endpoint: Endpoint,
        tenant_scope: Option<&str>,
        transport: Arc<dyn McpTransport>,
        breaker: Option<Arc<CircuitBreaker>>,
        sleeper: Option<Arc<dyn Sleeper>>,
    ) -> Self {
        let endpoint_key = breaker
            .as_ref()
            .map(|_| EndpointKey::from_endpoint_for_tenant(&endpoint, tenant_scope));
        Self {
            endpoint,
            endpoint_key,
            last_key: endpoint_key,
            transport,
            breaker,
            sleeper,
            session: None,
            next: AtomicU64::new(1),
            initialized: false,
            last_fault: None,
        }
    }

    /// Returns the attached circuit breaker when opt-in is active, else `None`.
    pub fn circuit_breaker(&self) -> Option<&Arc<CircuitBreaker>> {
        self.breaker.as_ref()
    }

    /// Structured, secret-free metadata for the most recent failed MCP operation, if any.
    pub fn last_fault(&self) -> Option<&FaultMetadata> {
        self.last_fault.as_ref()
    }

    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "accept",
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        headers.insert(
            "mcp-protocol-version",
            HeaderValue::from_static("2025-06-18"),
        );
        if let Some(value) = &self.session {
            headers.insert("mcp-session-id", value.clone());
        }
        headers
    }

    fn record_error(&mut self, fault: Fault, metadata: FaultMetadata) -> McpError {
        self.last_fault = Some(metadata.clone());
        McpError { fault, metadata }
    }

    fn resolve_key(&self, tenant_scope: Option<&str>) -> Option<EndpointKey> {
        self.breaker.as_ref()?;
        match tenant_scope {
            Some(scope) => Some(EndpointKey::from_endpoint_for_tenant(
                &self.endpoint,
                Some(scope),
            )),
            None => self.endpoint_key,
        }
    }

    fn current_circuit_state(&self, tenant_scope: Option<&str>) -> Option<CircuitState> {
        let breaker = self.breaker.as_ref()?;
        let key = self.resolve_key(tenant_scope)?;
        Some(breaker.state_of(key))
    }

    fn should_skip_teardown(&self) -> bool {
        let Some(breaker) = &self.breaker else {
            return false;
        };
        let Some(key) = self.last_key.or(self.endpoint_key) else {
            return false;
        };
        breaker.should_skip_teardown(key)
    }

    fn try_acquire_permit(
        &mut self,
        tenant_scope: Option<&str>,
    ) -> std::result::Result<Option<CircuitPermit>, McpError> {
        let Some(breaker) = &self.breaker else {
            return Ok(None);
        };
        let Some(key) = self.resolve_key(tenant_scope) else {
            return Ok(None);
        };
        self.last_key = Some(key);
        match breaker.try_acquire(key) {
            Ok(permit) => Ok(Some(permit)),
            Err(open_err) => {
                let metadata = FaultMetadata::circuit_open(&open_err);
                Err(self.record_error(open_err.fault(), metadata))
            }
        }
    }

    async fn maybe_retry_sleep(&self, control: &Control) -> std::result::Result<bool, Fault> {
        let Some(breaker) = &self.breaker else {
            return Ok(false);
        };
        let delay = breaker.next_retry_delay();
        let remaining = control.remaining()?;
        if remaining <= delay {
            return Ok(false);
        }
        if let Some(sleeper) = &self.sleeper {
            sleeper.sleep(delay, control).await?;
        } else {
            TokioSleeper.sleep(delay, control).await?;
        }
        Ok(true)
    }

    /// Executes one JSON-RPC POST under a caller-owned optional [`CircuitPermit`].
    ///
    /// When `commit_success` is `false` (e.g. intermediate `initialize` or non-final
    /// `tools/list` pages), a 2xx response keeps `permit` alive without resetting
    /// `consecutive_failures` or closing `HALF-OPEN -> CLOSED`.
    async fn rpc_with_permit(
        &mut self,
        method: &str,
        params: Value,
        safety: CallSafety,
        permit: &mut Option<CircuitPermit>,
        commit_success: bool,
        control: &Control,
    ) -> std::result::Result<Value, McpError> {
        if let Err(fault) = control.check() {
            let state = permit.take().map(CircuitPermit::record_non_tripping);
            let metadata = FaultMetadata::from_transport_fault(fault, safety, state);
            return Err(self.record_error(fault, metadata));
        }

        for attempt in 0..=1u8 {
            if attempt > 0 {
                // Re-check breaker state after retry backoff sleep so we never send a retry
                // if concurrent callers tripped the circuit OPEN/HALF-OPEN while we slept.
                if let (Some(breaker), Some(active_permit)) = (&self.breaker, permit.as_ref()) {
                    if let Err(open_err) = breaker.check_retry_allowed(active_permit.key()) {
                        let _ = permit.take().map(CircuitPermit::record_non_tripping);
                        let metadata = FaultMetadata::circuit_open(&open_err);
                        return Err(self.record_error(open_err.fault(), metadata));
                    }
                }
            }

            let id = match self
                .next
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            {
                Ok(n) => n.to_string(),
                Err(_) => {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata =
                        FaultMetadata::from_transport_fault(Fault::Capacity, safety, state);
                    return Err(self.record_error(Fault::Capacity, metadata));
                }
            };
            let body = match serde_json::to_vec(
                &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            ) {
                Ok(bytes) => bytes,
                Err(_) => {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata =
                        FaultMetadata::from_transport_fault(Fault::Invalid, safety, state);
                    return Err(self.record_error(Fault::Invalid, metadata));
                }
            };

            let initial_remaining = control.remaining().ok();
            let response = match self
                .transport
                .request(
                    &self.endpoint,
                    Method::POST,
                    self.headers(),
                    Some(body),
                    8 * 1024 * 1024,
                    control,
                )
                .await
            {
                Ok(resp) => resp,
                Err(Fault::Cancelled) => {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata =
                        FaultMetadata::from_transport_fault(Fault::Cancelled, safety, state);
                    return Err(self.record_error(Fault::Cancelled, metadata));
                }
                Err(Fault::Deadline) => {
                    let state =
                        if initial_remaining.is_some_and(|r| r >= MIN_TIMEOUT_FOR_CIRCUIT_TRIP) {
                            permit.take().map(CircuitPermit::record_failure)
                        } else {
                            permit.take().map(CircuitPermit::record_non_tripping)
                        };
                    let metadata =
                        FaultMetadata::from_transport_fault(Fault::Deadline, safety, state);
                    return Err(self.record_error(Fault::Deadline, metadata));
                }
                Err(Fault::Transport) => {
                    let retry_eligible = attempt == 0
                        && safety == CallSafety::ReadOnlyIdempotent
                        && permit.as_ref().is_some_and(|p| !p.is_half_open_probe());
                    if retry_eligible {
                        match self.maybe_retry_sleep(control).await {
                            Ok(true) => continue,
                            Ok(false) => {}
                            Err(sleep_fault) => {
                                let state = permit.take().map(CircuitPermit::record_non_tripping);
                                let metadata =
                                    FaultMetadata::from_transport_fault(sleep_fault, safety, state);
                                return Err(self.record_error(sleep_fault, metadata));
                            }
                        }
                    }
                    let state = permit.take().map(CircuitPermit::record_failure);
                    let metadata =
                        FaultMetadata::from_transport_fault(Fault::Transport, safety, state);
                    return Err(self.record_error(Fault::Transport, metadata));
                }
                Err(other) => {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata = FaultMetadata::from_transport_fault(other, safety, state);
                    return Err(self.record_error(other, metadata));
                }
            };

            if !(200..300).contains(&response.status) {
                if is_server_5xx(response.status) {
                    let retry_eligible = attempt == 0
                        && is_transient_retryable_status(response.status)
                        && safety == CallSafety::ReadOnlyIdempotent
                        && permit.as_ref().is_some_and(|p| !p.is_half_open_probe());
                    if retry_eligible {
                        match self.maybe_retry_sleep(control).await {
                            Ok(true) => continue,
                            Ok(false) => {}
                            Err(sleep_fault) => {
                                let state = permit.take().map(CircuitPermit::record_non_tripping);
                                let metadata =
                                    FaultMetadata::from_transport_fault(sleep_fault, safety, state);
                                return Err(self.record_error(sleep_fault, metadata));
                            }
                        }
                    }
                    let state = permit.take().map(CircuitPermit::record_failure);
                    let metadata = FaultMetadata::from_http_status(response.status, safety, state);
                    return Err(self.record_error(Fault::Transport, metadata));
                }
                // Non-5xx HTTP errors (4xx, 3xx, 1xx) do NOT trip the endpoint circuit.
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::from_http_status(response.status, safety, state);
                return Err(self.record_error(Fault::Transport, metadata));
            }

            let status = response.status;
            if let Some(session) = response.headers.get("mcp-session-id") {
                if session.as_bytes().len() > 1024
                    || self.session.as_ref().is_some_and(|old| old != session)
                {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata =
                        FaultMetadata::protocol_with_status(Fault::Protocol, status, state);
                    return Err(self.record_error(Fault::Protocol, metadata));
                }
                self.session = Some(session.clone());
            }

            let text = match std::str::from_utf8(&response.body) {
                Ok(t) => t,
                Err(_) => {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata =
                        FaultMetadata::protocol_with_status(Fault::Protocol, status, state);
                    return Err(self.record_error(Fault::Protocol, metadata));
                }
            };
            let units: Vec<u16> = text.encode_utf16().collect();
            let event_stream = response
                .headers
                .get("content-type")
                .and_then(|h| h.to_str().ok())
                .is_some_and(|h| h.split(';').next() == Some("text/event-stream"));
            let outcome = match mcp_frame::parse_rpc_body(
                event_stream,
                &units,
                &mcp_frame::Expected::String(id.encode_utf16().collect()),
            ) {
                Ok(o) => o,
                Err(_) => {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata =
                        FaultMetadata::protocol_with_status(Fault::Capacity, status, state);
                    return Err(self.record_error(Fault::Capacity, metadata));
                }
            };
            let mcp_frame::Outcome::Reply(span) = outcome else {
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::protocol_with_status(Fault::Protocol, status, state);
                return Err(self.record_error(Fault::Protocol, metadata));
            };
            let Some(slice) = units.get(span) else {
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::protocol_with_status(Fault::Protocol, status, state);
                return Err(self.record_error(Fault::Protocol, metadata));
            };
            let selected = match String::from_utf16(slice) {
                Ok(s) => s,
                Err(_) => {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata =
                        FaultMetadata::protocol_with_status(Fault::Protocol, status, state);
                    return Err(self.record_error(Fault::Protocol, metadata));
                }
            };
            let value: Value = match serde_json::from_str(&selected) {
                Ok(v) => v,
                Err(_) => {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata =
                        FaultMetadata::protocol_with_status(Fault::Invalid, status, state);
                    return Err(self.record_error(Fault::Invalid, metadata));
                }
            };
            if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                || value.get("error").is_some()
            {
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::protocol_with_status(Fault::Protocol, status, state);
                return Err(self.record_error(Fault::Protocol, metadata));
            }
            let Some(result) = value.get("result").cloned() else {
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::protocol_with_status(Fault::Protocol, status, state);
                return Err(self.record_error(Fault::Protocol, metadata));
            };

            if commit_success {
                let _ = permit.take().map(CircuitPermit::record_success);
            }
            self.last_fault = None;
            return Ok(result);
        }

        let state = permit.take().map(CircuitPermit::record_failure);
        let metadata = FaultMetadata::from_transport_fault(Fault::Transport, safety, state);
        Err(self.record_error(Fault::Transport, metadata))
    }

    pub async fn initialize(&mut self, control: &Control) -> Result<()> {
        self.initialize_detailed(control).await.map_err(|e| e.fault)
    }

    /// Initializes the MCP session.
    ///
    /// Handshake failures record circuit failures when appropriate, while handshake
    /// success does NOT reset `consecutive_failures` or close `HALF-OPEN -> CLOSED`
    /// before a real business RPC (`tools/call` or `tools/list`) succeeds.
    pub async fn initialize_detailed(
        &mut self,
        control: &Control,
    ) -> std::result::Result<(), McpError> {
        if self.initialized {
            return Ok(());
        }
        if let Err(fault) = control.check() {
            let state = self.current_circuit_state(None);
            let metadata =
                FaultMetadata::from_transport_fault(fault, CallSafety::MutatingOrUnknown, state);
            return Err(self.record_error(fault, metadata));
        }
        let mut permit = self.try_acquire_permit(None)?;
        let result = self.handshake_with_permit(&mut permit, control).await;
        match result {
            Ok(()) => {
                // Do not reset failure counts or close HALF-OPEN on handshake alone.
                let _ = permit.take().map(CircuitPermit::record_non_tripping);
                Ok(())
            }
            Err(err) => {
                drop(permit);
                self.disconnect().await;
                Err(err)
            }
        }
    }

    async fn handshake_with_permit(
        &mut self,
        permit: &mut Option<CircuitPermit>,
        control: &Control,
    ) -> std::result::Result<(), McpError> {
        let reply = self
            .rpc_with_permit(
                "initialize",
                json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"noevia","version":"0.1.0"}}),
                CallSafety::MutatingOrUnknown,
                permit,
                false,
                control,
            )
            .await?;
        if reply.get("protocolVersion").and_then(Value::as_str) != Some("2025-06-18")
            || !reply.get("capabilities").is_some_and(Value::is_object)
        {
            let state = permit.take().map(CircuitPermit::record_non_tripping);
            let metadata = FaultMetadata::from_transport_fault(
                Fault::Protocol,
                CallSafety::MutatingOrUnknown,
                state,
            );
            return Err(self.record_error(Fault::Protocol, metadata));
        }

        if let Err(fault) = control.check() {
            let state = permit.take().map(CircuitPermit::record_non_tripping);
            let metadata =
                FaultMetadata::from_transport_fault(fault, CallSafety::MutatingOrUnknown, state);
            return Err(self.record_error(fault, metadata));
        }

        let body = match serde_json::to_vec(
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        ) {
            Ok(bytes) => bytes,
            Err(_) => {
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::from_transport_fault(
                    Fault::Invalid,
                    CallSafety::MutatingOrUnknown,
                    state,
                );
                return Err(self.record_error(Fault::Invalid, metadata));
            }
        };
        let initial_remaining = control.remaining().ok();
        let response = match self
            .transport
            .request(
                &self.endpoint,
                Method::POST,
                self.headers(),
                Some(body),
                1024,
                control,
            )
            .await
        {
            Ok(resp) => resp,
            Err(Fault::Cancelled) => {
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::from_transport_fault(
                    Fault::Cancelled,
                    CallSafety::MutatingOrUnknown,
                    state,
                );
                return Err(self.record_error(Fault::Cancelled, metadata));
            }
            Err(Fault::Deadline) => {
                let state = if initial_remaining.is_some_and(|r| r >= MIN_TIMEOUT_FOR_CIRCUIT_TRIP)
                {
                    permit.take().map(CircuitPermit::record_failure)
                } else {
                    permit.take().map(CircuitPermit::record_non_tripping)
                };
                let metadata = FaultMetadata::from_transport_fault(
                    Fault::Deadline,
                    CallSafety::MutatingOrUnknown,
                    state,
                );
                return Err(self.record_error(Fault::Deadline, metadata));
            }
            Err(Fault::Transport) => {
                let state = permit.take().map(CircuitPermit::record_failure);
                let metadata = FaultMetadata::from_transport_fault(
                    Fault::Transport,
                    CallSafety::MutatingOrUnknown,
                    state,
                );
                return Err(self.record_error(Fault::Transport, metadata));
            }
            Err(other) => {
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::from_transport_fault(
                    other,
                    CallSafety::MutatingOrUnknown,
                    state,
                );
                return Err(self.record_error(other, metadata));
            }
        };
        if !(200..300).contains(&response.status) {
            let state = if is_server_5xx(response.status) {
                permit.take().map(CircuitPermit::record_failure)
            } else {
                permit.take().map(CircuitPermit::record_non_tripping)
            };
            let metadata = FaultMetadata::from_http_status(
                response.status,
                CallSafety::MutatingOrUnknown,
                state,
            );
            return Err(self.record_error(Fault::Transport, metadata));
        }
        // Keep `permit` alive: handshake success alone does not prove business RPC health.
        self.last_fault = None;
        self.initialized = true;
        Ok(())
    }

    pub async fn list_tools(&mut self, control: &Control) -> Result<Vec<Value>> {
        self.list_tools_detailed(control).await.map_err(|e| e.fault)
    }

    pub async fn list_tools_detailed(
        &mut self,
        control: &Control,
    ) -> std::result::Result<Vec<Value>, McpError> {
        if let Err(fault) = control.check() {
            let state = self.current_circuit_state(None);
            let metadata =
                FaultMetadata::from_transport_fault(fault, CallSafety::ReadOnlyIdempotent, state);
            return Err(self.record_error(fault, metadata));
        }
        let mut permit = self.try_acquire_permit(None)?;
        if !self.initialized {
            if let Err(err) = self.handshake_with_permit(&mut permit, control).await {
                drop(permit);
                self.disconnect().await;
                return Err(err);
            }
        }
        let mut tools = Vec::new();
        let mut cursor = None::<String>;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..32 {
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |c| json!({"cursor":c}));
            let reply = self
                .rpc_with_permit(
                    "tools/list",
                    params,
                    CallSafety::ReadOnlyIdempotent,
                    &mut permit,
                    false,
                    control,
                )
                .await?;
            let Some(page) = reply.get("tools").and_then(Value::as_array) else {
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::from_transport_fault(
                    Fault::Protocol,
                    CallSafety::ReadOnlyIdempotent,
                    state,
                );
                return Err(self.record_error(Fault::Protocol, metadata));
            };
            if tools.len().saturating_add(page.len()) > 1024 {
                let state = permit.take().map(CircuitPermit::record_non_tripping);
                let metadata = FaultMetadata::from_transport_fault(
                    Fault::Capacity,
                    CallSafety::ReadOnlyIdempotent,
                    state,
                );
                return Err(self.record_error(Fault::Capacity, metadata));
            }
            for tool in page {
                let Some(name) = tool.get("name").and_then(Value::as_str) else {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata = FaultMetadata::from_transport_fault(
                        Fault::Protocol,
                        CallSafety::ReadOnlyIdempotent,
                        state,
                    );
                    return Err(self.record_error(Fault::Protocol, metadata));
                };
                if name.is_empty()
                    || name.len() > 256
                    || !tool.get("inputSchema").is_some_and(Value::is_object)
                    || !seen.insert(name.to_owned())
                {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata = FaultMetadata::from_transport_fault(
                        Fault::Protocol,
                        CallSafety::ReadOnlyIdempotent,
                        state,
                    );
                    return Err(self.record_error(Fault::Protocol, metadata));
                }
                tools.push(tool.clone());
            }
            match reply.get("nextCursor") {
                None | Some(Value::Null) => {
                    let _ = permit.take().map(CircuitPermit::record_success);
                    self.last_fault = None;
                    return Ok(tools);
                }
                Some(Value::String(next))
                    if !next.is_empty() && next.len() <= 4096 && cursor.as_ref() != Some(next) =>
                {
                    cursor = Some(next.clone())
                }
                _ => {
                    let state = permit.take().map(CircuitPermit::record_non_tripping);
                    let metadata = FaultMetadata::from_transport_fault(
                        Fault::Protocol,
                        CallSafety::ReadOnlyIdempotent,
                        state,
                    );
                    return Err(self.record_error(Fault::Protocol, metadata));
                }
            }
        }
        let state = permit.take().map(CircuitPermit::record_non_tripping);
        let metadata = FaultMetadata::from_transport_fault(
            Fault::Capacity,
            CallSafety::ReadOnlyIdempotent,
            state,
        );
        Err(self.record_error(Fault::Capacity, metadata))
    }

    /// Executes `initialize` (if needed) and `tools/call` under a **single** outer
    /// [`CircuitPermit`] partitioned by `tenant_scope`.
    ///
    /// This guarantees:
    /// - A 2xx `initialize` / `notifications/initialized` handshake NEVER resets
    ///   `consecutive_failures` or prematurely closes `HALF-OPEN -> CLOSED` before
    ///   `tools/call` itself succeeds.
    /// - In `HALF-OPEN`, one single-flight probe lease covers the entire
    ///   `initialize -> tools/call` sequence.
    /// - Multi-tenant callers (`McpTool`) are strictly isolated by tenant identity.
    pub async fn execute_tool_call(
        &mut self,
        name: &str,
        arguments: Value,
        safety: CallSafety,
        tenant_scope: Option<&str>,
        control: &Control,
    ) -> Result<Value> {
        self.execute_tool_call_detailed(name, arguments, safety, tenant_scope, control)
            .await
            .map_err(|e| e.fault)
    }

    /// Same as [`Session::execute_tool_call`], returning structured [`McpError`] on failure.
    pub async fn execute_tool_call_detailed(
        &mut self,
        name: &str,
        arguments: Value,
        safety: CallSafety,
        tenant_scope: Option<&str>,
        control: &Control,
    ) -> std::result::Result<Value, McpError> {
        if let Err(fault) = control.check() {
            let state = self.current_circuit_state(tenant_scope);
            let metadata = FaultMetadata::from_transport_fault(fault, safety, state);
            return Err(self.record_error(fault, metadata));
        }
        if name.is_empty() || !arguments.is_object() {
            let state = self.current_circuit_state(tenant_scope);
            let metadata = FaultMetadata::from_transport_fault(Fault::Invalid, safety, state);
            return Err(self.record_error(Fault::Invalid, metadata));
        }
        let mut permit = self.try_acquire_permit(tenant_scope)?;
        if !self.initialized {
            if let Err(err) = self.handshake_with_permit(&mut permit, control).await {
                drop(permit);
                self.disconnect().await;
                return Err(err);
            }
        }
        self.rpc_with_permit(
            "tools/call",
            json!({"name":name,"arguments":arguments}),
            safety,
            &mut permit,
            true,
            control,
        )
        .await
    }

    /// The caller must already have authorized this exact tool and arguments.
    /// Defaults to [`CallSafety::MutatingOrUnknown`] so no automatic retries occur.
    pub async fn call(&mut self, name: &str, arguments: Value, control: &Control) -> Result<Value> {
        self.call_with_safety(name, arguments, CallSafety::MutatingOrUnknown, control)
            .await
    }

    /// Calls an MCP tool on an already-initialized session with an explicit trusted
    /// [`CallSafety`] classification.
    pub async fn call_with_safety(
        &mut self,
        name: &str,
        arguments: Value,
        safety: CallSafety,
        control: &Control,
    ) -> Result<Value> {
        self.call_detailed(name, arguments, safety, control)
            .await
            .map_err(|e| e.fault)
    }

    /// Calls an MCP tool on an already-initialized session and returns structured
    /// [`McpError`] metadata on failure.
    pub async fn call_detailed(
        &mut self,
        name: &str,
        arguments: Value,
        safety: CallSafety,
        control: &Control,
    ) -> std::result::Result<Value, McpError> {
        if !self.initialized || name.is_empty() || !arguments.is_object() {
            let state = self.current_circuit_state(None);
            let metadata = FaultMetadata::from_transport_fault(Fault::Invalid, safety, state);
            return Err(self.record_error(Fault::Invalid, metadata));
        }
        if let Err(fault) = control.check() {
            let state = self.current_circuit_state(None);
            let metadata = FaultMetadata::from_transport_fault(fault, safety, state);
            return Err(self.record_error(fault, metadata));
        }
        let mut permit = self.try_acquire_permit(None)?;
        self.rpc_with_permit(
            "tools/call",
            json!({"name":name,"arguments":arguments}),
            safety,
            &mut permit,
            true,
            control,
        )
        .await
    }

    /// Best-effort teardown has its own bounded lifetime: cancellation of the
    /// business operation must not leave the remote session alive or replay a call.
    /// Never mutates circuit breaker health state, and skips network teardown when
    /// the endpoint circuit is already `OPEN` or actively `HALF-OPEN` probing.
    pub async fn disconnect(&mut self) {
        if self.should_skip_teardown() {
            self.session = None;
            self.initialized = false;
            return;
        }
        if let Ok(cleanup) = Control::new(std::time::Duration::from_secs(1)) {
            let _ = self.close(&cleanup).await;
        }
    }

    pub async fn close(&mut self, control: &Control) -> Result<()> {
        if self.session.is_none() {
            self.initialized = false;
            return Ok(());
        }
        if self.should_skip_teardown() {
            self.session = None;
            self.initialized = false;
            return Err(Fault::CircuitOpen);
        }
        let result = self
            .transport
            .request(
                &self.endpoint,
                Method::DELETE,
                self.headers(),
                None,
                1024,
                control,
            )
            .await;
        self.session = None;
        self.initialized = false;
        match result {
            Ok(r) if (200..300).contains(&r.status) || r.status == 404 || r.status == 405 => Ok(()),
            Ok(_) => Err(Fault::Transport),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod fault_injection_tests {
    use super::*;
    use std::{
        collections::VecDeque,
        sync::{
            atomic::{AtomicUsize, Ordering as AtomicOrdering},
            Mutex,
        },
        time::{Duration, Instant},
    };
    use tokio::sync::Notify;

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

    struct RecordingSleeper {
        clock: Arc<FakeClock>,
        delays: Mutex<Vec<Duration>>,
    }

    impl RecordingSleeper {
        fn new(clock: Arc<FakeClock>) -> Arc<Self> {
            Arc::new(Self {
                clock,
                delays: Mutex::new(Vec::new()),
            })
        }

        fn recorded(&self) -> Vec<Duration> {
            self.delays
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }
    }

    impl Sleeper for RecordingSleeper {
        fn sleep<'a>(&'a self, duration: Duration, control: &'a Control) -> FutureResult<'a, ()> {
            Box::pin(async move {
                control.check()?;
                self.delays
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(duration);
                self.clock.advance(duration);
                Ok(())
            })
        }
    }

    struct TripDuringSleepSleeper {
        breaker: Arc<CircuitBreaker>,
        key: EndpointKey,
    }

    impl Sleeper for TripDuringSleepSleeper {
        fn sleep<'a>(&'a self, _duration: Duration, control: &'a Control) -> FutureResult<'a, ()> {
            Box::pin(async move {
                control.check()?;
                for _ in 0..3 {
                    if let Ok(p) = self.breaker.try_acquire(self.key) {
                        let _ = p.record_failure();
                    }
                }
                Ok(())
            })
        }
    }

    enum InjectedAction {
        HttpStatus(u16),
        Fault(Fault),
        JsonRpcError,
        MalformedJson,
        OkResult(Value),
        PauseThenOk {
            entered: Arc<Notify>,
            release: Arc<Notify>,
            result: Value,
        },
    }

    struct FaultInjectingTransport {
        actions: Mutex<VecDeque<InjectedAction>>,
        calls: AtomicUsize,
        delete_calls: AtomicUsize,
    }

    impl FaultInjectingTransport {
        fn new(actions: Vec<InjectedAction>) -> Arc<Self> {
            Arc::new(Self {
                actions: Mutex::new(VecDeque::from(actions)),
                calls: AtomicUsize::new(0),
                delete_calls: AtomicUsize::new(0),
            })
        }

        fn push(&self, action: InjectedAction) {
            self.actions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push_back(action);
        }

        fn call_count(&self) -> usize {
            self.calls.load(AtomicOrdering::SeqCst)
        }

        fn delete_count(&self) -> usize {
            self.delete_calls.load(AtomicOrdering::SeqCst)
        }
    }

    fn json_response(status: u16, body: Value) -> Response {
        let mut headers = HeaderMap::new();
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        Response {
            status,
            headers,
            body: serde_json::to_vec(&body).unwrap_or_default(),
        }
    }

    impl McpTransport for FaultInjectingTransport {
        fn request<'a>(
            &'a self,
            _endpoint: &'a Endpoint,
            method: Method,
            _extra: HeaderMap,
            body: Option<Vec<u8>>,
            _max: usize,
            control: &'a Control,
        ) -> FutureResult<'a, Response> {
            Box::pin(async move {
                control.check()?;
                self.calls.fetch_add(1, AtomicOrdering::SeqCst);
                if method == Method::DELETE {
                    self.delete_calls.fetch_add(1, AtomicOrdering::SeqCst);
                    return Ok(Response {
                        status: 204,
                        headers: HeaderMap::new(),
                        body: Vec::new(),
                    });
                }
                let parsed: Value = body
                    .as_deref()
                    .and_then(|b| serde_json::from_slice(b).ok())
                    .unwrap_or(Value::Null);
                let rpc_method = parsed.get("method").and_then(Value::as_str).unwrap_or("");
                let id = parsed.get("id").cloned().unwrap_or(Value::Null);

                if rpc_method == "initialize" {
                    let mut resp = json_response(
                        200,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-06-18",
                                "capabilities": { "tools": {} }
                            }
                        }),
                    );
                    resp.headers.insert(
                        "mcp-session-id",
                        HeaderValue::from_static("synthetic-session"),
                    );
                    return Ok(resp);
                }
                if rpc_method == "notifications/initialized" {
                    return Ok(Response {
                        status: 202,
                        headers: HeaderMap::new(),
                        body: Vec::new(),
                    });
                }

                let action = self
                    .actions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pop_front();
                match action {
                    Some(InjectedAction::HttpStatus(code)) => Ok(Response {
                        status: code,
                        headers: HeaderMap::new(),
                        body: Vec::new(),
                    }),
                    Some(InjectedAction::Fault(f)) => Err(f),
                    Some(InjectedAction::JsonRpcError) => Ok(json_response(
                        200,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32602, "message": "invalid params" }
                        }),
                    )),
                    Some(InjectedAction::MalformedJson) => Ok(Response {
                        status: 200,
                        headers: HeaderMap::new(),
                        body: b"not-json".to_vec(),
                    }),
                    Some(InjectedAction::OkResult(result)) => Ok(json_response(
                        200,
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": result
                        }),
                    )),
                    Some(InjectedAction::PauseThenOk {
                        entered,
                        release,
                        result,
                    }) => {
                        entered.notify_one();
                        release.notified().await;
                        control.check()?;
                        Ok(json_response(
                            200,
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": result
                            }),
                        ))
                    }
                    None => Err(Fault::Unavailable),
                }
            })
        }
    }

    fn test_endpoint(raw: &str, bearer: Option<&str>) -> Result<Endpoint> {
        let parsed = url::Url::parse(raw).map_err(|_| Fault::Invalid)?;
        Endpoint::new(raw, &[parsed.origin().ascii_serialization()], bearer)
    }

    #[tokio::test]
    async fn off_by_default_performs_zero_breaker_tracking_and_zero_retries(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        if !circuit_breaker_enabled() {
            let default_session =
                Session::new(test_endpoint("https://mcp.example.com/off", None)?)?;
            assert!(default_session.circuit_breaker().is_none());
        }

        let control = Control::new(Duration::from_secs(5))?;
        let transport = FaultInjectingTransport::new(vec![
            InjectedAction::HttpStatus(503),
            InjectedAction::HttpStatus(503),
            InjectedAction::HttpStatus(503),
            InjectedAction::HttpStatus(503),
            InjectedAction::OkResult(json!({"ok": true})),
        ]);
        let mut session = Session::with_transport_and_breaker(
            test_endpoint("https://mcp.example.com/off", None)?,
            transport.clone(),
            None,
            None,
        );
        session.initialize(&control).await?;
        let after_init = transport.call_count();

        for _ in 0..4 {
            let err = session
                .call_with_safety(
                    "read_item",
                    json!({}),
                    CallSafety::ReadOnlyIdempotent,
                    &control,
                )
                .await
                .err()
                .ok_or("expected transport fault")?;
            assert_eq!(err, Fault::Transport);
        }
        assert_eq!(transport.call_count() - after_init, 4);

        let ok = session
            .call_with_safety(
                "read_item",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            )
            .await?;
        assert_eq!(ok, json!({"ok": true}));
        assert_eq!(transport.call_count() - after_init, 5);
        Ok(())
    }

    #[tokio::test]
    async fn handshake_200_never_resets_failure_counter_or_prematurely_closes_half_open(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock.clone(),
            707,
        ));
        let control = Control::new(Duration::from_secs(5))?;
        let transport = FaultInjectingTransport::new(vec![
            InjectedAction::HttpStatus(503),
            InjectedAction::HttpStatus(503),
            InjectedAction::HttpStatus(503),
            // HALF-OPEN probe: initialize succeeds (200), tools/call fails (503) -> must re-open for 60s!
            InjectedAction::HttpStatus(503),
            // Next HALF-OPEN probe: initialize succeeds (200), tools/call succeeds (200) -> CLOSED!
            InjectedAction::OkResult(json!({"recovered": true})),
        ]);
        let endpoint = test_endpoint("https://mcp.example.com/fresh-init", None)?;
        let key = EndpointKey::from_endpoint_for_tenant(&endpoint, Some("tenant-x"));
        let mut session = Session::with_transport_and_breaker(
            endpoint,
            transport.clone(),
            Some(breaker.clone()),
            None,
        );

        // Each call starts uninitialized (initialize + notifications/initialized return 2xx,
        // then tools/call returns 503, then disconnect clears initialized).
        for i in 0..3 {
            let err = session
                .execute_tool_call_detailed(
                    "op",
                    json!({}),
                    CallSafety::MutatingOrUnknown,
                    Some("tenant-x"),
                    &control,
                )
                .await
                .err()
                .ok_or("expected 503")?;
            assert_eq!(err.fault, Fault::Transport);
            assert_eq!(
                err.metadata.circuit_state,
                Some(if i < 2 {
                    CircuitState::Closed
                } else {
                    CircuitState::Open
                })
            );
            assert!(!err.metadata.retryable);
            session.disconnect().await;
        }
        assert_eq!(breaker.state_of(key), CircuitState::Open);
        // 3rd call tripped OPEN before disconnect -> 3rd disconnect skipped DELETE!
        assert_eq!(transport.delete_count(), 2);

        // Call 4 fails fast before initialize even runs.
        let calls_before_fast_fail = transport.call_count();
        let err4 = session
            .execute_tool_call_detailed(
                "op",
                json!({}),
                CallSafety::MutatingOrUnknown,
                Some("tenant-x"),
                &control,
            )
            .await
            .err()
            .ok_or("expected circuit open")?;
        assert_eq!(err4.fault, Fault::CircuitOpen);
        assert_eq!(transport.call_count(), calls_before_fast_fail);

        // Advance 30s -> HALF-OPEN. Initialize returns 200, tools/call returns 503.
        // Handshake must NOT close HALF-OPEN; probe failure must re-open for 60s!
        clock.advance(Duration::from_secs(30));
        let probe_err = session
            .execute_tool_call_detailed(
                "op",
                json!({}),
                CallSafety::MutatingOrUnknown,
                Some("tenant-x"),
                &control,
            )
            .await
            .err()
            .ok_or("expected probe 503")?;
        assert_eq!(probe_err.fault, Fault::Transport);
        assert_eq!(breaker.state_of(key), CircuitState::Open);
        session.disconnect().await;

        clock.advance(Duration::from_secs(59));
        let still_open = session
            .execute_tool_call_detailed(
                "op",
                json!({}),
                CallSafety::MutatingOrUnknown,
                Some("tenant-x"),
                &control,
            )
            .await
            .err()
            .ok_or("expected still open at 59s")?;
        assert_eq!(still_open.fault, Fault::CircuitOpen);
        assert_eq!(still_open.metadata.retry_after_ms, Some(1_000));

        // Advance 1s (60s total) -> HALF-OPEN probe succeeds end-to-end -> CLOSED!
        clock.advance(Duration::from_secs(1));
        let ok = session
            .execute_tool_call_detailed(
                "op",
                json!({}),
                CallSafety::MutatingOrUnknown,
                Some("tenant-x"),
                &control,
            )
            .await?;
        assert_eq!(ok, json!({"recovered": true}));
        assert_eq!(breaker.state_of(key), CircuitState::Closed);
        Ok(())
    }

    #[tokio::test]
    async fn read_only_single_jittered_retry_recovers_from_transient_503_and_reset(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let sleeper = RecordingSleeper::new(clock.clone());
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock.clone(),
            101,
        ));
        let control = Control::new(Duration::from_secs(5))?;
        let transport = FaultInjectingTransport::new(vec![
            InjectedAction::HttpStatus(503),
            InjectedAction::OkResult(json!({"recovered": "503"})),
            InjectedAction::Fault(Fault::Transport),
            InjectedAction::OkResult(json!({"recovered": "reset"})),
            InjectedAction::HttpStatus(503),
            InjectedAction::HttpStatus(503),
        ]);
        let endpoint = test_endpoint("https://mcp.example.com/read-retry", None)?;
        let key = EndpointKey::from_endpoint(&endpoint);
        let mut session = Session::with_transport_and_breaker(
            endpoint,
            transport.clone(),
            Some(breaker.clone()),
            Some(sleeper.clone()),
        );
        session.initialize(&control).await?;
        let after_init = transport.call_count();

        let r1 = session
            .call_detailed(
                "read_doc",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            )
            .await?;
        assert_eq!(r1, json!({"recovered": "503"}));
        assert!(session.last_fault().is_none());
        assert_eq!(breaker.state_of(key), CircuitState::Closed);

        let r2 = session
            .call_detailed(
                "read_doc",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            )
            .await?;
        assert_eq!(r2, json!({"recovered": "reset"}));
        assert_eq!(breaker.state_of(key), CircuitState::Closed);

        let err = session
            .call_detailed(
                "read_doc",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            )
            .await
            .err()
            .ok_or("expected 503 failure")?;
        assert_eq!(err.fault, Fault::Transport);
        assert_eq!(err.metadata.persistence, FaultPersistence::Transient);
        assert_eq!(err.metadata.http_status, Some(503));
        assert!(err.metadata.retryable);
        assert_eq!(transport.call_count() - after_init, 6);

        let delays = sleeper.recorded();
        assert_eq!(delays.len(), 3);
        for d in delays {
            assert!(d >= RETRY_JITTER_MIN && d <= RETRY_JITTER_MAX);
        }
        Ok(())
    }

    #[tokio::test]
    async fn retry_aborts_after_sleep_if_circuit_tripped_concurrently(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock,
            808,
        ));
        let endpoint = test_endpoint("https://mcp.example.com/retry-recheck", None)?;
        let key = EndpointKey::from_endpoint(&endpoint);
        let sleeper = Arc::new(TripDuringSleepSleeper {
            breaker: breaker.clone(),
            key,
        });
        let control = Control::new(Duration::from_secs(5))?;
        let transport = FaultInjectingTransport::new(vec![
            InjectedAction::HttpStatus(503),
            InjectedAction::OkResult(json!({"should_not_be_called": true})),
        ]);
        let mut session = Session::with_transport_and_breaker(
            endpoint,
            transport.clone(),
            Some(breaker),
            Some(sleeper),
        );
        session.initialize(&control).await?;
        let after_init = transport.call_count();

        let err = session
            .call_detailed(
                "read_doc",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            )
            .await
            .err()
            .ok_or("expected circuit open after sleep re-check")?;
        assert_eq!(err.fault, Fault::CircuitOpen);
        assert_eq!(err.metadata.persistence, FaultPersistence::CircuitOpen);
        assert!(!err.metadata.retryable);
        // Attempt 0 hit transport once; attempt 1 was aborted by post-sleep breaker re-check!
        assert_eq!(transport.call_count() - after_init, 1);
        Ok(())
    }

    #[tokio::test]
    async fn mutating_and_default_calls_never_auto_retry(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let sleeper = RecordingSleeper::new(clock.clone());
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock,
            202,
        ));
        let control = Control::new(Duration::from_secs(5))?;
        let transport = FaultInjectingTransport::new(vec![
            InjectedAction::HttpStatus(503),
            InjectedAction::Fault(Fault::Transport),
        ]);
        let mut session = Session::with_transport_and_breaker(
            test_endpoint("https://mcp.example.com/write-no-retry", None)?,
            transport.clone(),
            Some(breaker),
            Some(sleeper.clone()),
        );
        session.initialize(&control).await?;
        let after_init = transport.call_count();

        let err1 = session.call("mutate", json!({}), &control).await;
        assert_eq!(err1, Err(Fault::Transport));
        let meta1 = session.last_fault().ok_or("missing fault metadata")?;
        assert_eq!(meta1.persistence, FaultPersistence::Transient);
        assert!(!meta1.retryable);
        assert_eq!(meta1.http_status, Some(503));

        let err2 = session
            .call_detailed("mutate", json!({}), CallSafety::MutatingOrUnknown, &control)
            .await
            .err()
            .ok_or("expected transport fault")?;
        assert_eq!(err2.fault, Fault::Transport);
        assert!(!err2.metadata.retryable);

        assert_eq!(transport.call_count() - after_init, 2);
        assert!(sleeper.recorded().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn permanent_timeout_trips_after_three_faults_and_fails_fast_without_leaking_secrets(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let sleeper = RecordingSleeper::new(clock.clone());
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock,
            303,
        ));
        let control = Control::new(Duration::from_secs(5))?;
        let transport = FaultInjectingTransport::new(vec![
            InjectedAction::Fault(Fault::Deadline),
            InjectedAction::Fault(Fault::Deadline),
            InjectedAction::Fault(Fault::Deadline),
            InjectedAction::OkResult(json!({"should_not_run": true})),
        ]);
        let secret_url = "https://mcp.example.com/tools?api_key=qa-super-secret-value";
        let endpoint = test_endpoint(secret_url, Some("qa-bearer-secret"))?;
        let key = EndpointKey::from_endpoint(&endpoint);
        let mut session = Session::with_transport_and_breaker(
            endpoint,
            transport.clone(),
            Some(breaker.clone()),
            Some(sleeper),
        );
        session.initialize(&control).await?;
        let after_init = transport.call_count();

        for i in 0..3 {
            let err = session
                .call_detailed(
                    "slow_op",
                    json!({}),
                    CallSafety::ReadOnlyIdempotent,
                    &control,
                )
                .await
                .err()
                .ok_or("expected deadline")?;
            assert_eq!(err.fault, Fault::Deadline);
            assert_eq!(err.metadata.persistence, FaultPersistence::Transient);
            assert!(!err.metadata.retryable);
            assert_eq!(
                err.metadata.circuit_state,
                Some(if i < 2 {
                    CircuitState::Closed
                } else {
                    CircuitState::Open
                })
            );
        }
        assert_eq!(transport.call_count() - after_init, 3);
        assert_eq!(breaker.state_of(key), CircuitState::Open);

        let started = Instant::now();
        let err4 = session
            .call_detailed(
                "slow_op",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            )
            .await
            .err()
            .ok_or("expected circuit open")?;
        assert!(started.elapsed() < Duration::from_millis(5));
        assert_eq!(transport.call_count() - after_init, 3);
        assert_eq!(err4.fault, Fault::CircuitOpen);
        assert_eq!(err4.metadata.persistence, FaultPersistence::CircuitOpen);
        assert!(!err4.metadata.retryable);
        assert_eq!(err4.metadata.reason, "endpoint_circuit_open");
        assert_eq!(err4.metadata.circuit_state, Some(CircuitState::Open));
        assert_eq!(err4.metadata.retry_after_ms, Some(30_000));

        let rendered = format!("{err4} {:?} {}", err4.metadata, err4.fault);
        assert!(!rendered.contains("mcp.example.com"));
        assert!(!rendered.contains("qa-super-secret-value"));
        assert!(!rendered.contains("qa-bearer-secret"));
        assert!(rendered.contains("circuit_open"));
        assert!(rendered.contains("\"retryable\":false"));
        Ok(())
    }

    #[tokio::test]
    async fn client_4xx_redirects_and_jsonrpc_schema_errors_do_not_trip_circuit(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock,
            404,
        ));
        let control = Control::new(Duration::from_secs(5))?;
        let transport = FaultInjectingTransport::new(vec![
            InjectedAction::HttpStatus(400),
            InjectedAction::HttpStatus(401),
            InjectedAction::HttpStatus(403),
            InjectedAction::HttpStatus(404),
            InjectedAction::HttpStatus(422),
            InjectedAction::HttpStatus(302),
            InjectedAction::JsonRpcError,
            InjectedAction::JsonRpcError,
            InjectedAction::MalformedJson,
            InjectedAction::MalformedJson,
            InjectedAction::OkResult(json!({"still_closed": true})),
        ]);
        let endpoint = test_endpoint("https://mcp.example.com/client-errors", None)?;
        let key = EndpointKey::from_endpoint(&endpoint);
        let mut session = Session::with_transport_and_breaker(
            endpoint,
            transport.clone(),
            Some(breaker.clone()),
            None,
        );
        session.initialize(&control).await?;

        for code in [400u16, 401, 403, 404, 422] {
            let err = session
                .call_detailed(
                    "bad_input",
                    json!({}),
                    CallSafety::ReadOnlyIdempotent,
                    &control,
                )
                .await
                .err()
                .ok_or("expected 4xx failure")?;
            assert_eq!(err.fault, Fault::Transport);
            assert_eq!(err.metadata.persistence, FaultPersistence::Permanent);
            assert!(!err.metadata.retryable);
            assert_eq!(err.metadata.reason, "client_4xx");
            assert_eq!(err.metadata.http_status, Some(code));
            assert_eq!(err.metadata.circuit_state, Some(CircuitState::Closed));
            assert_eq!(breaker.state_of(key), CircuitState::Closed);
        }

        let redir_err = session
            .call_detailed("redir", json!({}), CallSafety::ReadOnlyIdempotent, &control)
            .await
            .err()
            .ok_or("expected 302 failure")?;
        assert_eq!(redir_err.metadata.reason, "unexpected_redirect");
        assert_eq!(redir_err.metadata.persistence, FaultPersistence::Permanent);
        assert_eq!(breaker.state_of(key), CircuitState::Closed);

        for _ in 0..4 {
            let err = session
                .call_detailed(
                    "bad_schema",
                    json!({}),
                    CallSafety::ReadOnlyIdempotent,
                    &control,
                )
                .await
                .err()
                .ok_or("expected protocol error")?;
            assert_eq!(err.metadata.persistence, FaultPersistence::Permanent);
            assert!(!err.metadata.retryable);
            assert_eq!(err.metadata.circuit_state, Some(CircuitState::Closed));
            assert_eq!(breaker.state_of(key), CircuitState::Closed);
        }

        let ok = session
            .call_detailed("good", json!({}), CallSafety::ReadOnlyIdempotent, &control)
            .await?;
        assert_eq!(ok, json!({"still_closed": true}));
        assert_eq!(breaker.state_of(key), CircuitState::Closed);
        Ok(())
    }

    #[tokio::test]
    async fn half_open_single_flight_cancellation_guard_backoff_and_recovery(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let sleeper = RecordingSleeper::new(clock.clone());
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock.clone(),
            505,
        ));
        let control = Control::new(Duration::from_secs(5))?;

        let transport = FaultInjectingTransport::new(vec![
            InjectedAction::HttpStatus(503),
            InjectedAction::HttpStatus(503),
            InjectedAction::HttpStatus(503),
        ]);
        let ep_a = test_endpoint(
            "https://mcp.example.com/shared?token=qa-tok-a",
            Some("qa-a"),
        )?;
        let ep_b = test_endpoint(
            "https://mcp.example.com:443/shared?token=qa-tok-b",
            Some("qa-b"),
        )?;
        let key = EndpointKey::from_endpoint_for_tenant(&ep_a, Some("same-tenant"));
        assert_eq!(
            key,
            EndpointKey::from_endpoint_for_tenant(&ep_b, Some("same-tenant"))
        );

        let mut session_a = Session::with_transport_and_breaker_for_tenant(
            ep_a,
            Some("same-tenant"),
            transport.clone(),
            Some(breaker.clone()),
            Some(sleeper.clone()),
        );
        let mut session_b = Session::with_transport_and_breaker_for_tenant(
            ep_b,
            Some("same-tenant"),
            transport.clone(),
            Some(breaker.clone()),
            Some(sleeper.clone()),
        );
        session_a.initialize(&control).await?;
        session_b.initialize(&control).await?;

        for _ in 0..3 {
            let _ = session_a.call("op", json!({}), &control).await;
        }
        assert_eq!(breaker.state_of(key), CircuitState::Open);

        clock.advance(Duration::from_secs(30));

        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        transport.push(InjectedAction::PauseThenOk {
            entered: entered.clone(),
            release: release.clone(),
            result: json!({"never_finished": true}),
        });

        let calls_before_probe = transport.call_count();
        {
            let probe_fut = session_a.call_detailed(
                "probe_a",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            );
            tokio::pin!(probe_fut);

            tokio::select! {
                _ = &mut probe_fut => return Err("probe_a should have paused".into()),
                _ = entered.notified() => {}
            }
            assert_eq!(transport.call_count(), calls_before_probe + 1);

            let busy = session_b
                .call_detailed(
                    "caller_b",
                    json!({}),
                    CallSafety::ReadOnlyIdempotent,
                    &control,
                )
                .await
                .err()
                .ok_or("expected half-open probe busy")?;
            assert_eq!(busy.fault, Fault::CircuitHalfOpenBusy);
            assert!(busy.fault.is_circuit_open());
            assert_eq!(busy.metadata.persistence, FaultPersistence::CircuitOpen);
            assert!(!busy.metadata.retryable);
            assert_eq!(busy.metadata.reason, "endpoint_half_open_probe_busy");
            assert!(busy
                .fault
                .to_string()
                .contains("endpoint_half_open_probe_busy"));
            assert_eq!(transport.call_count(), calls_before_probe + 1);
        }

        let calls_before_fail_probe = transport.call_count();
        transport.push(InjectedAction::HttpStatus(503));
        let probe_fail = session_b
            .call_detailed(
                "probe_b",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            )
            .await
            .err()
            .ok_or("expected 503 probe failure")?;
        assert_eq!(probe_fail.fault, Fault::Transport);
        assert!(!probe_fail.metadata.retryable);
        assert_eq!(probe_fail.metadata.circuit_state, Some(CircuitState::Open));
        assert_eq!(transport.call_count(), calls_before_fail_probe + 1);
        assert!(sleeper.recorded().is_empty());
        assert_eq!(breaker.state_of(key), CircuitState::Open);

        clock.advance(Duration::from_secs(59));
        let still_open = session_b
            .call_detailed(
                "probe_c",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            )
            .await
            .err()
            .ok_or("expected still open at 59s")?;
        assert_eq!(still_open.fault, Fault::CircuitOpen);
        assert_eq!(still_open.metadata.retry_after_ms, Some(1_000));

        clock.advance(Duration::from_secs(1));
        transport.push(InjectedAction::OkResult(json!({"healthy": true})));
        let recovered = session_b
            .call_detailed(
                "probe_ok",
                json!({}),
                CallSafety::ReadOnlyIdempotent,
                &control,
            )
            .await?;
        assert_eq!(recovered, json!({"healthy": true}));
        assert_eq!(breaker.state_of(key), CircuitState::Closed);
        assert!(session_b.last_fault().is_none());
        Ok(())
    }

    #[tokio::test]
    async fn list_tools_recovers_from_one_shot_503_via_read_only_retry(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let sleeper = RecordingSleeper::new(clock.clone());
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock,
            606,
        ));
        let control = Control::new(Duration::from_secs(5))?;
        let transport = FaultInjectingTransport::new(vec![
            InjectedAction::HttpStatus(503),
            InjectedAction::OkResult(json!({
                "tools": [
                    { "name": "read_status", "inputSchema": { "type": "object" } }
                ]
            })),
        ]);
        let mut session = Session::with_transport_and_breaker(
            test_endpoint("https://mcp.example.com/list", None)?,
            transport,
            Some(breaker),
            Some(sleeper.clone()),
        );
        let tools = session.list_tools(&control).await?;
        assert_eq!(tools.len(), 1);
        assert_eq!(sleeper.recorded().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn invalid_call_and_list_schema_errors_populate_circuit_state(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let clock = FakeClock::new();
        let breaker = Arc::new(CircuitBreaker::with_seed(
            CircuitBreakerConfig::default(),
            clock,
            909,
        ));
        let control = Control::new(Duration::from_secs(5))?;
        let transport = FaultInjectingTransport::new(vec![InjectedAction::OkResult(json!({
            "tools": "not-an-array"
        }))]);
        let mut session = Session::with_transport_and_breaker(
            test_endpoint("https://mcp.example.com/meta-state", None)?,
            transport,
            Some(breaker),
            None,
        );

        let invalid_err = session
            .call_detailed("x", json!({}), CallSafety::MutatingOrUnknown, &control)
            .await
            .err()
            .ok_or("expected uninitialized invalid")?;
        assert_eq!(invalid_err.fault, Fault::Invalid);
        assert_eq!(
            invalid_err.metadata.circuit_state,
            Some(CircuitState::Closed)
        );

        let list_err = session
            .list_tools_detailed(&control)
            .await
            .err()
            .ok_or("expected invalid tools schema")?;
        assert_eq!(list_err.fault, Fault::Protocol);
        assert_eq!(list_err.metadata.circuit_state, Some(CircuitState::Closed));
        Ok(())
    }
}
