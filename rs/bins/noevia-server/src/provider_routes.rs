//! The provider registry's HTTP surface (sbstndalton/noevia#2190 round 6, group B2), ported from
//! core routes/providers.cjs: `GET|POST /api/providers`, `PUT|DELETE /api/providers/{id}` and
//! `DELETE /api/providers/chatgpt`. Permanent, no switch; Node refuses these methods (core
//! rust-providers.cjs `RUST_PROVIDERS_OWNED`), so the web supervisor pairs this front's
//! `rust-providers` capability with that Core. The Rust front is the only writer of
//! `users/<id>/providers.json` and `shared-providers.json` (crates/server-projects
//! `provider_rows`); Node re-reads the private file by its change signal on every chat turn
//! (core workspace.cjs, shared-reread.cjs) and keeps no copy.
//!
//! Order and words follow core: the session gate (401/403/CSRF), then
//!
//! - `GET`: the merged view (the env-derived default row, the shared rows, the account's own),
//!   each as `listRow` shows it: the key masked to its last four characters (never the key), the
//!   default flags (`managed` is MODEL_MANAGER_KIND being `llamacpp` or `lemonade`), the context
//!   window and capabilities (a row without its own gets the built-in OpenAI preset for that
//!   address), `keyUnreadable`, `external` for a trial-terms host and, for the ChatGPT row, its
//!   `kind` and `connection` (the token broker's state). ChatGPT rows are listed only while the
//!   `chatgptOAuth` flag is on, and a token row without a provider row gets its row at the
//!   listing (it is also written when the sign-in is saved).
//! - `POST`: the body (1 MiB, `invalid JSON`, a JSON object), the shared rule (administrators),
//!   the label, the context window, the address (`http(s)://`, 2048 units, the member-origin rule),
//!   the capabilities; the row gets `prov-<ms>-<6 base36>` and its key sealed `enc:v1`.
//! - `PUT`: the default and its `lemonade` alias, an unknown row, a sign-in-managed or `external`
//!   row and a shared row for a member are refused before the body is read; then the fields as
//!   core checks them. A stored key never follows the row to another origin, and omitted keys keep
//!   their stored value.
//! - `DELETE`: the default is refused, a shared row needs an administrator, the ChatGPT row's
//!   tokens are deleted first (a failed delete leaves the row), then the row, then the account's
//!   projects that used it fall back to the default.
//!
//! Every change first makes the account's directory (a new account's first write; the legacy claim
//! and the second gate are the project routes'), and a row in `shared-providers.json` is shared
//! whatever its flag says. Core's key rotation does not write the files: the internal store's
//! `POST /v1/providers/reseal` (provider_reseal.rs) re-seals them under the same locks.
//!
//! Every change runs as a spawned task the handler awaits, so a client that leaves mid-request
//! cannot strand the multi-step ones (tokens, row, project fallbacks).
//!
//! Node bugs fixed on the way: a `%`-escape `decodeURIComponent` refuses in the id threw (a 500)
//! and is now `400 no such provider`; a provider save could not lose a concurrent writer's rows
//! because Node rewrote its whole cached list, which the locked read-modify-write here cannot.

use crate::ai_machines_routes::{public_machine_id, IdKey};
use crate::provider_deployment::{deployment_from, load_keys, nonce, Deployment};
use crate::provider_files::{self, CHATGPT_ID, CHATGPT_KIND};
use crate::provider_key::{self as provider_key, KeyFile};
use crate::provider_test_routes::{
    endpoint_approved, http_prefixed, or_empty, origin_of, read_body, trimmed_address, BodyError,
};
use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use js_json::{wtf16, JValue};
use rand_core::{OsRng, RngCore};
use server_auth::secrets::SecretKeys;
use server_projects::provider_rows;
use server_projects::store::{self, StoreError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

pub const LIST: &str = "/api/providers";

/// #1209: provider addresses are short; a long one only costs every listing and chat.
const MAX_BASE_URL: usize = 2048;
const NOT_APPROVED: &str =
    "Provider origin is not approved for member connections; contact an administrator.";
const CREDENTIALS_UNAVAILABLE: &str = "The credential store is unavailable. Try again shortly.";
/// L1: the answer when the row went but the account's projects could not be updated.
const PROJECTS_NOT_UPDATED: &str =
    "Removed; its projects could not be updated, remove again to finish";
const OFF_MESSAGE: &str = "Sign in with ChatGPT is turned off on this server.";
const ANTHROPIC_BASE_REQUIRED: &str = "Anthropic providers must use https://api.anthropic.com/v1";
const OPENROUTER_BASE_REQUIRED: &str = "OpenRouter providers must use https://openrouter.ai/api/v1";
/// Provider kind allowlist (sbstndalton/noevia#3503).
pub(crate) const KIND_ANTHROPIC: &str = "anthropic";
pub(crate) const KIND_OPENAI: &str = "openai";
pub(crate) const KIND_GOOGLE: &str = "google";
pub(crate) const KIND_OPENROUTER: &str = "openrouter";
pub(crate) const KIND_OPENAI_COMPATIBLE: &str = "openai-compatible";
pub(crate) const ALLOWED_KINDS: [&str; 6] = [
    KIND_ANTHROPIC,
    KIND_OPENAI,
    KIND_GOOGLE,
    KIND_OPENROUTER,
    KIND_OPENAI_COMPATIBLE,
    CHATGPT_KIND,
];

/// core providers.cjs: a context window is a whole number of tokens within these bounds.
const CONTEXT_MIN: f64 = 2048.0;
const CONTEXT_MAX: f64 = 2_000_000.0;
const CONTEXT_MESSAGE: &str = "contextTokens must be a whole number from 2048 to 2000000";
/// Keys shorter than this show no characters at all when masked (#1482).
const MASK_MIN_LENGTH: usize = 12;

// ---------------------------------------------------------------------------------------------
// Answers.

fn answer(status: u16, body: &JValue) -> Response<Body> {
    reply::json_text(
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
        wtf16::stringify(body).unwrap_or_default(),
        true,
    )
}

fn error(status: u16, message: &str) -> Response<Body> {
    answer(
        status,
        &JValue::obj([("error", JValue::Str(message.into()))]),
    )
}

/// A store failure as the project store words it (core project-store-client.cjs `failure`).
fn store_failure(e: &StoreError) -> (u16, &'static str) {
    match e {
        StoreError::Busy => (503, "The project store is busy. Try again shortly."),
        StoreError::Gone => (
            503,
            "Your account is still being set up; try again in a moment.",
        ),
        StoreError::Corrupt | StoreError::Unsupported => {
            (500, "providers.json is damaged; nothing was changed.")
        }
        _ => (500, "Internal error"),
    }
}

fn store_failed(e: &StoreError) -> Response<Body> {
    let (status, message) = store_failure(e);
    error(status, message)
}

// ---------------------------------------------------------------------------------------------
// JavaScript helpers.

fn js_trim(s: &str) -> &str {
    s3_sign::js_trim(s)
}

/// `String(v || '').trim().slice(0, max)`.
fn trimmed_slice(v: &JValue, max: usize) -> String {
    wtf16::slice(js_trim(&or_empty(v)), max)
}

fn put(items: &mut Vec<(String, JValue)>, key: &str, value: JValue) {
    wtf16::set(items, key, value);
}

pub(crate) fn has_string_id(v: &JValue, id: &str) -> bool {
    v.get("id").as_str() == Some(id)
}

/// `Number.isInteger(n)` within the context-window bounds.
fn context_ok(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0 && (CONTEXT_MIN..=CONTEXT_MAX).contains(&n)
}

/// core providers.cjs `parseContextTokens`: `Ok(None)` clears the window.
fn parse_context_tokens(value: &JValue) -> Result<Option<f64>, &'static str> {
    let number = match value {
        JValue::Undefined | JValue::Null => return Ok(None),
        JValue::Str(s) if s.is_empty() => return Ok(None),
        JValue::Str(s) => {
            let t = js_trim(s);
            if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) {
                t.parse::<f64>().map_err(|_| CONTEXT_MESSAGE)?
            } else {
                return Err(CONTEXT_MESSAGE);
            }
        }
        JValue::Num(n) => *n,
        _ => return Err(CONTEXT_MESSAGE),
    };
    if context_ok(number) {
        Ok(Some(number))
    } else {
        Err(CONTEXT_MESSAGE)
    }
}

/// core providers.cjs `validContextTokens`: a stored window still in bounds.
fn valid_context_tokens(value: &JValue) -> Option<f64> {
    value.as_num().filter(|n| context_ok(*n))
}

/// core providers.cjs `parseCapabilities`: the cleaned object, or the message.
fn parse_capabilities(input: &JValue) -> Result<JValue, String> {
    let JValue::Obj(items) = input else {
        return Err("capabilities must be an object".into());
    };
    const KEYS: [&str; 4] = [
        "reasoningEffortParam",
        "reasoningEffortModels",
        "tokenBudgetField",
        "jsonSchemaParam",
    ];
    for (key, _) in items {
        if !KEYS.contains(&key.as_str()) {
            return Err(format!("unknown capability: {key}"));
        }
    }
    let mut out: Vec<(String, JValue)> = Vec::new();
    match input.get("reasoningEffortParam") {
        JValue::Undefined => {}
        JValue::Bool(b) => out.push(("reasoningEffortParam".into(), JValue::Bool(*b))),
        _ => return Err("reasoningEffortParam must be true or false".into()),
    }
    match input.get("reasoningEffortModels") {
        JValue::Undefined => {}
        JValue::Arr(models) => {
            const MODELS: &str = "reasoningEffortModels must be a list of up to 50 model ids";
            if models.len() > 50 {
                return Err(MODELS.into());
            }
            let mut clean = Vec::new();
            for m in models {
                match m {
                    JValue::Str(s) if !js_trim(s).is_empty() && wtf16::len(s) <= 200 => {
                        clean.push(JValue::Str(js_trim(s).to_string()));
                    }
                    _ => return Err(MODELS.into()),
                }
            }
            out.push(("reasoningEffortModels".into(), JValue::Arr(clean)));
        }
        _ => return Err("reasoningEffortModels must be a list of up to 50 model ids".into()),
    }
    match input.get("tokenBudgetField") {
        JValue::Undefined => {}
        JValue::Str(s) if s == "max_tokens" || s == "max_completion_tokens" => {
            out.push(("tokenBudgetField".into(), JValue::Str(s.clone())));
        }
        _ => {
            return Err("tokenBudgetField must be one of max_tokens, max_completion_tokens".into())
        }
    }
    match input.get("jsonSchemaParam") {
        JValue::Undefined => {}
        JValue::Bool(b) => out.push(("jsonSchemaParam".into(), JValue::Bool(*b))),
        _ => return Err("jsonSchemaParam must be true or false".into()),
    }
    Ok(JValue::Obj(out))
}

/// core providers.cjs `legacyPresetCapabilities`: a row that predates capabilities and points at
/// the OpenAI preset's address keeps that preset's definition.
fn legacy_preset_capabilities(base_url: &JValue) -> JValue {
    let text = js_json::to_js_string(base_url).unwrap_or_default();
    let Ok(url) = url::Url::parse(&text) else {
        return JValue::Obj(Vec::new());
    };
    if url.origin().ascii_serialization() != "https://api.openai.com" {
        return JValue::Obj(Vec::new());
    }
    let mut out = vec![(
        "tokenBudgetField".to_string(),
        JValue::Str("max_completion_tokens".into()),
    )];
    let plain = url.query().is_none_or(str::is_empty)
        && url.fragment().is_none_or(str::is_empty)
        && url.username().is_empty()
        && url.password().is_none();
    if plain && matches!(url.path(), "" | "/" | "/v1" | "/v1/") {
        out.push(("reasoningEffortParam".into(), JValue::Bool(true)));
        out.push((
            "reasoningEffortModels".into(),
            JValue::Arr(vec![JValue::Str("gpt-5.4".into())]),
        ));
    }
    JValue::Obj(out)
}

/// core providers.cjs `effectiveCapabilities(row)`.
fn effective_capabilities(row: &JValue) -> JValue {
    match row.get("capabilities") {
        JValue::Undefined => legacy_preset_capabilities(row.get("baseUrl")),
        stored => parse_capabilities(stored).unwrap_or(JValue::Obj(Vec::new())),
    }
}

/// core providers.cjs `maskKey`: the last four characters and nothing else; a short key shows none.
fn mask_key(key: &str) -> JValue {
    if key.is_empty() || key == "local" {
        return JValue::Null;
    }
    let units: Vec<u16> = key.encode_utf16().collect();
    if units.len() >= MASK_MIN_LENGTH {
        let tail = units.get(units.len() - 4..).unwrap_or(&[]);
        JValue::Str(format!("…{}", String::from_utf16_lossy(tail)))
    } else {
        JValue::Str("••••".into())
    }
}

/// core provider-egress.cjs `isTrialTermsHost(provider)`: true unless the rules say it is not.
fn trial_terms_host(row: &JValue) -> bool {
    let text = js_json::to_js_string(row.get("baseUrl")).unwrap_or_default();
    // withoutUserinfo: the rules never need a name or password.
    let text = match url::Url::parse(&text) {
        Ok(mut u) if !u.username().is_empty() || u.password().is_some() => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.to_string()
        }
        _ => text,
    };
    let provider = provider_egress::Provider {
        kind: row.get("kind").as_str().map(|k| k.encode_utf16().collect()),
        external: matches!(row.get("external"), JValue::Bool(true)),
        base_url: text.encode_utf16().collect(),
        label: Vec::new(),
    };
    provider_egress::trial(Some(&provider)).unwrap_or(true)
}

// ---------------------------------------------------------------------------------------------
// The deployment's default row and the merged view.

pub(crate) fn deployment() -> Deployment {
    deployment_from(|k| std::env::var(k).ok())
}

/// One row of the merged view with its key opened.
pub(crate) struct ViewRow {
    pub(crate) raw: JValue,
    pub(crate) key: Zeroizing<String>,
    /// The stored key could not be opened on this server (#782).
    unreadable: bool,
    /// The row lives in `shared-providers.json` (not the account's `providers.json`).
    pub(crate) from_shared_file: bool,
}

/// core workspace.cjs `openProviderKey`: the opened key, and whether it could not be opened.
/// `row_id` is the row's id as stored in `file` (before the view's `lemonade` rename): a bound key
/// opens only with the binding of that file and id (noevia#2996, [`provider_key`]).
fn open_key(
    raw: &JValue,
    row_id: &JValue,
    keys: Option<&SecretKeys>,
    file: KeyFile<'_>,
) -> (Zeroizing<String>, bool) {
    let stored = or_empty(raw.get("apiKey"));
    match keys {
        Some(k) => match provider_key::open_stored(k, file, row_id, &stored) {
            Some((plain, _, _)) => (plain, false),
            None => (Zeroizing::new(String::new()), true),
        },
        None => (Zeroizing::new(String::new()), false),
    }
}

/// Whether the row holds a stored key (as the file has it, sealed or not).
fn has_stored_key(row: &JValue) -> bool {
    !or_empty(row.get("apiKey")).is_empty()
}

fn user_dir_of(data_dir: &Path, user: &str) -> Option<PathBuf> {
    store::user_dir(data_dir, user).ok()
}

/// core workspace.cjs `mergeProviders` as a request sees it: the default row, the shared rows
/// (minus a stale default), then the account's own (a `lemonade` row read as the default, the
/// first of each id, shared and default rows dropped).
pub(crate) fn view(
    data_dir: &Path,
    user: &str,
    keys: Option<&SecretKeys>,
    dep: &Deployment,
) -> Vec<ViewRow> {
    let mut out = vec![ViewRow {
        raw: dep.row(),
        key: dep.key.clone(),
        unreadable: false,
        from_shared_file: false,
    }];
    for raw in provider_rows::read_shared(data_dir).unwrap_or_default() {
        if has_string_id(&raw, &dep.id) || is_cli_row(&raw) {
            continue;
        }
        let (key, unreadable) = open_key(&raw, raw.get("id"), keys, KeyFile::Shared);
        out.push(ViewRow {
            raw,
            key,
            unreadable,
            from_shared_file: true,
        });
    }
    if let Some(dir) = user_dir_of(data_dir, user) {
        let mut seen: Vec<JValue> = Vec::new();
        for mut raw in provider_rows::read_user(&dir).unwrap_or_default() {
            // The key is bound to the id as stored, not the view's rename.
            let stored_id = raw.get("id").clone();
            if has_string_id(&raw, "lemonade") {
                if let JValue::Obj(items) = &mut raw {
                    put(items, "id", JValue::Str(dep.id.clone()));
                    put(items, "label", JValue::Str(dep.label.clone()));
                }
            }
            let id = raw.get("id").clone();
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            if raw.get("shared").truthy() || has_string_id(&raw, &dep.id) || is_cli_row(&raw) {
                continue;
            }
            let (key, unreadable) = open_key(&raw, &stored_id, keys, KeyFile::User(user));
            out.push(ViewRow {
                raw,
                key,
                unreadable,
                from_shared_file: false,
            });
        }
    }
    out
}

pub(crate) fn is_chatgpt(raw: &JValue) -> bool {
    raw.get("kind").as_str() == Some(CHATGPT_KIND)
}

/// Lowercased exact hostname of an `http(s)` URL (single trailing dot stripped); `None` for
/// unparseable URLs, non-http(s) schemes, or URLs containing userinfo.
pub(crate) fn host_of(raw_url: &str) -> Option<String> {
    let url = url::Url::parse(&trimmed_address(raw_url)).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    (!host.is_empty()).then(|| host.to_owned())
}

/// Backward-compatible provider kind inference from `baseUrl` host / `chatgpt-oauth` id.
pub(crate) fn infer_kind_from_url(base_url: &str) -> &'static str {
    match host_of(base_url).as_deref() {
        Some("api.anthropic.com") => KIND_ANTHROPIC,
        Some("api.openai.com") => KIND_OPENAI,
        Some("generativelanguage.googleapis.com") => KIND_GOOGLE,
        Some("openrouter.ai") => KIND_OPENROUTER,
        _ => KIND_OPENAI_COMPATIBLE,
    }
}

/// Effective provider kind: explicit allowlisted `kind` when stored, else inferred for legacy rows.
pub(crate) fn effective_kind(raw: &JValue) -> &'static str {
    if let Some(stored) = raw.get("kind").as_str() {
        if let Some(known) = ALLOWED_KINDS.iter().copied().find(|k| *k == stored) {
            return known;
        }
    }
    if is_chatgpt(raw) || has_string_id(raw, CHATGPT_ID) {
        return CHATGPT_KIND;
    }
    infer_kind_from_url(&or_empty(raw.get("baseUrl")))
}

/// Validates a caller-supplied `kind` against [`ALLOWED_KINDS`].
/// `allow_chatgpt` is `false` on write endpoints (`POST`/`PUT`/`test`) so callers cannot forge a
/// sign-in-managed `chatgpt-oauth` row or trigger token disconnection on delete.
pub(crate) fn parse_kind(
    value: &JValue,
    allow_chatgpt: bool,
) -> Result<Option<&'static str>, &'static str> {
    match value {
        JValue::Undefined | JValue::Null => Ok(None),
        JValue::Str(s) => {
            let trimmed = js_trim(s);
            let Some(known) = ALLOWED_KINDS.iter().copied().find(|k| *k == trimmed) else {
                return Err("unknown kind");
            };
            if known == CHATGPT_KIND && !allow_chatgpt {
                return Err("chatgpt-oauth is managed by sign-in and cannot be set directly");
            }
            Ok(Some(known))
        }
        _ => Err("kind must be a string"),
    }
}

/// The id and kind of the account's own Claude subscription row (sign-in slice 3c). It is never stored: the listing
/// adds it for an account signed in to Claude Code through the CLI runner while `cliSignIn` and `cliTurns` are on.
pub(crate) const CLAUDE_CLI: &str = "claude-cli";

/// The same for the account's ChatGPT subscription through the official Codex CLI (sign-in slice 3b, codex turns).
/// Not the `chatgpt-oauth` row (Noevia's own sign-in), which stays until this one is proven.
pub(crate) const CODEX_CLI: &str = "codex-cli";

/// The same for the account's Gemini subscription through Google's official Antigravity CLI.
pub(crate) const GEMINI_CLI: &str = "gemini-cli";

/// Whether `id` is one of the CLI subscription rows.
pub(crate) fn is_cli_row_id(id: &str) -> bool {
    id == CLAUDE_CLI || id == CODEX_CLI || id == GEMINI_CLI
}

/// The id of `cli`'s subscription row (`None`: it has none, as it runs no turns).
pub(crate) fn cli_row_id(cli: cli_runner_proto::Cli) -> Option<&'static str> {
    use cli_runner_proto::Cli;
    match cli {
        Cli::Claude => Some(CLAUDE_CLI),
        Cli::Codex => Some(CODEX_CLI),
        Cli::Agy => Some(GEMINI_CLI),
        Cli::Freebuff => None,
    }
}

/// The CLI whose subscription row `id` is.
pub(crate) fn cli_of_row(id: &str) -> Option<cli_runner_proto::Cli> {
    cli_runner_proto::Cli::ALL
        .into_iter()
        .find(|cli| cli_row_id(*cli) == Some(id))
}

/// Whether a stored row claims to be a CLI subscription row (by id or kind). Such a row is dropped from every view
/// (listing, slots, `/v1`): the real ones are never on disk, so a stored one is only ever hand-made.
pub(crate) fn is_cli_row(raw: &JValue) -> bool {
    ["id", "kind"]
        .into_iter()
        .any(|key| raw.get(key).as_str().is_some_and(is_cli_row_id))
}

/// A CLI subscription row as the listing shows it: the account's own, private, a frontier cloud model reached
/// through the account's own signed-in CLI, for turns its owner starts in a browser only.
fn cli_row(id: &str, label: &str) -> JValue {
    JValue::obj([
        ("id", JValue::Str(id.into())),
        ("label", JValue::Str(label.into())),
        ("kind", JValue::Str(id.into())),
        ("external", JValue::Bool(true)),
        ("shared", JValue::Bool(false)),
        ("connection", JValue::Str("connected".into())),
        ("class", JValue::Str("cloud_frontier".into())),
        ("interactiveOnly", JValue::Bool(true)),
    ])
}

/// Whether a row is a subscription sign-in (the Noevia-held ChatGPT sign-in, private or shared, or the account's
/// Claude subscription). A sign-in serves only the turns its owner starts in a browser: it is never selectable for a
/// slot or a `cloud:` overflow, whatever the web client shows (#3977). The one rule every slot path reads.
pub(crate) fn is_sign_in_row(raw: &JValue) -> bool {
    is_chatgpt(raw) || is_cli_row(raw)
}

/// Whether a row is shared: the file it lives in says so, or its own flag does. A row in
/// `shared-providers.json` is shared whatever its flag (a hand-edited or older file may leave it
/// off), because that file is where an administrator's edit lands and where everyone reads it.
pub(crate) fn is_shared(row: &ViewRow) -> bool {
    row.from_shared_file || row.raw.get("shared").truthy()
}

pub(crate) fn read_machines_state(app: &App) -> serde_json::Value {
    let raw = app.identity.store_blocking().ok().and_then(|s| {
        s.read(|r| {
            r.row(
                "SELECT CAST(value AS TEXT) FROM settings WHERE key='inference:machines'",
                [],
                |row| row.get::<_, String>(0),
            )
        })
        .ok()
        .flatten()
    });
    crate::inference_machines::state(raw.as_deref())
}

fn engine_machine_id(state: &serde_json::Value) -> String {
    let id = crate::inference_machines::HostIdentity::from_env(
        &|k| std::env::var(k).ok(),
        None,
        std::collections::HashMap::new(),
    );
    id.merged_added_machine_id(state)
        .unwrap_or_else(|| "engine".to_owned())
}

/// The stored machine id a request names, or none when it names no machine. A request may name a
/// machine by its stored id or by the opaque id members see for an id that reads as an address
/// (`ai_machines_routes::public_machine_id`); the stored id is what the row keeps.
fn resolve_machine_id(state: &serde_json::Value, candidate: &str, key: &IdKey) -> Option<String> {
    let engine = engine_machine_id(state);
    let mut known: Vec<String> = vec!["web".to_owned(), engine];
    known.extend(
        state["machines"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str().map(str::to_owned)),
    );
    if known.iter().any(|k| k == candidate) {
        return Some(candidate.to_owned());
    }
    known
        .into_iter()
        .find(|k| public_machine_id(k, key) == candidate)
}

fn effective_driver(raw: &JValue, is_default: bool) -> &'static str {
    if let Some(stored) = raw.get("driver").as_str() {
        if let Some(spec) = crate::provider_drivers::find(stored) {
            return spec.id;
        }
    }
    crate::provider_drivers::infer_driver(is_default, is_chatgpt(raw))
}

fn effective_machine_id(raw: &JValue, driver: &str, engine_host_id: &str) -> JValue {
    if let Some(stored) = raw.get("machineId").as_str() {
        if !stored.is_empty() {
            return JValue::Str(stored.into());
        }
    }
    if crate::provider_drivers::is_cloud(driver) {
        JValue::Str("web".into())
    } else if driver == "noevia-engine" {
        JValue::Str(engine_host_id.into())
    } else {
        JValue::Null
    }
}

/// core routes/providers.cjs `listRow(pr, authn)`.
///
/// noevia#3480, noevia-rs#935: the engine's row and a shared row point at addresses the operator
/// set (the inference endpoint, a provider's host) with a key the operator holds. Only an
/// administrator sees where those point and the masked key; for anyone else the row has no
/// `baseUrl` and no `apiKeyMasked` at all (omitted, not empty). A member cannot edit those rows
/// anyway. The account's own private row keeps both.
fn list_row(
    row: &ViewRow,
    dep: &Deployment,
    connection: &str,
    admin: bool,
    ai_providers: bool,
    engine_host_id: &str,
    id_key: &IdKey,
) -> JValue {
    let raw = &row.raw;
    let is_default = has_string_id(raw, &dep.id);
    let operator_row = !admin && (is_default || is_shared(row));
    let mut out: Vec<(String, JValue)> = vec![
        ("id".into(), raw.get("id").clone()),
        ("label".into(), raw.get("label").clone()),
        // `Undefined` is left out of the JSON: the field is absent, not empty.
        (
            "baseUrl".into(),
            if operator_row {
                JValue::Undefined
            } else {
                raw.get("baseUrl").clone()
            },
        ),
        (
            "apiKeyMasked".into(),
            if operator_row {
                JValue::Undefined
            } else {
                mask_key(&row.key)
            },
        ),
        ("isDefault".into(), JValue::Bool(is_default)),
        (
            "managed".into(),
            JValue::Bool(is_default && dep.manager_enabled),
        ),
        ("shared".into(), JValue::Bool(is_shared(row))),
        (
            "defaultModel".into(),
            if raw.get("defaultModel").truthy() {
                raw.get("defaultModel").clone()
            } else {
                JValue::Undefined
            },
        ),
    ];
    if let Some(n) = valid_context_tokens(raw.get("contextTokens")) {
        out.push(("contextTokens".into(), JValue::Num(n)));
    }
    let capabilities = effective_capabilities(raw);
    if matches!(&capabilities, JValue::Obj(items) if !items.is_empty()) {
        out.push(("capabilities".into(), capabilities));
    }
    if row.unreadable {
        out.push(("keyUnreadable".into(), JValue::Bool(true)));
    }
    if trial_terms_host(raw) {
        out.push(("external".into(), JValue::Bool(true)));
    }
    if !operator_row {
        if let Some(account) = sanitize_account_value(raw.get("account"), Some(&row.key)) {
            put(&mut out, "account", account);
        }
    }
    put(&mut out, "kind", JValue::Str(effective_kind(raw).into()));
    if is_chatgpt(raw) {
        put(&mut out, "kind", JValue::Str(CHATGPT_KIND.into()));
        put(&mut out, "external", JValue::Bool(true));
        put(&mut out, "connection", JValue::Str(connection.into()));
    }
    if ai_providers {
        let drv = effective_driver(raw, is_default);
        put(&mut out, "driver", JValue::Str(drv.into()));
        put(
            &mut out,
            "machineId",
            // The id `/api/ai/machines` lists: never one that reads as an address.
            match effective_machine_id(raw, drv, engine_host_id) {
                JValue::Str(m) => JValue::Str(public_machine_id(&m, id_key)),
                other => other,
            },
        );
        put(
            &mut out,
            "enabled",
            JValue::Bool(server_reasoning_settings::read::is_provider_enabled(
                raw,
                ai_providers,
            )),
        );
        // Plan 7.1 (noevia-rs#949): the accent on the rows this caller may edit, null when unset.
        if !is_default && edit_refusal(raw, admin, row.from_shared_file).is_none() {
            put(&mut out, "accentColor", stored_accent(raw));
        }
    }
    JValue::Obj(out)
}

/// Plan 7.1: the accents a row may carry; never a status colour (the status dot owns those).
const ACCENTS: [&str; 3] = ["brand", "ink", "grey"];
const ACCENT_MESSAGE: &str = "accentColor must be one of brand, ink, grey, or null";

/// The stored accent, or null when unset or no longer one of [`ACCENTS`].
fn stored_accent(raw: &JValue) -> JValue {
    match raw.get("accentColor").as_str() {
        Some(a) if ACCENTS.contains(&a) => JValue::Str(a.to_owned()),
        _ => JValue::Null,
    }
}

/// The body's `accentColor`: `None` keeps the stored one, `Some(None)` clears it.
fn parse_accent(value: &JValue) -> Result<Option<Option<String>>, &'static str> {
    match value {
        JValue::Undefined => Ok(None),
        JValue::Null => Ok(Some(None)),
        JValue::Str(a) if ACCENTS.contains(&a.as_str()) => Ok(Some(Some(a.clone()))),
        _ => Err(ACCENT_MESSAGE),
    }
}

// ---------------------------------------------------------------------------------------------
// Sealing.

/// secrets.cjs `encrypt(value)` (unbound, `enc:v1`); an empty value stays empty.
fn seal_key(keys: Option<&SecretKeys>, plain: &str) -> Result<String, ()> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    keys.ok_or(())?.seal(plain, None, &nonce()).map_err(|_| ())
}

/// core workspace.cjs `sealProviderRow` for every row of a save of `file`: a plaintext key, or one
/// sealed under the retired key, is sealed under the current one in the form it had (a bound key
/// stays bound to its own row, noevia#2996; anything else `enc:v1`); a key that opens under the
/// current key, and one that cannot be opened (kept as it was, #782), are left as they are.
fn normalise_keys(rows: &mut [JValue], keys: Option<&SecretKeys>, file: KeyFile<'_>) {
    let Some(keys) = keys else { return };
    for row in rows {
        let row_id = row.get("id").clone();
        let JValue::Obj(items) = row else { continue };
        let Some(stored) = items
            .iter()
            .find(|(k, _)| k == "apiKey")
            .and_then(|(_, v)| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            continue;
        };
        if let Some((plain, used, form)) = provider_key::open_stored(keys, file, &row_id, &stored) {
            if used.tag() != 1 {
                if let Some(sealed) =
                    provider_key::seal_like(keys, file, &row_id, form, &plain, &nonce())
                {
                    put(items, "apiKey", JValue::Str(sealed));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The ChatGPT broker, when this build has one.

#[cfg(feature = "rust-chatgpt-status")]
pub(crate) async fn chatgpt_on(app: &Arc<App>) -> bool {
    match app.chatgpt_oauth.as_ref() {
        Some(broker) => broker.enabled(app).await,
        None => false,
    }
}
#[cfg(not(feature = "rust-chatgpt-status"))]
async fn chatgpt_on(_app: &Arc<App>) -> bool {
    false
}

#[cfg(feature = "rust-chatgpt-status")]
pub(crate) async fn connection_of(app: &Arc<App>, user: &str) -> Option<&'static str> {
    app.chatgpt_oauth.as_ref()?.connection(app, user).await
}
#[cfg(not(feature = "rust-chatgpt-status"))]
async fn connection_of(_app: &Arc<App>, _user: &str) -> Option<&'static str> {
    None
}

#[cfg(feature = "rust-chatgpt-status")]
async fn ensure_row_for_tokens(app: &Arc<App>, user: &str) -> Result<bool, String> {
    match app.chatgpt_oauth.as_ref() {
        Some(broker) => broker
            .ensure_row_for_tokens(app, user)
            .await
            .map_err(|e| e.message),
        None => Ok(false),
    }
}
#[cfg(not(feature = "rust-chatgpt-status"))]
async fn ensure_row_for_tokens(_app: &Arc<App>, _user: &str) -> Result<bool, String> {
    Ok(false)
}

/// The broker deletes the account's tokens: `Err((status, message))` as core's catch words it.
#[cfg(feature = "rust-chatgpt-status")]
async fn disconnect_tokens(app: &Arc<App>, user: &str) -> Result<(), (u16, String)> {
    let Some(broker) = app.chatgpt_oauth.as_ref() else {
        return Ok(());
    };
    broker.disconnect(app, user, false).await.map_err(|e| {
        if e.status > 0 && e.status < 600 {
            (e.status, e.message.clone())
        } else {
            (503, "ChatGPT sign-in failed.".into())
        }
    })
}
#[cfg(not(feature = "rust-chatgpt-status"))]
async fn disconnect_tokens(_app: &Arc<App>, _user: &str) -> Result<(), (u16, String)> {
    Ok(())
}

fn has_broker(app: &Arc<App>) -> bool {
    #[cfg(feature = "rust-chatgpt-status")]
    {
        app.chatgpt_oauth.is_some()
    }
    #[cfg(not(feature = "rust-chatgpt-status"))]
    {
        let _ = app;
        false
    }
}

// ---------------------------------------------------------------------------------------------
// Routing.

enum Target {
    List,
    Create,
    Drivers,
    Status,
    Discover,
    Edit(String),
    Remove(String),
    /// `DELETE /api/providers/chatgpt`.
    Disconnect,
}

/// Node compared exact pathnames; `/api/providers/<one segment>` for PUT and DELETE (a `chatgpt`
/// PUT is the ChatGPT mount's 404/405, which stays Node's).
fn classify(method: &Method, path: &str) -> Option<Target> {
    if path == LIST {
        return match *method {
            Method::GET => Some(Target::List),
            Method::POST => Some(Target::Create),
            _ => None,
        };
    }
    if path == crate::routes::PROVIDERS_DRIVERS {
        return (*method == Method::GET).then_some(Target::Drivers);
    }
    if path == crate::routes::PROVIDERS_STATUS {
        return (*method == Method::GET).then_some(Target::Status);
    }
    if path == crate::routes::PROVIDERS_DISCOVER {
        return (*method == Method::POST).then_some(Target::Discover);
    }
    let segment = path
        .strip_prefix("/api/providers/")
        .filter(|s| !s.is_empty() && !s.contains('/'))?;
    match *method {
        Method::DELETE if segment == "chatgpt" => Some(Target::Disconnect),
        Method::PUT if segment != "chatgpt" => Some(Target::Edit(segment.to_owned())),
        Method::DELETE => Some(Target::Remove(segment.to_owned())),
        _ => None,
    }
}

struct Who {
    user: String,
    admin: bool,
    /// A person at a browser (a session), never a device or service token: only they see the Claude subscription row.
    browser: bool,
}

fn method_not_allowed(allow: &'static str) -> Response<Body> {
    let mut res = error(405, "Method not allowed");
    res.headers_mut().insert(
        axum::http::header::ALLOW,
        axum::http::HeaderValue::from_static(allow),
    );
    res
}

pub async fn serve(
    app: &Arc<App>,
    conn: crate::serve::Conn,
    req: Request<Body>,
    path: String,
) -> Response<Body> {
    // 9-slot PR1: `slots` is never a provider id (before the `{segment}` catch-all below).
    if crate::slot_routes::owns(&path) {
        return crate::slot_routes::serve(app, conn, req, path).await;
    }
    // Plan 7.5 and 7.4: one model's choices, and the members' machine names.
    if crate::model_prefs_routes::owns(&path) {
        return crate::model_prefs_routes::serve(app, req, path).await;
    }
    if path == crate::ai_machines_routes::PATH {
        return crate::ai_machines_routes::serve(app, req).await;
    }
    // #3503: generic provider auth flow routes (`/api/providers/{kind}/auth/*`).
    if crate::provider_auth_routes::owns(&path) {
        return crate::provider_auth_routes::serve(app, conn, req, path).await;
    }
    if path == crate::routes::PROVIDERS_DRIVERS || path == crate::routes::PROVIDERS_STATUS {
        if !app.config.ai_providers {
            return error(404, "not found");
        }
        if req.method() != Method::GET {
            return method_not_allowed("GET");
        }
    }
    if path == crate::routes::PROVIDERS_DISCOVER {
        if !app.config.ai_providers {
            return error(404, "not found");
        }
        if req.method() != Method::POST {
            return method_not_allowed("POST");
        }
    }
    let Some(target) = classify(req.method(), &path) else {
        return app.proxy.forward(conn.peer, req).await;
    };
    let Some(data_dir) = app.config.data_dir.clone() else {
        return app.proxy.forward(conn.peer, req).await;
    };
    let (parts, body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let gate_path = path.clone();
    let regate_creds = creds.clone();
    let id = match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &gate_path, now))
        .await
    {
        Ok(Ok(id)) => id,
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    };
    let who = Who {
        user: id.user.id.clone(),
        admin: id.user.role == server_auth::Role::Admin,
        browser: is_browser(&id.credential),
    };
    // Node's workspace load made the account's directory on its first request, whichever route it
    // was; the stores here never do, so a new account's first provider write would find none
    // (503 "still being set up"). Every change makes it first, with the legacy claim and the second
    // gate the project routes use (#2026), before the body is read. A listing needs none.
    if !matches!(
        target,
        Target::List | Target::Drivers | Target::Status | Target::Discover
    ) {
        if let Err(response) = crate::project_routes::ensure_account(
            app,
            &data_dir,
            &regate_creds,
            &path,
            now,
            &id.user.id,
            id.account_role == server_auth::Role::Admin,
        )
        .await
        {
            return *response;
        }
    }
    match target {
        Target::List => list(app, data_dir, who).await,
        Target::Drivers => answer(200, &crate::provider_drivers::to_json()),
        Target::Status => {
            let body = crate::provider_status::status_for_caller(
                app,
                data_dir,
                &who.user,
                who.admin,
                who.browser,
            )
            .await;
            answer(200, &body)
        }
        Target::Discover => {
            if !who.admin {
                return error(403, "administrator required");
            }
            let body = crate::provider_discover::discover(app, data_dir).await;
            answer(200, &body)
        }
        Target::Create => create(app, data_dir, who, body).await,
        Target::Edit(segment) => edit(app, data_dir, who, &segment, body).await,
        Target::Remove(segment) => remove(app, data_dir, who, &segment).await,
        Target::Disconnect => disconnect(app, data_dir, who).await,
    }
}

/// Debug builds only (the tests): a pause between the tokens going and the row going, to leave
/// the multi-step disconnect open for as long as a test needs, for the data directory it names.
#[cfg(debug_assertions)]
pub mod hooks {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    pub static PAUSE_AFTER_TOKENS: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());

    /// A pause driven by signals, not time: the listing says it got there (`reached`) and waits for
    /// `release`.
    #[derive(Default)]
    pub struct Gate {
        pub reached: tokio::sync::Notify,
        pub release: tokio::sync::Notify,
    }
    /// Pauses a listing for the data directory it names, between reading the broker's connection
    /// state and healing the ChatGPT provider row.
    pub static PAUSE_AFTER_CONNECTION: Mutex<Vec<(PathBuf, Arc<Gate>)>> = Mutex::new(Vec::new());
    pub async fn after_connection(data_dir: &std::path::Path) {
        let gate = PAUSE_AFTER_CONNECTION.lock().ok().and_then(|v| {
            v.iter()
                .find(|(d, _)| d == data_dir)
                .map(|(_, g)| Arc::clone(g))
        });
        if let Some(gate) = gate {
            gate.reached.notify_one();
            gate.release.notified().await;
        }
    }
    pub async fn after_tokens(data_dir: &std::path::Path) {
        let ms = PAUSE_AFTER_TOKENS
            .lock()
            .ok()
            .and_then(|v| v.iter().find(|(d, _)| d == data_dir).map(|(_, ms)| *ms));
        if let Some(ms) = ms {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        }
    }

    type DiscoverPortsEntry = (PathBuf, Vec<(&'static str, u16)>);
    type DiscoverResolverEntry = (PathBuf, Vec<(String, Vec<std::net::IpAddr>)>);

    /// Test-only port overrides for `POST /api/providers/discover`, keyed by `data_dir`.
    /// Each entry maps `(driver_id, port)` so mock servers on ephemeral ports can be probed.
    pub static DISCOVER_PORTS: Mutex<Vec<DiscoverPortsEntry>> = Mutex::new(Vec::new());

    /// Test-only DNS resolver seam for `POST /api/providers/discover`, keyed by `data_dir`.
    /// Each entry maps `(hostname, resolved_ips)` to test public-IP rejection deterministically.
    pub static DISCOVER_RESOLVER: Mutex<Vec<DiscoverResolverEntry>> = Mutex::new(Vec::new());

    /// Test-only artificial delay for `DISCOVER_RESOLVER`, keyed by `data_dir`, to test DNS
    /// timeouts and the overall discovery deadline.
    pub static DISCOVER_RESOLVER_DELAY: Mutex<Vec<(PathBuf, std::time::Duration)>> =
        Mutex::new(Vec::new());
}

/// Runs `work` to completion even if the client leaves, and awaits it.
async fn spawned<T: Send + 'static>(
    work: impl std::future::Future<Output = T> + Send + 'static,
) -> Option<T> {
    crate::egress::spawn_in_context(work).await.ok()
}

fn failed() -> Response<Body> {
    error(500, "Internal error")
}

// ---------------------------------------------------------------------------------------------
// noevia#4074: which rows and models a chat may pick as its `source` (`cli:<row>` / `provider:<row>`).

/// The field a row (and a status entry) carries when a chat may pick its models: the `source` to send.
pub(crate) const CHAT_SOURCE: &str = "chatSource";
/// The field a status model carries, `true`, when a chat may pick it.
pub(crate) const PICKABLE: &str = "pickable";

/// Whether a chat may pick `row`'s models (core `chat-model-choice.cjs` `pickRefusal`): never the default
/// engine row, a row turned off, one whose key cannot be read, or one whose id cannot be written in a pick.
pub(crate) fn pickable_row(row: &ViewRow, default_id: &str) -> bool {
    row.raw.get("id").as_str().is_some_and(|id| {
        id != default_id && id != "lemonade" && crate::gateway::row_id_public_ok(id)
    }) && server_reasoning_settings::read::is_provider_enabled(&row.raw, true)
        && !row.unreadable
}

/// Whether the listing marks `row` for this caller: [`pickable_row`], and a sign-in only for its owner's own
/// browser while it is connected (it answers no other turn).
pub(crate) fn pickable_listed(
    row: &ViewRow,
    default_id: &str,
    browser: bool,
    connection: Option<&str>,
) -> bool {
    pickable_row(row, default_id)
        && (!is_chatgpt(&row.raw) || (browser && connection == Some("connected")))
}

/// `row` with [`CHAT_SOURCE`]: `cli:<id>` for a CLI subscription, `provider:<id>` for any other row.
pub(crate) fn marked_chat_source(row: JValue) -> JValue {
    let kind = if is_cli_row(&row) { "cli" } else { "provider" };
    let JValue::Obj(mut fields) = row else {
        return row;
    };
    let id = fields
        .iter()
        .find(|(k, _)| k == "id")
        .and_then(|(_, v)| v.as_str());
    if let Some(source) = id.map(|id| format!("{kind}:{id}")) {
        fields.push((CHAT_SOURCE.to_owned(), JValue::Str(source)));
    }
    JValue::Obj(fields)
}

// ---------------------------------------------------------------------------------------------
// GET /api/providers.

async fn list(app: &Arc<App>, data_dir: PathBuf, who: Who) -> Response<Body> {
    let chatgpt = chatgpt_on(app).await;
    let connection = if chatgpt {
        connection_of(app, &who.user).await
    } else {
        None
    };
    let reconcile = matches!(connection, Some("connected" | "reconnect"));
    // The broker saved a sign-in whose row was not written (core's reconcileChatGptRow). The broker
    // re-reads the token row and writes the row in one step under its fence, so a disconnect that
    // landed since `connection` was read (its tokens gone, its row not yet) is not undone.
    if reconcile {
        #[cfg(debug_assertions)]
        hooks::after_connection(&data_dir).await;
        if let Err(e) = ensure_row_for_tokens(app, &who.user).await {
            eprintln!("noevia-server: ChatGPT provider row not written ({e})");
        }
    }
    // Owner-started only (T2 #3997 H1): a device or service token never sees the row.
    let (claude_cli, codex_cli, gemini_cli) = if who.browser {
        use cli_runner_proto::Cli;
        tokio::join!(
            crate::cli_provider_routes::turns_signed_in(app, &who.user, Cli::Claude),
            crate::cli_provider_routes::turns_signed_in(app, &who.user, Cli::Codex),
            crate::cli_provider_routes::turns_signed_in(app, &who.user, Cli::Agy),
        )
    } else {
        (false, false, false)
    };
    let user = who.user.clone();
    let admin = who.admin;
    let browser = who.browser;
    let pickable = app.config.per_chat_model;
    let ai_providers = app.config.ai_providers;
    let app_clone = Arc::clone(app);
    let rows = tokio::task::spawn_blocking(move || {
        let dep = deployment();
        let keys = load_keys(&data_dir);
        let id_key = IdKey::of(keys.as_ref());
        let engine_host_id = if ai_providers {
            engine_machine_id(&read_machines_state(&app_clone))
        } else {
            String::new()
        };
        view(&data_dir, &user, keys.as_ref(), &dep)
            .into_iter()
            // A ChatGPT row is listed only while the flag is on, and only the account's own.
            .filter(|r| !is_chatgpt(&r.raw) || (chatgpt && !is_shared(r)))
            .map(|r| {
                let listed = list_row(
                    &r,
                    &dep,
                    connection.unwrap_or("disconnected"),
                    admin,
                    ai_providers,
                    &engine_host_id,
                    &id_key,
                );
                if pickable && pickable_listed(&r, &dep.id, browser, connection) {
                    marked_chat_source(listed)
                } else {
                    listed
                }
            })
            .collect::<Vec<_>>()
    })
    .await;
    match rows {
        Ok(mut rows) => {
            // Listed only for a signed-in account's browser with `cliSignIn` and `cliTurns` on.
            let subscription = |id, label| {
                let row = cli_row(id, label);
                if pickable {
                    marked_chat_source(row)
                } else {
                    row
                }
            };
            if claude_cli {
                rows.push(subscription(CLAUDE_CLI, "Claude (your subscription)"));
            }
            if codex_cli {
                rows.push(subscription(
                    CODEX_CLI,
                    "ChatGPT via Codex (your subscription)",
                ));
            }
            if gemini_cli {
                rows.push(subscription(GEMINI_CLI, "Gemini (your subscription)"));
            }
            answer(200, &JValue::obj([("providers", JValue::Arr(rows))]))
        }
        Err(_) => failed(),
    }
}

// ---------------------------------------------------------------------------------------------
// POST /api/providers.

async fn body_object(body: Body, strict: bool) -> Result<JValue, Box<Response<Body>>> {
    let bytes = match read_body(body).await {
        Ok(b) => b,
        Err(BodyError::TooLarge) => return Err(Box::new(error(413, "Request exceeds size limit"))),
        Err(BodyError::Failed) => return Err(Box::new(error(400, "invalid JSON"))),
    };
    let parsed = wtf16::parse(&String::from_utf8_lossy(&bytes))
        .map_err(|_| Box::new(error(400, "invalid JSON")))?;
    match (&parsed, strict) {
        (JValue::Obj(_), _) => Ok(parsed),
        // core http.cjs `isJsonObject`.
        (_, true) => Err(Box::new(error(400, "request body must be a JSON object"))),
        // PUT: `!body || typeof body !== 'object' || Array.isArray(body)`.
        (_, false) => Err(Box::new(error(400, "invalid JSON"))),
    }
}

/// A new provider row id, `prov-<ms>-<rand6>`: unique per row, never fixed or shared. The #892 R2
/// legacy-owner claim of `provider_slots` relies on it (noevia-rs#903,
/// `provider_slots::generated_provider_id`).
fn new_provider_id() -> String {
    format!("prov-{}-{}", identity::now_ms(), base36(6))
}

fn base36(n: usize) -> String {
    let mut out = String::new();
    for _ in 0..n {
        let mut b = [0u8; 1];
        loop {
            OsRng.fill_bytes(&mut b);
            // 252 = 7 * 36: no modulo bias.
            if b[0] < 252 {
                out.push(char::from_digit(u32::from(b[0] % 36), 36).unwrap_or('0'));
                break;
            }
        }
    }
    out
}

async fn create(app: &Arc<App>, data_dir: PathBuf, who: Who, body: Body) -> Response<Body> {
    let body = match body_object(body, true).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let label = trimmed_slice(body.get("label"), 80);
    let base_url = trimmed_address(&or_empty(body.get("baseUrl")));
    let api_key = Zeroizing::new(js_trim(&or_empty(body.get("apiKey"))).to_string());
    let default_model = trimmed_slice(body.get("defaultModel"), 200);
    let shared = matches!(body.get("shared"), JValue::Bool(true));
    if shared && !who.admin {
        return error(403, "administrator required for shared providers");
    }
    if label.is_empty() {
        return error(400, "label required");
    }
    let context = match parse_context_tokens(body.get("contextTokens")) {
        Ok(c) => c,
        Err(e) => return error(400, e),
    };
    if !http_prefixed(&base_url) {
        return error(400, "baseUrl must be an http(s) URL");
    }
    if wtf16::len(&base_url) > MAX_BASE_URL {
        return error(400, "baseUrl is too long");
    }
    // A member must not register an endpoint the server can only reach from its own network.
    if !endpoint_approved(who.admin, &base_url) {
        return error(400, NOT_APPROVED);
    }
    let kind = match parse_kind(body.get("kind"), false) {
        Ok(Some(k)) => k,
        Ok(None) => infer_kind_from_url(&base_url),
        Err(e) => return error(400, e),
    };
    if (kind == KIND_ANTHROPIC || crate::provider_probe::is_anthropic_host(&base_url))
        && !crate::provider_probe::is_canonical_anthropic_base_url(&base_url)
    {
        return error(400, ANTHROPIC_BASE_REQUIRED);
    }
    if (kind == KIND_OPENROUTER || crate::provider_probe::is_openrouter_host(&base_url))
        && !crate::provider_probe::is_canonical_openrouter_base_url(&base_url)
    {
        return error(400, OPENROUTER_BASE_REQUIRED);
    }
    let capabilities = match body.get("capabilities") {
        JValue::Undefined | JValue::Null => None,
        c => match parse_capabilities(c) {
            Ok(v) => Some(v),
            Err(e) => return error(400, &e),
        },
    };
    let ai_providers = app.config.ai_providers;
    // `shown_machine`: the same machine by the id `/api/ai/machines` lists, for the answer.
    let (driver, machine_id, shown_machine, enabled) = if ai_providers {
        let drv = match body.get("driver") {
            JValue::Undefined | JValue::Null => None,
            JValue::Str(v) => {
                let d = js_trim(v);
                if !crate::provider_drivers::is_known(d) {
                    return error(400, "unknown driver");
                }
                Some(d.to_owned())
            }
            _ => return error(400, "driver must be a string"),
        };
        let mid = match body.get("machineId") {
            JValue::Undefined | JValue::Null => None,
            JValue::Str(v) => {
                let m = js_trim(v).to_owned();
                let app_clone = Arc::clone(app);
                let d = data_dir.clone();
                let stored = tokio::task::spawn_blocking(move || {
                    let state = read_machines_state(&app_clone);
                    let key = IdKey::of(load_keys(&d).as_ref());
                    let stored = resolve_machine_id(&state, &m, &key)?;
                    let shown = public_machine_id(&stored, &key);
                    Some((stored, shown))
                })
                .await
                .ok()
                .flatten();
                let Some(stored) = stored else {
                    return error(400, "unknown machineId");
                };
                Some(stored)
            }
            _ => return error(400, "machineId must be a string"),
        };
        let en = match body.get("enabled") {
            JValue::Undefined => true,
            JValue::Bool(b) => *b,
            _ => return error(400, "enabled must be a boolean"),
        };
        let (mid, shown) = mid.unzip();
        (drv, mid, shown, en)
    } else {
        (None, None, None, true)
    };
    let id = new_provider_id();
    let masked = mask_key(&api_key);
    let reply_body = {
        let mut items = vec![
            ("id".to_string(), JValue::Str(id.clone())),
            ("kind".to_string(), JValue::Str(kind.into())),
            ("label".to_string(), JValue::Str(label.clone())),
            ("baseUrl".to_string(), JValue::Str(base_url.clone())),
            (
                "defaultModel".to_string(),
                JValue::Str(default_model.clone()),
            ),
            ("apiKeyMasked".to_string(), masked),
        ];
        if let Some(n) = context {
            items.push(("contextTokens".into(), JValue::Num(n)));
        }
        if ai_providers {
            let eff_driver = driver.as_deref().unwrap_or("openai-compatible");
            items.push(("driver".into(), JValue::Str(eff_driver.into())));
            let eff_machine = match shown_machine {
                Some(m) => JValue::Str(m),
                None if crate::provider_drivers::is_cloud(eff_driver) => JValue::Str("web".into()),
                None => JValue::Null,
            };
            items.push(("machineId".into(), eff_machine));
            items.push(("enabled".into(), JValue::Bool(enabled)));
        }
        JValue::Obj(items)
    };
    let work = async move {
        tokio::task::spawn_blocking(move || {
            let keys = load_keys(&data_dir);
            let sealed = match seal_key(keys.as_ref(), &api_key) {
                Ok(s) => s,
                Err(()) => return Err((503, CREDENTIALS_UNAVAILABLE)),
            };
            let mut row = vec![
                ("id".to_string(), JValue::Str(id)),
                ("kind".to_string(), JValue::Str(kind.into())),
                ("label".to_string(), JValue::Str(label)),
                ("baseUrl".to_string(), JValue::Str(base_url)),
                ("apiKey".to_string(), JValue::Str(sealed)),
                ("defaultModel".to_string(), JValue::Str(default_model)),
                ("shared".to_string(), JValue::Bool(shared)),
            ];
            if let Some(n) = context {
                row.push(("contextTokens".into(), JValue::Num(n)));
            }
            if let Some(c) = capabilities {
                row.push(("capabilities".into(), c));
            }
            if let Some(d) = driver {
                row.push(("driver".into(), JValue::Str(d)));
            }
            if let Some(m) = machine_id {
                row.push(("machineId".into(), JValue::Str(m)));
            }
            if ai_providers {
                row.push(("enabled".into(), JValue::Bool(enabled)));
            }
            let row = JValue::Obj(row);
            let file = if shared {
                KeyFile::Shared
            } else {
                KeyFile::User(&who.user)
            };
            let change = |rows: &mut Vec<JValue>| {
                rows.push(row);
                normalise_keys(rows, keys.as_ref(), file);
                ((), true)
            };
            let saved = if shared {
                provider_rows::update_shared(&data_dir, server_store::RustProjects::owned(), change)
            } else {
                match store::user_dir(&data_dir, &who.user) {
                    Ok(dir) => provider_rows::update_user(
                        &dir,
                        server_store::RustProjects::owned(),
                        change,
                    ),
                    Err(e) => Err(e),
                }
            };
            saved.map_err(|e| store_failure(&e))
        })
        .await
    };
    match spawned(work).await {
        Some(Ok(Ok(()))) => answer(200, &reply_body),
        Some(Ok(Err((status, message)))) => error(status, message),
        _ => failed(),
    }
}

// ---------------------------------------------------------------------------------------------
// PUT /api/providers/{id}.

/// core routes/providers.cjs `editRefusal` for a row found: why it may not be edited, or none.
///
/// `from_shared_file`: the row lives in `shared-providers.json`, which makes it shared whatever its
/// own flag says (the write goes to that file, so the check must follow it there).
pub(crate) fn edit_refusal(
    raw: &JValue,
    admin: bool,
    from_shared_file: bool,
) -> Option<(u16, &'static str)> {
    if is_chatgpt(raw) || matches!(raw.get("external"), JValue::Bool(true)) {
        return Some((
            400,
            "this provider is managed by its sign-in and cannot be edited",
        ));
    }
    if (from_shared_file || raw.get("shared").truthy()) && !admin {
        return Some((403, "administrator required"));
    }
    None
}

enum Edited {
    Refused(u16, String),
    Done(Box<ViewRow>),
}

/// The edit as one step inside the file's lock: the row as it is now, the fields as core checks
/// them, then the changes in core's order.
fn edit_rows(
    rows: &mut [JValue],
    id: &str,
    body: &JValue,
    who: &Who,
    keys: Option<&SecretKeys>,
    from_shared_file: bool,
    machines_state: Option<&serde_json::Value>,
) -> (Edited, bool) {
    let refuse = |status: u16, message: &str| (Edited::Refused(status, message.to_owned()), false);
    // The first row with this id the view shows (a private file's shared-flagged rows are not in it).
    let Some(at) = rows
        .iter()
        .position(|r| has_string_id(r, id) && (from_shared_file || !r.get("shared").truthy()))
    else {
        return refuse(404, "no such provider");
    };
    let Some(row) = rows.get(at).cloned() else {
        return refuse(404, "no such provider");
    };
    if let Some((status, message)) = edit_refusal(&row, who.admin, from_shared_file) {
        return refuse(status, message);
    }
    // Without the credential keys a stored key reads as empty, which would let a row carry its
    // ciphertext to another address unchecked: nothing is changed while they are unavailable.
    if keys.is_none() && has_stored_key(&row) {
        return refuse(503, CREDENTIALS_UNAVAILABLE);
    }
    for field in ["label", "baseUrl", "apiKey", "defaultModel"] {
        if !matches!(
            body.get(field),
            JValue::Undefined | JValue::Null | JValue::Str(_)
        ) {
            return refuse(400, &format!("{field} must be a string"));
        }
    }
    let label = match body.get("label") {
        JValue::Undefined => row.get("label").clone(),
        v => JValue::Str(trimmed_slice(v, 80)),
    };
    let base_url = match body.get("baseUrl") {
        JValue::Undefined => row.get("baseUrl").clone(),
        v => JValue::Str(trimmed_address(&or_empty(v))),
    };
    let new_key = Zeroizing::new(js_trim(&or_empty(body.get("apiKey"))).to_string());
    let default_model = match body.get("defaultModel") {
        JValue::Undefined => JValue::Str(or_empty(row.get("defaultModel"))),
        v => JValue::Str(trimmed_slice(v, 200)),
    };
    if !label.truthy() {
        return refuse(400, "label required");
    }
    let base_text = js_json::to_js_string(&base_url).unwrap_or_default();
    if !http_prefixed(&base_text) {
        return refuse(400, "baseUrl must be an http(s) URL");
    }
    if wtf16::len(&base_text) > MAX_BASE_URL {
        return refuse(400, "baseUrl is too long");
    }
    // The same member-origin rule as POST whenever the address changes.
    if base_url != *row.get("baseUrl") && !endpoint_approved(who.admin, &base_text) {
        return refuse(400, NOT_APPROVED);
    }
    let file = if from_shared_file {
        KeyFile::Shared
    } else {
        KeyFile::User(&who.user)
    };
    let (stored_key, unreadable) = open_key(&row, row.get("id"), keys, file);
    let same_origin = {
        let new_origin = origin_of(&base_text);
        let old_origin = row.get("baseUrl").as_str().and_then(origin_of);
        new_origin.is_some() && new_origin == old_origin
    };
    // A stored key never follows the provider to another origin (that would send it somewhere the
    // person never typed it for).
    if new_key.is_empty()
        && !stored_key.is_empty()
        && stored_key.as_str() != "local"
        && !same_origin
    {
        return refuse(
            400,
            "Enter the API key again when moving a provider to a different address.",
        );
    }
    let kind_update = match body.get("kind") {
        JValue::Undefined => None,
        JValue::Null => Some(None),
        v => match parse_kind(v, false) {
            Ok(Some(k)) => Some(Some(k)),
            Ok(None) => Some(None),
            Err(e) => return refuse(400, e),
        },
    };
    let next_base_url = or_empty(&base_url);
    let next_kind = match kind_update {
        Some(Some(k)) => k,
        Some(None) => infer_kind_from_url(&next_base_url),
        None => match row.get("kind").as_str() {
            Some(stored) if ALLOWED_KINDS.contains(&stored) => stored,
            _ => infer_kind_from_url(&next_base_url),
        },
    };
    if (next_kind == KIND_ANTHROPIC || crate::provider_probe::is_anthropic_host(&next_base_url))
        && !crate::provider_probe::is_canonical_anthropic_base_url(&next_base_url)
    {
        return refuse(400, ANTHROPIC_BASE_REQUIRED);
    }
    if (next_kind == KIND_OPENROUTER || crate::provider_probe::is_openrouter_host(&next_base_url))
        && !crate::provider_probe::is_canonical_openrouter_base_url(&next_base_url)
    {
        return refuse(400, OPENROUTER_BASE_REQUIRED);
    }
    let context = match body.get("contextTokens") {
        JValue::Undefined => Ok(valid_context_tokens(row.get("contextTokens"))),
        v => parse_context_tokens(v),
    };
    let context = match context {
        Ok(c) => c,
        Err(e) => return refuse(400, e),
    };
    // Omitted keeps the stored capabilities; null returns to the preset default; an object
    // replaces them.
    let capabilities = match body.get("capabilities") {
        JValue::Null => JValue::Undefined,
        JValue::Undefined => row.get("capabilities").clone(),
        c => match parse_capabilities(c) {
            Ok(v) => v,
            Err(e) => return refuse(400, &e),
        },
    };
    let (driver_update, machine_update, enabled_update) = if let Some(mstate) = machines_state {
        let d = match body.get("driver") {
            JValue::Undefined => None,
            JValue::Null => Some(None),
            JValue::Str(v) => {
                let s = js_trim(v);
                if !crate::provider_drivers::is_known(s) {
                    return refuse(400, "unknown driver");
                }
                Some(Some(s.to_owned()))
            }
            _ => return refuse(400, "driver must be a string"),
        };
        let m = match body.get("machineId") {
            JValue::Undefined => None,
            JValue::Null => Some(None),
            JValue::Str(v) => {
                let Some(stored) = resolve_machine_id(mstate, js_trim(v), &IdKey::of(keys)) else {
                    return refuse(400, "unknown machineId");
                };
                Some(Some(stored))
            }
            _ => return refuse(400, "machineId must be a string"),
        };
        let en = match body.get("enabled") {
            JValue::Undefined => None,
            JValue::Bool(b) => Some(*b),
            _ => return refuse(400, "enabled must be a boolean"),
        };
        (d, m, en)
    } else {
        (None, None, None)
    };
    let accent_update = if machines_state.is_some() {
        match parse_accent(body.get("accentColor")) {
            Ok(a) => a,
            Err(e) => return refuse(400, e),
        }
    } else {
        None
    };
    // Validated in full before anything changes. A key that could not be opened is kept for its
    // own origin only: moving the row without a new key forgets it.
    let forget_key = new_key.is_empty() && unreadable && !same_origin;
    let sealed = if new_key.is_empty() {
        None
    } else {
        match seal_key(keys, &new_key) {
            Ok(s) => Some(s),
            Err(()) => return refuse(503, CREDENTIALS_UNAVAILABLE),
        }
    };
    let Some(JValue::Obj(items)) = rows.get_mut(at) else {
        return refuse(404, "no such provider");
    };
    match kind_update {
        Some(Some(k)) => put(items, "kind", JValue::Str(k.into())),
        Some(None) => items.retain(|(k, _)| k != "kind"),
        None => {}
    }
    put(items, "label", label);
    put(items, "baseUrl", base_url);
    if let Some(s) = sealed {
        put(items, "apiKey", JValue::Str(s));
        // Drop any cached account identity when the API key is replaced.
        items.retain(|(k, _)| k != "account");
    } else if forget_key {
        put(items, "apiKey", JValue::Str(String::new()));
        items.retain(|(k, _)| k != "account");
    } else if !same_origin {
        items.retain(|(k, _)| k != "account");
    }
    put(items, "defaultModel", default_model);
    match context {
        Some(n) => put(items, "contextTokens", JValue::Num(n)),
        None => items.retain(|(k, _)| k != "contextTokens"),
    }
    if capabilities.truthy() {
        put(items, "capabilities", capabilities);
    } else {
        items.retain(|(k, _)| k != "capabilities");
    }
    match driver_update {
        Some(Some(d)) => put(items, "driver", JValue::Str(d)),
        Some(None) => items.retain(|(k, _)| k != "driver"),
        None => {}
    }
    match machine_update {
        Some(Some(m)) => put(items, "machineId", JValue::Str(m)),
        Some(None) => items.retain(|(k, _)| k != "machineId"),
        None => {}
    }
    if let Some(en) = enabled_update {
        put(items, "enabled", JValue::Bool(en));
    }
    match accent_update {
        Some(Some(a)) => put(items, "accentColor", JValue::Str(a)),
        Some(None) => items.retain(|(k, _)| k != "accentColor"),
        None => {}
    }
    normalise_keys(rows, keys, file);
    let Some(edited) = rows.get(at).cloned() else {
        return refuse(404, "no such provider");
    };
    let (key, unreadable) = if new_key.is_empty() {
        (stored_key, unreadable && !forget_key)
    } else {
        (new_key, false)
    };
    (
        Edited::Done(Box::new(ViewRow {
            raw: edited,
            key,
            unreadable,
            from_shared_file,
        })),
        true,
    )
}

async fn edit(
    app: &Arc<App>,
    data_dir: PathBuf,
    who: Who,
    segment: &str,
    body: Body,
) -> Response<Body> {
    let Some(id) = crate::provider_models_routes::decode_component(segment) else {
        return error(400, "no such provider");
    };
    let dep = deployment();
    if id == dep.id || id == "lemonade" {
        return error(400, "the default provider cannot be edited");
    }
    // The refusals that come before the body is read.
    let (d, u, i) = (data_dir.clone(), who.user.clone(), id.clone());
    let found = tokio::task::spawn_blocking(move || {
        let keys = load_keys(&d);
        let dep = deployment();
        view(&d, &u, keys.as_ref(), &dep)
            .into_iter()
            .find(|r| has_string_id(&r.raw, &i))
            .map(|r| (r.from_shared_file, r.raw))
    })
    .await;
    let Ok(found) = found else { return failed() };
    let Some((from_shared_file, raw)) = found else {
        return error(404, "no such provider");
    };
    if let Some((status, message)) = edit_refusal(&raw, who.admin, from_shared_file) {
        return error(status, message);
    }
    let body = match body_object(body, false).await {
        Ok(b) => b,
        Err(r) => return *r,
    };
    let admin = who.admin;
    let ai_providers = app.config.ai_providers;
    let app_clone = Arc::clone(app);
    let user_for_inv = who.user.clone();
    let id_for_inv = id.clone();
    let work = async move {
        tokio::task::spawn_blocking(move || {
            let keys = load_keys(&data_dir);
            let machines_state = ai_providers.then(|| read_machines_state(&app_clone));
            let engine_host_id = machines_state
                .as_ref()
                .map(engine_machine_id)
                .unwrap_or_default();
            let change = |rows: &mut Vec<JValue>| {
                edit_rows(
                    rows,
                    &id,
                    &body,
                    &who,
                    keys.as_ref(),
                    from_shared_file,
                    machines_state.as_ref(),
                )
            };
            let switch = server_store::RustProjects::owned();
            let result = if from_shared_file {
                provider_rows::update_shared(&data_dir, switch, change)
            } else {
                match store::user_dir(&data_dir, &who.user) {
                    Ok(dir) => provider_rows::update_user(&dir, switch, change),
                    Err(e) => Err(e),
                }
            };
            (
                result,
                deployment(),
                engine_host_id,
                IdKey::of(keys.as_ref()),
            )
        })
        .await
    };
    match spawned(work).await {
        Some(Ok((Ok(Edited::Done(row)), dep, engine_host_id, id_key))) => {
            if ai_providers {
                let owner = (!from_shared_file).then_some(user_for_inv.as_str());
                app.provider_status.invalidate(owner, &id_for_inv);
            }
            answer(
                200,
                &list_row(
                    &row,
                    &dep,
                    "disconnected",
                    admin,
                    ai_providers,
                    &engine_host_id,
                    &id_key,
                ),
            )
        }
        Some(Ok((Ok(Edited::Refused(status, message)), ..))) => error(status, &message),
        Some(Ok((Err(e), ..))) => store_failed(&e),
        _ => failed(),
    }
}

// ---------------------------------------------------------------------------------------------
// DELETE /api/providers/{id} and DELETE /api/providers/chatgpt.

/// What removing a row came to.
#[derive(Debug, PartialEq, Eq)]
enum Removal {
    /// The row went (now or earlier) and the projects are clear.
    Done,
    /// There was no such row (its projects were cleared all the same).
    NoSuchRow,
    /// The row step failed: nothing was changed.
    NotRemoved(StoreErrorKind),
    /// The row is gone (now or earlier) but the account's projects could not be updated.
    ProjectsNotUpdated(StoreErrorKind),
}

/// A store failure, kept to what the answer needs (`StoreError` itself is not `Eq`).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum StoreErrorKind {
    Busy,
    Gone,
    Corrupt,
    Other,
}

impl From<&StoreError> for StoreErrorKind {
    fn from(e: &StoreError) -> Self {
        match e {
            StoreError::Busy => Self::Busy,
            StoreError::Gone => Self::Gone,
            StoreError::Corrupt => Self::Corrupt,
            _ => Self::Other,
        }
    }
}

impl StoreErrorKind {
    fn status(self) -> u16 {
        match self {
            Self::Busy | Self::Gone => 503,
            Self::Corrupt | Self::Other => 500,
        }
    }
}

/// Removes `id`'s rows from the file it lives in, then the account's projects that used it fall
/// back to the default. The fallbacks are cleared whether or not the row was still there: a removal
/// that went through but could not update the projects is answered as such, and removing again
/// (the row is gone, so it is a 404 otherwise) finishes the job instead of leaving projects that
/// name a provider that no longer exists.
fn remove_and_fall_back(data_dir: &Path, user: &str, id: &str, shared: bool) -> Removal {
    let removed = match provider_files::remove_rows(data_dir, user, id, shared) {
        Ok(removed) => removed,
        Err(e) => return Removal::NotRemoved((&e).into()),
    };
    forget_model_prefs(data_dir, user, id, shared);
    match provider_files::clear_project_fallbacks(data_dir, user, id) {
        Ok(_) if removed => Removal::Done,
        Ok(_) => Removal::NoSuchRow,
        Err(e) => Removal::ProjectsNotUpdated((&e).into()),
    }
}

/// The model choices kept for a removed row go with it. A choice being written meanwhile checks the row
/// inside the same lock, so it cannot come back. The row is already gone: a failure is only logged.
fn forget_model_prefs(data_dir: &Path, user: &str, id: &str, shared: bool) {
    use server_projects::provider_model_prefs::{update_shared, update_user, Prefs};
    let forget = |prefs: &mut Prefs| {
        let before = prefs.len();
        prefs.retain(|(provider, _)| provider != id);
        ((), prefs.len() != before)
    };
    let switch = server_store::RustProjects::owned();
    let done = if shared {
        update_shared(data_dir, switch, forget)
    } else {
        store::user_dir(data_dir, user).and_then(|dir| update_user(&dir, switch, forget))
    };
    if let Err(e) = done {
        let kind = StoreErrorKind::from(&e);
        eprintln!("noevia-server: a removed provider's model choices were kept ({kind:?})");
    }
}

fn removal_answer(outcome: Removal) -> Response<Body> {
    match outcome {
        Removal::Done => answer(200, &JValue::obj([("ok", JValue::Bool(true))])),
        Removal::NoSuchRow => error(404, "no such provider"),
        Removal::NotRemoved(kind) => {
            let (status, message) = match kind {
                StoreErrorKind::Busy => store_failure(&StoreError::Busy),
                StoreErrorKind::Gone => store_failure(&StoreError::Gone),
                StoreErrorKind::Corrupt => store_failure(&StoreError::Corrupt),
                StoreErrorKind::Other => (500, "Internal error"),
            };
            error(status, message)
        }
        Removal::ProjectsNotUpdated(kind) => error(kind.status(), PROJECTS_NOT_UPDATED),
    }
}

async fn remove(app: &Arc<App>, data_dir: PathBuf, who: Who, segment: &str) -> Response<Body> {
    let Some(id) = crate::provider_models_routes::decode_component(segment) else {
        return error(400, "no such provider");
    };
    let dep = deployment();
    if id == dep.id || id == "lemonade" {
        return error(400, "the default provider cannot be removed");
    }
    let (d, u, i) = (data_dir.clone(), who.user.clone(), id.clone());
    let selected = tokio::task::spawn_blocking(move || {
        let keys = load_keys(&d);
        let dep = deployment();
        let keys_unavailable = keys.is_none();
        view(&d, &u, keys.as_ref(), &dep)
            .into_iter()
            .find(|r| has_string_id(&r.raw, &i))
            .map(|r| {
                (
                    is_shared(&r),
                    has_stored_key(&r.raw),
                    keys_unavailable,
                    r.raw,
                )
            })
    })
    .await;
    let Ok(selected) = selected else {
        return failed();
    };
    if let Some((shared, has_key, keys_unavailable, _)) = &selected {
        if *shared && !who.admin {
            return error(403, "administrator required");
        }
        // While the credential keys cannot be loaded nothing that holds a stored key is changed.
        if *keys_unavailable && *has_key {
            return error(503, CREDENTIALS_UNAVAILABLE);
        }
    }
    let app = Arc::clone(app);
    let work = async move {
        // Removing the ChatGPT row is disconnecting: its tokens go too, flag on or off, and first
        // (the broker's), so a failed delete leaves the row rather than tokens without a row.
        if let Some((shared, _, _, raw)) = &selected {
            if is_chatgpt(raw) && !*shared && has_broker(&app) {
                if let Err((status, message)) = disconnect_tokens(&app, &who.user).await {
                    return error(status, &message);
                }
                #[cfg(debug_assertions)]
                hooks::after_tokens(&data_dir).await;
            }
        }
        // The row's file is where it was found (none: it is gone, and only the caller's projects
        // that still name it are cleared).
        let shared_file = selected.as_ref().is_some_and(|(shared, ..)| *shared);
        let (d, u) = (data_dir, who.user);
        let id_inv = id.clone();
        let u_inv = u.clone();
        match tokio::task::spawn_blocking(move || remove_and_fall_back(&d, &u, &id, shared_file))
            .await
        {
            Ok(outcome) => {
                if app.config.ai_providers {
                    let owner = (!shared_file).then_some(u_inv.as_str());
                    app.provider_status.invalidate(owner, &id_inv);
                }
                removal_answer(outcome)
            }
            Err(_) => failed(),
        }
    };
    spawned(work).await.unwrap_or_else(failed)
}

/// core routes/providers.cjs `handleChatGpt` for DELETE: the flag, then the tokens, then the row
/// and the fallbacks.
async fn disconnect(app: &Arc<App>, data_dir: PathBuf, who: Who) -> Response<Body> {
    if !chatgpt_on(app).await {
        return error(404, OFF_MESSAGE);
    }
    let app = Arc::clone(app);
    let work = async move {
        if let Err((status, message)) = disconnect_tokens(&app, &who.user).await {
            return error(status, &message);
        }
        #[cfg(debug_assertions)]
        hooks::after_tokens(&data_dir).await;
        let (d, u) = (data_dir, who.user);
        let done = tokio::task::spawn_blocking(move || -> Result<(), StoreError> {
            // The row (the account's own) and the projects that pointed at it.
            provider_files::remove_rows(&d, &u, CHATGPT_ID, false)?;
            provider_files::clear_project_fallbacks(&d, &u, CHATGPT_ID)?;
            Ok(())
        })
        .await;
        match done {
            Ok(Ok(())) => answer(
                200,
                &JValue::obj([
                    ("ok", JValue::Bool(true)),
                    ("state", JValue::Str("disconnected".into())),
                ]),
            ),
            // Core's catch: a failure after the tokens went is a 502 "ChatGPT sign-in failed.".
            _ => error(502, "ChatGPT sign-in failed."),
        }
    };
    spawned(work).await.unwrap_or_else(failed)
}

const MAX_ACCOUNT_FIELD_UNITS: usize = 120;

fn is_hidden_or_control(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
        )
}

fn looks_like_raw_secret(value: &str) -> bool {
    for token in value.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if (lower.starts_with("sk-or-") || lower.starts_with("sk-"))
            && token.len() >= 20
            && !token.contains("...")
            && !token.contains('…')
            && !token.contains("***")
            && !token.contains("•••")
        {
            return true;
        }
    }
    false
}

fn sanitize_account_text(raw: &str, secret_key: Option<&str>) -> Option<String> {
    let mut collapsed = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if is_hidden_or_control(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }
    let capped = wtf16::slice(trimmed, MAX_ACCOUNT_FIELD_UNITS);
    let capped = capped.trim();
    if capped.is_empty() {
        return None;
    }
    if let Some(secret) = secret_key.map(str::trim).filter(|s| !s.is_empty()) {
        if capped.contains(secret) {
            return None;
        }
        // OpenRouter's legitimate masked label is e.g. "sk-or-v1-abc...xyz" (shares ~12 chars);
        // reject labels echoing an extended prefix (24+ chars) of the key.
        if secret.len() >= 24 {
            let prefix: String = secret.chars().take(24).collect();
            if capped.contains(&prefix) {
                return None;
            }
        }
    }
    if looks_like_raw_secret(capped) {
        return None;
    }
    Some(capped.to_owned())
}

/// Sanitizes an `{ label, org? }` account identity object (for storage or listing).
pub(crate) fn sanitize_account_value(raw: &JValue, secret_key: Option<&str>) -> Option<JValue> {
    let JValue::Obj(_) = raw else {
        return None;
    };
    let label = raw
        .get("label")
        .as_str()
        .and_then(|s| sanitize_account_text(s, secret_key))?;
    let mut fields = vec![("label".to_owned(), JValue::Str(label))];
    if let Some(org) = raw
        .get("org")
        .as_str()
        .and_then(|s| sanitize_account_text(s, secret_key))
    {
        fields.push(("org".to_owned(), JValue::Str(org)));
    }
    Some(JValue::Obj(fields))
}

/// Extracts and sanitizes `{ label, org? }` from an OpenRouter `GET /api/v1/auth/key` payload.
pub(crate) fn extract_openrouter_account(body: &JValue, secret_key: &str) -> Option<JValue> {
    let data = match body.get("data") {
        obj @ JValue::Obj(_) => obj,
        _ => body,
    };
    if !matches!(data, JValue::Obj(_)) {
        return None;
    }
    let label = data
        .get("label")
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| data.get("name").as_str().filter(|s| !s.trim().is_empty()))
        .and_then(|s| sanitize_account_text(s, Some(secret_key)))?;
    let org = data
        .get("org")
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            data.get("organization")
                .as_str()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            data.get("workspace")
                .as_str()
                .filter(|s| !s.trim().is_empty())
        })
        .and_then(|s| sanitize_account_text(s, Some(secret_key)));
    let mut fields = vec![("label".to_owned(), JValue::Str(label))];
    if let Some(org) = org {
        fields.push(("org".to_owned(), JValue::Str(org)));
    }
    Some(JValue::Obj(fields))
}

/// Persists an OpenRouter API key obtained via OAuth PKCE into the user's private `providers.json`,
/// encrypted at rest (`enc:v1:` AES-GCM via `secret-envelope`). Updates an existing private
/// OpenRouter row pointing at canonical `openrouter.ai`, otherwise creates a new row.
/// Never logs or returns the plaintext key.
pub(crate) fn save_openrouter_row(
    data_dir: &Path,
    user: &str,
    api_key: &str,
    account: Option<JValue>,
    ai_providers: bool,
) -> Result<String, (u16, &'static str)> {
    if api_key.trim().is_empty() {
        return Err((400, "API key is empty"));
    }
    let keys = load_keys(data_dir);
    let sealed = seal_key(keys.as_ref(), api_key).map_err(|()| (503, CREDENTIALS_UNAVAILABLE))?;
    let sanitized_account = account.and_then(|acct| sanitize_account_value(&acct, Some(api_key)));
    let dir = store::user_dir(data_dir, user).map_err(|e| store_failure(&e))?;
    let file = KeyFile::User(user);
    let switch = server_store::RustProjects::owned();
    let new_id = new_provider_id();
    provider_rows::update_user(&dir, switch, |rows| {
        let existing_idx = rows.iter().position(|r| {
            !r.get("shared").truthy()
                && !is_cli_row(r)
                && effective_kind(r) == KIND_OPENROUTER
                && crate::provider_probe::is_canonical_openrouter_base_url(&or_empty(
                    r.get("baseUrl"),
                ))
        });
        let saved_id = if let Some(idx) = existing_idx {
            let mut id_out = new_id.clone();
            if let Some(JValue::Obj(items)) = rows.get_mut(idx) {
                id_out = items
                    .iter()
                    .find(|(k, _)| k == "id")
                    .and_then(|(_, v)| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| new_id.clone());
                put(items, "kind", JValue::Str(KIND_OPENROUTER.into()));
                put(
                    items,
                    "baseUrl",
                    JValue::Str(crate::provider_probe::OPENROUTER_DEFAULT_BASE.into()),
                );
                put(items, "apiKey", JValue::Str(sealed));
                if let Some(acct) = sanitized_account {
                    put(items, "account", acct);
                } else {
                    items.retain(|(k, _)| k != "account");
                }
            }
            id_out
        } else {
            let mut fields = vec![
                ("id".to_owned(), JValue::Str(new_id.clone())),
                ("kind".to_owned(), JValue::Str(KIND_OPENROUTER.into())),
                ("label".to_owned(), JValue::Str("OpenRouter".into())),
                (
                    "baseUrl".to_owned(),
                    JValue::Str(crate::provider_probe::OPENROUTER_DEFAULT_BASE.into()),
                ),
                ("apiKey".to_owned(), JValue::Str(sealed)),
                ("defaultModel".to_owned(), JValue::Str(String::new())),
                ("shared".to_owned(), JValue::Bool(false)),
            ];
            if let Some(acct) = sanitized_account {
                fields.push(("account".to_owned(), acct));
            }
            if ai_providers {
                fields.push(("driver".to_owned(), JValue::Str("openrouter".into())));
                fields.push(("machineId".to_owned(), JValue::Str("web".into())));
                fields.push(("enabled".to_owned(), JValue::Bool(true)));
            }
            rows.push(JValue::Obj(fields));
            new_id
        };
        normalise_keys(rows, keys.as_ref(), file);
        (saved_id, true)
    })
    .map_err(|e| store_failure(&e))
}

/// A person at a browser: a session only, neither a device token nor the legacy shared token (T2 nit on #3997).
pub(crate) fn is_browser(c: &server_auth::identity::Credential) -> bool {
    matches!(c, server_auth::identity::Credential::Session { .. })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn only_a_session_is_a_browser() {
        use server_auth::identity::Credential;
        assert!(is_browser(&Credential::Session {
            id_hash: "h".into(),
            csrf_hash: "c".into(),
            credential_epoch: None,
        }));
        assert!(!is_browser(&Credential::Legacy));
        assert!(!is_browser(&Credential::Device {
            grant_id: "g".into(),
            client_name: "phone".into(),
            expires_at: 0,
        }));
    }

    fn j(s: &str) -> JValue {
        wtf16::parse(s).unwrap()
    }

    #[test]
    fn context_windows_are_cores_bounds() {
        assert_eq!(parse_context_tokens(&j("null")), Ok(None));
        assert_eq!(parse_context_tokens(&JValue::Undefined), Ok(None));
        assert_eq!(parse_context_tokens(&j(r#""""#)), Ok(None));
        assert_eq!(parse_context_tokens(&j("8192")), Ok(Some(8192.0)));
        assert_eq!(parse_context_tokens(&j(r#"" 8192 ""#)), Ok(Some(8192.0)));
        for bad in [
            "2047", "2000001", "1.5", r#""1.5""#, r#""abc""#, "true", "[]", r#""-5""#,
        ] {
            assert_eq!(parse_context_tokens(&j(bad)), Err(CONTEXT_MESSAGE), "{bad}");
        }
        assert_eq!(valid_context_tokens(&j("4096")), Some(4096.0));
        assert_eq!(valid_context_tokens(&j(r#""4096""#)), None);
        assert_eq!(valid_context_tokens(&j("10")), None);
    }

    #[test]
    fn capabilities_are_cores_parse() {
        let ok = parse_capabilities(&j(
            r#"{"jsonSchemaParam":true,"tokenBudgetField":"max_tokens","reasoningEffortModels":[" a "]}"#,
        ))
        .unwrap();
        assert_eq!(
            js_json::stringify(&ok).unwrap(),
            r#"{"reasoningEffortModels":["a"],"tokenBudgetField":"max_tokens","jsonSchemaParam":true}"#
        );
        for (input, message) in [
            ("null", "capabilities must be an object"),
            ("[]", "capabilities must be an object"),
            (r#"{"x":1}"#, "unknown capability: x"),
            (
                r#"{"reasoningEffortParam":"yes"}"#,
                "reasoningEffortParam must be true or false",
            ),
            (
                r#"{"reasoningEffortModels":[""]}"#,
                "reasoningEffortModels must be a list of up to 50 model ids",
            ),
            (
                r#"{"tokenBudgetField":"n"}"#,
                "tokenBudgetField must be one of max_tokens, max_completion_tokens",
            ),
            (
                r#"{"jsonSchemaParam":1}"#,
                "jsonSchemaParam must be true or false",
            ),
        ] {
            assert_eq!(
                parse_capabilities(&j(input)).unwrap_err(),
                message,
                "{input}"
            );
        }
    }

    #[test]
    fn a_row_without_capabilities_inherits_the_openai_preset() {
        let preset = |base: &str| {
            js_json::stringify(&effective_capabilities(&j(&format!(
                r#"{{"baseUrl":"{base}"}}"#
            ))))
            .unwrap()
        };
        assert_eq!(
            preset("https://api.openai.com/v1"),
            r#"{"tokenBudgetField":"max_completion_tokens","reasoningEffortParam":true,"reasoningEffortModels":["gpt-5.4"]}"#
        );
        assert_eq!(
            preset("https://api.openai.com/other"),
            r#"{"tokenBudgetField":"max_completion_tokens"}"#
        );
        assert_eq!(
            preset("https://api.openai.com/v1?x=1"),
            r#"{"tokenBudgetField":"max_completion_tokens"}"#
        );
        assert_eq!(preset("https://example.test/v1"), "{}");
        assert_eq!(preset("nope"), "{}");
        // Its own capabilities, even {}, are never overridden.
        let own = j(r#"{"baseUrl":"https://api.openai.com/v1","capabilities":{}}"#);
        assert_eq!(
            js_json::stringify(&effective_capabilities(&own)).unwrap(),
            "{}"
        );
    }

    #[test]
    fn keys_are_masked_to_their_last_four_characters() {
        assert_eq!(mask_key(""), JValue::Null);
        assert_eq!(mask_key("local"), JValue::Null);
        assert_eq!(mask_key("short"), JValue::Str("••••".into()));
        assert_eq!(
            mask_key("sk-synthetic-12345678"),
            JValue::Str("…5678".into())
        );
    }

    #[test]
    fn routes_are_the_exact_ones_core_answered() {
        let t = |m: Method, p: &str| classify(&m, p);
        assert!(matches!(
            t(Method::GET, "/api/providers"),
            Some(Target::List)
        ));
        assert!(matches!(
            t(Method::POST, "/api/providers"),
            Some(Target::Create)
        ));
        assert!(t(Method::PUT, "/api/providers").is_none());
        assert!(t(Method::GET, "/api/providers/x").is_none());
        assert!(matches!(
            t(Method::PUT, "/api/providers/x"),
            Some(Target::Edit(_))
        ));
        assert!(matches!(
            t(Method::PUT, "/api/providers/test"),
            Some(Target::Edit(_))
        ));
        assert!(matches!(
            t(Method::DELETE, "/api/providers/x"),
            Some(Target::Remove(_))
        ));
        assert!(matches!(
            t(Method::DELETE, "/api/providers/chatgpt"),
            Some(Target::Disconnect)
        ));
        assert!(t(Method::PUT, "/api/providers/chatgpt").is_none());
        assert!(t(Method::DELETE, "/api/providers/x/models").is_none());
        assert!(t(Method::DELETE, "/api/providers/").is_none());
    }

    #[test]
    fn unsupported_provider_file_reports_damaged() {
        assert_eq!(
            store_failure(&StoreError::Unsupported),
            (500, "providers.json is damaged; nothing was changed.")
        );
    }
}

#[cfg(test)]
mod provider_id_tests {
    use super::new_provider_id;
    use std::collections::HashSet;

    /// noevia-rs#903: every generated id has the generator shape, and no two rows share an id or
    /// even a random part.
    #[test]
    fn generated_provider_ids_are_unique_and_well_formed() {
        let ids: Vec<String> = (0..1000).map(|_| new_provider_id()).collect();
        let unique: HashSet<&str> = ids.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), ids.len(), "a provider id repeated");
        let suffixes: HashSet<&str> = ids.iter().filter_map(|id| id.rsplit('-').next()).collect();
        assert_eq!(suffixes.len(), ids.len(), "a random part repeated");
        for id in &ids {
            assert!(provider_slots::generated_provider_id(id), "{id}");
            assert!(
                !provider_slots::RESERVED_PROVIDER_IDS.contains(&id.as_str()),
                "{id}"
            );
        }
    }
}

#[cfg(test)]
mod chat_source_tests {
    use super::{pickable_listed, JValue, ViewRow, Zeroizing, CHATGPT_KIND};

    fn row(fields: &[(&str, JValue)]) -> ViewRow {
        ViewRow {
            raw: JValue::Obj(
                fields
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), v.clone()))
                    .collect(),
            ),
            key: Zeroizing::new(String::new()),
            unreadable: false,
            from_shared_file: false,
        }
    }

    fn named(id: &str) -> ViewRow {
        row(&[("id", JValue::Str(id.into()))])
    }

    /// noevia#4074: the rows core's `pickRefusal` would run a chat's pick on, and no others.
    #[test]
    fn only_a_row_a_chat_may_pick_is_listed_so() {
        let listed = |r: &ViewRow| pickable_listed(r, "default", false, None);
        assert!(listed(&named("prov-1")));
        for id in ["default", "lemonade", "a b", "a..b", ""] {
            assert!(!listed(&named(id)), "{id:?}");
        }
        assert!(!listed(&row(&[
            ("id", JValue::Str("off".into())),
            ("enabled", JValue::Bool(false)),
        ])));
        let mut lost = named("lost");
        lost.unreadable = true;
        assert!(!listed(&lost));
    }

    /// A sign-in answers only its owner's own browser turns, while it is connected.
    #[test]
    fn a_sign_in_row_is_listed_so_only_for_a_connected_browser() {
        let gpt = row(&[
            ("id", JValue::Str("prov-gpt".into())),
            ("kind", JValue::Str(CHATGPT_KIND.into())),
        ]);
        assert!(pickable_listed(&gpt, "default", true, Some("connected")));
        assert!(!pickable_listed(&gpt, "default", false, Some("connected")));
        for connection in [Some("reconnect"), Some("disconnected"), None] {
            assert!(
                !pickable_listed(&gpt, "default", true, connection),
                "{connection:?}"
            );
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod kind_tests {
    use super::*;

    #[test]
    fn provider_kind_allowlist_and_inference() {
        for k in [
            "anthropic",
            "openai",
            "google",
            "openrouter",
            "openai-compatible",
        ] {
            assert_eq!(parse_kind(&JValue::Str(k.into()), false), Ok(Some(k)));
            assert_eq!(parse_kind(&JValue::Str(k.into()), true), Ok(Some(k)));
        }
        assert_eq!(
            parse_kind(&JValue::Str("chatgpt-oauth".into()), true),
            Ok(Some("chatgpt-oauth"))
        );
        assert!(parse_kind(&JValue::Str("chatgpt-oauth".into()), false).is_err());
        assert_eq!(parse_kind(&JValue::Undefined, false), Ok(None));
        assert_eq!(parse_kind(&JValue::Null, false), Ok(None));
        assert_eq!(
            parse_kind(&JValue::Str("gemini".into()), false),
            Err("unknown kind")
        );
        assert_eq!(
            parse_kind(&JValue::Str("claude-cli".into()), false),
            Err("unknown kind")
        );
        assert_eq!(
            parse_kind(&JValue::Str("ANTHROPIC".into()), false),
            Err("unknown kind")
        );
        assert_eq!(
            parse_kind(&JValue::Num(7.0), false),
            Err("kind must be a string")
        );
        assert_eq!(
            parse_kind(&JValue::Bool(true), false),
            Err("kind must be a string")
        );

        assert_eq!(
            infer_kind_from_url("https://api.anthropic.com/v1/"),
            "anthropic"
        );
        assert_eq!(
            infer_kind_from_url("HTTPS://API.ANTHROPIC.COM./v1"),
            "anthropic"
        );
        assert_eq!(infer_kind_from_url("https://api.openai.com/v1"), "openai");
        assert_eq!(
            infer_kind_from_url("https://generativelanguage.googleapis.com/v1beta/openai/"),
            "google"
        );
        assert_eq!(
            infer_kind_from_url("https://openrouter.ai/api/v1"),
            "openrouter"
        );
        // Lookalikes, userinfo, non-http(s), double-dot FQDN, and custom hosts must not match.
        for other in [
            "https://api.anthropic.com.evil.example/v1",
            "https://evil-api.anthropic.com/v1",
            "https://api.anthropic.com../v1",
            "https://user:pass@api.anthropic.com/v1",
            "ftp://api.anthropic.com/v1",
            "https://api.openai.com.evil.example/v1",
            "https://sub.openrouter.ai/api/v1",
            "http://127.0.0.1:8080/v1",
        ] {
            assert_eq!(infer_kind_from_url(other), "openai-compatible", "{other}");
        }

        // Legacy chatgpt-oauth row without explicit kind still infers chatgpt-oauth.
        let legacy_gpt = JValue::obj([
            ("id", JValue::Str(CHATGPT_ID.into())),
            (
                "baseUrl",
                JValue::Str("https://chatgpt.com/backend-api/codex".into()),
            ),
        ]);
        assert_eq!(effective_kind(&legacy_gpt), "chatgpt-oauth");

        // Legacy row with unknown stored kind falls back to host inference.
        let legacy_unknown = JValue::obj([
            ("id", JValue::Str("old-ant".into())),
            ("kind", JValue::Str("legacy-vendor".into())),
            (
                "baseUrl",
                JValue::Str("https://api.anthropic.com/v1".into()),
            ),
        ]);
        assert_eq!(effective_kind(&legacy_unknown), "anthropic");
    }

    #[test]
    fn openrouter_account_identity_sanitizes_and_never_leaks_secrets() {
        let secret = "sk-or-v1-supersecretvalue1234567890abcdef";
        // Normal masked OpenRouter label + optional org.
        let body = js_json::parse(
            r#"{"data":{"label":"sk-or-v1-sup...cdef","org":"  Acme\u0007\n Labs  "}}"#,
        )
        .unwrap();
        let acct = extract_openrouter_account(&body, secret).unwrap();
        assert_eq!(acct.get("label").as_str(), Some("sk-or-v1-sup...cdef"));
        assert_eq!(acct.get("org").as_str(), Some("Acme Labs"));

        // Control chars and BiDi overrides stripped, long labels capped at 120 UTF-16 units.
        let noisy = format!(
            "{{\"data\":{{\"label\":\"Team\\u0000\\u061c\\u202e\\ufeff   {}\"}}}}",
            "A".repeat(200)
        );
        let acct = extract_openrouter_account(&js_json::parse(&noisy).unwrap(), secret).unwrap();
        let label = acct.get("label").as_str().unwrap();
        assert_eq!(label.encode_utf16().count(), 120);
        assert!(!label.contains('\0'));
        assert!(!label.contains('\u{061c}'));
        assert!(!label.contains('\u{202e}'));
        assert!(!label.contains('\u{feff}'));

        // Raw secret echoed in label is redacted completely.
        let leaked = js_json::parse(&format!(r#"{{"data":{{"label":"{secret}"}}}}"#)).unwrap();
        assert!(extract_openrouter_account(&leaked, secret).is_none());

        // Extended secret prefix (24+ chars) leaked in label is rejected.
        let prefix =
            js_json::parse(r#"{"data":{"label":"key sk-or-v1-supersecretvalu"}}"#).unwrap();
        assert!(extract_openrouter_account(&prefix, secret).is_none());

        // Unmasked sk-or- token is rejected even without matching secret_key.
        let raw_like =
            js_json::parse(r#"{"data":{"label":"sk-or-v1-abcdef0123456789abcdef0123456789"}}"#)
                .unwrap();
        assert!(extract_openrouter_account(&raw_like, "other").is_none());

        // Missing/empty/non-object fails open to None.
        assert!(extract_openrouter_account(&JValue::Null, secret).is_none());
        assert!(extract_openrouter_account(
            &js_json::parse(r#"{"data":{"label":"   "}}"#).unwrap(),
            secret
        )
        .is_none());

        // Raw secret in org drops org only while preserving valid label.
        let org_leak = js_json::parse(&format!(
            r#"{{"data":{{"label":"My OpenRouter","org":"{secret}"}}}}"#
        ))
        .unwrap();
        let acct = extract_openrouter_account(&org_leak, secret).unwrap();
        assert_eq!(acct.get("label").as_str(), Some("My OpenRouter"));
        assert!(matches!(acct.get("org"), JValue::Undefined));
    }

    #[test]
    fn save_openrouter_row_encrypts_at_rest_and_updates_existing_canonical_row() {
        let dir = tempfile::tempdir().unwrap();
        let user = "11111111-2222-4333-8444-555555555555";
        std::fs::create_dir_all(dir.path().join("users").join(user)).unwrap();
        let secret1 = "sk-or-v1-first-secret-value-0001";
        let secret2 = "sk-or-v1-second-secret-value-0002";

        // Missing secrets.key fails closed (503).
        assert_eq!(
            save_openrouter_row(dir.path(), user, secret1, None, false),
            Err((503, CREDENTIALS_UNAVAILABLE))
        );

        std::fs::write(dir.path().join("secrets.key"), [9u8; 32]).unwrap();
        let acct1 = JValue::obj([
            ("label", JValue::Str("Personal".into())),
            ("org", JValue::Str("Home".into())),
        ]);
        let id1 = save_openrouter_row(dir.path(), user, secret1, Some(acct1), true).unwrap();
        let raw_file =
            std::fs::read_to_string(dir.path().join("users").join(user).join("providers.json"))
                .unwrap();
        assert!(!raw_file.contains(secret1));
        assert!(raw_file.contains("enc:v1:"));
        let rows = provider_rows::read_user(&dir.path().join("users").join(user)).unwrap();
        assert_eq!(rows.len(), 1);
        let row = rows.first().unwrap();
        assert_eq!(row.get("id").as_str(), Some(id1.as_str()));
        assert_eq!(row.get("kind").as_str(), Some("openrouter"));
        assert_eq!(
            row.get("baseUrl").as_str(),
            Some("https://openrouter.ai/api/v1")
        );
        assert_eq!(row.get("account").get("label").as_str(), Some("Personal"));
        assert_eq!(row.get("account").get("org").as_str(), Some("Home"));

        // Second save updates existing canonical private OpenRouter row rather than duplicating.
        let id2 = save_openrouter_row(dir.path(), user, secret2, None, true).unwrap();
        assert_eq!(id2, id1);
        let raw_file2 =
            std::fs::read_to_string(dir.path().join("users").join(user).join("providers.json"))
                .unwrap();
        assert!(!raw_file2.contains(secret2));
        assert!(!raw_file2.contains(secret1));
        assert!(raw_file2.contains("enc:v1:"));
        let rows2 = provider_rows::read_user(&dir.path().join("users").join(user)).unwrap();
        assert_eq!(rows2.len(), 1);
        let row2 = rows2.first().unwrap();
        assert!(matches!(row2.get("account"), JValue::Undefined));
    }
}
