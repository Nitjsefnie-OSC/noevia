//! noevia-server: the Rust front (full-Rust migration M1, docs/adr-0001-rust-and-repo-split.md
//! "Amendment 2026-10-10" in sbstndalton/noevia). It owns the routes contracts/http/routes.toml
//! gives to Rust and proxies every other request to Node ([`legacy_proxy`], deleted with Node).

pub mod account_routes;
pub mod admin_user_routes;
pub mod agent_schedules;
pub mod agents_attention;
pub mod agents_decide;
pub mod agents_memory;
pub mod agents_routes;
pub mod agents_runner;
pub mod agents_tick;
pub mod agents_tools;
#[cfg(feature = "rust-storage-reads")]
pub mod ai_machines_routes;
pub mod approval_registry;
pub mod approval_revocation;
pub mod auto_roles_routes;
pub mod autoengine_tune;
pub mod autorouter_shadow;
pub mod autotune_cancel_routes;
pub mod autotune_clear_routes;
pub mod autotune_guards;
pub mod autotune_queue_routes;
pub mod autotune_read_routes;
pub mod autotune_restore_routes;
pub mod autotune_resume_routes;
pub mod autotune_runner;
pub mod autotune_settings_routes;
pub mod autotune_snapshots;
pub mod autotune_untuned_routes;
pub mod brain_harness;
pub mod brain_mode_routes;
pub mod brain_routes;
pub mod browser_routes;
pub mod calibration_cancel_routes;
pub mod calibration_routes;
pub mod chat_activity;
pub mod gateway;
pub mod gateway_chat;
pub mod gateway_embed;
pub mod loop_window;
pub mod npu_tool_gate;
pub mod owner_loop;
pub mod store_token;
// sbstndalton/noevia-rs#843 R-c: `Authorization: Bearer <key>` built wiped and sent sensitive.
pub mod bearer;
pub mod chat_admission;
pub mod chat_bridges;
mod chat_card_answer;
pub mod chat_classify_native;
pub mod chat_decision_native;
pub mod chat_detach;
pub mod chat_edge;
pub mod chat_framing_native;
pub mod chat_grants;
pub mod chat_model;
// Track R14: core's toolbox chat facts built here (NOEVIA_RUST_CHAT_FACTS); part of the MCP discovery.
pub mod brain_path_deny;
#[cfg(feature = "rust-storage-reads")]
pub mod chat_facts_native;
pub mod chat_framing_suggest;
pub mod chat_framing_suggest_native;
pub mod chat_graph;
pub mod chat_mirror;
pub mod chat_native;
pub mod chat_prepare_native;
pub mod chat_prepare_shadow;
pub mod chat_sampling;
// noevia#2996 stage A2: a plain provider row's turn on the native executor (NOEVIA_RUST_CHAT_PROVIDERS).
#[cfg(feature = "rust-storage-reads")]
pub mod chat_provider;
pub mod chat_saves;
pub mod chat_tool_move_native;
pub mod chat_turn;
pub mod chat_wire;
#[cfg(feature = "rust-chatgpt-status")]
pub mod chatgpt_oauth_routes;
#[cfg(feature = "rust-chatgpt-status")]
pub mod chatgpt_status_routes;
pub mod cli_provider_routes;
pub mod cli_wipe_pending;
pub mod code_egress;
pub mod code_facts;
pub mod code_net;
pub mod code_relay;
pub mod code_routes;
pub mod code_worktree_helper;
pub mod config;
pub mod connector_routes;
// Track R5: the chat's get_current_time in the front (NOEVIA_RUST_CURRENT_TIME).
pub mod agent_status_routes;
pub mod code_harness_routes;
pub mod code_policy_routes;
pub mod current_time_tool;
pub mod decision_settings_routes;
pub mod decision_state;
pub mod delete_model;
pub mod diary_backup;
#[cfg(feature = "rust-storage-reads")]
pub mod diary_place;
pub mod diary_routes;
pub mod diary_tag_suggest;
pub mod document_workers;
pub mod edit_target_native;
pub mod embedding_admin_routes;
pub mod embedding_background;
pub mod engine_architectures;
pub mod engine_devices_routes;
pub mod engine_line;
pub mod export_routes;
pub mod extraction;
pub mod feature_context;
pub mod feature_context_native;
pub mod flows;
pub mod flows_routes;
pub mod framing_settings_routes;
pub mod gdrive;
pub mod gdrive_tools;
#[cfg(feature = "harness-client")]
pub mod harness_bridge;
pub mod health;
pub mod health_routes;
pub mod identity;
pub mod idle_unload_read;
#[cfg(feature = "rust-storage-reads")]
pub mod inapp_writes;
pub mod inference_budget;
pub mod inference_machines;
pub mod inference_queue;
pub mod js_pow;
pub mod kiwix_tools;
pub mod legacy_proxy;
#[cfg(feature = "rust-storage-reads")]
pub mod legacy_webdav;
pub mod live_state;
pub mod load_model;
pub mod load_wait;
pub mod local_search;
pub mod loop_adapter;
pub mod machine_probes_native;
pub mod machine_service;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_broker;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_call;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_directory;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_directory_routes;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_discovery;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_discovery_actor;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_discovery_backend;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_egress;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_internal_server;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_manifest;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_routes;
#[cfg(feature = "rust-storage-reads")]
pub mod mcp_tools;
pub mod model_assignments;
pub mod model_assignments_native;
pub mod model_decider;
pub mod model_downloads_native;
pub mod model_downloads_read;
pub mod model_facts_native;
pub(crate) mod model_files_fit;
pub mod model_library;
pub mod workspace_proxy;
mod workspace_token;
/// Seams for the integration tests of noevia#3551 only.
#[doc(hidden)]
pub mod model_files_fit_testing {
    /// What the installed list's last request cached for `model` (a map lookup).
    pub fn cached_mismatch(model: &str) -> bool {
        crate::model_files_fit::cached_mismatch(model)
    }
    /// Cache a Mismatch for `model`, as the installed list does when its projector does not fit.
    pub fn seed_mismatch(model: &str) {
        crate::model_files_fit::seed_mismatch(model);
    }
    /// noevia#3575: remember the architecture a list request or load decision found for `model`.
    pub fn seed_architecture(model: &str, arch: &str) {
        crate::model_files_fit::seed_architecture(model, arch);
    }
}
pub mod model_header_kind;
pub mod model_helpers_routes;
pub mod model_kind;
pub mod model_maint;
pub mod model_manager_routes;
pub mod model_manager_scan;
#[cfg(feature = "rust-storage-reads")]
pub mod model_prefs_routes;
pub mod model_pull_post;
pub mod model_pull_routes;
pub mod model_routes;
pub mod model_sizing;
pub mod model_state_routes;
pub mod model_writes_routes;
pub mod mods_describe_routes;
pub mod native_retrieval;
#[cfg(feature = "rust-storage-reads")]
pub mod nextcloud_routes;
pub mod offsite_engine;
pub mod offsite_mirror;
pub mod offsite_routes;
pub mod offsite_settings;
pub mod offsite_store;
pub mod plugin_directory_routes;
pub mod preset_read_routes;
pub mod project_catalogue;
pub mod project_config_routes;
// Track R13: the chat's read_project_file in the front (NOEVIA_RUST_READ_FILE).
pub mod project_file_read;
pub mod project_routes;
#[cfg(feature = "rust-storage-browse")]
pub mod project_storage_io;
pub mod project_store;
#[cfg(feature = "rust-storage-reads")]
pub mod provider_auth_routes;
pub mod provider_deployment;
#[cfg(feature = "rust-storage-reads")]
pub mod provider_discover;
pub mod provider_drivers;
pub mod provider_files;
#[cfg(feature = "rust-storage-reads")]
pub mod provider_key;
#[cfg(feature = "rust-storage-reads")]
pub mod provider_models_routes;
#[cfg(feature = "rust-storage-reads")]
pub(crate) mod provider_probe;
#[cfg(feature = "rust-storage-reads")]
pub mod provider_reseal;
#[cfg(feature = "rust-storage-reads")]
pub mod provider_routes;
#[cfg(feature = "rust-storage-reads")]
pub mod provider_status;
#[cfg(feature = "rust-storage-reads")]
pub mod provider_test_routes;
pub mod prune_missing;
pub mod public_pages;
pub mod quota_hub_routes;
pub mod reasoning_settings_routes;
pub mod reply;
pub mod reranker_routes;
pub mod reranker_settings;
pub mod research_routes;
mod residual_fallback;
pub mod retrieval_health;
pub mod routes;
pub mod routing_default_routes;
pub mod routing_mode_routes;
pub mod sampling_settings_routes;
#[cfg(feature = "rust-storage-reads")]
pub mod secrets_rotate_routes;
pub mod serve;
#[cfg(feature = "rust-storage-reads")]
pub mod slot_routes;
pub mod snapshot;
pub mod source_job_routes;
#[cfg(feature = "rust-storage-browse")]
pub mod source_storage_io;
pub mod specialist_runs;
pub mod specialists_routes;
pub mod static_files;
pub mod stats_routes;
#[cfg(feature = "rust-storage-browse")]
pub mod storage_browse_routes;
#[cfg(feature = "rust-storage-reads")]
pub mod storage_integration_routes;
#[cfg(feature = "rust-storage-reads")]
pub mod storage_metadata_worker;
#[cfg(feature = "rust-storage-reads")]
pub mod storage_read_routes;
// noevia#2858: the in-app storage file tools in the front (NOEVIA_RUST_STORAGE_TOOLS).
pub mod constitution_routes;
pub mod egress;
pub mod hermes_diary_bridge;
pub mod node_presence;
pub mod novie_door;
pub mod novie_hand;
pub mod novie_screen;
pub mod novie_tab;
pub mod novies_place_routes;
#[cfg(feature = "rust-storage-browse")]
pub mod storage_tools_call;
pub mod sweep_host;
pub mod task_routes;
#[cfg(feature = "rust-storage-reads")]
pub mod text_write_op;
pub mod tool_approval_routes;
pub mod tool_runner;
#[cfg(feature = "rust-storage-reads")]
pub mod toolbox_picker;
#[cfg(feature = "rust-storage-reads")]
pub mod toolbox_routes;
pub mod turn_fence;
pub mod turn_fence_routes;
pub mod turn_log;
pub mod upkeep;
pub mod usage_routes;
pub mod usage_writes;
pub mod web_address_routes;
pub mod web_chip_turns;
pub mod web_search_routes;
pub mod write_fence;

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{Method, Request, Response, StatusCode};
use axum::Router;
use std::sync::Arc;

/// What `noevia-server --features` lists, one per line.
/// `rust-auth`: this build answers sign-in and the account (M3), always (NOEVIA_RUST_AUTH is
/// retired, sbstndalton/noevia#1071); the web supervisor refuses to start without it, and Node
/// always refuses the account tables.
/// `rust-projects`: this build always answers a project's image routes (M4) and is the only writer
/// of projects.json; `rust-project-chats` and `rust-free-chats` (cargo features of those names): a
/// project's chat list and the free-chat list (`GET`/`POST /api/freechats`, free-chats.json). Their
/// switch NOEVIA_RUST_PROJECTS is retired (sbstndalton/noevia#1071): Node always refuses those
/// routes, so config.rs and the web supervisor refuse a build without any of them. `rust-stats` (cargo feature of that name): it answers
/// `GET /api/stats` under NOEVIA_RUST_STATS (#1650); the supervisor confirms it to Node
/// (NOEVIA_RUST_STATS_CONFIRMED), which then refuses that GET. `rust-export` (cargo feature of
/// that name): it answers `GET /api/export/conversations` under NOEVIA_RUST_EXPORT (#1315, with
/// rust-free-chats); the supervisor confirms it to Node
/// (NOEVIA_RUST_EXPORT_CONFIRMED), which then refuses that GET. `rust-chatgpt-status` (cargo
/// feature of that name): it answers `GET /api/providers/chatgpt` under NOEVIA_RUST_CHATGPT_STATUS
/// (#1373); the supervisor confirms it to Node (NOEVIA_RUST_CHATGPT_STATUS_CONFIRMED), which then
/// refuses that GET. `rust-project-writes` (cargo feature of that name): it answers the project
/// writes ported for sbstndalton/noevia#1264 (so far `GET`/`POST /api/chats/{chatId}/context`)
/// permanently (#1071); Node refuses these two methods without a deployment switch.
///
/// `rust-diary`: this build answers the Diary routes that are only a proxy and a policy
/// (`/api/diary/source`, `/today`, `/storage-import`, `/workspace-export`, `/workspace-import`;
/// sbstndalton/noevia#2185), permanently and with no switch. Node refuses them (core
/// rust-diary.cjs `RUST_DIARY_OWNED`), so the web supervisor must refuse a front without it.
///
/// `rust-diary-routes`: this build also answers the rest of the Diary routes the web client names
/// except the local exchange (sbstndalton/noevia#2206): `/api/diary` (nothing), `/api/diary/context`,
/// `/api/diary/exchanges`, `/api/diary/storage-status`, `/api/diary-connector` and
/// `/api/profile/diary-connectors[/{id}]`. It is the only writer of `diary_connectors` and reads the
/// running-exchange set Node publishes (`diary-conversations/active.json`). Node refuses them (core
/// rust-diary-routes.cjs `RUST_DIARY_ROUTES_OWNED`), so the web supervisor pairs them.
///
/// `rust-diary-local-exchange`: this build answers `/api/diary/local-exchange` (every method; a POST
/// relays the companion exchange, streamed or not). The inference maintenance gate it holds stays
/// Node's (the `llm:` budget chat shares is this front's since chat port S6, chat_edge.rs): the front
/// takes the gate with an inference-admission lease
/// (`{ diaryExchange: { user } }`) that only a Core with that ask grants. Node refuses the route (core
/// rust-diary-local-exchange.cjs `RUST_DIARY_LOCAL_EXCHANGE_OWNED`), so the web supervisor pairs them.
///
/// `rust-model-reads`: this build answers `GET /api/models/capabilities` and `GET
/// /api/models/hardware` (sbstndalton/noevia#2187), permanently and with no switch. Node refuses
/// those two GETs (core rust-models.cjs `RUST_MODELS_OWNED`), so the web supervisor must refuse a
/// front without it beside such a Core, and a front with it beside an older Core.
///
/// `rust-project-reads`: this build answers `GET /api/projects/{id}/sources/text`, `GET
/// /api/projects/{id}/documents/original` and `GET /api/projects/{id}/uploads/original`
/// (sbstndalton/noevia#2191), permanently and with no switch. Node refuses those GETs (core
/// rust-project-reads.cjs `RUST_PROJECT_READS_OWNED`), so the web supervisor must refuse a front
/// without it beside such a Core, and a front with it beside an older Core.
///
/// `rust-project-lifecycle`: this build answers `POST /api/projects` and `DELETE
/// /api/projects/{projectId}` (sbstndalton/noevia#2191 round 2), permanently and with no switch,
/// and writes the index outbox (`users/<id>/index-outbox.db`) core's executor drains. Node refuses
/// those routes (core rust-project-lifecycle.cjs `RUST_PROJECT_LIFECYCLE_OWNED`) and publishes the
/// toolbox catalogue a create reads (`project-catalogue.json`), so the web supervisor must refuse a
/// front without it beside such a Core, and a front with it beside an older Core.
/// `rust-public-pages`: this build answers `GET|HEAD /about` and `/privacy` and every method of
/// `/device` (sbstndalton/noevia#2190); `rust-plugin-directory`: `/api/plugins/directory`. Both are
/// permanent with no switch; Node refuses them (core rust-public-pages.cjs and
/// rust-plugin-directory.cjs), so the web supervisor pairs each with its Core marker.
///
/// `rust-decision-settings`: this build answers every method of `/api/admin/decision-settings`
/// and `/test` and is the single writer of the `decision:configuration` row
/// (sbstndalton/noevia#2190); Node re-reads that row per decision and refuses the routes (core
/// rust-decision-settings.cjs `RUST_DECISION_SETTINGS_OWNED`), so the supervisor pairs them.
///
/// `rust-vault-mirror-preferences`: this build answers `GET|PUT /api/chat-vault-mirror/preferences`
/// natively (server-account vault_mirror) and nudges its own mirror schedule when a save turns the
/// mirror on; the paired core refuses that path (rust-vault-mirror-preferences.cjs
/// `RUST_VAULT_MIRROR_PREFERENCES_OWNED`).
/// `rust-chat-mirror-v1`: this build reads every active account's chat change journal in process and
/// owns the Diary mirror schedule (chat_mirror.rs, crate chat-mirror-sched); the paired
/// core keeps only its work executor and nudges the schedule over the project store (core
/// rust-chat-mirror.cjs `RUST_CHAT_MIRROR_OWNED`). Both processes must carry it: a front without it
/// beside this core leaves the journal unread, a core without it beside this front runs a second schedule.
/// `rust-storage-integrations`: this build answers `POST /api/integrations/storage/folder`,
/// `/test` and `/nextcloud/{start,poll,cancel}` (sbstndalton/noevia#2190): it owns the pending
/// Nextcloud sign-ins (`nextcloud-login-flows.json`), saves a completed sign-in's storage row and
/// writes the login proofs Node's storage latch re-reads. Node refuses those five POSTs (core
/// rust-storage-integrations.cjs `RUST_STORAGE_INTEGRATIONS_OWNED`), so the supervisor pairs them.
/// `rust-storage-connection`: this build also answers `PUT /api/integrations/storage` and is the
/// single writer of the `storage_connections` row (sbstndalton/noevia#2190 round 4), including the
/// legacy WebDAV setup Node asks for through the internal store (`/v1/storage/legacy-webdav`). The
/// paired core refuses the PUT (rust-storage-connection.cjs `RUST_STORAGE_CONNECTION_OWNED`) and
/// its database guard refuses every Node write of the table but the same-plaintext reseal.
/// `rust-provider-test`: this build answers `POST /api/providers/test` (provider_test_routes.rs,
/// sbstndalton/noevia#2190 round 4), reading the stored rows from disk for the key it may reuse;
/// the paired core refuses it (rust-provider-test.cjs `RUST_PROVIDER_TEST_OWNED`).
/// `rust-chatgpt-oauth`: this build is Sign in with ChatGPT's token broker (chatgpt_oauth_routes.rs,
/// sbstndalton/noevia#2190 round 5): it answers the device sign-in and the account's model list,
/// is the only writer of `chatgpt_oauth_tokens`, and hands Node's chat access tokens over the
/// internal store (`/v1/chatgpt/*`); the paired core refuses the routes
/// (rust-chatgpt-oauth.cjs `RUST_CHATGPT_OAUTH_OWNED`) and every Node write of the table.
/// `rust-provider-models`: this build answers `/api/providers/{id}/models` (provider_models_routes.rs,
/// round 5): the stored rows read from disk, the per-account cache, a ChatGPT row through the broker;
/// the paired core refuses it (rust-provider-models.cjs `RUST_PROVIDER_MODELS_OWNED`).
/// `rust-providers`: this build answers `GET|POST /api/providers`, `PUT|DELETE /api/providers/{id}`
/// and `DELETE /api/providers/chatgpt` (provider_routes.rs, sbstndalton/noevia#2190 round 6) and is
/// the only writer of `providers.json` and `shared-providers.json`, including the ChatGPT row the
/// token broker writes when a sign-in is saved; Node re-reads the private rows by their file
/// signal and saves only its seal-on-load migration, through the project store. The paired core
/// refuses these methods (rust-providers.cjs `RUST_PROVIDERS_OWNED`).
/// `rust-providers-reseal`: this build re-seals the provider keys in those two files on the internal
/// store, `POST /v1/providers/reseal` (provider_reseal.rs, one pass per file under its lock with the
/// current and the previous key), which core's secrets rotation (rust-providers-reseal.cjs) calls in
/// place of rewriting the files itself; the pair is checked like `rust-providers`.
///
/// `rust-google-drive`: this build is Google Drive's token authority (gdrive.rs, sbstndalton/noevia#2190
/// round 7): the per-account device sign-in, the sealed refresh tokens (`google-drive-users/<id>.sealed`)
/// and the off-site backup's slot (`google-drive.sealed`), and the refresh. Node's Drive chat tools ask it
/// for access tokens over the internal store (`/v1/gdrive/*`) and never see a refresh token. It answers
/// `POST /api/connectors/gdrive/{connect,disconnect}` and `PUT .../{policy,backup-copy}`
/// (connector_routes.rs) and is the single writer of `tool_policies`; the paired core refuses them
/// (rust-google-drive.cjs `RUST_GOOGLE_DRIVE_OWNED`).
/// `rust-offsite-backup`: this build runs the off-site backup (offsite_*.rs): the eight
/// `/api/admin/offsite-backup` routes, the jobs, the nightly schedule (outside the appdata and NAS
/// windows), the status file and the snapshot store; the paired core refuses the routes
/// (rust-offsite-backup.cjs `RUST_OFFSITE_BACKUP_OWNED`) and has no backup code.
/// `rust-health`: this build answers `GET /api/health` (health_routes.rs, sbstndalton/noevia#2190
/// close-out): the default provider and the Diary sidecar it probes itself, retrieval from the
/// `rag-status.json` snapshot Node publishes. `rust-auto-roles`: `GET /api/auto-roles`
/// (auto_roles_routes.rs; persistence is native) from `auto-roles.json` and the
/// `auto-roles-snapshot.json` Node publishes. `rust-auto-roles-write` adds PUT and native deletion cleanup. `rust-specialists`: the
/// six /api/specialists and /api/spaces routes (specialists_routes.rs, sbstndalton/noevia#2446); no Node counterpart exists, so no
/// core marker pairs with it. `rust-workspace`: `GET /api/workspace`
/// (sbstndalton/noevia#2191 close-out), with the delete-old-chats sweep and the orphan chat-context
/// cleanup it runs. The paired core refuses each (rust-health.cjs `RUST_HEALTH_OWNED`,
/// rust-auto-roles.cjs `RUST_AUTO_ROLES_OWNED`, rust-workspace.cjs `RUST_WORKSPACE_OWNED`) and
/// publishes the snapshots, so the supervisor pairs each capability with its marker.
///
/// `rust-mcp-credentials`: this build is the broker of the MCP server credentials (mcp_broker.rs,
/// mcp_routes.rs, sbstndalton/noevia#2202). It answers `GET /api/mcp-keys/servers`, `PUT|DELETE
/// /api/mcp-keys/{id}`, `GET /api/mcp-oauth/servers`, `POST /api/mcp-oauth/{id}/connect`, `DELETE
/// /api/mcp-oauth/{id}` and the sign-in callback, is the only writer of `mcp_oauth_tokens`,
/// `mcp_oauth_clients` and `directory_mcp_user_keys`, hands Node's chat access tokens and key
/// headers per call over the internal store (`/v1/mcp/*`), publishes who is ready in
/// `mcp-credential-state.json` and re-seals the three tables for a secrets rotation. The paired
/// core refuses the routes (rust-mcp-credentials.cjs `RUST_MCP_CREDENTIALS_OWNED`) and every Node
/// write of the tables.
///
/// `rust-mcp-directory`: this build owns the admin MCP directory (mcp_directory.rs,
/// mcp_directory_routes.rs, sbstndalton/noevia#2202 round 2): `GET|POST /api/admin/mcp-directory`,
/// `POST .../custom` and `.../custom/preview`, `PUT .../{id}/keys` and `.../{id}/oauth-client`, `DELETE
/// .../{id}`. It lists a candidate server's tools itself (initialize, tools/list over JSON or
/// event-stream replies, public https only), is the only writer of `directory_mcp_servers` (the server
/// rows and the administrators' shared key slot) and re-seals that slot for a secrets rotation. Node
/// re-reads the table for its chat-time MCP client. The paired core refuses the routes
/// (rust-mcp-directory.cjs `RUST_MCP_DIRECTORY_OWNED`), asks this front for discovery
/// (`POST /v1/mcp/discovery`) and writes nothing of the table.
/// `rust-toolboxes-permitted`: `GET /api/toolboxes/permitted` (toolbox_routes.rs), computed here from
/// the front's own state and that snapshot (core `RUST_TOOLBOXES_PERMITTED_OWNED`).
/// `rust-toolbox-picker`: every method of `/api/toolboxes`; current account filtering and
/// response composition in toolbox_picker.rs from the front's own MCP discovery and the chat process's published toolbox facts.
/// `rust-connectors`: `GET /api/connectors` and `PUT /api/connectors/nextcloud/policy`
/// (nextcloud_routes.rs; core `RUST_CONNECTORS_OWNED`).
///
/// `rust-model-sizing`: this build answers `GET /api/models/estimate` and `GET
/// /api/models/preset/suggest` (sbstndalton/noevia#2189, src/model_sizing.rs), permanently and
/// with no switch. Node refuses those two GETs (core rust-model-sizing.cjs `RUST_MODEL_SIZING_OWNED`),
/// so the web supervisor pairs this capability with that Core in both directions.
///
/// `rust-model-maintenance`: this build answers `POST /api/models/presets/reload`, `GET
/// /api/models/evidence` and `POST /api/models/evidence/import` (sbstndalton/noevia#2210,
/// src/model_maint), permanently and with no switch: the inference gate's maintenance hold, the
/// models.ini read, the reload guard state file (`native-preset-reload-<hash>.json`) and the
/// evidence store (`evidence-<hash>/`, whose only writer this is; Node's producers queue their
/// records in `evidence-inbox-<hash>/`). Node refuses those (core rust-model-maintenance.cjs
/// `RUST_MODEL_MAINTENANCE_OWNED`) and keeps its own reloads' baselines in the same state file under
/// the same lock file, so the web supervisor and the release assembly pair this capability with that
/// Core in both directions.
///
/// `noevia-inference-admission-authority/1` (engine_admission::authority `AUTHORITY_MARKER`, port contract
/// row H): this build issues every inference admission lease and answers `POST
/// /v1/inference-admission/session` on the project-store listener; Core's latch
/// (`noevia-inference-admission-latch/1`) takes its holds only for leases issued here.
/// `rust-calibration-worker-v2`: this build runs the calibration job itself (sbstndalton/noevia#2303,
/// src/model_maint/calibration_worker.rs): its launch under the maintenance hold, the run, its
/// cancellation and evidence, `native-calibration-<hash>.json` and the boot recovery of a job a
/// restart interrupted. Core then builds no public calibrator and does not recover the job at boot
/// (core rust-calibration-routes.cjs `CALIBRATION_WORKER_OWNER`), so the web supervisor and the
/// release assembly pair them in both directions. Generation 2: every load the job asks for is first
/// decided by Core's own load refusal (`POST /internal/model-maintenance/load-refusal`, core
/// model-load-refusal.cjs), so it pairs only with `noevia-calibration-worker-rust/2`.
///
/// `noevia-maintenance-lease-authority/2` (model_maint/lease.rs `AUTHORITY_MARKER`, port contract row J):
/// this build is the one model-maintenance lease authority and answers `POST
/// /v1/maintenance-lease/{acquire,renew,release,held,session}` on the project-store listener. Core's
/// `noevia-maintenance-lease-client/2` takes every maintenance hold there; the release assembly pairs the
/// two markers in both directions.
///
/// `rust-preset-baseline`: this build is the preset reload baseline's one in-memory authority
/// (port contract 2026-11-04 RS-1, model_maint/reload.rs `Guard`) and answers `POST
/// /v1/preset-baseline/{session,begin,settle,invalidate,verdict,router-text}` on the project-store
/// listener. A Core that opens a protocol-1 `session` writes the baseline only through it; until one
/// does (an older Core), that Core writes the state file itself under the same lock, which this
/// build re-reads on every use (shared mode), so no pairing is required in either direction.
///
/// `rust-project-storage`: this build writes to a user's connected storage for a project's
/// lifecycle (sbstndalton/noevia#2191 round 3): a create stores its text files in the project's
/// folder (#687) and the front runs the `sweep` jobs of its index outbox itself. Core then claims
/// only its own job kinds (core rust-project-storage.cjs `CORE_KINDS`), so the web supervisor must
/// refuse a front without it beside such a Core (its sweeps would never run), and a front with it
/// beside an older Core (both would run them).
///
/// `rust-project-files`: this build answers `DELETE /api/projects/{id}/files` (a source file's delete
/// from the user's storage, sbstndalton/noevia#2191 round 3) and queues the file's RAG removal as an
/// `unindex` job in the index outbox. Node refuses the route (core rust-project-files.cjs
/// `RUST_PROJECT_FILES_OWNED`) and runs `unindex` jobs, so the web supervisor pairs them.
///
/// `rust-project-document-pages`: this build answers `GET /api/projects/{id}/documents/pages` (a
/// stored document's page text and notice, sbstndalton/noevia#2191 round 4), permanently and with
/// no switch. Node refuses the GET (core rust-project-document-pages.cjs
/// `RUST_PROJECT_DOCUMENT_PAGES_OWNED`), so the web supervisor pairs them.
///
/// `rust-conversation-import`: this build answers `POST /api/import/conversations` (Settings → Data
/// → Import conversations, sbstndalton/noevia#2191 round 4) with Node's recovery journal, so an
/// import Node left unfinished is finished here. Node refuses the POST (core
/// rust-conversation-import.cjs `RUST_CONVERSATION_IMPORT_OWNED`), so the web supervisor pairs them.
///
/// `rust-document-extraction`: this build extracts new project documents itself (Docling, with the
/// OCR worker for the per-page retry; crates/server-projects `extract`) and drains each user's
/// durable extraction queue (`users/<id>/extraction-jobs.db`, sbstndalton/noevia#2191 round 5).
///
/// `rust-project-documents`: this build answers `POST /api/projects/{id}/documents` on that pipeline
/// (sbstndalton/noevia#2191 round 5). Node refuses the POST (core rust-project-documents.cjs
/// `RUST_PROJECT_DOCUMENTS_OWNED`), so the web supervisor pairs them.
///
/// `rust-source-jobs`: this build is the one owning process of the source-job store
/// (sbstndalton/noevia#2191 round 6, crates/server-projects `source_work`): it answers
/// `POST /api/projects/{id}/upload?background=1`, `POST .../sources/sync?background=1` and
/// `GET .../source-jobs/{jobId}`, and (round 8) runs each job's operation in this process. It serves no
/// internal source-job store routes (`noevia-source-jobs-store/1` is gone). Node refuses the background
/// starts and the poll (core rust-source-jobs.cjs `RUST_SOURCE_JOBS_OWNED`) and has no source journal
/// client, so the web supervisor pairs them.
///
/// `rust-project-source-work`: this build runs the source operations itself (sbstndalton/noevia#2191
/// round 8, crates/server-projects `upload` and `sync`): the organized and older upload, the attached
/// folders' sync, the folder import's plan and its tickets, on Docling and the streamed storage read, in
/// the foreground or as a source job. It keeps no `X-Noevia-Source-Work` worker call. Node refuses
/// `POST /api/projects/{id}/upload`, `.../sources/sync` and `.../folder-import/plan` (core
/// rust-project-source-work.cjs `RUST_PROJECT_SOURCE_WORK_OWNED`), reads the storage latch from
/// `UI_DATA_DIR/storage-latch.db` and the running file operations from `users/<id>/source-file-ops.json`,
/// so the web supervisor pairs them.
///
/// `rust-large-document-host-lock`: this build takes the host-wide large-document lock
/// (`UI_DATA_DIR/large-document.lock`, crates/server-projects `extract::large_lock`,
/// sbstndalton/noevia#2191 round 7) that core's large-document-lock.cjs also takes through
/// large-document-file-lock.cjs, so the two never hold a document over 25 MiB at once (#697). A
/// front without it beside a core with it (or the reverse) could, so the web supervisor pairs them.
///
/// `project-store`: this build serves the internal project store Node writes projects.json and
/// free-chats.json through (src/project_store.rs, #1264; permanent, no switch); the
/// supervisor confirms it to Node (NOEVIA_RUST_PROJECT_STORE_CONFIRMED) and hands both the secret.
///
/// `start-id`: this build reads NOEVIA_START_ID, the web supervisor's id for this container start,
/// and refuses to start beside Node without it (sbstndalton/noevia#1071: a running reply's partial
/// file carries the start that runs it, so a restart's leftovers read as interrupted).
///
/// `legacy-root-claim`: this binary exposes the filesystem-only legacy claim helper before server startup.
/// `rust-budget-watch-v3`: this build runs the #697 memory watchdog (src/model_maint/budget_watch.rs, Core's
/// `inference-budget-watch.cjs` moved): the sampling, the strikes, the idle baseline, the cooldown and the
/// emergency unload through the inference gate. Core then does not start its own and answers only the
/// maintenance state and the quarantine on `/internal/budget-watch` (core rust-budget-watch.cjs
/// `BUDGET_WATCH_OWNER`), so the web supervisor and the release assembly pair them in both directions: a
/// mixed pair would run two watchdogs, or none.
///
/// `rust-task-reads`: this build answers `/api/code/active` and the GETs of a project's Code and Browser
/// state and task (task_routes.rs); Core refuses them (rust-task-reads.cjs) and offers the facts only it
/// holds on the loopback bridge (rust-task-facts.cjs). The supervisor pairs them.
///
/// `rust-autotune-settings`: this build answers every method of /api/models/autotune/settings;
/// public policy/response here, conditional live tune-state writer over a trusted loopback bridge.
///
/// `rust-model-state-reads`: this build answers GET /api/models/inference-budget and GET /api/models/installed
/// (model_state_routes.rs); Core refuses them (rust-model-state-reads.cjs) and offers the facts only it holds on the
/// loopback bridge (rust-model-facts.cjs). The supervisor pairs them.
///
/// `rust-mcp-discovery`: this build discovers MCP tools itself (mcp_discovery_actor.rs: connect, list, convert,
/// bind the curated boxes, cadence, backoff) and answers `POST /v1/mcp/discovery` on the internal store; core
/// (mcp-native-discovery.cjs) is its fail-closed client and publishes only toolbox-chat-facts.json. A core that
/// still discovers beside this front would offer different tools than the front's own pages, and a front without
/// it beside a core that asks would leave every chat with no MCP tools, so the release pairs them.
///
/// `rust-chat-framing-suggest`: this build answers every method of `/api/chat-framing/suggest`
/// (chat_framing_suggest.rs, chat port S4): the gate, 405, the 10-a-minute `chat-frame:` budget, the
/// body and the cut to 4,000 UTF-16 units; Core refuses the POST (rust-chat-framing-suggest.cjs) and
/// keeps only the user's lists and the decision behind `/internal/chat-framing/suggest`. The
/// supervisor pairs them.
///
/// `rust-chat-turn`: this build answers `POST /api/chat` (chat_turn.rs, chat port S5) as a
/// transparent relay: the session gate, then the request unread to Core's loopback
/// `/internal/chat/turn`, whose unchanged pipeline answers byte for byte; Core refuses any other
/// POST /api/chat (rust-chat-turn.cjs). The supervisor and assemble-release pair them.
///
/// `rust-chat-edge`: this build answers what routes/chat.cjs answered before a turn reached its loop
/// (chat_edge.rs, chat port S6): the `llm:<user>` budget, which the Diary local exchange shares, the
/// body cap, JSON, the request shape, the Cowork refusals and the Diary add-on gate, each after Core's
/// inference gate. A Cowork start that passes goes to Core's `/internal/chat/cowork`. Core removes its
/// own limiter (rust-chat-edge.cjs). The supervisor and assemble-release pair them.
///
/// `rust-chat-wire`: this build writes the chat turn's event stream itself (chat_wire.rs, chat port
/// S7): it asks Core's relayed turn for NDJSON (`x-noevia-chat-wire: ndjson/1`) and writes the
/// headers, one frame per event, the 5 s `: keep-alive` comment and the end; a Core that answers with
/// its own event stream is refused (502). Core writes the relayed turn's events as NDJSON
/// (rust-chat-wire.cjs). The supervisor and assemble-release pair them.
///
/// `rust-chat-admission`: this build takes Core's inference gate for a chat turn, a Cowork start and
/// the Diary local exchange itself, with an admission lease (chat_admission.rs, chat port S8;
/// crates/engine-admission): at most 3 s of waiting, ended when the client leaves, Node's 503 and its
/// `[chat] 503` line answered here. The call carries the lease and Core does not enter the gate for it
/// again (rust-chat-admission.cjs); the S6 gate hold and probe are gone. The supervisor and
/// assemble-release pair them.
///
/// `chat-activity`: this build records each authenticated request's account in
/// `UI_DATA_DIR/chat-activity.json` (chat_activity.rs, chat port S3), which core's change journal
/// reader merges as request starts (chat-activity.cjs). Either side alone keeps today's behaviour.
/// With `rust-chat-mirror-v1` that reader is this front's own journal consumer (chat_mirror.rs
/// `ACTIVITY_FILE`), which merges the same file on each tick; core no longer reads it.
///
/// `client-address-header`: the front drops any `X-Noevia-Client-Ip` a client sends and stamps its
/// own value on what it forwards (#1245). The web supervisor confirms it to Node
/// (NOEVIA_FRONT_CLIENT_IP=1), and Node believes that header only then, so a core release paired
/// with a front that predates the strip cannot be handed a client-chosen address (#1578).
pub const FEATURES: &[&str] = &[
    "rust-residual-fallbacks-v1",
    "rust-source-startup-v1",
    "rust-dav-listener-v1",
    "reranker-settings-v1",
    "rust-diary-backup-worker",
    "rust-embedding-background-v1",
    "rust-mcp-discovery",
    "rust-chat-mirror-v1",
    "rust-index-outbox-v3",
    "rust-media-background-v1",
    "client-address-header",
    // noevia#3059: this front checks core's `writeFence` lease before every delegated effect and refuses a
    // write-class internal request without one (write_fence.rs). The web supervisor confirms it to Node
    // (NOEVIA_FRONT_WRITE_FENCE=1), and Node delegates a write only then (tool-write-fence.cjs `delegate`).
    "rust-write-fence-v1",
    "code-net-guard",
    "header-read-timeout",
    "rust-feature-owner",
    "legacy-root-claim",
    "project-store",
    // sbstndalton/noevia#4174: front reads NOEVIA_PROJECT_STORE_TOKEN_FD (and closes it at boot).
    "store-token-fd",
    // Owner-account loop Option (c) C1: front reads Ed25519 signing seed from NOEVIA_OWNER_LOOP_SIGNING_KEY_FD.
    "owner-loop-cap-ed25519-v1",
    "rust-research",
    // Rust port track R4: POST /v1/retrieval/search on the store listener (native_retrieval.rs).
    "rust-retrieval-v1",
    "rust-task-reads",
    "rust-tool-approvals",
    // Port contract 2026-11-04 S9: the pending approvals and chat grants are the front's
    // (approval_registry.rs); Node's turn asks through the store's /v1/approvals/*.
    "rust-approval-registry",
    // Re-reviews 1ed3a14/689d17a: single-use grant tickets redeemed at dispatch, revocations that
    // drain redeemed writes; Core names it (approval_registry.rs PROTOCOL).
    "registry-executor-v3",
    "noevia-research-jobs-store/1",
    "rust-auth",
    "rust-diary",
    "rust-diary-routes",
    "rust-diary-local-exchange",
    "rust-model-reads",
    "rust-autotune-untuned",
    "rust-model-state-reads",
    "rust-autotune-settings",
    "rust-project-reads",
    "rust-project-lifecycle",
    "rust-project-storage",
    "rust-project-files",
    "rust-project-document-pages",
    "rust-conversation-import",
    "rust-document-extraction",
    "rust-project-documents",
    "rust-source-jobs",
    "rust-project-source-work",
    "rust-project-config",
    "rust-large-document-host-lock",
    "rust-public-pages",
    "rust-plugin-directory",
    "rust-decision-settings",
    "rust-google-drive",
    "rust-offsite-backup",
    "rust-model-sizing",
    "rust-model-maintenance",
    "rust-preset-baseline",
    // Port contract row H (engine_admission::authority AUTHORITY_MARKER; the release assembly reads this literal).
    "noevia-inference-admission-authority/1",
    // Port contract row J: the maintenance lease authority (model_maint/lease.rs AUTHORITY_MARKER; the
    // release assembly reads this exact literal and pairs it with core's lease client).
    "noevia-maintenance-lease-authority/2",
    "rust-autotune-cancel",
    "rust-calibration-cancel",
    "rust-calibration-routes",
    "rust-calibration-worker-v2",
    "rust-model-manager-scan",
    "rust-model-evidence-recheck",
    // Row V: the front is the only issuer of the egress proxy's control key and signed task grants
    // (code_egress.rs); the paired Core asks it (`noevia-code-egress-client/1`) and publishes nothing.
    "rust-code-egress-issuer",
    "rust-web-address-read",
    "rust-web-address-write",
    "rust-projects",
    "start-id",
    #[cfg(feature = "rust-project-chats")]
    "rust-project-chats",
    #[cfg(feature = "rust-free-chats")]
    "rust-free-chats",
    #[cfg(feature = "rust-project-writes")]
    "rust-project-writes",
    "rust-usage",
    "rust-sampling-settings",
    #[cfg(feature = "rust-storage-reads")]
    "rust-storage-reads",
    #[cfg(feature = "rust-storage-browse")]
    "rust-storage-browse",
    #[cfg(feature = "rust-storage-reads")]
    "rust-storage-integrations",
    #[cfg(feature = "rust-storage-reads")]
    "rust-storage-connection",
    #[cfg(feature = "rust-storage-reads")]
    "rust-provider-test",
    #[cfg(feature = "rust-chatgpt-status")]
    "rust-chatgpt-oauth",
    #[cfg(feature = "rust-storage-reads")]
    "rust-provider-models",
    #[cfg(feature = "rust-storage-reads")]
    "rust-providers",
    #[cfg(feature = "rust-storage-reads")]
    "rust-providers-reseal",
    #[cfg(feature = "rust-storage-reads")]
    "rust-mcp-credentials",
    #[cfg(feature = "rust-storage-reads")]
    "rust-mcp-directory",
    #[cfg(feature = "rust-storage-reads")]
    "rust-toolboxes-permitted",
    #[cfg(feature = "rust-storage-reads")]
    "rust-toolbox-picker",
    "rust-autotune-clear",
    "rust-autotune-read",
    "rust-preset-read",
    "rust-idle-unload-read",
    "rust-model-assignments",
    "rust-inference-machines",
    "rust-model-downloads-read",
    "rust-model-library",
    "rust-inference-queue",
    "rust-autotune-resume",
    "rust-budget-watch-v3",
    #[cfg(feature = "rust-storage-reads")]
    "rust-connectors",
    // An account's deletion forgets the MCP sign-ins (rust-storage-reads) and the ChatGPT tokens
    // (rust-chatgpt-status) itself: a build without either must not be offered beside a Core that no
    // longer deletes accounts (admin_user_routes.rs `cleanup`).
    #[cfg(all(feature = "rust-storage-reads", feature = "rust-chatgpt-status"))]
    "rust-admin-users",
    "rust-vault-mirror-preferences",
    "rust-health",
    "rust-auto-roles",
    "rust-auto-roles-write",
    "rust-specialists",
    "rust-workspace",
    "rust-chat-framing-suggest",
    "rust-chat-turn",
    "rust-chat-edge",
    "rust-chat-wire",
    "rust-chat-admission",
    "chat-activity",
    // GET /api/chats/search (#1450) and GET /api/chats/{chatId}/export (#1471): core rust-chat-search.cjs
    // `RUST_CHAT_SEARCH_OWNED` and rust-chat-export.cjs `RUST_CHAT_EXPORT_OWNED` refuse them.
    "rust-chat-search",
    "rust-chat-export",
    #[cfg(feature = "rust-reasoning-settings")]
    "rust-reasoning-settings",
    #[cfg(feature = "rust-routing-mode")]
    "rust-routing-mode",
    #[cfg(feature = "rust-routing-default")]
    "rust-routing-default",
    #[cfg(feature = "rust-stats")]
    "rust-stats",
    #[cfg(feature = "rust-export")]
    "rust-export",
    #[cfg(feature = "rust-chatgpt-status")]
    "rust-chatgpt-status",
];

/// Whether the auth database has a row for this account; an unreadable database says `false` (a caller
/// that asks before saving something for the account keeps nothing it cannot vouch for).
pub(crate) fn account_row_exists(writes: &upkeep::WriterLayer, id: &str) -> bool {
    writes
        .writer()
        .ok()
        .and_then(|w| {
            w.read(|r| {
                r.row("SELECT 1 FROM users WHERE id=?1", [id], |row| {
                    row.get::<_, i64>(0)
                })
            })
            .ok()
        })
        .flatten()
        .is_some()
}

pub struct App {
    /// The chat approval registry (port contract 2026-11-04 S9): pending write approvals, routing
    /// questions and chat-wide grants, answered by POST /api/tool-approvals/{id}.
    pub approvals: Arc<approval_registry::Registry>,
    /// In-memory AG-UI specialist runs registry (single owner).
    pub specialist_runs: Arc<specialist_runs::RunRegistry>,
    /// The inbound gateway's rate windows and running-request counts (gateway.rs).
    pub gateway: gateway::State,
    /// Server-side n8n owner auto-login session cache (workspace_proxy.rs); `None` when
    /// `NOEVIA_WORKSPACE_N8N_LOGIN_FILE` is unset.
    pub workspace_n8n_auth: Option<Arc<workspace_proxy::N8nAuthBridge>>,
    /// port-15 step B: the turn fences' single owner, only with `NOEVIA_RUST_TURN_FENCE=1`
    /// (turn_fence_routes.rs; core step C calls them under the same switch).
    pub turn_fences: Option<Arc<turn_fence_routes::Owner>>,
    /// The Code engine relay (code_relay.rs), set once at boot only with `NOEVIA_RUST_CODE_RELAY=1`.
    pub code_relay: std::sync::OnceLock<Arc<code_relay::State>>,
    pub machines: Arc<machine_service::Service>,
    pub auto_roles: auto_roles_routes::Writer,
    /// Native in-process folder-scan cache (`NOEVIA_RUST_MODEL_MANAGER_SCAN=1`).
    pub model_scan_cache: Arc<model_manager_scan::ScanCache>,
    /// Native in-process download tracker (`NOEVIA_RUST_DOWNLOAD_TRACKER=1`).
    pub download_tracker: Arc<model_downloads_native::DownloadTracker>,
    /// The demand marker and the wait for Node's published snapshots (snapshot.rs).
    pub demand: Arc<snapshot::Demand>,
    /// Retrieval status of a front without Node (retrieval_health.rs, noevia#2988).
    pub retrieval_health: retrieval_health::State,
    /// Google Drive's token authority (sbstndalton/noevia#2190 round 7); `None` without UI_DATA_DIR.
    pub drive: Option<Arc<gdrive::Drive>>,
    /// The off-site backup (jobs, schedule, status); `None` without UI_DATA_DIR.
    pub offsite: Option<Arc<offsite_routes::Service>>,
    /// GET /api/providers/chatgpt under NOEVIA_RUST_AUTH (M6, #1373; permanent since #1071).
    #[cfg(feature = "rust-chatgpt-status")]
    pub chatgpt_status: Option<Arc<chatgpt_status_routes::StatusLayer>>,
    /// Sign in with ChatGPT's token broker (sbstndalton/noevia#2190 round 5): the device sign-in,
    /// the token store and refresh, the catalogue cache; Node's chat asks it for access tokens.
    #[cfg(feature = "rust-chatgpt-status")]
    pub chatgpt_oauth: Option<Arc<chatgpt_oauth_routes::Broker>>,
    /// The MCP credential broker (sbstndalton/noevia#2202): OAuth sign-ins and per-account keys.
    #[cfg(feature = "rust-storage-reads")]
    pub mcp: Option<Arc<mcp_broker::Mcp>>,
    /// MCP tool discovery (sbstndalton/noevia row T): made on first use, `None` inside when it cannot run.
    #[cfg(feature = "rust-storage-reads")]
    pub mcp_discovery: std::sync::OnceLock<Option<Arc<mcp_discovery_backend::Handle>>>,
    /// The code-sandbox egress control (row V, code_egress.rs): the only issuer of the proxy's
    /// control key and of the signed task grants; `None` when `CODE_EGRESS_PORT` is unset.
    pub code_egress: Option<Arc<code_egress::Issuer>>,
    /// Code tasks, when the front runs them (code_routes.rs, NOEVIA_CODE_EXECUTOR=rust).
    pub code_service: std::sync::OnceLock<Arc<code_harness::service::Service>>,
    /// The places for reading what a Code task changed (task_routes.rs `changes`), this App's own.
    pub code_changes_reads: Arc<tokio::sync::Semaphore>,
    /// Browser tasks, when the front runs them (browser_routes.rs, NOEVIA_RUST_BROWSER=1).
    pub browser_service: std::sync::OnceLock<Arc<browser_task::service::Service>>,
    /// Shared local search sidecar provider (local_search.rs, NOEVIA_FEATURE_LOCAL_SEARCH, default off).
    pub local_search: std::sync::OnceLock<Option<Arc<local_search::LocalSearchProvider>>>,
    /// GET /api/providers/{id}/models: the per-account list cache (sbstndalton/noevia#2190 round 5).
    #[cfg(feature = "rust-storage-reads")]
    pub provider_models: provider_models_routes::Lists,
    #[cfg(feature = "rust-storage-reads")]
    pub provider_status: Arc<provider_status::StatusCache>,
    /// `/api/providers/slots`: the single writer of `provider-slots.json` (slot_routes.rs).
    #[cfg(feature = "rust-storage-reads")]
    pub provider_slots: slot_routes::Writer,
    /// `/api/providers/{kind}/auth/*`: bounded in-memory OAuth PKCE flow state (#3503).
    #[cfg(feature = "rust-storage-reads")]
    pub provider_auth: Arc<provider_auth_routes::FlowStore>,
    #[cfg(feature = "rust-storage-reads")]
    pub storage_metadata: Arc<storage_metadata_worker::Worker>,
    /// Storage list/read admission: four at once, one per account (#1368).
    #[cfg(feature = "rust-storage-browse")]
    pub storage_browse: server_storage_reads::admission::Admission,
    /// This binary, run as the owned outbound child (`--storage-request-child`).
    #[cfg(feature = "rust-storage-browse")]
    pub storage_child: Option<std::path::PathBuf>,
    /// The Nextcloud sign-ins and the login proofs (#2190).
    #[cfg(feature = "rust-storage-reads")]
    pub storage_integrations: storage_integration_routes::State,
    /// Project storage write admission (round 3, #2191): four at once, one per account, apart
    /// from the browse's.
    #[cfg(feature = "rust-storage-browse")]
    pub storage_writes: server_storage_reads::admission::Admission,
    pub config: config::Config,
    pub proxy: legacy_proxy::LegacyProxy,
    pub statics: static_files::StaticFiles,
    pub version: Option<String>,
    pub code_net: Arc<code_net::CodeNetGuard>,
    /// `/app/hermes/` token counters (workspace_token.rs).
    pub(crate) hermes_limits: workspace_token::Limits,
    /// Owner-explicit local-only read-only Hermes Diary bridge state (hermes_diary_bridge.rs).
    pub hermes_diary_bridge: Arc<hermes_diary_bridge::BridgeState>,
    /// Structural outbound egress taint source (egress.rs).
    pub egress_source: Arc<egress::TaintSource>,
    /// The validated identity for Rust-owned routes.
    pub identity: Arc<identity::IdentityLayer>,
    /// The cowork.db writer (M3).
    pub writes: Arc<upkeep::WriterLayer>,
    /// The account routes (M3).
    pub accounts: Arc<account_routes::AccountLayer>,
    /// The ONE context controller for this native App and its existing private store.
    pub feature_context: Option<Arc<feature_context::Layer>>,
    pub usage: Arc<usage_routes::UsageLayer>,
    /// The Diary sidecar client (sbstndalton/noevia#2185); `None` only if its HTTP client could
    /// not be built, when its routes answer 503.
    pub diary: Option<Arc<server_diary::Diary>>,
    /// `connectorRate` of the Diary connector endpoint (core routes/diary.cjs): fixed windows, one
    /// per bucket key, in this process's memory like core's.
    diary_connector_rate: std::sync::Mutex<server_account::rate::RateLimiter>,
    /// The chat mirror schedule, set once the server runs (`rust-chat-mirror-v1`);
    /// Node's triggers reach it over the project store.
    pub chat_mirror: std::sync::OnceLock<Arc<chat_mirror::ChatMirror>>,
    /// core index.cjs's `llmRateLimiter`, one map as in Node: the `chat-frame:<user>` buckets (chat
    /// port S4) and the `llm:<user>` budget that the chat turn and the Diary local exchange share
    /// (chat port S6, chat_edge.rs).
    pub(crate) llm_rate: std::sync::Mutex<server_account::rate::RateLimiter>,
    /// Who made an authenticated request, for Node's chat change journal reader (chat port S3).
    pub activity: Arc<chat_activity::Activity>,
    /// Durable, rotated, zero-PII per-turn capacity metrics log (`sbstndalton/noevia#3226`).
    pub turn_log: Arc<turn_log::TurnLog>,
    /// Agents S1 (agents_runner.rs, agents_routes.rs): only with `NOEVIA_AGENTS_FEED=1`; `None` otherwise.
    pub agents: Option<Arc<agents_runner::Service>>,
    /// Native workflows (flows.rs): only with `NOEVIA_FEATURE_NATIVE_WORKFLOWS`; `None` otherwise.
    pub flows: Option<Arc<flows::Service>>,
    pub reasoning_settings: Arc<tokio::sync::Semaphore>,
    pub sampling_settings: Arc<tokio::sync::Semaphore>,
    pub routing_mode: Arc<tokio::sync::Semaphore>,
    pub routing_default: Arc<tokio::sync::Semaphore>,
    /// GET /api/stats and its shared answer under NOEVIA_RUST_AUTH (M6, #1650; permanent since #1071).
    pub stats: Option<Arc<stats_routes::StatsLayer>>,
    /// GET /api/engine/devices: its shared one-second answer (Engine Live).
    /// Brain Handover + Mode 1<->2 + Bounded Mind harness state (default OFF via NOEVIA_BRAIN_HANDOVER_V1).
    pub brain_harness: Arc<brain_harness::BrainHarnessState>,
    /// Abort-on-drop JoinHandle for the Wave 4 zero-LLM rhythm tick scheduler when enabled (R6-4).
    #[cfg(unix)]
    pub rhythm_tick_task: std::sync::Mutex<Option<agents_tick::TickSchedulerHandle>>,
    pub engine_live: engine_devices_routes::Live,
    pub brain_mode: brain_mode_routes::Live,
    /// GET /api/export/conversations: who has an export running or on its way (#1315; export_routes.rs).
    pub export: export_routes::Exports,
    pub routing_files:
        Option<Result<server_routing_mode::storage::Root, server_routing_mode::storage::Fault>>,
    /// The Docling/OCR client of the extraction pipeline (sbstndalton/noevia#2191 round 5); `None`
    /// outside a Tokio runtime or when its HTTP client could not be built (the document route
    /// answers 503).
    pub extraction: Option<Arc<extraction::HttpEngine>>,
    /// GET /api/plugins/directory: its client and hour-long cache (#2190).
    pub plugin_directory: plugin_directory_routes::Directory,
    /// `/api/embedding` under NOEVIA_RUST_EMBEDDING_ADMIN: its turn and service view (track R11).
    pub embedding_admin: embedding_admin_routes::State,
    /// Track R11 (S11): GET /api/models/mtp-artifact's process-wide check state.
    pub mtp_artifact: Arc<model_pull_routes::State>,
    /// Local-engine chat turns waiting/streaming on this front (`GET /api/inference/queue`, noevia#3776).
    pub inference_queue: Arc<inference_queue::LocalQueue>,
}

impl App {
    /// sbstndalton/noevia#3332: start the Node-absence sampler eagerly at server startup when
    /// `NOEVIA_RUST_NODE_PRESENCE_EAGER=1` (must be called inside a Tokio runtime). No-op when off, and also
    /// when nothing reads the proof: neither `NOEVIA_RUST_APPROVAL_REVOKE` nor `NOEVIA_RUST_EMBEDDING_OWNER`
    /// is on (sbstndalton/noevia#3346). Returns whether the sampler was started.
    pub fn start_node_presence(&self) -> bool {
        let wanted = self.config.node_presence_eager
            && (self.config.approval_revoke || self.config.embedding_owner);
        if wanted {
            self.config.node_presence.start();
        }
        wanted
    }

    /// Whether a pending-revocation 503 carries `Retry-After` (#3332): only under
    /// `NOEVIA_RUST_NODE_PRESENCE_EAGER=1` with `NOEVIA_RUST_APPROVAL_REVOKE=1` (the only revoke path that
    /// reads the proof), and only while Node's absence is still unproven. A Node that answers but failed to
    /// acknowledge gets no hint (sbstndalton/noevia#3346).
    pub fn revocation_retry_after(&self) -> bool {
        self.config.node_presence_eager
            && self.config.approval_revoke
            && self.config.node_presence.absence_unproven()
    }

    /// `connectorRate.rateLimited(key, limit, 60000)`: counts this call, true when it is over.
    pub(crate) fn connector_rate(&self, key: &str, limit: u64) -> bool {
        self.diary_connector_rate
            .lock()
            .map(|mut r| r.limited(key, limit, 60_000, identity::now_ms()))
            // A poisoned limiter cannot count; refusing is the safe side for a credential endpoint.
            .unwrap_or(true)
    }

    pub fn new(config: config::Config) -> Arc<Self> {
        Self::with_lookup(config, code_net::system_lookup())
    }

    /// [`App::new`] with the code-network guard's host lookups made by `lookup`.
    pub fn with_lookup(config: config::Config, lookup: code_net::Lookup) -> Arc<Self> {
        let code_net = code_net::CodeNetGuard::new(&config.code_net, lookup);
        let version = health::local_version(&config.dist, config.stamp_version.as_deref());
        let identity = Arc::new(identity::IdentityLayer::new(&config));
        let writes = Arc::new(upkeep::WriterLayer::new(&config));
        // The Automatic budget row follows Auto (core's own readers see a current figure).
        if let Some((_, reader)) = config.inference_budget.as_ref() {
            let writes = Arc::clone(&writes);
            reader.set_row_sink(Arc::new(move |was, gib| {
                writes
                    .writer()
                    .and_then(|w| {
                        w.write(|tx| {
                            tx.set_inference_budget_if(
                                server_store::RustInferenceBudget::owned(),
                                was,
                                &model_writes::budget_auto::row_auto(gib),
                            )
                        })
                    })
                    .is_ok_and(|changed| changed > 0)
            }));
        }
        let accounts = Arc::new(account_routes::AccountLayer::new(&config));
        let feature_context = feature_context::Layer::new(&config, Arc::clone(&writes));
        let routing_files = config.rust_routing_mode.map(|_| {
            config
                .data_dir
                .as_deref()
                .ok_or(server_routing_mode::storage::Fault::Unavailable)
                .and_then(server_routing_mode::storage::Root::open)
        });
        let off = config.offsite.as_ref().map(|o| Arc::new(o.clone()));
        let drive = off
            .as_ref()
            .and_then(|o| gdrive::Drive::new(&config, Arc::clone(o)))
            .map(Arc::new);
        if let Some(drive) = drive.as_ref() {
            // A sign-in that finishes for a deleted account saves nothing (review L5).
            let writes = Arc::clone(&writes);
            drive.guard_accounts(move |id| account_row_exists(&writes, id));
        }
        let offsite = match (off, drive.as_ref()) {
            (Some(o), Some(d)) => Some(Arc::new(offsite_routes::Service::new(o, Arc::clone(d)))),
            _ => None,
        };
        let approvals = Arc::new(approval_registry::Registry::new(
            match (config.data_dir.as_ref(), config.start_id.as_ref()) {
                (Some(data_dir), Some(start)) => Some(approval_registry::Live {
                    data_dir: data_dir.clone(),
                    start: start.clone(),
                }),
                // No store or no start id: no grant can be bound, so approve_all approves once.
                _ => None,
            },
        ));
        let turn_fences = config.turn_fence.then(|| {
            let notifier = turn_fence_routes::Notifier::http(
                config.turn_fence_node.0.clone(),
                config.turn_fence_node.1.clone(),
            );
            // Slice 2: with Node provably absent there is no Node trust to close (NOEVIA_RUST_APPROVAL_REVOKE).
            let notifier = if config.approval_revoke {
                notifier.with_node_absent(Arc::clone(&config.node_presence))
            } else {
                notifier
            };
            let owner = turn_fence_routes::Owner::new(notifier);
            // Slice 2: say so on every answer (core keeps its revoke copy until it hears it) and floor the
            // revoke records at this start.
            Arc::new(if config.chat_fence {
                owner.owning_fences()
            } else {
                owner
            })
        });
        let agents = agents_runner::Service::from_config(&config);
        let flows = flows::Service::from_config(&config, agents.clone(), Arc::clone(&identity));
        let hermes_diary_bridge = Arc::new(
            hermes_diary_bridge::BridgeState::new_with_policy(
                config.diary_taint_scope,
                config.diary_taint_min_clear_hours,
            )
            .with_background_jobs(config.diary_background_jobs),
        );
        let mut allowed_local_hosts: Vec<String> = Vec::new();
        let def_id = config.default_provider_row.0.as_str();
        if let Some(u) = config.default_provider_row.1.get("baseUrl").as_str() {
            if let Some(h) = egress::extract_local_host_from_url(u, def_id) {
                allowed_local_hosts.push(h);
            }
        }
        if let Some(gate) = config.maint.gate.as_ref() {
            if let Some(h) = egress::extract_local_host_from_url(gate.base(), def_id) {
                allowed_local_hosts.push(h);
            }
        }
        if let Some(h) = egress::extract_local_host_from_url(&config.diary.base, def_id) {
            allowed_local_hosts.push(h);
        }
        if let Some(h) = std::env::var("CODE_ENGINE_RELAY_HOST")
            .ok()
            .filter(|v| !v.trim().is_empty())
        {
            if let Some(host) = egress::extract_local_host_from_url(&format!("http://{h}/"), def_id)
            {
                allowed_local_hosts.push(host);
            }
        }
        let egress_source = egress::TaintSource::from_bridge(
            Arc::clone(&hermes_diary_bridge),
            config.data_dir.clone(),
            config.default_provider_row.0.clone(),
            config.maint.gate.as_ref().map(|g| g.base().to_owned()),
            allowed_local_hosts,
        );
        if let (Some(_), Some(dir)) = (&config.hermes_diary_bridge, &config.data_dir) {
            hermes_diary_bridge::start_records(&hermes_diary_bridge, dir);
        }
        let app = Arc::new(App {
            approvals,
            turn_fences,
            code_relay: std::sync::OnceLock::new(),
            machines: Arc::new(machine_service::Service::default()),
            specialist_runs: Arc::new(specialist_runs::RunRegistry::new()),
            gateway: gateway::State::default(),
            workspace_n8n_auth: config
                .workspace_n8n_login
                .clone()
                .map(|login| Arc::new(workspace_proxy::N8nAuthBridge::new(login))),
            demand: Arc::new(snapshot::Demand::default()),
            retrieval_health: retrieval_health::State::default(),
            drive,
            offsite,
            #[cfg(feature = "rust-chatgpt-status")]
            chatgpt_status: chatgpt_status_routes::StatusLayer::new(&config).map(Arc::new),
            #[cfg(feature = "rust-chatgpt-status")]
            chatgpt_oauth: chatgpt_oauth_routes::Broker::new(&config, version.as_deref())
                .map(Arc::new),
            #[cfg(feature = "rust-storage-reads")]
            mcp: mcp_broker::Mcp::new(&config).map(Arc::new),
            code_egress: code_egress::Issuer::new(&config),
            code_service: std::sync::OnceLock::new(),
            code_changes_reads: Arc::new(tokio::sync::Semaphore::new(task_routes::CHANGES_READS)),
            browser_service: std::sync::OnceLock::new(),
            local_search: std::sync::OnceLock::new(),
            #[cfg(feature = "rust-storage-reads")]
            mcp_discovery: std::sync::OnceLock::new(),
            #[cfg(feature = "rust-storage-reads")]
            provider_models: provider_models_routes::Lists::default(),
            #[cfg(feature = "rust-storage-reads")]
            provider_status: Arc::new(provider_status::StatusCache::default()),
            #[cfg(feature = "rust-storage-reads")]
            provider_slots: slot_routes::Writer::default(),
            #[cfg(feature = "rust-storage-reads")]
            provider_auth: Arc::new(provider_auth_routes::FlowStore::new()),
            #[cfg(feature = "rust-storage-reads")]
            storage_metadata: Arc::new(storage_metadata_worker::Worker::default()),
            #[cfg(feature = "rust-storage-browse")]
            storage_browse: server_storage_reads::admission::Admission::default(),
            #[cfg(feature = "rust-storage-browse")]
            storage_child: storage_browse_routes::child_command(),
            #[cfg(feature = "rust-storage-reads")]
            storage_integrations: storage_integration_routes::State::new(
                config.storage_qa_ca.as_deref(),
            ),
            #[cfg(feature = "rust-storage-browse")]
            storage_writes: server_storage_reads::admission::Admission::default(),
            identity,
            writes,
            accounts,
            feature_context,
            usage: Arc::new(usage_routes::UsageLayer::default()),
            diary: server_diary::Diary::new(config.diary.clone())
                .ok()
                .map(Arc::new),
            chat_mirror: std::sync::OnceLock::new(),
            diary_connector_rate: std::sync::Mutex::new(server_account::rate::RateLimiter::new(
                identity::now_ms(),
            )),
            llm_rate: std::sync::Mutex::new(server_account::rate::RateLimiter::new(
                identity::now_ms(),
            )),
            activity: chat_activity::Activity::new(config.data_dir.clone()),
            turn_log: turn_log::TurnLog::new(config.data_dir.clone()),
            flows,
            agents,
            reasoning_settings: Arc::new(tokio::sync::Semaphore::new(4)),
            sampling_settings: Arc::new(tokio::sync::Semaphore::new(4)),
            routing_mode: Arc::new(tokio::sync::Semaphore::new(4)),
            routing_default: Arc::new(tokio::sync::Semaphore::new(4)),
            export: export_routes::Exports::new(server_export::disk::space()),
            brain_harness: Arc::new(brain_harness::BrainHarnessState::new(
                config.brain_handover_v1,
            )),
            #[cfg(unix)]
            rhythm_tick_task: std::sync::Mutex::new(None),
            engine_live: engine_devices_routes::Live::default(),
            brain_mode: brain_mode_routes::Live::default(),
            stats: config.rust_stats.as_ref().map(|engine| {
                Arc::new(stats_routes::StatsLayer::new(Arc::clone(engine)).with_host(
                    config.model_manager_scan.clone(),
                    config.engine_containers.clone(),
                ))
            }),
            routing_files,
            extraction: tokio::runtime::Handle::try_current()
                .ok()
                .and_then(|rt| extraction::HttpEngine::new(rt, config.data_dir.clone())),
            plugin_directory: plugin_directory_routes::Directory::new(
                config.plugin_directory.clone(),
            ),
            embedding_admin: embedding_admin_routes::State::default(),
            auto_roles: auto_roles_routes::Writer::default(),
            model_scan_cache: Arc::new(model_manager_scan::ScanCache::default()),
            download_tracker: Arc::new(model_downloads_native::DownloadTracker::new(
                config.download_tracker_native,
                config.data_dir.as_deref(),
                Arc::clone(&config.maint),
            )),
            mtp_artifact: Arc::new(model_pull_routes::State::new(config.model_pull_hub.clone())),
            inference_queue: Arc::new(inference_queue::LocalQueue::default()),
            proxy: legacy_proxy::LegacyProxy::new(config.upstream.clone(), config.trust_proxy)
                .with_old_cookie_names(
                    config.auth.as_ref().is_ok_and(|a| a.old_cookie_names),
                ),
            statics: static_files::StaticFiles::new(config.dist.clone())
                .with_v2_default(config.ui_v2_default),
            version,
            code_net,
            hermes_limits: workspace_token::Limits::new(identity::now_ms()),
            hermes_diary_bridge,
            egress_source,
            config,
        });
        if let Some(flows) = app.flows.as_ref() {
            flows.set_egress_source(Arc::clone(&app.egress_source));
        }
        if let Some(agents) = app.agents.as_ref() {
            agents.set_egress_source(Arc::clone(&app.egress_source));
            agents.set_loader(Arc::new(agents_runner::AppLoader(Arc::downgrade(&app))));
            agents.set_tool_host(Arc::new(agents_tools::AppToolHost(Arc::downgrade(&app))));
            agents.set_tick_harness(Arc::clone(&app.brain_harness));
            if app.config.decide_speak_v1 {
                agents.set_decide_speak_v1(true);
            }
            if app.config.attention_waiting_room_v1 {
                agents.set_attention_waiting_room_v1(true);
            }
            if app.config.npu_attention_hook_v1 {
                agents.set_npu_attention_hook_v1(true);
            }
            if app.config.memory_identity_v1 {
                agents.set_memory_identity_v1(true);
            }
            agents.set_owner_tz(app.config.owner_tz);
            // #4202 MED-A, NIT-A, NIT-C: enforce the member effort cap at dispatch time (before
            // resume_waiting so restart-resumed and scheduled runs are re-capped too).
            let cap_app = Arc::downgrade(&app);
            agents.set_effort_cap(Arc::new(move |user_id: &str| {
                // Fail closed if App is shutting down or already dropped (#4202).
                let Some(app) = cap_app.upgrade() else {
                    return Some("low".to_owned());
                };
                let is_admin = app
                    .identity
                    .store_blocking()
                    .ok()
                    .and_then(|st| {
                        st.read(|r| {
                            r.row(
                                "SELECT role FROM users WHERE id=?1 AND (disabled_at IS NULL OR disabled_at=0)",
                                [user_id],
                                |row| row.get::<_, String>(0),
                            )
                        })
                        .ok()
                    })
                    .flatten()
                    .is_some_and(|role| role == "admin");
                if is_admin {
                    None
                } else {
                    Some(crate::reasoning_settings_routes::read_member_max_effort(&app))
                }
            }));
            // Start schedules and resume waiting runs only after loader + tool host + cap lookup are wired.
            if let Some(dir) = app.config.data_dir.clone() {
                agents.start_schedules(dir);
            }
            if tokio::runtime::Handle::try_current().is_ok() {
                agents.resume_waiting();
                #[cfg(unix)]
                if let Some(rt) = app.config.rhythm_tick.clone() {
                    if let Ok(handle) = agents_tick::start_rhythm_tick_scheduler(
                        Arc::downgrade(agents),
                        Arc::downgrade(&app.brain_harness),
                        rt.runner,
                        rt.user,
                        rt.tz,
                        rt.interval,
                    ) {
                        if let Ok(mut slot) = app.rhythm_tick_task.lock() {
                            *slot = Some(handle);
                        }
                    }
                }
            }
        }
        app
    }
}

/// Whether `path` is `/api/projects/{id}` or below it with an `id` (percent-decoded once, as
/// Node decodes a path segment) that names a coworker's hidden project.
fn hidden_project_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/api/projects/") else {
        return false;
    };
    let segment = rest.split('/').next().unwrap_or("");
    server_projects::js::decode_uri_component(segment)
        .is_some_and(|id| id.starts_with(server_projects::store::SPECIALIST_PREFIX))
}

/// sbstndalton/noevia#2398: HEAD is GET without the body (RFC 9110 9.3.2) on every route, the
/// front's or Node's, so no handler answers HEAD on its own: the request is served as GET. hyper's
/// connection still knows the request was HEAD, so it sends no body and states `content-length`
/// only when the GET body's length is known (never a made-up `0` for a stream).
///
/// noevia-rs#854: not on a route whose GET changes state (routes.toml `get_has_effects`, such as
/// the sign-in callback that spends its one-time code). HEAD must be safe, so there it stays HEAD,
/// a method the route does not answer, and nothing is spent. Both spellings of the path are
/// checked, as dispatch matches both.
/// Whether a request of this method and path makes the model work for a user (a chat turn, a Diary
/// exchange, a framing suggestion, a Code task): a running agent steps aside while one is answered.
fn uses_model(method: &axum::http::Method, path: &str) -> bool {
    if method != axum::http::Method::POST {
        return false;
    }
    if matches!(
        path,
        "/api/chat" | "/api/diary/local-exchange" | "/api/chat-framing/suggest"
    ) {
        return true;
    }
    // POST /api/projects/<id>/code, /code/approve, /code/<task>/approve, /code/<task>/cancel
    path.strip_prefix("/api/projects/").is_some_and(|rest| {
        let mut it = rest.split('/');
        it.next().is_some_and(|id| !id.is_empty()) && it.next() == Some("code")
    })
}

/// A response body that keeps an [`agents_runner::InflightGuard`] alive until the body is dropped
/// (its end, an error, or the client going away), and otherwise is the body: frames (trailers
/// included), size hint and end-of-stream are the inner body's.
struct Guarded {
    inner: Body,
    _guard: agents_runner::InflightGuard,
}

impl http_body::Body for Guarded {
    type Data = axum::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        std::pin::Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// `handle`, with Agents S1's step-aside around it: a model-using request counts as in flight until
/// its response body ends (a long chat stream included), not only while it arrives. A refused
/// request (status 400 or more) does not start the quiet window.
async fn handle(
    State(app): State<Arc<App>>,
    ConnectInfo(conn): ConnectInfo<serve::Conn>,
    req: Request<Body>,
) -> Response<Body> {
    let guard = app.agents.as_ref().and_then(|agents| {
        let whatwg = identity::whatwg_pathname_of(req.uri());
        let path = whatwg.as_deref().unwrap_or_else(|| req.uri().path());
        uses_model(req.method(), path).then(|| agents.interactive_guard())
    });
    let res = handle_request(State(app), ConnectInfo(conn), req).await;
    match guard {
        None => res,
        Some(mut guard) => {
            guard.set_quiet(res.status().as_u16() < 400);
            let (parts, body) = res.into_parts();
            Response::from_parts(
                parts,
                Body::new(Guarded {
                    inner: body,
                    _guard: guard,
                }),
            )
        }
    }
}

async fn handle_request(
    State(app): State<Arc<App>>,
    ConnectInfo(conn): ConnectInfo<serve::Conn>,
    req: Request<Body>,
) -> Response<Body> {
    let egress_ctx = egress::EgressContext::for_app(&app);
    // Extract optional additive session-lineage header (never exempts a tainted token; malformed
    // values fail closed when any taint exists).
    let lineage_hdr = hermes_diary_bridge::extract_lineage_header(req.headers());
    egress_ctx.set_lineage(lineage_hdr);
    // Lightweight read-only auth peek so EGRESS_CTX knows the active tenant AND verified
    // `CredentialScope` on line 1. `Legacy` and anonymous remain fail-closed when any taint exists.
    let has_auth_hdr = req.headers().contains_key(axum::http::header::COOKIE)
        || req
            .headers()
            .contains_key(axum::http::header::AUTHORIZATION);
    let raw_req_path = req.uri().path().to_owned();
    let norm_req_path = identity::whatwg_pathname_of(req.uri());
    let is_api_req = raw_req_path.starts_with("/api/")
        || norm_req_path
            .as_deref()
            .is_some_and(|p| p.starts_with("/api/"));
    let is_logout_req = norm_req_path.as_deref().unwrap_or(&raw_req_path) == "/api/auth/logout";
    let mut transition_cookies: Vec<String> = Vec::new();
    let old_cookie_names = app
        .identity
        .authenticator()
        .is_none_or(|a| a.config().old_cookie_names);
    if has_auth_hdr {
        let peek_creds = server_auth::Creds::from_headers(
            req.method().as_str(),
            req.headers()
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_bytes())),
        );
        let layer = Arc::clone(&app.identity);
        let now = identity::now_ms();
        let peeked = tokio::task::spawn_blocking(move || {
            let auth = layer.authenticator()?;
            let store = layer.store_blocking().ok()?;
            let (who, extra) = store
                .read(|r| {
                    let who = auth.authenticate_in(r, &peek_creds, now)?;
                    let extra =
                        auth.transition_cookies(r, &peek_creds, who.as_ref(), now)?;
                    Ok((who, extra))
                })
                .ok()?;
            let info = who.map(|who| {
                let scope = match &who.credential {
                    server_auth::Credential::Session { .. } => {
                        egress::CredentialScope::BrowserSession
                    }
                    server_auth::Credential::Device {
                        grant_id,
                        client_name,
                        ..
                    } => {
                        if server_auth::service::parse_client_name(client_name).is_some() {
                            egress::CredentialScope::ServiceToken {
                                token_id: grant_id.clone(),
                            }
                        } else {
                            egress::CredentialScope::DeviceToken {
                                grant_id: grant_id.clone(),
                            }
                        }
                    }
                    server_auth::Credential::Legacy => egress::CredentialScope::Legacy,
                };
                (who.user.id, scope)
            });
            Some((info, extra))
        })
        .await;
        if let Ok(Some((info, extra))) = peeked {
            transition_cookies = extra;
            if let Some((uid, scope)) = info {
                if matches!(scope, egress::CredentialScope::Legacy) {
                    egress_ctx.set_credential_scope(egress::CredentialScope::Legacy);
                } else {
                    egress_ctx.set_tenant(&uid);
                    egress_ctx.set_credential_scope(scope);
                }
            }
        }
    }
    let ctx_check = egress_ctx.clone();
    egress::scope_context(egress_ctx, async move {
        let mut res = handle_request_inner(app, conn, req).await;
        if ctx_check.was_taint_refused() && res.status() != StatusCode::FORBIDDEN {
            return hermes_diary_bridge::diary_tainted_refused_response();
        }
        if res.status() != StatusCode::SWITCHING_PROTOCOLS {
            if is_api_req {
                res.headers_mut().insert(
                    axum::http::header::HeaderName::from_static("cross-origin-resource-policy"),
                    axum::http::HeaderValue::from_static("same-origin"),
                );
            }
            // Never emit upgrade Set-Cookie headers on a refused (4xx/5xx) response.
            // Clearing legacy cookies when NOEVIA_OLD_COOKIE_NAMES=0 still applies.
            let attach_transition = !is_logout_req
                && !transition_cookies.is_empty()
                && (!old_cookie_names || res.status().as_u16() < 400);
            if attach_transition {
                let existing: Vec<String> = res
                    .headers()
                    .get_all(axum::http::header::SET_COOKIE)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .filter_map(|s| s.split('=').next().map(|n| n.trim().to_owned()))
                    .collect();
                for c in transition_cookies {
                    let name = c.split('=').next().unwrap_or("").trim();
                    if !existing.iter().any(|e| e == name) {
                        if let Ok(v) = axum::http::HeaderValue::from_str(&c) {
                            res.headers_mut()
                                .append(axum::http::header::SET_COOKIE, v);
                        }
                    }
                }
            }
        }
        res
    })
    .await
}

async fn handle_request_inner(
    app: Arc<App>,
    conn: serve::Conn,
    mut req: Request<Body>,
) -> Response<Body> {
    // A service token (the n8n node's) reaches only its three operations; first of all, so that HEAD
    // below is still HEAD here, and so no route (the front's, Node's, a workspace) is ever reached.
    // (The request's body is not `Sync`: only owned parts of it cross the await.)
    // The inbound gateway (`NOEVIA_GATEWAY=1`) does its own bearer check, in `answer` after the code-network
    // guard, so the service-scope gate (which would 403 a token outside its three operations) skips it.
    // `/app/hermes/`, when served, checks its own bearer too: only it accepts `workspace:hermes`.
    let hermes =
        app.config.workspace_hermes.is_some() && workspace_proxy::owns_hermes(req.uri().path());
    if !hermes && !gateway::owns(&app, req.uri().path()) {
        match identity::service_scope_pre(&req) {
            identity::Pre::Pass => {}
            identity::Pre::Deny => return identity::forbidden(),
            identity::Pre::Check(creds, path, method) => {
                if let Some(refused) =
                    identity::service_scope_check(&app, creds, path, method).await
                {
                    return refused;
                }
            }
        }
    }
    let is_diary_bridge = hermes_diary_bridge::owns(req.uri().path())
        || identity::whatwg_pathname_of(req.uri())
            .as_deref()
            .is_some_and(hermes_diary_bridge::owns);
    let is_novies_place = novies_place_routes::owns(req.uri().path())
        || identity::whatwg_pathname_of(req.uri())
            .as_deref()
            .is_some_and(novies_place_routes::owns);
    if req.method() == Method::HEAD
        && !is_diary_bridge
        && !is_novies_place
        && routes::head_is_get(req.uri().path())
        && identity::whatwg_pathname_of(req.uri())
            .as_deref()
            .is_none_or(routes::head_is_get)
    {
        *req.method_mut() = Method::GET;
    }
    answer(app, conn, req).await
}

async fn answer(app: Arc<App>, conn: serve::Conn, mut req: Request<Body>) -> Response<Body> {
    // Before any dispatch (static, ready, proxy): a request that arrived on web's own
    // code-network address gets 403 and nothing else (#1246). No local address: refuse.
    if app.code_net.enabled() {
        let refused = match conn.local { // host-hygiene: allow local-hostname -- Rust field access conn.local, not a hostname
            Some(local) => app.code_net.refuses(local).await,
            None => true,
        };
        if refused {
            return app.code_net.deny();
        }
    }
    // Every `/api/` route (reads included, and any future route not explicitly exempted in
    // `identity::API_ROUTE_EXCEPTIONS` or `identity::SIGN_IN_RETURNS`) checks Origin /
    // `Sec-Fetch-Site` before any route probe (`novie_screen`, `novie_tab`) or dispatch runs.
    // Non-canonical spellings never qualify for an exception.
    {
        let raw_api_path = req.uri().path().to_owned();
        let norm_api_path = identity::whatwg_pathname_of(req.uri());
        if raw_api_path.starts_with("/api/")
            || norm_api_path
                .as_deref()
                .is_some_and(|p| p.starts_with("/api/"))
        {
            let creds = server_auth::Creds::from_headers(
                req.method().as_str(),
                req.headers()
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_bytes())),
            );
            let check_path = match norm_api_path.as_deref() {
                Some(w) if w == raw_api_path => w.to_owned(),
                _ => "/api/__non_canonical__".to_owned(),
            };
            let check_method = req.method().as_str().to_owned();
            let layer = Arc::clone(&app.identity);
            match tokio::task::spawn_blocking(move || {
                layer.api_origin_allowed_blocking(&creds, &check_method, &check_path)
            })
            .await
            {
                Ok(Ok(true)) => {}
                Ok(Ok(false)) => return identity::origin_forbidden(),
                Ok(Err(rej)) => return axum::response::IntoResponse::into_response(rej),
                Err(_) => {
                    return axum::response::IntoResponse::into_response(
                        identity::Rejection::Unavailable,
                    )
                }
            }
        }
    }
    // R9 ONE top-level deny-by-default gate (covers ALL Rust and Node routes alike, independent
    // of NOEVIA_RUST_* switches, and refuses any non-canonical raw != norm path): when the caller
    // is Diary-tainted (or unbound/legacy while any tenant is tainted), ONLY strictly canonical
    // paths on `TAINTED_LOCAL_ONLY_ALLOWLIST` or Rust-owned per-request-gated routes
    // (`TAINTED_CONDITIONAL_EGRESS_GATED_ROUTES`: OpenAI gateway + Rust `/api/providers/test`)
    // may proceed. Runs right after `service_scope_check` so SQLite auth-store 500 fail-closed
    // semantics stay intact, and BEFORE every route dispatch.
    // Novie's screen is settled first: everybody who may not watch goes on as if the address meant nothing.
    let asked = novie_screen::knock(&app, &req);
    let watcher = match asked {
        Some((asks, creds)) if novie_screen::may_watch(&app, &creds).await => Some((asks, creds)),
        _ => None,
    };
    // Her door in the Agents tab, the same way.
    let talker = match novie_tab::knock(&app, &req) {
        Some(creds) => {
            let path = req.uri().path().to_owned();
            let him = novie_tab::who(&app, &creds, &path).await;
            if him.is_none() {
                novie_tab::turned_down(&mut req);
            }
            him.map(|him| (him, creds))
        }
        None => None,
    };
    // His side of her door into Noevia (novie_door.rs), the same way.
    let door = match novie_door::knock(&app, &req) {
        Some(creds) => {
            let path = req.uri().path().to_owned();
            novie_door::is_him(&app, creds, &path).await
        }
        None => false,
    };
    let top_raw_path = req.uri().path();
    let allow_conditional_rust = gateway::owns(&app, top_raw_path)
        || watcher.is_some()
        || talker.is_some()
        || door
        || (top_raw_path == "/api/providers/test"
            && routes::dispatch_under(req.method().as_str(), top_raw_path, app.config.switches())
                == Some(routes::Native::ProviderTest))
        || (top_raw_path.starts_with("/api/diary/")
            && routes::dispatch_under(req.method().as_str(), top_raw_path, app.config.switches())
                == Some(routes::Native::Diary))
        || (req.method() == Method::POST
            && app.flows.is_some()
            && flows_routes::hook_id(top_raw_path).is_some())
        || (app.config.workspace_novies_place.is_some()
            && matches!(
                top_raw_path,
                novies_place_routes::PREFIX
                    | novies_place_routes::SNAPSHOT_PATH
                    | novies_place_routes::META_PATH
            ));
    // The Hermes workspace asks the same question itself, once it knows whose key it was given and before anything goes on
    // to Hermes (workspace_proxy::serve). Here a phone app's key in a header of its own is still nobody's, and nobody is
    // refused while any key has a lock. Only an address that means what it says: no other route may pick it up on the way.
    let asks_itself = app.config.workspace_hermes.is_some()
        && workspace_proxy::owns_hermes(top_raw_path)
        && identity::whatwg_pathname_of(req.uri()).as_deref() == Some(top_raw_path);
    if !asks_itself
        && !legacy_proxy::is_canonical_tainted_path_allowed(top_raw_path, allow_conditional_rust)
        && egress::check_external_egress_allowed_async().await.is_err()
    {
        return hermes_diary_bridge::diary_tainted_refused_response();
    }
    if let Some((asks, creds)) = watcher {
        return novie_screen::serve(&app, asks, creds, req);
    }
    if let Some((him, creds)) = talker {
        return novie_tab::serve(&app, him, creds, req).await;
    }
    if door {
        return novie_door::serve(&app, req).await;
    }
    // Owner-account loop Slice 1 (AT-1 / AT-45): internal loop turn paths are never reachable
    // through the public listener (regardless of Host header or headers sent by the caller).
    if owner_loop::is_internal_path(req.uri().path())
        || identity::whatwg_pathname_of(req.uri())
            .as_deref()
            .is_some_and(owner_loop::is_internal_path)
    {
        return reply::error(StatusCode::NOT_FOUND, "Not found", true);
    }
    // The inbound OpenAI-compatible gateway, after the code-network guard above. It takes the request's
    // owned parts only: the body is not `Sync` and must not cross an await.
    if gateway::owns(&app, req.uri().path()) {
        let (method, path, bearer) = (
            req.method().clone(),
            req.uri().path().to_owned(),
            gateway::bearer_of(&req),
        );
        // The key and the rate come first, so a body is read only for a caller let in.
        let info = match gateway::admit(&app, bearer).await {
            Ok(info) => info,
            Err(res) => return *res,
        };
        let body = if gateway::wants_body(&method, &path) {
            match axum::body::to_bytes(req.into_body(), gateway_chat::MAX_BODY).await {
                Ok(b) => b,
                Err(_) => return gateway::too_large(),
            }
        } else {
            drop(req);
            bytes::Bytes::new()
        };
        return gateway::serve(&app, &info, method, path, body).await;
    }
    // Scoped read-only web search & fetch for isolated assistants (`/api/web/search`, `/api/web/fetch`):
    // requires a live `web_search` service token, honours account web policy and Diary egress gate.
    if web_search_routes::owns(req.uri().path())
        || identity::whatwg_pathname_of(req.uri())
            .as_deref()
            .is_some_and(web_search_routes::owns)
    {
        return web_search_routes::serve(&app, req).await;
    }
    // Owner-explicit local-only read-only Hermes Diary bridge (`/api/diary/hermes-bridge/*` and
    // `/api/internal/hermes-diary/v1/*`, default OFF behind held switch NOEVIA_HERMES_DIARY_BRIDGE).
    if hermes_diary_bridge::owns(req.uri().path())
        || identity::whatwg_pathname_of(req.uri())
            .as_deref()
            .is_some_and(hermes_diary_bridge::owns)
    {
        return hermes_diary_bridge::serve_public(&app, conn.peer.ip(), req).await;
    }
    // Embedded workspaces (`/app/n8n/`, owner only; `/app/hermes/` below): answered whole by workspace_proxy.rs when the
    // operator set `NOEVIA_WORKSPACE_N8N_UPSTREAM`; unset, the subpath is an ordinary path.
    if let Some(target) = app.config.workspace_n8n.as_ref() {
        if workspace_proxy::owns(req.uri().path()) {
            return workspace_proxy::serve(
                &app,
                workspace_proxy::N8N_PREFIX,
                target,
                req,
                conn.peer,
            )
            .await;
        }
    }
    // The Hermes web UI (`/app/hermes/`), the same rules with its own upstream
    // (`NOEVIA_WORKSPACE_HERMES_UPSTREAM`); unset, the subpath is an ordinary path (404 as before).
    if let Some(target) = app.config.workspace_hermes.as_ref() {
        if workspace_proxy::owns_hermes(req.uri().path()) {
            return workspace_proxy::serve(
                &app,
                workspace_proxy::HERMES_PREFIX,
                target,
                req,
                conn.peer,
            )
            .await;
        }
    }
    // Read-only static workspace ("Novie's Place", `/app/novies-place/`): owner session only,
    // zero egress, zero writes, default OFF unless NOEVIA_WORKSPACE_NOVIE_PLACE=1.
    if let Some(dir) = app.config.workspace_novies_place.as_ref() {
        if novies_place_routes::owns(req.uri().path())
            || identity::whatwg_pathname_of(req.uri())
                .as_deref()
                .is_some_and(novies_place_routes::owns)
        {
            return novies_place_routes::serve(&app, dir, req).await;
        }
    }
    let path = req.uri().path().to_string();
    // A coworker's backing project is the coworker's to change (sbstndalton/noevia#2446): no
    // `/api/projects/{id}...` route, Rust's or Node's, may name it. Checked on the raw path and on
    // Node's WHATWG pathname, so no spelling of the id reaches a handler.
    if hidden_project_path(&path)
        || identity::whatwg_pathname_of(req.uri())
            .as_deref()
            .is_some_and(hidden_project_path)
    {
        return reply::json(
            StatusCode::NOT_FOUND,
            &serde_json::json!({"error": "no such project"}),
            true,
        );
    }
    let switches = app.config.switches();
    let mut native = routes::dispatch_under(req.method().as_str(), &path, switches);
    // Node routes on the WHATWG pathname (`new URL(req.url, base)`): a Rust-owned switched route
    // is matched on it too, so "/api/x/../auth/session" is the same route as "/api/auth/session".
    let whatwg = identity::whatwg_pathname_of(req.uri());
    if let Some(w) = whatwg.as_deref().filter(|w| *w != path) {
        let on_whatwg = routes::dispatch_under(req.method().as_str(), w, switches);
        if matches!(
            on_whatwg,
            Some(
                routes::Native::Account
                    | routes::Native::Projects
                    | routes::Native::WebAddress
                    | routes::Native::Usage
                    | routes::Native::Flows
                    | routes::Native::Constitution
                    | routes::Native::SamplingSettings
                    | routes::Native::ReasoningSettings
                    | routes::Native::StorageMetadata
                    | routes::Native::StorageBrowse
                    | routes::Native::RoutingMode
                    | routes::Native::RoutingDefault
                    | routes::Native::Stats
                    | routes::Native::QuotaHub
                    | routes::Native::ModsDescribe
                    | routes::Native::Brain
                    | routes::Native::BrainHarness
                    | routes::Native::EngineDevices
                    | routes::Native::BrainMode
                    | routes::Native::CodePolicy
                    | routes::Native::CodeHarnesses
                    | routes::Native::CodeEgressStatus
                    | routes::Native::Export
                    | routes::Native::ChatgptStatus
                    | routes::Native::Diary
                    | routes::Native::Models
                    | routes::Native::PublicPages
                    | routes::Native::PluginDirectory
                    | routes::Native::DecisionSettings
                    | routes::Native::StorageIntegrations
                    | routes::Native::ProviderTest
                    | routes::Native::ChatgptOAuth
                    | routes::Native::ProviderModels
                    | routes::Native::Offsite
                    | routes::Native::AdminUsers
                    | routes::Native::Connectors
                    | routes::Native::Providers
                    | routes::Native::Health
                    | routes::Native::AutoRoles
                    | routes::Native::Specialists
                    | routes::Native::McpCredentials
                    | routes::Native::McpDirectory
                    | routes::Native::AutotuneSettings
                    | routes::Native::ToolboxPicker
                    | routes::Native::ToolboxesPermitted
                    | routes::Native::ToolApprovals
                    | routes::Native::ChatFramingSuggest
                    | routes::Native::ChatTurn
            )
        ) {
            native = on_whatwg;
        }
    }
    // Track R7: the Code task actions are the project routes' too (code_routes.rs); core has no
    // Code routes any more.
    if native.is_none() {
        let at = whatwg.as_deref().unwrap_or(&path);
        if code_routes::parse(req.method().as_str(), at).is_some() {
            native = Some(routes::Native::Projects);
        }
    }
    // Track R5: with NOEVIA_RUST_BROWSER=1 the Browser task actions are the project routes' too
    // (browser_routes.rs); unset, they stay Node's.
    if native.is_none() && app.config.browser.executor {
        let at = whatwg.as_deref().unwrap_or(&path);
        if browser_routes::owns(req.method().as_str(), at) {
            native = Some(routes::Native::Projects);
        }
    }
    // Track R5 (port 7): with NOEVIA_RUST_BROWSER_REFUSE=1 and no Browser executor here, the Browser
    // task write methods are the project routes' too, refused there with core's 404 (browser_routes.rs).
    if native.is_none() {
        let at = whatwg.as_deref().unwrap_or(&path);
        if app.config.browser.refuses(req.method().as_str(), at) {
            native = Some(routes::Native::Projects);
        }
    }
    // Track R11: with NOEVIA_RUST_MODEL_WRITES=rust the inference budget, idle unload and preset
    // PUTs, GET /api/models/mtp-artifact and POST /api/models/pull are the models routes' too
    // (model_writes_routes.rs, model_pull_routes.rs, model_pull_post.rs); unset, they stay Node's.
    if native.is_none() && app.config.model_writes.on {
        let at = whatwg.as_deref().unwrap_or(&path);
        if app.config.model_writes.answers(req.method(), at) {
            native = Some(routes::Native::Models);
        }
    }
    // Track R11 (S9b): with NOEVIA_RUST_MODEL_MANAGER=rust every method under /api/model-manager/
    // but the exact scan GET is the models routes' too (model_manager_routes.rs, which relays the
    // sweep start to Node itself); unset, they stay Node's.
    if app.config.model_manager.on {
        let at = whatwg.as_deref().unwrap_or(&path);
        if app.config.model_manager.answers(req.method(), at) {
            native = Some(routes::Native::Models);
        }
    }
    // #2550: unless the native runner runs here, the auto-tune start's POST is Node's, unparsed
    // (the legacy proxy, as before #2516), so no spelling of its path meets the front's checks.
    if native == Some(routes::Native::Models)
        && [Some(path.as_str()), whatwg.as_deref()]
            .into_iter()
            .flatten()
            .any(|p| {
                autotune_read_routes::start_is_nodes(
                    req.method().as_str(),
                    p,
                    app.config.autotune.is_some() || app.config.autoengine.is_some(),
                )
            })
    {
        native = None;
    }
    // sbstndalton/noevia#2953: with NOEVIA_PROJECT_TEXT_SEARCH=1 the front answers
    // GET /api/workspace/search (project_routes.rs); unset, it stays an unowned path, Node's.
    if native.is_none()
        && app.config.project_text_search
        && req.method() == axum::http::Method::GET
        && whatwg.as_deref().unwrap_or(&path) == routes::PROJECT_TEXT_SEARCH
    {
        native = Some(routes::Native::Projects);
    }
    // Subscription sign-in slice 1: every method under /api/cli-providers (cli_provider_routes.rs,
    // no routes-file row, like chat/stop below): the front answers it whole (gate, then the
    // `cliSignIn` 404, then its own 404s and 405s); Node never had these routes.
    if native.is_none() && cli_provider_routes::owns(whatwg.as_deref().unwrap_or(&path)) {
        let p = whatwg.clone().unwrap_or_else(|| path.clone());
        return cli_provider_routes::serve(&app, req, p).await;
    }
    // noevia-rs#918: the front answers POST /api/chat/stop (chat_detach.rs, no routes-file row): the
    // explicit Stop of a turn that outlives its client. Only this front runs such turns; Node has no route.
    // noevia-rs#1034: and POST /api/chat/running, whether such a turn is still there.
    if native.is_none() && req.method() == axum::http::Method::POST {
        let asked = whatwg.as_deref().unwrap_or(&path);
        if let Some(own) = [chat_detach::STOP_PATH, chat_detach::RUNNING_PATH]
            .into_iter()
            .find(|p| *p == asked)
        {
            return chat_detach::serve(&app, req, own).await;
        }
    }
    // Track R12: the front answers POST /api/admin/secrets/rotate (secrets_rotate_routes.rs, no
    // routes-file row); NOEVIA_RUST_SECRETS_ROTATE is retired, Node no longer rotates.
    #[cfg(feature = "rust-storage-reads")]
    if native.is_none()
        && req.method() == axum::http::Method::POST
        && whatwg.as_deref().unwrap_or(&path) == secrets_rotate_routes::ROUTE
    {
        return secrets_rotate_routes::serve(&app, req).await;
    }
    let served_bundle = match native {
        Some(routes::Native::Ready) => true,
        Some(routes::Native::Static) => static_files::canonical(&path),
        Some(
            routes::Native::Account
            | routes::Native::Projects
            | routes::Native::WebAddress
            | routes::Native::Usage
            | routes::Native::Flows
            | routes::Native::SamplingSettings
            | routes::Native::ReasoningSettings
            | routes::Native::StorageMetadata
            | routes::Native::StorageBrowse
            | routes::Native::RoutingMode
            | routes::Native::RoutingDefault
            | routes::Native::Stats
            | routes::Native::QuotaHub
            | routes::Native::ModsDescribe
            | routes::Native::Brain
            | routes::Native::BrainHarness
            | routes::Native::EngineDevices
            | routes::Native::BrainMode
            | routes::Native::CodePolicy
            | routes::Native::CodeHarnesses
            | routes::Native::CodeEgressStatus
            | routes::Native::Export
            | routes::Native::ChatgptStatus
            | routes::Native::Diary
            | routes::Native::Models
            | routes::Native::PublicPages
            | routes::Native::PluginDirectory
            | routes::Native::DecisionSettings
            | routes::Native::StorageIntegrations
            | routes::Native::ProviderTest
            | routes::Native::ChatgptOAuth
            | routes::Native::ProviderModels
            | routes::Native::Offsite
            | routes::Native::AdminUsers
            | routes::Native::Connectors
            | routes::Native::Providers
            | routes::Native::Health
            | routes::Native::AutoRoles
            | routes::Native::Specialists
            | routes::Native::McpCredentials
            | routes::Native::McpDirectory
            | routes::Native::AutotuneSettings
            | routes::Native::ToolboxPicker
            | routes::Native::ToolboxesPermitted
            | routes::Native::ToolApprovals
            | routes::Native::ChatFramingSuggest
            | routes::Native::ChatTurn,
        )
        | Some(routes::Native::Constitution)
        | None => false,
    };
    // A model or role write Node's gate lets through drops the shared /api/stats answer first.
    if let Some(write) = stats_routes::invalidation(&app, &req, whatwg.as_deref()) {
        write.run(&app).await;
    }
    if !served_bundle {
        // Node's gate wrote these on every request it saw; since M3 it no longer can.
        let creds = server_auth::Creds::from_headers(
            req.method().as_str(),
            req.headers()
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_bytes())),
        );
        let (identity, writes) = (Arc::clone(&app.identity), Arc::clone(&app.writes));
        let now = identity::now_ms();
        // Chat port S3: the account of an authenticated /api/ request, as Node's request gate saw it,
        // for its change journal reader (chat_activity.rs).
        let api = whatwg.as_deref().unwrap_or(&path).starts_with("/api/");
        let activity = Arc::clone(&app.activity);
        #[cfg(feature = "rust-storage-reads")]
        let legacy = (!legacy_webdav::bearer(
            req.headers()
                .get(axum::http::header::AUTHORIZATION)
                .map(|v| v.as_bytes()),
        ))
        .then(|| Arc::clone(&app));
        let _ = tokio::task::spawn_blocking(move || {
            let user = writes.upkeep_blocking(identity.authenticator(), &creds, now);
            // Track R14: core's legacy WebDAV storage setup for this account (NOEVIA_RUST_LEGACY_WEBDAV).
            #[cfg(feature = "rust-storage-reads")]
            if let (Some(user), Some(app)) = (&user, &legacy) {
                legacy_webdav::nudge(app, user);
            }
            if let Some(user) = user.filter(|_| api) {
                activity.record(&user, now);
            }
        })
        .await;
    }
    // Owner-account loop Slice 1: admin-session enable/disable/clear-off/status routes.
    // Dispatched before agents_routes so /api/admin/agents/owner-loop/* works regardless of
    // NOEVIA_AGENTS_FEED and is never swallowed by agents_routes::serve.
    if whatwg.as_deref().is_some_and(owner_loop::owns) {
        let p = whatwg.unwrap_or_default();
        return owner_loop::serve(&app, req, p).await;
    }
    // Agents S1: with NOEVIA_AGENTS_FEED=1 the front answers /api/agents/* and /api/admin/agents*
    // (agents_routes.rs); unset, they stay unowned paths, Node's.
    if native.is_none()
        && app.config.agents_feed
        && whatwg.as_deref().is_some_and(agents_routes::owns)
    {
        let p = whatwg.unwrap_or_default();
        return agents_routes::serve(&app, req, p).await;
    }
    if let Some(p) = whatwg.as_deref() {
        let fallback = residual_fallback::classify(req.method().as_str(), p).or_else(|| {
            (p != path
                && ["/api/", "/api/models", "/api/connect"].contains(&p)
                && routes::route_for(p).is_none()
                && (residual_fallback::classify(req.method().as_str(), &path).is_some()
                    || path.starts_with("/api/providers/")))
            .then_some(residual_fallback::Kind::Missing)
        });
        if let Some(kind) = fallback {
            return residual_fallback::serve(&app, req, p.to_string(), kind).await;
        }
        // The account deletion handler answers every shape it is dispatched (its own 404 for a
        // trailing slash, before the gate), so it is never second-guessed here.
        let taken = matches!(native, Some(routes::Native::AdminUsers))
            || (native.is_some() && routes::takes_exactly(req.method().as_str(), p));
        if !taken && !server_account::features::owns(p) {
            if let Some(kind) = residual_fallback::classify_unrouted(p) {
                return residual_fallback::serve(&app, req, p.to_string(), kind).await;
            }
        }
    }
    // Chat framing settings (core routes/chat-framing.cjs): with NOEVIA_RUST_FRAMING_SETTINGS=1 the
    // front answers the exact path, every method (framing_settings_routes.rs); unset, Node's.
    if native.is_none()
        && app.config.framing_settings
        && whatwg.as_deref() == Some(framing_settings_routes::PATH)
    {
        return framing_settings_routes::serve(&app, req).await;
    }
    // Track R11: the front answers /api/embedding, every method (embedding_admin_routes.rs);
    // NOEVIA_RUST_EMBEDDING_ADMIN is retired.
    if native.is_none() && app.config.embedding_admin.answers(whatwg.as_deref()) {
        let p = whatwg.unwrap_or_default();
        return embedding_admin_routes::serve(&app, req, p).await;
    }
    match native {
        Some(routes::Native::StorageMetadata) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-reads")]
            {
                storage_read_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-reads"))]
            {
                let _ = p;
                reply::error(StatusCode::SERVICE_UNAVAILABLE, "Storage unavailable", true)
            }
        }
        Some(routes::Native::StorageBrowse) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-browse")]
            {
                storage_browse_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-browse"))]
            {
                let _ = p;
                reply::error(StatusCode::SERVICE_UNAVAILABLE, "Storage unavailable", true)
            }
        }
        Some(routes::Native::RoutingMode) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            routing_mode_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::WebAddress) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            web_address_routes::serve(&app, req, p).await
        }
        Some(routes::Native::Account) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            account_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::ReasoningSettings) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            reasoning_settings_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::SamplingSettings) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            sampling_settings_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Usage) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            usage_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Flows) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            flows_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Constitution) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            constitution_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Projects) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            project_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::RoutingDefault) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            routing_default_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::QuotaHub) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            quota_hub_routes::serve(&app, req, p).await
        }
        Some(routes::Native::ModsDescribe) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            mods_describe_routes::serve(&app, req, p).await
        }
        Some(routes::Native::Brain) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            brain_routes::serve(&app, req, p).await
        }
        Some(routes::Native::BrainHarness) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            brain_harness::serve(&app, req, p).await
        }
        Some(routes::Native::EngineDevices) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            engine_devices_routes::serve(&app, req, p).await
        }
        Some(routes::Native::BrainMode) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            brain_mode_routes::serve(&app, req, p).await
        }
        Some(routes::Native::CodePolicy) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            code_policy_routes::serve(&app, req, p).await
        }
        Some(routes::Native::CodeHarnesses) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            code_harness_routes::serve(&app, req, p).await
        }
        Some(routes::Native::CodeEgressStatus) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            code_egress::serve_status(&app, req, p).await
        }
        Some(routes::Native::Stats) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            stats_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::ChatgptStatus) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-chatgpt-status")]
            {
                chatgpt_status_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-chatgpt-status"))]
            {
                let _ = p;
                app.proxy.forward(conn.peer, req).await
            }
        }
        Some(routes::Native::ProviderModels) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-reads")]
            {
                provider_models_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-reads"))]
            {
                let _ = (p, conn, req);
                reply::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Provider models unavailable",
                    true,
                )
            }
        }
        Some(routes::Native::McpCredentials) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-reads")]
            {
                mcp_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-reads"))]
            {
                let _ = (p, conn, req);
                reply::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "MCP credentials unavailable",
                    true,
                )
            }
        }
        Some(routes::Native::McpDirectory) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-reads")]
            {
                mcp_directory_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-reads"))]
            {
                let _ = (p, conn, req);
                reply::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "MCP directory unavailable",
                    true,
                )
            }
        }
        Some(routes::Native::AutotuneSettings) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            autotune_settings_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::ToolApprovals) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            tool_approval_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::ChatFramingSuggest) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            chat_framing_suggest::serve(&app, req, p).await
        }
        Some(routes::Native::ChatTurn) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            chat_turn::serve(&app, conn, req, p).await
        }
        Some(routes::Native::ToolboxPicker) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-reads")]
            {
                toolbox_picker::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-reads"))]
            {
                let _ = (p, conn, req);
                reply::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Toolboxes unavailable",
                    true,
                )
            }
        }
        Some(routes::Native::ToolboxesPermitted) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-reads")]
            {
                toolbox_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-reads"))]
            {
                let _ = (p, conn, req);
                reply::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Toolboxes unavailable",
                    true,
                )
            }
        }
        Some(routes::Native::Providers) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-reads")]
            {
                provider_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-reads"))]
            {
                let _ = (p, conn, req);
                reply::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Providers unavailable",
                    true,
                )
            }
        }
        Some(routes::Native::AdminUsers) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            admin_user_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Health) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            health_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Specialists) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            specialists_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::AutoRoles) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            auto_roles_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::ChatgptOAuth) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-chatgpt-status")]
            {
                chatgpt_oauth_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-chatgpt-status"))]
            {
                let _ = p;
                reply::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ChatGPT sign-in unavailable",
                    true,
                )
            }
        }
        Some(routes::Native::Offsite) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            offsite_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Connectors) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            connector_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Export) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            export_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Diary) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            diary_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Models) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            model_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::PublicPages) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", false);
            };
            public_pages::serve(&app, conn, req, p).await
        }
        Some(routes::Native::PluginDirectory) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            plugin_directory_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::StorageIntegrations) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-reads")]
            {
                storage_integration_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-reads"))]
            {
                let _ = (p, conn, req);
                reply::error(StatusCode::SERVICE_UNAVAILABLE, "Storage unavailable", true)
            }
        }
        Some(routes::Native::ProviderTest) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            #[cfg(feature = "rust-storage-reads")]
            {
                provider_test_routes::serve(&app, conn, req, p).await
            }
            #[cfg(not(feature = "rust-storage-reads"))]
            {
                let _ = (p, conn, req);
                reply::error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Provider test unavailable",
                    true,
                )
            }
        }
        Some(routes::Native::DecisionSettings) => {
            let Some(p) = whatwg else {
                return reply::error(StatusCode::BAD_REQUEST, "invalid URL", true);
            };
            decision_settings_routes::serve(&app, conn, req, p).await
        }
        Some(routes::Native::Ready) => {
            if app.config.front_only {
                health::ready_alone(app.config.data_dir.as_deref(), app.version.as_deref()).await
            } else if app.proxy.is_in_process() {
                app.proxy.forward(conn.peer, req).await
            } else {
                health::ready(&app.config.upstream, app.version.as_deref()).await
            }
        }
        Some(routes::Native::Static) if static_files::canonical(&path) => {
            let statics = app.statics.clone();
            let (method, headers) = (req.method().clone(), req.headers().clone());
            let creds = novie_tab::creds(&method, &headers);
            // File reads and first-time compression are blocking work.
            let mut res =
                tokio::task::spawn_blocking(move || statics.serve(&method, &headers, &path))
                    .await
                    .unwrap_or_else(|_| {
                        reply::error(StatusCode::INTERNAL_SERVER_ERROR, "read error", false)
                    });
            novie_tab::page_may_hear(&app, &creds, &mut res).await;
            res
        }
        // The refusal table (residual_fallback.rs TABLE): a method a route row leaves out, which Node
        // answered with its 404 or 405 after its gate, is answered here, after the same gate. Last,
        // so no handler above is second-guessed; only where no native handler takes the request.
        None if whatwg
            .as_deref()
            .is_some_and(|p| residual_fallback::row_for(req.method().as_str(), p).is_some()) =>
        {
            let p = whatwg.unwrap_or_default();
            match residual_fallback::row_for(req.method().as_str(), &p) {
                Some(row) => {
                    residual_fallback::serve(&app, req, p, residual_fallback::Kind::Row(row)).await
                }
                None => chat_edge::forward_node(&app, conn, req).await,
            }
        }
        // Node-owned: forwarded without a client-named lease (#2485).
        _ => chat_edge::forward_node(&app, conn, req).await,
    }
}

/// The front's router; serve it with [`serve::serve`] (or axum's
/// `into_make_service_with_connect_info::<serve::Conn>()`, which has no timeouts).
pub fn router(app: Arc<App>) -> Router {
    Router::new().fallback(handle).with_state(app)
}

mod machine_json;
pub mod restore_reconcile;

/// What a start does to the stored tasks, in this order, before the first request is served. main.rs
/// calls it, and so does every test that restarts a server: one that left it out would prove nothing.
pub async fn before_serving(app: &std::sync::Arc<App>) {
    // Complete the source-text sweep before the project store or public requests can run.
    source_startup::run(app).await;
    // Reconcile stale/restored agent runs and task journals before serving.
    restore_reconcile::run(app).await;
}
pub mod source_startup;

pub mod dav;

#[cfg(test)]
mod feature_literal_compatibility_tests {
    #[test]
    fn research_job_feature_literal_matches_its_store() {
        assert!(
            super::FEATURES.contains(&server_projects::research_jobs::RESEARCH_JOBS_STORE_MARKER)
        );
    }
}

#[cfg(test)]
mod uses_model_tests {
    use super::uses_model;
    use axum::http::Method;

    #[test]
    fn the_model_using_posts_are_named_and_nothing_else() {
        for p in [
            "/api/chat",
            "/api/diary/local-exchange",
            "/api/chat-framing/suggest",
            "/api/projects/p1/code",
            "/api/projects/p1/code/approve",
            "/api/projects/p1/code/0123abcd/cancel",
        ] {
            assert!(uses_model(&Method::POST, p), "{p}");
            assert!(!uses_model(&Method::GET, p), "GET {p}");
        }
        for p in [
            "/api/chats/search",
            "/api/projects//code",
            "/api/projects/p1/codes",
            "/api/projects/p1/files",
            "/api/agents/runs",
            "/api/chat-framing/preferences",
        ] {
            assert!(!uses_model(&Method::POST, p), "{p}");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod api_origin_answer_tests {
    use super::*;
    use axum::http::header;
    use std::net::SocketAddr;

    fn test_app_with_env(
        db_origin: &str,
        env_origin: Option<&str>,
        old_cookie_names: bool,
    ) -> (tempfile::TempDir, Arc<App>) {
        let dir = tempfile::tempdir().unwrap();
        let db = server_store::rusqlite::Connection::open(server_store::db_path(dir.path()))
            .unwrap();
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))
        .unwrap();
        let now = identity::now_ms();
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at)
             VALUES('u1','qa','qa','QA','member','unused','wa',?1,?1)",
            [now],
        )
        .unwrap();
        // Remaining lifetime is 1 hour (3_600 s), far below 30 days.
        db.execute(
            "INSERT INTO sessions(id_hash,user_id,csrf_hash,created_at,last_seen_at,expires_at,user_agent,ip)
             VALUES(?1,'u1',?2,?3,?3,?4,'qa','127.0.0.1')",
            (
                server_auth::js::digest("legacy-sess"),
                server_auth::js::digest("legacy-csrf"),
                now,
                now + 3_600_000,
            ),
        )
        .unwrap();
        db.execute(
            "INSERT INTO settings(key,value) VALUES('public_origin',?1)",
            [db_origin],
        )
        .unwrap();
        let cfg = config::Config::from_lookup(|k| match k {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(dir.path().to_string_lossy().into_owned()),
            "NOEVIA_START_ID" => Some("11111111111111111111111111111111".into()),
            "PUBLIC_ORIGIN" => env_origin.map(str::to_owned),
            "NOEVIA_OLD_COOKIE_NAMES" => Some(if old_cookie_names { "1" } else { "0" }.into()),
            _ => None,
        })
        .unwrap();
        let app = App::new(cfg);
        (dir, app)
    }

    fn test_app(public_origin: &str, old_cookie_names: bool) -> (tempfile::TempDir, Arc<App>) {
        test_app_with_env(public_origin, Some(public_origin), old_cookie_names)
    }

    async fn send(
        app: Arc<App>,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
    ) -> Response<Body> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let req = builder.body(Body::empty()).unwrap();
        let conn = serve::Conn {
            peer: "127.0.0.1:40000".parse::<SocketAddr>().unwrap(),
            local: Some("127.0.0.1:8021".parse::<SocketAddr>().unwrap()),
        };
        handle_request(State(app), ConnectInfo(conn), req).await
    }

    #[tokio::test]
    async fn real_answer_enforces_origin_corp_and_remaining_max_age_upgrade() {
        let (_d, app) = test_app("https://noevia.example.test", true);

        // same-site GET is refused by the real handler with 403 and no Set-Cookie.
        let refused = send(
            Arc::clone(&app),
            "GET",
            "/api/auth/session",
            &[
                ("cookie", "cowork_session=legacy-sess; cowork_csrf=legacy-csrf"),
                ("sec-fetch-site", "same-site"),
            ],
        )
        .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert!(refused.headers().get_all(header::SET_COOKIE).iter().next().is_none());
        assert_eq!(
            refused.headers().get("cross-origin-resource-policy").and_then(|v| v.to_str().ok()),
            Some("same-origin")
        );

        // same-origin GET succeeds, sets CORP: same-origin, and issues __Host- cookies with remaining Max-Age (< 3601s).
        let ok = send(
            Arc::clone(&app),
            "GET",
            "/api/auth/session",
            &[
                ("cookie", "cowork_session=legacy-sess; cowork_csrf=legacy-csrf"),
                ("sec-fetch-site", "same-origin"),
            ],
        )
        .await;
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(
            ok.headers().get("cross-origin-resource-policy").and_then(|v| v.to_str().ok()),
            Some("same-origin")
        );
        let cookies: Vec<String> = ok
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        assert_eq!(cookies.len(), 2, "{cookies:?}");
        assert!(cookies[0].starts_with("__Host-noevia_session=legacy-sess;"));
        assert!(cookies[1].starts_with("__Host-noevia_csrf=legacy-csrf;"));
        for c in &cookies {
            let age: i64 = c
                .split(';')
                .find_map(|p| p.trim().strip_prefix("Max-Age="))
                .unwrap()
                .parse()
                .unwrap();
            assert!(age > 3500 && age <= 3600, "expected remaining Max-Age, got {age} in {c}");
            assert!(c.ends_with("; Secure") && !c.contains("Domain="));
        }

        // Cross-site callback: image refused (403), top-level navigate/document passes origin gate (not "origin not allowed").
        let cb_img = send(
            Arc::clone(&app),
            "GET",
            "/api/mcp-oauth/callback?code=x&state=y",
            &[
                ("cookie", "cowork_session=legacy-sess"),
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-mode", "no-cors"),
                ("sec-fetch-dest", "image"),
            ],
        )
        .await;
        assert_eq!(cb_img.status(), StatusCode::FORBIDDEN);

        let cb_nav = send(
            Arc::clone(&app),
            "GET",
            "/api/mcp-oauth/callback?code=x&state=y",
            &[
                ("cookie", "cowork_session=legacy-sess"),
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-dest", "document"),
            ],
        )
        .await;
        let cb_body = axum::body::to_bytes(cb_nav.into_body(), 4096).await.unwrap();
        assert!(
            !String::from_utf8_lossy(&cb_body).contains("origin not allowed"),
            "top-level navigation must pass origin gate"
        );

        // Plain HTTP in Release A: read (GET /api/auth/session) without Sec-Fetch-Site or Origin
        // keeps working and emits only legacy cookies (never __Host-).
        let (_dh, http_app) = test_app("http://127.0.0.1:8021", true);
        let http_ok = send(
            Arc::clone(&http_app),
            "GET",
            "/api/auth/session",
            &[("cookie", "cowork_session=legacy-sess; cowork_csrf=legacy-csrf")],
        )
        .await;
        assert_eq!(http_ok.status(), StatusCode::OK);
        assert!(http_ok.headers().get_all(header::SET_COOKIE).iter().next().is_none());
        let http_body = axum::body::to_bytes(http_ok.into_body(), 4096).await.unwrap();
        let http_json: serde_json::Value = serde_json::from_slice(&http_body).unwrap();
        assert_eq!(http_json.get("oldCookieNames"), Some(&serde_json::Value::Bool(true)));

        // Plain HTTP write with Origin works in Release A and clears legacy cookies on logout without __Host-.
        let http_logout = send(
            Arc::clone(&http_app),
            "POST",
            "/api/auth/logout",
            &[
                ("cookie", "cowork_session=legacy-sess; cowork_csrf=legacy-csrf"),
                ("x-csrf-token", "legacy-csrf"),
                ("origin", "http://127.0.0.1:8021"),
            ],
        )
        .await;
        assert_eq!(http_logout.status(), StatusCode::OK);
        let logout_cookies: Vec<String> = http_logout
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        assert!(logout_cookies.iter().any(|c| c.starts_with("cowork_session=;")));
        assert!(logout_cookies.iter().any(|c| c.starts_with("cowork_csrf=;")));
        assert!(logout_cookies.iter().all(|c| !c.starts_with("__Host-")), "{logout_cookies:?}");

        // Release B (NOEVIA_OLD_COOKIE_NAMES=0) refuses an http:// PUBLIC_ORIGIN in Config::from_lookup.
        let cfg_err = config::Config::from_lookup(|k| match k {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some("/tmp/unused-qa-dir".into()),
            "NOEVIA_START_ID" => Some("11111111111111111111111111111111".into()),
            "PUBLIC_ORIGIN" => Some("http://127.0.0.1:8021".into()),
            "NOEVIA_OLD_COOKIE_NAMES" => Some("0".into()),
            _ => None,
        })
        .unwrap_err();
        assert!(cfg_err.contains("NOEVIA_OLD_COOKIE_NAMES=0"), "{cfg_err}");

        // Node-forwarded route (/api/chats) is refused 403 by the real handler before proxying.
        let node_refused = send(
            Arc::clone(&app),
            "GET",
            "/api/chats",
            &[
                ("cookie", "cowork_session=legacy-sess; cowork_csrf=legacy-csrf"),
                ("sec-fetch-site", "same-site"),
            ],
        )
        .await;
        assert_eq!(node_refused.status(), StatusCode::FORBIDDEN);
        assert!(node_refused.headers().get_all(header::SET_COOKIE).iter().next().is_none());
        assert_eq!(
            node_refused.headers().get("cross-origin-resource-policy").and_then(|v| v.to_str().ok()),
            Some("same-origin")
        );

        // Sec-Fetch-Site: none on a regular GET is allowed in Release A, refused in Release B.
        let none_a = send(
            Arc::clone(&app),
            "GET",
            "/api/auth/session",
            &[
                ("cookie", "cowork_session=legacy-sess; cowork_csrf=legacy-csrf"),
                ("sec-fetch-site", "none"),
            ],
        )
        .await;
        assert_eq!(none_a.status(), StatusCode::OK);

        // Cross-site callback with Origin: null passes origin gate for top-level navigate/document.
        let cb_null = send(
            Arc::clone(&app),
            "GET",
            "/api/mcp-oauth/callback?code=x&state=y",
            &[
                ("origin", "null"),
                ("cookie", "cowork_session=legacy-sess"),
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-dest", "document"),
            ],
        )
        .await;
        let cb_null_body = axum::body::to_bytes(cb_null.into_body(), 4096).await.unwrap();
        assert!(
            !String::from_utf8_lossy(&cb_null_body).contains("origin not allowed"),
            "Origin: null top-level navigation must pass origin gate"
        );

        // Release B (NOEVIA_OLD_COOKIE_NAMES=0) refuses an http:// DB public_origin at startup status().
        let (_db, b_http_app) = test_app_with_env("http://127.0.0.1:8021", None, false);
        match b_http_app.identity.status() {
            identity::Status::Refused(msg) => {
                assert!(msg.contains("NOEVIA_OLD_COOKIE_NAMES=0"), "{msg}");
            }
            other => panic!("expected Refused for http with NOEVIA_OLD_COOKIE_NAMES=0, got {other:?}"),
        }

        // Release B (NOEVIA_OLD_COOKIE_NAMES=0) refuses an http:// entry in stored previous_origins.
        let (_dbp, b_prev_app) = test_app("https://noevia.example.test", false);
        {
            let pdb = server_store::rusqlite::Connection::open(server_store::db_path(_dbp.path())).unwrap();
            pdb.execute(
                "INSERT INTO settings(key,value) VALUES('previous_origins','[\"http://192.0.2.11:8021\"]')",
                [],
            )
            .unwrap();
        }
        match b_prev_app.identity.status() {
            identity::Status::Refused(msg) => {
                assert!(msg.contains("NOEVIA_OLD_COOKIE_NAMES=0") && msg.contains("previous_origins"), "{msg}");
            }
            other => panic!("expected Refused for http previous_origins, got {other:?}"),
        }

        // Release B (NOEVIA_OLD_COOKIE_NAMES=0) over HTTPS refuses legacy-only cookie, emits clears,
        // and refuses Sec-Fetch-Site: none on /api/auth/session.
        let (_db2, b_https_app) = test_app("https://noevia.example.test", false);
        let none_b = send(
            Arc::clone(&b_https_app),
            "GET",
            "/api/auth/session",
            &[
                ("cookie", "cowork_session=legacy-sess; cowork_csrf=legacy-csrf"),
                ("sec-fetch-site", "none"),
            ],
        )
        .await;
        assert_eq!(none_b.status(), StatusCode::FORBIDDEN);
        let b_res = send(
            b_https_app,
            "GET",
            "/api/auth/session",
            &[
                ("cookie", "cowork_session=legacy-sess; cowork_csrf=legacy-csrf"),
                ("sec-fetch-site", "same-origin"),
            ],
        )
        .await;
        assert_eq!(b_res.status(), StatusCode::UNAUTHORIZED);
        let b_clears: Vec<String> = b_res
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap().to_owned())
            .collect();
        assert!(b_clears.iter().any(|c| c.starts_with("cowork_session=;") && c.contains("Max-Age=0") && c.contains("; Secure")), "{b_clears:?}");
        assert!(b_clears.iter().any(|c| c.starts_with("cowork_csrf=;") && c.contains("Max-Age=0") && c.contains("; Secure")), "{b_clears:?}");
    }
}
