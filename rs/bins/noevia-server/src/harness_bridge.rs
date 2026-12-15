//! The harness client of this front (`harness-client` feature, off by default; objective-service contract v1).
//!
//! `NOEVIA_HARNESS_V1` decides whether the client talks to a service at all. Off, or built without the feature, the
//! front never contacts a harness. When the switch is on but the address is not a loopback http address, the front
//! falls back to the synthetic client and reports why, so a typo never reaches a different address. No route is
//! served from here yet: the admin `/api/harness/*` forwarders and the Settings page are separate changes that need
//! the paired capability in noevia-core.
use harness_client::{ClientError, HarnessClient, HarnessConfig};

/// The client for `cfg`, and the reason when `cfg` was refused and the synthetic default is used instead.
pub fn client_for(cfg: &HarnessConfig) -> (HarnessClient, Option<ClientError>) {
    match HarnessClient::new(cfg) {
        Ok(c) => (c, None),
        Err(e) => (HarnessClient::synthetic(), Some(e)),
    }
}

/// The client for the running process's environment.
pub fn client_from_env() -> (HarnessClient, Option<ClientError>) {
    client_for(&HarnessConfig::from_env())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn default_environment_is_the_synthetic_client() {
        let (c, why) = client_for(&HarnessConfig::default());
        assert!(!c.is_remote());
        assert_eq!(why, None);
    }

    #[test]
    fn a_switch_on_loopback_address_is_a_remote_client() {
        let cfg = HarnessConfig {
            enabled: true,
            url: "http://127.0.0.1:7421".into(),
            token: None,
        };
        let (c, why) = client_for(&cfg);
        assert!(c.is_remote());
        assert_eq!(why, None);
    }

    #[test]
    fn a_refused_address_falls_back_to_synthetic_and_says_why() {
        let cfg = HarnessConfig {
            enabled: true,
            url: "http://192.0.2.1:7421".into(),
            token: Some("token-synthetic".into()),
        };
        let (c, why) = client_for(&cfg);
        assert!(!c.is_remote());
        assert_eq!(why, Some(ClientError::NotLoopback));
    }
}
