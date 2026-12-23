//! `GET /api/ai/machines` (plan 2026-12-02 §7.4, behind `aiProviders`): the machines' names for any
//! signed-in account, `{machines: [{id, name, roles: ["web" | "engine"]}]}`, so a member's AI pane
//! can say where a provider runs. `/api/models/machines` stays administrators-only.
//!
//! Names only, never addresses: each machine is built field by field from the registry
//! (`inference:machines`) and the deployment's host identity, and a name that reads as an address
//! is replaced by a neutral one (`Web server`, `Engine`, `Machine`). A name reads as an address when
//! it holds a `.` (any dotted name: an IPv4 address, short or trailing-dot forms such as `10.69.133`
//! or `10.0.0.1.`, and every FQDN, internal ones like `apphost.lan` included), a `:` (IPv6,
//! `host:port`, a URL), a `%` (a zone-scoped IPv6 such as `fe80::1%eth0`), a `/`, `@`, `[` or `]`,
//! or when it is made of digits only (`167772161`) or is a `0x` number.
//!
//! The ids: `web`, `engine` (the standalone engine host) and the added machines' ids, the ones the
//! provider rows' `machineId` uses. An id that could read as an address (anything but 1-64 ASCII
//! letters, digits, `_` and `-` with at least one letter, and no `0x` prefix) is listed as an opaque
//! `m-<12 hex>`, the first six bytes of an HMAC-SHA-256 under a key made from the deployment's
//! `secrets.key` ([`IdKey`]): stable across requests and restarts, new when that key is. The server
//! makes ids as `m_<random>`, so only a hand-edited or legacy registry ever gets one.
//! `GET /api/providers` shows a row's `machineId` through the same mapping, and the provider create
//! and edit routes accept either form and store the registry's own id. `/api/models/machines`
//! (administrators) keeps the registry's ids.
//!
//! The session gate comes first (401, and the CSRF refusal where it applies), then `aiProviders`
//! off is `404 not found`, so a signed-out caller cannot tell the flag's state; any method but GET:
//! 405.

use crate::inference_machines::{self as registry, HostIdentity};
use crate::mcp_directory_routes::hmac_sha256;
use crate::{identity, reply, App};
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use axum::response::IntoResponse;
use serde_json::{json, Value};
use std::sync::Arc;

pub const PATH: &str = "/api/ai/machines";

fn answer(status: u16, body: &Value) -> Response<Body> {
    reply::json(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        body,
        true,
    )
}

/// A display name that is not an address, or none.
pub(crate) fn plain_name(raw: &str) -> Option<String> {
    let name = registry::sanitize_hostname(raw)?;
    let addressy = name
        .chars()
        .any(|c| matches!(c, '.' | ':' | '%' | '/' | '@' | '[' | ']'))
        || name.bytes().all(|b| b.is_ascii_digit())
        || hex_number(&name);
    (!addressy).then_some(name)
}

/// `0x…` with hex digits only: a number an address parser would take as an IPv4 address.
fn hex_number(s: &str) -> bool {
    s.strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Whether a machine id is safe to show as it is (see the module notes).
fn plain_id(raw: &str) -> bool {
    (1..=64).contains(&raw.len())
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && raw.bytes().any(|b| b.is_ascii_alphabetic())
        && !hex_number(raw)
}

/// The key of the opaque ids. Made from the deployment's secrets key; where that cannot be read, a
/// random one of this process, so an id is never made without a key.
pub(crate) struct IdKey([u8; 32]);

impl IdKey {
    pub(crate) fn of(keys: Option<&server_auth::secrets::SecretKeys>) -> Self {
        static OWN: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
        IdKey(match keys {
            Some(keys) => {
                keys.derive_with(|k| hmac_sha256(k, b"noevia ai-machine-id v1"))
                    .0
            }
            None => *OWN.get_or_init(|| {
                use rand_core::RngCore as _;
                let mut key = [0u8; 32];
                rand_core::OsRng.fill_bytes(&mut key);
                key
            }),
        })
    }
}

/// The id members see for a machine: the id itself, or an opaque stable `m-<12 hex>` when the id
/// could read as an address.
pub(crate) fn public_machine_id(raw: &str, key: &IdKey) -> String {
    if plain_id(raw) {
        return raw.to_owned();
    }
    let digest = hmac_sha256(&key.0, raw.as_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("m-{hex}")
}

/// The member view of the machines, from the registry state and the host identity.
pub(crate) fn machines_view(state: &Value, id: &HostIdentity, key: &IdKey) -> Value {
    let web_name = state
        .get("webName")
        .and_then(Value::as_str)
        .and_then(plain_name)
        .or_else(|| plain_name(&id.web_name))
        .unwrap_or_else(|| "Web server".to_owned());
    let mut machines = vec![json!({"id": "web", "name": web_name, "roles": ["web"]})];
    if id.merged_added_machine_id(state).is_none() {
        let name = id
            .engine_name_env
            .as_deref()
            .and_then(plain_name)
            .unwrap_or_else(|| "Engine".to_owned());
        machines.push(json!({"id": "engine", "name": name, "roles": ["engine"]}));
    }
    for m in state["machines"].as_array().into_iter().flatten() {
        let Some(mid) = m["id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let name = m["name"]
            .as_str()
            .and_then(plain_name)
            .unwrap_or_else(|| "Machine".to_owned());
        machines
            .push(json!({"id": public_machine_id(mid, key), "name": name, "roles": ["engine"]}));
    }
    json!({ "machines": machines })
}

pub async fn serve(app: &Arc<App>, req: Request<Body>) -> Response<Body> {
    let method = req.method().clone();
    let (parts, _body) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, PATH, now)).await {
        Ok(Ok(_)) => {}
        Ok(Err(rejection)) => return rejection.into_response(),
        Err(_) => return identity::Rejection::Unavailable.into_response(),
    }
    // After the session gate, so a signed-out caller cannot probe the flag (401 either way).
    if !app.config.ai_providers {
        return answer(404, &json!({"error": "not found"}));
    }
    if method != Method::GET && method != Method::HEAD {
        let mut res = answer(405, &json!({"error": "Method not allowed"}));
        res.headers_mut().insert(
            axum::http::header::ALLOW,
            axum::http::HeaderValue::from_static("GET"),
        );
        return res;
    }
    let app_clone = Arc::clone(app);
    let body = tokio::task::spawn_blocking(move || {
        let state = crate::provider_routes::read_machines_state(&app_clone);
        let env = |k: &str| {
            app_clone
                .config
                .host_identity_env
                .get(k)
                .or_else(|| std::env::var(k).ok())
        };
        let id = HostIdentity::from_env(&env, None, std::collections::HashMap::new());
        let keys = app_clone
            .config
            .data_dir
            .as_deref()
            .and_then(crate::provider_deployment::load_keys);
        machines_view(&state, &id, &IdKey::of(keys.as_ref()))
    })
    .await;
    match body {
        Ok(b) => answer(200, &b),
        Err(_) => answer(500, &json!({"error": "Internal error"})),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const KEY: IdKey = IdKey([7; 32]);

    #[test]
    fn a_name_that_reads_as_an_address_is_not_a_name() {
        for name in ["MODELHOST", "apphost", "Big box (spare)", "gpu-node_2"] {
            assert_eq!(plain_name(name).as_deref(), Some(name));
        }
        for addr in [
            "10.250.0.133",
            "10.250.0.133:18000",
            "http://10.0.0.1",
            "fe80::1",
            "[::1]:80",
            "engine.lan:8080",
            // Review round 2 (noevia-rs#958): FQDNs, short, numeric and trailing-dot IPv4, and
            // zone-scoped IPv6.
            "apphost.lan",
            "box.local",
            "nas.home",
            "svc.internal",
            "example.com",
            "10.69.133",
            "167772161",
            "0x0a000001",
            "10.0.0.1.",
            "fe80::1%eth0",
            "box%25",
            "::",
            "user@host",
        ] {
            assert_eq!(plain_name(addr), None, "{addr}");
        }
    }

    #[test]
    fn an_id_that_could_read_as_an_address_is_listed_opaque_and_stable() {
        for id in ["web", "engine", "m_0123456789ab", "modelhost", "box-2"] {
            assert_eq!(public_machine_id(id, &KEY), id);
        }
        for id in [
            "10.0.0.9",
            "167772161",
            "0x0a000001",
            "fe80::1%eth0",
            "apphost.lan",
            "10.0.0.1.",
            "",
        ] {
            let public = public_machine_id(id, &KEY);
            assert!(public.starts_with("m-") && public.len() == 14, "{public}");
            assert_eq!(public, public_machine_id(id, &KEY), "stable");
            assert!(!public.contains(id) || id.is_empty(), "{public}");
        }
        assert_ne!(
            public_machine_id("10.0.0.9", &KEY),
            public_machine_id("10.0.0.8", &KEY)
        );
    }

    #[test]
    fn an_opaque_id_depends_on_the_deployments_key() {
        let id = "10.0.0.9";
        let shown = public_machine_id(id, &KEY);
        assert_ne!(shown, public_machine_id(id, &IdKey([8; 32])));
        // Not the bare digest, and without a secrets key still one key for the whole process.
        use sha2::{Digest, Sha256};
        let bare = Sha256::digest(id.as_bytes());
        let bare: String = bare.iter().take(6).map(|b| format!("{b:02x}")).collect();
        let own = public_machine_id(id, &IdKey::of(None));
        assert_eq!(own, public_machine_id(id, &IdKey::of(None)));
        for made in [&shown, &own] {
            assert_ne!(*made, format!("m-{bare}"));
        }
    }

    #[test]
    fn the_view_holds_ids_names_and_roles_only() {
        let state = json!({"machines": [
            {"id": "modelhost", "name": "MODELHOST", "address": "http://10.250.0.133:18000"},
            {"id": "box", "name": "10.0.0.9", "address": "http://10.0.0.9"},
            {"id": "10.0.0.7", "name": "fe80::1%eth0", "address": "http://10.0.0.7"},
            {"id": "167772161", "name": "apphost.lan", "address": "http://10.0.0.1"}
        ]});
        let id = HostIdentity {
            web_name: "apphost".into(),
            engine_address_env: Some("http://10.250.0.133:18000".into()),
            ..HostIdentity::default()
        };
        let v = machines_view(&state, &id, &KEY);
        let text = v.to_string();
        for leak in [
            "10.250.0.133",
            "10.0.0.9",
            "10.0.0.7",
            "167772161",
            "fe80",
            "eth0",
            ".lan",
        ] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
        assert_eq!(
            v,
            json!({"machines": [
                {"id": "web", "name": "apphost", "roles": ["web"]},
                {"id": "modelhost", "name": "MODELHOST", "roles": ["engine"]},
                {"id": "box", "name": "Machine", "roles": ["engine"]},
                {"id": public_machine_id("10.0.0.7", &KEY), "name": "Machine", "roles": ["engine"]},
                {"id": public_machine_id("167772161", &KEY), "name": "Machine", "roles": ["engine"]}
            ]})
        );
    }
}
