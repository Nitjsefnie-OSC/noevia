//! Environment, read with the same key names and meanings as core server/index.cjs:
//! UI_HOST (default 0.0.0.0), UI_PORT (default 8021), TRUST_PROXY (exactly "true" enables it),
//! NOEVIA_TRUSTED_PROXIES (see trusted_proxies.rs; a malformed value stops startup),
//! STAMP_VERSION (the /api/ready version fallback). New keys: NOEVIA_LEGACY_UPSTREAM (the Node
//! server, loopback http only) and NOEVIA_WEB_DIST (the built web client, default ./dist, which
//! is /app/dist in the web image, the directory Node serves). COWORK_CODE_NET_ADDR as in core
//! code-net-guard.cjs (see code_net.rs; a malformed value stops startup). UI_DATA_DIR and the auth
//! keys (PUBLIC_ORIGIN, ADDITIONAL_TRUSTED_ORIGINS, UI_AUTH_TOKEN, LEGACY_AUTH_COMPAT,
//! NOEVIA_FEATURE_NATIVE_CLIENT_AUTH) as core index.cjs reads them, for identity.rs.
//! Rust always owns sign-in and the account and the tables they write (M3; Node always refuses
//! those writes), and the front read routes (sbstndalton/noevia#1071): their old deployment
//! switch NOEVIA_RUST_AUTH is retired, so UI_DATA_DIR and a valid auth environment are startup
//! requirements, and a leftover NOEVIA_RUST_AUTH value only earns a warning. The same holds for
//! the M4 project routes, the conversation export and the project store: their switch
//! NOEVIA_RUST_PROJECTS is retired too (sbstndalton/noevia#1071).

use std::net::IpAddr;
use std::path::PathBuf;

/// Set by the web supervisor on a front it starts without Node (see [`Config::front_only`]).
pub const FRONT_ONLY: &str = "NOEVIA_FRONT_ONLY";
/// The `perChatModel` flag (see [`Config::per_chat_model`]); not one of the pinned 23-flag catalog,
/// so it has no admin toggle, only this operator switch.
pub const PER_CHAT_MODEL: &str = "NOEVIA_FEATURE_PER_CHAT_MODEL";
pub const AI_PROVIDERS: &str = "NOEVIA_FEATURE_AI_PROVIDERS";
pub const AI_SLOTS: &str = "NOEVIA_FEATURE_AI_SLOTS";
/// The `aiPane` flag (see [`Config::ai_pane`]): the single AI surface in the web client. Operator switch only, default off.
pub const AI_PANE: &str = "NOEVIA_FEATURE_AI_PANE";
/// The `memorySettings` flag (see [`Config::memory_settings`]): the Brain memory settings page in the web client. Operator switch only, default off.
pub const MEMORY_SETTINGS: &str = "NOEVIA_FEATURE_MEMORY_SETTINGS";
/// The `cliSignIn` flag (subscription sign-in slice 1, see [`Config::cli_sign_in`]): not one of the
/// pinned 23-flag catalog (that catalog and the front/core feature wire are fixed to noevia-core's
/// registry), so like `aiProviders` it is this operator switch only.
pub const CLI_SIGN_IN: &str = "NOEVIA_FEATURE_CLI_SIGN_IN";
/// Native workflows (see [`Config::native_workflows`]). An operator switch only, default off.
pub const NATIVE_WORKFLOWS: &str = "NOEVIA_FEATURE_NATIVE_WORKFLOWS";
/// The `cliTurns` flag (sign-in slice 3b, see [`Config::cli_turns`]): owner-started turns through the account's own
/// signed-in CLI. An operator switch only, default off; it needs `cliSignIn` too.
pub const CLI_TURNS: &str = "NOEVIA_FEATURE_CLI_TURNS";
/// Owner-explicit read-only Hermes Diary bridge (default OFF, held in release-kit).
pub const HERMES_DIARY_BRIDGE: &str = "NOEVIA_HERMES_DIARY_BRIDGE";
/// Private-LAN IP/CIDR allowlist required when `NOEVIA_HERMES_DIARY_BRIDGE=1`.
pub const HERMES_DIARY_ALLOWED_IPS: &str = "NOEVIA_HERMES_DIARY_ALLOWED_IPS";
/// Dedicated unpublished internal bind address for Hermes Diary bridge Surface B.
pub const HERMES_DIARY_BIND: &str = "NOEVIA_HERMES_DIARY_BIND";
/// Explicit opt-in (`^1$`) to allow loopback/Docker-bridge CIDRs or loopback bind.
pub const HERMES_DIARY_ALLOW_LOOPBACK: &str = "NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK";
/// Enables persistent owner grants when set to exact 1 (default OFF).
pub const DIARY_PERSISTENT_GRANT: &str = "NOEVIA_DIARY_PERSISTENT_GRANT";
/// Per-token Diary taint scope flag (default `account`; exact `token` opts in).
pub const DIARY_TAINT_SCOPE: &str = "NOEVIA_DIARY_TAINT_SCOPE";
/// Jobs without a caller while a token is tainted (default `proven`; `block` refuses them all).
pub const DIARY_BACKGROUND_JOBS: &str = "NOEVIA_DIARY_BACKGROUND_JOBS";
/// Optional Diary taint minimum clear cooldown in hours (`24..=168`, default `24`).
pub const DIARY_TAINT_MIN_CLEAR_HOURS: &str = "NOEVIA_DIARY_TAINT_MIN_CLEAR_HOURS";
/// The CLI runner's Unix socket (cli_provider_routes.rs); unset: the routes answer 503.
pub const CLI_RUNNER_SOCKET: &str = "NOEVIA_CLI_RUNNER_SOCKET";
/// The runner's capability key file (default: `cap.key` beside the socket).
pub const CLI_RUNNER_KEY_FILE: &str = "NOEVIA_CLI_RUNNER_KEY_FILE";
pub const PROVIDER_STATUS_INTERVAL_SECS: &str = "NOEVIA_PROVIDER_STATUS_INTERVAL_SECS";

/// sbstndalton/noevia#2953's switch for the project file text search (see `Config::project_text_search`).
pub const PROJECT_TEXT_SEARCH: &str = "NOEVIA_PROJECT_TEXT_SEARCH";

/// Agents S1's switch (agents-backend PLAN.md section 5; see `Config::agents_feed`). Held in the
/// release kit (deploy/release-kit/held-switches.txt) until its flip is reviewed and approved.
pub const AGENTS_FEED: &str = "NOEVIA_AGENTS_FEED";

/// Wave 4 Mechanic 1 zero-LLM rhythm tick scheduler switch (strict, off by default).
pub const RHYTHM_TICK_V1: &str = "NOEVIA_RHYTHM_TICK_V1";
pub const RHYTHM_TICK_WORKSPACE_ROOT: &str = "NOEVIA_RHYTHM_TICK_WORKSPACE_ROOT";
pub const RHYTHM_TICK_IMAGE: &str = "NOEVIA_RHYTHM_TICK_IMAGE";
pub const RHYTHM_TICK_USER: &str = "NOEVIA_RHYTHM_TICK_USER";
pub const RHYTHM_TICK_INTERVAL_SECS: &str = "NOEVIA_RHYTHM_TICK_INTERVAL_SECS";
pub const RHYTHM_TICK_TZ: &str = "NOEVIA_RHYTHM_TICK_TZ";
pub const RHYTHM_TICK_INSTANCE: &str = "NOEVIA_RHYTHM_TICK_INSTANCE";
pub const RHYTHM_TICK_EXECUTOR_SOCKET: &str = "NOEVIA_RHYTHM_TICK_EXECUTOR_SOCKET";
pub const RHYTHM_TICK_EXECUTOR_TOKEN_FILE: &str = "NOEVIA_RHYTHM_TICK_EXECUTOR_TOKEN_FILE";
/// Wave 4 Mechanic 2 Decide-Then-Speak gate switch (strict, off by default).
pub const DECIDE_SPEAK_V1: &str = "NOEVIA_DECIDE_SPEAK_V1";
/// Wave 4 Mechanic 3 Attention Budget & Waiting Room switch (strict, off by default).
pub const ATTENTION_WAITING_ROOM_V1: &str = "NOEVIA_ATTENTION_WAITING_ROOM_V1";
/// Wave 4 Mechanic 3 optional resident NPU decision brain hook (strict, off by default).
pub const NPU_ATTENTION_HOOK_V1: &str = "NOEVIA_NPU_ATTENTION_HOOK_V1";
/// Calibrated NPU web/tool gating policy (#4308) switch (strict, off by default).
pub const NPU_TOOL_GATE_V1: &str = autorouter::npu_tool_gate::NPU_TOOL_GATE_V1_ENV;
/// Local-only resident NPU `s1-router` base URL override (default loopback `http://127.0.0.1:18096`).
pub const NPU_S1_URL: &str = crate::npu_tool_gate::NPU_S1_URL_ENV;
/// Explicit private/loopback/CGNAT IP-CIDR allowlist for `NOEVIA_NPU_S1_URL` (default empty = loopback only).
pub const NPU_S1_ALLOWED_CIDRS: &str = crate::npu_tool_gate::NPU_S1_ALLOWED_CIDRS_ENV;
/// Wave 4 Mechanic 4 Competitive 3-Tier Memory, Liminal One-Liners & Locked-Core Identity switch
/// (strict, off by default).
pub const MEMORY_IDENTITY_V1: &str = "NOEVIA_MEMORY_IDENTITY_V1";

/// Validated admin-only server configuration for the background zero-LLM rhythm tick scheduler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RhythmTickSettings {
    pub runner: crate::agents_tick::TickRunnerConfig,
    pub user: String,
    pub tz: chrono_tz::Tz,
    pub interval: std::time::Duration,
}

/// PB29's switch: serve the new UI (v2) at `/` (see `Config::ui_v2_default`). Not held in the release
/// kit: the release flips it with the normal rollback-dry/flip procedure.
pub const UI_V2_DEFAULT: &str = "NOEVIA_UI_V2_DEFAULT";

#[derive(Debug, Clone)]
pub struct Config {
    pub approval_revocation: crate::approval_revocation::Revoker,
    /// NOEVIA_RUST_TURN_FENCE=1 (port-15 step B): the front routes `/v1/turn-fence/*` on the store
    /// listener (turn_fence_routes.rs). Strict: unset, empty or `0` off; `1` on; else no start.
    pub turn_fence: bool,
    /// NOEVIA_RUST_CODE_RELAY=1: the front owns the Code engine relay (code_relay.rs). Strict: unset, empty
    /// or `0` off; `1` on; else no start.
    pub code_relay: bool,
    /// NOEVIA_RUST_CODE_RELAY_LOCAL=1 (noevia#2122): Code on this machine's engine goes through the relay
    /// too. Strict as [`Config::code_relay`]; without that one, such a start is refused. Off by default.
    pub code_relay_local: bool,
    /// NOEVIA_RUST_CHAT_FENCE=1 (chat executor slice 2, step D): the native prepare takes its turn token from this
    /// front's own fence owner instead of Node's `turn-fence` op. Needs NOEVIA_RUST_TURN_FENCE=1 (without it this
    /// is inert). Strict: unset, empty or `0` off; `1` on; else no start.
    pub chat_fence: bool,
    /// NOEVIA_RUST_APPROVAL_REVOKE=1 (slice 2): a revoke also revokes the front's own turn fences in-process, and
    /// the acknowledgements Node used to give (`/internal/approvals/revoke`, the fence closed-push) count as given
    /// while Node is provably absent (node_presence.rs). Strict like the others.
    pub approval_revoke: bool,
    /// NOEVIA_RUST_TOOL_EXEC=<families> (chat executor slice 2, tool_runner.rs): the tool families a native turn
    /// runs in this process instead of through core's execute bridge. Strict: unset, empty or `0` none; a comma
    /// list of `drive`, `page-save`; else no start.
    pub tool_exec: crate::tool_runner::Families,
    /// NOEVIA_RUST_CHAT_GRANTS=1 (chat executor slice 3, chat_grants.rs): a native turn's chat-wide grants are
    /// checked, redeemed and revoked in this process. Strict like the others.
    pub chat_grants: bool,
    /// NOEVIA_RUST_EMBEDDING_OWNER=1 (slice 2, noevia#3259): beside a Node that is provably absent (and has
    /// stayed so) the embedding workers' ownership is the front's own, without Node's proof. Strict like the others.
    pub embedding_owner: bool,
    /// NOEVIA_RUST_NODE_PRESENCE_EAGER=1 (sbstndalton/noevia#3332): start the Node-absence sampler
    /// eagerly at server startup and include `Retry-After: 3` on pending-revocation 503 responses.
    /// Strict: unset, empty or `0` off; `1` on; else no start.
    pub node_presence_eager: bool,
    /// Roles whose explicitly picked model runs with thinking off (`NOEVIA_THINKING_OFF_ROLES`, comma-separated role
    /// names; default `fast`; empty: none). The Automatic Fast route already does this.
    pub thinking_off_roles: Vec<String>,
    /// The model library read (`GET /api/model-library`): the roots and the scan cache.
    pub model_library: crate::model_library::Handle,
    /// Brain v2 (`NOEVIA_MEMORY_V2`, strict, off by default): per-project brain folders and the memory policy gate.
    pub memory_v2: bool,
    /// Autorouter v2.1 shadow mode (`NOEVIA_AUTOROUTER_V2_SHADOW`, strict, off by default):
    /// fire-and-forget counts-only comparison beside v1 (skips Diary/journal and temporary chats).
    pub autorouter_v2_shadow: bool,
    /// Brain Handover + Mode 1<->2 + Bounded Mind harness (`NOEVIA_BRAIN_HANDOVER_V1`, strict, off by default):
    /// admin-only read-only `/api/brain/harness/{now,feed,mind,memories,who}` and atomic local handover store.
    pub brain_handover_v1: bool,
    /// Brain memory views (`NOEVIA_BRAIN_VIEWS_V1`, strict, off by default): administrator-only
    /// `GET /api/brain/views`, the account's own graph as the seven memory kinds with provenance.
    pub brain_views_v1: bool,
    /// NOEVIA_RUST_FRAMING_SUGGEST=1 (Node-off area A, sbstndalton/noevia#3518): POST
    /// /api/chat-framing/suggest makes the suggestion in this process (chat_framing_suggest_native.rs)
    /// instead of asking core's bridge. Strict: unset, empty or `0` off; `1` on; else no start.
    pub framing_suggest_native: bool,
    /// Whether Node's listener (`upstream`) is provably gone: see node_presence.rs.
    pub node_presence: std::sync::Arc<crate::node_presence::NodePresence>,
    /// Node's address and the store token, for the turn fences' closed-push.
    pub turn_fence_node: (String, Option<String>),
    pub host: String,
    pub port: u16,
    pub trust_proxy: bool,
    /// `NOEVIA_TRUSTED_PROXIES`: the proxies whose word on the visitor's address counts (see
    /// trusted_proxies.rs). Unset: the rightmost entry with TRUST_PROXY, as before.
    pub trusted_proxies: Option<server_account::proxies::TrustedProxies>,
    pub upstream: Upstream,
    /// `NOEVIA_FRONT_ONLY=1`: the web supervisor started this front without Node (its native mode,
    /// which ran `--ensure-secrets-key` and `--ensure-schema` first). The front then answers
    /// `/api/ready` from its own state (health.rs `ready_alone`) instead of asking Node. Unset, ""
    /// or "0" is off; any other value stops startup (the value is not echoed).
    pub front_only: bool,
    /// `NOEVIA_FEATURE_PER_CHAT_MODEL` (the `perChatModel` flag, default off): a chat may hold its own
    /// `routing` / `model` (see `chat_model.rs`). Off is today's behaviour, and the rollback switch.
    pub per_chat_model: bool,
    /// `NOEVIA_FEATURE_AI_PROVIDERS` (the `aiProviders` flag, default off): driver registry, driver/machine fields, and status poller.
    pub ai_providers: bool,
    /// `NOEVIA_FEATURE_AI_SLOTS` (the `aiSlots` flag, default off): whether chat routing consumes the
    /// 9-slot configuration. Parsed and published as `flags.aiSlots` only (9-slot PR1); needs
    /// `aiProviders`, which gates `/api/providers/slots*`.
    pub ai_slots: bool,
    /// `NOEVIA_FEATURE_AI_PANE` (the `aiPane` flag, default off): published as `flags.aiPane` only. The web client
    /// shows the single AI surface when `aiPane` and `aiProviders` are both on; the server publishes `aiPane && aiProviders` and only warns when `aiPane` is on without `aiProviders`.
    pub ai_pane: bool,
    /// `NOEVIA_FEATURE_MEMORY_SETTINGS` (the `memorySettings` flag, default off): published as `flags.memorySettings` only. The
    /// web client shows the Brain memory page when it is on; `/api/memory/settings` itself is always served (every switch in it is off by default).
    pub memory_settings: bool,
    /// `NOEVIA_GATEWAY` (default off): the inbound OpenAI-compatible `/v1/*` gateway (gateway.rs).
    pub gateway: bool,
    /// `NOEVIA_GATEWAY_RPM`: requests a minute per service token (gateway.rs).
    pub gateway_rpm: u32,
    /// `NOEVIA_GATEWAY_MAX_WAIT_S`: how long a gateway chat may wait for the model (queue, swap) before a 503.
    pub gateway_max_wait_s: u64,
    /// `NOEVIA_GATEWAY_KEEPALIVE_MS`: how often a streaming gateway chat sends a keep-alive comment while it waits.
    pub gateway_keepalive_ms: u64,
    /// `NOEVIA_GATEWAY_STREAMS`: requests one account may have running at once.
    pub gateway_streams: u32,
    /// `NOEVIA_GATEWAY_ACCOUNT_RPM`: chat requests a minute per account, across all its tokens.
    pub gateway_account_rpm: u32,
    /// `NOEVIA_GATEWAY_TOTAL_S`: longest one gateway chat may run, streamed or not.
    pub gateway_total_s: u64,
    /// `NOEVIA_GATEWAY_IDLE_S`: longest silence from the engine inside a stream.
    pub gateway_idle_s: u64,
    /// `NOEVIA_FEATURE_CLI_SIGN_IN` (the `cliSignIn` flag, default off): `/api/cli-providers/*`
    /// (cli_provider_routes.rs); off, every method there is 404 after the session gate.
    pub cli_sign_in: bool,
    /// `NOEVIA_FEATURE_NATIVE_WORKFLOWS`, default off: `/api/flows/*` (flows.rs); off, they are 404.
    pub native_workflows: bool,
    /// `NOEVIA_FEATURE_CLI_TURNS` (the `cliTurns` flag, default off): `POST /api/cli-providers/claude/turn` and
    /// `…/turn/cancel`; off (or `cliSignIn` off), both are 404 after the session gate.
    pub cli_turns: bool,
    /// `NOEVIA_HERMES_DIARY_BRIDGE` (default off, held): owner-explicit local-only read-only
    /// Hermes Diary bridge (`hermes_diary_bridge.rs`, `docs/spec-hermes-diary-bridge.md`).
    pub hermes_diary_bridge: Option<crate::hermes_diary_bridge::BridgeConfig>,
    /// `NOEVIA_DIARY_PERSISTENT_GRANT=1` permits owner-issued persistent grants.
    pub diary_persistent_grant: bool,
    /// `NOEVIA_DIARY_TAINT_SCOPE=token` enables per-token and session-lineage taint tracking.
    pub diary_taint_scope: crate::hermes_diary_bridge::TaintScopeMode,
    /// `NOEVIA_DIARY_TAINT_MIN_CLEAR_HOURS` (default `24`, range `24..=168`).
    pub diary_taint_min_clear_hours: u64,
    /// `NOEVIA_DIARY_BACKGROUND_JOBS` (default `proven`, or `block`); per-token mode only.
    pub diary_background_jobs: crate::hermes_diary_bridge::BackgroundJobsPolicy,
    /// Key-scrubbed default deployment provider row `(id, row)` from `INFERENCE_BASE_URL` /
    /// `DEFAULT_PROVIDER_ID`, carrying computed `external` for dispatch-time egress classification.
    pub default_provider_row: (String, js_json::JValue),
    /// The CLI runner's socket and key file (`NOEVIA_CLI_RUNNER_SOCKET`, `NOEVIA_CLI_RUNNER_KEY_FILE`).
    pub cli_runner: Option<crate::cli_provider_routes::RunnerPaths>,
    /// `NOEVIA_WORKSPACE_N8N_UPSTREAM` (`http://<service name or loopback IP>:<port>`): the n8n workspace
    /// behind `/app/n8n/` (workspace_proxy.rs). Unset, the subpath is not proxied. A bad value refuses startup.
    pub workspace_n8n: Option<crate::workspace_proxy::Target>,
    /// Optional `NOEVIA_N8N_API_KEY` sent server-side as `X-N8N-API-KEY` to `workspace_n8n` (never exposed to clients).
    pub n8n_api_key: Option<zeroize::Zeroizing<String>>,
    /// Optional `NOEVIA_WORKSPACE_N8N_LOGIN_FILE` (absolute path, 0600 JSON file holding n8n's owner
    /// `{"email":"...","password":"..."}`): signs the authenticated Noevia administrator in to n8n
    /// automatically server-side (workspace_proxy.rs). Neither the password nor n8n's session cookie
    /// reaches the browser. Requires `NOEVIA_WORKSPACE_N8N_UPSTREAM`.
    pub workspace_n8n_login: Option<crate::workspace_proxy::N8nLogin>,
    /// `NOEVIA_WORKSPACE_HERMES_UPSTREAM`, same form: the Hermes web UI behind `/app/hermes/`. Unset,
    /// the subpath is not proxied (404 as before). A bad value refuses startup.
    pub workspace_hermes: Option<crate::workspace_proxy::Target>,
    /// Optional `NOEVIA_WORKSPACE_HERMES_TOKEN_FILE` (absolute path, 0600 file holding the Hermes dashboard's
    /// session token): sent server-side as `Authorization: Bearer` to `workspace_hermes` only, never exposed to
    /// clients. The Hermes dashboard is auth-gated on a non-loopback bind; this is the credential it accepts.
    pub workspace_hermes_token: Option<zeroize::Zeroizing<String>>,
    /// `NOEVIA_WORKSPACE_HERMES_WS_RECHECK_MS` (default 60000, 10..=3600000): how often an open Hermes websocket
    /// re-checks that its session is still a valid owner session, and closes if not. Short values are for tests.
    pub workspace_ws_recheck: std::time::Duration,
    /// `NOEVIA_WORKSPACE_HERMES_BODY_IDLE_MS` (default 30000, 10..=3600000): per-frame idle read timeout for
    /// non-WS, non-SSE streamed Hermes HTTP responses. Releases the HTTP slot on a stalled upstream.
    pub workspace_hermes_body_idle: std::time::Duration,
    /// `NOEVIA_WORKSPACE_NOVIE_PLACE=1` + `NOEVIA_WORKSPACE_NOVIE_PLACE_DIR`: read-only static
    /// workspace directory for `/app/novies-place/` (novies_place_routes.rs). Default off.
    pub workspace_novies_place: Option<PathBuf>,
    /// `NOEVIA_NOVIE_SCREEN=1` and its four settings: one account watches the screen of Novie's computer
    /// (novie_screen.rs). Default off.
    pub novie_screen: Option<crate::novie_screen::Settings>,
    /// `NOEVIA_NOVIE_TAB=1` and its four settings: the Agents tab is a chat with Novie for one account
    /// (novie_tab.rs). Default off.
    pub novie_tab: Option<crate::novie_tab::Settings>,
    /// `NOEVIA_PROVIDER_STATUS_INTERVAL_SECS` (default 60, min 15): background provider status poll interval.
    pub provider_status_interval_secs: u64,
    /// The QuotaLB hub, read-only (`NOEVIA_QUOTA_HUB_URL`, `NOEVIA_QUOTA_HUB_TOKEN_FILE`; off unless
    /// both are set): `GET /api/admin/quota-hub` (quota_hub_routes.rs).
    pub quota_hub: Option<std::sync::Arc<crate::quota_hub_routes::Hub>>,
    /// The sandbox-keeper behind `/api/missions/*` (`NOEVIA_MISSIONS_KEEPER_URL`,
    /// `NOEVIA_MISSIONS_KEEPER_TOKEN_FILE`; 503 unless both are set): missions_routes.rs.
    pub missions: Option<std::sync::Arc<crate::missions_routes::Keeper>>,
    /// The one account `/api/missions/*` answers (`NOEVIA_MISSIONS_OWNER`, a user id). Unset:
    /// nobody.
    pub missions_owner: Option<String>,
    /// Deep research (sbstndalton/noevia#2218): the engine address, the bridge to Node and the flag's
    /// environment override, as core index.cjs reads them.
    pub research: std::sync::Arc<crate::research_routes::Research>,
    /// Native project retrieval for research (`NOEVIA_RUST_RETRIEVAL`, off by default; track R4).
    pub retrieval: std::sync::Arc<crate::native_retrieval::Retrieval>,
    pub dist: PathBuf,
    pub stamp_version: Option<String>,
    /// COWORK_CODE_NET_ADDR, parsed as core code-net-guard.cjs does (empty: no guard).
    pub code_net: crate::code_net::CodeNetSpec,
    /// UI_DATA_DIR, where Node keeps cowork.db. Unset: no identity (every extraction is a 503);
    /// Node's own default (server/ui-data next to its code) is not guessed.
    pub data_dir: Option<PathBuf>,
    /// The auth environment, or why it is invalid.
    pub auth: Result<server_auth::AuthConfig, String>,
    /// Rust's ownership of sign-in and the account (M3), permanent since sbstndalton/noevia#1071.
    pub rust_auth: server_store::RustAuth,
    /// Rust's ownership of the M4 project routes and of projects.json / free-chats.json,
    /// permanent since sbstndalton/noevia#1071 (it was NOEVIA_RUST_PROJECTS=1).
    pub rust_projects: server_store::RustProjects,
    /// The permanent front read routes (sbstndalton/noevia#1071): always on, and every prerequisite (UI_DATA_DIR, valid native auth, the
    /// compiled feature, a stats engine the front can read) is a startup requirement. Their old
    /// switches (RETIRED_SWITCHES) are not read.
    pub rust_usage: bool,
    pub rust_storage_reads: bool,
    /// The outbound storage list/read (#1368).
    pub rust_storage_browse: bool,
    pub rust_reasoning_settings: Option<server_store::RustReasoningSettings>,
    pub rust_routing_mode: Option<server_store::RustRoutingMode>,
    pub routing_feature_env: Option<bool>,
    /// Immutable native operator selections, in the canonical full catalog order.
    pub feature_context_env: [Option<bool>; 27],
    /// GET /api/routing-default (M6, #1305).
    pub rust_routing_default: bool,
    /// GET /api/stats (M6, #1650): the engine it reads, configured from the keys core index.cjs
    /// read (MODEL_MANAGER_KIND, MODEL_MANAGER_BASE_URL / LEMONADE_BASE_URL / INFERENCE_BASE_URL,
    /// MODEL_MANAGER_API_KEY / INFERENCE_API_KEY / LEMONADE_API_KEY). Startup is refused where
    /// Node itself would not start (an unknown kind, an invalid llama.cpp router URL), for an
    /// `https` engine (the front has no TLS client) and for the Lemonade kind, whose MTP "last
    /// response" fallback was kept in Node's memory.
    pub rust_stats: Option<std::sync::Arc<server_stats::Engine>>,
    /// GET /api/models/capabilities and /api/models/hardware (sbstndalton/noevia#2187): the engine
    /// kind (the same one /api/stats reads), the preset file and the model management service.
    pub models: crate::model_routes::ModelReads,
    /// GET /api/plugins/directory (sbstndalton/noevia#2190): the fixed directory hosts, or the
    /// synthetic ones a QA run names.
    pub plugin_directory: crate::plugin_directory_routes::Sources,
    /// /api/admin/decision-settings (sbstndalton/noevia#2190): the deployment's
    /// COWORK_DECISION_URL, the view's fallback.
    pub reranker: crate::reranker_settings::Deployment,
    pub decision: crate::decision_settings_routes::Deployment,
    /// The native turn's framing reasoner (chat_framing_native.rs): the default engine row and the
    /// embedding keys `keepAlongside()` reads.
    pub framing: crate::chat_framing_native::Deployment,
    /// The MCP credential broker (sbstndalton/noevia#2202): NOEVIA_QA_ALLOW_LOOPBACK_MCP.
    #[cfg(feature = "rust-storage-reads")]
    pub mcp: crate::mcp_broker::Settings,
    /// The storage test/folder routes and the Nextcloud sign-in (sbstndalton/noevia#2190): a QA
    /// run's extra trusted root (`NOEVIA_QA_STORAGE_CA`, a DER file), for synthetic https
    /// servers; production leaves it unset and trusts the public roots only.
    pub storage_qa_ca: Option<Vec<u8>>,
    /// GET /api/models/estimate and /api/models/preset/suggest (sbstndalton/noevia#2189): the
    /// preset file, the model mounts, the sizing budget keys and the same engine /api/stats reads.
    pub sizing: std::sync::Arc<crate::model_sizing::Sizing>,
    pub model_manager_scan: crate::model_manager_scan::Loader,
    /// INFERENCE_ENGINE_CONTAINER (comma-separated): the model manager backends that are the main
    /// engine, for the budget watch and the host figures of GET /api/stats (sbstndalton/noevia#3417).
    /// Empty: the `llama` container naming rule decides (budget_watch `is_engine_container`).
    pub engine_containers: Vec<String>,
    /// The model maintenance routes (sbstndalton/noevia#2210, model_maint): the gate client, the
    /// router, the models.ini store and the state files, as Core's index.cjs reads them.
    pub maint: std::sync::Arc<crate::model_maint::Maint>,
    /// The public calibration worker (`GET`/`POST /api/models/calibration`, `.../cancel`):
    /// llama.cpp with a preset file only, as Core's manager made `createCalibrator` (#2303).
    pub calibration: Option<std::sync::Arc<crate::model_maint::calibration_worker::Worker>>,
    /// The native auto-tune runner (#2516), only with `AUTOTUNE_RUNNER_IMPL=rust`; otherwise the
    /// auto-tune routes ask Node's actor through its bridges, as before.
    pub autotune: Option<std::sync::Arc<crate::autotune_runner::Native>>,
    /// Auto-tune through the autoengine (default; `None` when the in-repo runner is chosen or no
    /// llama.cpp router with a models.ini is maintained here).
    pub autoengine: Option<std::sync::Arc<crate::autoengine_tune::Tuner>>,
    /// GET /api/export/conversations (M4, sbstndalton/noevia#1315), read from the user's files on
    /// disk: always on (#1071), since free-chats.json on disk is the list (Rust is its only writer,
    /// the owner's 2026-10-12 condition).
    pub rust_export: bool,
    /// The internal store Node writes projects.json and free-chats.json through
    /// (src/project_store.rs, sbstndalton/noevia#1264), on 127.0.0.1 at NOEVIA_PROJECT_STORE_PORT
    /// with the secret NOEVIA_PROJECT_STORE_TOKEN (at least 32 bytes). Permanent: the
    /// NOEVIA_RUST_PROJECT_STORE switch is retired and not read; the store runs whenever the
    /// supervisor hands over a port (it always does, and Node refuses to start without it). Refused
    /// without UI_DATA_DIR or the secret.
    pub project_store: Option<ProjectStoreConfig>,
    /// The code-sandbox egress profile (`CODE_EGRESS_*`, row V; src/code_egress.rs). `None` when
    /// `CODE_EGRESS_PORT` is unset or `0`; an invalid profile refuses startup, as Node's did.
    pub code_egress: Option<crate::code_egress::Settings>,
    /// Code mode's deployment configuration and the executor switch (code_routes.rs).
    pub code: crate::code_routes::Settings,
    /// Browser tasks in the front (browser_routes.rs, `NOEVIA_RUST_BROWSER=1`).
    pub browser: crate::browser_routes::Settings,
    /// Task facts answered here instead of on Node's loopback bridge (task_routes.rs,
    /// `NOEVIA_RUST_TASK_FACTS=1`); unset, every facts question goes to Node.
    pub task_facts: bool,
    /// The Offline Wikipedia tools in the front (kiwix_tools.rs, `NOEVIA_RUST_KIWIX_TOOLS=1`).
    pub kiwix: crate::kiwix_tools::Settings,
    /// Self-hosted web search sidecar adapter (local_search.rs, `NOEVIA_FEATURE_LOCAL_SEARCH`, default off).
    pub local_search: crate::local_search::Settings,
    /// Track R11: the inference budget and idle unload PUTs (`NOEVIA_RUST_MODEL_WRITES`).
    pub model_writes: crate::model_writes_routes::Settings,
    /// Track R11: `/api/embedding`, every method (`NOEVIA_RUST_EMBEDDING_ADMIN`).
    pub embedding_admin: crate::embedding_admin_routes::Settings,
    /// Track R11 (S11): the public hub GET /api/models/mtp-artifact reads (always
    /// `https://huggingface.co`; only a test sets another, through `Hub::for_tests`).
    pub model_pull_hub: crate::model_pull_routes::Hub,
    /// Track R11 (S9b): the `/api/model-manager/*` proxy (`NOEVIA_RUST_MODEL_MANAGER`).
    pub model_manager: crate::model_manager_routes::Settings,
    /// NOEVIA_RUST_MODEL_MANAGER_SCAN=1: the front owns the in-process model-manager scan cache
    /// (`App::model_scan_cache`) and runs scan reads, clears and `/api/model-manager/*` scan-cache
    /// operations without calling Node (`/internal/model-manager-scan/*`, `/internal/auto-roles/invalidate`).
    /// Strict: unset, empty or `0` is off; `1` is on (requires `NOEVIA_RUST_MODEL_MANAGER` != `node`);
    /// any other value refuses startup.
    pub model_manager_scan_native: bool,
    /// NOEVIA_RUST_MODEL_FACTS=1: read-only model facts (`preset-read`, `idle-unload-read`,
    /// `models/facts` installed) run natively in Rust without calling Node's `/internal/*` bridges.
    /// Strict: unset, empty or `0` is off; `1` is on; any other value refuses startup.
    pub model_facts_native: bool,
    /// NOEVIA_RUST_MODEL_ASSIGNMENTS_FACTS=1: `GET /api/models/assignments` facts run natively in
    /// Rust without calling Node's `/internal/model-assignments/facts` bridge.
    /// Strict: unset, empty or `0` is off; `1` is on; any other value refuses startup.
    pub model_assignments_facts_native: bool,
    /// NOEVIA_RUST_MACHINE_PROBES=1: inference-machines ready and probe checks run natively in
    /// Rust without calling Node's `/internal/inference-machines/{ready,probes}` bridges.
    /// Strict: unset, empty or `0` is off; `1` is on; any other value refuses startup.
    pub machine_probes_native: bool,
    /// Host-identity and sidecar-URL env snapshot captured at startup (noevia-rs#803).
    pub host_identity_env: crate::inference_machines::HostIdentityEnv,
    /// NOEVIA_RUST_DOWNLOAD_TRACKER=1: `GET /api/models/downloads` and `POST /api/models/pull`
    /// download tracking run natively in Rust without calling Node's download bridges.
    /// Strict: unset, empty or `0` is off; `1` is on; any other value refuses startup.
    pub download_tracker_native: bool,
    /// NOEVIA_RUST_MODEL_STATE_FORGET=1: `forget_model` clears the front's local `last_loaded`
    /// and identity caches, then tells Node through `/internal/model-state/forget` only while Node
    /// is not provably absent, with a short bound (#3301).
    /// Strict: unset, empty or `0` is off; `1` is on; any other value refuses startup.
    pub model_state_forget_native: bool,
    /// NOEVIA_RUST_FRAMING_SETTINGS=1: the front answers GET and PUT /api/admin/framing-settings
    /// (framing_settings_routes.rs). Strict: unset, empty or `0` is off (Node's); `1` is on; any
    /// other value refuses startup.
    pub framing_settings: bool,
    /// NOEVIA_RUST_AUTO_ROLES_NATIVE=1: GET/PUT /api/auto-roles and deletion role cleanup run
    /// natively against the engine listing, local presets/scan and inference:machines without
    /// calling Node's `/internal/auto-roles/*` bridge or waiting on `auto-roles-snapshot.json`.
    /// Strict: unset, empty or `0` is off; `1` is on; any other value refuses startup.
    pub auto_roles_native: bool,
    /// NOEVIA_RUST_INFERENCE_BUDGET=1: GET /api/models/inference-budget, sizing reads, the memory
    /// watchdog, the load admission fence, and PUT /api/models/{inference-budget,idle-unload,preset}
    /// run natively without Node bridges (`/internal/models/facts`, `/internal/auto-roles/invalidate`).
    /// Strict: unset, empty or `0` is off; `1` is on; any other value refuses startup.
    pub inference_budget: Option<(
        crate::inference_budget::Mode,
        std::sync::Arc<crate::inference_budget::Reader>,
    )>,
    /// sbstndalton/noevia#2953, NOEVIA_PROJECT_TEXT_SEARCH=1: the front answers
    /// GET /api/workspace/search (project_routes.rs, crates/server-projects `file_search`).
    /// Strict: unset, empty or `0` is off (the path is not the front's and goes to Node like any
    /// unlisted one); `1` is on; any other value refuses startup.
    pub project_text_search: bool,
    /// Agents S1, NOEVIA_AGENTS_FEED=1: the front answers /api/agents/* and /api/admin/agents*
    /// (agents_routes.rs) and runs the manual brief (agents_runner.rs). Strict: unset, empty or `0` is
    /// off (those paths are not the front's and go to Node like any unlisted one, and nothing of the
    /// agents code runs: no store, no task); `1` is on; any other value refuses startup.
    pub agents_feed: bool,
    /// Wave 4 Mechanic 1 (`NOEVIA_RHYTHM_TICK_V1=1`, strict, off by default): admin-only server
    /// config for the background zero-LLM rhythm tick scheduler. Requires `NOEVIA_BRAIN_HANDOVER_V1=1`,
    /// `NOEVIA_AGENTS_FEED=1`, valid compiled tick constants, a non-system/non-Diary absolute
    /// workspace root, a digest-pinned container image, and a configured target user.
    pub rhythm_tick: Option<RhythmTickSettings>,
    /// Wave 4 Mechanic 2 (`NOEVIA_DECIDE_SPEAK_V1=1`, strict, off by default): gates proactive
    /// autonomous messages through the Decide -> Execute -> Speak pipeline and anti-repetition ring.
    pub decide_speak_v1: bool,
    /// Wave 4 Mechanic 3 (`NOEVIA_ATTENTION_WAITING_ROOM_V1=1`, strict, off by default): enforces
    /// coupled cognitive attention cap + owner interruption budget and enables the Waiting Room API.
    pub attention_waiting_room_v1: bool,
    /// Wave 4 Mechanic 3 optional resident NPU decision brain hook (`NOEVIA_NPU_ATTENTION_HOOK_V1=1`,
    /// strict, off by default; requires `NOEVIA_ATTENTION_WAITING_ROOM_V1=1`).
    pub npu_attention_hook_v1: bool,
    /// Calibrated NPU web/tool gating policy (`NOEVIA_NPU_TOOL_GATE_V1=1`, strict, off by default).
    /// Wired into `chat_native.rs` (`crate::npu_tool_gate::apply`) via `autorouter::Autorouter::route_with_npu_tool_gate`.
    pub npu_tool_gate_v1: bool,
    /// Local-only base URL of the permanently resident NPU `s1-router` (`NOEVIA_NPU_S1_URL`).
    pub npu_s1_url: String,
    /// Parsed private/loopback/CGNAT CIDR allowlist (`NOEVIA_NPU_S1_ALLOWED_CIDRS`; empty = loopback only).
    pub npu_s1_allowed_cidrs: Vec<crate::npu_tool_gate::NpuS1Cidr>,
    /// Wave 4 Mechanic 4 (`NOEVIA_MEMORY_IDENTITY_V1=1`, strict, off by default): enables
    /// competitive 3-tier memory consolidation, write-once liminal resurfacing, locked-core
    /// SHA-256 verification, and `/api/agents/{memory,identity}` routes.
    pub memory_identity_v1: bool,
    /// Configured owner local timezone (`NOEVIA_RHYTHM_TICK_TZ`, defaults to UTC) used by quiet
    /// hours in the rhythm tick runner, `decide_gate_feed_post`, and Attention & Waiting Room.
    pub owner_tz: chrono_tz::Tz,
    /// PB29, NOEVIA_UI_V2_DEFAULT=1: static_files.rs serves `ui-v2.html` for `/` and every client
    /// place and redirects the classic-only paths to `/`. Strict: unset, empty or `0` is off (the
    /// classic client is served, as before); `1` is on; any other value refuses startup (exit 2,
    /// the value is never echoed).
    pub ui_v2_default: bool,
    /// The default provider row and engine variables GET /api/reasoning-settings reads, from the
    /// same environment core index.cjs and reasoning-effort.cjs read.
    pub reasoning_defaults: server_reasoning_settings::read::Defaults,
    /// NOEVIA_START_ID: the id the web supervisor makes for this container start (32 lowercase
    /// hex) and hands Node too, which writes it into a running reply's partial file
    /// (`running: { start }`, core chat-partial.cjs; sbstndalton/noevia#1071). A partial whose
    /// marker is another start's was cut off by a crash or restart
    /// (server_projects::partial). Required whenever the front runs beside Node (the project
    /// store is configured, which the supervisor always does and Node needs): a front that could
    /// not tell a running reply from an interrupted one never starts there.
    pub start_id: Option<String>,
    /// Track R8: which accounts' chat turns the native executor runs (`NOEVIA_CHAT_EXECUTOR`, chat_native.rs);
    /// default: none (every turn relayed to core as before). A value it cannot read refuses startup.
    pub chat_executor: crate::chat_native::Switch,
    /// Track R8 P7a: which accounts' handed-off turns are also prepared natively, in shadow
    /// (`NOEVIA_CHAT_PREPARE`, chat_prepare_shadow.rs); off by default, logs only.
    pub chat_prepare: crate::chat_prepare_shadow::Switch,
    /// Native chat turn preparation (`NOEVIA_RUST_CHAT_PREPARE=1`, chat_prepare_native.rs);
    /// strict opt-in default OFF; refuses startup if invalid or if `NOEVIA_CHAT_EXECUTOR` is node.
    pub chat_prepare_native: bool,
    /// Slice 1 of the chat executor (`NOEVIA_RUST_CHAT_BRIDGES=1`, chat_bridges.rs): the native turn's engine,
    /// save and supervise bridges answered by the front; strict opt-in default OFF, a bad value refuses the start.
    pub chat_bridges: bool,
    /// `NOEVIA_RUST_CHAT_PREPARE_IMAGES=1` (strict, default OFF; needs `NOEVIA_RUST_CHAT_PREPARE=1`):
    /// native chat prepare searches a multimodal project's image vectors itself and serves the turn
    /// when no image is found, instead of deferring `files-multimodal` / `assets-multimodal`.
    /// `Some` is the retrieval it asks (always native, whatever `NOEVIA_RUST_RETRIEVAL` says).
    pub chat_prepare_images: Option<std::sync::Arc<crate::native_retrieval::Retrieval>>,
    /// Whether a handed-off Automatic turn is also read by the model decider, beside core's pick
    /// (`NOEVIA_RUST_MODEL_DECIDER`, model_decider.rs); on unless `0`, and its pick is used when core's decision
    /// model did not choose. A value it cannot read turns it off with one log line.
    pub model_decider: crate::model_decider::Switch,
    /// The System One decision call's deadline in milliseconds (noevia-rs#687): core main
    /// system-one-router.cjs `decisionDeadlineFromEnv`, 250 by default, `NOEVIA_RUST_MODEL_DECIDER_DEADLINE_MS`
    /// moves it inside 50..=2000 and any other value refuses startup, as core refuses. No setting
    /// or request moves it.
    pub system_one_deadline_ms: u32,
    /// council p31-1: the native turn's title and usage saves answered by the front
    /// (`NOEVIA_RUST_CHAT_SAVES`, chat_saves.rs); off by default, a bad value refuses the start.
    pub chat_saves: crate::chat_saves::Switch,
    /// Owner-account loop Slice 1 (default-off; owner_loop.rs).
    pub owner_loop: crate::owner_loop::Settings,
    /// Council p21-1: whether the native executor's hand-off names `routed-local`, so core hands off a
    /// routing-modes turn its router kept local (`NOEVIA_RUST_CHAT_ROUTED_LOCAL`, chat_native.rs); off by default.
    /// A value it cannot read refuses startup.
    pub chat_routed_local: crate::chat_native::RoutedLocal,
    /// noevia#2996 stage A2: whether the native executor's hand-off names `providers`, so core hands off a plain
    /// provider row's turn and the front calls the row itself (`NOEVIA_RUST_CHAT_PROVIDERS`, chat_native.rs
    /// `ChatProviders`, chat_provider.rs); off by default. A value it cannot read refuses startup.
    pub chat_providers: crate::chat_native::ChatProviders,
    /// #844 PR-B: whether the native executor's hand-off names `egress-gate-v1`, so core hands off an external row's
    /// and a cloud route's turn and the front runs the egress gate (`NOEVIA_RUST_CHAT_EGRESS`, chat_native.rs
    /// `ChatEgress`); off by default. A value it cannot read, or `1` without `NOEVIA_RUST_CHAT_PROVIDERS=1` and a
    /// native executor, refuses startup.
    pub chat_egress: crate::chat_native::ChatEgress,
    /// GET /api/providers/chatgpt (M6, sbstndalton/noevia#1373). An invalid
    /// NOEVIA_FEATURE_CHATGPT_OAUTH refuses startup (Node does not start with one either).
    pub rust_chatgpt_status: Option<ChatgptStatus>,
    /// Sign in with ChatGPT's broker settings (sbstndalton/noevia#2190 round 5): Node's hosts, or
    /// a loopback QA server (NOEVIA_QA_CHATGPT_ISSUER / NOEVIA_QA_CHATGPT_CODEX_BASE), and
    /// NOEVIA_CHATGPT_CODEX_VERSION.
    #[cfg(feature = "rust-chatgpt-status")]
    pub chatgpt_oauth: Option<crate::chatgpt_oauth_routes::Settings>,
    /// Google OAuth for Drive (sbstndalton/noevia#2190 round 7): the client registration and, for a QA
    /// run, loopback endpoints.
    pub google: crate::gdrive::Settings,
    /// The off-site backup's deployment settings; `None` without UI_DATA_DIR.
    pub offsite: Option<crate::offsite_settings::Settings>,
    pub rust_sampling_settings: Option<server_store::RustSamplingSettings>,
    pub usage_clock: Result<server_usage::summary::Clock, server_usage::Fault>,
    /// Retired deployment switches still set in the environment (#1071): reported at startup,
    /// never read for ownership.
    pub retired: Vec<&'static str>,
    /// What the account routes read (PUBLIC_ORIGIN, WEBAUTHN_RP_ID, TRUST_PROXY, COWORK_DAV_PORT,
    /// UI_DATA_DIR); `None` without UI_DATA_DIR.
    pub account: Option<server_account::Settings>,
    /// The Diary sidecar the front speaks to for its Diary routes (sbstndalton/noevia#2185):
    /// DIARY_BASE_URL, DIARY_AUTH_TOKEN, DIARY_TENANT_KEY, DIARY_SOURCE as core index.cjs reads
    /// them. A DIARY_SOURCE other than `sidecar` stops startup, as it stops Node's.
    pub diary: server_diary::DiaryConfig,
    /// The chat edge's environment (chat port S6): LLM_RATE_LIMIT and NOEVIA_FEATURE_CODE_HARNESS, as
    /// core index.cjs and features.cjs read them.
    pub chat_edge: crate::chat_edge::Settings,
}

/// The native ChatGPT status's startup inputs (#1373). Read once, as Node reads them once.
#[derive(Debug, Clone)]
pub struct ChatgptStatus {
    /// NOEVIA_FEATURE_CHATGPT_OAUTH, parsed as core features.cjs `parseEnv` (it overrides the
    /// admin setting while set).
    pub feature_env: Option<bool>,
    /// SECRETS_KEY_PREVIOUS (secrets.key.previous takes precedence), for the startup key snapshot.
    pub previous_key_env: RedactedEnv,
}

/// An environment value that may be key material: cloned with the config, never printed.
#[derive(Clone, Default)]
pub struct RedactedEnv(pub Option<String>);

impl std::fmt::Debug for RedactedEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "RedactedEnv(set)"
        } else {
            "RedactedEnv(unset)"
        })
    }
}

/// Where Node listens. Only `http://<loopback ip>:<port>` is accepted: the proxy forwards session
/// cookies and CSRF tokens, which must never leave the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    pub ip: IpAddr,
    pub port: u16,
}

impl Upstream {
    pub fn authority(&self) -> String {
        match self.ip {
            IpAddr::V4(v4) => format!("{v4}:{}", self.port),
            IpAddr::V6(v6) => format!("[{v6}]:{}", self.port),
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let rest = raw
            .trim()
            .strip_prefix("http://")
            .ok_or("NOEVIA_LEGACY_UPSTREAM must be http://<loopback ip>:<port>")?;
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        let (host, port) = rest
            .rsplit_once(':')
            .ok_or("NOEVIA_LEGACY_UPSTREAM needs a port")?;
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let ip: IpAddr = host
            .parse()
            .map_err(|_| "NOEVIA_LEGACY_UPSTREAM host must be a loopback IP address".to_string())?;
        if !ip.is_loopback() {
            return Err("NOEVIA_LEGACY_UPSTREAM must be a loopback address".into());
        }
        let port: u16 = port
            .parse()
            .ok()
            .filter(|p| *p != 0)
            .ok_or("NOEVIA_LEGACY_UPSTREAM port must be 1-65535")?;
        Ok(Upstream { ip, port })
    }
}

fn port_from(raw: Option<String>) -> Result<u16, String> {
    match raw.as_deref().map(str::trim) {
        // Node: Number(process.env.UI_PORT || 8021); an empty value means the default.
        None | Some("") => Ok(8021),
        Some(v) => v
            .parse::<u16>()
            .map_err(|_| format!("UI_PORT {v:?} is not a port number")),
    }
}

#[derive(Clone)]
pub struct ProjectStoreConfig {
    pub port: u16,
    pub token: String,
}

impl std::fmt::Debug for ProjectStoreConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectStoreConfig")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Config {
    /// The boot recovery of a calibration a restart interrupted (#2303; Core's boot `recover()` is
    /// off): it takes the worker's launch slot before this returns, so call it before the routes
    /// serve. `None` without a worker, or when the slot is already taken.
    pub fn spawn_calibration_recovery(
        &self,
    ) -> Option<tokio::task::JoinHandle<Option<Option<bool>>>> {
        self.calibration.as_ref()?.spawn_recover()
    }

    /// The Node-absence proof replaced everywhere this config hands it out (the approval revoker reads it
    /// under its switch). Tests give one that reads their own process table: the build host's processes
    /// are not a front's container (sbstndalton/noevia#3274).
    #[doc(hidden)]
    pub fn with_node_presence(
        mut self,
        presence: std::sync::Arc<crate::node_presence::NodePresence>,
    ) -> Self {
        if self.approval_revoke {
            self.approval_revocation = self
                .approval_revocation
                .with_node_absent(std::sync::Arc::clone(&presence));
        }
        self.node_presence = presence;
        self
    }
}

impl Config {
    /// The deployment switches that are on.
    pub fn switches(&self) -> crate::routes::Switches {
        crate::routes::Switches::default()
    }

    pub fn from_lookup(raw_get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        // sbstndalton/noevia#4174: resolve the per-start store secret once from FD/file/env so an
        // inherited descriptor is read and closed immediately and every internal subsystem sees the
        // same secret without ever placing it into the process environment.
        let resolved_store_token = crate::store_token::resolve_store_token(&raw_get)?;
        let resolved_signing_key = crate::owner_loop::resolve_signing_key_from_fd(&raw_get)?;
        Self::from_lookup_with_preloaded_secrets(
            raw_get,
            resolved_store_token,
            resolved_signing_key,
        )
    }

    /// Variant of [`Self::from_lookup`] taking a store token already read and closed at process
    /// start (`main.rs` before Tokio spawns worker threads, #4174).
    pub fn from_lookup_with_preloaded(
        raw_get: impl Fn(&str) -> Option<String>,
        preloaded_store_token: Option<zeroize::Zeroizing<String>>,
    ) -> Result<Self, String> {
        let resolved_signing_key = crate::owner_loop::resolve_signing_key_from_fd(&raw_get)?;
        Self::from_lookup_with_preloaded_secrets(
            raw_get,
            preloaded_store_token,
            resolved_signing_key,
        )
    }

    /// Variant of [`Self::from_lookup`] taking both the store token and the dedicated owner-loop
    /// secret already read and closed at process start before Tokio spawns worker threads.
    pub fn from_lookup_with_preloaded_secrets(
        raw_get: impl Fn(&str) -> Option<String>,
        preloaded_store_token: Option<zeroize::Zeroizing<String>>,
        preloaded_signing_key: Option<std::sync::Arc<ed25519_dalek::SigningKey>>,
    ) -> Result<Self, String> {
        let has_resolved_token = preloaded_store_token.is_some();
        Self::from_lookup_with_token(
            |k| {
                if k == crate::store_token::STORE_TOKEN_ENV {
                    preloaded_store_token
                        .as_ref()
                        .map(|t| t.as_str().to_owned())
                } else {
                    raw_get(k)
                }
            },
            has_resolved_token,
            preloaded_signing_key,
        )
    }

    fn from_lookup_with_token(
        get: impl Fn(&str) -> Option<String>,
        has_resolved_token: bool,
        preloaded_signing_key: Option<std::sync::Arc<ed25519_dalek::SigningKey>>,
    ) -> Result<Self, String> {
        check_strict_switches(&get)?;
        let host = get("UI_HOST")
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "0.0.0.0".into());
        let port = port_from(get("UI_PORT"))?;
        let upstream = Upstream::parse(
            &get("NOEVIA_LEGACY_UPSTREAM").ok_or("NOEVIA_LEGACY_UPSTREAM is required")?,
        )?;
        if (upstream.port == port) && is_loopback_or_any(&host) {
            return Err("NOEVIA_LEGACY_UPSTREAM must not be this server's own port".into());
        }
        // sbstndalton/noevia#1071: sign-in, the account and the front read routes are permanent.
        // The front always owns them (Node no longer has them), so everything they need is a
        // startup requirement: a build without one of them, or an environment they cannot serve
        // from, refuses to start instead of leaving the route unanswered.
        let rust_auth = server_store::RustAuth::owned();
        let rust_projects = server_store::RustProjects::owned();
        let retired = retired_flags(&get);
        let rust_usage = true;
        let rust_storage_reads = true;
        let rust_storage_browse = true;
        let rust_sampling_settings =
            server_store::RustSamplingSettings::from_env_value(Some("1"), rust_auth);
        let rust_reasoning_settings =
            server_store::RustReasoningSettings::from_env_value(Some("1"), rust_auth);
        let rust_routing_mode = server_store::RustRoutingMode::from_env_value(Some("1"), rust_auth);
        let rust_routing_default = true;
        let engine =
            server_stats::Engine::from_lookup(&get).map_err(|e| format!("GET /api/stats: {e}"))?;
        if engine.kind() == server_stats::Kind::Lemonade {
            return Err("GET /api/stats is not available with the Lemonade model manager (its MTP last-response fallback was recorded in Node)".into());
        }
        let models = crate::model_routes::ModelReads::from_lookup(engine.kind(), &get);
        let engine = std::sync::Arc::new(engine);
        let sizing = std::sync::Arc::new(crate::model_sizing::Sizing::from_lookup(
            engine.kind(),
            std::sync::Arc::clone(&engine),
            &get,
        ));
        let maint = std::sync::Arc::new(
            crate::model_maint::Maint::from_lookup(
                engine.kind(),
                &engine,
                std::sync::Arc::clone(&sizing),
                &get,
            )
            .map_err(|e| format!("model maintenance: {e}"))?,
        );
        let calibration = (maint.kind == server_stats::Kind::LlamaCpp
            && maint.ini.is_some()
            && maint.router.is_some())
        .then(|| {
            // index.cjs: `Number(LLAMACPP_CALIBRATION_MEMORY_FLOOR_GIB) || 2`.
            let floor = get("LLAMACPP_CALIBRATION_MEMORY_FLOOR_GIB")
                .map(|v| {
                    llamacpp_autoconfig::string_to_number(&v.encode_utf16().collect::<Vec<_>>())
                        .unwrap_or(f64::NAN)
                })
                .filter(|n| *n != 0.0 && !n.is_nan())
                .unwrap_or(2.0);
            crate::model_maint::calibration_worker::Worker::new(
                std::sync::Arc::clone(&maint),
                std::sync::Arc::new(crate::model_maint::calibration_worker::read_mem_available_gib),
                floor,
                crate::model_maint::calibration_worker::Limits::default(),
            )
        });
        let rust_stats = Some(engine);
        // GET /api/export/conversations reads the free-chat list from disk, which Rust alone
        // writes (the owner's 2026-10-12 condition): always the front's (#1071).
        let rust_export = true;
        let project_store = if get("NOEVIA_PROJECT_STORE_PORT").is_some_and(|p| !p.is_empty()) {
            if get("UI_DATA_DIR").filter(|d| !d.is_empty()).is_none() {
                return Err(
                    "NOEVIA_PROJECT_STORE_PORT (the project store) needs UI_DATA_DIR".into(),
                );
            }
            let port = get("NOEVIA_PROJECT_STORE_PORT")
                .and_then(|p| p.parse::<u16>().ok())
                .filter(|p| *p > 0)
                .ok_or("the project store needs NOEVIA_PROJECT_STORE_PORT (1-65535)")?;
            let token = get("NOEVIA_PROJECT_STORE_TOKEN")
                .filter(|t| t.len() >= crate::project_store::TOKEN_MIN && t.bytes().all(|b| b.is_ascii_graphic()))
                .ok_or("the project store needs NOEVIA_PROJECT_STORE_TOKEN (at least 32 visible ASCII characters)")?;
            Some(ProjectStoreConfig { port, token })
        } else {
            None
        };
        let has_store_secret = project_store.is_some() || has_resolved_token;
        let start_id = match get("NOEVIA_START_ID").filter(|v| !v.is_empty()) {
            Some(id) if server_projects::partial::valid_start_id(&id) => Some(id),
            Some(_) => {
                return Err(
                    "NOEVIA_START_ID must be 32 lowercase hex characters (the web supervisor makes it)"
                        .into(),
                )
            }
            None if project_store.is_some() => {
                return Err("NOEVIA_START_ID is required beside Node (the web supervisor makes one per container start, sbstndalton/noevia#1071)".into())
            }
            None => None,
        };
        // Checked after the project switches so their own refusals come first.
        let missing: Vec<String> = FRONT_ROUTE_FEATURES
            .iter()
            .filter(|(_, compiled)| !compiled)
            .map(|(name, _)| format!("the front needs compiled {name}"))
            .collect();
        if !missing.is_empty() {
            return Err(missing.join("\n"));
        }
        if get("UI_DATA_DIR").is_none_or(|v| v.is_empty()) {
            return Err("UI_DATA_DIR is required: the front owns sign-in, the account and the front read routes (#1071)".into());
        }
        let auth = server_auth::AuthConfig::from_lookup(&get);
        if let Err(e) = &auth {
            return Err(format!(
                "invalid native auth environment (the front owns sign-in, #1071): {e}"
            ));
        }
        let chatgpt = server_features::spec(server_features::Feature::ChatgptOAuth);
        let feature_env = server_features::parse_env(get(chatgpt.env).as_deref())
            .map_err(|e| format!("{}: {e}", chatgpt.env))?;
        let rust_chatgpt_status = Some(ChatgptStatus {
            feature_env,
            previous_key_env: RedactedEnv(get("SECRETS_KEY_PREVIOUS")),
        });
        let routing_feature_env = if rust_routing_mode.is_some() {
            let routing = server_features::spec(server_features::Feature::RoutingModes);
            server_features::parse_env(get(routing.env).as_deref()).map_err(str::to_owned)?
        } else {
            None
        };
        let mut feature_context_env = [None; 27];
        for (feature, slot) in server_features::Feature::ALL
            .into_iter()
            .zip(&mut feature_context_env)
        {
            *slot = server_features::parse_env(get(server_features::spec(feature).env).as_deref())
                .map_err(str::to_owned)?;
        }
        let chat_executor =
            crate::chat_native::Switch::parse(get("NOEVIA_CHAT_EXECUTOR").as_deref())?;
        let chat_prepare =
            crate::chat_prepare_shadow::Switch::parse(get("NOEVIA_CHAT_PREPARE").as_deref())?;
        let chat_prepare_native = crate::chat_prepare_native::parse_switch(
            get(crate::chat_prepare_native::SWITCH).as_deref(),
        )?;
        let chat_prepare_images = crate::chat_prepare_native::parse_images_switch(
            get(crate::chat_prepare_native::IMAGES_SWITCH).as_deref(),
        )?;
        if chat_prepare_images && !chat_prepare_native {
            return Err(format!(
                "{} requires {}=1",
                crate::chat_prepare_native::IMAGES_SWITCH,
                crate::chat_prepare_native::SWITCH
            ));
        }
        if chat_prepare_native && chat_executor == crate::chat_native::Switch::Node {
            return Err(
                "NOEVIA_RUST_CHAT_PREPARE=1 requires NOEVIA_CHAT_EXECUTOR=native or native:<account id>,..."
                    .into(),
            );
        }
        let (model_decider, readable) =
            crate::model_decider::Switch::parse(get(crate::model_decider::SWITCH).as_deref());
        if !readable {
            // Fail closed to off; the value is not repeated.
            eprintln!("model decider: the switch is not unset, 0 or 1; the decider is off");
        }
        let chat_bridges =
            crate::chat_bridges::parse_switch(get(crate::chat_bridges::SWITCH).as_deref())?;
        if chat_bridges {
            if let Some(note) = crate::chat_bridges::startup_note(
                get("NOEVIA_RUST_LOAD_REFUSAL").as_deref(),
                get("NOEVIA_RUST_ADMISSION_LATCH").as_deref(),
            ) {
                eprintln!("{note}");
            }
        }
        let chat_saves = crate::chat_saves::Switch::parse(
            get(crate::chat_saves::SWITCH).as_deref(),
            get(crate::chat_saves::USAGE_SWITCH).as_deref(),
        )?
        .with_bridges(chat_bridges);
        let chat_routed_local = crate::chat_native::RoutedLocal::parse(
            get("NOEVIA_RUST_CHAT_ROUTED_LOCAL").as_deref(),
        )?;
        let chat_providers = crate::chat_native::ChatProviders::parse(
            get(crate::chat_native::PROVIDERS_SWITCH).as_deref(),
        )?;
        let chat_egress = crate::chat_native::ChatEgress::parse(
            get(crate::chat_native::EGRESS_SWITCH).as_deref(),
        )?;
        if chat_egress == crate::chat_native::ChatEgress::On
            && (chat_providers != crate::chat_native::ChatProviders::On
                || chat_executor == crate::chat_native::Switch::Node)
        {
            return Err(format!(
                "{}=1 requires {}=1 and NOEVIA_CHAT_EXECUTOR=native or native:<account id>,...",
                crate::chat_native::EGRESS_SWITCH,
                crate::chat_native::PROVIDERS_SWITCH
            ));
        }
        let auto_roles_native = crate::auto_roles_routes::parse_native_switch(
            get(crate::auto_roles_routes::NATIVE_SWITCH).as_deref(),
        )?;
        let browser_refuse = crate::browser_routes::parse_refuse_switch(
            get(crate::browser_routes::REFUSE_SWITCH).as_deref(),
        )?;
        let framing_settings = crate::framing_settings_routes::parse_switch(
            get(crate::framing_settings_routes::SWITCH).as_deref(),
        )?;
        let turn_fence = crate::turn_fence_routes::parse_switch(
            get(crate::turn_fence_routes::SWITCH).as_deref(),
        )?;
        let code_relay =
            crate::code_relay::parse_switch(get(crate::code_relay::SWITCH).as_deref())?;
        let code_relay_local =
            crate::code_relay::parse_local_switch(get(crate::code_relay::LOCAL_SWITCH).as_deref())?;
        let chat_fence = crate::node_presence::parse_strict(
            crate::turn_fence_routes::CHAT_FENCE_SWITCH,
            get(crate::turn_fence_routes::CHAT_FENCE_SWITCH).as_deref(),
        )?;
        let approval_revoke = crate::node_presence::parse_strict(
            crate::approval_revocation::SWITCH,
            get(crate::approval_revocation::SWITCH).as_deref(),
        )?;
        let embedding_owner = crate::node_presence::parse_strict(
            crate::embedding_background::OWNER_SWITCH,
            get(crate::embedding_background::OWNER_SWITCH).as_deref(),
        )?;
        let tool_exec =
            crate::tool_runner::Families::parse(get(crate::tool_runner::SWITCH).as_deref())?;
        let chat_grants = crate::node_presence::parse_strict(
            crate::chat_grants::SWITCH,
            get(crate::chat_grants::SWITCH).as_deref(),
        )?;
        let node_presence_eager = crate::node_presence::parse_strict(
            crate::node_presence::EAGER_SWITCH,
            get(crate::node_presence::EAGER_SWITCH).as_deref(),
        )?;
        let model_library = crate::model_library::Handle::from_lookup(&get);
        let memory_v2 = crate::node_presence::parse_strict(
            crate::chat_graph::MEMORY_V2_SWITCH,
            get(crate::chat_graph::MEMORY_V2_SWITCH).as_deref(),
        )?;
        let autorouter_v2_shadow = crate::node_presence::parse_strict(
            crate::autorouter_shadow::SWITCH,
            get(crate::autorouter_shadow::SWITCH).as_deref(),
        )?;
        let brain_handover_v1 = crate::node_presence::parse_strict(
            crate::brain_harness::SWITCH,
            get(crate::brain_harness::SWITCH).as_deref(),
        )?;
        let brain_views_v1 = crate::node_presence::parse_strict(
            crate::brain_routes::VIEWS_SWITCH,
            get(crate::brain_routes::VIEWS_SWITCH).as_deref(),
        )?;
        let thinking_off_roles = parse_role_list(
            "NOEVIA_THINKING_OFF_ROLES",
            get("NOEVIA_THINKING_OFF_ROLES").as_deref(),
        )?;
        let framing_suggest_native = crate::node_presence::parse_strict(
            crate::chat_framing_suggest_native::SWITCH,
            get(crate::chat_framing_suggest_native::SWITCH).as_deref(),
        )?;
        let project_text_search = crate::node_presence::parse_strict(
            PROJECT_TEXT_SEARCH,
            get(PROJECT_TEXT_SEARCH).as_deref(),
        )?;
        let agents_feed =
            crate::node_presence::parse_strict(AGENTS_FEED, get(AGENTS_FEED).as_deref())?;
        let decide_speak_v1 =
            crate::node_presence::parse_strict(DECIDE_SPEAK_V1, get(DECIDE_SPEAK_V1).as_deref())?;
        if decide_speak_v1 {
            if !brain_handover_v1 || !agents_feed {
                return Err(format!(
                    "{DECIDE_SPEAK_V1}=1 requires {}=1 and {AGENTS_FEED}=1",
                    crate::brain_harness::SWITCH
                ));
            }
            autorouter::decide_speak::verify_compiled_constants().map_err(|_| {
                format!("{DECIDE_SPEAK_V1}: decide-speak constants mismatch at startup")
            })?;
        }
        let attention_waiting_room_v1 = crate::node_presence::parse_strict(
            ATTENTION_WAITING_ROOM_V1,
            get(ATTENTION_WAITING_ROOM_V1).as_deref(),
        )?;
        if attention_waiting_room_v1 {
            if !brain_handover_v1 || !agents_feed {
                return Err(format!(
                    "{ATTENTION_WAITING_ROOM_V1}=1 requires {}=1 and {AGENTS_FEED}=1",
                    crate::brain_harness::SWITCH
                ));
            }
            autorouter::attention::verify_compiled_constants().map_err(|_| {
                format!("{ATTENTION_WAITING_ROOM_V1}: attention constants mismatch at startup")
            })?;
        }
        let npu_attention_hook_v1 = crate::node_presence::parse_strict(
            NPU_ATTENTION_HOOK_V1,
            get(NPU_ATTENTION_HOOK_V1).as_deref(),
        )?;
        if npu_attention_hook_v1 && !attention_waiting_room_v1 {
            return Err(format!(
                "{NPU_ATTENTION_HOOK_V1}=1 requires {ATTENTION_WAITING_ROOM_V1}=1"
            ));
        }
        let npu_tool_gate_v1 =
            crate::node_presence::parse_strict(NPU_TOOL_GATE_V1, get(NPU_TOOL_GATE_V1).as_deref())?;
        let npu_s1_url = get(NPU_S1_URL)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| crate::npu_tool_gate::DEFAULT_NPU_S1_URL.to_string());
        let npu_s1_allowed_cidrs = if npu_tool_gate_v1 {
            let cidrs =
                crate::npu_tool_gate::parse_allowed_cidrs(get(NPU_S1_ALLOWED_CIDRS).as_deref())?;
            if crate::npu_tool_gate::validate_s1_origin(&npu_s1_url, &cidrs).is_err() {
                return Err(format!(
                    "{NPU_S1_URL} must be an IP-literal http(s)://ip:port origin in loopback or {NPU_S1_ALLOWED_CIDRS} when {NPU_TOOL_GATE_V1}=1"
                ));
            }
            cidrs
        } else {
            Vec::new()
        };
        let memory_identity_v1 = crate::node_presence::parse_strict(
            MEMORY_IDENTITY_V1,
            get(MEMORY_IDENTITY_V1).as_deref(),
        )?;
        if memory_identity_v1 {
            if !brain_handover_v1 || !agents_feed {
                return Err(format!(
                    "{MEMORY_IDENTITY_V1}=1 requires {}=1 and {AGENTS_FEED}=1",
                    crate::brain_harness::SWITCH
                ));
            }
            autorouter::memory_identity::verify_compiled_constants().map_err(|_| {
                format!("{MEMORY_IDENTITY_V1}: memory-identity constants mismatch at startup")
            })?;
        }
        let rhythm_tick_on =
            crate::node_presence::parse_strict(RHYTHM_TICK_V1, get(RHYTHM_TICK_V1).as_deref())?;
        let owner_tz: chrono_tz::Tz =
            if rhythm_tick_on || decide_speak_v1 || attention_waiting_room_v1 || memory_identity_v1
            {
                match get(RHYTHM_TICK_TZ).filter(|s| !s.is_empty()) {
                    None => chrono_tz::UTC,
                    Some(raw) => raw
                        .parse::<chrono_tz::Tz>()
                        .map_err(|_| format!("{RHYTHM_TICK_TZ}: invalid IANA timezone"))?,
                }
            } else {
                chrono_tz::UTC
            };
        let rhythm_tick = if rhythm_tick_on {
            if !brain_handover_v1 || !agents_feed {
                return Err(format!(
                    "{RHYTHM_TICK_V1}=1 requires {}=1 and {AGENTS_FEED}=1",
                    crate::brain_harness::SWITCH
                ));
            }
            autorouter::tick::verify_compiled_constants()
                .map_err(|_| format!("{RHYTHM_TICK_V1}: tick constants mismatch at startup"))?;
            let ws_raw = get(RHYTHM_TICK_WORKSPACE_ROOT)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    format!("{RHYTHM_TICK_V1}=1 requires {RHYTHM_TICK_WORKSPACE_ROOT}")
                })?;
            let ws_path = crate::agents_tick::validate_workspace_root_config(&ws_raw)
                .map_err(|_| format!("{RHYTHM_TICK_WORKSPACE_ROOT}: invalid workspace root"))?;
            let image = get(RHYTHM_TICK_IMAGE)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("{RHYTHM_TICK_V1}=1 requires {RHYTHM_TICK_IMAGE}"))?;
            crate::agents_tick::validate_pinned_container_image(&image)
                .map_err(|_| format!("{RHYTHM_TICK_IMAGE}: must be a pinned @sha256 image"))?;
            let user = get(RHYTHM_TICK_USER)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("{RHYTHM_TICK_V1}=1 requires {RHYTHM_TICK_USER}"))?;
            if user.len() > 128 || autorouter::tick::contains_control_chars(&user) {
                return Err(format!("{RHYTHM_TICK_USER}: invalid account identifier"));
            }
            let interval_secs = match get(RHYTHM_TICK_INTERVAL_SECS).filter(|s| !s.is_empty()) {
                None => crate::agents_tick::DEFAULT_RHYTHM_TICK_INTERVAL_SECS,
                Some(raw) => raw
                    .parse::<u64>()
                    .ok()
                    .filter(|&v| {
                        (crate::agents_tick::MIN_RHYTHM_TICK_INTERVAL_SECS
                            ..=crate::agents_tick::MAX_RHYTHM_TICK_INTERVAL_SECS)
                            .contains(&v)
                    })
                    .ok_or_else(|| {
                        format!(
                            "{RHYTHM_TICK_INTERVAL_SECS}: must be {}..={}",
                            crate::agents_tick::MIN_RHYTHM_TICK_INTERVAL_SECS,
                            crate::agents_tick::MAX_RHYTHM_TICK_INTERVAL_SECS
                        )
                    })?,
            };
            let tz = owner_tz;
            let instance_scope = match get(RHYTHM_TICK_INSTANCE).filter(|s| !s.is_empty()) {
                None => crate::agents_tick::DEFAULT_TICK_INSTANCE_SCOPE.to_owned(),
                Some(raw) => {
                    crate::agents_tick::validate_instance_scope(&raw)
                        .map_err(|_| format!("{RHYTHM_TICK_INSTANCE}: invalid instance scope"))?;
                    raw
                }
            };
            let executor = match get(RHYTHM_TICK_EXECUTOR_SOCKET).filter(|s| !s.is_empty()) {
                None => None,
                Some(sock_raw) => {
                    let sock_path = crate::agents_tick::validate_executor_socket_path(&sock_raw)
                        .map_err(|_| {
                            format!("{RHYTHM_TICK_EXECUTOR_SOCKET}: invalid executor socket path")
                        })?;
                    let tok_path = get(RHYTHM_TICK_EXECUTOR_TOKEN_FILE)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            format!(
                                "{RHYTHM_TICK_EXECUTOR_SOCKET} requires {RHYTHM_TICK_EXECUTOR_TOKEN_FILE}"
                            )
                        })?;
                    let token = crate::agents_tick::read_executor_token_file(&tok_path)
                        .map_err(|code| format!("{RHYTHM_TICK_EXECUTOR_TOKEN_FILE}: {code}"))?;
                    Some(crate::agents_tick::TickExecutorClientConfig::new(
                        sock_path, token,
                    ))
                }
            };
            let mut runner = crate::agents_tick::TickRunnerConfig::new(ws_path, image);
            runner.instance_scope = instance_scope;
            runner.decide_speak_v1 = decide_speak_v1;
            runner.executor = executor;
            Some(RhythmTickSettings {
                runner,
                user,
                tz,
                interval: std::time::Duration::from_secs(interval_secs),
            })
        } else {
            None
        };
        let ui_v2_default =
            crate::node_presence::parse_strict(UI_V2_DEFAULT, get(UI_V2_DEFAULT).as_deref())?;
        let node_presence = std::sync::Arc::new(crate::node_presence::NodePresence::new(
            &upstream.authority(),
        ));
        let model_manager = crate::model_manager_routes::Settings::from_lookup(&get);
        let model_manager_scan_native = crate::model_manager_scan::parse_switch(
            get(crate::model_manager_scan::SWITCH).as_deref(),
        )?;
        let model_facts_native = crate::model_facts_native::parse_switch(
            get(crate::model_facts_native::SWITCH).as_deref(),
        )?;
        let model_assignments_facts_native = crate::model_assignments_native::parse_switch(
            get(crate::model_assignments_native::SWITCH).as_deref(),
        )?;
        let machine_probes_native = crate::machine_probes_native::parse_switch(
            get(crate::machine_probes_native::SWITCH).as_deref(),
        )?;
        let download_tracker_native = crate::model_downloads_native::parse_switch(
            get(crate::model_downloads_native::SWITCH).as_deref(),
        )?;
        let model_state_forget_native = crate::model_maint::model_state::parse_forget_switch(
            get(crate::model_maint::model_state::FORGET_SWITCH).as_deref(),
        )?;
        // Under the scan switch the front skips Node's /internal/auto-roles/invalidate; that is only
        // safe when the front also serves /api/auto-roles (its model-read caches would go stale
        // under Node otherwise), so the two switches flip together.
        if model_manager_scan_native && !auto_roles_native {
            return Err(format!(
                "{} requires {}=1",
                crate::model_manager_scan::SWITCH,
                crate::auto_roles_routes::NATIVE_SWITCH
            ));
        }
        if model_manager_scan_native && !model_manager.on {
            return Err(format!(
                "{} requires {} not set to node",
                crate::model_manager_scan::SWITCH,
                crate::model_manager_routes::SWITCH
            ));
        }
        let research = std::sync::Arc::new(crate::research_routes::Research::new(
            crate::research_routes::Settings::from_lookup(
                &get,
                format!("http://{}", upstream.authority()),
            )?,
        )?);
        // #2516: the in-repo trial runner only with AUTOTUNE_RUNNER_IMPL=rust; otherwise auto-tune
        // runs through the autoengine (Core builds no auto-tuner either way).
        let autoengine = crate::autoengine_tune::build(&maint, &research, &get);
        let fallback = autoengine.is_none() && crate::autoengine_tune::selected(&get);
        let runner_get = |k: &str| {
            if fallback && k == "AUTOTUNE_RUNNER_IMPL" {
                Some("rust".to_owned())
            } else {
                get(k)
            }
        };
        let autotune = crate::autotune_runner::build(&maint, &research, &runner_get);
        let inference_budget = maint.inference_budget.clone();
        let system_one_deadline_ms = chat_prepare::system_one::decision_deadline_from_env(
            get(chat_prepare::system_one::DECISION_DEADLINE_ENV).as_deref(),
        )?;
        let front_only = match get(FRONT_ONLY).as_deref() {
            None | Some("") | Some("0") => false,
            Some("1") => true,
            Some(_) => return Err(format!("{FRONT_ONLY} must be unset, 0 or 1")),
        };
        let per_chat_model = server_features::parse_env(get(PER_CHAT_MODEL).as_deref())
            .map_err(|e| format!("{PER_CHAT_MODEL}: {e}"))?
            .unwrap_or(false);
        let ai_providers = server_features::parse_env(get(AI_PROVIDERS).as_deref())
            .map_err(|e| format!("{AI_PROVIDERS}: {e}"))?
            .unwrap_or(false);
        let ai_slots = server_features::parse_env(get(AI_SLOTS).as_deref())
            .map_err(|e| format!("{AI_SLOTS}: {e}"))?
            .unwrap_or(false);
        let ai_pane = server_features::parse_env(get(AI_PANE).as_deref())
            .map_err(|e| format!("{AI_PANE}: {e}"))?
            .unwrap_or(false);
        let memory_settings = server_features::parse_env(get(MEMORY_SETTINGS).as_deref())
            .map_err(|e| format!("{MEMORY_SETTINGS}: {e}"))?
            .unwrap_or(false);
        let gateway = crate::gateway::parse_switch(get(crate::gateway::SWITCH).as_deref())?;
        // The rate is read only when the gateway is on: a bad value must not stop a front that does not use it.
        let gateway_rpm = if gateway {
            crate::gateway::parse_rpm(get(crate::gateway::RPM).as_deref())?
        } else {
            crate::gateway::DEFAULT_RPM
        };
        let (gateway_max_wait_s, gateway_keepalive_ms, gateway_streams, gateway_account_rpm) =
            if gateway {
                crate::gateway::parse_chat_limits(&get)?
            } else {
                crate::gateway::default_chat_limits()
            };
        let (gateway_total_s, gateway_idle_s) = if gateway {
            crate::gateway::parse_deadlines(&get)?
        } else {
            (1800, 120)
        };
        // The gateway sends only on the agent lane, with that lane's own secret, to the inference gate (the
        // router address the front already uses): without both it would reach the engine in the default class.
        if gateway && !maint.gate.as_ref().is_some_and(|g| g.has_agent_token()) {
            return Err("NOEVIA_GATEWAY=1 needs the inference gate (MODEL_MANAGER_KIND=llamacpp) and INFERENCE_GATE_AGENT_TOKEN".into());
        }
        let cli_sign_in = server_features::parse_env(get(CLI_SIGN_IN).as_deref())
            .map_err(|e| format!("{CLI_SIGN_IN}: {e}"))?
            .unwrap_or(false);
        let native_workflows = server_features::parse_env(get(NATIVE_WORKFLOWS).as_deref())
            .map_err(|e| format!("{NATIVE_WORKFLOWS}: {e}"))?
            .unwrap_or(false);
        let cli_turns = server_features::parse_env(get(CLI_TURNS).as_deref())
            .map_err(|e| format!("{CLI_TURNS}: {e}"))?
            .unwrap_or(false);
        let hermes_diary_bridge = crate::hermes_diary_bridge::BridgeConfig::from_lookup(&get)?;
        let diary_persistent_grant = match get(DIARY_PERSISTENT_GRANT).as_deref() {
            None | Some("") | Some("0") => false,
            Some("1") => true,
            _ => return Err(format!("{DIARY_PERSISTENT_GRANT} must be 0 or 1")),
        };
        let diary_taint_scope =
            crate::hermes_diary_bridge::parse_taint_scope_mode(get(DIARY_TAINT_SCOPE).as_deref())?;
        let diary_taint_min_clear_hours = crate::hermes_diary_bridge::parse_min_clear_hours(
            get(DIARY_TAINT_MIN_CLEAR_HOURS).as_deref(),
        )?;
        let diary_background_jobs = crate::hermes_diary_bridge::parse_background_jobs(
            get(DIARY_BACKGROUND_JOBS).as_deref(),
        )?;
        let default_dep = crate::provider_deployment::deployment_from(&get);
        let default_provider_row = (default_dep.id.clone(), default_dep.row_for_classification());
        let cli_runner = crate::cli_provider_routes::RunnerPaths::from_env(
            get(CLI_RUNNER_SOCKET),
            get(CLI_RUNNER_KEY_FILE),
        );
        let workspace_n8n = match get(crate::workspace_proxy::N8N_ENV)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            None => None,
            Some(v) => Some(crate::workspace_proxy::Target::parse(&v)?),
        };
        let n8n_api_key = get("NOEVIA_N8N_API_KEY")
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .map(zeroize::Zeroizing::new);
        let workspace_n8n_login = match get(crate::workspace_proxy::N8N_LOGIN_FILE_ENV)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            None => None,
            Some(path) => {
                if workspace_n8n.is_none() {
                    return Err(format!(
                        "{}: needs {} to be set",
                        crate::workspace_proxy::N8N_LOGIN_FILE_ENV,
                        crate::workspace_proxy::N8N_ENV
                    ));
                }
                Some(crate::workspace_proxy::read_n8n_login_file(&path)?)
            }
        };
        let workspace_hermes = match get(crate::workspace_proxy::HERMES_ENV)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            None => None,
            Some(v) => Some(crate::workspace_proxy::Target::parse_named(
                crate::workspace_proxy::HERMES_ENV,
                &v,
            )?),
        };
        let workspace_hermes_token = match get(crate::workspace_proxy::HERMES_TOKEN_FILE_ENV)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            None => None,
            Some(path) => {
                if workspace_hermes.is_none() {
                    return Err(format!(
                        "{}: needs {} to be set",
                        crate::workspace_proxy::HERMES_TOKEN_FILE_ENV,
                        crate::workspace_proxy::HERMES_ENV
                    ));
                }
                Some(crate::workspace_proxy::read_token_file(&path)?)
            }
        };
        let workspace_ws_recheck = match get(crate::workspace_proxy::WS_RECHECK_ENV)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            None => std::time::Duration::from_secs(60),
            Some(v) => match v.parse::<u64>() {
                Ok(ms) if (10..=3_600_000).contains(&ms) => std::time::Duration::from_millis(ms),
                _ => {
                    return Err(format!(
                        "{}: want milliseconds between 10 and 3600000",
                        crate::workspace_proxy::WS_RECHECK_ENV
                    ))
                }
            },
        };
        let workspace_hermes_body_idle = match get(crate::workspace_proxy::HERMES_BODY_IDLE_ENV)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            None => crate::workspace_proxy::HERMES_BODY_IDLE_TIMEOUT,
            Some(v) => match v.parse::<u64>() {
                Ok(ms) if (10..=3_600_000).contains(&ms) => std::time::Duration::from_millis(ms),
                _ => {
                    return Err(format!(
                        "{}: want milliseconds between 10 and 3600000",
                        crate::workspace_proxy::HERMES_BODY_IDLE_ENV
                    ))
                }
            },
        };
        let workspace_novies_place = crate::novies_place_routes::parse_config(
            get(crate::novies_place_routes::ENABLE_ENV).as_deref(),
            get(crate::novies_place_routes::DIR_ENV).as_deref(),
        )?;
        let novie_screen = crate::novie_screen::Settings::read(&get)?;
        let novie_tab = crate::novie_tab::Settings::read(&get)?;
        if ai_slots && !ai_providers {
            return Err(format!("{AI_SLOTS}=1 requires {AI_PROVIDERS}=1"));
        }
        // Not an error: rolling aiProviders back must never stop the front from starting. The flag then publishes off.
        if ai_pane && !ai_providers {
            eprintln!("{AI_PANE}=1 without {AI_PROVIDERS}=1: the aiPane flag is published off");
        }
        let provider_status_interval_secs = match get(PROVIDER_STATUS_INTERVAL_SECS)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
        {
            None => 60,
            Some(v) => v
                .parse::<u64>()
                .map_err(|_| {
                    format!("{PROVIDER_STATUS_INTERVAL_SECS}: must be a whole number of seconds")
                })?
                .max(15),
        };
        let quota_hub = crate::quota_hub_routes::Hub::from_env(
            get(crate::quota_hub_routes::URL_ENV),
            get(crate::quota_hub_routes::TOKEN_FILE_ENV),
        );
        let missions = crate::missions_routes::Keeper::from_env(
            get(crate::missions_routes::URL_ENV),
            get(crate::missions_routes::TOKEN_FILE_ENV),
        );
        let missions_owner = get(crate::missions_routes::OWNER_ENV)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        if missions.is_some() && missions_owner.is_none() {
            eprintln!(
                "missions: {} is not set, so no account can use it",
                crate::missions_routes::OWNER_ENV
            );
        }
        Ok(Config {
            missions,
            missions_owner,
            quota_hub,
            system_one_deadline_ms,
            front_only,
            per_chat_model,
            ai_providers,
            ai_slots,
            ai_pane,
            memory_settings,
            gateway,
            gateway_rpm,
            gateway_max_wait_s,
            gateway_keepalive_ms,
            gateway_streams,
            gateway_account_rpm,
            gateway_total_s,
            gateway_idle_s,
            cli_sign_in,
            native_workflows,
            cli_turns,
            hermes_diary_bridge,
            diary_persistent_grant,
            diary_taint_scope,
            diary_taint_min_clear_hours,
            diary_background_jobs,
            default_provider_row,
            cli_runner,
            workspace_n8n,
            n8n_api_key,
            workspace_n8n_login,
            workspace_hermes,
            workspace_hermes_token,
            workspace_ws_recheck,
            workspace_hermes_body_idle,
            workspace_novies_place,
            novie_screen,
            novie_tab,
            provider_status_interval_secs,
            chat_executor,
            chat_prepare,
            chat_prepare_native,
            chat_bridges,
            chat_prepare_images: chat_prepare_images
                .then(|| std::sync::Arc::new(crate::native_retrieval::Retrieval::forced_on(&get))),
            model_decider,
            chat_saves,
            owner_loop: crate::owner_loop::Settings::from_lookup(&get, preloaded_signing_key)?,
            chat_routed_local,
            chat_providers,
            chat_egress,
            host,
            port,
            trust_proxy: get("TRUST_PROXY").as_deref() == Some("true"),
            trusted_proxies: server_account::proxies::TrustedProxies::from_lookup(&get)?,
            retrieval: std::sync::Arc::new(crate::native_retrieval::Retrieval::from_lookup(&get)?),
            research,
            approval_revocation: {
                let revoker = crate::approval_revocation::Revoker::new(
                    format!("http://{}", upstream.authority()),
                    get("NOEVIA_PROJECT_STORE_TOKEN"),
                );
                if approval_revoke {
                    revoker.with_node_absent(std::sync::Arc::clone(&node_presence))
                } else {
                    revoker
                }
            },
            turn_fence,
            code_relay,
            code_relay_local,
            chat_fence,
            approval_revoke,
            tool_exec,
            chat_grants,
            embedding_owner,
            node_presence_eager,
            thinking_off_roles,
            model_library,
            memory_v2,
            autorouter_v2_shadow,
            brain_handover_v1,
            brain_views_v1,
            framing_suggest_native,
            node_presence,
            turn_fence_node: (
                format!("http://{}", upstream.authority()),
                get("NOEVIA_PROJECT_STORE_TOKEN"),
            ),
            upstream,
            dist: get("NOEVIA_WEB_DIST")
                .filter(|d| !d.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("dist")),
            stamp_version: get("STAMP_VERSION").filter(|v| !v.is_empty()),
            code_net: crate::code_net::CodeNetSpec::parse(
                &get("COWORK_CODE_NET_ADDR").unwrap_or_default(),
            )?,
            data_dir: get("UI_DATA_DIR")
                .filter(|d| !d.is_empty())
                .map(PathBuf::from),
            account: get("UI_DATA_DIR")
                .filter(|d| !d.is_empty())
                .map(|d| server_account::Settings::from_lookup(&get, PathBuf::from(d))),
            auth,
            rust_auth,
            rust_projects,
            rust_usage,
            rust_storage_reads,
            rust_storage_browse,
            rust_sampling_settings,
            rust_reasoning_settings,
            rust_routing_mode,
            routing_feature_env,
            feature_context_env,
            rust_routing_default,
            rust_stats,
            models,
            plugin_directory: crate::plugin_directory_routes::Sources::from_lookup(&get),
            reranker: [
                "RERANK_BACKEND",
                "RERANK_BASE_URL",
                "RERANK_MODEL",
                "RERANK_API_KEY",
                "RERANK_TEI_MODEL",
                "RERANK_TEI_BASE_URL",
                "RERANK_LLAMACPP_BASE_URL",
                "RERANK_SHARED_ENGINE",
                "NOEVIA_FEATURE_RAG_RERANK",
                "INFERENCE_BASE_URL",
                "MODEL_MANAGER_BASE_URL",
                "LEMONADE_BASE_URL",
            ]
            .into_iter()
            .filter_map(|k| get(k).map(|v| (k.to_owned(), v)))
            .collect(),
            decision: crate::decision_settings_routes::Deployment::from_lookup(&get),
            framing: crate::chat_framing_native::Deployment::from_lookup(&get),
            #[cfg(feature = "rust-storage-reads")]
            mcp: crate::mcp_broker::Settings::from_lookup(&get),
            storage_qa_ca: get("NOEVIA_QA_STORAGE_CA")
                .filter(|p| !p.is_empty())
                .and_then(|p| std::fs::read(p).ok()),
            sizing,
            model_manager_scan: crate::model_manager_scan::Loader::from_lookup(&get)?,
            engine_containers: get("INFERENCE_ENGINE_CONTAINER")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            maint,
            calibration,
            autotune,
            autoengine,
            rust_export,
            project_store,
            code_egress: crate::code_egress::Settings::from_lookup(&get)?,
            code: {
                let mut code = crate::code_routes::Settings::from_lookup(&get);
                code.worktree_helper = crate::code_worktree_helper::Client::from_env_lookup(&get)?;
                // sbstndalton/noevia#4174: refuse Code spawn mode (CODE_HARNESS_COMMAND without
                // CODE_HARNESS_ENDPOINT) when a store secret exists unless explicitly opted in.
                let allow_unsafe_spawn = match get("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN").as_deref() {
                    None | Some("") | Some("0") => false,
                    Some("1") => true,
                    Some(_) => {
                        return Err(
                            "NOEVIA_ALLOW_UNSAFE_CODE_SPAWN must be unset, empty, 0 or 1; refusing to start"
                                .into(),
                        );
                    }
                };
                let has_spawn_cmd = code
                    .command
                    .as_deref()
                    .is_some_and(|c| !c.trim().is_empty());
                if has_spawn_cmd && !code.sandbox_available() && has_store_secret {
                    if allow_unsafe_spawn {
                        eprintln!(
                            "noevia-server: WARNING: NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1 allows Code spawn mode (CODE_HARNESS_COMMAND) alongside a project store secret; use CODE_HARNESS_ENDPOINT (socket mode) in production"
                        );
                    } else {
                        return Err(
                            "CODE_HARNESS_COMMAND without CODE_HARNESS_ENDPOINT (spawn mode) is refused when a project store secret is configured; use CODE_HARNESS_ENDPOINT (socket mode) in production, or set NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1 for local development only"
                                .into(),
                        );
                    }
                }
                code
            },
            browser: crate::browser_routes::Settings {
                refuse: browser_refuse,
                ..crate::browser_routes::Settings::from_lookup(&get)
            },
            task_facts: get(crate::task_routes::FACTS_SWITCH).as_deref() == Some("1"),
            kiwix: crate::kiwix_tools::Settings::from_lookup(&get),
            local_search: crate::local_search::Settings::from_lookup(&get)?,
            model_writes: crate::model_writes_routes::Settings::from_lookup(&get),
            embedding_admin: crate::embedding_admin_routes::Settings::from_lookup(&get),
            model_pull_hub: crate::model_pull_routes::Hub::default(),
            model_manager,
            model_manager_scan_native,
            model_facts_native,
            model_assignments_facts_native,
            machine_probes_native,
            host_identity_env: crate::inference_machines::HostIdentityEnv::from_lookup(&get),
            download_tracker_native,
            model_state_forget_native,
            framing_settings,
            auto_roles_native,
            inference_budget,
            project_text_search,
            agents_feed,
            rhythm_tick,
            decide_speak_v1,
            attention_waiting_room_v1,
            npu_attention_hook_v1,
            npu_tool_gate_v1,
            npu_s1_url,
            npu_s1_allowed_cidrs,
            memory_identity_v1,
            owner_tz,
            ui_v2_default,
            reasoning_defaults: server_reasoning_settings::read::Defaults::from_lookup(&get),
            start_id,
            rust_chatgpt_status,
            #[cfg(feature = "rust-chatgpt-status")]
            chatgpt_oauth: Some(crate::chatgpt_oauth_routes::Settings::from_lookup(
                &get, None,
            )),
            diary: server_diary::DiaryConfig::from_lookup(&get)?,
            chat_edge: crate::chat_edge::Settings::from_lookup(&get)?,
            google: crate::gdrive::Settings::from_lookup(&get),
            offsite: get("UI_DATA_DIR").filter(|d| !d.is_empty()).map(|d| {
                crate::offsite_settings::Settings::from_lookup(&get, std::path::PathBuf::from(d))
            }),
            usage_clock: server_usage::summary::Clock::system(&get),
            retired,
        })
    }
}

/// sbstndalton/noevia#2641: `node` gives this front's leases on Node's gate Node's own lose-at-margin
/// lifecycle and the settle driver (`model_maint::gate::Coverage`, read by `Maint::from_lookup`);
/// unset or anything else keeps today's coverage rules exactly.
pub const LEASE_COVERAGE: &str = "NOEVIA_RUST_LEASE_COVERAGE";

/// sbstndalton/noevia#2972: `rust` makes this front latch its own inference admission leases
/// (`model_maint::admission_latch`, crates/engine-admission `latch`), so a lease needs no call to Node's
/// `/internal/inference-admission/lease`; unset or anything else keeps Node's latch exactly as it is.
pub const ADMISSION_LATCH: &str = "NOEVIA_RUST_ADMISSION_LATCH";

/// sbstndalton/noevia#3208: the `^1$` switches whose readers only compare the value with `1` (or whose own
/// parser lets a misspelling fall back to off). An operator who writes `true`, `on`, ` 1` or `2` would otherwise get
/// the switch silently OFF, and believe it on. Unset, empty, `0` and `1` are the only readings; anything else
/// refuses startup, naming the variable only (never the value). Switches that already refuse a bad value in their
/// own parser (CHAT_PREPARE, AUTO_ROLES_NATIVE, BROWSER_REFUSE, FRAMING_SETTINGS, TURN_FENCE, CODE_RELAY, MODEL_MANAGER_SCAN,
/// CHAT_SAVES, USAGE_WRITES, INFERENCE_BUDGET, FRONT_ONLY) are not repeated here. MODEL_DECIDER is left out on purpose:
/// it is ON by default and a bad value fails closed to off with a log line (reviewed, its own test). A reader of a new `^1$` switch
/// that compares with `1` belongs in this list in the same change.
pub const STRICT_ONE_SWITCHES: &[&str] = &[
    "NOEVIA_RUST_INAPP_WRITES",
    "NOEVIA_RUST_STORAGE_TOOLS",
    "NOEVIA_RUST_MCP_CALLS",
    "NOEVIA_RUST_DRIVE_TOOLS",
    "NOEVIA_RUST_READ_FILE",
    "NOEVIA_RUST_INAPP_READS",
    "NOEVIA_RUST_CHAT_FACTS",
    "NOEVIA_RUST_CURRENT_TIME",
    "NOEVIA_RUST_BROWSER",
    "NOEVIA_RUST_EDIT_TARGET",
    "NOEVIA_RUST_LEGACY_WEBDAV",
    "NOEVIA_RUST_KIWIX_TOOLS",
    "NOEVIA_RUST_MCP_INTERNAL",
    "NOEVIA_RUST_RERANK_READ",
];

/// The refusal behind [`STRICT_ONE_SWITCHES`]: the first switch (in list order) with a reading other than unset,
/// empty, `0` or `1`. The message names the variable only.
/// A comma-separated list of role names (`fast,vision`): unset is `fast`, empty is none; a name must be lowercase
/// letters, digits, `_` or `-` (anything else refuses startup without echoing the value).
fn parse_role_list(key: &str, raw: Option<&str>) -> Result<Vec<String>, String> {
    let raw = raw.unwrap_or("fast");
    let mut out = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let ok = part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !ok {
            return Err(format!(
                "{key} must be a comma-separated list of role names"
            ));
        }
        out.push(part.to_owned());
    }
    Ok(out)
}

fn check_strict_switches(get: &impl Fn(&str) -> Option<String>) -> Result<(), String> {
    for key in STRICT_ONE_SWITCHES {
        if let Some(v) = get(key) {
            if !matches!(v.as_str(), "" | "0" | "1") {
                return Err(format!("{key} must be unset, 0 or 1"));
            }
        }
    }
    Ok(())
}

/// The deployment switches retired by sbstndalton/noevia#1071: the routes they moved are always
/// the front's. A leftover value only earns a warning.
pub const RETIRED_SWITCHES: &[&str] = &[
    "NOEVIA_RUST_PROJECT_WRITES",
    "NOEVIA_RUST_PROJECT_WRITES_CONFIRMED",
    "NOEVIA_RUST_AUTH",
    "NOEVIA_RUST_CHATGPT_STATUS",
    "NOEVIA_RUST_STORAGE_READS",
    "NOEVIA_RUST_STORAGE_BROWSE",
    "NOEVIA_RUST_EXPORT",
    "NOEVIA_RUST_USAGE",
    "NOEVIA_RUST_STATS",
    "NOEVIA_RUST_ROUTING_DEFAULT",
    "NOEVIA_RUST_SAMPLING_SETTINGS",
    "NOEVIA_RUST_REASONING_SETTINGS",
    "NOEVIA_RUST_ROUTING_MODE",
    "NOEVIA_RUST_PROJECTS",
    // Track R12: PUT /api/routing-default and GET /api/reasoning-settings, and POST
    // /api/admin/secrets/rotate, are always the front's (area-ps, Node off for these routes).
    "NOEVIA_RUST_SETTINGS_ROUTES",
    "NOEVIA_RUST_SECRETS_ROTATE",
    // Track R11: /api/embedding, every method, is always the front's (embedding_admin_routes.rs).
    "NOEVIA_RUST_EMBEDDING_ADMIN",
    // noevia-rs#690: the project catalogue is always the front's own (project_catalogue.rs).
    "NOEVIA_RUST_PROJECT_CATALOGUE",
];

/// The cargo features the permanent front routes need, and whether this build has each. The
/// web supervisor checks the same names in `--features` before starting either process.
pub const FRONT_ROUTE_FEATURES: &[(&str, bool)] = &[
    ("rust-project-writes", cfg!(feature = "rust-project-writes")),
    ("rust-chatgpt-status", cfg!(feature = "rust-chatgpt-status")),
    ("rust-storage-reads", cfg!(feature = "rust-storage-reads")),
    ("rust-storage-browse", cfg!(feature = "rust-storage-browse")),
    ("rust-export", cfg!(feature = "rust-export")),
    ("rust-free-chats", cfg!(feature = "rust-free-chats")),
    // The M4 project chat list (#1071): Node no longer answers it either.
    ("rust-project-chats", cfg!(feature = "rust-project-chats")),
    (
        "rust-routing-default",
        cfg!(feature = "rust-routing-default"),
    ),
    ("rust-stats", cfg!(feature = "rust-stats")),
    (
        "rust-reasoning-settings",
        cfg!(feature = "rust-reasoning-settings"),
    ),
    ("rust-routing-mode", cfg!(feature = "rust-routing-mode")),
];

fn retired_flags(get: &impl Fn(&str) -> Option<String>) -> Vec<&'static str> {
    RETIRED_SWITCHES
        .iter()
        .copied()
        .filter(|k| get(k).is_some())
        .collect()
}

fn is_loopback_or_any(host: &str) -> bool {
    match host.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => host == "localhost",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(|k| m.get(k).cloned())
    }

    const DATA: (&str, &str) = ("UI_DATA_DIR", "/data");

    #[test]
    fn node_defaults_and_names() {
        let c = cfg(&[("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9021"), DATA]).unwrap();
        assert_eq!(
            (c.host.as_str(), c.port, c.trust_proxy),
            ("0.0.0.0", 8021, false)
        );
        let c = cfg(&[
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9021/"),
            ("UI_HOST", "127.0.0.1"),
            ("UI_PORT", "18021"),
            ("TRUST_PROXY", "true"),
            DATA,
        ])
        .unwrap();
        assert_eq!(
            (c.host.as_str(), c.port, c.trust_proxy),
            ("127.0.0.1", 18021, true)
        );
        // Only the exact string "true" turns it on, as in Node.
        let c = cfg(&[
            ("NOEVIA_LEGACY_UPSTREAM", "http://[::1]:9021"),
            ("TRUST_PROXY", "TRUE"),
            DATA,
        ])
        .unwrap();
        assert!(!c.trust_proxy);
        assert_eq!(c.upstream.authority(), "[::1]:9021");
    }

    #[test]
    fn a_wrong_list_of_proxies_stops_the_start() {
        let with = |trust: &str, proxies: &str| {
            cfg(&[
                ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9021"),
                DATA,
                ("TRUST_PROXY", trust),
                ("NOEVIA_TRUSTED_PROXIES", proxies),
            ])
        };
        assert!(with("true", "").unwrap().trusted_proxies.is_none());
        let on = with("true", "192.0.2.10,192.0.2.20").unwrap();
        assert!(on.trusted_proxies.is_some());
        assert!(on.account.unwrap().limit_by_network);
        assert_eq!(
            with("true", "192.0.2.10,2").err().unwrap(),
            "NOEVIA_TRUSTED_PROXIES: entry 2 is not an IP address"
        );
        assert_eq!(
            with("false", "192.0.2.10").err().unwrap(),
            "NOEVIA_TRUSTED_PROXIES needs TRUST_PROXY=true"
        );
    }

    /// Chat executor slice 1: NOEVIA_RUST_CHAT_BRIDGES is strict (unset, empty or 0 off, exactly 1 on, anything
    /// else refuses the start), off changes nothing, and on includes the saves (the usage half still needs
    /// core's NOEVIA_RUST_USAGE_WRITES=1 beside it).
    #[test]
    fn chat_bridges_is_strict_off_by_default_and_includes_the_saves() {
        let up = ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9021");
        let c = cfg(&[up, DATA]).unwrap();
        assert!(!c.chat_bridges && !c.chat_saves.titles() && !c.chat_saves.usage());
        for off in ["", "0"] {
            let c = cfg(&[up, DATA, ("NOEVIA_RUST_CHAT_BRIDGES", off)]).unwrap();
            assert!(!c.chat_bridges && !c.chat_saves.titles(), "{off:?}");
        }
        let c = cfg(&[up, DATA, ("NOEVIA_RUST_CHAT_BRIDGES", "1")]).unwrap();
        assert!(c.chat_bridges && c.chat_saves.titles() && !c.chat_saves.usage());
        let c = cfg(&[
            up,
            DATA,
            ("NOEVIA_RUST_CHAT_BRIDGES", "1"),
            ("NOEVIA_RUST_USAGE_WRITES", "1"),
        ])
        .unwrap();
        assert!(c.chat_bridges && c.chat_saves.titles() && c.chat_saves.usage());
        // The saves switch alone does not turn the bridges on.
        let c = cfg(&[up, DATA, ("NOEVIA_RUST_CHAT_SAVES", "1")]).unwrap();
        assert!(!c.chat_bridges && c.chat_saves.titles());
        for bad in ["true", "on", "2", " 1", "1 ", "native"] {
            let err = cfg(&[up, DATA, ("NOEVIA_RUST_CHAT_BRIDGES", bad)]).unwrap_err();
            assert!(
                err.contains("NOEVIA_RUST_CHAT_BRIDGES must be"),
                "{bad:?}: {err}"
            );
        }
    }

    /// council p31-1: NOEVIA_RUST_CHAT_SAVES is strict. Unset, empty or 0 is off; 1 is on (the usage
    /// half only with core's NOEVIA_RUST_USAGE_WRITES=1 beside it); anything else refuses the start.
    #[test]
    fn chat_saves_is_off_by_default_and_a_bad_value_refuses_the_start() {
        let up = ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9021");
        let c = cfg(&[up, DATA]).unwrap();
        assert!(!c.chat_saves.titles() && !c.chat_saves.usage());
        let c = cfg(&[up, DATA, ("NOEVIA_RUST_USAGE_WRITES", "1")]).unwrap();
        assert!(!c.chat_saves.titles() && !c.chat_saves.usage());
        for off in ["", "0"] {
            let c = cfg(&[up, DATA, ("NOEVIA_RUST_CHAT_SAVES", off)]).unwrap();
            assert!(!c.chat_saves.titles(), "{off:?}");
        }
        let c = cfg(&[up, DATA, ("NOEVIA_RUST_CHAT_SAVES", "1")]).unwrap();
        assert!(c.chat_saves.titles() && !c.chat_saves.usage());
        let c = cfg(&[
            up,
            DATA,
            ("NOEVIA_RUST_CHAT_SAVES", "1"),
            ("NOEVIA_RUST_USAGE_WRITES", "1"),
        ])
        .unwrap();
        assert!(c.chat_saves.titles() && c.chat_saves.usage());
        for bad in ["true", "on", "2"] {
            let err = cfg(&[up, DATA, ("NOEVIA_RUST_CHAT_SAVES", bad)]).unwrap_err();
            assert!(
                err.contains("NOEVIA_RUST_CHAT_SAVES must be"),
                "{bad:?}: {err}"
            );
        }
    }

    /// sbstndalton/noevia#1071: Rust always owns sign-in and the account. NOEVIA_RUST_AUTH is
    /// retired: whatever it says (or when it is unset) the ownership is the same, and a leftover
    /// value is only reported.
    #[test]
    fn rust_auth_is_unconditional_and_its_old_switch_is_retired() {
        for v in [None, Some("1"), Some("0"), Some(""), Some("true")] {
            let mut pairs = vec![("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9021"), DATA];
            if let Some(v) = v {
                pairs.push(("NOEVIA_RUST_AUTH", v));
            }
            let c = cfg(&pairs).unwrap();
            assert_eq!(c.rust_auth, server_store::RustAuth::owned(), "{v:?}");
            assert!(c.auth.is_ok());
            assert_eq!(
                c.retired.contains(&"NOEVIA_RUST_AUTH"),
                v.is_some(),
                "{v:?}"
            );
            assert!(crate::FEATURES.contains(&"rust-auth"));
        }
    }

    #[test]
    fn rust_auth_refuses_to_start_without_a_data_dir_or_valid_auth() {
        let up = ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9021");
        for pairs in [
            vec![up],
            vec![up, ("UI_DATA_DIR", "")],
            vec![up, ("NOEVIA_RUST_AUTH", "1")],
        ] {
            let err = cfg(&pairs).unwrap_err();
            assert!(err.contains("UI_DATA_DIR is required"), "{err}");
        }
        let err = cfg(&[up, DATA, ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "maybe")]).unwrap_err();
        assert!(err.contains("invalid native auth environment"), "{err}");
    }

    /// sbstndalton/noevia#1071: Rust always owns the M4 project routes, the export and the
    /// project files. NOEVIA_RUST_PROJECTS is retired: whatever it says (or when it is unset) the
    /// ownership is the same, the front starts, and a leftover value is only reported.
    #[test]
    fn rust_projects_is_unconditional_and_its_old_switch_is_retired() {
        let up = ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9021");
        for v in [None, Some("1"), Some("0"), Some(""), Some("true")] {
            let mut pairs = vec![up, DATA];
            if let Some(v) = v {
                pairs.push(("NOEVIA_RUST_PROJECTS", v));
            }
            let c = cfg(&pairs).unwrap();
            assert_eq!(
                c.rust_projects,
                server_store::RustProjects::owned(),
                "{v:?}"
            );
            assert!(c.rust_export, "{v:?}");
            assert_eq!(c.switches(), crate::routes::Switches::default(), "{v:?}");
            assert_eq!(
                c.retired.contains(&"NOEVIA_RUST_PROJECTS"),
                v.is_some(),
                "{v:?}"
            );
            assert!(crate::FEATURES.contains(&"rust-projects"));
        }
    }

    #[test]
    fn refuses_bad_upstreams() {
        for bad in [
            "http://10.0.0.5:9021",
            "https://127.0.0.1:9021",
            "http://localhost:9021",
            "http://127.0.0.1",
            "http://127.0.0.1:0",
            "127.0.0.1:9021",
        ] {
            assert!(
                cfg(&[("NOEVIA_LEGACY_UPSTREAM", bad), DATA]).is_err(),
                "{bad}"
            );
        }
        assert!(cfg(&[DATA]).is_err());
        assert!(cfg(&[("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:8021"), DATA]).is_err());
        assert!(cfg(&[
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9021"),
            ("UI_PORT", "x"),
            DATA
        ])
        .is_err());
    }
}

/// sbstndalton/noevia#1071: the front read routes and the export have no switch of their own.
/// They are always the front's, and everything they need is a startup requirement.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod front_routes_tests {
    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(|k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()))
    }

    const UP: (&str, &str) = ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9");
    const DATA: (&str, &str) = ("UI_DATA_DIR", "/data");

    fn all_compiled() -> bool {
        FRONT_ROUTE_FEATURES.iter().all(|(_, on)| *on)
    }

    fn owned(c: &Config) -> [bool; 10] {
        [
            c.rust_usage,
            c.rust_storage_reads,
            c.rust_storage_browse,
            c.rust_sampling_settings.is_some(),
            c.rust_reasoning_settings.is_some(),
            c.rust_routing_mode.is_some(),
            c.rust_routing_default,
            c.rust_stats.is_some(),
            c.rust_export,
            c.rust_chatgpt_status.is_some(),
        ]
    }

    /// noevia-rs#687: the System One deadline is core main's: 250 by default, the env moves it
    /// inside 50..=2000, anything else refuses startup naming only the variable.
    /// sbstndalton/noevia#3208: a lenient `^1$` switch value other than unset, empty, 0 or 1 refuses startup,
    /// naming the variable only; no misspelling is a silent off.
    #[test]
    fn lenient_switches_refuse_a_misspelt_value_without_echoing_it() {
        for key in STRICT_ONE_SWITCHES {
            assert!(lookup(&[UP, DATA]).is_ok(), "{key}: unset");
            for ok in ["", "0", "1"] {
                assert!(lookup(&[UP, DATA, (key, ok)]).is_ok(), "{key}={ok:?}");
            }
            for bad in ["true", "on", "yes", "2", " 1", "1 ", "01", "secret-val-99"] {
                let err = lookup(&[UP, DATA, (key, bad)]).unwrap_err();
                assert!(err.contains(key), "{key}: {err}");
                if bad.len() > 3 {
                    assert!(!err.contains(bad), "{key}: echoed {bad:?}: {err}");
                }
            }
        }
    }

    #[test]
    fn front_only_is_strict_and_off_by_default() {
        assert!(!lookup(&[UP, DATA]).unwrap().front_only);
        for off in ["", "0"] {
            assert!(!lookup(&[UP, DATA, (FRONT_ONLY, off)]).unwrap().front_only);
        }
        assert!(lookup(&[UP, DATA, (FRONT_ONLY, "1")]).unwrap().front_only);
        for bad in ["true", "yes", " 1", "2"] {
            let err = lookup(&[UP, DATA, (FRONT_ONLY, bad)]).unwrap_err();
            assert!(err.contains(FRONT_ONLY) && !err.contains(&format!("'{bad}'")));
        }
    }

    #[test]
    fn system_one_deadline_is_cores_and_a_bad_value_refuses_startup() {
        let env = chat_prepare::system_one::DECISION_DEADLINE_ENV;
        assert_eq!(lookup(&[UP, DATA]).unwrap().system_one_deadline_ms, 250);
        for (v, want) in [("50", 50), ("2000", 2000), ("700", 700), ("00250", 250)] {
            assert_eq!(
                lookup(&[UP, DATA, (env, v)])
                    .unwrap()
                    .system_one_deadline_ms,
                want,
                "{v:?}"
            );
        }
        for v in [
            "", "49", "2001", "1.5", "-5", " 100", "1e3", "100ms", "123456",
        ] {
            let r = lookup(&[UP, DATA, (env, v)]);
            assert!(r.is_err(), "{v:?} was accepted");
            let e = r.err().unwrap_or_default();
            assert!(
                e.contains(env) && e.contains("refusing to start"),
                "{v:?}: {e}"
            );
            assert!(
                v.is_empty() || !e.contains(v),
                "{v:?}: the value is not echoed"
            );
        }
    }

    /// `NOEVIA_RUST_MODEL_DECIDER` is on when unset or 1, off for 0, and a value it cannot read (an empty one too)
    /// fails closed to off without refusing startup; it changes no other switch.
    #[test]
    fn model_decider_is_on_by_default_and_a_bad_value_fails_closed_to_off() {
        use crate::model_decider::Switch;
        let unset = lookup(&[UP, DATA]).unwrap();
        assert_eq!(unset.model_decider, Switch::On);
        for (v, want) in [
            ("1", Switch::On),
            ("0", Switch::Off),
            ("", Switch::Off),
            ("true", Switch::Off),
            ("on", Switch::Off),
            (" 1", Switch::Off),
            ("2", Switch::Off),
        ] {
            let c = lookup(&[UP, DATA, ("NOEVIA_RUST_MODEL_DECIDER", v)]).unwrap();
            assert_eq!(c.model_decider, want, "{v:?}");
            assert_eq!(c.chat_executor, unset.chat_executor, "{v:?}");
            assert_eq!(c.chat_prepare, unset.chat_prepare, "{v:?}");
            assert_eq!(c.switches(), unset.switches(), "{v:?}");
        }
    }

    /// Port worker 6: `NOEVIA_RUST_CHAT_PREPARE` is strict opt-in (unset/""/0 = off, 1 = on);
    /// any other value refuses startup without echoing the value, and `1` refuses split-brain
    /// startup when `NOEVIA_CHAT_EXECUTOR` is node.
    #[test]
    fn chat_prepare_native_is_strict_opt_in_and_refuses_split_brain() {
        let off = lookup(&[UP, DATA]).unwrap();
        assert!(!off.chat_prepare_native);
        for v in ["", "0", " 0 "] {
            let c = lookup(&[UP, DATA, ("NOEVIA_RUST_CHAT_PREPARE", v)]).unwrap();
            assert!(!c.chat_prepare_native, "{v:?}");
        }
        // Split-brain refusal: native prepare without native executor.
        let split = lookup(&[UP, DATA, ("NOEVIA_RUST_CHAT_PREPARE", "1")]).unwrap_err();
        assert!(split.contains("NOEVIA_RUST_CHAT_PREPARE"), "{split}");
        assert!(split.contains("NOEVIA_CHAT_EXECUTOR"), "{split}");
        // Allowed when executor is native or native:<id>.
        for exec in ["native", "native:qa-1"] {
            let c = lookup(&[
                UP,
                DATA,
                ("NOEVIA_CHAT_EXECUTOR", exec),
                ("NOEVIA_RUST_CHAT_PREPARE", "1"),
            ])
            .unwrap();
            assert!(c.chat_prepare_native, "{exec}");
        }
        // Invalid values refuse startup without echoing the value.
        for bad in ["true", "on", "native", "2", "secret-val-99"] {
            let err = lookup(&[
                UP,
                DATA,
                ("NOEVIA_CHAT_EXECUTOR", "native"),
                ("NOEVIA_RUST_CHAT_PREPARE", bad),
            ])
            .unwrap_err();
            assert!(err.contains("NOEVIA_RUST_CHAT_PREPARE"), "{err}");
            assert!(!err.contains(bad), "must not echo invalid value: {err}");
        }
    }

    #[test]
    fn chat_prepare_images_is_strict_opt_in_and_needs_native_prepare() {
        let base = [UP, DATA, ("NOEVIA_CHAT_EXECUTOR", "native")];
        let with = |extra: &[(&'static str, &'static str)]| {
            let mut all = base.to_vec();
            all.extend_from_slice(extra);
            lookup(&all)
        };
        assert!(with(&[]).unwrap().chat_prepare_images.is_none());
        for v in ["", "0", " 0 "] {
            let c = with(&[
                ("NOEVIA_RUST_CHAT_PREPARE", "1"),
                ("NOEVIA_RUST_CHAT_PREPARE_IMAGES", v),
            ])
            .unwrap();
            assert!(c.chat_prepare_images.is_none(), "{v:?}");
        }
        let c = with(&[
            ("NOEVIA_RUST_CHAT_PREPARE", "1"),
            ("NOEVIA_RUST_CHAT_PREPARE_IMAGES", "1"),
        ])
        .unwrap();
        assert_eq!(
            c.chat_prepare_images.as_ref().unwrap().mode,
            crate::native_retrieval::Mode::On
        );
        // The research switch stays what it was.
        assert_eq!(c.retrieval.mode, crate::native_retrieval::Mode::Off);
        let err = with(&[("NOEVIA_RUST_CHAT_PREPARE_IMAGES", "1")]).unwrap_err();
        assert!(
            err.contains("NOEVIA_RUST_CHAT_PREPARE_IMAGES")
                && err.contains("NOEVIA_RUST_CHAT_PREPARE=1"),
            "{err}"
        );
        for bad in ["true", "on", "2", "secret-val-99"] {
            let err = with(&[
                ("NOEVIA_RUST_CHAT_PREPARE", "1"),
                ("NOEVIA_RUST_CHAT_PREPARE_IMAGES", bad),
            ])
            .unwrap_err();
            assert!(err.contains("NOEVIA_RUST_CHAT_PREPARE_IMAGES"), "{err}");
            assert!(!err.contains(bad), "must not echo invalid value: {err}");
        }
    }

    /// Council p21-1: `NOEVIA_RUST_CHAT_ROUTED_LOCAL` is off unless it says 1, and a value it cannot read refuses
    /// startup; it changes no other switch.
    #[test]
    fn routed_local_is_off_by_default_and_a_bad_value_refuses_startup() {
        use crate::chat_native::RoutedLocal;
        let off = lookup(&[UP, DATA]).unwrap();
        assert_eq!(off.chat_routed_local, RoutedLocal::Off);
        for (v, want) in [
            ("", RoutedLocal::Off),
            ("0", RoutedLocal::Off),
            ("1", RoutedLocal::On),
        ] {
            let c = lookup(&[UP, DATA, ("NOEVIA_RUST_CHAT_ROUTED_LOCAL", v)]).unwrap();
            assert_eq!(c.chat_routed_local, want, "{v:?}");
            assert_eq!(c.chat_executor, off.chat_executor, "{v:?}");
            assert_eq!(c.switches(), off.switches(), "{v:?}");
        }
        for v in ["true", "on", "native"] {
            let err = lookup(&[UP, DATA, ("NOEVIA_RUST_CHAT_ROUTED_LOCAL", v)]).unwrap_err();
            assert!(
                err.contains("NOEVIA_RUST_CHAT_ROUTED_LOCAL"),
                "{v:?}: {err}"
            );
        }
    }

    /// noevia#2996 stage A2: `NOEVIA_RUST_CHAT_PROVIDERS` is off unless it says 1, and a value it cannot read
    /// refuses startup; it changes no other switch.
    #[test]
    fn chat_providers_is_off_by_default_and_a_bad_value_refuses_startup() {
        use crate::chat_native::ChatProviders;
        let off = lookup(&[UP, DATA]).unwrap();
        assert_eq!(off.chat_providers, ChatProviders::Off);
        for (v, want) in [
            ("", ChatProviders::Off),
            ("0", ChatProviders::Off),
            (" 0 ", ChatProviders::Off),
            ("1", ChatProviders::On),
            (" 1 ", ChatProviders::On),
        ] {
            let c = lookup(&[UP, DATA, ("NOEVIA_RUST_CHAT_PROVIDERS", v)]).unwrap();
            assert_eq!(c.chat_providers, want, "{v:?}");
            assert_eq!(c.chat_routed_local, off.chat_routed_local, "{v:?}");
            assert_eq!(c.chat_executor, off.chat_executor, "{v:?}");
            assert_eq!(c.switches(), off.switches(), "{v:?}");
        }
        for v in ["true", "on", "yes", "2"] {
            let err = lookup(&[UP, DATA, ("NOEVIA_RUST_CHAT_PROVIDERS", v)]).unwrap_err();
            assert!(err.contains("NOEVIA_RUST_CHAT_PROVIDERS"), "{v:?}: {err}");
            assert!(!err.contains(v), "must not echo the value: {err}");
        }
    }

    /// #844 PR-B: `NOEVIA_RUST_CHAT_EGRESS` is off unless it says 1; `1` needs the providers switch and a native
    /// executor; any other value refuses startup without repeating it; it changes no other switch.
    #[test]
    fn chat_egress_is_off_by_default_and_needs_providers_and_the_native_executor() {
        use crate::chat_native::{ChatEgress, ChatProviders};
        let off = lookup(&[UP, DATA]).unwrap();
        assert_eq!(off.chat_egress, ChatEgress::Off);
        for v in ["", "0", " 0 "] {
            let c = lookup(&[UP, DATA, ("NOEVIA_RUST_CHAT_EGRESS", v)]).unwrap();
            assert_eq!(c.chat_egress, ChatEgress::Off, "{v:?}");
            assert_eq!(c.chat_providers, off.chat_providers, "{v:?}");
            assert_eq!(c.switches(), off.switches(), "{v:?}");
        }
        let on = [
            UP,
            DATA,
            ("NOEVIA_CHAT_EXECUTOR", "native"),
            ("NOEVIA_RUST_CHAT_PROVIDERS", "1"),
            ("NOEVIA_RUST_CHAT_EGRESS", "1"),
        ];
        if cfg!(feature = "rust-storage-reads") {
            let c = lookup(&on).unwrap();
            assert_eq!(c.chat_egress, ChatEgress::On);
            assert_eq!(c.chat_providers, ChatProviders::On);
        }
        for missing in [
            [
                UP,
                DATA,
                ("NOEVIA_CHAT_EXECUTOR", "native"),
                ("NOEVIA_RUST_CHAT_EGRESS", "1"),
            ],
            [
                UP,
                DATA,
                ("NOEVIA_RUST_CHAT_PROVIDERS", "1"),
                ("NOEVIA_RUST_CHAT_EGRESS", "1"),
            ],
            [
                UP,
                DATA,
                ("NOEVIA_CHAT_EXECUTOR", "node"),
                ("NOEVIA_RUST_CHAT_EGRESS", "1"),
            ],
        ] {
            assert!(lookup(&missing).is_err(), "{missing:?}");
        }
        for v in ["true", "on", "yes", "2"] {
            let err = lookup(&[UP, DATA, ("NOEVIA_RUST_CHAT_EGRESS", v)]).unwrap_err();
            assert!(err.contains("NOEVIA_RUST_CHAT_EGRESS"), "{v:?}: {err}");
            assert!(!err.contains(v), "must not echo the value: {err}");
        }
    }

    #[test]
    fn the_default_build_lists_every_front_route_feature() {
        for (name, compiled) in FRONT_ROUTE_FEATURES {
            assert_eq!(crate::FEATURES.contains(name), *compiled, "{name}");
        }
        // rust-auth, rust-usage and rust-sampling-settings are in every build.
        assert!(crate::FEATURES.contains(&"rust-auth"));
        assert!(crate::FEATURES.contains(&"rust-usage"));
        assert!(crate::FEATURES.contains(&"rust-sampling-settings"));
    }

    #[test]
    fn the_front_owns_every_read_route_without_any_switch() {
        let enabled = lookup(&[UP, DATA]);
        if !all_compiled() {
            let err = enabled.unwrap_err();
            for (name, compiled) in FRONT_ROUTE_FEATURES {
                assert_eq!(
                    err.contains(&format!("needs compiled {name}")),
                    !compiled,
                    "{err}"
                );
            }
            return;
        }
        let c = enabled.unwrap();
        assert_eq!(owned(&c), [true; 10]);
        assert!(c.retired.is_empty());
        assert_eq!(
            c.rust_stats.as_ref().unwrap().kind(),
            server_stats::Kind::None
        );
    }

    #[test]
    fn a_leftover_retired_switch_never_changes_ownership() {
        if !all_compiled() {
            return;
        }
        for value in ["0", "1", "", "true"] {
            let mut on = vec![UP, DATA];
            for name in RETIRED_SWITCHES {
                on.push((name, value));
            }
            let c = lookup(&on).unwrap();
            assert_eq!(owned(&c), [true; 10], "{value:?}");
            assert_eq!(c.retired, RETIRED_SWITCHES.to_vec());
        }
    }

    /// noevia-rs#690: the catalogue switch is retired: a leftover value (live has =1) starts the front
    /// and is reported as retired, never refused as a strict switch.
    #[test]
    fn the_project_catalogue_switch_is_retired() {
        const KEY: &str = "NOEVIA_RUST_PROJECT_CATALOGUE";
        assert!(RETIRED_SWITCHES.contains(&KEY));
        assert!(!STRICT_ONE_SWITCHES.contains(&KEY));
        if !all_compiled() {
            return;
        }
        for value in ["1", "0", "yes"] {
            let c = lookup(&[UP, DATA, (KEY, value)]).unwrap();
            assert!(c.retired.contains(&KEY), "{value:?}");
        }
    }

    #[test]
    fn the_front_refuses_to_start_without_a_data_dir_or_valid_auth() {
        if !all_compiled() {
            return;
        }
        for pairs in [vec![UP], vec![UP, ("UI_DATA_DIR", "")]] {
            let err = lookup(&pairs).unwrap_err();
            assert!(err.contains("UI_DATA_DIR is required"), "{err}");
        }
        let err = lookup(&[UP, DATA, ("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "maybe")]).unwrap_err();
        assert!(err.contains("invalid native auth environment"), "{err}");
    }

    #[test]
    fn stats_engine_problems_refuse_startup() {
        let bad: [(Vec<(&str, &str)>, &str); 5] = [
            (
                vec![("MODEL_MANAGER_KIND", "ollama")],
                "unsupported MODEL_MANAGER_KIND",
            ),
            (
                vec![
                    ("MODEL_MANAGER_KIND", "llamacpp"),
                    ("MODEL_MANAGER_BASE_URL", "http://u:p@r:1"),
                ],
                "Invalid llama.cpp router URL",
            ),
            (
                vec![
                    ("MODEL_MANAGER_KIND", "llamacpp"),
                    ("MODEL_MANAGER_BASE_URL", "https://r:1"),
                ],
                "plain http",
            ),
            (
                vec![("LEMONADE_BASE_URL", "http://lemonade:8000")],
                "Lemonade",
            ),
            (
                vec![
                    ("MODEL_MANAGER_KIND", "Lemonade"),
                    ("MODEL_MANAGER_BASE_URL", "http://l:1"),
                ],
                "Lemonade",
            ),
        ];
        for (pairs, words) in bad {
            let mut on = vec![UP, DATA];
            on.extend(pairs);
            let err = lookup(&on).unwrap_err();
            assert!(err.contains(words), "{err}");
            assert!(err.contains("/api/stats"), "{err}");
        }
        if all_compiled() {
            let c = lookup(&[
                UP,
                DATA,
                ("MODEL_MANAGER_KIND", "llamacpp"),
                ("MODEL_MANAGER_BASE_URL", "http://router:8080/v1"),
            ])
            .unwrap();
            assert_eq!(
                c.rust_stats.as_ref().unwrap().kind(),
                server_stats::Kind::LlamaCpp
            );
        }
    }

    #[test]
    fn product_flags_are_validated_at_startup() {
        for (key, words) in [
            (
                "NOEVIA_FEATURE_CHATGPT_OAUTH",
                "NOEVIA_FEATURE_CHATGPT_OAUTH",
            ),
            ("NOEVIA_FEATURE_ROUTING_MODES", ""),
        ] {
            if all_compiled() {
                let err = lookup(&[UP, DATA, (key, "maybe")]).unwrap_err();
                assert!(err.contains(words), "{key}: {err}");
            }
        }
        if all_compiled() {
            let c = lookup(&[UP, DATA, ("NOEVIA_FEATURE_CHATGPT_OAUTH", " Off ")]).unwrap();
            assert_eq!(
                c.rust_chatgpt_status.as_ref().unwrap().feature_env,
                Some(false)
            );
            // The previous key never reaches Debug output.
            let c =
                lookup(&[UP, DATA, ("SECRETS_KEY_PREVIOUS", "synthetic-previous-key")]).unwrap();
            assert!(!format!("{c:?}").contains("synthetic-previous-key"));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod export_tests {
    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(|k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()))
    }

    const UP: (&str, &str) = ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9");
    const DATA: (&str, &str) = ("UI_DATA_DIR", "/data");
    const STORE_PORT: (&str, &str) = ("NOEVIA_PROJECT_STORE_PORT", "19021");
    const STORE_TOKEN: (&str, &str) = (
        "NOEVIA_PROJECT_STORE_TOKEN",
        "synthetic-store-token-0123456789abcdef",
    );
    const START: (&str, &str) = ("NOEVIA_START_ID", "0123456789abcdef0123456789abcdef");

    #[test]
    fn the_start_id_is_required_beside_node_and_checked_whenever_set() {
        // Beside Node (the store is configured): refused without one.
        let err = lookup(&[UP, DATA, STORE_PORT, STORE_TOKEN]).unwrap_err();
        assert!(err.contains("NOEVIA_START_ID is required"), "{err}");
        for bad in [
            "short",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcdef0",
            " 0123456789abcdef0123456789abcdef",
            "../../0123456789abcdef0123456789ab",
        ] {
            for pairs in [
                vec![UP, DATA, STORE_PORT, STORE_TOKEN, ("NOEVIA_START_ID", bad)],
                vec![UP, DATA, ("NOEVIA_START_ID", bad)],
            ] {
                let err = lookup(&pairs).unwrap_err();
                assert!(err.contains("32 lowercase hex"), "{bad}: {err}");
            }
        }
        if FRONT_ROUTE_FEATURES.iter().all(|(_, on)| *on) {
            let c = lookup(&[UP, DATA, STORE_PORT, STORE_TOKEN, START]).unwrap();
            assert_eq!(c.start_id.as_deref(), Some(START.1));
            // Without the store (a front run alone, as the replay tools do) it may be absent.
            assert_eq!(lookup(&[UP, DATA]).unwrap().start_id, None);
        }
    }

    #[test]
    fn project_store_runs_with_a_port_and_never_reads_the_retired_switch() {
        // No port: no store, whatever the retired switch says.
        for v in [None, Some("1"), Some("0")] {
            let mut pairs = vec![UP, DATA, STORE_TOKEN];
            if let Some(v) = v {
                pairs.push(("NOEVIA_RUST_PROJECT_STORE", v));
            }
            assert!(lookup(&pairs).unwrap().project_store.is_none(), "{v:?}");
        }
        for extra in [None, Some(("NOEVIA_RUST_PROJECT_STORE", "0"))] {
            let mut pairs = vec![UP, DATA, STORE_PORT, STORE_TOKEN, START];
            pairs.extend(extra);
            let c = lookup(&pairs).unwrap();
            assert_eq!(c.project_store.as_ref().unwrap().port, 19021);
            assert!(
                !format!("{:?}", c.project_store).contains("synthetic-store-token"),
                "the secret is never printed"
            );
        }
        // #1071: the retired projects switch is not needed (nor read) for the store.
        for v in ["0", "", "true"] {
            let c = lookup(&[
                UP,
                DATA,
                STORE_PORT,
                STORE_TOKEN,
                START,
                ("NOEVIA_RUST_PROJECTS", v),
            ])
            .unwrap();
            assert_eq!(c.project_store.as_ref().unwrap().port, 19021, "{v:?}");
        }
        for (missing, pairs) in [
            ("UI_DATA_DIR", vec![UP, STORE_PORT, STORE_TOKEN]),
            (
                "NOEVIA_PROJECT_STORE_PORT",
                vec![UP, DATA, STORE_TOKEN, ("NOEVIA_PROJECT_STORE_PORT", "0")],
            ),
            ("NOEVIA_PROJECT_STORE_TOKEN", vec![UP, DATA, STORE_PORT]),
            (
                "NOEVIA_PROJECT_STORE_TOKEN",
                vec![
                    UP,
                    DATA,
                    STORE_PORT,
                    ("NOEVIA_PROJECT_STORE_TOKEN", "short"),
                ],
            ),
        ] {
            let err = lookup(&pairs).unwrap_err();
            assert!(err.contains(missing), "{missing}: {err}");
        }
    }

    #[test]
    fn context_ownership_ignores_retired_values() {
        for value in ["", "0", "1", "true", " 1", "1 ", "hostile"] {
            let result = lookup(&[
                UP,
                DATA,
                ("NOEVIA_RUST_PROJECT_WRITES", value),
                ("NOEVIA_RUST_PROJECT_WRITES_CONFIRMED", value),
            ]);
            if !FRONT_ROUTE_FEATURES.iter().all(|(_, on)| *on) {
                let error = result.unwrap_err();
                assert!(error.contains("compiled"), "{error}");
                continue;
            }
            let c = result.unwrap();
            assert!(!c.switches().on("NOEVIA_RUST_PROJECT_WRITES"));
            assert!(c.retired.contains(&"NOEVIA_RUST_PROJECT_WRITES"));
            assert!(c.retired.contains(&"NOEVIA_RUST_PROJECT_WRITES_CONFIRMED"));
            for method in ["GET", "POST"] {
                assert_eq!(
                    crate::routes::dispatch_under(method, "/api/chats/c1/context", c.switches()),
                    Some(crate::routes::Native::Projects)
                );
            }
        }
    }

    #[test]
    fn inference_budget_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(lookup(&base).unwrap().inference_budget.is_none());
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::inference_budget::SWITCH, off));
            assert!(
                lookup(&pairs).unwrap().inference_budget.is_none(),
                "{off:?}"
            );
        }
        let mut on = base.to_vec();
        on.push((crate::inference_budget::SWITCH, "1"));
        assert!(crate::inference_budget::is_native(
            lookup(&on).unwrap().inference_budget.as_ref()
        ));
        for bad in [
            "true",
            "on",
            "yes",
            "native",
            "shadow",
            "2",
            " 1",
            "1 ",
            "secret-val",
        ] {
            let mut pairs = base.to_vec();
            pairs.push((crate::inference_budget::SWITCH, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(
                err.contains(crate::inference_budget::SWITCH),
                "{bad:?}: {err}"
            );
            assert!(
                !err.contains("secret-val"),
                "error must not echo switch value: {err}"
            );
        }
    }

    #[test]
    fn auto_roles_native_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().auto_roles_native);
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::auto_roles_routes::NATIVE_SWITCH, off));
            assert!(!lookup(&pairs).unwrap().auto_roles_native, "{off:?}");
        }
        let mut on = base.to_vec();
        on.push((crate::auto_roles_routes::NATIVE_SWITCH, "1"));
        assert!(lookup(&on).unwrap().auto_roles_native);
        for bad in ["true", "on", "yes", "2", " 1", "1 ", "rust"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::auto_roles_routes::NATIVE_SWITCH, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(
                err.contains(crate::auto_roles_routes::NATIVE_SWITCH),
                "{bad:?}: {err}"
            );
        }
    }

    #[test]
    fn model_manager_scan_switch_is_strict_off_by_default_and_requires_rust_proxy() {
        let base = [
            ("UI_DATA_DIR", "/data"),
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:8022"),
            ("PUBLIC_ORIGIN", "http://127.0.0.1:8021"),
        ];
        assert!(!lookup(&base).unwrap().model_manager_scan_native);
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::model_manager_scan::SWITCH, off));
            assert!(
                !lookup(&pairs).unwrap().model_manager_scan_native,
                "expected off for {off:?}"
            );
        }
        // Alone (auto-roles still served by Node) the scan switch refuses startup.
        let mut alone = base.to_vec();
        alone.push((crate::model_manager_scan::SWITCH, "1"));
        let err = lookup(&alone).unwrap_err();
        assert!(err.contains(crate::model_manager_scan::SWITCH), "{err}");
        assert!(
            err.contains(crate::auto_roles_routes::NATIVE_SWITCH),
            "{err}"
        );
        for ar_off in ["", "0"] {
            let mut pairs = alone.clone();
            pairs.push((crate::auto_roles_routes::NATIVE_SWITCH, ar_off));
            assert!(lookup(&pairs).is_err(), "auto-roles {ar_off:?} must refuse");
        }
        let mut on = base.to_vec();
        on.push((crate::model_manager_scan::SWITCH, "1"));
        on.push((crate::auto_roles_routes::NATIVE_SWITCH, "1"));
        assert!(lookup(&on).unwrap().model_manager_scan_native);
        for bad in ["true", "rust", "yes", "on", "2", "secret-val"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::model_manager_scan::SWITCH, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(
                err.contains(crate::model_manager_scan::SWITCH),
                "err must name switch: {err}"
            );
            assert!(!err.contains(bad), "err must not echo raw value: {err}");
        }
        let mut split = base.to_vec();
        split.push((crate::model_manager_scan::SWITCH, "1"));
        split.push((crate::auto_roles_routes::NATIVE_SWITCH, "1"));
        split.push((crate::model_manager_routes::SWITCH, "node"));
        let err = lookup(&split).unwrap_err();
        assert!(err.contains(crate::model_manager_scan::SWITCH), "{err}");
        assert!(err.contains(crate::model_manager_routes::SWITCH), "{err}");
    }

    #[test]
    fn model_facts_switch_is_strict_and_off_by_default() {
        let base = [
            ("UI_DATA_DIR", "/data"),
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:8022"),
            ("PUBLIC_ORIGIN", "http://127.0.0.1:8021"),
        ];
        assert!(!lookup(&base).unwrap().model_facts_native);
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::model_facts_native::SWITCH, off));
            assert!(!lookup(&pairs).unwrap().model_facts_native);
        }
        let mut on = base.to_vec();
        on.push((crate::model_facts_native::SWITCH, "1"));
        assert!(lookup(&on).unwrap().model_facts_native);
        for bad in ["true", "rust", "yes", "on", "2", "secret-val"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::model_facts_native::SWITCH, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(err.contains(crate::model_facts_native::SWITCH), "{err}");
            assert!(!err.contains(bad), "err must not echo raw value: {err}");
        }
    }

    #[test]
    fn slice2_switches_are_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        let read = |c: &Config| (c.chat_fence, c.approval_revoke, c.embedding_owner);
        assert_eq!(read(&lookup(&base).unwrap()), (false, false, false));
        let keys = [
            crate::turn_fence_routes::CHAT_FENCE_SWITCH,
            crate::approval_revocation::SWITCH,
            crate::embedding_background::OWNER_SWITCH,
        ];
        for (i, key) in keys.into_iter().enumerate() {
            for off in ["", "0"] {
                let mut pairs = base.to_vec();
                pairs.push((key, off));
                assert_eq!(
                    read(&lookup(&pairs).unwrap()),
                    (false, false, false),
                    "{key}={off:?}"
                );
            }
            let mut on = base.to_vec();
            on.push((key, "1"));
            let c = lookup(&on).unwrap();
            assert_eq!(read(&c), (i == 0, i == 1, i == 2), "{key}");
            for bad in ["true", "on", "2", " 1", "1 ", "01", "secret-val"] {
                let mut pairs = base.to_vec();
                pairs.push((key, bad));
                let err = lookup(&pairs).unwrap_err();
                assert!(err.contains(key), "{key}={bad:?}: {err}");
                assert!(
                    !err.contains("secret-val"),
                    "must not echo the value: {err}"
                );
            }
        }
    }

    #[test]
    fn rhythm_tick_switch_is_strict_off_by_default_and_validates_admin_config() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(lookup(&base).unwrap().rhythm_tick.is_none());

        // Garbage flag value refused without echoing secret.
        let mut bad = base.to_vec();
        bad.push((RHYTHM_TICK_V1, "secret-val"));
        let err = lookup(&bad).unwrap_err();
        assert!(err.contains(RHYTHM_TICK_V1));
        assert!(!err.contains("secret-val"));

        // Turning on without prerequisites or with unpinned image / forbidden root fails closed.
        let mut missing_prereqs = base.to_vec();
        missing_prereqs.push((RHYTHM_TICK_V1, "1"));
        assert!(lookup(&missing_prereqs).is_err());

        let valid_img =
            "python@sha256:f45f653bdb4fe612ace86462b88f185fbcd54d2a000bff80be87fc09e1605732";
        let mut bad_img = base.to_vec();
        bad_img.extend([
            (crate::brain_harness::SWITCH, "1"),
            (AGENTS_FEED, "1"),
            (RHYTHM_TICK_V1, "1"),
            (RHYTHM_TICK_WORKSPACE_ROOT, "/srv/noevia-workspace"),
            (RHYTHM_TICK_IMAGE, "python:3-alpine"),
            (RHYTHM_TICK_USER, "qa-admin"),
        ]);
        assert!(lookup(&bad_img).is_err());

        // R6-4: forbidden system roots (including dot/double-slash variants) and canonical Diary
        // obfuscations are rejected at startup.
        for bad_ws in [
            "/var/lib/noevia-diary",
            "/./etc/pam.d",
            "//etc//shadow",
            "/srv/%2564iary/workspace",
            "/srv/noevia/../../etc",
        ] {
            let mut bad_root = base.to_vec();
            bad_root.extend([
                (crate::brain_harness::SWITCH, "1"),
                (AGENTS_FEED, "1"),
                (RHYTHM_TICK_V1, "1"),
                (RHYTHM_TICK_WORKSPACE_ROOT, bad_ws),
                (RHYTHM_TICK_IMAGE, valid_img),
                (RHYTHM_TICK_USER, "qa-admin"),
            ]);
            assert!(
                lookup(&bad_root).is_err(),
                "startup config must reject workspace root {bad_ws:?}"
            );
        }

        // R6-4: interval below 5 minutes (300s) is rejected.
        let mut short_interval = base.to_vec();
        short_interval.extend([
            (crate::brain_harness::SWITCH, "1"),
            (AGENTS_FEED, "1"),
            (RHYTHM_TICK_V1, "1"),
            (RHYTHM_TICK_WORKSPACE_ROOT, "/srv/noevia-workspace"),
            (RHYTHM_TICK_IMAGE, valid_img),
            (RHYTHM_TICK_USER, "qa-admin"),
            (RHYTHM_TICK_INTERVAL_SECS, "299"),
        ]);
        assert!(lookup(&short_interval).is_err());

        // R6-4: invalid IANA timezone and invalid instance scope fail startup.
        let mut bad_tz = base.to_vec();
        bad_tz.extend([
            (crate::brain_harness::SWITCH, "1"),
            (AGENTS_FEED, "1"),
            (RHYTHM_TICK_V1, "1"),
            (RHYTHM_TICK_WORKSPACE_ROOT, "/srv/noevia-workspace"),
            (RHYTHM_TICK_IMAGE, valid_img),
            (RHYTHM_TICK_USER, "qa-admin"),
            (RHYTHM_TICK_TZ, "Mars/Olympus_Mons"),
        ]);
        assert!(lookup(&bad_tz).is_err());

        let mut bad_scope = base.to_vec();
        bad_scope.extend([
            (crate::brain_harness::SWITCH, "1"),
            (AGENTS_FEED, "1"),
            (RHYTHM_TICK_V1, "1"),
            (RHYTHM_TICK_WORKSPACE_ROOT, "/srv/noevia-workspace"),
            (RHYTHM_TICK_IMAGE, valid_img),
            (RHYTHM_TICK_USER, "qa-admin"),
            (RHYTHM_TICK_INSTANCE, "bad scope/.."),
        ]);
        assert!(lookup(&bad_scope).is_err());

        let mut valid_all = base.to_vec();
        valid_all.extend([
            (crate::brain_harness::SWITCH, "1"),
            (AGENTS_FEED, "1"),
            (RHYTHM_TICK_V1, "1"),
            (RHYTHM_TICK_WORKSPACE_ROOT, "/srv/./noevia-workspace//"),
            (RHYTHM_TICK_IMAGE, valid_img),
            (RHYTHM_TICK_USER, "qa-admin"),
            (RHYTHM_TICK_INTERVAL_SECS, "900"),
            (RHYTHM_TICK_TZ, "America/New_York"),
            (RHYTHM_TICK_INSTANCE, "prod-a"),
        ]);
        let parsed = lookup(&valid_all).unwrap().rhythm_tick.unwrap();
        assert_eq!(
            parsed.runner.workspace_root,
            PathBuf::from("/srv/noevia-workspace")
        );
        assert_eq!(parsed.runner.container_image, valid_img);
        assert_eq!(parsed.runner.instance_scope, "prod-a");
        assert_eq!(parsed.user, "qa-admin");
        assert!(
            parsed.runner.executor.is_none(),
            "unset executor socket keeps legacy local docker path"
        );

        // Sealed tick executor socket requires a valid token file and non-Diary socket path.
        let mut sock_no_tok = valid_all.clone();
        sock_no_tok.push((RHYTHM_TICK_EXECUTOR_SOCKET, "/run/tick-executor/tick.sock"));
        assert!(lookup(&sock_no_tok).is_err());

        let td = tempfile::tempdir().unwrap();
        let weak_tok = td.path().join("weak.tok");
        std::fs::write(&weak_tok, "too-short").unwrap();
        let mut sock_weak_tok = sock_no_tok.clone();
        sock_weak_tok.push((RHYTHM_TICK_EXECUTOR_TOKEN_FILE, weak_tok.to_str().unwrap()));
        assert!(lookup(&sock_weak_tok).is_err());

        let good_tok = td.path().join("good.tok");
        let secret = "s".repeat(48);
        std::fs::write(&good_tok, format!("{secret}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&good_tok, std::fs::Permissions::from_mode(0o640)).unwrap();
        }
        let mut bad_diary_sock = valid_all.clone();
        bad_diary_sock.extend([
            (RHYTHM_TICK_EXECUTOR_SOCKET, "/var/lib/noevia-diary/t.sock"),
            (RHYTHM_TICK_EXECUTOR_TOKEN_FILE, good_tok.to_str().unwrap()),
        ]);
        assert!(lookup(&bad_diary_sock).is_err());

        let mut valid_exec = valid_all.clone();
        valid_exec.extend([
            (RHYTHM_TICK_EXECUTOR_SOCKET, "/run/tick-executor/tick.sock"),
            (RHYTHM_TICK_EXECUTOR_TOKEN_FILE, good_tok.to_str().unwrap()),
        ]);
        let parsed_exec = lookup(&valid_exec).unwrap().rhythm_tick.unwrap();
        let exec = parsed_exec.runner.executor.unwrap();
        assert_eq!(
            exec.socket_path,
            PathBuf::from("/run/tick-executor/tick.sock")
        );
        assert!(!format!("{exec:?}").contains(&secret));
        assert_eq!(parsed.tz, chrono_tz::America::New_York);
        assert_eq!(parsed.interval, std::time::Duration::from_secs(900));
        assert!(!parsed.runner.decide_speak_v1);

        // Wave 4 Mechanic 2: NOEVIA_DECIDE_SPEAK_V1 is strict, off by default, requires prereqs.
        assert!(!lookup(&base).unwrap().decide_speak_v1);
        let mut bad_ds = base.to_vec();
        bad_ds.push((DECIDE_SPEAK_V1, "secret-ds-val"));
        let ds_err = lookup(&bad_ds).unwrap_err();
        assert!(ds_err.contains(DECIDE_SPEAK_V1));
        assert!(!ds_err.contains("secret-ds-val"));

        let mut ds_no_prereqs = base.to_vec();
        ds_no_prereqs.push((DECIDE_SPEAK_V1, "1"));
        assert!(lookup(&ds_no_prereqs).is_err());

        valid_all.push((DECIDE_SPEAK_V1, "1"));
        let parsed_ds = lookup(&valid_all).unwrap();
        assert!(parsed_ds.decide_speak_v1);
        assert_eq!(parsed_ds.owner_tz, chrono_tz::America::New_York);
        assert!(parsed_ds.rhythm_tick.unwrap().runner.decide_speak_v1);

        // r3-LOW-2: owner_tz is wired from NOEVIA_RHYTHM_TICK_TZ even when DECIDE_SPEAK_V1=1 without RHYTHM_TICK_V1.
        let mut ds_only_tz = base.to_vec();
        ds_only_tz.extend([
            (crate::brain_harness::SWITCH, "1"),
            (AGENTS_FEED, "1"),
            (DECIDE_SPEAK_V1, "1"),
            (RHYTHM_TICK_TZ, "America/New_York"),
        ]);
        let parsed_tz = lookup(&ds_only_tz).unwrap();
        assert_eq!(parsed_tz.owner_tz, chrono_tz::America::New_York);
        assert_eq!(lookup(&base).unwrap().owner_tz, chrono_tz::UTC);

        // Wave 4 Mechanic 3: NOEVIA_ATTENTION_WAITING_ROOM_V1 & NOEVIA_NPU_ATTENTION_HOOK_V1
        // are strict, default OFF, validate prereqs, and never echo invalid values.
        let base_cfg = lookup(&base).unwrap();
        assert!(!base_cfg.attention_waiting_room_v1);
        assert!(!base_cfg.npu_attention_hook_v1);

        let mut bad_attn = base.to_vec();
        bad_attn.push((ATTENTION_WAITING_ROOM_V1, "secret-attn-val"));
        let err_attn = lookup(&bad_attn).unwrap_err();
        assert!(err_attn.contains(ATTENTION_WAITING_ROOM_V1));
        assert!(!err_attn.contains("secret-attn-val"));

        let mut attn_no_prereq = base.to_vec();
        attn_no_prereq.push((ATTENTION_WAITING_ROOM_V1, "1"));
        assert!(lookup(&attn_no_prereq).is_err());

        let mut npu_no_attn = base.to_vec();
        npu_no_attn.extend([
            (crate::brain_harness::SWITCH, "1"),
            (AGENTS_FEED, "1"),
            (NPU_ATTENTION_HOOK_V1, "1"),
        ]);
        assert!(lookup(&npu_no_attn).is_err());

        let mut attn_ok = base.to_vec();
        attn_ok.extend([
            (crate::brain_harness::SWITCH, "1"),
            (AGENTS_FEED, "1"),
            (ATTENTION_WAITING_ROOM_V1, "1"),
            (RHYTHM_TICK_TZ, "America/New_York"),
        ]);
        let parsed_attn = lookup(&attn_ok).unwrap();
        assert!(parsed_attn.attention_waiting_room_v1);
        assert!(!parsed_attn.npu_attention_hook_v1);
        assert_eq!(parsed_attn.owner_tz, chrono_tz::America::New_York);

        attn_ok.push((NPU_ATTENTION_HOOK_V1, "1"));
        let parsed_npu = lookup(&attn_ok).unwrap();
        assert!(parsed_npu.attention_waiting_room_v1);
        assert!(parsed_npu.npu_attention_hook_v1);
        // Calibrated NPU web/tool gate (#4308): strict default-OFF flag ("", "0", "1", non-echoing Err)
        assert!(!base_cfg.npu_tool_gate_v1);
        let mut tg_empty = base.to_vec();
        tg_empty.push((NPU_TOOL_GATE_V1, ""));
        assert!(!lookup(&tg_empty).unwrap().npu_tool_gate_v1);
        let mut tg_zero = base.to_vec();
        tg_zero.push((NPU_TOOL_GATE_V1, "0"));
        assert!(!lookup(&tg_zero).unwrap().npu_tool_gate_v1);
        let mut tg_on = base.to_vec();
        tg_on.push((NPU_TOOL_GATE_V1, "1"));
        assert!(lookup(&tg_on).unwrap().npu_tool_gate_v1);
        let mut tg_bad = base.to_vec();
        tg_bad.push((NPU_TOOL_GATE_V1, "secret-tool-gate-val"));
        let err_tg = lookup(&tg_bad).unwrap_err();
        assert!(err_tg.contains(NPU_TOOL_GATE_V1));
        assert!(!err_tg.contains("secret-tool-gate-val"));
        let mut tg_ext = base.to_vec();
        tg_ext.push((NPU_TOOL_GATE_V1, "1"));
        tg_ext.push((NPU_S1_URL, "https://public.example.com"));
        let err_ext = lookup(&tg_ext).unwrap_err();
        assert!(err_ext.contains(NPU_S1_URL));
        assert!(err_ext.contains(NPU_S1_ALLOWED_CIDRS));
        assert!(!err_ext.contains("public.example.com"));

        // Hostname URLs (including *.local) are refused; strict IP-literal only.
        let mut tg_host = base.to_vec();
        tg_host.push((NPU_TOOL_GATE_V1, "1"));
        tg_host.push((NPU_S1_URL, "http://s1-router.local:18096")); // host-hygiene: allow local-hostname -- synthetic hostname refusal test
        assert!(lookup(&tg_host).is_err());

        // CGNAT /32 rejected when allowlist empty, accepted when explicitly allowlisted.
        let mut tg_cgnat_denied = base.to_vec();
        tg_cgnat_denied.push((NPU_TOOL_GATE_V1, "1"));
        tg_cgnat_denied.push((NPU_S1_URL, "http://100.64.1.2:18096")); // host-hygiene: allow cgnat-tailnet -- synthetic CGNAT allowlist refusal test
        assert!(lookup(&tg_cgnat_denied).is_err());

        let mut tg_cgnat_ok = base.to_vec();
        tg_cgnat_ok.push((NPU_TOOL_GATE_V1, "1"));
        tg_cgnat_ok.push((NPU_S1_URL, "http://100.64.1.2:18096")); // host-hygiene: allow cgnat-tailnet -- synthetic CGNAT allowlist accept test
        tg_cgnat_ok.push((NPU_S1_ALLOWED_CIDRS, "100.64.1.2/32")); // host-hygiene: allow cgnat-tailnet -- synthetic CGNAT CIDR test
        let ok_cfg = lookup(&tg_cgnat_ok).unwrap();
        assert_eq!(ok_cfg.npu_s1_allowed_cidrs.len(), 1);

        // Invalid CIDR refuses startup without echoing raw value.
        let mut tg_bad_cidr = base.to_vec();
        tg_bad_cidr.push((NPU_TOOL_GATE_V1, "1"));
        tg_bad_cidr.push((NPU_S1_ALLOWED_CIDRS, "secret-bad-cidr-val"));
        let err_cidr = lookup(&tg_bad_cidr).unwrap_err();
        assert!(err_cidr.contains(NPU_S1_ALLOWED_CIDRS));
        assert!(!err_cidr.contains("secret-bad-cidr-val"));

        // Wave 4 Mechanic 4: NOEVIA_MEMORY_IDENTITY_V1 is strict, default OFF, checks prereqs,
        // and never echoes invalid values in startup errors.
        assert!(!base_cfg.memory_identity_v1);
        let mut bad_mem = base.to_vec();
        bad_mem.push((MEMORY_IDENTITY_V1, "secret-mem-val"));
        let err_mem = lookup(&bad_mem).unwrap_err();
        assert!(err_mem.contains(MEMORY_IDENTITY_V1));
        assert!(!err_mem.contains("secret-mem-val"));

        let mut mem_no_prereq = base.to_vec();
        mem_no_prereq.push((MEMORY_IDENTITY_V1, "1"));
        assert!(lookup(&mem_no_prereq).is_err());

        let mut mem_ok = base.to_vec();
        mem_ok.extend([
            (crate::brain_harness::SWITCH, "1"),
            (AGENTS_FEED, "1"),
            (MEMORY_IDENTITY_V1, "1"),
            (RHYTHM_TICK_TZ, "America/New_York"),
        ]);
        let parsed_mem = lookup(&mem_ok).unwrap();
        assert!(parsed_mem.memory_identity_v1);
        assert_eq!(parsed_mem.owner_tz, chrono_tz::America::New_York);
    }

    #[test]
    fn agents_feed_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().agents_feed);
        let key = AGENTS_FEED;
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((key, off));
            assert!(!lookup(&pairs).unwrap().agents_feed, "{off:?}");
        }
        let mut on = base.to_vec();
        on.push((key, "1"));
        assert!(lookup(&on).unwrap().agents_feed);
        for bad in ["true", "on", "2", " 1", "1 ", "01", "secret-val"] {
            let mut pairs = base.to_vec();
            pairs.push((key, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(err.contains(key), "{bad:?}: {err}");
            assert!(
                !err.contains("secret-val"),
                "must not echo the value: {err}"
            );
        }
    }

    #[test]
    fn ui_v2_default_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().ui_v2_default);
        let key = UI_V2_DEFAULT;
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((key, off));
            assert!(!lookup(&pairs).unwrap().ui_v2_default, "{off:?}");
        }
        let mut on = base.to_vec();
        on.push((key, "1"));
        assert!(lookup(&on).unwrap().ui_v2_default);
        for bad in ["true", "on", "2", " 1", "1 ", "01", "secret-val"] {
            let mut pairs = base.to_vec();
            pairs.push((key, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(err.contains(key), "{bad:?}: {err}");
            assert!(
                !err.contains("secret-val"),
                "must not echo the value: {err}"
            );
        }
    }

    #[test]
    fn project_text_search_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().project_text_search);
        let key = PROJECT_TEXT_SEARCH;
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((key, off));
            assert!(!lookup(&pairs).unwrap().project_text_search, "{off:?}");
        }
        let mut on = base.to_vec();
        on.push((key, "1"));
        assert!(lookup(&on).unwrap().project_text_search);
        for bad in ["true", "on", "2", " 1", "1 ", "01", "secret-val"] {
            let mut pairs = base.to_vec();
            pairs.push((key, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(err.contains(key), "{bad:?}: {err}");
            assert!(
                !err.contains("secret-val"),
                "must not echo the value: {err}"
            );
        }
    }

    #[test]
    fn framing_suggest_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().framing_suggest_native);
        let key = crate::chat_framing_suggest_native::SWITCH;
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((key, off));
            assert!(!lookup(&pairs).unwrap().framing_suggest_native, "{off:?}");
        }
        let mut on = base.to_vec();
        on.push((key, "1"));
        assert!(lookup(&on).unwrap().framing_suggest_native);
        for bad in ["true", "on", "2", " 1", "01", "secret-val"] {
            let mut pairs = base.to_vec();
            pairs.push((key, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(err.contains(key), "{bad:?}: {err}");
            assert!(!err.contains("secret-val"), "{err}");
        }
    }

    #[test]
    fn memory_v2_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().memory_v2);
        let key = crate::chat_graph::MEMORY_V2_SWITCH;
        let mut on = base.to_vec();
        on.push((key, "1"));
        assert!(lookup(&on).unwrap().memory_v2);
        for bad in ["true", "on", "2", " 1", "01"] {
            let mut pairs = base.to_vec();
            pairs.push((key, bad));
            assert!(lookup(&pairs).unwrap_err().contains(key), "{bad:?}");
        }
    }

    #[test]
    fn brain_views_v1_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().brain_views_v1);
        let key = crate::brain_routes::VIEWS_SWITCH;
        let mut off = base.to_vec();
        off.push((key, "0"));
        assert!(!lookup(&off).unwrap().brain_views_v1);
        let mut on = base.to_vec();
        on.push((key, "1"));
        assert!(lookup(&on).unwrap().brain_views_v1);
        for bad in ["true", "on", "2", " 1", "01"] {
            let mut pairs = base.to_vec();
            pairs.push((key, bad));
            assert!(lookup(&pairs).unwrap_err().contains(key), "{bad:?}");
        }
    }

    #[test]
    fn brain_handover_v1_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().brain_handover_v1);
        let key = crate::brain_harness::SWITCH;
        let mut off = base.to_vec();
        off.push((key, "0"));
        assert!(!lookup(&off).unwrap().brain_handover_v1);
        let mut on = base.to_vec();
        on.push((key, "1"));
        assert!(lookup(&on).unwrap().brain_handover_v1);
        for bad in ["true", "on", "2", " 1", "01"] {
            let mut pairs = base.to_vec();
            pairs.push((key, bad));
            assert!(lookup(&pairs).unwrap_err().contains(key), "{bad:?}");
        }
    }

    #[test]
    fn autorouter_v2_shadow_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().autorouter_v2_shadow);
        let key = crate::autorouter_shadow::SWITCH;
        let mut on = base.to_vec();
        on.push((key, "1"));
        assert!(lookup(&on).unwrap().autorouter_v2_shadow);
        for bad in ["true", "on", "2", " 1", "01"] {
            let mut pairs = base.to_vec();
            pairs.push((key, bad));
            assert!(lookup(&pairs).unwrap_err().contains(key), "{bad:?}");
        }
    }

    #[test]
    fn thinking_off_roles_default_to_fast_and_refuse_junk() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert_eq!(lookup(&base).unwrap().thinking_off_roles, vec!["fast"]);
        let mut p = base.to_vec();
        p.push(("NOEVIA_THINKING_OFF_ROLES", "fast, vision"));
        assert_eq!(
            lookup(&p).unwrap().thinking_off_roles,
            vec!["fast", "vision"]
        );
        let mut p = base.to_vec();
        p.push(("NOEVIA_THINKING_OFF_ROLES", ""));
        assert!(lookup(&p).unwrap().thinking_off_roles.is_empty());
        let mut p = base.to_vec();
        p.push(("NOEVIA_THINKING_OFF_ROLES", "Fast;x"));
        assert!(lookup(&p)
            .unwrap_err()
            .contains("NOEVIA_THINKING_OFF_ROLES"));
    }

    #[test]
    fn node_presence_eager_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().node_presence_eager);
        let key = crate::node_presence::EAGER_SWITCH;
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((key, off));
            assert!(!lookup(&pairs).unwrap().node_presence_eager, "{off:?}");
        }
        let mut on = base.to_vec();
        on.push((key, "1"));
        assert!(lookup(&on).unwrap().node_presence_eager);
        for bad in ["true", "on", "2", " 1", "1 ", "01", "secret-val"] {
            let mut pairs = base.to_vec();
            pairs.push((key, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(err.contains(key), "{bad:?}: {err}");
            assert!(
                !err.contains("secret-val"),
                "must not echo the value: {err}"
            );
        }
    }

    #[test]
    fn turn_fence_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().turn_fence);
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::turn_fence_routes::SWITCH, off));
            assert!(!lookup(&pairs).unwrap().turn_fence, "{off:?}");
        }
        let mut on = base.to_vec();
        on.push((crate::turn_fence_routes::SWITCH, "1"));
        assert!(lookup(&on).unwrap().turn_fence);
        for bad in ["true", "on", "2", " 1", "1 ", "01", "secret-val"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::turn_fence_routes::SWITCH, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(
                err.contains(crate::turn_fence_routes::SWITCH),
                "{bad:?}: {err}"
            );
            assert!(
                !err.contains("secret-val"),
                "must not echo the value: {err}"
            );
        }
    }

    #[test]
    fn framing_settings_switch_is_strict_and_off_by_default() {
        let base = [
            ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
            ("UI_DATA_DIR", "/tmp"),
        ];
        assert!(!lookup(&base).unwrap().framing_settings);
        for off in ["", "0"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::framing_settings_routes::SWITCH, off));
            assert!(!lookup(&pairs).unwrap().framing_settings, "{off:?}");
        }
        let mut on = base.to_vec();
        on.push((crate::framing_settings_routes::SWITCH, "1"));
        assert!(lookup(&on).unwrap().framing_settings);
        for bad in ["true", "on", "yes", "2", " 1", "1 ", "rust", "secret-val"] {
            let mut pairs = base.to_vec();
            pairs.push((crate::framing_settings_routes::SWITCH, bad));
            let err = lookup(&pairs).unwrap_err();
            assert!(
                err.contains(crate::framing_settings_routes::SWITCH),
                "{bad:?}: {err}"
            );
            assert!(
                !err.contains("secret-val"),
                "error must not echo switch value: {err}"
            );
        }
    }

    #[test]
    fn project_store_accepts_token_from_file_and_guards_code_spawn_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let token_file = dir.path().join("store.token");
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        std::fs::write(&token_file, token).unwrap();
        std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let token_path = token_file.to_str().unwrap();

        let ok = lookup(&[
            UP,
            DATA,
            STORE_PORT,
            ("NOEVIA_PROJECT_STORE_TOKEN_FILE", token_path),
            START,
        ])
        .unwrap();
        assert_eq!(ok.project_store.as_ref().unwrap().token, token);
        assert_eq!(ok.turn_fence_node.1.as_deref(), Some(token));

        // Spawn mode without socket is refused whenever a store secret exists.
        let err = lookup(&[
            UP,
            DATA,
            STORE_PORT,
            ("NOEVIA_PROJECT_STORE_TOKEN_FILE", token_path),
            START,
            ("CODE_HARNESS_COMMAND", "opencode"),
        ])
        .unwrap_err();
        assert!(err.contains("CODE_HARNESS_ENDPOINT"), "{err}");
        assert!(err.contains("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1"), "{err}");

        // Socket mode wins and starts cleanly even with CODE_HARNESS_COMMAND also present.
        assert!(lookup(&[
            UP,
            DATA,
            STORE_PORT,
            ("NOEVIA_PROJECT_STORE_TOKEN_FILE", token_path),
            START,
            ("CODE_HARNESS_COMMAND", "opencode"),
            ("CODE_HARNESS_ENDPOINT", "code-sandbox:8030"),
        ])
        .is_ok());

        // Explicit local-dev opt-in allows spawn mode.
        assert!(lookup(&[
            UP,
            DATA,
            STORE_PORT,
            ("NOEVIA_PROJECT_STORE_TOKEN_FILE", token_path),
            START,
            ("CODE_HARNESS_COMMAND", "opencode"),
            ("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN", "1"),
        ])
        .is_ok());

        // Invalid opt-in value is refused.
        let bad = lookup(&[UP, DATA, ("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN", "true")]).unwrap_err();
        assert!(
            bad.contains("NOEVIA_ALLOW_UNSAFE_CODE_SPAWN must be"),
            "{bad}"
        );
    }
}
