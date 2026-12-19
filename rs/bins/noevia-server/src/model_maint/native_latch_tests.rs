//! Slice F scenarios through the real path: `Maint::acquire` -> `Hold` -> release, with the switch off, on and
//! eligible, on and not eligible, and a Node that registers while a hold is latched here. The fake Node counts
//! every request it is sent: the latch in this process must send it none. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::super::{lease, node_lease::NodeLeases, HoldError, HoldRefusal, Maint};
use super::*;
use std::sync::Mutex as StdMutex;

const TOKEN: &str = "synthetic-store-token-0123456789abcdef";
const NODE_LEASE: &str = "0123456789abcdef0123456789abcdef";

type Seen = Arc<StdMutex<Vec<String>>>;

/// A Node that grants its latch and records every request as `METHOD path`.
async fn fake_node() -> (u16, Seen) {
    use axum::{
        body::Body,
        http::{Request, Response},
    };
    let seen: Seen = Arc::new(StdMutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::clone(&seen);
    let app = axum::Router::new().fallback(move |r: Request<Body>| {
        let log = Arc::clone(&log);
        async move {
            let (method, path) = (r.method().as_str().to_owned(), r.uri().path().to_owned());
            log.lock().unwrap().push(format!("{method} {path}"));
            let answer = |status: u16, body: String| {
                Response::builder()
                    .status(status)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap()
            };
            match (method.as_str(), path.as_str()) {
                ("POST", PREFIX) => answer(
                    201,
                    json!({"lease": NODE_LEASE, "generation": 1, "ttlMs": 180_000, "renewMs": 10_000, "hardMs": 86_400_000})
                        .to_string(),
                ),
                ("POST", p) if p.ends_with("/renew") => answer(200, "{}".into()),
                ("POST" | "DELETE", p) if p.starts_with(PREFIX) => answer(204, String::new()),
                _ => answer(404, json!({"error": "Not found"}).to_string()),
            }
        }
    });
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (port, seen)
}

/// A port nothing listens on.
async fn dead_port() -> u16 {
    test_ports::closed_port()
}

fn lookup(port: u16, extra: &[(&str, &str)]) -> Result<Maint, String> {
    let mut env = vec![
        ("MODEL_MANAGER_KIND".to_owned(), "llamacpp".to_owned()),
        (
            "MODEL_MANAGER_BASE_URL".to_owned(),
            format!("http://127.0.0.1:{port}/v1"),
        ),
        (
            "NOEVIA_LEGACY_UPSTREAM".to_owned(),
            format!("http://127.0.0.1:{port}"),
        ),
        ("NOEVIA_PROJECT_STORE_TOKEN".to_owned(), TOKEN.to_owned()),
    ];
    for (k, v) in extra {
        env.push(((*k).to_owned(), (*v).to_owned()));
    }
    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let engine = Arc::new(server_stats::Engine::from_lookup(&get).unwrap());
    let sizing = Arc::new(crate::model_sizing::Sizing::from_lookup(
        engine.kind(),
        Arc::clone(&engine),
        &get,
    ));
    Maint::from_lookup(engine.kind(), &engine, sizing, &get)
}

/// A front whose Node (if any) is at `port`. `no_node`: `None` is the switch off; `Some(f)` is the switch on
/// with `f` standing for "started without Node, with its own admission latch installed".
fn maint(port: u16, no_node: Option<bool>) -> (Arc<Maint>, Option<Latch>) {
    let mut m = lookup(port, &[]).unwrap();
    let mut latch = None;
    if let Some(no_node) = no_node {
        let native = over_authority(&m.authority, move || no_node);
        latch = Some(native.latch.clone());
        m.node = Arc::new(
            NodeLeases::new(Some(&format!("http://127.0.0.1:{port}")), Some(TOKEN))
                .unwrap()
                .with_native(native),
        );
    }
    (Arc::new(m), latch)
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..400 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

fn lease_calls(seen: &Seen) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|l| l.contains(PREFIX))
        .cloned()
        .collect()
}

const LONG: Duration = Duration::from_secs(600);

#[test]
fn the_switch_is_strict_and_off_by_default() {
    for off in [None, Some(""), Some("0")] {
        let extra: Vec<(&str, &str)> = off.map(|v| (SWITCH, v)).into_iter().collect();
        let m = lookup(9, &extra).unwrap();
        assert!(!format!("{:?}", m.node).contains("native: true"), "{off:?}");
        assert!(!m.node.latches_here());
    }
    let on = lookup(9, &[(SWITCH, "1")]).unwrap();
    assert!(format!("{:?}", on.node).contains("native: true"));
    // On, but this front was not started without Node: Node's latch is still the one asked.
    assert!(!on.node.latches_here());
    // On and started without Node, but its own admission latch is not installed (no test installs the
    // process's one): an inference would not be counted, so Node's latch is still the one asked.
    let alone = lookup(9, &[(SWITCH, "1"), (crate::config::FRONT_ONLY, "1")]).unwrap();
    assert!(!alone.node.latches_here());
    for bad in ["true", "on", "rust", "2", " 1", "1 ", "01", "secret-val"] {
        let err = lookup(9, &[(SWITCH, bad)]).unwrap_err();
        assert!(err.contains(SWITCH) && !err.contains("secret-val"), "{err}");
    }
}

#[tokio::test]
async fn off_the_hold_asks_nodes_latch_exactly_as_before() {
    let (port, seen) = fake_node().await;
    let (m, _) = maint(port, None);
    let hold = m.acquire("QA reload", LONG, false).await.unwrap();
    assert_eq!(lease_calls(&seen).len(), 1);
    assert!(lease_calls(&seen)[0] == format!("POST {PREFIX}"));
    hold.release().await;
    until("Node's latch given back", || {
        lease_calls(&seen).contains(&format!("DELETE {PREFIX}/{NODE_LEASE}"))
    })
    .await;
    // Without Node there is no hold: fails closed, as before.
    let (m, _) = maint(dead_port().await, None);
    let refused = m.acquire("QA reload", LONG, false).await.unwrap_err();
    assert!(matches!(refused, HoldError::NodeUnavailable), "{refused:?}");
    assert!(!m.authority.held() && !m.local_held());
}

#[tokio::test]
async fn on_and_not_eligible_the_hold_asks_nodes_latch_exactly_as_before() {
    let (port, seen) = fake_node().await;
    let (m, latch) = maint(port, Some(false));
    let hold = m.acquire("QA reload", LONG, false).await.unwrap();
    assert_eq!(lease_calls(&seen), vec![format!("POST {PREFIX}")]);
    assert_eq!(latch.as_ref().unwrap().size(), 0);
    hold.release().await;
    until("Node's latch given back", || {
        lease_calls(&seen).contains(&format!("DELETE {PREFIX}/{NODE_LEASE}"))
    })
    .await;
    let (m, _) = maint(dead_port().await, Some(false));
    let refused = m.acquire("QA reload", LONG, false).await.unwrap_err();
    assert!(matches!(refused, HoldError::NodeUnavailable), "{refused:?}");
}

#[tokio::test]
async fn on_and_eligible_the_hold_is_latched_here_and_node_is_sent_nothing() {
    let (port, seen) = fake_node().await;
    let (m, latch) = maint(port, Some(true));
    let latch = latch.unwrap();
    assert!(m.node.latches_here());
    let hold = m.acquire("QA reload", LONG, false).await.unwrap();
    assert_eq!(latch.size(), 1);
    assert!(m.authority.held() && m.local_held());
    assert!(hold.covers(Duration::ZERO));
    // The exclusion is the authority's, unchanged: no inference beside the hold, in the holder's words.
    assert_eq!(
        m.authority.enter_inference().err().as_deref(),
        Some("QA reload")
    );
    // One at a time.
    assert!(matches!(
        m.acquire("another", LONG, false).await.unwrap_err(),
        HoldError::Busy
    ));
    hold.release().await;
    until("the latch given back", || {
        latch.size() == 0 && !m.authority.held()
    })
    .await;
    assert!(!m.local_held() && !latch.recovery_owed() && !m.authority.recovery_pending());
    // And again, with a run's cap; an inference may run in between.
    drop(m.authority.enter_inference().unwrap());
    let hold = m
        .acquire_for_run("QA calibration", Duration::from_secs(2 * 3600))
        .await
        .unwrap();
    hold.release().await;
    until("the second latch given back", || latch.size() == 0).await;
    let over = m
        .acquire_for_run("QA calibration", Duration::from_secs(24 * 3600 + 1))
        .await
        .unwrap_err();
    assert!(matches!(over, HoldRefusal::OverLimit), "{over:?}");
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
}

#[tokio::test]
async fn on_and_eligible_a_hold_needs_no_node_at_all() {
    let (m, latch) = maint(dead_port().await, Some(true));
    let hold = m.acquire("QA reload", LONG, false).await.unwrap();
    assert_eq!(latch.as_ref().unwrap().size(), 1);
    hold.release().await;
    until("the latch given back", || {
        latch.as_ref().unwrap().size() == 0 && !m.authority.held()
    })
    .await;
}

#[tokio::test]
async fn a_running_inference_refuses_the_hold_before_anything_is_latched() {
    let (port, seen) = fake_node().await;
    let (m, latch) = maint(port, Some(true));
    let running = m.authority.enter_inference().unwrap();
    let refused = m.acquire("QA reload", LONG, false).await.unwrap_err();
    assert!(matches!(refused, HoldError::Busy), "{refused:?}");
    assert_eq!(latch.as_ref().unwrap().size(), 0);
    assert!(!m.authority.held() && !m.local_held());
    drop(running);
    let hold = m.acquire("QA reload", LONG, false).await.unwrap();
    hold.release().await;
    assert!(seen.lock().unwrap().is_empty());
}

/// The hold keeps being renewed here (the authority's lease and the latch) past Core's 180 s TTL.
#[tokio::test]
async fn a_long_hold_is_renewed_here_past_the_ttl() {
    let (m, latch) = maint(dead_port().await, Some(true));
    let latch = latch.unwrap();
    let hold = m.acquire("QA reload", LONG, false).await.unwrap();
    tokio::time::pause();
    for _ in 0..80 {
        tokio::time::advance(Duration::from_secs(5)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }
    assert!(m.authority.held(), "the authority's lease was not renewed");
    assert_eq!(latch.size(), 1, "the latch was not renewed");
    assert!(!latch.recovery_owed());
    tokio::time::resume();
    hold.release().await;
    until("the latch given back", || latch.size() == 0).await;
}

/// A Node start that registers while a hold is latched here: the authority fences the hold (it covers nothing
/// further), the new Node is told the front still holds, and from then on Node's latch is the one asked.
#[tokio::test]
async fn a_node_that_registers_fences_the_hold_and_takes_the_latch_back() {
    let (port, seen) = fake_node().await;
    let (m, latch) = maint(port, Some(true));
    let latch = latch.unwrap();
    let hold = m.acquire("QA reload", LONG, false).await.unwrap();
    assert!(hold.covers(Duration::ZERO) && seen.lock().unwrap().is_empty());
    let session = m.authority.node_session("synthetic-boot", 1).unwrap();
    assert!(session.front_held, "the new Node must keep chat closed");
    assert!(!hold.covers(Duration::ZERO), "a fenced hold covers nothing");
    assert!(m.authority.node_registered() && !m.node.latches_here());
    assert!(m.authority.enter_inference().is_err());
    // The latch taken here is given back here; Node is not asked about a latch it never granted.
    hold.release().await;
    until("the latch given back", || latch.size() == 0).await;
    assert!(!seen
        .lock()
        .unwrap()
        .iter()
        .any(|l| l.starts_with("DELETE") && !l.contains("/recovery/") && !l.contains(NODE_LEASE)));
    // A recovery is owed, so nothing new is admitted, and the repair's hold asks Node again.
    assert!(m.authority.recovery_pending());
    assert!(matches!(
        m.acquire("QA reload", LONG, false).await.unwrap_err(),
        HoldError::Busy
    ));
    let repair = m.acquire_recovery("QA repair", LONG).await.unwrap();
    assert!(
        lease_calls(&seen).contains(&format!("POST {PREFIX}")),
        "{:?}",
        lease_calls(&seen)
    );
    assert!(lease_calls(&seen)
        .iter()
        .any(|l| l.starts_with(&format!("POST {PREFIX}/recovery/"))));
    assert_eq!(latch.size(), 0);
    repair.release().await;
}

/// The production hold: Node's `holdLocal` for a process whose inferences the authority counts.
#[test]
fn the_production_hold_and_barrier_close_what_nodes_did() {
    let authority = lease::Authority::new();
    let native = over_authority(&authority, || true);
    let ask = |body: &str| native.latch.handle("POST", PREFIX, Some(body)).unwrap();
    let running = authority.enter_inference().unwrap();
    let busy = ask("{}");
    assert_eq!(
        (busy.status, busy.body.unwrap()),
        (409, json!({"error": BUSY, "chatActive": true}))
    );
    // noevia#3288: a recovery waits for a running inference too (its settle unloads models).
    let early = ask(r#"{"recovery":true}"#);
    assert_eq!(
        (early.status, early.body.unwrap()),
        (409, json!({"error": BUSY, "chatActive": true}))
    );
    drop(running);
    let repair = ask(r#"{"recovery":true}"#);
    assert_eq!(repair.status, 201);
    let held = ask("{}");
    assert_eq!(held.body.unwrap()["chatActive"], json!(false));
    let id = repair.body.unwrap()["lease"].as_str().unwrap().to_owned();
    assert_eq!(
        native
            .latch
            .handle("DELETE", &format!("{PREFIX}/{id}"), None)
            .unwrap()
            .status,
        204
    );
    // A recovery required at the latch closes this front's inference admission, at the authority.
    assert!(!authority.recovery_pending());
    let t = "a".repeat(32);
    assert_eq!(
        native
            .latch
            .handle("POST", &format!("{PREFIX}/recovery/{t}"), None)
            .unwrap()
            .status,
        204
    );
    assert!(authority.recovery_pending() && authority.enter_inference().is_err());
    assert_eq!(ask("{}").status, 409);
    assert_eq!(ask(r#"{"recovery":true}"#).status, 201);
    // Eligibility ends for good once a Node start registers.
    assert!((native.eligible)());
    authority.node_session("synthetic-boot", 1).unwrap();
    assert!(!(native.eligible)());
}

fn short() -> Limits {
    Limits {
        ttl: Duration::from_millis(300),
        hard: Duration::from_millis(900),
        max: Duration::from_millis(2000),
        tombstones: 1024,
    }
}

fn grant(latch: &Latch, body: &str) -> String {
    let a = latch.handle("POST", PREFIX, Some(body)).unwrap();
    assert_eq!(a.status, 201, "{:?}", a.body);
    a.body.unwrap()["lease"].as_str().unwrap().to_owned()
}

/// noevia#3287: every check of the front's hold and its take are one step under the authority's
/// lock. A refusal names the reason that holds: a held latch or a barrier before a running inference.
#[test]
fn the_front_hold_refuses_in_the_old_order_and_takes_nothing_when_refused() {
    let authority = lease::Authority::new();
    let native = over_authority(&authority, || true);
    let ask = |body: &str| native.latch.handle("POST", PREFIX, Some(body)).unwrap();
    let first = grant(&native.latch, "{}");
    let running = authority.enter_inference().unwrap();
    // Held and an inference runs: the held latch is the reason.
    assert_eq!(ask("{}").body.unwrap()["chatActive"], json!(false));
    assert_eq!(
        ask(r#"{"recovery":true}"#).body.unwrap()["chatActive"],
        json!(false)
    );
    native
        .latch
        .handle("DELETE", &format!("{PREFIX}/{first}"), None)
        .unwrap();
    // Not held, an inference runs: refused, and nothing was taken (the next ask, once it ended, is
    // granted, which it would not be beside a stuck take).
    for body in ["{}", r#"{"recovery":true}"#] {
        assert_eq!(ask(body).body.unwrap()["chatActive"], json!(true), "{body}");
    }
    assert_eq!(native.latch.size(), 0);
    drop(running);
    grant(&native.latch, "{}");
}

/// noevia#3287: threads that count inferences while the hold is asked for over and over. A hold is
/// granted only in a step where none is counted: within it the workers' own `live` count is zero.
#[test]
fn the_front_hold_is_never_taken_beside_an_inference_counted_meanwhile() {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    let authority = lease::Authority::new();
    let gate = Arc::new(FrontGate {
        authority: authority.clone(),
        held: AtomicBool::new(false),
        barriers: AtomicUsize::new(0),
    });
    let (live, stop) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let (a, live, stop) = (authority.clone(), Arc::clone(&live), Arc::clone(&stop));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    if let Ok(counted) = a.enter_inference() {
                        live.fetch_add(1, Ordering::AcqRel);
                        std::hint::spin_loop();
                        live.fetch_sub(1, Ordering::AcqRel);
                        drop(counted);
                    }
                }
            })
        })
        .collect();
    let (mut taken, mut tries) = (0u32, 0u32);
    while taken < 500 && tries < 2_000_000 {
        tries += 1;
        // The take itself observes the workers: the authority's lock is held across it.
        let seen = authority.if_no_inference(|| live.load(Ordering::Acquire));
        if let Some(n) = seen {
            assert_eq!(n, 0, "an inference was counted beside the check");
        }
        if let Ok(leave) = gate.hold(false) {
            taken += 1;
            drop(leave);
        }
    }
    stop.store(true, Ordering::Release);
    for w in workers {
        w.join().unwrap();
    }
    assert!(taken > 0, "never idle in {tries} tries");
    // Mutation guard: with one counted, the hold is refused and stays free for the next ask.
    let running = authority.enter_inference().unwrap();
    assert_eq!(
        gate.hold(false).err(),
        Some(HoldFault::Busy { chat_active: true })
    );
    assert!(!gate.held.load(Ordering::Acquire));
    drop(running);
    assert!(gate.hold(true).is_ok());
}

/// noevia#3288 (4096-entry release lookup): an id this table granted is its own however many
/// were granted since; an id it did not grant (Node's, another table's) never is.
#[test]
fn every_id_this_table_granted_stays_its_own() {
    let authority = lease::Authority::new();
    let native = over_authority(&authority, || true);
    let other = over_authority(&lease::Authority::new(), || true);
    let first = grant(&native.latch, "{}");
    native
        .latch
        .handle("DELETE", &format!("{PREFIX}/{first}"), None)
        .unwrap();
    let mut last = String::new();
    for _ in 0..5000 {
        last = grant(&native.latch, "{}");
        assert!(is_hex32(&last), "{last}");
        native
            .latch
            .handle("DELETE", &format!("{PREFIX}/{last}"), None)
            .unwrap();
    }
    assert!(native.latch.issued(&first), "forgotten after 5000 grants");
    assert!(native.latch.issued(&last));
    assert!(!other.latch.issued(&first), "another table's id");
    assert!(!native.latch.issued(NODE_LEASE));
    assert!(!native.latch.issued(&"f".repeat(32)));
    assert!(!native.latch.issued(&first.to_uppercase()));
    assert!(!native.latch.issued(&first[..31]));
    // Released and forgotten by the table, still answered here: a renewal is a 404, not Node's.
    let renew = native
        .latch
        .handle("POST", &format!("{PREFIX}/{first}/renew"), None)
        .unwrap();
    assert_eq!(renew.status, 404);
}

/// noevia#3288 (lazy expiry): with the reaper running, a latch that is not renewed ends at its
/// TTL, owes its recovery and closes admission, while nothing calls the table at all.
#[tokio::test(start_paused = true)]
async fn the_reaper_ends_an_unrenewed_latch_on_time_with_no_call() {
    let authority = lease::Authority::new();
    let latch = over_authority(&authority, || true)
        .latch
        .with_limits(short());
    assert!(latch.spawn_reaper());
    let id = grant(&latch, r#"{"ticket":"11111111111111111111111111111111"}"#);
    tokio::time::sleep(Duration::from_millis(299)).await;
    assert!(!latch.recovery_owed() && !authority.recovery_pending());
    tokio::time::sleep(Duration::from_millis(2)).await;
    // `recovery_owed` and `issued` do not sweep: only the reaper ended it.
    assert!(latch.recovery_owed(), "the latch did not end at its TTL");
    assert!(authority.recovery_pending() && authority.enter_inference().is_err());
    assert!(latch.issued(&id));
    // Renewed, a latch lives to its hard cap and ends there, also with no other call.
    let latch = over_authority(&lease::Authority::new(), || true)
        .latch
        .with_limits(short());
    assert!(latch.spawn_reaper());
    let id = grant(&latch, "{}");
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = latch.handle("POST", &format!("{PREFIX}/{id}/renew"), None);
    }
    tokio::time::sleep(Duration::from_millis(101)).await;
    assert!(latch.recovery_owed(), "the latch passed its hard cap");
    // The reaper keeps no table alive.
    drop(latch);
    tokio::time::sleep(Duration::from_secs(120)).await;
}

/// Without a runtime nothing is spawned, and a latch still ends at the next call, as before.
#[test]
fn without_a_runtime_latches_end_at_the_next_call() {
    let latch = over_authority(&lease::Authority::new(), || true)
        .latch
        .with_limits(short());
    assert!(!latch.spawn_reaper());
    grant(&latch, "{}");
    std::thread::sleep(Duration::from_millis(320));
    assert!(!latch.recovery_owed());
    assert_eq!(latch.reap(), None);
    assert!(latch.recovery_owed());
}

#[tokio::test]
async fn a_hold_preempts_background_work_first_and_changes_nothing_else() {
    // noevia#4179: with no registrant the hold is exactly as before (the tests above); with one, it is told.
    let (port, seen) = fake_node().await;
    let mut m = lookup(port, &[]).unwrap();
    let registry = engine_admission::background::Registry::new();
    m.background = registry.clone();
    let bg = registry.register("loop");
    assert!(!bg.is_preempted());
    assert!(!registry.pending_within(Duration::from_secs(60)));
    let hold = m.acquire("QA reload", LONG, false).await.unwrap();
    assert!(bg.is_preempted());
    assert!(registry.pending_within(Duration::from_secs(60)));
    assert_eq!(lease_calls(&seen), vec![format!("POST {PREFIX}")]);
    hold.release().await;
    // A refused hold (no Node) preempts too: maintenance asked either way.
    let mut dead = lookup(dead_port().await, &[]).unwrap();
    dead.background = registry.clone();
    let late = registry.register("loop");
    let refused = dead.acquire("QA reload", LONG, false).await.unwrap_err();
    assert!(matches!(refused, HoldError::NodeUnavailable), "{refused:?}");
    assert!(late.is_preempted());
}

#[tokio::test]
async fn a_refused_reservation_or_a_front_with_no_gate_preempts_no_background_work() {
    // noevia#4179 review r1: background work stops only for a hold that is really being asked for.
    let (port, _seen) = fake_node().await;
    let mut m = lookup(port, &[]).unwrap();
    let registry = engine_admission::background::Registry::new();
    m.background = registry.clone();
    let first = registry.register("loop");
    let hold = m.acquire("QA reload", LONG, false).await.unwrap();
    assert!(first.is_preempted());
    // A second hold while the first is held is Busy at the reservation: nothing registered after is told.
    let late = registry.register("loop");
    let busy = m.acquire("QA reload", LONG, false).await.unwrap_err();
    assert!(matches!(busy, HoldError::Busy), "{busy:?}");
    let busy_run = m
        .acquire_for_run("QA run", Duration::from_secs(60))
        .await
        .unwrap_err();
    assert!(matches!(busy_run, HoldRefusal::Busy), "{busy_run:?}");
    assert!(!late.is_preempted(), "a refused reservation asked nothing");
    hold.release().await;

    // A front with no gate cannot hold: NeedsGate, and nobody is told.
    let mut nogate = lookup(port, &[]).unwrap();
    nogate.gate = None;
    nogate.background = registry.clone();
    let still = registry.register("loop");
    let refused = nogate.acquire("QA reload", LONG, false).await.unwrap_err();
    assert!(matches!(refused, HoldError::NeedsGate), "{refused:?}");
    assert!(!still.is_preempted());
}
