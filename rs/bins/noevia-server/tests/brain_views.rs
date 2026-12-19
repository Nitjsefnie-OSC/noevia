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
    send_body(addr, method, target, headers, "").await
}

async fn send_body(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[String],
    body: &str,
) -> Reply {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for h in headers {
        head.push_str(h);
        head.push_str("\r\n");
    }
    head.push_str(&format!(
        "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    ));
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

async fn post(addr: SocketAddr, cookie_value: &str, body: Value) -> Reply {
    send_body(
        addr,
        "POST",
        "/api/brain/views/change",
        &cookie(addr, cookie_value),
        &body.to_string(),
    )
    .await
}

async fn id_of(addr: SocketAddr, cookie_value: &str, needle: &str) -> String {
    let v = get(addr, cookie_value, "/api/brain/views").await.json();
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["text"].as_str().unwrap().contains(needle))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn item(addr: SocketAddr, cookie_value: &str, id: &str) -> Value {
    let v = get(addr, cookie_value, "/api/brain/views?limit=1000")
        .await
        .json();
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn change_is_off_by_default_and_admin_only_with_the_right_method() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    // A real item, so that only the flag (not "no such item") can be what answers 404.
    let (on_addr, _stop_on) = start(d.path(), true).await;
    let id = id_of(on_addr, COOKIE_A, "metric units").await;
    let body = json!({"id": id, "action": "delete", "reason": "r"});
    let undo = json!({"id": id, "action": "undo", "of": "delete"});
    let (addr, _stop) = start(d.path(), false).await;
    for c in [COOKIE_A, COOKIE_MEMBER] {
        for b in [&body, &undo] {
            assert_eq!(post(addr, c, b.clone()).await.status, 404, "{b}");
        }
    }
    // The flag-off server wrote nothing; the same request on the flag-on server would have deleted it.
    assert!(!brain_dir(d.path(), ADMIN_A)
        .join("pages/Memory changes.md")
        .exists());
    assert_eq!(item(on_addr, COOKIE_A, &id).await["status"], "active");
    let anon = send_body(
        on_addr,
        "POST",
        "/api/brain/views/change",
        &[],
        &body.to_string(),
    )
    .await;
    assert_eq!(anon.status, 401);
    let m = post(on_addr, COOKIE_MEMBER, body.clone()).await;
    assert_eq!(m.status, 403, "{}", m.body);
    assert_eq!(
        get(on_addr, COOKIE_A, "/api/brain/views/change")
            .await
            .status,
        405
    );
    // Nothing was created by any of it.
    assert!(!brain_dir(d.path(), ADMIN_A)
        .join("pages/Memory changes.md")
        .exists());
    assert_eq!(item(on_addr, COOKIE_A, &id).await["status"], "active");
}

#[tokio::test]
async fn a_post_without_the_csrf_proof_is_refused_and_writes_nothing() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let id = id_of(addr, COOKIE_A, "metric units").await;
    let body = json!({"id": id, "action": "delete", "reason": "r"}).to_string();
    let origin = format!("Origin: http://{addr}");
    for (what, headers) in [
        ("no token, no origin", vec![format!("Cookie: {COOKIE_A}")]),
        (
            "token, no origin",
            vec![format!("Cookie: {COOKIE_A}"), "X-CSRF-Token: csrf".into()],
        ),
        (
            "origin, no token",
            vec![format!("Cookie: {COOKIE_A}"), origin.clone()],
        ),
        (
            "wrong token",
            vec![
                format!("Cookie: {COOKIE_A}"),
                "X-CSRF-Token: not-it".into(),
                origin.clone(),
            ],
        ),
        (
            "foreign origin",
            vec![
                format!("Cookie: {COOKIE_A}"),
                "X-CSRF-Token: csrf".into(),
                "Origin: http://evil.example".into(),
            ],
        ),
    ] {
        let r = send_body(addr, "POST", "/api/brain/views/change", &headers, &body).await;
        assert_eq!(r.status, 403, "{what}: {}", r.body);
    }
    assert!(!brain_dir(d.path(), ADMIN_A)
        .join("pages/Memory changes.md")
        .exists());
    assert_eq!(item(addr, COOKIE_A, &id).await["status"], "active");
}

#[tokio::test]
async fn an_oversized_body_is_a_413_and_writes_nothing() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let id = id_of(addr, COOKIE_A, "metric units").await;
    let big = json!({"id": id, "action": "delete", "reason": "x".repeat(9 * 1024)});
    let r = post(addr, COOKIE_A, big).await;
    assert_eq!(r.status, 413, "{}", r.body);
    assert!(!brain_dir(d.path(), ADMIN_A)
        .join("pages/Memory changes.md")
        .exists());
    assert_eq!(item(addr, COOKIE_A, &id).await["status"], "active");
}

#[tokio::test]
async fn many_changes_survive_a_reload() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let a = brain_dir(d.path(), ADMIN_A);
    let mut page = String::from("title:: Many\n\n");
    for n in 0..120 {
        page.push_str(&format!(
            "- MANY-FACT-{n} synthetic\n  noevia-owned:: many-{n}\n"
        ));
    }
    put(&a, "pages/Many.md", &page);
    let (addr, _stop) = start(d.path(), true).await;
    let v = get(addr, COOKIE_A, "/api/brain/views?limit=1000")
        .await
        .json();
    let ids: Vec<String> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["text"].as_str().unwrap().contains("MANY-FACT-"))
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 120);
    for id in &ids {
        let reason = format!("{} dropped by the admin", "reason ".repeat(30));
        let r = post(
            addr,
            COOKIE_A,
            json!({"id": id, "action": "delete", "reason": reason}),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.json()["status"], "deleted");
    }
    let overlay = std::fs::metadata(a.join("pages/Memory changes.md"))
        .unwrap()
        .len();
    assert!(overlay > 8 * 1024, "past the old per-page cut: {overlay}");
    // A fresh server, a fresh read from disk: every deletion is still there.
    let (addr2, _stop2) = start(d.path(), true).await;
    let v = get(addr2, COOKIE_A, "/api/brain/views?limit=1000")
        .await
        .json();
    let items = v["items"].as_array().unwrap();
    let deleted = items
        .iter()
        .filter(|i| ids.contains(&i["id"].as_str().unwrap().to_owned()) && i["status"] == "deleted")
        .count();
    assert_eq!(deleted, 120, "{}", v["truncated"]);
    assert!(!v.to_string().contains("MANY-FACT-"));
    // The other items are untouched.
    assert!(v.to_string().contains("grow light"));
}

#[tokio::test]
async fn an_overlay_that_cannot_be_read_is_an_error_never_a_list_of_active_items() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let a = brain_dir(d.path(), ADMIN_A);
    std::fs::write(a.join("pages/Memory changes.md"), [0xff, 0xfe, 0xfd]).unwrap();
    let (addr, _stop) = start(d.path(), true).await;
    let r = get(addr, COOKIE_A, "/api/brain/views").await;
    assert_eq!(r.status, 503, "{}", r.body);
    assert!(!r.body.contains(A_MARK));
    let p = post(
        addr,
        COOKIE_A,
        json!({"id": "x", "action": "delete", "reason": "r"}),
    )
    .await;
    assert_eq!(p.status, 503, "{}", p.body);
}

#[tokio::test]
async fn a_full_changes_page_refuses_the_change_with_an_error() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let a = brain_dir(d.path(), ADMIN_A);
    // The user's own text on the overlay page counts against the page budget: fill it to the brim.
    let filler: String = (0..3000)
        .map(|n| format!("- note {n} {}\n", "y".repeat(80)))
        .collect();
    put(
        &a,
        "pages/Memory changes.md",
        &format!("title:: Memory changes\ntype:: memory-log\nlog-kind:: changes\n\n{filler}"),
    );
    let (addr, _stop) = start(d.path(), true).await;
    let id = id_of(addr, COOKIE_A, "metric units").await;
    let r = post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "delete", "reason": "too late"}),
    )
    .await;
    assert_eq!(r.status, 507, "{}", r.body);
    assert_eq!(item(addr, COOKIE_A, &id).await["status"], "active");
}

#[tokio::test]
async fn a_hand_written_block_is_not_undone_and_says_so() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let id = id_of(addr, COOKIE_A, "metric units").await;
    // A block with no Noevia key: it hides the item, but the undo has nothing of its own to remove.
    put(
        &brain_dir(d.path(), ADMIN_A),
        "pages/Memory changes.md",
        &format!("title:: Memory changes\ntype:: memory-log\nlog-kind:: changes\n\n- Memory change: deleted\n  target:: {id}\n  action:: deleted\n  reason:: by hand\n  by:: someone\n  at:: 5\n"),
    );
    assert_eq!(item(addr, COOKIE_A, &id).await["status"], "deleted");
    let r = post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "undo", "of": "delete"}),
    )
    .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(item(addr, COOKIE_A, &id).await["status"], "deleted");
}

#[tokio::test]
async fn an_admin_deletes_an_item_with_a_reason_and_it_stays_gone() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let id = id_of(addr, COOKIE_A, "metric units").await;
    let no_reason = post(addr, COOKIE_A, json!({"id": id, "action": "delete"})).await;
    assert_eq!(no_reason.status, 400, "{}", no_reason.body);
    // The author is the session's account; a `by` in the body is ignored.
    let r = post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "delete", "reason": "owner asked to forget it", "by": "mallory"}),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["status"], "deleted");
    assert_eq!(v["change"]["by"], ADMIN_A);
    assert_eq!(v["change"]["reason"], "owner asked to forget it");
    assert!(v["change"]["atMs"].as_i64().unwrap() > 0);
    // The view shows a tombstone with the provenance of the change, and no text.
    let it = item(addr, COOKIE_A, &id).await;
    assert_eq!(it["status"], "deleted");
    assert_eq!(it["text"], "");
    assert_eq!(it["change"]["by"], ADMIN_A);
    let all = get(addr, COOKIE_A, "/api/brain/views").await;
    assert!(!all.body.contains("Maren prefers metric units"));
    // It is on disk, not in the process: the page the user wrote is untouched.
    let overlay =
        std::fs::read_to_string(brain_dir(d.path(), ADMIN_A).join("pages/Memory changes.md"))
            .unwrap();
    assert!(overlay.contains(&format!("target:: {id}")) && overlay.contains("action:: deleted"));
    assert!(
        std::fs::read_to_string(brain_dir(d.path(), ADMIN_A).join("pages/Profile.md"))
            .unwrap()
            .contains("Maren prefers metric units")
    );
    // A second delete, or a supersede of the deleted item, is a conflict.
    for action in ["delete", "supersede"] {
        let again = post(
            addr,
            COOKIE_A,
            json!({"id": id, "action": action, "reason": "again"}),
        )
        .await;
        assert_eq!(again.status, 409, "{action}: {}", again.body);
    }
}

#[tokio::test]
async fn undo_makes_the_item_live_again() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let id = id_of(addr, COOKIE_A, "metric units").await;
    post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "delete", "reason": "oops"}),
    )
    .await;
    let wrong = post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "undo", "of": "supersede"}),
    )
    .await;
    assert_eq!(wrong.status, 409, "{}", wrong.body);
    let undo = post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "undo", "of": "delete"}),
    )
    .await;
    assert_eq!(undo.status, 200, "{}", undo.body);
    assert_eq!(undo.json()["status"], "active");
    let it = item(addr, COOKIE_A, &id).await;
    assert_eq!(it["status"], "active");
    assert_eq!(it["text"], "Maren prefers metric units");
    assert!(it["change"].is_null());
    let again = post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "undo", "of": "delete"}),
    )
    .await;
    assert_eq!(again.status, 409);
    assert!(
        !std::fs::read_to_string(brain_dir(d.path(), ADMIN_A).join("pages/Memory changes.md"))
            .unwrap()
            .contains("chg-")
    );
}

#[tokio::test]
async fn a_supersede_with_a_reason_marks_the_item_not_current() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let id = id_of(addr, COOKIE_A, "grow light").await;
    let r = post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "supersede", "reason": "outdated"}),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let it = item(addr, COOKIE_A, &id).await;
    assert_eq!(it["status"], "superseded");
    assert_eq!(it["current"], false);
    assert_eq!(it["change"]["reason"], "outdated");
    assert_eq!(it["text"], "AMBER-FIG-synthetic tomatoes need grow light");
}

#[tokio::test]
async fn account_b_cannot_change_or_see_account_as_items() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let a_id = id_of(addr, COOKIE_A, "metric units").await;
    let b_id = id_of(addr, COOKIE_B, "Quince jam").await;
    for (scope, extra) in [("legacy", json!({})), ("global", json!({}))] {
        let r = post(
            addr,
            COOKIE_B,
            json!({"id": a_id, "action": "delete", "reason": "x", "scope": scope, "extra": extra}),
        )
        .await;
        assert_eq!(r.status, 404, "{scope}: {}", r.body);
        assert!(!r.body.contains("metric units"));
    }
    // A's project id asked by B: B has no such folder.
    let p = post(
        addr,
        COOKIE_B,
        json!({"id": a_id, "action": "delete", "reason": "x", "scope": "project", "project": PROJECT_A}),
    )
    .await;
    assert_eq!(p.status, 404, "{}", p.body);
    assert!(!brain_dir(d.path(), ADMIN_B)
        .join("pages/Memory changes.md")
        .exists());
    assert!(!brain_dir(d.path(), ADMIN_B).join("projects").exists());
    // A is untouched, and B can still change B's own item.
    assert_eq!(item(addr, COOKIE_A, &a_id).await["status"], "active");
    let own = post(
        addr,
        COOKIE_B,
        json!({"id": b_id, "action": "delete", "reason": "mine"}),
    )
    .await;
    assert_eq!(own.status, 200, "{}", own.body);
    assert_eq!(item(addr, COOKIE_A, &a_id).await["status"], "active");
    // The Diary's extras are never a Brain scope.
    let diary = post(
        addr,
        COOKIE_A,
        json!({"id": a_id, "action": "delete", "reason": "x", "project": "diary-extras"}),
    )
    .await;
    assert_eq!(diary.status, 404);
}

#[tokio::test]
async fn the_diary_extras_folder_is_never_a_brain_scope_even_when_it_exists() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    // A real project folder under the Diary's real name, with a keyed item in it: without the guard the
    // change would find it. The view id is the account tag (first four bytes of the account hash) + the key.
    let a = brain_dir(d.path(), ADMIN_A);
    let w = Brain::new(&a)
        .writer(&Place::Project {
            id: "cowork-diary-extras",
            name: "Diary extras",
        })
        .unwrap();
    put(
        w.root(),
        "pages/Entry.md",
        "title:: Entry\n\n- DIARY-EXTRAS-synthetic\n  noevia-owned:: diary-1\n",
    );
    let id = format!("{}.diary-1", &hex(ADMIN_A)[..8]);
    let (addr, _stop) = start(d.path(), true).await;
    for name in [
        "cowork-diary-extras",
        "Cowork-Diary-Extras",
        "COWORK-DIARY-EXTRAS",
    ] {
        for scope in [json!("project"), Value::Null] {
            let r = post(
                addr,
                COOKIE_A,
                json!({"id": id, "action": "delete", "reason": "x", "scope": scope, "project": name}),
            )
            .await;
            assert_eq!(r.status, 404, "{name}: {}", r.body);
        }
        let g = get(
            addr,
            COOKIE_A,
            &format!("/api/brain/views?scope=project&project={name}"),
        )
        .await;
        assert_eq!(g.status, 404, "{name}: {}", g.body);
        assert!(!g.body.contains("DIARY-EXTRAS"));
    }
    assert!(!w.root().join("pages/Memory changes.md").exists());
}

#[tokio::test]
async fn bad_bodies_and_unknown_items_are_refused_without_writing() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    for (body, want) in [
        (json!({"action": "delete", "reason": "r"}), 400),
        (json!({"id": "x", "action": "explode", "reason": "r"}), 404),
        (
            json!({"id": "no-such", "action": "delete", "reason": "r"}),
            404,
        ),
    ] {
        let r = post(addr, COOKIE_A, body.clone()).await;
        assert_eq!(r.status, want, "{body}: {}", r.body);
    }
    // An unknown action on a real item is a 400 (the action is checked, not just the id).
    let id = id_of(addr, COOKIE_A, "metric units").await;
    let r = post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "explode", "reason": "r"}),
    )
    .await;
    assert_eq!(r.status, 400, "{}", r.body);
    let raw = send_body(
        addr,
        "POST",
        "/api/brain/views/change",
        &cookie(addr, COOKIE_A),
        "not json",
    )
    .await;
    assert_eq!(raw.status, 400);
    assert!(!brain_dir(d.path(), ADMIN_A)
        .join("pages/Memory changes.md")
        .exists());
}

#[tokio::test]
async fn a_change_in_a_project_scope_writes_to_that_scope_only() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    graphs(d.path());
    let (addr, _stop) = start(d.path(), true).await;
    let q = format!("/api/brain/views?scope=project&project={PROJECT_A}");
    let id = get(addr, COOKIE_A, &q).await.json()["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = post(
        addr,
        COOKIE_A,
        json!({"id": id, "action": "delete", "reason": "pier plan dropped", "scope": "project", "project": PROJECT_A}),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = get(addr, COOKIE_A, &q).await.json();
    assert_eq!(v["items"][0]["status"], "deleted");
    assert!(!v.to_string().contains(A_PROJECT_MARK));
    // The flat graph got no overlay page.
    assert!(!brain_dir(d.path(), ADMIN_A)
        .join("pages/Memory changes.md")
        .exists());
}
