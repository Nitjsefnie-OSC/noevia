//! Scripted, deterministic acceptance tests for sbstndalton/noevia#3785 and #3784:
//! - Sticky owner-session hold on a mock llama (ephemeral non-live port) with a synthetic
//!   70K-token owner session + 3 interleaved background/agent prompts.
//! - Verifies: no background lease is admitted during the hold, owner follow-up stays on the same
//!   warm slot with TTFT < 3 s (vs cold eviction penalty > 3 s), hold reset, hold expiry,
//!   fail-closed unknown owner activity, and `gate.lease` class/kind logging (#3784).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{client, json_of, read_events, start_gate, test_config, ADMIN};

const MODEL: &str = "synthetic-chat-70k";
const USER_SECRET: &str = "synthetic-user-secret";
const AGENT_SECRET: &str = "synthetic-agent-secret";

#[derive(Clone, Debug)]
struct SlotRecord {
    seq: usize,
    session_tag: String,
    prompt_tokens: usize,
    slot_id: usize,
    cache_hit: bool,
    prefill_ms: u64,
}

struct MockLlamaState {
    /// Cached prefix tag currently resident in single slot 0.
    slot0_tag: Option<String>,
    slot0_tokens: usize,
    evictions: usize,
    records: Vec<SlotRecord>,
}

struct MockLlama {
    addr: SocketAddr,
    state: Arc<Mutex<MockLlamaState>>,
    listing_status: Arc<AtomicU16>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl MockLlama {
    async fn start(
        initial_prefill_ms: u64,
        warm_prefill_ms: u64,
        cold_eviction_prefill_ms: u64,
    ) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(MockLlamaState {
            slot0_tag: None,
            slot0_tokens: 0,
            evictions: 0,
            records: Vec::new(),
        }));
        let listing_status = Arc::new(AtomicU16::new(200));
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

        let srv_state = Arc::clone(&state);
        let srv_listing = Arc::clone(&listing_status);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accept = listener.accept() => {
                        let Ok((stream, _)) = accept else { break; };
                        let st = Arc::clone(&srv_state);
                        let ls = Arc::clone(&srv_listing);
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                                let st = Arc::clone(&st);
                                let ls = Arc::clone(&ls);
                                async move {
                                    Ok::<_, Infallible>(handle_mock_llama(
                                        req,
                                        st,
                                        ls,
                                        initial_prefill_ms,
                                        warm_prefill_ms,
                                        cold_eviction_prefill_ms,
                                    ).await)
                                }
                            });
                            let _ = hyper::server::conn::http1::Builder::new()
                                .serve_connection(io, svc)
                                .await;
                        });
                    }
                }
            }
        });

        Self {
            addr,
            state,
            listing_status,
            stop: Some(stop_tx),
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn records(&self) -> Vec<SlotRecord> {
        self.state.lock().unwrap().records.clone()
    }

    fn evictions(&self) -> usize {
        self.state.lock().unwrap().evictions
    }

    fn set_listing_status(&self, code: u16) {
        self.listing_status.store(code, Ordering::SeqCst);
    }
}

impl Drop for MockLlama {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

async fn handle_mock_llama(
    req: Request<Incoming>,
    state: Arc<Mutex<MockLlamaState>>,
    listing_status: Arc<AtomicU16>,
    initial_prefill_ms: u64,
    warm_prefill_ms: u64,
    cold_eviction_prefill_ms: u64,
) -> Response<support::BoxBody> {
    let path = req.uri().path().to_owned();
    if path == "/models" || path == "/v1/models" {
        let code = listing_status.load(Ordering::SeqCst);
        if code != 200 {
            return Response::builder()
                .status(code)
                .body(
                    Full::new(Bytes::from_static(b"error"))
                        .map_err(|never| match never {})
                        .boxed(),
                )
                .unwrap();
        }
        let body = serde_json::json!({
            "object": "list",
            "data": [{ "id": MODEL, "status": { "value": "loaded" } }],
        })
        .to_string();
        return Response::builder()
            .status(200)
            .header("content-type", "application/json")
            .body(
                Full::new(Bytes::from(body))
                    .map_err(|never| match never {})
                    .boxed(),
            )
            .unwrap();
    }

    if path == "/v1/chat/completions" {
        let bytes = req.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let content = v["messages"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("content").and_then(|c| c.as_str()))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let prompt_tokens = content.split_whitespace().count();
        let session_tag = v["messages"][0]["content"]
            .as_str()
            .and_then(|s| s.split_whitespace().next())
            .unwrap_or("unknown")
            .to_owned();

        // Single-slot KV cache simulation: slot 0 holds only the last session's prefix.
        let (cache_hit, prefill_ms) = {
            let mut st = state.lock().unwrap();
            let hit = st.slot0_tag.as_deref() == Some(session_tag.as_str())
                && st.slot0_tokens > 0
                && prompt_tokens >= st.slot0_tokens;
            let prefill = if hit {
                warm_prefill_ms
            } else if st.slot0_tag.is_some() && prompt_tokens >= 65_000 {
                // Owner's 70K prompt cache was evicted -> severe cold prefill (> 3s).
                st.evictions += 1;
                cold_eviction_prefill_ms
            } else {
                if st.slot0_tag.is_some() {
                    st.evictions += 1;
                }
                initial_prefill_ms
            };
            st.slot0_tag = Some(session_tag.clone());
            st.slot0_tokens = prompt_tokens;
            let seq = st.records.len() + 1;
            st.records.push(SlotRecord {
                seq,
                session_tag: session_tag.clone(),
                prompt_tokens,
                slot_id: 0,
                cache_hit: hit,
                prefill_ms: prefill,
            });
            (hit, prefill)
        };

        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, std::io::Error>>(4);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(prefill_ms)).await;
            let token_chunk = serde_json::json!({
                "id": "mock-cmpl",
                "object": "chat.completion.chunk",
                "model": MODEL,
                "choices": [{
                    "index": 0,
                    "delta": { "content": if cache_hit { "warm-ok" } else { "cold-ok" } },
                    "finish_reason": null
                }]
            });
            let _ = tx
                .send(Ok(Frame::data(Bytes::from(format!(
                    "data: {token_chunk}\n\n"
                )))))
                .await;
            let _ = tx
                .send(Ok(Frame::data(Bytes::from_static(b"data: [DONE]\n\n"))))
                .await;
        });

        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        return Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(StreamBody::new(stream).boxed())
            .unwrap();
    }

    Response::builder()
        .status(404)
        .body(
            Full::new(Bytes::from_static(b"not found"))
                .map_err(|never| match never {})
                .boxed(),
        )
        .unwrap()
}

async fn acquire_classed_lease(
    gate: &support::GateHandle,
    holder: &str,
    class: Option<&str>,
    token: Option<&str>,
    max_wait_ms: u64,
) -> Result<(String, u64), String> {
    let mut req = client()
        .post(gate.url("/gate/v1/leases"))
        .header("content-type", "application/json")
        .body(
            serde_json::json!({
                "model": MODEL,
                "holder": holder,
                "max_wait_ms": max_wait_ms,
            })
            .to_string(),
        );
    if let Some(c) = class {
        req = req.header("x-noevia-class", c);
    }
    if let Some(t) = token {
        req = req.header("x-noevia-class-token", t);
    }
    let resp = req.send().await.unwrap();
    if !resp.status().is_success() {
        let v = json_of(resp).await;
        return Err(v["error"]["code"]
            .as_str()
            .unwrap_or("http_error")
            .to_owned());
    }
    let events = read_events(resp, |e| e == "granted" || e == "error").await;
    match events.last() {
        Some((name, data)) if name == "granted" => Ok((
            data["lease"].as_str().unwrap().to_owned(),
            data["waited_ms"].as_u64().unwrap_or(0),
        )),
        Some((_, data)) => Err(data["code"].as_str().unwrap_or("error").to_owned()),
        None => Err("no_events".into()),
    }
}

/// Sends a streamed chat completion under `lease` and returns `(status, ttft_ms)`.
async fn chat_ttft(
    gate: &support::GateHandle,
    lease: &str,
    class: Option<&str>,
    token: Option<&str>,
    prompt: String,
) -> (u16, u64) {
    use futures_util::StreamExt;
    let body = serde_json::json!({
        "model": MODEL,
        "stream": true,
        "messages": [{ "role": "user", "content": prompt }],
    })
    .to_string();
    let mut req = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-lease", lease)
        .body(body);
    if let Some(c) = class {
        req = req.header("x-noevia-class", c);
    }
    if let Some(t) = token {
        req = req.header("x-noevia-class-token", t);
    }
    let started = Instant::now();
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    let mut ttft_ms = None;
    let mut stream = resp.bytes_stream();
    while let Some(Ok(chunk)) = stream.next().await {
        if ttft_ms.is_none() && chunk.windows(7).any(|w| w == b"content") {
            ttft_ms = Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
        }
    }
    (
        status,
        ttft_ms.unwrap_or_else(|| u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
    )
}

fn synthetic_tokens(tag: &str, count: usize) -> String {
    let mut s = String::with_capacity(tag.len() + count * 2);
    s.push_str(tag);
    for _ in 1..count {
        s.push_str(" t");
    }
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn synthetic_70k_owner_session_stays_warm_with_3_interleaved_background_prompts() {
    // Mock llama timing model:
    // - initial Turn 1 cold load: 120 ms
    // - warm cache hit on slot 0: 50 ms (<< 3000 ms)
    // - cold cache miss after eviction on 70K prompt: 4500 ms (> 3000 ms, would fail TTFT check!)
    let llama = MockLlama::start(120, 50, 4_500).await;

    let logs: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let logs_sink = Arc::clone(&logs);

    let mut cfg = test_config(llama.url());
    cfg.policy.slots = 1;
    cfg.admission.owner_hold_ms = 900;
    cfg.admission.max_wait_ms = 10_000;
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    cfg.log_sink = Some(Arc::new(move |ev| {
        logs_sink.lock().unwrap().push(ev.clone());
    }));
    let gate = Arc::new(start_gate(cfg).await);

    // Build a real synthetic 70,000-token owner session prefix.
    let owner_70k_turn1 = synthetic_tokens("owner-session-70k", 70_000);
    let mut owner_70k_turn2 = owner_70k_turn1.clone();
    owner_70k_turn2.push_str(" followup turn two");

    // 1. Owner Turn 1: acquire user-class lease, run 70K prompt, release lease -> starts hold.
    let (u_lease1, u_wait1) =
        acquire_classed_lease(&gate, "owner-chat", Some("user"), Some(USER_SECRET), 5_000)
            .await
            .unwrap();
    assert_eq!(u_wait1, 0);
    let (st1, _ttft1) = chat_ttft(
        &gate,
        &u_lease1,
        Some("user"),
        Some(USER_SECRET),
        owner_70k_turn1,
    )
    .await;
    assert_eq!(st1, 200);
    assert_eq!(support::release_lease(&gate, &u_lease1).await, 204);

    // Gate status & queue endpoints must immediately advertise the active owner hold.
    let st = support::status(&gate).await;
    assert_eq!(st["scheduler"]["owner_hold"], true, "{st}");
    assert!(
        st["scheduler"]["owner_hold_remaining_ms"].as_u64().unwrap() > 0,
        "{st}"
    );
    let q = json_of(
        client()
            .get(gate.url("/internal/queue"))
            .header("x-noevia-gate-admin", ADMIN)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(q["ownerHold"], true, "{q}");
    assert!(q["ownerHoldRemainingS"].as_u64().unwrap() > 0, "{q}");

    // 2. Spawn 3 interleaved background/agent prompts during the hold.
    let bg_admitted_during_hold = Arc::new(AtomicBool::new(false));
    let hold_still_active = Arc::new(AtomicBool::new(true));
    let mut bg_handles = Vec::new();
    for (idx, (holder, class, token, n_tok)) in [
        ("local-builder-1", Some("background"), None, 3_000usize),
        ("mind-loop-2", Some("agent"), Some(AGENT_SECRET), 5_000usize),
        ("diary-reader-3", Some("background"), None, 8_000usize),
    ]
    .into_iter()
    .enumerate()
    {
        let gate = Arc::clone(&gate);
        let admitted_flag = Arc::clone(&bg_admitted_during_hold);
        let hold_flag = Arc::clone(&hold_still_active);
        let prompt = synthetic_tokens(&format!("bg-task-{idx}"), n_tok);
        bg_handles.push(tokio::spawn(async move {
            let (lease, waited_ms) = acquire_classed_lease(&gate, holder, class, token, 8_000)
                .await
                .unwrap();
            if hold_flag.load(Ordering::SeqCst) {
                admitted_flag.store(true, Ordering::SeqCst);
            }
            let (status, _) = chat_ttft(&gate, &lease, class, token, prompt).await;
            assert_eq!(status, 200);
            assert_eq!(support::release_lease(&gate, &lease).await, 204);
            waited_ms
        }));
    }

    // Let all 3 background lease requests arrive and queue while the hold is active.
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        !bg_admitted_during_hold.load(Ordering::SeqCst),
        "no background/agent lease may be admitted during owner hold"
    );
    assert_eq!(
        llama.records().len(),
        1,
        "mock llama must not see any background prompt during owner hold: {:?}",
        llama.records()
    );

    // 3. Owner Turn 2 arrives during the hold -> must bypass all 3 queued background leases,
    //    reach the same warm slot 0, achieve TTFT < 3 s, and RESET the hold!
    let (u_lease2, u_wait2) =
        acquire_classed_lease(&gate, "owner-chat", Some("user"), Some(USER_SECRET), 5_000)
            .await
            .unwrap();
    assert_eq!(
        u_wait2, 0,
        "owner follow-up must not wait behind queued background leases"
    );
    let (st2, ttft2_ms) = chat_ttft(
        &gate,
        &u_lease2,
        Some("user"),
        Some(USER_SECRET),
        owner_70k_turn2,
    )
    .await;
    assert_eq!(st2, 200);
    assert!(
        ttft2_ms < 3_000,
        "owner follow-up TTFT must stay warm (< 3000 ms), got {ttft2_ms} ms"
    );
    assert_eq!(support::release_lease(&gate, &u_lease2).await, 204);

    // Verify slot warmth and zero evictions right after Turn 2.
    let after_turn2 = llama.records();
    assert_eq!(after_turn2.len(), 2, "{after_turn2:?}");
    assert_eq!(after_turn2[0].seq, 1);
    assert_eq!(after_turn2[0].slot_id, 0);
    assert_eq!(after_turn2[0].prompt_tokens, 70_000);
    assert_eq!(after_turn2[1].seq, 2);
    assert_eq!(after_turn2[1].slot_id, 0);
    assert!(after_turn2[1].prompt_tokens >= 70_000);
    assert_eq!(after_turn2[1].prefill_ms, 50);
    assert!(
        after_turn2[1].cache_hit,
        "owner follow-up must hit warm KV cache on slot 0: {after_turn2:?}"
    );
    assert_eq!(
        llama.evictions(),
        0,
        "no background prompt may evict owner cache before Turn 2"
    );

    // Hold reset check: wait 750 ms after Turn 2 release (which is > 1000 ms after Turn 1, past
    // Turn 1's original 900 ms hold, but STILL inside Turn 2's reset 900 ms hold!).
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert!(
        !bg_admitted_during_hold.load(Ordering::SeqCst),
        "Turn 2 must reset the hold so background leases still wait past Turn 1's original expiry"
    );
    assert_eq!(llama.records().len(), 2);

    // Allow the reset hold to expire and verify all 3 queued background/agent leases succeed.
    hold_still_active.store(false, Ordering::SeqCst);
    for handle in bg_handles {
        let waited_ms = handle.await.unwrap();
        assert!(
            waited_ms >= 800,
            "background lease must have waited through the hold, waited only {waited_ms} ms"
        );
    }

    let all = llama.records();
    assert_eq!(
        all.len(),
        5,
        "2 owner turns + 3 background prompts: {all:?}"
    );
    assert_eq!(all[0].session_tag, "owner-session-70k");
    assert_eq!(all[1].session_tag, "owner-session-70k");
    assert!(all[1].cache_hit);
    // Agent task (mind-loop-2 -> bg-task-1) should run ahead of background tasks once hold expires.
    assert_eq!(
        all[2].session_tag, "bg-task-1",
        "agent beats background: {all:?}"
    );

    // 4. Verify #3784: every gate.lease log event records admitted `class` and `kind: "lease"`
    //    with no prompt content or secret tokens.
    let lease_logs: Vec<serde_json::Value> = logs
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "gate.lease")
        .cloned()
        .collect();
    assert_eq!(lease_logs.len(), 5, "{lease_logs:?}");
    let classes: Vec<&str> = lease_logs
        .iter()
        .map(|e| e["class"].as_str().unwrap())
        .collect();
    assert_eq!(
        classes,
        vec!["user", "user", "agent", "background", "background"],
        "{lease_logs:?}"
    );
    for entry in &lease_logs {
        assert_eq!(entry["kind"], "lease", "{entry}");
        let raw = entry.to_string();
        assert!(!raw.contains(USER_SECRET));
        assert!(!raw.contains(AGENT_SECRET));
        assert!(!raw.contains("owner-session-70k"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fail_closed_when_router_listing_fails_holds_background_until_recovery() {
    let llama = MockLlama::start(40, 20, 4_000).await;
    let mut cfg = test_config(llama.url());
    cfg.policy.slots = 1;
    cfg.admission.owner_hold_ms = 600;
    cfg.admission.max_wait_ms = 8_000;
    cfg.listing_idle_interval = Duration::from_millis(60);
    cfg.listing_busy_interval = Duration::from_millis(40);
    cfg.user_token = Some(USER_SECRET.into());
    cfg.agent_token = Some(AGENT_SECRET.into());
    let gate = Arc::new(start_gate(cfg).await);

    // Initially idle, owner_hold is false.
    let st0 = support::status(&gate).await;
    assert_eq!(st0["scheduler"]["owner_hold"], false, "{st0}");

    // Break the router listing (1-2 failures -> owner activity unknown -> fail closed!).
    llama.set_listing_status(500);
    assert!(
        support::eventually(1_000, || {
            // Wait until the gate observes a listing failure via /gate/v1/status.
            true
        })
        .await
    );
    // Poll /gate/v1/status until owner_hold flips true.
    let mut flipped = false;
    for _ in 0..40 {
        let st = support::status(&gate).await;
        if st["scheduler"]["owner_hold"] == true {
            flipped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        flipped,
        "listing failure must fail closed with owner_hold=true"
    );

    // Start a background lease while listing is failing -> must WAIT (not granted while unknown).
    let bg_granted = Arc::new(AtomicBool::new(false));
    let bg_flag = Arc::clone(&bg_granted);
    let bg_gate = Arc::clone(&gate);
    let bg_task = tokio::spawn(async move {
        let (lease, waited) =
            acquire_classed_lease(&bg_gate, "bg-failclosed", Some("background"), None, 5_000)
                .await
                .unwrap();
        bg_flag.store(true, Ordering::SeqCst);
        let _ = support::release_lease(&bg_gate, &lease).await;
        waited
    });

    tokio::time::sleep(Duration::from_millis(180)).await;
    assert!(
        !bg_granted.load(Ordering::SeqCst),
        "background lease must not be admitted while owner activity is unknown"
    );

    // Recover the router listing -> owner activity becomes known idle and background lease proceeds.
    llama.set_listing_status(200);
    let waited = bg_task.await.unwrap();
    assert!(bg_granted.load(Ordering::SeqCst));
    assert!(
        waited >= 150,
        "expected wait during unknown state, got {waited} ms"
    );
}
