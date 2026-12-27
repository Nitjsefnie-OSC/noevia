//! Native tool runner MCP family (`NOEVIA_RUST_TOOL_EXEC=...,mcp`, noevia#3291, noevia-rs#425,
//! noevia#3240/#3284):
//!
//! 1. Recorded Node MCP oracle parity (`tests/fixtures/tool-runner-mcp-node.v1.json`, recorded from
//!    noevia-core 4696025d against synthetic stub MCP servers) replayed through `tool_runner::run`.
//! 2. Turn fence, chat-wide grant ("Allow for this chat") lifecycle, single-use handles, revokes,
//!    cross-tenant isolation, switch-off parity and target lookup bypass.
//! 3. `noevia-rs#425` dispatch-fence proof: revoking a grant or starting a newer turn while MCP
//!    `initialize` is suspended sends ZERO `tools/call` requests and answers `not_run: true`.
//! 4. Secret hygiene: MCP bearer tokens and Nextcloud passwords never appear in answers or errors.
//! 5. Seeded property test over 60 randomized MCP write calls.
//!
//! Synthetic data and loopback stub servers only.
#![cfg(feature = "rust-storage-reads")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
#[cfg(all(feature = "rust-storage-browse", target_os = "linux"))]
#[path = "../../../crates/server-storage-reads/tests/support/dav_dialects.rs"]
mod dav_dialects;
mod gdrive_support;

use chat_turn::host::{GrantRun, Ran, Target, ToolRun};
use gdrive_support::{front, seed, A, B, STORE_TOKEN};
use noevia_server::approval_registry::{Kind, Question, Registry};
use noevia_server::tool_runner::{self, Call, Ended, TurnFence};
use noevia_server::{chat_grants, App};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

const START: &str = "0123456789abcdef0123456789abcdef";
const SCOPE: &str = "space:free";
const CHAT: &str = "c1";
const FENCED: &str =
    "ERROR: The permission changed before the write was sent; tool was not run. Ask again.";

#[derive(Clone)]
struct StubReply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl StubReply {
    fn json_result(id: &Value, result: Value) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
        }
    }

    fn http(status: u16, headers: Vec<(&str, &str)>, body: &str) -> Self {
        Self {
            status,
            headers: headers
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            body: body.to_owned(),
        }
    }
}

type CallHandler = Arc<
    dyn Fn(&str, &Value, &HashMap<String, String>, &Value) -> StubReply + Send + Sync + 'static,
>;

struct StubMcp {
    url: String,
    calls: Arc<AtomicUsize>,
    inits: Arc<AtomicUsize>,
    init_seen: Arc<Notify>,
    init_release: Arc<Notify>,
    pause_init: Arc<AtomicBool>,
    seen_headers: Arc<Mutex<Vec<HashMap<String, String>>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for StubMcp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_stub_mcp(tools: Vec<Value>, on_call: CallHandler) -> StubMcp {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let inits = Arc::new(AtomicUsize::new(0));
    let init_seen = Arc::new(Notify::new());
    let init_release = Arc::new(Notify::new());
    let pause_init = Arc::new(AtomicBool::new(false));
    let seen_headers = Arc::new(Mutex::new(Vec::new()));

    let (calls2, inits2, init_seen2, init_release2, pause_init2, seen_headers2) = (
        Arc::clone(&calls),
        Arc::clone(&inits),
        Arc::clone(&init_seen),
        Arc::clone(&init_release),
        Arc::clone(&pause_init),
        Arc::clone(&seen_headers),
    );
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let (tools, on_call, calls, inits, init_seen, init_release, pause_init, seen_headers) = (
                tools.clone(),
                Arc::clone(&on_call),
                Arc::clone(&calls2),
                Arc::clone(&inits2),
                Arc::clone(&init_seen2),
                Arc::clone(&init_release2),
                Arc::clone(&pause_init2),
                Arc::clone(&seen_headers2),
            );
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = loop {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.split("\r\n");
                let first = lines.next().unwrap_or("");
                let method = first.split_whitespace().next().unwrap_or("");
                let mut headers = HashMap::new();
                let mut content_len: usize = 0;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        let kl = k.trim().to_ascii_lowercase();
                        let val = v.trim().to_owned();
                        if kl == "content-length" {
                            content_len = val.parse().unwrap_or(0);
                        }
                        headers.insert(kl, val);
                    }
                }
                while buf.len() - head_end < content_len {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        // Stream closed before full body (e.g. fenced request aborted before body)
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                if method == "DELETE" {
                    let _ = stream
                        .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
                let raw_body = &buf[head_end..head_end + content_len];
                let req_json: Value = serde_json::from_slice(raw_body).unwrap_or(Value::Null);
                let rpc_method = req_json["method"].as_str().unwrap_or("");
                let id = req_json.get("id").cloned().unwrap_or(json!(1));
                let reply = match rpc_method {
                    "initialize" => {
                        inits.fetch_add(1, Ordering::SeqCst);
                        if pause_init.load(Ordering::SeqCst) {
                            init_seen.notify_one();
                            init_release.notified().await;
                        }
                        StubReply {
                            status: 200,
                            headers: vec![
                                ("content-type".into(), "application/json".into()),
                                ("mcp-session-id".into(), "qa-sess-1".into()),
                            ],
                            body: json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocolVersion": "2025-06-18",
                                    "capabilities": {},
                                    "serverInfo": {"name": "qa-stub", "version": "1"}
                                }
                            })
                            .to_string(),
                        }
                    }
                    "notifications/initialized" => StubReply::http(202, vec![], ""),
                    "tools/list" => StubReply::json_result(&id, json!({"tools": tools})),
                    "tools/call" => {
                        calls.fetch_add(1, Ordering::SeqCst);
                        seen_headers.lock().unwrap().push(headers.clone());
                        let name = req_json["params"]["name"].as_str().unwrap_or("");
                        let args = req_json["params"]
                            .get("arguments")
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        on_call(name, &args, &headers, &id)
                    }
                    _ => StubReply::http(404, vec![], "not found"),
                };
                let mut resp = format!("HTTP/1.1 {} OK\r\n", reply.status);
                for (k, v) in &reply.headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.body.len()
                ));
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.write_all(reply.body.as_bytes()).await;
            });
        }
    });

    StubMcp {
        url: format!("http://{addr}/mcp"),
        calls,
        inits,
        init_seen,
        init_release,
        pause_init,
        seen_headers,
        task,
    }
}

fn tool_def(name: &str, read_only: Option<bool>) -> Value {
    let mut obj = json!({
        "name": name,
        "description": format!("Synthetic tool {name}"),
        "inputSchema": {
            "type": "object",
            "properties": {}
        }
    });
    if let Some(ro) = read_only {
        obj["annotations"] = json!({ "readOnlyHint": ro });
    }
    obj
}

fn binding(user: &str) -> Value {
    json!({
        "user": user,
        "canonicalChatId": CHAT,
        "scope": SCOPE,
        "context": {
            "canonicalChatId": CHAT,
            "holder": {"kind": "free"},
            "generation": "0",
            "start": START,
            "tombstoned": false
        }
    })
}

static CARD_IDS: AtomicUsize = AtomicUsize::new(0);

fn allow_for_chat(r: &Registry, user: &str) {
    let id = format!("qa-mcp-card-{}", CARD_IDS.fetch_add(1, Ordering::SeqCst));
    r.open(Question {
        id: id.clone(),
        user: user.into(),
        kind: Kind::Write,
        chat: Some(CHAT.into()),
        scope: Some(SCOPE.into()),
        binding: Some(binding(user)),
        once: false,
    })
    .unwrap();
    let live = r.grant_context(user, &id);
    r.decide(user, &id, "approve_all", false, live.as_ref())
        .unwrap();
}

fn seed_users_and_chats(dir: &std::path::Path) {
    let db = seed(dir);
    drop(db);
    for user in [A, B] {
        let u = server_projects::store::user_dir(dir, user).unwrap();
        std::fs::create_dir_all(&u).unwrap();
        std::fs::write(
            u.join(server_projects::chats::FREE_CHATS_FILE),
            r#"[{"id":"c1","title":"Synthetic"}]"#,
        )
        .unwrap();
        std::fs::write(
            u.join(server_projects::store::PROJECTS_FILE),
            r#"{"projects":[]}"#,
        )
        .unwrap();
    }
}

fn save_nextcloud_storage(app: &App, user: &str, base_url: &str, username: &str, secret: &str) {
    let data_dir = app.config.data_dir.as_ref().unwrap();
    let keys = server_storage_reads::owner_secret::load_existing_keys(data_dir, None).unwrap();
    let sealed = keys.seal(secret, Some(user), &[3u8; 12]).unwrap();
    let w = app.writes.writer().unwrap();
    w.write(|tx| {
        tx.save_storage_connection(
            server_store::RustStorageIntegrations::owned(),
            user,
            "nextcloud",
            base_url,
            "",
            "",
            username,
            &sealed,
            "Diary",
            noevia_server::identity::now_ms(),
        )?;
        Ok(())
    })
    .unwrap();
}

struct McpWorld {
    dir: tempfile::TempDir,
    app: Arc<App>,
    exchanges: AtomicUsize,
}

impl McpWorld {
    async fn new(mcp_servers: &str, extra_switches: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        seed_users_and_chats(dir.path());
        let mut extra: Vec<(&str, String)> = vec![
            ("NOEVIA_START_ID", START.to_owned()),
            ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.to_owned()),
            ("NOEVIA_QA_ALLOW_LOOPBACK_MCP", "1".to_owned()),
            ("NOEVIA_RUST_MCP_CALLS", "1".to_owned()),
            ("NOEVIA_RUST_TURN_FENCE", "1".to_owned()),
            ("NOEVIA_RUST_APPROVAL_REVOKE", "1".to_owned()),
            ("NOEVIA_FRONT_ONLY", "1".to_owned()),
            ("NOEVIA_RUST_CHAT_GRANTS", "1".to_owned()),
            ("NOEVIA_RUST_TOOL_EXEC", "drive,page-save,mcp".to_owned()),
            ("MCP_SERVERS", mcp_servers.to_owned()),
        ];
        for (k, v) in extra_switches {
            if let Some(slot) = extra.iter_mut().find(|(ek, _)| ek == k) {
                slot.1 = (*v).to_owned();
            } else {
                extra.push((*k, (*v).to_owned()));
            }
        }
        let f = front(dir.path(), "http://127.0.0.1:9", &extra).await;
        // Warm discovery synchronously so the snapshot is populated before calls run.
        let handle = noevia_server::mcp_discovery_backend::handle(&f.app).unwrap();
        let snap = handle.source.discover(true).await.unwrap();
        assert!(snap.generation > 0);
        Self {
            dir,
            app: f.app,
            exchanges: AtomicUsize::new(0),
        }
    }

    fn exchange(&self) -> String {
        format!(
            "qa-mcp-ex-{}",
            self.exchanges.fetch_add(1, Ordering::SeqCst)
        )
    }

    async fn turn(&self, user: &str, chat: &str) -> String {
        let n = self.exchanges.fetch_add(1, Ordering::SeqCst) + 1;
        let nonce = format!("{n:032x}");
        self.app
            .turn_fences
            .as_ref()
            .unwrap()
            .mint(user, chat, &nonce)
            .await
            .unwrap()
    }

    fn call(
        &self,
        user: &str,
        run: ToolRun,
        fence: Option<TurnFence>,
        held: bool,
        stopped: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Call {
        Call {
            app: Arc::clone(&self.app),
            user: user.to_owned(),
            data_dir: self.dir.path().to_path_buf(),
            user_dir: server_projects::store::user_dir(self.dir.path(), user).unwrap(),
            run,
            fence,
            held,
            local_turn: None,
            stopped,
            diary_turn: false,
            time_zone: None,
        }
    }

    fn tool(&self, name: &str, args: Value, route: Option<&str>, exchange: &str) -> ToolRun {
        ToolRun {
            project_id: None,
            name: name.to_owned(),
            args: args.to_string(),
            allowed: vec![name.to_owned()],
            routes: route
                .map(|s| vec![(name.to_owned(), s.to_owned())])
                .unwrap_or_default(),
            chat_key: Some(CHAT.to_owned()),
            exchange_key: exchange.to_owned(),
            edit_target: None,
            grant: None,
        }
    }

    async fn check_grant(&self, user: &str, exchange: &str) -> Option<String> {
        chat_grants::check(
            &self.app,
            self.dir.path(),
            user,
            CHAT,
            SCOPE,
            &binding(user),
            exchange,
        )
        .await
    }

    fn with_grant(&self, mut run: ToolRun, handle: &str, user: &str) -> ToolRun {
        run.grant = Some(GrantRun {
            handle: handle.to_owned(),
            chat: CHAT.to_owned(),
            scope: SCOPE.to_owned(),
            binding: js_json::parse(&binding(user).to_string()).unwrap(),
        });
        run
    }
}

#[tokio::test]
async fn oracle_parity_against_recorded_node_mcp_calls() {
    let fixture_raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/tool-runner-mcp-node.v1.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&fixture_raw).unwrap();
    // Preserve JSON object key insertion order from Node's fixture so the tab-separated
    // table columns from `reduce_tool_result` match Node byte-for-byte.
    let fixture_js = js_json::parse(&fixture_raw).unwrap();
    let large_json = js_json::stringify(fixture_js.get("largeRows")).unwrap();

    let s1 = start_stub_mcp(
        vec![
            tool_def("qa_ok", None),
            tool_def("qa_is_error", None),
            tool_def("qa_empty", Some(true)),
            tool_def("qa_structured", Some(true)),
            tool_def("qa_large", Some(true)),
            tool_def("qa_http_500", None),
            tool_def("qa_http_429", None),
            tool_def("qa_ambig", None),
        ],
        Arc::new(move |name, args, _hdrs, id| match name {
            "qa_ok" => StubReply::json_result(
                id,
                json!({"content": [{"type": "text", "text": format!("saved:{}", args["note"].as_str().unwrap_or(""))}]}),
            ),
            "qa_is_error" => StubReply::json_result(
                id,
                json!({"isError": true, "content": [{"type": "text", "text": "disk full"}]}),
            ),
            "qa_empty" => StubReply::json_result(id, json!({"content": []})),
            "qa_structured" => StubReply {
                status: 200,
                headers: vec![("content-type".into(), "application/json".into())],
                body: format!(
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"content":[],"structuredContent":{{"ok":true,"count":3}}}}}}"#
                ),
            },
            "qa_large" => StubReply::json_result(
                id,
                json!({"content": [{"type": "text", "text": large_json}]}),
            ),
            "qa_http_500" => StubReply::http(500, vec![], "upstream secret body 500"),
            "qa_http_429" => {
                StubReply::http(429, vec![("retry-after", "12")], "slow down")
            }
            "qa_ambig" => StubReply::json_result(
                id,
                json!({"content": [{"type": "text", "text": "from-s1"}]}),
            ),
            _ => StubReply::json_result(id, json!({"content": [{"type": "text", "text": "unexpected"}]})),
        }),
    )
    .await;

    let s2 = start_stub_mcp(
        vec![tool_def("qa_ambig", None)],
        Arc::new(|name, _args, _hdrs, id| {
            let text = if name == "qa_ambig" {
                "from-s2"
            } else {
                "s2-ok"
            };
            StubReply::json_result(id, json!({"content": [{"type": "text", "text": text}]}))
        }),
    )
    .await;

    let nc = start_stub_mcp(
        vec![tool_def("nc_list", Some(true))],
        Arc::new(|name, _args, hdrs, id| {
            let has_basic = hdrs
                .get("authorization")
                .is_some_and(|v| v.starts_with("Basic "));
            let uid = hdrs
                .get("x-cowork-user-id")
                .map(String::as_str)
                .unwrap_or("");
            StubReply::json_result(
                id,
                json!({"content": [{"type": "text", "text": format!("nc:{name}:auth={has_basic}:uid={uid}")}]}),
            )
        }),
    )
    .await;

    let spec = format!(
        "srv1|{}|none,srv2|{}|none,nextcloud|{}|nextcloud",
        s1.url, s2.url, nc.url
    );
    let w = McpWorld::new(
        &spec,
        &[("MCP_NEXTCLOUD_ORIGINS", "https://cloud.example.test")],
    )
    .await;
    let tok = w.turn(A, CHAT).await;

    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 15);
    for case in cases {
        let cid = case["id"].as_str().unwrap();
        let name = case["name"].as_str().unwrap();
        let args = case["args"].clone();
        let route = case["route"].as_str();
        let edit_target = case["editTarget"].as_str().map(str::to_owned);
        let expected_text = case["text"].as_str().unwrap();
        let expected_failed = case["failed"].as_bool().unwrap();
        let expected_not_run = case["notRun"].as_bool().unwrap();

        if cid == "nextcloud_allowed" {
            save_nextcloud_storage(
                &w.app,
                A,
                "https://cloud.example.test",
                "qauser",
                "qa-nc-secret-999",
            );
        } else if cid == "nextcloud_disallowed_origin" {
            save_nextcloud_storage(
                &w.app,
                A,
                "https://evil.example.test",
                "qauser",
                "qa-nc-secret-999",
            );
        }

        let x = w.exchange();
        let mut run = w.tool(name, args, route, &x);
        if cid == "not_allowed" {
            run.allowed = vec!["other".into()];
        }
        run.edit_target = edit_target;
        let stopped: Arc<dyn Fn() -> bool + Send + Sync> = if cid == "fenced_closed" {
            Arc::new(|| true)
        } else {
            Arc::new(|| false)
        };
        let fence = Some(TurnFence {
            chat: CHAT.into(),
            token: tok.clone(),
            approved_at: None,
        });
        let ended = tool_runner::run(w.call(A, run, fence, false, stopped))
            .await
            .unwrap_or_else(|| panic!("case {cid} unexpectedly fell back to Core"));

        let Ran::Done {
            text,
            failed,
            not_run,
        } = ended.ran
        else {
            panic!("case {cid} unexpected Ran: {:?}", ended.ran);
        };
        assert_eq!(
            failed, expected_failed,
            "case {cid} failed mismatch: {text}"
        );
        assert_eq!(
            not_run, expected_not_run,
            "case {cid} not_run mismatch: {text}"
        );
        assert_eq!(ended.count, !expected_not_run, "case {cid} count mismatch");
        // Verify secrets never leak
        assert!(
            !text.contains("qa-nc-secret-999") && !text.contains("upstream secret body"),
            "case {cid} leaked secret: {text}"
        );
        if cid == "nextcloud_allowed" {
            // uid matches our test account A instead of fixture's u1
            assert_eq!(text, format!("nc:nc_list:auth=true:uid={A}"));
        } else if cid == "http_429" {
            assert!(
                text.starts_with("ERROR: qa_http_429 was rate limited by its provider (HTTP 429)."),
                "case {cid} mismatch: {text}"
            );
        } else {
            assert_eq!(text, expected_text, "case {cid} text mismatch");
        }
    }
    // Disallowed-origin Nextcloud call never reached the Nextcloud MCP server: only 1 call (allowed) landed.
    assert_eq!(nc.calls.load(Ordering::SeqCst), 1);
}

/// noevia#4159: a chat whose transcript holds a Diary tool call has its MCP calls run by core, which refuses the ones that
/// send their request off this server; a clean chat's call is still answered here.
#[tokio::test]
async fn a_chat_that_used_the_diary_has_its_mcp_calls_run_by_core() {
    let stub = start_stub_mcp(
        vec![tool_def("qa_note_read", None)],
        Arc::new(|_name, _args, _hdrs, id| {
            StubReply::json_result(id, json!({"content": [{"type": "text", "text": "read"}]}))
        }),
    )
    .await;
    let spec = format!("notes|{}|none", stub.url);
    let w = McpWorld::new(&spec, &[]).await;
    let ask = |w: &McpWorld| {
        let x = w.exchange();
        w.call(
            A,
            w.tool("qa_note_read", json!({"q": "x"}), Some("notes"), &x),
            None,
            false,
            Arc::new(|| false),
        )
    };
    let history = |text: &str| match js_json::wtf16::parse(text).unwrap() {
        js_json::JValue::Arr(items) => items,
        _ => panic!("an array"),
    };
    let write = |h: Vec<js_json::JValue>| {
        server_projects::transcript::write(
            w.dir.path(),
            A,
            CHAT,
            &h,
            &server_projects::transcript::Base::Any,
            None,
        )
        .unwrap();
    };
    // A clean transcript: answered here.
    write(history(r#"[{"role":"user","content":"hi"}]"#));
    assert!(tool_runner::run(ask(&w)).await.is_some());
    assert_eq!(stub.calls.load(Ordering::SeqCst), 1);
    // The same chat after a Diary tool ran in it: core's, and the server is not called.
    write(history(
        r#"[{"role":"user","content":"hi"},{"role":"assistant","content":"x","toolCalls":[{"name":"diary_search","status":"done"}]}]"#,
    ));
    assert!(tool_runner::run(ask(&w)).await.is_none());
    assert_eq!(stub.calls.load(Ordering::SeqCst), 1);
}

/// noevia#4159: the sticky mark's file name (diary-scope.cjs `markFile`): the sha256 of the chat's safe id. The same two
/// vectors are pinned in core/server/diary-egress-4159.test.cjs.
const MARK_CHAT_1: &str = "eaeb9111b1c6744278e803977dbf25fbdac6a9b6d32244ec91fc0c8266a7f65b";
const MARK_DIARY_ABC: &str = "025e3dad63095dfa7d5dac40926e16025e9d74c9ba879bfb27fe848e0b00add8";

fn history(text: &str) -> Vec<js_json::JValue> {
    match js_json::wtf16::parse(text).unwrap() {
        js_json::JValue::Arr(items) => items,
        _ => panic!("an array"),
    }
}

fn save_transcript(w: &McpWorld, chat: &str, text: &str) {
    server_projects::transcript::write(
        w.dir.path(),
        A,
        chat,
        &history(text),
        &server_projects::transcript::Base::Any,
        None,
    )
    .unwrap();
}

fn user_dir(w: &McpWorld) -> std::path::PathBuf {
    server_projects::store::user_dir(w.dir.path(), A).unwrap()
}

fn mark(w: &McpWorld, name: &str) {
    let dir = user_dir(w).join("diary-touched");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), "").unwrap();
}

const CLEAN: &str = r#"[{"role":"user","content":"hi"}]"#;
const DIARY: &str = r#"[{"role":"user","content":"hi"},{"role":"assistant","content":"x","toolCalls":[{"name":"diary_search","status":"done"}]}]"#;

/// A call of `tool`, as chat `chat` with project `project`, before and after the Diary got in: `Some` runs here, `None` is core's.
async fn ran_here(
    w: &McpWorld,
    tool: &str,
    chat: Option<&str>,
    project: Option<&str>,
    diary_turn: bool,
) -> bool {
    let x = w.exchange();
    let mut run = w.tool(tool, json!({"q": "x", "fileId": "f1"}), None, &x);
    run.routes = if tool.starts_with("drive_") {
        vec![]
    } else {
        vec![(tool.to_owned(), "notes".to_owned())]
    };
    run.chat_key = chat.map(str::to_owned);
    run.project_id = project.map(str::to_owned);
    let mut call = w.call(A, run, None, false, Arc::new(|| false));
    call.diary_turn = diary_turn;
    tool_runner::run(call).await.is_some()
}

/// noevia#4159: an MCP or Drive call goes to core (which refuses what leaves this server) when the Diary is in play:
/// the turn already asked for a Diary tool, the chat is marked or its transcript says so, the chat is a Diary scope, or
/// the call names no chat. A clean chat's call is still answered here.
#[tokio::test]
async fn mcp_and_drive_calls_go_to_core_when_the_diary_is_in_play() {
    let stub = start_stub_mcp(
        vec![tool_def("qa_note_read", None)],
        Arc::new(|_name, _args, _hdrs, id| {
            StubReply::json_result(id, json!({"content": [{"type": "text", "text": "read"}]}))
        }),
    )
    .await;
    let w = McpWorld::new(
        &format!("notes|{}|none", stub.url),
        &[("NOEVIA_RUST_DRIVE_TOOLS", "1")],
    )
    .await;
    for tool in ["qa_note_read", "drive_read_file"] {
        let t = |label: &str| format!("{tool}: {label}");
        // Controls: a clean chat is answered here, whatever its project.
        save_transcript(&w, CHAT, CLEAN);
        assert!(
            ran_here(&w, tool, Some(CHAT), None, false).await,
            "{}",
            t("clean")
        );
        assert!(
            ran_here(&w, tool, Some(CHAT), Some("p1"), false).await,
            "{}",
            t("project")
        );
        // The turn asked for a Diary tool before this call (the transcript is saved after the turn).
        assert!(
            !ran_here(&w, tool, Some(CHAT), None, true).await,
            "{}",
            t("same turn")
        );
        // The stored transcript.
        save_transcript(&w, CHAT, DIARY);
        assert!(
            !ran_here(&w, tool, Some(CHAT), None, false).await,
            "{}",
            t("transcript")
        );
        // The sticky mark alone: the transcript is clean (the message that held the Diary call was deleted).
        save_transcript(&w, CHAT, CLEAN);
        mark(&w, MARK_CHAT_1);
        save_transcript(&w, "chat-2", CLEAN);
        assert!(
            ran_here(&w, tool, Some("chat-2"), None, false).await,
            "{}",
            t("another chat")
        );
        save_transcript(&w, "chat-1", CLEAN);
        assert!(
            !ran_here(&w, tool, Some("chat-1"), None, false).await,
            "{}",
            t("mark only")
        );
        std::fs::remove_dir_all(user_dir(&w).join("diary-touched")).unwrap();
        assert!(
            ran_here(&w, tool, Some("chat-1"), None, false).await,
            "{}",
            t("mark gone")
        );
        // A mark that cannot be read counts as set: the folder is a file.
        std::fs::write(user_dir(&w).join("diary-touched"), "").unwrap();
        assert!(
            !ran_here(&w, tool, Some("chat-1"), None, false).await,
            "{}",
            t("unreadable mark")
        );
        std::fs::remove_file(user_dir(&w).join("diary-touched")).unwrap();
        // A Diary scope: the chat key, the Diary extras project, a Diary chat's context project; no chat at all.
        for chat in ["diary-abc", "Diary", "DIARY-x"] {
            assert!(
                !ran_here(&w, tool, Some(chat), None, false).await,
                "{}",
                t(chat)
            );
        }
        for project in [
            "cowork-diary-extras",
            "cowork-chat-context-diary-x",
            "cowork-chat-context-DIARY_y",
        ] {
            assert!(
                !ran_here(&w, tool, Some(CHAT), Some(project), false).await,
                "{}",
                t(project)
            );
        }
        assert!(
            ran_here(
                &w,
                tool,
                Some(CHAT),
                Some("cowork-chat-context-diaryx"),
                false
            )
            .await,
            "{}",
            t("not a Diary project")
        );
        assert!(
            !ran_here(&w, tool, None, None, false).await,
            "{}",
            t("no chat")
        );
        assert!(
            !ran_here(&w, tool, Some(""), None, false).await,
            "{}",
            t("empty chat")
        );
    }
    // The name of a mark is the sha256 of the safe chat id (the vectors the Node side pins as well).
    save_transcript(&w, "diary-abc", CLEAN);
    mark(&w, MARK_DIARY_ABC);
    assert!(!ran_here(&w, "qa_note_read", Some("diary-abc"), None, false).await);
}

/// noevia#4670: a file tool that touches the Diary folder marks its chat before the server is asked; one beside it doesn't,
/// and a chat that can't be marked gets nothing from there. Made-up places.
#[tokio::test]
async fn a_file_tool_in_the_diary_folder_marks_the_chat_before_it_runs() {
    let folder: Arc<Mutex<Option<std::path::PathBuf>>> = Arc::default();
    let marked_at_call = Arc::new(Mutex::new(Vec::new()));
    let (seen, at_call) = (Arc::clone(&folder), Arc::clone(&marked_at_call));
    let marks = |dir: &std::path::Path| {
        std::fs::read_dir(dir.join("diary-touched")).map_or(0, |entries| entries.count())
    };
    let stub = start_stub_mcp(
        vec![
            tool_def("nc_webdav_read_file", None),
            tool_def("nc_webdav_list_directory", None),
        ],
        Arc::new(move |_name, _args, _hdrs, id| {
            let dir = seen.lock().unwrap().clone().unwrap();
            at_call.lock().unwrap().push(marks(&dir));
            StubReply::json_result(id, json!({"content": [{"type": "text", "text": "read"}]}))
        }),
    )
    .await;
    let w = McpWorld::new(&format!("notes|{}|none", stub.url), &[]).await;
    // Its Diary folder is `Diary`.
    let base = "https://cloud.example/remote.php/dav/files/qa";
    save_nextcloud_storage(&w.app, A, base, "qa", "made-up");
    let dir = user_dir(&w);
    *folder.lock().unwrap() = Some(dir.clone());
    save_transcript(&w, CHAT, CLEAN);
    let ask = |tool: &str, path: &str| {
        let x = w.exchange();
        let run = w.tool(tool, json!({ "path": path }), Some("notes"), &x);
        let mut call = w.call(A, run, None, false, Arc::new(|| false));
        // On any other turn the front refuses such a path itself (brain_path_deny.rs).
        call.local_turn = Some(true);
        tool_runner::run(call)
    };
    let text = |ended: Option<Ended>| match ended {
        Some(Ended {
            ran: Ran::Done { text, not_run, .. },
            ..
        }) => (text, not_run),
        other => panic!("not run here: {other:?}"),
    };
    // Beside it: answered here, and no mark.
    for path in ["Work/a.md", "Diary-tips.md"] {
        let got = text(ask("nc_webdav_read_file", path).await);
        assert_eq!(got, ("read".to_owned(), false), "{path}");
    }
    assert_eq!(marks(&dir), 0);
    // What the way out asks (cli_provider_routes.rs, chat_native.rs).
    let sent = js_json::JValue::Arr(history(CLEAN));
    let used = || {
        let graph = noevia_server::chat_graph::used_diary(w.dir.path(), A, CHAT);
        // The same for a chat whose earlier messages would go along.
        let along = noevia_server::chat_graph::used_diary_in(w.dir.path(), A, CHAT, &sent);
        assert_eq!(along, Some(graph));
        graph
    };
    assert!(!used());
    // In it, by another spelling, and a folder above it: marked when the server is asked.
    for (tool, path) in [
        ("nc_webdav_read_file", "Diary/a.md"),
        ("nc_webdav_read_file", "Work/../DIARY/a.md"),
        ("nc_webdav_list_directory", "/"),
    ] {
        marked_at_call.lock().unwrap().clear();
        assert_eq!(text(ask(tool, path).await).0, "read", "{path}");
        assert_eq!(*marked_at_call.lock().unwrap(), [1], "{path}");
        // It stays when the transcript is saved again, and that names no Diary tool.
        assert!(used(), "{path}");
        save_transcript(&w, CHAT, CLEAN);
        assert!(used(), "{path}");
        // From then on the chat is core's, as after a Diary tool.
        assert!(ask("nc_webdav_read_file", "Work/a.md").await.is_none());
        std::fs::remove_dir_all(dir.join("diary-touched")).unwrap();
    }
    // The mark can't be written: nothing is asked.
    std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("diary-touched")).unwrap();
    let before = stub.calls.load(Ordering::SeqCst);
    let (said, not_run) = text(ask("nc_webdav_read_file", "Diary/a.md").await);
    assert!(
        not_run && said == noevia_server::diary_place::UNMARKED,
        "{said}"
    );
    assert_eq!(stub.calls.load(Ordering::SeqCst), before);
    assert!(!text(ask("nc_webdav_read_file", "Work/a.md").await).1);
}

#[tokio::test]
async fn write_fence_grants_tenant_isolation_and_switch_off() {
    let stub = start_stub_mcp(
        vec![tool_def("qa_note_write", None)],
        Arc::new(|_name, args, _hdrs, id| {
            StubReply::json_result(
                id,
                json!({"content": [{"type": "text", "text": format!("wrote:{}", args["text"].as_str().unwrap_or(""))}]}),
            )
        }),
    )
    .await;

    let spec = format!("notes|{}|none", stub.url);
    let w = McpWorld::new(&spec, &[]).await;
    let t1 = w.turn(A, CHAT).await;
    let fence = |tok: &str| {
        Some(TurnFence {
            chat: CHAT.into(),
            token: tok.to_owned(),
            approved_at: None,
        })
    };

    // 1. Approved write inside its turn fence lands once.
    let x1 = w.exchange();
    let e = tool_runner::run(w.call(
        A,
        w.tool("qa_note_write", json!({"text": "one"}), Some("notes"), &x1),
        fence(&t1),
        false,
        Arc::new(|| false),
    ))
    .await
    .unwrap();
    assert_eq!(
        e,
        Ended {
            ran: Ran::Done {
                text: "wrote:one".into(),
                failed: false,
                not_run: false
            },
            count: true
        }
    );
    assert_eq!(stub.calls.load(Ordering::SeqCst), 1);

    // 2. Unfenced, wrong chat, no chat id, forged token, deleted chat, stopped -> 0 calls.
    for (label, chat_key, f, stop_now) in [
        ("no fence", Some(CHAT), None, false),
        ("no chat id", None, fence(&t1), false),
        (
            "wrong chat",
            Some(CHAT),
            Some(TurnFence {
                chat: "other".into(),
                token: t1.clone(),
                approved_at: None,
            }),
            false,
        ),
        (
            "forged token",
            Some(CHAT),
            Some(TurnFence {
                chat: CHAT.into(),
                token: "f".repeat(32),
                approved_at: None,
            }),
            false,
        ),
        ("stopped", Some(CHAT), fence(&t1), true),
    ] {
        let x = w.exchange();
        let mut run = w.tool("qa_note_write", json!({"text": label}), Some("notes"), &x);
        run.chat_key = chat_key.map(str::to_owned);
        let ended = tool_runner::run(w.call(A, run, f, false, Arc::new(move || stop_now))).await;
        // noevia#4159: a call that names no chat is core's, which runs it under its own fence rules.
        if chat_key.is_none() {
            assert!(ended.is_none(), "{label} is core's");
            continue;
        }
        let ended = ended.unwrap();
        assert!(!ended.count, "{label} must not be counted: {ended:?}");
    }
    assert_eq!(stub.calls.load(Ordering::SeqCst), 1);

    // 3. Grant ("Allow for this chat"): runs once, handle spent, wrong user/exchange/scope refused,
    // revoke between check and run refused (even after re-allowing).
    allow_for_chat(&w.app.approvals, A);
    let xg1 = w.exchange();
    let h1 = w.check_grant(A, &xg1).await.expect("grant handle");
    let run_g1 = w.with_grant(
        w.tool(
            "qa_note_write",
            json!({"text": "granted"}),
            Some("notes"),
            &xg1,
        ),
        &h1,
        A,
    );
    let eg1 = tool_runner::run(w.call(A, run_g1.clone(), fence(&t1), false, Arc::new(|| false)))
        .await
        .unwrap();
    assert_eq!(
        eg1,
        Ended {
            ran: Ran::Done {
                text: "wrote:granted".into(),
                failed: false,
                not_run: false
            },
            count: true
        }
    );
    assert_eq!(stub.calls.load(Ordering::SeqCst), 2);

    // Reusing the spent handle fails closed.
    let eg1_replay = tool_runner::run(w.call(A, run_g1, fence(&t1), false, Arc::new(|| false)))
        .await
        .unwrap();
    assert_eq!(eg1_replay.ran, Ran::Refused);
    assert_eq!(stub.calls.load(Ordering::SeqCst), 2);

    // Cross-tenant: account B cannot use A's grant handle.
    let xg_b = w.exchange();
    let h_a = w.check_grant(A, &xg_b).await.expect("handle for A");
    let t_b = w.turn(B, CHAT).await;
    let run_b = w.with_grant(
        w.tool(
            "qa_note_write",
            json!({"text": "cross"}),
            Some("notes"),
            &xg_b,
        ),
        &h_a,
        B,
    );
    let eg_b = tool_runner::run(w.call(B, run_b, fence(&t_b), false, Arc::new(|| false)))
        .await
        .unwrap();
    assert_eq!(eg_b.ran, Ran::Refused);
    assert_eq!(stub.calls.load(Ordering::SeqCst), 2);

    // Revoke between check and run (even when re-approved afterwards): refused.
    let xg_rev = w.exchange();
    let h_rev = w
        .check_grant(A, &xg_rev)
        .await
        .expect("handle before revoke");
    assert!(w.app.approvals.revoke(A, CHAT));
    allow_for_chat(&w.app.approvals, A);
    let run_rev = w.with_grant(
        w.tool(
            "qa_note_write",
            json!({"text": "revoked"}),
            Some("notes"),
            &xg_rev,
        ),
        &h_rev,
        A,
    );
    let eg_rev = tool_runner::run(w.call(A, run_rev, fence(&t1), false, Arc::new(|| false)))
        .await
        .unwrap();
    assert_eq!(eg_rev.ran, Ran::Refused);
    assert_eq!(stub.calls.load(Ordering::SeqCst), 2);

    // Newer turn invalidates stale token even with a fresh valid grant.
    let xg_stale = w.exchange();
    let h_stale = w.check_grant(A, &xg_stale).await.expect("fresh handle");
    let _t2 = w.turn(A, CHAT).await;
    let run_stale = w.with_grant(
        w.tool(
            "qa_note_write",
            json!({"text": "stale"}),
            Some("notes"),
            &xg_stale,
        ),
        &h_stale,
        A,
    );
    let eg_stale = tool_runner::run(w.call(A, run_stale, fence(&t1), false, Arc::new(|| false)))
        .await
        .unwrap();
    assert_eq!(eg_stale.ran, Ran::Aborted);
    assert_eq!(stub.calls.load(Ordering::SeqCst), 2);

    // 4. Switch OFF / without `mcp`: returns None (stays core's) and sends 0 calls.
    let w_off = McpWorld::new(&spec, &[("NOEVIA_RUST_TOOL_EXEC", "drive,page-save")]).await;
    let t_off = w_off.turn(A, CHAT).await;
    let x_off = w_off.exchange();
    assert!(tool_runner::run(w_off.call(
        A,
        w_off.tool(
            "qa_note_write",
            json!({"text": "off"}),
            Some("notes"),
            &x_off
        ),
        Some(TurnFence {
            chat: CHAT.into(),
            token: t_off,
            approved_at: None
        }),
        false,
        Arc::new(|| false),
    ))
    .await
    .is_none());
    assert_eq!(stub.calls.load(Ordering::SeqCst), 2);

    // 5. Target lookup with mcp-only switch: non-Drive returns Target::None; Drive write stays None (core's).
    let w_mcp_only = McpWorld::new(&spec, &[("NOEVIA_RUST_TOOL_EXEC", "mcp")]).await;
    assert_eq!(
        tool_runner::target(
            &w_mcp_only.app,
            w_mcp_only.dir.path(),
            A,
            "qa_note_write",
            "{}",
            Some(CHAT)
        )
        .await,
        Some(Target::None)
    );
    assert_eq!(
        tool_runner::target(
            &w_mcp_only.app,
            w_mcp_only.dir.path(),
            A,
            "drive_create_file",
            "{}",
            Some(CHAT)
        )
        .await,
        None
    );
}

#[tokio::test]
async fn rs425_revoke_or_newer_turn_mid_initialize_sends_zero_tools_call() {
    let stub = start_stub_mcp(
        vec![tool_def("qa_note_write", None)],
        Arc::new(|_name, _args, _hdrs, id| {
            StubReply::json_result(
                id,
                json!({"content": [{"type": "text", "text": "SHOULD NOT RUN"}]}),
            )
        }),
    )
    .await;

    let spec = format!("notes|{}|none", stub.url);
    let w = McpWorld::new(&spec, &[]).await;
    let t1 = w.turn(A, CHAT).await;

    // Case A: revoke chat grant while MCP initialize is suspended.
    allow_for_chat(&w.app.approvals, A);
    let x1 = w.exchange();
    let h1 = w.check_grant(A, &x1).await.expect("grant handle");
    let run1 = w.with_grant(
        w.tool(
            "qa_note_write",
            json!({"text": "mid-revoke"}),
            Some("notes"),
            &x1,
        ),
        &h1,
        A,
    );
    stub.pause_init.store(true, Ordering::SeqCst);
    let call1 = w.call(
        A,
        run1,
        Some(TurnFence {
            chat: CHAT.into(),
            token: t1.clone(),
            approved_at: None,
        }),
        false,
        Arc::new(|| false),
    );
    let init_seen = Arc::clone(&stub.init_seen);
    let init_release = Arc::clone(&stub.init_release);
    let task = tokio::spawn(async move { tool_runner::run(call1).await });

    tokio::time::timeout(Duration::from_secs(5), init_seen.notified())
        .await
        .expect("stub should have received initialize");
    // Revoke while initialize is suspended!
    assert!(w.app.approvals.revoke(A, CHAT));
    init_release.notify_one();

    let ended1 = task.await.unwrap().unwrap();
    assert_eq!(
        ended1,
        Ended {
            ran: Ran::Done {
                text: FENCED.to_owned(),
                failed: true,
                not_run: true,
            },
            count: false,
        }
    );
    assert!(stub.inits.load(Ordering::SeqCst) >= 2);
    assert_eq!(
        stub.calls.load(Ordering::SeqCst),
        0,
        "revoking grant during initialize must send ZERO tools/call"
    );

    // Case B: newer turn starts while MCP initialize is suspended (without revoking grant).
    allow_for_chat(&w.app.approvals, A);
    let x2 = w.exchange();
    let h2 = w.check_grant(A, &x2).await.expect("grant handle 2");
    let run2 = w.with_grant(
        w.tool(
            "qa_note_write",
            json!({"text": "mid-turn"}),
            Some("notes"),
            &x2,
        ),
        &h2,
        A,
    );
    let call2 = w.call(
        A,
        run2,
        Some(TurnFence {
            chat: CHAT.into(),
            token: t1.clone(),
            approved_at: None,
        }),
        false,
        Arc::new(|| false),
    );
    let init_seen2 = Arc::clone(&stub.init_seen);
    let init_release2 = Arc::clone(&stub.init_release);
    let task2 = tokio::spawn(async move { tool_runner::run(call2).await });

    tokio::time::timeout(Duration::from_secs(5), init_seen2.notified())
        .await
        .expect("stub should have received second initialize");
    // Start a newer turn on the same chat while initialize is suspended!
    let _t2 = w.turn(A, CHAT).await;
    init_release2.notify_one();

    let ended2 = task2.await.unwrap().unwrap();
    assert_eq!(
        ended2,
        Ended {
            ran: Ran::Done {
                text: FENCED.to_owned(),
                failed: true,
                not_run: true,
            },
            count: false,
        }
    );
    assert_eq!(
        stub.calls.load(Ordering::SeqCst),
        0,
        "newer turn during initialize must send ZERO tools/call"
    );
}

#[tokio::test]
async fn mcp_credentials_are_never_logged_or_echoed() {
    let stub = start_stub_mcp(
        vec![tool_def("qa_secret_test", None)],
        Arc::new(|_name, _args, hdrs, _id| {
            // Echo back 502 with header value in raw HTTP body to verify runner strips third-party body.
            let leaked = hdrs.get("authorization").cloned().unwrap_or_default();
            StubReply::http(502, vec![], &format!("upstream error {leaked}"))
        }),
    )
    .await;

    std::env::set_var("QA_MCP_RUNNER_SECRET_ENV", "super-secret-mcp-token-xyz");
    let spec = format!("sec|{}|bearer:QA_MCP_RUNNER_SECRET_ENV", stub.url);
    let w = McpWorld::new(&spec, &[]).await;
    let tok = w.turn(A, CHAT).await;
    let x = w.exchange();
    let ended = tool_runner::run(w.call(
        A,
        w.tool("qa_secret_test", json!({}), Some("sec"), &x),
        Some(TurnFence {
            chat: CHAT.into(),
            token: tok,
            approved_at: None,
        }),
        false,
        Arc::new(|| false),
    ))
    .await
    .unwrap();
    let Ran::Done { text, .. } = ended.ran else {
        panic!("expected Done, got {:?}", ended.ran);
    };
    assert_eq!(
        text,
        "ERROR calling qa_secret_test: tool call failed (HTTP 502)"
    );
    assert!(!text.contains("super-secret-mcp-token-xyz"));
    // Verify the bearer token actually reached the stub server header.
    let hdrs = stub.seen_headers.lock().unwrap();
    assert_eq!(
        hdrs.last()
            .and_then(|h| h.get("authorization"))
            .map(String::as_str),
        Some("Bearer super-secret-mcp-token-xyz")
    );
}

#[tokio::test]
async fn property_only_fenced_mcp_writes_execute_and_counts_match() {
    let stub = start_stub_mcp(
        vec![tool_def("qa_prop_write", None)],
        Arc::new(|_name, args, _hdrs, id| {
            StubReply::json_result(
                id,
                json!({"content": [{"type": "text", "text": format!("ok:{}", args["i"])}]}),
            )
        }),
    )
    .await;

    let spec = format!("prop|{}|none", stub.url);
    let w = McpWorld::new(&spec, &[]).await;
    let mut current_tok = w.turn(A, CHAT).await;
    let mut rng: u64 = 0x5eed_cafe_1234_5678;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let mut expected_calls = 0usize;
    for i in 0..60u64 {
        let mode = next() % 6;
        let x = w.exchange();
        let mut run = w.tool("qa_prop_write", json!({"i": i}), Some("prop"), &x);
        let (fence, stop_now, should_run) = match mode {
            0 => (
                Some(TurnFence {
                    chat: CHAT.into(),
                    token: current_tok.clone(),
                    approved_at: None,
                }),
                false,
                true,
            ),
            1 => (None, false, false),
            2 => {
                let stale = current_tok.clone();
                current_tok = w.turn(A, CHAT).await;
                (
                    Some(TurnFence {
                        chat: CHAT.into(),
                        token: stale,
                        approved_at: None,
                    }),
                    false,
                    false,
                )
            }
            3 => (
                Some(TurnFence {
                    chat: CHAT.into(),
                    token: current_tok.clone(),
                    approved_at: None,
                }),
                true,
                false,
            ),
            4 => {
                run.chat_key = None;
                (
                    Some(TurnFence {
                        chat: CHAT.into(),
                        token: current_tok.clone(),
                        approved_at: None,
                    }),
                    false,
                    false,
                )
            }
            _ => (
                Some(TurnFence {
                    chat: "other-chat".into(),
                    token: current_tok.clone(),
                    approved_at: None,
                }),
                false,
                false,
            ),
        };
        let no_chat = run.chat_key.is_none();
        let ended =
            tool_runner::run(w.call(A, run, fence, false, Arc::new(move || stop_now))).await;
        // noevia#4159: a call that names no chat is core's, which runs it under its own fence rules.
        if no_chat {
            assert!(ended.is_none(), "round {i} (mode {mode}) is core's");
            continue;
        }
        let ended = ended.unwrap();
        if should_run {
            expected_calls += 1;
            assert!(
                matches!(
                    ended,
                    Ended {
                        ran: Ran::Done {
                            failed: false,
                            not_run: false,
                            ..
                        },
                        count: true
                    }
                ),
                "round {i} should succeed: {ended:?}"
            );
        } else {
            assert!(
                !ended.count,
                "round {i} (mode {mode}) must not count: {ended:?}"
            );
        }
    }
    assert_eq!(stub.calls.load(Ordering::SeqCst), expected_calls);
}

const ISOLATED_CHILD_ENV: &str = "NOEVIA_TEST_TOOL_RUNNER_MCP_CHILD";
const CHILD_OK_MARKER: &str = "NOEVIA_TOOL_RUNNER_MCP_CHILD_OK";

/// Helper to spawn a focused child test inside this binary with isolated process env vars
/// (for OnceLock-gated switches and real OS-level stdout/stderr capture).
fn run_isolated_child(test_name: &str, envs: &[(&str, &str)]) -> std::process::Output {
    let exe = std::env::current_exe().expect("current_exe");
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["--exact", test_name, "--ignored", "--nocapture"]);
    cmd.env(ISOLATED_CHILD_ENV, test_name);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("spawn isolated child test")
}

/// Assert that an isolated child test actually executed (not 0 filtered tests) and ran to
/// completion, returning its captured `(stdout, stderr)`.
fn assert_isolated_child_passed(test_name: &str, out: &std::process::Output) -> (String, String) {
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let ok_line = format!("test {test_name} ... ok");
    let marker = format!("{CHILD_OK_MARKER}:{test_name}");
    assert!(
        out.status.success()
            && stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;")
            && stdout.contains(&ok_line)
            && stdout.contains(&marker),
        "{test_name} did not run and pass (status {:?}):\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
        out.status
    );
    (stdout, stderr)
}

#[cfg(all(feature = "rust-storage-browse", target_os = "linux"))]
#[test]
fn rs425_inprocess_storage_and_project_writes_are_fenced() {
    let out = run_isolated_child(
        "rs425_inprocess_fence_child",
        &[
            ("NOEVIA_RUST_STORAGE_TOOLS", "1"),
            ("NOEVIA_RUST_INAPP_WRITES", "1"),
            ("NOEVIA_RUST_MCP_CALLS", "1"),
        ],
    );
    let _ = assert_isolated_child_passed("rs425_inprocess_fence_child", &out);
}

#[cfg(all(feature = "rust-storage-browse", target_os = "linux"))]
#[tokio::test]
#[ignore]
async fn rs425_inprocess_fence_child() {
    if std::env::var(ISOLATED_CHILD_ENV).as_deref() != Ok("rs425_inprocess_fence_child") {
        return;
    }
    use dav_dialects::{server, Dialect, FILES_HOME, TOKEN, USER};
    use noevia_server::config::Config;

    assert!(
        noevia_server::storage_tools_call::enabled(),
        "NOEVIA_RUST_STORAGE_TOOLS=1 must be active"
    );
    assert!(
        noevia_server::inapp_writes::enabled(),
        "NOEVIA_RUST_INAPP_WRITES=1 must be active"
    );

    // 1. Start a synthetic stub internal MCP server that only answers tools/list; any HTTP
    //    tools/call must fail the test so we prove both writes ran strictly in-process.
    let stub = start_stub_mcp(
        vec![
            tool_def("storage_write_file", Some(false)),
            tool_def("project_create_file", Some(false)),
        ],
        Arc::new(|name, _args, _hdrs, id| {
            StubReply::json_result(
                id,
                json!({"isError": true, "content": [{"type": "text", "text": format!("UNEXPECTED HTTP FALLBACK for {name}")}]}),
            )
        }),
    )
    .await;

    // 2. Start synthetic WebDAV server for account A's storage_write_file tests.
    let (dav_port, dav) = server(Dialect::Files);
    {
        let mut d = dav.lock().unwrap();
        d.dirs.insert("QA".to_owned());
        d.dirs.insert("QA Diary".to_owned());
        d.seen.clear();
    }

    // 3. Seed users A & B, project p1 for B (local, no WebDAV), and WebDAV storage for A.
    let dir = tempfile::tempdir().unwrap();
    seed_users_and_chats(dir.path());
    let b_user_dir = server_projects::store::user_dir(dir.path(), B).unwrap();
    let projects_path = b_user_dir.join(server_projects::store::PROJECTS_FILE);
    std::fs::write(
        &projects_path,
        r#"{"projects":[{"id":"p1","name":"QA Proj","goal":"g","instructions":"i","pinned":false,"archived":false,"sourceFolders":[],"memories":[],"files":[],"routing":"auto","modes":["chat"],"toolboxes":["core"],"toolsMode":"auto","chats":[],"createdAt":1,"updatedAt":2}]}"#,
    )
    .unwrap();

    let data = dir.path().display().to_string();
    let spec = format!("noevia|{}|internal", stub.url);
    let mut app = App::new(
        Config::from_lookup(|k| match k {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(data.clone()),
            "PUBLIC_ORIGIN" => Some("http://127.0.0.1:8021".into()),
            "NOEVIA_START_ID" => Some(START.to_owned()),
            "NOEVIA_PROJECT_STORE_TOKEN" => Some(STORE_TOKEN.to_owned()),
            "NOEVIA_QA_ALLOW_LOOPBACK_MCP" => Some("1".to_owned()),
            "NOEVIA_RUST_MCP_CALLS" => Some("1".to_owned()),
            "NOEVIA_RUST_TURN_FENCE" => Some("1".to_owned()),
            "NOEVIA_RUST_APPROVAL_REVOKE" => Some("1".to_owned()),
            "NOEVIA_FRONT_ONLY" => Some("1".to_owned()),
            "NOEVIA_RUST_CHAT_GRANTS" => Some("1".to_owned()),
            "NOEVIA_RUST_TOOL_EXEC" => Some("drive,page-save,mcp".to_owned()),
            "MCP_SERVERS" => Some(spec.clone()),
            _ => None,
        })
        .unwrap(),
    );
    Arc::get_mut(&mut app).unwrap().storage_child =
        Some(env!("CARGO_BIN_EXE_noevia-server").into());
    assert!(
        app.extraction.is_some(),
        "extraction client must be initialized so inapp_writes executes in-process"
    );

    // Connect account A to the mock WebDAV server.
    {
        let keys =
            server_storage_reads::owner_secret::load_existing_keys(dir.path(), None).unwrap();
        let sealed = keys.seal(TOKEN, Some(A), &[4u8; 12]).unwrap();
        let base_url = format!("http://127.0.0.1:{dav_port}{FILES_HOME}");
        let w = app.writes.writer().unwrap();
        w.write(|tx| {
            tx.save_storage_connection(
                server_store::RustStorageIntegrations::owned(),
                A,
                "webdav",
                &base_url,
                "",
                "",
                USER,
                &sealed,
                "QA Diary",
                noevia_server::identity::now_ms(),
            )?;
            Ok(())
        })
        .unwrap();
    }

    // Warm discovery so `noevia` tools are in the snapshot.
    let handle = noevia_server::mcp_discovery_backend::handle(&app).unwrap();
    let snap = handle.source.discover(true).await.unwrap();
    assert!(snap.generation > 0);

    let tok_a = app
        .turn_fences
        .as_ref()
        .unwrap()
        .mint(A, CHAT, &"1".repeat(32))
        .await
        .unwrap();
    let tok_b = app
        .turn_fences
        .as_ref()
        .unwrap()
        .mint(B, CHAT, &"2".repeat(32))
        .await
        .unwrap();

    // Helper: returns a `stopped` callback that answers `false` on the 1st check (tool_runner.rs
    // pre-spawn fence check) and `true` on the 2nd check (inside mcp_call.rs AppBackend::inapp_write).
    let close_on_second_check = || -> Arc<dyn Fn() -> bool + Send + Sync> {
        let checks = Arc::new(AtomicUsize::new(0));
        Arc::new(move || checks.fetch_add(1, Ordering::SeqCst) >= 1)
    };

    // ── Part A: storage_tools_call write (`mcp_call.rs` ~664) ──────────────────────────
    // Positive control: fence stays open -> storage_write_file writes QA/open.md on WebDAV.
    let open_storage = tool_runner::run(Call {
        app: Arc::clone(&app),
        user: A.to_owned(),
        data_dir: dir.path().to_path_buf(),
        user_dir: server_projects::store::user_dir(dir.path(), A).unwrap(),
        run: ToolRun {
            project_id: None,
            name: "storage_write_file".into(),
            args: json!({"path": "QA/open.md", "content": "open-ok", "mode": "create"}).to_string(),
            allowed: vec!["storage_write_file".into()],
            routes: vec![("storage_write_file".into(), "noevia".into())],
            chat_key: Some(CHAT.into()),
            exchange_key: "ex-st-open".into(),
            edit_target: None,
            grant: None,
        },
        fence: Some(TurnFence {
            chat: CHAT.into(),
            token: tok_a.clone(),
            approved_at: None,
        }),
        held: false,
        local_turn: None,
        stopped: Arc::new(|| false),
        diary_turn: false,
        time_zone: None,
    })
    .await
    .unwrap();
    assert!(
        matches!(
            open_storage,
            Ended {
                ran: Ran::Done {
                    failed: false,
                    not_run: false,
                    ..
                },
                count: true
            }
        ),
        "positive storage_write_file should succeed: {open_storage:?}"
    );
    assert!(
        dav.lock().unwrap().files.contains_key("QA/open.md"),
        "positive storage_write_file must have written QA/open.md on WebDAV"
    );

    // Now clear DAV request log and close fence right before in-process storage write!
    dav.lock().unwrap().seen.clear();
    let fenced_storage = tool_runner::run(Call {
        app: Arc::clone(&app),
        user: A.to_owned(),
        data_dir: dir.path().to_path_buf(),
        user_dir: server_projects::store::user_dir(dir.path(), A).unwrap(),
        run: ToolRun {
            project_id: None,
            name: "storage_write_file".into(),
            args: json!({"path": "QA/fenced.md", "content": "must-not-write", "mode": "create"})
                .to_string(),
            allowed: vec!["storage_write_file".into()],
            routes: vec![("storage_write_file".into(), "noevia".into())],
            chat_key: Some(CHAT.into()),
            exchange_key: "ex-st-fenced".into(),
            edit_target: None,
            grant: None,
        },
        fence: Some(TurnFence {
            chat: CHAT.into(),
            token: tok_a,
            approved_at: None,
        }),
        held: false,
        local_turn: None,
        stopped: close_on_second_check(),
        diary_turn: false,
        time_zone: None,
    })
    .await
    .unwrap();
    assert_eq!(
        fenced_storage,
        Ended {
            ran: Ran::Done {
                text: FENCED.to_owned(),
                failed: true,
                not_run: true,
            },
            count: false,
        },
        "fenced storage_write_file must return not_run"
    );
    {
        let d = dav.lock().unwrap();
        assert!(
            !d.files.contains_key("QA/fenced.md"),
            "fenced storage_write_file must NOT create QA/fenced.md"
        );
        assert!(
            d.seen.is_empty(),
            "fenced storage_write_file must send ZERO WebDAV requests, saw: {:?}",
            d.seen
        );
    }

    // ── Part B: inapp_writes project write (`mcp_call.rs` ~689) ────────────────────────
    // Positive control: fence stays open -> project_create_file writes open.md into project p1.
    let open_proj = tool_runner::run(Call {
        app: Arc::clone(&app),
        user: B.to_owned(),
        data_dir: dir.path().to_path_buf(),
        user_dir: b_user_dir.clone(),
        run: ToolRun {
            project_id: Some("p1".into()),
            name: "project_create_file".into(),
            args: json!({"name": "open.md", "text": "hello project"}).to_string(),
            allowed: vec!["project_create_file".into()],
            routes: vec![("project_create_file".into(), "noevia".into())],
            chat_key: Some(CHAT.into()),
            exchange_key: "ex-pr-open".into(),
            edit_target: None,
            grant: None,
        },
        fence: Some(TurnFence {
            chat: CHAT.into(),
            token: tok_b.clone(),
            approved_at: None,
        }),
        held: false,
        local_turn: None,
        stopped: Arc::new(|| false),
        diary_turn: false,
        time_zone: None,
    })
    .await
    .unwrap();
    assert!(
        matches!(
            open_proj,
            Ended {
                ran: Ran::Done {
                    failed: false,
                    not_run: false,
                    ..
                },
                count: true
            }
        ),
        "positive project_create_file should succeed: {open_proj:?}"
    );
    let after_open = std::fs::read_to_string(&projects_path).unwrap();
    assert!(
        after_open.contains("open.md"),
        "positive project_create_file must have written open.md into projects.json"
    );

    // Now close fence right before in-process project write!
    let fenced_proj = tool_runner::run(Call {
        app: Arc::clone(&app),
        user: B.to_owned(),
        data_dir: dir.path().to_path_buf(),
        user_dir: b_user_dir,
        run: ToolRun {
            project_id: Some("p1".into()),
            name: "project_create_file".into(),
            args: json!({"name": "fenced.md", "text": "must-not-exist"}).to_string(),
            allowed: vec!["project_create_file".into()],
            routes: vec![("project_create_file".into(), "noevia".into())],
            chat_key: Some(CHAT.into()),
            exchange_key: "ex-pr-fenced".into(),
            edit_target: None,
            grant: None,
        },
        fence: Some(TurnFence {
            chat: CHAT.into(),
            token: tok_b,
            approved_at: None,
        }),
        held: false,
        local_turn: None,
        stopped: close_on_second_check(),
        diary_turn: false,
        time_zone: None,
    })
    .await
    .unwrap();
    assert_eq!(
        fenced_proj,
        Ended {
            ran: Ran::Done {
                text: FENCED.to_owned(),
                failed: true,
                not_run: true,
            },
            count: false,
        },
        "fenced project_create_file must return not_run"
    );
    let after_fenced = std::fs::read_to_string(&projects_path).unwrap();
    assert_eq!(
        after_fenced, after_open,
        "fenced project_create_file must leave projects.json untouched"
    );
    assert!(
        !after_fenced.contains("fenced.md"),
        "fenced project_create_file must NOT create fenced.md"
    );
    assert_eq!(
        stub.calls.load(Ordering::SeqCst),
        0,
        "neither storage_write_file nor project_create_file may fall back to HTTP tools/call"
    );
    println!("{CHILD_OK_MARKER}:rs425_inprocess_fence_child");
}

#[test]
fn startup_race_internal_mcp_bind_wait_and_post_bind_no_hang() {
    let out = run_isolated_child("startup_race_child", &[("NOEVIA_RUST_MCP_INTERNAL", "1")]);
    let _ = assert_isolated_child_passed("startup_race_child", &out);
}

#[tokio::test]
#[ignore]
async fn startup_race_child() {
    if std::env::var(ISOLATED_CHILD_ENV).as_deref() != Ok("startup_race_child") {
        return;
    }
    use noevia_server::config::Config;

    assert!(
        noevia_server::mcp_internal_server::native(),
        "NOEVIA_RUST_MCP_INTERNAL=1 must be active"
    );

    // A loopback port nothing listens on when discovery begins.
    let port = test_ports::free_port();

    std::env::set_var("MCP_INTERNAL_PORT", port.to_string());
    let dir = tempfile::tempdir().unwrap();
    seed_users_and_chats(dir.path());
    let data = dir.path().display().to_string();
    let spec = format!("noevia|http://127.0.0.1:{port}/mcp|internal");
    let mut app = App::new(
        Config::from_lookup(|k| match k {
            "NOEVIA_LEGACY_UPSTREAM" => Some("http://127.0.0.1:9".into()),
            "UI_DATA_DIR" => Some(data.clone()),
            "PUBLIC_ORIGIN" => Some("http://127.0.0.1:8021".into()),
            "NOEVIA_START_ID" => Some(START.to_owned()),
            "NOEVIA_PROJECT_STORE_TOKEN" => Some(STORE_TOKEN.to_owned()),
            "NOEVIA_QA_ALLOW_LOOPBACK_MCP" => Some("1".to_owned()),
            "NOEVIA_RUST_MCP_CALLS" => Some("1".to_owned()),
            "NOEVIA_FRONT_ONLY" => Some("1".to_owned()),
            "MCP_SERVERS" => Some(spec.clone()),
            _ => None,
        })
        .unwrap(),
    );
    // No paired Node process registers feature_context in this unit harness; clear it so
    // tools/list answers immediately without waiting the 8 s paired-boot diary settle window.
    Arc::get_mut(&mut app).unwrap().feature_context = None;

    let handle = noevia_server::mcp_discovery_backend::handle(&app).unwrap();
    let source = Arc::clone(&handle.source);

    // Kick off discovery BEFORE mcp_internal_server::start binds the port (the #3240/#3284 race).
    let discover_task = tokio::spawn(async move { source.discover(true).await });
    tokio::time::sleep(Duration::from_millis(80)).await;

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let srv_handle = noevia_server::mcp_internal_server::start(&app, stop_rx)
        .await
        .expect("mcp_internal_server::start should bind loopback port");

    let snap = tokio::time::timeout(Duration::from_secs(5), discover_task)
        .await
        .expect("discovery should wake promptly once bound")
        .unwrap()
        .unwrap();
    assert_eq!(snap.servers.len(), 1);
    assert!(
        snap.servers[0].error.is_none(),
        "pass-1 discovery must succeed with zero error after bind wait, got: {:?}",
        snap.servers[0].error
    );
    assert!(
        snap.offers.iter().any(|e| e.name == "project_list_files"),
        "pass-1 discovery must include noevia in-app tools"
    );

    // Now stop the internal MCP listener and verify a subsequent discovery failure does NOT
    // wait 5 s (proving BindState::Ready persisted via send_replace even with no receivers).
    let _ = stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), srv_handle).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let started = std::time::Instant::now();
    let snap2 = handle.source.discover(true).await.unwrap();
    let elapsed = started.elapsed();
    assert!(
        snap2.servers[0].error.is_some(),
        "expected discovery failure once internal listener stopped"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "post-bind discovery failure took {elapsed:?} (>= 2s), indicating BindState::Pending leaked!"
    );
    println!("{CHILD_OK_MARKER}:startup_race_child");
}

#[tokio::test]
async fn cross_account_session_user_never_overridden_by_arguments() {
    use base64::Engine as _;

    let nc = start_stub_mcp(
        vec![tool_def("nc_note_write", None)],
        Arc::new(|_name, _args, hdrs, id| {
            let auth = hdrs.get("authorization").cloned().unwrap_or_default();
            let uid = hdrs.get("x-cowork-user-id").cloned().unwrap_or_default();
            StubReply::json_result(
                id,
                json!({"content": [{"type": "text", "text": format!("uid={uid}|auth={auth}")}]}),
            )
        }),
    )
    .await;

    let spec = format!("nextcloud|{}|nextcloud", nc.url);
    let w = McpWorld::new(
        &spec,
        &[("MCP_NEXTCLOUD_ORIGINS", "https://cloud.example.test")],
    )
    .await;

    // Case 1: Only account B has a Nextcloud storage connection; account A has none.
    // Calling as authenticated session A while supplying B in tool arguments MUST NOT use B's creds!
    save_nextcloud_storage(
        &w.app,
        B,
        "https://cloud.example.test",
        "qa-user-b",
        "qa-secret-b",
    );
    let tok_a = w.turn(A, CHAT).await;
    let x1 = w.exchange();
    let ended1 = tool_runner::run(w.call(
        A,
        w.tool(
            "nc_note_write",
            json!({"user": B, "userId": B, "accountId": B, "owner": B, "text": "probe"}),
            Some("nextcloud"),
            &x1,
        ),
        Some(TurnFence {
            chat: CHAT.into(),
            token: tok_a.clone(),
            approved_at: None,
        }),
        false,
        Arc::new(|| false),
    ))
    .await
    .unwrap();
    let Ran::Done { text: text1, .. } = ended1.ran else {
        panic!("expected Done, got {:?}", ended1.ran);
    };
    assert!(
        text1.contains("needs your storage account"),
        "session A without Nextcloud storage must be refused even when args name B: {text1}"
    );
    assert_eq!(
        nc.calls.load(Ordering::SeqCst),
        0,
        "cross-account attempt must make 0 upstream calls"
    );

    // Case 2: Both A and B have distinct Nextcloud credentials; calling as session A with args
    // naming B must send ONLY A's credentials and A's X-Cowork-User-ID.
    save_nextcloud_storage(
        &w.app,
        A,
        "https://cloud.example.test",
        "qa-user-a",
        "qa-secret-a",
    );
    let x2 = w.exchange();
    let ended2 = tool_runner::run(w.call(
        A,
        w.tool(
            "nc_note_write",
            json!({"user": B, "userId": B, "accountId": B, "owner": B, "text": "probe2"}),
            Some("nextcloud"),
            &x2,
        ),
        Some(TurnFence {
            chat: CHAT.into(),
            token: tok_a,
            approved_at: None,
        }),
        false,
        Arc::new(|| false),
    ))
    .await
    .unwrap();
    let Ran::Done { text: text2, .. } = ended2.ran else {
        panic!("expected Done, got {:?}", ended2.ran);
    };
    let expected_a = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("qa-user-a:qa-secret-a")
    );
    let forbidden_b = base64::engine::general_purpose::STANDARD.encode("qa-user-b:qa-secret-b");
    assert_eq!(text2, format!("uid={A}|auth={expected_a}"));
    assert!(!text2.contains(B));
    assert!(!text2.contains(&forbidden_b));
    assert_eq!(nc.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn mcp_secrets_never_appear_in_stderr_stdout_or_results() {
    use base64::Engine as _;

    let out = run_isolated_child("mcp_secrets_stderr_probe_child", &[]);
    let (stdout, stderr) = assert_isolated_child_passed("mcp_secrets_stderr_probe_child", &out);
    // Confirm stderr capture genuinely received eprintln! from mcp_call.rs.
    assert!(
        stderr.contains("[mcp] refusing to forward Nextcloud credentials: origin not in MCP_NEXTCLOUD_ORIGINS"),
        "expected benign Nextcloud origin refusal on stderr to prove stderr capture works, got:\n{stderr}"
    );
    let b64_allowed =
        base64::engine::general_purpose::STANDARD.encode("qa-nc-user-777:qa-nc-secret-999");
    let b64_denied =
        base64::engine::general_purpose::STANDARD.encode("qa-nc-evil-user:qa-nc-evil-secret");
    for (stream_name, content) in [("stdout", stdout.as_str()), ("stderr", stderr.as_str())] {
        for forbidden in [
            "super-secret-mcp-token-xyz",
            "qa-nc-user-777",
            "qa-nc-secret-999",
            "qa-nc-evil-user",
            "qa-nc-evil-secret",
            b64_allowed.as_str(),
            b64_denied.as_str(),
            "Basic ",
            "Bearer ",
            "qa-debug-header-secret-888",
        ] {
            assert!(
                !content.contains(forbidden),
                "SECRET LEAK on {stream_name}: found {forbidden:?} in:\n{content}"
            );
        }
    }
}

#[tokio::test]
#[ignore]
async fn mcp_secrets_stderr_probe_child() {
    if std::env::var(ISOLATED_CHILD_ENV).as_deref() != Ok("mcp_secrets_stderr_probe_child") {
        return;
    }
    let bearer_stub = start_stub_mcp(
        vec![tool_def("qa_secret_test", None)],
        Arc::new(|_name, _args, hdrs, _id| {
            let leaked = hdrs.get("authorization").cloned().unwrap_or_default();
            StubReply::http(502, vec![], &format!("upstream error {leaked}"))
        }),
    )
    .await;
    let nc_stub = start_stub_mcp(
        vec![tool_def("nc_list", Some(true))],
        Arc::new(|_name, _args, _hdrs, id| {
            StubReply::json_result(id, json!({"content": [{"type": "text", "text": "nc-ok"}]}))
        }),
    )
    .await;

    std::env::set_var("QA_MCP_STDERR_SECRET_ENV", "super-secret-mcp-token-xyz");
    let spec = format!(
        "sec|{}|bearer:QA_MCP_STDERR_SECRET_ENV,nextcloud|{}|nextcloud",
        bearer_stub.url, nc_stub.url
    );
    let w = McpWorld::new(
        &spec,
        &[("MCP_NEXTCLOUD_ORIGINS", "https://cloud.example.test")],
    )
    .await;
    let tok = w.turn(A, CHAT).await;
    let fence = || {
        Some(TurnFence {
            chat: CHAT.into(),
            token: tok.clone(),
            approved_at: None,
        })
    };

    // 1. Bearer 502 echo
    let x1 = w.exchange();
    let e1 = tool_runner::run(w.call(
        A,
        w.tool("qa_secret_test", json!({}), Some("sec"), &x1),
        fence(),
        false,
        Arc::new(|| false),
    ))
    .await
    .unwrap();
    let Ran::Done { text: t1, .. } = e1.ran else {
        panic!("expected Done");
    };
    assert!(!t1.contains("super-secret-mcp-token-xyz"));

    // 2. Nextcloud allowed origin (exercises resolve_nextcloud_headers success path)
    save_nextcloud_storage(
        &w.app,
        A,
        "https://cloud.example.test",
        "qa-nc-user-777",
        "qa-nc-secret-999",
    );
    let x2 = w.exchange();
    let e2 = tool_runner::run(w.call(
        A,
        w.tool("nc_list", json!({}), Some("nextcloud"), &x2),
        fence(),
        false,
        Arc::new(|| false),
    ))
    .await
    .unwrap();
    let Ran::Done { text: t2, .. } = e2.ran else {
        panic!("expected Done");
    };
    assert_eq!(t2, "nc-ok");

    // 3. Nextcloud disallowed origin (exercises resolve_nextcloud_headers eprintln! refusal path)
    save_nextcloud_storage(
        &w.app,
        A,
        "https://evil.example.test",
        "qa-nc-evil-user",
        "qa-nc-evil-secret",
    );
    let x3 = w.exchange();
    let e3 = tool_runner::run(w.call(
        A,
        w.tool("nc_list", json!({}), Some("nextcloud"), &x3),
        fence(),
        false,
        Arc::new(|| false),
    ))
    .await
    .unwrap();
    let Ran::Done { text: t3, .. } = e3.ran else {
        panic!("expected Done");
    };
    assert!(t3.contains("needs your storage account"));

    // 4. Debug-print a Request carrying Nextcloud headers to stderr -> must stay redacted.
    let req = noevia_server::mcp_call::Request {
        user: A.into(),
        workspace_user: Some(A.into()),
        server: "nextcloud".into(),
        name: "nc_list".into(),
        arguments: js_json::JValue::Obj(Vec::new()),
        project: None,
        edit_target: None,
        write: false,
        nextcloud: Some(vec![(
            "Authorization".into(),
            zeroize::Zeroizing::new("Basic qa-debug-header-secret-888".into()),
        )]),
        write_fence: Some("lease-debug-999".into()),
        local_turn: None,
        time_zone: None,
    };
    eprintln!("debug-check: {req:?}");
    println!("{CHILD_OK_MARKER}:mcp_secrets_stderr_probe_child");
}
