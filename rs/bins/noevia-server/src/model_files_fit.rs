//! noevia#3551: does a model's projector (`mmproj`) file fit its text model?
//!
//! llama.cpp refuses to load a vision/audio model whose projector output size differs from the text
//! model's input embedding size ("mismatch between text model (n_embd = 2560) and mmproj (n_embd = 2048)").
//! The router forgets such a failure on a restart or preset reload and knows nothing before the first
//! try, so the installed list offered the model anyway. This module reads the two GGUF headers (never
//! tensor data) and answers [`Fit`]. It mirrors the engine's own rule (`tools/mtmd/mtmd.cpp`,
//! `mtmd_model::n_mmproj_embd`) only for the projector types below, reading the same tensor the engine
//! reads; anything else, a file the front cannot see, or a header it cannot read is [`Fit::Unknown`],
//! and Unknown never hides a model.
//!
//! - `qwen3vl_merger`: the engine's `mm_1_b` is the file tensor `mm.2.bias` (`TN_LLAVA_PROJ`, index 2), so
//!   `mm.2.bias` ne[0] (else `mm.2.weight` ne[1]) times (1 + deepstack layers). Deepstack layers are
//!   counted the way the engine does (`mtmd-model.cpp`, `has_deepstack()`): the distinct `v.deepstack.<i>.*`
//!   tensors. Real projectors carry the flags as a bool array the gguf reader only samples, so the
//!   `n_deepstack_layers` key is used only when a file states it.
//! - `gemma4v` / `gemma4uv`: `mm.input_projection.weight` ne[1]; `gemma4a` / `gemma4ua`:
//!   `mm.a.input_projection.weight` ne[1].
//! - `mlp`, `pixtral`: `mm.2.weight` ne[1].
//!
//! Each projector kind is read from its own tensors only. Every other type (`granite4_vision`, which the
//! engine sizes as blocks x projection_dim, a new audio type beside a Qwen vision side, ...) is Unknown.
//!
//! Speed: the answer is cached per model on the two files' (path, size, mtime) only, so a models.ini edit
//! does not re-read anything; Ok and Mismatch hold until a file changes, Unknown for 60 s only (a network
//! mount may come back). The text side's input size is cached per text file and read from the first KV
//! pairs only (the tokenizer and tensor info are never read). The preset text is the caller's: this module
//! never reads or hashes models.ini. Chat routing reads [`cached_mismatch`], a map lookup.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use gguf::{Raw, ReadLimits, Value};

use crate::model_sizing::Sizing;

/// The `loadProblem` an installed row carries when the projector cannot fit.
pub(crate) const PROJECTOR_MISMATCH: &str = "projector_mismatch";

const UNKNOWN_TTL: Duration = Duration::from_secs(60);

/// Header reads are bounded: a few MB at most for real files.
const LIMITS: ReadLimits = ReadLimits {
    header_bytes: 64 * 1024 * 1024,
    retained_string_bytes: 8 * 1024 * 1024,
    retained_values: 200_000,
    kv_count: 100_000,
    string_bytes: 200_000,
    key_bytes: 65_535,
};

/// Tensors whose shape the projector rule reads (`*` = every tensor with that prefix).
const WANTED: [&str; 5] = [
    "mm.2.bias",
    "mm.2.weight",
    "mm.input_projection.weight",
    "mm.a.input_projection.weight",
    "v.deepstack.*",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fit {
    /// No projector, or the sizes agree.
    Ok,
    /// The text model takes `text` values per token and the projector produces `projector`.
    Mismatch { text: u64, projector: u64 },
    /// Could not tell (file not visible, unreadable header, a projector type we do not model).
    Unknown(&'static str),
}

impl Fit {
    pub(crate) fn is_mismatch(&self) -> bool {
        matches!(self, Fit::Mismatch { .. })
    }
}

fn int(raw: &Raw, key: &str) -> Option<u64> {
    match raw.get(key)? {
        Value::Int(n) => u64::try_from(*n).ok(),
        _ => None,
    }
}

fn string<'a>(raw: &'a Raw, key: &str) -> Option<&'a str> {
    match raw.get(key)? {
        Value::Str(s) => Some(s.as_str()),
        _ => None,
    }
}

fn open(path: &Path) -> Result<std::fs::File, &'static str> {
    std::fs::File::open(path).map_err(|_| "file could not be opened")
}

/// The projector file: KV pairs plus the dimensions of the tensors [`WANTED`] names.
fn read_projector(path: &Path) -> Result<(Raw, Vec<gguf::TensorDims>), &'static str> {
    let (raw, dims) = gguf::read_raw_with_tensor_dims(open(path)?, Some(LIMITS), &WANTED)
        .map_err(|_| "header could not be read")?;
    // A tensor-info block cut short would undercount the deepstack layers: no verdict from it.
    if raw.contains_key("_error") || raw.contains_key("_tensor_params_error") {
        return Err("header is cut short");
    }
    Ok((raw, dims))
}

/// The text side's `n_embd_inp`: `{arch}.embedding_length` times (1 + `{arch}.n_deepstack_layers`).
/// Reads KV pairs only, and stops once the architecture and embedding length are known and the next key
/// is the deepstack count or the first tokenizer key (architecture keys come before the tokenizer's in
/// every GGUF writer; if a file ordered them otherwise the read just continues).
fn read_text_embd(path: &Path) -> Result<u64, &'static str> {
    let mut stop = |raw: &Raw, key: &str| -> bool {
        let Some(arch) = string(raw, "general.architecture") else {
            return false;
        };
        if int(raw, &format!("{arch}.embedding_length")).is_none() {
            return false;
        }
        key.starts_with("tokenizer.") || raw.contains_key(&format!("{arch}.n_deepstack_layers"))
    };
    let raw = gguf::read_raw_until(open(path)?, Some(LIMITS), &mut stop)
        .map_err(|_| "header could not be read")?;
    if raw.contains_key("_error") {
        return Err("header is cut short");
    }
    let arch = string(&raw, "general.architecture").ok_or("text model has no architecture")?;
    let embd = int(&raw, &format!("{arch}.embedding_length"))
        .ok_or("text model has no embedding length")?;
    let deep = int(&raw, &format!("{arch}.n_deepstack_layers")).unwrap_or(0);
    embd.checked_mul(1 + deep)
        .ok_or("text embedding size overflows")
}

fn dim(dims: &[gguf::TensorDims], name: &str, at: usize) -> Option<u64> {
    dims.iter()
        .find(|(n, _)| n == name)
        .and_then(|(_, ne)| ne.get(at).copied())
}

/// Deepstack layers of a Qwen3-VL style projector: a stated count, else the engine's own count of the
/// layers that have `v.deepstack.<i>.*` tensors.
fn deepstack(raw: &Raw, dims: &[gguf::TensorDims]) -> u64 {
    if let Some(n) = int(raw, "clip.vision.n_deepstack_layers") {
        return n;
    }
    dims.iter()
        .filter_map(|(name, _)| name.strip_prefix("v.deepstack.")?.split('.').next())
        .collect::<HashSet<_>>()
        .len() as u64
}

/// What one projector type produces per token, read from the tensor the engine reads.
fn projector_embd(kind: &str, raw: &Raw, dims: &[gguf::TensorDims]) -> Result<u64, &'static str> {
    match kind {
        "qwen3vl_merger" => {
            let out = dim(dims, "mm.2.bias", 0)
                .or_else(|| dim(dims, "mm.2.weight", 1))
                .ok_or("projector has no mm.2.bias")?;
            out.checked_mul(1 + deepstack(raw, dims))
                .ok_or("projector size overflows")
        }
        "gemma4v" | "gemma4uv" => dim(dims, "mm.input_projection.weight", 1)
            .ok_or("projector has no mm.input_projection.weight"),
        "gemma4a" | "gemma4ua" => dim(dims, "mm.a.input_projection.weight", 1)
            .ok_or("projector has no mm.a.input_projection.weight"),
        "mlp" | "pixtral" => dim(dims, "mm.2.weight", 1).ok_or("projector has no mm.2.weight"),
        _ => Err("projector type is not one we check"),
    }
}

/// The projector file against the text side's `want` (its `n_embd_inp`).
fn projector_fit(want: u64, mmproj: &Path) -> Fit {
    let (raw, dims) = match read_projector(mmproj) {
        Ok(found) => found,
        Err(why) => return Fit::Unknown(why),
    };
    let mut kinds: Vec<&str> = Vec::new();
    for key in [
        "clip.projector_type",
        "clip.vision.projector_type",
        "clip.audio.projector_type",
    ] {
        if let Some(k) = string(&raw, key) {
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
    }
    if kinds.is_empty() {
        return Fit::Unknown("projector has no type");
    }
    let mut unknown: Option<&'static str> = None;
    let mut wrong: Option<u64> = None;
    for kind in kinds {
        match projector_embd(kind, &raw, &dims) {
            Ok(n) if n != want => {
                wrong.get_or_insert(n);
            }
            Ok(_) => {}
            Err(why) => {
                unknown.get_or_insert(why);
            }
        }
    }
    match (wrong, unknown) {
        (Some(projector), _) => Fit::Mismatch {
            text: want,
            projector,
        },
        (None, Some(why)) => Fit::Unknown(why),
        (None, None) => Fit::Ok,
    }
}

/// The pure check on two GGUF files (headers only, uncached).
#[cfg(test)]
fn check_files(text: &Path, mmproj: &Path) -> Fit {
    match read_text_embd(text) {
        Ok(want) => projector_fit(want, mmproj),
        Err(why) => Fit::Unknown(why),
    }
}

/// The file's `general.architecture` (the first key of every GGUF writer; the read stops once it is
/// known, so a few hundred bytes are read, never the tokenizer or the tensors).
fn read_architecture(path: &Path) -> Result<String, &'static str> {
    let mut stop =
        |raw: &Raw, _key: &str| -> bool { string(raw, "general.architecture").is_some() };
    let raw = gguf::read_raw_until(open(path)?, Some(LIMITS), &mut stop)
        .map_err(|_| "header could not be read")?;
    string(&raw, "general.architecture")
        .map(str::to_owned)
        .ok_or("model has no architecture")
}

fn arch_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The last architecture seen for each model id (a map lookup: chat routing reads it on every turn).
fn model_arch() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The architecture of one GGUF file, cached on the file's (path, size, mtime). Blocking. `None`: the
/// header cannot be read (never a verdict).
pub(crate) fn architecture_of_file(path: &Path) -> Option<String> {
    let key = stamp(path)?;
    if let Ok(map) = arch_cache().lock() {
        if let Some(a) = map.get(&key) {
            return Some(a.clone());
        }
    }
    let arch = read_architecture(path).ok()?;
    if let Ok(mut map) = arch_cache().lock() {
        if map.len() > 512 {
            map.clear();
        }
        map.insert(key, arch.clone());
    }
    Some(arch)
}

/// The text model's architecture for one installed row: its router launch arguments, else the preset.
/// Blocking (a stat, and a header read on a cache miss).
pub(crate) fn architecture_of_row(sizing: &Sizing, row: &Row) -> Option<String> {
    let text = flag_value(&row.args, ["--model", "-m"])
        .map(str::to_owned)
        .or_else(|| row.preset_model.clone())?;
    let (path, _) = sizing.local_file_path(&text)?;
    let arch = architecture_of_file(&path);
    if let Ok(mut map) = model_arch().lock() {
        match &arch {
            Some(a) => {
                map.insert(row.name.clone(), a.clone());
            }
            None => {
                map.remove(&row.name);
            }
        }
    }
    arch
}

/// [`architecture_of_row`] for every row, on a blocking thread.
pub(crate) async fn architectures(
    sizing: &std::sync::Arc<Sizing>,
    rows: Vec<Row>,
) -> HashMap<String, Option<String>> {
    let sizing = std::sync::Arc::clone(sizing);
    tokio::task::spawn_blocking(move || {
        rows.into_iter()
            .map(|row| {
                let arch = architecture_of_row(&sizing, &row);
                (row.name, arch)
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// The architecture the last list request or load decision found for `model` (a map lookup, no file
/// read). A model never listed yet is `None`.
pub(crate) fn cached_architecture(model: &str) -> Option<String> {
    model_arch().lock().ok().and_then(|m| m.get(model).cloned())
}

/// Test seam: remember `arch` for `model`.
pub(crate) fn seed_architecture(model: &str, arch: &str) {
    if let Ok(mut map) = model_arch().lock() {
        map.insert(model.to_owned(), arch.to_owned());
    }
}

fn stamp(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some(format!("{}|{}|{mtime}", path.display(), meta.len()))
}

struct Entry {
    key: String,
    fit: Fit,
    at: Instant,
}

fn cache() -> &'static Mutex<HashMap<String, Entry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The text figure per text file stamp: one text model often serves several presets, and a list
/// request must not read the same header again for each.
fn text_cache() -> &'static Mutex<HashMap<String, u64>> {
    static CACHE: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn text_embd_cached(path: &Path, stamp: &str) -> Result<u64, &'static str> {
    if let Ok(map) = text_cache().lock() {
        if let Some(n) = map.get(stamp) {
            return Ok(*n);
        }
    }
    let n = read_text_embd(path)?;
    if let Ok(mut map) = text_cache().lock() {
        if map.len() > 256 {
            map.clear();
        }
        map.insert(stamp.to_owned(), n);
    }
    Ok(n)
}

/// True when the last list request found this model's projector does not fit. A map lookup only: it
/// never touches a file, so chat routing may call it on every turn. A model never listed yet is false.
pub(crate) fn cached_mismatch(model: &str) -> bool {
    cache()
        .lock()
        .ok()
        .and_then(|map| map.get(model).map(|e| e.fit.is_mismatch()))
        .unwrap_or(false)
}

fn flag_value<'a>(args: &'a [String], names: [&str; 2]) -> Option<&'a str> {
    let at = args.iter().position(|a| names.contains(&a.as_str()))?;
    args.get(at + 1)
        .map(String::as_str)
        .filter(|v| !v.is_empty())
}

/// One installed row to check: its router launch arguments and what its preset section names (the
/// caller already read the presets, so nothing here reads models.ini).
#[derive(Clone)]
pub(crate) struct Row {
    pub name: String,
    pub args: Vec<String>,
    pub preset_model: Option<String>,
    pub preset_mmproj: Option<String>,
}

/// Test seam: cache a Mismatch for `model`.
pub(crate) fn seed_mismatch(model: &str) {
    if let Ok(mut map) = cache().lock() {
        map.insert(
            model.to_owned(),
            Entry {
                key: "seeded".to_owned(),
                fit: Fit::Mismatch {
                    text: 2560,
                    projector: 2048,
                },
                at: Instant::now(),
            },
        );
    }
}

fn forget(model: &str) {
    if let Ok(mut map) = cache().lock() {
        map.remove(model);
    }
}

/// The fit of one model's files. Blocking (stats and header reads): call from `spawn_blocking`.
/// `args` are the router's launch arguments for the row; the preset supplies what they lack.
pub(crate) fn fit_of(sizing: &Sizing, row: &Row) -> Fit {
    let model = row.name.as_str();
    // The engine loads text-only under --no-mmproj: nothing to fit.
    let text_only = row.args.iter().any(|a| a == "--no-mmproj");
    let mmproj = flag_value(&row.args, ["--mmproj", "-mm"])
        .map(str::to_owned)
        .or_else(|| row.preset_mmproj.clone());
    let (false, Some(mmproj)) = (text_only, mmproj) else {
        forget(model);
        return Fit::Ok;
    };
    let text = flag_value(&row.args, ["--model", "-m"])
        .map(str::to_owned)
        .or_else(|| row.preset_model.clone());
    let (Some((text_path, _)), Some((proj_path, _))) = (
        text.as_deref().and_then(|t| sizing.local_file_path(t)),
        sizing.local_file_path(&mmproj),
    ) else {
        forget(model);
        return Fit::Unknown("a model file is not visible to the front");
    };
    let (Some(a), Some(b)) = (stamp(&text_path), stamp(&proj_path)) else {
        forget(model);
        return Fit::Unknown("a model file could not be inspected");
    };
    let key = format!("{a}|{b}");
    if let Ok(map) = cache().lock() {
        if let Some(e) = map.get(model) {
            let live = !matches!(e.fit, Fit::Unknown(_)) || e.at.elapsed() < UNKNOWN_TTL;
            if e.key == key && live {
                return e.fit.clone();
            }
        }
    }
    let fit = match text_embd_cached(&text_path, &a) {
        Ok(want) => projector_fit(want, &proj_path),
        Err(why) => Fit::Unknown(why),
    };
    if let Ok(mut map) = cache().lock() {
        map.insert(
            model.to_owned(),
            Entry {
                key,
                fit: fit.clone(),
                at: Instant::now(),
            },
        );
    }
    fit
}

/// [`fit_of`] for every row, on a blocking thread.
pub(crate) async fn fits(sizing: &std::sync::Arc<Sizing>, rows: Vec<Row>) -> HashMap<String, Fit> {
    let sizing = std::sync::Arc::clone(sizing);
    tokio::task::spawn_blocking(move || {
        rows.into_iter()
            .map(|row| {
                let fit = fit_of(&sizing, &row);
                (row.name, fit)
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// The refusal a turn or a manual load gives when a model's projector cannot fit its text model.
pub(crate) const MISMATCH_TEXT: &str = "This model's projector file does not fit its text model, so it cannot load. Pick another model; the one already loaded stays loaded.";
/// The refusal code for the same.
pub(crate) const MISMATCH_CODE: &str = "model_files_mismatch";

impl Row {
    /// The fit row of one router listing row: its launch arguments, and the files its preset section
    /// names (a preset that turns the projector off names none).
    pub(crate) fn of(
        row: &prompt_framing::json::Value,
        presets: Option<&crate::model_sizing::Presets>,
    ) -> Option<Self> {
        let name = crate::model_state_routes::id_of(row)?;
        let (preset_model, preset_mmproj) = presets
            .map(|p| {
                let (m, mm) = p.files(&name);
                (m, mm.filter(|_| p.kind_flags(&name).mmproj))
            })
            .unwrap_or_default();
        Some(Self {
            args: crate::model_state_routes::args_of(row),
            name,
            preset_model,
            preset_mmproj,
        })
    }
}

/// noevia#3551 part 2: the fit of `model`'s files, asked BEFORE a turn takes a gate lease for it (the
/// lease makes the gate unload the resident model, and a load that then fails leaves nothing loaded).
/// A model the router already runs (loaded, sleeping, loading) is not checked: it plainly loads. Anything
/// the front cannot tell (no listing, not a preset, a file not visible) is Unknown, which never refuses.
/// A mismatch found here is cached, so the next turn falls back from the model like the list found it.
pub(crate) async fn preflight(sizing: &std::sync::Arc<Sizing>, model: &str) -> Fit {
    const UNTOLD: Fit = Fit::Unknown("the files could not be checked");
    let listing = sizing.listing().await;
    let sizing = std::sync::Arc::clone(sizing);
    let model = model.to_owned();
    tokio::task::spawn_blocking(move || {
        let Some(row) = crate::model_state_routes::data_rows(&listing).and_then(|rows| {
            rows.iter()
                .find(|r| crate::model_state_routes::id_of(r).as_deref() == Some(model.as_str()))
        }) else {
            return UNTOLD;
        };
        if crate::model_state_routes::resident(row) {
            return Fit::Ok;
        }
        if crate::model_state_routes::string_at(row, "source").as_deref() != Some("preset") {
            return UNTOLD;
        }
        let presets = sizing
            .presets_path()
            .and_then(|p| crate::model_sizing::read_presets(p).ok());
        Row::of(row, presets.as_ref()).map_or(UNTOLD, |r| fit_of(&sizing, &r))
    })
    .await
    .unwrap_or(UNTOLD)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn s(text: &str) -> Vec<u8> {
        let mut out = (text.len() as u64).to_le_bytes().to_vec();
        out.extend_from_slice(text.as_bytes());
        out
    }
    fn kv_str(key: &str, value: &str) -> Vec<u8> {
        let mut out = s(key);
        out.extend(8u32.to_le_bytes());
        out.extend(s(value));
        out
    }
    fn kv_u32(key: &str, value: u32) -> Vec<u8> {
        let mut out = s(key);
        out.extend(4u32.to_le_bytes());
        out.extend(value.to_le_bytes());
        out
    }
    /// A bool array, as `clip.vision.is_deepstack_layers` is stored.
    fn kv_bools(key: &str, flags: &[bool]) -> Vec<u8> {
        let mut out = s(key);
        out.extend(9u32.to_le_bytes());
        out.extend(7u32.to_le_bytes());
        out.extend((flags.len() as u64).to_le_bytes());
        out.extend(flags.iter().map(|f| u8::from(*f)));
        out
    }
    fn info(name: &str, dims: &[u64]) -> Vec<u8> {
        let mut out = s(name);
        out.extend((dims.len() as u32).to_le_bytes());
        for d in dims {
            out.extend(d.to_le_bytes());
        }
        out.extend(0u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out
    }
    fn header(kvs: &[Vec<u8>], infos: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend((infos.len() as u64).to_le_bytes());
        out.extend((kvs.len() as u64).to_le_bytes());
        kvs.iter().for_each(|kv| out.extend(kv));
        infos.iter().for_each(|i| out.extend(i));
        out
    }
    fn text(arch: &str, embd: u32, deep: Option<u32>) -> Vec<u8> {
        let mut kvs = vec![
            kv_str("general.architecture", arch),
            kv_u32(&format!("{arch}.embedding_length"), embd),
        ];
        if let Some(d) = deep {
            kvs.push(kv_u32(&format!("{arch}.n_deepstack_layers"), d));
        }
        header(&kvs, &[])
    }
    fn clip(kvs: &[Vec<u8>], infos: &[Vec<u8>]) -> Vec<u8> {
        let mut all = vec![kv_str("general.architecture", "clip")];
        all.extend(kvs.iter().cloned());
        header(&all, infos)
    }
    /// The layout of the real Qwen3-VL projectors on MODELHOST (`mmproj-BF16.gguf` of Qwen3.5-4B and its
    /// siblings): `mm.0.*` and `mm.2.*` (no `mm.1.*`), a 27-element bool array of deepstack flags and,
    /// for each flagged layer, its `v.deepstack.<i>.*` tensors. `out` is the projector's output size.
    fn qwen_real(out: u64, deepstack_layers: &[usize]) -> Vec<u8> {
        let mut flags = [false; 27];
        for i in deepstack_layers {
            flags[*i] = true;
        }
        let mut infos = vec![
            info("mm.0.weight", &[4608, 4608]),
            info("mm.0.bias", &[4608]),
            info("mm.2.weight", &[4608, out]),
            info("mm.2.bias", &[out]),
            info("v.blk.0.attn_qkv.weight", &[1152, 3456]),
        ];
        for i in deepstack_layers {
            infos.push(info(&format!("v.deepstack.{i}.fc1.weight"), &[4608, 4608]));
            infos.push(info(&format!("v.deepstack.{i}.fc1.bias"), &[4608]));
            infos.push(info(&format!("v.deepstack.{i}.fc2.weight"), &[4608, out]));
            infos.push(info(&format!("v.deepstack.{i}.norm.weight"), &[1152]));
        }
        clip(
            &[
                kv_str("clip.projector_type", "qwen3vl_merger"),
                kv_u32("clip.vision.projection_dim", out as u32),
                kv_bools("clip.vision.is_deepstack_layers", &flags),
            ],
            &infos,
        )
    }
    fn gemma_real(vision: u64, audio: u64) -> Vec<u8> {
        clip(
            &[
                kv_str("clip.vision.projector_type", "gemma4v"),
                kv_str("clip.audio.projector_type", "gemma4a"),
                kv_u32("clip.vision.projection_dim", vision as u32),
                kv_u32("clip.audio.projection_dim", audio as u32),
            ],
            &[
                info("mm.input_projection.weight", &[768, vision]),
                info("mm.a.input_projection.weight", &[1024, audio]),
            ],
        )
    }
    fn fit(text_file: &[u8], proj_file: &[u8]) -> Fit {
        let d = tempfile::tempdir().unwrap();
        let (t, p) = (d.path().join("t.gguf"), d.path().join("p.gguf"));
        std::fs::write(&t, text_file).unwrap();
        std::fs::write(&p, proj_file).unwrap();
        check_files(&t, &p)
    }
    fn mismatch(text: u64, projector: u64) -> Fit {
        Fit::Mismatch { text, projector }
    }

    // ── the real #3551 pairs (the layout of the files on MODELHOST) ───────────────────────────────────

    #[test]
    fn the_real_qwen_projector_does_not_fit_a_2560_qwen35_text_model() {
        assert_eq!(
            fit(&text("qwen35", 2560, None), &qwen_real(2048, &[])),
            mismatch(2560, 2048)
        );
    }

    #[test]
    fn the_real_qwen_projector_does_not_fit_gemma4_e4b() {
        assert_eq!(
            fit(&text("gemma4", 2560, None), &qwen_real(2048, &[])),
            mismatch(2560, 2048)
        );
    }

    #[test]
    fn the_real_qwen_projector_fits_the_2048_moe_text_model_it_was_made_for() {
        assert_eq!(
            fit(&text("qwen35moe", 2048, None), &qwen_real(2048, &[])),
            Fit::Ok
        );
    }

    #[test]
    fn mm_2_weight_stands_in_when_the_bias_is_absent() {
        let mut infos = vec![info("mm.2.weight", &[4608, 2560])];
        infos.push(info("mm.0.weight", &[4608, 4608]));
        let proj = clip(&[kv_str("clip.projector_type", "qwen3vl_merger")], &infos);
        assert_eq!(fit(&text("qwen35", 2560, None), &proj), Fit::Ok);
        assert_eq!(
            fit(&text("qwen35", 2048, None), &proj),
            mismatch(2048, 2560)
        );
    }

    #[test]
    fn deepstack_layers_are_counted_from_their_tensors_even_past_the_eighth() {
        // Flags at 9, 17 and 23 are beyond the 8 elements the gguf reader samples of a bool array.
        let proj = qwen_real(640, &[9, 17, 23]);
        // text n_embd_inp = 640 * (1 + 3); projector 640 * (1 + 3)
        assert_eq!(fit(&text("qwen3vl", 640, Some(3)), &proj), Fit::Ok);
        // A text model of 640 (no deepstack) against 640 * 4 = 2560.
        assert_eq!(fit(&text("qwen3vl", 640, None), &proj), mismatch(640, 2560));
        // One flag at index 8 or later is not lost either.
        assert_eq!(
            fit(&text("qwen3vl", 640, Some(1)), &qwen_real(640, &[12])),
            Fit::Ok
        );
        assert_eq!(
            fit(&text("qwen3vl", 640, None), &qwen_real(640, &[12])),
            mismatch(640, 1280)
        );
    }

    #[test]
    fn a_stated_deepstack_count_wins_over_the_tensors() {
        let p = clip(
            &[
                kv_str("clip.projector_type", "qwen3vl_merger"),
                kv_u32("clip.vision.n_deepstack_layers", 3),
            ],
            &[info("mm.2.bias", &[640])],
        );
        assert_eq!(fit(&text("qwen3vl", 640, Some(3)), &p), Fit::Ok);
    }

    // ── gemma4, the mlp family and the types we do not model ─────────────────────────────────────

    #[test]
    fn gemma4_vision_and_audio_each_read_their_own_tensor() {
        let t = text("gemma4", 2560, None);
        assert_eq!(fit(&t, &gemma_real(2560, 2560)), Fit::Ok);
        assert_eq!(fit(&t, &gemma_real(2560, 2048)), mismatch(2560, 2048));
        assert_eq!(fit(&t, &gemma_real(2816, 2560)), mismatch(2560, 2816));
        // projection_dim keys alone prove nothing: no tensor, no verdict.
        let keys_only = clip(
            &[
                kv_str("clip.vision.projector_type", "gemma4v"),
                kv_u32("clip.vision.projection_dim", 9999),
            ],
            &[],
        );
        assert!(matches!(fit(&t, &keys_only), Fit::Unknown(_)));
        // A vision-only file is not asked about audio.
        let vision_only = clip(
            &[kv_str("clip.vision.projector_type", "gemma4v")],
            &[info("mm.input_projection.weight", &[768, 2560])],
        );
        assert_eq!(fit(&t, &vision_only), Fit::Ok);
        // The unified variants read the same tensors.
        let unified = clip(
            &[
                kv_str("clip.vision.projector_type", "gemma4uv"),
                kv_str("clip.audio.projector_type", "gemma4ua"),
            ],
            &[
                info("mm.input_projection.weight", &[768, 2560]),
                info("mm.a.input_projection.weight", &[1024, 2560]),
            ],
        );
        assert_eq!(fit(&t, &unified), Fit::Ok);
    }

    #[test]
    fn the_mlp_family_reads_the_second_dimension_of_mm_2_weight() {
        let proj = |kind: &str| {
            clip(
                &[kv_str("clip.projector_type", kind)],
                &[info("mm.2.weight", &[4096, 2560])],
            )
        };
        assert_eq!(fit(&text("llama", 2560, None), &proj("mlp")), Fit::Ok);
        assert_eq!(fit(&text("llama", 2560, None), &proj("pixtral")), Fit::Ok);
        assert_eq!(
            fit(&text("llama", 4096, None), &proj("mlp")),
            mismatch(4096, 2560)
        );
        // The other types of the old table read other tensors in the engine: never a verdict from mm.2.
        for kind in ["mlp_norm", "ldp", "ldpv2", "llama4", "internvl"] {
            assert!(
                matches!(
                    fit(&text("llama", 4096, None), &proj(kind)),
                    Fit::Unknown(_)
                ),
                "{kind}"
            );
        }
    }

    #[test]
    fn a_type_we_do_not_check_is_unknown_whatever_its_projection_dim_says() {
        // granite4_vision: the engine sizes it as blocks x projection_dim, not projection_dim alone.
        let granite = clip(
            &[
                kv_str("clip.projector_type", "granite4_vision"),
                kv_u32("clip.vision.projection_dim", 1234),
            ],
            &[],
        );
        assert!(matches!(
            fit(&text("granite", 4096, None), &granite),
            Fit::Unknown(_)
        ));
        assert!(matches!(
            fit(
                &text("llama", 2560, None),
                &clip(&[kv_str("clip.projector_type", "some_new_type")], &[])
            ),
            Fit::Unknown(_)
        ));
    }

    #[test]
    fn a_qwen_vision_side_with_an_unlisted_audio_side_is_never_hidden_for_the_audio() {
        let combined = |vision_out: u64| {
            let mut infos = vec![
                info("mm.2.weight", &[4608, vision_out]),
                info("mm.2.bias", &[vision_out]),
            ];
            for i in [8usize, 16, 24] {
                infos.push(info(&format!("v.deepstack.{i}.fc1.weight"), &[4608, 4608]));
            }
            clip(
                &[
                    kv_str("clip.vision.projector_type", "qwen3vl_merger"),
                    kv_str("clip.audio.projector_type", "qwen3a"),
                    kv_u32("clip.vision.projection_dim", vision_out as u32),
                    kv_u32("clip.audio.projection_dim", 2048),
                ],
                &infos,
            )
        };
        // Vision fits (640 * 4 = 2560 = text n_embd_inp): Unknown (audio unmodelled), not Mismatch.
        let f = fit(&text("qwen3vl", 640, Some(3)), &combined(640));
        assert!(matches!(f, Fit::Unknown(_)), "{f:?}");
        // The vision side is wrong and is a real mismatch whatever the audio side is.
        assert_eq!(
            fit(&text("qwen3vl", 640, Some(3)), &combined(1024)),
            mismatch(2560, 4096)
        );
    }

    // ── the text side ─────────────────────────────────────────────────────────────────────────────

    #[test]
    fn the_text_header_is_read_only_as_far_as_its_architecture_keys() {
        // A tokenizer array whose declared length runs past the end of the file: a reader that went on
        // to it would report a cut-short header.
        let mut kvs = vec![
            kv_str("general.architecture", "qwen35moe"),
            kv_u32("qwen35moe.embedding_length", 2048),
        ];
        let mut bad = s("tokenizer.ggml.tokens");
        bad.extend(9u32.to_le_bytes());
        bad.extend(8u32.to_le_bytes());
        bad.extend(1_000_000_000u64.to_le_bytes());
        kvs.push(bad);
        let t = header(&kvs, &[info("blk.0.attn_q.weight", &[2048, 2048])]);
        assert_eq!(fit(&t, &qwen_real(2048, &[])), Fit::Ok);
    }

    #[test]
    fn a_text_file_that_lists_the_tokenizer_first_is_still_read_for_its_size() {
        let mut kvs = vec![
            kv_str("general.architecture", "qwen35"),
            kv_str("tokenizer.ggml.model", "gpt2"),
            kv_u32("qwen35.embedding_length", 2560),
        ];
        kvs.push(kv_u32("qwen35.block_count", 36));
        assert_eq!(
            fit(&header(&kvs, &[]), &qwen_real(2048, &[])),
            mismatch(2560, 2048)
        );
    }

    #[test]
    fn the_text_deepstack_count_is_read_before_the_tokenizer() {
        assert_eq!(
            fit(
                &text("qwen3vl", 640, Some(3)),
                &qwen_real(640, &[9, 17, 23])
            ),
            Fit::Ok
        );
    }

    #[test]
    fn garbage_and_truncated_headers_are_unknown_and_never_panic() {
        let t = text("qwen35", 2560, None);
        let good = qwen_real(2048, &[]);
        for cut in 0..good.len() {
            let f = fit(&t, &good[..cut]);
            assert!(!f.is_mismatch(), "cut {cut}: {f:?}");
        }
        for at in (0..good.len()).step_by(7) {
            let mut bad = good.clone();
            bad[at] ^= 0xff;
            let _ = fit(&t, &bad);
        }
        assert!(matches!(fit(&t, b"not a gguf at all"), Fit::Unknown(_)));
        assert!(matches!(fit(b"", &good), Fit::Unknown(_)));
    }

    #[test]
    fn an_unchanged_gguf_reads_the_same_with_and_without_names_wanted() {
        let buf = qwen_real(2048, &[9]);
        let plain = gguf::read_raw_bytes(&buf).unwrap();
        let (with, dims) = gguf::read_raw_with_tensor_dims(
            std::io::Cursor::new(&buf),
            None,
            &["mm.2.bias", "v.deepstack.*"],
        )
        .unwrap();
        assert_eq!(plain.get("_tensor_params"), with.get("_tensor_params"));
        let names: Vec<&str> = dims.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "mm.2.bias",
                "v.deepstack.9.fc1.weight",
                "v.deepstack.9.fc1.bias",
                "v.deepstack.9.fc2.weight",
                "v.deepstack.9.norm.weight"
            ]
        );
        assert_eq!(dims[0].1, vec![2048]);
    }

    /// Evidence aid, not a gate: `NOEVIA_FIT_PAIRS=<dir>` holds `pairs.txt` (`label|text|projector`, files
    /// beside it) and the verdicts print as a table.
    /// `cargo test ... real_pairs_table -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_pairs_table() {
        let Ok(dir) = std::env::var("NOEVIA_FIT_PAIRS") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let pairs = std::fs::read_to_string(dir.join("pairs.txt")).unwrap();
        println!("| pair | text n_embd_inp | verdict |\n|---|---|---|");
        for line in pairs.lines().filter(|l| !l.trim().is_empty()) {
            let mut cols = line.split('|');
            let (label, t, p) = (
                cols.next().unwrap(),
                cols.next().unwrap(),
                cols.next().unwrap(),
            );
            let text = read_text_embd(&dir.join(t));
            let fit = check_files(&dir.join(t), &dir.join(p));
            println!("| {label} | {text:?} | {fit:?} |");
        }
    }

    #[test]
    fn the_chat_lookup_reads_only_the_cache() {
        let name = "cached-mismatch-unit";
        assert!(!cached_mismatch(name));
        cache().lock().unwrap().insert(
            name.into(),
            Entry {
                key: "k".into(),
                fit: mismatch(2560, 2048),
                at: Instant::now(),
            },
        );
        assert!(cached_mismatch(name));
        cache().lock().unwrap().insert(
            name.into(),
            Entry {
                key: "k".into(),
                fit: Fit::Unknown("x"),
                at: Instant::now(),
            },
        );
        assert!(!cached_mismatch(name));
        forget(name);
    }

    // ── noevia#3575: the architecture reader ──────────────────────────────────────────────────

    /// A GGUF header (version 3, no tensors) with the given KV pairs.
    fn gguf_header(pairs: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend((pairs.len() as u64).to_le_bytes());
        for p in pairs {
            out.extend_from_slice(p);
        }
        out
    }

    fn file_with(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn the_architecture_is_read_from_the_header_and_cached_on_the_file() {
        let d = tempfile::tempdir().unwrap();
        let ink = file_with(
            d.path(),
            "ink.gguf",
            &gguf_header(&[
                kv_str("general.architecture", "inkling2_loop"),
                kv_u32("inkling2_loop.embedding_length", 2048),
            ]),
        );
        assert_eq!(architecture_of_file(&ink).as_deref(), Some("inkling2_loop"));
        // The architecture first, then a tokenizer array this reader never gets to.
        let plain = file_with(
            d.path(),
            "plain.gguf",
            &gguf_header(&[kv_str("general.architecture", "qwen3")]),
        );
        assert_eq!(architecture_of_file(&plain).as_deref(), Some("qwen3"));
        // The same file again is a cache hit (the cache is keyed on path, size and mtime).
        assert_eq!(architecture_of_file(&plain).as_deref(), Some("qwen3"));
    }

    #[test]
    fn an_unreadable_header_is_no_architecture_never_a_guess() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(architecture_of_file(&d.path().join("missing.gguf")), None);
        assert_eq!(
            architecture_of_file(&file_with(d.path(), "empty.gguf", b"")),
            None
        );
        assert_eq!(
            architecture_of_file(&file_with(d.path(), "junk.gguf", b"not a gguf file at all")),
            None
        );
        // A header cut short, and one with no architecture key.
        let full = gguf_header(&[kv_str("general.architecture", "inkling2_loop")]);
        assert_eq!(
            architecture_of_file(&file_with(d.path(), "cut.gguf", &full[..full.len() - 4])),
            None
        );
        assert_eq!(
            architecture_of_file(&file_with(
                d.path(),
                "noarch.gguf",
                &gguf_header(&[kv_u32("general.file_type", 15)])
            )),
            None
        );
    }

    #[test]
    fn the_architecture_last_seen_for_a_model_is_a_lookup() {
        seed_architecture("seen-model", "inkling2_loop");
        assert_eq!(
            cached_architecture("seen-model").as_deref(),
            Some("inkling2_loop")
        );
        assert_eq!(cached_architecture("never-seen-model"), None);
    }
}
