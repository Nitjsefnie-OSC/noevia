//! The automatic inference memory budget ("Auto"), owner 2026-12-01 and noevia#3504: the cap
//! follows the engine machine instead of a typed number.
//!
//! ```text
//! auto = sum over GPUs of max(VRAM - GPU reserve, 0)
//!      + min(RAM - system reserve - other services, engine container limit)
//! ```
//!
//! The GPU reserve ([`DEFAULT_GPU_RESERVE_GIB`], per card) keeps room on each card for what the
//! estimate does not count (driver and compute buffers); the system reserve
//! ([`DEFAULT_RESERVE_GIB`]) keeps the operating system alive. Spare RAM counts because a model
//! may keep part of itself there (a GPU-only budget would refuse models that run today).
//!
//! All of it is measured on the machine that runs the models (the model manager reports it), never
//! on the web container. Switch [`SWITCH`] (`NOEVIA_RUST_BUDGET_AUTO`): `off` (unset, empty, `0`):
//! today's figure, byte for byte; `shadow`: the Auto figure is computed and exposed beside the
//! enforced one, but never enforced; `1`: Auto is enforced unless an administrator saved a number
//! (an explicit admin number always wins over Auto). A saved `{"mode":"auto"}` row hands the figure
//! back to Auto; its `budgetGib` is the last good Auto figure, so a reader that does not know Auto
//! still reads a number.
//!
//! Everything here is pure: the caller measures, reads the row and writes it.

use crate::round1;
use js_json::JValue;

/// The switch.
pub const SWITCH: &str = "NOEVIA_RUST_BUDGET_AUTO";
/// The OS reserve (owner: 8 GiB), overridable by `INFERENCE_SYSTEM_RESERVE_GIB`.
pub const DEFAULT_RESERVE_GIB: f64 = 8.0;
/// The safety reserve kept free on EACH GPU, overridable by `INFERENCE_GPU_RESERVE_GIB`.
pub const DEFAULT_GPU_RESERVE_GIB: f64 = 1.0;
/// The `mode` an Auto row carries.
pub const MODE_AUTO: &str = "auto";

/// Where the budget stands on Auto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// Today's behaviour exactly (default).
    Off,
    /// Auto is computed and exposed, never enforced.
    Shadow,
    /// Auto is enforced (an admin number still wins).
    On,
}

/// Strict parser of [`SWITCH`]: unset, empty, `0` or `off` is off; `shadow`; `1` is on; anything
/// else refuses startup (the value is not echoed).
pub fn parse_switch(raw: Option<&str>) -> Result<Switch, String> {
    match raw {
        None | Some("") | Some("0") | Some("off") => Ok(Switch::Off),
        Some("shadow") => Ok(Switch::Shadow),
        Some("1") => Ok(Switch::On),
        Some(_) => Err(format!("{SWITCH} must be unset, off, shadow or 1")),
    }
}

/// A setting in GiB: a finite number from 0, else `default`. An empty value is unset
/// (`Number('')` is 0, which would silently drop the setting).
fn gib_setting(env: Option<&str>, default: f64) -> f64 {
    let n = env
        .filter(|s| !s.trim().is_empty())
        .map_or(f64::NAN, chat_turn::js::string_to_number);
    if n.is_finite() && n >= 0.0 {
        n
    } else {
        default
    }
}

/// `INFERENCE_SYSTEM_RESERVE_GIB`: a finite number from 0, else 8.
pub fn reserve_gib(env: Option<&str>) -> f64 {
    gib_setting(env, DEFAULT_RESERVE_GIB)
}

/// `INFERENCE_GPU_RESERVE_GIB`: a finite number from 0 (GiB per GPU), else 1.
pub fn gpu_reserve_gib(env: Option<&str>) -> f64 {
    gib_setting(env, DEFAULT_GPU_RESERVE_GIB)
}

/// The memory a load must leave free on the engine machine (`INFERENCE_RAM_FLOOR_GIB`, else 4).
pub const DEFAULT_RAM_FLOOR_GIB: f64 = 4.0;

/// `INFERENCE_RAM_FLOOR_GIB`: a finite number from 0, else 4.
pub fn ram_floor_gib(env: Option<&str>) -> f64 {
    gib_setting(env, DEFAULT_RAM_FLOOR_GIB)
}

/// One GPU of the engine machine.
#[derive(Debug, Clone, PartialEq)]
pub struct HostGpu {
    pub id: String,
    pub vram_gib: f64,
    /// Where the size came from: `engine`, `bar` (PCI BAR2) or `env`.
    pub source: String,
}

/// What the model manager reports of the engine machine. Every field may be unknown (`None`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EngineHost {
    /// `None`: not reported (unknown). `Some([])`: reported, the machine has no GPU.
    pub gpus: Option<Vec<HostGpu>>,
    pub ram_total_gib: Option<f64>,
    /// What is free right now (`MemAvailable`; the admission check reads it, Auto does not).
    pub ram_available_gib: Option<f64>,
    /// The Docker facts below were read in full. False means UNKNOWN: an absent limit is then not
    /// "no limit" and an absent figure is not 0, so Auto is not computed.
    pub docker_read: bool,
    /// The engine container's memory limit (`None`: no limit, when `docker_read`).
    pub engine_limit_gib: Option<f64>,
    /// What the machine's other services use (`None`: unknown).
    pub other_services_gib: Option<f64>,
}

/// The Auto figure and the numbers it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoFigure {
    pub gib: f64,
    /// The GPU memory counted in [`AutoFigure::gib`]: after the per-card reserve. `gib - vram_gib`
    /// is the RAM share (the Engine page shows the two).
    pub vram_gib: f64,
    /// All the GPUs' memory as measured, before the reserve.
    pub vram_total_gib: f64,
    /// The reserve kept free on each GPU.
    pub gpu_reserve_gib: f64,
    pub ram_total_gib: f64,
    pub reserve_gib: f64,
    pub other_services_gib: Option<f64>,
    pub engine_limit_gib: Option<f64>,
    pub gpus: Vec<HostGpu>,
    /// The machine registry id (`local` is the built-in engine).
    pub machine: String,
    pub measured_at_ms: f64,
}

fn known(n: Option<f64>) -> Option<f64> {
    n.filter(|n| n.is_finite() && *n >= 0.0)
}

/// `usable VRAM + min(RAM - reserve - other services, engine limit)`, one decimal, where usable
/// VRAM is each GPU's memory less the GPU reserve, never below zero. `None` (unknown, so
/// the caller keeps its last good figure, then the saved or deployment budget) when the RAM total,
/// the GPU list or the Docker facts (the engine limit and the other services' memory) are not
/// known, or the figure is not above zero. Fail closed: a limit that could not be read is never
/// "no limit" and an unread sum of other services is never 0.
pub fn auto(
    host: &EngineHost,
    reserve_gib: f64,
    gpu_reserve_gib: f64,
    machine: &str,
    measured_at_ms: f64,
) -> Option<AutoFigure> {
    let gpus = host.gpus.as_ref()?;
    let ram_total = known(host.ram_total_gib).filter(|n| *n > 0.0)?;
    let reserve = known(Some(reserve_gib))?;
    let gpu_reserve = known(Some(gpu_reserve_gib))?;
    let sizes = || gpus.iter().filter_map(|g| known(Some(g.vram_gib)));
    let vram_total: f64 = sizes().sum();
    let vram: f64 = sizes().map(|v| (v - gpu_reserve).max(0.0)).sum();
    if !host.docker_read {
        return None;
    }
    let others = known(host.other_services_gib)?;
    let limit = known(host.engine_limit_gib).filter(|n| *n > 0.0);
    let mut ram_for_models = (ram_total - reserve - others).max(0.0);
    if let Some(limit) = limit {
        ram_for_models = ram_for_models.min(limit);
    }
    let gib = round1(vram + ram_for_models);
    (gib > 0.0).then(|| AutoFigure {
        gib,
        vram_gib: round1(vram),
        vram_total_gib: round1(vram_total),
        gpu_reserve_gib: round1(gpu_reserve),
        ram_total_gib: round1(ram_total),
        reserve_gib: round1(reserve),
        other_services_gib: Some(round1(others)),
        engine_limit_gib: limit.map(round1),
        gpus: gpus
            .iter()
            .map(|g| HostGpu {
                vram_gib: round1(g.vram_gib),
                ..g.clone()
            })
            .collect(),
        machine: machine.to_owned(),
        measured_at_ms,
    })
}

fn opt(n: Option<f64>) -> JValue {
    n.map_or(JValue::Null, JValue::Num)
}

impl AutoFigure {
    /// The `auto` object of `GET /api/models/inference-budget`.
    pub fn to_json(&self) -> JValue {
        JValue::obj([
            ("gib", JValue::Num(self.gib)),
            ("vramGib", JValue::Num(self.vram_gib)),
            ("vramTotalGib", JValue::Num(self.vram_total_gib)),
            ("gpuReserveGib", JValue::Num(self.gpu_reserve_gib)),
            ("ramTotalGib", JValue::Num(self.ram_total_gib)),
            ("reserveGib", JValue::Num(self.reserve_gib)),
            ("otherServicesGib", opt(self.other_services_gib)),
            ("engineLimitGib", opt(self.engine_limit_gib)),
            (
                "gpus",
                JValue::Arr(
                    self.gpus
                        .iter()
                        .map(|g| {
                            JValue::obj([
                                ("id", JValue::from(g.id.as_str())),
                                ("vramGib", JValue::Num(g.vram_gib)),
                                ("source", JValue::from(g.source.as_str())),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("machine", JValue::from(self.machine.as_str())),
            ("measuredAt", JValue::Num(self.measured_at_ms)),
        ])
    }
}

/// `mode` of the figure that is enforced.
pub const MODE_ADMIN: &str = "admin";
/// No row and no Auto: the deployment's figure (`INFERENCE_MEMORY_BUDGET_GIB`, else 16).
pub const MODE_DEPLOYMENT: &str = "deployment";

/// What is enforced under the switch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Choice {
    pub gib: f64,
    /// [`MODE_AUTO`], [`MODE_ADMIN`] or [`MODE_DEPLOYMENT`].
    pub mode: &'static str,
}

/// The figure to enforce. `saved` is the last readable row's `budgetGib` and `row_auto` whether it
/// says `"mode":"auto"`. `None` for [`Switch::Off`] (and for shadow nothing changes: the caller keeps
/// today's figure, see [`today`]).
pub fn choose(
    switch: Switch,
    saved: Option<f64>,
    row_auto: bool,
    auto: Option<&AutoFigure>,
    default_gib: f64,
) -> Choice {
    match switch {
        // Today's figure: a saved number (whatever the row says) else the deployment's.
        Switch::Off | Switch::Shadow => today(saved, default_gib),
        Switch::On => match (saved, row_auto, auto) {
            // An explicit admin number always wins over Auto.
            (Some(n), false, _) => Choice {
                gib: n,
                mode: MODE_ADMIN,
            },
            (_, _, Some(a)) => Choice {
                gib: a.gib,
                mode: MODE_AUTO,
            },
            // Auto cannot be read: the last good figure the row kept.
            (Some(n), true, None) => Choice {
                gib: n,
                mode: MODE_AUTO,
            },
            // No row and no Auto: the deployment's figure, never infinite.
            (None, _, None) => today(None, default_gib),
        },
    }
}

/// What the figure is without Auto.
pub fn today(saved: Option<f64>, default_gib: f64) -> Choice {
    match saved {
        Some(n) => Choice {
            gib: n,
            mode: MODE_ADMIN,
        },
        None => Choice {
            gib: default_gib,
            mode: MODE_DEPLOYMENT,
        },
    }
}

/// Whether the settings row text names Auto (`{"mode":"auto", ...}`). A row the port cannot read
/// is not Auto.
pub fn row_is_auto(text: &str) -> bool {
    js_json::wtf16::parse(text).is_ok_and(|v| v.get("mode").as_str() == Some(MODE_AUTO))
}

/// [`row_is_auto`] over what the settings row held.
pub fn stored_is_auto(stored: &crate::budget::Stored) -> bool {
    match stored {
        crate::budget::Stored::Text(bytes) | crate::budget::Stored::Blob(bytes) => {
            row_is_auto(&String::from_utf8_lossy(bytes))
        }
        _ => false,
    }
}

/// The row an administrator's "Automatic" saves: the last good Auto figure rides along so a reader
/// that does not know Auto still reads a number.
pub fn row_auto(gib: f64) -> String {
    format!(
        r#"{{"mode":"auto","budgetGib":{}}}"#,
        js_json::number_to_string(gib)
    )
}

/// The audit record's detail of an Automatic save.
pub fn audit_detail_auto(gib: f64) -> JValue {
    JValue::obj([
        ("mode", JValue::from(MODE_AUTO)),
        ("budgetGib", JValue::Num(gib)),
    ])
}

/// True when a PUT body is exactly the switch to Automatic: `{"mode":"auto"}` with no number.
pub fn is_auto_request(body: &JValue) -> bool {
    body.get("mode").as_str() == Some(MODE_AUTO)
        && matches!(body.get("budgetGib"), JValue::Undefined)
}

/// The fields Auto adds to a `get()` object: `mode` (what is enforced), `auto` (the computed
/// figure, or null when unreadable) and `aboveMachine` (an admin number above Auto).
pub fn extend(mut body: JValue, choice: &Choice, auto: Option<&AutoFigure>) -> JValue {
    let above = choice.mode == MODE_ADMIN && auto.is_some_and(|a| choice.gib > a.gib);
    if let JValue::Obj(items) = &mut body {
        items.push(("mode".to_owned(), JValue::from(choice.mode)));
        items.push((
            "auto".to_owned(),
            auto.map_or(JValue::Null, AutoFigure::to_json),
        ));
        items.push(("aboveMachine".to_owned(), JValue::Bool(above)));
    }
    body
}

/// A one-line, numbers-only log text of the shadow comparison.
pub fn log_line(switch: Switch, auto: Option<&AutoFigure>, choice: &Choice) -> String {
    let label = match switch {
        Switch::Off => "off",
        Switch::Shadow => "shadow",
        Switch::On => "on",
    };
    let auto = auto.map_or_else(|| "none".to_owned(), |a| js_json::number_to_string(a.gib));
    format!(
        "[inference-budget] auto={auto} effective={} mode={} switch={label}",
        js_json::number_to_string(choice.gib),
        choice.mode
    )
}
