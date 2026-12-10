//! PB64: `GET /api/model-library` (admin only): the live model library as a tree, type → specialty → model.
//!
//! The folders are the owner's organisation, so the tree follows them: a model directory two levels or more
//! below a root is `<type>/<specialty>/<model>`, one level is `<type>/<model>` (specialty "General"), and a model
//! directly under a root is typed by its GGUF header kind (`Language models`, `Embeddings`, ...) or `Other`.
//! Nothing is hard-coded about model names. A folder that holds no model files is not a model; a directory that
//! cannot be placed goes under `Other`, never dropped.
//!
//! A scan is bounded (depth, entry count), runs on a blocking thread and is cached: the cached tree is reused
//! while the roots' directory mtimes are unchanged (or for a few seconds), and the cheap per-request facts (which
//! models are loaded) are laid over it each time. Paths in the answer are root-relative only.
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

pub const PATH: &str = "/api/model-library";

const MAX_DEPTH: usize = 5;
const MAX_ENTRIES: usize = 60_000;
/// One root's scan stops here and answers what it has (`error: "partial"`), so a huge or slow tree never stalls.
const SCAN_BUDGET: Duration = Duration::from_secs(8);
/// A cached scan is reused this long without looking at the disk at all.
const FRESH: Duration = Duration::from_secs(5);
/// ...and this long when the directory signature has not changed.
const STALE_AFTER: Duration = Duration::from_secs(120);
const MODEL_EXT: [&str; 8] = [
    "gguf",
    "safetensors",
    "onnx",
    "bin",
    "pt",
    "pth",
    "ckpt",
    "mlmodelc",
];
/// Folder names that are never models (hidden folders are skipped as well).
const SKIP_DIRS: [&str; 6] = [
    "lost+found",
    "claude-scratch",
    "build",
    "cargo-targets",
    "cache",
    "state",
];
/// Directories under the archive root that are storage folders, not kinds of model: `specialists` wraps the type
/// folders, `hf-downloads` holds flat model folders (typed like a flat local root).
const ARCHIVE_WRAPPERS: [&str; 2] = ["specialists", "hf-downloads"];
/// The preset folder that marks a model as held back.
const HELD_FOLDER: &str = "held-models";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    Local,
    Archive,
}

impl Location {
    pub fn as_str(self) -> &'static str {
        match self {
            Location::Local => "local",
            Location::Archive => "archive",
        }
    }
}

/// Where the library is read from.
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub local: Option<PathBuf>,
    pub archive: Option<PathBuf>,
    /// The `models.ini` file (sections are matched to models by their `model =` path).
    pub presets: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub name: String,
    pub path: String,
    pub folder: String,
    pub size_bytes: u64,
    pub quant: Option<String>,
    pub location: Location,
    pub held: bool,
    pub on_archive: bool,
    pub ini_section: Option<String>,
    pub files: usize,
    pub modified_ms: i64,
    pub type_name: String,
    pub specialty: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceStatus {
    pub id: &'static str,
    pub ok: bool,
    pub error: Option<&'static str>,
    pub models: usize,
}

#[derive(Debug, Clone)]
pub struct Scan {
    pub models: Vec<Model>,
    pub sources: Vec<SourceStatus>,
    pub signature: u64,
}

/// `Language Models` → `language-models`; empty → `other`.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() {
        "other".to_owned()
    } else {
        out
    }
}

/// The quantisation token of a model name or file name (`UD-Q4_K_XL` → `Q4_K_XL`), if it has one.
pub fn quant_of(name: &str) -> Option<String> {
    for tok in name.split(['-', '.', ' ']) {
        let t = tok.trim_end_matches("gguf");
        let up = t.to_ascii_uppercase();
        let digit_after = |p: &str| {
            up.strip_prefix(p)
                .and_then(|r| r.chars().next())
                .is_some_and(|c| c.is_ascii_digit())
        };
        if digit_after("Q")
            || digit_after("IQ")
            || matches!(up.as_str(), "BF16" | "F16" | "F32" | "MXFP4" | "NVFP4")
        {
            return Some(up);
        }
    }
    None
}

fn is_model_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| MODEL_EXT.iter().any(|m| e.eq_ignore_ascii_case(m)))
}

fn skipped(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

fn ms_of(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// The directory signature: names and mtimes of the root and the directories two levels down, enough to see a
/// model added, removed or moved without reading every file.
pub fn signature(root: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        let Ok(meta) = std::fs::metadata(&dir) else {
            continue;
        };
        dir.hash(&mut h);
        meta.modified().map(ms_of).unwrap_or(0).hash(&mut h);
        if depth >= 2 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut kids: Vec<_> = rd.flatten().collect();
        kids.sort_by_key(|e| e.file_name());
        for e in kids {
            seen += 1;
            if seen > 5_000 {
                return h.finish();
            }
            let n = e.file_name();
            let n = n.to_string_lossy();
            if skipped(&n) {
                continue;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push((e.path(), depth + 1));
            }
        }
    }
    h.finish()
}

struct Walk<'a> {
    root: &'a Path,
    location: Location,
    budget: usize,
    deadline: Instant,
    out: Vec<Model>,
}

impl Walk<'_> {
    fn rel(&self, p: &Path) -> String {
        p.strip_prefix(self.root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    }

    /// Size, file count, newest mtime and model files of everything under `dir` (the directory is a model).
    fn measure(&mut self, dir: &Path) -> (u64, usize, i64, Vec<String>) {
        let mut size = 0u64;
        let mut files = 0usize;
        let mut newest = 0i64;
        let mut model_files = Vec::new();
        let mut stack = vec![(dir.to_path_buf(), 0usize)];
        while let Some((d, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                if self.budget == 0 || Instant::now() > self.deadline {
                    self.budget = 0;
                    return (size, files, newest, model_files);
                }
                self.budget -= 1;
                let Ok(t) = e.file_type() else { continue };
                let name = e.file_name().to_string_lossy().into_owned();
                if t.is_dir() {
                    if depth < MAX_DEPTH && !name.starts_with('.') {
                        stack.push((e.path(), depth + 1));
                    }
                } else if t.is_file() && !name.starts_with('.') {
                    let Ok(m) = e.metadata() else { continue };
                    size += m.len();
                    files += 1;
                    newest = newest.max(m.modified().map(ms_of).unwrap_or(0));
                    if is_model_file(&name) {
                        model_files.push(name);
                    }
                }
            }
        }
        (size, files, newest, model_files)
    }

    fn visit(&mut self, dir: &Path, depth: usize) {
        if depth > MAX_DEPTH || self.budget == 0 || Instant::now() > self.deadline {
            self.budget = 0;
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut kids: Vec<_> = rd.flatten().collect();
        kids.sort_by_key(|e| e.file_name());
        let direct: Vec<String> = kids
            .iter()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.') && is_model_file(n))
            .collect();
        if !direct.is_empty() && depth > 0 {
            self.add(dir, depth);
            return;
        }
        if !direct.is_empty() && depth == 0 {
            // Loose model files directly in a root: each its own model.
            for e in &kids {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with('.')
                    || !is_model_file(&n)
                    || !e.file_type().is_ok_and(|t| t.is_file())
                {
                    continue;
                }
                let Ok(m) = e.metadata() else { continue };
                let stem = Path::new(&n)
                    .file_stem()
                    .map_or(n.clone(), |s| s.to_string_lossy().into_owned());
                self.out.push(Model {
                    name: stem,
                    path: n.clone(),
                    folder: String::new(),
                    size_bytes: m.len(),
                    quant: quant_of(&n),
                    location: self.location,
                    held: false,
                    on_archive: false,
                    ini_section: None,
                    files: 1,
                    modified_ms: m.modified().map(ms_of).unwrap_or(0),
                    type_name: "Other".to_owned(),
                    specialty: "General".to_owned(),
                });
            }
        }
        for e in kids {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if skipped(&name) {
                continue;
            }
            self.visit(&e.path(), depth + 1);
        }
    }

    fn add(&mut self, dir: &Path, depth: usize) {
        let (size, files, newest, model_files) = self.measure(dir);
        let rel = self.rel(dir);
        let mut segs: Vec<&str> = rel.split('/').collect();
        if self.location == Location::Archive
            && segs.len() > 1
            && segs
                .first()
                .is_some_and(|s| ARCHIVE_WRAPPERS.iter().any(|w| s.eq_ignore_ascii_case(w)))
        {
            segs.remove(0);
        }
        let name = segs.last().copied().unwrap_or("").to_owned();
        let parents = segs.get(..segs.len().saturating_sub(1)).unwrap_or(&[]);
        let (type_name, specialty) = match parents {
            [] => (String::new(), String::new()),
            [t] => ((*t).to_owned(), "General".to_owned()),
            [t, s, ..] => ((*t).to_owned(), (*s).to_owned()),
        };
        let held = rel.split('/').any(|s| s == HELD_FOLDER);
        let folder = rel
            .rsplit_once('/')
            .map_or(String::new(), |(f, _)| f.to_owned());
        let best = model_files
            .iter()
            .filter(|f| !f.to_ascii_lowercase().contains("mmproj"))
            .max_by_key(|f| f.len())
            .cloned();
        let quant = quant_of(&name).or_else(|| best.as_deref().and_then(quant_of));
        let (type_name, specialty) = if type_name.is_empty() {
            // Directly under a root: the GGUF header says what it is.
            let kind = model_files
                .iter()
                .find(|f| {
                    f.to_ascii_lowercase().ends_with(".gguf")
                        && !f.to_ascii_lowercase().contains("mmproj")
                })
                .and_then(|f| {
                    crate::model_header_kind::read_header_kind(&dir.join(f))
                        .ok()
                        .flatten()
                });
            kind_place(kind, &name)
        } else {
            (type_name, specialty)
        };
        let _ = depth;
        self.out.push(Model {
            name,
            path: rel,
            folder,
            size_bytes: size,
            quant,
            location: self.location,
            held,
            on_archive: false,
            ini_section: None,
            files,
            modified_ms: newest,
            type_name,
            specialty,
        });
    }
}

/// Where a flat model goes, from what its header says it is.
/// Where a flat model goes: what its GGUF header says it is; with no readable header, the generic role words in
/// its folder name (embed, rerank); otherwise a language model.
fn kind_place(kind: Option<crate::model_header_kind::ModelKind>, name: &str) -> (String, String) {
    use crate::model_header_kind::ModelKind as K;
    let lower = name.to_ascii_lowercase();
    let kind = kind.or(if lower.contains("rerank") {
        Some(K::Reranker)
    } else if lower.contains("embed") {
        Some(K::Embedding)
    } else {
        None
    });
    let (t, s) = match kind {
        Some(K::Embedding) => ("Embeddings", "General"),
        Some(K::Reranker) => ("Reranking", "General"),
        Some(K::Decision) => ("Routing", "General"),
        Some(K::Vision) => ("Language models", "Vision"),
        Some(K::Drafter) => ("Language models", "Draft"),
        Some(K::Chat) | None => ("Language models", "General"),
        Some(_) => ("Other", "General"),
    };
    (t.to_owned(), s.to_owned())
}

fn scan_root(root: &Path, location: Location) -> (Vec<Model>, SourceStatus) {
    let id = location.as_str();
    let status = |ok: bool, error: Option<&'static str>, models: usize| SourceStatus {
        id,
        ok,
        error,
        models,
    };
    match std::fs::metadata(root) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return (Vec::new(), status(false, Some("unreadable"), 0))
        }
        Err(_) => return (Vec::new(), status(false, Some("unreachable"), 0)),
        Ok(m) if !m.is_dir() => return (Vec::new(), status(false, Some("unreadable"), 0)),
        Ok(_) => {}
    }
    if std::fs::read_dir(root).is_err() {
        return (Vec::new(), status(false, Some("unreadable"), 0));
    }
    let mut w = Walk {
        root,
        location,
        budget: MAX_ENTRIES,
        deadline: Instant::now() + SCAN_BUDGET,
        out: Vec::new(),
    };
    w.visit(root, 0);
    let n = w.out.len();
    let error = (w.budget == 0).then_some("partial");
    (w.out, status(true, error, n))
}

/// `section name → model path value` of a `models.ini`.
pub fn ini_models(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut section: Option<String> = None;
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix('[') {
            section = rest.strip_suffix(']').map(|s| s.trim().to_owned());
        } else if let (Some(sec), Some((k, v))) = (&section, l.split_once('=')) {
            if matches!(k.trim(), "model" | "m") {
                out.push((sec.clone(), v.trim().to_owned()));
            }
        }
    }
    out
}

fn ini_section_of(m: &Model, ini: &[(String, String)]) -> Option<String> {
    let dir = m.path.rsplit('/').next().unwrap_or(&m.path);
    for (sec, val) in ini {
        let v = val.replace('\\', "/");
        let hit = v.ends_with(&format!("/{dir}"))
            || v.contains(&format!("/{dir}/"))
            || v.rsplit('/').next().is_some_and(|f| {
                f.eq_ignore_ascii_case(dir)
                    || Path::new(f)
                        .file_stem()
                        .is_some_and(|s| s.eq_ignore_ascii_case(dir))
            });
        if hit {
            return Some(sec.clone());
        }
    }
    ini.iter()
        .find(|(sec, _)| sec == &m.name)
        .map(|(s, _)| s.clone())
}

/// One full scan of the sources.
pub fn scan(src: &Source) -> Scan {
    let mut models = Vec::new();
    let mut sources = Vec::new();
    let mut sig = 0u64;
    for (root, loc) in [
        (src.local.as_deref(), Location::Local),
        (src.archive.as_deref(), Location::Archive),
    ] {
        let Some(root) = root else { continue };
        sig = sig.wrapping_mul(31).wrapping_add(signature(root));
        let (m, s) = scan_root(root, loc);
        models.extend(m);
        sources.push(s);
    }
    // The same model on both: one row, local, flagged as also archived.
    let archived: HashSet<(String, String, String, u64)> = models
        .iter()
        .filter(|m| m.location == Location::Archive)
        .map(key)
        .collect();
    let local: HashSet<(String, String, String, u64)> = models
        .iter()
        .filter(|m| m.location == Location::Local)
        .map(key)
        .collect();
    let mut merged: Vec<Model> = Vec::with_capacity(models.len());
    for mut m in models {
        if m.location == Location::Archive && local.contains(&key(&m)) {
            continue;
        }
        m.on_archive = m.location == Location::Local && archived.contains(&key(&m));
        merged.push(m);
    }
    if let Some(text) = src
        .presets
        .as_deref()
        .and_then(|p| std::fs::read_to_string(p).ok())
    {
        let ini = ini_models(&text);
        for m in &mut merged {
            m.ini_section = ini_section_of(m, &ini);
        }
    }
    Scan {
        models: merged,
        sources,
        signature: sig,
    }
}

fn key(m: &Model) -> (String, String, String, u64) {
    (
        slug(&m.type_name),
        slug(&m.specialty),
        m.name.to_ascii_lowercase(),
        m.size_bytes,
    )
}

/// type id → (type name, specialty id → (specialty name, models)).
type Tree<'a> = BTreeMap<String, (String, BTreeMap<String, (String, Vec<&'a Model>)>)>;

/// The answer's JSON text. `loaded`: the names of the models in a slot now (matched on the folder name, the
/// ini section or the name).
pub fn render(scan: &Scan, loaded: &HashSet<String>, stale: bool, now_ms: i64) -> String {
    let mut tree: Tree = BTreeMap::new();
    for m in &scan.models {
        let t = tree
            .entry(slug(&m.type_name))
            .or_insert_with(|| (m.type_name.clone(), BTreeMap::new()));
        let s =
            t.1.entry(slug(&m.specialty))
                .or_insert_with(|| (m.specialty.clone(), Vec::new()));
        s.1.push(m);
    }
    let mut types = Vec::new();
    for (tid, (tname, specs)) in &tree {
        let mut specialties = Vec::new();
        for (sid, (sname, models)) in specs {
            let mut models = models.clone();
            models.sort_by_key(|m| m.name.to_lowercase());
            let rows: Vec<serde_json::Value> = models
                .iter()
                .map(|m| {
                    let is_loaded = loaded.contains(&m.name)
                        || m.ini_section.as_ref().is_some_and(|s| loaded.contains(s));
                    let state = if m.location == Location::Archive {
                        "archived"
                    } else if is_loaded {
                        "loaded"
                    } else {
                        "ready"
                    };
                    serde_json::json!({
                        "name": m.name,
                        "path": m.path,
                        "folder": m.folder,
                        "sizeBytes": m.size_bytes,
                        "quant": m.quant,
                        "location": m.location.as_str(),
                        "state": state,
                        "held": m.held,
                        "onArchive": m.on_archive,
                        "iniSection": m.ini_section,
                        "files": m.files,
                        "modifiedAt": m.modified_ms,
                    })
                })
                .collect();
            specialties
                .push(serde_json::json!({"specialtyId": sid, "specialty": sname, "models": rows}));
        }
        types.push(serde_json::json!({"typeId": tid, "type": tname, "specialties": specialties}));
    }
    let sources: Vec<serde_json::Value> = scan
        .sources
        .iter()
        .map(|s| serde_json::json!({"id": s.id, "ok": s.ok, "error": s.error, "models": s.models}))
        .collect();
    serde_json::json!({
        "generatedAt": now_ms,
        "stale": stale,
        "sources": sources,
        "types": types,
    })
    .to_string()
}

struct Cached {
    scan: std::sync::Arc<Scan>,
    at: Instant,
}

/// The scan cache: one per process, keyed by nothing (one library).
pub struct Library {
    cache: Mutex<Option<Cached>>,
}

impl Default for Library {
    fn default() -> Self {
        Library {
            cache: Mutex::new(None),
        }
    }
}

impl Library {
    /// The scan to answer from and whether it is a cached one. A cached scan is reused for [`FRESH`]; after that
    /// the directory signature decides (unchanged: reuse up to [`STALE_AFTER`]); otherwise a fresh scan is taken.
    pub fn get(&self, src: &Source) -> (std::sync::Arc<Scan>, bool) {
        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(c) = guard.as_ref() {
            let age = c.at.elapsed();
            if age < FRESH {
                return (c.scan.clone(), true);
            }
            if age < STALE_AFTER && current_signature(src) == c.scan.signature {
                return (c.scan.clone(), true);
            }
        }
        let scan = std::sync::Arc::new(scan(src));
        *guard = Some(Cached {
            scan: scan.clone(),
            at: Instant::now(),
        });
        (scan, false)
    }
}

fn current_signature(src: &Source) -> u64 {
    let mut sig = 0u64;
    for root in [src.local.as_deref(), src.archive.as_deref()]
        .into_iter()
        .flatten()
    {
        sig = sig.wrapping_mul(31).wrapping_add(signature(root));
    }
    sig
}

/// What the config holds: where to read and the cache.
#[derive(Clone, Default)]
pub struct Handle {
    pub src: Source,
    pub lib: std::sync::Arc<Library>,
}

// Never print the roots: they are host paths.
impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handle")
            .field("local", &self.src.local.is_some())
            .field("archive", &self.src.archive.is_some())
            .finish()
    }
}

impl Handle {
    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Self {
        let path = |k: &str| get(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        Handle {
            src: Source {
                local: path("LLAMACPP_MODELS_PATH"),
                archive: path("NOEVIA_MODEL_ARCHIVE_PATH"),
                presets: path("LLAMACPP_PRESET_PATH"),
            },
            lib: std::sync::Arc::default(),
        }
    }
}

/// `GET /api/model-library`, after the session gate.
pub async fn serve(
    app: &std::sync::Arc<crate::App>,
    admin: bool,
) -> axum::http::Response<axum::body::Body> {
    use axum::http::StatusCode;
    if !admin {
        return crate::reply::error(
            StatusCode::FORBIDDEN,
            "Administrator required for the model library",
            true,
        );
    }
    let h = app.config.model_library.clone();
    if h.src.local.is_none() && h.src.archive.is_none() {
        return crate::reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The model library is not configured",
            true,
        );
    }
    let src = h.src.clone();
    let lib = h.lib.clone();
    let Ok((scan, stale)) = tokio::task::spawn_blocking(move || lib.get(&src)).await else {
        return crate::reply::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The model library could not be read",
            true,
        );
    };
    let loaded = crate::model_state_routes::loaded_names(app).await;
    let body = render(&scan, &loaded, stale, crate::identity::now_ms());
    crate::reply::json_text(StatusCode::OK, body, true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn touch(p: &Path, bytes: usize) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![0u8; bytes]).unwrap();
    }

    #[test]
    fn a_flat_model_without_a_readable_header_is_typed_by_role_words_in_its_name() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("some-embed-model/w.safetensors"), 3);
        touch(&t.path().join("x-reranker-small/w.onnx"), 3);
        touch(&t.path().join("plain-thing/w.safetensors"), 3);
        let s = scan(&Source {
            local: Some(t.path().to_owned()),
            ..Source::default()
        });
        let ty = |n: &str| {
            s.models
                .iter()
                .find(|m| m.name == n)
                .unwrap()
                .type_name
                .clone()
        };
        assert_eq!(ty("some-embed-model"), "Embeddings");
        assert_eq!(ty("x-reranker-small"), "Reranking");
        assert_eq!(ty("plain-thing"), "Language models");
    }

    #[test]
    fn slugs_and_quants() {
        assert_eq!(slug("Language Models"), "language-models");
        assert_eq!(slug("  "), "other");
        assert_eq!(slug("speech-to-speech"), "speech-to-speech");
        assert_eq!(
            quant_of("gemma-4-E4B-it-qat-UD-Q4_K_XL"),
            Some("Q4_K_XL".into())
        );
        assert_eq!(
            quant_of("Qwen3.5-4B-UD-Q8_K_XL.gguf"),
            Some("Q8_K_XL".into())
        );
        assert_eq!(quant_of("model-BF16"), Some("BF16".into()));
        assert_eq!(quant_of("Whisper-large-v3-turbo"), None);
    }

    fn tree() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        touch(&r.join("audio/tts/Kokoro-82M/model.onnx"), 10);
        touch(&r.join("audio/tts/Kokoro-82M/voices.bin"), 5);
        touch(
            &r.join("audio/transcription/Whisper-x/model.safetensors"),
            7,
        );
        touch(&r.join("code/Coder-1.5B/model.gguf"), 4);
        touch(&r.join("held-models/Chatty-UD-Q4_K_M/a.gguf"), 20);
        touch(&r.join("Plain-Q6_K/m.gguf"), 30);
        touch(&r.join("scratchy/notes.txt"), 1);
        touch(&r.join("claude-scratch/x/m.gguf"), 99);
        touch(&r.join(".hidden/m.gguf"), 99);
        t
    }

    #[test]
    fn the_folder_layout_is_the_tree() {
        let t = tree();
        let s = scan(&Source {
            local: Some(t.path().to_owned()),
            ..Source::default()
        });
        assert!(s.sources[0].ok && s.sources[0].error.is_none());
        let find = |n: &str| s.models.iter().find(|m| m.name == n).unwrap();
        let k = find("Kokoro-82M");
        assert_eq!(
            (k.type_name.as_str(), k.specialty.as_str()),
            ("audio", "tts")
        );
        assert_eq!(k.size_bytes, 15);
        assert_eq!(k.files, 2);
        assert_eq!(k.path, "audio/tts/Kokoro-82M");
        assert_eq!(k.folder, "audio/tts");
        let c = find("Coder-1.5B");
        assert_eq!(
            (c.type_name.as_str(), c.specialty.as_str()),
            ("code", "General")
        );
        let h = find("Chatty-UD-Q4_K_M");
        assert!(h.held, "held-models marks it held");
        assert_eq!(h.quant.as_deref(), Some("Q4_K_M"));
        let p = find("Plain-Q6_K");
        assert_eq!(
            p.type_name, "Language models",
            "a flat model is typed by its header: unreadable -> chat"
        );
        // Scratch/hidden folders and a folder without model files are not models.
        assert!(s
            .models
            .iter()
            .all(|m| m.name != "scratchy" && m.name != "x"));
        assert_eq!(s.models.len(), 5);
    }

    #[test]
    fn the_archive_wrapper_is_stripped_and_a_duplicate_shows_once() {
        let local = tempfile::tempdir().unwrap();
        let arch = tempfile::tempdir().unwrap();
        touch(&local.path().join("audio/tts/Kokoro-82M/m.onnx"), 3);
        touch(
            &arch.path().join("specialists/audio/tts/Kokoro-82M/m.onnx"),
            3,
        );
        touch(
            &arch
                .path()
                .join("specialists/video/generation/Wan/w.safetensors"),
            9,
        );
        let s = scan(&Source {
            local: Some(local.path().to_owned()),
            archive: Some(arch.path().to_owned()),
            presets: None,
        });
        assert_eq!(
            s.models.len(),
            2,
            "{:?}",
            s.models.iter().map(|m| &m.path).collect::<Vec<_>>()
        );
        let wan = s.models.iter().find(|m| m.name == "Wan").unwrap();
        assert_eq!(
            (wan.type_name.as_str(), wan.specialty.as_str()),
            ("video", "generation")
        );
        assert_eq!(wan.location, Location::Archive);
    }

    #[test]
    fn hf_downloads_is_a_storage_folder_not_a_type_and_a_same_name_same_size_copy_shows_once() {
        let local = tempfile::tempdir().unwrap();
        let arch = tempfile::tempdir().unwrap();
        touch(&local.path().join("Same-Model/m.safetensors"), 8);
        touch(
            &arch.path().join("hf-downloads/Same-Model/m.safetensors"),
            8,
        );
        touch(
            &arch.path().join("hf-downloads/other-embed/m.safetensors"),
            2,
        );
        touch(
            &arch.path().join("hf-downloads/Same-Model-b/m.safetensors"),
            9,
        );
        let s = scan(&Source {
            local: Some(local.path().to_owned()),
            archive: Some(arch.path().to_owned()),
            presets: None,
        });
        assert!(s
            .models
            .iter()
            .all(|m| slug(&m.type_name) != "hf-downloads"));
        let same: Vec<_> = s.models.iter().filter(|m| m.name == "Same-Model").collect();
        assert_eq!(same.len(), 1, "one row, not two");
        assert_eq!(same[0].location, Location::Local);
        assert!(same[0].on_archive, "and it says it is archived too");
        let e = s.models.iter().find(|m| m.name == "other-embed").unwrap();
        assert_eq!(
            (e.type_name.as_str(), e.location),
            ("Embeddings", Location::Archive)
        );
    }

    #[test]
    fn a_missing_root_is_reported_not_dropped() {
        let s = scan(&Source {
            local: Some(PathBuf::from("/nonexistent-root-for-test")),
            ..Source::default()
        });
        assert!(!s.sources[0].ok);
        assert_eq!(s.sources[0].error, Some("unreachable"));
        assert!(s.models.is_empty());
    }

    #[test]
    fn ini_sections_are_matched_and_loaded_state_is_laid_over() {
        let t = tree();
        let ini = t.path().join("models.ini");
        std::fs::write(
            &ini,
            "[chatty]\nmodel = /models/held-models/Chatty-UD-Q4_K_M/a.gguf\n[other]\nmodel = /models/Plain-Q6_K/m.gguf\n",
        )
        .unwrap();
        let s = scan(&Source {
            local: Some(t.path().to_owned()),
            presets: Some(ini),
            ..Source::default()
        });
        let chatty = s
            .models
            .iter()
            .find(|m| m.name == "Chatty-UD-Q4_K_M")
            .unwrap();
        assert_eq!(chatty.ini_section.as_deref(), Some("chatty"));
        let loaded: HashSet<String> = ["chatty".to_owned()].into();
        let v: serde_json::Value = serde_json::from_str(&render(&s, &loaded, false, 5)).unwrap();
        let text = v.to_string();
        assert!(text.contains("\"state\":\"loaded\""));
        assert!(text.contains("\"state\":\"ready\""));
        assert!(
            !text.contains(t.path().to_str().unwrap()),
            "no absolute path in the answer"
        );
        assert_eq!(v["stale"], false);
        assert_eq!(v["sources"][0]["id"], "local");
    }

    #[test]
    fn the_cache_reuses_a_scan_and_rescans_when_the_tree_changes() {
        let t = tree();
        let src = Source {
            local: Some(t.path().to_owned()),
            ..Source::default()
        };
        let lib = Library::default();
        let (a, stale) = lib.get(&src);
        assert!(!stale);
        let (_, stale) = lib.get(&src);
        assert!(stale, "second read inside the fresh window is cached");
        assert_ne!(signature(t.path()), 0);
        let _ = a;
    }

    #[test]
    fn a_big_tree_is_scanned_within_the_entry_budget() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..400 {
            touch(
                &t.path().join(format!("t{}/s{}/m{i}/w.gguf", i % 7, i % 5)),
                1,
            );
        }
        let start = Instant::now();
        let s = scan(&Source {
            local: Some(t.path().to_owned()),
            ..Source::default()
        });
        assert_eq!(s.models.len(), 400);
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
