//! Subscription sign-in slice 1 (contract `2026-12-04-cli-runner-contract.md`): `/api/cli-providers/*`
//! over HTTP, against the real CLI runner (in process, unprivileged test mode) and its fake CLIs
//! (`bins/cli-runner/tests/fixtures/bin`). Synthetic accounts and loopback only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    dead_code
)]

use noevia_server::{
    config::Config,
    serve::{serve, Limits},
    App,
};
use serde_json::Value;
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const A: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const ADMIN: &str = "cowork_session=admin-token; cowork_csrf=csrf";
const MEMBER: &str = "cowork_session=member-token; cowork_csrf=csrf";
const ANON: &str = "";
const KEY: [u8; 32] = [7; 32];
/// The runner gives uids from 20001 in order of first use.
const FIRST_UID: u32 = 20001;

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn seed(dir: &Path) {
    std::fs::write(dir.join("secrets.key"), KEY).unwrap();
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let now = noevia_server::identity::now_ms();
    for (uid, role, t) in [(A, "admin", "admin-token"), (B, "member", "member-token")] {
        db.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic',?2,'x',?1,1,1)",
            (uid, role),
        )
        .unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(t), uid, hex("csrf"), now, now + 86_400_000),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("users").join(uid)).unwrap();
    }
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../cli-runner/tests/fixtures/bin")
}

/// A test's directories: the front's data dir, the runner's homes and run dir, the fake meminfo.
struct World {
    _t: tempfile::TempDir,
    data: PathBuf,
    homes: PathBuf,
    run: PathBuf,
    meminfo: PathBuf,
}

impl World {
    fn new() -> World {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        seed(&data);
        World {
            data,
            homes: t.path().join("homes"),
            run: t.path().join("run"),
            meminfo: t.path().join("meminfo"),
            _t: t,
        }
    }

    async fn runner(&self) -> cli_runner::Handle {
        self.runner_with(false).await
    }

    /// With the account sidecars of slice 3a: the fake sidecar under python3 (no egress proxy in tests).
    async fn runner_with(&self, sidecar: bool) -> cli_runner::Handle {
        self.runner_from(sidecar, fixtures()).await
    }

    /// The fake CLIs, saying they are the versions the model lists are for.
    async fn pinned_runner(&self) -> cli_runner::Handle {
        self.runner_of(cli_runner_proto::models::CLAUDE_VERSION)
            .await
    }

    /// The same with a claude of this version.
    async fn runner_of(&self, claude: &str) -> cli_runner::Handle {
        use cli_runner_proto::models::CODEX_VERSION;
        let bin = self.data.with_file_name("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for (name, said, pin) in [
            ("claude", "9.9.9", claude),
            ("codex", "9.8.7", CODEX_VERSION),
            ("agy", "1.4.2", "1.5.31"),
        ] {
            std::fs::copy(fixtures().join(name), bin.join(name)).unwrap();
            let text = std::fs::read_to_string(bin.join(name)).unwrap();
            assert!(text.contains(said), "{name}");
            std::fs::write(bin.join(name), text.replace(said, pin)).unwrap();
        }
        self.runner_from(true, bin).await
    }

    async fn runner_from(&self, sidecar: bool, bin: PathBuf) -> cli_runner::Handle {
        let mut cfg =
            cli_runner::config::Config::defaults(self.homes.clone(), self.run.clone(), bin);
        cfg.admission.meminfo = self.meminfo.clone();
        cfg.admission.cgroup_dir = self.run.join("no-cgroup");
        if sidecar {
            cfg.sidecar_node = python3();
            cfg.sidecar_script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../cli-runner/tests/fixtures/sidecar/fake-sidecar.py");
            cfg.sidecar_allow_no_proxy = true;
        }
        cli_runner::start(cfg).await.unwrap()
    }

    fn token(&self, uid: u32, cli: &str) -> String {
        std::fs::read_to_string(self.homes.join(format!("{uid}/{cli}/token.canary"))).unwrap()
    }
}

fn python3() -> PathBuf {
    for d in ["/usr/bin", "/usr/local/bin", "/bin"] {
        let p = Path::new(d).join("python3");
        if p.is_file() {
            return p;
        }
    }
    panic!("python3 is needed for the turn tests");
}

async fn front(w: &World, flag: bool) -> std::net::SocketAddr {
    front_with(w, flag, false).await
}

async fn front_with(w: &World, flag: bool, turns: bool) -> std::net::SocketAddr {
    front_env(w, flag, turns, &[]).await
}

/// [`front_with`] with more settings (`extra`).
async fn front_env(
    w: &World,
    flag: bool,
    turns: bool,
    extra: &[(&'static str, String)],
) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_DATA_DIR", w.data.display().to_string()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        (
            "NOEVIA_START_ID",
            "0123456789abcdef0123456789abcdef".to_string(),
        ),
        (
            "NOEVIA_PROJECT_STORE_TOKEN",
            "synthetic-store-token".to_string(),
        ),
        (
            "NOEVIA_FEATURE_CLI_SIGN_IN",
            if flag { "1" } else { "0" }.to_string(),
        ),
        (
            "NOEVIA_FEATURE_CLI_TURNS",
            if turns { "1" } else { "0" }.to_string(),
        ),
        (
            "NOEVIA_CLI_RUNNER_SOCKET",
            w.run.join("runner.sock").display().to_string(),
        ),
    ]);
    env.extend(extra.iter().cloned());
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    {
        use server_account::feature_context::{
            source_fingerprint, startup, BootFacts, BrowserFact, Cancellation, ChoiceReason,
            ContextSource, Control, Registration, Reply, Snapshot, Uuid,
        };
        let layer = app.feature_context.clone().unwrap();
        let controller = layer.controller();
        let writer = app.writes.writer().unwrap();
        let initial_snapshot = writer
            .read(|r| {
                Ok(Snapshot {
                    decision: source_fingerprint(r, ContextSource::Decision)?,
                    machines: source_fingerprint(r, ContextSource::InferenceMachines)?,
                    choice: Some(ChoiceReason::Unconfigured),
                    system_one_unconfigured: true,
                })
            })
            .unwrap();
        let facts = BootFacts {
            env: server_features::Feature::ALL.map(|_| None),
            restart: [false, false],
            browser: BrowserFact::Available,
            code: false,
            trust_proxy: false,
        };
        let cancel = Cancellation::default();
        let control = Control {
            request: Uuid::new_v4(),
            deadline: std::time::Instant::now() + Duration::from_secs(5),
            cancelled: cancel.signal(),
        };
        let reg = Registration {
            boot: Uuid::new_v4(),
            session: Uuid::new_v4(),
            facts: facts.clone(),
            snapshot: initial_snapshot,
        };
        assert!(matches!(
            controller
                .register(&writer, &control, reg, |tx| {
                    startup::initialize(tx, &facts, 1_700_000_000_000)
                })
                .unwrap(),
            Reply::Ready(_)
        ));
    }
    tokio::spawn(serve(
        listener,
        Arc::clone(&app),
        Limits::default(),
        std::future::pending(),
    ));
    addr
}

fn request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    extra: &str,
    body: &str,
    csrf: bool,
) -> String {
    let csrf = if csrf && method != "GET" {
        format!("Origin: http://{addr}\r\nX-CSRF-Token: csrf\r\n")
    } else {
        String::new()
    };
    format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nCookie: {cookie}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{csrf}{extra}\r\n{body}",
        body.len()
    )
}

struct Reply {
    status: u16,
    headers: String,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

async fn raw(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
    csrf: bool,
) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(request(addr, method, path, cookie, "", body, csrf).as_bytes())
        .await
        .unwrap();
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut bytes)).await;
    let text = String::from_utf8(bytes).unwrap();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    Reply {
        status: h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        headers: h.to_ascii_lowercase(),
        body: b.to_owned(),
    }
}

async fn call(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &str,
) -> Reply {
    raw(addr, method, path, cookie, body, true).await
}

/// An SSE read: everything that arrives until `until` is in it, with the event it is in complete (or the
/// stream ends, or `secs`).
async fn sse(
    addr: std::net::SocketAddr,
    path: &str,
    cookie: &str,
    extra: &str,
    until: &str,
    secs: u64,
) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(request(addr, "GET", path, cookie, extra, "", false).as_bytes())
        .await
        .unwrap();
    let mut got = Vec::new();
    let end = Instant::now() + Duration::from_secs(secs);
    let mut buf = [0u8; 8192];
    while Instant::now() < end {
        match tokio::time::timeout(Duration::from_millis(100), s.read(&mut buf)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got);
                if text
                    .rfind("\n\n")
                    .is_some_and(|end| text[..end].contains(until))
                {
                    break;
                }
            }
            Ok(Err(_)) => break,
            Err(_) => {}
        }
    }
    let text = String::from_utf8_lossy(&got).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, text)
}

/// `(id, data)` of every SSE event in `text`.
fn frames(text: &str) -> Vec<(u64, Value)> {
    let mut out = Vec::new();
    let mut id = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("id: ") {
            id = v.trim().parse().ok();
        } else if let Some(v) = line.strip_prefix("data: ") {
            if let (Some(i), Ok(d)) = (id.take(), serde_json::from_str::<Value>(v)) {
                out.push((i, d));
            }
        }
    }
    out
}

fn events_path(cli: &str, id: &str) -> String {
    format!("/api/cli-providers/{cli}/login/{id}/events")
}

/// Starts `cli`'s login for `cookie`, waits for its prompt and answers it with `code`. Returns the
/// login id and every response body seen.
async fn sign_in(
    addr: std::net::SocketAddr,
    cookie: &str,
    cli: &str,
    code: &str,
) -> (String, String) {
    let mut seen = String::new();
    let r = call(
        addr,
        "POST",
        &format!("/api/cli-providers/{cli}/login"),
        cookie,
        "{}",
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    seen.push_str(&r.body);
    let login = r.json()["loginId"].as_str().unwrap().to_owned();
    assert_eq!(r.json()["events"], events_path(cli, &login));
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (_, text) = sse(addr, &events_path(cli, &login), cookie, "", "> ", 1).await;
        seen.push_str(&text);
        if text.contains("code here if prompted > ") || text.contains("authorization code: ") {
            break;
        }
        assert!(Instant::now() < deadline, "no prompt: {text}");
    }
    let body = serde_json::json!({ "d": format!("{code}\n") }).to_string();
    let r = call(
        addr,
        "POST",
        &format!("/api/cli-providers/{cli}/login/{login}/input"),
        cookie,
        &body,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    (login, seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gate_comes_first_then_the_flag_then_unknown_paths_then_methods() {
    let w = World::new();
    let _runner = w.runner().await;
    let off = front(&w, false).await;
    let on = front(&w, true).await;
    let id = "lg_0123456789abcdef0123456789abcdef";
    for addr in [off, on] {
        // No session: 401 whatever the flag, method or path.
        for (m, p) in [
            ("GET", "/api/cli-providers".to_owned()),
            ("POST", "/api/cli-providers/claude/login".to_owned()),
            ("GET", "/api/cli-providers/nope".to_owned()),
            ("PUT", "/api/cli-providers".to_owned()),
        ] {
            assert_eq!(call(addr, m, &p, ANON, "{}").await.status, 401, "{m} {p}");
        }
        // A POST without the CSRF header: 403, before the flag.
        let r = raw(
            addr,
            "POST",
            "/api/cli-providers/claude/login",
            MEMBER,
            "{}",
            false,
        )
        .await;
        assert_eq!(r.status, 403, "{}", r.body);
        let r = raw(
            addr,
            "DELETE",
            &format!("/api/cli-providers/claude/login/{id}"),
            MEMBER,
            "",
            false,
        )
        .await;
        assert_eq!(r.status, 403);
    }
    // Flag off: 404 for every method, signed in.
    for (m, p) in [
        ("GET", "/api/cli-providers".to_owned()),
        ("POST", "/api/cli-providers/claude/login".to_owned()),
        ("PUT", "/api/cli-providers".to_owned()),
        ("GET", events_path("claude", id)),
    ] {
        let r = call(off, m, &p, MEMBER, "{}").await;
        assert_eq!(r.status, 404, "{m} {p}: {}", r.body);
        assert_eq!(r.json(), serde_json::json!({"error": "not found"}));
    }
    // Flag on: unknown cli, path or login id 404; then 405.
    for (m, p) in [
        ("POST", "/api/cli-providers/gemini/login".to_owned()),
        ("POST", "/api/cli-providers/Claude/login".to_owned()),
        ("GET", "/api/cli-providers/claude".to_owned()),
        ("GET", "/api/cli-providers/".to_owned()),
        ("GET", events_path("claude", "lg_123")),
        ("GET", events_path("claude", id)),
        (
            "POST",
            format!("/api/cli-providers/claude/login/{id}/input"),
        ),
    ] {
        let body = if p.ends_with("input") {
            r#"{"d":"x"}"#
        } else {
            "{}"
        };
        let r = call(on, m, &p, MEMBER, body).await;
        assert_eq!(r.status, 404, "{m} {p}: {}", r.body);
    }
    for (m, p, allow) in [
        ("PUT", "/api/cli-providers".to_owned(), "get"),
        ("POST", "/api/cli-providers".to_owned(), "get"),
        ("GET", "/api/cli-providers/claude/login".to_owned(), "post"),
        (
            "DELETE",
            "/api/cli-providers/claude/logout".to_owned(),
            "post",
        ),
        ("POST", events_path("claude", id), "get"),
        (
            "GET",
            format!("/api/cli-providers/claude/login/{id}"),
            "delete",
        ),
    ] {
        let r = call(on, m, &p, MEMBER, "{}").await;
        assert_eq!(r.status, 405, "{m} {p}: {}", r.body);
        assert!(
            r.headers.contains(&format!("allow: {allow}")),
            "{}",
            r.headers
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_terminal_streams_resumes_and_reattaches_with_the_url_first() {
    let w = World::new();
    let _runner = w.runner().await;
    let addr = front(&w, true).await;
    let mut seen = String::new();
    // Before any sign-in: claude signed out, agy unknown, freebuff not installed here.
    let r = call(addr, "GET", "/api/cli-providers", MEMBER, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let list = r.json()["providers"].as_array().unwrap().clone();
    let row = |l: &Vec<Value>, c: &str| l.iter().find(|p| p["cli"] == c).unwrap().clone();
    assert_eq!(row(&list, "claude")["state"], "signed_out");
    assert_eq!(row(&list, "claude")["title"], "Claude (your subscription)");
    // The version is read once at the runner's start (it may not be in yet).
    assert!(matches!(
        row(&list, "claude")["version"].as_str(),
        None | Some("9.9.9")
    ));
    assert_eq!(row(&list, "agy")["state"], "unknown");
    assert_eq!(row(&list, "freebuff")["state"], "not_installed");
    assert_eq!(row(&list, "freebuff")["canSignIn"], false);
    // Freebuff signs in in its own terminal.
    let r = call(
        addr,
        "POST",
        "/api/cli-providers/freebuff/login",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(
        (r.status, r.json()["code"].as_str()),
        (409, Some("terminal_only"))
    );

    let r = call(
        addr,
        "POST",
        "/api/cli-providers/claude/login",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
    seen.push_str(&r.body);
    let login = r.json()["loginId"].as_str().unwrap().to_owned();
    assert!(
        r.json()["expiresAt"].as_i64().unwrap() > noevia_server::identity::now_ms() + 9 * 60_000
    );
    // One sign-in per account and cli: a second start says where to reattach.
    let again = call(
        addr,
        "POST",
        "/api/cli-providers/claude/login",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(again.status, 409);
    assert_eq!(again.json()["code"], "login_in_progress");
    assert_eq!(again.json()["loginId"], login.as_str());
    assert_eq!(again.json()["events"], events_path("claude", &login));
    // The list shows it running.
    let r = call(addr, "GET", "/api/cli-providers", MEMBER, "").await;
    assert_eq!(
        row(&r.json()["providers"].as_array().unwrap().clone(), "claude")["loginId"],
        login.as_str()
    );

    // Wait for the prompt, then attach fresh: the url first, then the whole buffer as a replay.
    // noevia#4580: on a busy machine this failed by chance, and the cause is not known. Neither a late reader nor 120
    // rounds on three cores brought it back, so nothing here waits longer for it; a failure says what had arrived.
    let ev = events_path("claude", &login);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (status, text) = sse(addr, &ev, MEMBER, "", "code here if prompted > ", 2).await;
        assert_eq!(status, 200);
        if text.contains("code here if prompted > ") {
            break;
        }
        assert!(Instant::now() < deadline, "no prompt: {text}");
    }
    // That attach may have started before any output; attach afresh now that the url is out.
    let (_, first) = sse(addr, &ev, MEMBER, "", "code here if prompted > ", 5).await;
    assert!(first
        .to_ascii_lowercase()
        .contains("content-type: text/event-stream"));
    seen.push_str(&first);
    let f = frames(&first);
    assert_eq!(f[0].1["t"], "url", "{first}");
    assert_eq!(f[0].1["host"], "claude.ai");
    assert!(f[0].1["href"]
        .as_str()
        .unwrap()
        .starts_with("https://claude.ai/oauth/authorize"));
    assert_eq!(f[1].1["t"], "out");
    assert_eq!(f[1].1["replay"], true);
    // Only the allowlisted https URL is a url event; the others stay text.
    assert_eq!(f.iter().filter(|(_, d)| d["t"] == "url").count(), 1);
    assert!(f[1].1["d"]
        .as_str()
        .unwrap()
        .contains("https://evil.example.com/phish"));

    // Input over 4 KiB: 413; resize out of range: 400; in range: 204.
    let big = serde_json::json!({ "d": "x".repeat(4097) }).to_string();
    let r = call(
        addr,
        "POST",
        &format!("/api/cli-providers/claude/login/{login}/input"),
        MEMBER,
        &big,
    )
    .await;
    assert_eq!(
        (r.status, r.json()["code"].as_str()),
        (413, Some("too_large"))
    );
    let r = call(
        addr,
        "POST",
        &format!("/api/cli-providers/claude/login/{login}/resize"),
        MEMBER,
        r#"{"cols":10,"rows":24}"#,
    )
    .await;
    assert_eq!(r.status, 400);
    let r = call(
        addr,
        "POST",
        &format!("/api/cli-providers/claude/login/{login}/resize"),
        MEMBER,
        r#"{"cols":120,"rows":40}"#,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);

    // The code; the stream then carries exit and the nested status, and ends.
    let r = call(
        addr,
        "POST",
        &format!("/api/cli-providers/claude/login/{login}/input"),
        MEMBER,
        r#"{"d":"good-code\n"}"#,
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    let (_, done) = sse(addr, &ev, MEMBER, "", "\"t\":\"status\"", 15).await;
    seen.push_str(&done);
    let d = frames(&done);
    let ids: Vec<u64> = d.iter().map(|(i, _)| *i).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "ids increase: {ids:?}");
    let exit = d.iter().find(|(_, e)| e["t"] == "exit").unwrap();
    assert_eq!(
        (exit.1["code"].as_i64(), exit.1["reason"].as_str()),
        (Some(0), Some("done"))
    );
    let status = d.iter().find(|(_, e)| e["t"] == "status").unwrap();
    assert_eq!(status.1["provider"]["state"], "signed_in", "{done}");
    assert_eq!(status.1["provider"]["email"], "s\u{2026}@example.com");
    assert_eq!(status.1["provider"]["plan"], "Max");
    assert!(
        status.1.get("state").is_none(),
        "the status is nested, never flat"
    );
    assert!(d.iter().all(|(_, e)| e.get("id").is_none()));
    // Ids are unique across both attaches' events.
    let all_ids: Vec<u64> = frames(&first)
        .iter()
        .chain(d.iter())
        .map(|(i, _)| *i)
        .collect();
    let mut uniq = all_ids.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), all_ids.len());

    // Resume: Last-Event-ID gives exactly the later events.
    let before_exit = exit.0 - 1;
    let (_, resumed) = sse(
        addr,
        &ev,
        MEMBER,
        &format!("Last-Event-ID: {before_exit}\r\n"),
        "\"t\":\"status\"",
        10,
    )
    .await;
    seen.push_str(&resumed);
    let rf = frames(&resumed);
    assert_eq!(rf[0].0, exit.0, "{resumed}");
    assert_eq!(rf[0].1["t"], "exit");
    assert_eq!(rf.last().unwrap().1["t"], "status");
    assert!(rf.iter().all(|(i, _)| *i > before_exit));
    let (_, by_query) = sse(
        addr,
        &format!("{ev}?after={before_exit}"),
        MEMBER,
        "",
        "\"t\":\"status\"",
        10,
    )
    .await;
    assert_eq!(frames(&by_query)[0].0, exit.0);
    // A reattach after it finished: url, replay, exit, status.
    let (_, re) = sse(addr, &ev, MEMBER, "", "\"t\":\"status\"", 10).await;
    seen.push_str(&re);
    let kinds: Vec<String> = frames(&re)
        .iter()
        .map(|(_, e)| e["t"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["url", "out", "exit", "status"], "{re}");

    // Input after the end: 409 login_ended; cancel and DELETE of a finished login: 204.
    let r = call(
        addr,
        "POST",
        &format!("/api/cli-providers/claude/login/{login}/input"),
        MEMBER,
        r#"{"d":"x"}"#,
    )
    .await;
    assert_eq!(
        (r.status, r.json()["code"].as_str()),
        (409, Some("login_ended"))
    );
    assert_eq!(
        call(
            addr,
            "POST",
            &format!("/api/cli-providers/claude/login/{login}/cancel"),
            MEMBER,
            ""
        )
        .await
        .status,
        204
    );
    assert_eq!(
        call(
            addr,
            "DELETE",
            &format!("/api/cli-providers/claude/login/{login}"),
            MEMBER,
            ""
        )
        .await
        .status,
        204
    );
    assert_eq!(
        call(
            addr,
            "DELETE",
            "/api/cli-providers/claude/login/lg_ffffffffffffffffffffffffffffffff",
            MEMBER,
            ""
        )
        .await
        .status,
        204
    );

    // Refresh and the list: signed in, email masked; refresh repeated within 10 s is the cache.
    for (m, p) in [
        ("POST", "/api/cli-providers/claude/refresh"),
        ("POST", "/api/cli-providers/claude/refresh"),
        ("GET", "/api/cli-providers"),
    ] {
        let r = call(addr, m, p, MEMBER, "{}").await;
        assert_eq!(r.status, 200, "{}", r.body);
        seen.push_str(&r.body);
    }
    let r = call(addr, "GET", "/api/cli-providers", MEMBER, "").await;
    let c = row(&r.json()["providers"].as_array().unwrap().clone(), "claude");
    assert_eq!(
        (
            c["state"].as_str(),
            c["email"].as_str(),
            c["loginId"].is_null()
        ),
        (Some("signed_in"), Some("s\u{2026}@example.com"), true)
    );
    assert_eq!(c["version"], "9.9.9");
    // The full address never leaves the server.
    assert!(!seen.contains("synthetic.user@"));

    // The canary in the CLI's token file is in no response, error body or event, and its
    // token-shaped copy (printed to the terminal) was redacted.
    let canary = w.token(FIRST_UID, "claude");
    assert_eq!(canary.len(), 24);
    assert!(!seen.contains(&canary), "the canary left the home");
    assert!(seen.contains("[redacted]"));

    // Logout: the CLI's own logout, then the home is gone; the row says signed out.
    let r = call(
        addr,
        "POST",
        "/api/cli-providers/claude/logout",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["state"], "signed_out");
    assert!(!w.homes.join(format!("{FIRST_UID}/claude")).exists());
}

/// The terminal's stream is held to where a write may come from: this server's own pages, or no browser at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sign_in_stream_is_read_from_our_own_pages_only() {
    let w = World::new();
    let runner = w.runner().await;
    let addr = front(&w, true).await;
    let login = "/api/cli-providers/claude/login";
    let r = call(addr, "POST", login, MEMBER, "{}").await;
    assert_eq!(r.status, 201, "{}", r.body);
    let id = r.json()["loginId"].as_str().unwrap().to_owned();
    let own = format!("Origin: http://{addr}\r\n");
    for (headers, want) in [
        ("", 200),
        (own.as_str(), 200),
        ("Sec-Fetch-Site: same-origin\r\n", 200),
        ("Origin: https://other.example\r\n", 403),
        ("Origin: null\r\nSec-Fetch-Site: same-origin\r\n", 403),
        ("Sec-Fetch-Site: cross-site\r\n", 403),
        ("Sec-Fetch-Site: same-site\r\n", 403),
    ] {
        let path = events_path("claude", &id);
        let (status, text) = sse(addr, &path, MEMBER, headers, "\"t\":", 10).await;
        assert_eq!(status, want, "{headers}: {text}");
        assert_eq!(text.contains("\"t\":"), want == 200, "{headers}: {text}");
    }
    runner.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn another_accounts_login_is_not_found_for_every_route() {
    let w = World::new();
    let _runner = w.runner().await;
    let addr = front(&w, true).await;
    let r = call(addr, "POST", "/api/cli-providers/claude/login", ADMIN, "{}").await;
    assert_eq!(r.status, 201, "{}", r.body);
    let login = r.json()["loginId"].as_str().unwrap().to_owned();
    // The member, and the same id under another cli of its owner.
    for (cookie, cli) in [(MEMBER, "claude"), (ADMIN, "agy")] {
        let base = format!("/api/cli-providers/{cli}/login/{login}");
        let (status, text) = sse(addr, &format!("{base}/events"), cookie, "", "\r\n\r\n", 5).await;
        assert_eq!(status, 404, "{text}");
        for (m, p, b) in [
            ("POST", format!("{base}/input"), r#"{"d":"x"}"#),
            ("POST", format!("{base}/resize"), r#"{"cols":80,"rows":24}"#),
            ("POST", format!("{base}/cancel"), ""),
            ("DELETE", base.clone(), ""),
        ] {
            let r = call(addr, m, &p, cookie, b).await;
            assert_eq!(r.status, 404, "{m} {p}: {}", r.body);
        }
    }
    // The owner's login is untouched (an administrator cannot end a member's, nor the reverse).
    let r = call(addr, "GET", "/api/cli-providers", ADMIN, "").await;
    let claude = r.json()["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["cli"] == "claude")
        .unwrap()
        .clone();
    assert_eq!(claude["loginId"], login.as_str());
    let r = call(addr, "GET", "/api/cli-providers", MEMBER, "").await;
    let claude = r.json()["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["cli"] == "claude")
        .unwrap()
        .clone();
    assert!(claude["loginId"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn admission_refuses_with_429_and_retry_after() {
    let w = World::new();
    std::fs::write(&w.meminfo, "MemTotal: 1000 kB\nMemAvailable: 250 kB\n").unwrap();
    let _runner = w.runner().await;
    let addr = front(&w, true).await;
    let r = call(
        addr,
        "POST",
        "/api/cli-providers/claude/login",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.json()["code"], "busy");
    assert!(r.headers.contains("retry-after: 5"), "{}", r.headers);
    std::fs::write(&w.meminfo, "MemTotal: 1000 kB\nMemAvailable: 900 kB\n").unwrap();
    let r = call(
        addr,
        "POST",
        "/api/cli-providers/claude/login",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(r.status, 201, "{}", r.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_down_runner_is_503_and_never_a_leak() {
    let w = World::new();
    let addr = front(&w, true).await;
    for (m, p) in [
        ("GET", "/api/cli-providers"),
        ("POST", "/api/cli-providers/claude/login"),
    ] {
        let r = call(addr, m, p, MEMBER, "{}").await;
        assert_eq!(r.status, 503, "{}", r.body);
        assert_eq!(r.json()["code"], "runner_unavailable");
        assert!(!r.body.contains("/homes") && !r.body.contains(".sock"));
    }
}

/// Contract §13: a sign-in survives recreating the runner and the front (homes are the only state
/// the runner keeps, on the persistent volume).
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_survives_recreating_the_runner_and_the_front() {
    let w = World::new();
    let runner = w.runner().await;
    let addr = front(&w, true).await;
    let (login, _) = sign_in(addr, MEMBER, "claude", "good-code").await;
    let (_, done) = sse(
        addr,
        &events_path("claude", &login),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done.contains("\"state\":\"signed_in\""), "{done}");
    let (login, _) = sign_in(addr, MEMBER, "agy", "good-code").await;
    let (_, done) = sse(
        addr,
        &events_path("agy", &login),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done.contains("\"state\":\"signed_in\""), "{done}");
    // Recreate: the runner process state and its run dir go; a new front starts.
    runner.shutdown();
    std::fs::remove_dir_all(&w.run).unwrap();
    let _runner2 = w.runner().await;
    let addr2 = front(&w, true).await;
    let r = call(addr2, "GET", "/api/cli-providers", MEMBER, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let list = r.json()["providers"].as_array().unwrap().clone();
    for cli in ["claude", "agy"] {
        let p = list.iter().find(|p| p["cli"] == cli).unwrap();
        assert_eq!(p["state"], "signed_in", "{cli}: {}", r.body);
    }
    // And the CLI itself still says so.
    let r = call(
        addr2,
        "POST",
        "/api/cli-providers/claude/refresh",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(r.json()["state"], "signed_in", "{}", r.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_an_account_wipes_its_sign_ins() {
    let w = World::new();
    let _runner = w.runner().await;
    let addr = front(&w, true).await;
    let (login, _) = sign_in(addr, MEMBER, "claude", "good-code").await;
    let (_, done) = sse(
        addr,
        &events_path("claude", &login),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done.contains("\"state\":\"signed_in\""), "{done}");
    assert!(w.homes.join(FIRST_UID.to_string()).exists());
    let body = serde_json::json!({ "username": B }).to_string();
    let r = call(
        addr,
        "DELETE",
        &format!("/api/admin/users/{B}"),
        ADMIN,
        &body,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        !w.homes.join(FIRST_UID.to_string()).exists(),
        "the account's homes are gone"
    );
    let state = std::fs::read_to_string(w.homes.join(".runner/state.json")).unwrap();
    assert!(!state.contains(&hex(B)), "the uid is retired");
}

// ---- Slice 3b: owner-started Claude turns (`cliTurns`) ----

const TURN: &str = "/api/cli-providers/claude/turn";

/// Shuts the runner down when dropped, a failing test's panic included, so no account sidecar outlives its test.
struct Shutdown(Option<cli_runner::Handle>);

impl Drop for Shutdown {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            h.shutdown();
        }
    }
}

/// A turn POST read as SSE until `until` arrives (or the stream ends, or `secs`). Returns the status and the text.
async fn turn_sse(
    addr: std::net::SocketAddr,
    cookie: &str,
    body: &str,
    until: &str,
    secs: u64,
) -> (u16, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(request(addr, "POST", TURN, cookie, "", body, true).as_bytes())
        .await
        .unwrap();
    read_until(&mut s, until, secs).await
}

async fn read_until(s: &mut TcpStream, until: &str, secs: u64) -> (u16, String) {
    let mut got = Vec::new();
    let end = Instant::now() + Duration::from_secs(secs);
    let mut buf = [0u8; 8192];
    while Instant::now() < end {
        match tokio::time::timeout(Duration::from_millis(100), s.read(&mut buf)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                got.extend_from_slice(&buf[..n]);
                if String::from_utf8_lossy(&got).contains(until) {
                    break;
                }
            }
            Ok(Err(_)) => break,
            Err(_) => {}
        }
    }
    let text = String::from_utf8_lossy(&got).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, text)
}

/// The `data:` payloads of an SSE text.
fn data_frames(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|v| serde_json::from_str(v).ok())
        .collect()
}

fn sidecar_home(w: &World) -> PathBuf {
    w.homes.join(format!("{FIRST_UID}/claude"))
}

#[tokio::test(flavor = "multi_thread")]
async fn turns_need_their_own_flag_a_post_and_exactly_the_typed_prompt() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let sign_in_only = front_with(&w, true, false).await;
    let turns_without_sign_in = front_with(&w, false, true).await;
    let on = front_with(&w, true, true).await;
    // No session: 401 first; no CSRF: 403; then the flags.
    assert_eq!(
        call(on, "POST", TURN, ANON, r#"{"prompt":"x"}"#)
            .await
            .status,
        401
    );
    assert_eq!(
        raw(on, "POST", TURN, MEMBER, r#"{"prompt":"x"}"#, false)
            .await
            .status,
        403
    );
    for addr in [sign_in_only, turns_without_sign_in] {
        for p in [TURN, "/api/cli-providers/claude/turn/cancel"] {
            let r = call(addr, "POST", p, MEMBER, r#"{"prompt":"x"}"#).await;
            assert_eq!(r.status, 404, "{p}: {}", r.body);
        }
    }
    // Both flags on: not for a CLI without turns, POST only.
    assert_eq!(
        call(
            on,
            "POST",
            "/api/cli-providers/freebuff/turn",
            MEMBER,
            r#"{"prompt":"x"}"#
        )
        .await
        .status,
        404
    );
    let r = call(on, "GET", TURN, MEMBER, "").await;
    assert_eq!(r.status, 405);
    assert!(r.headers.contains("allow: post"), "{}", r.headers);
    // Exactly the prompt the person typed (and model, effort): any other field, an empty prompt or a bad effort is 400,
    // and nothing reaches the sidecar.
    for body in [
        r#"{"prompt":"x","space":"diary"}"#,
        r#"{"prompt":"x","projectId":"p1"}"#,
        r#"{"prompt":"x","chatId":"c1"}"#,
        r#"{"prompt":""}"#,
        r#"{"prompt":"x","effort":"turbo"}"#,
        r#"{"prompt":"x","model":"bad model"}"#,
        r#"{}"#,
        "not json",
    ] {
        let r = call(on, "POST", TURN, MEMBER, body).await;
        assert_eq!(r.status, 400, "{body}: {}", r.body);
    }
    assert!(
        !sidecar_home(&w).join("turns.jsonl").exists(),
        "nothing reached a sidecar"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_started_turn_streams_only_the_glue_s_events_then_end() {
    let w = World::new();
    let _runner = Shutdown(Some(w.pinned_runner().await));
    let on = front_picks(&w, true).await;
    signed_in_to_claude(on).await;
    let (status, text) = turn_sse(
        on,
        MEMBER,
        r#"{"prompt":"hello","model":"sonnet","effort":"low"}"#,
        r#""t":"end""#,
        20,
    )
    .await;
    assert_eq!(status, 200, "{text}");
    assert!(
        text.to_ascii_lowercase()
            .contains("content-type: text/event-stream"),
        "{text}"
    );
    let frames = data_frames(&text);
    let kinds: Vec<String> = frames
        .iter()
        .map(|f| match f["t"].as_str().unwrap() {
            "turn" => f["ev"]["type"].as_str().unwrap().to_owned(),
            t => t.to_owned(),
        })
        .collect();
    assert_eq!(kinds, ["init", "text", "result", "end"], "{text}");
    assert_eq!(frames[0]["ev"]["model"], "sonnet");
    assert_eq!(frames[1]["ev"]["text"], "echo:hello");
    assert!(
        !text.contains("never relayed"),
        "an unknown event kind is dropped"
    );
    let sent = std::fs::read_to_string(sidecar_home(&w).join("turns.jsonl")).unwrap();
    let sent: Value = serde_json::from_str(sent.lines().next().unwrap()).unwrap();
    assert_eq!(sent["prompt"], "hello");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_stops_a_running_turn_and_a_closed_browser_cancels_it_too() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = front_with(&w, true, true).await;
    let cancelled = sidecar_home(&w).join("cancelled");
    // Cancel through the route.
    let slow = tokio::spawn(turn_sse(
        on,
        MEMBER,
        r#"{"prompt":"slow"}"#,
        r#""t":"end""#,
        20,
    ));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sidecar_home(&w).join("turns.jsonl").exists() {
        assert!(
            Instant::now() < deadline,
            "the turn never reached the sidecar"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let r = call(
        on,
        "POST",
        "/api/cli-providers/claude/turn/cancel",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    let (status, text) = slow.await.unwrap();
    assert_eq!(status, 200);
    let frames = data_frames(&text);
    assert_eq!(frames.last().unwrap()["t"], "end", "{text}");
    assert!(frames.iter().any(|f| f["ev"]["type"] == "error"), "{text}");
    assert!(cancelled.exists());
    std::fs::remove_file(&cancelled).unwrap();
    // A browser that goes away mid-turn: the turn is cancelled in the runner.
    let mut s = TcpStream::connect(on).await.unwrap();
    s.write_all(request(on, "POST", TURN, MEMBER, "", r#"{"prompt":"slow"}"#, true).as_bytes())
        .await
        .unwrap();
    let (status, text) = read_until(&mut s, r#""type":"init""#, 20).await;
    assert_eq!(status, 200, "{text}");
    drop(s);
    let deadline = Instant::now() + Duration::from_secs(8);
    while !cancelled.exists() {
        assert!(
            Instant::now() < deadline,
            "closing the browser did not cancel the turn"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---- Slice 3c (server half): the account's Claude subscription row ----

async fn claude_rows(addr: std::net::SocketAddr, cookie: &str) -> Vec<Value> {
    let r = call(addr, "GET", "/api/providers", cookie, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.json()["providers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["id"] == "claude-cli" || p["kind"] == "claude-cli")
        .cloned()
        .collect()
}

/// The row is listed only for an account signed in to Claude Code through the runner, only with `cliSignIn` and
/// `cliTurns` on, and only to that account. A row stored on disk under that id or kind is never listed (and so never
/// reaches slots or `/v1`, which read the same view).
#[tokio::test(flavor = "multi_thread")]
async fn the_claude_subscription_row_is_its_signed_in_owner_s_only_with_both_flags() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner().await));
    let on = front_with(&w, true, true).await;
    let sign_in_only = front_with(&w, true, false).await;
    // A hand-made stored row claiming the id, and another claiming the kind, in the member's own file.
    std::fs::write(
        w.data.join("users").join(B).join("providers.json"),
        r#"{"providers":[{"id":"claude-cli","label":"planted","baseUrl":"http://127.0.0.1:9/v1"},{"id":"prov-planted","kind":"claude-cli","label":"planted too","baseUrl":"http://127.0.0.1:9/v1"}]}"#,
    )
    .unwrap();
    assert!(
        claude_rows(on, MEMBER).await.is_empty(),
        "not signed in: no row, and no stored one"
    );
    let (login, _) = sign_in(on, MEMBER, "claude", "good-code").await;
    let (_, done) = sse(
        on,
        &events_path("claude", &login),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done.contains("\"state\":\"signed_in\""), "{done}");
    let rows = claude_rows(on, MEMBER).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert_eq!(row["id"], "claude-cli");
    assert_eq!(row["label"], "Claude (your subscription)");
    assert_eq!(row["shared"], false);
    assert_eq!(row["interactiveOnly"], true);
    assert_eq!(row["class"], "cloud_frontier");
    // noevia#4074: pickable in a chat only where a chat's `model` is read (`perChatModel`).
    assert!(row.get("chatSource").is_none(), "{row}");
    let per_chat = front_env(
        &w,
        true,
        true,
        &[("NOEVIA_FEATURE_PER_CHAT_MODEL", "1".to_string())],
    )
    .await;
    assert_eq!(
        claude_rows(per_chat, MEMBER).await[0]["chatSource"],
        "cli:claude-cli"
    );
    assert!(
        row.get("baseUrl").is_none() && row.get("apiKeyMasked").is_none(),
        "{row}"
    );
    assert!(
        claude_rows(sign_in_only, MEMBER).await.is_empty(),
        "cliTurns off: no row"
    );
    assert!(
        claude_rows(on, ADMIN).await.is_empty(),
        "another account (not signed in): no row"
    );
}

/// A project can pick the Claude row exactly where the listing shows it; a stored row under that id
/// never makes it pickable.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_takes_the_claude_row_only_where_the_listing_shows_it() {
    const PICK: &str = r#"{"provider":"claude-cli","routing":"manual","model":"claude-cli"}"#;
    const PATH: &str = "/api/projects/proj-1/config";
    let w = World::new();
    let _runner = Shutdown(Some(w.runner().await));
    let on = front_with(&w, true, true).await;
    let sign_in_only = front_with(&w, true, false).await;
    for uid in [A, B] {
        std::fs::write(
            w.data.join("users").join(uid).join("projects.json"),
            r#"{"projects":[{"id":"proj-1","name":"Synthetic","files":[],"routing":"auto","provider":"default"}]}"#,
        )
        .unwrap();
    }
    std::fs::write(
        w.data.join("users").join(B).join("providers.json"),
        r#"{"providers":[{"id":"claude-cli","label":"planted","baseUrl":"http://127.0.0.1:9/v1"}]}"#,
    )
    .unwrap();
    let r = call(on, "POST", PATH, MEMBER, PICK).await;
    assert_eq!(r.status, 400, "not signed in: {}", r.body);
    let (login, _) = sign_in(on, MEMBER, "claude", "good-code").await;
    let (_, done) = sse(
        on,
        &events_path("claude", &login),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done.contains("\"state\":\"signed_in\""), "{done}");
    let r = call(sign_in_only, "POST", PATH, MEMBER, PICK).await;
    assert_eq!(r.status, 400, "cliTurns off: {}", r.body);
    let r = call(on, "POST", PATH, ADMIN, PICK).await;
    assert_eq!(r.status, 400, "another account: {}", r.body);
    let r = call(on, "POST", PATH, MEMBER, PICK).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let stored =
        std::fs::read_to_string(w.data.join("users").join(B).join("projects.json")).unwrap();
    let stored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["projects"][0]["provider"], "claude-cli", "{stored}");
}

/// Signs the member in to codex: the fake's device code, approved.
async fn approve_codex(w: &World, on: std::net::SocketAddr) {
    let r = call(on, "POST", "/api/cli-providers/codex/login", MEMBER, "").await;
    assert_eq!(r.status, 201, "{}", r.body);
    // The fake's browser step: approve the device code.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let home = loop {
        let found = std::fs::read_dir(&w.homes)
            .unwrap()
            .map(|e| e.unwrap().path().join("codex"))
            .find(|p| p.join("flags.seen").exists());
        if let Some(home) = found {
            break home;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "codex login did not start"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    std::fs::write(home.join("approve"), b"").unwrap();
}

/// Codex turns: the row and the project pick appear only for the account signed in to codex, and the browser and
/// internal turn paths run on codex.
#[tokio::test(flavor = "multi_thread")]
async fn a_codex_subscription_shows_its_row_and_runs_a_turn() {
    const PICK: &str = r#"{"provider":"codex-cli","routing":"manual","model":"codex-cli"}"#;
    const PATH: &str = "/api/projects/proj-1/config";
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = front_with(&w, true, true).await;
    std::fs::write(
        w.data.join("users").join(B).join("projects.json"),
        r#"{"projects":[{"id":"proj-1","name":"Synthetic","files":[],"routing":"auto","provider":"default"}]}"#,
    )
    .unwrap();
    assert!(!call(on, "GET", "/api/providers", MEMBER, "")
        .await
        .body
        .contains("codex-cli"));
    let r = call(on, "POST", PATH, MEMBER, PICK).await;
    assert_eq!(r.status, 400, "not signed in: {}", r.body);

    approve_codex(&w, on).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let listed = call(on, "GET", "/api/providers", MEMBER, "").await.body;
        if listed.contains(r#""id":"codex-cli""#) {
            assert!(!listed.contains("claude-cli"), "{listed}");
            assert!(listed.contains("\"interactiveOnly\":true"), "{listed}");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "no row: {listed}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let listed = call(on, "GET", "/api/providers", ADMIN, "").await.body;
    assert!(!listed.contains("codex-cli"), "another account: {listed}");
    let r = call(on, "POST", PATH, MEMBER, PICK).await;
    assert_eq!(r.status, 200, "{}", r.body);

    let r = call(
        on,
        "POST",
        "/api/cli-providers/codex/turn",
        MEMBER,
        r#"{"prompt":"synthetic question"}"#,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("from codex"), "{}", r.body);

    // Node's internal call names the CLI; anything but claude or codex is refused.
    let router = store_router(&w, true);
    let ask = |cli: &str| format!(r#"{{"userId":"{B}","prompt":"again","cli":"{cli}"}}"#);
    let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask("codex")).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("from codex"), "{body}");
    let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask("freebuff")).await;
    assert_eq!(status, 400, "{body}");
}

/// Gemini turns: the row and the project pick appear only for the account signed in to agy, and the browser and
/// internal turn paths run on agy.
#[tokio::test(flavor = "multi_thread")]
async fn a_gemini_subscription_shows_its_row_and_runs_a_turn() {
    const PICK: &str = r#"{"provider":"gemini-cli","routing":"manual","model":"gemini-cli"}"#;
    const PATH: &str = "/api/projects/proj-1/config";
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = front_with(&w, true, true).await;
    std::fs::write(
        w.data.join("users").join(B).join("projects.json"),
        r#"{"projects":[{"id":"proj-1","name":"Synthetic","files":[],"routing":"auto","provider":"default"}]}"#,
    )
    .unwrap();
    assert!(!call(on, "GET", "/api/providers", MEMBER, "")
        .await
        .body
        .contains("gemini-cli"));
    let r = call(on, "POST", PATH, MEMBER, PICK).await;
    assert_eq!(r.status, 400, "not signed in: {}", r.body);

    let (login, _) = sign_in(on, MEMBER, "agy", "good-code").await;
    let (_, done) = sse(
        on,
        &events_path("agy", &login),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done.contains("\"state\":\"signed_in\""), "{done}");
    let listed = call(on, "GET", "/api/providers", MEMBER, "").await.body;
    assert!(listed.contains(r#""id":"gemini-cli""#), "{listed}");
    // Like the Claude and ChatGPT rows: pickable in a chat only where a chat's `model` is read (`perChatModel`).
    assert!(!listed.contains("chatSource"), "{listed}");
    let per_chat = front_env(
        &w,
        true,
        true,
        &[("NOEVIA_FEATURE_PER_CHAT_MODEL", "1".to_string())],
    )
    .await;
    let listed = call(per_chat, "GET", "/api/providers", MEMBER, "")
        .await
        .body;
    assert!(
        listed.contains(r#""chatSource":"cli:gemini-cli""#),
        "{listed}"
    );
    let listed = call(on, "GET", "/api/providers", ADMIN, "").await.body;
    assert!(!listed.contains("gemini-cli"), "another account: {listed}");
    let r = call(on, "POST", PATH, MEMBER, PICK).await;
    assert_eq!(r.status, 200, "{}", r.body);

    let r = call(
        on,
        "POST",
        "/api/cli-providers/agy/turn",
        MEMBER,
        r#"{"prompt":"synthetic question"}"#,
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("from agy"), "{}", r.body);

    let router = store_router(&w, true);
    let ask = format!(r#"{{"userId":"{B}","prompt":"again","cli":"agy"}}"#);
    let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("from agy"), "{body}");
}

// ---- Slice 3c: Node's internal turn path (POST /v1/cli/turn on the store listener) ----

const STORE_TOKEN: &str = "synthetic-store-token-0123456789abcdef";

fn store_router(w: &World, turns: bool) -> axum::Router {
    store_router_with(w, turns, false)
}

fn store_router_with(w: &World, turns: bool, history: bool) -> axum::Router {
    let env = HashMap::from([
        (
            "NOEVIA_FEATURE_SIGN_IN_HISTORY",
            if history { "1" } else { "0" }.to_string(),
        ),
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_string()),
        ("UI_DATA_DIR", w.data.display().to_string()),
        (
            "NOEVIA_START_ID",
            "0123456789abcdef0123456789abcdef".to_string(),
        ),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.to_string()),
        ("NOEVIA_FEATURE_CLI_SIGN_IN", "1".to_string()),
        (
            "NOEVIA_FEATURE_CLI_TURNS",
            if turns { "1" } else { "0" }.to_string(),
        ),
        ("NOEVIA_FEATURE_PER_CHAT_MODEL", "1".to_string()),
        (
            "NOEVIA_CLI_RUNNER_SOCKET",
            w.run.join("runner.sock").display().to_string(),
        ),
    ]);
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let store = noevia_server::project_store::Store {
        data_dir: w.data.clone(),
        token: STORE_TOKEN.into(),
        switch: server_store::RustProjects::owned(),
        start_id: "0123456789abcdef0123456789abcdef".into(),
    };
    noevia_server::project_store::router_with_app(store, None, Some(app))
}

/// Node's internal turn call, carrying the member's (account B's) browser session cookie as chat.cjs forwards it.
async fn internal_turn(router: &axum::Router, token: Option<&str>, body: &str) -> (u16, String) {
    internal_turn_as(router, token, Some(MEMBER), body).await
}

async fn internal_turn_as(
    router: &axum::Router,
    token: Option<&str>,
    cookie: Option<&str>,
    body: &str,
) -> (u16, String) {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/cli/turn")
        .header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header(noevia_server::project_store::TOKEN_HEADER, t);
    }
    if let Some(c) = cookie {
        req = req.header("cookie", c);
    }
    let res = router
        .clone()
        .oneshot(req.body(axum::body::Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let status = res.status().as_u16();
    let bytes = tokio::time::timeout(Duration::from_secs(20), res.into_body().collect())
        .await
        .expect("the answer ended")
        .unwrap()
        .to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// The internal path Node's chat uses: the store secret, both flags, exactly `{userId, prompt, model?, effort?}`, and
/// the same SSE answer as the browser route, in the named account's own sidecar.
#[tokio::test(flavor = "multi_thread")]
async fn node_s_internal_turn_needs_the_secret_both_flags_and_exactly_the_typed_prompt() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = store_router(&w, true);
    let off = store_router(&w, false);
    let ok = format!(r#"{{"userId":"{B}","prompt":"hi"}}"#);
    assert_eq!(internal_turn(&on, None, &ok).await.0, 401);
    assert_eq!(
        internal_turn(&on, Some("wrong-token-0123456789abcdef0123"), &ok)
            .await
            .0,
        401
    );
    assert_eq!(internal_turn(&off, Some(STORE_TOKEN), &ok).await.0, 404);
    for bad in [
        format!(r#"{{"userId":"{B}","prompt":"hi","space":"diary"}}"#),
        format!(r#"{{"userId":"{B}","prompt":"hi","messages":[]}}"#),
        format!(r#"{{"userId":"{B}","prompt":""}}"#),
        r#"{"userId":"","prompt":"hi"}"#.to_owned(),
        r#"{"prompt":"hi"}"#.to_owned(),
        "not json".to_owned(),
    ] {
        assert_eq!(
            internal_turn(&on, Some(STORE_TOKEN), &bad).await.0,
            400,
            "{bad}"
        );
    }
    assert!(
        !sidecar_home(&w).join("turns.jsonl").exists(),
        "nothing reached a sidecar"
    );
    let (status, text) = internal_turn(&on, Some(STORE_TOKEN), &ok).await;
    assert_eq!(status, 200, "{text}");
    let frames = data_frames(&text);
    assert_eq!(frames.last().unwrap()["t"], "end", "{text}");
    assert!(
        frames.iter().any(|f| f["ev"]["text"] == "echo:hi"),
        "{text}"
    );
    let sent = std::fs::read_to_string(sidecar_home(&w).join("turns.jsonl")).unwrap();
    let sent: Value = serde_json::from_str(sent.lines().next().unwrap()).unwrap();
    assert_eq!(sent["prompt"], "hi");
}

/// T2 #3975: the prompt cap is on the prompt itself. A prompt of `MAX_TURN_PROMPT` bytes that JSON escapes to six times
/// its size (every byte `\u0001`) reaches the sidecar whole, on the browser route and on Node's internal route; one
/// byte more is 400.
#[tokio::test(flavor = "multi_thread")]
async fn the_prompt_cap_is_measured_on_the_prompt_not_on_its_encoding() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = front_with(&w, true, true).await;
    let max = cli_runner_proto::MAX_TURN_PROMPT;
    let prompt = |n: usize| "\u{1}".repeat(n);
    let body = serde_json::json!({"prompt": prompt(max)}).to_string();
    assert!(body.len() >= 6 * max, "every byte escaped");
    let (status, text) = turn_sse(on, MEMBER, &body, r#""t":"end""#, 30).await;
    assert_eq!(status, 200, "{}", &text[..text.len().min(300)]);
    assert_eq!(
        data_frames(&text).last(),
        Some(&serde_json::json!({"t": "end"}))
    );
    let sent = std::fs::read_to_string(sidecar_home(&w).join("turns.jsonl")).unwrap();
    let sent: Value = serde_json::from_str(sent.lines().next().unwrap()).unwrap();
    assert_eq!(
        sent["prompt"].as_str().map(str::len),
        Some(max),
        "the whole prompt"
    );
    let over = serde_json::json!({"prompt": prompt(max + 1)}).to_string();
    assert_eq!(call(on, "POST", TURN, MEMBER, &over).await.status, 400);
    // Node's internal route: the same cap, the same answer.
    let router = store_router(&w, true);
    let internal = serde_json::json!({"userId": B, "prompt": prompt(max)}).to_string();
    let (status, text) = internal_turn(&router, Some(STORE_TOKEN), &internal).await;
    assert_eq!(status, 200, "{}", &text[..text.len().min(300)]);
    assert_eq!(
        data_frames(&text).last(),
        Some(&serde_json::json!({"t": "end"}))
    );
    let over = serde_json::json!({"userId": B, "prompt": prompt(max + 1)}).to_string();
    assert_eq!(
        internal_turn(&router, Some(STORE_TOKEN), &over).await.0,
        400
    );
}

/// T2 #3997 H1: owner-started only. The internal path runs a turn only with a browser session of exactly the named
/// account (Node forwards it); without one, or with another account's, nothing reaches a sidecar.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_account_s_own_browser_session_runs_a_subscription_turn() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let router = store_router(&w, true);
    let body = format!(r#"{{"userId":"{B}","prompt":"hi"}}"#);
    for (label, cookie) in [
        ("no session", None),
        ("another account's session", Some(ADMIN)),
        (
            "an unknown session",
            Some("cowork_session=not-a-session; cowork_csrf=csrf"),
        ),
    ] {
        let (status, text) = internal_turn_as(&router, Some(STORE_TOKEN), cookie, &body).await;
        assert_eq!(status, 403, "{label}: {text}");
    }
    assert!(
        !sidecar_home(&w).join("turns.jsonl").exists(),
        "nothing reached a sidecar"
    );
    let (status, text) = internal_turn(&router, Some(STORE_TOKEN), &body).await;
    assert_eq!(status, 200, "{text}");
}

/// The chat's stored files decide, not what the caller says: a chat that ever used the Diary, also when only its archive
/// or its mark still shows it, and one that cannot be read, is refused before anything reaches the runner.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_that_used_the_diary_or_cannot_be_read_never_reaches_the_program() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let router = store_router(&w, true);
    let user = w.data.join("users").join(B);
    let plain = r#"{"history":[{"role":"user","content":"hi"}]}"#;
    let call =
        r#"{"role":"assistant","content":"x","toolCalls":[{"name":"diary_read","args":"{}"}]}"#;
    let write = |name: &str, text: &str| std::fs::write(user.join(name), text).unwrap();
    write("history-called.json", &format!(r#"{{"history":[{call}]}}"#));
    write("history-archived.json", plain);
    write("history-archived.archive.jsonl", &format!("{call}\n"));
    write("history-damaged.json", "{\"history\":[");
    write("history-marked.json", plain);
    std::fs::create_dir_all(user.join("diary-touched")).unwrap();
    write(&format!("diary-touched/{}", hex("marked")), "");
    let body =
        |chat: &str| serde_json::json!({"userId": B, "prompt": "hi", "chatId": chat}).to_string();
    for chat in ["called", "archived", "damaged", "marked", "diary-2026"] {
        let (status, text) = internal_turn(&router, Some(STORE_TOKEN), &body(chat)).await;
        assert_eq!(status, 409, "{chat}: {text}");
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["code"], "diary_chat", "{chat}");
        assert_eq!(v["error"], "This chat has used your Diary, so it stays on this server. Nothing was sent. Start a new chat to use that model.");
    }
    for bad in ["", "a\u{1}b", &"x".repeat(201)] {
        let (status, _) = internal_turn(&router, Some(STORE_TOKEN), &body(bad)).await;
        assert_eq!(status, 400, "{bad:?}");
    }
    assert!(
        !sidecar_home(&w).join("turns.jsonl").exists(),
        "nothing reached a sidecar"
    );
    // A plain chat runs, and so does one that is not stored yet; the program is never told which chat it is.
    write("history-plain.json", plain);
    for chat in ["plain", "new-one"] {
        let (status, text) = internal_turn(&router, Some(STORE_TOKEN), &body(chat)).await;
        assert_eq!(status, 200, "{chat}: {text}");
    }
    let sent = std::fs::read_to_string(sidecar_home(&w).join("turns.jsonl")).unwrap();
    assert_eq!(sent.lines().count(), 2);
    assert!(
        !sent.contains("plain") && !sent.contains("new-one"),
        "{sent}"
    );
}

/// A chat's turn on a sign-in leaves a receipt for exactly its question and answer, in the account the session belongs
/// to. A turn with no chat, one that names a chat the account does not have, and the browser's own turn path leave none.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_s_turn_on_a_sign_in_leaves_its_receipt_and_no_other_turn_does() {
    use server_projects::sign_in_receipts::{file_for, Receipts};
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let router = store_router(&w, true);
    let on = front_with(&w, true, true).await;
    for user in [A, B] {
        let dir = w.data.join("users").join(user);
        // Both accounts have a stored chat of this id; only the member's is in a list.
        std::fs::write(
            dir.join("history-c1.json"),
            r#"{"history":[{"role":"user","content":"hi"}]}"#,
        )
        .unwrap();
        if user == B {
            std::fs::write(dir.join("free-chats.json"), r#"[{"id":"c1","title":"t"}]"#).unwrap();
        }
    }
    let member = w.data.join("users").join(B);
    // Stored with this very question, but in no list of the member's.
    std::fs::copy(
        member.join("history-c1.json"),
        member.join("history-not-mine.json"),
    )
    .unwrap();
    let run = |body: Value| {
        let router = &router;
        async move {
            let (status, text) = internal_turn(router, Some(STORE_TOKEN), &body.to_string()).await;
            assert_eq!(status, 200, "{text}");
        }
    };
    run(serde_json::json!({"userId": B, "prompt": "hi"})).await;
    run(serde_json::json!({"userId": B, "prompt": "hi", "chatId": "not-mine"})).await;
    run(serde_json::json!({"userId": B, "prompt": "something else", "chatId": "c1"})).await;
    let (status, text) = turn_sse(on, MEMBER, r#"{"prompt":"hi"}"#, r#""t":"end""#, 20).await;
    assert_eq!(status, 200, "{text}");
    let any = |dir: &Path| {
        std::fs::read_dir(dir).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("sign-in-receipts")
        })
    };
    assert!(!any(&member), "none of these is a turn of a chat of theirs");
    run(serde_json::json!({"userId": B, "prompt": "hi", "chatId": "c1"})).await;
    let kept = std::fs::read_to_string(file_for(&member, "c1")).unwrap();
    assert!(!kept.contains("echo"), "no text: {kept}");
    let mut r = Receipts::of(&w.data, B, "c1");
    assert!(r.take("hi", "echo:hi"));
    assert!(!r.take("hi", "echo:hi"), "one turn, one receipt");
    assert!(!any(&w.data.join("users").join(A)));
}

/// `signInHistory`: the program is given the chat's own earlier pairs that have a receipt, and nothing else of it. The
/// front reads them itself: Node names the chat, no more.
#[tokio::test(flavor = "multi_thread")]
async fn earlier_messages_go_along_only_with_a_checked_chat_and_a_receipt() {
    use server_projects::sign_in_receipts::issue;
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let off = store_router(&w, true);
    let on = store_router_with(&w, true, true);
    let dir = w.data.join("users").join(B);
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    // One chat on a sign-in with a home answer in the middle, and the same chat in the Diary's own project.
    let mine = r#"[{"id":"c1","title":"t"}]"#;
    let said = |more: &str| {
        format!(
            r#"{{"history":[{{"role":"user","content":"First?"}},{{"role":"assistant","content":"PROVEN"}},{{"role":"user","content":"Who am I?"}},{{"role":"assistant","content":"HOME-SECRET"}}{more}]}}"#
        )
    };
    write("free-chats.json", mine);
    write(
        "history-c1.json",
        r#"{"history":[{"role":"user","content":"First?"}]}"#,
    );
    issue(&w.data, B, "c1", "claude", "First?", "PROVEN").unwrap();
    write(
        "history-c1.json",
        &said(r#",{"role":"user","content":"hi"}"#),
    );

    let sent = || {
        std::fs::read_to_string(sidecar_home(&w).join("turns.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let ask = |chat: Option<&str>| {
        let mut v = serde_json::json!({"userId": B, "prompt": "hi"});
        if let Some(c) = chat {
            v["chatId"] = c.into();
        }
        v.to_string()
    };
    // Off, without a chat, or with one that is not theirs: the typed message alone.
    for (router, chat) in [(&off, Some("c1")), (&on, None), (&on, Some("c9"))] {
        let (status, text) = internal_turn(router, Some(STORE_TOKEN), &ask(chat)).await;
        assert_eq!(status, 200, "{chat:?}: {text}");
    }
    let plain = sent();
    assert_eq!(plain.len(), 3);
    for line in &plain {
        assert!(
            !line.contains("PROVEN") && !line.contains("earlier"),
            "{line}"
        );
    }
    let (status, text) = internal_turn(&on, Some(STORE_TOKEN), &ask(Some("c1"))).await;
    assert_eq!(status, 200, "{text}");
    let last = sent().pop().unwrap();
    assert!(last.contains("First?") && last.contains("PROVEN"), "{last}");
    assert!(
        !last.contains("HOME-SECRET") && !last.contains("Who am I?"),
        "{last}"
    );

    // In the Diary's project the message does not go either, whatever Node thought.
    let before = sent().len();
    write("free-chats.json", "[]");
    write(
        "projects.json",
        &format!(r#"{{"projects":[{{"id":"cowork-diary-extras","name":"d","chats":{mine}}}]}}"#),
    );
    let (status, text) = internal_turn(&on, Some(STORE_TOKEN), &ask(Some("c1"))).await;
    assert_eq!(status, 409, "{text}");
    assert!(text.contains("diary_chat"));
    assert_eq!(sent().len(), before);
}

/// The look at the chat that goes with its messages asks for the Diary itself: a mark, a Diary call among the messages, and one
/// that stands only in the archive. Asked through the page's route, where nothing looked before it.
#[tokio::test(flavor = "multi_thread")]
async fn a_marked_chat_and_a_diary_call_in_the_messages_or_the_archive_are_seen() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let dir = w.data.join("users").join(B);
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    let ids = ["plain", "marked", "called", "archived", "damaged"];
    let list: Vec<String> = ids
        .iter()
        .map(|id| format!(r#"{{"id":"{id}","title":"t"}}"#))
        .collect();
    write("free-chats.json", &format!("[{}]", list.join(",")));
    for id in ids {
        write(
            &format!("history-{id}.json"),
            r#"{"history":[{"role":"user","content":"hi"},{"role":"assistant","content":"x"}]}"#,
        );
    }
    std::fs::create_dir_all(dir.join("diary-touched")).unwrap();
    write(&format!("diary-touched/{}", hex("marked")), "");
    write(
        "history-called.json",
        r#"{"history":[{"role":"user","content":"hi"},{"role":"assistant","content":"x","toolCalls":[{"name":"diary_read","args":"{}"}]}]}"#,
    );
    write(
        "history-archived.archive.jsonl",
        "{\"role\":\"assistant\",\"content\":\"x\",\"toolCalls\":[{\"name\":\"diary_read\",\"args\":\"{}\"}]}\n",
    );
    let switch = [("NOEVIA_FEATURE_SIGN_IN_HISTORY", "1".to_string())];
    let on = front_env(&w, true, true, &switch).await;
    // An archive that cannot be read says nothing about the Diary.
    write("history-damaged.archive.jsonl", "{\"role\":\n");
    for (id, state) in [
        ("plain", "ok"),
        ("marked", "diary"),
        ("called", "diary"),
        ("archived", "diary"),
        ("damaged", "unchecked"),
    ] {
        let path = format!("/api/cli-providers/earlier/{id}");
        let r = call(on, "GET", &path, MEMBER, "").await;
        assert_eq!(r.json()["state"], state, "{id}: {}", r.body);
    }
}

/// While others write in the account's chats for longer than a reader waits, the message is refused with a reason of its
/// own; it is not called a Diary chat.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_that_cannot_be_looked_at_is_not_called_a_diary_chat() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = store_router_with(&w, true, true);
    let dir = w.data.join("users").join(B);
    std::fs::write(dir.join("free-chats.json"), r#"[{"id":"c1","title":"t"}]"#).unwrap();
    std::fs::write(
        dir.join("history-c1.json"),
        r#"{"history":[{"role":"user","content":"hi"}]}"#,
    )
    .unwrap();
    let body = serde_json::json!({"userId": B, "prompt": "hi", "chatId": "c1"}).to_string();
    let held =
        server_projects::lock::acquire(&dir.join(server_projects::transcript::LOCK_NAME)).unwrap();
    let (status, text) = internal_turn(&on, Some(STORE_TOKEN), &body).await;
    assert_eq!(status, 409, "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["code"], "chat_unchecked");
    assert!(!text.contains("Diary"), "{text}");
    assert!(!sidecar_home(&w).join("turns.jsonl").exists());
    drop(held);
    let (status, text) = internal_turn(&on, Some(STORE_TOKEN), &body).await;
    assert_eq!(status, 200, "{text}");
    // The same for a stored chat that is damaged; with the switch off the older answer stands.
    let sent = std::fs::read_to_string(sidecar_home(&w).join("turns.jsonl")).unwrap();
    std::fs::write(dir.join("history-c1.json"), "{\"history\":[").unwrap();
    for (router, code) in [
        (&on, "chat_unchecked"),
        (&store_router(&w, true), "diary_chat"),
    ] {
        let (status, text) = internal_turn(router, Some(STORE_TOKEN), &body).await;
        assert_eq!(status, 409, "{text}");
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["code"], code);
    }
    let after = std::fs::read_to_string(sidecar_home(&w).join("turns.jsonl")).unwrap();
    assert_eq!(sent, after, "nothing more reached the program");
}

/// The page asks before a message is written: numbers only, only its own account's chat, and only with the switch on.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_is_told_in_numbers_what_would_go_along() {
    use server_projects::sign_in_receipts::issue;
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let dir = w.data.join("users").join(B);
    std::fs::write(dir.join("free-chats.json"), r#"[{"id":"c1","title":"t"}]"#).unwrap();
    let ask = r#"{"role":"user","content":"First?"}"#;
    std::fs::write(
        dir.join("history-c1.json"),
        format!(r#"{{"history":[{ask}]}}"#),
    )
    .unwrap();
    issue(&w.data, B, "c1", "codex", "First?", "PROVEN").unwrap();
    std::fs::write(
        dir.join("history-c1.json"),
        format!(r#"{{"history":[{ask},{{"role":"assistant","content":"PROVEN"}},{{"role":"user","content":"Home?"}},{{"role":"assistant","content":"x"}}]}}"#),
    )
    .unwrap();
    let switch = [("NOEVIA_FEATURE_SIGN_IN_HISTORY", "1".to_string())];
    let on = front_env(&w, true, true, &switch).await;
    let path = "/api/cli-providers/earlier/c1";
    let r = call(on, "GET", path, MEMBER, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.json(),
        serde_json::json!({"state": "ok", "sent": 1, "total": 2, "tooOld": 0, "unproven": 1, "from": ["codex"]})
    );
    let r = call(on, "GET", path, ADMIN, "").await;
    assert_eq!(r.json()["state"], "alone", "not a chat of theirs");
    assert_eq!(call(on, "GET", path, ANON, "").await.status, 401);
    assert_eq!(call(on, "POST", path, MEMBER, "{}").await.status, 405);
    let off = front_with(&w, true, true).await;
    assert_eq!(call(off, "GET", path, MEMBER, "").await.status, 404);
}

/// T2 #3997 L3: a model name never starts with `-` (it reaches the CLI's options).
#[tokio::test(flavor = "multi_thread")]
async fn a_model_name_that_starts_with_a_dash_is_refused() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = front_with(&w, true, true).await;
    for model in ["-x", "--dangerously-skip-permissions"] {
        let body = serde_json::json!({"prompt": "x", "model": model}).to_string();
        assert_eq!(
            call(on, "POST", TURN, MEMBER, &body).await.status,
            400,
            "{model}"
        );
    }
    assert!(!sidecar_home(&w).join("turns.jsonl").exists());
}

/// T2 #4006 M1: the legacy shared token (UI_AUTH_TOKEN with LEGACY_AUTH_COMPAT; it skips CSRF and acts as the oldest
/// admin) never reaches a subscription sign-in: no list, no Codex login (its one-time code), no logout. A wrong token
/// is 401, so the 403 is the browser-only rule, not a failed sign-in.
#[tokio::test(flavor = "multi_thread")]
async fn the_legacy_shared_token_never_reaches_a_sign_in() {
    const LEGACY: &str = "synthetic-legacy-shared-token-0123456789";
    let w = World::new();
    let _runner = Shutdown(Some(w.runner().await));
    let addr = front_env(
        &w,
        true,
        true,
        &[
            ("UI_AUTH_TOKEN", LEGACY.to_owned()),
            ("LEGACY_AUTH_COMPAT", "true".to_owned()),
        ],
    )
    .await;
    let bearer = |token: &str| format!("Authorization: Bearer {token}\r\n");
    let send = |method: &'static str, path: &'static str, extra: String| async move {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(request(addr, method, path, "", &extra, "{}", false).as_bytes())
            .await
            .unwrap();
        let mut bytes = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut bytes)).await;
        let text = String::from_utf8(bytes).unwrap();
        let (h, b) = text.split_once("\r\n\r\n").unwrap();
        let status: u16 = h.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, b.to_owned())
    };
    let (st, body) = send("GET", "/api/cli-providers", bearer("not-the-token")).await;
    assert_eq!(st, 401, "a wrong token is not signed in: {body}");
    for (m, p) in [
        ("GET", "/api/cli-providers"),
        ("POST", "/api/cli-providers/codex/login"),
        ("POST", "/api/cli-providers/claude/login"),
        ("POST", "/api/cli-providers/codex/logout"),
        ("POST", "/api/cli-providers/codex/refresh"),
    ] {
        let (st, body) = send(m, p, bearer(LEGACY)).await;
        assert_eq!(st, 403, "{m} {p}: {body}");
        assert!(
            !body.contains("loginId") && !body.contains("providers"),
            "{m} {p}: {body}"
        );
    }
    // The same routes still work for a person at a browser.
    let r = call(addr, "GET", "/api/cli-providers", ADMIN, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
}

// ---- S4a: the account's switch for each subscription sign-in ----

async fn cli_list(addr: std::net::SocketAddr, cookie: &str) -> Vec<Value> {
    let r = call(addr, "GET", "/api/cli-providers", cookie, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.json()["providers"].as_array().unwrap().clone()
}

fn switch_of(list: &[Value], cli: &str) -> Value {
    list.iter().find(|p| p["cli"] == cli).unwrap()["enabled"].clone()
}

async fn signed_in_to_claude(addr: std::net::SocketAddr) {
    let (login, _) = sign_in(addr, MEMBER, "claude", "good-code").await;
    let (_, done) = sse(
        addr,
        &events_path("claude", &login),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done.contains("\"state\":\"signed_in\""), "{done}");
}

const SWITCH: &str = "/api/cli-providers/claude/enabled";

/// A sign-in the account switched off is out of the picker and takes no turn (browser or Node's internal path),
/// while the sign-in itself is untouched: still signed in, same credentials, and switching back on needs no new
/// sign-in. Another account's switch is its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_switched_off_sign_in_takes_no_turns_and_is_not_listed_but_stays_signed_in() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = front_with(&w, true, true).await;
    let router = store_router(&w, true);
    signed_in_to_claude(on).await;
    let canary = w.token(FIRST_UID, "claude");
    let internal = format!(r#"{{"userId":"{B}","prompt":"again"}}"#);

    // On until someone switches it.
    let list = cli_list(on, MEMBER).await;
    for cli in ["claude", "codex", "agy", "freebuff"] {
        assert_eq!(switch_of(&list, cli), true, "{cli}");
    }
    assert_eq!(claude_rows(on, MEMBER).await.len(), 1);

    // Off.
    let r = call(on, "PUT", SWITCH, MEMBER, r#"{"enabled":false}"#).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        r.json(),
        serde_json::json!({"cli": "claude", "enabled": false})
    );
    assert!(
        claude_rows(on, MEMBER).await.is_empty(),
        "not offered as a model source"
    );
    let r = call(on, "POST", TURN, MEMBER, r#"{"prompt":"hello"}"#).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["code"], "provider_disabled", "{}", r.body);
    let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &internal).await;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("provider_disabled"), "{body}");
    assert!(
        !sidecar_home(&w).join("turns.jsonl").exists(),
        "no turn reached the runner"
    );
    // The sign-in itself is untouched: listed as off, still signed in, same credentials.
    let list = cli_list(on, MEMBER).await;
    assert_eq!(switch_of(&list, "claude"), false);
    assert_eq!(
        switch_of(&list, "codex"),
        true,
        "each sign-in has its own switch"
    );
    let claude = list.iter().find(|p| p["cli"] == "claude").unwrap();
    assert_eq!(claude["state"], "signed_in", "{claude}");
    assert_eq!(w.token(FIRST_UID, "claude"), canary, "credentials kept");
    // Signing out and in again stay open while it is off (a person can still repair or remove it).
    assert!(
        call(
            on,
            "POST",
            "/api/cli-providers/claude/refresh",
            MEMBER,
            "{}"
        )
        .await
        .status
            < 300
    );

    // Another account's switch is its own.
    assert_eq!(switch_of(&cli_list(on, ADMIN).await, "claude"), true);

    // Back on: no new sign-in; the row and the turn are back.
    let r = call(on, "PUT", SWITCH, MEMBER, r#"{"enabled":true}"#).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(claude_rows(on, MEMBER).await.len(), 1);
    let r = call(on, "POST", TURN, MEMBER, r#"{"prompt":"hello"}"#).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.body.contains("echo:hello"), "{}", r.body);
    assert_eq!(w.token(FIRST_UID, "claude"), canary);
    let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &internal).await;
    assert_eq!(status, 200, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_switch_takes_exactly_a_bool_from_a_signed_in_browser_for_a_cli_that_runs_turns() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = front_with(&w, true, true).await;
    let off = front(&w, false).await;
    // Same order as the other routes: 401, then CSRF, then the flag.
    assert_eq!(
        call(on, "PUT", SWITCH, ANON, r#"{"enabled":false}"#)
            .await
            .status,
        401
    );
    assert_eq!(
        raw(on, "PUT", SWITCH, MEMBER, r#"{"enabled":false}"#, false)
            .await
            .status,
        403
    );
    assert_eq!(
        call(off, "PUT", SWITCH, MEMBER, r#"{"enabled":false}"#)
            .await
            .status,
        404
    );
    // Not a CLI that runs turns, and the wrong method.
    assert_eq!(
        call(
            on,
            "PUT",
            "/api/cli-providers/freebuff/enabled",
            MEMBER,
            r#"{"enabled":false}"#
        )
        .await
        .status,
        404
    );
    let r = call(on, "GET", SWITCH, MEMBER, "").await;
    assert_eq!(r.status, 405);
    assert!(r.headers.contains("allow: put"), "{}", r.headers);
    // Exactly {"enabled": true|false}.
    for bad in [
        r#"{}"#,
        r#"{"enabled":"no"}"#,
        r#"{"enabled":0}"#,
        r#"{"enabled":null}"#,
        r#"{"enabled":false,"extra":1}"#,
        r#"[false]"#,
        r#"not json"#,
    ] {
        let r = call(on, "PUT", SWITCH, MEMBER, bad).await;
        assert_eq!(r.status, 400, "{bad}: {}", r.body);
    }
    assert_eq!(
        switch_of(&cli_list(on, MEMBER).await, "claude"),
        true,
        "nothing changed"
    );
    assert!(!w
        .data
        .join("users")
        .join(B)
        .join("cli-provider-prefs.json")
        .exists());
}

/// A switch file that cannot be read turns every sign-in off for that read and is never replaced, so damage can
/// never quietly turn a switched-off sign-in back on.
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_switch_file_fails_closed_and_is_kept() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner_with(true).await));
    let on = front_with(&w, true, true).await;
    let router = store_router(&w, true);
    signed_in_to_claude(on).await;
    let file = w.data.join("users").join(B).join("cli-provider-prefs.json");
    std::fs::write(&file, "not json").unwrap();
    assert!(claude_rows(on, MEMBER).await.is_empty());
    assert_eq!(
        call(on, "POST", TURN, MEMBER, r#"{"prompt":"hello"}"#)
            .await
            .status,
        409
    );
    let internal = format!(r#"{{"userId":"{B}","prompt":"again"}}"#);
    assert_eq!(
        internal_turn(&router, Some(STORE_TOKEN), &internal).await.0,
        409
    );
    let r = call(on, "PUT", SWITCH, MEMBER, r#"{"enabled":true}"#).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["code"], "switches_unreadable");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "not json");
}

// ---- the harness registry's `signedIn` (GET /api/code/harnesses) ----

/// Code mode on, by the admin setting (the boot facts these fronts register know no environment switch).
fn code_mode_on(w: &World) {
    let db = Connection::open(w.data.join("cowork.db")).unwrap();
    db.execute(
        "INSERT OR REPLACE INTO settings VALUES('feature:codeHarness','true')",
        [],
    )
    .unwrap();
}

async fn harness_rows(addr: std::net::SocketAddr, cookie: &str) -> Vec<Value> {
    let r = call(addr, "GET", "/api/code/harnesses", cookie, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    r.json()["harnesses"].as_array().unwrap().clone()
}

fn signed_in_of(rows: &[Value], id: &str) -> Value {
    rows.iter().find(|h| h["id"] == id).unwrap()["signedIn"].clone()
}

/// `signedIn` is the account's own, from the runner's status for the harness's CLI; nobody else's, and
/// nothing without the sign-in flag.
#[tokio::test(flavor = "multi_thread")]
async fn the_harness_registry_says_signed_in_only_for_the_accounts_own_cli_login() {
    let w = World::new();
    let _runner = w.runner().await;
    code_mode_on(&w);
    let addr = front_env(&w, true, false, &[]).await;
    let rows = harness_rows(addr, MEMBER).await;
    assert_eq!(signed_in_of(&rows, "claude-code"), false);
    signed_in_to_claude(addr).await;
    let mine = harness_rows(addr, MEMBER).await;
    assert_eq!(signed_in_of(&mine, "claude-code"), true, "{mine:?}");
    for other in ["opencode", "qwen-code", "pi", "deepseek", "codex"] {
        assert_eq!(signed_in_of(&mine, other), false, "{other}");
    }
    // Another account has its own state.
    let theirs = harness_rows(addr, ADMIN).await;
    assert_eq!(signed_in_of(&theirs, "claude-code"), false);
    // The answer carries nothing the runner knows about the login.
    let text = call(addr, "GET", "/api/code/harnesses", MEMBER, "")
        .await
        .body;
    for private in ["example.com", "token", "canary", "plan", "email"] {
        assert!(!text.to_lowercase().contains(private), "{private}: {text}");
    }
}

/// The account's per-CLI switch: a switched-off login is `signedIn: false` (the sign-in itself stays), and
/// switching back on needs no new sign-in. Another account's switch is its own.
#[tokio::test(flavor = "multi_thread")]
async fn the_harness_registry_does_not_show_a_switched_off_login_as_signed_in() {
    let w = World::new();
    let _runner = w.runner().await;
    code_mode_on(&w);
    let addr = front_env(&w, true, false, &[]).await;
    signed_in_to_claude(addr).await;
    assert_eq!(
        signed_in_of(&harness_rows(addr, MEMBER).await, "claude-code"),
        true
    );
    assert_eq!(
        call(addr, "PUT", SWITCH, MEMBER, r#"{"enabled":false}"#)
            .await
            .status,
        200
    );
    assert_eq!(
        signed_in_of(&harness_rows(addr, MEMBER).await, "claude-code"),
        false
    );
    // Still signed in underneath: the list of sign-ins says so.
    let list = cli_list(addr, MEMBER).await;
    assert_eq!(switch_of(&list, "claude"), false);
    assert_eq!(
        call(addr, "PUT", SWITCH, MEMBER, r#"{"enabled":true}"#)
            .await
            .status,
        200
    );
    assert_eq!(
        signed_in_of(&harness_rows(addr, MEMBER).await, "claude-code"),
        true
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_harness_registry_shows_no_sign_in_while_the_sign_in_flag_is_off() {
    let w = World::new();
    let _runner = w.runner().await;
    code_mode_on(&w);
    let on = front_env(&w, true, false, &[]).await;
    signed_in_to_claude(on).await;
    assert_eq!(
        signed_in_of(&harness_rows(on, MEMBER).await, "claude-code"),
        true
    );
    let off = front_env(&w, false, false, &[]).await;
    assert_eq!(
        signed_in_of(&harness_rows(off, MEMBER).await, "claude-code"),
        false
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_down_runner_leaves_the_registry_readable_with_nobody_signed_in() {
    let w = World::new();
    code_mode_on(&w);
    let down = front_env(&w, true, false, &[]).await;
    let rows = harness_rows(down, MEMBER).await;
    assert!(rows.iter().all(|h| h["signedIn"] == false), "{rows:?}");
    assert_eq!(rows.len(), 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn logout_and_account_delete_report_unconfirmed_provider_revoke_without_token_leak_4110() {
    let w = World::new();
    let _runner = w.runner().await;
    let addr = front(&w, true).await;

    // 1. Normal sign-out: revokeConfirmed=true, no warning, home removed.
    let (login, _) = sign_in(addr, MEMBER, "claude", "good-code").await;
    let (_, done) = sse(
        addr,
        &events_path("claude", &login),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done.contains("\"state\":\"signed_in\""), "{done}");
    let r_ok = call(
        addr,
        "POST",
        "/api/cli-providers/claude/logout",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(r_ok.status, 200, "{}", r_ok.body);
    let ok_json = r_ok.json();
    assert_eq!(ok_json["state"], "signed_out");
    assert_eq!(ok_json["revokeConfirmed"], true);
    assert!(ok_json.get("revokeWarning").is_none());
    assert!(ok_json.get("revokeFailure").is_none());
    assert!(!w.homes.join(format!("{FIRST_UID}/claude")).exists());

    // 2. Failed provider logout: revokeConfirmed=false + revokeWarning + home deleted + no token leak.
    let (login2, _) = sign_in(addr, MEMBER, "claude", "good-code").await;
    let (_, done2) = sse(
        addr,
        &events_path("claude", &login2),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done2.contains("\"state\":\"signed_in\""), "{done2}");
    let canary = w.token(FIRST_UID, "claude");
    std::fs::write(w.homes.join(format!("{FIRST_UID}/fail-logout")), b"").unwrap();
    let r_fail = call(
        addr,
        "POST",
        "/api/cli-providers/claude/logout",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(r_fail.status, 200, "{}", r_fail.body);
    let fail_json = r_fail.json();
    assert_eq!(fail_json["state"], "signed_out");
    assert_eq!(fail_json["revokeConfirmed"], false);
    assert_eq!(fail_json["revokeFailure"], "failed");
    let warn = fail_json["revokeWarning"]
        .as_str()
        .expect("revokeWarning present");
    assert!(
        warn.contains("Signed out on this device; the provider did not confirm the revoke"),
        "{warn}"
    );
    assert!(warn.contains("claude.ai"), "{warn}");
    assert!(
        !r_fail.body.contains(&canary),
        "canary token leaked in logout body"
    );
    assert!(
        !r_fail.body.contains("SECRETTOKEN4110"),
        "CLI stdout/stderr token leaked in logout body"
    );
    assert!(
        !w.homes.join(format!("{FIRST_UID}/claude")).exists(),
        "local home must still be deleted"
    );

    // 3. Account deletion while provider logout fails: HTTP 200 with ok=true + revokeConfirmed=false + unconfirmedRevokes=["claude"].
    let _ = std::fs::remove_file(w.homes.join(format!("{FIRST_UID}/fail-logout")));
    let (login3, _) = sign_in(addr, MEMBER, "claude", "good-code").await;
    let (_, done3) = sse(
        addr,
        &events_path("claude", &login3),
        MEMBER,
        "",
        "\"t\":\"status\"",
        15,
    )
    .await;
    assert!(done3.contains("\"state\":\"signed_in\""), "{done3}");
    let canary3 = w.token(FIRST_UID, "claude");
    std::fs::write(w.homes.join(format!("{FIRST_UID}/fail-logout")), b"").unwrap();
    let body = serde_json::json!({ "username": B }).to_string();
    let r_del = call(
        addr,
        "DELETE",
        &format!("/api/admin/users/{B}"),
        ADMIN,
        &body,
    )
    .await;
    assert_eq!(r_del.status, 200, "{}", r_del.body);
    let del_json = r_del.json();
    assert_eq!(del_json["ok"], true);
    assert_eq!(del_json["revokeConfirmed"], false);
    assert_eq!(
        del_json["unconfirmedRevokes"],
        serde_json::json!(["claude"])
    );
    assert!(del_json["revokeWarning"]
        .as_str()
        .unwrap_or("")
        .contains("did not confirm the revoke"));
    assert!(
        !r_del.body.contains(&canary3),
        "canary token leaked in account delete body"
    );
    assert!(
        !r_del.body.contains("SECRETTOKEN4110"),
        "CLI token leaked in account delete body"
    );
    assert!(
        !w.homes.join(FIRST_UID.to_string()).exists(),
        "account homes must still be deleted"
    );
}

// ---- A57: what each sign-in is good for, its models, and the model a chat picks ----

/// A front with `cliTurns` as given and a chat's own model read (`perChatModel`).
async fn front_picks(w: &World, turns: bool) -> std::net::SocketAddr {
    let per_chat = [("NOEVIA_FEATURE_PER_CHAT_MODEL", "1".to_string())];
    front_env(w, true, turns, &per_chat).await
}

fn entry(list: &[Value], cli: &str) -> Value {
    list.iter().find(|p| p["cli"] == cli).unwrap().clone()
}

/// Whether `GET /api/providers` lists `row`.
async fn lists_row(addr: std::net::SocketAddr, cookie: &str, row: &str) -> bool {
    let r = call(addr, "GET", "/api/providers", cookie, "").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let rows = r.json()["providers"].as_array().unwrap().clone();
    rows.iter().any(|p| p["id"] == row)
}

fn ids(models: &Value) -> Vec<&str> {
    let list = models.as_array().unwrap();
    list.iter().map(|m| m["id"].as_str().unwrap()).collect()
}

/// `uses.chat.ok` says what the listing does in every state, with the reason when it says no; `models` are the pinned
/// version's own names, for a signed-in account only. The fields from before stay.
#[tokio::test(flavor = "multi_thread")]
async fn the_list_says_what_a_sign_in_is_good_for_and_which_models_it_has() {
    let w = World::new();
    let _runner = Shutdown(Some(w.pinned_runner().await));
    let on = front_picks(&w, true).await;
    let turns_off = front_picks(&w, false).await;
    let nothing = serde_json::json!({"ok": false, "reason": null});
    let because = |why: &str| serde_json::json!({"ok": false, "reason": why});

    let before = entry(&cli_list(on, MEMBER).await, "claude");
    assert_eq!(before["uses"]["chat"], nothing, "signed out: {before}");
    assert_eq!(before["models"], Value::Null, "signed out: {before}");
    assert!(!lists_row(on, MEMBER, "claude-cli").await);

    signed_in_to_claude(on).await;
    let list = cli_list(on, MEMBER).await;
    let claude = entry(&list, "claude");
    assert_eq!(
        claude["uses"]["chat"],
        serde_json::json!({"ok": true, "reason": null}),
        "{claude}"
    );
    assert!(lists_row(on, MEMBER, "claude-cli").await);
    assert_eq!(
        claude["models"],
        serde_json::json!([
            {"id": "opus", "name": "Opus 5.6"}, {"id": "sonnet", "name": "Sonnet 5.6"},
            {"id": "haiku", "name": "Haiku 5.5"}, {"id": "fable", "name": "Fable 5.2"}
        ])
    );
    for (field, is) in [
        ("state", "signed_in"),
        ("title", "Claude (your subscription)"),
        ("email", "s\u{2026}@example.com"),
    ] {
        assert_eq!(claude[field], is, "{claude}");
    }
    assert_eq!(claude["enabled"], true);
    assert_eq!(entry(&list, "codex")["uses"]["chat"], nothing);
    assert_eq!(
        entry(&list, "freebuff")["uses"]["chat"],
        because("not_installed")
    );
    // A refresh answers the same entry.
    let r = call(
        on,
        "POST",
        "/api/cli-providers/claude/refresh",
        MEMBER,
        "{}",
    )
    .await;
    assert_eq!(r.json()["uses"], claude["uses"], "{}", r.body);
    assert_eq!(r.json()["models"], claude["models"], "{}", r.body);
    // Another account's is its own.
    let theirs = entry(&cli_list(on, ADMIN).await, "claude");
    assert_eq!(theirs["uses"]["chat"], nothing);
    assert_eq!(theirs["models"], Value::Null);

    let off = entry(&cli_list(turns_off, MEMBER).await, "claude");
    assert_eq!(off["uses"]["chat"], because("turns_off"), "{off}");
    assert_eq!(off["models"], Value::Null, "a pick would not reach it");
    // A server that does not read a chat's own model: the row is there, no names are.
    let no_picks = front_with(&w, true, true).await;
    let plain = entry(&cli_list(no_picks, MEMBER).await, "claude");
    assert_eq!(plain["uses"]["chat"]["ok"], true, "{plain}");
    assert_eq!(plain["models"], Value::Null, "{plain}");
    assert!(!lists_row(turns_off, MEMBER, "claude-cli").await);

    let r = call(on, "PUT", SWITCH, MEMBER, r#"{"enabled":false}"#).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let off = entry(&cli_list(on, MEMBER).await, "claude");
    assert_eq!(off["uses"]["chat"], because("switched_off"), "{off}");
    assert_eq!(off["models"], Value::Null, "{off}");
    assert!(!lists_row(on, MEMBER, "claude-cli").await);

    // Codex: its own catalogue.
    approve_codex(&w, on).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    let codex = loop {
        let codex = entry(&cli_list(on, MEMBER).await, "codex");
        if codex["state"] == "signed_in" {
            break codex;
        }
        assert!(Instant::now() < deadline, "{codex}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(codex["uses"]["chat"]["ok"], true, "{codex}");
    assert!(lists_row(on, MEMBER, "codex-cli").await);
    assert_eq!(ids(&codex["models"]).len(), 12, "{codex}");
    assert!(ids(&codex["models"]).contains(&"gpt-6-sol"), "{codex}");
}

/// A version nobody read the names of has no list, rather than another version's.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_of_another_version_has_no_model_list() {
    let w = World::new();
    let _runner = Shutdown(Some(w.runner().await));
    let on = front_picks(&w, true).await;
    signed_in_to_claude(on).await;
    let claude = entry(&cli_list(on, MEMBER).await, "claude");
    assert_eq!(claude["uses"]["chat"]["ok"], true, "{claude}");
    assert_eq!(claude["models"], Value::Null, "{claude}");
}

/// The app and the runner are rolled at different times: while the runner still has the program before, the names are
/// that program's, so a pick works before the roll and after it. A runner that is ahead of the app has no names.
#[tokio::test(flavor = "multi_thread")]
async fn before_and_after_a_roll_the_names_are_those_of_the_program_that_runs() {
    for (version, opus) in [
        ("2.1.345", Some("Opus 5.5")),
        ("2.1.358", Some("Opus 5.6")),
        ("2.1.359", None),
    ] {
        let w = World::new();
        let _runner = Shutdown(Some(w.runner_of(version).await));
        let on = front_picks(&w, true).await;
        signed_in_to_claude(on).await;
        let claude = entry(&cli_list(on, MEMBER).await, "claude");
        assert_eq!(claude["version"], version, "{claude}");
        assert_eq!(claude["uses"]["chat"]["ok"], true, "{claude}");
        assert_eq!(claude["models"][0]["name"].as_str(), opus, "{claude}");
        let router = store_router(&w, true);
        let ask = serde_json::json!({"userId": B, "prompt": "hi", "model": "opus"}).to_string();
        let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask).await;
        assert_eq!(status, if opus.is_some() { 200 } else { 409 }, "{body}");
    }
}

/// Code runs the one harness its deployment names; a sign-in is good for it only where that harness signs in with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_is_good_for_code_only_where_its_harness_runs() {
    let w = World::new();
    let _runner = w.runner().await;
    let name = |n: &str| vec![("CODE_HARNESS_NAME", n.to_string())];
    let code_off = front_env(&w, true, true, &name("claude-code")).await;
    signed_in_to_claude(code_off).await;
    let code = |list: Vec<Value>, cli: &str| entry(&list, cli)["uses"]["code"].clone();
    let because = |why: &str| serde_json::json!({"ok": false, "reason": why});
    assert_eq!(
        code(cli_list(code_off, MEMBER).await, "claude"),
        because("not_installed"),
        "Code itself is off"
    );
    code_mode_on(&w);
    let other = front_env(&w, true, true, &name("opencode")).await;
    assert_eq!(
        code(cli_list(other, MEMBER).await, "claude"),
        because("not_installed")
    );
    assert_eq!(
        code(cli_list(other, MEMBER).await, "codex"),
        because("cannot_pin")
    );
    assert_eq!(
        code(cli_list(other, MEMBER).await, "agy"),
        because("not_installed")
    );
    let runs = front_env(&w, true, true, &name("claude-code")).await;
    assert_eq!(
        code(cli_list(runs, MEMBER).await, "claude"),
        serde_json::json!({"ok": true, "reason": null})
    );
    assert_eq!(
        code(cli_list(runs, ADMIN).await, "claude"),
        serde_json::json!({"ok": false, "reason": null}),
        "not signed in"
    );
    let r = call(runs, "PUT", SWITCH, MEMBER, r#"{"enabled":false}"#).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        code(cli_list(runs, MEMBER).await, "claude"),
        because("switched_off")
    );
}

/// A runner from before codex's and agy's turns: the account is signed in, no row is listed, and the list says why.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_too_old_for_turns_is_named_as_the_reason() {
    let w = World::new();
    std::fs::create_dir_all(&w.run).unwrap();
    std::fs::write(w.run.join("cap.key"), [7u8; 32]).unwrap();
    let listener = tokio::net::UnixListener::bind(w.run.join("runner.sock")).unwrap();
    // The three facts as such a runner writes them: no `turns`.
    let facts: Vec<Value> = ["claude", "codex", "agy"]
        .iter()
        .map(|cli| {
            serde_json::json!({"cli": cli, "installed": true, "version": cli_runner_proto::models::CODEX_VERSION, "state": "signed_in",
                "plan": null, "email": null, "checkedAt": 1, "loginId": null})
        })
        .collect();
    let answer = format!("{}\n", serde_json::json!({"ok": true, "providers": facts}));
    let old = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(answer.as_bytes()).await;
        }
    });
    let on = front_picks(&w, true).await;
    let list = cli_list(on, MEMBER).await;
    for (cli, row) in [("codex", "codex-cli"), ("agy", "gemini-cli")] {
        assert_eq!(
            entry(&list, cli)["uses"]["chat"],
            serde_json::json!({"ok": false, "reason": "runner_old"}),
            "{cli}"
        );
        assert_eq!(entry(&list, cli)["models"], Value::Null, "{cli}");
        assert!(!lists_row(on, MEMBER, row).await, "{cli}");
    }
    assert_eq!(entry(&list, "claude")["uses"]["chat"]["ok"], true);
    assert!(lists_row(on, MEMBER, "claude-cli").await);
    old.abort();
}

/// The model a chat picked reaches the program; the row's own id is the program's default; a name the account does not
/// have is refused as an unknown model is, and nothing reaches the runner. The member effort cap still applies.
#[tokio::test(flavor = "multi_thread")]
async fn a_picked_model_reaches_the_program_only_if_the_account_has_it() {
    let w = World::new();
    let _runner = Shutdown(Some(w.pinned_runner().await));
    let on = front_picks(&w, true).await;
    let router = store_router(&w, true);
    let ask = |cli: &str, model: &str| {
        serde_json::json!({"userId": B, "prompt": "hi", "cli": cli, "model": model}).to_string()
    };
    let turns = sidecar_home(&w).join("turns.jsonl");
    let refused = |(status, body): (u16, String)| {
        assert_eq!(status, 409, "{body}");
        assert!(body.contains("chat_model_unavailable"), "{body}");
    };
    // Signed out: said as such, whichever name was picked, in the words a chat already uses.
    for (cli, model, name) in [
        ("claude", "opus", "Claude"),
        ("codex", "gpt-6-sol", "ChatGPT"),
        ("agy", "fake-pro", "Gemini"),
    ] {
        let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask(cli, model)).await;
        assert_eq!(status, 409, "{cli}: {body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["code"], "not_signed_in", "{body}");
        assert_eq!(
            body["error"],
            format!("{name} is signed out. Sign in again in Settings \u{2192} Providers.")
        );
    }
    signed_in_to_claude(on).await;
    for unknown in ["claude-opus-9", "Opus", "gpt-6-sol", "codex-cli", "default"] {
        refused(internal_turn(&router, Some(STORE_TOKEN), &ask("claude", unknown)).await);
        // The browser's own turn path has the same rule.
        let body = serde_json::json!({"prompt": "hi", "model": unknown}).to_string();
        let r = call(on, "POST", TURN, MEMBER, &body).await;
        refused((r.status, r.body));
    }
    assert!(!turns.exists(), "nothing reached a sidecar");
    for model in ["opus", "claude-cli"] {
        let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask("claude", model)).await;
        assert_eq!(status, 200, "{body}");
    }
    let sent: Vec<Value> = std::fs::read_to_string(&turns)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["model"], "opus");
    assert!(sent[1].get("model").is_none(), "the default: {}", sent[1]);

    approve_codex(&w, on).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !lists_row(on, MEMBER, "codex-cli").await {
        assert!(Instant::now() < deadline, "no codex row");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    refused(internal_turn(&router, Some(STORE_TOKEN), &ask("codex", "opus")).await);
    let thread = w.homes.join(format!("{FIRST_UID}/codex.thread"));
    assert!(!thread.exists(), "nothing reached codex");
    let (status, body) =
        internal_turn(&router, Some(STORE_TOKEN), &ask("codex", "gpt-6-sol")).await;
    assert_eq!(status, 200, "{body}");
    let thread: Value = serde_json::from_str(&std::fs::read_to_string(thread).unwrap()).unwrap();
    assert_eq!(thread["params"]["model"], "gpt-6-sol", "{thread}");
}

/// noevia#4688: a pick that is refused before anything is sent takes nothing from the account's chat allowance; a
/// turn that is relayed still does. (A model of this box's own: chat_prepare_native.rs.)
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_pick_does_not_use_up_a_message_of_the_allowance() {
    let w = World::new();
    let _runner = Shutdown(Some(w.pinned_runner().await));
    let (core, turns) = stand_in_core().await;
    let settings = [
        ("NOEVIA_FEATURE_PER_CHAT_MODEL", "1".to_string()),
        ("NOEVIA_LEGACY_UPSTREAM", core),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.to_string()),
        ("LLM_RATE_LIMIT", "2".to_string()),
    ];
    let on = front_env(&w, true, true, &settings).await;
    signed_in_to_claude(on).await;
    let ask = |source: &str, model: &str| {
        serde_json::json!({"message": "hi", "chatId": "synthetic-chat", "source": source, "model": model})
            .to_string()
    };
    let unknown = ask("cli:claude-cli", "gpt-6-sol");
    for i in 0..4 {
        let r = call(on, "POST", "/api/chat", MEMBER, &unknown).await;
        assert_eq!(r.status, 409, "refusal {i}: {}", r.body);
    }
    assert!(turns.lock().unwrap().is_empty(), "nothing was relayed");
    let good = ask("cli:claude-cli", "opus");
    for want in [200, 200, 429] {
        let r = call(on, "POST", "/api/chat", MEMBER, &good).await;
        assert_eq!(r.status, want, "{}", r.body);
    }
}

/// A stand-in for core: lets every chat in at its gate and answers each relayed turn 200. The bodies of the turns.
async fn stand_in_core() -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
    const GATE: &str = "/internal/inference-admission/lease/";
    // No lease is issued before a start of core is registered with this process.
    let _ = engine_admission::authority::global().node_session("cli-providers-test", 1);
    let turns: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let kept = Arc::clone(&turns);
    let app = axum::Router::new().fallback(
        move |method: axum::http::Method, uri: axum::http::Uri, body: String| {
            let kept = Arc::clone(&kept);
            async move {
                let ticket = uri.path().strip_prefix(GATE).unwrap_or_default();
                if method == "PUT" && !ticket.is_empty() && !ticket.contains('/') {
                    let lease = serde_json::json!({"lease": ticket, "ttlMs": 30000});
                    return (axum::http::StatusCode::CREATED, lease.to_string());
                }
                if uri.path() == "/internal/chat/turn" {
                    let turn = serde_json::from_str(&body).unwrap();
                    kept.lock().unwrap().push(turn);
                }
                (axum::http::StatusCode::OK, "{}".to_owned())
            }
        },
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (base, turns)
}

/// `POST /api/chat` with a pick the account does not have is answered here with 409, before anything is relayed; a
/// pick it has, the row's own id and another provider's model go on to core as they came.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_with_a_model_the_subscription_lacks_is_refused_before_the_relay() {
    let w = World::new();
    let _runner = Shutdown(Some(w.pinned_runner().await));
    let (core, turns) = stand_in_core().await;
    let settings = [
        ("NOEVIA_FEATURE_PER_CHAT_MODEL", "1".to_string()),
        ("NOEVIA_LEGACY_UPSTREAM", core),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.to_string()),
    ];
    let on = front_env(&w, true, true, &settings).await;
    let chat = |source: &str, model: &str| {
        serde_json::json!({"message": "hi", "chatId": "synthetic-chat", "source": source, "model": model})
            .to_string()
    };
    let body = chat("cli:claude-cli", "opus");
    let r = call(on, "POST", "/api/chat", MEMBER, &body).await;
    assert_eq!(r.status, 409, "signed out: {}", r.body);
    assert_eq!(r.json()["code"], "not_signed_in", "{}", r.body);
    signed_in_to_claude(on).await;
    let body = chat("cli:claude-cli", "gpt-6-sol");
    let r = call(on, "POST", "/api/chat", MEMBER, &body).await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["code"], "chat_model_unavailable", "{}", r.body);
    assert!(turns.lock().unwrap().is_empty(), "nothing was relayed");
    for (source, model) in [
        ("cli:claude-cli", "opus"),
        ("cli:claude-cli", "claude-cli"),
        ("provider:p-1", "gpt-6-sol"),
    ] {
        let r = call(on, "POST", "/api/chat", MEMBER, &chat(source, model)).await;
        assert_eq!(r.status, 200, "{model}: {}", r.body);
        let sent = turns.lock().unwrap().pop().unwrap();
        assert_eq!(sent["model"], model, "{sent}");
    }
}

/// Gemini's models are the ones agy named in the account's last turn. Until then they are not known, which is not "not
/// in the list" (#4686): after a sign-in, and after signing in again, a pick goes to agy as it is, and agy takes it or
/// refuses it before the message is sent. It never runs on another model.
#[tokio::test(flavor = "multi_thread")]
async fn a_gemini_pick_works_after_signing_in_again() {
    let w = World::new();
    let _runner = Shutdown(Some(w.pinned_runner().await));
    let on = front_picks(&w, true).await;
    let router = store_router(&w, true);
    let ask = |model: &str| {
        serde_json::json!({"userId": B, "prompt": "hi", "cli": "agy", "model": model}).to_string()
    };
    let account = w.homes.join(FIRST_UID.to_string());
    for model in ["fake-pro", "fake-other"] {
        let (login, _) = sign_in(on, MEMBER, "agy", "good-code").await;
        let path = events_path("agy", &login);
        let (_, done) = sse(on, &path, MEMBER, "", "\"t\":\"status\"", 15).await;
        assert!(done.contains("\"state\":\"signed_in\""), "{done}");
        let agy = entry(&cli_list(on, MEMBER).await, "agy");
        assert_eq!(agy["uses"]["chat"]["ok"], true, "{agy}");
        assert_eq!(agy["models"], Value::Null, "{agy}");

        let _ = std::fs::remove_file(account.join("agy.prompt"));
        let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask(model)).await;
        assert_eq!(status, 200, "{model}: {body}");
        let set = std::fs::read_to_string(account.join("agy.set")).unwrap();
        assert!(set.contains(&format!("\"{model}\"")), "{set}");
        let has = model == "fake-pro";
        assert_eq!(body.contains("from agy"), has, "{model}: {body}");
        assert_eq!(body.contains("does not offer that model"), !has, "{body}");
        assert_eq!(account.join("agy.prompt").exists(), has, "{model}");

        // That turn named them, also when it refused the pick.
        let agy = entry(&cli_list(on, MEMBER).await, "agy");
        assert_eq!(ids(&agy["models"]), ["fake-model", "fake-pro"], "{agy}");
        assert_eq!(agy["models"][1]["name"], "Fake Pro");
        let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask("fake-other")).await;
        assert_eq!(status, 409, "{body}");
        let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask("gemini-cli")).await;
        assert_eq!(status, 200, "{body}");
    }
}

/// After a new program version a runner may still answer with the version saved at the account's last status read. The
/// list and a pick go by the installed one, which such a runner tells for an account it never saw.
#[tokio::test(flavor = "multi_thread")]
async fn the_models_are_those_of_the_installed_version_not_of_the_saved_one() {
    use base64::Engine as _;
    use cli_runner_proto::models::CLAUDE_VERSION;
    let w = World::new();
    std::fs::create_dir_all(&w.run).unwrap();
    std::fs::write(w.run.join("cap.key"), [7u8; 32]).unwrap();
    let listener = tokio::net::UnixListener::bind(w.run.join("runner.sock")).unwrap();
    // What the program is now, and what the member's last status read saved.
    let versions = Arc::new(std::sync::Mutex::new((CLAUDE_VERSION, "0.0.1")));
    let v2 = Arc::clone(&versions);
    let runner = tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            let mut s = tokio::io::BufReader::new(s);
            let mut line = String::new();
            let _ = tokio::io::AsyncBufReadExt::read_line(&mut s, &mut line).await;
            let req: Value = serde_json::from_str(&line).unwrap();
            let cap = req["cap"].as_str().unwrap().split('.').next().unwrap();
            let cap = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(cap)
                .unwrap();
            let cap: Value = serde_json::from_slice(&cap).unwrap();
            let (now, saved) = *v2.lock().unwrap();
            let (state, version) = if cap["userId"] == B {
                ("signed_in", saved)
            } else {
                ("signed_out", now)
            };
            let answer = serde_json::json!({"ok": true, "providers": [{"cli": "claude", "installed": true,
                "version": version, "state": state, "plan": null, "email": null, "checkedAt": 1,
                "loginId": null, "turns": true}]});
            let turn = "{\"ok\":true,\"turnId\":1}\n{\"t\":\"end\"}\n".to_owned();
            let out = if req["op"] == "turn" {
                turn
            } else {
                format!("{answer}\n")
            };
            let _ = s.write_all(out.as_bytes()).await;
        }
    });
    let on = front_picks(&w, true).await;
    let router = store_router(&w, true);
    let ask = serde_json::json!({"userId": B, "prompt": "hi", "model": "opus"}).to_string();
    let claude = entry(&cli_list(on, MEMBER).await, "claude");
    assert_eq!(ids(&claude["models"]).len(), 4, "{claude}");
    assert_eq!(claude["version"], CLAUDE_VERSION);
    let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask).await;
    assert_eq!(status, 200, "{body}");
    // The other way round: a saved version whose names we know says nothing about the program that runs.
    *versions.lock().unwrap() = ("9.9.9", CLAUDE_VERSION);
    let claude = entry(&cli_list(on, MEMBER).await, "claude");
    assert_eq!(claude["models"], Value::Null, "{claude}");
    let (status, body) = internal_turn(&router, Some(STORE_TOKEN), &ask).await;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("chat_model_unavailable"), "{body}");
    runner.abort();
}

/// Asking for the installed version leaves nothing behind in the runner: no account, no home.
#[tokio::test(flavor = "multi_thread")]
async fn asking_for_the_installed_version_makes_no_account_in_the_runner() {
    let w = World::new();
    let _runner = Shutdown(Some(w.pinned_runner().await));
    let on = front_picks(&w, true).await;
    signed_in_to_claude(on).await;
    let claude = entry(&cli_list(on, MEMBER).await, "claude");
    assert_eq!(ids(&claude["models"]).len(), 4, "{claude}");
    let state = std::fs::read_to_string(w.homes.join(".runner/state.json")).unwrap();
    let state: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["users"].as_object().unwrap().len(), 1, "{state}");
}
