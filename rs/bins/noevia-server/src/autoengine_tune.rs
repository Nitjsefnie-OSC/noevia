//! Auto-tune through the autoengine (owner 2026-11-18: the model engine and its tuning are the
//! autoengine's; this front only calls it). `POST /api/models/autotune` runs the autoengine
//! planner (`autoengine_link`) for the chosen model, and applies its chosen candidate, with the
//! card's recommended sampling (noevia#3068), through the native preset save under one maintenance
//! hold. The auto-tune routes' `/internal/autotune-*` facts are answered from this job.
//!
//! Default whenever the front maintains a llama.cpp router with a models.ini and
//! `AUTOTUNE_RUNNER_IMPL` is not `rust` (the in-repo trial runner stays an explicit opt-in). There
//! is no Node auto-tuner behind this: when the planner is not installed on this server
//! (`NOEVIA_RUST_AUTOENGINE_PLAN`, read once at boot) the in-repo trial runner answers instead, so
//! auto-tune keeps working until the planner ships; nothing ever goes back to Node.
//!
//! Named differences from the trial runner: no stage-wise resume (resume answers 404), no KV
//! floor setting (settings answer 404: the planner picks the KV type), and the untuned list is
//! "no autoengine tune recorded for this model file" rather than the trial runner's signature.

use crate::model_maint::Maint;
use autoengine_link::{preset_options, run_plan, Plan, PlanCommand, RunError};
use hw_baseline::{
    baseline_for, Backend, Baseline, CardContextHints, CpuFacts, EngineFacts, GpuFacts,
    HardwareFacts, Mode as BaselineMode, ModelFacts, Offload, Split,
};
use js_json::{wtf16, JValue};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Deadline for reading live host hardware facts from the model management service.
const HARDWARE_DEADLINE: Duration = Duration::from_secs(5);
/// Cap on the model management service's `/api/v1/hardware` response.
const HARDWARE_ANSWER_CAP: usize = 1024 * 1024;

/// The most history entries kept per model.
const HISTORY: usize = 10;
/// The most models one untuned (bulk) start queues.
const MAX_QUEUE: usize = 64;
/// The most log lines a job keeps.
const MAX_LOG: usize = 64;
/// Card source files read from a model's card directory, with the parser's caps.
const CARD_FILES: &[(&str, usize)] = &[
    ("README.md", model_card_settings::MAX_CARD_BYTES),
    (
        "generation_config.json",
        model_card_settings::MAX_JSON_BYTES,
    ),
    ("config.json", model_card_settings::MAX_JSON_BYTES),
    ("tokenizer_config.json", model_card_settings::MAX_JSON_BYTES),
    (
        "chat_template.jinja",
        model_card_settings::MAX_TEMPLATE_BYTES,
    ),
];
const TUNED_REASON: &str = "Current tune already applied";
/// model-system.cjs `SYSTEM_MODEL_REASON` (the Node start's refusal of the system routing model).
const SYSTEM_MODEL_REASON: &str = "System routing model — not tuned";

/// Read once at boot (sealed: no request changes any of it).
#[derive(Clone, Debug)]
pub struct Settings {
    pub bin: PathBuf,
    pub hw: Option<PathBuf>,
    pub rules: Option<PathBuf>,
    pub images: Vec<String>,
    /// The router's model mount (default `/models`): a model's path below it is passed relative.
    pub models_prefix: Option<String>,
    /// Card files per model id (`<dir>/<model>/README.md`, ... and `revision`), written by the
    /// download's card fetch.
    pub cards_dir: Option<PathBuf>,
    /// Where the router's model files are on this host (`LLAMACPP_MODELS_PATH`): the planner reads
    /// the GGUF header from there.
    pub models_root: Option<PathBuf>,
    /// Model management service base URL (`MODEL_LOADER_URL`) for live `/api/v1/hardware` facts.
    pub loader_url: Option<String>,
    /// Optional auth token (`MODEL_LOADER_TOKEN`) for the model management service.
    pub loader_token: Option<String>,
    pub timeout: Duration,
}

/// The planner's data files the web image installs beside it (vendor/ae-plan/share), if present.
fn shared(name: &str) -> Option<PathBuf> {
    let p = Path::new(SHARE_DIR).join(name);
    p.is_file().then_some(p)
}

/// Where the web image installs the planner's data files.
pub const SHARE_DIR: &str = "/opt/autoengine/share";

impl Settings {
    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Settings {
        let path = |k: &str| get(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        Settings {
            bin: path("NOEVIA_RUST_AUTOENGINE_PLAN")
                .unwrap_or_else(|| PathBuf::from("/opt/autoengine/ae-plan")),
            hw: path("NOEVIA_RUST_AUTOENGINE_HW").or_else(|| shared("planner-hw-gpu0.json")),
            rules: path("NOEVIA_RUST_AUTOENGINE_RULES").or_else(|| shared("rules.json")),
            images: get("NOEVIA_RUST_AUTOENGINE_IMAGES")
                .unwrap_or_else(|| "prod".into())
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            models_prefix: Some(
                get("NOEVIA_RUST_AUTOENGINE_MODELS_PREFIX")
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "/models".into()),
            ),
            cards_dir: path("NOEVIA_RUST_AUTOENGINE_CARDS_DIR"),
            models_root: path("LLAMACPP_MODELS_PATH"),
            loader_url: get("MODEL_LOADER_URL").filter(|v| !v.is_empty()),
            loader_token: get("MODEL_LOADER_TOKEN").filter(|v| !v.is_empty()),
            timeout: get("NOEVIA_RUST_AUTOENGINE_TIMEOUT_SECS")
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|s| (1..=600).contains(s))
                .map_or(autoengine_link::PLAN_TIMEOUT, Duration::from_secs),
        }
    }
}

/// Whether the autoengine tuner owns auto-tune here (`AUTOTUNE_RUNNER_IMPL` unset or `autoengine`).
pub fn selected(get: &impl Fn(&str) -> Option<String>) -> bool {
    matches!(
        get("AUTOTUNE_RUNNER_IMPL").as_deref(),
        None | Some("") | Some("autoengine")
    )
}

/// The cards a queued tune may use: the placement its download asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    /// A tune started by hand: the plan's own devices.
    #[default]
    Free,
    /// One card; a plan over more is not chosen.
    OneCard,
    /// All cards; a plan made for one card does not narrow the saved layout.
    AllCards,
}

impl Layout {
    fn to_baseline_mode(self) -> BaselineMode {
        match self {
            Layout::Free => BaselineMode::Auto,
            Layout::OneCard => BaselineMode::SingleGpuSpill { gpu: None },
            Layout::AllCards => BaselineMode::AllGpus,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Layout::Free => "auto",
            Layout::OneCard => "single-gpu",
            Layout::AllCards => "all-gpus",
        }
    }
}

/// The preset options that say which cards hold the model.
const LAYOUT_KEYS: [&str; 4] = ["split-mode", "main-gpu", "tensor-split", "n-cpu-moe"];

struct State {
    /// The running job's layout (not kept across a restart: a restart ends the job).
    layout: Layout,
    /// The last job (Node's job record shape), or `Null`.
    job: JValue,
    /// Per model id: newest first.
    history: Vec<(String, Vec<JValue>)>,
    /// Changes with every job write (the cancel/clear compare token).
    generation: u64,
    starting: bool,
}

/// A start's claim on the tuner (`starting`), released when the start ends or is dropped.
struct Reservation<'a>(&'a Tuner);

impl<'a> Reservation<'a> {
    fn take(t: &'a Tuner) -> Option<Self> {
        let mut st = t.st();
        if st.starting || st.job.get("status").as_str() == Some("running") {
            return None;
        }
        st.starting = true;
        Some(Reservation(t))
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.0.st().starting = false;
    }
}

/// Strictly code/enum-only classification of why [`Tuner::queue_diagnosed`] failed.
/// Never carries free-form text, model names, hostnames, or IPs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueErrorKind {
    RouterUnavailable,
    GuardsFailed,
}

/// Outcome error of [`Tuner::queue_diagnosed`]: fixed user-facing message plus code/enum metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueError {
    pub kind: QueueErrorKind,
    pub upstream_status: Option<u16>,
    pub message: &'static str,
}

pub struct Tuner {
    maint: Arc<Maint>,
    research: Arc<crate::research_routes::Research>,
    settings: Settings,
    state_file: PathBuf,
    st: Mutex<State>,
    last_queue_diag: Mutex<Option<crate::autotune_queue_routes::QueueDiag>>,
    cancel: Arc<AtomicBool>,
    secret: [u8; 32],
}

impl std::fmt::Debug for Tuner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tuner").finish_non_exhaustive()
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

fn obj(pairs: Vec<(&str, JValue)>) -> JValue {
    JValue::Obj(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn set(v: &mut JValue, key: &str, value: JValue) {
    if let JValue::Obj(items) = v {
        wtf16::set(items, key, value);
    }
}

/// `name-00001-of-00003.gguf` -> (`name`, 3); at most 256 shards.
fn split_shards(rel: &str) -> Option<(String, u32)> {
    let base = rel.strip_suffix(".gguf")?;
    let (stem, total) = base.rsplit_once("-of-")?;
    let (stem, first) = stem.rsplit_once('-')?;
    let total: u32 = (total.len() == 5).then(|| total.parse().ok()).flatten()?;
    (first == "00001" && (1..=256).contains(&total)).then(|| (stem.to_owned(), total))
}

/// A history entry without the model file path (kept only to tell a tuned file from a new one).
fn public_entry(e: &JValue) -> JValue {
    match e {
        JValue::Obj(items) => {
            JValue::Obj(items.iter().filter(|(k, _)| k != "file").cloned().collect())
        }
        other => other.clone(),
    }
}

fn error_body(message: &str) -> JValue {
    JValue::obj([("error", JValue::from(message))])
}

/// Builds the tuner when it is selected and this front maintains a llama.cpp router with a
/// models.ini and a data directory.
pub fn build(
    maint: &Arc<Maint>,
    research: &Arc<crate::research_routes::Research>,
    get: &impl Fn(&str) -> Option<String>,
) -> Option<Arc<Tuner>> {
    if !selected(get)
        || maint.kind != server_stats::Kind::LlamaCpp
        || maint.ini.is_none()
        || maint.router.is_none()
    {
        return None;
    }
    let mut settings = Settings::from_lookup(get);
    // The hardware document comes from live `/api/v1/hardware` when the model management service
    // is configured, with a deterministic fallback to the shipped hardware file.
    let hw_available =
        settings.hw.as_deref().is_some_and(Path::is_file) || settings.loader_url.is_some();
    let installed = settings.bin.is_file()
        && hw_available
        && settings.rules.as_deref().is_some_and(Path::is_file);
    if !installed {
        // Not shipped on this server yet: the trial runner answers instead (config.rs), never Node.
        eprintln!("[autotune] the autoengine planner is not installed; the trial runner answers auto-tune");
        return None;
    }
    let dir = maint.data_dir.clone()?;
    if settings.cards_dir.is_none() {
        settings.cards_dir = Some(dir.join("autoengine-cards"));
    }
    let state_file = dir.join(format!("autoengine-tune-{}.json", maint.suffix));
    eprintln!("[autotune] auto-tune runs through the autoengine planner");
    let mut st = State {
        layout: Layout::default(),
        job: JValue::Null,
        history: Vec::new(),
        generation: 0,
        starting: false,
    };
    if let Some(saved) = std::fs::read_to_string(&state_file)
        .ok()
        .filter(|t| t.len() <= 4 * 1024 * 1024)
        .and_then(|t| wtf16::parse(&t).ok())
    {
        st.job = match saved.get("job") {
            JValue::Obj(_) => saved.get("job").clone(),
            _ => JValue::Null,
        };
        // A restart ended a running job: it is over, whatever it had reached.
        if st.job.get("status").as_str() == Some("running") {
            set(&mut st.job, "status", JValue::from("interrupted"));
            set(&mut st.job, "finishedAt", JValue::Num(now_ms()));
        }
        if let JValue::Obj(h) = saved.get("history") {
            st.history = h
                .iter()
                .map(|(k, v)| {
                    let list = match v {
                        JValue::Arr(a) => a.iter().take(HISTORY).cloned().collect(),
                        _ => Vec::new(),
                    };
                    (k.clone(), list)
                })
                .collect();
        }
    }
    let mut secret = [0u8; 32];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut secret);
    Some(Arc::new(Tuner {
        maint: Arc::clone(maint),
        research: Arc::clone(research),
        settings,
        state_file,
        st: Mutex::new(st),
        last_queue_diag: Mutex::new(None),
        cancel: Arc::new(AtomicBool::new(false)),
        secret,
    }))
}

impl Tuner {
    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.st
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Stores the most recent `GET /api/models/autotune/queue` diagnostic record (codes & timings).
    pub(crate) fn record_queue_diag(&self, diag: crate::autotune_queue_routes::QueueDiag) {
        let mut guard = self
            .last_queue_diag
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(diag);
    }

    /// Returns the most recent `GET /api/models/autotune/queue` diagnostic record, if any.
    pub fn last_queue_diag(&self) -> Option<crate::autotune_queue_routes::QueueDiag> {
        *self
            .last_queue_diag
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The opaque 64-hex compare token of the current job generation.
    fn token_of(&self, generation: u64) -> String {
        let mut h = Sha256::new();
        h.update(self.secret);
        h.update(generation.to_be_bytes());
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn persist(&self, st: &State) {
        let doc = JValue::Obj(vec![
            ("job".into(), st.job.clone()),
            (
                "history".into(),
                JValue::Obj(
                    st.history
                        .iter()
                        .map(|(k, v)| (k.clone(), JValue::Arr(v.clone())))
                        .collect(),
                ),
            ),
        ]);
        let Some(text) = wtf16::stringify(&doc) else {
            return;
        };
        let tmp = self.state_file.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &self.state_file);
        }
    }

    fn update(&self, f: impl FnOnce(&mut JValue)) {
        let mut st = self.st();
        f(&mut st.job);
        st.generation += 1;
        self.persist(&st);
    }

    fn log(&self, line: &str) {
        self.update(|job| {
            let mut log = match job.get("log") {
                JValue::Arr(a) => a.clone(),
                _ => Vec::new(),
            };
            log.push(JValue::from(line));
            if log.len() > MAX_LOG {
                log.drain(..log.len() - MAX_LOG);
            }
            set(job, "log", JValue::Arr(log));
        });
    }

    /// Whether a job is starting or running.
    pub fn running(&self) -> bool {
        let st = self.st();
        st.starting || st.job.get("status").as_str() == Some("running")
    }

    /// Whether an active tune job is currently starting or running for `model`.
    /// Treats `st.starting == true` conservatively as busy so a restore cannot race a tune
    /// that is still reserving/listing models before `st.job` is updated.
    pub fn is_tuning_model(&self, model: &str) -> bool {
        let st = self.st();
        if st.starting {
            return true;
        }
        if st.job.get("status").as_str() != Some("running") {
            return false;
        }
        if st.job.get("model").as_str() == Some(model) {
            return true;
        }
        autotune_runner::js::items(st.job.get("models"))
            .iter()
            .any(|item| {
                item.get("model").as_str() == Some(model)
                    && !matches!(
                        item.get("status").as_str(),
                        Some("passed" | "failed" | "cancelled")
                    )
            })
    }

    /// Clears a model's recorded autoengine tune history (e.g. after restoring pre-tune settings)
    /// so `/untuned` reflects that the restored settings are no longer an applied tune.
    pub fn clear_model_history(&self, model: &str) {
        let mut st = self.st();
        let before = st.history.len();
        st.history.retain(|(k, _)| k != model);
        if st.history.len() != before {
            st.generation += 1;
            self.persist(&st);
        }
    }

    /// Checks whether `model` is protected from Auto-Tune (draft helper or hand-tuned),
    /// running all `models.ini`, `models.roles.json`, and GGUF I/O on the blocking pool
    /// and failing closed on error.
    pub async fn protection_for(
        &self,
        model: &str,
        router_path: Option<&str>,
    ) -> Result<Option<crate::autotune_guards::Protection>, crate::autotune_guards::GuardError>
    {
        crate::autotune_guards::check_model(
            &self.maint,
            self.settings.models_root.clone(),
            self.settings.models_prefix.clone(),
            model,
            router_path,
        )
        .await
    }

    /// Resolves `model`'s router `--model` path if listed by the router.
    pub async fn router_path_for(&self, model: &str) -> Option<String> {
        crate::autotune_guards::resolve_router_path(&self.maint, None, model).await
    }

    /// Chat models the router lists: `(id, model file path, loaded)`, the system model excluded.
    async fn chat_models(&self) -> Result<Vec<(String, String)>, &'static str> {
        Ok(self.listed_models().await?.0)
    }

    /// The router's chat models `(id, model file path)`, and the system routing models it lists.
    async fn listed_models(&self) -> Result<(Vec<(String, String)>, Vec<String>), &'static str> {
        self.listed_models_diagnosed().await.map_err(|e| e.message)
    }

    /// Like [`Tuner::listed_models`], preserving code-only router failure classification.
    async fn listed_models_diagnosed(
        &self,
    ) -> Result<(Vec<(String, String)>, Vec<String>), QueueError> {
        let router = self.maint.router.as_ref().ok_or(QueueError {
            kind: QueueErrorKind::RouterUnavailable,
            upstream_status: None,
            message: "The model server is not responding.",
        })?;
        let reply = router.models(None).await.map_err(|_| QueueError {
            kind: QueueErrorKind::RouterUnavailable,
            upstream_status: None,
            message: "The model server is not responding.",
        })?;
        let rows = reply
            .body
            .as_ref()
            .and_then(|b| b.get("data"))
            .and_then(serde_json::Value::as_array)
            .ok_or(QueueError {
                kind: QueueErrorKind::RouterUnavailable,
                upstream_status: Some(reply.status),
                message: "The model server is not responding.",
            })?;
        let roles = crate::model_kind::roles_beside(self.maint.sizing.presets_path());
        // A row without `--model` in its arguments: the file its models.ini section loads (as
        // Node's tuner read it).
        let presets = match self.maint.ini.as_ref().map(|i| i.file().to_path_buf()) {
            Some(file) => {
                tokio::task::spawn_blocking(move || crate::model_sizing::read_presets(&file).ok())
                    .await
                    .ok()
                    .flatten()
            }
            None => None,
        };
        let (mut out, mut system) = (Vec::new(), Vec::new());
        for row in rows {
            let Some(id) = row.get("id").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let args = row
                .get("status")
                .and_then(|s| s.get("args"))
                .map(|a| wtf16::parse(&a.to_string()).unwrap_or(JValue::Null))
                .unwrap_or(JValue::Null);
            let path = autotune_runner::model_path_from_args(&args)
                .or_else(|| presets.as_ref().and_then(|p| p.files(id).0))
                .unwrap_or_default();
            let lower = id.to_ascii_lowercase();
            if crate::model_kind::is_system_model_at(
                &roles,
                id,
                (!path.is_empty()).then_some(path.as_str()),
            ) {
                system.push(id.to_owned());
                continue;
            }
            // Deliberately name-based auto-tune candidate filter, not a role check (#3560 F4).
            if lower.contains("embed") || lower.contains("rerank") || path.is_empty() {
                continue;
            }
            out.push((id.to_owned(), path));
        }
        Ok((out, system))
    }

    fn tuned_for(&self, model: &str, path: &str) -> bool {
        self.st()
            .history
            .iter()
            .find(|(k, _)| k == model)
            .and_then(|(_, h)| h.first())
            .is_some_and(|e| e.get("file").as_str() == Some(path))
    }

    /// The planner's model argument for a router path, after checking what the planner will open:
    /// a regular file (not a symlink) inside this host's model mount, and every shard of a split
    /// model the same (the vendored planner follows links and parses headers unbounded, so it is
    /// only ever handed files proven to be ours).
    fn contained_gguf(&self, path: &str) -> Result<String, String> {
        let refused = || autoengine_link::RunError::BadModel.message().to_owned();
        let rel = self.gguf_arg(path);
        let root = self.settings.models_root.as_ref().ok_or_else(refused)?;
        let root = std::fs::canonicalize(root).map_err(|_| refused())?;
        if Path::new(&rel).is_absolute() || rel.split('/').any(|c| c == ".." || c.is_empty()) {
            return Err(refused());
        }
        let mut files = vec![rel.clone()];
        if let Some((stem, total)) = split_shards(&rel) {
            files = (1..=total)
                .map(|i| format!("{stem}-{i:05}-of-{total:05}.gguf"))
                .collect();
        }
        for f in &files {
            let full = root.join(f);
            let meta = std::fs::symlink_metadata(&full).map_err(|_| refused())?;
            let inside = std::fs::canonicalize(&full).is_ok_and(|c| c.starts_with(&root));
            if !meta.is_file() || meta.len() == 0 || !inside {
                return Err(refused());
            }
        }
        Ok(rel)
    }

    /// The planner's model argument for a router path.
    fn gguf_arg(&self, path: &str) -> String {
        match &self.settings.models_prefix {
            Some(prefix) => path
                .strip_prefix(prefix.as_str())
                .map(|r| r.trim_start_matches('/').to_owned())
                .unwrap_or_else(|| path.to_owned()),
            None => path.to_owned(),
        }
    }

    /// `POST /api/models/autotune`.
    pub async fn start(self: &Arc<Self>, body: &JValue) -> (u16, JValue) {
        self.start_within(body, Layout::Free).await
    }

    /// [`Tuner::start`] within a placement (the auto-tune queue's start).
    pub async fn start_within(self: &Arc<Self>, body: &JValue, layout: Layout) -> (u16, JValue) {
        let bulk = body.get("untuned") == &JValue::Bool(true);
        let present =
            |k: &str| (!matches!(body.get(k), JValue::Undefined)).then(|| body.get(k).clone());
        let (confirm, mode, budget) = (
            present("confirmPause"),
            present("mode"),
            present("promptBudgetSeconds"),
        );
        let admission = autotune_start::admit(&autotune_start::Start {
            confirm_pause: confirm.as_ref(),
            mode: mode.as_ref(),
            prompt_budget_seconds: budget.as_ref(),
            bulk,
            run_active: self.running(),
            system_model: false,
        });
        if let Err(r) = admission {
            return (r.status, error_body(r.message));
        }
        let model = body.get("model").as_str().unwrap_or("").to_owned();
        if !bulk && (model.is_empty() || model.len() > 512) {
            return (400, error_body("Choose a configured chat model."));
        }
        // One locked check and reservation: a start that passed admission cannot replace a job
        // another start began meanwhile, and a dropped start releases its reservation.
        let Some(reservation) = Reservation::take(self) else {
            return (409, error_body("Auto-tune is already running."));
        };
        let picked = self.listed_models().await;
        let queue: Result<Vec<(String, String)>, (u16, &str)> = match picked {
            Err(m) => Err((503, m)),
            Ok((_, system)) if !bulk && system.contains(&model) => Err((400, SYSTEM_MODEL_REASON)),
            Ok((models, _)) if bulk => {
                let batch_input: Vec<(String, Option<String>)> = models
                    .iter()
                    .map(|(id, p)| (id.clone(), Some(p.clone())))
                    .collect();
                match crate::autotune_guards::check_models_batch(
                    &self.maint,
                    self.settings.models_root.clone(),
                    self.settings.models_prefix.clone(),
                    batch_input,
                )
                .await
                {
                    Err(e) => Err((e.status(), e.message())),
                    Ok(classified) => {
                        let mut had_protected = false;
                        let mut q = Vec::new();
                        for ((id, path), (_, protection)) in models.into_iter().zip(classified) {
                            if protection.is_some() {
                                had_protected = true;
                                continue;
                            }
                            if !self.tuned_for(&id, &path) {
                                q.push((id, path));
                                if q.len() >= MAX_QUEUE {
                                    break;
                                }
                            }
                        }
                        if q.is_empty() {
                            Err((
                                409,
                                if had_protected {
                                    "All remaining chat models are either tuned or protected from auto-tune."
                                } else {
                                    "All configured chat models already have current tunes."
                                },
                            ))
                        } else {
                            Ok(q)
                        }
                    }
                }
            }
            Ok((models, _)) => {
                let found = models.into_iter().find(|(id, _)| *id == model);
                let found_path = found.as_ref().map(|(_, p)| p.as_str());
                match self.protection_for(&model, found_path).await {
                    Err(e) => Err((e.status(), e.message())),
                    Ok(Some(protection)) => Err((409, protection.reason())),
                    Ok(None) => match found {
                        Some(m) => Ok(vec![m]),
                        None => Err((400, "Choose a configured chat model.")),
                    },
                }
            }
        };
        let queue = match queue {
            Ok(q) => q,
            Err((status, message)) => return (status, error_body(message)),
        };
        let hw_ready = self.settings.hw.as_deref().is_some_and(Path::is_file)
            || self.settings.loader_url.is_some();
        if !self.settings.bin.is_file() || !hw_ready {
            return (
                503,
                error_body(&format!(
                    "Auto-tune unavailable: {}",
                    RunError::NotInstalled.message()
                )),
            );
        }
        let id: String = self
            .token_of(u64::MAX - now_ms() as u64)
            .chars()
            .take(16)
            .collect();
        let job = obj(vec![
            ("id", JValue::from(id.as_str())),
            (
                "model",
                JValue::from(queue.first().map_or("", |(m, _)| m.as_str())),
            ),
            ("bulk", JValue::Bool(bulk)),
            ("mode", JValue::from("autoengine")),
            ("status", JValue::from("running")),
            ("phase", JValue::from("plan")),
            ("startedAt", JValue::Num(now_ms())),
            ("log", JValue::Arr(Vec::new())),
            (
                "models",
                JValue::Arr(
                    queue
                        .iter()
                        .map(|(m, _)| {
                            obj(vec![
                                ("model", JValue::from(m.as_str())),
                                ("status", JValue::from("queued")),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "queueProgress",
                obj(vec![
                    ("done", JValue::Num(0.0)),
                    ("total", JValue::Num(queue.len() as f64)),
                ]),
            ),
        ]);
        self.cancel.store(false, Ordering::SeqCst);
        {
            let mut st = self.st();
            st.job = job.clone();
            st.layout = layout;
            st.generation += 1;
            self.persist(&st);
        }
        drop(reservation);
        let me = Arc::clone(self);
        tokio::spawn(async move { me.run(queue).await });
        (202, job)
    }

    async fn run(self: Arc<Self>, queue: Vec<(String, String)>) {
        let mut failed = None;
        let mut saved_after_cancel = false;
        for (model, path) in &queue {
            if self.cancel.load(Ordering::SeqCst) {
                break;
            }
            self.update(|job| {
                set(job, "model", JValue::from(model.as_str()));
                set(job, "phase", JValue::from("plan"));
            });
            match self.tune_one(model, path).await {
                Ok(entry) => {
                    self.set_model_status(model, "passed", Some(entry));
                    if self.cancel.load(Ordering::SeqCst) {
                        // The save was already under way: it stands, and the job says so.
                        saved_after_cancel = true;
                        self.log(
                            "The cancel arrived after the tuned settings were saved; they stay.",
                        );
                    }
                }
                Err(message) => {
                    self.set_model_status(model, "failed", None);
                    self.log(&format!("{model}: {message}"));
                    failed = Some(message);
                    if !self.cancel.load(Ordering::SeqCst) && queue.len() == 1 {
                        break;
                    }
                }
            }
        }
        let cancelled =
            self.cancel.load(Ordering::SeqCst) && !(saved_after_cancel && queue.len() == 1);
        self.update(|job| {
            let status = if cancelled {
                "cancelled"
            } else if failed.is_some() && queue.len() == 1 {
                "failed"
            } else {
                "passed"
            };
            set(job, "status", JValue::from(status));
            set(job, "finishedAt", JValue::Num(now_ms()));
            if let (Some(m), "failed") = (&failed, status) {
                set(job, "error", JValue::from(m.as_str()));
                set(job, "failedPhase", job.get("phase").clone());
            }
        });
    }

    fn set_model_status(&self, model: &str, status: &str, entry: Option<JValue>) {
        if let Some(e) = &entry {
            let mut st = self.st();
            if !st.history.iter().any(|(k, _)| k == model) {
                st.history.push((model.to_owned(), Vec::new()));
            }
            if let Some((_, list)) = st.history.iter_mut().find(|(k, _)| k == model) {
                list.insert(0, e.clone());
                list.truncate(HISTORY);
            }
        }
        self.update(|job| apply_model_status(job, model, status, entry.as_ref()));
    }

    /// Keeps a model's card files where [`Tuner::card`] reads them (`{revision, files}` from the
    /// model management service). Only the card file names, within their caps; each is written
    /// whole beside its place and renamed over it, so a link is never followed.
    pub fn store_card(&self, model: &str, card: &serde_json::Value) {
        let Some(dir) = self.card_dir(model) else {
            return;
        };
        let revision = card.get("revision").and_then(serde_json::Value::as_str);
        let Some(revision) = revision.filter(|r| r.len() <= 64) else {
            return;
        };
        if std::fs::create_dir_all(&dir).is_err()
            || !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir())
        {
            return;
        }
        let write = |name: &str, bytes: Option<&str>| {
            let path = dir.join(name);
            let Some(bytes) = bytes else {
                let _ = std::fs::remove_file(path);
                return;
            };
            let part = dir.join(format!(".{name}.part"));
            let _ = std::fs::remove_file(&part);
            let mut file = std::fs::OpenOptions::new();
            file.write(true).create_new(true);
            let done = file
                .open(&part)
                .and_then(|mut f| std::io::Write::write_all(&mut f, bytes.as_bytes()))
                .and_then(|()| std::fs::rename(&part, &path));
            if done.is_err() {
                let _ = std::fs::remove_file(&part);
            }
        };
        for (name, cap) in CARD_FILES {
            let bytes = card
                .get("files")
                .and_then(|f| f.get(*name))
                .and_then(serde_json::Value::as_str);
            write(name, bytes.filter(|b| b.len() <= *cap));
        }
        write("revision", Some(revision));
    }

    /// The model's folder under the cards directory, for a name that is a plain folder name.
    fn card_dir(&self, model: &str) -> Option<PathBuf> {
        let base = self.settings.cards_dir.as_ref()?;
        (llamacpp_presets::model_name_ok(&model.encode_utf16().collect::<Vec<u16>>())
            && !model.contains('/')
            && !model.starts_with('.'))
        .then(|| base.join(model))
    }

    /// The queue's items for the download records: those whose model the router lists and that
    /// are not protected from Auto-Tune (draft helpers or hand-tuned models). Fails closed if
    /// hands-off guards cannot be verified.
    pub async fn queue(
        &self,
        records: &[serde_json::Value],
    ) -> Result<Vec<serde_json::Value>, &'static str> {
        self.queue_diagnosed(records).await.map_err(|e| e.message)
    }

    /// Like [`Tuner::queue`], returning structured code/enum metadata on error without leaking
    /// error text into diagnostics.
    pub async fn queue_diagnosed(
        &self,
        records: &[serde_json::Value],
    ) -> Result<Vec<serde_json::Value>, QueueError> {
        let models = self.listed_models_diagnosed().await?.0;
        let batch_input: Vec<(String, Option<String>)> = models
            .iter()
            .map(|(id, p)| (id.clone(), Some(p.clone())))
            .collect();
        let classified = crate::autotune_guards::check_models_batch(
            &self.maint,
            self.settings.models_root.clone(),
            self.settings.models_prefix.clone(),
            batch_input,
        )
        .await
        .map_err(|err| QueueError {
            kind: QueueErrorKind::GuardsFailed,
            upstream_status: None,
            message: err.message(),
        })?;
        let protected: std::collections::HashSet<String> = classified
            .into_iter()
            .filter_map(|(id, p)| p.map(|_| id))
            .collect();
        let job = self.st().job.clone();
        let word = |v: &serde_json::Value, k: &str| {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Ok(records
            .iter()
            .filter_map(|record| {
                let model = word(record, "section");
                let (_, path) = models.iter().find(|(id, _)| *id == model)?;
                if protected.contains(&model) {
                    return None;
                }
                let this = job.get("model").as_str() == Some(model.as_str());
                let status = job.get("status").as_str();
                let problem = record
                    .get("applied")
                    .and_then(|a| a.get("problem"))
                    .and_then(serde_json::Value::as_str);
                let (state, reason) = if this && status == Some("running") {
                    ("running", None)
                } else if this && status == Some("failed") {
                    ("failed", job.get("error").as_str().map(str::to_owned))
                } else if self.tuned_for(&model, path) {
                    ("done", None)
                } else {
                    ("waiting", problem.map(str::to_owned))
                };
                Some(serde_json::json!({
                    "id": model,
                    "model": model,
                    "repo": word(record, "repo"),
                    "file": word(record, "file"),
                    "mode": word(record, "mode"),
                    "state": state,
                    "reason": reason,
                    "card": record.get("card"),
                }))
            })
            .take(MAX_QUEUE)
            .collect())
    }

    /// Reads the model's full parsed card settings and pinned revision on Tokio's blocking pool
    /// (bounded, no symlinks).
    async fn card_settings(
        &self,
        model: &str,
    ) -> Option<(model_card_settings::CardSettings, String)> {
        let base = self.settings.cards_dir.clone()?;
        let model_name = model.to_owned();
        tokio::task::spawn_blocking(move || read_card_settings_from_dir(&base, &model_name))
            .await
            .ok()
            .flatten()
    }

    /// Queries the model management service's `GET /api/v1/hardware` for real host hardware facts.
    /// Returns `None` when the service is unconfigured, unreachable, or reports `supported: false`
    /// so callers can deterministically fall back to static hardware config.
    async fn fetch_live_hardware(&self) -> Option<(HardwareFacts, serde_json::Value)> {
        let base = self
            .settings
            .loader_url
            .as_deref()
            .filter(|u| !u.is_empty())?;
        let client = crate::egress::Client::builder()
            .no_redirects()
            .no_proxy()
            .timeout(HARDWARE_DEADLINE)
            .build()
            .ok()?;
        let url = format!("{}/api/v1/hardware", base.trim_end_matches('/'));
        let mut req = client.request(reqwest::Method::GET, url);
        if let Some(token) = &self.settings.loader_token {
            req = req.header("x-model-loader-token", token);
        }
        let mut resp = req.send().await.ok()?;
        if resp.status().as_u16() != 200 {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.ok()? {
            if bytes.len().saturating_add(chunk.len()) > HARDWARE_ANSWER_CAP {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        let raw: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let facts = parse_live_hardware(&raw)?;
        Some((facts, raw))
    }

    async fn tune_one(&self, model: &str, path: &str) -> Result<JValue, String> {
        // The models.ini revision the plan is made on (checked again under the save's hold).
        let revision = match self.maint.ini.as_ref().map(|i| i.file().to_path_buf()) {
            Some(file) => tokio::task::spawn_blocking(move || {
                crate::model_sizing::read_presets(&file)
                    .ok()
                    .map(|p| p.revision.clone())
            })
            .await
            .ok()
            .flatten(),
            None => None,
        }
        .ok_or_else(|| "The model settings could not be read.".to_owned())?;
        let gguf = self.contained_gguf(path)?;
        let layout = self.st().layout;
        let max_devices = (layout == Layout::OneCard).then_some(1);
        let card_parsed = self.card_settings(model).await;
        let card_rec = card_parsed
            .as_ref()
            .and_then(|(c, _)| card_recommended_sampling(c));
        let ctx_cap = card_parsed.as_ref().and_then(|(c, _)| c.context_cap());
        let card_hints = card_parsed.as_ref().map(|(c, _)| CardContextHints {
            context_tokens: c.context_cap(),
            min_context_tokens: None,
            max_output_tokens: (!c.modes.is_empty())
                .then(|| c.recommended().max_output_tokens)
                .flatten(),
        });

        let live_hw = self.fetch_live_hardware().await;
        let budget_mib = if live_hw.is_some() {
            crate::model_state_routes::sizing_budget_via(
                &self.research,
                self.maint.inference_budget.as_ref(),
            )
            .await
            .filter(|g| g.is_finite() && *g > 0.0)
            .map(|g| (g * 1024.0) as u64)
        } else {
            None
        };
        let hw_plan: Option<Baseline> = if let Some((ref hw_facts, _)) = live_hw {
            let root = self.settings.models_root.clone();
            let rel = gguf.clone();
            let model_facts = match root {
                Some(r) => tokio::task::spawn_blocking(move || gguf_model_facts(&r, &rel))
                    .await
                    .ok()
                    .flatten(),
                None => None,
            };
            model_facts.map(|mf| {
                baseline_for(
                    hw_facts,
                    &mf,
                    card_hints.as_ref(),
                    layout.to_baseline_mode(),
                    budget_mib,
                )
            })
        } else {
            None
        };

        // When live host hardware facts are available, materialize a dynamic `--hw` document and
        // pass the `hw-baseline` context target (e.g. 128K when natively supported) so newly added
        // models do not inherit static `planner-hw-gpu0.json` / 32K defaults.
        let mut _temp_hw: Option<TempHwFile> = None;
        let (hw_path, plan_ctx) = if let Some((ref hw_facts, ref raw_hw)) = live_hw {
            let doc = planner_hw_json(hw_facts, raw_hw);
            let sf = self.state_file.clone();
            let tmp = tokio::task::spawn_blocking(move || write_temp_hw(&sf, &doc))
                .await
                .ok()
                .flatten();
            let hw_opt = match tmp {
                Some(t) => {
                    let p = t.path().to_path_buf();
                    _temp_hw = Some(t);
                    Some(p)
                }
                None => self.settings.hw.clone(),
            };
            let ctx = hw_plan.as_ref().filter(|b| b.fits).map(|b| b.ctx);
            (hw_opt, ctx)
        } else {
            (self.settings.hw.clone(), None)
        };

        struct ChosenPlan {
            options: Vec<(&'static str, String)>,
            unapplied: Vec<autoengine_link::Unapplied>,
            label: String,
            tg: Option<f64>,
            pp: Option<f64>,
        }
        // Fail closed when no `--hw` file exists (both live hardware and static `settings.hw`
        // unavailable, or temp file creation failed with no static fallback): never invoke
        // `ae-plan` without `--hw`, which would probe the web host instead of the inference host.
        let hw_file = hw_path.filter(|p| p.is_file());
        let chosen_ae: Result<ChosenPlan, String> = match hw_file {
            Some(hw_file) => {
                let cmd = PlanCommand {
                    bin: self.settings.bin.clone(),
                    gguf,
                    hw: Some(hw_file),
                    rules: self.settings.rules.clone(),
                    images: self.settings.images.clone(),
                    ctx: plan_ctx,
                    models_root: self.settings.models_root.clone(),
                };
                let (timeout, cancel) = (self.settings.timeout, Arc::clone(&self.cancel));
                let run_result = tokio::task::spawn_blocking(move || {
                    run_plan(&cmd, timeout, &|| cancel.load(Ordering::SeqCst))
                })
                .await
                .map_err(|_| RunError::Failed(None));

                match run_result {
                    Ok(Err(RunError::Cancelled)) => {
                        return Err(RunError::Cancelled.message().into());
                    }
                    Ok(Ok(text)) => match Plan::parse(&text) {
                        Ok(plan) => match plan.choose_within(max_devices).cloned() {
                            Some(chosen) => {
                                let (mut options, unapplied) =
                                    preset_options(&chosen, card_rec.as_ref(), ctx_cap);
                                if layout == Layout::AllCards && chosen.devices.len() <= 1 {
                                    options.retain(|(k, _)| !LAYOUT_KEYS.contains(k));
                                }
                                if options.is_empty() {
                                    Err(
                                        "The tuning engine's plan has nothing this server can apply."
                                            .into(),
                                    )
                                } else {
                                    Ok(ChosenPlan {
                                        options,
                                        unapplied,
                                        label: format!("autoengine:{}", chosen.label),
                                        tg: chosen.tg,
                                        pp: chosen.pp,
                                    })
                                }
                            }
                            None => Err(plan.refusal().to_owned()),
                        },
                        Err(e) => Err(e.message().to_owned()),
                    },
                    Ok(Err(e)) => Err(e.message().to_owned()),
                    Err(e) => Err(e.message().to_owned()),
                }
            }
            None => Err("Host hardware facts are unavailable for planning.".into()),
        };

        let ChosenPlan {
            options,
            unapplied,
            label: plan_label,
            tg,
            pp,
        } = match chosen_ae {
            Ok(ok) => ok,
            Err(ae_err) => {
                if self.cancel.load(Ordering::SeqCst) {
                    return Err(RunError::Cancelled.message().into());
                }
                if let Some(ref b) = hw_plan.filter(|b| b.fits) {
                    let Some(mut options) = baseline_to_preset_options(b, card_rec.as_ref()) else {
                        return Err(ae_err);
                    };
                    apply_baseline_layout_guard(layout, &b.split, &mut options);
                    if options.is_empty() {
                        return Err(ae_err);
                    }
                    self.log("ae-plan could not plan this model on live hardware; applying hw-baseline fallback.");
                    ChosenPlan {
                        options,
                        unapplied: Vec::new(),
                        label: format!("hw-baseline:{}", layout.label()),
                        tg: None,
                        pp: None,
                    }
                } else {
                    return Err(ae_err);
                }
            }
        };

        if self.cancel.load(Ordering::SeqCst) {
            return Err(RunError::Cancelled.message().into());
        }
        // Defense-in-depth: re-check hands-off guards right before writing models.ini so a model
        // that became hand-tuned or a draft helper between enqueue and apply is never overwritten
        // (and fail closed if guard inspection itself errors).
        match self.protection_for(model, Some(path)).await {
            Ok(Some(protection)) => return Err(protection.reason().to_owned()),
            Err(err) => return Err(err.message().to_owned()),
            Ok(None) => {}
        }
        self.update(|job| set(job, "phase", JValue::from("apply")));
        let research = Arc::clone(&self.research);
        let budget_source = self.maint.inference_budget.clone();
        let answer = self
            .maint
            .apply_tuned_preset(
                model,
                &crate::model_maint::preset::Planned {
                    file: path.to_owned(),
                    revision,
                    models_root: self.settings.models_root.clone(),
                    models_prefix: self.settings.models_prefix.clone(),
                },
                &options,
                move || async move {
                    crate::model_state_routes::sizing_budget_via(&research, budget_source.as_ref())
                        .await
                },
            )
            .await;
        if answer.status != 200 {
            let message = wtf16::parse(&answer.body)
                .ok()
                .and_then(|b| b.get("error").as_str().map(str::to_owned))
                .unwrap_or_else(|| "The tuned settings could not be saved.".into());
            return Err(message);
        }
        let opt = |k: &str| {
            options
                .iter()
                .find(|(o, _)| *o == k)
                .map(|(_, v)| JValue::from(v.as_str()))
                .unwrap_or(JValue::Null)
        };
        let num = |v: Option<f64>| v.map_or(JValue::Null, JValue::Num);
        Ok(obj(vec![
            ("at", JValue::Num(now_ms())),
            ("version", JValue::from("autoengine-1")),
            ("file", JValue::from(path)),
            ("plan", JValue::from(plan_label.as_str())),
            ("context", opt("ctx-size")),
            ("kv", opt("cache-type-k")),
            ("ubatch", opt("ubatch-size")),
            ("spec", opt("spec-type")),
            ("generation", num(tg)),
            ("promptPerSecond", num(pp)),
            (
                "sampling",
                JValue::Obj(
                    options
                        .iter()
                        .filter(|(k, _)| {
                            matches!(*k, "temp" | "top-p" | "top-k" | "min-p" | "repeat-penalty")
                        })
                        .map(|(k, v)| ((*k).to_owned(), JValue::from(v.as_str())))
                        .collect(),
                ),
            ),
            (
                "unapplied",
                JValue::Arr(unapplied.iter().map(|u| JValue::from(u.name())).collect()),
            ),
        ]))
    }

    /// Configured local models root directory, if any.
    pub fn models_root(&self) -> Option<&std::path::Path> {
        self.settings.models_root.as_deref()
    }

    /// The untuned listing (`GET /api/models/autotune/untuned`): chat models with no autoengine
    /// tune recorded for their current file, excluding draft helpers and hand-tuned models (listed
    /// in `skipped` with reason), in router order. Fails closed if hands-off guards cannot be
    /// verified (never emits `skipsHandTuned: true` when verification fails).
    pub async fn untuned(&self) -> Result<JValue, &'static str> {
        let models = self.chat_models().await?;
        let batch_input: Vec<(String, Option<String>)> = models
            .iter()
            .map(|(id, p)| (id.clone(), Some(p.clone())))
            .collect();
        let classified = crate::autotune_guards::check_models_batch(
            &self.maint,
            self.settings.models_root.clone(),
            self.settings.models_prefix.clone(),
            batch_input,
        )
        .await
        .map_err(crate::autotune_guards::GuardError::message)?;
        let (mut todo, mut skipped) = (Vec::new(), Vec::new());
        let mut seen = std::collections::HashSet::new();
        for ((id, path), (_, protection)) in models.into_iter().zip(classified) {
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(protection) = protection {
                skipped.push(JValue::obj([
                    ("model", JValue::from(id.as_str())),
                    ("reason", JValue::from(protection.reason())),
                ]));
            } else if self.tuned_for(&id, &path) {
                skipped.push(JValue::obj([
                    ("model", JValue::from(id.as_str())),
                    ("reason", JValue::from(TUNED_REASON)),
                ]));
            } else {
                todo.push(JValue::from(id.as_str()));
            }
        }
        Ok(JValue::obj([
            ("models", JValue::Arr(todo)),
            ("skipped", JValue::Arr(skipped)),
            ("skipsHandTuned", JValue::Bool(true)),
        ]))
    }

    /// The facts the auto-tune routes ask for (what Node's `/internal/autotune-*` bridges gave).
    pub async fn bridge(&self, path: &str, ask: &JValue) -> (u16, JValue) {
        let (job, generation, starting, history) = {
            let st = self.st();
            (
                st.job.clone(),
                st.generation,
                st.starting,
                st.history.clone(),
            )
        };
        let token = self.token_of(generation);
        let status = job.get("status").clone();
        let present = matches!(job, JValue::Obj(_));
        let applied = |ok: bool, extra: Vec<(&str, JValue)>| {
            let mut pairs = vec![("applied", JValue::Bool(ok))];
            pairs.extend(extra);
            (if ok { 200 } else { 409 }, obj(pairs))
        };
        match path {
            "/internal/autotune-read/facts" => {
                let entries = autotune_runner::js::items(ask.get("keys"))
                    .iter()
                    .filter_map(|k| k.as_str())
                    .map(|k| {
                        let h = history
                            .iter()
                            .find(|(m, _)| m == k)
                            .map(|(_, h)| h.clone())
                            .unwrap_or_default();
                        obj(vec![
                            ("key", JValue::from(k)),
                            ("history", JValue::Arr(h)),
                            ("allowQ5Kv", JValue::Bool(false)),
                        ])
                    })
                    .collect();
                (
                    200,
                    obj(vec![
                        ("available", JValue::Bool(true)),
                        ("entries", JValue::Arr(entries)),
                        ("allowBelowQ5Kv", JValue::Bool(false)),
                        ("jobPresent", JValue::Bool(present)),
                        ("job", if present { job } else { JValue::Null }),
                    ]),
                )
            }
            "/internal/autotune-cancel/facts" => (
                200,
                obj(vec![
                    ("available", JValue::Bool(true)),
                    ("job", if present { job } else { JValue::Null }),
                    ("generation", JValue::from(token.as_str())),
                    ("token", JValue::from(token.as_str())),
                ]),
            ),
            "/internal/autotune-cancel/abort" => {
                if ask.get("token").as_str() != Some(token.as_str())
                    || status.as_str() != Some("running")
                {
                    return applied(false, vec![]);
                }
                self.cancel.store(true, Ordering::SeqCst);
                self.log("Cancel requested.");
                let st = self.st();
                let token = self.token_of(generation);
                // The route checks the generation it saw; the log line is not a new job.
                (
                    200,
                    obj(vec![
                        ("applied", JValue::Bool(true)),
                        ("generation", JValue::from(token.as_str())),
                        ("job", st.job.clone()),
                    ]),
                )
            }
            "/internal/autotune-clear/facts" => (
                200,
                obj(vec![
                    ("available", JValue::Bool(true)),
                    ("starting", JValue::Bool(starting)),
                    ("jobPresent", JValue::Bool(present)),
                    ("reloadPending", JValue::Bool(false)),
                    ("status", if present { status } else { JValue::Null }),
                    ("token", JValue::from(token.as_str())),
                ]),
            ),
            "/internal/autotune-clear/clear" => {
                let mut st = self.st();
                if ask.get("token").as_str() != Some(self.token_of(st.generation).as_str())
                    || st.starting
                    || st.job.get("status").as_str() == Some("running")
                {
                    return applied(false, vec![]);
                }
                st.job = JValue::Null;
                st.generation += 1;
                self.persist(&st);
                applied(true, vec![])
            }
            // No stage-wise resume and no KV floor setting with the autoengine (named difference).
            p if p.starts_with("/internal/autotune-resume/") => {
                (200, obj(vec![("available", JValue::Bool(false))]))
            }
            p if p.starts_with("/internal/autotune-settings/") => (
                200,
                obj(vec![
                    ("available", JValue::Bool(true)),
                    ("settingsAvailable", JValue::Bool(false)),
                ]),
            ),
            "/internal/autotune-untuned/facts" => {
                (200, obj(vec![("available", JValue::Bool(true))]))
            }
            _ => (404, error_body("Not found")),
        }
    }
}

fn apply_model_status(job: &mut JValue, model: &str, status: &str, entry: Option<&JValue>) {
    let mut models = match job.get("models") {
        JValue::Arr(a) => a.clone(),
        _ => Vec::new(),
    };
    for m in &mut models {
        if m.get("model").as_str() == Some(model) {
            set(m, "status", JValue::from(status));
            if let Some(e) = entry {
                set(m, "result", public_entry(e));
            }
        }
    }
    let done = models
        .iter()
        .filter(|m| m.get("status").as_str() == Some("passed"))
        .count();
    let total = models.len();
    set(job, "models", JValue::Arr(models));
    set(
        job,
        "queueProgress",
        obj(vec![
            ("done", JValue::Num(done as f64)),
            ("total", JValue::Num(total as f64)),
        ]),
    );
    if let Some(e) = entry {
        set(job, "result", public_entry(e));
    }
}

/// Returns the card's recommended sampling only when the card specifies at least one sampling
/// knob (avoiding synthetic `top-p = 1, top-k = 0, min-p = 0` when a card only states output
/// length or context). Shared between `autoengine_tune` and `autotune_deps::card_sampling_plan`.
pub(crate) fn card_recommended_sampling(
    card: &model_card_settings::CardSettings,
) -> Option<model_card_settings::Recommended> {
    use model_card_settings::Knob;
    if card.modes.is_empty() {
        return None;
    }
    let rec = card.recommended();
    let resolved = card.resolved(rec.mode);
    let has_sampling = [
        Knob::Temperature,
        Knob::TopP,
        Knob::TopK,
        Knob::MinP,
        Knob::RepetitionPenalty,
    ]
    .iter()
    .any(|k| resolved.contains_key(k));
    has_sampling.then_some(rec)
}

/// Reads and parses a model's stored card files from `<base>/<model>/` using atomic `O_NOFOLLOW`
/// opens (`openat` on a pinned `O_DIRECTORY | O_NOFOLLOW` dirfd on Unix), `fstat` regular-file
/// checks, and `Read::take(cap + 1)` bounded reads.
/// Shared between the default autoengine tuner and the fallback `autotune-runner` deps.
pub(crate) fn read_card_settings_from_dir(
    base: &Path,
    model: &str,
) -> Option<(model_card_settings::CardSettings, String)> {
    let ok = llamacpp_presets::model_name_ok(&model.encode_utf16().collect::<Vec<u16>>())
        && !model.contains('/')
        && !model.starts_with('.');
    if !ok {
        return None;
    }
    let dir = base.join(model);
    #[cfg(unix)]
    let read_file = {
        use rustix::fs::{open, openat, Mode, OFlags};
        let dir_fd = open(
            &dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        move |name: &str, cap: usize| -> Option<Vec<u8>> {
            use std::io::Read as _;
            let fd = openat(
                &dir_fd,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?;
            let file = std::fs::File::from(fd);
            let meta = file.metadata().ok()?;
            if !meta.is_file() || meta.len() > cap as u64 {
                return None;
            }
            let mut buf = Vec::new();
            file.take((cap as u64).saturating_add(1))
                .read_to_end(&mut buf)
                .ok()?;
            (buf.len() <= cap).then_some(buf)
        }
    };
    #[cfg(not(unix))]
    let read_file = {
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return None;
        }
        move |name: &str, cap: usize| -> Option<Vec<u8>> {
            use std::io::Read as _;
            let p = dir.join(name);
            let lmeta = std::fs::symlink_metadata(&p).ok()?;
            if !lmeta.is_file() || lmeta.len() > cap as u64 {
                return None;
            }
            let file = std::fs::File::open(&p).ok()?;
            let meta = file.metadata().ok()?;
            if !meta.is_file() || meta.len() > cap as u64 {
                return None;
            }
            let mut buf = Vec::new();
            file.take((cap as u64).saturating_add(1))
                .read_to_end(&mut buf)
                .ok()?;
            (buf.len() <= cap).then_some(buf)
        }
    };
    let revision = String::from_utf8(read_file("revision", 64)?).ok()?;
    let revision = revision.trim().to_owned();
    let files: Vec<Option<Vec<u8>>> = CARD_FILES
        .iter()
        .map(|(f, cap)| read_file(f, *cap))
        .collect();
    let quant_readme = read_file("quant_README.md", model_card_settings::MAX_CARD_BYTES);
    fn src<'a>(
        bytes: Option<&'a [u8]>,
        revision: &'a str,
    ) -> Option<model_card_settings::Source<'a>> {
        bytes.map(|b| model_card_settings::Source { bytes: b, revision })
    }
    let settings = model_card_settings::parse(&model_card_settings::Inputs {
        readme: src(files.first().and_then(Option::as_deref), &revision),
        generation_config: src(files.get(1).and_then(Option::as_deref), &revision),
        config: src(files.get(2).and_then(Option::as_deref), &revision),
        tokenizer_config: src(files.get(3).and_then(Option::as_deref), &revision),
        chat_template: src(files.get(4).and_then(Option::as_deref), &revision),
        quant_readme: src(quant_readme.as_deref(), &revision),
    });
    Some((settings, revision))
}

/// Converts the model management service's `/api/v1/hardware` JSON response into validated
/// `hw-baseline` [`HardwareFacts`] for persistent `models.ini` planning. Returns `None` when
/// unsupported, malformed, or out of bounds.
pub(crate) fn parse_live_hardware(raw: &serde_json::Value) -> Option<HardwareFacts> {
    if raw.get("supported") != Some(&serde_json::Value::Bool(true)) {
        return None;
    }
    let ram = raw.get("ram")?;
    let ram_total_mib = ram
        .get("totalMib")
        .and_then(serde_json::Value::as_u64)
        .filter(|&v| (1..=hw_baseline::MAX_RAM_MIB).contains(&v))?;
    let ram_free_mib = ram
        .get("usableForModelsMib")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| ram.get("availableMib").and_then(serde_json::Value::as_u64))
        .unwrap_or(0)
        .min(ram_total_mib);
    let devices: &[serde_json::Value] = match raw.get("devices") {
        None | Some(serde_json::Value::Null) => &[],
        Some(serde_json::Value::Array(arr)) => arr.as_slice(),
        Some(_) => return None,
    };
    if devices.len() > hw_baseline::MAX_GPUS {
        return None;
    }
    let mut gpus = Vec::with_capacity(devices.len());
    for (i, d) in devices.iter().enumerate() {
        let index = u32::try_from(i).ok()?;
        let vram_total_mib = d
            .get("vramTotalMib")
            .and_then(serde_json::Value::as_u64)
            .filter(|&v| v <= hw_baseline::MAX_VRAM_MIB)?;
        // Persistent `models.ini` presets are planned for a clean GPU envelope (router models are
        // unloaded before `apply_tuned_preset` reloads), matching `planner_hw_json`'s
        // `vram_total_mib`. `hw-baseline` already reserves its own OS/driver headroom
        // (`max(1024 MiB, 6% of total)`), so subtracting resident chat models' `vramUsedMib`
        // would poison saved presets when tuning while a model is loaded.
        let vram_free_mib = vram_total_mib;
        let pcie_gen = d
            .get("pcieGen")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u8::try_from(v).ok())
            .filter(|&g| g <= hw_baseline::MAX_PCIE_GEN)
            .unwrap_or(0);
        let pcie_width = d
            .get("pcieWidth")
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u8::try_from(v).ok())
            .filter(|&w| w <= hw_baseline::MAX_PCIE_WIDTH)
            .unwrap_or(0);
        gpus.push(GpuFacts {
            index,
            vram_total_mib,
            vram_free_mib,
            pcie_gen,
            pcie_width,
        });
    }
    let cpu_obj = raw.get("cpu");
    let cores = cpu_obj
        .and_then(|c| c.get("cores"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| (1..=hw_baseline::MAX_CPU_THREADS).contains(&v))
        .unwrap_or(8);
    let threads = cpu_obj
        .and_then(|c| c.get("threads"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| (1..=hw_baseline::MAX_CPU_THREADS).contains(&v))
        .unwrap_or_else(|| cores.saturating_mul(2).min(hw_baseline::MAX_CPU_THREADS))
        .max(cores);
    let cpu = CpuFacts {
        cores,
        threads,
        avx2: cpu_obj
            .and_then(|c| c.get("avx2"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        avx512: cpu_obj
            .and_then(|c| c.get("avx512"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        amx: cpu_obj
            .and_then(|c| c.get("amx"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        neon: cpu_obj
            .and_then(|c| c.get("neon"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    };
    let backends = if gpus.is_empty() {
        vec![Backend::Cpu]
    } else {
        vec![Backend::Vulkan, Backend::Cpu]
    };
    Some(HardwareFacts {
        gpus,
        ram_total_mib,
        ram_free_mib,
        cpu,
        engine: EngineFacts {
            build: "llamacpp".into(),
            backends,
            flash_attn: true,
            fit: true,
            mtp: true,
        },
    })
}

/// PCIe signaling rate (GT/s) and effective per-lane bandwidth (GB/s) for a PCIe generation
/// (matching `hw-baseline::lane_gbps` and `ae-plan::probe::lane_gbs`).
fn pcie_gen_rates(gen: u8) -> Option<(f64, f64)> {
    Some(match gen {
        1 => (2.5, 0.25),
        2 => (5.0, 0.5),
        3 => (8.0, 0.985),
        4 => (16.0, 1.969),
        5 => (32.0, 3.938),
        6 => (64.0, 7.563),
        7 => (128.0, 15.125),
        _ => return None,
    })
}

/// Builds an `ae-plan --hw` JSON document from live [`HardwareFacts`] so the planner sees the
/// real host's GPUs, VRAM, and RAM instead of the static hardcoded `planner-hw-gpu0.json`.
pub(crate) fn planner_hw_json(hw: &HardwareFacts, raw: &serde_json::Value) -> serde_json::Value {
    let raw_devices = raw.get("devices").and_then(serde_json::Value::as_array);
    let gpus: Vec<serde_json::Value> = hw
        .gpus
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let raw_dev = raw_devices.and_then(|a| a.get(i));
            let name = raw_dev
                .and_then(|d| d.get("name").or_else(|| d.get("id")))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .map_or_else(|| format!("gpu{}", g.index), str::to_owned);
            // Fallback PCIe link assumptions (Gen4 x8 = 16.0 GT/s, 15.75 GB/s) are used only
            // when `/api/v1/hardware` omits PCIe generation/width/rate fields.
            let pcie_width = if g.pcie_width > 0 { g.pcie_width } else { 8 };
            let (gen_gts, gen_lane_gbs) = pcie_gen_rates(g.pcie_gen).unwrap_or((16.0, 1.969));
            let pcie_gts = raw_dev
                .and_then(|d| d.get("pcieGts"))
                .and_then(serde_json::Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(gen_gts);
            let pcie_gbs = raw_dev
                .and_then(|d| d.get("pcieGbs"))
                .and_then(serde_json::Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or_else(|| (gen_lane_gbs * f64::from(pcie_width) * 100.0).round() / 100.0);
            serde_json::json!({
                "render": format!("renderD{}", 128u32.saturating_add(g.index)),
                "index": g.index,
                "pci": "",
                "device_id": "",
                "name": name,
                "vram_bytes": g.vram_total_mib.saturating_mul(1024 * 1024),
                "mem_bw_gbs": 224.0,
                "fp16_tflops": 85.0,
                "pcie_gts": pcie_gts,
                "pcie_width": pcie_width,
                "pcie_gbs": pcie_gbs,
                "pcie_meas_gbs": serde_json::Value::Null,
                "mem_bw_meas_gbs": serde_json::Value::Null,
            })
        })
        .collect();
    serde_json::json!({
        "gpus": gpus,
        "ram_total": hw.ram_total_mib.saturating_mul(1024 * 1024),
        "ram_available": hw.ram_free_mib.saturating_mul(1024 * 1024),
        "ram_bw_gbs": 76.8,
        "ram_bw_measured": false,
        "cpu_model": "live-host",
        "cpu_threads": hw.cpu.threads.max(hw.cpu.cores).max(1),
        "nvme_gbs": 1.1,
        "nvme_measured": false,
    })
}

/// Reads bounded GGUF header metadata and total file size (across all shards of a split model)
/// for a verified non-symlink model path under `root`.
pub(crate) fn gguf_model_facts(root: &Path, rel: &str) -> Option<ModelFacts> {
    let root = std::fs::canonicalize(root).ok()?;
    if Path::new(rel).is_absolute() || rel.split('/').any(|c| c == ".." || c.is_empty()) {
        return None;
    }
    let files: Vec<String> = match split_shards(rel) {
        Some((stem, total)) => (1..=total)
            .map(|i| format!("{stem}-{i:05}-of-{total:05}.gguf"))
            .collect(),
        None => vec![rel.to_owned()],
    };
    let mut total_bytes = 0u64;
    for f in &files {
        let full = root.join(f);
        let meta = std::fs::symlink_metadata(&full).ok()?;
        let inside = std::fs::canonicalize(&full).is_ok_and(|c| c.starts_with(&root));
        if !meta.is_file() || meta.len() == 0 || !inside {
            return None;
        }
        total_bytes = total_bytes.saturating_add(meta.len());
    }
    let first = root.join(files.first()?);
    let summary = gguf::summarize_file(&first).ok()?.to_string();
    let value: serde_json::Value = serde_json::from_str(&summary).ok()?;
    let model = value.get("model")?;
    let num = |k: &str| {
        model
            .get(k)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    let small = |k: &str| u32::try_from(num(k)).unwrap_or(0);
    let kv_heads = model.get("attention_head_count_kv").and_then(|v| {
        v.as_u64().or_else(|| {
            v.as_array()?
                .iter()
                .filter_map(serde_json::Value::as_u64)
                .max()
        })
    });
    let pattern = model
        .get("sliding_window_pattern")
        .and_then(serde_json::Value::as_array)
        .map(|a| a.iter().filter_map(serde_json::Value::as_bool).collect())
        .unwrap_or_default();
    let blocks = small("block_count");
    if blocks == 0 || total_bytes == 0 {
        return None;
    }
    Some(ModelFacts {
        arch: model
            .get("arch")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        quant: String::new(),
        file_bytes: total_bytes,
        params: 0,
        context_length: num("context_length"),
        embedding_length: num("embedding_length"),
        block_count: blocks,
        head_count: small("attention_head_count"),
        head_count_kv: u32::try_from(kv_heads.unwrap_or(0)).unwrap_or(0),
        key_length: num("key_length"),
        value_length: num("value_length"),
        key_length_swa: num("key_length_swa"),
        value_length_swa: num("value_length_swa"),
        sliding_window: num("sliding_window"),
        sliding_window_pattern: pattern,
        shared_kv_layers: small("shared_kv_layers"),
        full_attention_interval: small("full_attention_interval"),
        expert_count: small("expert_count"),
        expert_used_count: small("expert_used_count"),
        nextn_predict_layers: small("nextn_predict_layers"),
    })
}

/// Formats a decimal sampling knob with at most 3 fractional digits (`llamacpp_presets::Rule::Decimal`).
fn fmt_decimal(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}

/// Strips card-layout keys when `Layout::AllCards` degrades to a non-layer placement so a
/// single-card fallback never narrows a saved all-cards layout.
pub(crate) fn apply_baseline_layout_guard(
    layout: Layout,
    split: &Split,
    options: &mut Vec<(&'static str, String)>,
) {
    if layout == Layout::AllCards && !matches!(split, Split::Layer { .. }) {
        options.retain(|(k, _)| !LAYOUT_KEYS.contains(k));
    }
}

/// Translates a fitting `hw-baseline` [`Baseline`] (plus optional model-card recommended sampling)
/// into editable `llamacpp-presets` (`models.ini`) options.
/// Returns `None` if the baseline does not fit or requires `--no-kv-offload` on a GPU placement
/// (`!b.kv_on_gpu && !matches!(b.offload, Offload::Cpu)`), since `llamacpp-presets` cannot carry
/// `no-kv-offload` and omitting it would put both weights and KV on the GPU (risking OOM).
pub(crate) fn baseline_to_preset_options(
    b: &Baseline,
    card: Option<&model_card_settings::Recommended>,
) -> Option<Vec<(&'static str, String)>> {
    if !b.fits || (!b.kv_on_gpu && !matches!(b.offload, Offload::Cpu)) {
        return None;
    }
    let mut out = Vec::new();
    // Never clamp `< 2048` upward past a model's native context; omit `ctx-size` when below
    // `llamacpp_presets`' minimum (2048) so llama-server uses the model's native context.
    if b.ctx >= 2048 {
        out.push(("ctx-size", b.ctx.min(1_048_576).to_string()));
    }
    match &b.offload {
        Offload::Cpu => {
            out.push(("n-gpu-layers", "0".into()));
            out.push(("n-cpu-moe", String::new()));
        }
        Offload::Full { n_gpu_layers } | Offload::Partial { n_gpu_layers } => {
            out.push(("n-gpu-layers", (*n_gpu_layers).min(999).to_string()));
            out.push(("n-cpu-moe", String::new()));
        }
        Offload::Experts {
            n_gpu_layers,
            n_cpu_moe,
        } => {
            out.push(("n-gpu-layers", (*n_gpu_layers).min(999).to_string()));
            out.push(("n-cpu-moe", (*n_cpu_moe).min(999).to_string()));
        }
    }
    match &b.split {
        Split::None => {
            out.push(("split-mode", String::new()));
            out.push(("main-gpu", String::new()));
            out.push(("tensor-split", String::new()));
        }
        Split::Single { main_gpu } => {
            out.push(("split-mode", "none".into()));
            out.push(("main-gpu", (*main_gpu).min(15).to_string()));
            out.push(("tensor-split", String::new()));
        }
        Split::Layer {
            main_gpu,
            tensor_split,
        } => {
            out.push(("split-mode", "layer".into()));
            out.push(("main-gpu", (*main_gpu).min(15).to_string()));
            let max_share = tensor_split.iter().copied().max().unwrap_or(0);
            let scale = if max_share > 100_000 {
                max_share.div_ceil(100_000)
            } else {
                1
            };
            let shares: Vec<String> = tensor_split
                .iter()
                .take(16)
                .map(|&v| {
                    if v == 0 {
                        "0".to_owned()
                    } else {
                        (v / scale).clamp(1, 100_000).to_string()
                    }
                })
                .collect();
            out.push(("tensor-split", shares.join(",")));
        }
    }
    out.push(("flash-attn", if b.flash_attn { "on" } else { "off" }.into()));
    out.push(("cache-type-k", b.kv_type.as_str().into()));
    out.push(("cache-type-v", b.kv_type.as_str().into()));
    out.push(("batch-size", b.batch.clamp(32, 8192).to_string()));
    out.push(("ubatch-size", b.ubatch.clamp(32, 8192).to_string()));
    out.push(("threads", b.threads.clamp(1, 512).to_string()));
    if let Some(m) = &b.mtp {
        out.push(("spec-type", "draft-mtp".into()));
        out.push(("spec-draft-n-max", m.draft_n_max.clamp(1, 32).to_string()));
    }
    if let Some(r) = card {
        if let Some(t) = r
            .temperature
            .filter(|t| t.is_finite() && (0.0..=2.0).contains(t))
        {
            out.push(("temp", fmt_decimal(t)));
        }
        if r.top_p.is_finite() && (0.0..=1.0).contains(&r.top_p) {
            out.push(("top-p", fmt_decimal(r.top_p)));
        }
        if r.top_k <= 100_000 {
            out.push(("top-k", r.top_k.to_string()));
        }
        if r.min_p.is_finite() && (0.0..=1.0).contains(&r.min_p) {
            out.push(("min-p", fmt_decimal(r.min_p)));
        }
        if let Some(p) = r
            .repeat_penalty
            .filter(|p| p.is_finite() && (0.0..=3.0).contains(p))
        {
            out.push(("repeat-penalty", fmt_decimal(p)));
        }
    }
    Some(out)
}

/// RAII guard for a temporary live hardware JSON file passed to `ae-plan --hw`.
struct TempHwFile(PathBuf);

impl TempHwFile {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempHwFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn write_temp_hw(state_file: &Path, doc: &serde_json::Value) -> Option<TempHwFile> {
    let dir = state_file.parent()?;
    let mut rnd = [0u8; 8];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut rnd);
    let tag: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
    let path = dir.join(format!(".autoengine-live-hw-{tag}.json"));
    let text = serde_json::to_string(doc).ok()?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path).ok()?;
    if std::io::Write::write_all(&mut file, text.as_bytes()).is_err() {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some(TempHwFile(path))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod tests {
    use super::*;

    fn queued_job(models: &[&str]) -> JValue {
        obj(vec![
            (
                "models",
                JValue::Arr(
                    models
                        .iter()
                        .map(|m| {
                            obj(vec![
                                ("model", JValue::from(*m)),
                                ("status", JValue::from("queued")),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "queueProgress",
                obj(vec![
                    ("done", JValue::Num(0.0)),
                    ("total", JValue::Num(models.len() as f64)),
                ]),
            ),
        ])
    }

    fn progress(job: &JValue) -> (Option<f64>, Option<f64>) {
        let p = job.get("queueProgress");
        (p.get("done").as_num(), p.get("total").as_num())
    }

    #[test]
    fn single_model_job_counts_only_a_passed_result() {
        let mut passed = queued_job(&["alpha"]);
        assert_eq!(progress(&passed), (Some(0.0), Some(1.0)));
        let entry = obj(vec![("plan", JValue::from("autoengine:test"))]);
        apply_model_status(&mut passed, "alpha", "passed", Some(&entry));
        assert_eq!(progress(&passed), (Some(1.0), Some(1.0)));

        let mut failed = queued_job(&["alpha"]);
        apply_model_status(&mut failed, "alpha", "failed", None);
        assert_eq!(progress(&failed), (Some(0.0), Some(1.0)));
    }

    #[test]
    fn bulk_job_counts_passed_models_and_never_counts_failures() {
        let mut job = queued_job(&["first", "second", "third"]);
        let entry = obj(vec![("plan", JValue::from("autoengine:test"))]);
        assert_eq!(progress(&job), (Some(0.0), Some(3.0)));
        apply_model_status(&mut job, "first", "failed", None);
        assert_eq!(progress(&job), (Some(0.0), Some(3.0)));
        apply_model_status(&mut job, "second", "passed", Some(&entry));
        assert_eq!(progress(&job), (Some(1.0), Some(3.0)));
        apply_model_status(&mut job, "third", "failed", None);
        assert_eq!(progress(&job), (Some(1.0), Some(3.0)));
    }

    #[test]
    fn parse_live_hardware_maps_multicard_and_rejects_unsupported() {
        let raw = serde_json::json!({
            "supported": true,
            "devices": [
                {"index": 0, "id": "card0", "vramTotalMib": 24576, "vramUsedMib": 512, "pcieGen": 4, "pcieWidth": 16},
                {"index": 1, "id": "card1", "vramTotalMib": 24576, "vramUsedMib": 1024, "pcieGen": 4, "pcieWidth": 16}
            ],
            "ram": {
                "totalMib": 131072,
                "availableMib": 98304,
                "usableForModelsMib": 102400,
                "otherServicesKnown": true
            },
            "cpu": {"cores": 16, "threads": 32, "avx2": true}
        });
        let hw = parse_live_hardware(&raw).expect("valid multi-card live hw");
        assert_eq!(hw.gpus.len(), 2);
        assert_eq!(hw.gpus[0].vram_total_mib, 24576);
        // Planning capacity uses total VRAM (clean GPU envelope; resident models unloaded on apply).
        assert_eq!(hw.gpus[0].vram_free_mib, 24576);
        assert_eq!(hw.gpus[1].vram_free_mib, 24576);
        assert_eq!(hw.ram_total_mib, 131072);
        assert_eq!(hw.ram_free_mib, 102400);
        assert_eq!((hw.cpu.cores, hw.cpu.threads), (16, 32));
        assert!(hw.engine.backends.contains(&Backend::Vulkan));

        // Unsupported (even with full ram/devices payload), malformed non-array devices, or
        // missing RAM fails closed to None.
        let mut unsupported = raw.clone();
        unsupported["supported"] = serde_json::json!(false);
        assert!(parse_live_hardware(&unsupported).is_none());
        assert!(parse_live_hardware(&serde_json::json!({"supported": false})).is_none());
        assert!(parse_live_hardware(
            &serde_json::json!({"supported": true, "ram": {"totalMib": 0}})
        )
        .is_none());
        for bad_devices in [
            serde_json::json!("corrupted"),
            serde_json::json!({"index": 0}),
            serde_json::json!(42),
            serde_json::json!(true),
        ] {
            let mut bad = raw.clone();
            bad["devices"] = bad_devices;
            assert!(
                parse_live_hardware(&bad).is_none(),
                "non-array devices must fail closed"
            );
        }
    }

    #[test]
    fn resident_model_vram_usage_does_not_poison_persistent_plan() {
        // 16 GiB GPU with a 14.5 GiB chat model currently resident at tune time.
        let raw = serde_json::json!({
            "supported": true,
            "devices": [
                {"index": 0, "id": "card0", "name": "GPU-16G", "vramTotalMib": 16384, "vramUsedMib": 14848, "pcieGen": 4, "pcieWidth": 16}
            ],
            "ram": {"totalMib": 65536, "availableMib": 49152, "usableForModelsMib": 49152},
            "cpu": {"cores": 16, "threads": 32, "avx2": true}
        });
        let hw = parse_live_hardware(&raw).expect("valid hw");
        let doc = planner_hw_json(&hw, &raw);
        assert_eq!(hw.gpus[0].vram_total_mib, 16384);
        assert_eq!(hw.gpus[0].vram_free_mib, 16384);
        assert_eq!(doc["gpus"][0]["vram_bytes"], 16384u64 * 1024 * 1024);

        // 10 GB model with 131072 native context must stay fully on GPU with healthy context
        // instead of collapsing to n-gpu-layers = 0 or crushing --ctx.
        let model = ModelFacts {
            arch: "unknown-9b".into(),
            quant: "Q8_0".into(),
            file_bytes: 10_000_000_000,
            context_length: 131_072,
            embedding_length: 4096,
            block_count: 32,
            head_count: 32,
            head_count_kv: 4,
            key_length: 128,
            value_length: 128,
            full_attention_interval: 4,
            ..ModelFacts::default()
        };
        let b = baseline_for(&hw, &model, None, BaselineMode::Auto, None);
        assert!(b.fits, "{b:?}");
        assert_eq!(b.offload, Offload::Full { n_gpu_layers: 33 });
        assert!(b.ctx >= hw_baseline::TARGET_CTX, "got ctx {}", b.ctx);
        let opts = baseline_to_preset_options(&b, None).expect("applicable baseline");
        assert!(opts.iter().any(|(k, v)| *k == "n-gpu-layers" && v == "33"));
        assert!(!opts.iter().any(|(k, v)| *k == "n-gpu-layers" && v == "0"));
    }

    #[test]
    fn planner_hw_json_reflects_live_multicard_and_heterogeneous_pcie() {
        let raw = serde_json::json!({
            "supported": true,
            "devices": [
                {"index": 0, "id": "card0", "name": "RX 7900 XTX", "vramTotalMib": 24576, "vramUsedMib": 0, "pcieGen": 4, "pcieWidth": 16},
                {"index": 1, "id": "card1", "name": "Arc B50", "vramTotalMib": 16384, "vramUsedMib": 0, "pcieGen": 4, "pcieWidth": 4},
                {"index": 2, "id": "card2", "name": "DefaultPCIe", "vramTotalMib": 16384, "vramUsedMib": 0}
            ],
            "ram": {"totalMib": 131072, "usableForModelsMib": 110000}
        });
        let hw = parse_live_hardware(&raw).expect("valid hw");
        let doc = planner_hw_json(&hw, &raw);
        let gpus = doc["gpus"].as_array().expect("gpus array");
        assert_eq!(gpus.len(), 3);
        assert_eq!(gpus[0]["name"], "RX 7900 XTX");
        assert_eq!(gpus[0]["vram_bytes"], 24576u64 * 1024 * 1024);
        assert_eq!(gpus[0]["pcie_gts"], 16.0);
        assert_eq!(gpus[0]["pcie_width"], 16);
        assert_eq!(gpus[0]["pcie_gbs"], 31.5);
        assert_eq!(gpus[1]["index"], 1);
        assert_eq!(gpus[1]["pcie_gts"], 16.0);
        assert_eq!(gpus[1]["pcie_width"], 4);
        assert_eq!(gpus[1]["pcie_gbs"], 7.88);
        // Absent PCIe fields fall back cleanly to Gen4 x8 (16.0 GT/s, 15.75 GB/s).
        assert_eq!(gpus[2]["pcie_gts"], 16.0);
        assert_eq!(gpus[2]["pcie_width"], 8);
        assert_eq!(gpus[2]["pcie_gbs"], 15.75);
        assert_eq!(doc["ram_total"], 131072u64 * 1024 * 1024);
        assert_eq!(doc["ram_available"], 110000u64 * 1024 * 1024);
        assert_ne!(gpus[0]["name"], "Arc Pro B50");
    }

    #[test]
    fn baseline_to_preset_options_passes_llamacpp_presets_validation_for_multicard_128k() {
        let hw = HardwareFacts {
            gpus: vec![
                GpuFacts {
                    index: 0,
                    vram_total_mib: 140_000,
                    vram_free_mib: 135_000,
                    pcie_gen: 5,
                    pcie_width: 16,
                },
                GpuFacts {
                    index: 1,
                    vram_total_mib: 140_000,
                    vram_free_mib: 135_000,
                    pcie_gen: 5,
                    pcie_width: 16,
                },
            ],
            ram_total_mib: 256 * 1024,
            ram_free_mib: 200 * 1024,
            cpu: CpuFacts {
                cores: 32,
                threads: 64,
                avx2: true,
                ..CpuFacts::default()
            },
            engine: EngineFacts {
                build: "llamacpp".into(),
                backends: vec![Backend::Vulkan, Backend::Cpu],
                flash_attn: true,
                fit: true,
                mtp: true,
            },
        };
        let model = ModelFacts {
            arch: "nemotron-custom".into(),
            quant: "Q4_K_M".into(),
            file_bytes: 160_000_000_000,
            context_length: 262_144,
            embedding_length: 8192,
            block_count: 80,
            head_count: 64,
            head_count_kv: 8,
            key_length: 128,
            value_length: 128,
            full_attention_interval: 4,
            nextn_predict_layers: 1,
            ..ModelFacts::default()
        };
        let b = baseline_for(&hw, &model, None, BaselineMode::AllGpus, None);
        assert!(b.fits, "{b:?}");
        assert!(b.ctx >= hw_baseline::TARGET_CTX, "{}", b.ctx);

        let rev = "0123456789abcdef0123456789abcdef01234567";
        let card = model_card_settings::parse(&model_card_settings::Inputs {
            generation_config: Some(model_card_settings::Source {
                bytes: br#"{"temperature": 0.7, "top_p": 0.92, "top_k": 40, "min_p": 0.02, "repetition_penalty": 1.05}"#,
                revision: rev,
            }),
            ..Default::default()
        });
        let rec = card.recommended();
        let options = baseline_to_preset_options(&b, Some(&rec)).expect("applicable baseline");
        assert!(options
            .iter()
            .any(|(k, v)| *k == "split-mode" && v == "layer"));
        assert!(options.iter().any(|(k, v)| *k == "temp" && v == "0.7"));
        assert!(options.iter().any(|(k, v)| *k == "top-k" && v == "40"));
        // Every non-empty option must be accepted by llamacpp_presets::field + valid.
        for (k, v) in &options {
            let key_u16: Vec<u16> = k.encode_utf16().collect();
            let field = llamacpp_presets::field(&key_u16)
                .unwrap_or_else(|| panic!("unknown preset field {k}"));
            if !v.is_empty() {
                let val_u16: Vec<u16> = v.encode_utf16().collect();
                assert!(
                    llamacpp_presets::valid(field, &val_u16),
                    "invalid preset value {k} = {v}"
                );
            }
        }
    }

    #[test]
    fn baseline_to_preset_options_refuses_gpu_plan_with_kv_in_ram() {
        // Tiny GPU (3072 MiB -> usable 2048 MiB -> gpu_total = 1280 MiB -> kv_room = 640 MiB)
        // with a huge-KV model so half-GPU cannot hold MIN_CTX KV and hw-baseline puts KV in RAM
        // (kv_on_gpu = false) while offloading layers onto GPU.
        let hw = HardwareFacts {
            gpus: vec![GpuFacts {
                index: 0,
                vram_total_mib: 3072,
                vram_free_mib: 3072,
                pcie_gen: 4,
                pcie_width: 16,
            }],
            ram_total_mib: 64 * 1024,
            ram_free_mib: 56 * 1024,
            cpu: CpuFacts {
                cores: 16,
                threads: 32,
                avx2: true,
                ..CpuFacts::default()
            },
            engine: EngineFacts {
                build: "llamacpp".into(),
                backends: vec![Backend::Vulkan, Backend::Cpu],
                flash_attn: false,
                fit: false,
                mtp: false,
            },
        };
        let model = ModelFacts {
            arch: "heavy-kv".into(),
            quant: "Q4_K_M".into(),
            file_bytes: 12_000_000_000,
            context_length: 32_768,
            embedding_length: 8192,
            block_count: 80,
            head_count: 64,
            head_count_kv: 32,
            key_length: 128,
            value_length: 128,
            ..ModelFacts::default()
        };
        let b = baseline_for(&hw, &model, None, BaselineMode::Auto, None);
        assert!(b.fits, "{b:?}");
        assert!(!b.kv_on_gpu, "expected kv_on_gpu == false, got {b:?}");
        assert!(
            !matches!(b.offload, Offload::Cpu),
            "expected GPU offload, got {b:?}"
        );
        assert!(
            baseline_to_preset_options(&b, None).is_none(),
            "must refuse GPU offload when kv_on_gpu is false"
        );

        // CPU-only placement with kv_on_gpu == false is safe and accepted.
        let mut cpu_hw = hw;
        cpu_hw.gpus.clear();
        let b_cpu = baseline_for(&cpu_hw, &model, None, BaselineMode::Auto, None);
        assert!(b_cpu.fits && !b_cpu.kv_on_gpu && matches!(b_cpu.offload, Offload::Cpu));
        assert!(baseline_to_preset_options(&b_cpu, None).is_some());
    }

    #[test]
    fn baseline_layout_guard_and_small_native_ctx_handled_safely() {
        // Model with native context < 2048 must NEVER clamp ctx-size upward to 2048.
        let hw = HardwareFacts {
            gpus: vec![GpuFacts {
                index: 0,
                vram_total_mib: 16 * 1024,
                vram_free_mib: 16 * 1024,
                pcie_gen: 4,
                pcie_width: 16,
            }],
            ram_total_mib: 64 * 1024,
            ram_free_mib: 48 * 1024,
            cpu: CpuFacts {
                cores: 16,
                threads: 32,
                avx2: true,
                ..CpuFacts::default()
            },
            engine: EngineFacts {
                build: "llamacpp".into(),
                backends: vec![Backend::Vulkan, Backend::Cpu],
                flash_attn: true,
                fit: true,
                mtp: false,
            },
        };
        let small_ctx_model = ModelFacts {
            arch: "tiny-ctx".into(),
            quant: "Q8_0".into(),
            file_bytes: 1_500_000_000,
            context_length: 1024,
            embedding_length: 2048,
            block_count: 16,
            head_count: 16,
            head_count_kv: 4,
            key_length: 128,
            value_length: 128,
            ..ModelFacts::default()
        };
        let b = baseline_for(&hw, &small_ctx_model, None, BaselineMode::AllGpus, None);
        assert!(b.fits, "{b:?}");
        assert_eq!(b.ctx, 1024);
        assert_eq!(b.split, Split::Single { main_gpu: 0 });
        let mut opts = baseline_to_preset_options(&b, None).expect("applicable");
        assert!(
            !opts.iter().any(|(k, _)| *k == "ctx-size"),
            "must omit ctx-size when native ctx < 2048: {opts:?}"
        );

        // Layout::AllCards degrading to Split::Single must strip LAYOUT_KEYS.
        apply_baseline_layout_guard(Layout::AllCards, &b.split, &mut opts);
        for key in LAYOUT_KEYS {
            assert!(
                !opts.iter().any(|(k, _)| *k == key),
                "expected {key} stripped when AllCards degrades to Single: {opts:?}"
            );
        }
    }

    #[test]
    fn card_recommended_sampling_skips_output_only_cards() {
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let output_only = model_card_settings::parse(&model_card_settings::Inputs {
            readme: Some(model_card_settings::Source {
                bytes: b"We recommend an output length of 4,096 tokens.",
                revision: rev,
            }),
            ..Default::default()
        });
        assert!(!output_only.modes.is_empty());
        assert_eq!(output_only.recommended().max_output_tokens, Some(4096));
        assert!(
            card_recommended_sampling(&output_only).is_none(),
            "card with only max_output_tokens must not synthesize sampling defaults"
        );
    }

    #[test]
    fn read_card_settings_from_dir_reads_unknown_family_and_refuses_symlinks_and_oversized() {
        let dir = tempfile::tempdir().unwrap();
        let model = "Nemotron-Custom-70B-Q4_K_M";
        let mdir = dir.path().join(model);
        std::fs::create_dir_all(&mdir).unwrap();
        std::fs::write(
            mdir.join("revision"),
            "abcdef0123456789abcdef0123456789abcdef01\n",
        )
        .unwrap();
        std::fs::write(
            mdir.join("generation_config.json"),
            r#"{"temperature": 0.65, "top_p": 0.9, "top_k": 50}"#,
        )
        .unwrap();
        let (card, rev) = read_card_settings_from_dir(dir.path(), model).expect("card parsed");
        assert_eq!(rev, "abcdef0123456789abcdef0123456789abcdef01");
        assert_eq!(card.recommended().temperature, Some(0.65));
        assert_eq!(card.recommended().top_k, 50);

        // Path traversal & symlinked model directory are refused.
        assert!(read_card_settings_from_dir(dir.path(), "../escape").is_none());
        let link = dir.path().join("Symlinked-Model");
        std::os::unix::fs::symlink(&mdir, &link).unwrap();
        assert!(read_card_settings_from_dir(dir.path(), "Symlinked-Model").is_none());

        // Symlinked file inside a real model directory is refused via O_NOFOLLOW.
        let sym_model = "Symlinked-File-Model";
        let sdir = dir.path().join(sym_model);
        std::fs::create_dir_all(&sdir).unwrap();
        std::fs::write(
            sdir.join("revision"),
            "abcdef0123456789abcdef0123456789abcdef01\n",
        )
        .unwrap();
        let secret = dir.path().join("outside-gen.json");
        std::fs::write(&secret, r#"{"temperature": 0.11, "top_k": 7}"#).unwrap();
        std::os::unix::fs::symlink(&secret, sdir.join("generation_config.json")).unwrap();
        let (scard, _) = read_card_settings_from_dir(dir.path(), sym_model)
            .expect("dir ok without symlinked file");
        assert!(
            card_recommended_sampling(&scard).is_none(),
            "symlinked generation_config.json must be refused"
        );

        // Oversized revision (> 64 bytes) fails closed to None.
        let big_model = "Oversized-Rev-Model";
        let bdir = dir.path().join(big_model);
        std::fs::create_dir_all(&bdir).unwrap();
        std::fs::write(bdir.join("revision"), "a".repeat(128)).unwrap();
        assert!(read_card_settings_from_dir(dir.path(), big_model).is_none());
    }
}
