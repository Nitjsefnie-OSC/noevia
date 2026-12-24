//! A plain "no" goes through while the account is locked, and nothing else does (plain_no.rs). Chat questions
//! here; agents, code and browser tasks beside their own rigs. Everything through the real front.
use super::*;
use noevia_server::approval_registry::{Kind, Outcome, Question};

const DENY: &str = r#"{"decision":"deny"}"#;
const LOCAL: &str = r#"{"decision":"local"}"#;
const DEVICE: &str = "nva_qa-pt-device";

fn lock(b: &Booted, dir: &Path, user: &str) {
    let n = now_ms();
    b.app
        .hermes_diary_bridge
        .test_set_tenant_taint_times_for_verification(dir, user, n, n + DAY_MS);
}

fn ask(b: &Booted, id: &str, kind: Kind) {
    b.app
        .approvals
        .open(Question {
            id: id.into(),
            user: OWNER_A.into(),
            kind,
            chat: Some("qa-chat".into()),
            scope: None,
            binding: None,
            once: false,
        })
        .unwrap();
}

fn waits(b: &Booted, id: &str) -> bool {
    b.app.approvals.kind(OWNER_A, id).unwrap().is_some()
}

async fn answer(b: &Booted, id: &str, headers: &[String], body: &str) -> Reply {
    let path = format!("/api/tool-approvals/{id}");
    send(b.public_addr, "POST", &path, headers, body).await
}

async fn his(b: &Booted, id: &str, body: &str) -> Reply {
    answer(b, id, &cookie_hdrs(b.public_addr, COOKIE_A), body).await
}

fn assert_locked(r: &Reply, what: &str) {
    assert_eq!(r.status, 403, "{what}: {}", r.body);
    assert_eq!(
        r.json()["code"],
        "diary_tainted_external_refused",
        "{what}: {}",
        r.body
    );
}

#[tokio::test]
async fn locked_only_the_exact_no_of_each_question_goes_through() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot(d.path(), None, None).await;
    // Asked before the lock, answered after it.
    ask(&b, "qa-write", Kind::Write);
    ask(&b, "qa-route", Kind::Route);
    lock(&b, d.path(), OWNER_A);
    let long = format!(r#"{{"decision":"deny"{}}}"#, " ".repeat(5_000));
    // Whole and right as far as anybody reads it, and still too much.
    let trailing = format!("{DENY}{}", " ".repeat(5_000));
    for body in [
        &trailing,
        r#"{"decision":"approve"}"#,
        r#"{"decision":"approve_all"}"#,
        r#"{"decision":"cloud"}"#,
        r#"{"decision":"cloud","remember":true}"#,
        r#"{"decision":"deny","remember":true}"#,
        r#"{"decision":"deny","remember":false}"#,
        r#"{"decision":"local","remember":true}"#,
        r#"{"decision":"deny","note":"x"}"#,
        r#"{"decision":"approve","decision":"deny"}"#,
        r#"{"decision":["deny"]}"#,
        r#"{"decision":["local"]}"#,
        r#"{"decision":{"0":"deny"}}"#,
        r#"["deny"]"#,
        r#""deny""#,
        r#"{"decision":"Deny"}"#,
        r#"{"decision":" deny"}"#,
        r#"{"decision":null}"#,
        r#"{"choice":"reject"}"#,
        r#"{"decision":"deny""#,
        "{}",
        "",
        &long,
    ] {
        let what = body.get(..60).unwrap_or(body);
        for id in ["qa-write", "qa-route", "qa-nobody-asked"] {
            assert_locked(&his(&b, id, body).await, what);
        }
    }
    // Each "no" belongs to its own kind of question.
    assert_locked(&his(&b, "qa-write", LOCAL).await, "local on a write");
    assert_locked(&his(&b, "qa-route", DENY).await, "deny on a route");
    assert!(waits(&b, "qa-write") && waits(&b, "qa-route"));

    let r = his(&b, "qa-write", DENY).await;
    assert_eq!((r.status, r.body.as_str()), (200, r#"{"ok":true}"#));
    let r = his(&b, "qa-route", LOCAL).await;
    assert_eq!((r.status, r.body.as_str()), (200, r#"{"ok":true}"#));
    let got = b.app.approvals.wait(OWNER_A, "qa-write").await;
    assert_eq!(got, Ok(Outcome::Deny));
    let got = b.app.approvals.wait(OWNER_A, "qa-route").await;
    assert_eq!(got, Ok(Outcome::Local { remember: false }));
}

#[tokio::test]
async fn not_locked_every_answer_is_as_before() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot(d.path(), None, None).await;
    for (n, (kind, body, status)) in [
        (Kind::Write, DENY, 200),
        (Kind::Write, r#"{"decision":"approve"}"#, 200),
        (Kind::Write, r#"{"decision":"approve_all"}"#, 200),
        (Kind::Write, r#"{"decision":"deny","remember":true}"#, 200),
        (Kind::Write, r#"{"decision":["deny"]}"#, 200),
        (Kind::Write, LOCAL, 400),
        (Kind::Write, r#"{"decision":"deny""#, 400),
        (Kind::Route, LOCAL, 200),
        (Kind::Route, r#"{"decision":"cloud","remember":true}"#, 200),
        (Kind::Route, DENY, 400),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("qa-{n}");
        ask(&b, &id, kind);
        let r = his(&b, &id, body).await;
        assert_eq!(r.status, status, "{body}: {}", r.body);
        assert_eq!(waits(&b, &id), status != 200, "{body}");
    }
}

#[tokio::test]
async fn locked_the_front_gate_opens_for_the_exact_addresses_only() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let on = [("NOEVIA_AGENTS_FEED", "1".to_owned())];
    let b = boot_inner(d.path(), None, None, false, None, &on).await;
    ask(&b, "qa-write", Kind::Write);
    lock(&b, d.path(), OWNER_A);
    let headers = cookie_hdrs(b.public_addr, COOKIE_A);
    let run = "0123456789abcdef0123456789abcdef";
    let task = "0000000f-0000-4000-8000-00000000ffff";
    let mut closed: Vec<(&str, String)> = vec![
        ("GET", "/api/tool-approvals?chat=qa-chat".into()),
        ("GET", "/api/tool-approvals/qa-write".into()),
        ("PUT", "/api/tool-approvals/qa-write".into()),
        ("DELETE", "/api/tool-approvals/qa-write".into()),
        ("GET", "/api/agents/feed".into()),
        ("GET", "/api/agents/stop".into()),
        ("PUT", format!("/api/agents/approvals/{run}")),
        ("GET", format!("/api/projects/qa/code/{task}")),
        ("GET", "/api/projects/qa/code".into()),
        // No Browser tasks here: that address stays shut whole.
        ("POST", format!("/api/projects/qa/browser/{task}/approve")),
        ("POST", format!("/api/projects/qa/browser/{task}/cancel")),
    ];
    for path in [
        "/api/tool-approvals",
        "/api/tool-approvals/",
        "/api/tool-approvals/qa-write/",
        "/api/tool-approvals/qa-write/more",
        "//api/tool-approvals/qa-write",
        "/api//tool-approvals/qa-write",
        "/api/./tool-approvals/qa-write",
        "/api/x/../tool-approvals/qa-write",
        "/api/tool-approvals/qa%2Dwrite",
        "/API/tool-approvals/qa-write",
        "/api/agents/runs",
        "/api/agents/approvals",
        "/api/agents/approvals/qa-write",
        "/api/agents/feed/reply",
        "/api/agents/stop/",
        "/api/agents/schedules",
        "/api/admin/agents/stop",
        "/api/projects/qa/code",
        "/api/projects/qa/code/approve",
        "/api/projects/qa/code/cancel",
        "/api/chat",
    ] {
        closed.push(("POST", path.into()));
    }
    for tail in ["steer", "archive", "attachments", "cancel/"] {
        closed.push(("POST", format!("/api/agents/runs/{run}/{tail}")));
    }
    for (method, path) in &closed {
        let r = send(b.public_addr, method, path, &headers, DENY).await;
        assert_locked(&r, &format!("{method} {path}"));
    }
    assert!(waits(&b, "qa-write"));
}

#[tokio::test]
async fn only_the_one_who_was_asked_in_their_own_browser() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let grant = "44444444444444444444444444444444";
    let db = Connection::open(server_store::db_path(d.path())).unwrap();
    let n = now_ms();
    db.execute(
        "INSERT INTO device_grants VALUES(?1,?2,'QA phone',?3,?3,?4,'127.0.0.1','qa')",
        (grant, OWNER_A, n, n + DAY_MS),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,?2,'access',?3,?4,NULL,NULL)",
        (sha256_hex(DEVICE), grant, n, n + DAY_MS),
    )
    .unwrap();
    // Device tokens count only behind a trusted proxy.
    let proxy = [("TRUST_PROXY", "true".to_owned())];
    let b = boot_inner(d.path(), None, None, false, None, &proxy).await;
    let bearer = |t: &str| {
        vec![
            format!("Authorization: Bearer {t}"),
            "Content-Type: application/json".into(),
        ]
    };
    // The phone's token is a good one: not locked, it answers.
    ask(&b, "qa-before", Kind::Write);
    let r = answer(&b, "qa-before", &bearer(DEVICE), DENY).await;
    assert_eq!(r.status, 200, "{}", r.body);
    ask(&b, "qa-write", Kind::Write);
    lock(&b, d.path(), OWNER_A);
    lock(&b, d.path(), OWNER_B);
    for key in [
        SVC_A_LOCAL,
        SVC_B_CHAT,
        SVC_MULTI_OWNER,
        DEVICE,
        LEGACY_TOKEN,
    ] {
        for body in [DENY, r#"{"decision":"approve"}"#] {
            let r = answer(&b, "qa-write", &bearer(key), body).await;
            assert_eq!(r.status, 403, "{key} {body}: {}", r.body);
        }
    }
    // His browser's cookie on a request out of one of Novie's sessions is not him at the page.
    let mut hers = cookie_hdrs(b.public_addr, COOKIE_A);
    hers.push("X-Hermes-Session-Id: qa-session".into());
    assert_locked(&answer(&b, "qa-write", &hers, DENY).await, "her session");
    let r = answer(&b, "qa-write", &[], DENY).await;
    assert_eq!(r.status, 403, "signed out: {}", r.body);
    let no_csrf = vec![format!("Cookie: {COOKIE_A}")];
    let r = answer(&b, "qa-write", &no_csrf, DENY).await;
    assert_eq!(r.status, 403, "no CSRF: {}", r.body);
    // Another account, locked as well, gets the same answer as for a question nobody asked.
    let other = cookie_hdrs(b.public_addr, COOKIE_B);
    let theirs = answer(&b, "qa-write", &other, DENY).await;
    let none = answer(&b, "qa-none", &other, DENY).await;
    assert_eq!((theirs.status, &theirs.body), (404, &none.body));
    assert!(waits(&b, "qa-write"));
    assert_eq!(his(&b, "qa-write", DENY).await.status, 200);
}

#[tokio::test]
async fn novies_locked_key_answers_nothing_and_his_browser_answers_all() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot(d.path(), Some("token"), None).await;
    let (_, _, read) = unlock_and_read_months(&b, "qa-session", TOK_A_LOCAL, SVC_A_LOCAL).await;
    assert_eq!(read.status, 200, "{}", read.body);
    ask(&b, "qa-write", Kind::Write);
    let key = vec![format!("Authorization: Bearer {SVC_A_LOCAL}")];
    for body in [DENY, r#"{"decision":"approve"}"#] {
        assert_eq!(answer(&b, "qa-write", &key, body).await.status, 403);
    }
    let mut hers = cookie_hdrs(b.public_addr, COOKIE_A);
    hers.push("X-Hermes-Session-Id: qa-session".into());
    assert_locked(&answer(&b, "qa-write", &hers, DENY).await, "her session");
    assert!(waits(&b, "qa-write"));
    assert_eq!(
        his(&b, "qa-write", r#"{"decision":"approve"}"#)
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn a_lock_that_cannot_be_read_counts_as_locked() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot(d.path(), None, None).await;
    ask(&b, "qa-write", Kind::Write);
    let file = server_projects::store::user_dir(d.path(), OWNER_A)
        .unwrap()
        .join("hermes-diary-tainted.json");
    write_0600(&file, b"{ not a lock");
    let yes = r#"{"decision":"approve"}"#;
    assert_locked(&his(&b, "qa-write", yes).await, "approve");
    assert!(waits(&b, "qa-write"));
    assert_eq!(his(&b, "qa-write", DENY).await.status, 200);
}

#[tokio::test]
async fn locked_a_body_that_does_not_arrive_is_refused_like_the_rest() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    let b = boot(d.path(), None, None).await;
    ask(&b, "qa-write", Kind::Write);
    lock(&b, d.path(), OWNER_A);
    let mut s = TcpStream::connect(b.public_addr).await.unwrap();
    let head = cookie_hdrs(b.public_addr, COOKIE_A).join("\r\n");
    let raw = format!("POST /api/tool-approvals/qa-write HTTP/1.1\r\nHost: qa\r\nConnection: close\r\n{head}\r\nContent-Length: 19\r\n\r\n{{\"decision\":");
    s.write_all(raw.as_bytes()).await.unwrap();
    let mut first = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(20), s.read_exact(&mut first))
        .await
        .expect("no answer to a body that stopped")
        .unwrap();
    assert_eq!(&first, b"HTTP/1.1 403");
    assert!(waits(&b, "qa-write"));
}
