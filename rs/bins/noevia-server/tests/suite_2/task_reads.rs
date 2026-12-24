//! sbstndalton/noevia#2257 `rust-task-reads`: the Code and Browser task reads through the whole front, with a
//! synthetic Node answering the loopback facts call. Plain TCP on 127.0.0.1; no model, no task runs.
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
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SCHEMA: &str = include_str!("../../../../crates/server-store/tests/fixtures/node-schema.sql");
const CODE: &str = "synthetic-task-code";
const ORIGIN: &str = "http://127.0.0.1:18021";
const STORE_TOKEN: &str = "synthetic-store-token-0123456789abcdef";
const START: &str = "0123456789abcdef0123456789abcdef";
const TASK: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
const DONE: &str = "33333333-3333-4333-8333-333333333333";

type Answer = Arc<Mutex<(u16, String)>>;

struct Node {
    addr: SocketAddr,
    answer: Answer,
    seen: Arc<Mutex<Vec<String>>>,
}

async fn node() -> Node {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let answer: Answer = Arc::new(Mutex::new((200, facts().to_string())));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (a, s) = (Arc::clone(&answer), Arc::clone(&seen));
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let (a, s) = (Arc::clone(&a), Arc::clone(&s));
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                loop {
                    let n = c.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    if let Some((h, b)) = text.split_once("\r\n\r\n") {
                        let want = h
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .map(|v| v.parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if b.len() >= want {
                            break;
                        }
                    }
                }
                s.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf).to_ascii_lowercase());
                let (status, text) = a.lock().unwrap().clone();
                let out = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
                let _ = c.write_all(out.as_bytes()).await;
            });
        }
    });
    Node { addr, answer, seen }
}

fn facts() -> Value {
    json!({"enabled": true, "facts": {
        "repositories": [{"id":"repo"}], "capabilities": ["read_repository"], "defaultCapabilities": ["read_repository"],
        "harnesses": [{"id":"pi","label":"pi","version":null}], "promptPreparation": [{"id":"direct"}], "sandboxed": true,
        "network": false, "networkState": "unavailable",
        "approvals": {TASK: {"id":"card-1","action":"edit_file","taskId":TASK}, OTHER: {"id":"card-2","action":"nope"}},
    }})
}

struct Front {
    _dir: tempfile::TempDir,
    data: PathBuf,
    addr: SocketAddr,
    jar: String,
    csrf: String,
    user: String,
    node: Node,
    app: Arc<noevia_server::App>,
}

async fn front(with_node: bool) -> Front {
    front_with(with_node, &[]).await
}

async fn front_with(with_node: bool, extra: &[(&'static str, &str)]) -> Front {
    let node = node().await;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let c = Connection::open(server_store::db_path(&data)).unwrap();
    c.execute_batch(SCHEMA).unwrap();
    c.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(CODE)],
    )
    .unwrap();
    let mut env: HashMap<&str, String> = HashMap::new();
    let upstream = if with_node {
        format!("http://{}", node.addr)
    } else {
        "http://127.0.0.1:9".to_owned()
    };
    env.insert("NOEVIA_LEGACY_UPSTREAM", upstream);
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.display().to_string());
    env.insert("NOEVIA_WEB_DIST", data.join("dist").display().to_string());
    env.insert("PUBLIC_ORIGIN", ORIGIN.into());
    env.insert("NOEVIA_START_ID", START.into());
    env.insert("NOEVIA_FEATURE_NATIVE_CLIENT_AUTH", "true".into());
    env.insert("TRUST_PROXY", "true".into());
    env.insert("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.into());
    // Area cw: the Code flag is the front's own (features.codeHarness, read here); Node is not asked.
    env.insert("NOEVIA_FEATURE_CODE_HARNESS", "true".into());
    for (k, v) in extra {
        env.insert(k, (*v).to_owned());
    }
    let mut app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    Arc::get_mut(&mut app).unwrap().storage_child =
        Some(env!("CARGO_BIN_EXE_noevia-server").into());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    let setup = format!(
        r#"{{"setupCode":"{CODE}","username":"owner","password":"synthetic task password","diaryEnabled":false}}"#
    );
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("POST /api/setup/complete HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{setup}", setup.len());
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("HTTP/1.1 201"), "{text}");
    let cookies: Vec<String> = text
        .lines()
        .filter_map(|l| {
            l.strip_prefix("set-cookie: ")
                .map(|v| v.split(';').next().unwrap().to_string())
        })
        .collect();
    let csrf = cookies[1].split_once('=').unwrap().1.to_string();
    let jar = cookies.join("; ");
    let user: String = c
        .query_row("SELECT id FROM users", [], |r| r.get(0))
        .unwrap();
    let f = Front {
        _dir: dir,
        data,
        addr,
        jar,
        csrf,
        user,
        node,
        app,
    };
    let home = f.data.join("users").join(&f.user);
    std::fs::create_dir_all(home.join("jobs")).unwrap();
    let project = |id: &str, name: &str| {
        format!(
            r#"{{"id":"{id}","name":"{name}","goal":"g","instructions":"i","pinned":false,"archived":false,"sourceFolders":[],"memories":[],"files":[],"routing":"auto","modes":["chat"],"toolboxes":["core"],"toolsMode":"auto","chats":[],"createdAt":1,"updatedAt":2}}"#
        )
    };
    std::fs::write(
        home.join("projects.json"),
        format!(
            r#"{{"projects":[{},{},{}]}}"#,
            project("p1", "Alpha"),
            project("p2", "Beta"),
            project("cowork-diary-extras", "Internal")
        ),
    )
    .unwrap();
    f.journal(TASK, "code", "p1", &["job.started", "approval.requested"]);
    f.journal(OTHER, "code", "cowork-diary-extras", &["job.started"]);
    f.journal(DONE, "code", "p2", &["job.started", "job.completed"]);
    f
}

impl Front {
    fn journal(&self, id: &str, kind: &str, project: &str, events: &[&str]) {
        self.journal_at(1000, id, kind, project, events);
    }
    /// A journal whose task was created at `at`.
    fn journal_at(&self, at: usize, id: &str, kind: &str, project: &str, events: &[&str]) {
        let mut text = format!(
            r#"{{"job":"{id}","seq":1,"type":"job.created","at":{at},"data":{{"kind":"{kind}","projectId":"{project}","capabilities":["read_repository"]}}}}"#
        );
        text.push('\n');
        text.push_str(&format!(r#"{{"job":"{id}","seq":2,"type":"checkpoint.created","at":{},"data":{{"task":"Synthetic task","domains":["x.test"]}}}}"#, at + 1));
        text.push('\n');
        for (i, e) in events.iter().enumerate() {
            text.push_str(&format!(
                r#"{{"job":"{id}","seq":{},"type":"{e}","at":{},"data":{{}}}}"#,
                i + 3,
                at + 2 + i
            ));
            text.push('\n');
        }
        std::fs::write(
            self.data
                .join("users")
                .join(&self.user)
                .join("jobs")
                .join(format!("{id}.jsonl")),
            text,
        )
        .unwrap();
    }
    fn set_role(&self, role: &str) {
        let c = Connection::open(server_store::db_path(&self.data)).unwrap();
        c.execute("UPDATE users SET role=?1", [role]).unwrap();
    }
    async fn call(&self, method: &str, path: &str) -> (u16, Value) {
        call(self.addr, method, path, &self.jar, &self.csrf).await
    }
    /// A native-client access token (`nva_…`) for this account, as device-auth.cjs stores one.
    fn device_token(&self) -> String {
        const TOKEN: &str = "nva_synthetic-task-reads-device-0001";
        let c = Connection::open(server_store::db_path(&self.data)).unwrap();
        let now = noevia_server::identity::now_ms();
        c.execute(
            "INSERT OR IGNORE INTO device_grants VALUES('g-task',?3,'Synthetic client',?1,?1,?2,'ip','ua')",
            (now, now + 86_400_000, &self.user),
        )
        .unwrap();
        c.execute(
            "INSERT OR IGNORE INTO device_tokens VALUES(?1,'g-task','access',?2,?3,NULL,NULL)",
            (server_auth::js::digest(TOKEN), now, now + 3_600_000),
        )
        .unwrap();
        TOKEN.to_owned()
    }
    /// One request with only `headers` (no session cookie, no CSRF).
    async fn bare(&self, method: &str, path: &str, headers: &str) -> (u16, Value) {
        let mut s = TcpStream::connect(self.addr).await.unwrap();
        let req = format!("{method} {path} HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\n{headers}content-length: 0\r\n\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out).into_owned();
        let status = text.split(' ').nth(1).unwrap().parse().unwrap();
        let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }
    fn set_node(&self, status: u16, body: Value) {
        *self.node.answer.lock().unwrap() = (status, body.to_string());
    }
}

async fn call(addr: SocketAddr, method: &str, path: &str, jar: &str, csrf: &str) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!("{method} {path} HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncookie: {jar}\r\nx-csrf-token: {csrf}\r\ncontent-length: 0\r\n\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let status = text.split(' ').nth(1).unwrap().parse().unwrap();
    let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn the_active_list_is_the_front_s_own_and_node_is_not_asked() {
    // Area cw: the front runs every Code task, so the list is its own service's: the waiting task a
    // previous process left is recovered as interrupted (as Node's recovery did), so nothing is live.
    let f = front(true).await;
    let (s, v) = f.call("GET", "/api/code/active").await;
    assert_eq!((s, &v), (200, &json!({"tasks": [], "total": 0})));
    assert!(f.node.seen.lock().unwrap().is_empty(), "Node asked");
    // Other methods: core's 405, past the flag and the role.
    assert_eq!(f.call("POST", "/api/code/active").await.0, 405);
}

#[tokio::test]
async fn a_projects_state_and_task_are_the_front_s_and_keep_tenant_scope() {
    let f = front(true).await;
    let (s, v) = f.call("GET", "/api/projects/p1/code").await;
    assert_eq!(s, 200, "{v}");
    for key in [
        "repositories",
        "capabilities",
        "defaultCapabilities",
        "harnesses",
        "promptPreparation",
        "sandboxed",
        "network",
        "networkState",
        "tasks",
    ] {
        assert!(v.get(key).is_some(), "{key}: {v}");
    }
    assert!(v.get("approvals").is_none(), "no card map in the answer");
    assert_eq!(v["networkState"], "unconfigured", "no egress proxy here");
    assert_eq!(v["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(v["tasks"][0]["status"], "interrupted", "{v}");
    assert_eq!(v["tasks"][0]["approval"], Value::Null);
    let (s, v) = f
        .call("GET", &format!("/api/projects/p1/code/{TASK}"))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["task"], "Synthetic task");
    assert_eq!(v["status"], "interrupted");
    // Another project's task, a missing one and a missing project.
    let (s, v) = f
        .call("GET", &format!("/api/projects/p2/code/{TASK}"))
        .await;
    assert_eq!((s, v["error"].as_str()), (404, Some("Task not found")));
    let (s, v) = f
        .call(
            "GET",
            "/api/projects/p1/code/44444444-4444-4444-8444-444444444444",
        )
        .await;
    assert_eq!((s, v["error"].as_str()), (404, Some("Task not found")));
    let (s, v) = f.call("GET", "/api/projects/nope/code").await;
    assert_eq!((s, v["error"].as_str()), (404, Some("project not found")));
    // A malformed project id is the 500 Node's decodeURIComponent gave.
    assert_eq!(f.call("GET", "/api/projects/%ZZ/code").await.0, 500);
    // None of it asked Node.
    assert!(f.node.seen.lock().unwrap().is_empty(), "Node asked");
    // A browser read (Node's facts, as before) does not show a code task, nor a missing project.
    let (s, v) = f
        .call("GET", &format!("/api/projects/nope/browser/{TASK}"))
        .await;
    assert_eq!((s, v["error"].as_str()), (404, Some("project not found")));
    let (s, v) = f
        .call("GET", &format!("/api/projects/p1/browser/{TASK}"))
        .await;
    assert_eq!((s, v["error"].as_str()), (404, Some("Task not found")));
}

#[tokio::test]
async fn the_browser_state_lists_browser_tasks_only() {
    let f = front(true).await;
    let id = "55555555-5555-4555-8555-555555555555";
    f.journal(id, "browser", "p1", &["job.started"]);
    f.set_node(200, json!({"enabled": true, "facts": {"capabilities":["open_browser"],"network":true,"networkState":"ready","approvals":{id:{"id":"b1","action":"click"}}}}));
    let (s, v) = f.call("GET", "/api/projects/p1/browser").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["capabilities"][0], "open_browser");
    assert_eq!(v["tasks"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["tasks"][0]["id"], id);
    assert_eq!(v["tasks"][0]["domains"][0], "x.test");
    assert_eq!(v["tasks"][0]["approval"]["id"], "b1");
    assert_eq!(
        f.call("GET", &format!("/api/projects/p1/browser/{id}"))
            .await
            .1["approval"]["id"],
        "b1"
    );
}

#[tokio::test]
async fn the_flag_comes_first_then_the_role_and_a_signed_out_read_never_reaches_node() {
    let f = front(true).await;
    // Signed out and a bad session: the gate, before anything.
    let before = f.node.seen.lock().unwrap().len();
    assert_eq!(
        call(f.addr, "GET", "/api/code/active", "x=y", "t").await.0,
        401
    );
    assert_eq!(
        call(f.addr, "GET", "/api/projects/p1/code", "x=y", "t")
            .await
            .0,
        401
    );
    assert_eq!(f.node.seen.lock().unwrap().len(), before);
    // A member: 403 for the account-wide list. Code's flag is the front's own (Node not asked); Browser's
    // is Node's answer, and the question says it is not an administrator. (A member's project Code reads
    // are theirs: a_member_reads_their_own_code_panel_and_tasks_but_never_acts.)
    f.set_role("member");
    let (s, v) = f.call("GET", "/api/code/active").await;
    assert_eq!(
        (s, v["error"].as_str()),
        (403, Some("Administrator required"))
    );
    assert_eq!(
        f.node.seen.lock().unwrap().len(),
        before,
        "Node asked for Code"
    );
    f.set_node(200, json!({"enabled": true}));
    let (s, v) = f.call("GET", "/api/projects/p1/browser").await;
    assert_eq!(
        (s, v["error"].as_str()),
        (403, Some("Administrator required"))
    );
    assert!(f
        .node
        .seen
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .contains("\"admin\":false"));
    // Browser off: 404 for everyone, in its words.
    f.set_node(200, json!({"enabled": false}));
    let (s, v) = f.call("GET", "/api/projects/nope/browser").await;
    assert_eq!(
        (s, v["error"].as_str()),
        (404, Some("Browser mode is not enabled on this server."))
    );
}

#[tokio::test]
async fn no_usable_answer_from_node_is_a_503_never_a_list_without_its_approvals() {
    // Browser reads still take Node's facts (its approval cards live there).
    let f = front(true).await;
    for (status, body) in [
        (404, json!({"error": "Not found"})),
        (503, json!({"error": "Task facts are unavailable."})),
        (200, json!({"enabled": true})),
        (200, json!({"nothing": 1})),
    ] {
        f.set_node(status, body.clone());
        let (s, _) = f.call("GET", "/api/projects/p1/browser").await;
        assert_eq!(s, 503, "{status} {body}");
    }
    // Area cw: with no Node at all, the Code reads still answer (the front's own).
    let absent = front(false).await;
    let (s, v) = absent.call("GET", "/api/code/active").await;
    assert_eq!((s, &v), (200, &json!({"tasks": [], "total": 0})));
    assert_eq!(absent.call("GET", "/api/projects/p1/code").await.0, 200);
    let (s, v) = absent.call("GET", "/api/projects/p1/browser").await;
    assert_eq!(s, 503);
    assert!(v["error"].as_str().unwrap().contains("unavailable"));
}

#[tokio::test]
async fn the_browser_writes_stay_with_node_and_the_code_actions_are_the_front_s() {
    let f = front(false).await;
    for (m, p) in [
        ("POST", "/api/projects/p1/browser".to_owned()),
        ("POST", format!("/api/projects/p1/browser/{TASK}/act")),
    ] {
        assert_eq!(
            f.call(m, &p).await.0,
            502,
            "{m} {p}: goes to Node, absent here"
        );
    }
    // Area cw: core has no Code routes; the front answers every Code action itself.
    for (m, p) in [
        ("POST", "/api/projects/p1/code".to_owned()),
        ("POST", format!("/api/projects/p1/code/{TASK}/approve")),
        ("POST", format!("/api/projects/p1/code/{TASK}/cancel")),
        ("GET", format!("/api/projects/p1/code/{TASK}/approve")),
    ] {
        assert_ne!(f.call(m, &p).await.0, 502, "{m} {p}: the front's");
    }
}

/// noevia-rs#865 (the server half of noevia-web#218): every role against the Code view. Signed out is the
/// gate's 401; a member reads their own project's panel and tasks (200) and is refused every start,
/// approval and cancel (403) and the account-wide list; an administrator reads and acts.
#[tokio::test]
async fn a_member_reads_their_own_code_panel_and_tasks_but_never_acts() {
    let f = front(false).await;
    let panel = "/api/projects/p1/code".to_owned();
    let task = format!("/api/projects/p1/code/{TASK}");
    let writes = [
        ("POST", panel.clone()),
        ("POST", format!("{task}/approve")),
        ("POST", format!("{task}/cancel")),
    ];
    // Signed out: 401 on every read and write.
    for (m, p) in [("GET", &panel), ("GET", &task)]
        .into_iter()
        .chain(writes.iter().map(|(m, p)| (*m, p)))
    {
        assert_eq!(call(f.addr, m, p, "x=y", "t").await.0, 401, "{m} {p}");
    }
    // The administrator's answers, then the same reads as a member.
    let (s, admin_panel) = f.call("GET", &panel).await;
    assert_eq!(s, 200, "{admin_panel}");
    let (s, admin_task) = f.call("GET", &task).await;
    assert_eq!(s, 200, "{admin_task}");
    for (m, p) in &writes {
        let (s, v) = f.call(m, p).await;
        assert_ne!(s, 403, "{m} {p}: an administrator acts: {v}");
    }
    f.set_role("member");
    let (s, v) = f.call("GET", &panel).await;
    assert_eq!((s, &v), (200, &admin_panel), "the member's panel");
    assert_eq!(v["tasks"][0]["task"], "Synthetic task");
    assert!(v.get("approvals").is_none(), "{v}");
    let (s, v) = f.call("GET", &task).await;
    assert_eq!((s, &v), (200, &admin_task), "the member's task");
    // Still their own projects only: another's task, a missing project, a malformed id.
    let (s, v) = f
        .call("GET", &format!("/api/projects/p2/code/{TASK}"))
        .await;
    assert_eq!((s, v["error"].as_str()), (404, Some("Task not found")));
    let (s, v) = f.call("GET", "/api/projects/nope/code").await;
    assert_eq!((s, v["error"].as_str()), (404, Some("project not found")));
    // Every write: 403, before the body or the task is looked at.
    for (m, p) in &writes {
        let (s, v) = f.call(m, p).await;
        assert_eq!(
            (s, v["error"].as_str()),
            (403, Some("Administrator required")),
            "{m} {p}"
        );
    }
    // Neither the account-wide list nor any other method on a read path is a member's.
    for (m, p) in [
        ("GET", "/api/code/active".to_owned()),
        ("POST", "/api/code/active".to_owned()),
        ("PUT", panel.clone()),
        ("DELETE", task.clone()),
    ] {
        let (s, v) = f.call(m, &p).await;
        assert_eq!(
            (s, v["error"].as_str()),
            (403, Some("Administrator required")),
            "{m} {p}"
        );
    }
}

/// noevia-rs#865 review R1: a native-client (device) token is never a Code reader, whatever the account's
/// role. identity.rs gives every device identity the member role, so the read rule checks the credential
/// too: a signed-in browser session is required, and the answer is the administrator 403 it always was.
#[tokio::test]
async fn a_device_token_never_reads_code_even_for_an_administrator_account() {
    let f = front(false).await;
    let bearer = format!("authorization: Bearer {}\r\n", f.device_token());
    let reads = [
        "/api/projects/p1/code".to_owned(),
        format!("/api/projects/p1/code/{TASK}"),
    ];
    for role in ["admin", "member"] {
        f.set_role(role);
        for p in &reads {
            for m in ["GET", "HEAD"] {
                let (s, v) = f.bare(m, p, &bearer).await;
                assert_eq!(s, 403, "{role} device {m} {p}: {v}");
                if m == "GET" {
                    assert_eq!(v["error"], "Administrator required", "{role} {p}");
                }
            }
        }
        for p in [
            "/api/projects/p1/code".to_owned(),
            format!("/api/projects/p1/code/{TASK}/approve"),
            format!("/api/projects/p1/code/{TASK}/cancel"),
        ] {
            assert_eq!(
                f.bare("POST", &p, &bearer).await.0,
                403,
                "{role} device POST {p}"
            );
        }
    }
    // The same account in a browser session, as a member: their own project reads.
    f.set_role("member");
    for p in &reads {
        let (s, v) = f.call("GET", p).await;
        assert_eq!(s, 200, "browser member {p}: {v}");
    }
}

/// noevia-rs#865 review R5: a member's request variants (HEAD, a trailing slash, dot-segments, an encoded
/// slash, an encoded path letter) never read another project, never act, and never get past the rule.
#[tokio::test]
async fn a_members_path_variants_never_read_another_project_or_act() {
    let f = front(false).await;
    f.set_role("member");
    let ok = |s: u16| (200..300).contains(&s);
    // HEAD is GET without a body: their own project only.
    assert_eq!(f.call("HEAD", "/api/projects/p1/code").await.0, 200);
    assert_eq!(
        f.call("HEAD", &format!("/api/projects/p2/code/{TASK}"))
            .await
            .0,
        404,
        "another project's task"
    );
    assert_eq!(f.call("HEAD", "/api/projects/nope/code").await.0, 404);
    // Dot-segments are resolved before routing: the answer is that of the resolved path.
    let (s, v) = f.call("GET", "/api/projects/nope/../p1/code").await;
    assert_eq!(s, 200, "resolves to their own p1: {v}");
    let (s, v) = f
        .call(
            "GET",
            &format!("/api/projects/p1/code/../../p2/code/{TASK}"),
        )
        .await;
    assert_eq!((s, v["error"].as_str()), (404, Some("Task not found")));
    // Reads the Code rule does not name are no Code read at all, and never a task list.
    for p in [
        "/api/projects/p1/code/".to_owned(),
        format!("/api/projects/p1/code/{TASK}/"),
        "/api/projects/p1/%63ode".to_owned(),
        format!("/api/projects/p1/%63ode/{TASK}"),
        "/api/projects/p1%2F..%2Fp2/code".to_owned(),
        format!("/api/projects/p2%2F..%2Fp1/code/{TASK}"),
    ] {
        let (s, v) = f.call("GET", &p).await;
        assert!(
            !ok(s) || v.get("tasks").is_none() && v.get("task").is_none(),
            "GET {p}: {s} {v}"
        );
        assert!(!v.to_string().contains("Synthetic task"), "GET {p}: {v}");
        if p.contains("%2F") {
            assert_eq!(
                (s, v["error"].as_str()),
                (404, Some("project not found")),
                "{p}"
            );
        }
    }
    // No variant acts: every write is refused or never reaches the Code service.
    for p in [
        "/api/projects/p1/code/".to_owned(),
        "/api/projects/p1/%63ode".to_owned(),
        "/api/projects/p1%2Fcode/code".to_owned(),
        format!("/api/projects/p1/code/x/../{TASK}/approve"),
        format!("/api/projects/p1/code/{TASK}/x/../cancel"),
        format!("/api/projects/p1/code/{TASK}/approve/"),
        format!("/api/projects/p1/%63ode/{TASK}/cancel"),
    ] {
        let (s, v) = f.call("POST", &p).await;
        assert!(!ok(s), "POST {p}: {s} {v}");
        if !p.contains("%63ode") && !p.ends_with('/') {
            assert_eq!(
                (s, v["error"].as_str()),
                (403, Some("Administrator required")),
                "POST {p}"
            );
        }
    }
    // The task is untouched: still the interrupted one, no decision recorded.
    let (s, v) = f
        .call("GET", &format!("/api/projects/p1/code/{TASK}"))
        .await;
    assert_eq!((s, v["status"].as_str()), (200, Some("interrupted")), "{v}");
}

/// `work` is in the answer for one task, a member's too, and not in the project's list.
#[tokio::test]
async fn one_task_s_answer_carries_its_work_in_numbers_and_the_list_does_not() {
    let f = front(false).await;
    f.journal(
        DONE,
        "code",
        "p2",
        &["job.started", "tool.started", "job.completed"],
    );
    for role in ["admin", "member"] {
        f.set_role(role);
        let (s, v) = f
            .call("GET", &format!("/api/projects/p2/code/{DONE}"))
            .await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(
            v["work"],
            json!({"total": 1, "steps": [{"from": 1003, "to": null, "failed": null, "files": null, "lines": null}]}),
            "{role}"
        );
        let (_, list) = f.call("GET", "/api/projects/p2/code").await;
        assert!(list["tasks"][0].get("work").is_none(), "{list}");
    }
}

/// `git` in `cwd`, with nothing of the machine's own settings.
fn git(cwd: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=QA", "-c", "user.email=qa@example.test"])
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

const OUTSIDE: &str = "qa-text-outside-the-change";

impl Front {
    /// A repository where the task changed one line of `app.txt`, beside a file it never touched, a commit made
    /// after the task and a file that is not committed; and the task's workspace record with `status`.
    fn changed(&self, id: &str, status: &str) {
        let repo = self.data.join(format!("repo-{id}"));
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("app.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(repo.join("private.txt"), OUTSIDE).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "base"]);
        let base = git(&repo, &["rev-parse", "HEAD"]);
        std::fs::write(repo.join("app.txt"), "one\n2\nthree\n").unwrap();
        git(&repo, &["commit", "-qam", "task"]);
        let head = git(&repo, &["rev-parse", "HEAD"]);
        std::fs::write(repo.join("later.txt"), OUTSIDE).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "later"]);
        std::fs::write(repo.join("loose.txt"), OUTSIDE).unwrap();
        let dir = self
            .data
            .join("users")
            .join(&self.user)
            .join("code-workspaces");
        std::fs::create_dir_all(&dir).unwrap();
        let record = json!({"taskId": id, "repo": repo, "branch": "task/qa", "status": status, "baseSha": base, "headSha": head});
        std::fs::write(dir.join(format!("{id}.json")), record.to_string()).unwrap();
    }
    /// Another administrator with a browser session of their own: the cookie line and the account.
    fn another_account(&self) -> String {
        let c = Connection::open(server_store::db_path(&self.data)).unwrap();
        let now = noevia_server::identity::now_ms();
        c.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES('cccccccc-cccc-4ccc-8ccc-cccccccccccc','other','other','Synthetic','admin','x','cccccccc-cccc-4ccc-8ccc-cccccccccccc',1,1)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO sessions VALUES(?1,'cccccccc-cccc-4ccc-8ccc-cccccccccccc',?2,?3,?3,?4,'ua','127.0.0.1')",
            (
                server_auth::js::digest("qa-other-token"),
                server_auth::js::digest("csrf"),
                now,
                now + 86_400_000,
            ),
        )
        .unwrap();
        let name = self.jar.split('=').next().unwrap();
        format!("{name}=qa-other-token")
    }
    /// The Diary lock of this account, on.
    fn lock_diary(&self) {
        let now = noevia_server::identity::now_ms();
        let lock = json!({"version": 3, "taint": {"tainted": true, "firstTaintedAtMs": now - 60_000,
            "lastReadAtMs": now - 60_000, "minClearAtMs": now + 86_400_000, "lastGrantId": "g", "lastTokenId": "t", "clearedAtMs": null}});
        std::fs::write(
            self.data
                .join("users")
                .join(&self.user)
                .join("hermes-diary-tainted.json"),
            lock.to_string(),
        )
        .unwrap();
    }
    /// Only Novie's key locked, not the account (the lock file's version 4, as novie_screen.rs writes it).
    fn lock_her_key(&self) {
        use std::os::unix::fs::PermissionsExt;
        let (now, token) = (noevia_server::identity::now_ms(), "a".repeat(32));
        let times = |on: bool| {
            let at = if on { now - 60_000 } else { 0 };
            json!({"tainted": on, "firstTaintedAtMs": at, "lastReadAtMs": at, "minClearAtMs": at,
                "lastGrantId": null, "clearedAtMs": null})
        };
        let mut account = times(false);
        account["lastTokenId"] = Value::Null;
        account["migratedFromV3"] = false.into();
        let mut one = times(true);
        one["tokenId"] = token.clone().into();
        one["labelSnapshot"] = "novie".into();
        one["readCount"] = 1.into();
        let file = self
            .data
            .join("users")
            .join(&self.user)
            .join("hermes-diary-tainted.json");
        let doc = json!({"version": 4, "accountTaint": account, "tokens": {token: one}, "sessionLineages": {}});
        std::fs::write(&file, doc.to_string()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn ids(v: &Value) -> Vec<&str> {
    v["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect()
}

/// The Code tab's list: finished tasks of every project of the account, never the internal project, never a
/// Browser task, never a damaged journal. A member reads the same rows; a device token and a signed-out caller none.
#[tokio::test]
async fn the_code_list_has_finished_tasks_of_all_own_projects_and_nothing_else() {
    let f = front(false).await;
    let browser = "55555555-5555-4555-8555-555555555555";
    let broken = "66666666-6666-4666-8666-666666666666";
    f.journal(browser, "browser", "p1", &["job.started", "job.completed"]);
    let jobs = f.data.join("users").join(&f.user).join("jobs");
    std::fs::write(jobs.join(format!("{broken}.jsonl")), "not json\n").unwrap();
    let (s, admin) = f.call("GET", "/api/code/tasks").await;
    assert_eq!(s, 200, "{admin}");
    let mut seen = ids(&admin);
    seen.sort_unstable();
    assert_eq!(seen, [TASK, DONE], "{admin}");
    assert_eq!(admin["total"], 2);
    let done = admin["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == DONE)
        .unwrap();
    assert_eq!(done["projectId"], "p2");
    assert_eq!(done["projectName"], "Beta");
    assert_eq!(done["title"], "Synthetic task");
    assert_eq!(done["status"], "completed");
    f.set_role("member");
    let (s, v) = f.call("GET", "/api/code/tasks").await;
    assert_eq!((s, &v), (200, &admin), "a member: the same rows");
    assert_eq!(f.call("GET", "/api/code/active").await.0, 403, "as before");
    let bearer = format!("authorization: Bearer {}\r\n", f.device_token());
    for role in ["admin", "member"] {
        f.set_role(role);
        assert_eq!(f.bare("GET", "/api/code/tasks", &bearer).await.0, 403);
    }
    assert_eq!(
        call(f.addr, "GET", "/api/code/tasks", "x=y", "t").await.0,
        401
    );
}

/// 200 rows of more than 200, with the real total: the newest finished tasks in order, and before them the
/// unfinished ones, however old, so a long history never pushes out a task that still runs.
#[tokio::test]
async fn the_code_list_keeps_unfinished_tasks_first_then_the_newest_and_stops_at_200() {
    let f = front(false).await;
    let done = |n: usize| format!("77777777-7777-4777-8777-{n:012}");
    let runs = |n: usize| format!("88888888-8888-4888-8888-{n:012}");
    // The first read recovers what an earlier process left (TASK ends as interrupted). A task journaled after it is
    // this process's and stays unfinished.
    assert_eq!(f.call("GET", "/api/code/tasks").await.1["total"], 2);
    // Created at 10_000, 10_100, ... in an order that is neither the ids' nor its reverse.
    let when = |n: usize| 10_000 + 100 * ((n * 7) % 205);
    for n in 0..205 {
        f.journal_at(
            when(n),
            &done(n),
            "code",
            "p1",
            &["job.started", "job.completed"],
        );
    }
    // Older than every one of them.
    f.journal_at(5_000, &runs(1), "code", "p2", &["job.started"]);
    f.journal_at(6_000, &runs(2), "code", "p1", &["job.started"]);
    let (s, v) = f.call("GET", "/api/code/tasks").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["total"], 209);
    let mut newest: Vec<usize> = (0..205).collect();
    newest.sort_by_key(|n| std::cmp::Reverse(when(*n)));
    let want: Vec<String> = [runs(2), runs(1)]
        .into_iter()
        .chain(newest.into_iter().map(done))
        .take(200)
        .collect();
    assert_eq!(ids(&v), want);
}

/// Two reads of changes at once, one more is refused; the limit is one App's own.
#[tokio::test]
async fn a_third_read_of_changes_at_once_is_refused_and_only_there() {
    let (busy, other) = (front(false).await, front(false).await);
    let path = format!("/api/projects/p2/code/{DONE}/changes");
    let one = Arc::clone(&busy.app.code_changes_reads).try_acquire_owned();
    assert_eq!(busy.call("GET", &path).await.0, 200, "the second");
    let two = Arc::clone(&busy.app.code_changes_reads).try_acquire_owned();
    assert!(one.is_ok() && two.is_ok());
    assert_eq!(busy.call("GET", &path).await.0, 503, "the third");
    assert_eq!(other.call("GET", &path).await.0, 200, "another App");
    drop(one);
    assert_eq!(busy.call("GET", &path).await.0, 200, "free again");
}

/// Only the lines the task changed: not a file beside them, not a later commit, not a loose file, no path of
/// this machine. And nothing for a member, a device token or a signed-out caller.
#[tokio::test]
async fn a_tasks_changes_are_only_its_own_and_only_an_administrators() {
    let f = front(false).await;
    f.changed(DONE, "released");
    let path = format!("/api/projects/p2/code/{DONE}/changes");
    let (s, v) = f.call("GET", &path).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["available"], true, "{v}");
    assert_eq!(v["truncated"], false);
    let files = v["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{v}");
    assert_eq!(files[0]["path"], "app.txt");
    assert_eq!(files[0]["truncated"], false);
    let patch = files[0]["patch"].as_str().unwrap();
    assert!(patch.contains("\n-two\n+2\n"), "{patch}");
    let whole = v.to_string();
    for hidden in [OUTSIDE, "private.txt", "later.txt", "loose.txt", "repo-"] {
        assert!(!whole.contains(hidden), "{hidden}: {v}");
    }
    // Under another project, in a project that is not there, and a task that is not there.
    for (p, words) in [
        (
            format!("/api/projects/p1/code/{DONE}/changes"),
            "Task not found",
        ),
        (
            format!("/api/projects/nope/code/{DONE}/changes"),
            "project not found",
        ),
        (
            "/api/projects/p2/code/44444444-4444-4444-8444-444444444444/changes".to_owned(),
            "Task not found",
        ),
    ] {
        let (s, v) = f.call("GET", &p).await;
        assert_eq!((s, v["error"].as_str()), (404, Some(words)), "{p}");
    }
    let bearer = format!("authorization: Bearer {}\r\n", f.device_token());
    assert_eq!(f.bare("GET", &path, &bearer).await.0, 403);
    assert_eq!(call(f.addr, "GET", &path, "x=y", "t").await.0, 401);
    f.set_role("member");
    let (s, v) = f.call("GET", &path).await;
    assert_eq!(
        (s, v["error"].as_str()),
        (403, Some("Administrator required"))
    );
    assert_eq!(f.bare("GET", &path, &bearer).await.0, 403);
}

/// The project the app keeps for itself is no more readable here than in the list.
#[tokio::test]
async fn the_internal_projects_task_shows_no_changes() {
    let f = front(false).await;
    f.changed(OTHER, "released");
    let (s, v) = f
        .call(
            "GET",
            &format!("/api/projects/cowork-diary-extras/code/{OTHER}/changes"),
        )
        .await;
    assert_eq!((s, v["error"].as_str()), (404, Some("project not found")));
}

/// A task whose change cannot be shown says why with a code, not with a failure.
#[tokio::test]
async fn a_task_without_a_readable_change_says_so() {
    let f = front(false).await;
    let path = format!("/api/projects/p2/code/{DONE}/changes");
    let (s, v) = f.call("GET", &path).await;
    assert_eq!(
        (s, &v),
        (200, &json!({"available": false, "code": "no_workspace"}))
    );
    f.changed(DONE, "failed");
    let (s, v) = f.call("GET", &path).await;
    assert_eq!(
        (s, &v),
        (200, &json!({"available": false, "code": "not_released"}))
    );
}

/// Another administrator of the same server: neither the list nor a task's changes cross accounts, also not
/// when both have a project with the same id.
#[tokio::test]
async fn another_account_sees_none_of_it() {
    let f = front(false).await;
    f.changed(DONE, "released");
    let jar = f.another_account();
    let home = f
        .data
        .join("users")
        .join("cccccccc-cccc-4ccc-8ccc-cccccccccccc");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::copy(
        f.data.join("users").join(&f.user).join("projects.json"),
        home.join("projects.json"),
    )
    .unwrap();
    let (s, v) = call(f.addr, "GET", "/api/code/tasks", &jar, "csrf").await;
    assert_eq!((s, &v), (200, &json!({"tasks": [], "total": 0})));
    let path = format!("/api/projects/p2/code/{DONE}/changes");
    let (s, v) = call(f.addr, "GET", &path, &jar, "csrf").await;
    assert_eq!((s, v["error"].as_str()), (404, Some("Task not found")));
    // The owner still reads both.
    assert_eq!(f.call("GET", "/api/code/tasks").await.1["total"], 2);
    assert_eq!(f.call("GET", &path).await.0, 200);
}

/// With his whole account locked by the Diary the two reads are refused like the older Code reads (every path is,
/// unless it is on the allow list, and these are not on it): the code, and nothing of a task.
#[tokio::test]
async fn a_locked_account_is_refused_both_reads_like_the_older_ones() {
    let f = front(false).await;
    f.changed(DONE, "released");
    f.lock_diary();
    for (m, p) in [
        ("GET", "/api/code/active".to_owned()),
        ("GET", "/api/projects/p2/code".to_owned()),
        ("POST", "/api/projects/p1/code".to_owned()),
        ("GET", "/api/code/tasks".to_owned()),
        ("GET", format!("/api/projects/p2/code/{DONE}/changes")),
    ] {
        let (s, v) = f.call(m, &p).await;
        let refused = json!({"error": "diary_tainted_external_refused", "code": "diary_tainted_external_refused"});
        assert_eq!((s, &v), (403, &refused), "{m} {p}");
    }
}

/// With only Novie's key locked his own browser reads both; a device token is refused as ever.
#[tokio::test]
async fn with_only_her_key_locked_his_browser_reads_both_and_a_device_neither() {
    let f = front_with(false, &[("NOEVIA_DIARY_TAINT_SCOPE", "token")]).await;
    f.changed(DONE, "released");
    let path = format!("/api/projects/p2/code/{DONE}/changes");
    let list = f.call("GET", "/api/code/tasks").await;
    let changes = f.call("GET", &path).await;
    assert_eq!((list.0, changes.0), (200, 200));
    f.lock_her_key();
    assert_eq!(f.call("GET", "/api/code/tasks").await, list);
    assert_eq!(f.call("GET", &path).await, changes);
    let bearer = format!("authorization: Bearer {}\r\n", f.device_token());
    for p in ["/api/code/tasks", path.as_str()] {
        assert_eq!(f.bare("GET", p, &bearer).await.0, 403, "{p}");
    }
}

/// Reads only: every other method is no Code read and changes nothing.
#[tokio::test]
async fn the_new_reads_answer_no_other_method() {
    let f = front(false).await;
    f.changed(DONE, "released");
    let path = format!("/api/projects/p2/code/{DONE}/changes");
    for p in ["/api/code/tasks", path.as_str()] {
        for m in ["POST", "PUT", "PATCH", "DELETE"] {
            let (s, v) = f.call(m, p).await;
            assert!(s >= 400, "{m} {p}: {s} {v}");
            assert!(v.get("tasks").is_none() && v.get("files").is_none());
        }
    }
}
