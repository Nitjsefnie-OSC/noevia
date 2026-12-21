//! Bounded GGUF header metadata extractor (never reads or prints tensor weights).

use crate::registry::{escape_control_chars, has_control_or_bom};
use gguf::{read_raw_stream_with_limits, LimitedError, Raw, ReadLimits, Value};
use serde::Serialize;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

/// Tight metadata-only limits: 64 MiB max header scan, never touches weight payloads.
const HEADER_LIMITS: ReadLimits = ReadLimits {
    header_bytes: 64 * 1024 * 1024,
    retained_string_bytes: 8 * 1024 * 1024,
    retained_values: 100_000,
    kv_count: 10_000,
    string_bytes: 200_000,
    key_bytes: 1_024,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GgufProfile {
    pub arch: String,
    pub block_count: u32,
    pub context_length: u64,
    pub embedding_length: Option<u32>,
    pub head_count: Option<u32>,
    pub head_count_kv: Vec<u32>,
    pub key_length: Option<u32>,
    pub value_length: Option<u32>,
    pub full_attention_interval: Option<u32>,
    pub expert_count: Option<u32>,
    pub expert_used_count: Option<u32>,
    pub nextn_predict_layers: Option<u32>,
    pub has_indexer: bool,
    pub indexer_key_length: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderError {
    Io(String),
    BudgetExceeded,
    Parse(String),
    MissingField(String),
}

impl std::fmt::Display for HeaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "GGUF I/O error: {}", escape_control_chars(msg)),
            Self::BudgetExceeded => write!(f, "GGUF header exceeded metadata budget"),
            Self::Parse(msg) => write!(f, "GGUF header parse error: {}", escape_control_chars(msg)),
            Self::MissingField(key) => {
                write!(
                    f,
                    "GGUF header missing required field '{}'",
                    escape_control_chars(key)
                )
            }
        }
    }
}

fn get_str<'a>(raw: &'a Raw, key: &str) -> Option<&'a str> {
    match raw.get(key) {
        Some(Value::Str(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn get_u32(raw: &Raw, key: &str) -> Option<u32> {
    match raw.get(key) {
        Some(Value::Int(n)) => u32::try_from(*n).ok(),
        _ => None,
    }
}

fn get_u64(raw: &Raw, key: &str) -> Option<u64> {
    match raw.get(key) {
        Some(Value::Int(n)) => u64::try_from(*n).ok(),
        _ => None,
    }
}

fn get_head_count_kv(raw: &Raw, key: &str) -> Result<Vec<u32>, HeaderError> {
    match raw.get(key) {
        Some(Value::Int(n)) => {
            let v = u32::try_from(*n)
                .map_err(|_| HeaderError::Parse(format!("invalid integer in '{key}'")))?;
            Ok(vec![v])
        }
        Some(Value::List(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::Int(n) => {
                        let v = u32::try_from(*n).map_err(|_| {
                            HeaderError::Parse(format!("invalid array integer in '{key}'"))
                        })?;
                        out.push(v);
                    }
                    _ => {
                        return Err(HeaderError::Parse(format!(
                            "non-integer element in '{key}'"
                        )));
                    }
                }
            }
            if out.is_empty() {
                return Err(HeaderError::MissingField(key.to_owned()));
            }
            Ok(out)
        }
        _ => Err(HeaderError::MissingField(key.to_owned())),
    }
}

pub fn profile_from_raw(raw: &Raw) -> Result<GgufProfile, HeaderError> {
    if let Some(Value::Str(err)) = raw.get("_error") {
        return Err(HeaderError::Parse(err.clone()));
    }
    if let Some(Value::Str(err)) = raw.get("_tensor_params_error") {
        return Err(HeaderError::Parse(err.clone()));
    }
    match get_u32(raw, "_gguf_version") {
        Some(2 | 3) => {}
        Some(v) => {
            return Err(HeaderError::Parse(format!(
                "unsupported GGUF version {v} (expected 2 or 3)"
            )));
        }
        None => {
            return Err(HeaderError::MissingField("_gguf_version".into()));
        }
    }

    let arch = get_str(raw, "general.architecture")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| HeaderError::MissingField("general.architecture".into()))?
        .to_owned();
    if has_control_or_bom(&arch) {
        return Err(HeaderError::Parse(format!(
            "general.architecture contains forbidden control/format character: '{}'",
            escape_control_chars(&arch)
        )));
    }

    let block_key = format!("{arch}.block_count");
    let ctx_key = format!("{arch}.context_length");
    let kv_key = format!("{arch}.attention.head_count_kv");

    let block_count = get_u32(raw, &block_key).ok_or(HeaderError::MissingField(block_key))?;
    let context_length = get_u64(raw, &ctx_key).ok_or(HeaderError::MissingField(ctx_key))?;
    let head_count_kv = get_head_count_kv(raw, &kv_key)?;

    let indexer_key_length = get_u32(raw, &format!("{arch}.attention.indexer.key_length"));
    let indexer_head_count = get_u32(raw, &format!("{arch}.attention.indexer.head_count"));
    let has_indexer = indexer_key_length.is_some() || indexer_head_count.is_some();

    Ok(GgufProfile {
        embedding_length: get_u32(raw, &format!("{arch}.embedding_length")),
        head_count: get_u32(raw, &format!("{arch}.attention.head_count")),
        key_length: get_u32(raw, &format!("{arch}.attention.key_length")),
        value_length: get_u32(raw, &format!("{arch}.attention.value_length")),
        full_attention_interval: get_u32(raw, &format!("{arch}.full_attention_interval")),
        expert_count: get_u32(raw, &format!("{arch}.expert_count")),
        expert_used_count: get_u32(raw, &format!("{arch}.expert_used_count")),
        nextn_predict_layers: get_u32(raw, &format!("{arch}.nextn_predict_layers")),
        has_indexer,
        indexer_key_length,
        arch,
        block_count,
        context_length,
        head_count_kv,
    })
}

pub fn read_gguf_profile_stream<R: Read + Seek>(reader: R) -> Result<GgufProfile, HeaderError> {
    let raw = read_raw_stream_with_limits(reader, HEADER_LIMITS).map_err(|e| match e {
        LimitedError::Budget => HeaderError::BudgetExceeded,
        LimitedError::Metadata(g) => HeaderError::Parse(g.0),
    })?;
    profile_from_raw(&raw)
}

pub fn read_gguf_profile(path: &Path) -> Result<GgufProfile, HeaderError> {
    let meta = std::fs::metadata(path).map_err(|e| HeaderError::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(HeaderError::Io(format!(
            "'{}' is not a regular file",
            path.display()
        )));
    }
    let file = File::open(path).map_err(|e| HeaderError::Io(e.to_string()))?;
    read_gguf_profile_stream(file)
}
