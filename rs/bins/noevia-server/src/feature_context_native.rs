//! The front's own feature runtime context (sbstndalton/noevia-rs#2986). Until now only Node's
//! feature runtime (core server/feature-runtime.cjs) registered the context through the private
//! store's `/v1/features/context`, so with Node stopped `GET /api/features`, `/api/admin/features`
//! and `/api/chat-vault-mirror/preferences` answered 503 `FEATURE_RUNTIME_CONTEXT_UNAVAILABLE`
//! for good. Here the front computes the same two inputs Node sends and registers them itself
//! with the SAME [`Controller`] (same checks, same `startup::initialize`):
//!
//! * boot facts, as core features.cjs `createReadOnlyFeatures(...).bootFacts`: the parsed feature
//!   environment, the restart features' start values (diaryMcpWrite, kiwix), the browser fact
//!   (rust-browser-executor.cjs / `browserRuntimeReason`), the code sandbox fact
//!   (`codeSandboxReason`) and TRUST_PROXY;
//! * the snapshot, as feature-runtime.cjs `createContextCollector().collect()`: the decision and
//!   machines fingerprints and the decision service's availability
//!   (decision-settings.cjs `unavailable('choice')`, system-one-router.cjs `configuration`).
//!
//! Node keeps priority: the front registers only when no Node session registered or renewed
//! within one lease (15 s), and only after [`GRACE`] from its own start; a Node registration
//! preempts the front's session (lifecycle.rs `register_native`). So with Node on nothing
//! changes, and with Node stopped the routes answer again one grace period after start.
//!
//! Fails closed: a fact the front cannot tell exactly (Playwright installed, where only Node can
//! say whether its Chromium exists) leaves the producer idle, and every tick that cannot read the store
//! registers nothing. No switch: the behaviour with Node answering is unchanged. Logs are fixed,
//! secret-free lines on state changes only.
use crate::decision_settings_routes::{
    js_trim, machine_url_for, parse_service_url, parse_service_url_in, saved, view, Deployment,
};
use crate::App;
use server_account::feature_context::{
    source_fingerprint, startup, BootFacts, BrowserFact, Cancellation, ChoiceReason, ContextSource,
    Control, Controller, Registration, Reply, Snapshot, Uuid,
};
use server_features::Feature;
use server_store::{Reader, StoreError, Writer};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// How long after the front's start it leaves the slot to Node before registering itself.
pub const GRACE: Duration = Duration::from_secs(20);
/// Node's maintenance interval (feature-runtime.cjs `maintain`): one renew per 5 s, 15 s lease.
pub const TICK: Duration = Duration::from_secs(5);
/// Where the image keeps Node's server (Dockerfile: /app/server/index.cjs).
pub const NODE_SERVER_DIR: &str = "/app/server";

/// Why the front cannot produce the context itself (fixed texts, never a value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Idle {
    /// Playwright is installed: only Node can tell whether its Chromium is there.
    PlaywrightPresent,
}
impl Idle {
    pub const fn text(self) -> &'static str {
        match self {
            Self::PlaywrightPresent => "Playwright is installed, its Chromium is Node's to tell",
        }
    }
}

/// The environment the facts read, captured once at start (Node reads it once too).
#[derive(Clone, Debug)]
pub struct Env {
    rust_browser: bool,
    browser_engine: bool,
    code_endpoint: bool,
    trust_proxy: bool,
    system_one_url: String,
    node_path: Option<String>,
    home: Option<String>,
}
impl Env {
    pub fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Self {
        let set = |key: &str| get(key).is_some_and(|v| !js_trim(&v).is_empty());
        Self {
            // rust-browser-executor.cjs: `env.NOEVIA_RUST_BROWSER === '1'`.
            rust_browser: get("NOEVIA_RUST_BROWSER").as_deref() == Some("1"),
            // `String(env.NOEVIA_BROWSER_ENGINE || '').trim()` non-empty.
            browser_engine: set("NOEVIA_BROWSER_ENGINE"),
            // features.cjs codeSandboxReason: `String(env.CODE_HARNESS_ENDPOINT || '').trim()`.
            code_endpoint: set("CODE_HARNESS_ENDPOINT"),
            // features.cjs nativeClientAuth: `env.TRUST_PROXY === 'true'`.
            trust_proxy: get("TRUST_PROXY").as_deref() == Some("true"),
            system_one_url: get("COWORK_SYSTEM_ONE_URL").unwrap_or_default(),
            node_path: get("NODE_PATH"),
            home: get("HOME"),
        }
    }
}

/// The places Node's `require.resolve('playwright')` looks from `from` (Module._nodeModulePaths
/// then the global folders: NODE_PATH, $HOME/.node_modules, $HOME/.node_libraries, the prefix's
/// lib/node). Both usual prefixes are listed: a hit in any of them refuses (fail closed).
fn module_dirs(from: &Path, env: &Env) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for dir in from.ancestors() {
        if dir.file_name().is_some_and(|n| n == "node_modules") {
            continue;
        }
        dirs.push(dir.join("node_modules"));
    }
    if let Some(paths) = env.node_path.as_deref() {
        dirs.extend(
            paths
                .split(':')
                .filter(|p| !p.is_empty())
                .map(PathBuf::from),
        );
    }
    if let Some(home) = env.home.as_deref().filter(|h| !h.is_empty()) {
        dirs.push(Path::new(home).join(".node_modules"));
        dirs.push(Path::new(home).join(".node_libraries"));
    }
    dirs.push(PathBuf::from("/usr/local/lib/node"));
    dirs.push(PathBuf::from("/usr/lib/node"));
    dirs
}

/// Whether `require.resolve('playwright')` could succeed from `from`: any entry Node would try
/// (`playwright`, `playwright.js`, `.json`, `.node`) exists. Existence alone counts (fail closed).
pub fn playwright_present(from: &Path, env: &Env) -> bool {
    module_dirs(from, env).iter().any(|dir| {
        [
            "playwright",
            "playwright.js",
            "playwright.json",
            "playwright.node",
        ]
        .iter()
        .any(|name| std::fs::symlink_metadata(dir.join(name)).is_ok())
    })
}

/// features.cjs `UNAVAILABLE.browserExecutor` mapped to the wire's browser fact.
pub fn browser_fact(env: &Env, node_dir: &Path) -> Result<BrowserFact, Idle> {
    if env.rust_browser {
        // Without an engine rust-browser-executor.cjs answers NO_ENGINE, features.cjs's Chromium
        // reason verbatim, which bootFacts maps to 'chromium'.
        return Ok(if env.browser_engine {
            BrowserFact::Available
        } else {
            BrowserFact::MissingChromium
        });
    }
    if playwright_present(node_dir, env) {
        Err(Idle::PlaywrightPresent)
    } else {
        Ok(BrowserFact::MissingPlaywright)
    }
}

/// features.cjs `state.get(name).boot`: the environment's value, else the saved typed row (then
/// its legacy key), else the catalogue default.
fn boot_value(
    reader: &Reader<'_>,
    env: &[Option<bool>; 26],
    feature: Feature,
) -> Result<bool, StoreError> {
    let index = Feature::ALL
        .iter()
        .position(|f| *f == feature)
        .ok_or_else(|| StoreError::NotReady("feature".into()))?;
    if let Some(value) = env.get(index).copied().flatten() {
        return Ok(value);
    }
    Ok(startup::selected(reader, feature)?.unwrap_or(server_features::spec(feature).default))
}

/// core features.cjs `bootFacts`, read once at start.
pub fn boot_facts(
    reader: &Reader<'_>,
    feature_env: &[Option<bool>; 26],
    env: &Env,
    node_dir: &Path,
) -> Result<Result<BootFacts, Idle>, StoreError> {
    let browser = match browser_fact(env, node_dir) {
        Ok(b) => b,
        Err(idle) => return Ok(Err(idle)),
    };
    Ok(Ok(BootFacts {
        env: *feature_env,
        restart: [
            boot_value(reader, feature_env, Feature::DiaryMcpWrite)?,
            boot_value(reader, feature_env, Feature::Kiwix)?,
        ],
        browser,
        code: env.code_endpoint,
        trust_proxy: env.trust_proxy,
    }))
}

/// decision-settings.cjs `unavailable(kind)`'s first test: whether the decision URL in use
/// (machine, else saved, else deployment) fails `configuration()` (parseServiceUrl, link-local
/// allowed). `String(raw ?? '')`: null/undefined are '', a value String() refuses is not a URL.
pub fn decision_unconfigured(
    saved: &js_json::JValue,
    machine: Option<&str>,
    deployment: &Deployment,
) -> bool {
    let url = view(saved, machine, deployment).get("url").clone();
    let text = if url.is_nullish() {
        Ok(String::new())
    } else {
        js_json::to_js_string(&url)
    };
    text.map_or(true, |t| parse_service_url(&t, true).is_none())
}

/// system-one-router.cjs `configuration(env).reason` is set: COWORK_SYSTEM_ONE_URL fails
/// parseServiceUrl with paths `/`, `/v1`, `/v1/` (link-local refused, the default).
pub fn system_one_unconfigured(url: &str) -> bool {
    parse_service_url_in(url, false, &["/", "/v1", "/v1/"]).is_none()
}

/// feature-runtime.cjs `collect()`: fingerprints and availability read in ONE reader.
/// `kinds` is ['choice'], so `unavailable('choice')` never answers "unsupported".
/// Build a [`Snapshot`] from one reader, the deployment decision settings, and `COWORK_SYSTEM_ONE_URL`.
pub fn snapshot_with_system_one(
    reader: &Reader<'_>,
    deployment: &Deployment,
    system_one_url: &str,
) -> Result<Snapshot, StoreError> {
    let decision = source_fingerprint(reader, ContextSource::Decision)?;
    let machines = source_fingerprint(reader, ContextSource::InferenceMachines)?;
    let machine = machine_url_for(reader, "decision")?;
    let unconfigured = decision_unconfigured(&saved(reader)?, machine.as_deref(), deployment);
    let snapshot = Snapshot {
        decision,
        machines,
        choice: unconfigured.then_some(ChoiceReason::Unconfigured),
        system_one_unconfigured: unconfigured && system_one_unconfigured(system_one_url),
    };
    if snapshot.decision != source_fingerprint(reader, ContextSource::Decision)?
        || snapshot.machines != source_fingerprint(reader, ContextSource::InferenceMachines)?
    {
        return Err(StoreError::NotReady("feature sources changed".into()));
    }
    Ok(snapshot)
}

pub fn snapshot(
    reader: &Reader<'_>,
    deployment: &Deployment,
    env: &Env,
) -> Result<Snapshot, StoreError> {
    snapshot_with_system_one(reader, deployment, &env.system_one_url)
}

/// What one tick did (for the state-change log lines and the tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    Registered,
    Renewed,
    Lost,
    Waiting,
}

/// The producer's own session (memory only; a restart starts a new boot).
pub struct Producer {
    controller: Arc<Controller>,
    facts: BootFacts,
    boot: Uuid,
    deployment: Deployment,
    env: Env,
    ours: Option<(Uuid, u64)>,
}
impl Producer {
    pub fn new(
        controller: Arc<Controller>,
        facts: BootFacts,
        deployment: Deployment,
        env: Env,
    ) -> Self {
        Self {
            controller,
            facts,
            boot: Uuid::new_v4(),
            deployment,
            env,
            ours: None,
        }
    }
    pub fn holds(&self) -> bool {
        self.ours.is_some()
    }
    /// One maintenance step: renew our session, or register when Node has left the slot.
    pub fn tick(&mut self, writer: &Writer, now_ms: i64) -> Tick {
        let cancel = Cancellation::default();
        let control = Control {
            request: Uuid::new_v4(),
            deadline: Instant::now() + Duration::from_millis(2200),
            cancelled: cancel.signal(),
        };
        // A store that cannot be read registers nothing; a held session is renewed next tick
        // or lapses with its lease (no authority without a fresh snapshot).
        let Ok(snapshot) = writer.read(|r| snapshot(r, &self.deployment, &self.env)) else {
            return Tick::Waiting;
        };
        if let Some((session, sequence)) = self.ours {
            let next = sequence.saturating_add(1);
            return match self
                .controller
                .renew(writer, &control, self.boot, session, next, snapshot)
            {
                Ok(Reply::Ready(_)) => {
                    self.ours = Some((session, next));
                    Tick::Renewed
                }
                _ => {
                    self.ours = None;
                    Tick::Lost
                }
            };
        }
        let session = Uuid::new_v4();
        let registration = Registration {
            boot: self.boot,
            session,
            facts: self.facts.clone(),
            snapshot,
        };
        let facts = self.facts.clone();
        match self
            .controller
            .register_native(writer, &control, registration, |tx| {
                startup::initialize(tx, &facts, now_ms)
            }) {
            Ok(Reply::Ready(_)) => {
                self.ours = Some((session, 0));
                Tick::Registered
            }
            _ => Tick::Waiting,
        }
    }
}

/// Starts the producer beside the private store (main.rs). `None`: no feature context in this
/// configuration, or a fact the front cannot tell (logged once).
pub fn spawn(
    app: &Arc<App>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Option<tokio::task::JoinHandle<()>> {
    let layer = app.feature_context.clone()?;
    let app = Arc::clone(app);
    Some(crate::egress::spawn_in_context(async move {
        tokio::select! {
            () = tokio::time::sleep(GRACE) => {}
            _ = stop.wait_for(|s| *s) => return,
        }
        let env = Env::from_lookup(&|k: &str| std::env::var(k).ok());
        let feature_env = app.config.feature_context_env;
        let writes = Arc::clone(&app.writes);
        let start = {
            let env = env.clone();
            tokio::task::spawn_blocking(move || {
                let writer = writes.writer()?;
                writer.read(|r| boot_facts(r, &feature_env, &env, Path::new(NODE_SERVER_DIR)))
            })
            .await
        };
        let facts = match start {
            Ok(Ok(Ok(facts))) => facts,
            Ok(Ok(Err(idle))) => {
                eprintln!(
                    "noevia-server: feature context: the front's own producer is idle ({})",
                    idle.text()
                );
                return;
            }
            _ => {
                eprintln!("noevia-server: feature context: the front's own producer is idle (store not readable)");
                return;
            }
        };
        let producer = Producer::new(layer.controller(), facts, app.config.decision.clone(), env);
        let producer = Arc::new(std::sync::Mutex::new(producer));
        loop {
            let (p, writes) = (Arc::clone(&producer), Arc::clone(&app.writes));
            let step = tokio::task::spawn_blocking(move || {
                let writer = writes.writer().ok()?;
                let mut p = p.lock().ok()?;
                Some(p.tick(&writer, crate::identity::now_ms()))
            })
            .await;
            match step {
                Ok(Some(Tick::Registered)) => {
                    println!("noevia-server: feature context: Node is not registering; the front registered its own")
                }
                Ok(Some(Tick::Lost)) => {
                    println!("noevia-server: feature context: the front's own registration ended (Node or a store change)")
                }
                _ => {}
            }
            tokio::select! {
                () = tokio::time::sleep(TICK) => {}
                _ = stop.wait_for(|s| *s) => return,
            }
        }
    }))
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

    fn env(pairs: &[(&str, &str)]) -> Env {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        Env::from_lookup(&|k: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
        })
    }

    #[test]
    fn playwright_anywhere_node_looks_refuses_and_absent_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let server = root.path().join("app").join("server");
        std::fs::create_dir_all(&server).unwrap();
        let e = env(&[("HOME", root.path().join("home").to_str().unwrap())]);
        assert!(browser_fact(&e, &server) == Ok(BrowserFact::MissingPlaywright));
        for planted in [
            root.path().join("app/node_modules/playwright/package.json"),
            server.join("node_modules/playwright.js"),
            root.path().join("home/.node_modules/playwright/index.js"),
        ] {
            std::fs::create_dir_all(planted.parent().unwrap()).unwrap();
            std::fs::write(&planted, "{}").unwrap();
            assert!(
                browser_fact(&e, &server) == Err(Idle::PlaywrightPresent),
                "{planted:?}"
            );
            std::fs::remove_file(&planted).unwrap();
            if planted.parent().unwrap().ends_with("playwright") {
                std::fs::remove_dir(planted.parent().unwrap()).unwrap();
            }
            assert!(browser_fact(&e, &server) == Ok(BrowserFact::MissingPlaywright));
        }
        let extra = root.path().join("np");
        std::fs::create_dir_all(extra.join("playwright")).unwrap();
        let e = env(&[("NODE_PATH", &format!("/nope:{}", extra.display()))]);
        assert!(browser_fact(&e, &server) == Err(Idle::PlaywrightPresent));
    }

    #[test]
    fn front_owned_browser_needs_an_engine() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            browser_fact(
                &env(&[
                    ("NOEVIA_RUST_BROWSER", "1"),
                    ("NOEVIA_BROWSER_ENGINE", " x ")
                ]),
                dir.path()
            ) == Ok(BrowserFact::Available)
        );
        assert!(
            browser_fact(
                &env(&[
                    ("NOEVIA_RUST_BROWSER", "1"),
                    ("NOEVIA_BROWSER_ENGINE", "  ")
                ]),
                dir.path()
            ) == Ok(BrowserFact::MissingChromium)
        );
        assert!(
            browser_fact(&env(&[("NOEVIA_RUST_BROWSER", "true")]), dir.path())
                == Ok(BrowserFact::MissingPlaywright)
        );
    }

    #[tokio::test]
    async fn producer_registers_renews_and_yields_to_node() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::config::Config;
        use server_store::{db_path, rusqlite::Connection};
        let dir = tempfile::tempdir()?;
        let db = Connection::open(db_path(dir.path()))?;
        db.execute_batch(include_str!(
            "../../../crates/server-store/tests/fixtures/node-schema.sql"
        ))?;
        db.execute_batch("INSERT INTO settings VALUES('feature:kiwix','true');")?;
        let config = Config::from_lookup(|key| match key {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(dir.path().to_string_lossy().into_owned()),
            "NOEVIA_START_ID" => Some("2".repeat(32)),
            "PUBLIC_ORIGIN" => Some("https://noevia.example.test".into()),
            _ => None,
        })?;
        let app = App::new(config);
        let layer = app.feature_context.clone().ok_or("context")?;
        let controller = layer.controller();
        let writer = app.writes.writer()?;
        let e = env(&[]);
        let facts = writer
            .read(|r| boot_facts(r, &app.config.feature_context_env, &e, dir.path()))?
            .map_err(|_| "idle")?;
        assert!(facts.restart == [false, true]);
        assert!(
            facts.browser == BrowserFact::MissingPlaywright && !facts.code && !facts.trust_proxy
        );
        let mut producer = Producer::new(
            Arc::clone(&controller),
            facts.clone(),
            app.config.decision.clone(),
            e,
        );
        assert!(writer.read(|r| controller.view(r)).is_err());
        assert_eq!(producer.tick(&writer, 1), Tick::Registered);
        let view = writer.read(|r| controller.view(r))?;
        assert!(view.facts == facts);
        assert!(
            view.snapshot.choice == Some(ChoiceReason::Unconfigured)
                && view.snapshot.system_one_unconfigured
        );
        assert_eq!(producer.tick(&writer, 2), Tick::Renewed);
        // Node registers: it takes the slot, the producer notices and then waits.
        let cancel = Cancellation::default();
        let control = Control {
            request: Uuid::new_v4(),
            deadline: Instant::now() + Duration::from_secs(5),
            cancelled: cancel.signal(),
        };
        let node = Registration {
            boot: Uuid::new_v4(),
            session: Uuid::new_v4(),
            facts: facts.clone(),
            snapshot: writer.read(|r| snapshot(r, &app.config.decision, &env(&[])))?,
        };
        assert!(matches!(
            controller.register(&writer, &control, node, |_| Ok(()))?,
            Reply::Ready(_)
        ));
        assert_eq!(producer.tick(&writer, 3), Tick::Lost);
        assert_eq!(producer.tick(&writer, 4), Tick::Waiting);
        assert!(!producer.holds());
        assert!(writer.read(|r| controller.view(r)).is_ok());
        Ok(())
    }

    #[test]
    fn node_oracle() -> Result<(), Box<dyn std::error::Error>> {
        use server_store::{db_path, rusqlite::Connection, RustAuth};
        let manifest = env!("CARGO_MANIFEST_DIR");
        let path = format!("{manifest}/tests/fixtures/feature-context-native-node.v1.json");
        let text = std::fs::read_to_string(&path)?;
        // NOEVIA_FEATURE_CONTEXT_ORACLE_CORE=<core checkout>: record again from core and compare.
        if let Ok(core) = std::env::var("NOEVIA_FEATURE_CONTEXT_ORACLE_CORE") {
            let dir = tempfile::tempdir()?;
            let out = dir.path().join("out.json");
            let status = std::process::Command::new("node")
                .arg(format!(
                    "{manifest}/tests/feature-context-native-oracle.cjs"
                ))
                .arg(&core)
                .arg(&out)
                .status()?;
            assert!(
                status.success(),
                "the Node oracle failed (core checkout or module missing)"
            );
            assert!(
                std::fs::read_to_string(&out)? == text,
                "fixture differs from core's answers"
            );
        }
        let fixture: serde_json::Value = serde_json::from_str(&text)?;
        let cases = fixture["cases"].as_array().ok_or("cases")?;
        assert!(cases.len() >= 600);
        let (mut threw, mut browsers) = (0, std::collections::BTreeSet::new());
        for case in cases {
            let name = case["name"].as_str().ok_or("name")?;
            let vars = case["env"].as_object().ok_or("env")?;
            let get = |k: &str| vars.get(k).and_then(|v| v.as_str()).map(str::to_owned);
            let answer = &case["answer"];
            let mut feature_env = [None; 26];
            let mut bad = false;
            for (feature, slot) in Feature::ALL.into_iter().zip(&mut feature_env) {
                match server_features::parse_env(get(server_features::spec(feature).env).as_deref())
                {
                    Ok(v) => *slot = v,
                    Err(_) => bad = true,
                }
            }
            let dir = tempfile::tempdir()?;
            let db = Connection::open(db_path(dir.path()))?;
            db.execute_batch(include_str!(
                "../../../crates/server-store/tests/fixtures/node-schema.sql"
            ))?;
            for row in case["rows"].as_array().ok_or("rows")? {
                let key = row["key"].as_str().ok_or("key")?;
                match &row["value"] {
                    serde_json::Value::String(v) => {
                        db.execute("INSERT INTO settings VALUES(?1,?2)", (key, v))?
                    }
                    v => db.execute(
                        "INSERT INTO settings VALUES(?1,?2)",
                        (key, v.as_i64().ok_or("int")?),
                    )?,
                };
            }
            drop(db);
            let writer = Writer::open(dir.path(), RustAuth::owned())?;
            let node_dir = dir.path().join("server");
            std::fs::create_dir_all(&node_dir)?;
            let e = Env::from_lookup(&get);
            if bad {
                // Node's parseEnv throws; the front's Config refuses to start on the same value.
                assert!(answer["boot"]["threw"] == serde_json::json!(true), "{name}");
                threw += 1;
            } else {
                let facts = writer
                    .read(|r| boot_facts(r, &feature_env, &e, &node_dir))?
                    .map_err(|_| format!("{name}: idle"))?;
                let boot = &answer["boot"];
                let want_env: Vec<Option<bool>> = boot["env"]
                    .as_array()
                    .ok_or("env")?
                    .iter()
                    .map(serde_json::Value::as_bool)
                    .collect();
                assert!(want_env == facts.env.to_vec(), "{name}: env");
                let want_restart: Vec<bool> = boot["restart"]
                    .as_array()
                    .ok_or("restart")?
                    .iter()
                    .filter_map(serde_json::Value::as_bool)
                    .collect();
                assert!(want_restart == facts.restart.to_vec(), "{name}: restart");
                let browser = match facts.browser {
                    BrowserFact::Available => "available",
                    BrowserFact::MissingPlaywright => "playwright",
                    BrowserFact::MissingChromium => "chromium",
                };
                browsers.insert(browser);
                assert!(
                    boot["browser"] == serde_json::json!(browser),
                    "{name}: browser"
                );
                assert!(
                    boot["code"] == serde_json::json!(facts.code),
                    "{name}: code"
                );
                assert!(
                    boot["trustProxy"] == serde_json::json!(facts.trust_proxy),
                    "{name}: trustProxy"
                );
            }
            let machine = case["machine"].as_str().filter(|m| !m.is_empty());
            let deployment = Deployment::from_lookup(&get);
            let unconfigured =
                writer.read(|r| Ok(decision_unconfigured(&saved(r)?, machine, &deployment)))?;
            let choice = if unconfigured {
                serde_json::json!("decision-service-unconfigured")
            } else {
                serde_json::Value::Null
            };
            assert!(answer["choice"] == choice, "{name}: choice");
            let system_one = unconfigured && system_one_unconfigured(&e.system_one_url);
            assert!(
                answer["systemOne"].is_null() != system_one,
                "{name}: systemOne"
            );
        }
        assert!(
            threw > 0 && browsers.len() == 3,
            "the cases cover every branch"
        );
        Ok(())
    }

    #[test]
    fn system_one_paths_follow_the_router() {
        assert!(!system_one_unconfigured("http://10.0.0.5:8080"));
        assert!(!system_one_unconfigured("http://10.0.0.5:8080/v1/"));
        assert!(system_one_unconfigured("http://10.0.0.5:8080/v2"));
        assert!(system_one_unconfigured(""));
        assert!(system_one_unconfigured("http://169.254.1.1/"));
    }
}
