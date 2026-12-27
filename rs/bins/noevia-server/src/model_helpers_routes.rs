//! `GET /api/models/helpers` (admin only): helper models outside `llama-server`
//! (voice, music, image generation, auto-router, etc.), read from `models.helpers.json` beside
//! `models.ini` and enriched with real bounded reachability checks.
//!
//! Contract:
//! - Non-admin -> `403`.
//! - Manifest absent (or `LLAMACPP_PRESET_PATH` not configured) -> `404` ("can't say").
//! - Manifest symlink, FIFO, oversized, unreadable, or invalid -> `503` (fail-closed).
//! - Valid manifest with `helpers: []` -> `200 {"helpers":[]}` ("there is none").
//! - `state` (`ready` | `waiting` | `missing` | `off`) is emitted ONLY from a real look (or
//!   explicit `probe.mode = "off"`); when no probe is configured or an observed timestamp is
//!   stale, `state` is omitted.
//! - Internal probe fields (`probe.url`, `probe.path`) are never returned in the HTTP response.

use axum::http::StatusCode;
use futures_util::stream::{self, StreamExt};
use serde_json::{json, Map, Value};
use std::io::Read;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PATH: &str = "/api/models/helpers";
pub const MANIFEST_FILE: &str = "models.helpers.json";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_HELPERS: usize = 64;
const MAX_USED_BY: usize = 32;
const MAX_NAME_CHARS: usize = 128;
const MAX_WHERE_CHARS: usize = 64;
const MAX_USED_BY_CHARS: usize = 32;
const MAX_CONCURRENT_PROBES: usize = 8;
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_OBSERVED_AGE_MS: u64 = 300_000;
const MAX_OBSERVED_FUTURE_MS: u64 = 30_000;

pub const ALLOWED_ROLES: [&str; 10] = [
    "voiceIn",
    "voiceOut",
    "notices",
    "music",
    "makesMusic",
    "draws",
    "video",
    "space",
    "router",
    "screen",
];

const ALLOWED_STATES: [&str; 4] = ["ready", "waiting", "missing", "off"];
const FORBIDDEN_PATH_SEGMENTS: [&str; 3] = ["usage-novie", "novie-state", "diary"];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Probe {
    Off,
    Http {
        url: String,
        on_demand: bool,
    },
    OnDemand {
        url: Option<String>,
        path: Option<PathBuf>,
    },
    Observed {
        state: &'static str,
        observed_at_unix_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HelperSpec {
    name: String,
    roles: Vec<String>,
    where_text: Option<String>,
    size_bytes: Option<u64>,
    used_by: Option<Vec<String>>,
    probe: Option<Probe>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManifestError {
    Absent,
    Invalid,
}

fn manifest_path_for(app: &crate::App) -> Option<PathBuf> {
    let ini = app
        .config
        .maint
        .ini
        .as_ref()
        .map(|i| i.file().to_path_buf())
        .or_else(|| {
            app.config
                .maint
                .sizing
                .presets_path()
                .map(Path::to_path_buf)
        })?;
    ini.parent().map(|dir| dir.join(MANIFEST_FILE))
}

fn allowed_probe_roots(app: &crate::App, manifest_path: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = manifest_path.parent() {
        roots.push(dir.to_path_buf());
    }
    if let Some(ae) = app.config.autoengine.as_ref() {
        if let Some(mr) = ae.models_root() {
            roots.push(mr.to_path_buf());
        }
    }
    roots
}

/// Returns `true` only for strictly local/private IPs (loopback, RFC1918, IPv6 ULA).
/// Explicitly unmaps IPv4-mapped IPv6 (`::ffff:x.x.x.x`) and rejects unspecified (`0.0.0.0`,
/// `::`), multicast, IPv4/IPv6 link-local, CGNAT, and public IPs.
pub fn is_strictly_local_ip(ip: IpAddr) -> bool {
    let unmapped = match ip {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
    };
    if unmapped.is_unspecified() || unmapped.is_multicast() {
        return false;
    }
    crate::provider_deployment::ip_is_local(unmapped)
}

/// Validates a probe URL strictly to local/internal HTTP endpoints (never external URLs,
/// credentials, fragments, or non-local IPs). Runtime DNS resolution additionally enforces
/// local-only IPs via `crate::egress::Client::this_network()`.
pub fn is_allowed_probe_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(trimmed) else {
        return false;
    };
    if url.scheme() != "http" {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return false;
    }
    match url.host() {
        Some(url::Host::Ipv4(v4)) => is_strictly_local_ip(IpAddr::V4(v4)),
        Some(url::Host::Ipv6(v6)) => is_strictly_local_ip(IpAddr::V6(v6)),
        Some(url::Host::Domain(host)) => {
            if host.eq_ignore_ascii_case("localhost") {
                return true;
            }
            // Single-label internal container hostname; runtime DNS still enforces local-only IPs.
            !host.is_empty()
                && host.len() <= 63
                && !host.contains('.')
                && !host.starts_with('-')
                && !host.ends_with('-')
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        }
        None => false,
    }
}

/// Shared local-network-only client routed strictly through `egress::Client::this_network()`
/// (no redirects, no proxy, runtime DNS checks every resolved IP against `on_this_network`).
fn shared_probe_client() -> Option<&'static crate::egress::Client> {
    static CLIENT: OnceLock<Option<crate::egress::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| crate::egress::Client::this_network().ok())
        .as_ref()
}

fn is_safe_check_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.len() > 512 || raw.chars().any(char::is_control) {
        return None;
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return None;
    }
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            Component::RootDir => {}
            Component::Normal(seg) => {
                has_normal = true;
                let lower = seg.to_string_lossy().to_ascii_lowercase();
                if FORBIDDEN_PATH_SEGMENTS.contains(&lower.as_str()) {
                    return None;
                }
            }
            Component::CurDir | Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    has_normal.then(|| path.to_path_buf())
}

fn check_confined_path_exists(path: &Path, allowed_roots: &[PathBuf]) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !(meta.is_file() || meta.is_dir()) {
        return false;
    }
    let Ok(canon_target) = std::fs::canonicalize(path) else {
        return false;
    };
    // Reject any forbidden segment even after canonicalizing intermediate components.
    for comp in canon_target.components() {
        if let Component::Normal(seg) = comp {
            let lower = seg.to_string_lossy().to_ascii_lowercase();
            if FORBIDDEN_PATH_SEGMENTS.contains(&lower.as_str()) {
                return false;
            }
        }
    }
    allowed_roots.iter().any(|root| {
        std::fs::canonicalize(root).is_ok_and(|canon_root| {
            canon_target != canon_root && canon_target.starts_with(&canon_root)
        })
    })
}

fn non_empty_bounded(v: &Value, max_chars: usize) -> Option<String> {
    let s = v.as_str()?.trim();
    if s.is_empty() || s.chars().count() > max_chars || s.chars().any(char::is_control) {
        return None;
    }
    Some(s.to_owned())
}

fn reject_unknown_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), ManifestError> {
    if obj.keys().all(|k| allowed.contains(&k.as_str())) {
        Ok(())
    } else {
        Err(ManifestError::Invalid)
    }
}

fn parse_probe(v: &Value) -> Result<Probe, ManifestError> {
    let obj = v.as_object().ok_or(ManifestError::Invalid)?;
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .ok_or(ManifestError::Invalid)?;
    match mode {
        "off" => {
            reject_unknown_keys(obj, &["mode"])?;
            Ok(Probe::Off)
        }
        "http" => {
            reject_unknown_keys(obj, &["mode", "url", "onDemand"])?;
            let url = obj
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| is_allowed_probe_url(u))
                .ok_or(ManifestError::Invalid)?
                .to_owned();
            let on_demand = match obj.get("onDemand") {
                None => false,
                Some(b) => b.as_bool().ok_or(ManifestError::Invalid)?,
            };
            Ok(Probe::Http { url, on_demand })
        }
        "on_demand" => {
            reject_unknown_keys(obj, &["mode", "url", "path"])?;
            let url = match obj.get("url") {
                None | Some(Value::Null) => None,
                Some(u) => {
                    let s = u
                        .as_str()
                        .map(str::trim)
                        .filter(|s| is_allowed_probe_url(s))
                        .ok_or(ManifestError::Invalid)?;
                    Some(s.to_owned())
                }
            };
            let path = match obj.get("path") {
                None | Some(Value::Null) => None,
                Some(p) => {
                    let s = p.as_str().ok_or(ManifestError::Invalid)?;
                    Some(is_safe_check_path(s).ok_or(ManifestError::Invalid)?)
                }
            };
            if url.is_none() && path.is_none() {
                return Err(ManifestError::Invalid);
            }
            Ok(Probe::OnDemand { url, path })
        }
        "observed" => {
            reject_unknown_keys(obj, &["mode", "state", "observedAtUnixMs"])?;
            let raw_state = obj
                .get("state")
                .and_then(Value::as_str)
                .ok_or(ManifestError::Invalid)?;
            let state = ALLOWED_STATES
                .iter()
                .copied()
                .find(|&allowed| allowed == raw_state)
                .ok_or(ManifestError::Invalid)?;
            let observed_at_unix_ms = obj
                .get("observedAtUnixMs")
                .and_then(Value::as_u64)
                .filter(|&ts| ts > 0)
                .ok_or(ManifestError::Invalid)?;
            Ok(Probe::Observed {
                state,
                observed_at_unix_ms,
            })
        }
        _ => Err(ManifestError::Invalid),
    }
}

fn parse_manifest(bytes: &[u8]) -> Result<Vec<HelperSpec>, ManifestError> {
    let root: Value = serde_json::from_slice(bytes).map_err(|_| ManifestError::Invalid)?;
    let obj = root.as_object().ok_or(ManifestError::Invalid)?;
    reject_unknown_keys(obj, &["helpers"])?;
    let arr = obj
        .get("helpers")
        .and_then(Value::as_array)
        .ok_or(ManifestError::Invalid)?;
    if arr.len() > MAX_HELPERS {
        return Err(ManifestError::Invalid);
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let map = item.as_object().ok_or(ManifestError::Invalid)?;
        reject_unknown_keys(
            map,
            &["name", "roles", "where", "sizeBytes", "usedBy", "probe"],
        )?;
        let name = map
            .get("name")
            .and_then(|v| non_empty_bounded(v, MAX_NAME_CHARS))
            .ok_or(ManifestError::Invalid)?;
        let roles_arr = map
            .get("roles")
            .and_then(Value::as_array)
            .ok_or(ManifestError::Invalid)?;
        if roles_arr.is_empty() || roles_arr.len() > ALLOWED_ROLES.len() {
            return Err(ManifestError::Invalid);
        }
        let mut roles = Vec::with_capacity(roles_arr.len());
        for rv in roles_arr {
            let role = rv.as_str().ok_or(ManifestError::Invalid)?;
            if !ALLOWED_ROLES.contains(&role) {
                return Err(ManifestError::Invalid);
            }
            if !roles.iter().any(|existing: &String| existing == role) {
                roles.push(role.to_owned());
            }
        }
        let where_text = match map.get("where") {
            None | Some(Value::Null) => None,
            Some(v) => Some(non_empty_bounded(v, MAX_WHERE_CHARS).ok_or(ManifestError::Invalid)?),
        };
        let size_bytes = match map.get("sizeBytes") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.as_u64().ok_or(ManifestError::Invalid)?),
        };
        let used_by = match map.get("usedBy") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let items = v.as_array().ok_or(ManifestError::Invalid)?;
                if items.len() > MAX_USED_BY {
                    return Err(ManifestError::Invalid);
                }
                let mut list = Vec::with_capacity(items.len());
                for u in items {
                    let s =
                        non_empty_bounded(u, MAX_USED_BY_CHARS).ok_or(ManifestError::Invalid)?;
                    if !list.iter().any(|e: &String| e == &s) {
                        list.push(s);
                    }
                }
                Some(list)
            }
        };
        let probe = match map.get("probe") {
            None | Some(Value::Null) => None,
            Some(v) => Some(parse_probe(v)?),
        };
        out.push(HelperSpec {
            name,
            roles,
            where_text,
            size_bytes,
            used_by,
            probe,
        });
    }
    Ok(out)
}

fn open_regular_nofollow(path: &Path) -> Result<std::fs::File, ManifestError> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(
            nix::fcntl::OFlag::O_NOFOLLOW.bits() | nix::fcntl::OFlag::O_NONBLOCK.bits(),
        );
    }
    let file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ManifestError::Absent),
        Err(_) => return Err(ManifestError::Invalid),
    };
    let meta = file.metadata().map_err(|_| ManifestError::Invalid)?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::Invalid);
    }
    Ok(file)
}

fn read_manifest_blocking(path: &Path) -> Result<Vec<HelperSpec>, ManifestError> {
    let file = open_regular_nofollow(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ManifestError::Invalid)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(ManifestError::Invalid);
    }
    parse_manifest(&bytes)
}

async fn probe_http_ok(client: &crate::egress::Client, url: &str) -> bool {
    match tokio::time::timeout(PROBE_TIMEOUT, client.get(url).send()).await {
        Ok(Ok(resp)) => resp.status().is_success(),
        _ => false,
    }
}

async fn probe_state(
    client: Option<&crate::egress::Client>,
    allowed_roots: &[PathBuf],
    probe: &Probe,
) -> Option<&'static str> {
    match probe {
        Probe::Off => Some("off"),
        Probe::Http { url, on_demand } => {
            let client = client?;
            if probe_http_ok(client, url).await {
                Some("ready")
            } else if *on_demand {
                Some("waiting")
            } else {
                Some("missing")
            }
        }
        Probe::OnDemand { url, path } => {
            if let Some(u) = url.as_deref() {
                // Fail closed when HTTP probe cannot be attempted: never fabricate "waiting".
                let client = client?;
                if probe_http_ok(client, u).await {
                    return Some("ready");
                }
            }
            if let Some(p) = path.clone() {
                let roots = allowed_roots.to_vec();
                let exists =
                    tokio::task::spawn_blocking(move || check_confined_path_exists(&p, &roots))
                        .await
                        .unwrap_or(false);
                Some(if exists { "waiting" } else { "missing" })
            } else if url.is_some() {
                Some("waiting")
            } else {
                None
            }
        }
        Probe::Observed {
            state,
            observed_at_unix_ms,
        } => {
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|d| u64::try_from(d.as_millis()).ok())
                .filter(|&ms| ms > 0)?;
            if *observed_at_unix_ms <= now_ms.saturating_add(MAX_OBSERVED_FUTURE_MS)
                && now_ms.saturating_sub(*observed_at_unix_ms) <= MAX_OBSERVED_AGE_MS
            {
                Some(*state)
            } else {
                None
            }
        }
    }
}

fn render_helper(spec: &HelperSpec, state: Option<&'static str>) -> Value {
    let mut obj = Map::new();
    obj.insert("name".into(), json!(spec.name));
    obj.insert("roles".into(), json!(spec.roles));
    if let Some(st) = state {
        obj.insert("state".into(), json!(st));
    }
    if let Some(w) = &spec.where_text {
        obj.insert("where".into(), json!(w));
    }
    if let Some(sz) = spec.size_bytes {
        obj.insert("sizeBytes".into(), json!(sz));
    }
    if let Some(ub) = &spec.used_by {
        obj.insert("usedBy".into(), json!(ub));
    }
    Value::Object(obj)
}

/// `GET /api/models/helpers`, after the session gate.
pub async fn serve(
    app: &std::sync::Arc<crate::App>,
    admin: bool,
) -> axum::http::Response<axum::body::Body> {
    if !admin {
        return crate::reply::error(
            StatusCode::FORBIDDEN,
            "Administrator required for model helpers",
            true,
        );
    }
    let Some(path) = manifest_path_for(app) else {
        return crate::reply::error(
            StatusCode::NOT_FOUND,
            "No helper models manifest configured",
            true,
        );
    };
    let roots = allowed_probe_roots(app, &path);
    let specs = match tokio::task::spawn_blocking(move || read_manifest_blocking(&path)).await {
        Ok(Ok(specs)) => specs,
        Ok(Err(ManifestError::Absent)) => {
            return crate::reply::error(
                StatusCode::NOT_FOUND,
                "No helper models manifest configured",
                true,
            );
        }
        Ok(Err(ManifestError::Invalid)) | Err(_) => {
            return crate::reply::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Could not read helper models manifest",
                true,
            );
        }
    };
    let client = shared_probe_client();
    let roots = Arc::new(roots);
    let helpers: Vec<Value> = stream::iter(specs)
        .map(|spec| {
            let roots = Arc::clone(&roots);
            async move {
                let state = match &spec.probe {
                    Some(p) => probe_state(client, &roots, p).await,
                    None => None,
                };
                render_helper(&spec, state)
            }
        })
        .buffered(MAX_CONCURRENT_PROBES)
        .collect()
        .await;
    crate::reply::json(StatusCode::OK, &json!({ "helpers": helpers }), true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn probe_url_allowlist_blocks_external_mapped_unspecified_and_allows_internal() {
        use std::net::{Ipv4Addr, Ipv6Addr};
        let url_v4 = |a, b, c, d| format!("http://{}:8000/health", Ipv4Addr::new(a, b, c, d));
        let mapped_v6 = |a, b, c, d| {
            let v6 = Ipv4Addr::new(a, b, c, d).to_ipv6_mapped();
            format!("http://[{v6}]/")
        };

        assert!(is_allowed_probe_url("http://127.0.0.1:8000/health"));
        assert!(is_allowed_probe_url("http://[::1]:8000/health"));
        assert!(is_allowed_probe_url("http://localhost:8080/health"));
        assert!(is_allowed_probe_url("http://noevia-ear:8000/health"));
        assert!(is_allowed_probe_url("http://noevia-s1-router:8099/health"));
        assert!(is_allowed_probe_url(&url_v4(10, 0, 0, 5)));
        assert!(is_allowed_probe_url(&url_v4(172, 18, 0, 4)));
        assert!(is_allowed_probe_url(&url_v4(192, 168, 1, 50)));

        assert!(!is_allowed_probe_url("https://example.com/health"));
        assert!(!is_allowed_probe_url("http://example.com/health"));
        assert!(!is_allowed_probe_url(&url_v4(169, 254, 169, 254)));
        assert!(!is_allowed_probe_url(&mapped_v6(169, 254, 169, 254)));
        assert!(!is_allowed_probe_url(&mapped_v6(8, 8, 8, 8)));
        let link_local_v6 = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
        assert!(!is_allowed_probe_url(&format!("http://[{link_local_v6}]/")));
        assert!(!is_allowed_probe_url("http://0.0.0.0:8000/"));
        assert!(!is_allowed_probe_url("http://[::]:8000/"));
        assert!(!is_allowed_probe_url(&url_v4(100, 64, 0, 1)));
        assert!(!is_allowed_probe_url("http://2852039166/"));
        assert!(!is_allowed_probe_url("http://8.8.8.8/"));
        assert!(!is_allowed_probe_url(
            "http://user:pass@localhost:8000/health"
        ));
        assert!(!is_allowed_probe_url("file:///etc/passwd"));
    }

    #[test]
    fn parse_manifest_strictly_validates_schema_roles_keys_and_urls() {
        let ok = br#"{
          "helpers": [
            {
              "name": "Parakeet",
              "roles": ["voiceIn"],
              "where": "processor",
              "sizeBytes": 2577000000,
              "usedBy": ["chat", "diary", "novie"],
              "probe": { "mode": "http", "url": "http://noevia-ear:8000/health", "onDemand": true }
            },
            {
              "name": "s1 auto router",
              "roles": ["router"],
              "where": "AI chip",
              "probe": { "mode": "off" }
            }
          ]
        }"#;
        let parsed = parse_manifest(ok).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "Parakeet");
        assert_eq!(parsed[0].size_bytes, Some(2_577_000_000));

        assert_eq!(parse_manifest(br#"{"helpers":[]}"#).unwrap().len(), 0);

        let bad_role = br#"{"helpers":[{"name":"X","roles":["unknownRole"]}]}"#;
        assert_eq!(parse_manifest(bad_role), Err(ManifestError::Invalid));

        let bad_url = br#"{"helpers":[{"name":"X","roles":["router"],"probe":{"mode":"http","url":"https://evil.example/x"}}]}"#;
        assert_eq!(parse_manifest(bad_url), Err(ManifestError::Invalid));

        // Unknown probe key (`on_demand` typo) must fail closed.
        let typo_key = br#"{"helpers":[{"name":"X","roles":["router"],"probe":{"mode":"http","url":"http://127.0.0.1:8000","on_demand":true}}]}"#;
        assert_eq!(parse_manifest(typo_key), Err(ManifestError::Invalid));

        // `on_demand` with neither url nor path must fail closed.
        let empty_od =
            br#"{"helpers":[{"name":"X","roles":["music"],"probe":{"mode":"on_demand"}}]}"#;
        assert_eq!(parse_manifest(empty_od), Err(ManifestError::Invalid));

        // Control chars and forbidden path segments must fail closed.
        let ctrl_name = br#"{"helpers":[{"name":"Bad\nName","roles":["music"]}]}"#;
        assert_eq!(parse_manifest(ctrl_name), Err(ManifestError::Invalid));
        let forbidden_path = br#"{"helpers":[{"name":"X","roles":["music"],"probe":{"mode":"on_demand","path":"/srv/noevia-models/usage-novie/file"}}]}"#;
        assert_eq!(parse_manifest(forbidden_path), Err(ManifestError::Invalid));
    }
}
