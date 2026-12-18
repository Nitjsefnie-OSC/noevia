//! The read-only plan of api._safe_defaults_plan, run under the native writer's lock.
use super::*;
use crate::section_writes::{cfg::Dict, Plan};

fn refuse(status: u16, message: &str) -> Plan {
    Plan::Refused(status, message.to_owned())
}

fn refuse_reason(status: u16, reason: &ClaimReason) -> Plan {
    match reason.code() {
        Some(code) => Plan::RefusedCoded(status, reason.message(), code),
        None => Plan::Refused(status, reason.message()),
    }
}

pub(crate) fn plan(models: &Path, ini_path: &Path, name: &str) -> Result<Plan, Error> {
    // Existing settings win before model discovery, as the original helper checks them first.
    if let Some((_, parsed)) =
        crate::model_updates::read_ini(ini_path).map_err(|_| Error::Refused)?
    {
        if parsed.items(name, &mut Budget::default())?.is_some() {
            return Ok(refuse(409, "settings already exist for this model"));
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
    let dflash_tap = is_dflash_tap_name(&format!("{name}.gguf"));
    let draft_name = dflash_tap || looks_like_draft_or_mtp_name(&format!("{name}.gguf"));
    if !models.exists() {
        // Still honour models.held.ini / models.removed.json via access::Root when models_dir is absent.
        if let Some(ini_dir) = ini_path.parent() {
            let ini_root = access::Root::new(ini_dir)?;
            let mut b = Budget::default();
            let held_bytes = ini_root.ini(removed::HELD_FILE, &mut b)?;
            if !held_bytes.is_empty() {
                let s = std::str::from_utf8(&held_bytes).map_err(|_| Error::Refused)?;
                let norm = s.replace("\r\n", "\n").replace('\r', "\n");
                let held = ini::Ini::parse(&norm, &mut b)?;
                if held.items(name, &mut b)?.is_some() {
                    return Ok(refuse_reason(409, &ClaimReason::HeldName));
                }
            }
            let rem_bytes = ini_root.ini(removed::REMOVED_FILE, &mut b)?;
            let rem = removed::RemovedStore::parse(&rem_bytes)?;
            if rem.entries.iter().any(|e| e.name == name) {
                return Ok(refuse_reason(409, &ClaimReason::Removed));
            }
        }
        return Ok(if draft_name {
            refuse(
                400,
                "draft heads and projectors are not registered on their own",
            )
        } else {
            refuse(404, "no downloaded GGUF matches this name")
        });
    }
    let files = Files::new(models, ini_path)?;
    files.plan(name, draft_name, dflash_tap, models)
}

impl Files {
    fn plan(
        &self,
        name: &str,
        draft_name: bool,
        dflash_tap: bool,
        base: &Path,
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
        // noevia#4265: read models.held.ini and models.removed.json ONCE per request through
        // access::Root (openat2 RESOLVE_BENEATH, regular file, INI_CAP); fail closed on error.
        let held = self.read_held_ini(&mut budget)?;
        let removed_store = self.read_removed(&mut budget)?;
        if let Some(held_ini) = &held {
            if held_ini.items(name, &mut budget)?.is_some() {
                return Ok(refuse(409, &ClaimReason::HeldName.message()));
            }
        }
        if removed_store.entries.iter().any(|e| e.name == name) {
            return Ok(refuse_reason(409, &ClaimReason::Removed));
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
        let chosen_split_stem = chosen.as_deref().and_then(|p| {
            let fname = p.rsplit('/').next()?;
            let (base, _, _) = shard(fname).ok()?;
            Some(if base.to_lowercase().ends_with(".gguf") {
                base.get(..base.len().saturating_sub(5))?.to_owned()
            } else {
                base
            })
        });
        let large_build = !dflash_tap
            && chosen_split_stem.as_deref() == Some(name)
            && meta
                .as_ref()
                .is_some_and(|m| m.len() > model_autoconfig::files::HEAD_MAX_BYTES as u64);
        if dflash_tap || (draft_name && !large_build) {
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
        let Some((canonical_relative, true)) = removed::normalize_claim_path(&relative) else {
            return Err(Error::Refused);
        };
        let target_id = self
            .models
            .file(&canonical_relative, false, &mut budget)?
            .as_ref()
            .map(file_identity)
            .transpose()?;

        // Unified claim set shared with GET /api/v1/sections (`unregistered`): covers models.ini
        // CLAIM_KEYS (model, m, model-draft, md, spec-draft-model, mmproj), models.held.ini, and
        // models.removed.json by both normalized path and (dev, ino) file identity.
        let claim_set = self.build_claim_set(
            &parsed,
            held.as_ref(),
            &removed_store,
            &stems,
            true,
            &mut budget,
        )?;
        if let Some(reason) = claim_set.reason_for_name(name) {
            return Ok(refuse_reason(409, reason));
        }
        if let Some(reason) = claim_set.reason_for_file(&canonical_relative, target_id) {
            return Ok(refuse_reason(409, reason));
        }

        // Single-pass GGUF read: checks draft/MTP metadata AND builds suggested defaults without
        // reading the GGUF header twice, propagating budget refusals directly.
        let explicit_model = vec![("model".to_owned(), format!("/models/{relative}"))];
        let Some((defaults, _)) =
            self.defaults_for_safe(name, &explicit_model, Some(relative.clone()), &mut budget)?
        else {
            return Ok(refuse(
                400,
                "draft heads and projectors are not registered on their own",
            ));
        };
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
