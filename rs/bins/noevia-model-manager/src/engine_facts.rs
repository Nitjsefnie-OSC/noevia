//! What the automatic memory budget needs to know about the engine machine, reported on
//! `GET /api/v1/host` beside the host's own RAM figures (additive: a host without these facts
//! answers exactly as before).
//!
//! - `gpus`: each card's VRAM. Order of trust: `INFERENCE_GPU_VRAM_MIB` (`16303,16303`, what the
//!   engine's own device list says, set once by whoever deploys), then the card's PCI BAR2 size
//!   (`/sys/class/drm/card*/device/resource`, line 3, readable without privileges). A card whose
//!   BAR2 is under 1 GiB (an integrated GPU or a doorbell-only BAR) is not counted.
//! - `docker_read`: true while the Docker facts below come from a full reading at most about ten
//!   minutes old. Absent means UNKNOWN: the Docker reads failed and there is no good reading that
//!   recent. A consumer must not read an absent limit or other-services figure as "no limit" or "0"
//!   then.
//! - `engine_mem_limit_gb`: the engine container's memory limit (`HostConfig.Memory`), the smallest
//!   one among the configured engine containers; absent (with `docker_read` true) when none has a
//!   limit.
//! - `other_services_gb`: what the other running containers use (anonymous memory), refreshed once
//!   a minute by one sampler task. Never an exec, never a write: the Docker reads are the allowlisted
//!   container list, inspect and one-shot stats. A running container whose stats cannot be read
//!   (anything but "gone") makes the whole reading unknown rather than a smaller sum.
//!
//! Everything that parses is a pure function over text, so it is tested over fixture trees.
use serde::Serialize;
use std::path::Path;

/// A card with a smaller BAR2 than this is not a model GPU.
pub const MIN_BAR2_MIB: u64 = 1024;
const MIB: u64 = 1024 * 1024;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GpuFact {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pci: Option<String>,
    pub vram_total_mib: u64,
    /// `env` or `bar` (`engine`, the device list, is reserved for a later reader).
    pub source: &'static str,
}

/// The additive fields of the host answer.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct EngineFacts {
    /// `None`: not readable (omitted). `Some([])`: read, and there is no model GPU.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpus: Option<Vec<GpuFact>>,
    /// The Docker facts were read in full (see the module's note); omitted when unknown.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub docker_read: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_mem_limit_gb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_services_gb: Option<f64>,
    /// Seconds since the newest `current` sample, by the manager's clock (set when the answer is
    /// made; a consumer treats a free-memory figure older than 10 s as unknown).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampled_ago_s: Option<f64>,
}

/// The size of PCI BAR2 in MiB from a sysfs `resource` file (`start end flags` per line, hex).
pub fn bar2_mib(resource: &str) -> Option<u64> {
    let line = resource.lines().nth(2)?;
    let mut words = line.split_whitespace();
    let start = u64::from_str_radix(words.next()?.trim_start_matches("0x"), 16).ok()?;
    let end = u64::from_str_radix(words.next()?.trim_start_matches("0x"), 16).ok()?;
    let size = end.checked_sub(start)?.checked_add(1)?;
    (size >= MIB).then_some(size / MIB)
}

/// `INFERENCE_GPU_VRAM_MIB`: `16303,16303`, positive integers. Anything else is no reading.
pub fn parse_env_mib(raw: &str) -> Option<Vec<u64>> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let n: u64 = part
            .trim()
            .parse()
            .ok()
            .filter(|n| *n > 0 && *n < 1 << 40)?;
        out.push(n);
        if out.len() > 64 {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// One DRM card: its number, name, PCI address and BAR2 size in MiB (when it is a model GPU).
type Card = (u32, String, Option<String>, Option<u64>);

/// `card<N>` directories under the DRM root with a PCI device, in numeric order.
fn cards(drm: &Path) -> Option<Vec<Card>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(drm).ok()?.flatten().take(256) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(index) = name.strip_prefix("card") else {
            continue;
        };
        let Ok(index) = index.parse::<u32>() else {
            continue;
        };
        let device = entry.path().join("device");
        let pci = std::fs::read_link(&device)
            .ok()
            .and_then(|t| t.file_name().and_then(|n| n.to_str()).map(str::to_owned));
        let bar = std::fs::read_to_string(device.join("resource"))
            .ok()
            .filter(|t| t.len() <= 8192)
            .and_then(|t| bar2_mib(&t))
            .filter(|mib| *mib >= MIN_BAR2_MIB);
        found.push((index, name.to_owned(), pci, bar));
    }
    found.sort_by_key(|c| c.0);
    Some(found)
}

/// The model GPUs: the environment's list (each figure held to its card's BAR2 size when that is
/// known), else the cards' BAR2 sizes. `None` (unknown, never "no GPU") when the environment's list
/// is malformed, when there is no DRM tree and no list, or when cards exist but none is a model GPU.
/// `Some([])` only when the machine has no card at all.
pub fn gpus(drm: &Path, env: Option<&str>) -> Option<Vec<GpuFact>> {
    let list = cards(drm);
    let big: Vec<Card> = list
        .iter()
        .flatten()
        .filter(|c| c.3.is_some())
        .cloned()
        .collect();
    if let Some(raw) = env.filter(|e| !e.trim().is_empty()) {
        let mibs = parse_env_mib(raw)?;
        return Some(
            mibs.into_iter()
                .enumerate()
                .map(|(i, mib)| GpuFact {
                    id: big
                        .get(i)
                        .map_or_else(|| format!("gpu{i}"), |c| c.1.clone()),
                    pci: big.get(i).and_then(|c| c.2.clone()),
                    // A mistyped figure cannot exceed the card it names.
                    vram_total_mib: big.get(i).and_then(|c| c.3).map_or(mib, |bar| mib.min(bar)),
                    source: "env",
                })
                .collect(),
        );
    }
    let list = list?;
    if big.is_empty() && !list.is_empty() {
        return None;
    }
    Some(
        big.into_iter()
            .map(|(_, name, pci, bar)| GpuFact {
                id: name,
                pci,
                vram_total_mib: bar.unwrap_or(0),
                source: "bar",
            })
            .collect(),
    )
}

/// Why the GPU list is unknown or doubtful, for one log line (`None`: nothing to say).
pub fn gpu_warning(drm: &Path, env: Option<&str>) -> Option<String> {
    let found = cards(drm)
        .iter()
        .flatten()
        .filter(|c| c.3.is_some())
        .count();
    if let Some(raw) = env.filter(|e| !e.trim().is_empty()) {
        return match parse_env_mib(raw) {
            None => Some(
                "INFERENCE_GPU_VRAM_MIB is not a comma list of positive MiB figures; the GPU list is unknown"
                    .to_owned(),
            ),
            Some(list) if found > 0 && list.len() != found => Some(format!(
                "INFERENCE_GPU_VRAM_MIB lists {} cards but {found} model GPUs were found",
                list.len()
            )),
            Some(_) => None,
        };
    }
    match gpus(drm, None) {
        None => Some(
            "no card has a PCI BAR2 of at least 1 GiB; set INFERENCE_GPU_VRAM_MIB (the GPU list is unknown)"
                .to_owned(),
        ),
        Some(_) => None,
    }
}

/// `HostConfig.Memory` of a container inspect (bytes) in GiB; 0 or absent is no limit.
pub fn limit_gb(inspect: &serde_json::Value) -> Option<f64> {
    let bytes = inspect.get("HostConfig")?.get("Memory")?.as_f64()?;
    (bytes > 0.0 && bytes.is_finite()).then(|| bytes / GIB)
}

/// A container's own memory in bytes from one-shot stats: anonymous memory (`anon`, else `rss`),
/// else usage less the page cache.
pub fn anon_bytes(stats: &serde_json::Value) -> Option<f64> {
    let mem = stats.get("memory_stats")?;
    let sub = mem.get("stats");
    let pick = |key: &str| {
        sub.and_then(|s| s.get(key))
            .and_then(serde_json::Value::as_f64)
    };
    if let Some(anon) = pick("anon").or_else(|| pick("rss")) {
        return Some(anon.max(0.0));
    }
    let usage = mem.get("usage")?.as_f64()?;
    let cache = pick("cache")
        .or_else(|| pick("inactive_file"))
        .unwrap_or(0.0);
    Some((usage - cache).max(0.0))
}

/// Rounds to two decimals.
pub fn round2(n: f64) -> f64 {
    (n * 100.0).round() / 100.0
}

/// The sum of the other services' memory in GiB (two decimals).
pub fn sum_gb(bytes: &[f64]) -> f64 {
    round2(bytes.iter().sum::<f64>() / GIB)
}

#[cfg(feature = "native-backends")]
pub use sampler::{docker_facts, spawn, DockerFacts};

#[cfg(feature = "native-backends")]
mod sampler {
    use super::{anon_bytes, limit_gb, round2, sum_gb, EngineFacts};
    use crate::backend_stats::DockerApi;
    use crate::host::HostHistory;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::time::Instant;

    /// One refresh a minute.
    pub const INTERVAL: Duration = Duration::from_secs(60);
    /// A good Docker reading stands in for failed ones this long.
    const DOCKER_KEPT: Duration = Duration::from_secs(10 * 60);
    /// One Docker read.
    const READ_DEADLINE: Duration = Duration::from_secs(8);
    /// At most this many containers are read per refresh.
    const MAX_CONTAINERS: usize = 256;

    /// Why a Docker read gave nothing: the thing is gone (404), or the read failed.
    enum Miss {
        Gone,
        Failed,
    }

    async fn read_json(docker: &dyn DockerApi, path: &str) -> Result<serde_json::Value, Miss> {
        let raw = tokio::time::timeout(READ_DEADLINE, docker.get(path))
            .await
            .map_err(|_| Miss::Failed)?
            .map_err(|_| Miss::Failed)?;
        if raw.status == 404 {
            return Err(Miss::Gone);
        }
        if !(200..300).contains(&raw.status) {
            return Err(Miss::Failed);
        }
        serde_json::from_slice(&raw.body).map_err(|_| Miss::Failed)
    }

    fn id_ok(id: &str) -> bool {
        !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// The Docker facts, read in full.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct DockerFacts {
        /// The smallest limit among the engine containers (`None`: none has one).
        pub engine_limit_gb: Option<f64>,
        /// What the other running containers use.
        pub other_services_gb: f64,
    }

    /// The engine containers' limit (the smallest) and the other running containers' memory, in
    /// GiB. `None` (unknown, never "no limit" or 0) when the container list, an engine's inspect or
    /// any running container's stats cannot be read, or an engine container named in `engines` is
    /// not running here. A container that vanished between the list and its stats (404) is skipped.
    pub async fn docker_facts(docker: &dyn DockerApi, engines: &[String]) -> Option<DockerFacts> {
        let list = read_json(docker, "/containers/json?all=true&limit=1025&size=false")
            .await
            .ok()?;
        let list = list.as_array()?;
        let mut limit: Option<f64> = None;
        let mut others: Vec<f64> = Vec::new();
        let mut engines_seen = 0usize;
        for container in list.iter().take(MAX_CONTAINERS) {
            let Some(id) = container.get("Id").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if !id_ok(id) {
                continue;
            }
            let name = container
                .get("Names")
                .and_then(serde_json::Value::as_array)
                .and_then(|n| n.first())
                .and_then(serde_json::Value::as_str)
                .map(|n| n.trim_start_matches('/'))
                .unwrap_or_default();
            if engines.iter().any(|e| e == name) {
                let inspect = read_json(docker, &format!("/containers/{id}/json"))
                    .await
                    .ok()?;
                engines_seen += 1;
                if let Some(gb) = limit_gb(&inspect) {
                    limit = Some(limit.map_or(gb, |l| l.min(gb)));
                }
                continue;
            }
            let running =
                container.get("State").and_then(serde_json::Value::as_str) == Some("running");
            if !running {
                continue;
            }
            match read_json(docker, &format!("/containers/{id}/stats?stream=false")).await {
                Ok(stats) => others.push(anon_bytes(&stats)?),
                Err(Miss::Gone) => {}
                Err(Miss::Failed) => return None,
            }
        }
        if engines_seen < engines.len() {
            return None;
        }
        Some(DockerFacts {
            engine_limit_gb: limit.map(round2),
            other_services_gb: sum_gb(&others),
        })
    }

    /// The sampler: the facts are refreshed at once and then every minute, and published on the
    /// host answer. A failed Docker read keeps the last good Docker figures until they are
    /// `DOCKER_KEPT` old, counted from when that reading completed, and publishes none (unknown)
    /// after that or when there never was one. The GPU list is re-read each time (a card change
    /// shows up), and what makes it unknown is logged once per change.
    pub fn spawn(
        history: Arc<tokio::sync::Mutex<HostHistory>>,
        docker: Arc<dyn DockerApi>,
        engines: Vec<String>,
        drm: PathBuf,
        env: Option<String>,
    ) -> tokio::task::JoinHandle<()> {
        crate::work::spawn(async move {
            let mut last: Option<(Instant, DockerFacts)> = None;
            let mut warned: Option<String> = None;
            let mut interval = tokio::time::interval(INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let (root, list) = (drm.clone(), env.clone());
                let (gpus, warning) = crate::work::spawn_blocking(move || {
                    (
                        super::gpus(&root, list.as_deref()),
                        super::gpu_warning(&root, list.as_deref()),
                    )
                })
                .await
                .unwrap_or((None, None));
                if warning != warned {
                    if let Some(line) = &warning {
                        eprintln!("noevia-model-manager: engine facts: {line}");
                    }
                    warned = warning;
                }
                if let Some(facts) = docker_facts(docker.as_ref(), &engines).await {
                    last = Some((Instant::now(), facts));
                }
                let known = last
                    .filter(|(read_at, _)| read_at.elapsed() < DOCKER_KEPT)
                    .map(|(_, facts)| facts);
                history.lock().await.set_engine(EngineFacts {
                    gpus,
                    docker_read: known.is_some(),
                    engine_mem_limit_gb: known.and_then(|f| f.engine_limit_gb),
                    other_services_gb: known.map(|f| f.other_services_gb),
                    sampled_ago_s: None,
                });
            }
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use serde_json::json;

    const BAR2_16G: &str = "0x00000000d0000000 0x00000000d0ffffff 0x0000000000040200\n\
0x0000000000000000 0x0000000000000000 0x0000000000000000\n\
0x0000001800000000 0x0000001bffffffff 0x000000000014220c\n";

    #[test]
    fn bar2_is_the_third_line_in_mib() {
        assert_eq!(bar2_mib(BAR2_16G), Some(16384));
        assert_eq!(bar2_mib("0x0 0x0 0x0\n"), None);
        // A 2 MiB BAR2 is read as 2 (the 1 GiB floor is the caller's).
        assert_eq!(
            bar2_mib("0x0 0x1fffff 0x0\n0x0 0x0 0x0\n0x0 0x1fffff 0x0\n"),
            Some(2)
        );
        assert_eq!(bar2_mib("garbage\n\nnot hex\n"), None);
    }

    #[test]
    fn the_environment_list_is_strict() {
        assert_eq!(parse_env_mib("16303,16303"), Some(vec![16303, 16303]));
        assert_eq!(parse_env_mib(" 16303 , 8000 "), Some(vec![16303, 8000]));
        for bad in ["", "0", "-1", "16303,", "a,b", "16303;16303"] {
            assert_eq!(parse_env_mib(bad), None, "{bad:?}");
        }
    }

    fn card(root: &Path, name: &str, resource: &str) {
        let device = root.join(name).join("device");
        std::fs::create_dir_all(&device).unwrap();
        std::fs::write(device.join("resource"), resource).unwrap();
    }

    #[test]
    fn two_cards_by_bar2_and_the_environment_wins() {
        let dir = tempfile::tempdir().unwrap();
        card(dir.path(), "card0", BAR2_16G);
        card(dir.path(), "card1", BAR2_16G);
        // A connector entry and a render node are not cards; an integrated GPU's small BAR2 is not counted.
        std::fs::create_dir_all(dir.path().join("card0-DP-1")).unwrap();
        std::fs::create_dir_all(dir.path().join("renderD128")).unwrap();
        card(
            dir.path(),
            "card2",
            "0x0 0x1fffff 0x0\n0x0 0x0 0x0\n0x0 0x1fffff 0x0\n",
        );
        let by_bar = gpus(dir.path(), None).unwrap();
        assert_eq!(
            by_bar
                .iter()
                .map(|g| (g.id.as_str(), g.vram_total_mib, g.source))
                .collect::<Vec<_>>(),
            [("card0", 16384, "bar"), ("card1", 16384, "bar")]
        );
        let by_env = gpus(dir.path(), Some("16303,16303")).unwrap();
        assert_eq!(
            by_env
                .iter()
                .map(|g| (g.id.as_str(), g.vram_total_mib, g.source))
                .collect::<Vec<_>>(),
            [("card0", 16303, "env"), ("card1", 16303, "env")]
        );
        // A malformed list is unknown, never read as "no GPU" and never the cards' answer.
        assert_eq!(gpus(dir.path(), Some("x")), None);
        assert_eq!(gpus(dir.path(), Some("16303;16303")), None);
        // An empty value is unset.
        assert_eq!(gpus(dir.path(), Some(" ")).unwrap().len(), 2);
        // A typo cannot exceed the card it names (163030 -> the card's 16384), and a count that
        // differs from the cards found is worth a log line.
        let typo = gpus(dir.path(), Some("163030,16303")).unwrap();
        assert_eq!(
            typo.iter().map(|g| g.vram_total_mib).collect::<Vec<_>>(),
            [16384, 16303]
        );
        assert!(gpu_warning(dir.path(), Some("16303"))
            .unwrap()
            .contains("lists 1 cards but 2"));
        assert!(gpu_warning(dir.path(), Some("16303;16303"))
            .unwrap()
            .contains("unknown"));
        assert_eq!(gpu_warning(dir.path(), Some("16303,16303")), None);
        assert_eq!(gpu_warning(dir.path(), None), None);
    }

    #[test]
    fn cards_that_are_not_model_gpus_are_unknown_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        // An AMD or NVIDIA card, or an Intel one without resizable BAR: its VRAM is not BAR2.
        card(
            dir.path(),
            "card0",
            "0x0 0x0fffffff 0x0\n0x0 0x0 0x0\n0x0 0x1fffff 0x0\n",
        );
        assert_eq!(gpus(dir.path(), None), None);
        assert!(gpu_warning(dir.path(), None)
            .unwrap()
            .contains("INFERENCE_GPU_VRAM_MIB"));
        // The environment's list names the VRAM; it is not clamped by a BAR2 that is not VRAM.
        let g = gpus(dir.path(), Some("8192")).unwrap();
        assert_eq!(
            (g[0].id.as_str(), g[0].vram_total_mib, g[0].source),
            ("gpu0", 8192, "env")
        );
    }

    #[test]
    fn no_cards_is_empty_but_no_drm_tree_is_unknown() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(gpus(dir.path(), None), Some(Vec::new()));
        assert_eq!(gpus(&dir.path().join("missing"), None), None);
        // The list from the environment stands even without a DRM tree.
        let g = gpus(&dir.path().join("missing"), Some("8192")).unwrap();
        assert_eq!((g[0].id.as_str(), g[0].vram_total_mib), ("gpu0", 8192));
    }

    #[test]
    fn the_container_figures() {
        assert_eq!(
            limit_gb(&json!({"HostConfig": {"Memory": 42949672960u64}})),
            Some(40.0)
        );
        assert_eq!(limit_gb(&json!({"HostConfig": {"Memory": 0}})), None);
        assert_eq!(limit_gb(&json!({})), None);
        let gib = 1024.0 * 1024.0 * 1024.0;
        assert_eq!(
            anon_bytes(
                &json!({"memory_stats": {"usage": 3.0*gib, "stats": {"anon": 2.0*gib, "cache": gib}}})
            ),
            Some(2.0 * gib)
        );
        assert_eq!(
            anon_bytes(
                &json!({"memory_stats": {"usage": 3.0*gib, "stats": {"inactive_file": gib}}})
            ),
            Some(2.0 * gib)
        );
        assert_eq!(
            anon_bytes(&json!({"memory_stats": {"stats": {"rss": gib}}})),
            Some(gib)
        );
        assert_eq!(anon_bytes(&json!({"memory_stats": {}})), None);
        assert_eq!(sum_gb(&[4.7 * gib, 2.0 * gib, 3.8 * gib]), 10.5);
    }

    #[test]
    fn the_answer_is_additive() {
        let none = serde_json::to_value(EngineFacts::default()).unwrap();
        assert_eq!(none, json!({}));
        let facts = EngineFacts {
            docker_read: true,
            gpus: Some(vec![GpuFact {
                id: "card0".into(),
                pci: Some("0000:04:00.0".into()),
                vram_total_mib: 16303,
                source: "env",
            }]),
            engine_mem_limit_gb: Some(40.0),
            other_services_gb: Some(10.5),
            sampled_ago_s: None,
        };
        assert_eq!(
            serde_json::to_value(&facts).unwrap(),
            json!({
                "gpus": [{"id": "card0", "pci": "0000:04:00.0", "vram_total_mib": 16303, "source": "env"}],
                "docker_read": true,
                "engine_mem_limit_gb": 40.0,
                "other_services_gb": 10.5
            })
        );
    }
}
