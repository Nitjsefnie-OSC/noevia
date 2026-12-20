//! Native configuration reads. Python remains the sole file writer.
pub(crate) mod access;
mod defaults;
pub mod ini;
pub(crate) mod removed;
pub mod role;
#[cfg(feature = "native-safe-defaults")]
pub(crate) mod safe_defaults;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Write},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

pub const INI_CAP: usize = 1024 * 1024;
pub const RESPONSE_CAP: usize = 8 * 1024 * 1024;
pub const REFUSAL: &str = "Native section configuration is unavailable";
#[derive(Debug, Clone, Copy)]
pub enum Error {
    Refused,
    InvalidName,
}
pub struct Budget {
    start: Instant,
    entries: usize,
    output: usize,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            entries: 0,
            output: 0,
        }
    }
}
impl Budget {
    pub fn work(&self) -> Result<(), Error> {
        if self.start.elapsed() > Duration::from_secs(2) {
            Err(Error::Refused)
        } else {
            Ok(())
        }
    }
    pub fn entry(&mut self) -> Result<(), Error> {
        self.work()?;
        self.entries = self.entries.checked_add(1).ok_or(Error::Refused)?;
        if self.entries > 16384 {
            Err(Error::Refused)
        } else {
            Ok(())
        }
    }
    // Charge a worst-case JSON string expansion before allocating response values.
    pub fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        self.output = self
            .output
            .checked_add(bytes.checked_mul(6).ok_or(Error::Refused)?)
            .ok_or(Error::Refused)?;
        if self.output > RESPONSE_CAP {
            Err(Error::Refused)
        } else {
            self.work()
        }
    }
}
struct Capped {
    bytes: Vec<u8>,
}
impl Write for Capped {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.bytes.len().saturating_add(bytes.len()) > RESPONSE_CAP {
            return Err(io::Error::other("response cap"));
        }
        self.bytes
            .try_reserve(bytes.len())
            .map_err(io::Error::other)?;
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn encode(value: &Value) -> Result<Vec<u8>, Error> {
    let mut out = Capped { bytes: Vec::new() };
    serde_json::to_writer(&mut out, value).map_err(|_| Error::Refused)?;
    Ok(out.bytes)
}
fn schema() -> Result<&'static Value, Error> {
    static SCHEMA: std::sync::OnceLock<Result<Value, ()>> = std::sync::OnceLock::new();
    SCHEMA
        .get_or_init(|| serde_json::from_str(include_str!("schema.json")).map_err(|_| ()))
        .as_ref()
        .map_err(|_| Error::Refused)
}
fn kind(key: &str) -> Option<&'static str> {
    schema()
        .ok()?
        .as_array()?
        .iter()
        .flat_map(|tier| {
            tier.get("fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .find(|field| field.get("key").and_then(Value::as_str) == Some(key))?
        .get("kind")?
        .as_str()
}
/// `ini.ALL_FIELDS` as (key, kind), in schema order (the schema is generated from it).
pub fn field_kinds() -> Vec<(&'static str, &'static str)> {
    let Ok(schema) = schema() else {
        return Vec::new();
    };
    schema
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|tier| {
            tier.get("fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter_map(|f| Some((f.get("key")?.as_str()?, f.get("kind")?.as_str()?)))
        .collect()
}
#[derive(Clone, Debug)]
pub struct Model {
    pub relative: String,
    pub size: u64,
}
pub trait Read: Send + Sync {
    fn response(&self, name: Option<&str>, defaults: bool) -> Result<Vec<u8>, Error>;
}
pub struct Sections {
    reader: Arc<dyn Read>,
    permits: Arc<tokio::sync::Semaphore>,
}
impl Sections {
    pub fn new(reader: Arc<dyn Read>) -> Self {
        Self {
            reader,
            permits: Arc::new(tokio::sync::Semaphore::new(2)),
        }
    }
    pub async fn response(&self, name: Option<String>, defaults: bool) -> Result<Vec<u8>, Error> {
        let permit = self
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Refused)?;
        let reader = self.reader.clone();
        // The blocking operation retains admission even when this future is dropped/timed out.
        let task = crate::work::spawn_blocking(move || {
            let _permit = permit;
            reader.response(name.as_deref(), defaults)
        });
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .map_err(|_| Error::Refused)?
            .map_err(|_| Error::Refused)?
    }
}
pub struct Files {
    models: access::Root,
    ini_root: access::Root,
    ini_name: String,
}
impl Files {
    pub fn new(models: &Path, ini_path: &Path) -> Result<Self, Error> {
        let name = ini_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| n.len() <= 256 && !n.contains(['*', '?', '[', ']']))
            .ok_or(Error::Refused)?;
        Ok(Self {
            models: access::Root::new(models)?,
            ini_root: access::Root::new(ini_path.parent().ok_or(Error::Refused)?)?,
            ini_name: name.to_owned(),
        })
    }
    fn walk(
        &self,
        relative: &str,
        depth: usize,
        out: &mut Vec<Model>,
        budget: &mut Budget,
    ) -> Result<(), Error> {
        let mut entries = self.models.entries(relative, budget)?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        // os.walk yields the current directory's sorted files before sorted descendants.
        for entry in &entries {
            if entry.directory || !entry.name.to_lowercase().ends_with(".gguf") {
                continue;
            }
            let path = if relative == "." {
                entry.name.clone()
            } else {
                format!("{relative}/{}", entry.name)
            };
            if let Some(file) = self.models.file(&path, false, budget)? {
                if out.len() >= 4096 {
                    return Err(Error::Refused);
                }
                out.try_reserve(1).map_err(|_| Error::Refused)?;
                out.push(Model {
                    relative: path,
                    size: file.metadata().map_err(|_| Error::Refused)?.len(),
                });
            }
        }
        if depth < 4 {
            for entry in entries {
                if entry.directory
                    && !entry.name.starts_with('.')
                    && !["blobs", "refs", ".locks", ".cache", ".git", "__pycache__"]
                        .contains(&entry.name.as_str())
                {
                    let path = if relative == "." {
                        entry.name
                    } else {
                        format!("{relative}/{}", entry.name)
                    };
                    self.walk(&path, depth + 1, out, budget)?;
                }
            }
        }
        Ok(())
    }
    fn resolve(
        &self,
        name: &str,
        items: &ini::Items,
        stems: &HashMap<String, String>,
        budget: &mut Budget,
    ) -> Result<Option<String>, Error> {
        if let Some((_, model)) = items.iter().find(|(key, value)| {
            (key.eq_ignore_ascii_case("model") || key.eq_ignore_ascii_case("m"))
                && !value.trim().is_empty()
        }) {
            let model = model.trim();
            if model.contains('\0') || model.split('/').any(|part| part == "..") {
                return Err(Error::Refused);
            }
            let segs: Vec<&str> = model
                .split('/')
                .filter(|part| !part.is_empty() && *part != ".")
                .collect();
            let relative = if model.starts_with('/') {
                if segs.first().copied() != Some("models") || segs.len() < 2 {
                    return Err(Error::Refused);
                }
                segs.get(1..).unwrap_or_default().join("/")
            } else {
                let rel = segs.join("/");
                if rel.is_empty() {
                    return Err(Error::Refused);
                }
                rel
            };
            if self.models.file(&relative, false, budget)?.is_some() {
                return Ok(Some(relative));
            }
        }
        Ok(stems.get(name).cloned())
    }
    fn backups(&self, budget: &mut Budget) -> Result<Value, Error> {
        let prefix = format!("{}.bak-", self.ini_name);
        let mut candidates = self.ini_root.entries(".", budget)?;
        candidates.retain(|e| e.name.starts_with(&prefix));
        if candidates.len() > 1024 {
            return Err(Error::Refused);
        }
        candidates.sort_by(|a, b| b.name.cmp(&a.name));
        let mut rows = Vec::new();
        for entry in candidates {
            let Some(stat) = self.ini_root.stat(&entry.name, budget)? else {
                break;
            };
            let time = stat.modified().map_err(|_| Error::Refused)?;
            let mtime = match time.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => d.as_secs_f64(),
                Err(e) => -e.duration().as_secs_f64(),
            };
            if !mtime.is_finite() {
                return Err(Error::Refused);
            }
            budget.charge(entry.name.len() + 64)?;
            rows.push(json!([entry.name, mtime, stat.len()]));
        }
        Ok(Value::Array(rows))
    }
}
fn shard(filename: &str) -> Result<(String, Option<u32>, Option<u32>), Error> {
    static SHARD: std::sync::OnceLock<Result<regex::Regex, regex::Error>> =
        std::sync::OnceLock::new();
    let regex = SHARD
        .get_or_init(|| regex::Regex::new(r"-(\d{5})-of-(\d{5})(\.[^.]+)$"))
        .as_ref()
        .map_err(|_| Error::Refused)?;
    let Some(caps) = regex.captures(filename) else {
        return Ok((filename.to_owned(), None, None));
    };
    let Some(m) = caps.get(0) else {
        return Err(Error::Refused);
    };
    let suffix = caps.get(3).map(|m| m.as_str()).ok_or(Error::Refused)?;
    Ok((
        format!(
            "{}{suffix}",
            filename.get(..m.start()).ok_or(Error::Refused)?
        ),
        caps.get(1).and_then(|m| m.as_str().parse().ok()),
        caps.get(2).and_then(|m| m.as_str().parse().ok()),
    ))
}
/// INI keys whose GGUF path claims a file so it is never auto-sectioned (noevia#4265).
pub(crate) const CLAIM_KEYS: [&str; 6] = [
    "model",
    "m",
    "model-draft",
    "md",
    "spec-draft-model",
    "mmproj",
];

/// Returns true only when the filename carries BOTH a `dflash`/`dflash<N>` token AND a `tap<N>`
/// token (noevia#4265 R67 rule (c)). Bare `eagle`/`medusa`/`tap<N>` are NOT always-draft.
pub(super) fn is_dflash_tap_name(filename: &str) -> bool {
    let low = filename.to_ascii_lowercase();
    let stem = low.strip_suffix(".gguf").unwrap_or(&low);
    let mut has_dflash = false;
    let mut has_tap = false;
    for tok in stem.split(['-', '_', '.', '/']) {
        if let Some(rest) = tok.strip_prefix("dflash") {
            if rest.is_empty() || rest.bytes().all(|b| b.is_ascii_digit()) {
                has_dflash = true;
            }
        }
        if let Some(rest) = tok.strip_prefix("tap") {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                has_tap = true;
            }
        }
    }
    has_dflash && has_tap
}

/// Name-pattern draft/MTP heuristic (noevia#4265 R67 rule (b), applied ONLY when size <= 2 GiB).
pub(super) fn looks_like_draft_or_mtp_name(filename: &str) -> bool {
    if model_autoconfig::files::looks_like_draft(filename) {
        return true;
    }
    let low = filename.to_ascii_lowercase();
    for neg in [
        "nomtp", "no-mtp", "no_mtp", "nodraft", "no-draft", "no_draft",
    ] {
        if low.contains(neg) {
            return false;
        }
    }
    let stem = low.strip_suffix(".gguf").unwrap_or(&low);
    if stem.contains("draft-head")
        || stem.contains("draft_head")
        || stem.contains("mtp-head")
        || stem.contains("mtp_head")
    {
        return true;
    }
    for tok in stem.split(['-', '_', '.', '/']) {
        if tok == "medusa" {
            return true;
        }
        if let Some(rest) = tok.strip_prefix("dflash") {
            if rest.is_empty() || rest.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
        if let Some(rest) = tok.strip_prefix("eagle") {
            if rest.is_empty() || rest.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn companion(filename: &str, size: u64) -> bool {
    let low = filename.to_lowercase();
    low.contains("mmproj")
        || low.contains("imatrix")
        || is_dflash_tap_name(filename)
        || (looks_like_draft_or_mtp_name(filename)
            && size <= model_autoconfig::files::HEAD_MAX_BYTES as u64)
}

pub(super) type StemMaps = (HashMap<String, String>, HashMap<String, String>);

/// Collect auto-registerable `stem -> relative` mappings from walked GGUFs.
/// Split parts other than `00001-of-N` are never added; split sets missing part 1 are returned
/// in the second map and logged when `log_orphans` is true (noevia#4265).
pub(super) fn collect_model_stems(models: &[Model], log_orphans: bool) -> Result<StemMaps, Error> {
    let mut stems = HashMap::new();
    stems
        .try_reserve(models.len())
        .map_err(|_| Error::Refused)?;
    let mut non_primary: HashMap<String, String> = HashMap::new();
    for model in models {
        let filename = model.relative.rsplit('/').next().ok_or(Error::Refused)?;
        if companion(filename, model.size) {
            continue;
        }
        let (base, part, _total) = shard(filename)?;
        let stem = if base.to_lowercase().ends_with(".gguf") {
            base.get(..base.len().saturating_sub(5))
                .ok_or(Error::Refused)?
        } else {
            &base
        };
        if part.is_some_and(|p| p != 1) {
            non_primary
                .entry(stem.to_owned())
                .or_insert_with(|| model.relative.clone());
            continue;
        }
        stems.insert(stem.to_owned(), model.relative.clone());
    }
    let mut orphans = HashMap::new();
    for (stem, rel) in non_primary {
        if !stems.contains_key(&stem) {
            if log_orphans {
                eprintln!(
                    "model-manager: skipping split model '{stem}' because part 1 (00001-of-N) is missing (found {rel})"
                );
            }
            orphans.insert(stem, rel);
        }
    }
    Ok((stems, orphans))
}

#[cfg(unix)]
pub(crate) fn file_identity(file: &std::fs::File) -> Result<(u64, u64), Error> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().map_err(|_| Error::Refused)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
pub(crate) fn file_identity(_file: &std::fs::File) -> Result<(u64, u64), Error> {
    Err(Error::Refused)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClaimReason {
    PrimaryModel,
    DraftOf(String),
    ProjectorOf(String),
    HeldName,
    HeldFile,
    Removed,
}

impl ClaimReason {
    #[cfg(feature = "native-safe-defaults")]
    pub(super) fn code(&self) -> Option<&'static str> {
        match self {
            Self::Removed => Some("operator_removed"),
            _ => None,
        }
    }

    #[cfg(feature = "native-safe-defaults")]
    pub(super) fn message(&self) -> String {
        match self {
            Self::PrimaryModel => "another settings section already uses this file".to_owned(),
            Self::DraftOf(sec) => format!("used as a draft by [{sec}]; add it manually"),
            Self::ProjectorOf(sec) => format!("used as a projector by [{sec}]; add it manually"),
            Self::HeldName => "section is held in models.held.ini".to_owned(),
            Self::HeldFile => "this model file is held in models.held.ini".to_owned(),
            Self::Removed => "section was removed by an operator".to_owned(),
        }
    }

    fn priority(&self) -> u8 {
        match self {
            Self::PrimaryModel => 5,
            Self::HeldName | Self::HeldFile => 4,
            Self::Removed => 3,
            Self::DraftOf(_) => 2,
            Self::ProjectorOf(_) => 1,
        }
    }
}

#[derive(Default)]
pub(crate) struct ClaimSet {
    pub(super) blocked_names: HashMap<String, ClaimReason>,
    pub(super) paths: HashMap<String, ClaimReason>,
    pub(super) ids: HashMap<(u64, u64), ClaimReason>,
}

impl ClaimSet {
    fn insert_path(&mut self, path: String, reason: ClaimReason) {
        self.paths
            .entry(path)
            .and_modify(|existing| {
                if reason.priority() > existing.priority() {
                    *existing = reason.clone();
                }
            })
            .or_insert(reason);
    }

    fn insert_id(&mut self, id: (u64, u64), reason: ClaimReason) {
        self.ids
            .entry(id)
            .and_modify(|existing| {
                if reason.priority() > existing.priority() {
                    *existing = reason.clone();
                }
            })
            .or_insert(reason);
    }

    pub(crate) fn reason_for_name(&self, name: &str) -> Option<&ClaimReason> {
        self.blocked_names.get(name)
    }

    pub(crate) fn reason_for_file(
        &self,
        canonical_rel: &str,
        target_id: Option<(u64, u64)>,
    ) -> Option<&ClaimReason> {
        let by_path = self.paths.get(canonical_rel);
        let by_id = target_id.and_then(|id| self.ids.get(&id));
        match (by_path, by_id) {
            (Some(a), Some(b)) => Some(if a.priority() >= b.priority() { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

/// Read `models.held.ini` through `access::Root` (openat2 RESOLVE_BENEATH, regular file,
/// INI_CAP). Fails closed (`Err(Error::Refused)`) on read/UTF-8/parse errors.
pub(crate) fn read_held_ini_from(
    root: &access::Root,
    budget: &mut Budget,
) -> Result<Option<ini::Ini>, Error> {
    let bytes = root.ini(removed::HELD_FILE, budget)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    let decoded = std::str::from_utf8(&bytes).map_err(|_| Error::Refused)?;
    let normalized = decoded.replace("\r\n", "\n").replace('\r', "\n");
    Ok(Some(ini::Ini::parse(&normalized, budget)?))
}

/// Read `models.removed.json` through `access::Root` (openat2 RESOLVE_BENEATH, regular file,
/// INI_CAP). Fails closed (`Err(Error::Refused)`) on read/UTF-8/JSON errors.
pub(crate) fn read_removed_from(
    root: &access::Root,
    budget: &mut Budget,
) -> Result<removed::RemovedStore, Error> {
    let bytes = root.ini(removed::REMOVED_FILE, budget).inspect_err(|_| {
        eprintln!(
            "model-manager: {} could not be read or exceeds INI_CAP; refusing (delete or rename {} to recover)",
            removed::REMOVED_FILE,
            removed::REMOVED_FILE
        );
    })?;
    removed::RemovedStore::parse(&bytes)
}

/// Populate `set` with entries from `models.held.ini` and `models.removed.json` (noevia#4265,
/// reused by `GET /api/v1/models` for noevia#3506).
pub(crate) fn populate_held_removed_claims(
    set: &mut ClaimSet,
    models_root: Option<&access::Root>,
    held: Option<&ini::Ini>,
    removed: &removed::RemovedStore,
    strict_paths: bool,
    budget: &mut Budget,
) -> Result<(), Error> {
    if let Some(held_ini) = held {
        for hname in held_ini.names() {
            set.blocked_names
                .entry(hname.to_owned())
                .or_insert(ClaimReason::HeldName);
            let items = held_ini.items(hname, budget)?.unwrap_or_default();
            for (key, value) in &items {
                if !CLAIM_KEYS.iter().any(|ck| key.eq_ignore_ascii_case(ck))
                    || value.trim().is_empty()
                {
                    continue;
                }
                match removed::normalize_claim_path(value) {
                    None => {
                        if strict_paths {
                            return Err(Error::Refused);
                        }
                    }
                    Some((norm, in_models)) => {
                        set.insert_path(norm.clone(), ClaimReason::HeldFile);
                        if in_models {
                            if let Some(root) = models_root {
                                if let Some(f) = root.file(&norm, false, budget)? {
                                    if let Ok(id) = file_identity(&f) {
                                        set.insert_id(id, ClaimReason::HeldFile);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    for entry in &removed.entries {
        set.blocked_names
            .entry(entry.name.clone())
            .or_insert(ClaimReason::Removed);
        for f in &entry.files {
            if !f.path.is_empty() {
                set.insert_path(f.path.clone(), ClaimReason::Removed);
            }
            if let (Some(d), Some(i)) = (f.dev, f.ino) {
                set.insert_id((d, i), ClaimReason::Removed);
            }
        }
    }
    Ok(())
}

impl Files {
    pub(super) fn read_held_ini(&self, budget: &mut Budget) -> Result<Option<ini::Ini>, Error> {
        read_held_ini_from(&self.ini_root, budget)
    }

    pub(super) fn read_removed(&self, budget: &mut Budget) -> Result<removed::RemovedStore, Error> {
        read_removed_from(&self.ini_root, budget)
    }

    /// Build the unified claim set shared by `GET /api/v1/sections` (`unregistered`) and
    /// `POST /api/v1/sections/{name}/safe-defaults` (noevia#4265).
    /// When `strict_paths` is true (safe-defaults), malformed/traversal paths in INI claim keys
    /// fail closed with `Err(Error::Refused)`.
    pub(super) fn build_claim_set(
        &self,
        parsed: &ini::Ini,
        held: Option<&ini::Ini>,
        removed: &removed::RemovedStore,
        stems: &HashMap<String, String>,
        strict_paths: bool,
        budget: &mut Budget,
    ) -> Result<ClaimSet, Error> {
        let mut set = ClaimSet::default();
        for section in parsed.names() {
            let items = parsed.items(section, budget)?.unwrap_or_default();
            let mut saw_external = false;
            let mut resolved_existing = false;
            for (key, value) in &items {
                if value.trim().is_empty() {
                    continue;
                }
                let is_primary = key.eq_ignore_ascii_case("model") || key.eq_ignore_ascii_case("m");
                let is_draft_key = key.eq_ignore_ascii_case("model-draft")
                    || key.eq_ignore_ascii_case("md")
                    || key.eq_ignore_ascii_case("spec-draft-model");
                let is_mmproj_key = key.eq_ignore_ascii_case("mmproj");
                if !is_primary && !is_draft_key && !is_mmproj_key {
                    continue;
                }
                let reason = if is_primary {
                    ClaimReason::PrimaryModel
                } else if is_draft_key {
                    ClaimReason::DraftOf(section.to_owned())
                } else {
                    ClaimReason::ProjectorOf(section.to_owned())
                };
                match removed::normalize_claim_path(value) {
                    None => {
                        if strict_paths {
                            return Err(Error::Refused);
                        }
                    }
                    Some((norm, false)) => {
                        // External path (e.g. /library/...): record normalized path; do not abort
                        // the scan for later sections.
                        set.insert_path(norm, reason);
                        if is_primary {
                            saw_external = true;
                        }
                    }
                    Some((rel, true)) => {
                        let opened = self.models.file(&rel, false, budget)?;
                        set.insert_path(rel, reason.clone());
                        if let Some(f) = opened.as_ref() {
                            if let Ok(id) = file_identity(f) {
                                set.insert_id(id, reason);
                            }
                            if is_primary {
                                resolved_existing = true;
                            }
                        }
                    }
                }
            }
            if !saw_external && !resolved_existing {
                if let Some(stem_rel) = stems.get(section) {
                    if let Some((rel, true)) = removed::normalize_claim_path(stem_rel) {
                        let opened = self.models.file(&rel, false, budget)?;
                        set.insert_path(rel, ClaimReason::PrimaryModel);
                        if let Some(f) = opened.as_ref() {
                            if let Ok(id) = file_identity(f) {
                                set.insert_id(id, ClaimReason::PrimaryModel);
                            }
                        }
                    }
                }
            }
        }
        populate_held_removed_claims(
            &mut set,
            Some(&self.models),
            held,
            removed,
            strict_paths,
            budget,
        )?;
        Ok(set)
    }
}

fn valid_name(name: &str) -> bool {
    let name = name.strip_suffix('\n').unwrap_or(name);
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-+".contains(&c))
}
impl Read for Files {
    fn response(&self, name: Option<&str>, defaults: bool) -> Result<Vec<u8>, Error> {
        let mut budget = Budget::default();
        if name.is_some_and(|n| !valid_name(n)) {
            return Err(Error::InvalidName);
        }
        let bytes = self.ini_root.ini(&self.ini_name, &mut budget)?;
        let decoded = std::str::from_utf8(&bytes).map_err(|_| Error::Refused)?;
        // Path.read_text uses universal newline decoding; revision still hashes raw bytes.
        let normalized = decoded.replace("\r\n", "\n").replace('\r', "\n");
        let text = normalized.as_str();
        let parsed = ini::Ini::parse(text, &mut budget)?;
        let current = match name {
            Some(name) => parsed.items(name, &mut budget)?,
            None => None,
        };
        let mut models = Vec::new();
        if name.is_none() || defaults || current.is_none() {
            self.walk(".", 0, &mut models, &mut budget)?;
        }
        let mut stems = HashMap::new();
        stems
            .try_reserve(models.len())
            .map_err(|_| Error::Refused)?;
        for model in &models {
            let filename = model.relative.rsplit('/').next().ok_or(Error::Refused)?;
            if companion(filename, model.size) {
                continue;
            }
            let (base, _, _) = shard(filename)?;
            let stem = if base.to_lowercase().ends_with(".gguf") {
                base.get(..base.len().saturating_sub(5))
                    .ok_or(Error::Refused)?
            } else {
                &base
            };
            stems.insert(stem.to_owned(), model.relative.clone());
        }
        let (auto_stems, _orphans) = collect_model_stems(&models, true)?;
        budget.charge(include_str!("schema.json").len() + 128)?;
        let revision = format!("{:x}", Sha256::digest(&bytes));
        let response = if let Some(name) = name {
            let (values, extras, hints) = if defaults || current.is_none() {
                let empty = Vec::new();
                let items = current.as_ref().unwrap_or(&empty);
                let relative = self.resolve(name, items, &stems, &mut budget)?;
                let (values, hints) = self.defaults(name, items, relative, &mut budget)?;
                (values, String::new(), hints)
            } else {
                let mut form = serde_json::Map::new();
                let mut extras = String::new();
                for (key, value) in current.as_ref().ok_or(Error::Refused)? {
                    budget.charge(key.len() + value.len() + 8)?;
                    if kind(key).is_some() {
                        form.insert(key.clone(), Value::String(value.clone()));
                    } else {
                        if !extras.is_empty() {
                            extras.push('\n');
                        }
                        extras.push_str(key);
                        extras.push_str(" = ");
                        extras.push_str(value);
                    }
                }
                (Value::Object(form), extras, Vec::new())
            };
            json!({"name":name,"exists":current.is_some(),"values":values,"extras":extras,"hints":hints,"revision":revision,"schema":schema()?})
        } else {
            let mut rows = Vec::new();
            let mut claimed = HashSet::new();
            let mut names = HashSet::new();
            claimed
                .try_reserve(ini::MAX_SECTIONS)
                .map_err(|_| Error::Refused)?;
            names
                .try_reserve(ini::MAX_SECTIONS)
                .map_err(|_| Error::Refused)?;
            for name in parsed.names() {
                budget.work()?;
                let items = parsed.items(name, &mut budget)?.ok_or(Error::Refused)?;
                budget.charge(name.len().saturating_mul(5) + 64)?;
                let matched = self.resolve(name, &items, &stems, &mut budget)?;
                let cli = ini::cli(name, &items, kind)?;
                budget.charge(
                    name.len()
                        + cli.len()
                        + items
                            .iter()
                            .map(|(k, v)| k.len() + v.len() + 8)
                            .sum::<usize>()
                        + matched.as_ref().map_or(0, String::len)
                        + 128,
                )?;
                if let Some(file) = &matched {
                    claimed.insert(file.clone());
                }

                names.insert(name);
                rows.try_reserve(1).map_err(|_| Error::Refused)?;
                rows.push(json!({"name":name,"items":items,"hasFile":matched.is_some(),"file":matched,"cli":cli}));
            }
            // noevia#4265: read models.held.ini and models.removed.json once via access::Root
            // (fail closed on read/parse error) and reuse the exact same ClaimSet + GGUF draft
            // check as safe-defaults so the client poller never POSTs for a file that will 400/409.
            let held_ini = self.read_held_ini(&mut budget)?;
            let removed_store = self.read_removed(&mut budget)?;
            let claim_set = self.build_claim_set(
                &parsed,
                held_ini.as_ref(),
                &removed_store,
                &auto_stems,
                false,
                &mut budget,
            )?;
            let mut unregistered = Vec::new();
            for (stem, relative) in auto_stems {
                if names.contains(stem.as_str())
                    || claim_set.reason_for_name(stem.as_str()).is_some()
                    || claimed.contains(&relative)
                {
                    continue;
                }
                let opened = self.models.file(&relative, false, &mut budget)?;
                let target_id = opened.as_ref().and_then(|f| file_identity(f).ok());
                if claim_set.reason_for_file(&relative, target_id).is_some() {
                    continue;
                }
                if let Some(file) = opened {
                    if defaults::is_draft_or_mtp_gguf(file, &budget)? {
                        continue;
                    }
                }
                budget.charge(stem.len() + 8)?;
                unregistered.try_reserve(1).map_err(|_| Error::Refused)?;
                unregistered.push(stem);
            }
            unregistered.sort();
            budget.charge(text.len())?;
            json!({"revision":revision,"schema":schema()?,"sections":rows,"unregistered":unregistered,"backups":self.backups(&mut budget)?,"raw":text})
        };
        budget.work()?;
        encode(&response)
    }
}

#[cfg(test)]
mod tests;
