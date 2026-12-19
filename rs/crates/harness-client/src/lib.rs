//! Thin client for the harness objective service (loopback HTTP/JSON). Two version numbers are in play: the URL
//! prefix `/v1` is the route namespace, and the contract major (`API_MAJOR`, currently 2) is what `health` is checked
//! against.
//!
//! noevia talks to the harness only over this interface: a separate process, so there is no compile-time
//! dependency on its repository. The request and response bodies are described by the contract copy in
//! `contracts/` (a hash test pins the copy). This crate never decides anything: it forwards calls, bounds what it
//! reads, and refuses what the contract refuses.
//!
//! - The switch `NOEVIA_HARNESS_V1` is **off by default**. Off, or when no service address is configured, the client
//!   is the synthetic default: it answers `health` and `drivers` with fixed synthetic documents, lists no objectives,
//!   and refuses every call that would change anything with [`ClientError::Disabled`]. Nothing is sent anywhere.
//! - On, the client talks to `NOEVIA_HARNESS_URL` (default `http://127.0.0.1:7421`). Only loopback http addresses are
//!   accepted, redirects are not followed, replies are capped, and the optional bearer token (`NOEVIA_HARNESS_TOKEN`)
//!   is sent on every request and never logged or echoed in an error.

use serde_json::{json, Value};
use std::time::Duration;

/// Major version of the objective-service contract this client speaks (not the `/v1` URL prefix).
pub const API_MAJOR: u64 = 2;
/// The switch that turns the client on.
pub const SWITCH_ENV: &str = "NOEVIA_HARNESS_V1";
/// Service address (loopback http only).
pub const URL_ENV: &str = "NOEVIA_HARNESS_URL";
/// Optional bearer token.
pub const TOKEN_ENV: &str = "NOEVIA_HARNESS_TOKEN";
/// Address used when the switch is on and no address is given.
pub const DEFAULT_URL: &str = "http://127.0.0.1:7421";
/// Largest reply the client reads.
pub const MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;
/// Per-request timeout (a `drive` call runs scheduler steps, so this is generous).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// The pinned copy of the contract files and their SHA-256 (checked by a test against `contracts/SHA256SUMS`).
pub const CONTRACT_FILES: &[(&str, &str, &str)] = &[
    (
        "common.schema.json",
        include_str!("../contracts/common.schema.json"),
        "e6135a25351090ecb9ee3b1882a5b9bfc5eb868b304b777d682e4a3661b041c6",
    ),
    (
        "objective-service.schema.json",
        include_str!("../contracts/objective-service.schema.json"),
        "692263ed0bf278eed4b30707ac0089bc528741d26c47053a437599e565f7f9b9",
    ),
];

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    /// The switch is off (or no service is configured): the synthetic default does not do this.
    Disabled,
    /// The configured address is not a loopback http address.
    NotLoopback,
    /// The configured address could not be parsed.
    BadUrl,
    /// An id contains characters the contract does not allow.
    BadId,
    /// The service could not be reached or answered something unreadable.
    Transport(String),
    /// The service answered with an error document.
    Status {
        /// HTTP status.
        status: u16,
        /// The contract's error code (`not_found`, `invalid_state`, ...).
        code: String,
        /// The service's message.
        message: String,
    },
    /// The service speaks another major version of the contract.
    BadVersion(u64),
    /// The reply was larger than [`MAX_REPLY_BYTES`].
    TooLarge,
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled => write!(f, "the harness is not enabled"),
            Self::NotLoopback => write!(f, "the harness address must be a loopback http address"),
            Self::BadUrl => write!(f, "the harness address is not a valid URL"),
            Self::BadId => write!(f, "id contains characters the contract does not allow"),
            Self::Transport(m) => write!(f, "harness unreachable: {m}"),
            Self::Status {
                status,
                code,
                message,
            } => write!(f, "harness answered {status} {code}: {message}"),
            Self::BadVersion(v) => {
                write!(f, "harness speaks contract major {v}, expected {API_MAJOR}")
            }
            Self::TooLarge => write!(f, "harness reply is too large"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Settings read from the environment.
#[derive(Clone, PartialEq, Eq)]
pub struct HarnessConfig {
    /// `NOEVIA_HARNESS_V1` is on.
    pub enabled: bool,
    /// Service address.
    pub url: String,
    /// Bearer token, if any.
    pub token: Option<String>,
}

impl std::fmt::Debug for HarnessConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HarnessConfig")
            .field("enabled", &self.enabled)
            .field("url", &self.url)
            .field("token", &self.token.as_ref().map(|_| "<set>"))
            .finish()
    }
}

impl Default for HarnessConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: DEFAULT_URL.to_string(),
            token: None,
        }
    }
}

impl HarnessConfig {
    /// Read the settings through `get` (the process environment in the server, a map in tests). Only `1`, `true`,
    /// `on` and `yes` turn the switch on.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let on = get(SWITCH_ENV)
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "on" | "yes"
                )
            })
            .unwrap_or(false);
        let url = get(URL_ENV)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_URL.to_string());
        let token = get(TOKEN_ENV)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        Self {
            enabled: on,
            url,
            token,
        }
    }

    /// The settings of the running process.
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }
}

enum Backend {
    Synthetic,
    Remote {
        http: reqwest::Client,
        base: url::Url,
        token: Option<String>,
    },
}

/// The client. Cheap to clone-free share behind an `Arc`.
pub struct HarnessClient {
    backend: Backend,
}

fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
}

fn loopback_base(raw: &str) -> Result<url::Url, ClientError> {
    let u = url::Url::parse(raw).map_err(|_| ClientError::BadUrl)?;
    if u.scheme() != "http" || u.username() != "" || u.password().is_some() {
        return Err(ClientError::NotLoopback);
    }
    let loopback = match u.host() {
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    };
    if !loopback {
        return Err(ClientError::NotLoopback);
    }
    Ok(u)
}

impl HarnessClient {
    /// The synthetic default: nothing is sent anywhere.
    pub fn synthetic() -> Self {
        Self {
            backend: Backend::Synthetic,
        }
    }

    /// Build the client for `cfg`: the synthetic default when the switch is off, otherwise a loopback client. A bad
    /// address is an error, so a typo never silently falls back to a different address.
    pub fn new(cfg: &HarnessConfig) -> Result<Self, ClientError> {
        if !cfg.enabled {
            return Ok(Self::synthetic());
        }
        let base = loopback_base(&cfg.url)?;
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .no_proxy()
            .build()
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        Ok(Self {
            backend: Backend::Remote {
                http,
                base,
                token: cfg.token.clone(),
            },
        })
    }

    /// Whether this client talks to a real service.
    pub fn is_remote(&self) -> bool {
        matches!(self.backend, Backend::Remote { .. })
    }

    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ClientError> {
        let Backend::Remote { http, base, token } = &self.backend else {
            return Err(ClientError::Disabled);
        };
        let url = base.join(path).map_err(|_| ClientError::BadUrl)?;
        let mut req = http.request(method, url);
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req
                .header("content-type", "application/json")
                .body(b.to_string());
        }
        let mut resp = req
            .send()
            .await
            .map_err(|e| ClientError::Transport(without_url(&e)))?;
        let status = resp.status().as_u16();
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| ClientError::Transport(without_url(&e)))?
        {
            if buf.len() + chunk.len() > MAX_REPLY_BYTES {
                return Err(ClientError::TooLarge);
            }
            buf.extend_from_slice(&chunk);
        }
        let doc: Value = serde_json::from_slice(&buf)
            .map_err(|_| ClientError::Transport("reply is not JSON".to_string()))?;
        if status == 200 {
            return Ok(doc);
        }
        let err = doc.get("error");
        let text = |k: &str| {
            err.and_then(|e| e.get(k))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Err(ClientError::Status {
            status,
            code: text("code"),
            message: text("message"),
        })
    }

    async fn get(&self, path: &str) -> Result<Value, ClientError> {
        self.send(reqwest::Method::GET, path, None).await
    }

    async fn post(&self, path: &str, body: Option<&Value>) -> Result<Value, ClientError> {
        self.send(reqwest::Method::POST, path, body).await
    }

    /// `GET /v1/health`, checking the contract's major version.
    pub async fn health(&self) -> Result<Value, ClientError> {
        if !self.is_remote() {
            return Ok(json!({
                "ok": true, "service": "synthetic",
                "api_version": { "major": API_MAJOR, "minor": 0 }
            }));
        }
        let doc = self.get("/v1/health").await?;
        let major = doc
            .get("api_version")
            .and_then(|v| v.get("major"))
            .and_then(Value::as_u64)
            .unwrap_or(u64::MAX);
        if major != API_MAJOR {
            return Err(ClientError::BadVersion(major));
        }
        Ok(doc)
    }

    /// `GET /v1/drivers`: the registry for a harness picker.
    pub async fn drivers(&self) -> Result<Value, ClientError> {
        if !self.is_remote() {
            return Ok(json!({ "drivers": [{
                "adapter_id": "synthetic-driver", "kind": "synthetic", "endpoint_ref": "endpoint-ref-synthetic",
                "caps": { "streaming": false, "approvals": false, "cancel": true, "resume": false,
                          "plugin_hooks": false, "max_depth": 0 },
                "enabled": false, "display_name": "Synthetic (harness off)", "tools": []
            }] }));
        }
        self.get("/v1/drivers").await
    }

    /// `POST /v1/drivers/{id}/enable` or `/disable`.
    pub async fn set_driver_enabled(&self, id: &str, enabled: bool) -> Result<Value, ClientError> {
        let id = checked(id)?;
        let action = if enabled { "enable" } else { "disable" };
        self.post(&format!("/v1/drivers/{id}/{action}"), None).await
    }

    /// `GET /v1/objectives`.
    pub async fn list_objectives(&self) -> Result<Value, ClientError> {
        if !self.is_remote() {
            return Ok(json!({ "objective_ids": [] }));
        }
        self.get("/v1/objectives").await
    }

    /// `POST /v1/objectives` with an `objective_spec` document.
    pub async fn start(&self, spec: &Value) -> Result<Value, ClientError> {
        self.post("/v1/objectives", Some(spec)).await
    }

    /// `GET /v1/objectives/{id}`.
    pub async fn observe(&self, id: &str) -> Result<Value, ClientError> {
        let id = checked(id)?;
        self.get(&format!("/v1/objectives/{id}")).await
    }

    /// `POST .../pause`.
    pub async fn pause(&self, id: &str, reason: &str) -> Result<Value, ClientError> {
        let id = checked(id)?;
        self.post(
            &format!("/v1/objectives/{id}/pause"),
            Some(&json!({ "reason": reason })),
        )
        .await
    }

    /// `POST .../resume`.
    pub async fn resume(&self, id: &str) -> Result<Value, ClientError> {
        let id = checked(id)?;
        self.post(&format!("/v1/objectives/{id}/resume"), None)
            .await
    }

    /// `POST .../cancel`.
    pub async fn cancel(&self, id: &str) -> Result<Value, ClientError> {
        let id = checked(id)?;
        self.post(&format!("/v1/objectives/{id}/cancel"), None)
            .await
    }

    /// `POST .../takeover`: hand the objective to another enabled driver.
    pub async fn takeover(
        &self,
        id: &str,
        to_driver: &str,
        reason: &str,
    ) -> Result<Value, ClientError> {
        let id = checked(id)?;
        self.post(
            &format!("/v1/objectives/{id}/takeover"),
            Some(&json!({ "to_driver": to_driver, "reason": reason })),
        )
        .await
    }

    /// `POST .../drive`: run up to `max_ticks` scheduler steps as `driver`.
    pub async fn drive(
        &self,
        id: &str,
        driver: &str,
        max_ticks: u32,
    ) -> Result<Value, ClientError> {
        let id = checked(id)?;
        self.post(
            &format!("/v1/objectives/{id}/drive"),
            Some(&json!({ "driver": driver, "max_ticks": max_ticks })),
        )
        .await
    }

    /// `POST .../approvals/{prompt}/decide`: the authenticated owner answers a pending approval. `allow` is
    /// `allow_once`; anything else is `deny`.
    pub async fn decide_approval(
        &self,
        id: &str,
        prompt_id: &str,
        allow: bool,
        grant_ref: &str,
    ) -> Result<Value, ClientError> {
        let (id, prompt) = (checked(id)?, checked(prompt_id)?);
        let decision = if allow { "allow_once" } else { "deny" };
        self.post(
            &format!("/v1/objectives/{id}/approvals/{prompt}/decide"),
            Some(&json!({ "decision": decision, "grant_ref": grant_ref })),
        )
        .await
    }
}

fn checked(segment: &str) -> Result<&str, ClientError> {
    if valid_segment(segment) {
        Ok(segment)
    } else {
        Err(ClientError::BadId)
    }
}

/// A transport error's text without the request URL (which could carry an address the operator did not intend to show).
fn without_url(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out".to_string()
    } else if e.is_connect() {
        "connection failed".to_string()
    } else {
        "request failed".to_string()
    }
}
