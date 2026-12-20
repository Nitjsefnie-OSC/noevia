//! Engine Live: `GET /api/v1/devices`, live read-only readings of this machine's GPUs (the `xe`
//! driver), CPU and memory. Only sysfs and procfs files are read; no Docker call, no exec, no
//! extra mount or privilege. Nothing is estimated: a value that cannot be read is null.
//! Usage and power are differences between two readings of a running counter, taken `windowMs`
//! apart. Reading a suspended card would wake it, so a suspended card is not read.
use serde_json::{json, Value};
use std::{
    io::Read as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// One answer serves every caller for this long.
const CACHE: Duration = Duration::from_secs(1);
/// An older reading is not subtracted from: its average would not describe "now".
const FRESH: Duration = Duration::from_secs(5);
/// The longest one answer may take, waiting for another caller included.
const BOUND: Duration = Duration::from_secs(2);
/// GPU drivers that exist but are not read here.
const UNREAD_DRIVERS: [&str; 4] = ["i915", "amdgpu", "nvidia", "nouveau"];
/// The wait between the two readings when there is no recent one.
const GAP: Duration = Duration::from_millis(250);
const FILE_CAP: u64 = 64 * 1024;
const MAX_CARDS: usize = 16;
/// Intel's fixed PCI address for a GPU built into the processor.
const INTEGRATED_ADDRESS: &str = "0000:00:02.0";

#[derive(Clone)]
pub struct Roots {
    pub drm: PathBuf,
    pub hwmon: PathBuf,
    pub stat: PathBuf,
    pub meminfo: PathBuf,
}

impl Default for Roots {
    fn default() -> Self {
        Self {
            drm: "/sys/class/drm".into(),
            hwmon: "/sys/class/hwmon".into(),
            stat: "/proc/stat".into(),
            meminfo: "/proc/meminfo".into(),
        }
    }
}

struct Gpu {
    card: u32,
    integrated: bool,
    idle_ms: Option<u64>,
    mem_used_bytes: Option<u64>,
    mem_total_bytes: Option<u64>,
    /// Microjoules, and whether they count the chip package only rather than the whole card.
    energy: Option<(u64, bool)>,
    temp_c: Option<f64>,
    clock_mhz: Option<u64>,
}

struct Sample {
    at: Instant,
    gpus: Vec<Gpu>,
    /// A GPU is present whose driver is not read.
    unread_gpu: bool,
    /// Busy and total CPU ticks.
    cpu: Option<(u64, u64)>,
    cpu_temp_c: Option<f64>,
    /// Used and total bytes.
    ram: Option<(u64, u64)>,
}

#[derive(Default)]
struct State {
    last: Option<Sample>,
    answer: Option<(Instant, Value)>,
}

type Reader = std::sync::Arc<dyn Fn(&Roots) -> Sample + Send + Sync>;

pub struct Devices {
    roots: Roots,
    reader: Reader,
    bound: Duration,
    state: tokio::sync::Mutex<State>,
    /// One blocking read at a time: a stuck sysfs file cannot pile up threads.
    reading: std::sync::Arc<tokio::sync::Semaphore>,
}

impl Devices {
    pub fn new(roots: Roots) -> Self {
        Self::with_reader(roots, std::sync::Arc::new(read), BOUND)
    }

    fn with_reader(roots: Roots, reader: Reader, bound: Duration) -> Self {
        Self {
            roots,
            reader,
            bound,
            state: Default::default(),
            reading: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    /// `{"windowMs":…,"devices":[…]}`, with `"reason":"unsupportedDriver"` when a GPU is left
    /// out; `None` when the readings could not be taken in time.
    pub async fn get(&self) -> Option<Value> {
        tokio::time::timeout(self.bound, self.answer()).await.ok()?
    }

    async fn answer(&self) -> Option<Value> {
        let mut state = self.state.lock().await;
        if let Some((at, answer)) = &state.answer {
            if at.elapsed() < CACHE {
                return Some(answer.clone());
            }
        }
        let before = match state.last.take() {
            Some(last) if last.at.elapsed() < FRESH => last,
            _ => {
                let first = self.sample().await?;
                tokio::time::sleep(GAP).await;
                first
            }
        };
        let now = self.sample().await?;
        let answer = view(&before, &now);
        state.answer = Some((now.at, answer.clone()));
        state.last = Some(now);
        Some(answer)
    }

    async fn sample(&self) -> Option<Sample> {
        let roots = self.roots.clone();
        let reader = self.reader.clone();
        let permit = self.reading.clone().try_acquire_owned().ok()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            reader(&roots)
        })
        .await
        .ok()
    }
}

fn text(path: &Path) -> Option<String> {
    let mut out = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(FILE_CAP)
        .read_to_string(&mut out)
        .ok()?;
    Some(out.trim().to_owned())
}

fn number(path: &Path) -> Option<u64> {
    text(path)?.parse().ok()
}

/// The `<stem>_input` of the sensor labelled `label` in one hwmon directory.
fn labelled(hwmon: &Path, kind: &str, label: &str) -> Option<u64> {
    (0..32).find_map(|n| {
        (text(&hwmon.join(format!("{kind}{n}_label")))? == label)
            .then(|| number(&hwmon.join(format!("{kind}{n}_input"))))
            .flatten()
    })
}

fn driver(card: &Path) -> Option<String> {
    let link = std::fs::read_link(card.join("device/driver")).ok()?;
    Some(link.file_name()?.to_str()?.to_owned())
}

fn gpu(card: u32, dir: &Path) -> Gpu {
    let device = dir.join("device");
    let integrated = std::fs::canonicalize(&device)
        .ok()
        .and_then(|p| p.file_name().map(|n| n == INTEGRATED_ADDRESS))
        .unwrap_or(false);
    // Asked first: reading a suspended card's counters or sensors would wake it.
    if text(&device.join("power/runtime_status")).as_deref() == Some("suspended") {
        return Gpu {
            card,
            integrated,
            idle_ms: None,
            mem_used_bytes: None,
            mem_total_bytes: None,
            energy: None,
            temp_c: None,
            clock_mhz: None,
        };
    }
    let gt = device.join("tile0/gt0");
    let hwmon = std::fs::read_dir(device.join("hwmon"))
        .ok()
        .and_then(|entries| entries.flatten().map(|e| e.path()).min());
    let sensor = |kind: &str, label: &str| labelled(hwmon.as_deref()?, kind, label);
    let mem_used_bytes = number(&device.join("mem_info_vram_used"));
    let mem_total_bytes = number(&device.join("mem_info_vram_total"));
    Gpu {
        card,
        integrated,
        idle_ms: number(&gt.join("gtidle/idle_residency_ms")),
        mem_used_bytes,
        mem_total_bytes,
        energy: sensor("energy", "card")
            .map(|uj| (uj, false))
            .or_else(|| sensor("energy", "pkg").map(|uj| (uj, true))),
        temp_c: sensor("temp", "pkg").map(|m| m as f64 / 1000.0),
        clock_mhz: number(&gt.join("freq0/act_freq")),
    }
}

/// The `xe` cards, and whether another GPU driver's card was left out.
fn gpus(drm: &Path) -> (Vec<Gpu>, bool) {
    let Ok(entries) = std::fs::read_dir(drm) else {
        return (Vec::new(), false);
    };
    // `card0`, not its connectors (`card0-DP-1`) or render nodes.
    let mut cards: Vec<u32> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_prefix("card")?.parse().ok())
        .collect();
    cards.sort_unstable();
    let (mut read, mut unread) = (Vec::new(), false);
    for card in cards.into_iter().take(MAX_CARDS) {
        let dir = drm.join(format!("card{card}"));
        match driver(&dir).as_deref() {
            Some("xe") => read.push(gpu(card, &dir)),
            Some(other) => unread |= UNREAD_DRIVERS.contains(&other),
            None => {}
        }
    }
    (read, unread)
}

/// The first line of `/proc/stat`: busy is everything but idle and iowait. Guest time is already
/// inside user and nice, so only the first eight fields are added.
fn cpu_ticks(stat: &str) -> Option<(u64, u64)> {
    let mut fields = stat.lines().next()?.split_ascii_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    let ticks: Vec<u64> = fields
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let idle = ticks.get(3)?.checked_add(*ticks.get(4)?)?;
    let total = ticks.iter().try_fold(0_u64, |sum, t| sum.checked_add(*t))?;
    Some((total.checked_sub(idle)?, total))
}

fn cpu_temp(hwmon: &Path) -> Option<f64> {
    std::fs::read_dir(hwmon).ok()?.flatten().find_map(|entry| {
        let dir = entry.path();
        matches!(text(&dir.join("name"))?.as_str(), "coretemp" | "k10temp")
            .then(|| number(&dir.join("temp1_input")))
            .flatten()
            .map(|m| m as f64 / 1000.0)
    })
}

fn memory(meminfo: &str) -> Option<(u64, u64)> {
    let field = |name: &str| -> Option<u64> {
        meminfo
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?
            .split_ascii_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    let total = field("MemTotal")?;
    Some((total.checked_sub(field("MemAvailable")?)?, total))
}

fn read(roots: &Roots) -> Sample {
    let (gpus, unread_gpu) = gpus(&roots.drm);
    Sample {
        at: Instant::now(),
        gpus,
        unread_gpu,
        cpu: text(&roots.stat).and_then(|s| cpu_ticks(&s)),
        cpu_temp_c: cpu_temp(&roots.hwmon),
        ram: text(&roots.meminfo).and_then(|s| memory(&s)),
    }
}

fn one_decimal(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn view(before: &Sample, now: &Sample) -> Value {
    let seconds = now.at.saturating_duration_since(before.at).as_secs_f64();
    let mut devices: Vec<Value> = now
        .gpus
        .iter()
        .enumerate()
        .map(|(index, gpu)| {
            let last = before.gpus.iter().find(|g| g.card == gpu.card);
            let busy = last
                .and_then(|l| gpu.idle_ms?.checked_sub(l.idle_ms?))
                .filter(|_| seconds > 0.0)
                .map(|idle| {
                    one_decimal((100.0 - idle as f64 / (seconds * 10.0)).clamp(0.0, 100.0))
                });
            let power = last
                .and_then(|l| {
                    let ((uj, package), (was, was_package)) = (gpu.energy?, l.energy?);
                    (package == was_package).then(|| uj.checked_sub(was))?
                })
                .filter(|_| seconds > 0.0)
                .map(|uj| one_decimal(uj as f64 / seconds / 1e6));
            let mut device = json!({
                "id": format!("gpu{index}"),
                "kind": if gpu.integrated { "igpu" } else { "gpu" },
                "name": null,
                "utilPct": busy,
                "memUsedBytes": gpu.mem_used_bytes,
                "memTotalBytes": gpu.mem_total_bytes,
                "tempC": gpu.temp_c,
                "powerW": power,
                "clockMhz": gpu.clock_mhz,
                "inference": null,
            });
            if let Some(map) = device.as_object_mut() {
                if gpu.integrated {
                    map.insert("sharesMemoryWith".into(), "ram".into());
                }
                if power.is_some() && gpu.energy.is_some_and(|(_, package)| package) {
                    map.insert("powerScope".into(), "package".into());
                }
            }
            device
        })
        .collect();
    let cpu_busy = before
        .cpu
        .zip(now.cpu)
        .and_then(|((busy0, all0), (busy1, all1))| {
            let all = all1.checked_sub(all0).filter(|a| *a > 0)?;
            let busy = busy1.checked_sub(busy0)?;
            Some(one_decimal(
                (busy as f64 * 100.0 / all as f64).clamp(0.0, 100.0),
            ))
        });
    devices.push(json!({
        "id": "cpu", "kind": "cpu", "name": null, "utilPct": cpu_busy,
        "memUsedBytes": null, "memTotalBytes": null, "tempC": now.cpu_temp_c,
        "powerW": null, "clockMhz": null, "inference": null,
    }));
    devices.push(json!({
        "id": "ram", "kind": "ram", "name": null, "utilPct": null,
        "memUsedBytes": now.ram.map(|r| r.0), "memTotalBytes": now.ram.map(|r| r.1),
        "tempC": null, "powerW": null, "clockMhz": null, "inference": null,
    }));
    let mut answer = json!({
        "windowMs": (seconds * 1000.0).round() as u64,
        "devices": devices,
    });
    if now.unread_gpu {
        if let Some(map) = answer.as_object_mut() {
            map.insert("reason".into(), "unsupportedDriver".into());
        }
    }
    answer
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    fn put(path: PathBuf, value: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{value}\n")).unwrap();
    }

    /// A synthetic machine: cards as the kernel lays them out, each `device` a link to a PCI
    /// directory named by its address.
    struct Machine {
        dir: tempfile::TempDir,
    }
    impl Machine {
        fn new() -> Self {
            let machine = Self {
                dir: tempfile::tempdir().unwrap(),
            };
            machine.set("proc/stat", "cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 1 1 1 1");
            machine.set(
                "proc/meminfo",
                "MemTotal:       1000 kB\nMemFree: 1 kB\nMemAvailable:    400 kB",
            );
            machine.set("hwmon/hwmon0/name", "coretemp");
            machine.set("hwmon/hwmon0/temp1_input", "41000");
            fs::create_dir_all(machine.path("drm")).unwrap();
            machine
        }
        fn path(&self, rest: &str) -> PathBuf {
            self.dir.path().join(rest)
        }
        fn set(&self, rest: &str, value: &str) {
            put(self.path(rest), value);
        }
        fn card(&self, card: u32, address: &str, driver: &str) -> String {
            let pci = self.path(&format!("pci/{address}"));
            fs::create_dir_all(&pci).unwrap();
            fs::create_dir_all(self.path(&format!("drivers/{driver}"))).unwrap();
            symlink(self.path(&format!("drivers/{driver}")), pci.join("driver")).unwrap();
            fs::create_dir_all(self.path(&format!("drm/card{card}"))).unwrap();
            symlink(&pci, self.path(&format!("drm/card{card}/device"))).unwrap();
            fs::create_dir_all(self.path(&format!("drm/card{card}-DP-1"))).unwrap();
            format!("pci/{address}")
        }
        fn xe(&self, card: u32, address: &str, idle: u64, energy: u64, label: &str) -> String {
            let pci = self.card(card, address, "xe");
            self.set(
                &format!("{pci}/tile0/gt0/gtidle/idle_residency_ms"),
                &idle.to_string(),
            );
            self.set(&format!("{pci}/tile0/gt0/freq0/act_freq"), "2400");
            self.set(&format!("{pci}/hwmon/hwmon3/energy1_label"), label);
            self.set(
                &format!("{pci}/hwmon/hwmon3/energy1_input"),
                &energy.to_string(),
            );
            self.set(&format!("{pci}/hwmon/hwmon3/temp2_label"), "pkg");
            self.set(&format!("{pci}/hwmon/hwmon3/temp2_input"), "59000");
            self.set(&format!("{pci}/hwmon/hwmon3/temp3_label"), "vram");
            self.set(&format!("{pci}/hwmon/hwmon3/temp3_input"), "30000");
            pci
        }
        fn roots(&self) -> Roots {
            Roots {
                drm: self.path("drm"),
                hwmon: self.path("hwmon"),
                stat: self.path("proc/stat"),
                meminfo: self.path("proc/meminfo"),
            }
        }
    }

    #[test]
    fn usage_and_power_are_differences_between_two_readings() {
        let m = Machine::new();
        let first = m.xe(0, "0000:04:00.0", 5_000, 1_000_000, "card");
        let second = m.xe(1, "0000:00:02.0", 9_000, 7_000_000, "pkg");
        m.card(2, "0000:09:00.0", "ast");
        let before = read(&m.roots());
        m.set(
            &format!("{first}/tile0/gt0/gtidle/idle_residency_ms"),
            "5500",
        );
        m.set(&format!("{first}/hwmon/hwmon3/energy1_input"), "151000000");
        // Idle for the whole interval, and a counter that went backwards.
        m.set(
            &format!("{second}/tile0/gt0/gtidle/idle_residency_ms"),
            "11000",
        );
        m.set(&format!("{second}/hwmon/hwmon3/energy1_input"), "1");
        m.set("proc/stat", "cpu  150 0 100 950 0 0 0 0 0 0");
        let mut now = read(&m.roots());
        now.at = before.at + Duration::from_secs(2);

        let answer = view(&before, &now);
        let devices = answer["devices"].as_array().unwrap();
        let ids: Vec<&str> = devices.iter().map(|d| d["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["gpu0", "gpu1", "cpu", "ram"]);
        assert_eq!(answer["windowMs"], 2000);
        // The `ast` display card is not a GPU anyone would miss.
        assert!(answer.get("reason").is_none());
        assert_eq!(
            devices[0],
            json!({"id":"gpu0","kind":"gpu","name":null,"utilPct":75.0,"memUsedBytes":null,
                "memTotalBytes":null,"tempC":59.0,"powerW":75.0,"clockMhz":2400,"inference":null})
        );
        assert_eq!(devices[1]["kind"], "igpu");
        assert_eq!(devices[1]["sharesMemoryWith"], "ram");
        assert_eq!(devices[1]["utilPct"], 0.0);
        assert_eq!(devices[1]["powerW"], Value::Null);
        assert_eq!(devices[2]["utilPct"], 25.0);
        assert_eq!(devices[2]["tempC"], 41.0);
        assert_eq!(devices[3]["memUsedBytes"], 600 * 1024);
        assert_eq!(devices[3]["memTotalBytes"], 1000 * 1024);
    }

    #[test]
    fn package_power_says_so() {
        let m = Machine::new();
        let pci = m.xe(0, "0000:04:00.0", 0, 0, "pkg");
        let before = read(&m.roots());
        m.set(&format!("{pci}/hwmon/hwmon3/energy1_input"), "10000000");
        let mut now = read(&m.roots());
        now.at = before.at + Duration::from_secs(1);
        let gpu = view(&before, &now)["devices"][0].clone();
        assert_eq!(gpu["powerW"], 10.0);
        assert_eq!(gpu["powerScope"], "package");
    }

    #[test]
    fn what_cannot_be_read_is_null_never_zero() {
        let m = Machine::new();
        m.card(0, "0000:04:00.0", "xe");
        fs::remove_file(m.path("proc/stat")).unwrap();
        fs::remove_file(m.path("proc/meminfo")).unwrap();
        fs::remove_file(m.path("hwmon/hwmon0/name")).unwrap();
        let before = read(&m.roots());
        let mut now = read(&m.roots());
        now.at = before.at + Duration::from_secs(1);
        for device in view(&before, &now)["devices"].as_array().unwrap() {
            for field in [
                "utilPct",
                "memUsedBytes",
                "memTotalBytes",
                "tempC",
                "powerW",
                "clockMhz",
            ] {
                assert_eq!(device[field], Value::Null, "{device}");
            }
        }
    }

    #[test]
    fn a_suspended_card_is_listed_but_not_read() {
        let m = Machine::new();
        let pci = m.xe(0, "0000:04:00.0", 5, 5, "card");
        m.set(&format!("{pci}/power/runtime_status"), "suspended");
        let before = read(&m.roots());
        let mut now = read(&m.roots());
        now.at = before.at + Duration::from_secs(1);
        let gpu = view(&before, &now)["devices"][0].clone();
        for field in ["utilPct", "tempC", "powerW", "clockMhz"] {
            assert_eq!(gpu[field], Value::Null, "{field}: {gpu}");
        }
        assert!(now.gpus[0].idle_ms.is_none() && now.gpus[0].energy.is_none());
        m.set(&format!("{pci}/power/runtime_status"), "active");
        assert_eq!(read(&m.roots()).gpus[0].idle_ms, Some(5));
    }

    #[test]
    fn a_gpu_with_another_driver_is_named_as_unsupported() {
        let m = Machine::new();
        m.card(0, "0000:00:02.0", "i915");
        let before = read(&m.roots());
        let answer = view(&before, &read(&m.roots()));
        assert_eq!(answer["reason"], "unsupportedDriver");
        assert_eq!(answer["devices"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn one_answer_is_shared_for_a_second() {
        let m = Machine::new();
        let devices = Devices::new(m.roots());
        let first = devices.get().await.unwrap();
        m.set("proc/meminfo", "MemTotal: 1000 kB\nMemAvailable: 900 kB");
        assert_eq!(devices.get().await.unwrap(), first);
    }

    #[tokio::test]
    async fn the_route_is_behind_the_token_and_answers_get_only() {
        use tower::ServiceExt as _;
        let m = Machine::new();
        let mut state = crate::test_support::test_state("http://127.0.0.1:9");
        state.token = "qa-token".into();
        let app = crate::router(std::sync::Arc::new(state)).layer(axum::Extension(
            std::sync::Arc::new(Devices::new(m.roots())),
        ));
        for (method, token, status) in [
            ("GET", "", 401),
            ("GET", "qa-token", 200),
            ("POST", "qa-token", 405),
        ] {
            let request = axum::http::Request::builder()
                .method(method)
                .uri("/api/v1/devices")
                .header("x-model-loader-token", token)
                .body(axum::body::Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status().as_u16(), status, "{method} {token}");
        }
        #[cfg(feature = "native-routing")]
        assert!(matches!(
            crate::routing::classify(&axum::http::Method::GET, "/api/v1/devices", false, false),
            crate::routing::Route::Match { .. }
        ));
    }

    #[test]
    fn gpu_vram_reads_real_sysfs_counters_only_and_never_reads_suspended_cards() {
        let dir = tempfile::tempdir().unwrap();
        let drm = dir.path().join("drm");
        let xe = dir.path().join("drivers/xe");
        fs::create_dir_all(&xe).unwrap();

        // Card 0: discrete xe GPU with only PCI BAR2 (resource) — BAR2 is not VRAM capacity.
        let c0 = drm.join("card0/device");
        fs::create_dir_all(c0.join("tile0/gt0/gtidle")).unwrap();
        symlink(&xe, c0.join("driver")).unwrap();
        fs::write(
            c0.join("resource"),
            "0x000000a800000000 0x000000a800ffffff 0x000000000014220c\n0x0000000000000000 0x0000000000000000 0x0000000000000000\n0x000000a000000000 0x000000a3ffffffff 0x000000000014220c\n",
        )
        .unwrap();

        // Card 1: discrete xe GPU with explicit mem_info_vram_used + mem_info_vram_total
        let c1 = drm.join("card1/device");
        fs::create_dir_all(c1.join("tile0/gt0/gtidle")).unwrap();
        symlink(&xe, c1.join("driver")).unwrap();
        fs::write(c1.join("mem_info_vram_used"), "8589934592\n").unwrap();
        fs::write(c1.join("mem_info_vram_total"), "17179869184\n").unwrap();

        // Card 2: suspended card with readable (0o644) resource + mem_info files present —
        // must stay None while suspended, then read 8 GiB / 16 GiB once active.
        let c2 = drm.join("card2/device");
        fs::create_dir_all(c2.join("power")).unwrap();
        fs::create_dir_all(c2.join("tile0/gt0/gtidle")).unwrap();
        symlink(&xe, c2.join("driver")).unwrap();
        fs::write(c2.join("power/runtime_status"), "suspended\n").unwrap();
        fs::write(c2.join("resource"), "0x0 0x0 0x0\n").unwrap();
        fs::write(c2.join("mem_info_vram_used"), "8589934592\n").unwrap();
        fs::write(c2.join("mem_info_vram_total"), "17179869184\n").unwrap();

        let (found, unread) = gpus(&drm);
        assert!(!unread);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].mem_used_bytes, None);
        assert_eq!(found[0].mem_total_bytes, None);
        assert_eq!(found[1].mem_used_bytes, Some(8 * 1024 * 1024 * 1024));
        assert_eq!(found[1].mem_total_bytes, Some(16 * 1024 * 1024 * 1024));
        assert_eq!(found[2].mem_used_bytes, None);
        assert_eq!(found[2].mem_total_bytes, None);

        // Flip card 2 to active: the same readable files now yield 8 GiB / 16 GiB.
        fs::write(c2.join("power/runtime_status"), "active\n").unwrap();
        let (found_active, unread_active) = gpus(&drm);
        assert!(!unread_active);
        assert_eq!(found_active.len(), 3);
        assert_eq!(found_active[2].mem_used_bytes, Some(8 * 1024 * 1024 * 1024));
        assert_eq!(
            found_active[2].mem_total_bytes,
            Some(16 * 1024 * 1024 * 1024)
        );
    }

    #[tokio::test]
    async fn a_wedged_read_times_out_within_bound_without_piling_up_threads_and_recovers() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Condvar, Mutex,
        };

        let m = Machine::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let started_tx = Arc::new(Mutex::new(Some(started_tx)));
        let release = Arc::new((Mutex::new(false), Condvar::new()));

        let reader_calls = calls.clone();
        let reader_started = started_tx.clone();
        let reader_release = release.clone();
        let reader: Reader = Arc::new(move |_roots| {
            let n = reader_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                if let Some(tx) = reader_started.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let (lock, cvar) = &*reader_release;
                let mut done = lock.lock().unwrap();
                while !*done {
                    done = cvar.wait(done).unwrap();
                }
            }
            Sample {
                at: Instant::now(),
                gpus: Vec::new(),
                unread_gpu: false,
                cpu: Some((10, 100)),
                cpu_temp_c: None,
                ram: Some((500 * 1024, 1000 * 1024)),
            }
        });

        let devices = Arc::new(Devices::with_reader(m.roots(), reader, BOUND));

        // First call enters the blocking reader and wedges.
        let started = Instant::now();
        let d1 = devices.clone();
        let call1 = tokio::spawn(async move { d1.get().await });
        started_rx.await.unwrap();

        // A concurrent call while the first read is wedged must not spawn a second read.
        let d2 = devices.clone();
        let call2 = tokio::spawn(async move { d2.get().await });

        let (r1, r2) = tokio::join!(call1, call2);
        let elapsed = started.elapsed();
        assert!(r1.unwrap().is_none(), "wedged call must return None");
        assert!(r2.unwrap().is_none(), "concurrent call must return None");
        assert!(
            elapsed < BOUND + Duration::from_secs(1),
            "timed out calls took too long: {elapsed:?}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "concurrent call must not start another blocking read"
        );

        // A subsequent call while the first read is still wedged fails immediately
        // without spawning another blocking read.
        let subsequent_start = Instant::now();
        assert!(devices.get().await.is_none());
        assert!(
            subsequent_start.elapsed() < Duration::from_millis(500),
            "subsequent call while wedged should fail fast, took {:?}",
            subsequent_start.elapsed()
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "subsequent call while wedged must not start another blocking read"
        );

        // Release the wedged reader and wait for it to return its permit.
        {
            let (lock, cvar) = &*release;
            let mut done = lock.lock().unwrap();
            *done = true;
            cvar.notify_all();
        }
        let permit = tokio::time::timeout(Duration::from_secs(2), devices.reading.acquire())
            .await
            .unwrap()
            .unwrap();
        drop(permit);

        // Later call succeeds normally once the wedged read has released.
        let recovered = devices.get().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        let ids: Vec<&str> = recovered["devices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["cpu", "ram"]);
    }
}
