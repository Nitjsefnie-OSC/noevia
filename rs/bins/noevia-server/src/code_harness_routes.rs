//! `GET /api/code/harnesses` (plan 2026-12-03-9slot-autorouter §3.1): the coding harnesses this
//! server knows, which one it runs, and whether the signed-in account has signed in to a harness
//! that signs in with the CLI's own login.
//!
//! - The list is the compiled-in registry (`code_harness_config::REGISTRY`). Labels, the ways to
//!   sign in and `localEndpoint` come from it; nothing a person or a task wrote is in the answer.
//! - `available`: the harness this deployment runs (`CODE_HARNESS_NAME`, default `opencode`) is
//!   available, with the version `CODE_HARNESS_VERSION` names. A harness whose permissions cannot
//!   be pinned (codex) is `cannot_pin`, whichever is configured. A pinnable harness this
//!   deployment does not run is `not_installed`.
//! - `signedIn` is the account's own and comes only from the CLI runner's status for that CLI (the
//!   CLI's own status command inside the account's private home, relayed over the runner's socket).
//!   No file is read or looked at here. A harness that signs in with a key or none is `false`; so
//!   is any harness while the sign-in flag is off, no runner is configured, or the runner is down
//!   or slow. It is the account's own and for a browser session only (as `/api/cli-providers` is): a
//!   device token reads every row with `signedIn: false`. A CLI the account switched off (its per-CLI
//!   switch) is `false` too: the login stays, but it is not offered as ready.
//! - Order of checks: the session gate (401), then `codeHarness` off is 404, then a method other
//!   than GET or HEAD is 405 (the other methods are pinned to this front in `routes.toml`, so none of
//!   them falls through to the legacy server). Every signed-in account may read it (a member reads a project's Code
//!   tab; an administrator starts tasks, which is the project route's own check). A member sees
//!   the same rows an administrator does: they carry no path, token, email or setting.
//! - The answer is never cached by a shared cache and carries the account's own `signedIn`.

use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use cli_runner_proto::Cli;
use code_harness_config::{Entry, REGISTRY};
use serde_json::{json, Value};
use std::sync::Arc;

pub const PATH: &str = "/api/code/harnesses";

/// Why a pinnable harness this deployment does not run is not available.
const NOT_INSTALLED: &str = "not_installed";
/// Why a harness whose permissions cannot be pinned is not available.
const CANNOT_PIN: &str = "cannot_pin";

/// The harness a deployment runs: its id and pinned version.
pub(crate) fn installed(app: &App) -> (String, String) {
    let s = &app.config.code;
    let list = code_harness::service::default_harnesses(
        s.harness_name.as_deref(),
        s.harness_version.as_deref(),
    );
    list.into_iter()
        .next()
        .map(|h| (h.id, h.version.unwrap_or_default()))
        .unwrap_or_default()
}

/// Why this deployment cannot run the harness (`None`: it runs it). `running` is the id of the one it runs.
fn unavailable(e: &Entry, running: &str) -> Option<&'static str> {
    if !e.pinnable {
        Some(CANNOT_PIN)
    } else if e.id == running {
        None
    } else {
        Some(NOT_INSTALLED)
    }
}

/// Why Code cannot run the harness that signs in with `cli`'s own login (`None`: it can). A CLI no harness signs in
/// with, and every one while Code itself is off, is not installed for Code.
pub(crate) fn unavailable_with(app: &App, cli: Cli) -> Option<&'static str> {
    if !crate::code_routes::feature(app, server_features::Feature::CodeHarness) {
        return Some(NOT_INSTALLED);
    }
    REGISTRY
        .iter()
        .find(|e| e.cli.and_then(Cli::parse) == Some(cli))
        .map_or(Some(NOT_INSTALLED), |e| unavailable(e, &installed(app).0))
}

/// One registry row as the route answers it.
fn row(e: &Entry, running: &(String, String), signed_in: &[Cli]) -> Value {
    let is_running = e.id == running.0;
    let reason = unavailable(e, &running.0);
    let available = reason.is_none();
    let signed = e
        .cli
        .and_then(Cli::parse)
        .is_some_and(|cli| signed_in.contains(&cli));
    json!({
        "id": e.id,
        "label": e.label,
        "available": available,
        "reason": reason,
        "authModes": e.auth_modes,
        "signedIn": signed,
        "localEndpoint": e.local_endpoint,
        "version": if is_running { running.1.as_str() } else { "" },
    })
}

/// The whole answer: every registry row, for an account signed in to `signed_in`.
pub(crate) fn view(running: &(String, String), signed_in: &[Cli]) -> Value {
    let rows: Vec<Value> = REGISTRY
        .iter()
        .map(|e| row(e, running, signed_in))
        .collect();
    json!({ "harnesses": rows })
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let id =
        match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &path, now)).await {
            Ok(Ok(id)) => id,
            Ok(Err(rejection)) => return rejection.into_response(),
            Err(_) => return identity::Rejection::Unavailable.into_response(),
        };
    if !crate::code_routes::feature(app, server_features::Feature::CodeHarness) {
        return reply::error(StatusCode::NOT_FOUND, "Not found", true);
    }
    if parts.method != Method::GET && parts.method != Method::HEAD {
        return reply::error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed", true);
    }
    // Like `/api/cli-providers`, the sign-in state is for a person at a browser: a device token (or the
    // legacy shared token) reads the list with `signedIn: false` on every row, and the runner is not asked.
    let signed_in = if crate::provider_routes::is_browser(&id.credential) {
        crate::cli_provider_routes::signed_in_clis(app, &id.user.id).await
    } else {
        Vec::new()
    };
    let mut res = reply::json(StatusCode::OK, &view(&installed(app), &signed_in), true);
    // Per account: no shared cache may keep one person's sign-in state for another.
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    res
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn by_id(v: &Value, id: &str) -> Value {
        v["harnesses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["id"] == id)
            .unwrap()
            .clone()
    }

    #[test]
    fn the_harness_a_deployment_runs_is_the_only_pinnable_one_available() {
        let v = view(&("opencode".into(), "1.2.3".into()), &[]);
        let rows = v["harnesses"].as_array().unwrap();
        assert_eq!(rows.len(), REGISTRY.len());
        let o = by_id(&v, "opencode");
        assert_eq!(o["available"], true);
        assert_eq!(o["reason"], Value::Null);
        assert_eq!(o["version"], "1.2.3");
        let q = by_id(&v, "qwen-code");
        assert_eq!(q["available"], false);
        assert_eq!(q["reason"], "not_installed");
        assert_eq!(q["version"], "");
        let c = by_id(&v, "codex");
        assert_eq!(
            (c["available"].clone(), c["reason"].clone()),
            (false.into(), "cannot_pin".into())
        );
    }

    #[test]
    fn codex_is_cannot_pin_even_when_it_is_the_configured_harness() {
        let v = view(&("codex".into(), "9".into()), &[Cli::Codex]);
        let c = by_id(&v, "codex");
        assert_eq!(c["available"], false);
        assert_eq!(c["reason"], "cannot_pin");
        // Signed in is the account's own state, whatever the pin says.
        assert_eq!(c["signedIn"], true);
    }

    #[test]
    fn signed_in_is_only_for_the_harness_whose_cli_the_account_signed_in_to() {
        let v = view(&("claude-code".into(), String::new()), &[Cli::Claude]);
        assert_eq!(by_id(&v, "claude-code")["signedIn"], true);
        for other in ["opencode", "qwen-code", "pi", "deepseek", "codex"] {
            assert_eq!(by_id(&v, other)["signedIn"], false, "{other}");
        }
        // A CLI that is not a harness's own (agy, freebuff) is nobody's sign-in here.
        let v = view(
            &("opencode".into(), String::new()),
            &[Cli::Agy, Cli::Freebuff],
        );
        assert!(v["harnesses"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["signedIn"] == false));
    }

    #[test]
    fn a_row_has_exactly_the_contract_s_fields_and_nothing_private() {
        let v = view(&("opencode".into(), "1".into()), &[]);
        for h in v["harnesses"].as_array().unwrap() {
            let mut keys: Vec<&str> = h.as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                [
                    "authModes",
                    "available",
                    "id",
                    "label",
                    "localEndpoint",
                    "reason",
                    "signedIn",
                    "version"
                ]
            );
        }
        let text = v.to_string().to_lowercase();
        for secret in ["token", "path", "email", "/home", "key\":"] {
            assert!(!text.contains(secret), "{secret}");
        }
    }
}
