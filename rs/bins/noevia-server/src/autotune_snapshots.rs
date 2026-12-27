//! Pre-tune section snapshots for Auto-Tune ("Put back my settings").
//!
//! Before Auto-Tune overwrites (or newly creates) a model's `models.ini` section, a snapshot is
//! persisted atomically under `<data_dir>/autotune-snapshots-<maint.suffix>/<sha256(model)>.json`:
//! - Verifies `data_dir` and the snapshot subdirectory via `O_DIRECTORY | O_NOFOLLOW` (never
//!   follows symlinks in `data_dir`, the snapshot subdir, or snapshot files).
//! - Uses atomic no-clobber creation (`openat(O_CREAT|O_EXCL|O_NOFOLLOW)` + `sync_all` +
//!   `linkat` + `unlinkat(tmp)` + dir `fsync`) so concurrent or repeated tunes NEVER overwrite
//!   an existing original pre-tune snapshot.
//! - Records `existed: false` when `[model]` did not exist prior to tuning so restoring cleanly
//!   removes the auto-created `[model]` section.

use crate::model_maint::Maint;
use crate::model_sizing::parse_presets;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(not(unix))]
use std::io::Write as _;
#[cfg(not(unix))]
use std::path::PathBuf;

const SNAPSHOT_VERSION: u32 = 1;
const MAX_SNAPSHOT_BYTES: usize = 1024 * 1024;
const MAX_MODEL_NAME_BYTES: usize = 512;

fn default_existed() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PreTuneSnapshot {
    pub version: u32,
    pub model: String,
    pub saved_at: u64,
    pub ini_revision: String,
    /// `true` when `[model]` already existed in `models.ini` before tuning; `false` when
    /// Auto-Tune created a brand-new `[model]` section (restore removes it).
    #[serde(default = "default_existed")]
    pub existed: bool,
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

fn leaf_dir_name(maint: &Maint) -> String {
    format!("autotune-snapshots-{}", maint.suffix)
}

fn model_filename(model: &str) -> String {
    let hex: String = Sha256::digest(model.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{hex}.json")
}

/// Validates that a snapshot's `section_lines` match its `existed` flag and represent exactly one
/// `[model]` section (header on line 0, zero additional section headers).
fn validate_snapshot_sections(snap: &PreTuneSnapshot) -> Result<(), SnapshotError> {
    if snap.version != SNAPSHOT_VERSION || validate_model_name(&snap.model).is_err() {
        return Err(SnapshotError::Io);
    }
    if !snap.existed {
        return if snap.section_lines.is_empty() {
            Ok(())
        } else {
            Err(SnapshotError::Io)
        };
    }
    if snap.section_lines.is_empty() {
        return Err(SnapshotError::Io);
    }
    let joined = format!("{}\n", snap.section_lines.join("\n"));
    let parsed = parse_presets(joined).map_err(|_| SnapshotError::Io)?;
    let (start, end, _) = parsed.span(&snap.model).ok_or(SnapshotError::Io)?;
    // Must start on line 0 with `[model]` and contain no second `[other]` section header.
    let raw_sections = crate::autotune_guards::parse_ini_sections(&parsed.text);
    if start != 0
        || end != parsed.lines().len()
        || raw_sections.len() != 1
        || raw_sections.first().is_none_or(|s| s.name != snap.model)
    {
        return Err(SnapshotError::Io);
    }
    Ok(())
}

#[cfg(unix)]
mod fs_ops {
    use super::{SnapshotError, MAX_SNAPSHOT_BYTES};
    use crate::model_maint::Maint;
    use rustix::fs::{
        fsync, linkat, mkdirat, open, openat, statat, unlinkat, AtFlags, FileType, Mode, OFlags,
    };
    use std::io::{Read as _, Write as _};
    use std::os::fd::OwnedFd;

    /// Opens `<data_dir>/autotune-snapshots-<suffix>` with `O_DIRECTORY | O_NOFOLLOW` on both
    /// `data_dir` and the leaf directory. Returns `Ok(None)` when `!create` and the leaf does not
    /// exist. Fails closed with `Err(SnapshotError::Io)` if either `data_dir` or the leaf is a
    /// symlink or non-directory.
    pub fn open_snapshot_dir(
        maint: &Maint,
        create: bool,
    ) -> Result<Option<OwnedFd>, SnapshotError> {
        let data_dir = maint.data_dir.as_ref().ok_or(SnapshotError::Unavailable)?;
        let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let data_fd = open(data_dir, dir_flags, Mode::empty()).map_err(|_| SnapshotError::Io)?;
        let leaf = super::leaf_dir_name(maint);
        if create {
            match mkdirat(&data_fd, leaf.as_str(), Mode::from_bits_truncate(0o700)) {
                Ok(()) => {}
                Err(e) if e == rustix::io::Errno::EXIST => {}
                Err(_) => return Err(SnapshotError::Io),
            }
        }
        match openat(&data_fd, leaf.as_str(), dir_flags, Mode::empty()) {
            Ok(fd) => Ok(Some(fd)),
            Err(e) if !create && e == rustix::io::Errno::NOENT => Ok(None),
            Err(_) => Err(SnapshotError::Io),
        }
    }

    pub fn read_file_in_dir(
        dir_fd: &OwnedFd,
        name: &str,
    ) -> Result<Option<Vec<u8>>, SnapshotError> {
        let fd = match openat(
            dir_fd,
            name,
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

    /// Atomic no-clobber write: creates temp file with `O_CREAT | O_EXCL | O_NOFOLLOW`, fsyncs it,
    /// publishes via `linkat` (returning `EEXIST` without overwriting if `target_name` already
    /// exists), unlinks the temp file, and fsyncs the directory.
    pub fn write_no_clobber(
        dir_fd: &OwnedFd,
        target_name: &str,
        payload: &[u8],
    ) -> Result<bool, SnapshotError> {
        // Fast check for an already-existing entry (still enforced atomically by `linkat` below).
        match statat(dir_fd, target_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => {
                return if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile {
                    Ok(false)
                } else {
                    Err(SnapshotError::Io)
                };
            }
            Err(e) if e == rustix::io::Errno::NOENT => {}
            Err(_) => return Err(SnapshotError::Io),
        }

        let mut nonce = [0u8; 8];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut nonce);
        let tag: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let tmp_name = format!(".snap-{tag}.tmp");

        let tmp_fd = openat(
            dir_fd,
            tmp_name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o600),
        )
        .map_err(|_| SnapshotError::Io)?;
        let write_ok = {
            let mut file = std::fs::File::from(tmp_fd);
            file.write_all(payload).and_then(|()| file.sync_all())
        };
        if write_ok.is_err() {
            let _ = unlinkat(dir_fd, tmp_name.as_str(), AtFlags::empty());
            return Err(SnapshotError::Io);
        }
        let link_res = linkat(
            dir_fd,
            tmp_name.as_str(),
            dir_fd,
            target_name,
            AtFlags::empty(),
        );
        let _ = unlinkat(dir_fd, tmp_name.as_str(), AtFlags::empty());
        match link_res {
            Ok(()) => {
                let _ = fsync(dir_fd);
                Ok(true)
            }
            Err(e) if e == rustix::io::Errno::EXIST => {
                // Another concurrent writer beat us: verify existing target is a regular file.
                let st = statat(dir_fd, target_name, AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(|_| SnapshotError::Io)?;
                if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile {
                    Ok(false)
                } else {
                    Err(SnapshotError::Io)
                }
            }
            Err(_) => Err(SnapshotError::Io),
        }
    }

    pub fn unlink_regular(dir_fd: &OwnedFd, target_name: &str) -> Result<(), SnapshotError> {
        let st = match statat(dir_fd, target_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(e) if e == rustix::io::Errno::NOENT => return Ok(()),
            Err(_) => return Err(SnapshotError::Io),
        };
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            return Err(SnapshotError::Io);
        }
        unlinkat(dir_fd, target_name, AtFlags::empty()).map_err(|_| SnapshotError::Io)?;
        let _ = fsync(dir_fd);
        Ok(())
    }

    pub fn list_names(maint: &Maint) -> Result<Option<(OwnedFd, Vec<String>)>, SnapshotError> {
        let Some(dir_fd) = open_snapshot_dir(maint, false)? else {
            return Ok(None);
        };
        let Some(data_dir) = maint.data_dir.as_ref() else {
            return Ok(None);
        };
        let path = data_dir.join(super::leaf_dir_name(maint));
        let entries = std::fs::read_dir(&path).map_err(|_| SnapshotError::Io)?;
        let mut names = Vec::new();
        for entry in entries.flatten() {
            if let Some(s) = entry.file_name().to_str() {
                if !s.starts_with('.') && s.ends_with(".json") {
                    names.push(s.to_owned());
                }
            }
        }
        Ok(Some((dir_fd, names)))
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
/// earlier pre-tune snapshot across repeated or concurrent tunes). When `[model]` does not yet
/// exist in `ini_text`, saves an `existed: false` snapshot so restore cleanly deletes the newly
/// created section. Returns `Ok(true)` if newly written, `Ok(false)` if already present.
pub fn save_if_absent(
    maint: &Maint,
    model: &str,
    ini_text: &str,
    ini_revision: &str,
) -> Result<bool, SnapshotError> {
    validate_model_name(model)?;
    let (existed, section_lines) = match extract_section_lines(ini_text, model) {
        Some(lines) => (true, lines),
        None => (false, Vec::new()),
    };
    let snap = PreTuneSnapshot {
        version: SNAPSHOT_VERSION,
        model: model.to_owned(),
        saved_at: now_ms(),
        ini_revision: ini_revision.to_owned(),
        existed,
        section_lines,
    };
    validate_snapshot_sections(&snap)?;
    let payload = serde_json::to_vec(&snap).map_err(|_| SnapshotError::Io)?;
    if payload.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::Io);
    }
    let target_name = model_filename(model);

    #[cfg(unix)]
    {
        let dir_fd = fs_ops::open_snapshot_dir(maint, true)?.ok_or(SnapshotError::Io)?;
        fs_ops::write_no_clobber(&dir_fd, &target_name, &payload)
    }
    #[cfg(not(unix))]
    {
        let data_dir = maint.data_dir.as_ref().ok_or(SnapshotError::Unavailable)?;
        let dmeta = std::fs::symlink_metadata(data_dir).map_err(|_| SnapshotError::Io)?;
        if !dmeta.is_dir() || dmeta.file_type().is_symlink() {
            return Err(SnapshotError::Io);
        }
        let dir: PathBuf = data_dir.join(leaf_dir_name(maint));
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
            Ok(_) => return Err(SnapshotError::Io),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&dir).map_err(|_| SnapshotError::Io)?;
            }
            Err(_) => return Err(SnapshotError::Io),
        }
        let target = dir.join(&target_name);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        match opts.open(&target) {
            Ok(mut f) => {
                f.write_all(&payload)
                    .and_then(|()| f.sync_all())
                    .map_err(|_| SnapshotError::Io)?;
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(_) => Err(SnapshotError::Io),
        }
    }
}

/// Reads and validates the saved pre-tune snapshot for `model`, if present.
pub fn read(maint: &Maint, model: &str) -> Result<Option<PreTuneSnapshot>, SnapshotError> {
    validate_model_name(model)?;
    let target_name = model_filename(model);
    #[cfg(unix)]
    let bytes = {
        let Some(dir_fd) = fs_ops::open_snapshot_dir(maint, false)? else {
            return Ok(None);
        };
        let Some(bytes) = fs_ops::read_file_in_dir(&dir_fd, &target_name)? else {
            return Ok(None);
        };
        bytes
    };
    #[cfg(not(unix))]
    let bytes = {
        use std::io::Read as _;
        let data_dir = maint.data_dir.as_ref().ok_or(SnapshotError::Unavailable)?;
        let dmeta = std::fs::symlink_metadata(data_dir).map_err(|_| SnapshotError::Io)?;
        if !dmeta.is_dir() || dmeta.file_type().is_symlink() {
            return Err(SnapshotError::Io);
        }
        let dir: PathBuf = data_dir.join(leaf_dir_name(maint));
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
            Ok(_) => return Err(SnapshotError::Io),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(SnapshotError::Io),
        }
        let target = dir.join(&target_name);
        let lmeta = match std::fs::symlink_metadata(&target) {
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
        let file = std::fs::File::open(&target).map_err(|_| SnapshotError::Io)?;
        let mut buf = Vec::new();
        file.take((MAX_SNAPSHOT_BYTES as u64).saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|_| SnapshotError::Io)?;
        if buf.len() > MAX_SNAPSHOT_BYTES {
            return Err(SnapshotError::Io);
        }
        buf
    };
    let snap: PreTuneSnapshot = serde_json::from_slice(&bytes).map_err(|_| SnapshotError::Io)?;
    if snap.model != model {
        return Err(SnapshotError::Io);
    }
    validate_snapshot_sections(&snap)?;
    Ok(Some(snap))
}

/// Metadata for a single model's snapshot, returning `Err(SnapshotError)` on corrupt or symlinked
/// snapshot storage rather than masking the error as `None`.
pub fn metadata(maint: &Maint, model: &str) -> Result<Option<SnapshotMeta>, SnapshotError> {
    let Some(snap) = read(maint, model)? else {
        return Ok(None);
    };
    Ok(Some(SnapshotMeta {
        model: snap.model,
        saved_at: snap.saved_at,
        ini_revision: snap.ini_revision,
    }))
}

/// Lists metadata for all valid saved pre-tune snapshots, sorted deterministically by model name.
pub fn list(maint: &Maint) -> Vec<SnapshotMeta> {
    #[cfg(unix)]
    let pairs = match fs_ops::list_names(maint) {
        Ok(Some(p)) => p,
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    #[cfg(unix)]
    {
        let (dir_fd, names) = pairs;
        for name_str in names {
            let Ok(Some(bytes)) = fs_ops::read_file_in_dir(&dir_fd, &name_str) else {
                continue;
            };
            let Ok(snap) = serde_json::from_slice::<PreTuneSnapshot>(&bytes) else {
                continue;
            };
            if validate_snapshot_sections(&snap).is_ok() && model_filename(&snap.model) == name_str
            {
                out.push(SnapshotMeta {
                    model: snap.model,
                    saved_at: snap.saved_at,
                    ini_revision: snap.ini_revision,
                });
            }
        }
    }
    #[cfg(not(unix))]
    {
        let Some(data_dir) = maint.data_dir.as_ref() else {
            return Vec::new();
        };
        let dir: PathBuf = data_dir.join(leaf_dir_name(maint));
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        for entry in entries.flatten() {
            let Some(name_str) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name_str.starts_with('.') || !name_str.ends_with(".json") {
                continue;
            }
            let Ok(bytes) = std::fs::read(entry.path()) else {
                continue;
            };
            let Ok(snap) = serde_json::from_slice::<PreTuneSnapshot>(&bytes) else {
                continue;
            };
            if validate_snapshot_sections(&snap).is_ok() && model_filename(&snap.model) == name_str
            {
                out.push(SnapshotMeta {
                    model: snap.model,
                    saved_at: snap.saved_at,
                    ini_revision: snap.ini_revision,
                });
            }
        }
    }
    out.sort_by(|a, b| a.model.cmp(&b.model));
    out
}

/// Removes a consumed snapshot ONLY if the on-disk snapshot still matches `(expected_saved_at,
/// expected_ini_revision)`, operating through verified non-symlink directory descriptors.
pub fn remove_matching(
    maint: &Maint,
    model: &str,
    expected_saved_at: u64,
    expected_ini_revision: &str,
) {
    if validate_model_name(model).is_err() {
        return;
    }
    let target_name = model_filename(model);
    #[cfg(unix)]
    {
        let Ok(Some(dir_fd)) = fs_ops::open_snapshot_dir(maint, false) else {
            return;
        };
        let Ok(Some(bytes)) = fs_ops::read_file_in_dir(&dir_fd, &target_name) else {
            return;
        };
        let Ok(snap) = serde_json::from_slice::<PreTuneSnapshot>(&bytes) else {
            return;
        };
        if snap.model == model
            && snap.saved_at == expected_saved_at
            && snap.ini_revision == expected_ini_revision
        {
            let _ = fs_ops::unlink_regular(&dir_fd, &target_name);
        }
    }
    #[cfg(not(unix))]
    {
        let Some(data_dir) = maint.data_dir.as_ref() else {
            return;
        };
        let target: PathBuf = data_dir.join(leaf_dir_name(maint)).join(&target_name);
        let Ok(bytes) = std::fs::read(&target) else {
            return;
        };
        let Ok(snap) = serde_json::from_slice::<PreTuneSnapshot>(&bytes) else {
            return;
        };
        if snap.model == model
            && snap.saved_at == expected_saved_at
            && snap.ini_revision == expected_ini_revision
        {
            let _ = std::fs::remove_file(&target);
        }
    }
}

/// Splices the saved pre-tune snapshot back into `current_ini_text` for `model`:
/// - When `snapshot.existed == true`: verifies `section_lines` is a single `[model]` section,
///   replaces `[model]`'s span while preserving all other sections and blank-line separators.
/// - When `snapshot.existed == false`: cleanly removes the auto-created `[model]` section.
///
/// Validates the resulting file with `llamacpp_presets::guard::summary`.
pub fn splice_restored_section(
    current_ini_text: &str,
    model: &str,
    snapshot: &PreTuneSnapshot,
) -> Result<String, String> {
    if snapshot.model != model || validate_snapshot_sections(snapshot).is_err() {
        return Err("Saved pre-tune snapshot is invalid.".into());
    }
    let presets = parse_presets(current_ini_text.to_owned()).map_err(|t| t.message)?;
    let mut lines: Vec<String> = presets.lines().to_vec();

    if !snapshot.existed {
        if let Some((start, end, _)) = presets.span(model) {
            lines.splice(start..end, std::iter::empty());
            // Clean up any duplicate trailing blank lines left behind at EOF.
            while lines.last().is_some_and(String::is_empty) {
                lines.pop();
            }
        }
    } else if let Some((start, end, _)) = presets.span(model) {
        let mut replacement = snapshot.section_lines.clone();
        let followed_by_section = end < lines.len();
        if followed_by_section {
            // Preserve blank separator line so `[next]` never concatenates onto the last key line
            // of a formerly-EOF section.
            if replacement.last().is_some_and(|l| !l.is_empty()) {
                replacement.push(String::new());
            }
        } else {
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
        lines.extend(snapshot.section_lines.iter().cloned());
    }

    let trimmed = lines.join("\n");
    let trimmed = trimmed.trim_end_matches('\n');
    let restored = if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}\n")
    };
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

    fn snap(model: &str, existed: bool, section_lines: Vec<String>) -> PreTuneSnapshot {
        PreTuneSnapshot {
            version: SNAPSHOT_VERSION,
            model: model.to_owned(),
            saved_at: 1,
            ini_revision: "abc".into(),
            existed,
            section_lines,
        }
    }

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
        let saved = snap(
            "alpha",
            true,
            extract_section_lines(original, "alpha").unwrap(),
        );
        let tuned = "[*]\nn-gpu-layers = 99\n\n[alpha]\nmodel = /models/alpha.gguf\n# operator note\n\nctx-size = 65536\nflash-attn = on\n[beta]\nmodel = /models/beta.gguf\nctx-size = 32768\n";
        let restored = splice_restored_section(tuned, "alpha", &saved).unwrap();
        let expected = "[*]\nn-gpu-layers = 99\n\n[alpha]\nmodel = /models/alpha.gguf\nctx-size = 16384\n# operator note\n\n[beta]\nmodel = /models/beta.gguf\nctx-size = 32768\n";
        assert_eq!(restored, expected);
    }

    #[test]
    fn splice_restored_section_preserves_separator_for_formerly_eof_and_removes_new_sections() {
        // Formerly at EOF (no trailing blank line), later another section appended after it.
        let original_eof = "[alpha]\nmodel = /models/alpha.gguf\nctx-size = 4096\n";
        let saved = snap(
            "alpha",
            true,
            extract_section_lines(original_eof, "alpha").unwrap(),
        );
        let with_later = "[alpha]\nmodel = /models/alpha.gguf\nctx-size = 32768\n\n[beta]\nmodel = /models/beta.gguf\n";
        let restored = splice_restored_section(with_later, "alpha", &saved).unwrap();
        assert_eq!(
            restored,
            "[alpha]\nmodel = /models/alpha.gguf\nctx-size = 4096\n\n[beta]\nmodel = /models/beta.gguf\n"
        );

        // H1: existed == false cleanly removes the newly-created section.
        let non_existent = snap("gamma", false, Vec::new());
        let after_tune = "[alpha]\nmodel = /models/alpha.gguf\n\n[gamma]\nctx-size = 32768\n";
        let removed = splice_restored_section(after_tune, "gamma", &non_existent).unwrap();
        assert_eq!(removed, "[alpha]\nmodel = /models/alpha.gguf\n");

        // M3: forged snapshot carrying a second section header is rejected.
        let forged = snap(
            "alpha",
            true,
            vec![
                "[alpha]".into(),
                "model = /models/a.gguf".into(),
                "[injected]".into(),
                "ctx-size = 999".into(),
            ],
        );
        assert!(splice_restored_section(with_later, "alpha", &forged).is_err());
    }
}
