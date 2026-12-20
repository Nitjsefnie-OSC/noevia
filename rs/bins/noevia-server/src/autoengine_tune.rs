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
use js_json::{wtf16, JValue};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

pub struct Tuner {
    maint: Arc<Maint>,
    research: Arc<crate::research_routes::Research>,
    settings: Settings,
    state_file: PathBuf,
    st: Mutex<State>,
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
    let settings = Settings::from_lookup(get);
    // The hardware document and the rules ship as files (the web host is not the inference host:
    // the planner must never probe it).
    let installed = settings.bin.is_file()
        && settings.hw.as_deref().is_some_and(Path::is_file)
        && settings.rules.as_deref().is_some_and(Path::is_file);
    if !installed {
        // Not shipped on this server yet: the trial runner answers instead (config.rs), never Node.
        eprintln!("[autotune] the autoengine planner is not installed; the trial runner answers auto-tune");
        return None;
    }
    let dir = maint.data_dir.clone()?;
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

    /// Chat models the router lists: `(id, model file path, loaded)`, the system model excluded.
    async fn chat_models(&self) -> Result<Vec<(String, String)>, &'static str> {
        Ok(self.listed_models().await?.0)
    }

    /// The router's chat models `(id, model file path)`, and the system routing models it lists.
    async fn listed_models(&self) -> Result<(Vec<(String, String)>, Vec<String>), &'static str> {
        let router = self
            .maint
            .router
            .as_ref()
            .ok_or("The model server is not responding.")?;
        let reply = router
            .models(None)
            .await
            .map_err(|_| "The model server is not responding.")?;
        let rows = reply
            .body
            .as_ref()
            .and_then(|b| b.get("data"))
            .and_then(serde_json::Value::as_array)
            .ok_or("The model server is not responding.")?;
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
                let q: Vec<_> = models
                    .into_iter()
                    .filter(|(id, path)| !self.tuned_for(id, path))
                    .take(MAX_QUEUE)
                    .collect();
                if q.is_empty() {
                    Err((
                        409,
                        "All configured chat models already have current tunes.",
                    ))
                } else {
                    Ok(q)
                }
            }
            Ok((models, _)) => match models.into_iter().find(|(id, _)| *id == model) {
                Some(m) => Ok(vec![m]),
                None => Err((400, "Choose a configured chat model.")),
            },
        };
        let queue = match queue {
            Ok(q) => q,
            Err((status, message)) => return (status, error_body(message)),
        };
        if !self.settings.bin.is_file() || !self.settings.hw.as_deref().is_some_and(Path::is_file) {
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

    /// The queue's items for the download records: those whose model the router lists.
    pub async fn queue(
        &self,
        records: &[serde_json::Value],
    ) -> Result<Vec<serde_json::Value>, &'static str> {
        let models = self.chat_models().await?;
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

    /// Reads the model's card files, if the download stored them (bounded, no symlinks).
    fn card(&self, model: &str) -> Option<model_card_settings::Recommended> {
        let dir = self.card_dir(model)?;
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return None;
        }
        let read = |p: &Path, cap: usize| -> Option<Vec<u8>> {
            let meta = std::fs::symlink_metadata(p).ok()?;
            if !meta.is_file() || meta.len() > cap as u64 {
                return None;
            }
            std::fs::read(p).ok().filter(|b| b.len() <= cap)
        };
        let revision = String::from_utf8(read(&dir.join("revision"), 64)?).ok()?;
        let revision = revision.trim().to_owned();
        let files: Vec<Option<Vec<u8>>> = CARD_FILES
            .iter()
            .map(|(f, cap)| read(&dir.join(f), *cap))
            .collect();
        let src = |i: usize| {
            files
                .get(i)
                .and_then(Option::as_deref)
                .map(|bytes| model_card_settings::Source {
                    bytes,
                    revision: &revision,
                })
        };
        let card = model_card_settings::parse(&model_card_settings::Inputs {
            readme: src(0),
            generation_config: src(1),
            config: src(2),
            tokenizer_config: src(3),
            chat_template: src(4),
            quant_readme: None,
        });
        Some(card.recommended())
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
        let cmd = PlanCommand {
            bin: self.settings.bin.clone(),
            gguf,
            hw: self.settings.hw.clone(),
            rules: self.settings.rules.clone(),
            images: self.settings.images.clone(),
            ctx: None,
            models_root: self.settings.models_root.clone(),
        };
        let (timeout, cancel) = (self.settings.timeout, Arc::clone(&self.cancel));
        let text = tokio::task::spawn_blocking(move || {
            run_plan(&cmd, timeout, &|| cancel.load(Ordering::SeqCst))
        })
        .await
        .map_err(|_| RunError::Failed(None).message().to_owned())?
        .map_err(|e| e.message().to_owned())?;
        let plan = Plan::parse(&text).map_err(|e| e.message().to_owned())?;
        let layout = self.st().layout;
        let max_devices = (layout == Layout::OneCard).then_some(1);
        let chosen = plan
            .choose_within(max_devices)
            .ok_or_else(|| plan.refusal().to_owned())?
            .clone();
        let card = self.card(model);
        let (mut options, unapplied) = preset_options(&chosen, card.as_ref(), None);
        if layout == Layout::AllCards && chosen.devices.len() <= 1 {
            options.retain(|(k, _)| !LAYOUT_KEYS.contains(k));
        }
        if options.is_empty() {
            return Err("The tuning engine's plan has nothing this server can apply.".into());
        }
        if self.cancel.load(Ordering::SeqCst) {
            return Err(RunError::Cancelled.message().into());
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
            ("plan", JValue::from(format!("autoengine:{}", chosen.label))),
            ("context", opt("ctx-size")),
            ("kv", opt("cache-type-k")),
            ("ubatch", opt("ubatch-size")),
            ("spec", opt("spec-type")),
            ("generation", num(chosen.tg)),
            ("promptPerSecond", num(chosen.pp)),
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

    /// The untuned listing (`GET /api/models/autotune/untuned`): chat models with no autoengine
    /// tune recorded for their current file, in router order.
    pub async fn untuned(&self) -> Result<JValue, &'static str> {
        let models = self.chat_models().await?;
        let (mut todo, mut skipped) = (Vec::new(), Vec::new());
        for (id, path) in models {
            if self.tuned_for(&id, &path) {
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

#[cfg(test)]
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
}
