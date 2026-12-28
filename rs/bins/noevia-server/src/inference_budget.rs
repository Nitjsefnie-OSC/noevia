//! The inference memory budget read by the front itself (council p24-4, Platform: a front without Node).
//!
//! Today every reader of the figure core enforces asks core for it (`POST /internal/models/facts
//! {want:'budget'}`, rust-model-facts.cjs answering `inferenceBudget.get()`): the memory watchdog and the
//! admission fence of this front's own loads ([`crate::model_maint::budget_watch::NodeBridge::budget`]),
//! `GET /api/models/inference-budget` and the sizing reads ([`crate::model_state_routes`]). Since track R11 the
//! front saves the row and core reads it on every use, so the same figure can be read here:
//! [`model_writes::budget`] is core's `get()` (the row by storage class, `lastKnown`, the one log line, the
//! host clamp), and [`Reader`] runs it over `cowork.db`'s `settings` row, `INFERENCE_MEMORY_BUDGET_GIB` and
//! `/proc/meminfo`, with one memory per process as core has one `createInferenceBudget`.
//!
//! Switch [`SWITCH`] (`NOEVIA_RUST_INFERENCE_BUDGET`), parsed strictly at startup:
//! - unset, empty, or `0`: off (default), core's answer only. Nothing here runs.
//! - `1`: native mode — this front answers `GET /api/models/inference-budget`, sizing reads, the memory
//!   watchdog, the load admission fence, and Node-free `PUT /api/models/{inference-budget,idle-unload,preset}`
//!   directly without calling Node bridges (`/internal/models/facts`, `/internal/auto-roles/invalidate`).
//! - any other value: refuses startup without echoing the value.
//!
//! `Mode::Shadow` remains available to unit tests comparing core and native figures side by side.
//!
//! Named differences from core's process:
//! - A row whose JSON `JSON.parse` reads but this port cannot hold (a number outside the `f64` range, very
//!   deep nesting, U+10F800..U+10FFFF) gives no figure (the caller's "unavailable"), where core would read
//!   it; the memory is left as it was.
//! - A database the read-only store refuses to open (missing, not yet migrated, a newer schema) counts as
//!   a read that threw: the last known figure, else the deployment's, as core does for a failing read.
//!   With Auto on, a known Auto figure goes before both, unless the last known one is an administrator's.
//! - Core reads its row once at its start (`savedGib(' at startup')`); here the first read happens when the
//!   switch first asks for a figure.

use js_json::JValue;
use model_writes::budget::{self, Figure, Memory, Saved, Stored};
use model_writes::budget_auto::{self, AutoFigure, Choice, EngineHost, HostGpu, Switch};
use server_store::{Store, StoreError};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The switch: `1` enables native inference-budget reads and Node-free model writes; unset, empty
/// or `0` leaves them on the default Core-backed path; any other value refuses startup.
pub const SWITCH: &str = "NOEVIA_RUST_INFERENCE_BUDGET";
/// Startup line printed once when `NOEVIA_RUST_INFERENCE_BUDGET=1` (no secrets).
pub const STARTUP_LOG: &str =
    "noevia-server: Rust owns inference-budget reads and Node-free model writes (NOEVIA_RUST_INFERENCE_BUDGET=1)";
const PROC_MEMINFO: &str = "/proc/meminfo";

/// Where the figure comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Core's answer (default when switch is unset/empty/0).
    Core,
    /// Core's answer, the native figure compared beside it (test/diagnostic mode).
    Shadow,
    /// This front's figure (`NOEVIA_RUST_INFERENCE_BUDGET=1`).
    Native,
}

/// Strict opt-in parser for [`SWITCH`]: unset, empty or `0` is off (`Mode::Core`); `1` is on
/// (`Mode::Native`); any other value refuses startup without echoing the value.
pub fn parse_switch(raw: Option<&str>) -> Result<Mode, String> {
    match raw {
        None | Some("") | Some("0") => Ok(Mode::Core),
        Some("1") => Ok(Mode::Native),
        Some(_) => Err(format!("{SWITCH} must be unset, 0 or 1")),
    }
}

/// True when `source` is enabled in [`Mode::Native`].
pub fn is_native(source: Option<&(Mode, Arc<Reader>)>) -> bool {
    matches!(source, Some((Mode::Native, _)))
}

/// The settings row's source.
pub trait Rows: Send + Sync {
    /// `store.get('inference:memory-budget')` by storage class ([`Stored::Failed`] when it throws).
    fn read(&self) -> Stored;
}

/// The row in one read transaction: `SELECT value FROM settings WHERE key=?` (features.cjs settingsStore).
pub fn read_row(store: &Store) -> Stored {
    type Cols = (String, Option<Vec<u8>>, Option<i64>, Option<f64>);
    let row: Result<Option<Cols>, StoreError> = store.read(|r| {
        r.row(
            "SELECT typeof(value), \
             CASE WHEN typeof(value) IN ('text','blob') THEN CAST(value AS BLOB) END, \
             CASE WHEN typeof(value)='integer' THEN value END, \
             CASE WHEN typeof(value)='real' THEN value END \
             FROM settings WHERE key=?1",
            [budget::KEY],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
    });
    match row {
        Err(_) => Stored::Failed,
        Ok(None) => Stored::Missing,
        Ok(Some((class, bytes, integer, real))) => match class.as_str() {
            "null" => Stored::Null,
            "integer" => integer.map_or(Stored::Failed, Stored::Integer),
            "real" => real.map_or(Stored::Failed, Stored::Real),
            "text" => Stored::Text(bytes.unwrap_or_default()),
            "blob" => Stored::Blob(bytes.unwrap_or_default()),
            _ => Stored::Failed,
        },
    }
}

/// `UI_DATA_DIR/cowork.db`, opened read-only on first use and again after a failed open.
pub struct DbRows {
    data_dir: Option<PathBuf>,
    store: Mutex<Option<Arc<Store>>>,
}

impl DbRows {
    pub fn new(data_dir: Option<PathBuf>) -> DbRows {
        DbRows {
            data_dir,
            store: Mutex::new(None),
        }
    }

    fn store(&self) -> Option<Arc<Store>> {
        let mut slot = self.store.lock().ok()?;
        if let Some(s) = slot.as_ref() {
            return Some(Arc::clone(s));
        }
        let store = Arc::new(Store::open(self.data_dir.as_deref()?).ok()?);
        *slot = Some(Arc::clone(&store));
        Some(store)
    }
}

impl Rows for DbRows {
    fn read(&self) -> Stored {
        match self.store() {
            Some(store) => read_row(&store),
            None => Stored::Failed,
        }
    }
}

type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// One process's `createInferenceBudget` (read side).
pub struct Reader {
    rows: Box<dyn Rows>,
    default_gib: f64,
    meminfo: PathBuf,
    memory: Mutex<Memory>,
    started: OnceLock<()>,
    log: Log,
    /// The field names the last shadow comparison found different (`None`: none made yet).
    shadow: Mutex<Option<Vec<String>>>,
    /// `NOEVIA_RUST_BUDGET_AUTO`: off (default), shadow or on.
    auto_switch: Switch,
    /// `INFERENCE_SYSTEM_RESERVE_GIB`.
    reserve_gib: f64,
    /// `INFERENCE_GPU_RESERVE_GIB` (per GPU).
    gpu_reserve_gib: f64,
    /// The engine machine's facts (the model manager); `None`: Auto cannot be computed.
    host: Option<Box<dyn HostFacts>>,
    auto: Mutex<AutoState>,
    /// One read of the machine at a time: callers that arrive during it wait for it and share its
    /// result instead of each sending their own (no fan-out of 2 s stalls when the loader hangs).
    auto_flight: tokio::sync::Mutex<()>,
    /// `INFERENCE_RAM_FLOOR_GIB`: what a load must leave free on the engine machine.
    ram_floor_gib: f64,
    /// The last read of the machine for the load check, and when.
    machine: Mutex<MachineRead>,
    /// `INFERENCE_RAM_CHECK`.
    ram_check: RamCheck,
    /// `INFERENCE_MAX_RESIDENT`: how many models the engine keeps (1: it unloads the one it holds).
    max_resident: u32,
    /// All the GPUs' VRAM as last read (GiB): a model that fits it needs no read of the machine.
    known_vram: Mutex<Option<f64>>,
    /// The same single flight for the load check's reads.
    machine_flight: tokio::sync::Mutex<()>,
    /// Writes the Automatic row's number (set once the store's writer exists).
    row_sink: OnceLock<RowSink>,
    /// When the sink was last tried (a failing write is retried at most every 30 s).
    row_tried: Mutex<Option<Instant>>,
}

/// Rewrites the Automatic row from `(row text read, new figure)`: writes `{"mode":"auto","budgetGib":n}`
/// (no audit record) only if the row is STILL exactly the text that was read (a compare-and-set, so
/// an administrator's save in between is never overwritten); `false`: it did not write.
pub type RowSink = Arc<dyn Fn(&str, f64) -> bool + Send + Sync>;

/// `INFERENCE_RAM_CHECK`: what the real-free-RAM check of a load does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RamCheck {
    /// No read of the machine, no check.
    Off,
    /// The check runs and logs what it would refuse, and refuses nothing (default).
    Shadow,
    /// The check refuses.
    On,
}

/// `INFERENCE_MAX_RESIDENT`: unset or empty is 1; otherwise a whole number of at least 1 (anything
/// else refuses startup, the value is not echoed: reading a multi-model engine as 1 would credit
/// evictions it never makes).
pub fn parse_max_resident(raw: Option<&str>) -> Result<u32, String> {
    match raw.map(str::trim) {
        None | Some("") => Ok(1),
        Some(v) => v.parse::<u32>().ok().filter(|n| *n >= 1).ok_or_else(|| {
            "INFERENCE_MAX_RESIDENT must be unset or a whole number of at least 1".to_owned()
        }),
    }
}

/// `INFERENCE_RAM_CHECK`: unset or empty is `shadow`; `off`, `shadow` and `on` are strict; anything
/// else refuses startup (the value is not echoed).
pub fn parse_ram_check(raw: Option<&str>) -> Result<RamCheck, String> {
    match raw {
        None | Some("") | Some("shadow") => Ok(RamCheck::Shadow),
        Some("off") => Ok(RamCheck::Off),
        Some("on") => Ok(RamCheck::On),
        Some(_) => Err("INFERENCE_RAM_CHECK must be unset, off, shadow or on".to_owned()),
    }
}

/// The engine machine's facts: the model manager's `GET /api/v1/host`.
pub trait HostFacts: Send + Sync {
    /// `None`: not reachable, refused or not understood.
    fn read(&self) -> Pin<Box<dyn Future<Output = Option<EngineHost>> + Send + '_>>;
}

/// The last read of the machine for the load check: when, and what it said (`None`: unreadable).
type MachineRead = Option<(Instant, Option<EngineHost>)>;

/// The Auto figure's memory between reads.
#[derive(Default)]
struct AutoState {
    /// The last good figure (never replaced by an unreadable host).
    last: Option<AutoFigure>,
    /// When the host was last asked and whether it answered.
    asked: Option<(Instant, bool)>,
    /// The last log line (a line is logged once per change).
    logged: Option<String>,
}

/// A free-memory sample older than this (by the manager's own clock) is not used.
const MAX_SAMPLE_AGE_S: f64 = 10.0;
/// A re-measured Auto figure replaces the published one only when it moved by at least this much
/// (GiB): the figure is a budget change that clears the memory watchdog's fences, so jitter of a
/// tenth of a GiB must not count as one (the plan's 0.5 GiB hysteresis).
const AUTO_STEP_GIB: f64 = 0.5;
/// A good Auto reading is kept this long before the host is asked again.
const AUTO_FRESH: Duration = Duration::from_secs(60);
/// After a failed reading, the next attempt waits this long.
const AUTO_RETRY: Duration = Duration::from_secs(10);
/// A write of the Automatic row is tried at most this often.
const ROW_RETRY: Duration = Duration::from_secs(30);
/// A reading of the machine's free memory for a load is used for this long.
const MACHINE_FRESH: Duration = Duration::from_secs(5);
/// A failed reading is remembered this long (a hanging model manager must not stall every chat
/// turn by 2 s; a refusal re-reads anyway).
const MACHINE_FAIL_FRESH: Duration = Duration::from_secs(30);
/// One ask of the model manager.
const AUTO_DEADLINE: Duration = Duration::from_secs(2);

impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reader")
            .field("default_gib", &self.default_gib)
            .finish_non_exhaustive()
    }
}

impl Reader {
    pub fn new(rows: Box<dyn Rows>, get: &impl Fn(&str) -> Option<String>) -> Reader {
        Reader {
            rows,
            default_gib: budget::default_gib(get("INFERENCE_MEMORY_BUDGET_GIB").as_deref()),
            meminfo: PathBuf::from(PROC_MEMINFO),
            memory: Mutex::new(Memory::default()),
            started: OnceLock::new(),
            // console.warn.
            log: Arc::new(|line: &str| eprintln!("{line}")),
            shadow: Mutex::new(None),
            auto_switch: Switch::Off,
            reserve_gib: budget_auto::DEFAULT_RESERVE_GIB,
            gpu_reserve_gib: budget_auto::DEFAULT_GPU_RESERVE_GIB,
            host: None,
            auto: Mutex::new(AutoState::default()),
            auto_flight: tokio::sync::Mutex::new(()),
            ram_floor_gib: budget_auto::DEFAULT_RAM_FLOOR_GIB,
            machine: Mutex::new(None),
            ram_check: RamCheck::Shadow,
            max_resident: 1,
            known_vram: Mutex::new(None),
            machine_flight: tokio::sync::Mutex::new(()),
            row_sink: OnceLock::new(),
            row_tried: Mutex::new(None),
        }
    }

    /// Hands the reader the writer of the Automatic row (once). With Auto on, an Automatic row's
    /// number then follows Auto when it moves by 0.5 GiB or more, so a reader that does not know
    /// Auto (core's load guard and calibration) sees a current figure and not the one saved by the
    /// administrator's click.
    pub fn set_row_sink(&self, sink: RowSink) {
        let _ = self.row_sink.set(sink);
    }

    /// The row follows Auto: only an Automatic row (an admin number is the admin's), only when
    /// enforcing, only on a move of a full step, and a failed write waits 30 s.
    fn sync_row(
        &self,
        row_gib: Option<f64>,
        row_auto: bool,
        row_text: Option<&str>,
        auto: Option<&AutoFigure>,
    ) {
        let (Some(sink), true, Some(auto), Some(row_gib), Some(row_text)) =
            (self.row_sink.get(), row_auto, auto, row_gib, row_text)
        else {
            return;
        };
        if self.auto_switch != Switch::On || (auto.gib - row_gib).abs() < AUTO_STEP_GIB {
            return;
        }
        if let Ok(mut tried) = self.row_tried.lock() {
            if tried.is_some_and(|at| at.elapsed() < ROW_RETRY) {
                return;
            }
            *tried = Some(Instant::now());
        }
        if !sink(row_text, auto.gib) {
            (self.log)("[inference-budget] did not refresh the Automatic row");
        }
    }

    /// `INFERENCE_RAM_CHECK`.
    pub fn with_ram_check(mut self, check: RamCheck) -> Reader {
        self.ram_check = check;
        self
    }

    /// `INFERENCE_MAX_RESIDENT` (at least 1).
    pub fn with_max_resident(mut self, n: u32) -> Reader {
        self.max_resident = n.max(1);
        self
    }

    /// What `INFERENCE_RAM_CHECK` says.
    pub fn ram_check(&self) -> RamCheck {
        self.ram_check
    }

    /// All the GPUs' VRAM as last read from the engine machine (`None`: never read).
    pub fn known_vram_gib(&self) -> Option<f64> {
        *self.known_vram.lock().ok()?
    }

    /// `INFERENCE_RAM_FLOOR_GIB`.
    pub fn with_ram_floor(mut self, floor_gib: f64) -> Reader {
        self.ram_floor_gib = floor_gib;
        self
    }

    /// The engine machine's real free memory for a load decision (the always-on check, whatever the
    /// Auto switch says): the model manager's answer, at most 5 s old and bounded by 2 s, a failed
    /// read kept for the same 5 s. `None` when the machine cannot be read or does not report its
    /// free memory or its GPUs (then the check does not apply).
    pub async fn machine_ram(&self) -> Option<crate::model_maint::load_refusal::MachineRam> {
        let host = self.host.as_ref()?;
        let facts = match self.machine_cached() {
            Some(facts) => facts,
            None => {
                // Single flight: callers that arrive during the read share its result.
                let _flight = self.machine_flight.lock().await;
                match self.machine_cached() {
                    Some(facts) => facts,
                    None => {
                        let facts = tokio::time::timeout(AUTO_DEADLINE, host.read())
                            .await
                            .ok()
                            .flatten();
                        if let Ok(mut slot) = self.machine.lock() {
                            *slot = Some((Instant::now(), facts.clone()));
                        }
                        facts
                    }
                }
            }
        }?;
        let vram_gib: f64 = facts.gpus.as_ref()?.iter().map(|g| g.vram_gib).sum();
        if let Ok(mut known) = self.known_vram.lock() {
            *known = Some(vram_gib);
        }
        Some(crate::model_maint::load_refusal::MachineRam {
            available_gib: facts.ram_available_gib?,
            floor_gib: self.ram_floor_gib,
            vram_gib,
            evicts_resident: self.max_resident <= 1,
            enforce: self.ram_check == RamCheck::On,
        })
    }

    /// [`Reader::machine_ram`] from a read made now (what a refusal rests on: an unload may have
    /// freed memory since the cached reading).
    pub async fn machine_ram_fresh(&self) -> Option<crate::model_maint::load_refusal::MachineRam> {
        if let Ok(mut slot) = self.machine.lock() {
            *slot = None;
        }
        self.machine_ram().await
    }

    /// The engine machine's accelerators (`id`, VRAM in GiB) from the last fresh host read, never
    /// a probe: `None` when unread, stale, unreadable or not reported (9-slot status, slot_routes.rs).
    pub fn cached_gpus(&self) -> Option<Vec<(String, f64)>> {
        let host = self.machine_cached()??;
        Some(host.gpus?.into_iter().map(|g| (g.id, g.vram_gib)).collect())
    }

    /// The last read of the machine when it is at most [`MACHINE_FRESH`] old (`Some(None)`: it
    /// could not be read then).
    fn machine_cached(&self) -> Option<Option<EngineHost>> {
        self.machine
            .lock()
            .ok()?
            .as_ref()
            .filter(|(at, facts)| {
                at.elapsed()
                    < if facts.is_some() {
                        MACHINE_FRESH
                    } else {
                        MACHINE_FAIL_FRESH
                    }
            })
            .map(|(_, facts)| facts.clone())
    }

    /// Turns on Auto (`shadow` or on) with its reserve and the engine machine's facts.
    pub fn with_auto(
        mut self,
        switch: Switch,
        reserve_gib: f64,
        host: Option<Box<dyn HostFacts>>,
    ) -> Reader {
        self.auto_switch = switch;
        self.reserve_gib = reserve_gib;
        self.host = host;
        self
    }

    /// `INFERENCE_GPU_RESERVE_GIB` (per GPU).
    pub fn with_gpu_reserve(mut self, gib: f64) -> Reader {
        self.gpu_reserve_gib = gib;
        self
    }

    /// The Auto switch.
    pub fn auto_switch(&self) -> Switch {
        self.auto_switch
    }

    /// The last good Auto figure (`None` while off or not yet read).
    pub fn auto_figure(&self) -> Option<AutoFigure> {
        if self.auto_switch == Switch::Off {
            return None;
        }
        self.auto.lock().ok()?.last.clone()
    }

    /// Asks the engine machine again when the last answer is older than 60 s (10 s after a failure),
    /// bounded by 2 s. An unreadable host keeps the last good figure. A no-op while off.
    pub async fn refresh_auto(&self) {
        let Some(host) = self
            .host
            .as_ref()
            .filter(|_| self.auto_switch != Switch::Off)
        else {
            return;
        };
        if !self.auto_due() {
            return;
        }
        // Single flight: whoever gets here second waits for the first read, then finds it fresh.
        let _flight = self.auto_flight.lock().await;
        if !self.auto_due() {
            return;
        }
        let facts = tokio::time::timeout(AUTO_DEADLINE, host.read())
            .await
            .ok()
            .flatten();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_millis() as f64);
        let figure = facts.and_then(|h| {
            budget_auto::auto(&h, self.reserve_gib, self.gpu_reserve_gib, "local", now_ms)
        });
        if let Ok(mut state) = self.auto.lock() {
            state.asked = Some((Instant::now(), figure.is_some()));
            if let Some(f) = figure {
                match state.last.as_mut() {
                    // Jitter: the published figure stands (only its measuring time moves).
                    Some(old) if (f.gib - old.gib).abs() < AUTO_STEP_GIB => {
                        old.measured_at_ms = f.measured_at_ms;
                    }
                    _ => state.last = Some(f),
                }
            }
        }
    }

    /// The last answer is missing or old (60 s, 10 s after a failure).
    fn auto_due(&self) -> bool {
        match self.auto.lock() {
            Ok(state) => match state.asked {
                None => true,
                Some((at, true)) => at.elapsed() >= AUTO_FRESH,
                Some((at, false)) => at.elapsed() >= AUTO_RETRY,
            },
            Err(_) => false,
        }
    }

    /// The `/proc/meminfo` text's file (a test's).
    pub fn with_meminfo(mut self, path: &Path) -> Reader {
        self.meminfo = path.to_owned();
        self
    }

    /// Where the log lines go (stderr by default).
    pub fn with_log(mut self, log: Log) -> Reader {
        self.log = log;
        self
    }

    /// The saved figure and whether it is an Automatic row's (both of the last readable row when this
    /// one cannot be read), then what a rewrite is conditional on: whether the row read now says
    /// Automatic, and its text.
    fn saved(&self, when: &str) -> Option<(Option<f64>, bool, bool, Option<String>)> {
        let stored = self.rows.read();
        let row_auto = budget_auto::stored_is_auto(&stored);
        let text = match &stored {
            Stored::Text(bytes) => String::from_utf8(bytes.clone()).ok(),
            _ => None,
        };
        let (saved, saved_auto) = {
            let mut memory = self.memory.lock().ok()?;
            (memory.saved_gib(&stored, when), memory.last_known_auto)
        };
        match saved {
            Saved::Figure(figure, line) => {
                if let Some(line) = line {
                    (self.log)(&line);
                }
                Some((figure, saved_auto, row_auto, text))
            }
            Saved::Unsupported => None,
        }
    }

    /// `savedGib(' at startup')`, once (the first [`Reader::get`] makes it if nobody did).
    pub fn start(&self) {
        self.started.get_or_init(|| {
            let _ = self.saved(" at startup");
        });
    }

    /// `get()`, blocking (one SQLite read, one small file read). `None`: a row this port cannot hold.
    /// With Auto on, the figure Auto enforces (an administrator's number still wins).
    pub fn get(&self) -> Option<Figure> {
        self.compute().map(|(figure, _)| figure)
    }

    /// `get()`'s answer object: today's seven fields, and with Auto `shadow` or on also `mode`,
    /// `auto` and `aboveMachine`.
    pub fn get_json(&self) -> Option<JValue> {
        let (figure, extra) = self.compute()?;
        let body = figure.to_json();
        Some(match extra {
            Some((choice, auto)) => budget_auto::extend(body, &choice, auto.as_ref()),
            None => body,
        })
    }

    #[allow(clippy::type_complexity)]
    fn compute(&self) -> Option<(Figure, Option<(Choice, Option<AutoFigure>)>)> {
        self.start();
        // `range()` first, then `savedGib()`, as core's `get()`.
        let text = std::fs::read(&self.meminfo).map(|b| String::from_utf8_lossy(&b).into_owned());
        let r = budget::range(budget::host_ram_gib(text.as_deref().map_err(|_| ())));
        let (saved, saved_auto, row_auto, row_text) = self.saved("")?;
        if self.auto_switch == Switch::Off {
            return Some((budget::figure(saved, self.default_gib, r), None));
        }
        let auto = self.auto_figure();
        let choice = budget_auto::choose(
            self.auto_switch,
            saved,
            saved_auto,
            auto.as_ref(),
            self.default_gib,
        );
        self.log_auto(&choice, auto.as_ref());
        self.sync_row(saved, row_auto, row_text.as_deref(), auto.as_ref());
        // The figure is held to the range as ever; `source` is `admin` only for a saved number.
        let mut figure = budget::figure(Some(choice.gib), self.default_gib, r);
        figure.admin = choice.mode == budget_auto::MODE_ADMIN;
        Some((figure, Some((choice, auto))))
    }

    /// The numbers-only line, once per change.
    fn log_auto(&self, choice: &Choice, auto: Option<&AutoFigure>) {
        let line = budget_auto::log_line(self.auto_switch, auto, choice);
        if let Ok(mut state) = self.auto.lock() {
            if state.logged.as_deref() != Some(line.as_str()) {
                (self.log)(&line);
                state.logged = Some(line);
            }
        }
    }

    /// [`Reader::get`] off the async workers (Auto asked again first when its reading is old).
    pub async fn get_async(self: &Arc<Self>) -> Option<Figure> {
        self.refresh_auto().await;
        let me = Arc::clone(self);
        tokio::task::spawn_blocking(move || me.get()).await.ok()?
    }

    /// [`Reader::get_json`] off the async workers.
    pub async fn get_json_async(self: &Arc<Self>) -> Option<JValue> {
        self.refresh_auto().await;
        let me = Arc::clone(self);
        tokio::task::spawn_blocking(move || me.get_json())
            .await
            .ok()?
    }

    /// `inferenceBudget.budgetGib()`.
    pub async fn budget_gib(self: &Arc<Self>) -> Option<f64> {
        Some(self.get_async().await?.budget_gib)
    }

    /// Shadow: compares core's figure object with the native one and logs the names of the fields that
    /// differ, only when that list changes (and once when they agree again). Returns the list.
    pub fn compare(&self, core: Option<&JValue>, native: Option<&Figure>) -> Vec<String> {
        let names = differing_fields(core, native.map(Figure::to_json).as_ref());
        if let Ok(mut last) = self.shadow.lock() {
            if last.as_ref() != Some(&names) {
                if !names.is_empty() {
                    (self.log)(&format!(
                        "[inference-budget] native budget differs from core's in {}",
                        names.join(",")
                    ));
                } else if last.is_some() {
                    (self.log)("[inference-budget] native budget agrees with core's");
                }
                *last = Some(names.clone());
            }
        }
        names
    }

    /// [`Reader::compare`] in the background against core's answer (`None`: core gave none).
    pub fn shadow(self: &Arc<Self>, core: Option<JValue>) {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let native = me.get_async().await;
            me.compare(core.as_ref(), native.as_ref());
        });
    }
}

/// The names of the fields of core's `get()` object that the native one does not equal (in core's key
/// order). Core gave nothing: `["core"]`; the port has no figure: `["native"]`.
pub fn differing_fields(core: Option<&JValue>, native: Option<&JValue>) -> Vec<String> {
    const FIELDS: [&str; 7] = [
        "budgetGib",
        "source",
        "defaultGib",
        "minGib",
        "maxGib",
        "hostRamGib",
        "limited",
    ];
    let (core, native) = match (core, native) {
        (None, None) => return Vec::new(),
        (None, Some(_)) => return vec!["core".into()],
        (Some(_), None) => return vec!["native".into()],
        (Some(c), Some(n)) => (c, n),
    };
    let show = js_json::wtf16::stringify;
    FIELDS
        .iter()
        .filter(|k| show(core.get(k)) != show(native.get(k)))
        .map(|k| (*k).to_owned())
        .collect()
}

/// The engine machine's facts from the model manager: `GET /api/v1/host` (`current.mem_total_gb`,
/// `current.mem_available_gb`, and the additive `gpus`, `engine_mem_limit_gb`, `other_services_gb`).
/// Anything not a number is unknown (`None`), never zero.
pub fn host_from_json(v: &serde_json::Value) -> Option<EngineHost> {
    let obj = v.as_object()?;
    let num = |x: Option<&serde_json::Value>| {
        x.and_then(serde_json::Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
    };
    let current = obj.get("current");
    let gpus = obj
        .get("gpus")
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .enumerate()
                .filter_map(|(i, g)| {
                    let mib = num(g.get("vram_total_mib"))?;
                    Some(HostGpu {
                        id: g
                            .get("id")
                            .and_then(serde_json::Value::as_str)
                            .map_or_else(|| i.to_string(), str::to_owned),
                        vram_gib: mib / 1024.0,
                        source: g
                            .get("source")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("bar")
                            .to_owned(),
                    })
                })
                .collect::<Vec<_>>()
        });
    Some(EngineHost {
        gpus,
        ram_total_gib: num(current.and_then(|c| c.get("mem_total_gb"))).filter(|n| *n > 0.0),
        // A sample the manager says is old (its sampler stalled) is unknown, not free memory.
        ram_available_gib: num(current.and_then(|c| c.get("mem_available_gb")))
            .filter(|_| num(obj.get("sampled_ago_s")).is_none_or(|age| age <= MAX_SAMPLE_AGE_S)),
        // Absent or false: the manager could not read Docker, so an absent limit is unknown, not "no limit".
        docker_read: obj.get("docker_read").and_then(serde_json::Value::as_bool) == Some(true),
        engine_limit_gib: num(obj.get("engine_mem_limit_gb")).filter(|n| *n > 0.0),
        other_services_gib: num(obj.get("other_services_gb")),
    })
}

/// Production [`HostFacts`]: the model manager at `MODEL_LOADER_URL`, with its token.
pub struct LoaderHost {
    router: crate::model_maint::router::Router,
    token: Option<reqwest::header::HeaderValue>,
}

impl HostFacts for LoaderHost {
    fn read(&self) -> Pin<Box<dyn Future<Output = Option<EngineHost>> + Send + '_>> {
        Box::pin(async move {
            let extra: Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)> = self
                .token
                .iter()
                .map(|t| {
                    (
                        reqwest::header::HeaderName::from_static("x-model-loader-token"),
                        t.clone(),
                    )
                })
                .collect();
            let reply = self
                .router
                .request_with(
                    reqwest::Method::GET,
                    "/api/v1/host",
                    None,
                    None,
                    &extra,
                    AUTO_DEADLINE,
                )
                .await
                .ok()?;
            if !reply.ok {
                return None;
            }
            host_from_json(reply.body.as_ref()?)
        })
    }
}

/// The model manager as the engine machine's source, when `MODEL_LOADER_URL` is set.
fn loader_host(
    get: &impl Fn(&str) -> Option<String>,
) -> Result<Option<Box<dyn HostFacts>>, String> {
    let Some(url) = get("MODEL_LOADER_URL").filter(|u| !u.is_empty()) else {
        return Ok(None);
    };
    let token = get("MODEL_LOADER_TOKEN")
        .filter(|t| !t.is_empty())
        .and_then(|t| reqwest::header::HeaderValue::from_str(&t).ok())
        .map(|mut t| {
            t.set_sensitive(true);
            t
        });
    Ok(Some(Box::new(LoaderHost {
        router: crate::model_maint::router::Router::new(url.trim_end_matches('/'), None)?,
        token,
    })))
}

/// Builds the per-server figure source from `get` (one [`Reader`] per `Config`/`Maint`, with its
/// own `lastKnown` memory and `UI_DATA_DIR`). Returns `Ok(None)` when [`SWITCH`] is off, `Ok(Some)`
/// when `1`, and `Err` on any other value. `NOEVIA_RUST_BUDGET_AUTO` (off, shadow, 1) is parsed
/// strictly too and takes effect only with [`SWITCH`] on.
pub fn build_source(
    get: &impl Fn(&str) -> Option<String>,
) -> Result<Option<(Mode, Arc<Reader>)>, String> {
    let mode = parse_switch(get(SWITCH).as_deref())?;
    let auto = budget_auto::parse_switch(get(budget_auto::SWITCH).as_deref())?;
    let ram_check = parse_ram_check(get("INFERENCE_RAM_CHECK").as_deref())?;
    let max_resident = parse_max_resident(get("INFERENCE_MAX_RESIDENT").as_deref())?;
    if mode == Mode::Core {
        return Ok(None);
    }
    let dir = get("UI_DATA_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    // The machine is read for Auto (when on) and always for the free-memory check of every load.
    let reader = Reader::new(Box::new(DbRows::new(dir)), get)
        .with_ram_floor(budget_auto::ram_floor_gib(
            get("INFERENCE_RAM_FLOOR_GIB").as_deref(),
        ))
        .with_ram_check(ram_check)
        .with_max_resident(max_resident)
        .with_gpu_reserve(budget_auto::gpu_reserve_gib(
            get("INFERENCE_GPU_RESERVE_GIB").as_deref(),
        ))
        .with_auto(
            auto,
            budget_auto::reserve_gib(get("INFERENCE_SYSTEM_RESERVE_GIB").as_deref()),
            loader_host(get)?,
        );
    Ok(Some((mode, Arc::new(reader))))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Script(Mutex<Vec<Stored>>, AtomicUsize);
    impl Rows for Script {
        fn read(&self) -> Stored {
            self.1.fetch_add(1, Ordering::SeqCst);
            let mut rows = self.0.lock().unwrap();
            if rows.len() > 1 {
                rows.remove(0)
            } else {
                rows.first().cloned().unwrap_or(Stored::Missing)
            }
        }
    }

    fn text(s: &str) -> Stored {
        Stored::Text(s.as_bytes().to_vec())
    }

    fn reader(
        rows: Vec<Stored>,
        env: Option<&str>,
        meminfo: &str,
    ) -> (Reader, Arc<Mutex<Vec<String>>>, tempdir::Dir) {
        let dir = tempdir::Dir::new();
        let file = dir.path().join("meminfo");
        std::fs::write(&file, meminfo).unwrap();
        let logs = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&logs);
        let env = env.map(str::to_owned);
        let r = Reader::new(
            Box::new(Script(Mutex::new(rows), AtomicUsize::new(0))),
            &move |k: &str| {
                (k == "INFERENCE_MEMORY_BUDGET_GIB")
                    .then(|| env.clone())
                    .flatten()
            },
        )
        .with_meminfo(&file)
        .with_log(Arc::new(move |l: &str| {
            sink.lock().unwrap().push(l.to_owned())
        }));
        (r, logs, dir)
    }

    /// A throwaway directory (std only).
    mod tempdir {
        pub struct Dir(std::path::PathBuf);
        impl Dir {
            pub fn new() -> Dir {
                use std::sync::atomic::{AtomicUsize, Ordering};
                static N: AtomicUsize = AtomicUsize::new(0);
                let p = std::env::temp_dir().join(format!(
                    "qa-inference-budget-{}-{}",
                    std::process::id(),
                    N.fetch_add(1, Ordering::SeqCst)
                ));
                std::fs::create_dir_all(&p).unwrap();
                Dir(p)
            }
            pub fn path(&self) -> &std::path::Path {
                &self.0
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    const HOST_64: &str = "MemTotal:       67108864 kB\n";

    #[test]
    fn the_switch_is_strict_and_defaults_to_core() {
        assert_eq!(parse_switch(None).unwrap(), Mode::Core);
        assert_eq!(parse_switch(Some("")).unwrap(), Mode::Core);
        assert_eq!(parse_switch(Some("0")).unwrap(), Mode::Core);
        assert_eq!(parse_switch(Some("1")).unwrap(), Mode::Native);
        for bad in [
            "true",
            "on",
            "yes",
            "native",
            "Native",
            "shadow",
            "2",
            " 1",
            "1 ",
            "secret-val",
        ] {
            let err = parse_switch(Some(bad)).unwrap_err();
            assert!(err.contains(SWITCH), "{bad:?}: {err}");
            assert!(
                !err.contains("secret-val"),
                "error must not echo value: {err}"
            );
        }
    }

    #[test]
    fn the_first_get_makes_the_startup_read_then_one_read_per_get() {
        let (r, logs, _dir) = reader(
            vec![Stored::Failed, text(r#"{"budgetGib":24}"#), Stored::Failed],
            Some("8"),
            HOST_64,
        );
        let f = r.get().unwrap();
        assert_eq!((f.budget_gib, f.admin, f.default_gib), (24.0, true, 8.0));
        assert_eq!(
            logs.lock().unwrap().as_slice(),
            ["[inference-budget] saved budget could not be read at startup; using deployment limit."]
        );
        // The script repeats its last row: a failing read keeps the last known figure, logged once.
        assert_eq!(r.get().unwrap().budget_gib, 24.0);
        assert_eq!(r.get().unwrap().budget_gib, 24.0);
        assert_eq!(logs.lock().unwrap().len(), 2);
        assert_eq!(
            logs.lock().unwrap()[1],
            "[inference-budget] saved budget could not be read; using the last known figure."
        );
    }

    #[test]
    fn start_reads_once() {
        let (r, _logs, _dir) = reader(
            vec![text(r#"{"budgetGib":30}"#), Stored::Missing],
            None,
            HOST_64,
        );
        r.start();
        r.start();
        // The start-up read took the first row; the get reads the second.
        let f = r.get().unwrap();
        assert_eq!((f.budget_gib, f.admin), (16.0, false));
    }

    #[test]
    fn an_unreadable_meminfo_is_the_wide_range() {
        let (r, _logs, dir) = reader(vec![text(r#"{"budgetGib":100}"#)], None, HOST_64);
        let r = r.with_meminfo(&dir.path().join("qa-no-such-file"));
        let f = r.get().unwrap();
        assert_eq!(
            (f.budget_gib, f.range.max_gib, f.range.host_ram_gib),
            (100.0, 1_000_000.0, None)
        );
    }

    #[test]
    fn a_row_the_port_cannot_hold_is_no_figure() {
        let (r, _logs, _dir) = reader(
            vec![Stored::Missing, text(r#"{"budgetGib":1e999}"#)],
            None,
            HOST_64,
        );
        assert!(r.get().is_none());
    }

    #[test]
    fn shadow_names_fields_and_logs_on_change_only() {
        let (r, logs, _dir) = reader(vec![Stored::Missing], None, HOST_64);
        let native = r.get().unwrap();
        let same = native.to_json();
        assert!(r.compare(Some(&same), Some(&native)).is_empty());
        assert!(
            logs.lock().unwrap().is_empty(),
            "agreement from the start is not logged"
        );
        let core = JValue::obj([
            ("budgetGib", JValue::Num(12.0)),
            ("source", JValue::from("admin")),
            ("defaultGib", JValue::Num(16.0)),
            ("minGib", JValue::Num(2.0)),
            ("maxGib", JValue::Num(1_000_000.0)),
            ("hostRamGib", JValue::Num(64.0)),
            ("limited", JValue::Bool(false)),
        ]);
        assert_eq!(
            r.compare(Some(&core), Some(&native)),
            ["budgetGib", "source"]
        );
        r.compare(Some(&core), Some(&native));
        assert!(r.compare(None, Some(&native)) == ["core"]);
        assert!(r.compare(Some(&same), None) == ["native"]);
        assert!(r.compare(Some(&same), Some(&native)).is_empty());
        let logs = logs.lock().unwrap();
        assert_eq!(
            logs.as_slice(),
            [
                "[inference-budget] native budget differs from core's in budgetGib,source",
                "[inference-budget] native budget differs from core's in core",
                "[inference-budget] native budget differs from core's in native",
                "[inference-budget] native budget agrees with core's",
            ]
        );
        // Field names only: never a figure.
        assert!(logs.iter().all(|l| !l.contains("12") && !l.contains("16")));
    }

    // ── Auto (`NOEVIA_RUST_BUDGET_AUTO`) ──────────────────────────────────────────────────────

    /// The model manager's answer for MODELHOST (2026-12-01): two 16303 MiB cards, 61.5 GiB, the engine
    /// container limited to 40 GiB, 10.5 GiB used by other services.
    fn ms02_json() -> serde_json::Value {
        serde_json::json!({
            "current": {"ts": 1.0, "cpu_pct": 1.0, "mem_used_gb": 17.5, "mem_total_gb": 61.5, "mem_available_gb": 44.0},
            "history": [],
            "gpus": [
                {"id": "card0", "pci": "0000:04:00.0", "vram_total_mib": 16303, "source": "env"},
                {"id": "card1", "pci": "0000:08:00.0", "vram_total_mib": 16303, "source": "env"}
            ],
            "docker_read": true,
            "engine_mem_limit_gb": 40.0,
            "other_services_gb": 10.5
        })
    }

    struct Fake {
        answers: Mutex<Vec<Option<EngineHost>>>,
        asked: Arc<AtomicUsize>,
    }
    impl HostFacts for Fake {
        fn read(&self) -> Pin<Box<dyn Future<Output = Option<EngineHost>> + Send + '_>> {
            Box::pin(async move {
                self.asked.fetch_add(1, Ordering::SeqCst);
                let mut answers = self.answers.lock().unwrap();
                if answers.len() > 1 {
                    answers.remove(0)
                } else {
                    answers.first().cloned().flatten()
                }
            })
        }
    }

    fn fake(answers: Vec<Option<EngineHost>>) -> (Box<dyn HostFacts>, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        (
            Box::new(Fake {
                answers: Mutex::new(answers),
                asked: Arc::clone(&asked),
            }),
            asked,
        )
    }

    type AutoRig = (
        Arc<Reader>,
        Arc<AtomicUsize>,
        Arc<Mutex<Vec<String>>>,
        tempdir::Dir,
    );

    fn auto_reader(switch: Switch, row: Stored, answers: Vec<Option<EngineHost>>) -> AutoRig {
        auto_reader_of(switch, vec![row], answers)
    }

    fn auto_reader_of(
        switch: Switch,
        rows: Vec<Stored>,
        answers: Vec<Option<EngineHost>>,
    ) -> AutoRig {
        let (r, logs, dir) = reader(rows, None, HOST_64);
        let (host, asked) = fake(answers);
        (
            Arc::new(r.with_auto(switch, 8.0, Some(host))),
            asked,
            logs,
            dir,
        )
    }

    fn modelhost() -> EngineHost {
        host_from_json(&ms02_json()).unwrap()
    }

    fn num(v: &JValue, key: &str) -> Option<f64> {
        v.get(key).as_num()
    }

    #[test]
    fn the_host_answer_is_read_as_engine_facts() {
        let host = modelhost();
        assert_eq!(host.ram_total_gib, Some(61.5));
        assert_eq!(host.ram_available_gib, Some(44.0));
        assert_eq!(host.engine_limit_gib, Some(40.0));
        assert_eq!(host.other_services_gib, Some(10.5));
        assert!(host.docker_read);
        let gpus = host.gpus.as_ref().unwrap();
        assert_eq!(gpus.len(), 2);
        assert_eq!(
            (gpus[0].id.as_str(), gpus[0].source.as_str()),
            ("card0", "env")
        );
        assert!((gpus[0].vram_gib - 15.92).abs() < 0.01);
        // The fields the manager has not published yet are unknown, never zero.
        let old = host_from_json(&serde_json::json!({"current": {"mem_total_gb": 29.7, "mem_available_gb": 20.0}, "history": []}))
            .unwrap();
        assert_eq!(
            (
                old.gpus,
                old.engine_limit_gib,
                old.other_services_gib,
                old.docker_read
            ),
            (None, None, None, false)
        );
        // An unlimited engine container (null) and a card without a size.
        let host = host_from_json(&serde_json::json!({
            "current": {"mem_total_gb": 61.5}, "gpus": [{"id": "a"}, {"id": "b", "vram_total_mib": 8192}],
            "engine_mem_limit_gb": null, "other_services_gb": 0.0
        }))
        .unwrap();
        assert_eq!(host.engine_limit_gib, None);
        assert_eq!(host.other_services_gib, Some(0.0));
        assert_eq!(host.gpus.unwrap().len(), 1);
        assert!(host_from_json(&serde_json::json!([1, 2])).is_none());
        assert!(
            host_from_json(&serde_json::json!({"current": {"mem_total_gb": "x"}}))
                .unwrap()
                .ram_total_gib
                .is_none()
        );
    }

    #[test]
    fn auto_off_is_todays_answer_and_never_asks_the_machine() {
        let (r, asked, logs, _dir) =
            auto_reader(Switch::Off, Stored::Missing, vec![Some(modelhost())]);
        let json = futures_block(r.get_json_async()).unwrap();
        let today = r.get().unwrap().to_json();
        assert_eq!(
            js_json::wtf16::stringify(&json),
            js_json::wtf16::stringify(&today)
        );
        assert!(matches!(json.get("mode"), JValue::Undefined));
        assert!(matches!(json.get("auto"), JValue::Undefined));
        assert_eq!(num(&json, "budgetGib"), Some(16.0));
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        assert!(logs.lock().unwrap().is_empty());
    }

    #[test]
    fn auto_shadow_exposes_the_figure_but_enforces_todays() {
        let (r, asked, logs, _dir) =
            auto_reader(Switch::Shadow, Stored::Missing, vec![Some(modelhost())]);
        let json = futures_block(r.get_json_async()).unwrap();
        // Enforced: the deployment's 16, as today.
        assert_eq!(num(&json, "budgetGib"), Some(16.0));
        assert!(matches!(json.get("source"), JValue::Str(s) if s == "deployment"));
        assert!(matches!(json.get("mode"), JValue::Str(s) if s == "deployment"));
        // Exposed: what Auto would be.
        assert_eq!(json.get("auto").get("gib").as_num(), Some(69.8));
        assert!(matches!(json.get("aboveMachine"), JValue::Bool(false)));
        assert_eq!(futures_block(r.budget_gib()), Some(16.0));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        // One line, once.
        futures_block(r.get_json_async());
        assert_eq!(
            logs.lock().unwrap().as_slice(),
            ["[inference-budget] auto=69.8 effective=16 mode=deployment switch=shadow"]
        );
    }

    #[test]
    fn auto_on_enforces_69_8_and_an_admin_number_wins() {
        let (r, _asked, logs, _dir) =
            auto_reader(Switch::On, Stored::Missing, vec![Some(modelhost())]);
        let json = futures_block(r.get_json_async()).unwrap();
        assert_eq!(num(&json, "budgetGib"), Some(69.8));
        assert!(matches!(json.get("mode"), JValue::Str(s) if s == "auto"));
        assert!(matches!(json.get("source"), JValue::Str(s) if s == "deployment"));
        assert_eq!(futures_block(r.budget_gib()), Some(69.8));
        assert_eq!(
            logs.lock().unwrap().as_slice(),
            ["[inference-budget] auto=69.8 effective=69.8 mode=auto switch=on"]
        );
        // An administrator's number wins, below or above the machine.
        for (n, above) in [(24.0, false), (120.0, true)] {
            let (r, _a, _l, _d) = auto_reader(
                Switch::On,
                text(&format!(r#"{{"budgetGib":{n}}}"#)),
                vec![Some(modelhost())],
            );
            let json = futures_block(r.get_json_async()).unwrap();
            assert_eq!(num(&json, "budgetGib"), Some(n));
            assert!(matches!(json.get("source"), JValue::Str(s) if s == "admin"));
            assert!(matches!(json.get("mode"), JValue::Str(s) if s == "admin"));
            assert!(matches!(json.get("aboveMachine"), JValue::Bool(b) if *b == above));
            assert_eq!(json.get("auto").get("gib").as_num(), Some(69.8));
        }
        // An Automatic row hands it back to Auto (the row's number is the last good figure).
        let (r, _a, _l, _d) = auto_reader(
            Switch::On,
            text(r#"{"mode":"auto","budgetGib":60}"#),
            vec![Some(modelhost())],
        );
        assert_eq!(futures_block(r.budget_gib()), Some(69.8));
    }

    #[test]
    fn auto_on_never_goes_infinite_when_the_machine_cannot_be_read() {
        // Never read: the deployment's figure (never the web host's RAM).
        let (r, _a, _l, _d) = auto_reader(Switch::On, Stored::Missing, vec![None]);
        assert_eq!(futures_block(r.budget_gib()), Some(16.0));
        // Never read, an Automatic row: its last good figure.
        let (r, _a, _l, _d) = auto_reader(
            Switch::On,
            text(r#"{"mode":"auto","budgetGib":60}"#),
            vec![None],
        );
        assert_eq!(futures_block(r.budget_gib()), Some(60.0));
        // Read once, then unreadable: the last good Auto stands.
        let (r, asked, _l, _d) =
            auto_reader(Switch::On, Stored::Missing, vec![Some(modelhost()), None]);
        assert_eq!(futures_block(r.budget_gib()), Some(69.8));
        r.auto.lock().unwrap().asked = None;
        assert_eq!(futures_block(r.budget_gib()), Some(69.8));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        // A host without GPU facts is unreadable for Auto.
        let mut host = modelhost();
        host.gpus = None;
        let (r, _a, _l, _d) = auto_reader(Switch::On, Stored::Missing, vec![Some(host)]);
        assert_eq!(futures_block(r.budget_gib()), Some(16.0));
    }

    #[test]
    fn the_machine_is_asked_once_a_minute_and_again_soon_after_a_failure() {
        let (r, asked, _l, _d) = auto_reader(Switch::On, Stored::Missing, vec![Some(modelhost())]);
        for _ in 0..5 {
            futures_block(r.get_async());
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        // A failed reading is not kept for a minute: it is retried after the short wait.
        let (r, asked, _l, _d) = auto_reader(Switch::On, Stored::Missing, vec![None]);
        futures_block(r.get_async());
        futures_block(r.get_async());
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        r.auto.lock().unwrap().asked =
            Some((Instant::now() - AUTO_RETRY - Duration::from_secs(1), false));
        futures_block(r.get_async());
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    /// MODELHOST with no engine limit: the other services' memory moves the figure (72.8 at 10.5 GiB).
    fn drifting(others_gib: f64) -> EngineHost {
        let mut host = modelhost();
        host.engine_limit_gib = None;
        host.other_services_gib = Some(others_gib);
        host
    }

    fn expire(r: &Reader) {
        r.auto.lock().unwrap().asked = None;
    }

    #[test]
    fn a_small_drift_is_not_a_budget_change_and_a_real_one_is() {
        let answers = vec![
            Some(drifting(10.5)),
            Some(drifting(10.6)),
            Some(drifting(10.9)),
            Some(drifting(11.5)),
        ];
        let (r, _a, logs, _d) = auto_reader(Switch::On, Stored::Missing, answers);
        assert_eq!(futures_block(r.budget_gib()), Some(72.8));
        // 72.7 and 72.4 are inside the 0.5 GiB step: the same figure, so no fence is cleared.
        for _ in 0..2 {
            expire(&r);
            assert_eq!(futures_block(r.budget_gib()), Some(72.8));
        }
        assert_eq!(logs.lock().unwrap().len(), 1, "{:?}", logs.lock().unwrap());
        // A move of a full step is a change (and compares against the published figure, not the
        // last measured one, so slow drift cannot creep past the step unseen).
        expire(&r);
        assert_eq!(futures_block(r.budget_gib()), Some(71.8));
        assert_eq!(logs.lock().unwrap().len(), 2);
    }

    #[test]
    fn unreadable_docker_facts_give_no_auto_not_the_raw_sum() {
        // GPUs and RAM are known, Docker was not read: 85.3 would be 13.5 GiB past the engine's limit.
        let mut host = modelhost();
        host.docker_read = false;
        host.engine_limit_gib = None;
        host.other_services_gib = None;
        let (r, _a, _l, _d) = auto_reader(Switch::On, Stored::Missing, vec![Some(host.clone())]);
        let json = futures_block(r.get_json_async()).unwrap();
        assert_eq!(num(&json, "budgetGib"), Some(16.0));
        assert!(matches!(json.get("mode"), JValue::Str(s) if s == "deployment"));
        assert!(json.get("auto").as_num().is_none() && matches!(json.get("auto"), JValue::Null));
        // The last good Automatic row's number is what a read that fails keeps.
        let (r, _a, _l, _d) = auto_reader(
            Switch::On,
            text(r#"{"mode":"auto","budgetGib":69.8}"#),
            vec![Some(host)],
        );
        assert_eq!(futures_block(r.budget_gib()), Some(69.8));
    }

    #[test]
    fn switching_from_on_to_off_with_an_automatic_row_reads_its_number_as_today_would() {
        // The row an administrator's "Automatic" saved: `{"mode":"auto","budgetGib":69.8}`.
        let row = r#"{"mode":"auto","budgetGib":69.8}"#;
        let (r, asked, _l, _d) = auto_reader(Switch::Off, text(row), vec![Some(modelhost())]);
        let json = futures_block(r.get_json_async()).unwrap();
        // Off is today's bytes: the row's number is a saved number (the APPLY rollback restores
        // the row that was there before Automatic was chosen).
        assert_eq!(num(&json, "budgetGib"), Some(69.8));
        assert!(matches!(json.get("source"), JValue::Str(s) if s == "admin"));
        assert!(matches!(json.get("mode"), JValue::Undefined));
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        // Shadow reads it the same way and shows Auto beside it.
        let (r, _a, _l, _d) = auto_reader(Switch::Shadow, text(row), vec![Some(modelhost())]);
        let json = futures_block(r.get_json_async()).unwrap();
        assert_eq!(num(&json, "budgetGib"), Some(69.8));
        assert!(matches!(json.get("mode"), JValue::Str(s) if s == "admin"));
    }

    /// A host whose read takes a while, counting its reads.
    struct Slow(Arc<AtomicUsize>);
    impl HostFacts for Slow {
        fn read(&self) -> Pin<Box<dyn Future<Output = Option<EngineHost>> + Send + '_>> {
            Box::pin(async move {
                self.0.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(150)).await;
                Some(modelhost())
            })
        }
    }

    #[test]
    fn concurrent_callers_share_one_read_of_the_machine() {
        let reads = Arc::new(AtomicUsize::new(0));
        let (r, _l, _d) = reader(vec![Stored::Missing], None, HOST_64);
        let r = Arc::new(r.with_auto(Switch::On, 8.0, Some(Box::new(Slow(Arc::clone(&reads))))));
        futures_block(async {
            let mut all = Vec::new();
            for _ in 0..8 {
                let r = Arc::clone(&r);
                all.push(tokio::spawn(async move { r.budget_gib().await }));
            }
            for one in all {
                assert_eq!(one.await.unwrap(), Some(69.8));
            }
        });
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_auto_switch_is_strict_at_startup_and_needs_the_native_budget() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let bad = build_source(&env(&[
            (SWITCH, "1"),
            ("NOEVIA_RUST_BUDGET_AUTO", "secret-val"),
        ]));
        let err = bad.err().unwrap();
        assert!(err.contains("NOEVIA_RUST_BUDGET_AUTO") && !err.contains("secret-val"));
        // Strict even while the native budget is off.
        assert!(build_source(&env(&[("NOEVIA_RUST_BUDGET_AUTO", "yes")])).is_err());
        // Native budget off: nothing is built.
        assert!(build_source(&env(&[("NOEVIA_RUST_BUDGET_AUTO", "1")]))
            .unwrap()
            .is_none());
        for (raw, want) in [
            ("", Switch::Off),
            ("off", Switch::Off),
            ("shadow", Switch::Shadow),
            ("1", Switch::On),
        ] {
            let leaked: &'static [(&'static str, &'static str)] = Box::leak(Box::new([
                (SWITCH, "1"),
                (
                    "NOEVIA_RUST_BUDGET_AUTO",
                    Box::leak(raw.to_owned().into_boxed_str()) as &'static str,
                ),
            ]));
            let (mode, reader) = build_source(&env(leaked)).unwrap().unwrap();
            assert_eq!(
                (mode, reader.auto_switch()),
                (Mode::Native, want),
                "{raw:?}"
            );
        }
    }

    // ── The always-on free-memory read for loads ──────────────────────────────────────────────

    #[test]
    fn the_machines_free_memory_is_read_whatever_the_auto_switch_says() {
        for switch in [Switch::Off, Switch::Shadow, Switch::On] {
            let (r, asked, _l, _d) = auto_reader(switch, Stored::Missing, vec![Some(modelhost())]);
            let machine = futures_block(r.machine_ram()).unwrap();
            assert_eq!(machine.available_gib, 44.0, "{switch:?}");
            assert_eq!(machine.floor_gib, 4.0, "{switch:?}");
            assert!((machine.vram_gib - 31.84).abs() < 0.01, "{switch:?}");
            assert_eq!(asked.load(Ordering::SeqCst), 1, "{switch:?}");
        }
    }

    #[test]
    fn the_machine_reading_is_at_most_five_seconds_old() {
        let (r, asked, _l, _d) = auto_reader(Switch::Off, Stored::Missing, vec![Some(modelhost())]);
        for _ in 0..4 {
            assert!(futures_block(r.machine_ram()).is_some());
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        {
            let mut slot = r.machine.lock().unwrap();
            if let Some((at, facts)) = slot.take() {
                *slot = Some((at - MACHINE_FRESH - Duration::from_secs(1), facts));
            }
        }
        assert!(futures_block(r.machine_ram()).is_some());
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn an_unreadable_or_partial_machine_gives_no_figure_and_the_floor_is_a_setting() {
        // Unreadable.
        let (r, _a, _l, _d) = auto_reader(Switch::Off, Stored::Missing, vec![None]);
        assert!(futures_block(r.machine_ram()).is_none());
        // Free memory not reported.
        let mut host = modelhost();
        host.ram_available_gib = None;
        let (r, _a, _l, _d) = auto_reader(Switch::Off, Stored::Missing, vec![Some(host)]);
        assert!(futures_block(r.machine_ram()).is_none());
        // GPUs not reported: the RAM part of a footprint cannot be told.
        let mut host = modelhost();
        host.gpus = None;
        let (r, _a, _l, _d) = auto_reader(Switch::Off, Stored::Missing, vec![Some(host)]);
        assert!(futures_block(r.machine_ram()).is_none());
        // A machine with no GPU is reported and counts as all RAM.
        let mut host = modelhost();
        host.gpus = Some(Vec::new());
        let (r, _a, _l, _d) = auto_reader(Switch::Off, Stored::Missing, vec![Some(host)]);
        assert_eq!(futures_block(r.machine_ram()).unwrap().vram_gib, 0.0);
        // No model manager configured: nothing to read.
        let (r, _l, _d) = reader(vec![Stored::Missing], None, HOST_64);
        assert!(futures_block(r.machine_ram()).is_none());
        // INFERENCE_RAM_FLOOR_GIB reaches the reader through build_source.
        let env = |k: &str| match k {
            "NOEVIA_RUST_INFERENCE_BUDGET" => Some("1".to_owned()),
            "MODEL_LOADER_URL" => Some("http://127.0.0.1:9".to_owned()),
            "INFERENCE_RAM_FLOOR_GIB" => Some("6.5".to_owned()),
            _ => None,
        };
        let (_, reader) = build_source(&env).unwrap().unwrap();
        assert_eq!(reader.ram_floor_gib, 6.5);
    }

    // ── The Automatic row follows Auto (core freshness) ──────────────────────────────────────

    /// A sink that records the figures it was asked to write.
    fn recording_sink(ok: bool) -> (RowSink, Arc<Mutex<Vec<f64>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        (
            Arc::new(move |_was, gib| {
                log.lock().unwrap().push(gib);
                ok
            }),
            seen,
        )
    }

    fn rows_written(switch: Switch, row: Stored) -> Vec<f64> {
        let (r, _a, _l, _d) = auto_reader(switch, row, vec![Some(modelhost())]);
        let (sink, seen) = recording_sink(true);
        r.set_row_sink(sink);
        futures_block(r.budget_gib());
        let guard = seen.lock().unwrap();
        guard.clone()
    }

    #[test]
    fn an_automatic_row_follows_auto_by_a_step_when_enforcing() {
        // The row says 60 (an old Auto figure); Auto is 69.8: the row is rewritten with 69.8.
        let auto_row = r#"{"mode":"auto","budgetGib":60}"#;
        assert_eq!(rows_written(Switch::On, text(auto_row)), [69.8]);
        // Within a step (0.5 GiB) of Auto: no write, so no churn.
        assert!(rows_written(Switch::On, text(r#"{"mode":"auto","budgetGib":69.5}"#)).is_empty());
        assert_eq!(
            rows_written(Switch::On, text(r#"{"mode":"auto","budgetGib":69.2}"#)),
            [69.8]
        );
        // An admin number is the admin's: never rewritten.
        assert!(rows_written(Switch::On, text(r#"{"budgetGib":60}"#)).is_empty());
        // No row at all: nothing to refresh.
        assert!(rows_written(Switch::On, Stored::Missing).is_empty());
        // Shadow and off never enforce Auto, so they never touch the row.
        assert!(rows_written(Switch::Shadow, text(auto_row)).is_empty());
        assert!(rows_written(Switch::Off, text(auto_row)).is_empty());
    }

    #[test]
    fn a_failing_row_write_is_logged_and_retried_after_thirty_seconds() {
        let auto_row = r#"{"mode":"auto","budgetGib":60}"#;
        let (r, _a, logs, _d) = auto_reader(Switch::On, text(auto_row), vec![Some(modelhost())]);
        let (sink, seen) = recording_sink(false);
        r.set_row_sink(sink);
        for _ in 0..3 {
            futures_block(r.budget_gib());
        }
        assert_eq!(seen.lock().unwrap().len(), 1, "not retried at once");
        assert!(logs
            .lock()
            .unwrap()
            .iter()
            .any(|l| l == "[inference-budget] did not refresh the Automatic row"));
        *r.row_tried.lock().unwrap() = Some(Instant::now() - ROW_RETRY - Duration::from_secs(1));
        futures_block(r.budget_gib());
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[test]
    fn concurrent_loads_share_one_read_of_the_machines_free_memory() {
        let reads = Arc::new(AtomicUsize::new(0));
        let (r, _l, _d) = reader(vec![Stored::Missing], None, HOST_64);
        let r = Arc::new(r.with_auto(Switch::Off, 8.0, Some(Box::new(Slow(Arc::clone(&reads))))));
        futures_block(async {
            let mut all = Vec::new();
            for _ in 0..8 {
                let r = Arc::clone(&r);
                all.push(tokio::spawn(async move { r.machine_ram().await }));
            }
            for one in all {
                assert!(one.await.unwrap().is_some());
            }
        });
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    // ── The free-RAM check's reader: switch, fresh read, stale sample, laziness ───────────────

    #[test]
    fn the_ram_check_switch_is_strict_and_defaults_to_shadow() {
        assert_eq!(parse_ram_check(None), Ok(RamCheck::Shadow));
        assert_eq!(parse_ram_check(Some("")), Ok(RamCheck::Shadow));
        assert_eq!(parse_ram_check(Some("shadow")), Ok(RamCheck::Shadow));
        assert_eq!(parse_ram_check(Some("off")), Ok(RamCheck::Off));
        assert_eq!(parse_ram_check(Some("on")), Ok(RamCheck::On));
        for bad in ["1", "0", "true", "On", " on", "secret-val"] {
            let err = parse_ram_check(Some(bad)).unwrap_err();
            assert!(
                err.contains("INFERENCE_RAM_CHECK") && !err.contains("secret-val"),
                "{bad}: {err}"
            );
        }
        // It reaches the reader through build_source, with the engine's resident count.
        let env = |k: &str| match k {
            "NOEVIA_RUST_INFERENCE_BUDGET" => Some("1".to_owned()),
            "MODEL_LOADER_URL" => Some("http://127.0.0.1:9".to_owned()),
            "INFERENCE_RAM_CHECK" => Some("on".to_owned()),
            "INFERENCE_MAX_RESIDENT" => Some("2".to_owned()),
            _ => None,
        };
        let (_, r) = build_source(&env).unwrap().unwrap();
        assert_eq!(r.ram_check(), RamCheck::On);
        let bad = |k: &str| match k {
            "NOEVIA_RUST_INFERENCE_BUDGET" => Some("1".to_owned()),
            "INFERENCE_RAM_CHECK" => Some("yes".to_owned()),
            _ => None,
        };
        assert!(build_source(&bad).is_err());
    }

    #[test]
    fn max_resident_is_strict() {
        assert_eq!(parse_max_resident(None), Ok(1));
        assert_eq!(parse_max_resident(Some("")), Ok(1));
        assert_eq!(parse_max_resident(Some(" 2 ")), Ok(2));
        for bad in ["0", "2x", "two", "-1", "1.5", "secret-val"] {
            let err = parse_max_resident(Some(bad)).unwrap_err();
            assert!(
                err.contains("INFERENCE_MAX_RESIDENT") && !err.contains("secret-val"),
                "{bad}: {err}"
            );
        }
        let bad = |k: &str| match k {
            "NOEVIA_RUST_INFERENCE_BUDGET" => Some("1".to_owned()),
            "INFERENCE_MAX_RESIDENT" => Some("two".to_owned()),
            _ => None,
        };
        assert!(build_source(&bad).is_err());
    }

    #[test]
    fn the_machine_reading_says_whether_it_enforces_and_whether_the_engine_evicts() {
        let (r, _a, _l, _d) = auto_reader(Switch::Off, Stored::Missing, vec![Some(modelhost())]);
        let m = futures_block(r.machine_ram()).unwrap();
        // The default is shadow (it enforces nothing) and one resident model (the engine evicts it).
        assert!(!m.enforce && m.evicts_resident);
        assert_eq!(
            r.known_vram_gib().map(|v| (v * 10.0).round() / 10.0),
            Some(31.8)
        );
        let (r, _l, _d) = reader(vec![Stored::Missing], None, HOST_64);
        let (host, _asked) = fake(vec![Some(modelhost())]);
        let r = Arc::new(
            r.with_auto(Switch::Off, 8.0, Some(host))
                .with_ram_check(RamCheck::On)
                .with_max_resident(2),
        );
        let m = futures_block(r.machine_ram()).unwrap();
        assert!(m.enforce && !m.evicts_resident);
    }

    #[test]
    fn a_refusal_can_ask_for_a_fresh_reading_and_a_failed_one_is_remembered_longer() {
        let (r, asked, _l, _d) = auto_reader(Switch::Off, Stored::Missing, vec![Some(modelhost())]);
        futures_block(r.machine_ram());
        futures_block(r.machine_ram());
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        futures_block(r.machine_ram_fresh());
        assert_eq!(
            asked.load(Ordering::SeqCst),
            2,
            "a fresh read bypasses the cache"
        );
        // A failed read is kept 30 s, not 5: a hanging manager cannot stall every turn.
        let (r, asked, _l, _d) = auto_reader(Switch::Off, Stored::Missing, vec![None]);
        futures_block(r.machine_ram());
        {
            let mut slot = r.machine.lock().unwrap();
            if let Some((at, facts)) = slot.take() {
                *slot = Some((at - MACHINE_FRESH - Duration::from_secs(1), facts));
            }
        }
        futures_block(r.machine_ram());
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "still remembered after 6 s"
        );
        {
            let mut slot = r.machine.lock().unwrap();
            if let Some((at, facts)) = slot.take() {
                *slot = Some((at - MACHINE_FAIL_FRESH, facts));
            }
        }
        futures_block(r.machine_ram());
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_stale_sample_is_unknown_free_memory() {
        let mut body = ms02_json();
        body["sampled_ago_s"] = serde_json::json!(3.0);
        assert_eq!(host_from_json(&body).unwrap().ram_available_gib, Some(44.0));
        body["sampled_ago_s"] = serde_json::json!(45.0);
        let stale = host_from_json(&body).unwrap();
        assert_eq!(
            stale.ram_available_gib, None,
            "the manager's sampler stalled 45 s ago"
        );
        // Everything else about the machine is still known (Auto does not need the free figure).
        assert!(stale.docker_read && stale.gpus.is_some() && stale.ram_total_gib == Some(61.5));
        // An older manager does not say: its figure is taken as it was.
        assert_eq!(
            host_from_json(&ms02_json()).unwrap().ram_available_gib,
            Some(44.0)
        );
    }

    #[test]
    fn a_footprint_that_fits_the_cards_needs_no_read_of_the_machine() {
        // Before any read the cards are unknown: the first big model reads the machine.
        let (r, asked, _l, _d) = auto_reader(Switch::Off, Stored::Missing, vec![Some(modelhost())]);
        assert_eq!(r.known_vram_gib(), None);
        futures_block(r.machine_ram());
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let vram = r.known_vram_gib().unwrap();
        let needs = crate::model_maint::load_refusal::needs_machine_read;
        assert!(needs(Some(vram), vram + 1.0, false));
        assert!(!needs(Some(vram), vram, false));
        assert!(!needs(Some(vram), 20.0, false));
        assert!(needs(None, 20.0, false));
        // A preset that keeps its KV in RAM needs the read however small the model is.
        assert!(needs(Some(vram), 20.0, true));
    }

    #[test]
    fn the_row_rewrite_is_conditional_on_the_row_that_was_read() {
        let auto_row = r#"{"mode":"auto","budgetGib":60}"#;
        let (r, _a, _l, _d) = auto_reader(Switch::On, text(auto_row), vec![Some(modelhost())]);
        let seen: Arc<Mutex<Vec<(String, f64)>>> = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        r.set_row_sink(Arc::new(move |was, gib| {
            log.lock().unwrap().push((was.to_owned(), gib));
            true
        }));
        futures_block(r.budget_gib());
        // The sink is told which row it may replace: exactly the text that was read.
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            [(auto_row.to_owned(), 69.8)]
        );
    }

    // ── A row that cannot be read keeps the kind of the last one that could ───────────────────

    const AUTOMATIC_60: &str = r#"{"mode":"auto","budgetGib":60}"#;
    const ADMIN_24: &str = r#"{"budgetGib":24}"#;

    /// `budgetGib`, `mode` and `source` of an answer.
    type Answer = (Option<f64>, Option<String>, Option<String>);

    fn answer(gib: f64, mode: &str, source: &str) -> Answer {
        (Some(gib), Some(mode.to_owned()), Some(source.to_owned()))
    }

    /// The answer to the read of the last of `rows`, each row before it read once (the first `get`
    /// reads two: the start-up's and its own).
    fn answer_after(switch: Switch, rows: Vec<Stored>, host: Option<EngineHost>) -> Answer {
        let gets = rows.len() - 1;
        let (r, _a, _l, _d) = auto_reader_of(switch, rows, vec![host]);
        for _ in 1..gets {
            futures_block(r.get_json_async());
        }
        let json = futures_block(r.get_json_async()).unwrap();
        let word = |key: &str| json.get(key).as_str().map(str::to_owned);
        (num(&json, "budgetGib"), word("mode"), word("source"))
    }

    /// [`answer_after`] `rows` and then a read that fails, and `rows` and then text that is not JSON.
    fn answers_when_unreadable(
        switch: Switch,
        rows: &[Stored],
        host: Option<EngineHost>,
    ) -> [Answer; 2] {
        [Stored::Failed, text("not json")].map(|unreadable| {
            let mut rows = rows.to_vec();
            rows.push(unreadable);
            answer_after(switch, rows, host.clone())
        })
    }

    #[test]
    fn an_automatic_row_that_cannot_be_read_stays_automatic() {
        let auto = || answer(69.8, "auto", "deployment");
        for (rows, what) in [
            (
                vec![text(AUTOMATIC_60), text(AUTOMATIC_60)],
                "after a good answer",
            ),
            (vec![text(AUTOMATIC_60)], "after the start-up read only"),
            (
                vec![text(ADMIN_24), text(AUTOMATIC_60)],
                "after an administrator's number was handed back",
            ),
            (
                // A row the port cannot hold leaves the memory as it was, the kind included.
                vec![text(AUTOMATIC_60), text(r#"{"budgetGib":1e999}"#)],
                "after a row the port cannot hold",
            ),
        ] {
            assert_eq!(
                answers_when_unreadable(Switch::On, &rows, Some(modelhost())),
                [auto(), auto()],
                "{what}"
            );
        }
    }

    #[test]
    fn an_unreadable_automatic_row_without_auto_gives_its_last_number_as_automatic() {
        let kept = || answer(60.0, "auto", "deployment");
        assert_eq!(
            answers_when_unreadable(Switch::On, &[text(AUTOMATIC_60)], None),
            [kept(), kept()]
        );
    }

    #[test]
    fn an_administrators_row_that_cannot_be_read_keeps_the_administrators_number() {
        let admin = || answer(24.0, "admin", "admin");
        for rows in [
            vec![text(ADMIN_24), text(ADMIN_24)],
            vec![text(AUTOMATIC_60), text(ADMIN_24)],
        ] {
            assert_eq!(
                answers_when_unreadable(Switch::On, &rows, Some(modelhost())),
                [admin(), admin()],
                "{rows:?}"
            );
        }
    }

    #[test]
    fn a_removed_automatic_row_leaves_nothing_behind_for_a_failed_read() {
        let rows = [text(AUTOMATIC_60), Stored::Missing];
        let auto = || answer(69.8, "auto", "deployment");
        assert_eq!(
            answers_when_unreadable(Switch::On, &rows, Some(modelhost())),
            [auto(), auto()]
        );
        let deployment = || answer(16.0, "deployment", "deployment");
        assert_eq!(
            answers_when_unreadable(Switch::On, &rows, None),
            [deployment(), deployment()]
        );
    }

    #[test]
    fn off_and_shadow_read_an_unreadable_automatic_row_as_its_number() {
        let rows = [text(AUTOMATIC_60)];
        let off = || -> Answer { (Some(60.0), None, Some("admin".to_owned())) };
        assert_eq!(
            answers_when_unreadable(Switch::Off, &rows, Some(modelhost())),
            [off(), off()]
        );
        let shadow = || answer(60.0, "admin", "admin");
        assert_eq!(
            answers_when_unreadable(Switch::Shadow, &rows, Some(modelhost())),
            [shadow(), shadow()]
        );
    }

    #[test]
    fn a_row_that_cannot_be_read_is_never_rewritten() {
        // Auto is 69.8, a full step from the remembered 60: a rewrite would be due if the row read
        // now were Automatic, but what it holds is unknown.
        for unreadable in [Stored::Failed, text("not json")] {
            let rows = vec![text(AUTOMATIC_60), unreadable.clone()];
            let (r, _a, _l, _d) = auto_reader_of(Switch::On, rows, vec![Some(modelhost())]);
            let (sink, seen) = recording_sink(true);
            r.set_row_sink(sink);
            futures_block(r.budget_gib());
            assert!(seen.lock().unwrap().is_empty(), "{unreadable:?}");
        }
    }

    /// Runs one future to its end on a throwaway runtime.
    fn futures_block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }
}
