//! Fail-closed verification of loaded models in `models.ini` directly against the llama.cpp
//! router's `GET /models` listing (`status.preset`, `source`, `tags`).
//!
//! When noevia's stored reload baseline is missing or stale (for example right after an engine
//! or gate restart), the router still reports the exact effective preset of every loaded model
//! in `status.preset` (`common_preset::to_ini()`). This module proves whether reloading `current`
//! (`GET /models?reload=1`) is guaranteed to keep every model in `loaded` untouched:
//!
//! - Parses `current` with the same strict grammar as [`crate::check`] (no duplicate sections,
//!   no ambiguous headers/lines, no `[default]`, no `:`, no preamble keys other than a single
//!   `version = 1`, no `version` inside sections).
//! - Validates EVERY section in `current` (loaded and non-loaded alike), rejecting duplicate keys,
//!   multiline `\` continuations, reserved router-only flags, or unparseable lines.
//! - Maps known `llama.cpp` option aliases and negated booleans (`common/arg.cpp`) to their
//!   canonical `common_preset::to_ini()` spelling using exact lowercase `is_truthy`/`is_falsey`
//!   (`common/arg.cpp:1426-1432`); any unrecognized alias or uppercase bool fails closed.
//! - Ignores only the four options `llama-server` itself strips before comparing presets
//!   (`host`, `port`, `alias`, `log-colors`; `tools/server/server-models.cpp:1011-1017`).
//!   Note: `server_model_meta::update_args` (`server-models.cpp:457`) strips `ROUTER_RESERVED_ARGS`
//!   in-place on load, and this module additionally fails closed if any reserved key appears in
//!   `models.ini`.
//! - Fails closed if either `models.ini` (even an empty `tags = `) or the router carries any
//!   `tags` (since `status.preset` strips `LLAMA_ARG_TAGS` while reload compares raw option maps).
//! - Requires exact 1-to-1 equality on all `env.*` variables and all remaining options. A
//!   router-CLI overlay (`metrics = 1` or `slots = false`) may be absent from `models.ini` ONLY
//!   when explicitly declared by the caller in `router_cli_overlays` (never inferred heuristically
//!   from router rows) and unused anywhere in `current`.
//!
//! Anything unknown, ambiguous, or mismatched fails closed. Nothing here panics.

use crate::{split, Ambiguity, Verdict, MAX_FILE_BYTES, MAX_LOADED};
use std::collections::{BTreeMap, BTreeSet};

/// One row from the router's `GET /models` `data` array, reduced to what reload verification needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterRow<'a> {
    pub id: &'a str,
    pub source: Option<&'a str>,
    pub preset: Option<&'a str>,
    pub tags: Option<&'a [String]>,
}

/// Options `server-models.cpp` `preset_options_for_compare` strips before deciding whether to
/// unload a running model.
fn is_compare_ignored(canonical_key: &str) -> bool {
    matches!(canonical_key, "host" | "port" | "alias" | "log-colors")
}

/// Non-reserved router CLI flags that `server-models.cpp` overlays via `preset.merge(base_preset)`
/// onto every preset row (`--metrics`, `--no-slots`). Only allowed when explicitly declared by
/// trusted operator configuration (`router_cli_overlays`).
pub fn is_allowed_router_cli_overlay(canonical_key: &str, value: &str) -> bool {
    matches!(
        (canonical_key, value),
        ("metrics", "1") | ("slots", "false")
    )
}

/// Router-owned options (`ROUTER_RESERVED_ARGS` in `server-models.cpp:292-304`) stripped from
/// `status.preset`. Any occurrence in `models.ini` fails closed.
fn is_router_reserved_key(canonical_key: &str) -> bool {
    matches!(
        canonical_key,
        "ssl-key-file"
            | "ssl-cert-file"
            | "api-key"
            | "api-key-file"
            | "models-dir"
            | "models-max"
            | "models-memory-margin"
            | "models-preset"
            | "models-autoload"
            | "connect"
            | "connect-code"
            | "mcp-servers-config"
    )
}

/// Blocked `env.*` variable names (`common/preset.cpp`).
fn is_valid_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return false;
    }
    !matches!(
        name,
        "LD_PRELOAD" | "LD_AUDIT" | "LD_LIBRARY_PATH" | "PATH" | "IFS" | "BASH_ENV" | "ENV"
    )
}

/// Exact case-sensitive `common_arg_utils::is_truthy` / `is_falsey` (`common/arg.cpp:1426-1432`).
fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "on" | "enabled" | "true" | "1" => Some(true),
        "off" | "disabled" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Positive CLI/INI option aliases mapped to their canonical `common_preset::to_ini()` key
/// (`opt.args.back()` without leading dashes, extracted from `llama.cpp` `common/arg.cpp`).
fn positive_alias(key: &str) -> Option<&'static str> {
    match key {
        "C" => Some("cpu-mask"),
        "Cb" => Some("cpu-mask-batch"),
        "Cbd" => Some("cpu-mask-batch-draft"),
        "Cd" => Some("cpu-mask-draft"),
        "Cr" => Some("cpu-range"),
        "Crb" => Some("cpu-range-batch"),
        "Crbd" => Some("cpu-range-batch-draft"),
        "Crd" => Some("cpu-range-draft"),
        "a" => Some("alias"),
        "ag" => Some("agent"),
        "b" => Some("batch-size"),
        "bf" => Some("binary-file"),
        "bs" => Some("backend-sampling"),
        "c" => Some("ctx-size"),
        "cb" => Some("cont-batching"),
        "cdisk" => Some("cache-disk"),
        "cl" => Some("cache-list"),
        "cmoe" => Some("cpu-moe"),
        "cmoed" => Some("cpu-moe-draft"),
        "cnv" => Some("conversation"),
        "co" => Some("color"),
        "cram" => Some("cache-ram"),
        "ctk" => Some("cache-type-k"),
        "ctkd" => Some("cache-type-k-draft"),
        "ctv" => Some("cache-type-v"),
        "ctvd" => Some("cache-type-v-draft"),
        "ctx-checkpoints" | "ctxcp" => Some("swa-checkpoints"),
        "dev" => Some("device"),
        "devd" => Some("device-draft"),
        "dr" => Some("docker-repo"),
        "draft" | "draft-n" => Some("draft-max"),
        "draft-min" => Some("draft-n-min"),
        "e" => Some("escape"),
        "embedding" => Some("embeddings"),
        "f" => Some("file"),
        "fa" => Some("flash-attn"),
        "fitc" => Some("fit-ctx"),
        "fitp" => Some("fit-print"),
        "fitt" => Some("fit-target"),
        "gan" => Some("grp-attn-n"),
        "gaw" => Some("grp-attn-w"),
        "gpu-layers" | "ngl" => Some("n-gpu-layers"),
        "gpu-layers-draft" | "ngld" | "spec-draft-ngl" => Some("n-gpu-layers-draft"),
        "hf" | "hfr" => Some("hf-repo"),
        "hfd" | "hfrd" | "spec-draft-hf" => Some("hf-repo-draft"),
        "hff" => Some("hf-file"),
        "hft" => Some("hf-token"),
        "i" => Some("interactive"),
        "if" => Some("interactive-first"),
        "j" => Some("json-schema"),
        "jf" => Some("json-schema-file"),
        "kvo" => Some("kv-offload"),
        "kvu" => Some("kv-unified"),
        "l" => Some("logit-bias"),
        "lcd" => Some("lookup-cache-dynamic"),
        "lcs" => Some("lookup-cache-static"),
        "lm" => Some("load-mode"),
        "lv" | "verbosity" => Some("log-verbosity"),
        "lzm" => Some("lazy-mode"),
        "m" => Some("model"),
        "md" | "spec-draft-model" => Some("model-draft"),
        "mg" => Some("main-gpu"),
        "mli" => Some("multiline-input"),
        "mm" => Some("mmproj"),
        "mmdev" => Some("mmproj-device"),
        "mmu" => Some("mmproj-url"),
        "mu" => Some("model-url"),
        "n" | "predict" => Some("n-predict"),
        "ncffn" => Some("n-cpu-ffn"),
        "ncmoe" => Some("n-cpu-moe"),
        "ncmoed" | "spec-draft-n-cpu-moe" | "spec-draft-ncmoe" => Some("n-cpu-moe-draft"),
        "np" => Some("parallel"),
        "ns" => Some("sequences"),
        "o" | "output" => Some("output-file"),
        "ot" => Some("override-tensor"),
        "otd" | "spec-draft-override-tensor" => Some("override-tensor-draft"),
        "p" => Some("prompt"),
        "ple" => Some("shard"),
        "ptc" => Some("print-token-count"),
        "r" => Some("reverse-prompt"),
        "rea" => Some("reasoning"),
        "rerank" => Some("reranking"),
        "s" => Some("seed"),
        "sampler-seq" => Some("sampling-seq"),
        "sm" => Some("split-mode"),
        "sp" => Some("special"),
        "spec-draft-cpu-mask" => Some("cpu-mask-draft"),
        "spec-draft-cpu-mask-batch" => Some("cpu-mask-batch-draft"),
        "spec-draft-cpu-moe" => Some("cpu-moe-draft"),
        "spec-draft-cpu-range" => Some("cpu-range-draft"),
        "spec-draft-cpu-range-batch" => Some("cpu-range-batch-draft"),
        "spec-draft-cpu-strict" => Some("cpu-strict-draft"),
        "spec-draft-cpu-strict-batch" => Some("cpu-strict-batch-draft"),
        "spec-draft-device" => Some("device-draft"),
        "spec-draft-p-min" => Some("draft-p-min"),
        "spec-draft-p-split" => Some("draft-p-split"),
        "spec-draft-poll" => Some("poll-draft"),
        "spec-draft-poll-batch" => Some("poll-batch-draft"),
        "spec-draft-prio" => Some("prio-draft"),
        "spec-draft-prio-batch" => Some("prio-batch-draft"),
        "spec-draft-threads" => Some("threads-draft"),
        "spec-draft-threads-batch" => Some("threads-batch-draft"),
        "spec-draft-type-k" => Some("cache-type-k-draft"),
        "spec-draft-type-v" => Some("cache-type-v-draft"),
        "sps" => Some("slot-prompt-similarity"),
        "st" => Some("single-turn"),
        "sys" => Some("system-prompt"),
        "sysf" => Some("system-prompt-file"),
        "t" => Some("threads"),
        "tb" => Some("threads-batch"),
        "tbd" => Some("threads-batch-draft"),
        "td" => Some("threads-draft"),
        "temp" => Some("temperature"),
        "to" => Some("timeout"),
        "top-nsigma" => Some("top-n-sigma"),
        "ts" => Some("tensor-split"),
        "typical" => Some("typical-p"),
        "ub" => Some("ubatch-size"),
        "ui" => Some("webui"),
        "ui-config" => Some("webui-config"),
        "ui-config-file" => Some("webui-config-file"),
        "ui-mcp-proxy" => Some("webui-mcp-proxy"),
        "v" | "verbose" => Some("log-verbose"),
        _ => None,
    }
}

/// Negated boolean aliases mapped to their canonical positive option key (`common/arg.cpp`).
fn negated_alias(key: &str) -> Option<&'static str> {
    match key {
        "nkvo" | "no-kv-offload" => Some("kv-offload"),
        "no-ag" | "no-agent" => Some("agent"),
        "no-cache-idle-slots" => Some("cache-idle-slots"),
        "no-cache-prompt" => Some("cache-prompt"),
        "no-chat-input-special" => Some("chat-input-special"),
        "no-cnv" | "no-conversation" => Some("conversation"),
        "no-cont-batching" | "nocb" => Some("cont-batching"),
        "no-context-shift" => Some("context-shift"),
        "no-cors-credentials" => Some("cors-credentials"),
        "no-display-prompt" => Some("display-prompt"),
        "no-escape" => Some("escape"),
        "no-jinja" => Some("jinja"),
        "no-kv-unified" | "no-kvu" => Some("kv-unified"),
        "no-kv-unified-preempt" => Some("kv-unified-preempt"),
        "no-log-jsonl" => Some("log-jsonl"),
        "no-log-prefix" => Some("log-prefix"),
        "no-log-timestamps" => Some("log-timestamps"),
        "no-mmproj" | "no-mmproj-auto" => Some("mmproj-auto"),
        "no-mmproj-offload" => Some("mmproj-offload"),
        "no-models-autoload" => Some("models-autoload"),
        "no-op-offload" => Some("op-offload"),
        "no-perf" => Some("perf"),
        "no-ppl" => Some("ppl"),
        "no-prefill-assistant" => Some("prefill-assistant"),
        "no-reasoning-preserve" => Some("reasoning-preserve"),
        "no-repack" | "nr" => Some("repack"),
        "no-show-timings" => Some("show-timings"),
        "no-skip-chat-parsing" => Some("skip-chat-parsing"),
        "no-sleep-keep-cache" => Some("sleep-keep-cache"),
        "no-slots" => Some("slots"),
        "no-spec-draft-backend-sampling" => Some("spec-draft-backend-sampling"),
        "no-ssd-kv-direct-io" => Some("ssd-kv-direct-io"),
        "no-ssd-kv-spill-on-shutdown" => Some("ssd-kv-spill-on-shutdown"),
        "no-ui" | "no-webui" => Some("webui"),
        "no-ui-mcp-proxy" | "no-webui-mcp-proxy" => Some("webui-mcp-proxy"),
        "no-warmup" => Some("warmup"),
        _ => None,
    }
}

fn is_ws(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn is_valid_ident(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Parses one `models.ini` line (`kv-line` in `common/preset.cpp:205`), returning `Ok(None)` for
/// comment lines and `Err(Ambiguity::Line)` for malformed lines or multiline continuations.
fn parse_ini_kv(
    line: &str,
    strip_inline_comments: bool,
) -> Result<Option<(&str, &str)>, Ambiguity> {
    if line.starts_with(';') || line.starts_with('#') {
        return Ok(None);
    }
    let Some((raw_key, raw_val)) = line.split_once('=') else {
        return Err(Ambiguity::Line);
    };
    let key = raw_key.trim_matches(is_ws);
    if !is_valid_ident(key) {
        return Err(Ambiguity::Line);
    }
    let mut val = raw_val.trim_start_matches(is_ws);
    if strip_inline_comments {
        if let Some(comment_at) = val.find([';', '#']) {
            val = val.get(..comment_at).ok_or(Ambiguity::Line)?;
        }
    }
    let val = val.trim_end_matches(is_ws);
    // Reject backslash line-escape sequences (we never guess multiline INI values).
    if val.ends_with('\\') {
        return Err(Ambiguity::Line);
    }
    Ok(Some((key, val)))
}

#[derive(Default)]
struct ParsedSection {
    opts: BTreeMap<String, String>,
    envs: BTreeMap<String, String>,
    has_tags: bool,
}

fn parse_models_ini_section(lines: &[&str]) -> Result<ParsedSection, Ambiguity> {
    let mut out = ParsedSection::default();
    for line in lines {
        let Some((key, val)) = parse_ini_kv(line, true)? else {
            continue;
        };
        // `version` is only allowed in the file preamble, never inside a section.
        if key == "version" {
            return Err(Ambiguity::Line);
        }
        if let Some(env_name) = key.strip_prefix("env.") {
            if !is_valid_env_name(env_name) {
                return Err(Ambiguity::Line);
            }
            if out
                .envs
                .insert(env_name.to_owned(), val.to_owned())
                .is_some()
            {
                return Err(Ambiguity::Line);
            }
            continue;
        }
        let (canon_key, canon_val) = if let Some(pos) = negated_alias(key) {
            let b = parse_bool(val).ok_or(Ambiguity::Line)?;
            (pos.to_owned(), if b { "false" } else { "true" }.to_owned())
        } else if let Some(pos) = positive_alias(key) {
            (pos.to_owned(), val.to_owned())
        } else {
            (key.to_owned(), val.to_owned())
        };
        if is_router_reserved_key(&canon_key) {
            return Err(Ambiguity::Line);
        }
        // Fail closed unconditionally whenever `tags` appears (even `tags = `), because
        // `status.preset` strips `LLAMA_ARG_TAGS` while reload compares the raw option map.
        if canon_key == "tags" {
            out.has_tags = true;
            continue;
        }
        if is_compare_ignored(&canon_key) {
            continue;
        }
        if out.opts.insert(canon_key, canon_val).is_some() {
            return Err(Ambiguity::Line);
        }
    }
    Ok(out)
}

/// Parses the router's `status.preset` (`common_preset::to_ini()`) for `expected_id`.
fn parse_router_preset(expected_id: &str, text: &str) -> Result<ParsedSection, Ambiguity> {
    let mut header_seen = false;
    let mut out = ParsedSection::default();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_matches(is_ws);
        if trimmed.is_empty() {
            continue;
        }
        if !header_seen {
            let expected_header = format!("[{expected_id}]");
            if trimmed != expected_header {
                return Err(Ambiguity::Header);
            }
            header_seen = true;
            continue;
        }
        if trimmed.starts_with('[') {
            return Err(Ambiguity::Header);
        }
        let Some((key, val)) = parse_ini_kv(trimmed, false)? else {
            return Err(Ambiguity::Line);
        };
        if let Some(env_name) = key.strip_prefix("env.") {
            if !is_valid_env_name(env_name) {
                return Err(Ambiguity::Line);
            }
            if out
                .envs
                .insert(env_name.to_owned(), val.to_owned())
                .is_some()
            {
                return Err(Ambiguity::Line);
            }
            continue;
        }
        if is_compare_ignored(key) {
            continue;
        }
        if out.opts.insert(key.to_owned(), val.to_owned()).is_some() {
            return Err(Ambiguity::Line);
        }
    }
    if !header_seen {
        return Err(Ambiguity::Header);
    }
    Ok(out)
}

/// Checks whether reloading `current` (`models.ini`) is provably safe for every model in `loaded`,
/// using the router's `GET /models` listing (`rows`) and any explicitly declared router CLI
/// overlays (`router_cli_overlays`, e.g. `&[("metrics", "1")]`).
pub fn check_against_router(
    current: &str,
    rows: &[RouterRow<'_>],
    loaded: &[String],
    router_cli_overlays: &[(&str, &str)],
) -> Verdict {
    if current.len() > MAX_FILE_BYTES || loaded.len() > MAX_LOADED {
        return Verdict::Ambiguous(Ambiguity::Line);
    }
    let sections = match split(current) {
        Ok(s) => s,
        Err(e) => return Verdict::Ambiguous(e),
    };
    // Preamble may contain only comments and at most one `version = 1` line.
    let mut version_seen = false;
    for line in &sections.preamble {
        match parse_ini_kv(line, true) {
            Ok(None) => {}
            Ok(Some(("version", "1"))) if !version_seen => version_seen = true,
            _ => return Verdict::Ambiguous(Ambiguity::Line),
        }
    }
    // Validate EVERY section in `current` (loaded and non-loaded alike), so malformed syntax
    // (such as a trailing `\` continuation in an earlier section) cannot be hidden.
    let mut keys_in_ini: BTreeSet<String> = BTreeSet::new();
    let mut parsed_sections: BTreeMap<&str, ParsedSection> = BTreeMap::new();
    for (sec_name, lines) in &sections.sections {
        let parsed = match parse_models_ini_section(lines) {
            Ok(p) => p,
            Err(e) => return Verdict::Ambiguous(e),
        };
        keys_in_ini.extend(parsed.opts.keys().cloned());
        parsed_sections.insert(*sec_name, parsed);
    }
    if loaded.is_empty() {
        return Verdict::Unchanged;
    }

    // Validate caller-supplied router CLI overlays strictly against the fixed allowlist.
    let mut allowed_overlays: BTreeMap<&str, &str> = BTreeMap::new();
    for &(k, v) in router_cli_overlays {
        if !is_allowed_router_cli_overlay(k, v) {
            return Verdict::Ambiguous(Ambiguity::Line);
        }
        if allowed_overlays.insert(k, v).is_some() {
            return Verdict::Ambiguous(Ambiguity::Line);
        }
    }

    // Index router rows by id (duplicate ids fail closed).
    let mut by_id: BTreeMap<&str, &RouterRow<'_>> = BTreeMap::new();
    for row in rows {
        if row.id.is_empty() || by_id.insert(row.id, row).is_some() {
            return Verdict::Ambiguous(Ambiguity::DuplicateSection);
        }
    }

    let global = parsed_sections.get("*");
    let empty_global = ParsedSection::default();
    let global = global.unwrap_or(&empty_global);

    let cli_overlay_declared = |k: &str, v: &str| -> bool {
        !keys_in_ini.contains(k) && allowed_overlays.get(k).copied() == Some(v)
    };

    let mut changed: Vec<String> = Vec::new();
    for id in loaded {
        let Some(row) = by_id.get(id.as_str()).copied() else {
            return Verdict::Ambiguous(Ambiguity::Line);
        };
        if row.source != Some("preset") {
            return Verdict::Ambiguous(Ambiguity::Line);
        }
        // Fail closed if router reports any tags or omits the tags array.
        let Some(row_tags) = row.tags else {
            return Verdict::Ambiguous(Ambiguity::Line);
        };
        if !row_tags.is_empty() {
            return Verdict::Ambiguous(Ambiguity::Line);
        }
        let Some(preset_text) = row.preset else {
            return Verdict::Ambiguous(Ambiguity::Line);
        };
        let router_parsed = match parse_router_preset(id, preset_text) {
            Ok(p) => p,
            Err(e) => return Verdict::Ambiguous(e),
        };
        let Some(sec_parsed) = parsed_sections.get(id.as_str()) else {
            if !changed.contains(id) {
                changed.push(id.clone());
            }
            continue;
        };
        if global.has_tags || sec_parsed.has_tags {
            return Verdict::Ambiguous(Ambiguity::Line);
        }

        // Cascade `[*]` then `[id]`.
        let mut eff_opts = global.opts.clone();
        for (k, v) in &sec_parsed.opts {
            eff_opts.insert(k.clone(), v.clone());
        }
        let mut eff_envs = global.envs.clone();
        for (k, v) in &sec_parsed.envs {
            eff_envs.insert(k.clone(), v.clone());
        }

        let envs_match = eff_envs == router_parsed.envs;
        let ini_opts_match = eff_opts
            .iter()
            .all(|(k, v)| router_parsed.opts.get(k) == Some(v));
        let router_opts_match = router_parsed
            .opts
            .iter()
            .all(|(k, rv)| eff_opts.get(k) == Some(rv) || cli_overlay_declared(k, rv));

        if !(envs_match && ini_opts_match && router_opts_match) && !changed.contains(id) {
            changed.push(id.clone());
        }
    }

    if changed.is_empty() {
        Verdict::Unchanged
    } else {
        Verdict::Changed(changed)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const INI_BASE: &str = "\
version = 1

[*]
sleep-idle-seconds = 1800
threads = 16
threads-batch = 16

[Synthetic-Brain]
model = /models/brain/model-00001-of-00002.gguf
mmproj = /models/brain/mmproj-BF16.gguf
no-mmproj-offload = true
jinja = true
reasoning = on
parallel = 2
kv-unified = true
ctx-size = 262144
fit = off
ngl = 999
spec-draft-p-min = 0.6
spec-draft-device = DEV1
temp = 1.0
threads = 8
cache-ram = 16384
env.SAMPLE_FLAG = 1
env.SAMPLE_MODE = active
";

    const ROUTER_BRAIN_PRESET: &str = "\
[Synthetic-Brain]
jinja = true
log-colors = off
metrics = 1
mmproj-offload = false
sleep-idle-seconds = 1800
device-draft = DEV1
draft-p-min = 0.6
temperature = 1.0
ctx-size = 262144
cache-ram = 16384
fit = off
kv-unified = true
model = /models/brain/model-00001-of-00002.gguf
mmproj = /models/brain/mmproj-BF16.gguf
n-gpu-layers = 999
parallel = 2
reasoning = on
threads = 8
threads-batch = 16
env.SAMPLE_FLAG = 1
env.SAMPLE_MODE = active

";

    const ROUTER_OTHER_PRESET: &str = "\
[Synthetic-Other]
log-colors = off
metrics = 1
sleep-idle-seconds = 1800
model = /models/other/model.gguf
threads = 16
threads-batch = 16

";

    fn brain_rows<'a>(empty_tags: &'a [String]) -> Vec<RouterRow<'a>> {
        vec![
            RouterRow {
                id: "Synthetic-Brain",
                source: Some("preset"),
                preset: Some(ROUTER_BRAIN_PRESET),
                tags: Some(empty_tags),
            },
            RouterRow {
                id: "Synthetic-Other",
                source: Some("preset"),
                preset: Some(ROUTER_OTHER_PRESET),
                tags: Some(empty_tags),
            },
        ]
    }

    #[test]
    fn appending_a_new_section_proves_loaded_model_unchanged_with_declared_overlay() {
        let empty = Vec::new();
        let rows = brain_rows(&empty);
        let cur = format!(
            "{INI_BASE}\n[Synthetic-Small-0.6B]\nmodel = /models/small/small.gguf\nctx-size = 8192\n"
        );
        // Without declaring `metrics=1` as a router CLI overlay, it MUST fail closed (never infer).
        assert_eq!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &[]),
            Verdict::Changed(vec!["Synthetic-Brain".into()])
        );
        // With `metrics=1` explicitly declared by trusted operator config, it proves Unchanged.
        assert_eq!(
            check_against_router(
                &cur,
                &rows,
                &["Synthetic-Brain".into()],
                &[("metrics", "1")]
            ),
            Verdict::Unchanged
        );
    }

    #[test]
    fn editing_loaded_option_env_or_global_fails_closed() {
        let empty = Vec::new();
        let rows = brain_rows(&empty);
        let overlays = [("metrics", "1")];

        let cur = INI_BASE.replace("ctx-size = 262144", "ctx-size = 131072");
        assert_eq!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Changed(vec!["Synthetic-Brain".into()])
        );

        let cur = INI_BASE.replace("temp = 1.0", "temp = 0.7");
        assert_eq!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Changed(vec!["Synthetic-Brain".into()])
        );

        let cur = INI_BASE.replace("no-mmproj-offload = true", "no-mmproj-offload = false");
        assert_eq!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Changed(vec!["Synthetic-Brain".into()])
        );

        let cur = INI_BASE.replace("env.SAMPLE_FLAG = 1", "env.SAMPLE_FLAG = 2");
        assert_eq!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Changed(vec!["Synthetic-Brain".into()])
        );

        let cur = INI_BASE.replace("fit = off\n", "");
        assert_eq!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Changed(vec!["Synthetic-Brain".into()])
        );

        let cur = INI_BASE.replace("sleep-idle-seconds = 1800\n", "");
        assert_eq!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Changed(vec!["Synthetic-Brain".into()])
        );

        let cur = format!("{INI_BASE}unknown-experimental-flag = 1\n");
        assert_eq!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Changed(vec!["Synthetic-Brain".into()])
        );

        let cur = "version = 1\n\n[*]\nsleep-idle-seconds = 1800\n";
        assert_eq!(
            check_against_router(cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Changed(vec!["Synthetic-Brain".into()])
        );
    }

    #[test]
    fn reviewer_counterexamples_all_fail_closed() {
        let empty = Vec::new();
        let rows = brain_rows(&empty);
        let overlays = [("metrics", "1")];

        // 1. Trailing backslash in an earlier non-loaded section MUST NOT be ignored.
        let cur = format!(
            "version = 1\n\n[Synthetic-Other]\nmodel = /models/other.gguf\nprompt = hello \\\n{}",
            INI_BASE.trim_start_matches("version = 1\n")
        );
        assert!(matches!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Ambiguous(Ambiguity::Line)
        ));

        // 2. Empty `tags = ` in loaded section or [*] MUST fail closed.
        let cur = format!("{INI_BASE}tags =\n");
        assert!(matches!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Ambiguous(Ambiguity::Line)
        ));

        // 3. Uppercase / non-llama.cpp boolean literals on negated aliases MUST fail closed.
        for bad_bool in ["TRUE", "True", "ON", "yes", "no", "FALSE"] {
            let cur = INI_BASE.replace(
                "no-mmproj-offload = true",
                &format!("no-mmproj-offload = {bad_bool}"),
            );
            assert!(
                matches!(
                    check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
                    Verdict::Ambiguous(Ambiguity::Line)
                ),
                "bad bool {bad_bool:?} must fail closed"
            );
        }

        // 4. Router-reserved keys inside models.ini MUST fail closed.
        let cur = format!("{INI_BASE}models-max = 1\n");
        assert!(matches!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Ambiguous(Ambiguity::Line)
        ));

        // 5. `version` inside a section or non-1 preamble `version` MUST fail closed.
        let cur = format!("{INI_BASE}version = 1\n");
        assert!(matches!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Ambiguous(Ambiguity::Line)
        ));
        let cur = INI_BASE.replace("version = 1", "version = 2");
        assert!(matches!(
            check_against_router(&cur, &rows, &["Synthetic-Brain".into()], &overlays),
            Verdict::Ambiguous(Ambiguity::Line)
        ));

        // 6. Malformed `current` fails closed even when `loaded` is empty.
        assert!(matches!(
            check_against_router("[a]\n[a]\n", &rows, &[], &overlays),
            Verdict::Ambiguous(Ambiguity::DuplicateSection)
        ));

        // 7. Non-empty router tags and non-preset source fail closed.
        let tagged = vec!["chat".to_owned()];
        let tagged_rows = vec![RouterRow {
            id: "Synthetic-Brain",
            source: Some("preset"),
            preset: Some(ROUTER_BRAIN_PRESET),
            tags: Some(&tagged),
        }];
        assert!(matches!(
            check_against_router(
                INI_BASE,
                &tagged_rows,
                &["Synthetic-Brain".into()],
                &overlays
            ),
            Verdict::Ambiguous(_)
        ));
        let cache_rows = vec![RouterRow {
            id: "Synthetic-Brain",
            source: Some("cache"),
            preset: Some(ROUTER_BRAIN_PRESET),
            tags: Some(&empty),
        }];
        assert!(matches!(
            check_against_router(
                INI_BASE,
                &cache_rows,
                &["Synthetic-Brain".into()],
                &overlays
            ),
            Verdict::Ambiguous(_)
        ));
    }
}
