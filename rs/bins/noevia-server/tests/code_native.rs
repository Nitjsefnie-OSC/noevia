//! Track R7 P6: the Code task actions end to end, through the whole front (`noevia_server::serve`,
//! the router `App` mounts, `code_routes::serve` behind it). A synthetic core on 127.0.0.1 answers
//! the task facts bridge (`owner: 'front'`), `/internal/code/engine`, the inference admission lease,
//! the model facts and the budget check; a synthetic sandbox speaks ACP on 127.0.0.1 (the agent edits
//! and commits in the task's tree itself); a synthetic model endpoint answers the role engine with
//! SSE (the Planner's plan, the reviewer's verdict, the auditor's write-up, the answers core's own
//! recording used); a synthetic verifier answers `CODE_VERIFY_ENDPOINT`. Answers whose shape is
//! Node's are compared with the recordings in crates/code-harness/tests/fixtures (ids, commits and
//! clocks normalized). QA-named data only; no network beyond loopback.
//!
//! Hermeticity: the test's own git calls run with HOME and the global and system git config
//! pointed away. The front's git (code_workspace::git::Git) does not take its environment from
//! `Config`: it passes `GIT_ENV_KEYS` (HOME, PATH, LANG, …) of the test process's own environment,
//! as the server does in production. A test cannot redirect that without mutating the process
//! environment for every test in the binary, which it does not do; so the front's worktree and
//! branch commands see the host's `~/.gitconfig` and `/etc/gitconfig` (the builder and CI have
//! neither with anything that changes these commands' results).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use noevia_server::config::Config;
use noevia_server::serve::{serve, Limits};
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

const SCHEMA: &str = include_str!("../../../crates/server-store/tests/fixtures/node-schema.sql");
const SERVICE: &str =
    include_str!("../../../crates/code-harness/tests/fixtures/service-node.v1.json");
const PIPELINE: &str =
    include_str!("../../../crates/code-harness/tests/fixtures/pipeline-service-node.v1.json");
const GATE: &str =
    include_str!("../../../crates/code-harness/tests/fixtures/review-gate-node.v1.json");
const STORE_TOKEN: &str = "synthetic-store-token-0123456789abcdef";
const START: &str = "0123456789abcdef0123456789abcdef";
const OWNER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const MEMBER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const OTHER: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const PROJECT: &str = "qa-project";
/// The recordings' first task id (their ids are counted, ours random).
const T1: &str = "00000000-0000-4000-8000-000000000001";
const DEADLINE: Duration = Duration::from_secs(45);
const LEASE_PATH: &str = "/internal/inference-admission/lease/";

fn fixture(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn cookie(user: &str) -> String {
    format!("cowork_session=qa-token-{user}; cowork_csrf=qa-csrf")
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("HOME", "/nonexistent")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "QA")
        .env("GIT_AUTHOR_EMAIL", "qa@example.invalid")
        .env("GIT_COMMITTER_NAME", "QA")
        .env("GIT_COMMITTER_EMAIL", "qa@example.invalid")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

// ── a small HTTP/1.1 stub server ────────────────────────────────────────────────────────────

/// One request: method, path, body.
type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;
type Handler = Arc<dyn Fn(&str, &str, &Value) -> (u16, &'static str, String) + Send + Sync>;

async fn read_request(c: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = c.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        let want = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|v| v.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        if buf.len() >= end + 4 + want {
            let mut first = head.lines().next()?.split(' ');
            let (m, p) = (first.next()?.to_string(), first.next()?.to_string());
            return Some((m, p, buf[end + 4..end + 4 + want].to_vec()));
        }
    }
}

async fn stub(seen: Seen, handler: Handler) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let (seen, handler) = (Arc::clone(&seen), Arc::clone(&handler));
            tokio::spawn(async move {
                let Some((method, path, body)) = read_request(&mut c).await else {
                    return;
                };
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let (status, ctype, text) = handler(&method, &path, &body);
                seen.lock().unwrap().push((method, path, body));
                let out = format!("HTTP/1.1 {status} X\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
                let _ = c.write_all(out.as_bytes()).await;
            });
        }
    });
    addr
}

// ── the synthetic core ──────────────────────────────────────────────────────────────────────

/// What core answers: the engine facts' `role` (core gives it only with the pipeline or the
/// review on) and the leases it granted and got back.
#[derive(Default)]
struct CoreState {
    role: Option<Value>,
    /// Core still runs Code tasks itself: its facts name no `owner: 'front'`.
    node_owns: bool,
    leases: Vec<String>,
    released: Vec<String>,
    /// The leases asked for a gate (`{"gate": …}`: the chat gate's), by id.
    gates: Vec<String>,
    /// Leases core said had ended (a renewal answered 404): lost (the front still sends its DELETE).
    ended: Vec<String>,
    /// The TTL core grants a gate's lease (default 30 s): short, it is renewed often.
    gate_ttl_ms: Option<u64>,
    /// From the start's engine-facts call on, core ends every gate lease at its next renewal
    /// (core restarted, or stopped holding it) while that start is still running.
    end_gates_at_engine: bool,
    end_gates: bool,
    /// How long core takes to answer the engine facts (the start's one core call).
    engine_delay: Duration,
    /// Engine-facts calls that have come in (counted on arrival, before the answer).
    engine_began: usize,
}

fn core_handler(state: Arc<Mutex<CoreState>>) -> Handler {
    Arc::new(move |method, path, body| {
        let ok = |v: Value| (200, "application/json", v.to_string());
        if path == "/internal/code/engine" {
            let delay = {
                let mut st = state.lock().unwrap();
                st.engine_began += 1;
                if st.end_gates_at_engine {
                    st.end_gates = true;
                }
                st.engine_delay
            };
            // A slow core: this connection's own task waits (the stub serves each one apart).
            std::thread::sleep(delay);
        }
        let mut st = state.lock().unwrap();
        match path {
            "/internal/tasks/facts" if st.node_owns => ok(json!({"enabled": true, "facts": {}})),
            "/internal/tasks/facts" => ok(json!({"enabled": true, "owner": "front"})),
            "/internal/code/engine" => {
                if body["projectId"] != PROJECT {
                    return (
                        404,
                        "application/json",
                        json!({"error": "project not found"}).to_string(),
                    );
                }
                let mut facts = json!({
                    "engine": {"baseUrl": "http://qa-engine.invalid:8080/v1", "apiKey": null, "model": "qa-model", "contextTokens": 8192},
                    "machine": false, "paused": false, "context": "",
                });
                if let Some(role) = &st.role {
                    facts["role"] = role.clone();
                }
                ok(facts)
            }
            "/internal/models/facts" => ok(json!({"sidecarNames": []})),
            "/internal/model-maintenance/load-refusal" => ok(json!({"refusal": null})),
            p if p.starts_with(LEASE_PATH) => {
                let id = p[LEASE_PATH.len()..].split('/').next().unwrap().to_string();
                match method {
                    "PUT" => {
                        st.leases.push(id.clone());
                        let ttl = if body.get("gate").is_some() {
                            st.gates.push(id.clone());
                            st.gate_ttl_ms.unwrap_or(30_000)
                        } else {
                            30_000
                        };
                        (
                            201,
                            "application/json",
                            json!({"lease": id, "ttlMs": ttl, "headers": {}}).to_string(),
                        )
                    }
                    "POST" if st.end_gates && st.gates.contains(&id) => {
                        if !st.ended.contains(&id) {
                            st.ended.push(id);
                        }
                        (
                            404,
                            "application/json",
                            json!({"error": "QA: the lease has ended."}).to_string(),
                        )
                    }
                    "DELETE" => {
                        st.released.push(id);
                        (204, "application/json", String::new())
                    }
                    _ => ok(json!({})),
                }
            }
            // Anything else is a request the front relayed to Node.
            p => (202, "application/json", json!({"relayed": p}).to_string()),
        }
    })
}

// ── the synthetic model endpoint (the role engine's) ───────────────────────────────────────

fn sse(answer: &Value) -> String {
    let delta = json!({"choices": [{"delta": {"content": answer.to_string()}}]});
    let stop = json!({"choices": [{"delta": {}, "finish_reason": "stop"}]});
    format!("data: {delta}\n\ndata: {stop}\n\ndata: [DONE]\n\n")
}

/// The roles as core's recording answered them (`standins.answers`), by the instructions sent.
fn model_handler(roles: Arc<Mutex<Vec<&'static str>>>) -> Handler {
    let answers = fixture(PIPELINE)["standins"]["answers"].clone();
    Arc::new(move |method, path, body| {
        if method == "GET" && path == "/models" {
            let list = json!({"data": [{"id": "qa-model", "status": {"value": "loaded"}}]});
            return (200, "application/json", list.to_string());
        }
        assert_eq!(path, "/v1/chat/completions");
        let text = body.to_string();
        let role = if text.contains("You are the Auditor.") {
            "auditor"
        } else if text.contains("reviewing a finished code change") {
            "reviewer"
        } else if text.contains("Write a bounded execution plan") {
            "planner"
        } else {
            panic!("an unknown role call: {text}")
        };
        roles.lock().unwrap().push(role);
        (200, "text/event-stream", sse(&answers[role]))
    })
}

// ── the synthetic verifier ──────────────────────────────────────────────────────────────────

async fn verifier(asked: Seen) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((c, _)) = listener.accept().await {
            let asked = Arc::clone(&asked);
            tokio::spawn(async move {
                let (r, mut w) = c.into_split();
                let mut line = String::new();
                if BufReader::new(r).read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let q: Value = serde_json::from_str(&line).unwrap();
                let a = json!({"noevia": "verify-result", "nonce": q["nonce"], "ok": true, "headSha": q["headSha"],
                    "exitCode": 0, "signal": null, "timedOut": false, "tail": "QA ok", "totalBytes": 5});
                asked
                    .lock()
                    .unwrap()
                    .push(("verify".into(), String::new(), q));
                let _ = w.write_all(format!("{a}\n").as_bytes()).await;
                let _ = w.shutdown().await;
            });
        }
    });
    addr
}

// ── the synthetic sandbox (ACP over the socket) ─────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Agent {
    /// Edits src/qa.js in its tree, commits it and ends the turn.
    Commit,
    /// Asks the recording's `npm test` permission and waits until the front hangs up.
    Ask,
    /// Reads the engine its pinned opencode.json gives it (the relay), asks it for its models and one
    /// completion (naming another model), then commits as [`Agent::Commit`].
    Relay,
    /// Uses the relay engine (verifying the live `ncr_` token returns 200), then raises a permission
    /// card and finishes the prompt once the host replies (used for cancel, deny, and timeout proofs).
    RelayAsk,
    /// Uses the relay engine (verifying the live `ncr_` token returns 200), then drops the ACP socket
    /// abruptly without answering `session/prompt` (simulates a mid-turn agent crash).
    RelayCrash,
    /// Asks to change two files in one call (noevia#4607), then ends its turn once answered.
    Edit,
}

#[derive(Default)]
struct Sandbox {
    prompts: usize,
    /// The engine the agent was given (base URL, key), [`Agent::Relay`] only.
    engine: Option<(String, String)>,
    /// What the relay answered the agent: `GET models`, then `POST chat/completions`.
    relayed: Vec<(u16, String)>,
    /// The statuses of its [`MANAGEMENT`] attempts.
    managed: Vec<u16>,
    /// The answer to its question, [`Agent::Edit`] only.
    answered: Option<Value>,
    /// Connections accepted and not yet closed.
    open: usize,
}

fn rpc(id: &Value, result: Value) -> String {
    format!(
        "{}\n",
        json!({"jsonrpc": "2.0", "id": id, "result": result})
    )
}

/// Two files in one call; the first one's new text is longer than the 4,000 characters of `diff`.
fn edit_question(tree: &str) -> String {
    let block = |name: &str, old: Value, new: String| json!({"type": "diff", "path": format!("{tree}/{name}"), "oldText": old, "newText": new});
    let content = json!([
        block("src/qa.js", json!("QA old"), "n".repeat(4001)),
        block("src/hidden.js", Value::Null, "QA second".into())
    ]);
    let options =
        ["allow_once", "reject_once"].map(|o| json!({"optionId": o, "kind": o, "name": "QA"}));
    let params = json!({"sessionId": "qa-session", "options": options,
        "toolCall": {"toolCallId": "qa-edit", "kind": "edit", "title": "QA edit", "content": content}});
    let line = json!({"jsonrpc": "2.0", "id": 4607, "method": "session/request_permission", "params": params});
    format!("{line}\n")
}

async fn sandbox(mode: Arc<Mutex<Agent>>, state: Arc<Mutex<Sandbox>>) -> SocketAddr {
    let ask = fixture(SERVICE)["scenarios"]["cancel-while-waiting"]["script"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|s| {
            s["send"]
                .as_str()
                .filter(|l| l.contains("request_permission"))
        })
        .unwrap()
        .to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((c, _)) = listener.accept().await {
            state.lock().unwrap().open += 1;
            let (mode, state, ask) = (Arc::clone(&mode), Arc::clone(&state), ask.clone());
            tokio::spawn(async move {
                let (r, mut w) = c.into_split();
                let mut lines = BufReader::new(r).lines();
                let mut tree = String::new();
                let mut pending_prompt: Option<Value> = None;
                while let Ok(Some(line)) = lines.next_line().await {
                    let m: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    let out = match m["method"].as_str() {
                        Some("initialize") => rpc(
                            &m["id"],
                            json!({"protocolVersion": 1, "agentInfo": {"name": "qa-agent", "version": "0.1"}}),
                        ),
                        Some("session/new") => {
                            tree = m["params"]["cwd"].as_str().unwrap().to_string();
                            rpc(&m["id"], json!({"sessionId": "qa-session"}))
                        }
                        Some("session/prompt") => {
                            state.lock().unwrap().prompts += 1;
                            let mode = *mode.lock().unwrap();
                            match mode {
                                Agent::Ask => ask.clone(),
                                Agent::RelayAsk => {
                                    use_the_engine(&tree, &state).await;
                                    pending_prompt = Some(m["id"].clone());
                                    ask.clone()
                                }
                                Agent::Edit => {
                                    pending_prompt = Some(m["id"].clone());
                                    edit_question(&tree)
                                }
                                Agent::RelayCrash => {
                                    use_the_engine(&tree, &state).await;
                                    break;
                                }
                                Agent::Commit | Agent::Relay => {
                                    if mode == Agent::Relay {
                                        use_the_engine(&tree, &state).await;
                                    }
                                    let t = PathBuf::from(&tree);
                                    tokio::task::spawn_blocking(move || {
                                        std::fs::write(
                                            t.join("src/qa.js"),
                                            "console.log('QA greeting');\n",
                                        )
                                        .unwrap();
                                        git(&t, &["add", "src/qa.js"]);
                                        git(&t, &["commit", "-qm", "QA greeting"]);
                                    })
                                    .await
                                    .unwrap();
                                    rpc(&m["id"], json!({"stopReason": "end_turn"}))
                                }
                            }
                        }
                        None if m["result"].is_object() => {
                            let Some(pid) = pending_prompt.take() else {
                                continue;
                            };
                            state.lock().unwrap().answered = Some(m["result"].clone());
                            rpc(&pid, json!({"stopReason": "end_turn"}))
                        }
                        _ => continue,
                    };
                    if w.write_all(out.as_bytes()).await.is_err() {
                        break;
                    }
                }
                state.lock().unwrap().open -= 1;
            });
        }
    });
    addr
}

const MANAGEMENT: [(&str, &str); 6] = [
    ("POST", "/models/load"),
    ("POST", "/models/unload"),
    ("DELETE", "/models"),
    ("POST", "/v1/models/unload"),
    ("GET", "/props"),
    ("POST", "/slots/0"),
];

const FROM_THE_SANDBOX: &str = "qa-token-from-the-sandbox";

/// [`Agent::Relay`]: the agent's own calls to the engine noevia pinned for it.
async fn use_the_engine(tree: &str, state: &Arc<Mutex<Sandbox>>) {
    let pinned: Value = serde_json::from_str(
        &std::fs::read_to_string(Path::new(tree).join("opencode.json")).unwrap(),
    )
    .unwrap();
    let options = &pinned["provider"]["local"]["options"];
    let (base, key) = (
        options["baseURL"].as_str().unwrap().to_string(),
        options["apiKey"].as_str().unwrap().to_string(),
    );
    state.lock().unwrap().engine = Some((base.clone(), key.clone()));
    let client = reqwest::Client::new();
    let models = client
        .get(format!("{base}/models"))
        .bearer_auth(&key)
        .send()
        .await
        .unwrap();
    let models = (models.status().as_u16(), models.text().await.unwrap());
    let chat = client
        .post(format!("{base}/chat/completions"))
        .bearer_auth(&key)
        .header("content-type", "application/json")
        // noevia#4659: a lane of the inference gate, asked for from inside the sandbox. It goes nowhere.
        .header("x-noevia-class", "user")
        .header("x-noevia-class-token", FROM_THE_SANDBOX)
        .header("x-noevia-ticket", "q-from-the-sandbox")
        .body(json!({"model": "qa-agent-picked", "messages": [{"role": "user", "content": "QA hello"}]}).to_string())
        .send()
        .await
        .unwrap();
    let chat = (chat.status().as_u16(), chat.text().await.unwrap());
    state.lock().unwrap().relayed.extend([models, chat]);
    // noevia#2122: what code in the sandbox must never be able to do, tried with the same key.
    let root = base.trim_end_matches("/v1");
    for (method, path) in MANAGEMENT {
        let got = client
            .request(method.parse().unwrap(), format!("{root}{path}"))
            .bearer_auth(&key)
            .header("content-type", "application/json")
            .body(json!({"model": "qa-agent-picked"}).to_string())
            .send()
            .await
            .unwrap();
        state.lock().unwrap().managed.push(got.status().as_u16());
    }
}

/// A synthetic inference machine (llama-server shaped) on 127.0.0.1: health, models, props and one
/// completion. Every request is kept whole (head and body), to see what the relay forwarded.
async fn machine(seen: Arc<Mutex<Vec<String>>>) -> SocketAddr {
    machine_with(seen, None).await
}

/// The synthetic machine; with `roles` its chat completions are the role engine's stand-in answers
/// (streamed, by the instructions sent), as the model endpoint gives them.
async fn machine_with(
    seen: Arc<Mutex<Vec<String>>>,
    roles: Option<Arc<Mutex<Vec<&'static str>>>>,
) -> SocketAddr {
    machine_inner(seen, roles, None).await
}

async fn machine_inner(
    seen: Arc<Mutex<Vec<String>>>,
    roles: Option<Arc<Mutex<Vec<&'static str>>>>,
    require_key: Option<&'static str>,
) -> SocketAddr {
    let handler = roles.map(model_handler);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let seen = Arc::clone(&seen);
            let handler = handler.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    let Ok(n) = c.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + len {
                    let Ok(n) = c.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let whole = String::from_utf8_lossy(&buf).to_string();
                let line = head.lines().next().unwrap_or("").to_string();
                let auth_headers = authorizations(&whole);
                seen.lock().unwrap().push(whole);
                let mut ctype = "application/json";
                if let Some(required) = require_key {
                    let want = format!("Bearer {required}");
                    if auth_headers != vec![want] {
                        let text = json!({"error": {"message": "Invalid API Key"}}).to_string();
                        let out = format!("HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
                        let _ = c.write_all(out.as_bytes()).await;
                        return;
                    }
                }
                let role_handler = handler.as_ref().filter(|_| {
                    line.starts_with("POST /v1/chat/completions ")
                        && !String::from_utf8_lossy(&buf).contains("QA hello")
                        || line.starts_with("GET /models ")
                });
                let (status, text) = if let Some(role_handler) = role_handler {
                    let body: Value =
                        serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
                    let (method, path) = if line.starts_with("GET ") {
                        ("GET", "/models")
                    } else {
                        ("POST", "/v1/chat/completions")
                    };
                    let (status, kind, text) = role_handler(method, path, &body);
                    ctype = kind;
                    (status, text)
                } else if line.starts_with("GET /health ") {
                    (200, json!({"status": "ok"}).to_string())
                } else if line.starts_with("GET /v1/models ") {
                    (
                        200,
                        json!({"object": "list", "data": [{"id": "qa-code"}]}).to_string(),
                    )
                } else if line.starts_with("GET /props ") {
                    (
                        200,
                        json!({"default_generation_settings": {"n_ctx": 32768}}).to_string(),
                    )
                } else if line.starts_with("POST /v1/chat/completions ") {
                    (200, json!({"choices": [{"message": {"role": "assistant", "content": "QA relayed answer"}}]}).to_string())
                } else {
                    (404, "{}".to_string())
                };
                let out = format!("HTTP/1.1 {status} X\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
                let _ = c.write_all(out.as_bytes()).await;
            });
        }
    });
    addr
}

/// A loopback port nothing listens on, held for as long as this value lives (sbstndalton/noevia-rs#878): bound
/// with `SO_REUSEADDR` but never listening, so connects are refused, no ephemeral bind elsewhere (a parallel
/// test, another process) is handed it, and the front's relay can still bind and listen on it. A port that was
/// bound and closed again was free for anyone: under load a parallel test took it first, the relay's bind
/// failed (`Address already in use`) and the task failed with the "no route" refusal instead.
struct FreePort {
    _held: tokio::net::TcpSocket,
    port: u16,
}

fn free_port() -> FreePort {
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.set_reuseaddr(true).unwrap();
    held.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = held.local_addr().unwrap().port();
    FreePort { _held: held, port }
}

// ── the front ───────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Default)]
struct Opts {
    /// The retired `NOEVIA_CODE_EXECUTOR` value, set as given (the front ignores it).
    retired: Option<&'static str>,
    pipeline: bool,
    review: bool,
    /// Track R11: `NOEVIA_RUST_ENGINE_FACTS`.
    facts: Option<&'static str>,
    /// The registry puts the Code role on an inference machine.
    code_machine: bool,
    /// That machine is this synthetic one (else `qa-machine.invalid`, never reached).
    machine: Option<SocketAddr>,
    /// `NOEVIA_RUST_CODE_RELAY=1`.
    relay: bool,
    /// `CODE_ENGINE_RELAY_PORT` (a free loopback port, bound on 127.0.0.1, reached as `localhost`).
    relay_port: Option<u16>,
    /// `NOEVIA_FEATURE_CODE_HARNESS=false` (on otherwise: the front reads the Code flag itself, area cw;
    /// the chat edge reads it for a Cowork start).
    harness_off: bool,
    /// `NOEVIA_RUST_CODE_RELAY_LOCAL=1`.
    local_relay: bool,
    /// This machine's engine (`INFERENCE_BASE_URL`), in place of the synthetic model endpoint.
    router: Option<SocketAddr>,
    /// Further environment, as set.
    env: &'static [(&'static str, &'static str)],
}

struct Rig {
    _dir: tempfile::TempDir,
    app: Arc<noevia_server::App>,
    data: PathBuf,
    repo: PathBuf,
    addr: SocketAddr,
    core: Arc<Mutex<CoreState>>,
    core_seen: Seen,
    roles: Arc<Mutex<Vec<&'static str>>>,
    verified: Seen,
    agent: Arc<Mutex<Agent>>,
    sandbox: Arc<Mutex<Sandbox>>,
    relay_logs: Arc<Mutex<Vec<Value>>>,
    env: HashMap<&'static str, String>,
}

fn seed(data: &Path) {
    let db = Connection::open(server_store::db_path(data)).unwrap();
    db.execute_batch(SCHEMA).unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, name, role) in [
        (OWNER, "QA Owner", "admin"),
        (MEMBER, "QA Member", "member"),
        (OTHER, "QA Other", "admin"),
    ] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?2,lower(?2),?2,?3,'x',?1,1,1)",
            (uid, name, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (
                hex(&format!("qa-token-{uid}")),
                uid,
                hex("qa-csrf"),
                now,
                now + 86_400_000,
            ),
        )
        .unwrap();
        // Every account has a project of the same id: the tenants differ, not the names.
        let home = data.join("users").join(uid);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("projects.json"),
            format!(r#"{{"projects":[{{"id":"{PROJECT}","name":"QA project","goal":"g","instructions":"i","pinned":false,"archived":false,"sourceFolders":[],"memories":[],"files":[],"routing":"auto","modes":["chat","code"],"toolboxes":["core"],"toolsMode":"auto","chats":[],"createdAt":1,"updatedAt":2}}]}}"#),
        )
        .unwrap();
    }
}

async fn rig(o: Opts) -> Rig {
    // The front's admission authority issues leases under a Node start.
    let _ = engine_admission::authority::global().node_session("qa-code-native-boot", 1);
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    seed(&data);
    if o.code_machine {
        Connection::open(server_store::db_path(&data))
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO settings(key,value) VALUES('inference:machines',?1)",
                [match o.machine {
                    None => r#"{"version":1,"machines":[{"id":"qa-m","name":"QA machine","address":"http://qa-machine.invalid"}],"assignments":{"chatCode":{"machine":"qa-m","port":8080,"model":"qa-code"}}}"#.to_string(),
                    Some(m) => format!(r#"{{"version":1,"machines":[{{"id":"qa-m","name":"QA machine","address":"http://127.0.0.1"}}],"assignments":{{"chatCode":{{"machine":"qa-m","port":{},"model":"qa-code"}}}}}}"#, m.port()),
                }],
            )
            .unwrap();
    }
    let repo = base.join("qa-repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q", "--template=", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "The QA project.").unwrap();
    std::fs::write(repo.join("src/qa.js"), "console.log('QA');\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "QA first"]);

    let core = Arc::new(Mutex::new(CoreState::default()));
    if o.pipeline || o.review {
        core.lock().unwrap().role = Some(
            json!({"baseUrl": null, "apiKey": null, "model": "qa-model", "external": false, "jsonSchema": false}),
        );
    }
    let core_seen: Seen = Arc::default();
    let core_addr = stub(Arc::clone(&core_seen), core_handler(Arc::clone(&core))).await;
    let roles = Arc::default();
    let model_addr = stub(Arc::default(), model_handler(Arc::clone(&roles))).await;
    if let Some(role) = core.lock().unwrap().role.as_mut() {
        role["baseUrl"] = json!(format!("http://{model_addr}/v1"));
    }
    let verified: Seen = Arc::default();
    let verify_addr = verifier(Arc::clone(&verified)).await;
    let (agent, sandbox_state) = (Arc::new(Mutex::new(Agent::Commit)), Arc::default());
    let sandbox_addr = sandbox(Arc::clone(&agent), Arc::clone(&sandbox_state)).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env: HashMap<&'static str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", format!("http://{core_addr}")),
        ("UI_PORT", "1".into()),
        ("UI_DATA_DIR", data.display().to_string()),
        ("NOEVIA_WEB_DIST", data.join("dist").display().to_string()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        ("NOEVIA_START_ID", START.into()),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into()),
        ("PATH", std::env::var("PATH").unwrap_or_default()),
        ("HOME", base.display().to_string()),
        ("CODE_REPOS", format!("qa-repo|{}", repo.display())),
        ("CODE_HARNESS_ENDPOINT", sandbox_addr.to_string()),
        ("CODE_HARNESS_VERSION", "0.0.0-qa".into()),
        ("CODE_VERIFY_ENDPOINT", verify_addr.to_string()),
        // The default provider the front's engine facts name for the role engine (core's
        // `codeRoleEndpoint`): the synthetic model endpoint.
        ("INFERENCE_BASE_URL", format!("http://{model_addr}")),
    ]);
    if let Some(v) = o.retired {
        env.insert("NOEVIA_CODE_EXECUTOR", v.into());
    }
    if o.pipeline {
        env.insert("NOEVIA_FEATURE_CODE_HARNESS", "true".into());
        env.insert("NOEVIA_FEATURE_CODE_PIPELINE", "true".into());
    }
    if o.review {
        env.insert("NOEVIA_FEATURE_PLANNER_REVIEW", "true".into());
    }
    if !o.pipeline {
        let on = if o.harness_off { "false" } else { "true" };
        env.insert("NOEVIA_FEATURE_CODE_HARNESS", on.into());
    }
    if let Some(mode) = o.facts {
        env.insert("NOEVIA_RUST_ENGINE_FACTS", mode.into());
    }
    if o.relay {
        env.insert("NOEVIA_RUST_CODE_RELAY", "1".into());
    }
    if o.local_relay {
        env.insert("NOEVIA_RUST_CODE_RELAY_LOCAL", "1".into());
    }
    if let Some(router) = o.router {
        env.insert("INFERENCE_BASE_URL", format!("http://{router}"));
    }
    for (k, v) in o.env {
        env.insert(k, (*v).to_string());
    }
    if let Some(port) = o.relay_port {
        env.insert("CODE_ENGINE_RELAY_PORT", port.to_string());
        env.insert("CODE_ENGINE_RELAY_BIND", "127.0.0.1".into());
        env.insert("CODE_ENGINE_RELAY_HOST", "localhost".into());
    }
    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    // As main.rs boots it (the interface list is the loopback the test binds), also capturing
    // emitted relay log entries for #3225 verification.
    let relay_logs: Arc<Mutex<Vec<Value>>> = Arc::default();
    let log_sink: code_engine_relay::LogFn = {
        let relay_logs = Arc::clone(&relay_logs);
        Arc::new(move |entry| {
            if let Some(raw) = js_json::wtf16::stringify(&entry) {
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    relay_logs.lock().unwrap().push(v);
                }
            }
        })
    };
    noevia_server::code_relay::boot_with_log(
        &app,
        &|k: &str| env.get(k).cloned(),
        || vec!["127.0.0.1".to_string()],
        log_sink,
    )
    .await;
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    Rig {
        _dir: dir,
        app,
        data,
        repo,
        addr,
        core,
        core_seen,
        roles,
        verified,
        agent,
        sandbox: sandbox_state,
        relay_logs,
        env,
    }
}

fn dechunk(mut rest: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(at) = rest.windows(2).position(|w| w == b"\r\n") {
        let n = usize::from_str_radix(String::from_utf8_lossy(&rest[..at]).trim(), 16).unwrap_or(0);
        if n == 0 {
            break;
        }
        out.extend_from_slice(&rest[at + 2..at + 2 + n]);
        rest = &rest[at + 4 + n..];
    }
    out
}

impl Rig {
    /// A new server over the same data, as after a restart: nothing the old one held in memory.
    async fn restart(&mut self) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        self.addr = listener.local_addr().unwrap();
        self.env
            .insert("PUBLIC_ORIGIN", format!("http://{}", self.addr));
        let env = &self.env;
        self.app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
        // What main.rs does to the stored tasks at every start.
        noevia_server::before_serving(&self.app).await;
        tokio::spawn(serve(
            listener,
            Arc::clone(&self.app),
            Limits::default(),
            std::future::pending(),
        ));
    }

    /// Open leases currently held in the front's Code engine relay.
    fn relay_active(&self) -> usize {
        self.app
            .code_relay
            .get()
            .map_or(0, |state| state.relay.active())
    }

    /// One request as `user` (with the CSRF pair), answered in full.
    async fn call(
        &self,
        user: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let guard = format!("Origin: http://{}\r\nX-CSRF-Token: qa-csrf\r\n", self.addr);
        self.call_guarded(user, method, path, body, &guard).await
    }

    /// [`Rig::call`] with `guard` (the Origin and CSRF header lines, each ending in CRLF) instead of
    /// the valid pair.
    async fn call_guarded(
        &self,
        user: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
        guard: &str,
    ) -> (u16, Value) {
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let mut s = TcpStream::connect(self.addr).await.unwrap();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {a}\r\nConnection: close\r\nCookie: {c}\r\n{guard}Content-Type: application/json\r\nContent-Length: {n}\r\n\r\n{body}",
            a = self.addr,
            c = cookie(user),
            n = body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out).await;
        let end = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&out[..end]).to_ascii_lowercase();
        let status = head[9..12].parse().unwrap();
        let raw = &out[end + 4..];
        let raw = if head.contains("transfer-encoding: chunked") {
            dechunk(raw)
        } else {
            raw.to_vec()
        };
        (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
    }

    fn code(&self, tail: &str) -> String {
        format!("/api/projects/{PROJECT}/code{tail}")
    }

    async fn start(&self, body: Value) -> (u16, Value) {
        self.call(OWNER, "POST", &self.code(""), Some(body)).await
    }

    async fn view(&self, user: &str, task: &str) -> (u16, Value) {
        self.call(user, "GET", &self.code(&format!("/{task}")), None)
            .await
    }

    /// Polls the owner's view of `task` until `done` holds, within the deadline.
    async fn until(&self, task: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let (status, v) = self.view(OWNER, task).await;
            if status == 200 && done(&v) {
                return v;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: never came; last {status} {v}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn card(&self, task: &str, action: &str) -> Value {
        self.until(task, action, |v| v["approval"]["action"] == action)
            .await["approval"]
            .clone()
    }

    async fn ended(&self, task: &str) -> Value {
        self.until(task, "the end", |v| {
            matches!(
                v["status"].as_str(),
                Some("completed" | "failed" | "cancelled" | "interrupted")
            )
        })
        .await
    }

    fn journal(&self, task: &str) -> Vec<Value> {
        let file = self
            .data
            .join("users")
            .join(OWNER)
            .join("jobs")
            .join(format!("{task}.jsonl"));
        std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn last(&self, task: &str, kind: &str) -> Value {
        self.journal(task)
            .into_iter()
            .rev()
            .find(|r| r["type"] == kind)
            .unwrap()["data"]
            .clone()
    }

    fn base_sha(&self) -> String {
        git(&self.repo, &["rev-parse", "main"])
    }

    /// Every lease the tasks took was given back (or core ended it), and every sandbox connection
    /// closed.
    async fn quiet(&self) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let (leases, released) = {
                let c = self.core.lock().unwrap();
                let mut done = c.released.clone();
                done.extend(c.ended.iter().cloned());
                (c.leases.clone(), done)
            };
            let open = self.sandbox.lock().unwrap().open;
            if open == 0 && leases.iter().all(|l| released.contains(l)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "leases {leases:?} released {released:?}, {open} sandbox connection(s) open"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn engine_asked(&self) -> usize {
        self.core_seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p, _)| p == "/internal/code/engine")
            .count()
    }
}

/// A Node answer made comparable: `pairs` replaced throughout (longest first), every clock 5000.
fn norm(v: &Value, pairs: &[(&str, &str)]) -> Value {
    let mut text = v.to_string();
    for (from, to) in pairs {
        text = text.replace(from, to);
    }
    let mut v: Value = serde_json::from_str(&text).unwrap();
    fn clocks(v: &mut Value) {
        match v {
            Value::Object(m) => {
                for (k, x) in m.iter_mut() {
                    if matches!(k.as_str(), "at" | "createdAt" | "updatedAt") && x.is_number() {
                        *x = json!(5000);
                    } else {
                        clocks(x);
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(clocks),
            _ => {}
        }
    }
    clocks(&mut v);
    v
}

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

async fn within(f: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(150), f)
        .await
        .expect("the test ran past its deadline");
}

const RUN: &str = "QA: run the tests.";
const GREET: &str = "QA: add the greeting.";

// ── 1. the front is the only Code executor ──────────────────────────────────────────────────

/// No switch is read any more: with `NOEVIA_CODE_EXECUTOR` unset or `node` the actions are still
/// the front's, never relayed to core (core has no Code routes), and core is not even asked who
/// owns Code (the flag is the front's own, area cw) even when it would say it runs Code itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_actions_are_never_relayed_to_core() {
    within(async {
        let task = "0123abcd-0123-4abc-8def-0123456789ab";
        let start = json!({"repository": "qa-none", "prompt": RUN});
        let decide = json!({"decision": "approve", "approvalId": "qa-card"});
        for retired in [None, Some("node")] {
            let r = rig(Opts {
                retired,
                ..Opts::default()
            })
            .await;
            r.core.lock().unwrap().node_owns = true;
            for (path, body, want) in [
                (r.code(""), Some(start.clone()), 400),
                (
                    r.code(&format!("/{task}/approve")),
                    Some(decide.clone()),
                    404,
                ),
                (r.code(&format!("/{task}/cancel")), None, 404),
            ] {
                let (status, answer) = r.call(OWNER, "POST", &path, body.clone()).await;
                assert_eq!(status, want, "{retired:?} {path}: {answer}");
                let seen = r.core_seen.lock().unwrap().clone();
                assert!(
                    seen.iter()
                        .all(|(_, p, _)| *p != path && p != "/internal/tasks/facts"),
                    "{retired:?} {path}: core asked {seen:?}"
                );
            }
            assert_eq!(r.sandbox.lock().unwrap().prompts, 0);
        }
    })
    .await;
}

/// core index.cjs's gate (`originValid` and `csrfValid` for every method but GET, HEAD and
/// OPTIONS, before any route): a Code start, approval or cancel without the CSRF token or with a
/// wrong one, with or without an Origin, is Node's 403 "invalid CSRF token" (the origin half is
/// server-auth's `origin_valid`, tested there). Nothing starts: no
/// harness turn, no engine facts, no task on the panel. The gate comes before the flag too, so a
/// server with Code mode off answers the same 403, not the flag's 404.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_code_action_without_its_csrf_token_is_refused_before_anything_runs() {
    within(async {
        let task = "0123abcd-0123-4abc-8def-0123456789ab";
        let start = json!({"repository": "qa-repo", "prompt": RUN});
        let decide = json!({"decision": "approve", "approvalId": "qa-card"});
        for harness_off in [false, true] {
            let r = rig(Opts {
                harness_off,
                ..Opts::default()
            })
            .await;
            let a = r.addr;
            let guards = [
                format!("Origin: http://{a}\r\n"),
                format!("Origin: http://{a}\r\nX-CSRF-Token: qa-wrong\r\n"),
                String::new(),
                "X-CSRF-Token: qa-wrong\r\n".to_string(),
            ];
            for guard in &guards {
                for (path, body) in [
                    (r.code(""), Some(start.clone())),
                    (r.code(&format!("/{task}/approve")), Some(decide.clone())),
                    (r.code(&format!("/{task}/cancel")), None),
                ] {
                    let (status, answer) = r
                        .call_guarded(OWNER, "POST", &path, body.clone(), guard)
                        .await;
                    assert_eq!(
                        (status, &answer),
                        (403, &json!({"error": "invalid CSRF token"})),
                        "off={harness_off} {path} {guard:?}"
                    );
                }
            }
            assert_eq!(r.sandbox.lock().unwrap().prompts, 0);
            assert_eq!(r.engine_asked(), 0);
            if !harness_off {
                let (status, state) = r.call(OWNER, "GET", &r.code(""), None).await;
                assert_eq!(status, 200);
                assert_eq!(state["tasks"], json!([]), "no task was made");
            }
        }
    })
    .await;
}

// ── 2. switch on, a direct task, two more tenants ───────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_direct_task_runs_cancels_and_stays_in_its_tenant() {
    within(async {
        let r = rig(Opts { ..Opts::default() }).await;
        *r.agent.lock().unwrap() = Agent::Ask;
        let recorded = &fixture(SERVICE)["scenarios"]["cancel-while-waiting"];
        let answers = recorded["answers"].as_array().unwrap();

        // The panel's facts are the front's, in Node's shape. The recording is code-service.cjs
        // `facts()`, the loopback bridge's answer, which names the waiting cards (`approvals`).
        // That map never reached the browser: Node's own GET /api/projects/{id}/code (routes/
        // code.cjs before noevia-core 38084d2 moved the reads to the front) answered
        // `{ repositories, capabilities, defaultCapabilities, harnesses, promptPreparation,
        // sandboxed, network, networkState, tasks: service.list(...) }`, each card inside its task
        // (`view(job, pendingFor(id))`); task_routes.rs `state` answers the same.
        let (status, state) = r.call(OWNER, "GET", &r.code(""), None).await;
        assert_eq!(status, 200);
        let mut node = answers[6]["body"].clone();
        assert_eq!(
            node["approvals"],
            json!({}),
            "the bridge's facts name no card yet"
        );
        node.as_object_mut().unwrap().remove("approvals");
        node["tasks"] = json!([]);
        assert_eq!(state, node, "the facts as Node's GET answered them");

        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": RUN}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let workspace = r
            .data
            .join("users")
            .join(OWNER)
            .join("code-workspaces")
            .join(&task);
        assert_eq!(started["workspace"], json!(workspace.display().to_string()));
        let tenant = r.data.join("users").join(OWNER).display().to_string();
        let pairs = [(tenant.as_str(), "<BASE>/tenant"), (task.as_str(), T1)];
        assert_eq!(
            norm(&started, &pairs),
            answers[0]["body"],
            "the start answer as Node's"
        );

        // The harness turn runs: the agent asked, and the card waits for the owner.
        let card = r.card(&task, "execute_command").await;
        assert_eq!(r.sandbox.lock().unwrap().prompts, 1);
        assert_eq!(r.engine_asked(), 1, "one engine-facts call per start");
        let card_id = card["id"].as_str().unwrap().to_string();

        // The owner's panel holds the task with its card, and no `approvals` map beside it.
        let (status, mine) = r.call(OWNER, "GET", &r.code(""), None).await;
        assert_eq!(status, 200);
        assert!(mine.get("approvals").is_none(), "{mine}");
        assert_eq!(mine["tasks"].as_array().unwrap().len(), 1, "{mine}");
        assert_eq!(mine["tasks"][0]["id"], json!(task));
        assert_eq!(mine["tasks"][0]["approval"], card);

        // A member reads only their own panel (noevia-rs#865): the same empty one, never the owner's
        // task or card, which is not found in their tenant. Every action is refused before anything.
        let decide = json!({"decision": "approve", "approvalId": card_id});
        let other_task = r.code(&format!("/{task}"));
        let (status, members) = r.call(MEMBER, "GET", &r.code(""), None).await;
        assert_eq!((status, &members), (200, &state), "the member's own panel");
        assert!(!members.to_string().contains(&card_id), "{members}");
        assert_eq!(
            r.call(MEMBER, "GET", &other_task, None).await,
            (404, json!({"error": "Task not found"})),
            "the owner's task is not the member's"
        );
        for (method, tail, body) in [
            (
                "POST",
                String::new(),
                Some(json!({"repository": "qa-repo", "prompt": RUN})),
            ),
            ("POST", format!("/{task}/approve"), Some(decide.clone())),
            ("POST", format!("/{task}/cancel"), None),
        ] {
            let (status, answer) = r.call(MEMBER, method, &r.code(&tail), body).await;
            assert_eq!(
                (status, answer),
                (403, json!({"error": "Administrator required"})),
                "{tail}"
            );
        }
        for tail in [format!("/{task}/approve"), format!("/{task}/cancel")] {
            let body = tail.ends_with("approve").then(|| decide.clone());
            let (status, answer) = r.call(OTHER, "POST", &r.code(&tail), body).await;
            assert_eq!(
                (status, answer),
                (404, json!({"error": "Task not found"})),
                "{tail}"
            );
        }
        assert_eq!(
            r.call(OTHER, "GET", &other_task, None).await,
            (404, json!({"error": "Task not found"}))
        );
        // Their panel is the empty one: no task, and no card of the owner's anywhere in it.
        let (status, theirs) = r.call(OTHER, "GET", &r.code(""), None).await;
        assert_eq!(
            (status, &theirs),
            (200, &state),
            "no task or card of the owner's"
        );
        assert!(!theirs.to_string().contains(&card_id), "{theirs}");
        assert_eq!(
            r.view(OWNER, &task).await.1["approval"]["id"],
            json!(card_id),
            "the card still waits"
        );

        // The cancel answers the view from before it took effect (D9), as Node's.
        let (status, view) = r
            .call(OWNER, "POST", &r.code(&format!("/{task}/cancel")), None)
            .await;
        let sha = r.base_sha();
        let pairs = [
            (task.as_str(), T1),
            (sha.as_str(), "f0505304b2a32e3f95f60a9b0db10997573ab0a1"),
        ];
        assert_eq!(
            (status, norm(&view, &pairs)),
            (200, answers[2]["body"].clone())
        );
        assert_eq!(r.ended(&task).await["status"], "cancelled");
        let (status, late) = r
            .call(
                OWNER,
                "POST",
                &r.code(&format!("/{task}/approve")),
                Some(decide),
            )
            .await;
        assert_eq!(
            (status, &late["error"]),
            (409, &answers[4]["body"]["error"])
        );
        assert_eq!(late["code"], "ended");
        let (status, view) = r
            .call(OWNER, "POST", &r.code(&format!("/{task}/cancel")), None)
            .await;
        assert_eq!(
            (status, norm(&view, &pairs)),
            (200, answers[5]["body"].clone()),
            "cancelled, as Node's"
        );
        r.quiet().await;
        assert_eq!(
            r.core.lock().unwrap().leases.len(),
            1,
            "the run held one lease"
        );
    })
    .await;
}

// ── 3. the Planner pipeline ─────────────────────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_planner_plans_runs_verifies_reviews_and_is_accepted_or_cancelled() {
    within(async {
        let r = rig(Opts { pipeline: true, ..Opts::default() }).await;
        let recorded = fixture(PIPELINE);
        let flow = &recorded["scenarios"]["planner-flow"];
        let answers = flow["answers"].as_array().unwrap();
        let journal = flow["journals"][T1].as_array().unwrap();

        // The Planner preparation is offered, exactly as Node lists it.
        let (status, state) = r.call(OWNER, "GET", &r.code(""), None).await;
        assert_eq!(status, 200);
        assert_eq!(state["promptPreparation"], answers[0]["body"]["promptPreparation"]);

        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let branch = started["branch"].as_str().unwrap().to_string();
        let base = r.base_sha();
        // The recording's tree and branch are its stand-ins' (`/qa/work/qa-task`, `noevia/qa-task`).
        let tree = started["workspace"].as_str().unwrap().to_string();
        let pairs = [(tree.as_str(), "/qa/work/qa-task"), (branch.as_str(), "noevia/qa-task"), (task.as_str(), T1)];
        assert_eq!(norm(&started, &pairs), answers[1]["body"], "the start answer as Node's");

        // approve_plan: Node's card (the same plan hashes the same).
        let card = r.card(&task, "approve_plan").await;
        let card_id = card["id"].as_str().unwrap().to_string();
        let node_card = &answers[3]["body"]["approvals"][T1];
        let pairs = [(card_id.as_str(), "00000000-0000-4000-8000-000000000002"), (task.as_str(), T1)];
        assert_eq!(&norm(&card, &pairs), node_card);
        assert_eq!(*r.roles.lock().unwrap(), vec!["planner"]);
        let decide = |id: &str| json!({"decision": "approve", "approvalId": id});
        let approve = r.code(&format!("/{task}/approve"));
        let (status, ok) = r.call(OWNER, "POST", &approve, Some(decide(&card_id))).await;
        assert_eq!((status, &ok), (200, &answers[4]["body"]));

        // The agent commits; the verifier measures that commit; the Planner reviews; the auditor writes up.
        let card = r.card(&task, "review_change").await;
        let head = git(&r.repo, &["rev-parse", &branch]);
        assert_ne!(head, base);
        assert_eq!(r.sandbox.lock().unwrap().prompts, 1);
        let asked = r.verified.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        assert_eq!((asked[0].2["repo"].clone(), asked[0].2["headSha"].clone()), (json!("qa-repo"), json!(head)));
        assert_eq!(*r.roles.lock().unwrap(), vec!["planner", "reviewer", "auditor"]);
        let pairs = [
            (branch.as_str(), "noevia/qa-task"),
            (task.as_str(), T1),
            (base.as_str(), "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            (head.as_str(), "1111111111111111111111111111111111111111"),
        ];
        // Measured, not recorded: the verifier's clock (`durationMs`), and so the completeness
        // report's hash over the test report. The report (completeness-report.cjs over the job's
        // steps, artifacts, plan and checkpoint) is built from the journal up to the `reviewing`
        // stage, which carries its hash: its inputs must be Node's (the clock normalized), and the
        // card must carry the hash of exactly that report. Two differences are the recording's
        // stand-ins, not the port's: the stand-in harness writes no `harness.config` step and one
        // checkpoint where code-harness.cjs writes its start and identity checkpoints (so the last
        // checkpoint is compared, not every one), and the stand-in verifier no `measuredBy`
        // (code-verify.cjs adds 'verifier').
        let mut ours_rows = r.journal(&task);
        // The whole message is this port's own (noevia#4703).
        for row in ours_rows.iter_mut().filter(|r| r["type"] == "job.started") {
            let request = row["data"].as_object_mut().unwrap().remove("request");
            assert!(request.is_some_and(|r| r.is_string()));
        }
        let gate = |rows: &[Value]| rows.iter().position(|j| j["type"] == "task.stage" && j["data"]["to"] == "reviewing").unwrap();
        let (mine, theirs) = (gate(&ours_rows), gate(journal.as_slice()));
        let inputs = |rows: &[Value]| -> Vec<Value> {
            rows.iter()
                .filter(|j| {
                    let t = j["type"].as_str().unwrap_or("");
                    (t.starts_with("step.") && j["data"]["id"] != "harness.config")
                        || matches!(t, "artifact.created" | "task.stage" | "task.revision")
                })
                .map(|j| {
                    let mut d = j["data"].clone();
                    if d["kind"] == "test-report" {
                        assert!(d["durationMs"].is_u64(), "{d}");
                        d["durationMs"] = json!(7);
                        d.as_object_mut().unwrap().remove("measuredBy");
                    }
                    d.as_object_mut().unwrap().remove("reportHash");
                    json!([j["type"], d])
                })
                .collect()
        };
        let window: Vec<Value> = ours_rows[..=mine].iter().map(|j| norm(j, &pairs)).collect();
        assert_eq!(inputs(&window), inputs(&journal[..=theirs]), "what the report is built from, as Node's");
        // The checkpoint the report reads is the job's last: its task, branch and commits as Node's.
        let last_checkpoint = |rows: &[Value]| {
            let c = &rows.iter().rev().find(|j| j["type"] == "checkpoint.created").unwrap()["data"];
            json!([c["task"], c["branch"], c["baseSha"], c["headSha"]])
        };
        assert_eq!(last_checkpoint(&window), last_checkpoint(&journal[..=theirs]), "the checkpoint, as Node's");
        let measured = ours_rows.iter().find(|j| j["data"]["kind"] == "test-report").unwrap();
        assert_eq!(measured["data"]["measuredBy"], "verifier", "code-verify.cjs's mark");
        let hash = ours_rows[mine]["data"]["reportHash"].clone();
        assert!(hash.as_str().is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())), "{hash}");
        // The hash is the report of exactly the journal compared above: the front's own lines up
        // to the gate, replayed into a fresh store (whose report hash replays Node's in
        // server-projects' task_store fixtures), must hash the same at the same stage request.
        let replayed = {
            let text = std::fs::read_to_string(r.data.join("users").join(OWNER).join("jobs").join(format!("{task}.jsonl"))).unwrap();
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("jobs")).unwrap();
            let lines: String = text.split_inclusive('\n').take(mine).collect();
            std::fs::write(dir.path().join("jobs").join(format!("{task}.jsonl")), lines).unwrap();
            let store = server_projects::task_store::Store::new(
                dir.path(),
                server_projects::task_store::Options { kinds: Some(vec!["code".into()]), ..Default::default() },
            );
            let authority = store.claim_lifecycle_authority().unwrap();
            let expected = js_json::JValue::Arr(code_pipeline::EXPECTED_ARTIFACTS.iter().map(|a| js_json::JValue::Str((*a).to_owned())).collect());
            let at = &ours_rows[mine]["data"];
            let request = js_json::JValue::obj([
                ("from", js_json::JValue::Str(at["from"].as_str().unwrap().to_owned())),
                ("to", js_json::JValue::Str("reviewing".into())),
                ("revision", js_json::JValue::Num(at["revision"].as_f64().unwrap())),
                ("reason", js_json::JValue::Str("Tests passed".into())),
                ("expectedArtifacts", expected),
            ]);
            let row = store.append_authority(&task, "task.stage", request, &authority).unwrap();
            let row: Value = serde_json::from_str(&js_json::wtf16::stringify(&row).unwrap()).unwrap();
            row["data"]["reportHash"].clone()
        };
        assert_eq!(replayed, hash, "the gate's hash is the report of the window compared with Node's");
        let mut ours = norm(&card, &pairs);
        assert_eq!(ours["evidence"]["completeness"], json!({"reportHash": hash}), "the card carries the gate's report hash");
        let node_review = journal.iter().find(|j| j["type"] == "approval.requested" && j["data"]["action"] == "review_change").unwrap();
        let mut node_review = node_review["data"].clone();
        node_review["id"] = ours["id"].clone();
        assert!(ours["evidence"]["tests"]["durationMs"].is_u64());
        for v in [&mut ours, &mut node_review] {
            v["evidence"]["tests"]["durationMs"] = json!(7);
            v["evidence"].as_object_mut().unwrap().remove("completeness");
        }
        assert_eq!(ours, node_review, "the review_change card as Node's");
        let (status, ok) = r.call(OWNER, "POST", &approve, Some(decide(card["id"].as_str().unwrap()))).await;
        assert_eq!((status, &ok), (200, &answers[6]["body"]));
        let end = r.ended(&task).await;
        assert_eq!(end["status"], "completed");
        let node_done = journal.iter().find(|j| j["type"] == "job.completed").unwrap();
        assert_eq!(norm(&r.last(&task, "job.completed"), &pairs), node_done["data"], "the result as Node's");
        let (status, late) = r.call(OWNER, "POST", &approve, Some(decide(card["id"].as_str().unwrap()))).await;
        assert_eq!((status, &late["error"]), (409, &answers[8]["body"]["error"]));
        assert_eq!(late["code"], "answered");
        r.quiet().await;

        // A second Planner task, cancelled on its plan card.
        let cancel_case = &recorded["scenarios"]["cancel-on-plan-card"]["answers"];
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let branch = started["branch"].as_str().unwrap().to_string();
        let card = r.card(&task, "approve_plan").await;
        let base = r.base_sha();
        let pairs = [(branch.as_str(), "noevia/qa-task"), (task.as_str(), T1), (base.as_str(), "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")];
        let (status, view) = r.call(OWNER, "POST", &r.code(&format!("/{task}/cancel")), None).await;
        assert_eq!((status, norm(&view, &pairs)), (200, cancel_case[2]["body"].clone()));
        assert_eq!(r.ended(&task).await["status"], "cancelled");
        let late = r.call(OWNER, "POST", &r.code(&format!("/{task}/approve")), Some(decide(card["id"].as_str().unwrap()))).await;
        assert_eq!((late.0, &late.1["error"]), (409, &cancel_case[4]["body"]["error"]));
        assert_eq!(late.1["code"], "ended");
        let (status, view) = r.call(OWNER, "POST", &r.code(&format!("/{task}/cancel")), None).await;
        assert_eq!((status, norm(&view, &pairs)), (200, cancel_case[5]["body"].clone()), "cancelled and blocked, as Node's");
        assert_eq!(r.sandbox.lock().unwrap().prompts, 1, "the cancelled plan never ran the agent");
        r.quiet().await;
    })
    .await;
}

/// noevia#4607: the page gets every change of the call, whole or marked, and the answer goes to that
/// one call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_reaches_the_page_with_all_changes_of_its_call() {
    within(async {
        let r = rig(Opts::default()).await;
        *r.agent.lock().unwrap() = Agent::Edit;
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let tree = started["workspace"].as_str().unwrap().to_string();
        let card = r.card(&task, "edit_file").await;
        assert_eq!(
            card["changes"],
            json!([
                {"path": format!("{tree}/src/qa.js"), "oldText": "QA old", "newText": "n".repeat(4001), "oldCut": false, "newCut": false},
                {"path": format!("{tree}/src/hidden.js"), "oldText": null, "newText": "QA second", "oldCut": false, "newCut": false},
            ])
        );
        assert_eq!(card["changesTotal"], 2);
        assert_eq!(
            card["diff"],
            json!({"path": format!("{tree}/src/qa.js"), "oldText": "QA old", "newText": "n".repeat(4000)}),
            "what older pages read is as it was"
        );
        // The panel's list, and the journal, hold the same question.
        let (status, panel) = r.call(OWNER, "GET", &r.code(""), None).await;
        assert_eq!((status, &panel["tasks"][0]["approval"]), (200, &card));
        let mut asked = card.clone();
        let id = asked.as_object_mut().unwrap().remove("id").unwrap();
        assert_eq!(r.last(&task, "approval.requested"), asked);

        assert!(r.sandbox.lock().unwrap().answered.is_none(), "it waits");
        let decide = r.code(&format!("/{task}/approve"));
        let yes = |id: Value| Some(json!({"decision": "approve", "approvalId": id}));
        let (status, _) = r.call(OWNER, "POST", &decide, yes(json!(T1))).await;
        assert_eq!(status, 409, "a yes to another question is no yes to this one");
        assert!(r.sandbox.lock().unwrap().answered.is_none(), "it still waits");
        let (status, ok) = r.call(OWNER, "POST", &decide, yes(id)).await;
        assert_eq!((status, ok), (200, json!({"ok": true})));
        r.ended(&task).await;
        assert_eq!(
            r.sandbox.lock().unwrap().answered,
            Some(json!({"outcome": {"outcome": "selected", "optionId": "allow_once"}}))
        );
        r.quiet().await;
    })
    .await;
}

// ── 4. the Planner review of a direct task ──────────────────────────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reviewed_direct_task_that_is_denied_is_not_accepted() {
    within(async {
        let r = rig(Opts { review: true, ..Opts::default() }).await;
        let recorded = fixture(GATE);
        // Node's run of the same: the reviewer approves, the owner denies the card.
        let denied = &recorded["scenarios"]["reviewed-and-denied"];
        assert_eq!(denied["answers"], json!(["deny"]));
        // Regression note (#3490, 8d5a52293): use GREET (not RUN) here because review_gate
        // downgrades unverified run-requests ("run" without execute_command / a passing command)
        // from approve to request_changes; the Node reviewed-and-denied fixture is a non-run edit.
        let (status, started) = r.start(json!({"repository": "qa-repo", "prompt": GREET, "capabilities": ["read_repository", "edit_file"]})).await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let branch = started["branch"].as_str().unwrap().to_string();
        let card = r.card(&task, "review_change").await;
        assert_eq!(*r.roles.lock().unwrap(), vec!["reviewer"], "the review alone pins and calls");
        let head = card["arguments"]["headSha"].as_str().unwrap().to_string();
        assert_eq!(head, git(&r.repo, &["rev-parse", &branch]));
        let node_card = &denied["asked"][0];
        for k in ["action", "title", "kind", "command", "diff"] {
            assert_eq!(card[k], node_card[k], "{k}");
        }
        // The page names the reviewer; the reason names nobody (noevia#4702).
        let node_reason = node_card["reason"].as_str().unwrap();
        let reason = node_reason.strip_prefix("The Planner\u{2019}s verdict is advice. ");
        assert_eq!(card["reason"].as_str(), reason);
        assert_eq!(card["paths"], json!(["src/qa.js"]));
        assert_eq!(keys(&card["arguments"]), keys(&node_card["arguments"]));
        assert_eq!(card["review"]["verdict"], "approve");
        let node_head = node_card["arguments"]["headSha"].as_str().unwrap();
        let node_base = node_card["arguments"]["baseSha"].as_str().unwrap();
        let base = card["arguments"]["baseSha"].as_str().unwrap().to_string();
        let shas = [(head.as_str(), node_head), (base.as_str(), node_base)];
        let mut review = norm(&card["review"], &shas);
        // The summary is the role's answer: ours the stand-in reviewer's (pipeline recording),
        // Node's the review-gate recording's own stand-in.
        let stub = fixture(PIPELINE)["standins"]["answers"]["reviewer"]["summary"].clone();
        assert_eq!(review["summary"], stub, "the reviewer's own summary");
        review["summary"] = node_card["review"]["summary"].clone();
        assert_eq!(review, node_card["review"], "the reviewer's verdict on the card as Node's (its summary is the role answer's)");

        let (status, ok) = r.call(OWNER, "POST", &r.code(&format!("/{task}/approve")), Some(json!({"decision": "deny", "approvalId": card["id"]}))).await;
        assert_eq!((status, ok), (200, json!({"ok": true})));
        let end = r.ended(&task).await;
        assert_eq!(end["status"], "completed");
        let node_journal = denied["journal"].as_array().unwrap();
        let node_last = node_journal.last().unwrap();
        assert_eq!(node_last["type"], "job.completed", "Node completes a denied review too");
        let result = r.last(&task, "job.completed")["result"].clone();
        let mut node = node_last["data"]["result"].clone();
        assert_eq!(
            node["review"],
            json!({"reviewed": true, "verdict": "approve", "accepted": false, "decision": "deny", "headSha": node_head}),
            "Node's denied review: not accepted"
        );
        assert_eq!(norm(&result["review"], &shas), node["review"], "denied: not accepted, as Node's");
        // The rest of the result as Node's (the tree, branch and identity are this run's).
        for k in ["branch", "workspace", "identityHash", "review"] {
            node[k] = result[k].clone();
        }
        assert_eq!(result, node, "the result as Node's");
        let node_decided = node_journal.iter().rev().find(|j| j["type"] == "approval.decided").unwrap();
        assert_eq!(r.last(&task, "approval.decided"), node_decided["data"], "the decision as Node's");
        r.quiet().await;
    })
    .await;
}

/// The tests above restart a server with the steps of a real start only while that is what a real
/// start does.
#[test]
fn a_real_start_does_what_the_tests_restart_does() {
    let main = include_str!("../src/main.rs");
    let steps = main.find("noevia_server::before_serving(&app).await;");
    let serves = main.rfind("serve::serve(");
    assert!(steps.is_some() && steps < serves, "{steps:?} {serves:?}");
    assert!(!main.contains("restore_reconcile::run") && !main.contains("source_startup::run"));
}

/// He declines the only change (the live finding of release 40): the page is told that nothing was
/// changed, there is no card to close, and the next task starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn declining_the_only_change_frees_the_project_at_once() {
    within(async {
        let r = rig(Opts {
            review: true,
            ..Opts::default()
        })
        .await;
        *r.agent.lock().unwrap() = Agent::Edit;
        let body = json!({"repository": "qa-repo", "prompt": GREET});
        let (status, started) = r.start(body.clone()).await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let card = r.card(&task, "edit_file").await;
        let no = json!({"decision": "deny", "approvalId": card["id"]});
        let (status, _) = r
            .call(
                OWNER,
                "POST",
                &r.code(&format!("/{task}/approve")),
                Some(no),
            )
            .await;
        assert_eq!(status, 200);
        let end = r.ended(&task).await;
        assert_eq!(
            (&end["status"], &end["approval"]),
            (&json!("completed"), &Value::Null)
        );
        assert_eq!(end["review"]["code"], "no_change");
        assert_eq!(end["result"]["review"]["accepted"], false);
        assert!(
            r.roles.lock().unwrap().is_empty(),
            "no reviewer for nothing"
        );
        let (_, active) = r.call(OWNER, "GET", "/api/code/active", None).await;
        assert_eq!(active["total"], 0);
        let (status, next) = r.start(body).await;
        assert_eq!(status, 202, "{next}");
        r.card(next["taskId"].as_str().unwrap(), "edit_file").await;
    })
    .await;
}

/// "Accept the finished change?" needs no program: a restart changes nothing for it, the page names
/// the same card, and the answer ends the task.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finished_change_waits_over_a_restart_and_is_accepted_once() {
    within(async {
        let mut r = rig(Opts { review: true, ..Opts::default() }).await;
        let body = json!({"repository": "qa-repo", "prompt": GREET, "capabilities": ["read_repository", "edit_file"]});
        let (status, started) = r.start(body.clone()).await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let card = r.card(&task, "review_change").await;
        assert_eq!(card.get("parked"), None, "what the server notes for itself stays with it");
        // Every lease is back and no sandbox connection is open while it waits.
        r.quiet().await;

        r.restart().await;
        let (status, view) = r.view(OWNER, &task).await;
        assert_eq!((status, &view["status"]), (200, &json!("waiting_approval")), "{view}");
        assert_eq!(view["approval"], card, "the same question");
        assert_eq!(view["holds"], false, "the next task may start");
        let (_, active) = r.call(OWNER, "GET", "/api/code/active", None).await;
        assert_eq!(active["tasks"][0]["approvalAction"], "review_change", "{active}");
        assert_eq!(active["tasks"][0]["holds"], false);
        // It holds up nobody: the project's next task starts.
        let (status, next) = r.start(body).await;
        assert_eq!(status, 202, "{next}");
        r.card(next["taskId"].as_str().unwrap(), "review_change").await;

        let path = r.code(&format!("/{task}/approve"));
        let yes = json!({"decision": "approve", "approvalId": card["id"]});
        let (status, ok) = r.call(OWNER, "POST", &path, Some(yes.clone())).await;
        assert_eq!((status, ok), (200, json!({"ok": true})));
        let (_, view) = r.view(OWNER, &task).await;
        assert_eq!(view["status"], "completed");
        assert_eq!(view["approval"], Value::Null);
        assert_eq!(view["result"]["review"]["accepted"], true);
        assert_eq!(view.get("holds"), None, "nothing to hold any more");
        let (status, again) = r.call(OWNER, "POST", &path, Some(yes)).await;
        assert_eq!((status, &again["code"]), (409, &json!("answered")), "{again}");
    })
    .await;
}

/// A question in the middle of a run: the program is let go, the question waits over a restart, and
/// the answer goes on with the task as the person who gives it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_in_the_middle_sleeps_over_a_restart_and_the_answer_goes_on() {
    use std::os::unix::fs::MetadataExt;
    within(async {
        let mut r = rig(Opts {
            env: &[("CODE_APPROVAL_TIMEOUT_MS", "500")],
            ..Opts::default()
        })
        .await;
        // The agent's user is this one: a workspace of its own, as in a deployment.
        let me = std::fs::metadata(&r.data).unwrap();
        r.env
            .insert("CODE_HARNESS_USER", format!("{}:{}", me.uid(), me.gid()));
        r.restart().await;
        *r.agent.lock().unwrap() = Agent::Edit;
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let asleep = |v: &Value| v["approval"]["asleep"] == true;
        let card = r.until(&task, "the sleep", asleep).await["approval"].clone();
        assert_eq!(card["action"], "edit_file");
        assert_eq!(card.get("parked"), None);
        r.quiet().await;
        assert_eq!(r.sandbox.lock().unwrap().prompts, 1);

        r.restart().await;
        assert_eq!(
            r.view(OWNER, &task).await.1["approval"],
            card,
            "the same question"
        );
        r.sandbox.lock().unwrap().answered = None;
        let path = r.code(&format!("/{task}/approve"));
        let yes = json!({"decision": "approve", "approvalId": card["id"]});
        let (status, ok) = r.call(OWNER, "POST", &path, Some(yes.clone())).await;
        assert_eq!((status, ok), (200, json!({"ok": true})));
        let end = r.ended(&task).await;
        assert_eq!(end["status"], "completed", "{end}");
        assert_eq!(r.sandbox.lock().unwrap().prompts, 2, "one new turn");
        assert_eq!(
            r.sandbox.lock().unwrap().answered,
            Some(json!({"outcome": {"outcome": "selected", "optionId": "allow_once"}})),
            "the very same change is not asked again"
        );
        let (status, _) = r.call(OWNER, "POST", &path, Some(yes)).await;
        assert_eq!(status, 409, "answered once");
        r.quiet().await;
    })
    .await;
}

// ── 5. track R11: the engine facts are the front's (NOEVIA_RUST_ENGINE_FACTS retired) ────────

impl Rig {
    /// Starts a direct task and waits until its turn has run (a card waits, or it ended); then
    /// cancels what still waits.
    async fn run_once(&self) -> (u16, Value) {
        let (status, started) = self
            .start(json!({"repository": "qa-repo", "prompt": RUN}))
            .await;
        let Some(task) = started["taskId"].as_str().map(str::to_string) else {
            return (status, started);
        };
        let ended = |v: &Value| {
            matches!(
                v["status"].as_str(),
                Some("completed" | "failed" | "cancelled" | "interrupted")
            )
        };
        let seen = self
            .until(&task, "a card or the end", |v| {
                v["approval"].is_object() || ended(v)
            })
            .await;
        assert_ne!(seen["status"], json!("failed"), "{seen}");
        if !ended(&seen) {
            let (s, ok) = self
                .call(OWNER, "POST", &self.code(&format!("/{task}/cancel")), None)
                .await;
            assert_eq!(s, 200, "{ok}");
            self.ended(&task).await;
        }
        (status, started)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_front_s_engine_facts_ask_core_only_for_the_tune_state_whatever_the_old_switch_says() {
    within(async {
        // Whatever the retired switch says (unset, `core`, `rust`), the front reads the registry
        // itself and refuses the machine's Code role before asking core anything.
        for mode in [None, Some("core"), Some("rust")] {
            let r = rig(Opts {
                code_machine: true,
                facts: mode,
                ..Opts::default()
            })
            .await;
            let (status, refused) = r.run_once().await;
            assert_eq!(status, 409, "{mode:?}: {refused}");
            assert!(
                refused.to_string().contains("inference machine"),
                "{refused}"
            );
            assert_eq!(
                r.engine_asked(),
                0,
                "{mode:?}: no engine facts asked of core"
            );
        }

        // The Code role here (unset, `rust`, the old `shadow`): core is asked once (the tune state)
        // and the task runs.
        // The model the task's admission lease names tells whose facts decided: core's synthetic
        // answer names `qa-model`; the account's roles file names another (or none, when the last
        // loaded model, core's, decides).
        for (mode, roles, want) in [
            (
                Some("rust"),
                Some(r#"{"code":"qa-front-model"}"#),
                "qa-front-model",
            ),
            (None, None, "qa-model"),
            (
                Some("shadow"),
                Some(r#"{"code":"qa-front-model"}"#),
                "qa-front-model",
            ),
        ] {
            let r = rig(Opts {
                facts: mode,
                ..Opts::default()
            })
            .await;
            if let Some(roles) = roles {
                std::fs::write(
                    r.data.join("users").join(OWNER).join("auto-roles.json"),
                    roles,
                )
                .unwrap();
            }
            let (status, started) = r.run_once().await;
            assert_eq!(status, 202, "{mode:?}: {started}");
            assert_eq!(r.sandbox.lock().unwrap().prompts, 1, "{mode:?}");
            assert_eq!(r.engine_asked(), 1, "{mode:?}");
            let leased: Vec<Value> = r
                .core_seen
                .lock()
                .unwrap()
                .iter()
                .filter(|(m, p, _)| m == "PUT" && p.starts_with(LEASE_PATH))
                .map(|(_, _, b)| b["model"].clone())
                .collect();
            assert!(!leased.is_empty(), "{mode:?}: no lease");
            assert!(
                leased.iter().all(|m| m == want),
                "{mode:?} {roles:?}: {leased:?}"
            );
        }
    })
    .await;
}

// ── 6. Cowork from chat (council p1: the R7 leftover) ──────────────────────────────────────

/// A Cowork session's message: routes/chat.cjs's body.
fn cowork(project: &str, repository: Value, message: Value) -> Value {
    json!({"mode": "cowork", "projectId": project, "repository": repository, "message": message, "history": []})
}

impl Rig {
    async fn chat(&self, body: Value) -> (u16, Value) {
        self.call(OWNER, "POST", "/api/chat", Some(body)).await
    }

    fn asked(&self, path: &str) -> Vec<Value> {
        self.core_seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p, _)| m == "POST" && p == path)
            .map(|(_, _, b)| b.clone())
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cowork_start_from_chat_is_the_front_s_task_with_node_s_answers() {
    within(async {
        let r = rig(Opts { ..Opts::default() }).await;
        *r.agent.lock().unwrap() = Agent::Ask;
        let recorded = &fixture(SERVICE)["scenarios"];
        let refusals = &recorded["refusals"]["answers"];
        let with_mode = |answer: &Value| {
            let mut body = answer["body"].clone();
            body["mode"] = json!("cowork");
            (answer["status"].as_u64().unwrap() as u16, body)
        };

        // code-service.cjs's own refusals, as Node recorded them for the Code route, with the Cowork
        // route's `mode` beside them (routes/chat.cjs `{error: publicMessage, mode: 'cowork'}`).
        for (body, node) in [
            (
                cowork(PROJECT, json!("elsewhere"), json!(RUN)),
                &refusals[1],
            ),
            (cowork(PROJECT, json!(7), json!(RUN)), &refusals[2]),
            (
                cowork(PROJECT, json!("qa-repo"), json!(" \u{2028}\u{feff} ")),
                &refusals[3],
            ),
            (
                cowork(PROJECT, json!("qa-repo"), json!("x".repeat(8001))),
                &refusals[4],
            ),
        ] {
            assert_eq!(r.chat(body.clone()).await, with_mode(node), "{body}");
        }
        // No message at all: `String(undefined || '')` is empty.
        let mut silent = cowork(PROJECT, json!("qa-repo"), json!(null));
        silent.as_object_mut().unwrap().remove("message");
        assert_eq!(
            r.chat(silent).await,
            (
                400,
                json!({"error": "Describe the task.", "mode": "cowork"})
            )
        );
        // index.cjs `getProject(String(body.projectId))`: no URI decoding (the Code route decodes).
        for project in ["qa-missing", "qa%2Dproject"] {
            assert_eq!(
                r.chat(cowork(project, json!("qa-repo"), json!(RUN))).await,
                (404, json!({"error": "project not found", "mode": "cowork"})),
                "{project}"
            );
        }
        assert_eq!(
            r.engine_asked(),
            0,
            "every refusal came before the engine facts"
        );

        // The start: only `repository` and `message` reach the service (index.cjs passes
        // `{ repository, prompt: message }`), so the chat body's other fields change nothing: the
        // default capabilities, the first harness, the direct preparation, as Node's recorded start.
        let mut body = cowork(PROJECT, json!("qa-repo"), json!(RUN));
        body["harness"] = json!("codex");
        body["promptPreparation"] = json!("planner");
        body["capabilities"] = json!([]);
        body["domains"] = json!(["qa.example.org"]);
        let (status, answer) = r.chat(body).await;
        assert_eq!(status, 202, "{answer}");
        assert_eq!(keys(&answer), ["mode", "task"]);
        assert_eq!(answer["mode"], json!("cowork"));
        let task = answer["task"]["taskId"].as_str().unwrap().to_string();
        let tenant = r.data.join("users").join(OWNER).display().to_string();
        let pairs = [(tenant.as_str(), "<BASE>/tenant"), (task.as_str(), T1)];
        assert_eq!(
            norm(&answer["task"], &pairs),
            recorded["cancel-while-waiting"]["answers"][0]["body"],
            "the task as Node's recorded start"
        );

        // One task per project, across the Code route and Cowork alike.
        assert_eq!(
            r.chat(cowork(PROJECT, json!("qa-repo"), json!(GREET)))
                .await,
            (
                409,
                json!({"error": "This project already has a task running.", "mode": "cowork"})
            )
        );
        let (status, second) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET}))
            .await;
        assert_eq!(
            (status, second),
            (
                409,
                json!({"error": "This project already has a task running."})
            )
        );

        // It is the front's task: the Code panel reads it, the harness ran it, its card waits.
        let card = r.card(&task, "execute_command").await;
        assert_eq!(r.sandbox.lock().unwrap().prompts, 1);
        assert_eq!(r.engine_asked(), 1, "one engine-facts call per start");
        assert!(card["id"].as_str().is_some_and(|id| !id.is_empty()));
        assert!(
            r.asked("/internal/chat/cowork").is_empty(),
            "core was never asked to start it"
        );
        assert!(r.asked("/internal/chat/turn").is_empty());

        let (status, cancelled) = r
            .call(OWNER, "POST", &r.code(&format!("/{task}/cancel")), None)
            .await;
        assert_eq!(status, 200, "{cancelled}");
        assert_eq!(r.ended(&task).await["status"], json!("cancelled"));
        // The chat gate's lease and the task's own lease were both given back.
        r.quiet().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cowork_start_is_the_front_s_and_never_asks_core_who_owns_code() {
    within(async {
        let body = cowork(PROJECT, json!("qa-repo"), json!(RUN));
        // A core that would say it runs Code tasks itself is not asked (area cw: the flag is the front's).
        let node = rig(Opts::default()).await;
        node.core.lock().unwrap().node_owns = true;
        *node.agent.lock().unwrap() = Agent::Ask;
        let (status, answer) = node.chat(body.clone()).await;
        assert_eq!(status, 202, "{answer}");
        assert_eq!(answer["mode"], json!("cowork"), "{answer}");
        assert!(node.asked("/internal/chat/cowork").is_empty());
        assert!(node.asked("/internal/tasks/facts").is_empty());
        let task = node.only_journal(OWNER).await;
        node.cancel_and_quiet(&task).await;
        // The edge's refusals stay the edge's, whoever owns Code: a member, the harness off.
        let (status, member) = node.call(MEMBER, "POST", "/api/chat", Some(body.clone())).await;
        assert_eq!(status, 403, "{member}");
        let off = rig(Opts {
            harness_off: true,
            ..Opts::default()
        })
        .await;
        assert_eq!(
            off.chat(body.clone()).await,
            (
                409,
                json!({"error": "Cowork needs the coding harness, which is off on this server.", "mode": "cowork"})
            )
        );
        assert!(off.asked("/internal/chat/cowork").is_empty());
    })
    .await;
}

// ── Cowork start: the chat gate's lease and the tenant (noevia#2675 item 1, noevia#2701) ────────

impl Rig {
    /// The leases asked for the chat gate, and every other lease (the tasks' own), as core saw them.
    fn gate_and_task_leases(&self) -> (Vec<String>, Vec<String>) {
        let c = self.core.lock().unwrap();
        let tasks = c
            .leases
            .iter()
            .filter(|l| !c.gates.contains(*l))
            .cloned()
            .collect();
        (c.gates.clone(), tasks)
    }

    /// Whether core has this lease back: given back, or ended by core itself.
    fn back(&self, lease: &str) -> bool {
        let c = self.core.lock().unwrap();
        c.released.iter().chain(c.ended.iter()).any(|l| l == lease)
    }

    /// The one task journal under `user`'s `jobs/` folder, once it is there (within the deadline).
    async fn only_journal(&self, user: &str) -> String {
        let jobs = self.data.join("users").join(user).join("jobs");
        let deadline = Instant::now() + DEADLINE;
        loop {
            let names: Vec<String> = std::fs::read_dir(&jobs)
                .map(|d| {
                    d.filter_map(|e| e.ok())
                        .filter_map(|e| e.file_name().to_str().map(str::to_string))
                        .filter_map(|n| n.strip_suffix(".jsonl").map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if let [one] = names.as_slice() {
                return one.clone();
            }
            assert!(names.len() < 2, "more than one journal: {names:?}");
            assert!(Instant::now() < deadline, "no task journal under {user}");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Cancels `task` (the owner's, in [`PROJECT`]), waits until it has ended and everything is back.
    async fn cancel_and_quiet(&self, task: &str) {
        let (status, cancelled) = self
            .call(OWNER, "POST", &self.code(&format!("/{task}/cancel")), None)
            .await;
        assert_eq!(status, 200, "{cancelled}");
        assert_eq!(self.ended(task).await["status"], json!("cancelled"));
        self.quiet().await;
    }
}

fn cowork_rig() -> Opts {
    Opts { ..Opts::default() }
}

/// noevia#2701 item 2: the chat gate's lease is given back before the client reads the 202, while
/// the task's own lease stays open for its run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cowork_start_gives_the_chat_gate_back_by_its_202_and_its_task_keeps_its_own_lease() {
    within(async {
        let r = rig(cowork_rig()).await;
        *r.agent.lock().unwrap() = Agent::Ask;
        let (status, answer) = r.chat(cowork(PROJECT, json!("qa-repo"), json!(RUN))).await;
        assert_eq!(status, 202, "{answer}");
        let task = answer["task"]["taskId"].as_str().unwrap().to_string();
        let (gates, _) = r.gate_and_task_leases();
        assert_eq!(
            gates.len(),
            1,
            "the start took the chat gate once: {gates:?}"
        );
        assert!(
            r.core.lock().unwrap().released.contains(&gates[0]),
            "the chat gate's lease was given back before the 202 was answered"
        );

        // The run holds the task's own lease, still open while its card waits.
        r.card(&task, "execute_command").await;
        let (gates_now, own) = r.gate_and_task_leases();
        assert_eq!(gates_now, gates, "nothing took the chat gate again");
        assert!(!own.is_empty(), "the task's run took a lease of its own");
        assert!(
            own.iter().all(|l| !r.back(l)),
            "the task's lease is open while it runs: {own:?}"
        );
        r.cancel_and_quiet(&task).await;
    })
    .await;
}

/// noevia#2675 item 1 (the named difference in code_routes.rs): core ends the chat gate's lease
/// while the start is running; the start still runs to its end and is answered with its task,
/// which runs under its own lease and is the Code panel's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cowork_start_whose_chat_gate_is_lost_midway_still_answers_with_its_task() {
    within(async {
        let r = rig(cowork_rig()).await;
        *r.agent.lock().unwrap() = Agent::Ask;
        {
            let mut c = r.core.lock().unwrap();
            // Renewed every second (a wide margin against a loaded host before the start: at 900 ms a
            // stall of 600 ms lost the lease before core could end it); ended from the start's
            // engine-facts call on, which takes 2.5 s (two renewals meet the ended lease).
            c.gate_ttl_ms = Some(3000);
            c.end_gates_at_engine = true;
            c.engine_delay = Duration::from_millis(2500);
        }
        let (status, answer) = r.chat(cowork(PROJECT, json!("qa-repo"), json!(RUN))).await;
        assert_eq!(status, 202, "{answer}");
        assert_eq!(keys(&answer), ["mode", "task"]);
        let task = answer["task"]["taskId"].as_str().unwrap().to_string();
        let (gates, _) = r.gate_and_task_leases();
        assert_eq!(gates.len(), 1, "{gates:?}");
        assert!(
            r.core.lock().unwrap().ended.contains(&gates[0]),
            "core ended the chat gate's lease during the start"
        );
        assert_eq!(r.engine_asked(), 1);

        // The task is the front's and runs: on the Code panel, at its card, under its own lease.
        r.card(&task, "execute_command").await;
        let (status, view) = r.view(OWNER, &task).await;
        assert_eq!(status, 200, "{view}");
        let (_, own) = r.gate_and_task_leases();
        assert!(!own.is_empty() && own.iter().all(|l| !r.back(l)), "{own:?}");
        assert!(r.asked("/internal/chat/cowork").is_empty());
        r.cancel_and_quiet(&task).await;
    })
    .await;
}

/// noevia#2675 item 1: a client that leaves while the start is running does not stop it; the task
/// is made, runs, is on the Code panel, and every lease (the gate's included) comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_that_leaves_mid_cowork_start_leaves_its_task_on_the_code_panel() {
    within(async {
        let r = rig(cowork_rig()).await;
        *r.agent.lock().unwrap() = Agent::Ask;
        r.core.lock().unwrap().engine_delay = Duration::from_millis(1500);
        let body = cowork(PROJECT, json!("qa-repo"), json!(RUN)).to_string();
        let mut s = TcpStream::connect(r.addr).await.unwrap();
        let req = format!(
            "POST /api/chat HTTP/1.1\r\nHost: {a}\r\nConnection: close\r\nCookie: {c}\r\nOrigin: http://{a}\r\nX-CSRF-Token: qa-csrf\r\nContent-Type: application/json\r\nContent-Length: {n}\r\n\r\n{body}",
            a = r.addr,
            c = cookie(OWNER),
            n = body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        // The start is under way (its engine-facts call came in, not yet answered); the client
        // hangs up.
        let deadline = Instant::now() + DEADLINE;
        while r.core.lock().unwrap().engine_began == 0 {
            assert!(Instant::now() < deadline, "the start never asked for the engine");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(s);

        let task = r.only_journal(OWNER).await;
        r.card(&task, "execute_command").await;
        assert_eq!(r.sandbox.lock().unwrap().prompts, 1, "the harness ran it once");
        assert!(r.asked("/internal/chat/cowork").is_empty());
        let (gates, _) = r.gate_and_task_leases();
        assert_eq!(gates.len(), 1, "{gates:?}");
        r.cancel_and_quiet(&task).await;
    })
    .await;
}

/// The projects the app keeps for itself, and one whose id names the Diary.
const NOT_FOR_CODE: [&str; 4] = [
    "cowork-diary-extras",
    "cowork-chat-context-qa",
    "specialist-qa",
    "diary-qa",
];

/// Code knows none of them, whoever asks and by whichever way: 404, and nothing is read, asked or begun.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn code_answers_for_an_internal_project_as_for_none() {
    within(async {
        let r = rig(cowork_rig()).await;
        let file = r.data.join("users").join(OWNER).join("projects.json");
        let mut doc: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        for id in NOT_FOR_CODE {
            let mut p = doc["projects"][0].clone();
            p["id"] = json!(id);
            p["sharedContext"] = json!({"code": true});
            doc["projects"].as_array_mut().unwrap().push(p);
        }
        std::fs::write(&file, doc.to_string()).unwrap();
        let stored = std::fs::read(&file).unwrap();

        let start = json!({"repository": "qa-repo", "prompt": RUN});
        let no = json!({"decision": "deny", "approvalId": "qa"});
        let task = "0000000f-0000-4000-8000-00000000ffff";
        for id in NOT_FOR_CODE {
            for spelled in [id.to_owned(), id.replace('-', "%2D")] {
                let code = format!("/api/projects/{spelled}/code");
                for (method, path, body) in [
                    ("POST", code.clone(), Some(start.clone())),
                    ("POST", format!("{code}/{task}/approve"), Some(no.clone())),
                    ("POST", format!("{code}/{task}/cancel"), None),
                    ("GET", code.clone(), None),
                    ("GET", format!("{code}/{task}"), None),
                    ("GET", format!("{code}/{task}/changes"), None),
                ] {
                    let (status, v) = r.call(OWNER, method, &path, body).await;
                    assert_eq!(status, 404, "{method} {path}: {v}");
                    // A coworker's project is refused before Code is reached, in other words.
                    let words = if id.starts_with("specialist-") {
                        "no such project"
                    } else {
                        "project not found"
                    };
                    assert_eq!(v, json!({"error": words}), "{method} {path}");
                }
            }
            assert_eq!(
                r.chat(cowork(id, json!("qa-repo"), json!(RUN))).await,
                (404, json!({"error": "project not found", "mode": "cowork"})),
                "{id}"
            );
        }
        assert_eq!(r.engine_asked(), 0, "the engine was asked nothing");
        assert_eq!(r.sandbox.lock().unwrap().prompts, 0);
        let home = r.data.join("users").join(OWNER);
        assert!(!home.join("jobs").exists(), "a journal was made");
        assert_eq!(std::fs::read(&file).unwrap(), stored);
        // His own project works as before.
        let (status, v) = r.call(OWNER, "GET", &r.code(""), None).await;
        assert_eq!(status, 200, "{v}");
    })
    .await;
}

/// A project only the other account has.
const THEIRS: &str = "qa-other-only";

/// noevia#2701 item 1: a project id that exists only under another account is not found: 404,
/// no journal under either account, nothing asked of the engine or the harness.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cowork_start_for_another_account_s_project_is_not_found() {
    within(async {
        let r = rig(cowork_rig()).await;
        let file = r.data.join("users").join(OTHER).join("projects.json");
        let mut doc: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let mut theirs = doc["projects"][0].clone();
        theirs["id"] = json!(THEIRS);
        doc["projects"].as_array_mut().unwrap().push(theirs);
        std::fs::write(&file, doc.to_string()).unwrap();

        assert_eq!(
            r.chat(cowork(THEIRS, json!("qa-repo"), json!(RUN))).await,
            (404, json!({"error": "project not found", "mode": "cowork"}))
        );
        assert_eq!(r.engine_asked(), 0, "the engine was asked nothing");
        assert_eq!(r.sandbox.lock().unwrap().prompts, 0);
        for user in [OWNER, OTHER] {
            assert!(
                !r.data.join("users").join(user).join("jobs").exists(),
                "{user}: no journal"
            );
        }
        assert!(r.asked("/internal/chat/cowork").is_empty());
        r.quiet().await;
    })
    .await;
}

// ── 6. the Code engine relay (NOEVIA_RUST_CODE_RELAY=1): a direct task on an inference machine ──

const ON_A_MACHINE_409: &str = "inference machine";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_direct_task_on_a_machine_runs_through_the_relay_and_its_token_dies_with_the_run() {
    within(async {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let m = machine(Arc::clone(&seen)).await;
        let held = free_port();
        let port = held.port;
        let r = rig(Opts {
            code_machine: true,
            machine: Some(m),
            relay: true,
            relay_port: Some(port),
            ..Opts::default()
        })
        .await;
        *r.agent.lock().unwrap() = Agent::Relay;
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": RUN}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let end = r.ended(&task).await;
        assert_eq!(end["status"], json!("completed"), "{end}");
        assert_eq!(
            r.engine_asked(),
            0,
            "on a machine core is not asked for the engine"
        );

        // The harness was given the relay, never the machine.
        let (base, key) = r.sandbox.lock().unwrap().engine.clone().unwrap();
        assert_eq!(base, format!("http://localhost:{port}/v1"));
        assert!(key.starts_with("ncr_") && key.len() > 20, "a relay token");
        let relayed = r.sandbox.lock().unwrap().relayed.clone();
        assert_eq!(relayed[0].0, 200, "{relayed:?}");
        let models: Value = serde_json::from_str(&relayed[0].1).unwrap();
        assert_eq!(
            models["data"][0]["id"],
            json!("qa-code"),
            "the task's one model"
        );
        assert_eq!(relayed[1].0, 200, "{relayed:?}");
        assert!(relayed[1].1.contains("QA relayed answer"), "{relayed:?}");

        // The machine saw the completion with the model forced and no credential.
        let got = seen.lock().unwrap().clone();
        let chat = got
            .iter()
            .find(|w| w.starts_with("POST /v1/chat/completions "))
            .expect("the completion reached the machine");
        assert!(chat.contains(r#""model":"qa-code""#), "{chat}");
        assert!(
            !chat.contains("qa-agent-picked"),
            "the agent's own model never reaches the machine"
        );
        assert!(
            !chat.to_ascii_lowercase().contains("authorization"),
            "{chat}"
        );
        assert!(!chat.contains(&key), "the relay token never leaves web");

        // The run is over: its token is refused, and nothing on file holds it.
        let after = reqwest::Client::new()
            .get(format!("{base}/models"))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap();
        assert_eq!(after.status().as_u16(), 401);
        let journal = serde_json::to_string(&r.journal(&task)).unwrap();
        assert!(!journal.contains(&key), "no token in the job journal");
        // Without a token: 401 too.
        let bare = reqwest::Client::new()
            .get(format!("{base}/models"))
            .send()
            .await
            .unwrap();
        assert_eq!(bare.status().as_u16(), 401);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relay_refusal_fails_the_task_before_the_agent_runs() {
    within(async {
        // (a) the task names another model; (b) the machine does not answer; (c) no relay port.
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let up = machine(Arc::clone(&seen)).await;
        let (gone, relay_a, relay_b) = (free_port(), free_port(), free_port());
        let down: SocketAddr = format!("127.0.0.1:{}", gone.port).parse().unwrap();
        let cases: [(Option<SocketAddr>, Option<u16>, Value, &str); 3] = [
            (
                Some(up),
                Some(relay_a.port),
                json!({"repository": "qa-repo", "prompt": RUN, "model": "qa-other"}),
                "This task names qa-other, but the Code role runs qa-code on QA machine. One task runs on one model.",
            ),
            (
                Some(down),
                Some(relay_b.port),
                json!({"repository": "qa-repo", "prompt": RUN}),
                "QA machine",
            ),
            (
                Some(up),
                None,
                json!({"repository": "qa-repo", "prompt": RUN}),
                "The Code role runs on QA machine, but the sandbox has no route to it: web needs CODE_ENGINE_RELAY_PORT (see the code-sandbox override). The task was not started.",
            ),
        ];
        for (machine_at, port, body, words) in cases {
            let r = rig(Opts {
                code_machine: true,
                machine: machine_at,
                relay: true,
                relay_port: port,
                ..Opts::default()
            })
            .await;
            *r.agent.lock().unwrap() = Agent::Relay;
            let (status, started) = r.start(body).await;
            assert_eq!(status, 202, "Node's run throws after the start answered: {started}");
            let task = started["taskId"].as_str().unwrap().to_string();
            let end = r.ended(&task).await;
            assert_eq!(end["status"], json!("failed"), "{end}");
            let error = r.last(&task, "job.failed")["error"].as_str().unwrap().to_string();
            assert!(error.contains(words), "{error}");
            assert_eq!(r.sandbox.lock().unwrap().prompts, 0, "the agent never ran");
        }
        assert!(
            !seen
                .lock()
                .unwrap()
                .iter()
                .any(|w| w.starts_with("POST ")),
            "nothing was forwarded"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switch_off_a_machine_task_is_today_s_409_and_the_port_stays_unbound() {
    within(async {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let m = machine(Arc::clone(&seen)).await;
        let held = free_port();
        let port = held.port;
        let r = rig(Opts {
            code_machine: true,
            machine: Some(m),
            relay: false,
            relay_port: Some(port),
            ..Opts::default()
        })
        .await;
        let (status, refused) = r.run_once().await;
        assert_eq!(status, 409, "{refused}");
        assert!(refused.to_string().contains(ON_A_MACHINE_409), "{refused}");
        assert!(
            TcpStream::connect(("127.0.0.1", port)).await.is_err(),
            "switch off: the front binds nothing"
        );
        assert!(
            seen.lock().unwrap().is_empty(),
            "the machine is never asked"
        );
    })
    .await;
}

// ── 7. the Planner and its review on an inference machine (noevia#3224) ───────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_planner_and_the_review_run_on_the_machine_with_the_relay_on() {
    within(async {
        // The Planner: the plan is made by the machine's model, with no credential and no call to core's
        // role engine endpoint.
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let m = machine_with(Arc::clone(&seen), Some(Arc::clone(&roles))).await;
        let held = free_port();
        let r = rig(Opts {
            pipeline: true,
            code_machine: true,
            machine: Some(m),
            relay: true,
            relay_port: Some(held.port),
            ..Opts::default()
        })
        .await;
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let card = r.card(&task, "approve_plan").await;
        assert!(card["id"].is_string(), "{card}");
        assert_eq!(*roles.lock().unwrap(), vec!["planner"], "the machine made the plan");
        assert!(r.roles.lock().unwrap().is_empty(), "the local role endpoint was never called");
        let got = seen.lock().unwrap().clone();
        let chat = got
            .iter()
            .find(|w| w.starts_with("POST /v1/chat/completions "))
            .expect("the role call reached the machine");
        assert!(!chat.to_ascii_lowercase().contains("authorization"), "no key goes to a machine");
        assert!(got.iter().any(|w| w.starts_with("GET /v1/models ")), "the machine's served model was checked first");

        // The review of a direct task on the machine.
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let m = machine_with(Arc::clone(&seen), Some(Arc::clone(&roles))).await;
        let held = free_port();
        let r = rig(Opts {
            review: true,
            code_machine: true,
            machine: Some(m),
            relay: true,
            relay_port: Some(held.port),
            ..Opts::default()
        })
        .await;
        let (status, started) = r.start(json!({"repository": "qa-repo", "prompt": GREET})).await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let card = r.card(&task, "review_change").await;
        assert_eq!(card["review"]["verdict"], "approve", "{card}");
        assert_eq!(*roles.lock().unwrap(), vec!["reviewer"]);
    })
    .await;
}

/// An approved plan goes on: its agent runs on the machine through the start's relay lease (the sandbox
/// run found the pipeline host refusing the per-turn `machine` as "moved back to this machine").
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_approved_plan_runs_its_agent_on_the_machine_through_the_relay() {
    within(async {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let m = machine_with(Arc::clone(&seen), Some(Arc::clone(&roles))).await;
        let held = free_port();
        let port = held.port;
        let r = rig(Opts {
            pipeline: true,
            code_machine: true,
            machine: Some(m),
            relay: true,
            relay_port: Some(port),
            ..Opts::default()
        })
        .await;
        *r.agent.lock().unwrap() = Agent::Relay;
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let card = r.card(&task, "approve_plan").await;
        assert_eq!(
            r.relay_active(),
            0,
            "noevia#3258: no relay lease may stay open while the human decides on the plan card"
        );
        let card_id = card["id"].as_str().unwrap().to_string();
        let (status, ok) = r
            .call(
                OWNER,
                "POST",
                &r.code(&format!("/{task}/approve")),
                Some(json!({"decision": "approve", "approvalId": card_id})),
            )
            .await;
        assert_eq!(status, 200, "{ok}");

        // The agent ran (it committed), the Planner reviews the change on the machine, the auditor writes up.
        let card = r.card(&task, "review_change").await;
        assert!(card["id"].is_string(), "{card}");
        assert_eq!(r.sandbox.lock().unwrap().prompts, 1, "the agent ran once");
        assert_eq!(
            *roles.lock().unwrap(),
            vec!["planner", "reviewer", "auditor"],
            "all three role calls went to the machine"
        );
        let (base, key) = r.sandbox.lock().unwrap().engine.clone().unwrap();
        assert_eq!(base, format!("http://localhost:{port}/v1"), "the agent's engine is the relay");
        assert!(key.starts_with("ncr_"), "a relay token, never a machine credential");
        let relayed = r.sandbox.lock().unwrap().relayed.clone();
        assert_eq!(relayed[0].0, 200, "{relayed:?}");
        let got = seen.lock().unwrap().clone();
        assert!(
            got.iter().all(|w| !w.to_ascii_lowercase().contains("authorization")),
            "no key goes to the machine"
        );
        // #3258: while the human decides on `review_change`, the agent's relay lease is already closed.
        assert_eq!(
            r.relay_active(),
            0,
            "relay lease must be closed while waiting on review_change"
        );
        let after = reqwest::Client::new()
            .get(format!("{base}/models"))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap();
        assert_eq!(after.status().as_u16(), 401, "old ncr_ token must be refused");
    })
    .await;
}

/// noevia#3258: while a Planner task waits on its `approve_plan` card (and after plan-card deny or
/// cancel), no relay lease is open at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn planner_plan_card_keeps_no_relay_lease_open_on_deny_or_cancel() {
    within(async {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let m = machine_with(Arc::clone(&seen), Some(Arc::clone(&roles))).await;
        let port = free_port();
        let r = rig(Opts {
            pipeline: true,
            code_machine: true,
            machine: Some(m),
            relay: true,
            relay_port: Some(port.port),
            ..Opts::default()
        })
        .await;

        // 1. Deny on approve_plan: relay never opens.
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let card = r.card(&task, "approve_plan").await;
        assert_eq!(r.relay_active(), 0, "no relay lease while waiting on plan card");
        let (status, ok) = r
            .call(
                OWNER,
                "POST",
                &r.code(&format!("/{task}/approve")),
                Some(json!({"decision": "deny", "approvalId": card["id"]})),
            )
            .await;
        assert_eq!(status, 200, "{ok}");
        assert_eq!(r.ended(&task).await["status"], json!("failed"));
        assert_eq!(r.relay_active(), 0);
        assert_eq!(r.sandbox.lock().unwrap().prompts, 0);

        // 2. Cancel on approve_plan: relay never opens.
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let _card = r.card(&task, "approve_plan").await;
        assert_eq!(r.relay_active(), 0, "no relay lease while waiting on plan card");
        r.cancel_and_quiet(&task).await;
        assert_eq!(r.relay_active(), 0);
        assert_eq!(r.sandbox.lock().unwrap().prompts, 0);
    })
    .await;
}

/// noevia#3258: revoke proofs for cancel, deny, and crash — once a live `ncr_` relay token is
/// issued to a Planner-approved executor turn (verified 200 while running), cancelling the task,
/// denying a tool card, or crashing the agent each revokes the lease so the old `ncr_` token is
/// refused with 401.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn code_relay_revokes_ncr_token_on_cancel_deny_and_crash() {
    within(async {
        let client = reqwest::Client::new();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let m = machine_with(Arc::clone(&seen), Some(Arc::clone(&roles))).await;
        let port = free_port();
        let r = rig(Opts {
            pipeline: true,
            code_machine: true,
            machine: Some(m),
            relay: true,
            relay_port: Some(port.port),
            ..Opts::default()
        })
        .await;

        // 1. Cancel mid-turn while holding a live ncr_ token.
        {
            *r.agent.lock().unwrap() = Agent::RelayAsk;
            let (status, started) = r
                .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
                .await;
            assert_eq!(status, 202, "{started}");
            let task = started["taskId"].as_str().unwrap().to_string();
            let plan = r.card(&task, "approve_plan").await;
            assert_eq!(r.relay_active(), 0, "no lease during plan decision");
            let (status, _) = r
                .call(
                    OWNER,
                    "POST",
                    &r.code(&format!("/{task}/approve")),
                    Some(json!({"decision": "approve", "approvalId": plan["id"]})),
                )
                .await;
            assert_eq!(status, 200);
            let _perm = r.card(&task, "execute_command").await;
            let (base, key) = r.sandbox.lock().unwrap().engine.clone().unwrap();
            assert!(key.starts_with("ncr_"));
            assert_eq!(r.relay_active(), 1, "lease is live while agent runs");
            let live = client
                .get(format!("{base}/models"))
                .bearer_auth(&key)
                .send()
                .await
                .unwrap();
            assert_eq!(live.status().as_u16(), 200, "token works while turn is active");

            r.cancel_and_quiet(&task).await;
            assert_eq!(r.relay_active(), 0, "lease revoked on cancel");
            let dead = client
                .get(format!("{base}/models"))
                .bearer_auth(&key)
                .send()
                .await
                .unwrap();
            assert_eq!(dead.status().as_u16(), 401, "old ncr_ token refused after cancel");
        }

        // 2. Deny on a waiting tool approval card while holding a live ncr_ token.
        {
            {
                let mut sb = r.sandbox.lock().unwrap();
                sb.engine = None;
                sb.relayed.clear();
            }
            *r.agent.lock().unwrap() = Agent::RelayAsk;
            let (status, started) = r
                .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
                .await;
            assert_eq!(status, 202, "{started}");
            let task = started["taskId"].as_str().unwrap().to_string();
            let plan = r.card(&task, "approve_plan").await;
            assert_eq!(r.relay_active(), 0, "no lease during plan decision");
            let (status, _) = r
                .call(
                    OWNER,
                    "POST",
                    &r.code(&format!("/{task}/approve")),
                    Some(json!({"decision": "approve", "approvalId": plan["id"]})),
                )
                .await;
            assert_eq!(status, 200);
            let perm = r.card(&task, "execute_command").await;
            let (base, key) = r.sandbox.lock().unwrap().engine.clone().unwrap();
            assert!(key.starts_with("ncr_"));
            assert_eq!(r.relay_active(), 1);
            let live = client
                .get(format!("{base}/models"))
                .bearer_auth(&key)
                .send()
                .await
                .unwrap();
            assert_eq!(live.status().as_u16(), 200);

            let (status, ok) = r
                .call(
                    OWNER,
                    "POST",
                    &r.code(&format!("/{task}/approve")),
                    Some(json!({"decision": "deny", "approvalId": perm["id"]})),
                )
                .await;
            assert_eq!(status, 200, "{ok}");
            let _end = r.ended(&task).await;
            assert_eq!(r.relay_active(), 0, "lease revoked after deny");
            let dead = client
                .get(format!("{base}/models"))
                .bearer_auth(&key)
                .send()
                .await
                .unwrap();
            assert_eq!(dead.status().as_u16(), 401, "old ncr_ token refused after deny");
        }

        // 3. Crash (sandbox drops connection abruptly mid-turn) while holding a live ncr_ token.
        {
            {
                let mut sb = r.sandbox.lock().unwrap();
                sb.engine = None;
                sb.relayed.clear();
            }
            *r.agent.lock().unwrap() = Agent::RelayCrash;
            let (status, started) = r
                .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
                .await;
            assert_eq!(status, 202, "{started}");
            let task = started["taskId"].as_str().unwrap().to_string();
            let plan = r.card(&task, "approve_plan").await;
            assert_eq!(r.relay_active(), 0, "no lease during plan decision");
            let (status, _) = r
                .call(
                    OWNER,
                    "POST",
                    &r.code(&format!("/{task}/approve")),
                    Some(json!({"decision": "approve", "approvalId": plan["id"]})),
                )
                .await;
            assert_eq!(status, 200);
            let end = r.ended(&task).await;
            assert_eq!(end["status"], json!("failed"), "{end}");
            let (base, key) = r.sandbox.lock().unwrap().engine.clone().unwrap();
            assert!(key.starts_with("ncr_"));
            let relayed = r.sandbox.lock().unwrap().relayed.clone();
            assert_eq!(relayed[0].0, 200, "token was live before crash: {relayed:?}");
            assert_eq!(r.relay_active(), 0, "lease revoked on crash");
            let dead = client
                .get(format!("{base}/models"))
                .bearer_auth(&key)
                .send()
                .await
                .unwrap();
            assert_eq!(dead.status().as_u16(), 401, "old ncr_ token refused after crash");
        }
    })
    .await;
}

/// noevia#3258: revoke proof for approval timeout — when a waiting tool approval card expires
/// without a human answer, the turn ends and the old `ncr_` relay token is refused with 401.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn code_relay_revokes_ncr_token_on_timeout() {
    within(async {
        use code_harness::executor::Engine;
        use code_harness::service::{default_harnesses, Options, Project, Repo, Resolved, Service};

        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let repo = base.join("qa-repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git(&repo, &["init", "-q", "--template=", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "The QA project.").unwrap();
        std::fs::write(repo.join("src/qa.js"), "console.log('QA');\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "QA first"]);

        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let m = machine(Arc::clone(&seen)).await;
        let relay_port = free_port();
        let target_base = format!("http://127.0.0.1:{}", m.port());
        let target: noevia_server::code_relay::TargetReader = Arc::new(move |_| {
            Some((
                code_engine_relay::Target {
                    machine_id: "qa-m".into(),
                    machine_name: "QA machine".into(),
                    base_url: target_base.clone(),
                    model: "qa-code".into(),
                },
                "code".into(),
            ))
        });
        let env = HashMap::from([
            ("CODE_ENGINE_RELAY_PORT", relay_port.port.to_string()),
            ("CODE_ENGINE_RELAY_BIND", "127.0.0.1".into()),
            ("CODE_ENGINE_RELAY_HOST", "localhost".into()),
        ]);
        let relay = noevia_server::code_relay::serve_with(
            Arc::new(noevia_server::code_relay::FrontMachines::new().unwrap()),
            target,
            &|k| env.get(k).cloned(),
            || vec!["127.0.0.1".into()],
        )
        .await;

        let agent = Arc::new(Mutex::new(Agent::RelayAsk));
        let sandbox_state = Arc::new(Mutex::new(Sandbox::default()));
        let sandbox_addr = sandbox(Arc::clone(&agent), Arc::clone(&sandbox_state)).await;

        let service = Arc::new(Service::new(Options {
            turn_times: None,
            repos: vec![Repo {
                id: "qa-repo".into(),
                path: repo.display().to_string(),
            }],
            harnesses: default_harnesses(None, Some("0.0.0-qa")),
            sandboxed: true,
            transport: Some(code_acp::Transport::Socket(sandbox_addr.to_string())),
            tree_root: None,
            harness_user: None,
            egress: None,
            engine: Arc::new(Engine::default),
            inference: None,
            guard: Arc::new(|| false),
            log: Arc::new(|_| {}),
            now: Arc::new(server_projects::task_store::date_now),
            timeout: Duration::from_millis(250),
            base_path: std::env::var("PATH").ok(),
            base_lang: None,
            new_id: Arc::new(server_projects::source_jobs::new_id),
            epoch: server_projects::source_jobs::new_id(),
            pipeline: None,
        }));

        let tenant_dir = base.join("tenant");
        std::fs::create_dir_all(&tenant_dir).unwrap();
        let tenant_str = tenant_dir.display().to_string();
        let opener = noevia_server::code_relay::turn_opener(
            Arc::clone(&relay),
            tokio::runtime::Handle::current(),
            OWNER.into(),
        );
        let svc = Arc::clone(&service);
        let td = tenant_str.clone();
        let started = tokio::task::spawn_blocking(move || {
            let record = js_json::JValue::obj([("id", js_json::JValue::Str(PROJECT.into()))]);
            let project = Project {
                id: PROJECT,
                record: &record,
            };
            let body =
                js_json::wtf16::parse(r#"{"repository":"qa-repo","prompt":"QA timeout"}"#).unwrap();
            let resolve = || {
                Ok(Resolved {
                    turn_opener: Some(Arc::clone(&opener)),
                    ..Resolved::default()
                })
            };
            svc.start(&td, Some(OWNER), &project, &resolve, &body)
                .unwrap()
        })
        .await
        .unwrap();
        let task_id = started.get("taskId").as_str().unwrap().to_string();

        // Wait until the approval timeout fires and the task's journal records a terminal event.
        let journal_path = tenant_dir.join("jobs").join(format!("{task_id}.jsonl"));
        let deadline = Instant::now() + Duration::from_secs(15);
        let events = loop {
            let events: Vec<Value> = std::fs::read_to_string(&journal_path)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .collect();
            let done = events.iter().any(|e| {
                matches!(
                    e["type"].as_str(),
                    Some("job.completed" | "job.failed" | "job.cancelled" | "job.interrupted")
                )
            });
            if done {
                break events;
            }
            assert!(
                Instant::now() < deadline,
                "timeout task did not finish: {events:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert!(
            events.iter().any(|e| {
                e["type"].as_str() == Some("approval.decided")
                    && e["data"]["decision"].as_str() == Some("timeout")
            }),
            "expected approval.decided timeout in journal: {events:?}"
        );

        // The agent got a live ncr_ token (200 while waiting), then the 250 ms timeout ended the
        // turn and revoked it (401 afterward).
        let (relay_base, key) = sandbox_state.lock().unwrap().engine.clone().unwrap();
        assert!(key.starts_with("ncr_"));
        let relayed = sandbox_state.lock().unwrap().relayed.clone();
        assert_eq!(
            relayed[0].0, 200,
            "token was live before timeout: {relayed:?}"
        );
        assert_eq!(relay.relay.active(), 0, "lease revoked after timeout");
        let after = reqwest::Client::new()
            .get(format!("{relay_base}/models"))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap();
        assert_eq!(
            after.status().as_u16(),
            401,
            "old ncr_ token refused after timeout"
        );
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_the_relay_off_the_planner_on_a_machine_is_refused_as_before() {
    within(async {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let m = machine_with(Arc::clone(&seen), Some(Arc::clone(&roles))).await;
        let r = rig(Opts {
            pipeline: true,
            code_machine: true,
            machine: Some(m),
            ..Opts::default()
        })
        .await;
        let (status, body) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 409, "{body}");
        assert!(body.to_string().contains(ON_A_MACHINE_409), "{body}");
        assert!(roles.lock().unwrap().is_empty());
    })
    .await;
}

/// noevia#3225: Code relay log events (`relay.opened`, `relay.closed`) carry the job's real
/// `taskId` rather than `projectId`, for both direct and Planner tasks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn code_relay_logs_carry_real_task_id_not_project_id() {
    within(async {
        // 1. Direct machine task.
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let m = machine(Arc::clone(&seen)).await;
        let r = rig(Opts {
            code_machine: true,
            machine: Some(m),
            relay: true,
            relay_port: Some(free_port().port),
            ..Opts::default()
        })
        .await;
        *r.agent.lock().unwrap() = Agent::Relay;
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": RUN}))
            .await;
        assert_eq!(status, 202, "{started}");
        let direct_task = started["taskId"].as_str().unwrap().to_string();
        assert_ne!(direct_task, PROJECT);
        let end = r.ended(&direct_task).await;
        assert_eq!(end["status"], json!("completed"), "{end}");
        let logs = r.relay_logs.lock().unwrap().clone();
        assert!(
            logs.iter().any(|e| e["event"] == "relay.opened" && e["taskId"] == direct_task),
            "direct relay.opened must log real taskId {direct_task}: {logs:?}"
        );
        assert!(
            logs.iter().any(|e| e["event"] == "relay.closed" && e["taskId"] == direct_task),
            "direct relay.closed must log real taskId {direct_task}: {logs:?}"
        );
        assert!(
            logs.iter().all(|e| e["taskId"] != PROJECT),
            "relay logs must never carry projectId as taskId: {logs:?}"
        );

        // 2. Planner machine task.
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let m = machine_with(Arc::clone(&seen), Some(Arc::clone(&roles))).await;
        let r = rig(Opts {
            pipeline: true,
            code_machine: true,
            machine: Some(m),
            relay: true,
            relay_port: Some(free_port().port),
            ..Opts::default()
        })
        .await;
        *r.agent.lock().unwrap() = Agent::Relay;
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 202, "{started}");
        let planner_task = started["taskId"].as_str().unwrap().to_string();
        assert_ne!(planner_task, PROJECT);
        let plan = r.card(&planner_task, "approve_plan").await;
        let (status, ok) = r
            .call(
                OWNER,
                "POST",
                &r.code(&format!("/{planner_task}/approve")),
                Some(json!({"decision": "approve", "approvalId": plan["id"]})),
            )
            .await;
        assert_eq!(status, 200, "{ok}");
        let _review = r.card(&planner_task, "review_change").await;
        let logs = r.relay_logs.lock().unwrap().clone();
        assert!(
            logs.iter().any(|e| e["event"] == "relay.opened" && e["taskId"] == planner_task),
            "planner relay.opened must log real taskId {planner_task}: {logs:?}"
        );
        assert!(
            logs.iter().any(|e| e["event"] == "relay.closed" && e["taskId"] == planner_task),
            "planner relay.closed must log real taskId {planner_task}: {logs:?}"
        );
        assert!(
            logs.iter().all(|e| e["taskId"] != PROJECT),
            "planner relay logs must never carry projectId as taskId: {logs:?}"
        );
    })
    .await;
}

/// noevia#3257: if the Code role moves to another machine after the Planner pinned its machine and
/// showed `approve_plan`, approving the plan refuses to open a relay lease for the mismatched
/// machine and never runs the sandbox agent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn planner_role_drift_to_another_machine_is_refused_without_running_agent() {
    within(async {
        let seen_a: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles_a: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let machine_a = machine_with(Arc::clone(&seen_a), Some(Arc::clone(&roles_a))).await;
        let seen_b: Arc<Mutex<Vec<String>>> = Arc::default();
        let machine_b = machine(Arc::clone(&seen_b)).await;
        let r = rig(Opts {
            pipeline: true,
            code_machine: true,
            machine: Some(machine_a),
            relay: true,
            relay_port: Some(free_port().port),
            ..Opts::default()
        })
        .await;
        *r.agent.lock().unwrap() = Agent::Relay;
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let plan = r.card(&task, "approve_plan").await;
        assert_eq!(r.relay_active(), 0);

        // Move the Code role in the registry to a different machine while the human decides.
        Connection::open(server_store::db_path(&r.data))
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO settings(key,value) VALUES('inference:machines',?1)",
                [format!(
                    r#"{{"version":1,"machines":[{{"id":"qa-m-b","name":"QA machine B","address":"http://127.0.0.1"}}],"assignments":{{"chatCode":{{"machine":"qa-m-b","port":{},"model":"qa-code"}}}}}}"#,
                    machine_b.port()
                )],
            )
            .unwrap();

        let (status, ok) = r
            .call(
                OWNER,
                "POST",
                &r.code(&format!("/{task}/approve")),
                Some(json!({"decision": "approve", "approvalId": plan["id"]})),
            )
            .await;
        assert_eq!(status, 200, "{ok}");
        let end = r.ended(&task).await;
        assert_ne!(end["status"], json!("completed"), "{end}");
        assert_eq!(r.sandbox.lock().unwrap().prompts, 0, "agent must never run on drifted machine");
        assert_eq!(r.relay_active(), 0, "no lease may remain open");
        assert!(
            seen_b.lock().unwrap().is_empty(),
            "drifted machine B must never receive any request: {:?}",
            seen_b.lock().unwrap()
        );
    })
    .await;
}

/// noevia#3222: in the full booted server (`code_relay::boot_with_log`), relayed Code completions
/// are wired to `app.machines` (`machine_service::Service::begin_native_turn`) so active relayed
/// requests count as native machine turns and release cleanly when finished.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn booted_code_relay_counts_relayed_requests_as_app_machine_turns() {
    within(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::sync::Notify;

        let entered = Arc::new(Notify::new());
        let finish = Arc::new(Notify::new());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let m_addr = listener.local_addr().unwrap();
        {
            let entered = Arc::clone(&entered);
            let finish = Arc::clone(&finish);
            tokio::spawn(async move {
                while let Ok((mut c, _)) = listener.accept().await {
                    let entered = Arc::clone(&entered);
                    let finish = Arc::clone(&finish);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        let Ok(n) = c.read(&mut buf).await else {
                            return;
                        };
                        let head = String::from_utf8_lossy(&buf[..n]);
                        let line = head.lines().next().unwrap_or("");
                        if line.starts_with("POST /v1/chat/completions ") {
                            entered.notify_one();
                            let headers = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n";
                            let _ = c.write_all(headers.as_bytes()).await;
                            let chunk = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n";
                            let _ = c
                                .write_all(format!("{:x}\r\n{chunk}\r\n", chunk.len()).as_bytes())
                                .await;
                            finish.notified().await;
                            let _ = c.write_all(b"0\r\n\r\n").await;
                            return;
                        }
                        let body = if line.starts_with("GET /health ") {
                            r#"{"status":"ok"}"#
                        } else if line.starts_with("GET /v1/models ") {
                            r#"{"object":"list","data":[{"id":"qa-code"}]}"#
                        } else if line.starts_with("GET /props ") {
                            r#"{"default_generation_settings":{"n_ctx":32768}}"#
                        } else {
                            "{}"
                        };
                        let out = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = c.write_all(out.as_bytes()).await;
                    });
                }
            });
        }

        let r = rig(Opts {
            code_machine: true,
            machine: Some(m_addr),
            relay: true,
            relay_port: Some(free_port().port),
            ..Opts::default()
        })
        .await;
        let state = r.app.code_relay.get().expect("relay booted");
        let lease = state
            .open_for(OWNER, "task-turn-e2e", None, None)
            .await
            .unwrap();
        assert_eq!(r.app.machines.native_turns("qa-m"), 0);

        let base = lease.base_url.clone();
        let token = lease.token.clone();
        let req_task = tokio::spawn(async move {
            let resp = reqwest::Client::new()
                .post(format!("{base}/chat/completions"))
                .bearer_auth(&token)
                .header("content-type", "application/json")
                .body(r#"{"messages":[{"role":"user","content":"hi"}]}"#)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            resp.text().await.unwrap()
        });

        entered.notified().await;
        assert_eq!(
            r.app.machines.native_turns("qa-m"),
            1,
            "booted relay must count relayed completion on app.machines"
        );
        finish.notify_one();
        let text = req_task.await.unwrap();
        assert!(text.contains("ok"), "{text}");
        for _ in 0..50 {
            if r.app.machines.native_turns("qa-m") == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(r.app.machines.native_turns("qa-m"), 0);
        lease.close();
    })
    .await;
}

// ── 7. noevia#2122: this machine's engine through the relay (NOEVIA_RUST_CODE_RELAY_LOCAL=1) ──

const ROUTER_KEY: &str = "qa-synthetic-router-key-2122";
const KEYED: &[(&str, &str)] = &[("INFERENCE_API_KEY", ROUTER_KEY)];

fn authorizations(whole: &str) -> Vec<String> {
    whole
        .split("\r\n\r\n")
        .next()
        .unwrap_or("")
        .lines()
        .filter(|l| l.to_ascii_lowercase().starts_with("authorization:"))
        .map(|l| l.split_once(':').map_or("", |(_, v)| v).trim().to_string())
        .collect()
}

/// Every file under `dir` that holds `needle`.
fn holding(dir: &Path, needle: &str, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            holding(&path, needle, found);
        } else if std::fs::read(&path)
            .is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle.as_bytes()))
        {
            found.push(path);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_relay_on_the_sandbox_generates_but_never_reaches_or_manages_the_engine() {
    within(async {
        for (env, key) in [(KEYED, Some(ROUTER_KEY)), (&[][..], None)] {
            let seen: Arc<Mutex<Vec<String>>> = Arc::default();
            let router = machine(Arc::clone(&seen)).await;
            let held = free_port();
            let port = held.port;
            let r = rig(Opts {
                relay: true,
                local_relay: true,
                relay_port: Some(port),
                router: Some(router),
                env,
                ..Opts::default()
            })
            .await;
            *r.agent.lock().unwrap() = Agent::Relay;
            let (status, started) = r
                .start(json!({"repository": "qa-repo", "prompt": RUN}))
                .await;
            assert_eq!(status, 202, "{started}");
            let task = started["taskId"].as_str().unwrap().to_string();
            let end = r.ended(&task).await;
            assert_eq!(end["status"], json!("completed"), "{end}");

            let (base, token) = r.sandbox.lock().unwrap().engine.clone().unwrap();
            assert_eq!(
                base,
                format!("http://localhost:{port}/v1"),
                "never the engine"
            );
            assert!(token.starts_with("ncr_"), "a relay token, never the key");
            let relayed = r.sandbox.lock().unwrap().relayed.clone();
            assert_eq!(relayed[0].0, 200, "{relayed:?}");
            assert_eq!(relayed[1].0, 200, "{relayed:?}");
            assert!(relayed[1].1.contains("QA relayed answer"), "{relayed:?}");
            assert_eq!(
                r.sandbox.lock().unwrap().managed,
                vec![404; MANAGEMENT.len()]
            );

            // The engine saw one completion, with the key the front added and the run's model.
            let got = seen.lock().unwrap().clone();
            let posts: Vec<&String> = got.iter().filter(|w| !w.starts_with("GET ")).collect();
            assert_eq!(posts.len(), 1, "nothing but the completion: {posts:?}");
            assert!(
                posts[0].starts_with("POST /v1/chat/completions "),
                "{posts:?}"
            );
            assert!(
                !posts[0].contains("qa-agent-picked"),
                "the agent picks no model"
            );
            assert!(!posts[0].contains(&token));
            assert_eq!(
                authorizations(posts[0]),
                key.map(|k| format!("Bearer {k}"))
                    .into_iter()
                    .collect::<Vec<_>>()
            );

            // The key is in nothing the task left behind; the token died with the run.
            if let Some(key) = key {
                let mut found = Vec::new();
                holding(r._dir.path(), key, &mut found);
                assert!(found.is_empty(), "{found:?}");
            }
            let after = reqwest::Client::new()
                .get(format!("{base}/models"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap();
            assert_eq!(after.status().as_u16(), 401);
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_relay_on_a_planner_task_s_executor_also_gets_the_relay() {
    within(async {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let router = machine_with(Arc::clone(&seen), Some(Arc::clone(&roles))).await;
        let held = free_port();
        let port = held.port;
        let r = rig(Opts {
            pipeline: true,
            relay: true,
            local_relay: true,
            relay_port: Some(port),
            router: Some(router),
            env: KEYED,
            ..Opts::default()
        })
        .await;
        *r.agent.lock().unwrap() = Agent::Relay;
        let (status, started) = r
            .start(json!({"repository": "qa-repo", "prompt": GREET, "promptPreparation": "planner", "approvePlan": true}))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();
        let card = r.card(&task, "approve_plan").await;
        let (status, v) = r
            .call(
                OWNER,
                "POST",
                &r.code(&format!("/{task}/approve")),
                Some(json!({"decision": "approve", "approvalId": card["id"]})),
            )
            .await;
        assert_eq!(status, 200, "{v}");
        let deadline = Instant::now() + DEADLINE;
        while r.sandbox.lock().unwrap().managed.len() < MANAGEMENT.len() {
            assert!(Instant::now() < deadline, "the executor never ran");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let (base, token) = r.sandbox.lock().unwrap().engine.clone().unwrap();
        assert_eq!(base, format!("http://localhost:{port}/v1"));
        assert!(token.starts_with("ncr_"));
        assert_eq!(r.sandbox.lock().unwrap().relayed[1].0, 200);
        assert_eq!(r.sandbox.lock().unwrap().managed, vec![404; MANAGEMENT.len()]);
    })
    .await;
}

const USER_LANE: &str = "qa-synthetic-user-lane-secret";

/// The headers of one kept request that start with `x-noevia-`, by name.
fn lane_of(whole: &str) -> std::collections::BTreeMap<String, String> {
    let head = whole.split("\r\n\r\n").next().unwrap_or("");
    head.lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .filter(|(k, _)| k.starts_with("x-noevia-"))
        .collect()
}

/// noevia#4659: a task its person started waits in the person's lane. The secret of that lane goes to the
/// engine's own address and stays out of the sandbox, the logs and everything the task leaves behind; what
/// the sandbox asks for itself is dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_person_s_task_goes_to_the_engine_in_the_person_s_lane() {
    within(async {
        for (env, lane) in [
            (
                &[
                    ("MODEL_MANAGER_KIND", "llamacpp"),
                    ("INFERENCE_GATE_USER_TOKEN", USER_LANE),
                ][..],
                true,
            ),
            (&[][..], false),
        ] {
            let seen: Arc<Mutex<Vec<String>>> = Arc::default();
            let router = machine(Arc::clone(&seen)).await;
            let held = free_port();
            let r = rig(Opts {
                relay: true,
                local_relay: true,
                relay_port: Some(held.port),
                router: Some(router),
                env,
                ..Opts::default()
            })
            .await;
            *r.agent.lock().unwrap() = Agent::Relay;
            let (status, started) = r
                .start(json!({"repository": "qa-repo", "prompt": RUN}))
                .await;
            assert_eq!(status, 202, "{started}");
            let end = r.ended(started["taskId"].as_str().unwrap()).await;
            assert_eq!(end["status"], json!("completed"), "{end}");
            let got = seen.lock().unwrap().clone();
            let chat: Vec<&String> = got
                .iter()
                .filter(|w| w.starts_with("POST /v1/chat/completions "))
                .collect();
            assert_eq!(chat.len(), 1, "{chat:?}");
            let headers = lane_of(chat[0]);
            if lane {
                assert_eq!(headers["x-noevia-class"], "user");
                assert_eq!(headers["x-noevia-class-token"], USER_LANE);
                assert!(headers["x-noevia-ticket"].len() == 33, "{headers:?}");
            } else {
                assert!(!headers.contains_key("x-noevia-class-token"), "{headers:?}");
            }
            assert!(!chat[0].contains("from-the-sandbox"), "{}", chat[0]);
            let mut found = Vec::new();
            holding(r._dir.path(), USER_LANE, &mut found);
            assert!(found.is_empty(), "{found:?}");
            let sandbox = r.sandbox.lock().unwrap();
            for shown in [
                format!("{:?} {:?}", sandbox.relayed, sandbox.engine),
                format!("{:?}", r.relay_logs.lock().unwrap()),
                end.to_string(),
            ] {
                assert!(!shown.contains(USER_LANE), "{shown}");
            }
        }
    })
    .await;
}

/// The start is refused with `words`, and nothing reached the sandbox.
async fn refused_start(o: Opts, words: &str) {
    let r = rig(o).await;
    let (status, refused) = r
        .start(json!({"repository": "qa-repo", "prompt": RUN}))
        .await;
    assert_eq!(status, 409, "{refused}");
    assert!(refused.to_string().contains(words), "{refused}");
    assert_eq!(r.sandbox.lock().unwrap().prompts, 0, "the agent never ran");
    assert!(r.sandbox.lock().unwrap().engine.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_relay_off_the_engine_s_key_is_never_handed_to_the_sandbox() {
    within(async {
        let words = "would have to give it to the code sandbox";
        for env in [
            KEYED,
            &[
                ("LEMONADE_API_KEY", ROUTER_KEY),
                ("INFERENCE_BASE_URL", "http://127.0.0.1:9"),
            ][..],
            // The same value spelled as Code's own key, known as the model manager's.
            &[
                ("CODE_ENGINE_API_KEY", ROUTER_KEY),
                ("MODEL_MANAGER_API_KEY", ROUTER_KEY),
            ][..],
        ] {
            // With and without the machine relay switch: neither covers this machine.
            for relay in [false, true] {
                refused_start(
                    Opts {
                        relay,
                        env,
                        ..Opts::default()
                    },
                    words,
                )
                .await;
            }
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_relay_off_without_an_engine_key_is_as_before() {
    within(async {
        // No key at all, and a key of Code's own that is not the engine's: the harness is given the
        // engine itself, as before this switch existed.
        for (env, given) in [
            (&[][..], None),
            (
                &[
                    ("CODE_ENGINE_API_KEY", "qa-code-only"),
                    ("MODEL_MANAGER_API_KEY", ROUTER_KEY),
                ][..],
                Some("qa-code-only"),
            ),
        ] {
            let seen: Arc<Mutex<Vec<String>>> = Arc::default();
            let router = machine(Arc::clone(&seen)).await;
            let r = rig(Opts {
                relay: true,
                router: Some(router),
                env,
                ..Opts::default()
            })
            .await;
            *r.agent.lock().unwrap() = Agent::Relay;
            let (status, started) = r
                .start(json!({"repository": "qa-repo", "prompt": RUN}))
                .await;
            assert_eq!(status, 202, "{started}");
            let end = r.ended(started["taskId"].as_str().unwrap()).await;
            assert_eq!(end["status"], json!("completed"), "{end}");
            let (base, key) = r.sandbox.lock().unwrap().engine.clone().unwrap();
            assert_eq!(base, format!("http://{router}/v1"));
            if let Some(given) = given {
                assert_eq!(key, given);
            }
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_relay_on_without_a_relay_port_refuses_and_never_falls_back_to_the_engine() {
    within(async {
        for env in [KEYED, &[][..]] {
            refused_start(
                Opts {
                    relay: true,
                    local_relay: true,
                    env,
                    ..Opts::default()
                },
                "web needs CODE_ENGINE_RELAY_PORT",
            )
            .await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_relay_on_with_the_relay_switch_off_refuses_every_start() {
    within(async {
        // A rollback of the relay alone: web still starts, and nothing is handed the engine.
        for env in [KEYED, &[][..]] {
            let held = free_port();
            refused_start(
                Opts {
                    relay: false,
                    local_relay: true,
                    relay_port: Some(held.port),
                    env,
                    ..Opts::default()
                },
                "The Code relay is not running",
            )
            .await;
        }
    })
    .await;
}

/// noevia#3599 (R1, R2, R3): on a Planner task with review over a keyed local router, no relay
/// lease is open while waiting on `approve_plan` or `review_change`, the executor runs through the
/// relay with a per-turn `ncr_` token that dies after the turn, the keyed local router still accepts
/// Planner/reviewer/auditor calls with its Bearer key, and the router key never reaches the sandbox
/// or task files.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_relay_planner_with_review_uses_per_turn_leases_and_keeps_key_off_harness() {
    within(async {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let roles: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let router = machine_inner(
            Arc::clone(&seen),
            Some(Arc::clone(&roles)),
            Some(ROUTER_KEY),
        )
        .await;
        let held = free_port();
        let port = held.port;
        let r = rig(Opts {
            pipeline: true,
            review: true,
            relay: true,
            local_relay: true,
            relay_port: Some(port),
            router: Some(router),
            env: KEYED,
            ..Opts::default()
        })
        .await;
        *r.agent.lock().unwrap() = Agent::Relay;

        let (status, started) = r
            .start(json!({
                "repository": "qa-repo",
                "prompt": GREET,
                "promptPreparation": "planner",
                "approvePlan": true
            }))
            .await;
        assert_eq!(status, 202, "{started}");
        let task = started["taskId"].as_str().unwrap().to_string();

        // While waiting on approve_plan, no relay lease may be open (R1: not minted in resolve()).
        let card = r.card(&task, "approve_plan").await;
        let card_id = card["id"].as_str().unwrap().to_string();
        assert_eq!(
            r.app.code_relay.get().unwrap().relay.active(),
            0,
            "local relay lease must not be open while waiting on approve_plan"
        );

        let (status, v) = r
            .call(
                OWNER,
                "POST",
                &r.code(&format!("/{task}/approve")),
                Some(json!({"decision": "approve", "approvalId": card_id})),
            )
            .await;
        assert_eq!(status, 200, "{v}");

        // The executor runs through the relay; the verifier, reviewer, and auditor finish.
        let review_card = r.card(&task, "review_change").await;
        let review_id = review_card["id"].as_str().unwrap().to_string();
        assert_eq!(
            r.app.code_relay.get().unwrap().relay.active(),
            0,
            "local relay lease must be closed while waiting on review_change"
        );
        assert_eq!(
            *roles.lock().unwrap(),
            vec!["planner", "reviewer", "auditor"]
        );

        let (base, token) = r.sandbox.lock().unwrap().engine.clone().unwrap();
        assert_eq!(base, format!("http://localhost:{port}/v1"));
        assert!(token.starts_with("ncr_"));
        assert_eq!(r.sandbox.lock().unwrap().relayed[0].0, 200);
        assert_eq!(r.sandbox.lock().unwrap().relayed[1].0, 200);
        assert_eq!(
            r.sandbox.lock().unwrap().managed,
            vec![404; MANAGEMENT.len()]
        );

        // The turn token is already dead while waiting on review_change.
        let after = reqwest::Client::new()
            .get(format!("{base}/models"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(after.status().as_u16(), 401);

        // Approve the change and verify completion and no engine key anywhere on disk.
        let (status, v) = r
            .call(
                OWNER,
                "POST",
                &r.code(&format!("/{task}/approve")),
                Some(json!({"decision": "approve", "approvalId": review_id})),
            )
            .await;
        assert_eq!(status, 200, "{v}");
        let end = r.ended(&task).await;
        assert_eq!(end["status"], json!("completed"), "{end}");
        assert_eq!(r.app.code_relay.get().unwrap().relay.active(), 0);

        let mut found = Vec::new();
        holding(r._dir.path(), ROUTER_KEY, &mut found);
        assert!(found.is_empty(), "{found:?}");

        let got = seen.lock().unwrap().clone();
        assert!(!got.is_empty());
        for req_text in &got {
            assert!(
                !req_text.contains(&token),
                "ncr_ token must never reach the router: {req_text}"
            );
            assert_eq!(
                authorizations(req_text),
                vec![format!("Bearer {ROUTER_KEY}")]
            );
        }
    })
    .await;
}
