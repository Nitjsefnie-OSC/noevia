//! The front's Code engine relay (core code-machine.cjs `createEngineRelay` / `startEngineRelayFromEnv`,
//! noevia#1853, #1876), behind the strict switch [`SWITCH`] (`NOEVIA_RUST_CODE_RELAY`): unset, empty or `0`
//! off, `1` on, anything else refuses startup (the value is never echoed).
//!
//! Off, nothing here runs: no listener, and a direct Code start whose Code role (or Smart, its fallback) is
//! on an inference machine is refused with code_routes.rs's 409 exactly as before.
//!
//! On, the front listens on `CODE_ENGINE_RELAY_PORT` at web's code-network address (crate
//! code-engine-relay `bind`, Node's rules: never every interface, a name that is not this machine's keeps
//! the relay off, a bind that fails turns it off; the front always starts). Both direct Code starts and
//! Planner tasks / Planner reviews run on an inference machine (noevia#3224): the Planner, reviewer, and
//! auditor talk to the machine directly through `FrontRoles` (`<machine>/v1`, no key, checked via
//! [`FrontMachines`]), while each coding-agent turn opens its own relay lease ([`turn_opener`] ->
//! [`State::open_for`]) and its harness is given the relay as its engine (the relay's URL, the lease's
//! `ncr_` token as its key, the machine's model). The sandbox never reaches the machine itself: the relay
//! forwards `POST /v1/chat/completions` (model forced, no key) and answers `GET /v1/models`, for a live
//! token only, and re-checks on every request that the account's Code role is still on the same machine
//! with the same model. Core, told the same switch, keeps its relay object but binds nothing (index.cjs
//! `listen: false`): one port, one owner.
//!
//! Each relay lease is scoped strictly to one Executor agent turn ([`turn_opener`], noevia#3258): it is
//! opened just before the sandbox agent starts (never during planning or while a human decides on a
//! Planner `approve_plan` or `review_change` card) and closed immediately when that turn ends on any path
//! (completion, failure, cancel, deny, timeout, or panic). Closing revokes the `ncr_` token and cuts every
//! request in flight.
//!
//! noevia#2122, behind the second strict switch [`LOCAL_SWITCH`] (needs [`SWITCH`], else every such start
//! is refused; off by default): a
//! start whose Code role is on THIS machine goes through the relay too ([`State::open_local`]). The
//! harness is given the relay and an `ncr_` token, never the engine's address or key; the relay adds the
//! key to the one completion route. It must be on before the engine is given a key: with it off, a start
//! that would hand the sandbox the engine's key is refused (code_routes.rs).
//!
//! What it reads of the machines is the front's own: the registry row (machine_service.rs), the account's
//! roles file, `ready` and `contextTokens` from engine-admission's machine_turn (chat-machines.cjs), and the
//! on-this-network client (model_stream::net: no redirect, no proxy, the address checked at connect time).
//!
//! Relayed `POST /v1/chat/completions` requests count as native machine turns through
//! [`crate::machine_service::Service::begin_native_turn`] (noevia#3222): a running measurement on
//! that machine is interrupted (`interrupted` / `chatTurn`) and no new measurement starts until the
//! relayed answer completes or is cut. Each lease also carries `code-engine-relay`'s time-limit
//! backstop ([`code_engine_relay::LEASE_TTL`], noevia#3223), and logs carry the job's real `taskId`
//! (noevia#3225).
//!
//! Named differences from Node (each a refusal, a log detail or a cleanup, never a different success):
//! - the relay's per-request re-check reads the roles of the account whose task opened the lease
//!   (noevia#2720 item 1; Node's `autoRoles()` read its request context), on the blocking pool.
use crate::App;
use code_engine_relay::{Forward, Machines, Opened, Ready, Refusal, Target, Upstream};
use engine_admission::machine_health::NetFetch;
use engine_admission::machine_turn::{self, ConnectWhy, MachineTurns};
use engine_admission::machines;
use js_json::{wtf16, JValue};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

/// The switch (read by the front and by core).
pub const SWITCH: &str = "NOEVIA_RUST_CODE_RELAY";
/// noevia#2122: this machine's engine through the relay too. Needs [`SWITCH`]; read by the front only.
pub const LOCAL_SWITCH: &str = "NOEVIA_RUST_CODE_RELAY_LOCAL";
/// The startup line, printed once when the switch is on.
pub const STARTUP_LOG: &str =
    "noevia-server: Rust owns the Code engine relay on CODE_ENGINE_RELAY_PORT (NOEVIA_RUST_CODE_RELAY=1)";
/// The second startup line, printed when [`LOCAL_SWITCH`] is on.
pub const LOCAL_STARTUP_LOG: &str = "noevia-server: Code on this machine's engine goes through the relay (NOEVIA_RUST_CODE_RELAY_LOCAL=1)";
/// How long one target read (the registry row and the roles file) may take before it counts as none.
pub const TARGET_DEADLINE: Duration = Duration::from_secs(5);
/// The role names a target was found for, kept for the relay's texts ("Code" / "Smart").
const ROLE_ENTRIES: usize = 64;

/// The strict reading of [`SWITCH`].
pub fn parse_switch(raw: Option<&str>) -> Result<bool, String> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{SWITCH} must be unset, 0 or 1")),
    }
}

/// The strict reading of [`LOCAL_SWITCH`]. On without [`SWITCH`] it still starts (a rollback of the relay
/// must not take web down): there is then no relay, and every Code start on this machine is refused.
pub fn parse_local_switch(raw: Option<&str>) -> Result<bool, String> {
    match raw {
        None | Some("") | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(_) => Err(format!("{LOCAL_SWITCH} must be unset, 0 or 1")),
    }
}

/// The machine's answer, its body read chunk by chunk.
pub struct MachineAnswer(reqwest::Response);

impl Upstream for MachineAnswer {
    fn status(&self) -> u16 {
        self.0.status().as_u16()
    }
    fn content_type(&self) -> Option<String> {
        self.0
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }
    /// The inference gate's own refusals only (it marks each one), and of those the ones it says to try
    /// again: `retry-after` is there exactly then. An engine's 503 is an answer like any other.
    fn not_now(&self) -> Option<code_engine_relay::NotNow> {
        if !matches!(self.status(), 409 | 429 | 503) {
            return None;
        }
        let text = |name: &str| self.0.headers().get(name)?.to_str().ok();
        let code = text("x-noevia-gate-refusal").filter(|c| {
            (1..=64).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })?;
        let wait: u64 = text("retry-after")?.trim().parse().ok()?;
        Some(code_engine_relay::NotNow {
            code: code.to_string(),
            wait: Duration::from_secs(wait.clamp(1, 60)),
        })
    }
    async fn next(&mut self) -> Option<Result<Vec<u8>, ()>> {
        match self.0.chunk().await {
            Ok(Some(b)) => Some(Ok(b.to_vec())),
            Ok(None) => None,
            Err(_) => Some(Err(())),
        }
    }
}

/// A forwarded request that never reached the machine, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsent(pub ConnectWhy);

/// What the relay needs of the machines, as chat-machines.cjs answers it.
pub struct FrontMachines {
    client: crate::egress::Client,
    /// For this machine's engine (the operator's own address, which may be any host): no proxy, no
    /// redirect, so the key goes to that address and nowhere else. `None`: it could not be built.
    local: Option<crate::egress::Client>,
    turns: MachineTurns<NetFetch>,
    /// target key -> the role it was found for.
    roles: Mutex<HashMap<String, String>>,
    /// The front's machine service, used to count relayed Code requests as machine turns
    /// (noevia#3222, [`crate::machine_service::Service::begin_native_turn`]).
    service: Option<Arc<crate::machine_service::Service>>,
    /// The front's inference gate: a person's task goes to it in the person's lane (noevia#4659).
    gate: Option<Arc<crate::model_maint::gate::Gate>>,
}

impl FrontMachines {
    /// Over the on-this-network client.
    pub fn new() -> Result<FrontMachines, String> {
        Ok(FrontMachines::with(
            crate::egress::Client::this_network()?,
            NetFetch::new()?,
        ))
    }

    /// With given clients (tests reach a loopback machine).
    pub fn with(client: crate::egress::Client, fetch: NetFetch) -> FrontMachines {
        FrontMachines {
            client,
            local: crate::egress::Client::builder()
                .no_proxy()
                .no_redirects()
                .connect_timeout(LOCAL_CONNECT)
                .build()
                .ok(),
            turns: MachineTurns::new(fetch),
            roles: Mutex::new(HashMap::new()),
            service: None,
            gate: None,
        }
    }

    /// Attach the inference gate. Its user-lane headers go with the requests of a task a person started,
    /// to the gate's own origin and nowhere else (noevia#4659).
    pub fn with_gate(mut self, gate: Option<Arc<crate::model_maint::gate::Gate>>) -> Self {
        self.gate = gate;
        self
    }

    /// Attach the front's machine service so every relayed Code request is counted as a native
    /// machine turn until its streamed answer finishes or is cut (noevia#3222).
    pub fn with_machines(mut self, service: Arc<crate::machine_service::Service>) -> Self {
        self.service = Some(service);
        self
    }

    fn remember(&self, t: &Target, role: &str) {
        let Some(key) = code_engine_relay::target_key(Some(t)) else {
            return;
        };
        let mut roles = self.roles.lock().unwrap_or_else(PoisonError::into_inner);
        if roles.len() >= ROLE_ENTRIES && !roles.contains_key(&key) {
            roles.clear();
        }
        roles.insert(key, role.to_string());
    }

    /// The relay's target as engine-admission's (the role it was found for, else Code).
    fn full(&self, t: &Target) -> machines::Target {
        let role = code_engine_relay::target_key(Some(t))
            .and_then(|k| {
                self.roles
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&k)
                    .cloned()
            })
            .unwrap_or_else(|| "code".into());
        machines::Target {
            role,
            machine_id: t.machine_id.clone(),
            machine_name: t.machine_name.clone(),
            port: port_of(&t.base_url),
            model: t.model.clone(),
            base_url: t.base_url.clone(),
        }
    }
}

/// What the role engine (the Planner, its review) needs of a Code machine, over the same machines client
/// as the relay (noevia#3224). Node's role engine called the machine through `chatMachines` too:
/// readiness and served model first, then the chat completion, `connectError`'s text on a socket failure.
impl FrontMachines {
    /// `chatMachines.ready(target)` for a target object (`ok`, `code`, `error`); `None` when it is not one.
    pub async fn role_ready(
        &self,
        target: &JValue,
    ) -> Option<(bool, Option<String>, Option<String>)> {
        let (t, role) = relay_target(target)?;
        self.remember(&t, &role);
        Some(match self.turns.ready(&self.full(&t)).await {
            machine_turn::Ready::Ok => (true, None, None),
            machine_turn::Ready::Refused { code, error, .. } => {
                (false, Some(code.to_string()), Some(error))
            }
        })
    }

    /// `chatMachines.fetch(url, init)`: no redirect, no proxy, the address checked at connect time, no key.
    /// The error's detail names why (see [`ROLE_WHY`]) so `role_connect_text` can word it.
    pub async fn role_send(
        &self,
        post: bool,
        url: &str,
        headers: &[(String, String)],
        body: Option<String>,
        timeout_ms: Option<u64>,
    ) -> Result<reqwest::Response, &'static str> {
        if !model_stream::net::url_allowed(url) {
            return Err(ROLE_WHY[0]);
        }
        let mut b = if post {
            self.client.post(url)
        } else {
            self.client.get(url)
        };
        for (k, v) in headers {
            // A machine is never sent a key (Node's machine endpoint has `apiKey: null`).
            if !k.eq_ignore_ascii_case("authorization") {
                b = b.header(k.as_str(), v.as_str());
            }
        }
        if let Some(body) = body {
            b = b.body(body);
        }
        if let Some(ms) = timeout_ms {
            b = b.timeout(Duration::from_millis(ms));
        }
        let sent = b.send().await.map_err(|e| {
            if model_stream::net::refused_in_chain(&e) {
                ROLE_WHY[0]
            } else if e.is_redirect() {
                ROLE_WHY[1]
            } else if e.is_timeout() {
                ROLE_WHY[2]
            } else {
                ROLE_WHY[3]
            }
        })?;
        if sent.status().is_redirection() {
            return Err(ROLE_WHY[1]);
        }
        Ok(sent)
    }

    /// `chatMachines.connectError(target, err)` for a failure `role_send` reported.
    pub fn role_connect_text(&self, target: &JValue, detail: &str) -> Option<String> {
        let (t, role) = relay_target(target)?;
        self.remember(&t, &role);
        let why = match detail {
            d if d == ROLE_WHY[0] => ConnectWhy::NotOnThisNetwork,
            d if d == ROLE_WHY[1] => ConnectWhy::Redirect,
            d if d == ROLE_WHY[2] => ConnectWhy::Timeout,
            _ => ConnectWhy::Other,
        };
        Some(machine_turn::connect_error(&self.full(&t), why))
    }
}

/// How long a connection to this machine's engine may take.
const LOCAL_CONNECT: Duration = Duration::from_secs(10);

/// The details `role_send` fails with: not on this network, a redirect, no answer in time, anything else.
pub const ROLE_WHY: [&str; 4] = ["not_on_network", "redirect", "timeout", "other"];

fn port_of(base: &str) -> u32 {
    reqwest::Url::parse(base)
        .ok()
        .and_then(|u| u.port_or_known_default())
        .map_or(0, u32::from)
}

impl Machines for FrontMachines {
    type Upstream = MachineAnswer;
    type Error = Unsent;

    async fn ready(&self, target: &Target) -> Ready {
        match self.turns.ready(&self.full(target)).await {
            machine_turn::Ready::Ok => Ready::ok(),
            machine_turn::Ready::Refused { code, error, .. } => Ready {
                ok: false,
                code: Some(code.to_string()),
                error: Some(error),
            },
        }
    }

    async fn context_tokens(&self, target: &Target) -> Option<f64> {
        Some(f64::from(
            self.turns.context_tokens(&self.full(target)).await,
        ))
    }

    async fn begin_turn(&self, machine_id: &str) -> Result<Option<Box<dyn FnOnce() + Send>>, ()> {
        let Some(service) = &self.service else {
            return Ok(None);
        };
        let turn = service
            .begin_native_turn(machine_id)
            .await
            .map_err(|_| ())?;
        Ok(Some(Box::new(move || drop(turn))))
    }

    async fn fetch(&self, request: Forward) -> Result<MachineAnswer, Unsent> {
        let client = match &request.local {
            // A machine: on this network only, and never a key.
            None => {
                if !model_stream::net::url_allowed(&request.url) {
                    return Err(Unsent(ConnectWhy::NotOnThisNetwork));
                }
                &self.client
            }
            Some(_) => self.local.as_ref().ok_or(Unsent(ConnectWhy::Other))?,
        };
        let mut post = client
            .post(&request.url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, request.accept);
        if let Some(key) = request.local.as_ref().and_then(|l| l.key.as_ref()) {
            let value = crate::bearer::bearer(key.expose()).ok_or(Unsent(ConnectWhy::Other))?;
            post = post.header(reqwest::header::AUTHORIZATION, value);
        }
        if request.local.as_ref().is_some_and(|l| l.person) {
            // Without them the gate takes the task for an unknown automatic caller, and those it never lets
            // wait: 409 while anybody else is being answered. A new ticket each time, also on a second try.
            let gate = self.gate.as_deref();
            for (name, value) in
                crate::chat_classify_native::local_gate_user_headers(gate, &request.url)
            {
                post = post.header(name, value);
            }
        }
        let sent = post.body(request.body).send().await.map_err(|e| {
            Unsent(if model_stream::net::refused_in_chain(&e) {
                ConnectWhy::NotOnThisNetwork
            } else if e.is_redirect() {
                ConnectWhy::Redirect
            } else if e.is_timeout() {
                ConnectWhy::Timeout
            } else {
                ConnectWhy::Other
            })
        })?;
        if sent.status().is_redirection() {
            // `redirect: 'error'`: a redirect is a failed fetch, never followed.
            return Err(Unsent(ConnectWhy::Redirect));
        }
        Ok(MachineAnswer(sent))
    }

    fn connect_error(&self, target: &Target, error: Option<&Unsent>) -> String {
        let why = error.map_or(ConnectWhy::Timeout, |e| e.0);
        machine_turn::connect_error(&self.full(target), why)
    }
}

/// The front's relay.
pub type FrontRelay = code_engine_relay::Relay<FrontMachines>;

/// An account's Code machine now, with the role it was found for (blocking: run on the blocking pool).
pub type TargetReader = Arc<dyn Fn(&str) -> Option<(Target, String)> + Send + Sync>;

/// The relay and its machine client, once the switch is on.
pub struct State {
    pub relay: Arc<FrontRelay>,
    pub machines: Arc<FrontMachines>,
}

/// A machine target (core's chat-machines `target(role)` object) as the relay reads it, with its role.
pub fn relay_target(t: &JValue) -> Option<(Target, String)> {
    let text = |v: &JValue| v.as_str().map(str::to_string);
    let machine = t.get("machine");
    let machine_id = text(machine.get("id"))?;
    let machine_name = text(machine.get("name"))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| machine_id.clone());
    let base_url = text(t.get("baseUrl"))?;
    let model = text(t.get("model"))?;
    let role = text(t.get("role")).unwrap_or_else(|| "code".into());
    Some((
        Target {
            machine_id,
            machine_name,
            base_url,
            model,
        },
        role,
    ))
}

fn log_relay(entry: &JValue) {
    println!(
        "[code-relay] {}",
        wtf16::stringify(entry).unwrap_or_default()
    );
}

/// The relay over `target` (an account's Code machine now; blocking: it is called on the blocking pool).
pub fn relay_over(
    machines: Arc<FrontMachines>,
    target: TargetReader,
    url: Option<String>,
) -> State {
    relay_over_with_log(machines, target, url, Arc::new(|e| log_relay(&e)))
}

/// [`relay_over`] with an explicit log sink (used by tests to inspect emitted relay log entries).
pub fn relay_over_with_log(
    machines: Arc<FrontMachines>,
    target: TargetReader,
    url: Option<String>,
    log: code_engine_relay::LogFn,
) -> State {
    let m = Arc::clone(&machines);
    let target: code_engine_relay::TargetFn = Arc::new(move |owner: &str| {
        let (t, role) = target(owner)?;
        m.remember(&t, &role);
        Some(t)
    });
    let mut o = code_engine_relay::Options::new(Arc::clone(&machines), target, url);
    o.log = log;
    State {
        relay: Arc::new(code_engine_relay::Relay::new(o)),
        machines,
    }
}

/// The front's target reader: the registry row and `owner`'s roles file, read through the runtime
/// `rt` (it runs on the blocking pool), bounded by [`TARGET_DEADLINE`]; anything that does not read is
/// "this machine" (the relay then refuses).
pub fn front_target(app: Weak<App>, rt: tokio::runtime::Handle) -> TargetReader {
    Arc::new(move |owner: &str| {
        let app = app.upgrade()?;
        let owner = owner.to_string();
        let found = rt.block_on(async move {
            tokio::time::timeout(
                TARGET_DEADLINE,
                crate::code_facts::machine_target(&app, &owner),
            )
            .await
            .ok()
            .flatten()
        })?;
        relay_target(&found)
    })
}

impl State {
    /// Open the relay for one turn of `owner`'s task (`task_id`: the job's id logged as `taskId`).
    pub async fn open(
        &self,
        owner: &str,
        task_id: &str,
        model: Option<&str>,
    ) -> Result<Opened, Refusal> {
        self.relay.open_for(owner, task_id, model, None).await
    }

    /// Open the relay for one executor turn of `owner`'s task, optionally enforcing that the
    /// account's Code role still points at `expect` (the machine target key pinned by the Planner).
    pub async fn open_for(
        &self,
        owner: &str,
        task_id: &str,
        model: Option<&str>,
        expect: Option<Option<&str>>,
    ) -> Result<Opened, Refusal> {
        self.relay.open_for(owner, task_id, model, expect).await
    }

    /// noevia#3599 (R1): validate that a local relay lease could be opened without minting a token
    /// or starting the `LEASE_TTL` timer.
    pub fn check_local(
        &self,
        engine: Option<&str>,
        model: Option<&str>,
    ) -> Result<(String, String), Refusal> {
        self.relay.check_local(engine, model)
    }

    /// noevia#2122: open the relay for one start on this machine's engine, as the engine facts name
    /// it (`engine`, `model`, `api_key`, `context_tokens`); `person`: a person started the task.
    #[allow(clippy::too_many_arguments)]
    pub fn open_local(
        &self,
        owner: &str,
        label: &str,
        engine: Option<&str>,
        model: Option<&str>,
        api_key: Option<&str>,
        context_tokens: Option<f64>,
        person: bool,
    ) -> Result<Opened, Refusal> {
        self.relay
            .open_local(owner, label, engine, model, api_key, context_tokens, person)
    }
}

/// This machine's interface addresses (`os.networkInterfaces()`): the IPv4 addresses the kernel keeps as
/// local (`/proc/net/fib_trie`) and the IPv6 ones (`/proc/net/if_inet6`).
pub fn interface_addresses() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(trie) = std::fs::read_to_string("/proc/net/fib_trie") {
        out.extend(local_v4(&trie));
    }
    if let Ok(v6) = std::fs::read_to_string("/proc/net/if_inet6") {
        out.extend(local_v6(&v6));
    }
    out
}

/// The `/32 host LOCAL` entries of a fib_trie listing.
pub fn local_v4(trie: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut last: Option<&str> = None;
    for line in trie.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("|-- ") {
            last = Some(rest.trim());
        } else if t.contains("/32 host LOCAL") {
            if let Some(a) = last {
                if a.parse::<std::net::Ipv4Addr>().is_ok() && !out.iter().any(|x| x == a) {
                    out.push(a.to_string());
                }
            }
        }
    }
    out
}

/// The addresses of an if_inet6 listing (32 hex digits first on each line).
pub fn local_v6(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|l| {
            let hex = l.split_whitespace().next()?;
            if hex.len() != 32 {
                return None;
            }
            let mut bytes = [0u8; 16];
            for (i, b) in bytes.iter_mut().enumerate() {
                *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
            }
            Some(std::net::Ipv6Addr::from(bytes).to_string())
        })
        .collect()
}

async fn lookup(host: &str) -> Result<String, String> {
    let found = crate::egress::lookup_own_name(host)
        .await
        .map_err(|e| e.to_string())?;
    found
        .into_iter()
        .map(|a| a.to_string())
        .next()
        .ok_or_else(|| format!("getaddrinfo ENOTFOUND {host}"))
}

fn failed(error: impl Into<String>) -> JValue {
    JValue::obj([
        ("event", JValue::from("relay.bind_failed")),
        ("error", JValue::Str(error.into())),
    ])
}

/// Start the relay (switch on): read `CODE_ENGINE_RELAY_PORT/HOST/BIND` as Node reads them, pick the bind
/// address, bind and serve until the process ends. Never the reason the front does not start: anything
/// that goes wrong leaves the relay without a URL (Machine Code starts then refuse with `machineRelayOff`).
/// `None`: the machine client could not be built (a Machine Code start then keeps the old 409).
pub async fn start(
    target: TargetReader,
    get: &(impl Fn(&str) -> Option<String> + Sync),
    interfaces: impl FnOnce() -> Vec<String>,
) -> Option<Arc<State>> {
    let log: code_engine_relay::LogFn = Arc::new(|e| log_relay(&e));
    start_with(None, None, target, get, interfaces, log).await
}

/// [`start`] with an optional machine service for native turn accounting (noevia#3222), the inference
/// gate (noevia#4659) and a log sink.
pub async fn start_with(
    gate: Option<Arc<crate::model_maint::gate::Gate>>,
    service: Option<Arc<crate::machine_service::Service>>,
    target: TargetReader,
    get: &(impl Fn(&str) -> Option<String> + Sync),
    interfaces: impl FnOnce() -> Vec<String>,
    log: code_engine_relay::LogFn,
) -> Option<Arc<State>> {
    let machines = match FrontMachines::new() {
        Ok(m) => Arc::new(
            match service {
                Some(svc) => m.with_machines(svc),
                None => m,
            }
            .with_gate(gate),
        ),
        Err(e) => {
            log(failed(e));
            return None;
        }
    };
    Some(serve_with_log(machines, target, get, interfaces, log).await)
}

/// [`start`] over a given machine client (tests reach a loopback machine with a plain one).
pub async fn serve_with(
    machines: Arc<FrontMachines>,
    target: TargetReader,
    get: &(impl Fn(&str) -> Option<String> + Sync),
    interfaces: impl FnOnce() -> Vec<String>,
) -> Arc<State> {
    serve_with_log(
        machines,
        target,
        get,
        interfaces,
        Arc::new(|e| log_relay(&e)),
    )
    .await
}

/// [`serve_with`] with an explicit log sink (tests inspect emitted relay log entries).
pub async fn serve_with_log(
    machines: Arc<FrontMachines>,
    target: TargetReader,
    get: &(impl Fn(&str) -> Option<String> + Sync),
    interfaces: impl FnOnce() -> Vec<String>,
    log: code_engine_relay::LogFn,
) -> Arc<State> {
    let env = match code_engine_relay::bind::from_env(get) {
        Ok(env) => env,
        Err(reason) => {
            log(failed(reason));
            return Arc::new(relay_over_with_log(machines, target, None, log));
        }
    };
    let state = Arc::new(relay_over_with_log(
        machines,
        target,
        env.url.clone(),
        Arc::clone(&log),
    ));
    let Some(port) = env.port else {
        return state;
    };
    let looked = match &env.bind {
        code_engine_relay::bind::Bind::Lookup(h) => Some(lookup(h).await),
        code_engine_relay::bind::Bind::Explicit(_) => None,
    };
    let (address, fallback) = env
        .bind
        .address(|h| looked.unwrap_or(Err(format!("getaddrinfo ENOTFOUND {h}"))));
    if let Some(entry) = fallback {
        log(entry);
    }
    if let Some(reason) = code_engine_relay::bind::bind_problem(&address, &interfaces()) {
        state.relay.disable();
        log(code_engine_relay::bind::rejected(port, &address, reason));
        return state;
    }
    let bare = address.split('%').next().unwrap_or(&address).to_string();
    let listener = match tokio::net::TcpListener::bind((bare.as_str(), port)).await {
        Ok(l) => l,
        Err(e) => {
            state.relay.disable();
            log(JValue::obj([
                ("event", JValue::from("relay.bind_failed")),
                ("port", JValue::Num(f64::from(port))),
                ("error", JValue::Str(e.to_string())),
            ]));
            return state;
        }
    };
    log(JValue::obj([
        ("event", JValue::from("relay.listening")),
        ("bind", JValue::Str(address.clone())),
        ("port", JValue::Num(f64::from(port))),
    ]));
    tokio::spawn(code_engine_relay::listener::serve(
        listener,
        Arc::clone(&state.relay),
        code_engine_relay::bind::SERVER_LIMITS,
        std::future::pending::<()>(),
    ));
    state
}

/// At boot: with the switch on, print the startup line, start the relay over the front's target reader and
/// keep it on `app`. `false`: switch off, or no relay client (a Machine Code start then keeps the old 409).
pub async fn boot(
    app: &Arc<App>,
    get: &(impl Fn(&str) -> Option<String> + Sync),
    interfaces: impl FnOnce() -> Vec<String>,
) -> bool {
    boot_with_log(app, get, interfaces, Arc::new(|e| log_relay(&e))).await
}

/// [`boot`] with an explicit log sink (used by integration tests to verify emitted `taskId` logs).
pub async fn boot_with_log(
    app: &Arc<App>,
    get: &(impl Fn(&str) -> Option<String> + Sync),
    interfaces: impl FnOnce() -> Vec<String>,
    log: code_engine_relay::LogFn,
) -> bool {
    if !app.config.code_relay {
        return false;
    }
    println!("{STARTUP_LOG}");
    if app.config.code_relay_local {
        println!("{LOCAL_STARTUP_LOG}");
    }
    let target = front_target(Arc::downgrade(app), tokio::runtime::Handle::current());
    match start_with(
        app.config.maint.gate.clone(),
        Some(Arc::clone(&app.machines)),
        target,
        get,
        interfaces,
        log,
    )
    .await
    {
        Some(state) => app.code_relay.set(state).is_ok(),
        None => false,
    }
}

/// Guard that revokes the relay lease the instant the executor turn exits (even if a cancel hook
/// still holds another `Arc<Opened>` clone).
struct DropClose(Arc<Opened>);

impl Drop for DropClose {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Opener called inside [`RelayGate::enter`] (after the inner gate's lease is acquired) to mint a
/// fresh local relay lease (noevia#3599 R1/R2).
pub type LocalGateOpener = Arc<dyn Fn() -> Result<Opened, Refusal> + Send + Sync>;

enum GateSource {
    /// Pre-opened lease or refusal (single-use legacy constructor).
    Ready(Box<Mutex<Option<Result<Opened, Refusal>>>>),
    /// Lazy opener: mints strictly inside `enter()` after `inner.enter()` completes so queue wait
    /// never eats into `LEASE_TTL`, and permits repeated entries without "already used" failures.
    Lazy(LocalGateOpener),
}

/// noevia#2122 (noevia-rs#1039, ported for the monorepo's per-turn machine leases, noevia#3258): the start's
/// inference gate on THIS machine's engine: the front's own gate, plus a local relay lease minted when the
/// run enters the gate ([`RelayGate::lazy`], noevia#3599 R1/R2) or held from [`RelayGate::new`]. Only built
/// when NOEVIA_RUST_CODE_RELAY_LOCAL=1.
pub struct RelayGate {
    pub inner: Arc<dyn code_harness::service::Inference>,
    source: GateSource,
}

impl RelayGate {
    pub fn new(
        inner: Arc<dyn code_harness::service::Inference>,
        opened: Result<Opened, Refusal>,
    ) -> RelayGate {
        RelayGate {
            inner,
            source: GateSource::Ready(Box::new(Mutex::new(Some(opened)))),
        }
    }

    /// Build a lazy gate that mints a fresh local relay lease inside [`Self::enter`] after
    /// `inner.enter()` succeeds (noevia#3599 R1/R2).
    pub fn lazy(
        inner: Arc<dyn code_harness::service::Inference>,
        open: LocalGateOpener,
    ) -> RelayGate {
        RelayGate {
            inner,
            source: GateSource::Lazy(open),
        }
    }
}

/// The run's lease: the inner gate's lease and the local relay lease, given back together (dropping the
/// [`Opened`] revokes the relay token).
struct Held {
    inner: code_harness::executor::Lease,
    _opened: Opened,
}

impl code_harness::executor::Holding for Held {
    fn on_lost(&mut self, hook: Box<dyn FnOnce() + Send>) {
        self.inner.on_lost(hook);
    }
}

impl code_harness::service::Inference for RelayGate {
    fn enter(&self) -> Result<code_harness::executor::Lease, code_harness::executor::Fail> {
        let inner = self.inner.enter()?;
        match &self.source {
            GateSource::Ready(slot) => {
                let taken = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
                match taken {
                    Some(Ok(opened)) => Ok(Box::new(Held {
                        inner,
                        _opened: opened,
                    })),
                    Some(Err(r)) => Err(refused(&r)),
                    // Legacy pre-opened single-use gate.
                    None => Err(refused(&Refusal {
                        code: "machineRelayOff".into(),
                        message:
                            "The relay lease for this task has already been used. Start the task again."
                                .into(),
                    })),
                }
            }
            GateSource::Lazy(open) => {
                let opened = open().map_err(|r| refused(&r))?;
                Ok(Box::new(Held {
                    inner,
                    _opened: opened,
                }))
            }
        }
    }
    fn paused(&self) -> bool {
        self.inner.paused()
    }
}

/// The relay's refusal as the run's failure (Node: the run throws the relay's error; its message is
/// public, its code kept).
pub fn refused(r: &Refusal) -> code_harness::executor::Fail {
    code_harness::executor::Fail {
        status: Some(409),
        message: r.message.clone(),
        public_message: Some(r.message.clone()),
        result: JValue::obj([("code", JValue::Str(r.code.clone()))]),
    }
}

/// Build a per-turn engine opener over `relay` for `user`'s Code task (noevia#3258): each
/// executor turn opens its own lease right before the agent runs and revokes it immediately on
/// completion, error, cancel, deny, timeout, or panic. Never opens a lease while a human decides
/// on a Planner `approve_plan` or `review_change` card.
pub fn turn_opener(
    relay: Arc<State>,
    rt: tokio::runtime::Handle,
    user: String,
) -> code_harness::executor::TurnOpener {
    turn_opener_for(relay, rt, user, None)
}

/// [`turn_opener`] pinned to `pinned_machine` (the start's machine target key `id|baseUrl|model`,
/// noevia#3257): refuses any per-turn `machine` that differs from `pinned_machine` and passes the
/// pinned key as `expect` to `open_for` so role drift before the turn opens is also refused.
pub fn turn_opener_for(
    relay: Arc<State>,
    rt: tokio::runtime::Handle,
    user: String,
    pinned_machine: Option<String>,
) -> code_harness::executor::TurnOpener {
    let pinned_machine = pinned_machine.filter(|s| !s.is_empty());
    Arc::new(move |task_id, model, machine| {
        let turn_expect = machine.map(|m| {
            m.as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    relay_target(m).and_then(|(t, _)| code_engine_relay::target_key(Some(&t)))
                })
        });
        if let (Some(pinned), Some(got)) = (&pinned_machine, &turn_expect) {
            if got.as_deref() != Some(pinned.as_str()) {
                return Err(refused(&Refusal {
                    code: "model_mismatch".into(),
                    message: "The Code role moved to another machine or model during this task, and one task runs on one model. Start the task again.".into(),
                }));
            }
        }
        let expect = turn_expect.or_else(|| pinned_machine.clone().map(Some));
        let expect_ref = expect.as_ref().map(|o| o.as_deref());
        let opened = rt
            .block_on(relay.open_for(&user, task_id, model, expect_ref))
            .map_err(|r| refused(&r))?;
        let engine = code_harness::executor::Engine {
            base_url: Some(opened.base_url.clone()),
            api_key: Some(opened.token.clone()),
            model: Some(opened.model.clone()),
            context_tokens: opened.context_tokens,
        };
        let opened = Arc::new(opened);
        let revoke = Arc::clone(&opened);
        Ok(code_harness::executor::TurnEngine {
            engine,
            lease: Box::new(DropClose(opened)),
            close: Some(Arc::new(move || revoke.close())),
        })
    })
}

/// Build a per-turn engine opener over `relay` for a task on THIS machine's engine
/// (noevia#2122, noevia#3599 R1/R2): each executor turn mints a fresh local relay lease right
/// before the sandbox agent starts (never in `resolve()`, never during admission queue wait, and
/// never while a human decides on a Planner `approve_plan` or `review_change` card) and revokes it
/// immediately on completion, error, cancel, deny, timeout, or panic. `person`: a person started the task,
/// so its model requests wait in the person's lane of the inference gate (noevia#4659).
#[allow(clippy::too_many_arguments)]
pub fn local_turn_opener(
    relay: Arc<State>,
    rt: tokio::runtime::Handle,
    user: String,
    engine_url: String,
    pinned_model: String,
    api_key: Option<String>,
    context_tokens: Option<f64>,
    person: bool,
) -> code_harness::executor::TurnOpener {
    Arc::new(move |task_id, model, machine| {
        if machine.is_some_and(JValue::truthy) {
            return Err(refused(&Refusal {
                code: "model_mismatch".into(),
                message: "The Code role moved to another machine during this task, and one task runs on one model. Start the task again.".into(),
            }));
        }
        if let Some(m) = model.filter(|m| !m.is_empty()) {
            if m != pinned_model {
                return Err(refused(&Refusal {
                    code: "model_mismatch".into(),
                    message: format!(
                        "This task names {m}, but the relay is pinned to {pinned_model}. One task runs on one model."
                    ),
                }));
            }
        }
        // `open_local` spawns the `LEASE_TTL` expiry timer on Tokio; `run_turn` runs on an OS thread.
        let _guard = rt.enter();
        let opened = relay
            .open_local(
                &user,
                task_id,
                Some(&engine_url),
                Some(&pinned_model),
                api_key.as_deref(),
                context_tokens,
                person,
            )
            .map_err(|r| refused(&r))?;
        let engine = code_harness::executor::Engine {
            base_url: Some(opened.base_url.clone()),
            api_key: Some(opened.token.clone()),
            model: Some(opened.model.clone()),
            context_tokens: opened.context_tokens,
        };
        let opened = Arc::new(opened);
        let revoke = Arc::clone(&opened);
        Ok(code_harness::executor::TurnEngine {
            engine,
            lease: Box::new(DropClose(opened)),
            close: Some(Arc::new(move || revoke.close())),
        })
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_strict_and_off_by_default() {
        for off in [None, Some(""), Some("0")] {
            assert_eq!(parse_switch(off), Ok(false), "{off:?}");
        }
        assert_eq!(parse_switch(Some("1")), Ok(true));
        for bad in ["true", "on", " 1", "1 ", "2", "01", "yes"] {
            // The variable is named, the value never echoed.
            assert_eq!(
                parse_switch(Some(bad)),
                Err(format!("{SWITCH} must be unset, 0 or 1")),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_local_switch_is_strict_and_off_by_default() {
        for off in [None, Some(""), Some("0")] {
            assert_eq!(parse_local_switch(off), Ok(false), "{off:?}");
        }
        assert_eq!(parse_local_switch(Some("1")), Ok(true));
        for bad in ["true", "on", " 1", "2", "yes"] {
            assert_eq!(
                parse_local_switch(Some(bad)),
                Err(format!("{LOCAL_SWITCH} must be unset, 0 or 1")),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_target_reads_core_s_shape() {
        let t = js_json::wtf16::parse(
            r#"{"role":"smart","machine":{"id":"qa-m","name":"QA box","address":"http://10.0.0.9"},"port":8080,"model":"qa-model","baseUrl":"http://10.0.0.9:8080"}"#,
        )
        .unwrap();
        let (t, role) = relay_target(&t).unwrap();
        assert_eq!(role, "smart");
        assert_eq!(t.machine_id, "qa-m");
        assert_eq!(t.machine_name, "QA box");
        assert_eq!(t.base_url, "http://10.0.0.9:8080");
        assert_eq!(t.model, "qa-model");
        let nameless = js_json::wtf16::parse(
            r#"{"machine":{"id":"qa-m"},"port":8080,"model":"m","baseUrl":"http://10.0.0.9:8080"}"#,
        )
        .unwrap();
        let (t, role) = relay_target(&nameless).unwrap();
        assert_eq!((t.machine_name.as_str(), role.as_str()), ("qa-m", "code"));
        assert!(relay_target(&JValue::Null).is_none());
        assert!(relay_target(
            &js_json::wtf16::parse(r#"{"machine":{"id":"x"},"model":"m"}"#).unwrap()
        )
        .is_none());
    }

    #[test]
    fn interface_listings_parse() {
        let trie = "Main:\n  +-- 0.0.0.0/0 3 0 5\n     |-- 172.18.0.5\n        /32 host LOCAL\n     |-- 172.18.255.255\n        /32 link BROADCAST\n     |-- 127.0.0.1\n        /32 host LOCAL\n     |-- 172.18.0.5\n        /32 host LOCAL\n";
        assert_eq!(local_v4(trie), vec!["172.18.0.5", "127.0.0.1"]);
        let v6 = "00000000000000000000000000000001 01 80 10 80       lo\nzz 02\n";
        assert_eq!(local_v6(v6), vec!["::1"]);
    }

    #[test]
    fn the_port_of_a_base_url() {
        assert_eq!(port_of("http://10.0.0.9:8080"), 8080);
        assert_eq!(port_of("http://10.0.0.9"), 80);
        assert_eq!(port_of("not a url"), 0);
    }

    /// #3258: `turn_opener` revokes the `ncr_` token immediately on cancel hook, normal drop, and
    /// panic unwind (crash), refusing subsequent requests with 401.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn turn_opener_revokes_ncr_token_on_cancel_drop_and_panic_unwind() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // Minimal synthetic inference machine on loopback.
        let m_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let m_port = m_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = m_listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(n) = c.read(&mut buf).await else {
                        return;
                    };
                    let head = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
                    let line = head.lines().next().unwrap_or("");
                    let body = if line.starts_with("GET /health ") {
                        r#"{"status":"ok"}"#
                    } else if line.starts_with("GET /v1/models ") {
                        r#"{"object":"list","data":[{"id":"qa-code"}]}"#
                    } else if line.starts_with("GET /props ") {
                        r#"{"default_generation_settings":{"n_ctx":32768}}"#
                    } else {
                        "{}"
                    };
                    let out = format!(
                        "HTTP/1.1 200 OK
content-type: application/json
content-length: {}
connection: close

{body}",
                        body.len()
                    );
                    let _ = c.write_all(out.as_bytes()).await;
                });
            }
        });

        let relay_port = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };
        let target_base = format!("http://127.0.0.1:{m_port}");
        let target: TargetReader = Arc::new(move |_owner: &str| {
            Some((
                Target {
                    machine_id: "qa-m".into(),
                    machine_name: "QA machine".into(),
                    base_url: target_base.clone(),
                    model: "qa-code".into(),
                },
                "code".into(),
            ))
        });
        let env = HashMap::from([
            ("CODE_ENGINE_RELAY_PORT", relay_port.to_string()),
            ("CODE_ENGINE_RELAY_BIND", "127.0.0.1".into()),
            ("CODE_ENGINE_RELAY_HOST", "localhost".into()),
        ]);
        let machines = Arc::new(FrontMachines::new().unwrap());
        let state = serve_with(machines, target, &|k| env.get(k).cloned(), || {
            vec!["127.0.0.1".into()]
        })
        .await;
        let opener = turn_opener(
            Arc::clone(&state),
            tokio::runtime::Handle::current(),
            "qa-u".into(),
        );
        let client = crate::egress::Client::new();

        // 1. Cancel hook revokes immediately even while the lease guard has not been dropped yet.
        let opened = tokio::task::spawn_blocking({
            let opener = Arc::clone(&opener);
            move || opener("task-cancel", None, None).unwrap()
        })
        .await
        .unwrap();
        let base = opened.engine.base_url.clone().unwrap();
        let token = opened.engine.api_key.clone().unwrap();
        assert_eq!(state.relay.active(), 1);
        let live = client
            .get(format!("{base}/models"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(live.status().as_u16(), 200);
        (opened.close.as_ref().unwrap())();
        assert_eq!(state.relay.active(), 0);
        let dead = client
            .get(format!("{base}/models"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(dead.status().as_u16(), 401);
        drop(opened);

        // 2. Panic unwind (crash) drops the lease guard and revokes the token.
        let (base, token) = tokio::task::spawn_blocking({
            let opener = Arc::clone(&opener);
            let client = client.clone();
            let rt = tokio::runtime::Handle::current();
            move || {
                let opened = opener("task-panic", None, None).unwrap();
                let base = opened.engine.base_url.clone().unwrap();
                let token = opened.engine.api_key.clone().unwrap();
                let status = rt
                    .block_on(
                        client
                            .get(format!("{base}/models"))
                            .bearer_auth(&token)
                            .send(),
                    )
                    .unwrap()
                    .status()
                    .as_u16();
                assert_eq!(status, 200);
                #[allow(clippy::panic)]
                let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let _guard = opened;
                    panic!("simulated executor crash");
                }));
                assert!(panicked.is_err());
                (base, token)
            }
        })
        .await
        .unwrap();
        assert_eq!(state.relay.active(), 0);
        let dead = client
            .get(format!("{base}/models"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(dead.status().as_u16(), 401);
    }

    /// #3222, #3225, #3257: relayed completions count as native machine turns on
    /// `machine_service::Service` (incremented while streaming, released on finish), relay log
    /// entries carry the real `taskId`, and `turn_opener_for` refuses mismatched per-turn machines.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relayed_completion_counts_machine_turn_logs_task_id_and_enforces_pinned_machine() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio::sync::Notify;

        let release_stream = Arc::new(Notify::new());
        let entered_chat = Arc::new(Notify::new());
        let m_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let m_port = m_listener.local_addr().unwrap().port();
        {
            let release_stream = Arc::clone(&release_stream);
            let entered_chat = Arc::clone(&entered_chat);
            tokio::spawn(async move {
                while let Ok((mut c, _)) = m_listener.accept().await {
                    let release_stream = Arc::clone(&release_stream);
                    let entered_chat = Arc::clone(&entered_chat);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let Ok(n) = c.read(&mut buf).await else {
                            return;
                        };
                        let head = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
                        let line = head.lines().next().unwrap_or("");
                        if line.starts_with("POST /v1/chat/completions ") {
                            entered_chat.notify_one();
                            let headers = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n";
                            let _ = c.write_all(headers.as_bytes()).await;
                            let first =
                                "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
                            let _ = c
                                .write_all(format!("{:x}\r\n{first}\r\n", first.len()).as_bytes())
                                .await;
                            release_stream.notified().await;
                            let _ = c.write_all(b"0\r\n\r\n").await;
                            return;
                        }
                        let body = if line.starts_with("GET /health ") {
                            r#"{"status":"ok"}"#
                        } else if line.starts_with("GET /v1/models ") {
                            r#"{"object":"list","data":[{"id":"qa-code"}]}"#
                        } else if line.starts_with("GET /props ") {
                            r#"{"default_generation_settings":{"n_ctx":32768}}"#
                        } else {
                            "{}"
                        };
                        let out = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = c.write_all(out.as_bytes()).await;
                    });
                }
            });
        }

        let relay_port = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            l.local_addr().unwrap().port()
        };
        let target_base = format!("http://127.0.0.1:{m_port}");
        let pinned_key = format!("qa-m|{target_base}|qa-code");
        let target: TargetReader = Arc::new({
            let target_base = target_base.clone();
            move |_owner: &str| {
                Some((
                    Target {
                        machine_id: "qa-m".into(),
                        machine_name: "QA machine".into(),
                        base_url: target_base.clone(),
                        model: "qa-code".into(),
                    },
                    "code".into(),
                ))
            }
        });
        let env = HashMap::from([
            ("CODE_ENGINE_RELAY_PORT", relay_port.to_string()),
            ("CODE_ENGINE_RELAY_BIND", "127.0.0.1".into()),
            ("CODE_ENGINE_RELAY_HOST", "localhost".into()),
        ]);
        let service = Arc::new(crate::machine_service::Service::default());
        let machines = Arc::new(
            FrontMachines::new()
                .unwrap()
                .with_machines(Arc::clone(&service)),
        );
        let logs: Arc<Mutex<Vec<String>>> = Arc::default();
        let log_sink: code_engine_relay::LogFn = {
            let logs = Arc::clone(&logs);
            Arc::new(move |e| {
                logs.lock()
                    .unwrap()
                    .push(wtf16::stringify(&e).unwrap_or_default());
            })
        };
        let state = serve_with_log(
            machines,
            target,
            &|k| env.get(k).cloned(),
            || vec!["127.0.0.1".into()],
            log_sink,
        )
        .await;

        let opener = turn_opener_for(
            Arc::clone(&state),
            tokio::runtime::Handle::current(),
            "qa-u".into(),
            Some(pinned_key.clone()),
        );

        // #3257: mismatched per-turn machine is refused with 409 model_mismatch before opening.
        let mismatch = tokio::task::spawn_blocking({
            let opener = Arc::clone(&opener);
            move || {
                let wrong = JValue::Str("other-m|http://10.0.0.9:8080|qa-code".into());
                opener("task-real-001", None, Some(&wrong))
            }
        })
        .await
        .unwrap();
        let err = mismatch.err().unwrap();
        assert_eq!(err.status, Some(409));
        assert_eq!(err.result.get("code").as_str(), Some("model_mismatch"));
        assert_eq!(state.relay.active(), 0);

        // Matching pinned machine opens a lease with real taskId "task-real-001".
        let opened = tokio::task::spawn_blocking({
            let opener = Arc::clone(&opener);
            let pinned_key = pinned_key.clone();
            move || {
                let good = JValue::Str(pinned_key);
                opener("task-real-001", None, Some(&good)).unwrap()
            }
        })
        .await
        .unwrap();
        let base = opened.engine.base_url.clone().unwrap();
        let token = opened.engine.api_key.clone().unwrap();

        // #3222: while a relayed completion streams, native_turns("qa-m") is 1; after it finishes, 0.
        assert_eq!(service.native_turns("qa-m"), 0);
        let client = crate::egress::Client::new();
        let resp_task = tokio::spawn(async move {
            let resp = client
                .post(format!("{base}/chat/completions"))
                .bearer_auth(&token)
                .header("content-type", "application/json")
                .body(r#"{"messages":[{"role":"user","content":"hi"}]}"#)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            resp.text().await.unwrap()
        });
        entered_chat.notified().await;
        assert_eq!(
            service.native_turns("qa-m"),
            1,
            "relayed Code completion must count as an active machine turn"
        );
        release_stream.notify_one();
        let body = resp_task.await.unwrap();
        assert!(body.contains("hi"), "{body}");
        // Wait briefly for stream drop to release the Slot / NativeTurn.
        for _ in 0..50 {
            if service.native_turns("qa-m") == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            service.native_turns("qa-m"),
            0,
            "machine turn must be released after relayed completion ends"
        );

        drop(opened);

        // #3225: relay logs carry the real taskId ("task-real-001"), never a project id.
        let recorded = logs.lock().unwrap().clone();
        assert!(
            recorded
                .iter()
                .any(|l| l.contains(r#""event":"relay.opened""#)
                    && l.contains(r#""taskId":"task-real-001""#)),
            "expected relay.opened with real taskId: {recorded:?}"
        );
        assert!(
            recorded
                .iter()
                .any(|l| l.contains(r#""event":"relay.closed""#)
                    && l.contains(r#""taskId":"task-real-001""#)),
            "expected relay.closed with real taskId: {recorded:?}"
        );
    }

    struct WaitGate {
        first_wait: Duration,
        waited: std::sync::atomic::AtomicBool,
    }

    impl code_harness::service::Inference for WaitGate {
        fn enter(&self) -> Result<code_harness::executor::Lease, code_harness::executor::Fail> {
            if !self.waited.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(self.first_wait);
            }
            struct Dummy;
            impl code_harness::executor::Holding for Dummy {
                fn on_lost(&mut self, _hook: Box<dyn FnOnce() + Send>) {}
            }
            Ok(Box::new(Dummy))
        }
        fn paused(&self) -> bool {
            false
        }
    }

    /// noevia#3599 (R1 + R2): `RelayGate::lazy` does not mint until after `inner.enter()` returns
    /// (so queue wait never eats into `LEASE_TTL`), and repeated `enter()` calls each mint a fresh
    /// lease instead of failing with "already used".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relay_gate_lazy_mints_after_inner_enter_and_supports_multiple_entries() {
        let mut o = code_engine_relay::Options::new(
            Arc::new(FrontMachines::with(
                crate::egress::Client::new(),
                NetFetch::new().unwrap(),
            )),
            Arc::new(|_: &str| None),
            Some("http://127.0.0.1:1/v1".into()),
        );
        let ttl = Duration::from_millis(400);
        o.lease_ttl = ttl;
        let relay = Arc::new(code_engine_relay::Relay::new(o));
        let opened_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let minted_at: Arc<Mutex<Vec<std::time::Instant>>> = Arc::default();
        let rt = tokio::runtime::Handle::current();
        let wait = Duration::from_millis(250);

        let gate = Arc::new(RelayGate::lazy(
            Arc::new(WaitGate {
                first_wait: wait,
                waited: std::sync::atomic::AtomicBool::new(false),
            }),
            {
                let relay = Arc::clone(&relay);
                let opened_count = Arc::clone(&opened_count);
                let minted_at = Arc::clone(&minted_at);
                let rt = rt.clone();
                Arc::new(move || {
                    let _guard = rt.enter();
                    minted_at.lock().unwrap().push(std::time::Instant::now());
                    let n = opened_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    relay.open_local(
                        "qa-u",
                        &format!("lazy-{n}"),
                        Some("http://127.0.0.1:9/v1"),
                        Some("qa-model"),
                        Some("qa-key"),
                        None,
                        false,
                    )
                })
            },
        ));

        // Before enter(), no lease exists and no TTL clock has started.
        assert_eq!(relay.active(), 0);
        assert_eq!(opened_count.load(std::sync::atomic::Ordering::SeqCst), 0);

        let before = std::time::Instant::now();
        let l1 = tokio::task::spawn_blocking({
            let gate = Arc::clone(&gate);
            move || code_harness::service::Inference::enter(&*gate).unwrap()
        })
        .await
        .unwrap();
        let first_mint = minted_at.lock().unwrap().first().copied().unwrap();
        assert!(
            first_mint.duration_since(before) >= Duration::from_millis(230),
            "lease must be minted only after inner.enter() wait completes"
        );
        assert_eq!(relay.active(), 1);
        assert_eq!(opened_count.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Past `before + ttl` (when a pre-wait lease would already be expired), the lazy lease
        // must still be alive because queue wait did not eat into LEASE_TTL.
        let past_prewait_deadline = before + ttl + Duration::from_millis(50);
        tokio::time::sleep_until(tokio::time::Instant::from_std(past_prewait_deadline)).await;
        assert_eq!(
            relay.active(),
            1,
            "lease must survive past before+ttl because TTL started after queue wait"
        );

        // Second entry succeeds with a fresh lease instead of "already used".
        let l2 = tokio::task::spawn_blocking({
            let gate = Arc::clone(&gate);
            move || code_harness::service::Inference::enter(&*gate).unwrap()
        })
        .await
        .unwrap();
        assert_eq!(relay.active(), 2);
        assert_eq!(opened_count.load(std::sync::atomic::Ordering::SeqCst), 2);

        drop(l1);
        assert_eq!(relay.active(), 1);
        drop(l2);
        assert_eq!(relay.active(), 0);
    }

    /// noevia#3599 (R1 + R2): `local_turn_opener` mints a fresh lease per turn (from an OS thread),
    /// rejects machine or model mismatch, revokes on drop, and respects `LEASE_TTL` expiry.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_turn_opener_mints_per_turn_and_rejects_mismatch() {
        let mut o = code_engine_relay::Options::new(
            Arc::new(FrontMachines::with(
                crate::egress::Client::new(),
                NetFetch::new().unwrap(),
            )),
            Arc::new(|_: &str| None),
            Some("http://127.0.0.1:1/v1".into()),
        );
        o.lease_ttl = Duration::from_millis(80);
        let state = Arc::new(State {
            relay: Arc::new(code_engine_relay::Relay::new(o)),
            machines: Arc::new(FrontMachines::with(
                crate::egress::Client::new(),
                NetFetch::new().unwrap(),
            )),
        });
        let opener = local_turn_opener(
            Arc::clone(&state),
            tokio::runtime::Handle::current(),
            "qa-u".into(),
            "http://127.0.0.1:9/v1".into(),
            "qa-model".into(),
            Some("qa-secret".into()),
            Some(8192.0),
            false,
        );
        assert_eq!(state.relay.active(), 0);

        // Model mismatch refused before opening any lease.
        let bad_model = tokio::task::spawn_blocking({
            let opener = Arc::clone(&opener);
            move || opener("t-local", Some("other-model"), None)
        })
        .await
        .unwrap();
        assert_eq!(
            bad_model.err().unwrap().result.get("code").as_str(),
            Some("model_mismatch")
        );
        assert_eq!(state.relay.active(), 0);

        // Truthy machine refused before opening any lease.
        let bad_machine = tokio::task::spawn_blocking({
            let opener = Arc::clone(&opener);
            move || {
                let m = JValue::obj([("machine", JValue::obj([("id", JValue::from("m1"))]))]);
                opener("t-local", Some("qa-model"), Some(&m))
            }
        })
        .await
        .unwrap();
        assert_eq!(
            bad_machine.err().unwrap().result.get("code").as_str(),
            Some("model_mismatch")
        );
        assert_eq!(state.relay.active(), 0);

        // Turn 1 opens and drops cleanly.
        let t1 = tokio::task::spawn_blocking({
            let opener = Arc::clone(&opener);
            move || opener("t-local", Some("qa-model"), None).unwrap()
        })
        .await
        .unwrap();
        assert_eq!(state.relay.active(), 1);
        assert!(t1.engine.api_key.as_deref().unwrap().starts_with("ncr_"));
        assert_ne!(t1.engine.api_key.as_deref(), Some("qa-secret"));
        drop(t1);
        assert_eq!(state.relay.active(), 0);

        // Turn 2 opens a fresh lease and expires after LEASE_TTL.
        let t2 = tokio::task::spawn_blocking({
            let opener = Arc::clone(&opener);
            move || opener("t-local", None, None).unwrap()
        })
        .await
        .unwrap();
        let tok2 = t2.engine.api_key.clone().unwrap();
        assert_eq!(state.relay.active(), 1);
        tokio::time::sleep(Duration::from_millis(140)).await;
        assert_eq!(state.relay.active(), 0);
        let reply = state
            .relay
            .handle(code_engine_relay::Request {
                method: "GET".into(),
                url: "/v1/models".into(),
                authorization: Some(format!("Bearer {tok2}")),
                accept: None,
                body: Vec::new(),
            })
            .await;
        assert!(matches!(
            reply,
            code_engine_relay::Reply::Json { status: 401, .. }
        ));
        drop(t2);
    }

    /// An engine that answers each request with `answer` and keeps its head.
    async fn engine(answer: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let heads = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = c.read(&mut buf).await.unwrap_or(0);
                heads
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).to_lowercase());
                let _ = c.write_all(answer.as_bytes()).await;
            }
        });
        (base, seen)
    }

    fn forward(base: &str, person: bool) -> Forward {
        Forward {
            url: format!("{base}/v1/chat/completions"),
            accept: "text/event-stream".into(),
            body: "{}".into(),
            local: Some(code_engine_relay::LocalEngine { key: None, person }),
        }
    }

    const DONE: &str = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}";

    /// noevia#4659: the user lane goes with a person's task to the gate's own origin, each time with a new
    /// ticket, and with nothing else.
    #[tokio::test]
    async fn the_person_s_lane_goes_only_with_a_person_s_task_and_only_to_the_gate() {
        let (base, seen) = engine(DONE).await;
        let (elsewhere, other) = engine(DONE).await;
        let gate = crate::model_maint::gate::Gate::new(&base, None)
            .unwrap()
            .with_lane_tokens(Some("qa-user-lane"), Some("qa-agent-lane"));
        let machines = FrontMachines::with(crate::egress::Client::new(), NetFetch::new().unwrap())
            .with_gate(Some(Arc::new(gate)));
        for f in [
            forward(&base, true),
            forward(&base, true),
            forward(&base, false),
            forward(&elsewhere, true),
        ] {
            assert_eq!(machines.fetch(f).await.unwrap().status(), 200);
        }
        let got = seen.lock().unwrap().clone();
        let ticket = |h: &str| {
            h.lines()
                .find_map(|l| l.strip_prefix("x-noevia-ticket: ").map(str::to_owned))
        };
        for head in &got[..2] {
            assert!(head.contains("x-noevia-class: user\r\n"), "{head}");
            assert!(head.contains("x-noevia-class-token: qa-user-lane\r\n"));
        }
        assert!(ticket(&got[0]).is_some() && ticket(&got[0]) != ticket(&got[1]));
        assert!(!got[2].contains("x-noevia-"), "{}", got[2]);
        let away = other.lock().unwrap()[0].clone();
        assert!(!away.contains("x-noevia-"), "{away}");
    }

    /// Only the gate's own "try again" is waited for: its mark and `retry-after`, both.
    #[tokio::test]
    async fn not_now_is_the_gate_s_own_retryable_refusal_and_nothing_else() {
        for (answer, want) in [
            ("HTTP/1.1 409 X\r\nx-noevia-gate-refusal: engine_busy\r\nretry-after: 2\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", Some(("engine_busy", 2))),
            ("HTTP/1.1 503 X\r\nx-noevia-gate-refusal: queue_timeout\r\nretry-after: 9999\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", Some(("queue_timeout", 60))),
            ("HTTP/1.1 409 X\r\nx-noevia-gate-refusal: lease_unknown\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", None),
            ("HTTP/1.1 503 X\r\nretry-after: 2\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", None),
            ("HTTP/1.1 500 X\r\nx-noevia-gate-refusal: engine_busy\r\nretry-after: 2\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", None),
            (DONE, None),
        ] {
            let (base, _) = engine(answer).await;
            let machines =
                FrontMachines::with(crate::egress::Client::new(), NetFetch::new().unwrap());
            let up = machines.fetch(forward(&base, true)).await.unwrap();
            let got = up.not_now().map(|n| (n.code, n.wait.as_secs()));
            assert_eq!(got, want.map(|(c, w)| (c.to_string(), w)), "{answer}");
        }
    }
}
