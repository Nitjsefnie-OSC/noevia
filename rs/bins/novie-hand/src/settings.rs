//! The settings file, written by a person on this computer. Anything missing, unknown or doubtful and the program
//! doesn't start.

use rustls::crypto::ring;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use screen_hand::keyring::{Entry, Keyring};
use screen_hand::visit::Times;
use serde::Deserialize;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct File {
    listen: SocketAddr,
    /// The certificate the app already knows, and its key (PEM).
    cert: PathBuf,
    key: PathBuf,
    /// Where to write down who has the computer.
    state: PathBuf,
    rp_id: String,
    origins: Vec<String>,
    passkeys: Vec<Entry>,
    /// Shorter times than the built-in ones, in milliseconds. Longer ones have no effect.
    #[serde(default)]
    silent_ms: Option<u64>,
    #[serde(default)]
    idle_ms: Option<u64>,
    #[serde(default)]
    longest_ms: Option<u64>,
}

pub struct Settings {
    pub listen: SocketAddr,
    pub tls: Arc<ServerConfig>,
    pub state: PathBuf,
    pub keyring: Keyring,
    pub times: Times,
    names: Vec<String>,
}

impl Settings {
    pub fn read(path: &Path) -> Result<Settings, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("settings: {e}"))?;
        let f: File = serde_json::from_str(&text).map_err(|e| format!("settings: {e}"))?;
        let keyring = Keyring::new(&f.rp_id, &f.origins, &f.passkeys)?;
        let cert = CertificateDer::from_pem_file(&f.cert).map_err(|e| format!("cert: {e}"))?;
        let key = PrivateKeyDer::from_pem_file(&f.key).map_err(|e| format!("key: {e}"))?;
        let tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .and_then(|b| b.with_no_client_auth().with_single_cert(vec![cert], key))
            .map_err(|e| format!("cert and key: {e}"))?;
        Ok(Settings {
            listen: f.listen,
            tls: Arc::new(tls),
            state: f.state,
            keyring,
            times: Times::default().shorter(f.silent_ms, f.idle_ms, f.longest_ms),
            names: f.passkeys.into_iter().map(|p| p.name).collect(),
        })
    }

    /// For the person who installs it.
    pub fn summary(&self) -> String {
        format!(
            "settings fine: rpId {}, passkeys {:?}, back after {} s without a touch",
            self.keyring.rp_id(),
            self.names,
            self.times.idle.as_secs()
        )
    }
}
