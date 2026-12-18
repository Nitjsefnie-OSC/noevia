//! The deployment's default provider row, the secret keys and a fresh seal nonce: the parts of the
//! provider routes (`rust-storage-reads`) that ungated modules also use (the chat framing deployment,
//! the project store's key rotation, secrets rotation). This module has no feature gate, so a
//! featureless build compiles (sbstndalton/noevia#3127, #3135); what only the provider routes read is
//! allowed to stay unused there.

use js_json::JValue;
use rand_core::{OsRng, RngCore};
use server_auth::secrets::SecretKeys;
use std::net::IpAddr;
use std::path::Path;
use zeroize::Zeroizing;

/// What core index.cjs reads from the environment for the default provider row.
pub(crate) struct Deployment {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) base_url: String,
    pub(crate) key: Zeroizing<String>,
    /// `MODEL_MANAGER_KIND`, as read (the engine capabilities match it exactly).
    pub(crate) kind: String,
    /// core `modelManager.enabled`: the kind (any case) is `lemonade` or `llamacpp`.
    #[cfg_attr(not(feature = "rust-storage-reads"), allow(dead_code))]
    pub(crate) manager_enabled: bool,
}

/// The deployment over any environment lookup (an empty value counts as unset, as `||` does in core).
pub(crate) fn deployment_from(lookup: impl Fn(&str) -> Option<String>) -> Deployment {
    let env = |k: &str| lookup(k).filter(|v| !v.is_empty());
    let kind = env("MODEL_MANAGER_KIND").unwrap_or_else(|| {
        if env("LEMONADE_BASE_URL").is_some() {
            "lemonade".into()
        } else {
            "none".into()
        }
    });
    Deployment {
        id: env("DEFAULT_PROVIDER_ID").unwrap_or_else(|| "default".into()),
        label: env("DEFAULT_PROVIDER_LABEL").unwrap_or_else(|| "Local inference".into()),
        base_url: env("INFERENCE_BASE_URL")
            .or_else(|| env("LEMONADE_BASE_URL"))
            .unwrap_or_else(|| "http://host.docker.internal:11434".into()),
        key: Zeroizing::new(
            env("INFERENCE_API_KEY")
                .or_else(|| env("LEMONADE_API_KEY"))
                .unwrap_or_default(),
        ),
        manager_enabled: matches!(kind.to_lowercase().as_str(), "lemonade" | "llamacpp"),
        kind,
    }
}

/// Shared IP locality predicate used by both [`base_url_is_external`] and [`crate::egress`] (R5-5).
///
/// Allows ONLY loopback, RFC 1918 private LAN, and RFC 4193 IPv6 ULA **excluding** the AWS
/// IPv6 IMDS prefix. Explicitly classifies IPv4 link-local / IMDS, CGNAT, unspecified,
/// multicast/reserved, IPv6 link-local, and all public IPs as external (`false`).
pub(crate) fn ip_is_local(ip: IpAddr) -> bool {
    let normalized = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        IpAddr::V4(v4) => IpAddr::V4(v4),
    };
    match normalized {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 127
                || o[0] == 10
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168)
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return true;
            }
            let s = v6.segments();
            // AWS IPv6 IMDS / metadata prefix is EXTERNAL.
            if s[0] == 0xfd00 && s[1] == 0x0ec2 {
                return false;
            }
            (s[0] & 0xfe00) == 0xfc00
        }
    }
}

/// Whether a provider `baseUrl` points outside the local host / private LAN / Docker service
/// network. Fails closed (`true`): empty/unparseable URLs, non-http(s) schemes, `provider_egress`
/// op 1 trial-terms / IDN hosts, IPv4/IPv6 IMDS, CGNAT, and public IPs or domains
/// are all classified as external.
pub(crate) fn base_url_is_external(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    let provider = provider_egress::Provider {
        kind: None,
        external: false,
        base_url: trimmed.encode_utf16().collect(),
        label: Vec::new(),
    };
    if provider_egress::external_strict(Some(&provider)) {
        return true;
    }
    let Ok(url) = url::Url::parse(trimmed) else {
        return true;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return true;
    }
    match url.host() {
        Some(url::Host::Ipv4(v4)) => !ip_is_local(IpAddr::V4(v4)),
        Some(url::Host::Ipv6(v6)) => !ip_is_local(IpAddr::V6(v6)),
        Some(url::Host::Domain(d)) => {
            let host = d.trim_end_matches('.').to_ascii_lowercase();
            if host.is_empty()
                || host == "metadata.google.internal" // host-hygiene: allow local-hostname -- GCP metadata hostname deny-list literal
                || host.split('.').any(|lbl| lbl.starts_with("xn--"))
            {
                return true;
            }
            if host == "localhost"
                || host == "host.docker.internal" // host-hygiene: allow local-hostname -- standard Docker Desktop host alias
                || host.ends_with(".localhost")
                || host.ends_with(".local")
                || host.ends_with(".internal")
            {
                return false;
            }
            let single_label = !host.contains('.')
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            !single_label
        }
        None => true,
    }
}

impl Deployment {
    /// The row core's workspace puts first in every view: `{ ...defaultProvider, shared: true }`,
    /// carrying `external` computed from `base_url` so `provider_egress` op 1 and op 7 classify a
    /// cloud `INFERENCE_BASE_URL` as external rather than defaulting it to local.
    pub(crate) fn row(&self) -> JValue {
        let mut items = vec![
            ("id".to_string(), JValue::Str(self.id.clone())),
            ("label".to_string(), JValue::Str(self.label.clone())),
            ("baseUrl".to_string(), JValue::Str(self.base_url.clone())),
            ("apiKey".to_string(), JValue::Str(self.key.to_string())),
            ("shared".to_string(), JValue::Bool(true)),
            (
                "external".to_string(),
                JValue::Bool(base_url_is_external(&self.base_url)),
            ),
        ];
        // core providers.cjs `engineCapabilities(kind)`.
        if self.kind == "llamacpp" {
            items.push((
                "capabilities".into(),
                JValue::obj([("jsonSchemaParam", JValue::Bool(true))]),
            ));
        }
        JValue::Obj(items)
    }

    /// Key-scrubbed copy of [`Self::row`] suitable for storing on [`crate::config::Config`] for
    /// dispatch-time locality classification without duplicating `apiKey` in memory.
    pub(crate) fn row_for_classification(&self) -> JValue {
        JValue::obj([
            ("id", JValue::Str(self.id.clone())),
            ("label", JValue::Str(self.label.clone())),
            ("baseUrl", JValue::Str(self.base_url.clone())),
            ("shared", JValue::Bool(true)),
            (
                "external",
                JValue::Bool(base_url_is_external(&self.base_url)),
            ),
        ])
    }
}

/// The deployment's default row as core's workspace puts it first in every merged view (with its key),
/// and the id core's `DEFAULT_PROVIDER_ID` names. `getProvider(DEFAULT_PROVIDER_ID)` always answers this
/// row: a shared or account row of that id is dropped from the view (`mergeProviders`).
pub(crate) fn default_row_from(lookup: impl Fn(&str) -> Option<String>) -> (String, JValue) {
    let dep = deployment_from(lookup);
    let row = dep.row();
    (dep.id, row)
}

#[cfg_attr(not(feature = "rust-storage-reads"), allow(dead_code))]
pub(crate) fn load_keys(data_dir: &Path) -> Option<SecretKeys> {
    let previous = std::env::var("SECRETS_KEY_PREVIOUS")
        .ok()
        .map(Zeroizing::new);
    server_auth::secrets::load_existing(data_dir, previous.as_deref().map(String::as_str)).ok()
}

#[cfg_attr(not(feature = "rust-storage-reads"), allow(dead_code))]
pub(crate) fn nonce() -> [u8; 12] {
    let mut out = [0u8; 12];
    OsRng.fill_bytes(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployment_row_marks_cloud_inference_base_url_as_external_and_local_as_not_external() {
        for cloud in [
            "https://api.openai.com/v1",
            "https://api.anthropic.com/v1",
            "https://integrate.api.nvidia.com/v1",
            "https://1.1.1.1/v1",
            "http://169.254.169.254/latest", // host-hygiene: allow link-local-ula -- standard cloud IMDS SSRF test vector
            "http://[fd00:ec2::254]/latest/meta-data", // host-hygiene: allow link-local-ula -- R5-5 AWS IPv6 IMDS SSRF test vector
            "http://100.64.0.5:8080/v1", // host-hygiene: allow cgnat-tailnet -- R5-5 CGNAT external test vector
            "http://metadata.google.internal/computeMetadata/v1", // host-hygiene: allow local-hostname -- GCP metadata SSRF test vector
            "https://xn--qa-host.example/v1",
            "ftp://127.0.0.1:8080",
        ] {
            let dep = deployment_from(|k| (k == "INFERENCE_BASE_URL").then(|| cloud.to_string()));
            let row = dep.row();
            assert_eq!(
                row.get("external"),
                &JValue::Bool(true),
                "expected external=true for cloud INFERENCE_BASE_URL={cloud}"
            );
        }

        for local in [
            "http://127.0.0.1:8080/v1",
            "http://[::1]:8080/v1",
            "http://localhost:8080/v1",
            "http://host.docker.internal:11434", // host-hygiene: allow local-hostname -- Docker host alias test vector
            "http://10.0.0.7:8080/v1", // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 test vector
            "http://192.168.1.50:8080/v1", // host-hygiene: allow private-ipv4 -- synthetic RFC 1918 test vector
            "http://llama:8080/v1",
            "http://noevia-inference-gate:8099/v1",
        ] {
            let dep = deployment_from(|k| (k == "INFERENCE_BASE_URL").then(|| local.to_string()));
            let row = dep.row();
            assert_eq!(
                row.get("external"),
                &JValue::Bool(false),
                "expected external=false for local INFERENCE_BASE_URL={local}"
            );
        }
    }
}
