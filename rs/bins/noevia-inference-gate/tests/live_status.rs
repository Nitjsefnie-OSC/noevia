//! `GET /gate/v1/events` and `GET /gate/v1/state`: the live status of a request, over a scripted engine
//! that writes its answers as the real one does (reading progress only when it is asked for).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod support;

use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response};
use noevia_inference_gate::live::LiveStatus;
use noevia_inference_gate::GateConfig;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{client, eventually, json_of, start_gate, test_config, GateHandle, ADMIN};
use tokio::sync::mpsc;

const MODEL: &str = "synthetic-chat";
const USER: &str = "synthetic-user-secret";
const AGENT: &str = "synthetic-agent-secret";
const HERMES: &str = "synthetic-hermes-secret";

// ---- the engine ----

#[derive(Default)]
struct Seen {
    status: String,
    /// `METHOD /path?query` of everything it was asked.
    asked: Vec<String>,
    /// The chat requests as they came.
    bodies: Vec<Value>,
    headers: Vec<hyper::HeaderMap>,
    /// How long it takes to say what it can do.
    props_ms: u64,
}

struct Engine {
    url: String,
    seen: Arc<Mutex<Seen>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type Answer = Response<http_body_util::combinators::BoxBody<Bytes, std::io::Error>>;

fn whole(status: u16, body: &Value) -> Answer {
    let mut response = Response::new(
        Full::new(Bytes::from(body.to_string()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = hyper::StatusCode::from_u16(status).unwrap();
    response
        .headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    response
}

fn data(v: &Value) -> String {
    format!("data: {v}\n\n")
}

fn delta(delta: &Value) -> Value {
    json!({ "choices": [{ "finish_reason": null, "index": 0, "delta": delta }], "object": "chat.completion.chunk" })
}

/// The steps of a script: `["wait", ms]`, `["load", ms]`, `["read", total, kept, done, why?]`, `["think", "text"]`,
/// `["say", "text"]`, `["end", "finish_reason"]`, `["done"]`, `["error", code, "type", "message"]`, `["break"]`,
/// `["raw", "bytes"]`.
async fn play(steps: Vec<Value>, progress: bool, tx: mpsc::Sender<Result<Bytes, std::io::Error>>) {
    for step in steps {
        let text = |i: usize| step[i].as_str().unwrap_or_default().to_owned();
        let n = |i: usize| step[i].as_u64().unwrap_or(0);
        let out = match step[0].as_str().unwrap() {
            "wait" => {
                tokio::time::sleep(Duration::from_millis(n(1))).await;
                continue;
            }
            "read" if !progress => continue,
            "read" => {
                let mut event = delta(&json!({ "role": "assistant", "content": null }));
                event["prompt_progress"] =
                    json!({ "total": n(1), "cache": n(2), "processed": n(3), "time_ms": 1000 });
                if !step[4].is_null() {
                    event["prompt_progress"]["why"] = step[4].clone();
                }
                data(&event)
            }
            "think" => data(&delta(&json!({ "reasoning_content": text(1) }))),
            "say" => data(&delta(&json!({ "content": text(1) }))),
            "end" => data(
                &json!({ "choices": [{ "finish_reason": text(1), "index": 0, "delta": {} }], "timings": { "predicted_n": 77 } }),
            ),
            "done" => "data: [DONE]\n\n".into(),
            "error" => {
                data(&json!({ "error": { "code": n(1), "type": text(2), "message": text(3) } }))
            }
            "raw" => text(1),
            "break" => {
                let _ = tx.send(Err(std::io::Error::other("gone"))).await;
                return;
            }
            other => panic!("unknown step {other}"),
        };
        if tx.send(Ok(Bytes::from(out))).await.is_err() {
            return;
        }
    }
}

async fn answer(seen: Arc<Mutex<Seen>>, req: Request<Incoming>) -> Result<Answer, std::io::Error> {
    let at = format!("{} {}", req.method(), req.uri());
    let headers = req.headers().clone();
    let path = req.uri().path().to_owned();
    let body = req.into_body().collect().await.unwrap().to_bytes();
    let status = {
        let mut s = seen.lock().unwrap();
        s.asked.push(at);
        s.status.clone()
    };
    if status == "down" {
        return Err(std::io::Error::other("down"));
    }
    match path.as_str() {
        "/models" => Ok(whole(
            200,
            &json!({ "data": [{ "id": MODEL, "status": { "value": status, "args": [] } }] }),
        )),
        "/props" => {
            let ms = seen.lock().unwrap().props_ms;
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok(whole(200, &json!({ "total_slots": 2 })))
        }
        "/v1/chat/completions" => {
            let request: Value = serde_json::from_slice(&body).unwrap();
            {
                let mut s = seen.lock().unwrap();
                s.bodies.push(request.clone());
                s.headers.push(headers);
            }
            let mut steps = request["script"].as_array().cloned().unwrap_or_default();
            // What happens before the engine's headers.
            while let Some(first) = steps.first().cloned() {
                match first[0].as_str().unwrap() {
                    "load" => {
                        tokio::time::sleep(Duration::from_millis(first[1].as_u64().unwrap())).await;
                        seen.lock().unwrap().status = "loaded".into();
                    }
                    "status" => {
                        return Ok(whole(
                            u16::try_from(first[1].as_u64().unwrap()).unwrap(),
                            &first[2],
                        ))
                    }
                    "full" => {
                        let text = &first[if request["return_progress"] == true {
                            2
                        } else {
                            1
                        }];
                        let mut r = Response::new(
                            Full::new(Bytes::from(text.as_str().unwrap().to_owned()))
                                .map_err(|never| match never {})
                                .boxed(),
                        );
                        r.headers_mut()
                            .insert("content-type", "text/event-stream".parse().unwrap());
                        return Ok(r);
                    }
                    "hangup" => return Err(std::io::Error::other("gone")),
                    _ => break,
                }
                steps.remove(0);
            }
            let (tx, rx) = mpsc::channel(1);
            let progress = request["return_progress"] == true;
            tokio::spawn(play(steps, progress, tx));
            let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|item| (item.map(Frame::data), rx))
            });
            let mut response = Response::new(BodyExt::boxed(StreamBody::new(stream)));
            response
                .headers_mut()
                .insert("content-type", "text/event-stream".parse().unwrap());
            Ok(response)
        }
        _ => Ok(whole(404, &json!({}))),
    }
}

async fn engine(status: &str) -> Engine {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Seen {
        status: status.into(),
        ..Seen::default()
    }));
    let shared = Arc::clone(&seen);
    let task = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let seen = Arc::clone(&shared);
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |req| answer(Arc::clone(&seen), req));
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
                    .await;
            });
        }
    });
    Engine { url, seen, task }
}

// ---- the gate and its clients ----

fn limits() -> LiveStatus {
    LiveStatus {
        find_wait: Duration::from_millis(400),
        linger: Duration::from_millis(400),
        keep: Duration::from_millis(1_500),
        every: Duration::from_millis(60),
        keep_alive: Duration::from_secs(5),
        ..LiveStatus::default()
    }
}

async fn setup(status: &str, change: impl FnOnce(&mut GateConfig)) -> (Engine, Arc<GateHandle>) {
    let engine = engine(status).await;
    let gate = gate_on(&engine, change).await;
    (engine, gate)
}

async fn gate_on(engine: &Engine, change: impl FnOnce(&mut GateConfig)) -> Arc<GateHandle> {
    let mut cfg = test_config(engine.url.clone());
    cfg.user_token = Some(USER.into());
    cfg.agent_token = Some(AGENT.into());
    cfg.hermes_agent_token = Some(HERMES.into());
    cfg.live_status = Some(limits());
    change(&mut cfg);
    Arc::new(start_gate(cfg).await)
}

struct Ask<'a> {
    token: &'a str,
    ticket: Option<&'a str>,
    lease: Option<&'a str>,
    class: &'a str,
    stream: bool,
}

const ASK: Ask<'static> = Ask {
    token: USER,
    ticket: None,
    lease: None,
    class: "user",
    stream: true,
};

fn with(ticket: &str) -> Ask<'_> {
    Ask {
        ticket: Some(ticket),
        ..ASK
    }
}

async fn ask(gate: &GateHandle, how: &Ask<'_>, script: Value) -> reqwest::Response {
    let mut request = client()
        .post(gate.url("/v1/chat/completions"))
        .header("content-type", "application/json")
        .header("x-noevia-class", how.class)
        .header("x-noevia-class-token", how.token)
        .body(json!({ "model": MODEL, "stream": how.stream, "script": script }).to_string());
    if let Some(ticket) = how.ticket {
        request = request.header("x-noevia-ticket", ticket);
    }
    if let Some(lease) = how.lease {
        request = request.header("x-noevia-lease", lease);
    }
    request.send().await.unwrap()
}

/// A request in the background; the task gives its whole answer.
fn start(
    gate: &Arc<GateHandle>,
    ticket: &'static str,
    script: Value,
) -> tokio::task::JoinHandle<String> {
    let gate = Arc::clone(gate);
    tokio::spawn(async move {
        let answer = ask(&gate, &with(ticket), script).await;
        answer.text().await.unwrap_or_else(|_| "<cut>".into())
    })
}

async fn follow(gate: &GateHandle, ticket: &str, token: &str, query: &str) -> reqwest::Response {
    client()
        .get(gate.url(&format!("/gate/v1/events{query}")))
        .header("x-noevia-ticket", ticket)
        .header("x-noevia-class-token", token)
        .send()
        .await
        .unwrap()
}

async fn once(gate: &GateHandle, ticket: &str) -> Value {
    json_of(follow(gate, ticket, USER, "?once=1").await).await
}

/// Every event of a feed until it closes.
async fn all(response: reqwest::Response) -> Vec<Value> {
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    support::read_events(response, |_| false)
        .await
        .into_iter()
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, event)| {
            assert_eq!(name, "status");
            event
        })
        .collect()
}

fn states(events: &[Value]) -> Vec<&str> {
    let mut out: Vec<&str> = events
        .iter()
        .map(|e| e["state"].as_str().unwrap())
        .collect();
    out.dedup();
    out
}

fn first<'a>(events: &'a [Value], state: &str) -> &'a Value {
    events
        .iter()
        .find(|e| e["state"] == state)
        .unwrap_or_else(|| panic!("no {state} in {events:#?}"))
}

/// Polls the state of a ticket until `check` holds.
async fn until(gate: &GateHandle, ticket: &str, check: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let now = once(gate, ticket).await;
        if check(&now) {
            return now;
        }
        assert!(Instant::now() < deadline, "last: {now}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn lease(gate: &GateHandle, ticket: &str) -> reqwest::Response {
    client()
        .post(gate.url("/gate/v1/leases"))
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", USER)
        .header("x-noevia-ticket", ticket)
        .body(json!({ "model": MODEL }).to_string())
        .send()
        .await
        .unwrap()
}

async fn granted(gate: &GateHandle, ticket: &str) -> String {
    let events = support::read_events(lease(gate, ticket).await, |e| e == "granted").await;
    events.last().unwrap().1["lease"].as_str().unwrap().into()
}

async fn hold(gate: &GateHandle) -> String {
    let answer = client()
        .post(gate.url("/gate/v1/maintenance"))
        .header("x-noevia-gate-admin", ADMIN)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 201);
    json_of(answer).await["hold"].as_str().unwrap().into()
}

async fn end_hold(gate: &GateHandle, hold: &str) {
    client()
        .delete(gate.url(&format!("/gate/v1/maintenance/{hold}")))
        .header("x-noevia-gate-admin", ADMIN)
        .send()
        .await
        .unwrap();
}

/// A normal answer: reads 9,000 tokens (1,000 kept), thinks, writes.
fn normal() -> Value {
    json!([
        ["read", 9000, 1000, 1000],
        ["wait", 120],
        ["read", 9000, 1000, 5000],
        ["wait", 120],
        ["read", 9000, 1000, 9000],
        ["think", "hm"],
        ["wait", 120],
        ["say", "one"],
        ["wait", 120],
        ["say", "two"],
        ["end", "stop"],
        ["done"]
    ])
}

// ---- a request from beginning to end ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_is_followed_from_reading_to_its_end() {
    let (engine, gate) = setup("loaded", |_| {}).await;
    // Asked for before the request is there.
    let feed = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move { all(follow(&gate, "t1", USER, "").await).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    start(&gate, "t1", normal()).await.unwrap();
    let events = feed.await.unwrap();
    let mut path = states(&events);
    path.retain(|s| *s != "waiting");
    assert_eq!(path, ["reading", "writing", "done"]);
    let mut last = 0;
    for e in &events {
        assert_eq!((&e["v"], &e["call"]), (&json!(1), &json!(1)));
        assert!(e["seq"].as_u64().unwrap() > last);
        last = e["seq"].as_u64().unwrap();
        assert!(e["at"].as_u64().unwrap() >= e["since"].as_u64().unwrap());
        assert_eq!(e["final"], e["state"] == "done");
        assert!(e["read"].is_null() || e["state"] == "reading");
        assert_eq!(e["write"].is_object(), e["state"] == "writing");
        assert_eq!(e["end"].is_object(), e["state"] == "done");
        let mut keys: Vec<&String> = e.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "at", "call", "end", "final", "read", "seq", "since", "slowedBy", "state", "v",
                "wait", "write"
            ]
        );
    }
    let half = events.iter().find(|e| e["read"]["done"] == 5000).unwrap();
    assert_eq!(half["read"]["pct"], 50);
    assert_eq!(half["read"]["kept"], 1000);
    assert_eq!(half["read"]["anew"], "partly");
    assert_eq!(half["read"]["why"], "unknown");
    let writing: Vec<&Value> = events.iter().filter(|e| e["state"] == "writing").collect();
    assert_eq!(writing[0]["write"]["thinking"], true);
    assert_eq!(writing.last().unwrap()["write"]["thinking"], false);
    let end = &events.last().unwrap()["end"];
    assert_eq!(
        (&end["why"], &end["retry"]),
        (&json!("finished"), &json!(false))
    );
    assert_eq!(end["tokens"], 77, "the engine's own count");
    assert!(end["readS"].as_f64().unwrap() >= 0.2, "{end}");
    assert!(end["writeS"].as_f64().unwrap() >= 0.2, "{end}");
    // Still there for one who comes late, and gone after a while.
    assert_eq!(all(follow(&gate, "t1", USER, "").await).await.len(), 1);
    assert_eq!(once(&gate, "t1").await["final"], true);
    tokio::time::sleep(Duration::from_millis(1_700)).await;
    assert_eq!(once(&gate, "t1").await["error"]["code"], "no_such_ticket");
    // The engine was asked for nothing but its listing and the chat.
    for asked in &engine.seen.lock().unwrap().asked {
        assert!(
            asked == "GET /models" || asked == "POST /v1/chat/completions",
            "{asked}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_answer_is_the_same_with_and_without_a_ticket() {
    let (engine, gate) = setup("loaded", |_| {}).await;
    let mut script = normal().as_array().unwrap().clone();
    // Events cut over chunks, more than one event in a chunk, and an end without a line end.
    let event = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null}}],\"prompt_progress\":{\"total\":3,\"cache\":0,\"processed\":3,\"time_ms\":1}}\n\n";
    script.insert(5, json!(["raw", ":\n\ndata: {\"choices\":[{\"del"]));
    script.insert(6, json!(["wait", 30]));
    script.insert(
        7,
        json!([
            "raw",
            "ta\":{\"content\":\"cut\"}}]}\n\ndata: {\"a\":1}\n\n"
        ]),
    );
    script.push(json!(["raw", "data: the en"]));
    let plain = ask(&gate, &ASK, json!(script)).await;
    let plain_headers = plain.headers().clone();
    let plain = plain.bytes().await.unwrap();
    assert!(!plain.is_empty() && !String::from_utf8_lossy(&plain).contains("prompt_progress"));
    // With the ticket the engine also sends events the client never asked for, whole and cut.
    let mut more = script.clone();
    more.insert(1, json!(["raw", &event[..40]]));
    more.insert(2, json!(["wait", 30]));
    more.insert(
        3,
        json!([
            "raw",
            format!("{}{event}{}", &event[40..], &event[..event.len() - 1])
        ]),
    );
    more.insert(4, json!(["wait", 30]));
    more.insert(5, json!(["raw", "\n"]));
    let followed = ask(&gate, &with("t1"), json!(more)).await;
    assert_eq!(
        followed.headers().get("content-type"),
        plain_headers.get("content-type")
    );
    assert_eq!(followed.headers().len(), plain_headers.len());
    assert_eq!(followed.bytes().await.unwrap(), plain);
    let seen = engine.seen.lock().unwrap();
    assert!(seen.bodies[0].get("return_progress").is_none());
    let mut sent = seen.bodies[1].clone();
    assert_eq!(sent["return_progress"], true);
    sent.as_object_mut().unwrap().remove("return_progress");
    sent["script"] = seen.bodies[0]["script"].clone();
    assert_eq!(sent, seen.bodies[0], "the request is otherwise the same");
    for headers in &seen.headers {
        for gone in ["x-noevia-ticket", "x-noevia-class-token"] {
            assert!(headers.get(gone).is_none());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_break_in_the_middle_of_a_line_reaches_the_client_as_it_came() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let script = json!([
        ["say", "x"],
        ["raw", "data: {\"half"],
        ["wait", 50],
        ["break"]
    ]);
    let mut got = Vec::new();
    for how in [&ASK, &with("t1")] {
        let mut stream = ask(&gate, how, script.clone()).await.bytes_stream();
        let mut bytes = Vec::new();
        let mut broke = false;
        while let Some(piece) = stream.next().await {
            match piece {
                Ok(piece) => bytes.extend_from_slice(&piece),
                Err(_) => broke = true,
            }
        }
        assert!(broke, "the break is passed on");
        got.push(bytes);
    }
    assert!(got[0].ends_with(b"{\"half"));
    assert_eq!(got[0], got[1]);
}

// ---- waiting and loading ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_line_behind_a_chat_or_behind_background_work() {
    for (class, token, kind) in [
        ("user", USER, "chat"),
        ("agent", AGENT, "chat"),
        ("background", USER, "background"),
    ] {
        let (_engine, gate) = setup("loaded", |cfg| cfg.policy.slots = 1).await;
        let other = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move {
                let how = Ask {
                    token,
                    class,
                    ..ASK
                };
                let _ = ask(&gate, &how, json!([["wait", 500], ["say", "x"], ["done"]]))
                    .await
                    .text()
                    .await;
            })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mine = start(&gate, "t1", normal());
        tokio::time::sleep(Duration::from_millis(100)).await;
        let second = start(&gate, "t2", normal());
        let shown = until(&gate, "t2", |e| e["wait"]["position"] == 2).await;
        assert_eq!(shown["state"], "waiting");
        assert_eq!(
            shown["wait"]["leftS"],
            Value::Null,
            "no request has ended yet"
        );
        let events = all(follow(&gate, "t1", USER, "").await).await;
        let wait = first(&events, "waiting");
        assert_eq!(
            wait["wait"],
            json!({ "position": 1, "behind": kind, "leftS": null }),
            "{class}"
        );
        assert_eq!(states(&events), ["waiting", "reading", "writing", "done"]);
        for task in [mine, second] {
            task.await.unwrap();
        }
        other.await.unwrap();
        // Now the gate knows how long one takes.
        let _busy = start(&gate, "t3", json!([["wait", 600], ["say", "x"], ["done"]]));
        until(&gate, "t3", |e| e["state"] == "reading").await;
        let _next = start(&gate, "t4", normal());
        let shown = until(&gate, "t4", |e| e["wait"]["leftS"] == 1).await;
        assert_eq!(shown["state"], "waiting");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_line_while_the_engine_is_held() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let key = hold(&gate).await;
    let mine = start(&gate, "t1", normal());
    let shown = until(&gate, "t1", |e| e["wait"]["behind"] == "hold").await;
    assert_eq!(
        (&shown["state"], &shown["wait"]["position"]),
        (&json!("waiting"), &json!(1))
    );
    let state = json_of(general(&gate, USER).await).await;
    assert_eq!(
        (&state["held"], &state["waiting"]),
        (&json!(true), &json!(1))
    );
    end_hold(&gate, &key).await;
    mine.await.unwrap();
    assert_eq!(once(&gate, "t1").await["state"], "done");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_word_of_the_engine_reaches_the_feed_and_not_the_client() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    for (ticket, word, shown) in [
        ("t1", "pushed_out", "pushed_out"),
        ("t2", "no_match", "no_match"),
        ("t3", "<b>something else</b>", "unknown"),
    ] {
        let script = json!([
            ["read", 9000, 0, 0, word],
            ["wait", 200],
            ["read", 9000, 0, 4500, word],
            ["wait", 200],
            ["say", "x"],
            ["done"]
        ]);
        let mine = start(&gate, ticket, script);
        let events = all(follow(&gate, ticket, USER, "").await).await;
        let read = events.iter().find(|e| e["read"]["done"] == 4500).unwrap();
        assert_eq!(read["read"]["why"], shown);
        assert!(!json!(events).to_string().contains("something else"));
        let answer = mine.await.unwrap();
        assert!(!answer.contains("prompt_progress") && !answer.contains(word));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_that_sleeps_is_loading_and_what_it_reads_anew_is_because_it_slept() {
    let (engine, gate) = setup("sleeping", |cfg| cfg.policy.slots = 1).await;
    let woken = json!([
        ["load", 1300],
        ["read", 9000, 0, 0],
        ["wait", 200],
        ["read", 9000, 0, 4500],
        ["wait", 200],
        ["say", "x"],
        ["wait", 200],
        ["done"]
    ]);
    let mine = start(&gate, "t1", woken.clone());
    let shown = until(&gate, "t1", |e| e["state"] == "loading").await;
    assert_eq!(
        shown["wait"],
        json!({ "position": 0, "behind": "model", "leftS": null })
    );
    let _next = start(&gate, "t2", json!([["say", "x"], ["done"]]));
    let line = until(&gate, "t2", |e| e["wait"]["position"] == 1).await;
    assert_eq!(line["wait"]["behind"], "model");
    let state = json_of(general(&gate, HERMES).await).await;
    assert_eq!(
        (&state["model"], &state["leftS"]),
        (&json!("loading"), &Value::Null)
    );
    let events = all(follow(&gate, "t1", USER, "").await).await;
    assert_eq!(states(&events), ["loading", "reading", "writing", "done"]);
    let read = events.iter().find(|e| e["read"]["done"] == 4500).unwrap();
    assert_eq!(
        (&read["read"]["anew"], &read["read"]["why"]),
        (&json!("all"), &json!("slept"))
    );
    mine.await.unwrap();
    until(&gate, "t2", |e| e["final"] == true).await;
    // The next time it is known how long that takes.
    engine.seen.lock().unwrap().status = "sleeping".into();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _again = start(&gate, "t3", woken);
    let shown = until(&gate, "t3", |e| e["state"] == "loading").await;
    assert!(
        (1..=2).contains(&shown["wait"]["leftS"].as_u64().unwrap()),
        "{shown}"
    );
    let state = json_of(general(&gate, USER).await).await;
    assert!(
        (1..=2).contains(&state["leftS"].as_u64().unwrap()),
        "{state}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn following_wakes_nothing() {
    let (engine, gate) = setup("sleeping", |_| {}).await;
    for _ in 0..5 {
        follow(&gate, "nothing", USER, "?once=1").await;
        general(&gate, USER).await;
    }
    follow(&gate, "nothing", USER, "").await;
    let seen = engine.seen.lock().unwrap();
    assert!(
        seen.asked.iter().all(|a| a == "GET /models"),
        "{:?}",
        seen.asked
    );
    assert_eq!(seen.status, "sleeping");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_request_beside_it_slows_it_down() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let long = json!([
        ["read", 9000, 0, 100],
        ["wait", 400],
        ["say", "x"],
        ["wait", 500],
        ["done"]
    ]);
    let _mine = start(&gate, "t1", long);
    let alone = until(&gate, "t1", |e| e["state"] == "reading").await;
    assert_eq!(alone["slowedBy"], Value::Null);
    // One without a ticket counts too.
    let other = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let script = json!([["wait", 200], ["say", "x"], ["wait", 250], ["done"]]);
            let _ = ask(&gate, &ASK, script).await.text().await;
        })
    };
    until(&gate, "t1", |e| {
        e["slowedBy"] == json!({ "kind": "reading" })
    })
    .await;
    until(&gate, "t1", |e| {
        e["slowedBy"] == json!({ "kind": "writing" })
    })
    .await;
    other.await.unwrap();
    until(&gate, "t1", |e| {
        e["state"] == "writing" && e["slowedBy"].is_null()
    })
    .await;
}

// ---- how it ends ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_way_to_end() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let guard = "The shared KV cache is full and another session has priority, retry later.";
    let error = |code: u64, kind: &str, text: &str| json!({ "error": { "code": code, "type": kind, "message": text } });
    let cases = [
        (
            "a",
            json!([["say", "x"], ["end", "length"], ["done"]]),
            "done",
            "length",
            false,
        ),
        (
            "b",
            json!([["say", "x"], ["end", "tool_calls"], ["done"]]),
            "done",
            "finished",
            false,
        ),
        (
            "c",
            json!([["say", "x"], ["error", 503, "unavailable_error", guard]]),
            "stopped",
            "made_room",
            true,
        ),
        (
            "d",
            json!([["status", 503, error(503, "unavailable_error", guard)]]),
            "stopped",
            "made_room",
            true,
        ),
        (
            "e",
            json!([[
                "status",
                400,
                error(400, "exceed_context_size_error", "too long")
            ]]),
            "failed",
            "too_long",
            false,
        ),
        (
            "f",
            json!([["status", 400, error(400, "invalid_request_error", "no")]]),
            "failed",
            "engine_error",
            false,
        ),
        (
            "g",
            json!([["say", "x"], ["error", 500, "server_error", "no"]]),
            "failed",
            "engine_error",
            true,
        ),
        (
            "h",
            json!([["say", "x"], ["wait", 50], ["break"]]),
            "failed",
            "engine_restarted",
            true,
        ),
        ("i", json!([["hangup"]]), "failed", "engine_error", true),
        ("j", json!([["say", "x"]]), "failed", "engine_error", true),
    ];
    for (ticket, script, state, why, retry) in cases {
        let _ = start(&gate, ticket, script).await.unwrap();
        let shown = until(&gate, ticket, |e| !e["end"].is_null()).await;
        assert_eq!(
            (&shown["end"]["why"], &shown["end"]["retry"]),
            (&json!(why), &json!(retry)),
            "{ticket}"
        );
        // What broke off stays open for a second try.
        let open = state == "failed";
        assert_eq!(shown["final"], !open, "{ticket}");
        assert_eq!(
            shown["state"],
            if open { "between" } else { state },
            "{ticket}"
        );
        let last = until(&gate, ticket, |e| e["final"] == true).await;
        assert_eq!(
            (&last["state"], &last["end"]["why"]),
            (&json!(state), &json!(why)),
            "{ticket}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_that_is_not_streamed() {
    let (engine, gate) = setup("loaded", |_| {}).await;
    let body = json!({ "choices": [{ "message": { "content": "x" }, "finish_reason": "length" }], "usage": { "completion_tokens": 12 } });
    let how = Ask {
        stream: false,
        ..with("t1")
    };
    let answer = ask(&gate, &how, json!([["load", 200], ["status", 200, body]])).await;
    assert_eq!(json_of(answer).await, body);
    let shown = until(&gate, "t1", |e| e["final"] == true).await;
    assert_eq!(
        (&shown["end"]["why"], &shown["end"]["tokens"]),
        (&json!("length"), &json!(12))
    );
    assert!(shown["end"]["readS"].as_f64().unwrap() >= 0.2);
    assert_eq!(shown["end"]["writeS"], Value::Null);
    assert!(engine.seen.lock().unwrap().bodies[0]
        .get("return_progress")
        .is_none());
    let gate2 = Arc::clone(&gate);
    let running = tokio::spawn(async move {
        let how = Ask {
            stream: false,
            ..with("t2")
        };
        ask(&gate2, &how, json!([["load", 400], ["status", 200, {}]])).await;
    });
    let shown = until(&gate, "t2", |e| e["state"] == "reading").await;
    assert_eq!(shown["read"], Value::Null);
    running.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_that_leaves_and_comes_back_goes_on_in_the_same_feed() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let endless = json!([
        ["say", "x"],
        ["wait", 50],
        ["say", "x"],
        ["wait", 50],
        ["say", "x"],
        ["wait", 3000]
    ]);
    let first_try = start(&gate, "t1", endless.clone());
    until(&gate, "t1", |e| e["state"] == "writing").await;
    let feed = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move { all(follow(&gate, "t1", USER, "").await).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    first_try.abort();
    let left = until(&gate, "t1", |e| e["state"] == "between").await;
    assert_eq!(
        (&left["end"]["why"], &left["final"]),
        (&json!("client_left"), &json!(false))
    );
    start(&gate, "t1", normal()).await.unwrap();
    let events = feed.await.unwrap();
    let last = events.last().unwrap();
    assert_eq!((&last["call"], &last["state"]), (&json!(2), &json!("done")));
    assert!(states(&events).contains(&"between"));
    // Nobody comes back: it is over after a while.
    let gone = start(&gate, "t2", endless);
    until(&gate, "t2", |e| e["state"] == "writing").await;
    gone.abort();
    let last = until(&gate, "t2", |e| e["final"] == true).await;
    assert_eq!(
        (&last["state"], &last["end"]["why"]),
        (&json!("stopped"), &json!("client_left"))
    );
    // A ticket that is over can be used once more.
    start(&gate, "t2", normal()).await.unwrap();
    assert_eq!(once(&gate, "t2").await["state"], "done");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refused_in_the_queue() {
    let (_engine, gate) = setup("loaded", |cfg| {
        cfg.policy.slots = 1;
        cfg.admission.max_waiters = 1;
        cfg.admission.max_wait_ms = 1_500;
    })
    .await;
    let _busy = start(&gate, "t1", json!([["wait", 400], ["say", "x"], ["done"]]));
    until(&gate, "t1", |e| e["state"] == "reading").await;
    let _line = start(&gate, "t2", normal());
    until(&gate, "t2", |e| e["state"] == "waiting").await;
    start(&gate, "t3", normal()).await.unwrap();
    let shown = until(&gate, "t3", |e| e["final"] == true).await;
    assert_eq!(
        (
            &shown["state"],
            &shown["end"]["why"],
            &shown["end"]["retry"]
        ),
        (&json!("failed"), &json!("queue_full"), &json!(true))
    );
    until(&gate, "t2", |e| e["final"] == true).await;
    let _key = hold(&gate).await;
    start(&gate, "t4", normal()).await.unwrap();
    let shown = until(&gate, "t4", |e| e["final"] == true).await;
    assert_eq!(
        (&shown["state"], &shown["end"]["why"]),
        (&json!("failed"), &json!("held"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopped_by_the_gate_for_a_person_who_waits() {
    let (_engine, gate) = setup("loaded", |cfg| {
        cfg.policy.slots = 1;
        cfg.user_queued_decode_budget_secs = 1;
        cfg.user_queued_decode_budget_tokens = 3;
        cfg.user_queued_tool_grace_secs = 0;
    })
    .await;
    let mut script = Vec::new();
    for _ in 0..100 {
        script.extend([json!(["say", "x"]), json!(["wait", 30])]);
    }
    let agent = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let how = Ask {
                token: AGENT,
                class: "agent",
                ..with("t1")
            };
            ask(&gate, &how, json!(script)).await.text().await.unwrap()
        })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    start(&gate, "t2", normal()).await.unwrap();
    assert!(agent.await.unwrap().ends_with("data: [DONE]\n\n"));
    let shown = json_of(follow(&gate, "t1", AGENT, "?once=1").await).await;
    assert_eq!(
        (&shown["state"], &shown["final"]),
        (&json!("stopped"), &json!(true))
    );
    assert_eq!(
        (&shown["end"]["why"], &shown["end"]["retry"]),
        (&json!("made_room"), &json!(true))
    );
}

// ---- a lease ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_feed_over_a_lease_and_all_its_requests() {
    let (_engine, gate) = setup("loaded", |cfg| cfg.admission.lease_idle_ms = 5_000).await;
    let token = granted(&gate, "t1").await;
    let feed = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move { all(follow(&gate, "t1", USER, "").await).await })
    };
    let idle = until(&gate, "t1", |e| e["state"] == "between").await;
    assert_eq!((&idle["call"], &idle["end"]), (&json!(0), &Value::Null));
    let how = Ask {
        lease: Some(&token),
        ..with("t1")
    };
    ask(&gate, &how, normal()).await.text().await.unwrap();
    // Longer than a request without a lease would be kept.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let tool = once(&gate, "t1").await;
    assert_eq!(
        (&tool["state"], &tool["final"], &tool["call"]),
        (&json!("between"), &json!(false), &json!(1))
    );
    assert_eq!(tool["end"]["why"], "finished");
    ask(&gate, &how, normal()).await.text().await.unwrap();
    assert_eq!(once(&gate, "t1").await["call"], 2);
    assert_eq!(support::release_lease(&gate, &token).await, 204);
    let events = feed.await.unwrap();
    let last = events.last().unwrap();
    assert_eq!(
        (&last["state"], &last["final"], &last["call"]),
        (&json!("done"), &json!(true), &json!(2))
    );
    assert_eq!(events.iter().filter(|e| e["final"] == true).count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lease_that_ends_during_a_request_or_without_one() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let token = granted(&gate, "t1").await;
    let how = Ask {
        lease: Some(&token),
        ..with("t1")
    };
    let answer = ask(
        &gate,
        &how,
        json!([["say", "x"], ["wait", 400], ["end", "stop"], ["done"]]),
    )
    .await;
    support::release_lease(&gate, &token).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        once(&gate, "t1").await["state"],
        "writing",
        "the request goes on"
    );
    answer.text().await.unwrap();
    until(&gate, "t1", |e| e["final"] == true && e["state"] == "done").await;
    // Never used: it runs out.
    let _unused = granted(&gate, "t2").await;
    let last = until(&gate, "t2", |e| e["final"] == true).await;
    assert_eq!(
        (&last["state"], &last["end"]["why"]),
        (&json!("stopped"), &json!("stopped"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waiting_for_a_lease() {
    let (_engine, gate) = setup("loaded", |cfg| cfg.policy.slots = 1).await;
    let _busy = start(&gate, "t1", json!([["wait", 500], ["say", "x"], ["done"]]));
    until(&gate, "t1", |e| e["state"] == "reading").await;
    let mine = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move { granted(&gate, "t2").await })
    };
    let shown = until(&gate, "t2", |e| e["wait"]["position"] == 1).await;
    assert_eq!(
        (&shown["call"], &shown["wait"]["behind"]),
        (&json!(0), &json!("chat"))
    );
    // One that gives up while it waits.
    let gives_up = lease(&gate, "t3").await;
    until(&gate, "t3", |e| e["wait"]["position"] == 2).await;
    drop(gives_up);
    let last = until(&gate, "t3", |e| e["final"] == true).await;
    assert_eq!(last["end"]["why"], "client_left");
    let token = mine.await.unwrap();
    until(&gate, "t2", |e| e["state"] == "between").await;
    support::release_lease(&gate, &token).await;
    // Behind a hold, and refused by it.
    let key = hold(&gate).await;
    let waits = lease(&gate, "t4").await;
    until(&gate, "t4", |e| e["wait"]["behind"] == "hold").await;
    end_hold(&gate, &key).await;
    until(&gate, "t4", |e| e["state"] == "between").await;
    drop(waits);
}

// ---- who may see it ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wrong_ticket_and_a_wrong_credential_look_like_nothing_there() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let _mine = start(&gate, "right", json!([["say", "x"], ["wait", 5000]]));
    until(&gate, "right", |e| e["state"] == "writing").await;
    let mut seen = Vec::new();
    for (ticket, token) in [
        ("wrong", USER),
        ("right", AGENT),
        ("right", HERMES),
        ("right", "wrong"),
        ("right", ADMIN),
        ("not a ticket", USER),
    ] {
        for query in ["", "?once=1", "?ticket=right"] {
            let began = Instant::now();
            let answer = follow(&gate, ticket, token, query).await;
            let took = began.elapsed();
            let waits = query != "?once=1";
            assert_eq!(
                took >= Duration::from_millis(400),
                waits,
                "{ticket} {query} {took:?}"
            );
            assert!(
                took < Duration::from_millis(700),
                "{ticket} {query} {took:?}"
            );
            let mut headers: Vec<String> =
                answer.headers().keys().map(ToString::to_string).collect();
            headers.sort();
            seen.push((
                answer.status().as_u16(),
                headers,
                answer.text().await.unwrap(),
            ));
        }
    }
    // The admin token opens no feed, and neither does no credential at all.
    let request = client()
        .get(gate.url("/gate/v1/events?once=1"))
        .header("x-noevia-ticket", "right");
    for request in [
        request
            .try_clone()
            .unwrap()
            .header("x-noevia-gate-admin", ADMIN),
        request,
    ] {
        let answer = request.send().await.unwrap();
        let mut headers: Vec<String> = answer.headers().keys().map(ToString::to_string).collect();
        headers.sort();
        seen.push((
            answer.status().as_u16(),
            headers,
            answer.text().await.unwrap(),
        ));
    }
    seen.dedup();
    assert_eq!(seen.len(), 1, "all alike: {seen:?}");
    assert_eq!(seen[0].0, 404);
    assert!(seen[0].2.contains("no_such_ticket"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_ticket_from_another_lane_is_another_request() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let _mine = start(&gate, "t1", json!([["say", "x"], ["wait", 5000]]));
    until(&gate, "t1", |e| e["state"] == "writing").await;
    let how = Ask {
        token: HERMES,
        class: "agent",
        ..with("t1")
    };
    let answer = ask(&gate, &how, normal()).await;
    assert_eq!(answer.status(), 200);
    answer.text().await.unwrap();
    assert_eq!(once(&gate, "t1").await["state"], "writing");
    let theirs = json_of(follow(&gate, "t1", HERMES, "?once=1").await).await;
    assert_eq!(
        (&theirs["state"], &theirs["call"]),
        (&json!("done"), &json!(1))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ticket_never_makes_a_request_fail() {
    let (_engine, gate) = setup("loaded", |cfg| {
        cfg.live_status = Some(LiveStatus {
            tickets: 1,
            ..limits()
        });
    })
    .await;
    let _full = start(&gate, "t1", json!([["say", "x"], ["wait", 5000]]));
    until(&gate, "t1", |e| e["state"] == "writing").await;
    let long = "x".repeat(65);
    for ticket in ["t1", "t2", "not a ticket", "", long.as_str()] {
        let answer = ask(&gate, &with(ticket), normal()).await;
        assert_eq!(answer.status(), 200, "{ticket:?}");
        assert!(answer.text().await.unwrap().ends_with("[DONE]\n\n"));
    }
    let how = Ask {
        token: "wrong",
        ..with("t1")
    };
    assert_eq!(ask(&gate, &how, normal()).await.status(), 200);
}

// ---- the limits ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn at_most_so_many_feeds_and_strangers_take_none_of_them() {
    assert_eq!(LiveStatus::default().feeds, 32);
    let (_engine, gate) = setup("loaded", |cfg| {
        cfg.live_status = Some(LiveStatus {
            feeds: 2,
            find_wait: Duration::from_millis(1_500),
            ..limits()
        });
    })
    .await;
    let _mine = start(&gate, "t1", json!([["say", "x"], ["wait", 5000]]));
    until(&gate, "t1", |e| e["state"] == "writing").await;
    let strangers: Vec<_> = (0..2)
        .map(|_| {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { follow(&gate, "t1", "wrong", "").await.status().as_u16() })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(follow(&gate, "t1", "wrong", "").await.status(), 503);
    let one = follow(&gate, "t1", USER, "").await;
    let two = follow(&gate, "t1", USER, "").await;
    assert_eq!((one.status().as_u16(), two.status().as_u16()), (200, 200));
    let full = follow(&gate, "t1", USER, "").await;
    assert_eq!(full.status(), 503);
    assert_eq!(json_of(full).await["error"]["code"], "feeds_full");
    assert_eq!(
        once(&gate, "t1").await["state"],
        "writing",
        "a look is no feed"
    );
    drop(one);
    let mut free = false;
    for _ in 0..100 {
        free = follow(&gate, "t1", USER, "").await.status() == 200;
        if free {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(free, "a feed that was closed makes room");
    for stranger in strangers {
        assert_eq!(stranger.await.unwrap(), 404);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn not_more_often_than_agreed_and_a_sign_of_life_in_between() {
    let agreed = LiveStatus::default();
    assert_eq!(agreed.every, Duration::from_secs(1));
    assert_eq!(agreed.keep_alive, Duration::from_secs(15));
    assert_eq!(agreed.find_wait, Duration::from_secs(10));
    assert_eq!(agreed.linger, Duration::from_secs(10));
    assert_eq!(agreed.keep, Duration::from_secs(60));
    let (_engine, gate) = setup("loaded", |cfg| {
        cfg.live_status = Some(LiveStatus {
            every: Duration::from_millis(300),
            keep_alive: Duration::from_millis(400),
            ..limits()
        });
    })
    .await;
    let mut script = Vec::new();
    for _ in 0..100 {
        script.extend([json!(["say", "x"]), json!(["wait", 10])]);
    }
    script.extend([json!(["end", "stop"]), json!(["done"])]);
    let began = Instant::now();
    let _mine = start(&gate, "t1", json!(script));
    let events = all(follow(&gate, "t1", USER, "").await).await;
    let most = began.elapsed().as_millis() / 300 + 4;
    assert!(
        (3..=most).contains(&(events.len() as u128)),
        "{}",
        events.len()
    );
    let tokens: Vec<u64> = events
        .iter()
        .filter_map(|e| e["write"]["tokens"].as_u64())
        .collect();
    assert!(tokens.windows(2).all(|w| w[0] <= w[1]), "{tokens:?}");
    // Nothing changes while it only reads: keep-alive lines, no events.
    let _quiet = start(
        &gate,
        "t2",
        json!([["read", 9000, 0, 10], ["wait", 1500], ["done"]]),
    );
    until(&gate, "t2", |e| e["read"].is_object()).await;
    let text = follow(&gate, "t2", USER, "").await.text().await.unwrap();
    assert!(text.matches(": keep-alive\n\n").count() >= 2, "{text}");
    assert_eq!(text.matches("\"reading\"").count(), 1, "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reader_that_stands_still_holds_up_nobody() {
    let (_engine, gate) = setup("loaded", |cfg| {
        cfg.live_status = Some(LiveStatus {
            every: Duration::from_millis(1),
            ..limits()
        });
    })
    .await;
    let mut script = Vec::new();
    for _ in 0..200 {
        script.extend([json!(["say", "x"]), json!(["wait", 2])]);
    }
    script.push(json!(["done"]));
    let stalled = follow(&gate, "t1", USER, "");
    let mine = start(&gate, "t1", json!(script));
    let _never_read = stalled.await;
    let began = Instant::now();
    assert!(mine.await.unwrap().ends_with("[DONE]\n\n"));
    assert!(began.elapsed() < Duration::from_secs(5));
}

// ---- nothing in the log, nothing when it is off ----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_log_line_has_a_ticket_or_a_credential_or_text() {
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&lines);
    let (_engine, gate) = setup("loaded", |cfg| {
        cfg.policy.slots = 1;
        cfg.log_cache_stats = true;
        cfg.log_sink = Some(Arc::new(move |line| {
            sink.lock().unwrap().push(line.to_string());
        }));
    })
    .await;
    let busy = start(&gate, "ticket-number-one", normal());
    until(&gate, "ticket-number-one", |e| e["state"] == "reading").await;
    let line = start(
        &gate,
        "ticket-number-two",
        json!([["say", "secret-text"], ["done"]]),
    );
    until(&gate, "ticket-number-two", |e| e["state"] == "waiting").await;
    let token = granted(&gate, "ticket-number-three").await;
    support::release_lease(&gate, &token).await;
    busy.await.unwrap();
    line.await.unwrap();
    follow(&gate, "ticket-number-one", USER, "")
        .await
        .text()
        .await
        .unwrap();
    let enough = eventually(2_000, || {
        lines
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.contains("gate.done"))
            .count()
            == 2
    })
    .await;
    assert!(enough);
    let lines = lines.lock().unwrap();
    for word in ["gate.queue", "gate.grant", "gate.done"] {
        assert!(lines.iter().any(|l| l.contains(word)), "{word}");
    }
    for line in lines.iter() {
        for no in ["ticket", "synthetic-user", "secret-text"] {
            assert!(!line.contains(no), "{line}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switched_off_nothing_is_there_and_nothing_changes() {
    assert!(
        GateConfig::defaults("127.0.0.1:0".parse().unwrap(), String::new())
            .live_status
            .is_none()
    );
    let (engine, gate) = setup("loaded", |cfg| cfg.live_status = None).await;
    let answer = start(&gate, "t1", normal()).await.unwrap();
    assert!(!answer.contains("prompt_progress"));
    assert!(engine.seen.lock().unwrap().bodies[0]
        .get("return_progress")
        .is_none());
    let unknown = client()
        .get(gate.url("/gate/v1/no-such-thing"))
        .send()
        .await
        .unwrap();
    let unknown = (unknown.status(), unknown.text().await.unwrap());
    assert!(unknown.1.contains("\"not_found\""));
    for path in [
        "/gate/v1/events",
        "/gate/v1/events?once=1",
        "/gate/v1/state",
    ] {
        let answer = client()
            .get(gate.url(path))
            .header("x-noevia-ticket", "t1")
            .header("x-noevia-class-token", USER)
            .send()
            .await
            .unwrap();
        assert_eq!((answer.status(), answer.text().await.unwrap()), unknown);
    }
}

// ---- the engine as a whole ----

async fn general(gate: &GateHandle, token: &str) -> reqwest::Response {
    client()
        .get(gate.url("/gate/v1/state"))
        .header("x-noevia-class-token", token)
        .send()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_general_state_for_any_credential() {
    let (engine, gate) = setup("loaded", |cfg| cfg.policy.slots = 1).await;
    let ready = json_of(general(&gate, USER).await).await;
    let since = ready["since"].clone();
    assert!(since.as_u64().unwrap() > 1_600_000_000_000);
    assert_eq!(
        ready,
        json!({ "v": 1, "model": "ready", "running": 0, "waiting": 0, "held": false, "since": since, "leftS": null })
    );
    for token in [AGENT, HERMES] {
        assert_eq!(json_of(general(&gate, token).await).await, ready);
    }
    let admin = client()
        .get(gate.url("/gate/v1/state"))
        .header("x-noevia-gate-admin", ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(json_of(admin).await, ready);
    for refused in [
        general(&gate, "wrong").await,
        client()
            .get(gate.url("/gate/v1/state"))
            .send()
            .await
            .unwrap(),
    ] {
        assert_eq!(refused.status(), 401);
        assert!(!refused.text().await.unwrap().contains("running"));
    }
    let _one = start(&gate, "t1", json!([["wait", 500], ["say", "x"], ["done"]]));
    until(&gate, "t1", |e| e["state"] == "reading").await;
    let two = start(&gate, "t2", json!([["say", "x"], ["done"]]));
    until(&gate, "t2", |e| e["wait"]["position"] == 1).await;
    let busy = json_of(general(&gate, USER).await).await;
    assert_eq!((&busy["running"], &busy["waiting"]), (&json!(1), &json!(1)));
    two.await.unwrap();
    for (status, word) in [
        ("sleeping", "asleep"),
        ("unloaded", "asleep"),
        ("loading", "loading"),
        ("loaded", "ready"),
    ] {
        engine.seen.lock().unwrap().status = status.into();
        let mut now = Value::Null;
        for _ in 0..200 {
            now = json_of(general(&gate, USER).await).await;
            if now["model"] == word {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(now["model"], word, "{status}");
    }
    engine.seen.lock().unwrap().status = "down".into();
    drop(engine);
    let mut now = Value::Null;
    for _ in 0..200 {
        now = json_of(general(&gate, USER).await).await;
        if now["model"] == "down" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(now["model"], "down");
}

// ---- what the feed must not say ----

/// It is in no line yet, and nothing else runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_only_arrives_is_behind_nobody() {
    let engine = engine("loaded").await;
    engine.seen.lock().unwrap().props_ms = 600;
    let gate = gate_on(&engine, |cfg| cfg.policy.reserve_user_slot = true).await;
    let mine = start(&gate, "t1", normal());
    let shown = until(&gate, "t1", |e| e["state"] == "waiting").await;
    assert_eq!(
        shown["wait"],
        json!({ "position": 0, "behind": null, "leftS": null })
    );
    mine.await.unwrap();
    assert_eq!(once(&gate, "t1").await["end"]["why"], "finished");
}

/// The engine is kept free for a moment after a chat: background work waits, but behind no chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn while_the_engine_is_kept_free_nobody_is_named() {
    let (_engine, gate) = setup("loaded", |cfg| cfg.admission.owner_hold_ms = 1_500).await;
    start(&gate, "t1", normal()).await.unwrap();
    let work = {
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let how = Ask {
                class: "background",
                ..with("t2")
            };
            ask(&gate, &how, normal()).await.text().await.unwrap()
        })
    };
    let shown = until(&gate, "t2", |e| e["wait"]["position"] == 1).await;
    assert_eq!(shown["wait"]["behind"], Value::Null);
    work.await.unwrap();
    assert_eq!(once(&gate, "t2").await["state"], "done");
}

/// A request that may not load the model is sent on uncounted. The feed says what the engine made of
/// it, and nothing before that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_sent_on_uncounted_ends_as_its_answer_does() {
    let refusal = json!({ "error": { "code": 400, "message": "model is not loaded" } });
    let words = json!([["load", 300], ["say", "x"], ["wait", 200], ["done"]]);
    let cut = json!([["load", 300], ["say", "x"], ["wait", 50], ["break"]]);
    for (script, status, state, why, retry) in [
        (
            json!([["load", 300], ["status", 400, refusal]]),
            400,
            "failed",
            "engine_error",
            false,
        ),
        (words, 200, "done", "finished", false),
        (cut, 200, "failed", "engine_restarted", true),
    ] {
        let (_engine, gate) = setup("unloaded", |_| {}).await;
        let mine = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move {
                let response = client()
                    .post(gate.url("/v1/chat/completions?autoload=false"))
                    .header("content-type", "application/json")
                    .header("x-noevia-class", "user")
                    .header("x-noevia-class-token", USER)
                    .header("x-noevia-ticket", "t1")
                    .body(json!({ "model": MODEL, "stream": true, "script": script }).to_string())
                    .send()
                    .await
                    .unwrap();
                let status = response.status().as_u16();
                let _ = response.text().await;
                status
            })
        };
        let before = until(&gate, "t1", |e| e["state"] == "reading").await;
        assert_eq!(
            (&before["end"], &before["read"]),
            (&Value::Null, &Value::Null)
        );
        assert_eq!(mine.await.unwrap(), status);
        let last = until(&gate, "t1", |e| e["final"] == true).await;
        assert_eq!(
            (&last["state"], &last["end"]["why"], &last["end"]["retry"]),
            (&json!(state), &json!(why), &json!(retry))
        );
    }
}

// ---- the same answer, at the same moment ----

/// Everything a client gets: status, header names, (ms, bytes) of each piece, whether it broke off.
async fn got(response: reqwest::Response) -> (u16, Vec<String>, Vec<(u128, Vec<u8>)>, bool) {
    let status = response.status().as_u16();
    let mut names: Vec<String> = response.headers().keys().map(|k| k.to_string()).collect();
    names.sort();
    let begin = Instant::now();
    let mut stream = response.bytes_stream();
    let (mut out, mut broke) = (Vec::new(), false);
    while let Some(piece) = stream.next().await {
        match piece {
            Ok(b) => out.push((begin.elapsed().as_millis(), b.to_vec())),
            Err(_) => broke = true,
        }
    }
    (status, names, out, broke)
}

fn joined(pieces: &[(u128, Vec<u8>)]) -> Vec<u8> {
    pieces.iter().flat_map(|p| p.1.clone()).collect()
}

fn agent(ticket: Option<&str>) -> Ask<'_> {
    Ask {
        token: AGENT,
        class: "agent",
        ticket,
        ..ASK
    }
}

/// An answer with a content-length: progress is taken out of it, and a half line at its very end stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_with_a_length() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let event = "data: {\"choices\":[],\"prompt_progress\":{\"total\":3,\"cache\":0,\"processed\":3,\"time_ms\":1}}\n\n";
    for text in [
        "data: {\"a\":1}\n\ndata: [DONE]\n\n",
        "data: {\"a\":1}\n\ndata: the en",
        "",
    ] {
        let script = json!([["full", text, format!("{event}{text}")]]);
        let plain = got(ask(&gate, &ASK, script.clone()).await).await;
        let followed = got(ask(&gate, &with("t1"), script).await).await;
        assert_eq!(joined(&plain.2), text.as_bytes());
        assert_eq!(
            (joined(&followed.2), followed.3),
            (text.as_bytes().to_vec(), false),
            "{text:?}"
        );
    }
}

/// The gate ends an answer for a person who waits: same bytes, also in the middle of a line and while it reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn preempted_in_the_middle_of_a_line() {
    for (n, script) in [
        json!([
            ["read", 9, 0, 9],
            ["say", "a"],
            ["say", "b"],
            ["raw", "data: {\"choices\":[{\"delta\":{\"content\":\"ha"],
            ["wait", 6000]
        ]),
        json!([["read", 9000, 0, 0], ["wait", 6000]]),
        json!([["say", "a"], ["raw", "data: {\"x\":1}\n"], ["wait", 6000]]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut both = Vec::new();
        for ticket in [None, Some("t1")] {
            let (_engine, gate) = setup("loaded", |cfg| {
                cfg.policy.slots = 1;
                cfg.user_queued_decode_budget_secs = 1;
                cfg.user_queued_decode_budget_tokens = 1000;
                cfg.user_queued_tool_grace_secs = 0;
            })
            .await;
            let gate2 = Arc::clone(&gate);
            let script = script.clone();
            let task =
                tokio::spawn(async move { got(ask(&gate2, &agent(ticket), script).await).await });
            tokio::time::sleep(Duration::from_millis(200)).await;
            start(&gate, "t2", normal()).await.unwrap();
            both.push(task.await.unwrap());
        }
        let (a, b) = (joined(&both[0].2), joined(&both[1].2));
        assert!(
            a.ends_with(b"data: [DONE]\n\n") && String::from_utf8_lossy(&a).contains("gate-yield")
        );
        assert_eq!(
            String::from_utf8_lossy(&a),
            String::from_utf8_lossy(&b),
            "case {n}"
        );
        assert_eq!(both[0].3, both[1].3);
    }
}

/// Nothing waits for what comes after it: each word is there while the engine is silent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_word_waits_for_the_next() {
    let (_engine, gate) = setup("loaded", |_| {}).await;
    let mut script = vec![json!(["read", 9000, 0, 0]), json!(["read", 9000, 0, 9000])];
    for _ in 0..8 {
        script.push(json!(["say", "x"]));
        script.push(json!(["wait", 250]));
    }
    script.push(json!(["done"]));
    for ticket in [None, Some("t1")] {
        let r = got(ask(&gate, &Ask { ticket, ..ASK }, json!(script)).await).await;
        let at: Vec<u128> = r.2.iter().map(|p| p.0).collect();
        assert_eq!(r.2.len(), 9);
        for (i, ms) in at.iter().enumerate() {
            assert!(*ms < i as u128 * 250 + 150, "piece {i} at {ms}");
        }
    }
}
