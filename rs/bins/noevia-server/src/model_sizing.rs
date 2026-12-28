//! The read-only model sizing reads (sbstndalton/noevia#2189, batch M2-A): `GET
//! /api/models/estimate?model=` (the "Will it fit?" inputs) and `GET
//! /api/models/preset/suggest?model=` (the size-based preset suggestion), permanent and with no
//! switch. Node refuses both GETs (core server/rust-model-sizing.cjs), so the web supervisor and the
//! release assembly pair `rust-model-sizing` with that Core. Every other method stays Node's.
//!
//! Ported from core `routes/models.cjs` (the handlers), `llamacpp-manager.cjs` (`estimateMemory`,
//! `suggestPreset`, `readModel`, `modelFiles`, `localFile`, `sizingBudgetGib`),
//! `llamacpp-presets.cjs` (`read`, `parse`, `get`, `files`), `gguf-meta.cjs` (`readSummaryWasm`)
//! and `inference-budget.cjs` (`get`, `cacheRamLimits`). The sizing itself is the same Rust Node
//! already ran through dav-parse.wasm: crates/llamacpp-autoconfig's strict operations 1 (suggest)
//! and 2 (inputs), and crates/gguf's header summary. Node's answer was the JS estimator's,
//! confirmed by that strict port: where the two texts agree (every recorded case,
//! tests/fixtures/model-sizing) the port's text is the answer; a port refusal is Node's
//! `impl_refused` answer.
//!
//! Read-only: this reads models.ini, the model mounts, the router's `/models` listing and the
//! live inference budget from the existing loopback facts bridge (#2266); it writes none of
//! them and keeps no cache a Node write would have to drop.
//!
//! Where it cannot be Node's answer (documented, each unreachable in a working deployment):
//! - The boot-time memory-limit fault (`LLAMACPP_MEMORY_LIMIT` unparseable) and the "no budget"
//!   501: core always has an inference budget of at least 2 GiB, which wins over both.
//! - The budget bridge cannot be read: 503 rather than a guessed limit.
//! - GGUF metadata holding NaN, Infinity or -0 in a raw field (only float-typed headers): the port
//!   is asked with `null`/`0` where the JS estimator saw the number.
//! - A router listing nested 64 deep at the fields read: treated as no listing.

use crate::reply;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use js_json::JValue;
use prompt_framing::json::Value;
use server_stats::compose::Read;
use std::io::{Read as _, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const ESTIMATE: &str = "/api/models/estimate";
pub const SUGGEST: &str = "/api/models/preset/suggest";

const ADMIN_REQUIRED: &str = "Administrator required for shared model profiles";
const IMPL_SUGGEST_ERROR: &str = "No settings suggested: the Rust sizing port did not confirm this suggestion and the JS one is not the smaller. Size the context manually and load-test it.";
const IMPL_INPUTS_ERROR: &str = "Estimate unavailable: the memory estimate (Will it fit?) could not be confirmed by the Rust sizing port, and the JS estimate is not the larger one.";
const NO_MODEL_FILE: &str = "The model file is not visible under noevia's read-only model mounts.";
const MISSING_SPLIT_PART: &str =
    "A split model part is missing under noevia's read-only model mounts.";
/// Upper bound on split GGUF parts (`-00001-of-NNNNN`), matching llama.cpp's bounded splits
/// and preventing a crafted filename from triggering tens of thousands of stat calls.
const MAX_SPLIT_PARTS: u32 = 256;
const NO_PROJECTOR: &str =
    "The vision projector is not visible under noevia's read-only model mounts.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Estimate,
    Suggest,
}

impl Route {
    pub fn of(path: &str) -> Option<Route> {
        match path {
            ESTIMATE => Some(Route::Estimate),
            SUGGEST => Some(Route::Suggest),
            _ => None,
        }
    }
}

/// What the sizing reads answer from: the keys core index.cjs read at startup.
pub struct Sizing {
    kind: server_stats::Kind,
    engine: Arc<server_stats::Engine>,
    /// `LLAMACPP_PRESET_PATH` (set and non-empty: the llama.cpp adapter has a preset store).
    presets: Option<PathBuf>,
    /// `LLAMACPP_MODELS_PATH || ''` and `LLAMACPP_CACHE_PATH || ''`.
    models_path: String,
    cache_path: String,
    /// `LLAMACPP_LIBRARY_PATH || ''`: the model library (read-only), the `/library/` of a preset's `model =` path.
    /// Unset keeps every read exactly as it was.
    library_path: String,
    /// `Number(LLAMACPP_AUTOCONFIG_MEMORY_GIB) || 0`.
    explicit_gib: f64,
    /// inference-budget.cjs `cacheRamLimits(env).capMib`.
    cache_ram_max_mib: f64,
    /// inference-budget.cjs `cacheRamLimits(env).hardMaxMib`.
    cache_ram_hard_max_mib: f64,
    /// index.cjs `autoconfigBudget.budgetGib`: the explicit figure, else the container memory limit.
    autoconfig_budget_gib: f64,
    /// index.cjs `autoconfigBudget.budgetFault`: the memory limit could not be evaluated.
    budget_fault: bool,
}

impl Sizing {
    /// `LLAMACPP_PRESET_PATH` (set and non-empty): where models.ini, and beside it models.roles.json,
    /// are kept.
    pub fn presets_path(&self) -> Option<&Path> {
        self.presets.as_deref()
    }

    pub(crate) fn kind(&self) -> server_stats::Kind {
        self.kind
    }

    /// inference-budget.cjs `cacheRamLimits()`: `(capMib, hardMaxMib)`, as `prepare` reads them.
    pub(crate) fn cache_ram_limits(&self) -> (f64, f64) {
        (self.cache_ram_max_mib, self.cache_ram_hard_max_mib)
    }

    /// The router's `/models` listing (bounded by the engine's listing timeout).
    pub(crate) async fn listing(&self) -> Read {
        self.engine.listing().await
    }
}

impl std::fmt::Debug for Sizing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sizing")
            .field("kind", &self.kind)
            .field("presets", &self.presets)
            .field("models_path", &self.models_path)
            .field("library_path", &self.library_path)
            .finish_non_exhaustive()
    }
}

/// index.cjs `parseMemoryLimit(LLAMACPP_MEMORY_LIMIT)` through the Rust port: `Ok(Some(gib))`,
/// `Ok(None)` (no limit), or `Err` where the evaluation faulted (`budgetFault`).
fn memory_limit_gib(v: Option<&str>) -> Result<Option<f64>, ()> {
    let args = match v {
        Some(v) => serde_json::json!({ "value": v }).to_string(),
        None => "{}".into(),
    };
    let mut input = vec![6u8];
    input.extend_from_slice(args.as_bytes());
    let (status, text) = llamacpp_autoconfig::call(&input);
    if status != 0 {
        return Err(());
    }
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| ())?;
    Ok(match v.get("gib") {
        Some(serde_json::Value::Number(n)) => n.as_f64().filter(|g| *g != 0.0),
        Some(serde_json::Value::String(s)) if s == "Infinity" => Some(f64::INFINITY),
        _ => None,
    })
}

/// JS `Number(text)` (`undefined` is NaN).
fn env_number(v: Option<&str>) -> f64 {
    match v {
        None => f64::NAN,
        Some(s) => server_stats::js::string_to_number(&s.encode_utf16().collect::<Vec<_>>()),
    }
}

/// inference-budget.cjs `positive(value, fallback)`.
fn positive(v: Option<&str>, fallback: f64) -> f64 {
    let n = env_number(v);
    if n.is_finite() && n > 0.0 {
        n
    } else {
        fallback
    }
}

/// `n || 0`.
fn or_zero(n: f64) -> f64 {
    if n.is_nan() {
        0.0
    } else {
        n
    }
}

impl Sizing {
    pub fn from_lookup(
        kind: server_stats::Kind,
        engine: Arc<server_stats::Engine>,
        get: &impl Fn(&str) -> Option<String>,
    ) -> Sizing {
        let set = |k: &str| get(k).filter(|v| !v.is_empty());
        let hard_max = llamacpp_autoconfig::js_round(positive(
            get("LLAMACPP_CACHE_RAM_HARD_MAX_MIB").as_deref(),
            2048.0,
        ));
        let cap = llamacpp_autoconfig::js_min(
            hard_max,
            llamacpp_autoconfig::js_round(positive(
                get("LLAMACPP_AUTOCONFIG_CACHE_RAM_MAX_MIB").as_deref(),
                1024.0,
            )),
        );
        let explicit_gib = or_zero(env_number(get("LLAMACPP_AUTOCONFIG_MEMORY_GIB").as_deref()));
        let (autoconfig_budget_gib, budget_fault) = if explicit_gib != 0.0 {
            (explicit_gib, false)
        } else {
            memory_limit_gib(get("LLAMACPP_MEMORY_LIMIT").as_deref())
                .map_or((0.0, true), |g| (g.unwrap_or(0.0), false))
        };
        Sizing {
            kind,
            engine,
            autoconfig_budget_gib,
            budget_fault,
            presets: set("LLAMACPP_PRESET_PATH").map(PathBuf::from),
            models_path: set("LLAMACPP_MODELS_PATH").unwrap_or_default(),
            cache_path: set("LLAMACPP_CACHE_PATH").unwrap_or_default(),
            library_path: set("LLAMACPP_LIBRARY_PATH").unwrap_or_default(),
            explicit_gib: or_zero(env_number(get("LLAMACPP_AUTOCONFIG_MEMORY_GIB").as_deref())),
            cache_ram_max_mib: cap,
            cache_ram_hard_max_mib: hard_max,
        }
    }

    /// llamacpp-manager.cjs `sizingBudgetGib()` with Node's inference budget `inference` (0 when it
    /// has none): that budget, lowered only by the explicit figure; else the autoconfig budget.
    pub(crate) fn calibration_budget_gib(&self, inference: f64) -> f64 {
        if inference > 0.0 {
            return self.sizing_budget_gib(inference);
        }
        if self.autoconfig_budget_gib > 0.0 {
            self.autoconfig_budget_gib
        } else {
            0.0
        }
    }

    /// llamacpp-manager.cjs `conservativeFor(model)`: the native context from the model file and the
    /// suggested starting values, or `None` (Node's null) on a budget fault, an unreadable model or
    /// profile, or a refused suggestion.
    pub(crate) fn conservative_for(
        &self,
        model: &str,
        inference: f64,
        listing: &Read,
    ) -> Option<JValue> {
        let budget = self.calibration_budget_gib(inference);
        if self.budget_fault && budget.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return None;
        }
        let file = self.presets.clone()?;
        let read = self.read_model(&file, model, listing).ok()?;
        let current = read_presets(&file).ok()?.current(model);
        let meta = meta_json(&read.summary);
        let args = format!(
            r#"{{"meta":{meta},"modelBytes":{},"mmprojBytes":{},"budgetGib":{},"current":{},"cacheRamMaxMib":{}}}"#,
            num(read.model_bytes as f64),
            num(read.mmproj_bytes as f64),
            num(if budget > 0.0 { budget } else { 1e6 }),
            current_json(&current),
            num(self.cache_ram_max_mib)
        );
        let result = js_json::wtf16::parse(&port(1, &args)?).ok()?;
        let native = match js_json::wtf16::parse(&meta).ok()?.get("contextLength") {
            JValue::Num(n) if *n != 0.0 && !n.is_nan() => *n,
            _ => 0.0,
        };
        let values = match result.get("values") {
            v if v.truthy() => v.clone(),
            _ => JValue::Null,
        };
        Some(JValue::obj([
            ("native", JValue::Num(native)),
            ("values", values),
        ]))
    }

    /// What `tuneIdentity` reads through `readModel`: the summary's `arch` and the real model file,
    /// or `None` for either when the read failed (`Err` when it threw).
    pub(crate) fn identity_read(
        &self,
        model: &str,
        listing: &Read,
    ) -> Result<(JValue, Option<PathBuf>), ()> {
        let Some(file) = self.presets.clone() else {
            return Ok((JValue::Null, None));
        };
        match self.read_model(&file, model, listing) {
            Ok(r) => {
                let arch = js_json::wtf16::parse(&meta_json(&r.summary))
                    .ok()
                    .map(|m| m.get("arch").clone())
                    .filter(JValue::truthy)
                    .unwrap_or(JValue::Null);
                Ok((arch, Some(r.model_file)))
            }
            Err(Stop::Answer(..)) => Ok((JValue::Null, None)),
            Err(Stop::Thrown(_)) => Err(()),
        }
    }

    /// The admission/watchdog budget comes from Node, limited only by the optional sizing cap.
    fn sizing_budget_gib(&self, inference: f64) -> f64 {
        if self.explicit_gib > 0.0 {
            llamacpp_autoconfig::js_min(inference, self.explicit_gib)
        } else {
            inference
        }
    }
}

// ── models.ini (llamacpp-presets.cjs, read only) ─────────────────────────────────────────────

/// Canonical field name from `llamacpp_presets::FIELDS`, in its order (single source of truth).
pub(crate) fn canonical(key: &str) -> Option<&'static str> {
    llamacpp_presets::FIELDS
        .iter()
        .find(|f| f.name == key || f.aliases.contains(&key))
        .map(|f| f.name)
}

/// ECMAScript `\s`.
fn js_space(c: char) -> bool {
    u16::try_from(u32::from(c)).is_ok_and(server_stats::js::is_space)
}

/// A line terminator `.` does not match (`\n` never occurs: the text is split on it).
fn line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `\s*(.*?)\s*$` over `rest`: the value, or `None` when a line terminator sits inside it.
fn trimmed_value(rest: &str) -> Option<&str> {
    let v = rest.trim_start_matches(js_space).trim_end_matches(js_space);
    (!v.contains(line_terminator)).then_some(v)
}

/// `/^\s*\[([^\]\r\n]+)\]\s*(?:[;#].*)?$/`: the section name.
fn header_of(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(js_space).strip_prefix('[')?;
    let end = rest.find([']', '\r', '\n'])?;
    if end == 0 || !rest[end..].starts_with(']') {
        return None;
    }
    let name = &rest[..end];
    let after = rest[end + 1..].trim_start_matches(js_space);
    if after.is_empty() {
        return Some(name);
    }
    let comment = after.strip_prefix([';', '#'])?;
    (!comment.contains(line_terminator)).then_some(name)
}

/// `/^\s*([^=\s]+)\s*=\s*(.*?)\s*$/`: the key and the value.
fn option_of(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim_start_matches(js_space);
    let end = rest.find(|c: char| c == '=' || js_space(c))?;
    if end == 0 {
        return None;
    }
    let key = &rest[..end];
    let after = rest[end..].trim_start_matches(js_space).strip_prefix('=')?;
    Some((key, trimmed_value(after)?))
}

/// `/^\s*(model|mmproj|m)\s*=\s*(.*?)\s*$/`: the file kind and the value.
fn file_of(line: &str) -> Option<(&'static str, &str)> {
    let rest = line.trim_start_matches(js_space);
    for (name, kind) in [("model", "model"), ("mmproj", "mmproj"), ("m", "model")] {
        let Some(after) = rest.strip_prefix(name) else {
            continue;
        };
        let Some(after) = after.trim_start_matches(js_space).strip_prefix('=') else {
            continue;
        };
        if let Some(v) = trimmed_value(after) {
            return Some((kind, v));
        }
    }
    None
}

/// An error llamacpp-presets.cjs throws: its status (when it set one) and message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thrown {
    pub status: Option<u16>,
    pub message: String,
}

impl Thrown {
    fn plain(message: impl Into<String>) -> Thrown {
        Thrown {
            status: None,
            message: message.into(),
        }
    }
}

struct Section {
    name: String,
    start: usize,
    end: usize,
    /// Canonical key and value, in the object's insertion order (a later line keeps the place).
    options: Vec<(&'static str, String)>,
}

/// A section's canonical options, in insertion order.
pub(crate) type Options = [(&'static str, String)];

/// Per-section preset flags that bear on a model's `kind` (`models.ini`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PresetKindFlags {
    pub embedding: bool,
    pub reranker: bool,
    pub mmproj: bool,
}

pub struct Presets {
    pub revision: String,
    /// The file's text as read (UTF-8, lossy), which `revision` hashes.
    pub text: String,
    lines: Vec<String>,
    sections: Vec<Section>,
}

fn put(options: &mut Vec<(&'static str, String)>, key: &'static str, value: String) {
    match options.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => options.push((key, value)),
    }
}

/// llamacpp-presets.cjs `read()` and `parse()`.
pub fn read_presets(file: &Path) -> Result<Presets, Thrown> {
    let meta = std::fs::symlink_metadata(file).map_err(|e| Thrown::plain(e.to_string()))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(Thrown {
            status: Some(409),
            message: "Preset path must be a regular file".into(),
        });
    }
    let bytes = std::fs::read(file).map_err(|e| Thrown::plain(e.to_string()))?;
    parse_presets(String::from_utf8_lossy(&bytes).into_owned())
}

/// llamacpp-presets.cjs `parse(text)` (with the revision `read()` adds): a text that is not on
/// disk, such as a prepared candidate.
pub fn parse_presets(text: String) -> Result<Presets, Thrown> {
    if text.len() > 1024 * 1024 {
        return Err(Thrown {
            status: Some(413),
            message: "Preset file exceeds the editor limit".into(),
        });
    }
    let revision = hex(&text);
    let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let mut sections: Vec<Section> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some(name) = header_of(line) {
            if sections.iter().any(|s| s.name == name) {
                return Err(Thrown {
                    status: Some(409),
                    message: "Duplicate preset sections require operator repair".into(),
                });
            }
            if let Some(previous) = sections.last_mut() {
                previous.end = index;
            }
            sections.push(Section {
                name: name.to_owned(),
                start: index,
                end: lines.len(),
                options: Vec::new(),
            });
        } else if let Some(current) = sections.last_mut() {
            if let Some((key, value)) = option_of(line) {
                if let Some(key) = canonical(key) {
                    put(&mut current.options, key, value.to_owned());
                }
            }
        }
    }
    Ok(Presets {
        revision,
        text,
        lines,
        sections,
    })
}

fn hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Presets {
    fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    /// Whether a section named `name` is present in `models.ini`.
    pub(crate) fn has_section(&self, name: &str) -> bool {
        self.section(name).is_some()
    }

    /// Names of all sections present in `models.ini`, in file order.
    pub(crate) fn section_names(&self) -> Vec<&str> {
        self.sections.iter().map(|s| s.name.as_str()).collect()
    }

    /// Preset-level kind flags for a single model section (`embedding`, `rerank`, `mmproj`,
    /// `no-mmproj`). Never inspects model or file names.
    pub fn kind_flags(&self, model: &str) -> PresetKindFlags {
        let Some(section) = self.section(model) else {
            return PresetKindFlags::default();
        };
        let flag = |v: &str| match v.trim().to_ascii_lowercase().as_str() {
            "" | "true" | "1" | "on" | "yes" => Some(true),
            "false" | "0" | "off" | "no" => Some(false),
            _ => None,
        };
        let mut out = PresetKindFlags::default();
        let mut no_mmproj = false;
        let end = section.end.min(self.lines.len());
        for line in self.lines.get(section.start + 1..end).unwrap_or_default() {
            let Some((key, value)) = option_of(line) else {
                continue;
            };
            match key {
                "embedding" | "embeddings" | "LLAMA_ARG_EMBEDDINGS" => {
                    if let Some(on) = flag(value) {
                        out.embedding = on;
                    }
                }
                "rerank" | "reranking" | "LLAMA_ARG_RERANKING" => {
                    if let Some(on) = flag(value) {
                        out.reranker = on;
                    }
                }
                "mmproj" | "mm" | "LLAMA_ARG_MMPROJ" => {
                    out.mmproj = !value.trim().is_empty();
                }
                "no-mmproj" | "LLAMA_ARG_NO_MMPROJ" => {
                    if let Some(on) = flag(value) {
                        no_mmproj = on;
                    }
                }
                _ => {}
            }
        }
        if no_mmproj {
            out.mmproj = false;
        }
        out
    }

    /// Whether the preset keeps its KV cache in RAM: `no-kv-offload` set (or bare), or `kv-offload`
    /// set false, in the model's own section, else in the global `[*]` one. Within a section any
    /// in-RAM line wins (disagreeing lines make the free-RAM check look at more, never less). The
    /// reader above keeps only the options the editor writes, so these lines are read from the text.
    pub(crate) fn kv_in_ram(&self, model: &str) -> bool {
        let own = self.section(model).and_then(|s| self.kv_in_section(s));
        match own {
            Some(v) => v,
            None => self
                .section("*")
                .and_then(|s| self.kv_in_section(s))
                .unwrap_or(false),
        }
    }

    fn kv_in_section(&self, section: &Section) -> Option<bool> {
        let flag = |v: &str| match v.trim().to_ascii_lowercase().as_str() {
            "" | "true" | "1" | "on" | "yes" => Some(true),
            "false" | "0" | "off" | "no" => Some(false),
            _ => None,
        };
        let mut seen: Option<bool> = None;
        let end = section.end.min(self.lines.len());
        for line in self.lines.get(section.start + 1..end).unwrap_or_default() {
            let Some((key, value)) = option_of(line) else {
                continue;
            };
            let in_ram = match key {
                "no-kv-offload" | "nkvo" | "LLAMA_ARG_NO_KV_OFFLOAD" => flag(value),
                "kv-offload" | "kvo" | "LLAMA_ARG_KV_OFFLOAD" => flag(value).map(|on| !on),
                _ => None,
            };
            if let Some(in_ram) = in_ram {
                seen = Some(seen.unwrap_or(false) || in_ram);
            }
        }
        seen
    }

    /// The file's lines (`text.split('\n')`), as `prepare` edits them.
    pub(crate) fn lines(&self) -> &[String] {
        &self.lines
    }

    /// A section's header line and end (exclusive), and its canonical options.
    pub(crate) fn span(&self, name: &str) -> Option<(usize, usize, &Options)> {
        self.section(name)
            .map(|s| (s.start, s.end, s.options.as_slice()))
    }

    /// `get(model).fields`: every editable field name, in `llamacpp_presets::FIELDS` order.
    pub fn field_names() -> Vec<&'static str> {
        llamacpp_presets::FIELDS.iter().map(|f| f.name).collect()
    }

    /// `{...profile.defaults, ...profile.options}` of `get(model)`.
    pub fn current(&self, model: &str) -> Vec<(&'static str, String)> {
        let mut out = self
            .section("*")
            .map(|s| s.options.clone())
            .unwrap_or_default();
        if let Some(s) = self.section(model) {
            for (k, v) in &s.options {
                put(&mut out, k, v.clone());
            }
        }
        out
    }

    /// `files(model)`: the container paths its section loads.
    pub fn files(&self, model: &str) -> (Option<String>, Option<String>) {
        let (mut m, mut mm) = (None, None);
        if let Some(s) = self.section(model) {
            for line in self.lines.get(s.start + 1..s.end).into_iter().flatten() {
                match file_of(line) {
                    Some(("model", v)) => m = Some(v.to_owned()),
                    Some((_, v)) => mm = Some(v.to_owned()),
                    None => {}
                }
            }
        }
        (m, mm)
    }

    /// The speculative draft model's file: not an editable option, so `parse` does not keep it
    /// (`draftFile` in core `llamacpp-presets.cjs`, sbstndalton/noevia#2215).
    pub fn draft_file(&self, model: &str) -> Option<String> {
        let s = self.section(model)?;
        let mut file = None;
        for line in self.lines.get(s.start + 1..s.end).into_iter().flatten() {
            if let Some((key, value)) = line.split_once('=') {
                let value = value.trim();
                if key.trim() == "spec-draft-model" && !value.is_empty() {
                    file = Some(value.to_owned());
                }
            }
        }
        file
    }
}

// ── The model's files (llamacpp-manager.cjs modelFiles, localFile) ───────────────────────────

/// A file reference as the JS holds it: a string, or a truthy value of another type.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FileRef {
    Path(String),
    NotAString,
}

/// What the listing's `status.args` was for the model.
enum Args {
    List(Vec<Value>),
    /// A truthy non-array: `args.findIndex` throws outside the JS's try.
    Throws,
}

fn units_eq(a: &[u16], b: &str) -> bool {
    a.iter().copied().eq(b.encode_utf16())
}

/// `listing.body?.data?.find(m=>m.id===model)?.status?.args||[]`, inside the JS's try.
fn args_of(listing: &Read, model: &str) -> Args {
    let empty = Args::List(Vec::new());
    let Read::Done { body, .. } = listing else {
        return empty;
    };
    let Some(Value::Arr(rows)) = body.get("data") else {
        // Missing, null, or not an array (`find` is not a function: caught).
        return empty;
    };
    for row in rows {
        match row {
            // `m.id` of null throws inside the try.
            Value::Null | Value::Deep => return empty,
            Value::Obj(_) => {}
            _ => continue,
        }
        if !matches!(row.get("id"), Some(Value::Str(s)) if units_eq(s, model)) {
            continue;
        }
        let args = match row.get("status") {
            Some(status @ Value::Obj(_)) => status.get("args"),
            Some(Value::Deep) => return empty,
            _ => None,
        };
        return match args {
            Some(Value::Arr(items)) => Args::List(items.clone()),
            v if !server_stats::js::truthy(v) => empty,
            _ => Args::Throws,
        };
    }
    empty
}

/// `flag(names) || fallback`.
fn flag(args: &[Value], names: &[&str], fallback: Option<String>) -> Option<FileRef> {
    let i = args
        .iter()
        .position(|a| matches!(a, Value::Str(s) if names.iter().any(|n| units_eq(s, n))));
    let v = i.and_then(|i| args.get(i + 1));
    if server_stats::js::truthy(v) {
        return Some(match v {
            Some(Value::Str(s)) => FileRef::Path(String::from_utf16_lossy(s)),
            _ => FileRef::NotAString,
        });
    }
    fallback.map(FileRef::Path)
}

/// Node `path.posix.join(root, rest)` (normalised; a trailing slash kept).
fn join(root: &str, rest: &str) -> String {
    let joined = if rest.is_empty() {
        root.to_owned()
    } else {
        format!("{root}/{rest}")
    };
    let absolute = joined.starts_with('/');
    let trailing = joined.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let mut out = parts.join("/");
    if absolute {
        out.insert(0, '/');
    }
    if out.is_empty() {
        out.push('.');
    }
    if trailing && !out.ends_with('/') {
        out.push('/');
    }
    out
}

/// Where the inference host mounts the model library (read-only): a preset's `model = /library/...`.
pub(crate) const LIBRARY_PREFIX: &str = "/library/";

/// Parses a split GGUF container path (`<stem>-<idx:05>-of-<total:05>.<ext>`) from the
/// filename component only (never matching a directory segment). Returns `(stem_with_dir, idx, total, ext)`.
fn parse_split_path(container: &str) -> Option<(&str, u32, u32, &str)> {
    const SUFFIX_LEN: usize = 15; // "-00001-of-00002"
    let slash = container.rfind('/').map_or(0, |i| i + 1);
    let file = container.get(slash..)?;
    let dot = file.rfind('.')?;
    if dot + 1 >= file.len() || dot < SUFFIX_LEN {
        return None;
    }
    let span = file.get(dot - SUFFIX_LEN..dot)?.as_bytes();
    if span.first() != Some(&b'-') || span.get(6..10) != Some(b"-of-") {
        return None;
    }
    let digits = |bs: &[u8]| -> Option<u32> {
        if bs.len() != 5 || !bs.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(bs).ok()?.parse::<u32>().ok()
    };
    let idx = digits(span.get(1..6)?)?;
    let total = digits(span.get(10..15)?)?;
    Some((
        container.get(..slash + dot - SUFFIX_LEN)?,
        idx,
        total,
        file.get(dot..)?,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelFileError {
    Missing,
    IncompleteSplit,
}

impl Sizing {
    /// The size of the file a library path (`/library/...`) names (summing every shard of a split
    /// model, `None` when any shard is missing), read from `LLAMACPP_LIBRARY_PATH` with the same
    /// containment as [`Sizing::local_file`] (the real path stays inside the library, so a link out is refused,
    /// and it must be a file). `None`: no library configured, not a library path, not a file, or unreadable.
    pub(crate) fn library_file_bytes(&self, container: &str) -> Option<u64> {
        if self.library_path.is_empty() || !container.starts_with(LIBRARY_PREFIX) {
            return None;
        }
        self.local_model_file(Some(&FileRef::Path(container.to_owned())))
            .ok()
            .map(|(_, size)| size)
    }

    /// [`Sizing::local_file`] for a container path (the maintenance work, model_maint).
    pub(crate) fn local_file_path(&self, container: &str) -> Option<(PathBuf, u64)> {
        self.local_file(Some(&FileRef::Path(container.to_owned())))
    }

    /// Resolves a model file under the read-only mounts; for a split model (`-00001-of-NNNNN.<ext>`),
    /// sums the byte size of every shard `1..=total` (each checked with [`Sizing::local_file`]) and
    /// returns shard 1's real path for GGUF header metadata. Refuses (`IncompleteSplit`) when any
    /// shard is missing, outside the mount, or the split index/count is invalid.
    fn local_model_file(&self, r: Option<&FileRef>) -> Result<(PathBuf, u64), ModelFileError> {
        let Some(FileRef::Path(container)) = r else {
            return Err(ModelFileError::Missing);
        };
        let Some((primary_file, primary_size)) = self.local_file(r) else {
            return Err(ModelFileError::Missing);
        };
        let Some((stem, idx, total, ext)) = parse_split_path(container) else {
            return Ok((primary_file, primary_size));
        };
        if idx == 0 || total == 0 || idx > total || total > MAX_SPLIT_PARTS {
            return Err(ModelFileError::IncompleteSplit);
        }
        if total == 1 {
            return Ok((primary_file, primary_size));
        }
        let mut total_bytes: u64 = 0;
        let mut first_shard: Option<PathBuf> = None;
        for part in 1..=total {
            let (path, size) = if part == idx {
                (primary_file.clone(), primary_size)
            } else {
                let sibling = format!("{stem}-{part:05}-of-{total:05}{ext}");
                self.local_file(Some(&FileRef::Path(sibling)))
                    .ok_or(ModelFileError::IncompleteSplit)?
            };
            if part == 1 {
                first_shard = Some(path);
            }
            total_bytes = total_bytes
                .checked_add(size)
                .ok_or(ModelFileError::IncompleteSplit)?;
        }
        Ok((first_shard.unwrap_or(primary_file), total_bytes))
    }

    /// llamacpp-manager.cjs `localFile`: the real file and its size under a read-only mount.
    fn local_file(&self, r: Option<&FileRef>) -> Option<(PathBuf, u64)> {
        let Some(FileRef::Path(container)) = r else {
            return None;
        };
        for (prefix, root) in [
            ("/models/", &self.models_path),
            ("/cache/", &self.cache_path),
            (LIBRARY_PREFIX, &self.library_path),
        ] {
            if root.is_empty() {
                continue;
            }
            let Some(rest) = container.strip_prefix(prefix) else {
                continue;
            };
            let base = std::fs::canonicalize(root).ok()?;
            let real = std::fs::canonicalize(join(root, rest)).ok()?;
            let mut within = base.into_os_string();
            within.push("/");
            if !real
                .as_os_str()
                .as_encoded_bytes()
                .starts_with(within.as_encoded_bytes())
            {
                return None;
            }
            let meta = std::fs::metadata(&real).ok()?;
            let size = meta.len();
            return meta.is_file().then_some((real, size));
        }
        None
    }
}

// ── GGUF header (gguf-meta.cjs readSummaryWasm) ──────────────────────────────────────────────

const READ_CHUNK: u64 = 4 * 1024;
const MAX_ROUNDS: usize = 64;
const MAX_SENT_WINDOWS: u64 = 8;

struct Held {
    off: u64,
    bytes: Vec<u8>,
}

fn read_range(f: &mut std::fs::File, from: u64, to: u64) -> Result<Vec<u8>, String> {
    let len = usize::try_from(to.saturating_sub(from))
        .map_err(|_| "GGUF length out of range".to_string())?;
    let mut out = vec![0u8; len];
    f.seek(SeekFrom::Start(from))
        .map_err(|_| "Unexpected end of GGUF header".to_string())?;
    let mut at = 0;
    while at < len {
        let Some(rest) = out.get_mut(at..) else {
            break;
        };
        let n = f.read(rest).map_err(|e| format!("{}: {e}", io_code(&e)))?;
        if n == 0 {
            return Err("Unexpected end of GGUF header".into());
        }
        at += n;
    }
    Ok(out)
}

fn io_code(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "EACCES",
        std::io::ErrorKind::NotFound => "ENOENT",
        _ => "EIO",
    }
}

/// The summary JSON text (crates/gguf `node::summary`, with the wasm wrapper's checks), or the
/// message the JS throws.
fn read_summary(file: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(file).map_err(|e| {
        let what = match e.kind() {
            std::io::ErrorKind::PermissionDenied => "permission denied",
            std::io::ErrorKind::NotFound => "no such file or directory",
            _ => "i/o error",
        };
        format!("{}: {what}, open '{}'", io_code(&e), file.display())
    })?;
    let size = f
        .metadata()
        .map_err(|e| format!("{}: {e}", io_code(&e)))?
        .len();
    let max_window = gguf::node::MAX_WINDOW_BYTES as u64;
    let too_large = || "GGUF header could not be checked (too_large)".to_string();
    let first = size.min(READ_CHUNK).min(max_window);
    let mut segs: Vec<Held> = if first > 0 {
        vec![Held {
            off: 0,
            bytes: read_range(&mut f, 0, first)?,
        }]
    } else {
        Vec::new()
    };
    let byte_budget = MAX_SENT_WINDOWS * max_window;
    let mut sent = 0u64;
    let len = |h: &Held| h.bytes.len() as u64;
    for round in 0.. {
        if round >= MAX_ROUNDS {
            return Err(too_large());
        }
        sent += segs.iter().map(len).sum::<u64>();
        if sent > byte_budget {
            return Err(too_large());
        }
        // dav-parse-wasm.cjs ggufSummary's own checks.
        if segs.len() > gguf::node::MAX_SEGMENTS || segs.iter().map(len).sum::<u64>() > max_window {
            return Err(too_large());
        }
        let view: Vec<gguf::node::Segment<'_>> = segs
            .iter()
            .map(|h| gguf::node::Segment {
                off: h.off,
                bytes: &h.bytes,
            })
            .collect();
        let (at, end) = match gguf::node::summary(size, &view) {
            Ok(text) => return Ok(text),
            Err(gguf::node::Fault::Need { at, end }) => {
                let held = segs.iter().any(|s| s.off <= at && end <= s.off + len(s));
                if held || at >= end || end > size {
                    return Err("GGUF header could not be checked (reply)".into());
                }
                (at, end)
            }
            Err(gguf::node::Fault::Depth) => {
                return Err("GGUF header could not be checked (depth)".into())
            }
            Err(gguf::node::Fault::Kept) => {
                return Err("GGUF header could not be checked (kept)".into())
            }
            Err(fault) => {
                return Err(fault
                    .js_message()
                    .unwrap_or_else(|| "GGUF header could not be checked (reply)".into()))
            }
        };
        let run = segs
            .iter()
            .find(|x| x.off <= at && at <= x.off + len(x) + READ_CHUNK);
        let start = run.map_or(at, |r| at.min(r.off + len(r)));
        let run_len = run.map_or(0, len);
        // Merge every held range [start, hi) touches into one: (lo, hi, kept indices, total).
        let merge = |hi0: u64| {
            let (mut lo, mut hi) = (start, hi0);
            let mut keep = Vec::new();
            for (i, x) in segs.iter().enumerate() {
                if x.off <= hi && x.off + len(x) >= lo {
                    lo = lo.min(x.off);
                    hi = hi.max(x.off + len(x));
                } else {
                    keep.push(i);
                }
            }
            let total = keep
                .iter()
                .filter_map(|&i| segs.get(i))
                .map(len)
                .sum::<u64>()
                + (hi - lo);
            (lo, hi, keep, total)
        };
        let generous = size.min(end.max(at + run_len.max(READ_CHUNK)));
        let least = merge(end);
        if least.3 > max_window || least.2.len() >= gguf::node::MAX_SEGMENTS {
            return Err(too_large());
        }
        let mut m = merge(generous.min(least.1 + (max_window - least.3)));
        if m.3 > max_window {
            m = least;
        }
        let bytes = read_range(&mut f, m.0, m.1)?;
        let mut next: Vec<Held> = Vec::with_capacity(m.2.len() + 1);
        let mut old: Vec<Option<Held>> = segs.into_iter().map(Some).collect();
        for i in m.2 {
            if let Some(h) = old.get_mut(i).and_then(Option::take) {
                next.push(h);
            }
        }
        next.push(Held { off: m.0, bytes });
        next.sort_by_key(|h| h.off);
        segs = next;
    }
    Err(too_large())
}

// ── The answers ──────────────────────────────────────────────────────────────────────────────

/// A JSON string as `JSON.stringify` writes it.
fn js_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

fn error_body(message: &str) -> String {
    format!(r#"{{"error":{}}}"#, js_string(message))
}

/// Where the read stopped before the sizing: an answer readModel gave, or a throw.
enum Stop {
    Answer(u16, String),
    Thrown(Thrown),
}

/// What readModel read: the summary text and the two sizes.
struct ModelRead {
    summary: String,
    model_file: PathBuf,
    model_bytes: u64,
    mmproj_bytes: u64,
}

impl Sizing {
    /// The auto-tune runner's `planFacts(model)` (llamacpp-manager.cjs): `{ meta, modelBytes,
    /// mmprojBytes }` of the model's GGUF, or `None` where `readModel` answers an error.
    pub(crate) async fn plan_facts(self: &Arc<Self>, model: &str) -> Option<JValue> {
        let file = self.presets.clone()?;
        let listing = self.listing().await;
        let me = Arc::clone(self);
        let m = model.to_owned();
        let read = tokio::task::spawn_blocking(move || me.read_model(&file, &m, &listing).ok())
            .await
            .ok()
            .flatten()?;
        let meta = js_json::wtf16::parse(&meta_json(&read.summary)).ok()?;
        Some(JValue::obj([
            ("meta", meta),
            ("modelBytes", JValue::Num(read.model_bytes as f64)),
            ("mmprojBytes", JValue::Num(read.mmproj_bytes as f64)),
        ]))
    }

    /// `autoconfig.modelsPath` is set (the read-only models mount).
    pub(crate) fn has_models_mount(&self) -> bool {
        !self.models_path.is_empty()
    }

    /// `budgetFaultReason()`'s condition: the boot-time memory limit could not be evaluated.
    pub(crate) fn budget_fault(&self) -> Option<String> {
        self.budget_fault
            .then(|| "The memory limit could not be evaluated.".to_owned())
    }

    /// llamacpp-manager.cjs `readModel` after `modelFiles`' listing read.
    fn read_model(&self, file: &Path, model: &str, listing: &Read) -> Result<ModelRead, Stop> {
        // `fromPreset` (presets.files, which may throw) is read before `flag` runs, and only
        // `flag` finds out that a truthy `args` is not an array.
        let args = args_of(listing, model);
        let (preset_model, preset_mmproj) = read_presets(file).map_err(Stop::Thrown)?.files(model);
        let args = match args {
            Args::List(a) => a,
            Args::Throws => {
                return Err(Stop::Thrown(Thrown::plain(
                    "args.findIndex is not a function",
                )))
            }
        };
        let model_ref = flag(&args, &["--model", "-m"], preset_model);
        let mmproj_ref = flag(&args, &["--mmproj", "-mm"], preset_mmproj)
            .filter(|r| !matches!(r, FileRef::Path(p) if p.is_empty()));
        let (model_file, model_bytes) = match self.local_model_file(model_ref.as_ref()) {
            Ok(found) => found,
            Err(ModelFileError::Missing) => {
                return Err(Stop::Answer(404, error_body(NO_MODEL_FILE)));
            }
            Err(ModelFileError::IncompleteSplit) => {
                return Err(Stop::Answer(404, error_body(MISSING_SPLIT_PART)));
            }
        };
        let mmproj = match &mmproj_ref {
            Some(r) => match self.local_file(Some(r)) {
                Some(found) => Some(found),
                None => return Err(Stop::Answer(404, error_body(NO_PROJECTOR))),
            },
            None => None,
        };
        let summary = read_summary(&model_file).map_err(|m| {
            Stop::Answer(
                422,
                error_body(&format!("Could not read model metadata: {m}")),
            )
        })?;
        Ok(ModelRead {
            summary,
            model_file,
            model_bytes,
            mmproj_bytes: mmproj.map_or(0, |(_, n)| n),
        })
    }
}

/// The summary as `JSON.stringify` hands the revived object to the strict port: NaN and
/// ±Infinity become `null`, -0 becomes `0` (see the module documentation).
fn meta_json(summary: &str) -> String {
    if !summary.contains("{\"$num\":") {
        return summary.to_owned();
    }
    summary
        .replace(r#"{"$num":"-0"}"#, "0")
        .replace(r#"{"$num":"NaN"}"#, "null")
        .replace(r#"{"$num":"Infinity"}"#, "null")
        .replace(r#"{"$num":"-Infinity"}"#, "null")
}

fn current_json(current: &[(&'static str, String)]) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in current.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&js_string(k));
        out.push(':');
        out.push_str(&js_string(v));
    }
    out.push('}');
    out
}

fn num(n: f64) -> String {
    if n.is_finite() {
        llamacpp_autoconfig::number_string(n)
    } else {
        "null".into()
    }
}

/// One strict port operation: the answer text, or `None` when the port refused.
fn port(op: u8, args: &str) -> Option<String> {
    let mut input = Vec::with_capacity(args.len() + 1);
    input.push(op);
    input.extend_from_slice(args.as_bytes());
    let (status, text) = llamacpp_autoconfig::call(&input);
    (status == 0 && text.starts_with('{') && text.len() > 2).then_some(text)
}

/// `{"a":…,"b":…, ...rest}` where `rest` is an object's JSON text with none of the leading keys.
fn spread(lead: &str, rest: &str) -> String {
    format!("{lead},{}", rest.strip_prefix('{').unwrap_or(rest))
}

impl Sizing {
    /// The answer for `route` (status, JSON text) to a signed-in caller. `model` is
    /// `url.searchParams.get('model')`.
    pub async fn answer(
        self: &Arc<Self>,
        route: Route,
        admin: bool,
        model: Option<String>,
        budget: impl std::future::Future<Output = Option<f64>>,
    ) -> (u16, String) {
        if !admin {
            return (403, error_body(ADMIN_REQUIRED));
        }
        let model = model.unwrap_or_default();
        if self.kind != server_stats::Kind::LlamaCpp {
            return match route {
                Route::Estimate => (404, error_body("Memory estimates need the native engine")),
                Route::Suggest => (404, error_body("Native preset suggestions are unavailable")),
            };
        }
        if route == Route::Estimate && (model.is_empty() || model.encode_utf16().count() > 200) {
            return (400, error_body("Choose a model"));
        }
        let Some(file) = self.presets.clone() else {
            return (
                501,
                error_body(&format!(
                    "{}; configure LLAMACPP_PRESET_PATH is not exposed by this llama.cpp adapter",
                    match route {
                        Route::Estimate => "Memory estimates",
                        Route::Suggest => "Native preset suggestions",
                    }
                )),
            );
        };
        if self.models_path.is_empty() {
            return (
                501,
                error_body(match route {
                    Route::Estimate => "Estimates need the model directory mounted read-only; set LLAMACPP_MODELS_PATH.",
                    Route::Suggest => "Suggestions need the model directory mounted read-only; set LLAMACPP_MODELS_PATH.",
                }),
            );
        }
        // Keep this lazy: authorization and configuration refusals precede the bridge call.
        let Some(inference) = budget.await.filter(|n| n.is_finite() && *n > 0.0) else {
            return (
                503,
                error_body("The inference memory budget could not be read."),
            );
        };
        let budget_gib = self.sizing_budget_gib(inference);
        let m = model.clone();
        let f = file.clone();
        let profile = tokio::task::spawn_blocking(move || {
            read_presets(&f).map(|p| (p.revision.clone(), p.current(&m)))
        })
        .await;
        let Ok(profile) = profile else {
            return (503, error_body("The model profiles could not be read."));
        };
        if route == Route::Suggest
            && budget_gib.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        {
            return (501, error_body("Suggestions need an inference memory budget; set LLAMACPP_AUTOCONFIG_MEMORY_GIB or LLAMACPP_MEMORY_LIMIT."));
        }
        let thrown = |t: Thrown| -> (u16, String) {
            let public = t.status.is_some_and(|s| s < 500) && !t.message.is_empty();
            match route {
                // routes/models.cjs: 500 with clientMessage(e, …).
                Route::Estimate => (
                    500,
                    error_body(if public {
                        &t.message
                    } else {
                        "Could not estimate memory for this model."
                    }),
                ),
                // index.cjs errorResponse: a 4xx keeps its status and message.
                Route::Suggest => match t.status {
                    Some(s) if (400..500).contains(&s) => (s, error_body(&t.message)),
                    _ => (500, error_body("Internal error")),
                },
            }
        };
        let (revision, current) = match profile {
            Ok(p) => p,
            Err(t) => return thrown(t),
        };
        // modelFiles: the router's listing (a failure or a timeout is no listing).
        let listing = self.engine.listing().await;
        let me = Arc::clone(self);
        let m = model.clone();
        let read = tokio::task::spawn_blocking(move || me.read_model(&file, &m, &listing)).await;
        let read = match read {
            Ok(Ok(r)) => r,
            Ok(Err(Stop::Answer(status, body))) => return (status, body),
            Ok(Err(Stop::Thrown(t))) => return thrown(t),
            Err(_) => return thrown(Thrown::plain("")),
        };
        let meta = meta_json(&read.summary);
        let sizes = format!(
            r#""modelBytes":{},"mmprojBytes":{}"#,
            num(read.model_bytes as f64),
            num(read.mmproj_bytes as f64)
        );
        let current = current_json(&current);
        match route {
            Route::Estimate => {
                let args = format!(r#"{{"meta":{meta},{sizes},"current":{current}}}"#);
                let Some(inputs) = port(2, &args) else {
                    return (
                        503,
                        format!(
                            r#"{{"error":{},"code":"autoconfig_impl"}}"#,
                            js_string(IMPL_INPUTS_ERROR)
                        ),
                    );
                };
                let budget = if budget_gib > 0.0 {
                    num(budget_gib)
                } else {
                    "null".into()
                };
                (
                    200,
                    spread(
                        &format!(r#"{{"model":{},"budgetGib":{budget}"#, js_string(&model)),
                        &inputs,
                    ),
                )
            }
            Route::Suggest => {
                let args = format!(
                    r#"{{"meta":{meta},{sizes},"budgetGib":{},"current":{current},"cacheRamMaxMib":{}}}"#,
                    num(budget_gib),
                    num(self.cache_ram_max_mib)
                );
                let arch = serde_json::from_str::<serde_json::Value>(&read.summary)
                    .ok()
                    .and_then(|v| v.get("arch").and_then(|a| a.as_str()).map(js_string))
                    .unwrap_or_else(|| "\"\"".into());
                let lead = format!(
                    r#"{{"model":{},"revision":{},"arch":{arch}"#,
                    js_string(&model),
                    js_string(&revision)
                );
                let result = port(1, &args).unwrap_or_else(|| {
                    format!(
                        r#"{{"error":{},"code":"autoconfig_impl","unverified":"impl_refused"}}"#,
                        js_string(IMPL_SUGGEST_ERROR)
                    )
                });
                (200, spread(&lead, &result))
            }
        }
    }
}

impl Sizing {
    /// llamacpp-manager.cjs `footprint`: what loading `model` with its current preset would use, as the port's JSON
    /// text, or `None` when it cannot be told (no presets or model mount, unreadable metadata, a port refusal).
    pub(crate) fn footprint(&self, model: &str, listing: &Read) -> Option<String> {
        let file = self.presets.as_deref()?;
        if self.models_path.is_empty() {
            return None;
        }
        let current = read_presets(file).ok()?.current(model);
        let read = self.read_model(file, model, listing).ok()?;
        let args = format!(
            r#"{{"meta":{},"modelBytes":{},"mmprojBytes":{},"options":{},"model":{}}}"#,
            meta_json(&read.summary),
            num(read.model_bytes as f64),
            num(read.mmproj_bytes as f64),
            current_json(&current),
            js_string(model),
        );
        port(3, &args)
    }
}

impl Sizing {
    /// `presetRefusal`'s `readModel(model)` (llamacpp-manager.cjs): the leading members of the
    /// estimate's arguments, `"meta":…,"modelBytes":…,"mmprojBytes":…`, or `None` where the read
    /// answers an error or throws (the JS's `.catch(() => ({ error }))`; no estimate then).
    pub(crate) fn read_facts(&self, model: &str, listing: &Read) -> Option<String> {
        let file = self.presets.as_deref()?;
        let read = self.read_model(file, model, listing).ok()?;
        Some(format!(
            r#""meta":{},"modelBytes":{},"mmprojBytes":{}"#,
            meta_json(&read.summary),
            num(read.model_bytes as f64),
            num(read.mmproj_bytes as f64),
        ))
    }
}

/// One strict operation of crates/llamacpp-autoconfig (see [`port`]): the answer text, or `None`
/// where the port refused (the JS's `AutoconfigImplError`).
pub(crate) fn strict(op: u8, args: &str) -> Option<String> {
    port(op, args)
}

/// `url.searchParams.get('model')` of the request target.
pub fn model_param(uri: &axum::http::Uri) -> Option<String> {
    let target = uri
        .path_and_query()
        .map_or_else(|| uri.path(), |pq| pq.as_str());
    let base = url::Url::parse("http://h").ok()?;
    let parsed = url::Url::options()
        .base_url(Some(&base))
        .parse(target)
        .ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == "model")
        .map(|(_, v)| v.into_owned())
}

pub fn respond(status: u16, body: String) -> Response<Body> {
    reply::json_text(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        body,
        true,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// The KV flag is read from the models file's own lines (the reader keeps only editor options).
    #[test]
    fn the_kv_flag_is_read_from_both_spellings_and_the_global_section() {
        let kv = |text: &str, model: &str| parse_presets(text.to_owned()).unwrap().kv_in_ram(model);
        assert!(!kv("[a]\nctx-size = 8192\n", "a"));
        assert!(kv("[a]\nctx-size = 8192\nno-kv-offload = true\n", "a"));
        assert!(kv("[a]\nno-kv-offload =\n", "a"), "bare flag");
        assert!(kv("[a]\nno-kv-offload = TRUE\n", "a"));
        assert!(kv("[a]\nno-kv-offload = 1\n", "a"));
        assert!(!kv("[a]\nno-kv-offload = false\n", "a"));
        assert!(!kv("[a]\nno-kv-offload = 0\n", "a"));
        // The other spelling.
        for v in ["false", "0", "off", "no", "FALSE"] {
            assert!(kv(&format!("[a]\nkv-offload = {v}\n"), "a"), "{v}");
        }
        for v in ["true", "1", "on"] {
            assert!(!kv(&format!("[a]\nkv-offload = {v}\n"), "a"), "{v}");
        }
        assert!(kv("[a]\nkvo = false\n", "a") && kv("[a]\nnkvo = true\n", "a"));
        // The global section holds it for every preset; the preset's own value wins.
        let global = "[*]\nno-kv-offload = true\n[a]\nctx-size = 1\n[b]\nno-kv-offload = false\n[c]\nkv-offload = true\n";
        assert!(kv(global, "a"));
        assert!(!kv(global, "b"));
        assert!(!kv(global, "c"));
        assert!(
            kv(global, "not-in-the-file"),
            "a model without a section takes the global one"
        );
        // Disagreeing lines in one section: the check looks at more, never less.
        assert!(kv("[a]\nno-kv-offload = true\nkv-offload = true\n", "a"));
        // Comments and other sections do not leak in.
        assert!(!kv(
            "[a]\n; no-kv-offload = true\n# kv-offload = false\n[b]\nno-kv-offload = true\n",
            "a"
        ));
        assert!(!kv("", "a"));
    }

    #[test]
    fn ini_lines_follow_the_javascript_regexes() {
        assert_eq!(header_of("[a]"), Some("a"));
        assert_eq!(header_of("  [a b] ; note"), Some("a b"));
        assert_eq!(header_of("[a]\r"), Some("a"), "\\s takes the CR");
        assert_eq!(header_of("[a] ;c\r"), None, ". does not take the CR");
        assert_eq!(header_of("[]"), None);
        assert_eq!(header_of("[a] x"), None);
        assert_eq!(header_of("\u{feff}[a]"), Some("a"), "the BOM is \\s");
        assert_eq!(option_of(" model   =  /m/x  "), Some(("model", "/m/x")));
        assert_eq!(option_of("c=\u{2028}8192"), Some(("c", "8192")));
        assert_eq!(option_of("c = 81\u{2028}92"), None);
        assert_eq!(option_of("k ="), Some(("k", "")));
        assert_eq!(option_of("= v"), None);
        assert_eq!(option_of("a b = c"), None);
        assert_eq!(file_of("mmproj = /p"), Some(("mmproj", "/p")));
        assert_eq!(file_of("m=/q"), Some(("model", "/q")));
        assert_eq!(file_of("models = /q"), None);
        assert_eq!(canonical("LLAMA_ARG_CACHE_RAM"), Some("cache-ram"));
        assert_eq!(canonical("unknown"), None);
    }

    #[test]
    fn join_is_node_path_join() {
        assert_eq!(join("/r/models", "a/../b.gguf"), "/r/models/b.gguf");
        assert_eq!(join("/r/models", "../outside"), "/r/outside");
        assert_eq!(join("/r/models", ""), "/r/models");
        assert_eq!(join("/r/models/", "sub/"), "/r/models/sub/");
        assert_eq!(join("rel", "../../x"), "../x");
        assert_eq!(join("/", "../../x"), "/x");
    }

    #[test]
    fn the_live_admission_budget_is_lowered_only_by_the_explicit_sizing_cap() {
        let engine = Arc::new(
            server_stats::Engine::new(
                server_stats::Kind::LlamaCpp,
                "http://127.0.0.1:9/v1",
                None,
                server_stats::Timeouts::default(),
            )
            .unwrap(),
        );
        for (cap, expected) in [
            (None, 8.0),
            (Some("3.5"), 3.5),
            (Some("12"), 8.0),
            (Some("-1"), 8.0),
        ] {
            let sizing =
                Sizing::from_lookup(server_stats::Kind::LlamaCpp, Arc::clone(&engine), &|key| {
                    if key == "LLAMACPP_AUTOCONFIG_MEMORY_GIB" {
                        cap.map(str::to_owned)
                    } else {
                        None
                    }
                });
            assert_eq!(sizing.sizing_budget_gib(8.0), expected);
        }
    }

    #[test]
    fn split_model_file_sums_every_part_and_refuses_when_a_part_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("split");
        std::fs::create_dir(&sub).unwrap();
        let p1 = sub.join("demo-00001-of-00003.gguf");
        let p2 = sub.join("demo-00002-of-00003.gguf");
        let p3 = sub.join("demo-00003-of-00003.gguf");
        std::fs::write(&p1, vec![0u8; 100]).unwrap();
        std::fs::write(&p2, vec![0u8; 250]).unwrap();
        std::fs::write(&p3, vec![0u8; 150]).unwrap();

        let engine = Arc::new(
            server_stats::Engine::new(
                server_stats::Kind::LlamaCpp,
                "http://127.0.0.1:9/v1",
                None,
                server_stats::Timeouts::default(),
            )
            .unwrap(),
        );
        let root = dir.path().to_str().unwrap().to_owned();
        let s = Sizing::from_lookup(server_stats::Kind::LlamaCpp, engine, &|k| match k {
            "LLAMACPP_MODELS_PATH" | "LLAMACPP_LIBRARY_PATH" => Some(root.clone()),
            _ => None,
        });

        // Complete 3-part split sums all three shards, whether referenced via shard 1 or shard 2.
        let (f1, total1) = s
            .local_model_file(Some(&FileRef::Path(
                "/models/split/demo-00001-of-00003.gguf".into(),
            )))
            .unwrap();
        assert_eq!(total1, 500);
        assert_eq!(f1, std::fs::canonicalize(&p1).unwrap());
        let (f2, total2) = s
            .local_model_file(Some(&FileRef::Path(
                "/models/split/demo-00002-of-00003.gguf".into(),
            )))
            .unwrap();
        assert_eq!(total2, 500);
        assert_eq!(f2, std::fs::canonicalize(&p1).unwrap());
        assert_eq!(
            s.library_file_bytes("/library/split/demo-00001-of-00003.gguf"),
            Some(500)
        );

        // Missing middle shard refuses (cannot estimate) instead of counting only shard 1.
        std::fs::remove_file(&p2).unwrap();
        assert_eq!(
            s.local_model_file(Some(&FileRef::Path(
                "/models/split/demo-00001-of-00003.gguf".into(),
            ))),
            Err(ModelFileError::IncompleteSplit)
        );
        assert_eq!(
            s.library_file_bytes("/library/split/demo-00001-of-00003.gguf"),
            None
        );

        // A sibling symlink escaping the mount is refused as an incomplete split.
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), vec![0u8; 250]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &p2).unwrap();
        #[cfg(unix)]
        assert_eq!(
            s.local_model_file(Some(&FileRef::Path(
                "/models/split/demo-00001-of-00003.gguf".into(),
            ))),
            Err(ModelFileError::IncompleteSplit)
        );

        // Invalid shard numbers refuse cleanly without unbounded stat loops.
        for bad in [
            "bad-00000-of-00002.gguf",
            "bad-00003-of-00002.gguf",
            "bad-00001-of-00000.gguf",
            "bad-00001-of-99999.gguf",
        ] {
            std::fs::write(sub.join(bad), vec![0u8; 10]).unwrap();
            assert_eq!(
                s.local_model_file(Some(&FileRef::Path(format!("/models/split/{bad}")))),
                Err(ModelFileError::IncompleteSplit),
                "{bad}"
            );
        }

        // A split-like directory name with an ordinary filename is NOT treated as split.
        let dir_split = dir.path().join("pack-00001-of-00002.d");
        std::fs::create_dir(&dir_split).unwrap();
        std::fs::write(dir_split.join("plain.gguf"), vec![0u8; 77]).unwrap();
        let (_, plain_total) = s
            .local_model_file(Some(&FileRef::Path(
                "/models/pack-00001-of-00002.d/plain.gguf".into(),
            )))
            .unwrap();
        assert_eq!(plain_total, 77);
    }

    #[test]
    fn preset_table_derives_from_llamacpp_presets_and_parses_placement_levers() {
        let want: Vec<&str> = llamacpp_presets::FIELDS.iter().map(|f| f.name).collect();
        assert_eq!(Presets::field_names(), want);
        for f in llamacpp_presets::FIELDS {
            assert_eq!(canonical(f.name), Some(f.name), "{}", f.name);
            for alias in f.aliases {
                assert_eq!(canonical(alias), Some(f.name), "{alias} -> {}", f.name);
            }
        }
        let ini = concat!(
            "version = 1\n",
            "[*]\n",
            "t = 8\n",
            "sm = row\n",
            "[placed]\n",
            "model = /models/placed.gguf\n",
            "c = 8192\n",
            "ncmoe = 13\n",
            "ts = 49,33\n",
            "mg = 1\n",
            "LLAMA_ARG_THREADS = 16\n",
        );
        let parsed = parse_presets(ini.to_owned()).unwrap();
        let current = parsed.current("placed");
        let get = |k: &str| {
            current
                .iter()
                .find(|(ck, _)| *ck == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("ctx-size"), Some("8192"));
        assert_eq!(get("n-cpu-moe"), Some("13"));
        assert_eq!(get("tensor-split"), Some("49,33"));
        assert_eq!(get("main-gpu"), Some("1"));
        assert_eq!(get("split-mode"), Some("row"));
        assert_eq!(get("threads"), Some("16"));
    }
}
