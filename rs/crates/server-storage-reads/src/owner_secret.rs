//! Bind an existing gate result once. Identity's public fields are forgeable: this is not an auth certificate.
//! Existing-key reads are bounded; no credential writes, lazy upgrades or alternate-owner/AAD API.
use crate::connection_row::{self, ProjectionError, OWNER_BYTES};
use crate::protocol::{Connection, Kind};
use server_auth::{secrets::SecretKeys, Identity, Role};
use server_store::{former_diary::Former, Store};
use zeroize::Zeroizing;

pub const DECRYPTED_BYTES: usize = 65_536;

struct OwnerBoundSecretKeys<'a> {
    owner: String,
    role: Role,
    keys: Option<&'a SecretKeys>,
}
impl<'a> OwnerBoundSecretKeys<'a> {
    fn bind(identity: &Identity, keys: Option<&'a SecretKeys>) -> Result<Self, ProjectionError> {
        let owner = identity.user.id.as_str();
        if owner.is_empty() || owner.len() > OWNER_BYTES {
            return Err(ProjectionError::Owner);
        }
        let mut bound = String::new();
        bound
            .try_reserve_exact(owner.len())
            .map_err(|_| ProjectionError::Allocation)?;
        bound.push_str(owner);
        Ok(Self {
            owner: bound,
            role: identity.user.role,
            keys,
        })
    }
    fn open(&self, value: &str) -> Result<(Zeroizing<String>, bool), ProjectionError> {
        // A stored credential needs the keys; without them only rows are refused, never owners
        // with no connection (who get the normal no-connection answer, as in Node).
        let keys = self.keys.ok_or(ProjectionError::Unavailable)?;
        match keys.open(value, Some(&self.owner)) {
            Ok((plain, _used)) => {
                if plain.len() > DECRYPTED_BYTES {
                    return Err(ProjectionError::Cap);
                }
                Ok((plain, false))
            }
            Err(_) => Ok((Zeroizing::new(String::new()), !value.is_empty())),
        }
    }
}

// No Debug, Clone or serialization of credential-bearing configuration.
pub struct ProjectedConnection {
    connection: Connection,
    former: Vec<Former>,
    metadata_kind: String,
    row_present: bool,
    effective_role: Role,
    secret_configured: bool,
    secret_needs_reauth: bool,
}
impl ProjectedConnection {
    pub fn connection(&self) -> &Connection {
        &self.connection
    }
    /// The folders below this address that a former place of the Diary still closes (noevia#4540). `""`: everything.
    pub fn shut_folders(&self) -> impl Iterator<Item = &str> {
        self.former
            .iter()
            .flat_map(|f| f.shut.iter().map(String::as_str))
    }
    /// The former places the person can open up again. Left out: one that closes nothing the Diary's present folder doesn't.
    pub fn former_shown(&self) -> impl Iterator<Item = &Former> {
        let now = path_of(&self.connection.corpus_root);
        self.former.iter().filter(move |f| {
            !f.shut.iter().all(|shut| {
                path_of(shut)
                    .strip_prefix(now.as_str())
                    .is_some_and(|rest| now.is_empty() || rest.is_empty() || rest.starts_with('/'))
            })
        })
    }
    pub fn effective_role(&self) -> Role {
        self.effective_role
    }
    pub fn secret_configured(&self) -> bool {
        self.secret_configured
    }
    pub fn secret_needs_reauth(&self) -> bool {
        self.secret_needs_reauth
    }
    /// Whether the owner has a `storage_connections` row at all (an absent row is the local
    /// default, which Node's `getStorage` answers without the two credential flags).
    pub fn row_present(&self) -> bool {
        self.row_present
    }
}

/// `identity` MUST come from the actual request gate. No caller-selectable row owner or AAD.
/// Snapshot transaction ends before opening the credential; the returned connection owns its data.
pub fn project_connection(
    store: &Store,
    identity: &Identity,
    keys: &SecretKeys,
) -> Result<ProjectedConnection, ProjectionError> {
    project_connection_with(store, identity, Some(keys))
}

/// [`project_connection`] when the credential keys may be missing or invalid (noevia#1827): an
/// owner with no connection row still gets the no-connection answer; an owner with a row is
/// refused (`Unavailable`) because its stored credential cannot be opened.
pub fn project_connection_with(
    store: &Store,
    identity: &Identity,
    keys: Option<&SecretKeys>,
) -> Result<ProjectedConnection, ProjectionError> {
    let bound = OwnerBoundSecretKeys::bind(identity, keys)?;
    let row = connection_row::snapshot(store, &bound.owner)?;
    let former = connection_row::former_places(store, &bound.owner)?;
    let row_present = row.is_some();
    let metadata_kind = row
        .as_ref()
        .map_or_else(|| "local".to_owned(), |r| r.kind.clone());
    let connection;
    let needs_reauth;
    if let Some(row) = row {
        let (plain, needs) = bound.open(&row.secret)?;
        needs_reauth = needs;
        let mut secret = Zeroizing::new(Vec::new());
        secret
            .try_reserve_exact(plain.len())
            .map_err(|_| ProjectionError::Allocation)?;
        secret.extend_from_slice(plain.as_bytes());
        let kind = match row.kind.as_str() {
            "webdav" => Kind::WebDav,
            "nextcloud" => Kind::Nextcloud,
            "s3" => Kind::S3,
            _ => Kind::Local,
        };
        connection = Connection {
            kind,
            base_url: row.base_url,
            username: row.username,
            secret,
            corpus_root: row.corpus_root,
            bucket: row.bucket,
            region: s3_sign::normalize_region(&row.region),
        };
    } else {
        needs_reauth = false;
        connection = Connection {
            kind: Kind::Local,
            base_url: String::new(),
            username: String::new(),
            secret: Zeroizing::new(Vec::new()),
            corpus_root: String::new(),
            bucket: String::new(),
            region: "us-east-1".into(),
        };
    }
    Ok(ProjectedConnection {
        secret_configured: !connection.secret.is_empty(),
        connection,
        former,
        metadata_kind,
        row_present,
        effective_role: bound.role,
        secret_needs_reauth: needs_reauth,
    })
}

/// A folder as two of them are compared; "" for the top, and for a name that is none.
fn path_of(folder: &str) -> String {
    storage_path::safe_relative_path(folder.trim_matches('/'))
        .unwrap_or_default()
        .to_lowercase()
}

/// Node metadata property order; absent rows deliberately omit the two credential flags.
/// Credential plaintext is never serialized.
pub fn metadata_json(projected: &ProjectedConnection) -> String {
    let c = projected.connection();
    let mut out = String::from("{");
    for (index, (key, value)) in [
        ("kind", projected.metadata_kind.as_str()),
        ("baseUrl", c.base_url.as_str()),
        ("bucket", c.bucket.as_str()),
        ("region", c.region.as_str()),
        ("username", c.username.as_str()),
        ("corpusRoot", c.corpus_root.as_str()),
    ]
    .into_iter()
    .enumerate()
    {
        if index != 0 {
            out.push(',');
        }
        crate::json::quote_units(&mut out, &key.encode_utf16().collect::<Vec<_>>());
        out.push(':');
        crate::json::quote_units(&mut out, &value.encode_utf16().collect::<Vec<_>>());
    }
    if projected.row_present {
        out.push_str(if projected.secret_configured {
            ",\"secretConfigured\":true"
        } else {
            ",\"secretConfigured\":false"
        });
        out.push_str(if projected.secret_needs_reauth {
            ",\"secretNeedsReauth\":true"
        } else {
            ",\"secretNeedsReauth\":false"
        });
    }
    let mut former = projected.former_shown().peekable();
    if former.peek().is_some() {
        out.push_str(",\"formerFolders\":[");
        for (index, f) in former.enumerate() {
            if index != 0 {
                out.push(',');
            }
            for (start, text) in [("{\"id\":", &f.id), (",\"name\":", &f.folder)] {
                out.push_str(start);
                crate::json::quote_units(&mut out, &text.encode_utf16().collect::<Vec<_>>());
            }
            out.push_str(if f.shuts_all() {
                ",\"all\":true}"
            } else {
                ",\"all\":false}"
            });
        }
        out.push(']');
    }
    out.push('}');
    out
}

/// Logical cap on the optional previous-key environment text (server-auth `load_existing`).
pub const PREVIOUS_ENV_BYTES: usize = server_auth::secrets::PREVIOUS_ENV_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyReadError {
    Unavailable,
    Invalid,
}

/// Open each final component once, without following it (server-auth `load_existing`, shared
/// with the native ChatGPT status). This does not attest ancestor paths or provide an atomic
/// filesystem snapshot. No permissions or file contents are changed.
pub fn load_existing_keys(
    data_dir: &std::path::Path,
    previous_env: Option<&str>,
) -> Result<SecretKeys, KeyReadError> {
    server_auth::secrets::load_existing(data_dir, previous_env).map_err(|e| match e {
        server_auth::secrets::SecretsError::NoKey => KeyReadError::Unavailable,
        _ => KeyReadError::Invalid,
    })
}

/// #844 PR-B: what provider-egress reads of the owner's storage connection (core provider-egress.cjs
/// `storageProjection(authService.getStorage(userId))`): its kind, corpus root and address, and nothing else. The
/// stored credential is never opened (no keys are taken) and never returned. No row is core's local default
/// (`local`, no root, no address). `identity` MUST come from the actual request gate.
pub struct EgressStorage {
    pub kind: String,
    pub corpus_root: String,
    pub base_url: String,
    /// The places that were once the Diary folder (noevia#4540).
    pub former: Vec<Former>,
}

pub fn egress_projection(
    store: &Store,
    identity: &Identity,
) -> Result<EgressStorage, ProjectionError> {
    let bound = OwnerBoundSecretKeys::bind(identity, None)?;
    let row = connection_row::snapshot(store, &bound.owner)?;
    let former = connection_row::former_places(store, &bound.owner)?;
    Ok(match row {
        Some(row) => EgressStorage {
            kind: row.kind,
            corpus_root: row.corpus_root,
            base_url: row.base_url,
            former,
        },
        None => EgressStorage {
            kind: "local".into(),
            corpus_root: String::new(),
            base_url: String::new(),
            former,
        },
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod metadata_key_tests {
    use super::*;
    #[test]
    fn keys_refuse_missing_short_long_symlink_and_multiple_links() {
        let d = tempfile::tempdir().unwrap();
        assert!(load_existing_keys(d.path(), None).is_err());
        let key = d.path().join("secrets.key");
        for len in [31, 33] {
            std::fs::write(&key, vec![7; len]).unwrap();
            assert!(load_existing_keys(d.path(), None).is_err());
        }
        std::fs::remove_file(&key).unwrap();
        let target = d.path().join("target");
        std::fs::write(&target, vec![7; 32]).unwrap();
        std::os::unix::fs::symlink(&target, &key).unwrap();
        assert!(load_existing_keys(d.path(), None).is_err());
        std::fs::remove_file(&key).unwrap();
        std::fs::hard_link(&target, &key).unwrap();
        assert!(load_existing_keys(d.path(), None).is_err());
    }
    #[test]
    fn previous_file_precedes_bounded_lenient_environment() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("secrets.key"), vec![7; 32]).unwrap();
        assert!(load_existing_keys(d.path(), Some(&"a".repeat(PREVIOUS_ENV_BYTES + 1))).is_err());
        assert!(load_existing_keys(d.path(), Some("not a key")).is_err());
        std::fs::write(d.path().join("secrets.key.previous"), vec![8; 32]).unwrap();
        assert!(
            load_existing_keys(d.path(), Some(&"a".repeat(PREVIOUS_ENV_BYTES + 1)))
                .is_ok_and(|k| k.has_previous())
        );
        std::fs::write(d.path().join("secrets.key.previous"), vec![7; 32]).unwrap();
        assert!(load_existing_keys(d.path(), Some("invalid")).is_ok_and(|k| !k.has_previous()));
    }
}
