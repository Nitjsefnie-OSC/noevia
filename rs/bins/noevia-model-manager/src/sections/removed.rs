//! Durable operator-removal ledger (`models.removed.json`, noevia#4265).
//!
//! Written atomically (`create_new` tmp + `sync_all` + rename) beside `models.ini` when an
//! operator removes a section via `DELETE /api/v1/sections/{name}` or `PUT /api/v1/models-ini`,
//! and cleared when an operator explicitly saves a section, re-adds it in `PUT /api/v1/models-ini`,
//! or starts a download for it (`POST /api/v1/downloads` / `noevia-model add`).
//!
//! Each entry stores ONLY the section name and its primary model identity (normalized path +
//! `(dev, ino)` for `model`/`m` or implicit `<name>.gguf`, plus all sibling split parts) — never
//! shared auxiliary files (`mmproj`, `model-draft`, `md`, `spec-draft-model`).
//! Capped at `MAX_REMOVED_ENTRIES` (1,000) and `INI_CAP` bytes (oldest-first eviction).

use super::Error;
#[cfg(feature = "native-section-writes")]
use super::{access, shard, Budget, INI_CAP};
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
        let s = std::str::from_utf8(bytes).map_err(|_| {
            eprintln!("model-manager: {REMOVED_FILE} is not valid UTF-8; refusing (delete or rename {REMOVED_FILE} to recover)");
            Error::Refused
        })?;
        if s.trim().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str::<Self>(s).map_err(|e| {
            eprintln!("model-manager: {REMOVED_FILE} is corrupt ({e}); refusing (delete or rename {REMOVED_FILE} to recover)");
            Error::Refused
        })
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

    /// Clear entries whose section name OR primary model files match `name` / `primary_files`.
    #[cfg(feature = "native-section-writes")]
    pub(crate) fn clear_matching(&mut self, name: &str, primary_files: &[RemovedFile]) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| {
            if !name.is_empty() && e.name == name {
                return false;
            }
            for ef in &e.files {
                for f in primary_files {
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

/// Collect ONLY the primary model identity (`model` / `m`, or implicit `<sec_name>.gguf`) plus
/// all sibling split parts of that primary model — NEVER `mmproj` or `model-draft` (noevia#4265).
#[cfg(feature = "native-section-writes")]
pub(crate) fn collect_primary_files(
    sec_name: &str,
    items: &[(String, String)],
    models_dir: &Path,
) -> Vec<RemovedFile> {
    let mut out = Vec::new();
    let mut saw_primary = false;
    let push_with_splits = |norm: String, in_models: bool, out: &mut Vec<RemovedFile>| {
        let id = if in_models {
            stat_identity(&models_dir.join(&norm))
        } else {
            None
        };
        if !out.iter().any(|f: &RemovedFile| f.path == norm) {
            out.push(RemovedFile {
                path: norm.clone(),
                dev: id.map(|(d, _)| d),
                ino: id.map(|(_, i)| i),
            });
        }
        // If this is a split GGUF inside models_dir, include all sibling split parts sharing the
        // same shard base so none of the parts can re-trigger auto-sectioning.
        if !in_models {
            return;
        }
        let (folder, fname) = norm
            .rsplit_once('/')
            .map_or(("", norm.as_str()), |(d, f)| (d, f));
        let Ok((base, part, _total)) = shard(fname) else {
            return;
        };
        if part.is_none() {
            return;
        }
        let dir = if folder.is_empty() {
            models_dir.to_path_buf()
        } else {
            models_dir.join(folder)
        };
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in rd.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok((ebase, epart, _)) = shard(&name) else {
                continue;
            };
            if epart.is_some() && ebase == base {
                let rel = if folder.is_empty() {
                    name
                } else {
                    format!("{folder}/{name}")
                };
                let sid = stat_identity(&models_dir.join(&rel));
                if !out.iter().any(|f: &RemovedFile| f.path == rel) {
                    out.push(RemovedFile {
                        path: rel,
                        dev: sid.map(|(d, _)| d),
                        ino: sid.map(|(_, i)| i),
                    });
                }
            }
        }
    };

    for (k, v) in items {
        let is_primary = k.eq_ignore_ascii_case("model") || k.eq_ignore_ascii_case("m");
        if !is_primary || v.trim().is_empty() {
            continue;
        }
        saw_primary = true;
        if let Some((norm, in_models)) = normalize_claim_path(v) {
            push_with_splits(norm, in_models, &mut out);
        }
    }
    if !saw_primary && !sec_name.is_empty() && sec_name != "*" && sec_name != "DEFAULT" {
        let flat = format!("{sec_name}.gguf");
        push_with_splits(flat, true, &mut out);
    }
    out
}

/// Read `models.removed.json` through `access::Root` (`openat2 RESOLVE_BENEATH`, regular file,
/// `INI_CAP`), logging and failing closed (`Err(Error::Refused)`) on read/size/parse error.
#[cfg(feature = "native-section-writes")]
pub(crate) fn load_for_write(ini_path: &Path) -> Result<RemovedStore, Error> {
    let dir = ini_path.parent().ok_or(Error::Refused)?;
    let root = access::Root::new(dir).map_err(|_| {
        eprintln!("model-manager: failed to open models.ini directory for {REMOVED_FILE}");
        Error::Refused
    })?;
    let mut budget = Budget::default();
    let bytes = root.ini(REMOVED_FILE, &mut budget).map_err(|_| {
        eprintln!("model-manager: {REMOVED_FILE} could not be read or exceeds INI_CAP; refusing (delete or rename {REMOVED_FILE} to recover)");
        Error::Refused
    })?;
    RemovedStore::parse(&bytes)
}

/// Read `models.held.ini` through `access::Root` (`openat2 RESOLVE_BENEATH`, regular file,
/// `INI_CAP`), failing closed on read/UTF-8/parse error.
#[cfg(feature = "native-section-writes")]
pub(crate) fn load_held_for_write(ini_path: &Path) -> Result<Option<super::ini::Ini>, Error> {
    let dir = ini_path.parent().ok_or(Error::Refused)?;
    let root = access::Root::new(dir)?;
    let mut budget = Budget::default();
    let bytes = root.ini(HELD_FILE, &mut budget)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    let decoded = std::str::from_utf8(&bytes).map_err(|_| Error::Refused)?;
    let normalized = decoded.replace("\r\n", "\n").replace('\r', "\n");
    Ok(Some(super::ini::Ini::parse(&normalized, &mut budget)?))
}

/// Serialize `store` (evicting oldest entries until `<= INI_CAP` bytes) and write it atomically
/// using `create_new(true)` + `sync_all` + `rename`.
#[cfg(feature = "native-section-writes")]
pub(crate) fn write_atomic(ini_path: &Path, store: &mut RemovedStore) -> std::io::Result<()> {
    let dir = ini_path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "models.ini has no parent")
    })?;
    let mut json = serde_json::to_string_pretty(store)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    while json.len() + 1 > INI_CAP {
        if store.entries.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{REMOVED_FILE} exceeds INI_CAP"),
            ));
        }
        store.entries.remove(0);
        json = serde_json::to_string_pretty(store)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    }
    let target = dir.join(REMOVED_FILE);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{REMOVED_FILE}.tmp-{}-{seq}", std::process::id()));
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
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
