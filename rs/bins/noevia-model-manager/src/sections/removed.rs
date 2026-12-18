//! Durable operator-removal ledger (`models.removed.json`, noevia#4265).
//!
//! Written atomically (tmp + fsync + rename) beside `models.ini` when an operator removes a
//! section via `DELETE /api/v1/sections/{name}` or `PUT /api/v1/models-ini`, and cleared when
//! an operator explicitly saves or re-adds that section name or any of its claimed files.
//! Capped at `MAX_REMOVED_ENTRIES` (1,000) oldest-first.

use super::Error;
#[cfg(feature = "native-section-writes")]
use super::CLAIM_KEYS;
use serde::{Deserialize, Serialize};
#[cfg(feature = "native-section-writes")]
use std::io::Write;
#[cfg(feature = "native-section-writes")]
use std::path::Path;
#[cfg(feature = "native-section-writes")]
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const REMOVED_FILE: &str = "models.removed.json";
pub(crate) const HELD_FILE: &str = "models.held.ini";
#[cfg(feature = "native-section-writes")]
pub(crate) const MAX_REMOVED_ENTRIES: usize = 1000;

#[cfg(feature = "native-section-writes")]
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RemovedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ino: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RemovedEntry {
    pub name: String,
    #[serde(default)]
    pub files: Vec<RemovedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RemovedStore {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub entries: Vec<RemovedEntry>,
}

fn default_version() -> u32 {
    1
}

impl Default for RemovedStore {
    fn default() -> Self {
        Self {
            version: 1,
            entries: Vec::new(),
        }
    }
}

impl RemovedStore {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.is_empty() {
            return Ok(Self::default());
        }
        let s = std::str::from_utf8(bytes).map_err(|_| Error::Refused)?;
        if s.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str::<Self>(s).map_err(|_| Error::Refused)
    }

    #[cfg(feature = "native-section-writes")]
    pub(crate) fn record(&mut self, entry: RemovedEntry) {
        self.entries.retain(|e| e.name != entry.name);
        self.entries.push(entry);
        if self.entries.len() > MAX_REMOVED_ENTRIES {
            let excess = self.entries.len() - MAX_REMOVED_ENTRIES;
            self.entries.drain(..excess);
        }
    }

    #[cfg(feature = "native-section-writes")]
    pub(crate) fn clear_matching(&mut self, name: &str, files: &[RemovedFile]) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| {
            if e.name == name {
                return false;
            }
            for ef in &e.files {
                for f in files {
                    if !ef.path.is_empty() && ef.path == f.path {
                        return false;
                    }
                    if let (Some(d1), Some(i1), Some(d2), Some(i2)) = (ef.dev, ef.ino, f.dev, f.ino)
                    {
                        if d1 == d2 && i1 == i2 {
                            return false;
                        }
                    }
                }
            }
            true
        });
        self.entries.len() != before
    }
}

/// Normalize a path from an INI claim key:
/// - `/models/a/b.gguf` or `a/b.gguf` -> `Some(("a/b.gguf", true))` (in-models relative)
/// - `/library/a/b.gguf` -> `Some(("/library/a/b.gguf", false))` (external normalized path)
/// - empty, NUL, or containing `..` -> `None`
pub(crate) fn normalize_claim_path(raw: &str) -> Option<(String, bool)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    if trimmed.split('/').any(|p| p == "..") {
        return None;
    }
    let segs: Vec<&str> = trimmed
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if segs.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') {
        if segs.first().copied() == Some("models") {
            let rel = segs.get(1..).unwrap_or_default().join("/");
            (!rel.is_empty()).then_some((rel, true))
        } else {
            Some((format!("/{}", segs.join("/")), false))
        }
    } else {
        Some((segs.join("/"), true))
    }
}

#[cfg(all(unix, feature = "native-section-writes"))]
fn stat_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then(|| (meta.dev(), meta.ino()))
}

#[cfg(all(not(unix), feature = "native-section-writes"))]
fn stat_identity(_path: &Path) -> Option<(u64, u64)> {
    None
}

#[cfg(feature = "native-section-writes")]
pub(crate) fn collect_section_files(
    sec_name: &str,
    items: &[(String, String)],
    models_dir: &Path,
) -> Vec<RemovedFile> {
    let mut out = Vec::new();
    let mut saw_primary = false;
    for (k, v) in items {
        let is_primary = k.eq_ignore_ascii_case("model") || k.eq_ignore_ascii_case("m");
        if is_primary && !v.trim().is_empty() {
            saw_primary = true;
        }
        if !CLAIM_KEYS.iter().any(|ck| k.eq_ignore_ascii_case(ck)) {
            continue;
        }
        if let Some((norm, in_models)) = normalize_claim_path(v) {
            let id = if in_models {
                stat_identity(&models_dir.join(&norm))
            } else {
                None
            };
            if !out.iter().any(|f: &RemovedFile| f.path == norm) {
                out.push(RemovedFile {
                    path: norm,
                    dev: id.map(|(d, _)| d),
                    ino: id.map(|(_, i)| i),
                });
            }
        }
    }
    if !saw_primary && !sec_name.is_empty() && sec_name != "*" && sec_name != "DEFAULT" {
        let flat = format!("{sec_name}.gguf");
        let id = stat_identity(&models_dir.join(&flat));
        if !out.iter().any(|f: &RemovedFile| f.path == flat) {
            out.push(RemovedFile {
                path: flat,
                dev: id.map(|(d, _)| d),
                ino: id.map(|(_, i)| i),
            });
        }
    }
    out
}

#[cfg(feature = "native-section-writes")]
pub(crate) fn load_for_write(ini_path: &Path) -> Option<RemovedStore> {
    let dir = ini_path.parent()?;
    let path = dir.join(REMOVED_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => RemovedStore::parse(&bytes).ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(RemovedStore::default()),
        Err(_) => None,
    }
}

#[cfg(feature = "native-section-writes")]
pub(crate) fn write_atomic(ini_path: &Path, store: &RemovedStore) -> std::io::Result<()> {
    let Some(dir) = ini_path.parent() else {
        return Ok(());
    };
    let target = dir.join(REMOVED_FILE);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{REMOVED_FILE}.tmp-{}-{seq}", std::process::id()));
    let json = serde_json::to_string_pretty(store)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}
