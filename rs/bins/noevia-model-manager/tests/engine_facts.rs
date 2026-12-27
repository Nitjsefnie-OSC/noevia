//! The engine machine's facts on `GET /api/v1/host` (the automatic memory budget's inputs):
//! additive on the host answer, and the Docker reads behind `engine_mem_limit_gb` and
//! `other_services_gb`. Fail before: the module and the fields do not exist.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
use noevia_model_manager::engine_facts::{EngineFacts, GpuFact};
use noevia_model_manager::host::HostHistory;
use serde_json::json;

fn point(history: &mut HostHistory, ts: f64) {
    history
        .sample(
            Ok("cpu 1 1 1 1"),
            Ok("MemTotal: 64458856 kB\nMemAvailable: 46137344 kB\n"),
            ts,
        )
        .unwrap();
}

#[test]
fn the_host_answer_is_unchanged_until_facts_are_published_and_additive_after() {
    let mut history = HostHistory::default();
    point(&mut history, 1.0);
    let before = serde_json::to_value(history.response()).unwrap();
    assert_eq!(
        before.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["current", "history"]
    );
    history.set_engine(EngineFacts {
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
    });
    let after = serde_json::to_value(history.response()).unwrap();
    // Every old field is as it was.
    assert_eq!(after["current"], before["current"]);
    assert_eq!(after["history"], before["history"]);
    assert_eq!(after["gpus"][0]["vram_total_mib"], json!(16303));
    assert_eq!(after["docker_read"], json!(true));
    assert_eq!(after["engine_mem_limit_gb"], json!(40.0));
    assert_eq!(after["other_services_gb"], json!(10.5));
    // The answer says how old the newest sample is (the sample above has timestamp 1.0): a
    // consumer must not decide on a frozen reading.
    assert!(after["sampled_ago_s"].as_f64().unwrap() > 1.0e9);
    // Facts with nothing known add nothing but that age.
    history.set_engine(EngineFacts::default());
    let bare = serde_json::to_value(history.response()).unwrap();
    assert_eq!(bare["current"], before["current"]);
    assert_eq!(bare.as_object().unwrap().len(), 3);
    assert!(bare.get("gpus").is_none() && bare.get("docker_read").is_none());
}

#[cfg(feature = "native-backends")]
mod docker {
    use super::*;
    use noevia_model_manager::backend_stats::{DockerApi, Raw};
    use noevia_model_manager::engine_facts::{docker_facts, spawn};
    use noevia_model_manager::Job;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Mutex;

    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    /// A Docker that answers fixed paths (404 for any other) and records what it was asked (reads
    /// only). Paths in `failing` answer 500, and every path does while it is `down`.
    struct Fake {
        answers: HashMap<String, serde_json::Value>,
        failing: std::collections::HashSet<String>,
        down: AtomicBool,
        asked: std::sync::Mutex<Vec<String>>,
    }
    impl DockerApi for Fake {
        fn get<'a>(&'a self, path: &'a str) -> Job<'a, Raw> {
            Box::pin(async move {
                self.asked.lock().unwrap().push(path.to_owned());
                if self.down.load(Ordering::SeqCst) || self.failing.contains(path) {
                    return Ok(Raw {
                        status: 500,
                        reason: "Internal Server Error".into(),
                        body: Vec::new(),
                    });
                }
                Ok(match self.answers.get(path) {
                    Some(v) => Raw {
                        status: 200,
                        reason: "OK".into(),
                        body: serde_json::to_vec(v).unwrap(),
                    },
                    None => Raw {
                        status: 404,
                        reason: "Not Found".into(),
                        body: Vec::new(),
                    },
                })
            })
        }
    }

    fn id(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }

    fn stats(anon_gib: f64) -> serde_json::Value {
        json!({"memory_stats": {"usage": (anon_gib + 1.0) * GIB, "limit": 61.0 * GIB,
            "stats": {"anon": anon_gib * GIB, "inactive_file": GIB}}})
    }

    fn list() -> String {
        "/containers/json?all=true&limit=1025&size=false".to_owned()
    }

    fn stats_path(n: u8) -> String {
        format!("/containers/{}/stats?stream=false", id(n))
    }

    fn machine() -> Fake {
        let mut answers = HashMap::new();
        answers.insert(
            list(),
            json!([
                {"Id": id(1), "Names": ["/noevia-inference-llama-1"], "State": "running"},
                {"Id": id(2), "Names": ["/noevia-inference-kev-1"], "State": "running"},
                {"Id": id(3), "Names": ["/noevia-inference-laya-1"], "State": "running"},
                {"Id": id(4), "Names": ["/noevia-inference-old-1"], "State": "exited"},
                {"Id": id(5), "Names": ["/model-loader"], "State": "running"},
                {"Id": id(6), "Names": ["/noevia-inference-gone-1"], "State": "running"}
            ]),
        );
        answers.insert(
            format!("/containers/{}/json", id(1)),
            json!({"HostConfig": {"Memory": 40.0 * GIB}}),
        );
        answers.insert(stats_path(2), stats(4.7));
        answers.insert(stats_path(3), stats(2.0));
        answers.insert(stats_path(4), stats(9.0));
        answers.insert(stats_path(5), stats(0.2));
        // id(6): vanished between the list and its stats (404): skipped.
        Fake {
            answers,
            failing: Default::default(),
            down: AtomicBool::new(false),
            asked: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn engines() -> Vec<String> {
        vec!["noevia-inference-llama-1".to_owned()]
    }

    #[tokio::test]
    async fn the_engine_limit_and_the_other_running_services_are_read() {
        let docker = machine();
        let facts = docker_facts(&docker, &engines()).await.unwrap();
        assert_eq!(facts.engine_limit_gb, Some(40.0));
        // 4.7 + 2.0 + 0.2: the stopped container and the engine are not counted.
        assert_eq!(facts.other_services_gb, 6.9);
        // Reads only, and never the engine's own stats.
        let asked = docker.asked.lock().unwrap().clone();
        assert!(asked
            .iter()
            .all(|p| !p.contains("exec") && !p.contains("restart")));
        assert!(!asked.contains(&stats_path(1)));
    }

    #[tokio::test]
    async fn an_engine_without_a_limit_is_no_limit_not_unknown() {
        let mut docker = machine();
        docker.answers.insert(
            format!("/containers/{}/json", id(1)),
            json!({"HostConfig": {"Memory": 0}}),
        );
        let facts = docker_facts(&docker, &engines()).await.unwrap();
        assert_eq!(
            (facts.engine_limit_gb, facts.other_services_gb),
            (None, 6.9)
        );
        // No engine configured: nothing is excluded and no limit is reported.
        let facts = docker_facts(&docker, &[]).await.unwrap();
        assert_eq!(facts.engine_limit_gb, None);
    }

    /// Unreadable Docker is UNKNOWN, never "no limit" and never 0 (fail closed).
    #[tokio::test]
    async fn unreadable_docker_is_unknown_not_zero_and_not_unlimited() {
        // The container list cannot be read.
        let mut docker = machine();
        docker.failing.insert(list());
        assert!(docker_facts(&docker, &engines()).await.is_none());
        docker.failing.clear();
        docker.answers.clear();
        assert!(docker_facts(&docker, &engines()).await.is_none());
        // The engine's inspect cannot be read: its limit is unknown.
        let mut docker = machine();
        docker.failing.insert(format!("/containers/{}/json", id(1)));
        assert!(docker_facts(&docker, &engines()).await.is_none());
        // Every stats read fails (the list works): a sum of zero would be a lie.
        let mut docker = machine();
        for n in [2, 3, 5] {
            docker.failing.insert(stats_path(n));
        }
        assert!(docker_facts(&docker, &engines()).await.is_none());
        // One stats read fails: the sum would be too small, so the whole reading is unknown.
        let mut docker = machine();
        docker.failing.insert(stats_path(3));
        assert!(docker_facts(&docker, &engines()).await.is_none());
        // A stats body with no memory figure is not a reading either.
        let mut docker = machine();
        docker
            .answers
            .insert(stats_path(2), json!({"memory_stats": {}}));
        assert!(docker_facts(&docker, &engines()).await.is_none());
        // The engine container is configured but not running here: its limit is unknown.
        let docker = machine();
        let missing = vec!["noevia-inference-nothere-1".to_owned()];
        assert!(docker_facts(&docker, &missing).await.is_none());
    }

    const MINUTE: Duration = Duration::from_secs(60);

    /// The sampler over [`machine`], with a card that never changes.
    struct Sampler {
        docker: Arc<Fake>,
        history: Arc<Mutex<HostHistory>>,
        _drm: tempfile::TempDir,
    }

    impl Sampler {
        fn start() -> Sampler {
            let docker = Arc::new(machine());
            let history = Arc::new(Mutex::new(HostHistory::default()));
            let drm = tempfile::tempdir().unwrap();
            spawn(
                history.clone(),
                docker.clone(),
                engines(),
                drm.path().to_owned(),
                Some("16303".to_owned()),
            );
            Sampler {
                docker,
                history,
                _drm: drm,
            }
        }

        fn docker_is_down(&self, down: bool) {
            self.docker.down.store(down, Ordering::SeqCst);
        }

        /// What the sampler publishes next. Every refresh publishes the card, and the paused clock
        /// stands still meanwhile because this never leaves the runtime idle.
        async fn published(&self) -> EngineFacts {
            let began = std::time::Instant::now();
            loop {
                let facts = self.history.lock().await.response().engine;
                if let Some(facts) = facts.filter(|f| f.gpus.is_some()) {
                    return facts;
                }
                assert!(
                    began.elapsed() < Duration::from_secs(30),
                    "the sampler published nothing"
                );
                tokio::task::yield_now().await;
            }
        }

        /// What the refresh that comes `later` publishes.
        async fn published_after(&self, later: Duration) -> EngineFacts {
            self.history.lock().await.set_engine(EngineFacts::default());
            tokio::time::advance(later).await;
            self.published().await
        }
    }

    /// The facts while Docker is unknown: the card alone.
    fn docker_unknown() -> EngineFacts {
        EngineFacts {
            gpus: Some(vec![GpuFact {
                id: "gpu0".into(),
                pci: None,
                vram_total_mib: 16303,
                source: "env",
            }]),
            ..EngineFacts::default()
        }
    }

    fn docker_known() -> EngineFacts {
        EngineFacts {
            docker_read: true,
            engine_mem_limit_gb: Some(40.0),
            other_services_gb: Some(6.9),
            ..docker_unknown()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_docker_reading_is_dropped_after_ten_minutes_until_the_next_good_one() {
        let sampler = Sampler::start();
        assert_eq!(sampler.published().await, docker_known());
        sampler.docker_is_down(true);
        for minute in 1..=9 {
            let facts = sampler.published_after(MINUTE).await;
            assert_eq!(facts, docker_known(), "{minute} minutes old");
        }
        sampler.published_after(MINUTE).await;
        let facts = sampler.published_after(MINUTE).await;
        assert_eq!(facts, docker_unknown(), "11 minutes old");
        sampler.docker_is_down(false);
        let facts = sampler.published_after(MINUTE).await;
        assert_eq!(facts, docker_known(), "read again");
    }

    /// A refresh can take minutes, so the reading's age decides and not how many refreshes failed.
    #[tokio::test(start_paused = true)]
    async fn an_old_docker_reading_is_dropped_by_the_first_refresh_that_fails() {
        let sampler = Sampler::start();
        assert_eq!(sampler.published().await, docker_known());
        sampler.docker_is_down(true);
        let facts = sampler.published_after(11 * MINUTE).await;
        assert_eq!(facts, docker_unknown(), "11 minutes old");
    }

    #[tokio::test(start_paused = true)]
    async fn a_good_docker_reading_is_kept_for_its_own_ten_minutes() {
        let sampler = Sampler::start();
        assert_eq!(sampler.published().await, docker_known());
        for _ in 0..2 {
            sampler.docker_is_down(true);
            for minute in 1..=9 {
                let facts = sampler.published_after(MINUTE).await;
                assert_eq!(facts, docker_known(), "{minute} minutes old");
            }
            sampler.docker_is_down(false);
            assert_eq!(sampler.published_after(MINUTE).await, docker_known());
        }
    }
}
