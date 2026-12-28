//! Fail-closed reader for an optional live GPU VRAM snapshot file (e.g. `/data/vram-live.json`,
//! or `VRAM_LIVE_PATH`) for drivers such as Intel `xe` that do not expose AMD-style
//! `mem_info_vram_used` sysfs counters.
//!
//! Pure safe Rust (`#![forbid(unsafe_code)]`): never follows symlinks, verifies `fstat` identity
//! (`dev`/`ino`) against `lstat`, caps file size at 64 KiB, rejects snapshots older than 60 s or
//! more than 30 s in the future, and validates `used <= total`. Whenever the file is missing,
//! stale, or malformed, returns `None` so callers report `null` rather than a stale or guessed
//! figure.

use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const ENV_VAR: &str = "VRAM_LIVE_PATH";
pub const DEFAULT_PATH: &str = "/data/vram-live.json";
pub const MAX_BYTES: u64 = 64 * 1024;
pub const MAX_AGE_MS: u64 = 60_000;
pub const MAX_FUTURE_MS: u64 = 30_000;
const MAX_CARDS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveCard {
    pub id: Option<String>,
    pub pci: Option<String>,
    pub vram_total_mib: u64,
    pub vram_used_mib: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub read_at_unix_ms: u64,
    pub read_at: String,
    pub cards: Vec<LiveCard>,
}

impl Snapshot {
    /// Matches a DRM card by PCI address first (case-insensitive) when both are present, else by
    /// DRM card id (`card0`, `card1`, ...). Fails closed (`None`) when both sides carry PCI
    /// addresses that disagree (never falls back to DRM index across a PCI mismatch).
    pub fn find(&self, id: &str, pci: Option<&str>) -> Option<&LiveCard> {
        let want_pci = pci.filter(|p| !p.is_empty());
        if let Some(want) = want_pci {
            if let Some(card) = self.cards.iter().find(|c| {
                c.pci
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(want))
            }) {
                return Some(card);
            }
        }
        self.cards.iter().find(|c| {
            let id_matches = c.id.as_deref().is_some_and(|cid| cid == id);
            let pci_compatible = match (want_pci, c.pci.as_deref().filter(|p| !p.is_empty())) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => true,
            };
            id_matches && pci_compatible
        })
    }
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Configured live-VRAM file path: `VRAM_LIVE_PATH` when set and non-empty, else
/// `/data/vram-live.json`.
pub fn configured_path() -> PathBuf {
    std::env::var(ENV_VAR)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_PATH), PathBuf::from)
}

/// Formats a Unix millisecond timestamp as UTC RFC-3339 (`YYYY-MM-DDTHH:MM:SSZ`) using
/// Howard Hinnant's civil-from-days algorithm (no external crates required).
pub fn format_utc_rfc3339(unix_ms: u64) -> String {
    let total_secs = unix_ms / 1000;
    let secs_of_day = total_secs % 86_400;
    let days = (total_secs / 86_400) as i64;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Reads and validates a live VRAM snapshot at `path`, rejecting missing, symlinked, swapped,
/// oversized, malformed, stale, or future-dated files.
pub fn read_fresh(path: &Path, now_ms: u64) -> Option<Snapshot> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_BYTES {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let fmeta = file.metadata().ok()?;
    if !fmeta.is_file() || fmeta.len() > MAX_BYTES {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmeta.dev() != meta.dev() || fmeta.ino() != meta.ino() {
            return None;
        }
    }
    let mut raw = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut raw).ok()?;
    if raw.len() as u64 > MAX_BYTES {
        return None;
    }
    parse_fresh(&raw, now_ms)
}

pub fn parse_fresh(raw: &[u8], now_ms: u64) -> Option<Snapshot> {
    if now_ms == 0 {
        return None;
    }
    let doc: Value = serde_json::from_slice(raw).ok()?;
    let obj = doc.as_object()?;
    let read_at_unix_ms = obj.get("readAtUnixMs")?.as_u64()?;
    if read_at_unix_ms == 0
        || read_at_unix_ms > now_ms.saturating_add(MAX_FUTURE_MS)
        || now_ms.saturating_sub(read_at_unix_ms) > MAX_AGE_MS
    {
        return None;
    }
    let arr = obj.get("cards")?.as_array()?;
    if arr.is_empty() || arr.len() > MAX_CARDS {
        return None;
    }
    let mut cards = Vec::with_capacity(arr.len());
    for item in arr {
        let c = item.as_object()?;
        let id = c
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 32)
            .map(str::to_owned);
        let pci = c
            .get("pci")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 32)
            .map(str::to_owned);
        if id.is_none() && pci.is_none() {
            return None;
        }
        let vram_total_mib = c.get("vramTotalMib")?.as_u64()?;
        let vram_used_mib = c.get("vramUsedMib")?.as_u64()?;
        if vram_total_mib == 0 || vram_used_mib > vram_total_mib {
            return None;
        }
        cards.push(LiveCard {
            id,
            pci,
            vram_total_mib,
            vram_used_mib,
        });
    }
    let read_at = format_utc_rfc3339(read_at_unix_ms);
    Some(Snapshot {
        read_at_unix_ms,
        read_at,
        cards,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn formats_known_utc_timestamps() {
        assert_eq!(format_utc_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            format_utc_rfc3339(1_704_067_200_000),
            "2024-01-01T00:00:00Z"
        );
        assert_eq!(
            format_utc_rfc3339(1_709_164_800_000),
            "2024-02-29T00:00:00Z"
        );
    }

    #[test]
    fn parses_fresh_snapshot_and_rejects_stale_future_zero_clock_or_pci_mismatch() {
        let now = 1_798_407_123_000u64;
        let ok = serde_json::json!({
            "readAtUnixMs": now - 5_000,
            "cards": [
                {"id": "card0", "pci": "0000:04:00.0", "vramTotalMib": 16304, "vramUsedMib": 14440},
                {"id": "card1", "pci": "0000:08:00.0", "vramTotalMib": 16304, "vramUsedMib": 14540}
            ]
        });
        let snap = parse_fresh(ok.to_string().as_bytes(), now).unwrap();
        assert_eq!(snap.cards.len(), 2);
        assert_eq!(
            snap.find("card0", Some("0000:04:00.0"))
                .unwrap()
                .vram_used_mib,
            14440
        );
        assert_eq!(snap.find("card1", None).unwrap().vram_used_mib, 14540);
        // PCI mismatch MUST NOT fall back to card id!
        assert!(snap.find("card0", Some("0000:99:00.0")).is_none());

        // Broken epoch clock (now_ms == 0) -> None
        let epoch = serde_json::json!({
            "readAtUnixMs": 1_000,
            "cards": [{"id": "card0", "vramTotalMib": 16304, "vramUsedMib": 1000}]
        });
        assert!(parse_fresh(epoch.to_string().as_bytes(), 0).is_none());

        // Stale (> 60s) -> None
        let stale = serde_json::json!({
            "readAtUnixMs": now - 61_000,
            "cards": [{"id": "card0", "vramTotalMib": 16304, "vramUsedMib": 1000}]
        });
        assert!(parse_fresh(stale.to_string().as_bytes(), now).is_none());

        // Future (> 30s) -> None
        let future = serde_json::json!({
            "readAtUnixMs": now + 31_000,
            "cards": [{"id": "card0", "vramTotalMib": 16304, "vramUsedMib": 1000}]
        });
        assert!(parse_fresh(future.to_string().as_bytes(), now).is_none());

        // used > total -> None
        let impossible = serde_json::json!({
            "readAtUnixMs": now - 1_000,
            "cards": [{"id": "card0", "vramTotalMib": 16304, "vramUsedMib": 20000}]
        });
        assert!(parse_fresh(impossible.to_string().as_bytes(), now).is_none());
    }

    #[test]
    fn read_fresh_rejects_missing_directory_oversized_and_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let now = 1_798_407_123_000u64;
        assert!(read_fresh(&dir.path().join("missing.json"), now).is_none());
        assert!(read_fresh(dir.path(), now).is_none());

        let big = dir.path().join("big.json");
        std::fs::write(&big, vec![b' '; (MAX_BYTES as usize) + 16]).unwrap();
        assert!(read_fresh(&big, now).is_none());

        let real = dir.path().join("real.json");
        std::fs::write(
            &real,
            serde_json::json!({
                "readAtUnixMs": now - 1_000,
                "cards": [{"id": "card0", "vramTotalMib": 16304, "vramUsedMib": 1000}]
            })
            .to_string(),
        )
        .unwrap();
        assert!(read_fresh(&real, now).is_some());

        #[cfg(unix)]
        {
            let link = dir.path().join("link.json");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(read_fresh(&link, now).is_none());
        }
    }
}
