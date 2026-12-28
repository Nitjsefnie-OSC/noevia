//! Models asked to be set up a certain way. A download with `placement` keeps one record per model
//! section under `DATA_DIR/model-setup/`. The safe-defaults write reads it, so the placement and the
//! card's settings go into models.ini, and the auto-tune queue lists it. Nothing here starts, loads
//! or promotes a model.

use crate::downloads::Planned;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The most records kept; the oldest go first.
pub const MAX_RECORDS: usize = 200;
const MAX_RECORD_BYTES: u64 = 32 * 1024;

/// One record.
#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    pub section: String,
    pub repo: String,
    /// The model file's path in the repository (the first shard of a split model).
    pub file: String,
    pub mode: String,
    /// Seconds since the epoch.
    pub created_at: u64,
    /// What the safe-defaults write did: `{fits, problem, keys}`.
    pub applied: Option<Value>,
    /// The card's facts as read then.
    pub card: Option<Value>,
}

impl Setup {
    pub fn view(&self) -> Value {
        json!({
            "section": self.section,
            "repo": self.repo,
            "file": self.file,
            "mode": self.mode,
            "createdAt": self.created_at,
            "applied": self.applied,
            "card": self.card,
        })
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let v: Value = serde_json::from_slice(bytes).ok()?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let object = |k: &str| v.get(k).filter(|x| x.is_object()).cloned();
        Some(Self {
            section: text("section")?,
            repo: text("repo")?,
            file: text("file")?,
            mode: text("mode")?,
            created_at: v.get("createdAt").and_then(Value::as_u64)?,
            applied: object("applied"),
            card: object("card"),
        })
    }
}

/// A section name that is also a safe file name.
fn plain(section: &str) -> bool {
    !section.is_empty()
        && section.len() <= 200
        && !section.starts_with('.')
        && section
            .chars()
            .all(|c| !matches!(c, '/' | '\\' | '\0' | '\n' | '\r'))
}

/// The section a downloaded file is set up under (the web's `sectionFor`): the file name without
/// `.gguf` and the shard suffix. `None` for a later shard, a projector, a draft head or anything
/// that is not a GGUF.
pub fn section_for(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    if !name.to_ascii_lowercase().ends_with(".gguf")
        || name.to_ascii_lowercase().contains("mmproj")
        || model_autoconfig::files::looks_like_draft(name)
    {
        return None;
    }
    let mut stem = name.get(..name.len().checked_sub(5)?)?;
    if let Some((head, total)) = stem.rsplit_once("-of-") {
        if let Some((head, part)) = head.rsplit_once('-') {
            let digits = |s: &str| s.len() == 5 && s.bytes().all(|b| b.is_ascii_digit());
            if digits(part) && digits(total) {
                if part != "00001" {
                    return None;
                }
                stem = head;
            }
        }
    }
    plain(stem).then(|| stem.to_owned())
}

/// Like [`section_for`], but matches every shard (`00001-of-N` .. `NNNNN-of-N`) of a split
/// model as well as a single GGUF file, returning their shared section stem.
pub fn section_group_for(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    if !name.to_ascii_lowercase().ends_with(".gguf")
        || name.to_ascii_lowercase().contains("mmproj")
        || model_autoconfig::files::looks_like_draft(name)
    {
        return None;
    }
    let mut stem = name.get(..name.len().checked_sub(5)?)?;
    if let Some((head, total)) = stem.rsplit_once("-of-") {
        if let Some((head, part)) = head.rsplit_once('-') {
            let digits = |s: &str| s.len() == 5 && s.bytes().all(|b| b.is_ascii_digit());
            if digits(part) && digits(total) {
                if part == "00000" || total == "00000" || part > total {
                    return None;
                }
                stem = head;
            }
        }
    }
    plain(stem).then(|| stem.to_owned())
}

/// The records a repository download with a placement leaves: one per model file it queued.
pub fn records(jobs: &[Planned], mode: &str, now: u64) -> Vec<Setup> {
    jobs.iter()
        .filter_map(|job| {
            let (_, file) = job.url.split_once("/resolve/main/")?;
            Some(Setup {
                section: section_for(&job.filename)?,
                repo: job.repo_id.clone(),
                file: file.to_owned(),
                mode: mode.to_owned(),
                created_at: now,
                applied: None,
                card: None,
            })
        })
        .collect()
}

/// The most dropped option names an answer lists, and the longest one.
const MAX_DROPPED: usize = 32;
const MAX_DROPPED_LEN: usize = 64;

/// Whether the plan may set this option to this value. A models.ini line becomes a llama-server
/// argument, so only these knobs are ever written, each with a value its rule accepts: never an
/// address, a key or a file path, whoever made the plan.
fn allowed(key: &str, value: &str) -> bool {
    let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    let number = |text: &str| {
        text.parse::<f64>().ok().filter(|n| {
            n.is_finite()
                && text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b"-.".contains(&b))
        })
    };
    match key {
        "ctx-size" | "n-gpu-layers" | "n-cpu-moe" | "split-mode" | "main-gpu" | "tensor-split"
        | "flash-attn" | "cache-type-k" | "cache-type-v" | "batch-size" | "ubatch-size"
        | "spec-type" | "spec-draft-n-max" | "spec-draft-p-min" | "temp" | "top-p" | "top-k"
        | "min-p" | "repeat-penalty" => {
            llamacpp_presets::checked_value(&units(key), &units(value), None).is_some()
        }
        // The planner's and the card's knobs that list does not carry: exact shapes only.
        "fit" => value == "on",
        "fit-target" => value.parse::<u32>().is_ok_and(|n| n <= 1_048_576),
        "no-kv-offload" => value == "true",
        "presence-penalty" => number(value).is_some_and(|n| (-2.0..=2.0).contains(&n)),
        "chat-template-kwargs" => matches!(
            value,
            r#"{"enable_thinking":true}"# | r#"{"enable_thinking":false}"#
        ),
        _ => false,
    }
}

/// The placement's options for the safe-defaults section, and the names of those left out. Threads
/// are left to the engine (this service cannot see which cores the engine may use). When the safe
/// defaults already chose speculative decoding (a draft head beside the model), the plan's choice
/// does not replace it.
pub fn overlay(plan: &Value, has_spec: bool) -> (Vec<(String, String)>, Vec<String>) {
    let (mut set, mut left) = (Vec::new(), Vec::new());
    if plan.get("fits").and_then(Value::as_bool) != Some(true) {
        return (set, left);
    }
    let preset = plan.get("preset").and_then(Value::as_object);
    for (key, value) in preset.into_iter().flatten() {
        match value.as_str() {
            Some(value) if !(has_spec && key.starts_with("spec-")) && allowed(key, value) => {
                // The safe defaults call this one `ngl`; llama.cpp takes both names, so only one
                // is written.
                let key = if key == "n-gpu-layers" { "ngl" } else { key };
                set.push((key.to_owned(), value.to_owned()));
            }
            _ if left.len() < MAX_DROPPED => {
                left.push(key.chars().take(MAX_DROPPED_LEN).collect());
            }
            _ => {}
        }
    }
    (set, left)
}

/// A record and the plan worked out for it, ready to be laid over the safe defaults.
#[derive(Clone, Debug)]
pub struct Asked {
    pub setup: Setup,
    pub plan: Result<Value, &'static str>,
}

impl Asked {
    /// Why the placement was not applied.
    fn problem(&self) -> Option<String> {
        match &self.plan {
            Err(message) => Some((*message).to_owned()),
            Ok(plan) if plan.get("fits").and_then(Value::as_bool) == Some(true) => None,
            Ok(plan) => Some(
                plan.get("problem")
                    .and_then(Value::as_str)
                    .unwrap_or("It does not fit this machine; the safe defaults were kept.")
                    .to_owned(),
            ),
        }
    }

    /// The options to lay over the safe defaults, and the names of those left out.
    pub fn options(&self, has_spec: bool) -> (Vec<(String, String)>, Vec<String>) {
        match &self.plan {
            Ok(plan) => overlay(plan, has_spec),
            Err(_) => (Vec::new(), Vec::new()),
        }
    }

    /// What the safe-defaults answer says as `placement`.
    pub fn note(&self, keys: &[String], not_applied: &[String]) -> Value {
        json!({
            "mode": self.setup.mode,
            "applied": !keys.is_empty(),
            "problem": self.problem(),
            "notApplied": not_applied,
        })
    }

    /// The record after the write.
    pub fn done(&self, keys: &[String]) -> Setup {
        let mut setup = self.setup.clone();
        setup.applied = Some(json!({
            "fits": !keys.is_empty(),
            "problem": self.problem(),
            "keys": keys,
        }));
        setup.card = self
            .plan
            .as_ref()
            .ok()
            .and_then(|p| p.get("card"))
            .filter(|c| c.is_object())
            .cloned();
        setup
    }
}

/// The records on disk.
#[derive(Clone, Debug)]
pub struct Setups {
    dir: PathBuf,
}

impl Setups {
    /// `data` is `DATA_DIR`.
    pub fn new(data: &Path) -> Self {
        Self {
            dir: data.join("model-setup"),
        }
    }

    fn path(&self, section: &str) -> Option<PathBuf> {
        plain(section).then(|| self.dir.join(format!("{section}.json")))
    }

    fn read(path: &Path) -> Option<Setup> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        if !meta.is_file() || meta.len() > MAX_RECORD_BYTES {
            return None;
        }
        Setup::parse(&std::fs::read(path).ok()?)
    }

    pub fn get(&self, section: &str) -> Option<Setup> {
        Self::read(&self.path(section)?).filter(|s| s.section == section)
    }

    /// Writes one record whole. `false`: not written.
    pub fn save(&self, setup: &Setup) -> bool {
        use std::io::Write;
        let Some(path) = self.path(&setup.section) else {
            return false;
        };
        let bytes = setup.view().to_string();
        if bytes.len() as u64 > MAX_RECORD_BYTES || std::fs::create_dir_all(&self.dir).is_err() {
            return false;
        }
        let Ok(mut file) = tempfile::NamedTempFile::new_in(&self.dir) else {
            return false;
        };
        let written = file.write_all(bytes.as_bytes()).is_ok() && file.persist(&path).is_ok();
        if written {
            for old in self.list().into_iter().skip(MAX_RECORDS) {
                if let Some(path) = self.path(&old.section) {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        written
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Setup> {
        let mut out: Vec<Setup> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .take(MAX_RECORDS * 2)
            .filter_map(|p| Self::read(&p))
            .collect();
        out.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.section.cmp(&b.section))
        });
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn sections_are_named_as_the_web_names_them() {
        for (path, want) in [
            ("main/Model-A-Q4_K_M.gguf", Some("Model-A-Q4_K_M")),
            ("m/B-Q8-00001-of-00003.gguf", Some("B-Q8")),
            ("m/B-Q8-00002-of-00003.gguf", None),
            ("m/mmproj-B-f16.gguf", None),
            ("m/README.md", None),
            ("m/.hidden.gguf", None),
        ] {
            assert_eq!(section_for(path).as_deref(), want, "{path}");
        }
        for (path, want) in [
            ("main/Model-A-Q4_K_M.gguf", Some("Model-A-Q4_K_M")),
            ("m/B-Q8-00001-of-00003.gguf", Some("B-Q8")),
            ("m/B-Q8-00002-of-00003.gguf", Some("B-Q8")),
            ("m/B-Q8-00003-of-00003.gguf", Some("B-Q8")),
            ("m/B-Q8-00000-of-00003.gguf", None),
            ("m/B-Q8-00004-of-00003.gguf", None),
            ("m/mmproj-B-f16.gguf", None),
            ("m/README.md", None),
            ("m/.hidden.gguf", None),
        ] {
            assert_eq!(section_group_for(path).as_deref(), want, "{path}");
        }
    }

    #[test]
    fn a_record_round_trips_and_a_traversal_name_is_never_written() {
        let d = tempfile::tempdir().unwrap();
        let setups = Setups::new(d.path());
        let mut one = Setup {
            section: "a".into(),
            repo: "o/r".into(),
            file: "a.gguf".into(),
            mode: "all-gpus".into(),
            created_at: 5,
            applied: None,
            card: None,
        };
        assert!(setups.save(&one));
        one.applied = Some(json!({"fits":true}));
        assert!(setups.save(&one));
        assert_eq!(setups.get("a"), Some(one.clone()));
        assert_eq!(setups.list(), vec![one.clone()]);
        for bad in ["../a", "a/b", ".a", ""] {
            one.section = bad.into();
            assert!(!setups.save(&one), "{bad}");
            assert_eq!(setups.get(bad), None);
        }
    }

    #[test]
    fn only_a_fitting_plan_is_laid_over_the_safe_defaults() {
        let plan = json!({"fits":true,"preset":{
            "ctx-size":"32768","split-mode":"layer","threads":"8","spec-type":"ngram-simple",
            "temp":"0.6","n-gpu-layers":"33","bad":"1\nmodel = /x","empty":""}});
        let keys = |has_spec| {
            let mut keys: Vec<String> = overlay(&plan, has_spec)
                .0
                .into_iter()
                .map(|(k, _)| k)
                .collect();
            keys.sort();
            keys
        };
        assert_eq!(
            keys(false),
            ["ctx-size", "ngl", "spec-type", "split-mode", "temp"]
        );
        assert_eq!(keys(true), ["ctx-size", "ngl", "split-mode", "temp"]);
        assert!(
            overlay(&json!({"fits":false,"preset":{"ctx-size":"1"}}), false)
                .0
                .is_empty()
        );
    }

    #[test]
    fn a_plan_can_only_set_its_own_knobs_to_values_they_accept() {
        let hostile = [
            "host",
            "port",
            "api-key",
            "lora",
            "mmproj",
            "chat-template-file",
            "log-file",
            "slot-save-path",
            "model",
            "threads",
            "a = b",
            "[x]",
            "#c",
            ";c",
            "temp = 1",
        ];
        let mut preset = serde_json::Map::new();
        for key in hostile {
            preset.insert(key.into(), json!("1"));
        }
        // Good keys with values their rules refuse.
        for (key, value) in [
            ("main-gpu", "99"),
            ("cache-type-k", "/etc/passwd"),
            ("chat-template-kwargs", r#"{"enable_thinking":true,"x":1}"#),
            ("fit", "on\nhost = 0.0.0.0"),
        ] {
            preset.insert(key.into(), json!(value));
        }
        for (key, value) in [
            ("ctx-size", "4096"),
            ("fit-target", "1024"),
            ("no-kv-offload", "true"),
            ("presence-penalty", "1.5"),
            ("top-p", "0.9"),
        ] {
            preset.insert(key.into(), json!(value));
        }
        let (set, left) = overlay(&json!({"fits":true,"preset":preset}), false);
        let mut set: Vec<String> = set.into_iter().map(|(k, _)| k).collect();
        set.sort();
        assert_eq!(
            set,
            [
                "ctx-size",
                "fit-target",
                "no-kv-offload",
                "presence-penalty",
                "top-p"
            ]
        );
        for key in hostile
            .into_iter()
            .chain(["main-gpu", "cache-type-k", "fit"])
        {
            assert!(left.iter().any(|k| k == key), "{key} not reported");
        }
    }
}
