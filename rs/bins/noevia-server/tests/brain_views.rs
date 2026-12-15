//! `GET /api/brain/views` through the real HTTP front: off by default (404), administrator only (member 403),
//! and an account sees only its own graph. Synthetic accounts and pages only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use chat_graph_writer::root::{Brain, Place};
use noevia_server::{
    config::Config,
    serve::{serve, Limits},
    App,
};
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, net::SocketAddr, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};

const ADMIN_A: &str = "cccccccc-3333-4ccc-8ccc-cccccccccccc";
const ADMIN_B: &str = "dddddddd-4444-4ddd-8ddd-dddddddddddd";
const MEMBER: &str = "aaaaaaaa-1111-4aaa-8aaa-aaaaaaaaaaaa";
const COOKIE_A: &str = "cowork_session=qa-token-a; cowork_csrf=csrf";
const COOKIE_B: &str = "cowork_session=qa-token-b; cowork_csrf=csrf";
const COOKIE_MEMBER: &str = "cowork_session=qa-token-member; cowork_csrf=csrf";
const DAY: i64 = 86_400_000;
const A_MARK: &str = "AMBER-FIG-synthetic";
const B_MARK: &str = "BRONZE-OAK-synthetic";
const A_PROJECT_MARK: &str = "AMBER-PIER-synthetic";
const PROJECT_A: &str = "proj-a-1";

fn hex(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

struct Reply {
    status: u16,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

async fn send(addr: SocketAddr, method: &str, target: &str, headers: &[String]) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for h in headers {
        head.push_str(h);
        head.push_str("\r\n");
    }
    head.push_str("Content-Length: 0\r\n\r\n");
    s.write_all(head.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), s.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (h, b) = text.split_once("\r\n\r\n").unwrap();
    Reply {
        status: h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        body: b.to_string(),
    }
}

fn cookie(addr: SocketAddr, cookie: &str) -> Vec<String> {
    vec![
        format!("Cookie: {cookie}"),
        "X-CSRF-Token: csrf".into(),
        format!("Origin: http://{addr}"),
    ]
}

fn seed(dir: &Path) {
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../crates/server-store/tests/fixtures/node-schema.sql"
    ))
    .unwrap();
    let n = noevia_server::identity::now_ms();
    for (user, token, role) in [
        (MEMBER, "qa-token-member", "member"),
        (ADMIN_A, "qa-token-a", "admin"),
        (ADMIN_B, "qa-token-b", "admin"),
    ] {
        db.execute("INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic QA',?2,'x',?1,1,1)", [user, role]).unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(token), user, hex("csrf"), n, n + DAY),
        )
        .unwrap();
    }
}

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn brain_dir(dir: &Path, user: &str) -> std::path::PathBuf {
    dir.join("users").join(user).join("Noevia Brain")
}

/// A's graph is v1 flat plus a v2 project folder; B's is v1 flat only; the member has one too.
fn graphs(dir: &Path) {
    let a = brain_dir(dir, ADMIN_A);
    put(&a, "pages/Garden.md", &format!("title:: Garden\nupdated:: 2026-11-18T02:25:00Z\n\n- {A_MARK} tomatoes need grow light\n"));
    put(
        &a,
        "pages/Profile.md",
        "title:: Profile\npinned:: true\n\n- Maren prefers metric units\n  noevia-owned:: prof-1\n",
    );
    put(&a, "pages/Corrections.md", "title:: Corrections\nlog-kind:: corrections\n\n- Never water before sunrise\n  noevia-owned:: corr-1\n");
    let outside = dir.join("outside.md");
    std::fs::write(&outside, "- SYMLINK-ESCAPE-synthetic\n").unwrap();
    std::os::unix::fs::symlink(&outside, a.join("pages/Link.md")).unwrap();
    let w = Brain::new(&a)
        .writer(&Place::Project {
            id: PROJECT_A,
            name: "Shed",
        })
        .unwrap();
    put(
        w.root(),
        "pages/Piers.md",
        &format!("title:: Piers\n\n- {A_PROJECT_MARK} depth is 90 cm\n"),
    );
    let b = brain_dir(dir, ADMIN_B);
    put(
        &b,
        "pages/Orchard.md",
        &format!("title:: Orchard\n\n- {B_MARK} quince needs two lemons\n"),
    );
    put(
        &b,
        "pages/Profile.md",
        "title:: Profile\n\n- Quince jam is the favourite\n  noevia-owned:: prof-1\n",
    );
    let m = brain_dir(dir, MEMBER);
    put(&m, "pages/Member.md", "- MEMBER-MARK-synthetic\n");
}

async fn start(dir: &Path, views_on: bool) -> (SocketAddr, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
        ("UI_DATA_DIR", dir.display().to_string()),
        ("TRUST_PROXY", "true".into()),
        ("PUBLIC_ORIGIN", format!("http://{addr}")),
        ("MODEL_MANAGER_BASE_URL", "http://127.0.0.1:9".into()),
    ]);
    if views_on {
        env.insert("NOEVIA_BRAIN_VIEWS_V1", "1".into());
    }
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let (stop, rx) = oneshot::channel();
    tokio::spawn(serve(listener, app, Limits::default(), async {
        let _ = rx.await;
    }));
    (addr, stop)
}

async fn get(addr: SocketAddr, cookie_value: &str, target: &str) -> Reply {
    send(addr, "GET", target, &cookie(addr, cookie_value)).await
}

fn texts(v: &Value) -> Vec<String> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["text"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn off_by_default_is_a_404_for_everyone() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), false).await;
    for c in [COOKIE_A, COOKIE_MEMBER] {
        let r = get(addr, c, "/api/brain/views").await;
        assert_eq!(r.status, 404, "{}", r.body);
        assert!(!r.body.contains(A_MARK));
    }
}

#[tokio::test]
async fn unauthenticated_is_401_and_a_member_is_403_with_no_content() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    assert_eq!(send(addr, "GET", "/api/brain/views", &[]).await.status, 401);
    let r = get(addr, COOKIE_MEMBER, "/api/brain/views").await;
    assert_eq!(r.status, 403, "{}", r.body);
    assert!(
        !r.body.contains("MEMBER-MARK") && !r.body.contains(A_MARK) && !r.body.contains(B_MARK)
    );
    for path in [
        "/api/brain/views?scope=legacy",
        "/api/brain/views?kind=semantic",
    ] {
        assert_eq!(get(addr, COOKIE_MEMBER, path).await.status, 403, "{path}");
    }
}

#[tokio::test]
async fn an_admin_gets_own_graph_views_with_provenance() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let r = get(addr, COOKIE_A, "/api/brain/views").await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["scope"], "legacy");
    assert_eq!(v["exists"], true);
    assert_eq!(v["textIs"], "untrusted");
    let t = texts(&v);
    assert!(t.iter().any(|x| x.contains(A_MARK)));
    assert!(t.iter().all(|x| !x.contains(B_MARK)
        && !x.contains("MEMBER-MARK")
        && !x.contains("SYMLINK-ESCAPE")));
    assert!(
        v["skipped"].as_u64().unwrap() >= 1,
        "the symlinked page is counted, not read"
    );
    for i in v["items"].as_array().unwrap() {
        assert_eq!(i["provenance"]["owner"], ADMIN_A);
        assert_eq!(i["provenance"]["scope"]["kind"], "global");
        assert!(i["provenance"]["source"].is_string());
        assert!(i["kind"].is_string() && i["status"] == "active" && i["current"] == true);
    }
    let by = |needle: &str| {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["text"].as_str().unwrap().contains(needle))
            .unwrap()
            .clone()
    };
    assert_eq!(by("grow light")["kind"], "semantic");
    assert_eq!(
        by("grow light")["provenance"]["atMs"],
        1_794_968_700_000_i64
    );
    assert_eq!(by("metric units")["kind"], "personal");
    assert_eq!(by("metric units")["pinned"], true);
    assert_eq!(by("before sunrise")["kind"], "reflective");
    assert_eq!(v["counts"]["personal"], 1);
    // kind filter and limit
    let f = get(addr, COOKIE_A, "/api/brain/views?kind=personal")
        .await
        .json();
    assert_eq!(texts(&f), ["Maren prefers metric units"]);
    let l = get(addr, COOKIE_A, "/api/brain/views?limit=1").await.json();
    assert_eq!(
        (
            l["items"].as_array().unwrap().len(),
            l["total"].as_u64().unwrap() > 1
        ),
        (1, true)
    );
}

#[tokio::test]
async fn the_v2_scopes_are_read_by_scope_and_project_id() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let p = get(
        addr,
        COOKIE_A,
        &format!("/api/brain/views?scope=project&project={PROJECT_A}"),
    )
    .await;
    assert_eq!(p.status, 200, "{}", p.body);
    let v = p.json();
    assert_eq!(v["scope"], "project");
    let t = texts(&v);
    assert_eq!(t.len(), 1);
    assert!(t[0].contains(A_PROJECT_MARK));
    assert_eq!(
        v["items"][0]["provenance"]["scope"],
        json!({"kind": "project", "id": PROJECT_A})
    );
    assert_eq!(v["items"][0]["kind"], "project");
    // the project's folder does not leak the flat graph and the flat graph does not hold the project
    assert!(!p.body.contains(A_MARK));
    let flat = get(addr, COOKIE_A, "/api/brain/views?scope=legacy").await;
    assert!(!flat.body.contains(A_PROJECT_MARK));
}

#[tokio::test]
async fn account_b_never_sees_account_a_at_the_http_layer() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let secrets = [
        A_MARK,
        A_PROJECT_MARK,
        "metric units",
        "before sunrise",
        "SYMLINK-ESCAPE",
        "MEMBER-MARK",
    ];
    let mut targets = vec![
        "/api/brain/views".to_owned(),
        "/api/brain/views?scope=legacy".to_owned(),
        "/api/brain/views?scope=global".to_owned(),
        // A's project id, asked by B: B has no such folder
        format!("/api/brain/views?scope=project&project={PROJECT_A}"),
        format!("/api/brain/views?project={PROJECT_A}"),
        "/api/brain/views?limit=1000".to_owned(),
    ];
    targets.extend(
        [
            "semantic",
            "personal",
            "project",
            "reflective",
            "episodic",
            "procedural",
            "working",
        ]
        .map(|k| format!("/api/brain/views?kind={k}&limit=1000")),
    );
    for t in &targets {
        let r = get(addr, COOKIE_B, t).await;
        assert_eq!(r.status, 200, "{t}: {}", r.body);
        for s in secrets {
            assert!(!r.body.contains(s), "{t} leaked {s}");
        }
        for i in r.json()["items"].as_array().unwrap() {
            assert_eq!(i["provenance"]["owner"], ADMIN_B, "{t}");
        }
    }
    // B does see its own, and its id `prof-1` is not A's even though the key is the same
    let own = get(addr, COOKIE_B, "/api/brain/views").await.json();
    assert!(texts(&own).iter().any(|x| x.contains(B_MARK)));
    assert!(texts(&own).iter().any(|x| x.contains("Quince jam")));
    let ids_b: Vec<String> = own["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect();
    let a_all = get(addr, COOKIE_A, "/api/brain/views?limit=1000")
        .await
        .json();
    let ids_a: Vec<String> = a_all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        ids_a.iter().all(|i| !ids_b.contains(i)),
        "ids are namespaced by account"
    );
    // and the other way round
    for s in [B_MARK, "Quince jam"] {
        assert!(!get(addr, COOKIE_A, "/api/brain/views?limit=1000")
            .await
            .body
            .contains(s));
    }
    let b_project = get(
        addr,
        COOKIE_B,
        &format!("/api/brain/views?scope=project&project={PROJECT_A}"),
    )
    .await
    .json();
    assert_eq!(b_project["exists"], false);
    assert_eq!(b_project["total"], 0);
}

#[tokio::test]
async fn bad_requests_the_diary_and_other_methods_are_refused() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    for (path, want) in [
        ("/api/brain/views?kind=diary", 400),
        ("/api/brain/views?limit=0", 400),
        ("/api/brain/views?limit=1001", 400),
        ("/api/brain/views?scope=other", 400),
        ("/api/brain/views?scope=project", 400),
        ("/api/brain/views?project=..%2Fx", 400),
        ("/api/brain/views?project=a/b", 400),
        ("/api/brain/views?project=cowork-diary-extras", 404),
        ("/api/brain/views?project=COWORK-DIARY-EXTRAS", 404),
        (
            "/api/brain/views?scope=project&project=cowork-diary-extras",
            404,
        ),
    ] {
        assert_eq!(get(addr, COOKIE_A, path).await.status, want, "{path}");
    }
    let post = send(addr, "POST", "/api/brain/views", &cookie(addr, COOKIE_A)).await;
    assert_eq!(post.status, 405);
}
