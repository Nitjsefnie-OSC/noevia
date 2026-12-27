//! Pre-tune section snapshots for Auto-Tune ("Put back my settings").
//!
//! Before Auto-Tune overwrites a model's `models.ini` section, the section's exact lines are
//! persisted atomically under `<data_dir>/autotune-snapshots-<maint.suffix>/<sha256(model)>.json`
//! using temp-file + fsync + rename with `O_NOFOLLOW` symlink checks and strict model-name
//! validation. Existing snapshots are never overwritten by repeated tunes so the user's original
//! pre-tune settings stay intact until explicitly restored.

use crate::model_maint::Maint;
use crate::model_sizing::parse_presets;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write as _;
use std::path::{Path, PathBuf};

const SNAPSHOT_VERSION: u32 = 1;
const MAX_SNAPSHOT_BYTES: usize = 1024 * 1024;
const MAX_MODEL_NAME_BYTES: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PreTuneSnapshot {
    pub version: u32,
    pub model: String,
    pub saved_at: u64,
    pub ini_revision: String,
    pub section_lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotMeta {
    pub model: String,
    pub saved_at: u64,
    pub ini_revision: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotError {
    InvalidName,
    Unavailable,
    Io,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Validates a model name before any snapshot lookup, save, or restore.
/// Rejects path traversal, path separators, dotfiles, control characters, `*`, and names
/// rejected by `llamacpp_presets::model_name_ok`.
pub fn validate_model_name(model: &str) -> Result<(), SnapshotError> {
    if model.is_empty()
        || model.len() > MAX_MODEL_NAME_BYTES
        || model == "*"
        || model == "."
        || model == ".."
        || model.starts_with('.')
        || model.contains('/')
        || model.contains('\\')
        || model.contains("..")
        || model.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f)
    {
        return Err(SnapshotError::InvalidName);
    }
    let units: Vec<u16> = model.encode_utf16().collect();
    if !llamacpp_presets::model_name_ok(&units) {
        return Err(SnapshotError::InvalidName);
    }
    Ok(())
}

fn snapshot_dir(maint: &Maint) -> Option<PathBuf> {
    let dir = maint.data_dir.as_ref()?;
    Some(dir.join(format!("autotune-snapshots-{}", maint.suffix)))
}

fn model_filename(model: &str) -> String {
    let hex: String = Sha256::digest(model.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{hex}.json")
}

/// Ensures `dir` exists and is a real directory (not a symlink).
fn ensure_real_dir(dir: &Path) -> Result<(), SnapshotError> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err(SnapshotError::Io);
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir).map_err(|_| SnapshotError::Io)?;
            let meta = std::fs::symlink_metadata(dir).map_err(|_| SnapshotError::Io)?;
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err(SnapshotError::Io);
            }
            Ok(())
        }
        Err(_) => Err(SnapshotError::Io),
    }
}

/// Reads a single regular (non-symlink) snapshot file bounded to `MAX_SNAPSHOT_BYTES`.
fn read_file_nofollow(path: &Path) -> Result<Option<Vec<u8>>, SnapshotError> {
    #[cfg(unix)]
    {
        use rustix::fs::{open, Mode, OFlags};
        use std::io::Read as _;
        let fd = match open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(e) if e == rustix::io::Errno::NOENT => return Ok(None),
            Err(_) => return Err(SnapshotError::Io),
        };
        let file = std::fs::File::from(fd);
        let meta = file.metadata().map_err(|_| SnapshotError::Io)?;
        if !meta.is_file() || meta.len() > MAX_SNAPSHOT_BYTES as u64 {
            return Err(SnapshotError::Io);
        }
        let mut buf = Vec::new();
        file.take((MAX_SNAPSHOT_BYTES as u64).saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|_| SnapshotError::Io)?;
        if buf.len() > MAX_SNAPSHOT_BYTES {
            return Err(SnapshotError::Io);
        }
        Ok(Some(buf))
    }
    #[cfg(not(unix))]
    {
        use std::io::Read as _;
        let lmeta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(SnapshotError::Io),
        };
        if !lmeta.is_file()
            || lmeta.file_type().is_symlink()
            || lmeta.len() > MAX_SNAPSHOT_BYTES as u64
        {
            return Err(SnapshotError::Io);
        }
        let file = std::fs::File::open(path).map_err(|_| SnapshotError::Io)?;
        let mut buf = Vec::new();
        file.take((MAX_SNAPSHOT_BYTES as u64).saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|_| SnapshotError::Io)?;
        if buf.len() > MAX_SNAPSHOT_BYTES {
            return Err(SnapshotError::Io);
        }
        Ok(Some(buf))
    }
}

/// Extracts a model's exact section lines `[start..end]` from `ini_text`.
pub fn extract_section_lines(ini_text: &str, model: &str) -> Option<Vec<String>> {
    let presets = parse_presets(ini_text.to_owned()).ok()?;
    let (start, end, _) = presets.span(model)?;
    let lines = presets.lines().get(start..end)?;
    Some(lines.to_vec())
}

/// Saves a pre-tune snapshot for `model` if one does not already exist (never clobbers an
/// earlier pre-tune snapshot across repeated tunes). Returns `Ok(true)` if newly written,
/// `Ok(false)` if already present or section absent.
pub fn save_if_absent(
    maint: &Maint,
    model: &str,
    ini_text: &str,
    ini_revision: &str,
) -> Result<bool, SnapshotError> {
    validate_model_name(model)?;
    let dir = snapshot_dir(maint).ok_or(SnapshotError::Unavailable)?;
    ensure_real_dir(&dir)?;
    let target = dir.join(model_filename(model));
    match std::fs::symlink_metadata(&target) {
        Ok(meta) => {
            if meta.is_file() && !meta.file_type().is_symlink() {
                // Keep the original pre-tune snapshot intact across repeated tunes.
                return Ok(false);
            }
            return Err(SnapshotError::Io);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(SnapshotError::Io),
    }
    let Some(section_lines) = extract_section_lines(ini_text, model) else {
        return Ok(false);
    };
    let snap = PreTuneSnapshot {
        version: SNAPSHOT_VERSION,
        model: model.to_owned(),
        saved_at: now_ms(),
        ini_revision: ini_revision.to_owned(),
        section_lines,
    };
    let payload = serde_json::to_vec(&snap).map_err(|_| SnapshotError::Io)?;
    if payload.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::Io);
    }
    let mut nonce = [0u8; 8];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut nonce);
    let tag: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = dir.join(format!(".snap-{tag}.tmp"));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let write_res = (|| -> std::io::Result<()> {
        let mut f = opts.open(&tmp)?;
        f.write_all(&payload)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &target)?;
        if let Ok(d) = std::fs::File::open(&dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err(SnapshotError::Io);
    }
    Ok(true)
}

/// Reads the saved pre-tune snapshot for `model`, if present.
pub fn read(maint: &Maint, model: &str) -> Result<Option<PreTuneSnapshot>, SnapshotError> {
    validate_model_name(model)?;
    let dir = snapshot_dir(maint).ok_or(SnapshotError::Unavailable)?;
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
        Ok(_) => return Err(SnapshotError::Io),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(SnapshotError::Io),
    }
    let target = dir.join(model_filename(model));
    let Some(bytes) = read_file_nofollow(&target)? else {
        return Ok(None);
    };
    let snap: PreTuneSnapshot = serde_json::from_slice(&bytes).map_err(|_| SnapshotError::Io)?;
    if snap.version != SNAPSHOT_VERSION || snap.model != model || snap.section_lines.is_empty() {
        return Err(SnapshotError::Io);
    }
    Ok(Some(snap))
}

/// Metadata for a single model's snapshot, if present and valid.
pub fn metadata(maint: &Maint, model: &str) -> Option<SnapshotMeta> {
    let snap = read(maint, model).ok().flatten()?;
    Some(SnapshotMeta {
        model: snap.model,
        saved_at: snap.saved_at,
        ini_revision: snap.ini_revision,
    })
}

/// Lists metadata for all valid saved pre-tune snapshots, sorted deterministically by model name.
pub fn list(maint: &Maint) -> Vec<SnapshotMeta> {
    let Some(dir) = snapshot_dir(maint) else {
        return Vec::new();
    };
    let Ok(meta) = std::fs::symlink_metadata(&dir) else {
        return Vec::new();
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') || !name_str.ends_with(".json") {
            continue;
        }
        let path = entry.path();
        let Ok(Some(bytes)) = read_file_nofollow(&path) else {
            continue;
        };
        let Ok(snap) = serde_json::from_slice::<PreTuneSnapshot>(&bytes) else {
            continue;
        };
        if snap.version == SNAPSHOT_VERSION
            && validate_model_name(&snap.model).is_ok()
            && model_filename(&snap.model) == name_str
            && !snap.section_lines.is_empty()
        {
            out.push(SnapshotMeta {
                model: snap.model,
                saved_at: snap.saved_at,
                ini_revision: snap.ini_revision,
            });
        }
    }
    out.sort_by(|a, b| a.model.cmp(&b.model));
    out
}

/// Best-effort removal of a consumed snapshot after a successful restore.
pub fn remove(maint: &Maint, model: &str) {
    if validate_model_name(model).is_err() {
        return;
    }
    let Some(dir) = snapshot_dir(maint) else {
        return;
    };
    let target = dir.join(model_filename(model));
    if std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
    {
        let _ = std::fs::remove_file(&target);
    }
}

/// Splices the saved pre-tune section lines back into `current_ini_text` for `model`, preserving
/// all other sections untouched and verifying the resulting file passes `llamacpp_presets::guard`.
pub fn splice_restored_section(
    current_ini_text: &str,
    model: &str,
    saved_lines: &[String],
) -> Result<String, String> {
    if saved_lines.is_empty() {
        return Err("Saved pre-tune snapshot is empty.".into());
    }
    let presets = parse_presets(current_ini_text.to_owned()).map_err(|t| t.message)?;
    let mut lines: Vec<String> = presets.lines().to_vec();
    if let Some((start, end, _)) = presets.span(model) {
        let mut replacement = saved_lines.to_vec();
        // If another section follows `[model]`, ensure the trailing blank line separator (if the
        // current file had one or the saved section ended with one) stays clean without joining
        // lines.
        let followed_by_section = end < lines.len();
        if !followed_by_section {
            while replacement.last().is_some_and(String::is_empty) {
                replacement.pop();
            }
        }
        lines.splice(start..end, replacement);
    } else {
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(saved_lines.iter().cloned());
    }
    let restored = format!("{}\n", lines.join("\n").trim_end_matches('\n'));
    if let Some(problems) = llamacpp_presets::guard::summary(&restored) {
        return Err(format!(
            "Restored presets file would be invalid, so nothing was written: {problems}"
        ));
    }
    Ok(restored)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn model_name_validation_blocks_traversal_and_control_chars() {
        assert!(validate_model_name("Qwen3-32B-Q4_K_M").is_ok());
        assert!(validate_model_name("synth").is_ok());
        for bad in [
            "",
            "*",
            ".",
            "..",
            ".hidden",
            "../etc/passwd",
            "foo/bar",
            "foo\\bar",
            "a..b",
            "bad\0name",
            "bad\nname",
        ] {
            assert_eq!(
                validate_model_name(bad),
                Err(SnapshotError::InvalidName),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn splice_restored_section_puts_back_exact_bytes_while_preserving_other_sections() {
        let original = "[*]\nn-gpu-layers = 99\n\n[alpha]\nmodel = /models/alpha.gguf\nctx-size = 16384\n# operator note\n\n[beta]\nmodel = /models/beta.gguf\nctx-size = 8192\n";
        let saved = extract_section_lines(original, "alpha").unwrap();
        let tuned = "[*]\nn-gpu-layers = 99\n\n[alpha]\nmodel = /models/alpha.gguf\n# operator note\n\nctx-size = 65536\nflash-attn = on\n[beta]\nmodel = /models/beta.gguf\nctx-size = 32768\n";
        let restored = splice_restored_section(tuned, "alpha", &saved).unwrap();
        let expected = "[*]\nn-gpu-layers = 99\n\n[alpha]\nmodel = /models/alpha.gguf\nctx-size = 16384\n# operator note\n\n[beta]\nmodel = /models/beta.gguf\nctx-size = 32768\n";
        assert_eq!(restored, expected);
    }
}
