#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use super::*;
use crate::backend_stats::{Config, DockerApi, Raw};
use std::sync::Mutex;

/// The start of one engine process with two slots on one shared context, as the engine writes it.
const START: &str = "\
2026-10-18T10:00:00.1Z 0.12.895.371 I srv          load: spawning server instance with name=qa-model on port 40001
2026-10-18T10:00:00.2Z [40001] 0.26.649.410 I srv    load_model: initializing, n_slots = 2, n_ctx_slot = 262144, kv_unified = 'true'
2026-10-18T10:00:00.3Z [40001] 0.26.723.256 I slot   load_model: id  0 | task -1 | new slot, n_ctx = 262144
2026-10-18T10:00:00.4Z [40001] 0.26.723.300 I slot   load_model: id  1 | task -1 | new slot, n_ctx = 262144
";

fn reading(text: &str) -> Reading {
    let mut r = Reading::default();
    text.lines().for_each(|l| r.line(l));
    r
}

fn slot(text: &str, id: usize) -> Value {
    reading(text).view()[0]["slots"][id].clone()
}

fn says(n: usize, id: u32, what: &str) -> String {
    format!("2026-10-18T10:01:{n:02}.5Z [40001] 1.02.003.004 I slot     anything: id  {id} | task 24 | {what}\n")
}

fn log(lines: &[(u32, &str)]) -> String {
    let said = lines.iter().enumerate();
    START.to_owned()
        + &said
            .map(|(n, (id, what))| says(n, *id, what))
            .collect::<String>()
}

#[test]
fn a_fresh_engine_has_empty_slots_and_no_drafts() {
    let engines = reading(START).view();
    assert_eq!(engines.len(), 1);
    assert_eq!(engines[0]["port"], 40001);
    assert_eq!(engines[0]["sharedContext"], true);
    let empty = |id| {
        json!({"id": id, "working": false, "contextUsed": 0, "contextSize": 262144,
            "draftAccepted": null, "draftGenerated": null, "draftReplies": 0})
    };
    assert_eq!(engines[0]["slots"], json!([empty(0), empty(1)]));
}

#[test]
fn a_reply_is_followed_from_its_prompt_to_its_end() {
    let mut lines = vec![
        (1, "processing task, is_child = 0"),
        (
            1,
            "new prompt, n_ctx_slot = 262144, n_keep = 0, task.n_tokens = 9000",
        ),
        (1, "cached n_tokens = 90, memory_seq_rm [90, end)"),
    ];
    let used = |lines: &[(u32, &str)]| {
        let s = slot(&log(lines), 1);
        (s["working"].clone(), s["contextUsed"].clone())
    };
    assert_eq!(used(&lines), (json!(true), json!(90)));
    lines.push((1, "prompt processing, n_tokens =   2048, progress = 0.06, t =   4.11 s / 497.98 tokens per second"));
    assert_eq!(used(&lines), (json!(true), json!(2048)));
    lines.push((
        1,
        "init sampler, took 0.03 ms, tokens: text = 8999, total = 9000",
    ));
    assert_eq!(used(&lines), (json!(true), json!(9000)));
    lines.push((
        1,
        "draft acceptance = 0.66667 (  136 accepted /   204 generated), mean len =  2.92",
    ));
    lines.push((1, "stop processing: n_tokens = 9412, truncated = 0"));
    assert_eq!(used(&lines), (json!(false), json!(9412)));
    let s = slot(&log(&lines), 1);
    assert_eq!(
        (
            &s["draftAccepted"],
            &s["draftGenerated"],
            &s["draftReplies"]
        ),
        (&json!(136), &json!(204), &json!(1))
    );
    // The other slot is untouched by all of it.
    assert_eq!(slot(&log(&lines), 0), slot(START, 0));
    // The engine moves an idle conversation out of its slot when another starts.
    lines.push((1, "clearing prompt with 9412 tokens"));
    assert_eq!(used(&lines), (json!(false), json!(0)));
}

#[test]
fn acceptance_covers_the_last_twenty_replies_that_drafted() {
    let old = (
        0,
        "draft acceptance = 0.00000 (    0 accepted /   900 generated), mean len =  0.00",
    );
    let new = (
        0,
        "draft acceptance = 0.50000 (    5 accepted /    10 generated), mean len =  1.00",
    );
    let none = (
        0,
        "draft acceptance = 0.00000 (    0 accepted /     0 generated), mean len =  0.00",
    );
    let mut lines = vec![old];
    lines.extend([new; 19]);
    lines.push(none);
    let s = slot(&log(&lines), 0);
    assert_eq!(
        (
            &s["draftAccepted"],
            &s["draftGenerated"],
            &s["draftReplies"]
        ),
        (&json!(95), &json!(1090), &json!(20))
    );
    lines.push(new);
    let s = slot(&log(&lines), 0);
    assert_eq!(
        (
            &s["draftAccepted"],
            &s["draftGenerated"],
            &s["draftReplies"]
        ),
        (&json!(100), &json!(200), &json!(20))
    );
}

#[test]
fn sleeping_and_a_new_process_empty_the_slots() {
    let full = log(&[
        (0, "stop processing: n_tokens = 500, truncated = 0"),
        (
            0,
            "draft acceptance = 0.50000 (    5 accepted /    10 generated), mean len =  1.00",
        ),
    ]);
    let asleep = format!("{full}2026-10-18T10:09:00Z [40001] 9.00.000.000 I srv  handle_sleep: server is entering sleeping state\n");
    assert_eq!(slot(&asleep, 0)["contextUsed"], 0);
    assert_eq!(slot(&asleep, 0)["draftReplies"], 1);
    // The same port again: nothing of the old process is left.
    assert_eq!(slot(&format!("{full}{START}"), 0), slot(START, 0));
    // Another port: both are there, the newer one first.
    let two = reading(&format!("{full}{}", START.replace("40001", "40002"))).view();
    assert_eq!(
        (&two[0]["port"], &two[1]["port"]),
        (&json!(40002), &json!(40001))
    );
}

/// The start has scrolled out of the log: what is missing is null, never zero.
#[test]
fn what_the_log_does_not_say_is_null() {
    let text = says(1, 1, "processing task, is_child = 0");
    let engine = &reading(&text).view()[0];
    assert!(engine["sharedContext"].is_null());
    assert_eq!(
        engine["slots"],
        json!([{"id": 1, "working": true, "contextUsed": null, "contextSize": null,
        "draftAccepted": null, "draftGenerated": null, "draftReplies": 0}])
    );
}

/// Text that people wrote can be in a log. It is never mistaken for a slot's line, and never kept.
#[test]
fn only_the_engines_own_slot_lines_count() {
    for line in [
        "",
        "stop processing: n_tokens = 7, truncated = 0",
        "2026-10-18T10:00:00Z stop processing: n_tokens = 7",
        "2026-10-18T10:00:00Z [40001] 1.0 I srv  log: they said: id 0 | task 1 | stop processing: n_tokens = 7",
        "2026-10-18T10:00:00Z [40001] 1.0 I slot he said so: id 0 | task 1 | stop processing: n_tokens = 7",
        "2026-10-18T10:00:00Z [40001] 1.0 I slot x: id 0 | note | stop processing: n_tokens = 7",
        "2026-10-18T10:00:00Z [40001] 1.0 I slot x: id 64 | task 1 | stop processing: n_tokens = 7",
        "2026-10-18T10:00:00Z [99999999] 1.0 I slot x: id 0 | task 1 | stop processing: n_tokens = 7",
        "2026-10-18T10:00:00Z [40001] 1.0 I slot x: id 0 | task 1 | synthetic private words, stop processing: n_tokens = 7",
        "2026-10-18T10:00:00Z [40001] 1.0 I slot x: id 0 | task 1 | stop processing: n_tokens = 99999999999999999999999",
        "2026-10-18T10:00:00Z [40001] é",
    ] {
        let r = reading(&format!("{START}{line}\n")).view();
        assert_eq!(r, reading(START).view(), "{line}");
    }
}

#[test]
fn processes_are_bounded_and_the_oldest_goes() {
    let text: String = (0..40)
        .map(|n| START.replace("40001", &format!("{}", 41000 + n)))
        .collect();
    let engines = reading(&text).view();
    assert_eq!(engines.len(), MAX_PROCESSES);
    assert_eq!(engines[0]["port"], 41039);
}

#[derive(Default)]
struct Docker {
    log: Mutex<String>,
    id: Mutex<String>,
    seen: Mutex<Vec<String>>,
    down: Mutex<bool>,
}

impl DockerApi for Docker {
    fn get<'a>(&'a self, path: &'a str) -> crate::Job<'a, Raw> {
        Box::pin(async move {
            // The real transport refuses anything else.
            assert!(crate::docker::allowed_backend_read(path), "{path}");
            self.seen.lock().unwrap().push(path.to_owned());
            let body = match path {
                "/version" => br#"{"ApiVersion":"1.45"}"#.to_vec(),
                "/containers/json?all=true&limit=1025&size=false" => b"[]".to_vec(),
                "/containers/qa-engine/json" => {
                    let id = self.id.lock().unwrap().clone();
                    json!({"Id": id, "Config": {"Tty": true}})
                        .to_string()
                        .into_bytes()
                }
                p => {
                    if *self.down.lock().unwrap() {
                        return Err("unreachable");
                    }
                    let lines: usize = p.rsplit_once("tail=").unwrap().1.parse().unwrap();
                    let log = self.log.lock().unwrap().clone();
                    let all: Vec<&str> = log.lines().collect();
                    all[all.len().saturating_sub(lines)..]
                        .join("\n")
                        .into_bytes()
                }
            };
            Ok(Raw {
                status: 200,
                reason: "OK".into(),
                body,
            })
        })
    }
}

impl Docker {
    fn tails(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter()
            .filter_map(|p| Some(p.split_once("tail=")?.1.to_owned()))
            .collect()
    }
    fn write(&self, text: &str) {
        self.log.lock().unwrap().push_str(text);
    }
}

fn engine() -> (Arc<EngineSlots>, Arc<Docker>) {
    let docker = Arc::new(Docker::default());
    *docker.id.lock().unwrap() = "qa1".into();
    docker.write(START);
    let config = Config {
        configured: vec!["qa-engine".into()],
        gpu_vram: Vec::new(),
        default_port: Some(8080),
        drm_root: "/nonexistent-qa-drm".into(),
        meminfo: "/nonexistent-qa-meminfo".into(),
        ram_reserve_gb: Some(0.0),
    };
    let stats = BackendStats::new(config, docker.clone()).unwrap();
    (Arc::new(EngineSlots::new(Arc::new(stats))), docker)
}

async fn again(slots: &Arc<EngineSlots>) -> Option<Value> {
    // As if the shared answer had run out.
    slots.state.lock().await.answer = None;
    slots.get().await
}

#[tokio::test]
async fn the_log_is_read_whole_once_and_then_only_its_end() {
    let (slots, docker) = engine();
    let first = slots.get().await.unwrap();
    assert_eq!(first["engines"][0]["slots"][0]["contextUsed"], 0);
    // Shared for a moment.
    assert_eq!(slots.get().await.unwrap(), first);
    assert_eq!(docker.tails(), ["20000"]);
    // One reply is counted once, however often the same lines come back.
    docker.write(&says(
        1,
        0,
        "draft acceptance = 0.50000 (    5 accepted /    10 generated), mean len =  1.00",
    ));
    docker.write(&says(2, 0, "stop processing: n_tokens = 77, truncated = 0"));
    for _ in 0..3 {
        let slot = again(&slots).await.unwrap()["engines"][0]["slots"][0].clone();
        assert_eq!(
            (&slot["contextUsed"], &slot["draftReplies"]),
            (&json!(77), &json!(1))
        );
    }
    assert_eq!(docker.tails(), ["20000", "800", "800", "800"]);
    // The containers are looked up once a minute, not on every read.
    let listed = docker
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.contains("/containers/json"))
        .count();
    assert_eq!(listed, 1);
}

#[tokio::test]
async fn a_gap_or_a_new_container_starts_over() {
    let (slots, docker) = engine();
    slots.get().await.unwrap();
    docker.write(&says(1, 0, "stop processing: n_tokens = 77, truncated = 0"));
    let idle = "2026-10-18T10:02:00Z [40001] 2.0 I srv  update_slots: all slots are idle\n";
    docker.write(&idle.repeat(SHORT_LINES + 5));
    let slot = again(&slots).await.unwrap()["engines"][0]["slots"][0].clone();
    assert_eq!(
        slot["contextUsed"], 77,
        "the line the short read missed is found"
    );
    assert_eq!(docker.tails(), ["20000", "800", "20000"]);
    *docker.id.lock().unwrap() = "qa2".into();
    *docker.log.lock().unwrap() = START.replace("40001", "40009");
    let engines = again(&slots).await.unwrap()["engines"].clone();
    assert_eq!(engines.as_array().unwrap().len(), 1);
    assert_eq!(engines[0]["port"], 40009);
}

#[tokio::test]
async fn an_unreadable_log_is_no_answer_and_not_hammered() {
    let (slots, docker) = engine();
    slots.get().await.unwrap();
    *docker.down.lock().unwrap() = true;
    assert_eq!(again(&slots).await, None);
    let asked = docker.seen.lock().unwrap().len();
    assert_eq!(slots.get().await, None);
    assert_eq!(docker.seen.lock().unwrap().len(), asked);
    *docker.down.lock().unwrap() = false;
    assert!(again(&slots).await.is_some());
}

#[tokio::test]
async fn the_route_is_behind_the_token_and_answers_get_only() {
    use tower::ServiceExt as _;
    let (slots, docker) = engine();
    let mut state = crate::test_support::test_state("http://127.0.0.1:9");
    state.token = "qa-token".into();
    let app = crate::router(Arc::new(state)).layer(axum::Extension(slots.clone()));
    let ask = |method: &str, token: &str| {
        let request = axum::http::Request::builder()
            .method(method)
            .uri("/api/v1/engine-slots")
            .header("x-model-loader-token", token)
            .body(axum::body::Body::empty())
            .unwrap();
        let app = app.clone();
        async move { app.oneshot(request).await.unwrap().status().as_u16() }
    };
    assert_eq!(ask("GET", "").await, 401);
    assert_eq!(ask("POST", "qa-token").await, 405);
    assert_eq!(docker.seen.lock().unwrap().len(), 0);
    assert_eq!(ask("GET", "qa-token").await, 200);
    *docker.down.lock().unwrap() = true;
    slots.state.lock().await.answer = None;
    assert_eq!(ask("GET", "qa-token").await, 503);
    #[cfg(feature = "native-routing")]
    assert!(matches!(
        crate::routing::classify(
            &axum::http::Method::GET,
            "/api/v1/engine-slots",
            false,
            false
        ),
        crate::routing::Route::Match { .. }
    ));
}
