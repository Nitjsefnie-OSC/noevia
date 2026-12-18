//! The read-only plan of api._safe_defaults_plan, run under the native writer's lock.
use super::*;
use crate::section_writes::{cfg::Dict, Plan};

fn refuse(status: u16, message: &str) -> Plan {
    Plan::Refused(status, message.to_owned())
}

enum SectionModelPath {
    /// Normalized relative path inside `/models/` (no leading `/`, no empty or `.` segments).
    InModels(String),
    /// Explicit absolute path outside `/models/` (e.g. `/library/...`), verified free of `..`
    /// and NUL bytes.
    External,
}

fn classify_model_path(raw: &str) -> Result<SectionModelPath, Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(Error::Refused);
    }
    // Fail closed on any parent traversal segment (`..`) even under an otherwise external prefix
    // such as `/library/../models/foo.gguf`.
    if trimmed.split('/').any(|part| part == "..") {
        return Err(Error::Refused);
    }
    let segs: Vec<&str> = trimmed
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if trimmed.starts_with('/') {
        match segs.first().copied() {
            None => Err(Error::Refused),
            Some("models") => {
                let rel = segs.get(1..).unwrap_or_default().join("/");
                if rel.is_empty() {
                    Err(Error::Refused)
                } else {
                    Ok(SectionModelPath::InModels(rel))
                }
            }
            Some(_) => Ok(SectionModelPath::External),
        }
    } else {
        let rel = segs.join("/");
        if rel.is_empty() {
            Err(Error::Refused)
        } else {
            Ok(SectionModelPath::InModels(rel))
        }
    }
}

#[cfg(unix)]
fn file_identity(file: &std::fs::File) -> Result<(u64, u64), Error> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().map_err(|_| Error::Refused)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn file_identity(_file: &std::fs::File) -> Result<(u64, u64), Error> {
    Err(Error::Refused)
}

pub(crate) fn plan(models: &Path, ini_path: &Path, name: &str) -> Result<Plan, Error> {
    let mut pre_budget = Budget::default();
    // Existing settings win before model discovery, as the original helper checks them first.
    if let Some((_, parsed)) =
        crate::model_updates::read_ini(ini_path).map_err(|_| Error::Refused)?
    {
        if parsed.items(name, &mut pre_budget)?.is_some() {
            return Ok(refuse(409, "settings already exist for this model"));
        }
    }
    // noevia#4265 Rule 4: honor models.held.ini beside models.ini so operator-held sections are
    // never re-added automatically.
    if let Some(held) = read_held_ini(ini_path, &mut pre_budget)? {
        if held.items(name, &mut pre_budget)?.is_some() {
            return Ok(refuse(409, "section is held in models.held.ini"));
        }
    }
    // noevia#4265 Rule 2: a split part other than 00001-of-N is never auto-sectioned.
    let (_, name_part, _) = shard(&format!("{name}.gguf"))?;
    if name_part.is_some_and(|p| p != 1) {
        eprintln!(
            "model-manager: refusing to auto-section non-primary split part '{name}' (only 00001-of-N is registerable)"
        );
        return Ok(refuse(
            400,
            "split parts other than 00001-of-N are not registered on their own",
        ));
    }
    let always_draft = is_always_draft_head_name(&format!("{name}.gguf"));
    let draft = always_draft || model_autoconfig::files::looks_like_draft(&format!("{name}.gguf"));
    if !models.exists() {
        return Ok(if draft {
            refuse(
                400,
                "draft heads and projectors are not registered on their own",
            )
        } else {
            refuse(404, "no downloaded GGUF matches this name")
        });
    }
    let files = Files::new(models, ini_path)?;
    files.plan(name, draft, always_draft, models, ini_path)
}

impl Files {
    fn matches_target_in_models(
        &self,
        sec_rel: &str,
        canonical_relative: &str,
        target_id: Option<(u64, u64)>,
        budget: &mut Budget,
    ) -> Result<(bool, bool), Error> {
        let opened = self.models.file(sec_rel, false, budget)?;
        if sec_rel == canonical_relative {
            return Ok((true, opened.is_some()));
        }
        if let (Some(tid), Some(sec_file)) = (target_id, opened.as_ref()) {
            if file_identity(sec_file)? == tid {
                return Ok((true, true));
            }
        }
        Ok((false, opened.is_some()))
    }

    fn plan(
        &self,
        name: &str,
        draft: bool,
        always_draft: bool,
        base: &Path,
        ini_path: &Path,
    ) -> Result<Plan, Error> {
        let mut budget = Budget::default();
        let bytes = self.ini_root.ini(&self.ini_name, &mut budget)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| Error::Refused)?
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let parsed = ini::Ini::parse(&text, &mut budget)?;
        if parsed.items(name, &mut budget)?.is_some() {
            return Ok(refuse(409, "settings already exist for this model"));
        }
        let held = read_held_ini(ini_path, &mut budget)?;
        if let Some(held_ini) = &held {
            if held_ini.items(name, &mut budget)?.is_some() {
                return Ok(refuse(409, "section is held in models.held.ini"));
            }
        }
        let mut models = Vec::new();
        self.walk(".", 0, &mut models, &mut budget)?;
        let (stems, orphan_splits) = collect_model_stems(&models, true)?;
        let relative = stems.get(name).cloned();
        let chosen = relative.clone().or_else(|| Some(format!("{name}.gguf")));
        let meta = match chosen.as_deref() {
            Some(path) => self
                .models
                .file(path, false, &mut budget)?
                .map(|f| f.metadata())
                .transpose()
                .map_err(|_| Error::Refused)?,
            None => None,
        };
        let large_build = !always_draft
            && chosen
                .as_deref()
                .and_then(|p| Path::new(p).file_stem())
                .and_then(|s| s.to_str())
                == Some(name)
            && meta
                .as_ref()
                .is_some_and(|m| m.len() > model_autoconfig::files::HEAD_MAX_BYTES as u64);
        if draft && !large_build {
            return Ok(refuse(
                400,
                "draft heads and projectors are not registered on their own",
            ));
        }
        if relative.is_none() && orphan_splits.contains_key(name) {
            return Ok(refuse(
                400,
                "split model is missing part 1 (00001-of-N) and cannot be registered",
            ));
        }
        let Some(relative) = relative.filter(|_| chosen.is_some()) else {
            return Ok(refuse(404, "no downloaded GGUF matches this name"));
        };
        let canonical_relative = match classify_model_path(&relative)? {
            SectionModelPath::InModels(rel) => rel,
            SectionModelPath::External => return Err(Error::Refused),
        };
        // noevia#4265 Rule 3: inspect GGUF metadata so draft/MTP heads are never auto-sectioned
        // even when their filename does not match a draft pattern.
        if let Some(gguf_file) = self.models.file(&canonical_relative, false, &mut budget)? {
            if defaults::is_draft_or_mtp_gguf(gguf_file, &budget) {
                return Ok(refuse(
                    400,
                    "draft heads and projectors are not registered on their own",
                ));
            }
        }
        let target_id = self
            .models
            .file(&canonical_relative, false, &mut budget)?
            .as_ref()
            .map(file_identity)
            .transpose()?;
        // noevia#4265 Rule 1: a GGUF referenced by any section as model, m, model-draft, md,
        // spec-draft-model, or mmproj is already claimed and never auto-sectioned.
        for section in parsed.names() {
            let items = parsed.items(section, &mut budget)?.unwrap_or_default();
            let mut saw_external = false;
            let mut resolved_existing = false;
            for (key, value) in &items {
                let is_primary = key.eq_ignore_ascii_case("model") || key.eq_ignore_ascii_case("m");
                let is_claim = CLAIM_KEYS.iter().any(|ck| key.eq_ignore_ascii_case(ck));
                if !is_claim || value.trim().is_empty() {
                    continue;
                }
                match classify_model_path(value)? {
                    SectionModelPath::External => {
                        // noevia#4021: an unrelated section pointing outside /models/ (for
                        // example /library/...) cannot alias a /models/ file and must not
                        // abort the duplicate-file scan before later sections are checked.
                        if is_primary {
                            saw_external = true;
                        }
                    }
                    SectionModelPath::InModels(sec_rel) => {
                        let (matched, existed) = self.matches_target_in_models(
                            &sec_rel,
                            &canonical_relative,
                            target_id,
                            &mut budget,
                        )?;
                        if matched {
                            return Ok(refuse(
                                409,
                                "another settings section already uses this file",
                            ));
                        }
                        if is_primary && existed {
                            resolved_existing = true;
                        }
                    }
                }
            }
            if !saw_external && !resolved_existing {
                if let Some(stem_rel) = stems.get(section) {
                    let SectionModelPath::InModels(sec_rel) = classify_model_path(stem_rel)? else {
                        return Err(Error::Refused);
                    };
                    let (matched, _) = self.matches_target_in_models(
                        &sec_rel,
                        &canonical_relative,
                        target_id,
                        &mut budget,
                    )?;
                    if matched {
                        return Ok(refuse(
                            409,
                            "another settings section already uses this file",
                        ));
                    }
                }
            }
        }
        // noevia#4265 Rule 4: also refuse files claimed by sections parked in models.held.ini.
        if let Some(held_ini) = &held {
            for section in held_ini.names() {
                let items = held_ini.items(section, &mut budget)?.unwrap_or_default();
                for (key, value) in &items {
                    if !CLAIM_KEYS.iter().any(|ck| key.eq_ignore_ascii_case(ck))
                        || value.trim().is_empty()
                    {
                        continue;
                    }
                    if let SectionModelPath::InModels(sec_rel) = classify_model_path(value)? {
                        let (matched, _) = self.matches_target_in_models(
                            &sec_rel,
                            &canonical_relative,
                            target_id,
                            &mut budget,
                        )?;
                        if matched {
                            return Ok(refuse(409, "this model file is held in models.held.ini"));
                        }
                    }
                }
            }
        }
        let explicit_model = vec![("model".to_owned(), format!("/models/{relative}"))];
        let (defaults, _) =
            self.defaults(name, &explicit_model, Some(relative.clone()), &mut budget)?;
        let mut values = Dict::default();
        for (key, value) in defaults.as_object().ok_or(Error::Refused)? {
            values.set(key, value.as_str().ok_or(Error::Refused)?);
        }
        // noevia#4021: stop pinning ngl = 999 in auto-generated safe-defaults
        // presets so llama-server's --fit can size GPU layers dynamically
        // instead of aborting when VRAM is busy or split across GPUs.
        if values.get("ngl") == Some("999") {
            values.set("ngl", "auto");
        }
        // noevia#4265 Rule 5: owner rule — auto-created sections keep KV cache at f16
        // (never q8_0 KV on new configs).
        values.set("cache-type-k", "f16");
        values.set("cache-type-v", "f16");
        if values.get("model").is_none_or(|v| v.is_empty()) {
            values.set("model", &format!("/models/{relative}"));
        }
        let native = values
            .get("ctx-size")
            .and_then(|v| model_autoconfig::pyval::int_str(v, "ctx").ok())
            .unwrap_or(0);
        values.set(
            "ctx-size",
            &if native > 0 { native.min(8192) } else { 8192 }.to_string(),
        );
        let subdir = relative.rsplit_once('/').map_or("", |(d, _)| d);
        let head = crate::draft_heads::find_mtp(&self.models, base, name, subdir)
            .map_err(|_| Error::Refused)?;
        let builtin = match chosen {
            Some(path) => {
                crate::draft_heads::builtin_layers(&self.models, base, &path)
                    .map_err(|_| Error::Refused)?
                    .parse::<i128>()
                    .map_err(|_| Error::Refused)?
                    > 0
            }
            None => false,
        };
        if !head.is_empty() {
            values.set("spec-type", "draft-mtp");
            values.set("spec-draft-model", &head);
        } else if builtin {
            values.set("spec-type", "draft-mtp");
        }
        Ok(Plan::Values(values, !head.is_empty() || builtin))
    }
}

#[cfg(test)]
mod tests;
