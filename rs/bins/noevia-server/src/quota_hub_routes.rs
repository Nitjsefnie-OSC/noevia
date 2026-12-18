//! `GET /api/admin/quota-hub`: what the QuotaLB hub says about each AI provider's remaining quota,
//! read-only and for administrators only.
//!
//! Off unless both `NOEVIA_QUOTA_HUB_URL` and `NOEVIA_QUOTA_HUB_TOKEN_FILE` are set (404). The hub
//! speaks plain HTTP over a private link, so its address must be a private or loopback IP, never a
//! name. The token is read from its file for each request and goes to the hub only: it is not kept,
//! logged or answered. The hub is asked at most once in 30 seconds, failures included, with no
//! retry. When it cannot be read the answer is `available: false`, never earlier numbers.
//!
//! The answer carries only the fields named here; anything else the hub sends is dropped, and a
//! `used_pct` it does not know stays `null` (unknown is not zero).

use crate::{identity, reply, App};
use axum::{
    body::Body,
    http::{header, HeaderValue, Method, Request, Response, StatusCode},
    response::IntoResponse,
};
use serde_json::{json, Map, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncReadExt;

pub const PATH: &str = "/api/admin/quota-hub";
pub const URL_ENV: &str = "NOEVIA_QUOTA_HUB_URL";
pub const TOKEN_FILE_ENV: &str = "NOEVIA_QUOTA_HUB_TOKEN_FILE";
const NOT_CONFIGURED: &str = "The quota hub is not configured";
const NOT_ADMIN: &str = "administrator required";
const EVERY: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(5);
const ANSWER_CAP: usize = 256 * 1024;
const TOKEN_CAP: u64 = 4096;
const TEXT_CAP: usize = 200;
const PROVIDERS: usize = 16;
const METERS: usize = 32;

/// The configured hub and its last answer.
pub struct Hub {
    url: String,
    token_file: PathBuf,
    client: crate::egress::Client,
    last: tokio::sync::Mutex<Option<(Instant, Value)>>,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub").field("url", &self.url).finish()
    }
}

/// `http://<private or loopback IP>:<port>`, with an optional trailing slash.
fn address(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let at: SocketAddr = rest.strip_suffix('/').unwrap_or(rest).parse().ok()?;
    let near = match at.ip() {
        std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        std::net::IpAddr::V6(ip) => ip.is_loopback(),
    };
    (near && at.port() != 0).then(|| format!("http://{at}/v1/quota"))
}

impl Hub {
    /// `None`: the feature is off. A half or unusable setting leaves it off with a note, because
    /// nothing else may depend on the hub.
    pub fn from_env(url: Option<String>, token_file: Option<String>) -> Option<Arc<Self>> {
        let set = |v: Option<String>| v.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let (url, token_file) = (set(url), set(token_file));
        if url.is_none() && token_file.is_none() {
            return None;
        }
        let usable = url
            .as_deref()
            .and_then(address)
            .zip(token_file.map(PathBuf::from).filter(|p| p.is_absolute()));
        let client = crate::egress::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(TIMEOUT)
            .build()
            .ok();
        let (Some((url, token_file)), Some(client)) = (usable, client) else {
            eprintln!(
                "quota hub: off ({URL_ENV} must be http://<private IP>:<port> and \
                 {TOKEN_FILE_ENV} an absolute path)"
            );
            return None;
        };
        Some(Arc::new(Self {
            url,
            token_file,
            client,
            last: tokio::sync::Mutex::new(None),
        }))
    }

    /// The `Authorization` value, from the token file's one line.
    async fn authorization(&self) -> Option<HeaderValue> {
        let file = tokio::fs::File::open(&self.token_file).await.ok()?;
        let mut line = String::new();
        file.take(TOKEN_CAP + 2)
            .read_to_string(&mut line)
            .await
            .ok()?;
        let token = line.trim_end_matches(['\n', '\r']);
        let plain = !token.is_empty()
            && token.len() as u64 <= TOKEN_CAP
            && token.bytes().all(|b| b.is_ascii_graphic());
        let mut value = plain
            .then(|| HeaderValue::from_str(&format!("Bearer {token}")))?
            .ok()?;
        value.set_sensitive(true);
        Some(value)
    }

    async fn ask(&self) -> Result<Value, &'static str> {
        let authorization = self.authorization().await.ok_or("token_unreadable")?;
        let mut response = self
            .client
            .get(&self.url)
            .header(header::AUTHORIZATION, authorization)
            .send()
            .await
            .map_err(|_| "unreachable")?;
        match response.status().as_u16() {
            200 => {}
            401 | 403 => return Err("refused"),
            _ => return Err("hub_error"),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "unreachable")? {
            if bytes.len().saturating_add(chunk.len()) > ANSWER_CAP {
                return Err("bad_answer");
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .filter(|v| v.get("ok") == Some(&Value::Bool(true)))
            .and_then(|v| view(&v))
            .ok_or("bad_answer")
    }

    /// The answer, at most 30 seconds old. One request to the hub at a time.
    pub async fn read(&self) -> Value {
        let mut last = self.last.lock().await;
        if let Some((at, value)) = last.as_ref() {
            if at.elapsed() < EVERY {
                return value.clone();
            }
        }
        let started = Instant::now();
        let answer = tokio::time::timeout(TIMEOUT, self.ask())
            .await
            .unwrap_or(Err("unreachable"));
        let checked = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let mut value = match answer {
            Ok(value) => value,
            Err(error) => json!({"available": false, "error": error}),
        };
        if let Some(map) = value.as_object_mut() {
            map.insert("checked_at".into(), json!(checked));
        }
        *last = Some((started, value.clone()));
        value
    }
}

/// What a kept field may hold; anything else becomes `null`.
#[derive(Clone, Copy)]
enum Kind {
    Text,
    Number,
    Flag,
}

fn scalar(value: Option<&Value>, kind: Kind) -> Value {
    let keep = match (kind, value) {
        (Kind::Text, Some(Value::String(s))) => s.len() <= TEXT_CAP,
        (Kind::Number, Some(Value::Number(_))) => true,
        (Kind::Flag, Some(Value::Bool(_))) => true,
        _ => false,
    };
    value.filter(|_| keep).cloned().unwrap_or(Value::Null)
}

/// The named fields of an object, or `null` when it is not one.
fn fields(value: Option<&Value>, names: &[(&str, Kind)]) -> Value {
    let Some(object) = value.and_then(Value::as_object) else {
        return Value::Null;
    };
    Value::Object(
        names
            .iter()
            .map(|(name, kind)| ((*name).to_owned(), scalar(object.get(*name), *kind)))
            .collect::<Map<_, _>>(),
    )
}

fn list(value: Option<&Value>, cap: usize, each: impl Fn(&Value) -> Value) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(cap)
        .map(each)
        .filter(|v| !v.is_null())
        .collect()
}

fn provider(value: &Value) -> Value {
    use Kind::{Flag, Number, Text};
    let mut out = fields(
        Some(value),
        &[
            ("provider", Text),
            ("state", Text),
            ("high_stakes_state", Text),
            ("reason", Text),
            ("alt", Text),
            ("used_pct", Number),
            ("wake_at", Text),
        ],
    );
    let Some(map) = out.as_object_mut() else {
        return Value::Null;
    };
    let pace = [
        ("used_pct", Number),
        ("target_pct", Number),
        ("until", Text),
        ("over", Flag),
    ];
    let launches = [
        ("last_5h", Number),
        ("last_24h", Number),
        ("running", Number),
        ("queued", Number),
    ];
    let breaker = [
        ("open_s", Number),
        ("consecutive_429", Number),
        ("open_until", Text),
        ("probe_in_flight", Flag),
    ];
    let meter = [
        ("window_minutes", Number),
        ("scope", Text),
        ("state", Text),
        ("reason", Text),
        ("used_pct", Number),
        ("resets_at", Text),
        ("age_s", Number),
    ];
    map.insert("pace".into(), fields(value.get("pace"), &pace));
    map.insert("launches".into(), fields(value.get("launches"), &launches));
    map.insert("breaker".into(), fields(value.get("breaker"), &breaker));
    let meters = list(value.get("meters"), METERS, |m| fields(Some(m), &meter));
    map.insert("meters".into(), Value::Array(meters));
    out
}

/// The hub's answer cut down to the contract's fields. Its internal ids (`pool`, the local slot's
/// target) are left out.
fn view(answer: &Value) -> Option<Value> {
    use Kind::{Flag, Number, Text};
    answer.get("providers")?.as_array()?;
    Some(json!({
        "available": true,
        "at": scalar(answer.get("at"), Text),
        "mode": scalar(answer.get("mode"), Text),
        "thresholds": fields(answer.get("thresholds"), &[("soft", Number), ("stop", Number)]),
        "local_slot": fields(answer.get("local_slot"), &[("idle", Flag)]),
        "providers": list(answer.get("providers"), PROVIDERS, provider),
    }))
}

pub async fn serve(app: &Arc<App>, req: Request<Body>, path: String) -> Response<Body> {
    let (parts, _) = req.into_parts();
    let creds = identity::creds_of(&parts);
    let layer = Arc::clone(&app.identity);
    let now = identity::now_ms();
    let id =
        match tokio::task::spawn_blocking(move || layer.gate_blocking(&creds, &path, now)).await {
            Ok(Ok(id)) => id,
            Ok(Err(rejection)) => return rejection.into_response(),
            Err(_) => return identity::Rejection::Unavailable.into_response(),
        };
    let error = |status, message| reply::error(status, message, true);
    if id.user.role != server_auth::Role::Admin {
        return error(StatusCode::FORBIDDEN, NOT_ADMIN);
    }
    let Some(hub) = app.config.quota_hub.clone() else {
        return error(StatusCode::NOT_FOUND, NOT_CONFIGURED);
    };
    if parts.method != Method::GET {
        return error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    }
    reply::json_text(StatusCode::OK, hub.read().await.to_string(), true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn only_a_private_address_by_number_turns_it_on() {
        assert_eq!(
            address("http://10.0.0.2:18795/").as_deref(),
            Some("http://10.0.0.2:18795/v1/quota")
        );
        assert!(address("http://127.0.0.1:9").is_some());
        for bad in [
            "https://10.0.0.2:18795",
            "http://hub.local:18795",
            "http://8.8.8.8:80",
            "http://169.254.169.254:80",
            "http://10.0.0.2",
            "http://10.0.0.2:0",
            "http://10.0.0.2:18795/v1",
            "http://user@10.0.0.2:18795",
        ] {
            assert_eq!(address(bad), None, "{bad}");
        }
        let url = || Some("http://10.0.0.2:1".to_owned());
        assert!(Hub::from_env(None, None).is_none());
        assert!(Hub::from_env(url(), None).is_none());
        assert!(Hub::from_env(url(), Some("relative".into())).is_none());
        assert!(Hub::from_env(url(), Some("/run/token".into())).is_some());
    }

    #[test]
    fn the_view_keeps_the_contract_and_unknown_stays_unknown() {
        let seen = view(&json!({"ok": true, "providers": [
            {"provider": "p", "pool": "internal", "state": "OK", "used_pct": null,
             "extra": 1, "reason": "x".repeat(500), "meters": [{"state": "UNKNOWN", "path": "/x"}]},
            "junk",
        ], "local_slot": {"target": "internal", "idle": true}}))
        .unwrap();
        let text = seen.to_string();
        assert!(!text.contains("internal") && !text.contains("/x"), "{text}");
        assert_eq!(seen["providers"].as_array().unwrap().len(), 1);
        let p = &seen["providers"][0];
        assert_eq!(p["used_pct"], Value::Null);
        assert_eq!(p["reason"], Value::Null);
        assert_eq!(p["meters"][0]["used_pct"], Value::Null);
        assert_eq!(p.get("extra"), None);
        assert_eq!(seen["local_slot"], json!({"idle": true}));
        assert!(view(&json!({"ok": true})).is_none());
    }
}
