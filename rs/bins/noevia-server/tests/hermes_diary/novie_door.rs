//! Novie's door into Noevia (src/novie_door.rs), end to end: real TLS, real signatures, a made-up account with made-up
//! projects. The key is made up (the bytes 0 to 31), the certificate is the synthetic one of the storage tests.
use super::novie_switch::{collected, turn, Mac};
use super::review_fixes::external_allowed;
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use ed25519_dalek::{Signer as _, SigningKey};
use noevia_server::novie_door::{self, sign::words};
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio_rustls::client::TlsStream;

const V1: &str = "/api/novie/v1";
const PAGE: &str = "/api/novie-door";
const TOKEN: &str = "nvs_qa-novie-door-0001";
const TOKEN_ID: &str = "dededededededededededededededede";
const TASK: &str = "11111111-1111-4111-8111-111111111111";
const HIDDEN_TASK: &str = "22222222-2222-4222-8222-222222222222";
/// Stands in every text a test must not find somewhere.
const MARK: &str = "qa-lantern-words";

fn pem(kind: &str, der: &[u8]) -> String {
    format!(
        "-----BEGIN {kind}-----\n{}\n-----END {kind}-----\n",
        STANDARD.encode(der)
    )
}

fn pen(first: u8) -> SigningKey {
    let mut seed = [0u8; 32];
    for (i, b) in seed.iter_mut().enumerate() {
        *b = first + i as u8;
    }
    SigningKey::from_bytes(&seed)
}

fn put(dir: &Path, name: &str, text: &str, mode: u32) -> String {
    let path = dir.join(name);
    let _ = std::fs::remove_file(&path);
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    path.display().to_string()
}

fn settings(dir: &Path) -> Vec<(&'static str, String)> {
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(pen(0).verifying_key().as_bytes());
    let cert = include_bytes!("../fixtures/synthetic-tls/leaf.der");
    let key = include_bytes!("../fixtures/synthetic-tls/leaf.key.der");
    vec![
        (novie_door::ENABLE_ENV, "1".into()),
        (novie_door::ACCOUNT_ENV, OWNER_A.into()),
        (novie_door::BIND_ENV, "127.0.0.1:8098".into()),
        (novie_door::CLIENT_ENV, "127.0.0.1".into()),
        (
            novie_door::CERT_FILE_ENV,
            put(dir, "door.crt", &pem("CERTIFICATE", cert), 0o444),
        ),
        (
            novie_door::KEY_FILE_ENV,
            put(dir, "door.key", &pem("PRIVATE KEY", key), 0o400),
        ),
        (
            novie_door::HER_KEY_FILE_ENV,
            put(dir, "her.pem", &pem("PUBLIC KEY", &spki), 0o444),
        ),
        ("NOEVIA_FEATURE_CODE_HARNESS", "true".into()),
    ]
}

fn account(dir: &Path, who: &str) -> std::path::PathBuf {
    dir.join("users").join(who)
}

fn write(dir: &Path, who: &str, name: &str, v: &Value) {
    std::fs::write(account(dir, who).join(name), v.to_string()).unwrap();
}

fn chat(dir: &Path, id: &str, history: Value) {
    write(
        dir,
        OWNER_A,
        &format!("history-{id}.json"),
        &json!({"history": history}),
    );
}

fn code_task(dir: &Path, id: &str, project: &str, said: &str) {
    let rows = [
        json!({"job": id, "seq": 1, "type": "job.created", "at": 1_798_000_000_000_i64, "data": {"kind": "code", "projectId": project, "capabilities": ["read_repository"]}}),
        json!({"job": id, "seq": 2, "type": "checkpoint.created", "at": 1_798_000_001_000_i64, "data": {"task": said}}),
        json!({"job": id, "seq": 3, "type": "job.completed", "at": 1_798_000_002_000_i64, "data": {}}),
    ];
    let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
    let jobs = account(dir, OWNER_A).join("jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    std::fs::write(jobs.join(format!("{id}.jsonl")), text).unwrap();
}

/// One project with one of everything, one that is archived, the app's own hidden ones, and another account's.
fn furnish(dir: &Path) {
    write(
        dir,
        OWNER_A,
        "projects.json",
        &json!({"projects": [
            {"id": "proj-lamp", "name": "Lighthouse", "updatedAt": 1_798_100_000_000_i64,
             "goal": "Keep the light on", "instructions": "Answer in rhyme",
             "memories": ["The stairs have 88 steps", "  ", "The lamp is new"],
             "files": [
                {"name": "plan.md", "content": format!("{MARK} plan"), "chars": 21},
                {"name": "Notes/tide.md", "source": "Notes", "content": "tides"},
                {"name": "photo.png"}],
             "chats": [
                {"id": "c-plain", "title": "Paint", "updatedAt": 1_798_100_001_000_i64},
                {"id": "c-diary", "title": format!("{MARK} title"), "updatedAt": 2},
                {"id": "c-import", "title": "Old", "updatedAt": 3},
                {"id": "c-empty", "title": format!("{MARK} never stored"), "updatedAt": 4},
                {"id": "c-off", "title": format!("{MARK} off the record"), "record": false},
                {"id": "c-gone", "title": format!("{MARK} deleted")}]},
            {"id": "proj-old", "name": "Attic", "archived": true, "chats": [], "files": []},
            {"id": "cowork-diary-extras", "name": MARK, "goal": MARK, "chats": [], "files": []},
            {"id": "specialist-1", "name": MARK, "chats": [], "files": []}]}),
    );
    write(dir, OWNER_A, "deleted-chats.json", &json!(["c-gone"]));
    write(
        dir,
        OWNER_A,
        "imported-chats.json",
        &json!({"version": 1, "chats": {"id:x": {"chat": "c-import", "hash": "h"}}}),
    );
    chat(
        dir,
        "c-plain",
        json!([
            {"id": "m1", "role": "user", "content": "Which red?", "at": 1_798_100_000_500_i64},
            {"id": "m2", "role": "assistant", "content": "Signal red."},
            {"id": "m3", "role": "tool", "name": "web_search", "content": "a page about red"},
            {"id": "m4", "content": "nobody said who"}]),
    );
    chat(
        dir,
        "c-diary",
        json!([
            {"role": "user", "content": "What did I write?"},
            {"role": "assistant", "content": format!("{MARK} from the Diary"), "toolCalls": [{"name": "diary_search", "args": "{}"}]}]),
    );
    chat(
        dir,
        "c-import",
        json!([{"role": "user", "content": "somebody's words"}]),
    );
    chat(dir, "c-off", json!([{"role": "user", "content": MARK}]));
    chat(dir, "c-gone", json!([{"role": "user", "content": MARK}]));
    write(
        dir,
        OWNER_A,
        "free-chats.json",
        &json!([{"id": "c-free", "title": MARK}]),
    );
    code_task(dir, TASK, "proj-lamp", "Fix the bulb\nand the fuse");
    code_task(dir, HIDDEN_TASK, "cowork-diary-extras", MARK);
    write(
        dir,
        OWNER_B,
        "projects.json",
        &json!({"projects": [{"id": "proj-other", "name": MARK, "goal": MARK, "chats": [], "files": []}]}),
    );
    let db = Connection::open(server_store::db_path(dir)).unwrap();
    let n = now_ms();
    db.execute(
        "INSERT OR IGNORE INTO device_grants VALUES(?1,?2,'service:novie-door:workspace:novie',?3,?3,?4,'127.0.0.1','svc')",
        (TOKEN_ID, OWNER_A, n, n + DAY_MS),
    )
    .unwrap();
    db.execute(
        "INSERT OR IGNORE INTO device_tokens VALUES(?1,?2,'access',?3,?4,NULL,NULL)",
        (sha256_hex(TOKEN), TOKEN_ID, n, n + DAY_MS),
    )
    .unwrap();
    // Files from linked folders are only shown while it is known where the Diary lies.
    db.execute(
        "INSERT OR IGNORE INTO storage_connections(user_id,kind,base_url,corpus_root,updated_at) VALUES(?1,'webdav','https://dav.example.com','Notes/Diary',1)",
        [OWNER_A],
    )
    .unwrap();
}

struct Door {
    b: Booted,
    at: SocketAddr,
    _stop: tokio::sync::watch::Sender<bool>,
}

async fn open_with(dir: &Path, more: &[(&'static str, String)]) -> Door {
    let mut env = settings(dir);
    env.extend_from_slice(more);
    let b = boot_inner(dir, Some("token"), None, true, None, &env).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let (stop, rx) = tokio::sync::watch::channel(false);
    tokio::spawn(novie_door::run(Arc::clone(&b.app), listener, rx));
    Door { b, at, _stop: stop }
}

/// The house as furnished, the door there, his switch on.
async fn open(dir: &Path) -> Door {
    seed(dir);
    furnish(dir);
    let d = open_with(dir, &[]).await;
    let r = d.set(true).await;
    assert_eq!(
        (r.status, &r.json()["on"]),
        (200, &json!(true)),
        "{}",
        r.body
    );
    d
}

fn nonce() -> String {
    static N: AtomicU64 = AtomicU64::new(1);
    format!("{:032x}", N.fetch_add(1, Ordering::SeqCst))
}

fn now_s() -> i64 {
    now_ms() / 1000
}

/// A request as her command writes it, and every way it can be spoiled.
#[derive(Clone)]
struct Ask {
    method: &'static str,
    /// What is signed, and what is sent.
    signed: String,
    sent: String,
    body: (&'static str, &'static str),
    time: i64,
    nonce: String,
    pen: u8,
    token: &'static str,
    more: Vec<String>,
}

fn get_(path: &str) -> Ask {
    let target = format!("{V1}{path}");
    Ask {
        method: "GET",
        signed: target.clone(),
        sent: target,
        body: ("", ""),
        time: now_s(),
        nonce: nonce(),
        pen: 0,
        token: TOKEN,
        more: Vec::new(),
    }
}

impl Ask {
    fn headers(&self) -> Vec<String> {
        let time = self.time.to_string();
        let text = words(
            self.method,
            &self.signed,
            self.body.0.as_bytes(),
            &time,
            &self.nonce,
        );
        let signature = STANDARD.encode(pen(self.pen).sign(text.as_bytes()).to_bytes());
        let mut h = vec![
            format!("Authorization: Bearer {}", self.token),
            format!("X-Novie-Time: {time}"),
            format!("X-Novie-Nonce: {}", self.nonce),
            format!("X-Novie-Signature: {signature}"),
        ];
        h.extend(self.more.iter().cloned());
        h
    }

    fn raw(&self) -> Vec<u8> {
        let mut raw = format!("{} {} HTTP/1.1\r\nHost: door\r\n", self.method, self.sent);
        for h in self.headers() {
            raw.push_str(&h);
            raw.push_str("\r\n");
        }
        if !self.body.1.is_empty() {
            raw.push_str(&format!("Content-Length: {}\r\n", self.body.1.len()));
        }
        raw.push_str("\r\n");
        raw.push_str(self.body.1);
        raw.into_bytes()
    }
}

impl Door {
    async fn line(&self) -> std::io::Result<TlsStream<TcpStream>> {
        use tokio_rustls::rustls::{crypto::ring, pki_types, ClientConfig, RootCertStore};
        let mut roots = RootCertStore::empty();
        let ca = include_bytes!("../fixtures/synthetic-tls/ca.der");
        roots
            .add(pki_types::CertificateDer::from(ca.to_vec()))
            .unwrap();
        let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let stream = TcpStream::connect(self.at).await?;
        let name = pki_types::ServerName::try_from("127.0.0.1").unwrap();
        tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(name, stream)
            .await
    }

    async fn ask(&self, ask: &Ask) -> Reply {
        say(&mut self.line().await.unwrap(), &ask.raw())
            .await
            .unwrap()
    }

    async fn get(&self, path: &str) -> Reply {
        self.ask(&get_(path)).await
    }

    /// All pieces of an answer that must be fine.
    async fn pieces(&self, path: &str) -> Vec<Value> {
        let r = self.get(path).await;
        assert_eq!(r.status, 200, "{path}: {}", r.body);
        r.json()["pieces"].as_array().unwrap().clone()
    }

    async fn no(&self, ask: &Ask) -> (u16, String) {
        let r = self.ask(ask).await;
        assert!(!r.body.contains("pieces"), "{}", r.body);
        (
            r.status,
            r.json()["error"].as_str().unwrap_or("").to_owned(),
        )
    }

    async fn his(&self, method: &str, path: &str, body: &str) -> Reply {
        let h = cookie_hdrs(self.b.public_addr, COOKIE_A);
        send(self.b.public_addr, method, path, &h, body).await
    }

    async fn set(&self, on: bool) -> Reply {
        self.his("POST", PAGE, &json!({"on": on}).to_string()).await
    }

    async fn last(&self) -> Vec<Value> {
        let r = self.his("GET", &format!("{PAGE}/last"), "").await;
        assert_eq!(r.status, 200, "{}", r.body);
        r.json()["entries"].as_array().unwrap().clone()
    }

    async fn diary(&self, on: bool) {
        if on {
            collected(&self.b, &Mac::new(7)).await;
        } else {
            assert_eq!(turn(&self.b, false).await.status, 200);
        }
    }
}

/// One request and its answer on a connection that stays open. `None`: it was ended.
async fn say(line: &mut TlsStream<TcpStream>, raw: &[u8]) -> Option<Reply> {
    line.write_all(raw).await.ok()?;
    line.flush().await.ok()?;
    let read = async {
        let (mut all, mut buf) = (Vec::new(), vec![0u8; 64 * 1024]);
        loop {
            let n = line.read(&mut buf).await.ok().filter(|n| *n > 0)?;
            all.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&all);
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let head = head.to_ascii_lowercase();
            let long: usize = head
                .split("content-length: ")
                .nth(1)?
                .lines()
                .next()?
                .parse()
                .ok()?;
            if body.len() >= long {
                let status = head.split_whitespace().nth(1)?.parse().ok()?;
                return Some(Reply {
                    status,
                    body: body.to_owned(),
                });
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), read)
        .await
        .unwrap()
}

fn find<'a>(pieces: &'a [Value], id: &str) -> &'a Value {
    pieces
        .iter()
        .find(|p| p["id"] == id)
        .unwrap_or_else(|| panic!("{id} in {pieces:?}"))
}

fn no(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

// ── off by default ──

#[tokio::test]
async fn without_the_setting_nothing_is_different_and_nobody_listens() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    furnish(d.path());
    let b = boot_inner(d.path(), Some("token"), None, true, None, &[]).await;
    let (_stop, rx) = tokio::sync::watch::channel(false);
    assert!(novie_door::start(&b.app, rx).await.unwrap().is_none());
    // As if the addresses meant nothing: the answer of an address that never meant anything.
    let h = cookie_hdrs(b.public_addr, COOKIE_A);
    for (method, path, nonsense) in [
        ("GET", PAGE, "/api/novie-dxxr"),
        ("POST", PAGE, "/api/novie-dxxr"),
        ("GET", "/api/novie-door/last", "/api/novie-dxxr/last"),
        ("GET", "/api/novie/v1/projects", "/api/novie/vx/projects"),
    ] {
        let got = send(b.public_addr, method, path, &h, r#"{"on":true}"#).await;
        let want = send(b.public_addr, method, nonsense, &h, r#"{"on":true}"#).await;
        assert_eq!((got.status, &got.body), (want.status, &want.body), "{path}");
        assert_ne!(got.status, 200);
    }
    // The scope is no scope: the same words as for a made-up one.
    let mint = |scope: &str| json!({"label": "x", "scopes": [scope]}).to_string();
    let url = "/api/admin/service-tokens";
    let got = send(b.public_addr, "POST", url, &h, &mint("workspace:novie")).await;
    let want = send(b.public_addr, "POST", url, &h, &mint("workspace:nobody")).await;
    assert_eq!((got.status, &got.body), (want.status, &want.body));
    assert_eq!(got.status, 400);
    assert!(!got.body.contains("novie"));
    assert!(!account(d.path(), OWNER_A).join("novie-door.json").exists());
}

#[tokio::test]
async fn set_up_it_is_still_shut_until_he_turns_it_on() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    furnish(d.path());
    let door = open_with(d.path(), &[]).await;
    assert_eq!(door.no(&get_("/projects")).await, no(403, "off"));
    let state = door.his("GET", PAGE, "").await;
    assert_eq!(state.status, 200);
    let v = state.json();
    assert_eq!(
        (&v["on"], &v["changedAt"], &v["diary"]),
        (&json!(false), &Value::Null, &json!(false))
    );
    assert_eq!(
        (&v["token"]["id"], &v["token"]["label"]),
        (&json!(TOKEN_ID), &json!("novie-door"))
    );
    assert!(!state.body.contains(TOKEN));
    let on = door.set(true).await.json();
    assert_eq!(on["on"], true);
    assert!(on["changedAt"].as_i64().unwrap() >= now_s() - 5);
    assert_eq!(door.get("/projects").await.status, 200);
}

// ── what she reads, and who wrote it ──

#[tokio::test]
async fn she_reads_his_projects_and_every_piece_says_who_wrote_it() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let all = door.pieces("/projects").await;
    let ids: Vec<&str> = all.iter().map(|p| p["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["proj-lamp", "proj-old"]);
    assert_eq!(
        all[0],
        json!({"id": "proj-lamp", "kind": "project", "by": "him", "title": "Lighthouse", "at": 1_798_100_000})
    );
    assert_eq!(all[1]["state"], "archived");

    let parts = door.pieces("/projects/proj-lamp").await;
    let goal = find(&parts, "goal");
    assert_eq!(
        goal,
        &json!({"id": "goal", "kind": "goal", "by": "him", "text": "Keep the light on", "size": 17})
    );
    assert_eq!(find(&parts, "instructions")["by"], "him");
    let memory = find(&parts, "memory");
    assert_eq!(
        (&memory["by"], &memory["size"]),
        (&json!("him"), &json!(39))
    );
    let docs: Vec<&Value> = parts.iter().filter(|p| p["kind"] == "document").collect();
    assert_eq!(docs.len(), 3);
    assert!(docs
        .iter()
        .all(|p| p["by"] == "foreign" && p.get("text").is_none()));
    for p in &parts {
        assert!(p.get("text").is_none() || p["kind"] == "goal" || p["kind"] == "instructions");
    }

    let lines = door.pieces("/projects/proj-lamp/items/memory").await;
    let texts: Vec<&str> = lines.iter().map(|p| p["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["The stairs have 88 steps", "The lamp is new"]);
    assert!(lines
        .iter()
        .all(|p| p["by"] == "him" && p["kind"] == "memory"));
    let one = door.pieces("/projects/proj-lamp/items/instructions").await;
    assert_eq!(
        (&one[0]["text"], &one[0]["by"]),
        (&json!("Answer in rhyme"), &json!("him"))
    );

    let read = |doc: &Value| {
        format!(
            "/projects/proj-lamp/items/{}",
            doc["id"].as_str().unwrap().replace(':', "%3A")
        )
    };
    let plan = door.pieces(&read(docs[0])).await;
    assert_eq!(
        (&plan[0]["title"], &plan[0]["by"]),
        (&json!("plan.md"), &json!("foreign"))
    );
    assert_eq!(plan[0]["text"], format!("{MARK} plan"));
    let photo = door.pieces(&read(docs[2])).await;
    assert_eq!(
        (&photo[0]["state"], photo[0].get("text")),
        (&json!("no_text"), None)
    );

    // A chat: its title is nobody's for sure, each message says whose it is, a missing role is foreign.
    let chat = door
        .pieces("/projects/proj-lamp/items/chat%3Ac-plain")
        .await;
    let by: Vec<(&str, &str)> = chat
        .iter()
        .map(|p| (p["kind"].as_str().unwrap(), p["by"].as_str().unwrap()))
        .collect();
    assert_eq!(
        by,
        [
            ("chat", "foreign"),
            ("message", "him"),
            ("message", "assistant"),
            ("message", "foreign"),
            ("message", "foreign")
        ]
    );
    assert_eq!(
        (&chat[1]["text"], &chat[1]["at"]),
        (&json!("Which red?"), &json!(1_798_100_000))
    );
    // Imported: written by whoever it was, not by him.
    let old = door.pieces("/projects/proj-lamp/items/chat:c-import").await;
    assert_eq!(old[1]["by"], "foreign");
    // A list of imports that can't be read: nobody is guessed.
    std::fs::write(account(d.path(), OWNER_A).join("imported-chats.json"), "{").unwrap();
    let chat = door.pieces("/projects/proj-lamp/items/chat:c-plain").await;
    assert_eq!(
        (&chat[1]["by"], &chat[2]["by"]),
        (&json!("foreign"), &json!("assistant"))
    );

    let code = door.pieces("/code").await;
    assert_eq!(code.len(), 1, "{code:?}");
    assert_eq!(
        (&code[0]["id"], &code[0]["by"]),
        (&json!(TASK), &json!("foreign"))
    );
    assert_eq!(
        (&code[0]["title"], &code[0]["state"]),
        (&json!("Fix the bulb"), &json!("completed"))
    );
    let task = door.pieces(&format!("/code/{TASK}")).await;
    assert_eq!(task[0]["text"], "Fix the bulb\nand the fuse");
}

#[tokio::test]
async fn a_question_waits_with_its_tools_name_and_without_a_word_of_a_diary_chat() {
    use noevia_server::approval_registry::{Kind, Question};
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    assert!(door.pieces("/waiting").await.is_empty());
    for (id, chat, user) in [
        ("q-plain", "c-plain", OWNER_A),
        ("q-diary", "c-diary", OWNER_A),
        ("q-free", "c-free", OWNER_A),
        ("q-other", "c-plain", OWNER_B),
    ] {
        let question = Question {
            id: id.into(),
            user: user.into(),
            kind: Kind::Write,
            chat: Some(chat.into()),
            scope: None,
            binding: None,
            once: false,
        };
        door.b.app.approvals.open(question).unwrap();
        let card = json!({"name": "write_file", "args": MARK});
        assert!(door.b.app.approvals.show(user, id, &card));
    }
    let r = door.get("/waiting").await;
    assert!(!r.body.contains(MARK), "{}", r.body);
    let got = r.json()["pieces"].as_array().unwrap().clone();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(
        find(&got, "q-plain"),
        &json!({"id": "q-plain", "kind": "question", "by": "foreign", "title": "write_file", "state": "waiting"})
    );
    assert_eq!(
        find(&got, "q-diary"),
        &json!({"id": "q-diary", "kind": "question", "by": "foreign", "state": "diary"})
    );
    // Seeing a question answers none.
    assert_eq!(door.b.app.approvals.pending_len(), 4);
}

// ── the Diary ──

#[tokio::test]
async fn a_chat_that_used_the_diary_is_shut_with_his_diary_switch_off() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let list = door.get("/projects/proj-lamp").await;
    assert!(!list.body.contains(MARK), "{}", list.body);
    let parts = list.json()["pieces"].as_array().unwrap().clone();
    assert_eq!(
        find(&parts, "chat:c-diary"),
        &json!({"id": "chat:c-diary", "kind": "chat", "by": "foreign", "at": 0, "state": "diary"})
    );
    // Listed, but nothing is stored that could be looked at: counts as one that did.
    assert_eq!(find(&parts, "chat:c-empty")["state"], "diary");
    assert_eq!(find(&parts, "chat:c-plain")["title"], "Paint");
    for id in ["c-diary", "c-empty"] {
        let r = door
            .get(&format!("/projects/proj-lamp/items/chat:{id}"))
            .await;
        assert_eq!(
            (r.status, r.body.as_str()),
            (403, r#"{"error":"diary_off"}"#)
        );
    }
    // There is no search in the list, under any name.
    for path in [
        "/search?q=lantern",
        "/projects/proj-lamp/search?q=lantern",
        "/projects?q=lantern",
    ] {
        assert_eq!(door.no(&get_(path)).await, no(404, "missing"), "{path}");
    }
    assert!(!d
        .path()
        .join("users")
        .join(OWNER_A)
        .join("hermes-diary-tainted.json")
        .exists());
    let last = door.last().await;
    assert!(last
        .iter()
        .any(|e| e["kind"] == "chat" && e["result"] == "diary_off" && e["diary"] == true));
}

#[tokio::test]
async fn with_it_on_reading_one_is_a_diary_read_with_lock_and_log() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    door.diary(true).await;
    assert_eq!(door.his("GET", PAGE, "").await.json()["diary"], true);
    let model_key = || {
        let token_id = TOK_A_LOCAL.to_owned();
        EgressContext::for_source_with_scope(
            Arc::clone(&door.b.app.egress_source),
            Some(OWNER_A.into()),
            CredentialScope::ServiceToken { token_id },
            LineageHeader::Absent,
        )
    };
    // A list has no title of it even now, and is no Diary read. Nor is a chat that never used it.
    let list = door.get("/projects/proj-lamp").await;
    assert!(!list.body.contains(MARK), "{}", list.body);
    door.pieces("/projects/proj-lamp/items/chat:c-plain").await;
    assert!(egress::scope_context(model_key(), external_allowed()).await);

    let chat = door.pieces("/projects/proj-lamp/items/chat:c-diary").await;
    assert_eq!(chat[0]["title"], format!("{MARK} title"));
    assert_eq!(chat[2]["text"], format!("{MARK} from the Diary"));
    assert!(!egress::scope_context(model_key(), external_allowed()).await);
    let audit = owner_call(&door.b, "GET", "audit", COOKIE_A, Value::Null).await;
    let entries = audit.json();
    let rows = entries["entries"]
        .as_array()
        .or_else(|| entries["audit"].as_array())
        .unwrap()
        .clone();
    let read: Vec<&Value> = rows
        .iter()
        .filter(|e| e["operation"] == "read_chat")
        .collect();
    assert_eq!(read.len(), 1, "{}", audit.body);
    assert_eq!(
        (&read[0]["tokenId"], &read[0]["eventType"]),
        (&json!(TOK_A_LOCAL), &json!("read"))
    );
    assert!(!audit.body.contains(MARK) && !audit.body.contains("c-diary"));

    // With the lock on: her door still opens, his switch still moves, his own work goes on.
    assert_eq!(door.get("/projects").await.status, 200);
    assert_eq!(door.his("GET", PAGE, "").await.status, 200);
    // Off again, and it is shut again.
    door.diary(false).await;
    let again = get_("/projects/proj-lamp/items/chat:c-diary");
    assert_eq!(door.no(&again).await, no(403, "diary_off"));
}

#[tokio::test]
async fn no_lock_no_text() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    door.diary(true).await;
    // The lock can't be written: a folder is in the place of its file.
    let file = account(d.path(), OWNER_A).join("hermes-diary-tainted.json");
    let _ = std::fs::remove_file(&file);
    std::fs::create_dir(&file).unwrap();
    let r = door.get("/projects/proj-lamp/items/chat:c-diary").await;
    assert_eq!(
        (r.status, r.body.as_str()),
        (403, r#"{"error":"diary_off"}"#)
    );
}

#[tokio::test]
async fn what_is_off_the_record_deleted_hidden_or_the_diarys_does_not_exist() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    furnish(d.path());
    let file = account(d.path(), OWNER_A).join("projects.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    // A copy of a Diary file, made before the Diary folder was chosen.
    v["projects"][0]["files"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "Notes/Diary/2031-01.md", "source": "Notes", "content": MARK}));
    v["projects"][0]["files"][0]["content"] = json!("plain");
    std::fs::write(&file, v.to_string()).unwrap();
    let door = open_with(d.path(), &[]).await;
    door.set(true).await;
    door.diary(true).await;
    let mut seen = String::new();
    for path in [
        "/projects",
        "/projects/proj-lamp",
        "/projects/proj-old",
        "/code",
        "/waiting",
    ] {
        seen.push_str(&door.get(path).await.body);
    }
    assert!(!seen.contains(MARK), "{seen}");
    for gone in [
        "c-off",
        "c-gone",
        "c-free",
        "Diary",
        "2031",
        "cowork-",
        "specialist",
        HIDDEN_TASK,
    ] {
        assert!(!seen.contains(gone), "{gone}: {seen}");
    }
    let digest = sha256_hex("Notes\0Notes/Diary/2031-01.md");
    for path in [
        "/projects/proj-lamp/items/chat:c-off".to_owned(),
        "/projects/proj-lamp/items/chat:c-gone".into(),
        "/projects/proj-lamp/items/chat:c-free".into(),
        format!("/projects/proj-lamp/items/doc:{}", &digest[..24]),
        "/projects/proj-lamp/items/note".into(),
        "/projects/proj-old/items/goal".into(),
        "/projects/proj-old/items/memory".into(),
        "/projects/cowork-diary-extras".into(),
        "/projects/specialist-1/items/goal".into(),
        // Another account's, and one that never was: the same answer.
        "/projects/proj-other".into(),
        "/projects/proj-other/items/goal".into(),
        "/projects/proj-never".into(),
        format!("/code/{HIDDEN_TASK}"),
        "/code/33333333-3333-4333-8333-333333333333".into(),
    ] {
        assert_eq!(door.no(&get_(&path)).await, no(404, "missing"), "{path}");
    }
    // Deleted while the door is open.
    write(d.path(), OWNER_A, "projects.json", &json!({"projects": []}));
    assert_eq!(
        door.no(&get_("/projects/proj-lamp")).await,
        no(404, "missing")
    );
}

// ── who gets in ──

#[tokio::test]
async fn a_request_that_is_not_exactly_hers_now_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let good = || get_("/projects");
    let change = |f: &dyn Fn(&mut Ask)| {
        let mut a = good();
        f(&mut a);
        a
    };
    let cases = [
        (
            "another path",
            change(&|a| a.sent = format!("{V1}/waiting")),
            no(403, "signature"),
        ),
        (
            "another query",
            change(&|a| a.sent.push_str("?after=0.0")),
            no(403, "signature"),
        ),
        (
            "another spelling",
            change(&|a| a.sent = format!("{V1}/project%73")),
            no(403, "signature"),
        ),
        (
            "with a host in it",
            change(&|a| a.sent = format!("https://door{V1}/projects")),
            no(403, "signature"),
        ),
        (
            "a body put in",
            change(&|a| a.body = ("", "x")),
            no(403, "signature"),
        ),
        (
            "another body",
            change(&|a| a.body = ("x", "y")),
            no(403, "signature"),
        ),
        (
            "another's key",
            change(&|a| a.pen = 1),
            no(403, "signature"),
        ),
        ("61 s late", change(&|a| a.time -= 62), no(403, "late")),
        ("61 s early", change(&|a| a.time += 62), no(403, "late")),
        (
            "no such token",
            change(&|a| a.token = "nvs_qa-nobody"),
            no(401, "key"),
        ),
        (
            "his model key",
            change(&|a| a.token = SVC_A_LOCAL),
            no(401, "key"),
        ),
        (
            "a chat key",
            change(&|a| a.token = SVC_B_CHAT),
            no(401, "key"),
        ),
        (
            "a web key",
            change(&|a| a.token = SVC_C_WEB),
            no(401, "key"),
        ),
        (
            "the old key of the app",
            change(&|a| a.token = LEGACY_TOKEN),
            no(401, "key"),
        ),
        (
            "forwarded",
            change(&|a| a.more = vec!["X-Forwarded-For: 127.0.0.1".into()]),
            no(401, "key"),
        ),
        (
            "through a proxy",
            change(&|a| a.more = vec!["Via: 1.1 x".into()]),
            no(401, "key"),
        ),
        (
            "through the tunnel",
            change(&|a| a.more = vec!["CF-Ray: x".into()]),
            no(401, "key"),
        ),
        (
            "two tokens",
            change(&|a| a.more = vec![format!("Authorization: Bearer {TOKEN}")]),
            no(401, "key"),
        ),
        (
            "two times",
            change(&|a| a.more = vec!["X-Novie-Time: 1".into()]),
            no(403, "signature"),
        ),
    ];
    for (what, ask, want) in cases {
        assert_eq!(door.no(&ask).await, want, "{what}");
    }
    // Unsigned: his cookie or the token alone are nothing.
    for lines in [
        format!("Authorization: Bearer {TOKEN}\r\n"),
        format!("Cookie: {COOKIE_A}\r\n"),
        format!("Authorization: Bearer {TOKEN}\r\nCookie: {COOKIE_A}\r\nX-CSRF-Token: csrf\r\n"),
        String::new(),
    ] {
        let raw = format!("GET {V1}/projects HTTP/1.1\r\nHost: door\r\n{lines}\r\n");
        let r = say(&mut door.line().await.unwrap(), raw.as_bytes())
            .await
            .unwrap();
        assert!(
            matches!(r.status, 401 | 403) && !r.body.contains("pieces"),
            "{}",
            r.body
        );
    }
    // Signed and hers, but not on the list, or not a read.
    for (method, path) in [
        ("POST", "/projects"),
        ("DELETE", "/projects/proj-lamp"),
        ("PUT", "/projects/proj-lamp/items/goal"),
        ("GET", "/diary"),
        ("GET", "/projects/proj-lamp/chats"),
        ("GET", "/projects/"),
        ("GET", "/../../projects"),
        ("GET", "/projects?after=x"),
        ("GET", "/projects?after=9.0"),
        ("GET", "/projects?token=x"),
    ] {
        let mut ask = get_(path);
        ask.method = method;
        assert_eq!(door.no(&ask).await, no(404, "missing"), "{method} {path}");
    }
    for path in [
        "/api/projects",
        "/api/workspace",
        "/",
        "/api/novie-door",
        "/api/diary/today",
    ] {
        let mut ask = get_("");
        (ask.signed, ask.sent) = (path.into(), path.into());
        assert_eq!(door.no(&ask).await, no(404, "missing"), "{path}");
    }
    // And the plain one still works, also with his cookie beside it, which changes nothing.
    let mut ask = good();
    ask.more = vec![format!("Cookie: {COOKIE_B}")];
    let r = door.ask(&ask).await;
    assert!(r.status == 200 && r.body.contains("proj-lamp") && !r.body.contains("proj-other"));
}

#[tokio::test]
async fn a_number_counts_once_also_after_a_restart() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let ask = get_("/projects");
    assert_eq!(door.ask(&ask).await.status, 200);
    assert_eq!(door.no(&ask).await, no(403, "twice"));
    // The same number under a new signature.
    let mut other = get_("/waiting");
    other.nonce = ask.nonce.clone();
    assert_eq!(door.no(&other).await, no(403, "twice"));
    // One that was refused because the switch was off doesn't come alive when he turns it on.
    door.set(false).await;
    let early = get_("/projects");
    assert_eq!(door.no(&early).await, no(403, "off"));
    door.set(true).await;
    assert_eq!(door.no(&early).await, no(403, "twice"));
    drop(door);
    let door = open_with(d.path(), &[]).await;
    assert_eq!(door.no(&ask).await, no(403, "twice"));
    assert_eq!(
        door.get("/projects").await.status,
        200,
        "the switch is still on"
    );
    // The list of numbers can't be written, or read at the next start: nothing is answered.
    drop(door);
    let list = account(d.path(), OWNER_A).join("novie-door-used.txt");
    std::fs::write(&list, "{\n").unwrap();
    let door = open_with(d.path(), &[]).await;
    assert_eq!(door.no(&get_("/projects")).await, no(503, "unavailable"));
    std::fs::remove_file(&list).unwrap();
    std::fs::create_dir(&list).unwrap();
    assert_eq!(door.no(&get_("/projects")).await, no(503, "unavailable"));
}

#[tokio::test]
async fn another_machine_gets_nothing_and_the_public_way_does_not_know_the_list() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    // On the public listener her good request is any service key on any address: refused, with a cookie or without.
    for more in [vec![], cookie_hdrs(door.b.public_addr, COOKIE_A)] {
        for path in ["/projects", "/waiting"] {
            let ask = get_(path);
            let mut h = ask.headers();
            h.extend(more.iter().cloned());
            let r = send(door.b.public_addr, "GET", &ask.sent, &h, "").await;
            assert_eq!(
                (r.status, r.body.as_str()),
                (403, r#"{"error":"forbidden"}"#)
            );
        }
    }
    let h = cookie_hdrs(door.b.public_addr, COOKIE_A);
    let r = send(door.b.public_addr, "GET", &format!("{V1}/projects"), &h, "").await;
    assert!(
        r.status != 200 && !r.body.contains("proj-lamp"),
        "{}",
        r.body
    );
    // Nor on the Diary's door.
    let ask = get_("/projects");
    let r = send(door.b.internal_addr, "GET", &ask.sent, &ask.headers(), "").await;
    assert_eq!(r.status, 404);
    drop(door);
    let elsewhere = [(novie_door::CLIENT_ENV, "127.0.0.2".to_owned())];
    let door = open_with(d.path(), &elsewhere).await;
    assert!(door.line().await.is_err(), "not even the certificate");
}

#[tokio::test]
async fn her_key_opens_none_of_his_addresses() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let addr = door.b.public_addr;
    let key = vec![
        format!("Authorization: Bearer {TOKEN}"),
        "Content-Type: application/json".into(),
    ];
    let mut beside = cookie_hdrs(addr, COOKIE_A);
    beside.push(key[0].clone());
    for (method, path) in [
        ("GET", "/api/workspace"),
        ("GET", "/api/projects/proj-lamp/chats"),
        ("GET", "/api/chats/c-plain/history"),
        ("POST", "/api/projects/proj-lamp/config"),
        ("POST", "/api/projects"),
        ("DELETE", "/api/projects/proj-lamp"),
        ("POST", "/api/chat"),
        ("POST", "/api/agents/runs"),
        ("POST", "/api/web/search"),
        ("GET", "/api/code/tasks"),
        ("GET", "/api/account"),
        ("GET", "/api/admin/service-tokens"),
        ("POST", "/api/admin/service-tokens"),
        ("GET", "/api/diary/today"),
        ("GET", "/api/diary/hermes-bridge/novie-switch"),
        ("POST", "/api/diary/hermes-bridge/novie-switch/enable"),
        ("POST", "/api/tool-approval"),
        ("GET", "/v1/models"),
        ("POST", "/v1/chat/completions"),
        ("GET", "/app/hermes/"),
        ("GET", PAGE),
        ("POST", PAGE),
        ("GET", "/api/novie-door/last"),
    ] {
        for (how, h) in [("alone", &key), ("beside his cookie", &beside)] {
            let r = send(addr, method, path, h, r#"{"on":false}"#).await;
            // Where some service key may ask, his cookie may count for itself; the key beside it never opens more.
            let some_key_may = ["/api/chat", "/api/agents/runs", "/api/web/search"].contains(&path);
            let refused = matches!(r.status, 401 | 403);
            if some_key_may && how != "alone" && !refused {
                let without = cookie_hdrs(addr, COOKIE_A);
                let his = send(addr, method, path, &without, r#"{"on":false}"#).await;
                assert_eq!((r.status, &r.body), (his.status, &his.body), "{path}");
                continue;
            }
            assert!(
                matches!(r.status, 401 | 403),
                "{method} {path} {how}: {} {}",
                r.status,
                r.body
            );
        }
    }
    let r = say(&mut door.line().await.unwrap(), &get_("/projects").raw())
        .await
        .unwrap();
    assert_eq!(r.status, 200, "nothing of that turned it off");
    // The Diary's own door: neither with her door key as the grant nor beside a grant.
    let h = bridge_hdrs(TOKEN, "novie-diary-switch", TOKEN);
    let r = send(door.b.internal_addr, "GET", READ_MONTHS, &h, "").await;
    assert!(matches!(r.status, 401 | 403), "{}", r.body);
}

/// Runs the command as somebody with a shell in the app's container would. What it printed, and its exit code.
fn make_key(dir: &Path, account: &str, folder: &Path) -> (String, Option<i32>) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_noevia-server"))
        .args(["--novie-door-key".as_ref(), folder.as_os_str()])
        .env_clear()
        .env("UI_DATA_DIR", dir)
        .env(novie_door::ENABLE_ENV, "1")
        .env(novie_door::ACCOUNT_ENV, account)
        .output()
        .unwrap();
    assert!(out.stdout.is_empty());
    (String::from_utf8(out.stderr).unwrap(), out.status.code())
}

fn her_grants(db: &Connection) -> Vec<(String, String)> {
    let mut rows = db
        .prepare("SELECT user_id, id FROM device_grants WHERE client_name LIKE '%workspace:novie%'")
        .unwrap();
    let all = rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    all.map(Result::unwrap).collect()
}

#[tokio::test]
async fn her_key_is_made_by_the_command_one_at_a_time_and_its_token_is_only_in_the_file() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let away = tempfile::tempdir().unwrap();
    let db = Connection::open(server_store::db_path(d.path())).unwrap();
    // The account has ten other keys here: no room, and the key there was lives on.
    let (said, code) = make_key(d.path(), OWNER_A, &away.path().join("full"));
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("at most 6") && !away.path().join("full").exists());
    assert_eq!(door.get("/projects").await.status, 200);
    db.execute(
        "DELETE FROM device_grants WHERE id NOT IN (?1,?2)",
        [TOKEN_ID, TOK_A_LOCAL],
    )
    .unwrap();
    let before = db
        .query_row("SELECT count(*) FROM audit_events", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap();
    let mut tokens = vec![TOKEN.to_owned()];
    let mut ended = TOKEN_ID.to_owned();
    for name in ["one", "two"] {
        let folder = away.path().join(name);
        let (said, code) = make_key(d.path(), OWNER_A, &folder);
        assert_eq!(code, Some(0), "{said}");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&folder), mode(&folder.join("token"))), (0o700, 0o600));
        let token = std::fs::read_to_string(folder.join("token"))
            .unwrap()
            .trim_end()
            .to_owned();
        assert!(token.starts_with("nvs_") && token.len() > 40);
        // One key, the new one; the one before has ended; the ids are said, the token isn't.
        let grants = her_grants(&db);
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0].0, OWNER_A);
        assert!(
            said.contains(&grants[0].1) && said.contains(&format!("{ended} has ended")),
            "{said}"
        );
        assert!(!said.contains(&token) && !said.contains("nvs_"), "{said}");
        for old in &tokens {
            let mut ask = get_("/projects");
            ask.token = Box::leak(old.clone().into_boxed_str());
            assert_eq!(door.no(&ask).await, no(401, "key"));
        }
        let mut ask = get_("/projects");
        ask.token = Box::leak(token.clone().into_boxed_str());
        assert_eq!(door.ask(&ask).await.status, 200);
        ended = grants[0].1.clone();
        tokens.push(token);
    }
    // A line for each key that ended and each that was made: which, what for, by the command, and no token.
    let rows: Vec<(String, Option<String>, String, String, i64)> = db
        .prepare("SELECT action, actor_user_id, target_user_id, detail, created_at FROM audit_events ORDER BY rowid")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap()
        .map(Result::unwrap)
        .skip(before as usize)
        .collect();
    let actions: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let (gone, made) = ("service_token.revoke", "service_token.create");
    assert_eq!(actions, [gone, made, gone, made]);
    for (_, actor, target, detail, at) in &rows {
        let v: Value = serde_json::from_str(detail).unwrap();
        assert_eq!((actor, target.as_str()), (&None, OWNER_A));
        assert_eq!(
            (&v["scopes"], &v["via"]),
            (&json!(["workspace:novie"]), &json!("novie-door-key"))
        );
        assert_eq!(v["grantId"].as_str().unwrap().len(), 32);
        assert!((now_ms() - at).abs() < 60_000);
        assert!(!detail.contains("nvs_"));
    }
    // The database has only its checksum.
    let bytes = std::fs::read(server_store::db_path(d.path())).unwrap();
    for token in &tokens[1..] {
        assert!(!bytes.windows(token.len()).any(|w| w == token.as_bytes()));
    }
}

#[tokio::test]
async fn the_command_makes_no_key_for_anybody_else_or_into_a_place_that_is_not_new() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let away = tempfile::tempdir().unwrap();
    let db = Connection::open(server_store::db_path(d.path())).unwrap();
    // Room for a key, so that each refusal has the reason it names.
    db.execute(
        "DELETE FROM device_grants WHERE id NOT IN (?1,?2)",
        [TOKEN_ID, TOK_A_LOCAL],
    )
    .unwrap();
    let refused = |account: &str, folder: &Path, why: &str| {
        let there = folder.exists();
        let (said, code) = make_key(d.path(), account, folder);
        assert_eq!(code, Some(1), "{said}");
        assert!(
            said.contains("no key made") && said.contains(why) && !said.contains("nvs_"),
            "{said}"
        );
        assert_eq!(folder.exists(), there, "nothing is left behind");
        assert!(!folder.join("token").exists());
        assert_eq!(
            her_grants(&db),
            [(OWNER_A.to_owned(), TOKEN_ID.to_owned())],
            "{said}"
        );
    };
    let new = away.path().join("new");
    refused(
        "00000000-0000-4000-8000-00000000dead",
        &new,
        "is no active administrator",
    );
    refused("", &new, "have to be set here");
    for spoil in ["role='member'", "disabled_at=1"] {
        db.execute(
            &format!("UPDATE users SET {spoil} WHERE id='{OWNER_B}'"),
            [],
        )
        .unwrap();
        refused(OWNER_B, &new, "is no active administrator");
        db.execute(
            &format!("UPDATE users SET role='admin', disabled_at=NULL WHERE id='{OWNER_B}'"),
            [],
        )
        .unwrap();
    }
    refused(OWNER_A, away.path(), "has to be new");
    refused(
        OWNER_A,
        &away.path().join("no/such"),
        "want an absolute path of a new folder",
    );
    refused(
        OWNER_A,
        Path::new("relative"),
        "want an absolute path of a new folder",
    );
    refused(
        OWNER_A,
        &d.path().join("in-the-data"),
        "want an absolute path of a new folder",
    );
    let link = away.path().join("link");
    std::os::unix::fs::symlink(d.path(), &link).unwrap();
    refused(
        OWNER_A,
        &link.join("in-the-data"),
        "want an absolute path of a new folder",
    );
    assert_eq!(
        door.get("/projects").await.status,
        200,
        "the key there was lives on"
    );
    // Made for another administrator (somebody changed the setting for the command): this door is not theirs.
    let (said, code) = make_key(d.path(), OWNER_B, &new);
    assert_eq!(code, Some(0), "{said}");
    let mut ask = get_("/projects");
    let token = std::fs::read_to_string(new.join("token")).unwrap();
    ask.token = Box::leak(token.trim_end().to_owned().into_boxed_str());
    assert_eq!(door.no(&ask).await, no(401, "key"));
}

#[tokio::test]
async fn no_page_makes_her_key_and_it_ends_with_the_account() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let addr = door.b.public_addr;
    let db = Connection::open(server_store::db_path(d.path())).unwrap();
    // At most six keys an account: make room, so that only the scope can be the reason.
    db.execute(
        "DELETE FROM device_grants WHERE id NOT IN (?1,?2)",
        [TOKEN_ID, TOK_A_LOCAL],
    )
    .unwrap();
    for cookie in [COOKIE_A, COOKIE_B] {
        for scopes in [
            json!(["workspace:novie"]),
            json!(["workspace:novie", "chat"]),
        ] {
            let body = json!({"label": "door", "scopes": scopes}).to_string();
            let h = cookie_hdrs(addr, cookie);
            let r = send(addr, "POST", "/api/admin/service-tokens", &h, &body).await;
            assert_eq!(r.status, 400, "{}", r.body);
            assert!(!r.body.contains("workspace:novie"));
        }
    }
    assert_eq!(her_grants(&db).len(), 1);
    // A name that holds both opens nothing, however it got there.
    db.execute(
        "UPDATE device_grants SET client_name='service:novie-door:chat+workspace:novie' WHERE id=?1",
        [TOKEN_ID],
    )
    .unwrap();
    assert_eq!(door.no(&get_("/projects")).await, no(401, "key"));
    // Another account's, no administrator any more, disabled, revoked: each is no key.
    let name =
        "UPDATE device_grants SET client_name='service:novie-door:workspace:novie' WHERE id=?1";
    db.execute(name, [TOKEN_ID]).unwrap();
    assert_eq!(door.get("/projects").await.status, 200);
    for (spoil, mend) in [
        (
            format!("UPDATE device_grants SET user_id='{OWNER_B}' WHERE id='{TOKEN_ID}'"),
            format!("UPDATE device_grants SET user_id='{OWNER_A}' WHERE id='{TOKEN_ID}'"),
        ),
        (
            format!("UPDATE users SET role='member' WHERE id='{OWNER_A}'"),
            format!("UPDATE users SET role='admin' WHERE id='{OWNER_A}'"),
        ),
        (
            format!("UPDATE users SET disabled_at=1 WHERE id='{OWNER_A}'"),
            format!("UPDATE users SET disabled_at=NULL WHERE id='{OWNER_A}'"),
        ),
    ] {
        db.execute(&spoil, []).unwrap();
        assert_eq!(door.no(&get_("/projects")).await, no(401, "key"), "{spoil}");
        db.execute(&mend, []).unwrap();
        assert_eq!(door.get("/projects").await.status, 200);
    }
    revoke_token_in_db(d.path(), TOKEN_ID);
    assert_eq!(door.no(&get_("/projects")).await, no(401, "key"));
}

// ── his switch ──

#[tokio::test]
async fn off_ends_a_connection_held_open_and_the_next_request() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let mut used = door.line().await.unwrap();
    assert_eq!(
        say(&mut used, &get_("/projects").raw())
            .await
            .unwrap()
            .status,
        200
    );
    assert_eq!(
        say(&mut used, &get_("/waiting").raw())
            .await
            .unwrap()
            .status,
        200,
        "it stays open"
    );
    let mut idle = door.line().await.unwrap();
    // One in the middle of a request.
    let mut half = door.line().await.unwrap();
    let raw = get_("/projects").raw();
    half.write_all(&raw[..raw.len() / 2]).await.unwrap();
    half.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let since = std::time::Instant::now();
    let off = door.set(false).await;
    // They end because they are told to, not by force after two seconds.
    assert!(since.elapsed() < Duration::from_millis(1500));
    assert_eq!(off.json()["on"], false);
    assert_eq!(off.json()["connections"], "closed", "{}", off.body);
    for (what, line) in [
        ("used", &mut used),
        ("idle", &mut idle),
        ("half", &mut half),
    ] {
        let mut rest = Vec::new();
        let end = tokio::time::timeout(Duration::from_secs(3), line.read_to_end(&mut rest)).await;
        assert!(end.is_ok(), "{what} was left open");
        assert!(rest.is_empty(), "{what}");
    }
    assert_eq!(door.no(&get_("/projects")).await, no(403, "off"));
    assert_eq!(
        door.no(&get_("/projects/proj-lamp/items/goal")).await,
        no(403, "off")
    );
}

#[tokio::test]
async fn while_off_is_closing_nothing_is_allowed_and_after_two_seconds_nothing_is_left() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let never_ends = novie_door::testing::stubborn(&door.b.app).unwrap();
    let mut before = door.line().await.unwrap();
    let since = std::time::Instant::now();
    let pressing = door.set(false);
    let meanwhile = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        // On a new connection, during the two seconds: refused. The one from before is gone already.
        let asked = door.no(&get_("/projects")).await;
        let old = say(&mut before, &get_("/projects").raw()).await;
        assert!(old.is_none(), "answered after the press");
        assert!(!never_ends.is_finished());
        (asked, since.elapsed())
    };
    let (off, (asked, at)) = tokio::join!(pressing, meanwhile);
    let took = since.elapsed();
    assert_eq!(asked, no(403, "off"));
    assert!(at < Duration::from_secs(2) && at < took, "{at:?} {took:?}");
    assert!(
        took >= Duration::from_secs(2) && took < Duration::from_secs(4),
        "{took:?}"
    );
    assert_eq!(
        (off.status, &off.json()["connections"]),
        (200, &json!("closed")),
        "{}",
        off.body
    );
    assert!(
        never_ends.await.unwrap_err().is_cancelled(),
        "ended by force"
    );
}

#[tokio::test]
async fn off_holds_even_when_it_can_not_be_stored() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let on = door.his("GET", PAGE, "").await.json();
    assert_eq!(
        (&on["on"], &on["saved"], on.get("connections")),
        (&json!(true), &json!(true), None)
    );
    let mut held = door.line().await.unwrap();
    let home = account(d.path(), OWNER_A);
    let shut = |mode: u32| {
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    shut(0o500);
    let writable = std::fs::write(home.join("probe"), "").is_ok();
    if writable {
        eprintln!("as root every folder can be written: nothing tried here");
        return shut(0o700);
    }
    let r = door.set(false).await;
    assert_eq!(r.status, 503, "{}", r.body);
    assert_eq!(
        r.json(),
        json!({"error": "unavailable", "connections": "closed"})
    );
    let mut rest = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(3), held.read_to_end(&mut rest)).await;
    assert!(end.is_ok() && rest.is_empty());
    // After a reload the page still knows: off, and not saved; since when isn't stored either.
    for _ in 0..2 {
        let v = door.his("GET", PAGE, "").await.json();
        assert_eq!(
            (&v["on"], &v["saved"], &v["changedAt"]),
            (&json!(false), &json!(false), &Value::Null),
            "{v}"
        );
    }
    shut(0o700);
    assert_eq!(door.no(&get_("/projects")).await, no(403, "off"));
    assert_eq!(
        door.his("GET", PAGE, "").await.json()["saved"],
        false,
        "writable again isn't saved"
    );
    // Off once more, now it is.
    let r = door.set(false).await.json();
    assert_eq!((&r["on"], &r["saved"]), (&json!(false), &json!(true)));
    assert!(r["changedAt"].is_i64());
    let r = door.set(true).await.json();
    assert_eq!(
        (&r["on"], &r["saved"], r.get("connections")),
        (&json!(true), &json!(true), None)
    );
    assert_eq!(door.get("/projects").await.status, 200);
}

#[tokio::test]
async fn only_he_in_his_own_browser_moves_the_switch() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let addr = door.b.public_addr;
    let origin = format!("Origin: http://{addr}");
    let cookie = |c: &str| format!("Cookie: {c}");
    let csrf = "X-CSRF-Token: csrf".to_owned();
    for (who, h) in [
        ("another administrator", cookie_hdrs(addr, COOKIE_B)),
        ("nobody", vec![origin.clone()]),
        ("no CSRF", vec![cookie(COOKIE_A), origin.clone()]),
        ("no origin", vec![cookie(COOKIE_A), csrf.clone()]),
        (
            "another site",
            vec![
                cookie(COOKIE_A),
                csrf.clone(),
                "Origin: https://elsewhere.example".into(),
            ],
        ),
        (
            "the old key of the app",
            vec![
                format!("Authorization: Bearer {LEGACY_TOKEN}"),
                csrf,
                origin,
            ],
        ),
    ] {
        let r = send(addr, "POST", PAGE, &h, r#"{"on":false}"#).await;
        assert!(r.status >= 400, "{who}: {} {}", r.status, r.body);
        assert_eq!(
            door.get("/projects").await.status,
            200,
            "{who} turned it off"
        );
    }
    // For another administrator the addresses mean nothing.
    for path in ["", "/last"] {
        let h = cookie_hdrs(addr, COOKIE_B);
        let got = send(addr, "GET", &format!("{PAGE}{path}"), &h, "").await;
        let want = send(addr, "GET", &format!("/api/novie-dxxr{path}"), &h, "").await;
        assert_eq!((got.status, &got.body), (want.status, &want.body));
    }
    for body in ["", "{}", r#"{"on":1}"#, r#"{"on":false,"x":1}"#, "[false]"] {
        assert_eq!(door.his("POST", PAGE, body).await.status, 400, "{body}");
    }
    assert_eq!(door.his("DELETE", PAGE, "").await.status, 405);
    assert_eq!(
        door.his("POST", &format!("{PAGE}/last"), "{}").await.status,
        405
    );
    let since = door.his("GET", PAGE, "").await.json()["changedAt"].clone();
    assert_eq!(
        door.set(true).await.json()["changedAt"],
        since,
        "on again changes nothing"
    );
}

// ── the log and the limits ──

#[tokio::test]
async fn the_log_says_when_what_and_where_and_no_word_of_it() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    door.diary(true).await;
    let parts = door.pieces("/projects/proj-lamp").await;
    let doc = parts.iter().find(|p| p["title"] == "plan.md").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for path in [
        "/projects".to_owned(),
        "/projects/proj-lamp/items/chat:c-diary".into(),
        "/projects/proj-lamp/items/chat:c-plain".into(),
        "/projects/proj-lamp/items/chat:c-plain".into(),
        format!("/projects/proj-lamp/items/{doc}"),
        format!("/code/{TASK}"),
        format!("/projects/{MARK}"),
        format!("/{MARK}"),
    ] {
        door.get(&path).await;
    }
    let got: Vec<(String, String, bool, String, i64)> = door
        .last()
        .await
        .iter()
        .map(|e| {
            let word = |v: &Value| v.as_str().unwrap_or("-").to_owned();
            (
                word(&e["kind"]),
                word(&e["project"]["name"]),
                e["diary"] == true,
                word(&e["result"]),
                e["times"].as_i64().unwrap(),
            )
        })
        .collect();
    let row = |kind: &str, project: &str, diary, result: &str, times| {
        (
            kind.to_owned(),
            project.to_owned(),
            diary,
            result.to_owned(),
            times,
        )
    };
    assert_eq!(
        got,
        [
            row("other", "-", false, "missing", 1),
            row("project", "-", false, "missing", 1),
            row("code_task", "Lighthouse", false, "ok", 1),
            row("document", "Lighthouse", false, "ok", 1),
            row("chat", "Lighthouse", false, "ok", 2),
            row("chat", "Lighthouse", true, "ok", 1),
            row("projects", "-", false, "ok", 1),
            row("project", "Lighthouse", false, "ok", 1),
        ]
    );
    let file =
        std::fs::read_to_string(account(d.path(), OWNER_A).join("novie-door-log.jsonl")).unwrap();
    for word in [
        MARK,
        "c-diary",
        "c-plain",
        "Paint",
        "Lighthouse",
        "plan.md",
        &doc,
        TOKEN,
        TASK,
    ] {
        assert!(!file.contains(word), "{word}");
    }
    let mode = std::fs::metadata(account(d.path(), OWNER_A).join("novie-door-log.jsonl"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // No log, no answer.
    let log = account(d.path(), OWNER_A).join("novie-door-log.jsonl");
    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    assert_eq!(door.no(&get_("/projects")).await, no(503, "unavailable"));
}

#[tokio::test]
async fn what_could_not_be_read_is_in_the_log_as_unavailable() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let file = account(d.path(), OWNER_A).join("projects.json");
    let good = std::fs::read(&file).unwrap();
    std::fs::write(&file, r#"{"projects":[null]}"#).unwrap();
    assert_eq!(door.no(&get_("/projects")).await, no(503, "unavailable"));
    std::fs::write(&file, good).unwrap();
    let last = door.last().await;
    assert_eq!(
        (&last[0]["kind"], &last[0]["result"]),
        (&json!("projects"), &json!("unavailable"))
    );
}

#[tokio::test]
async fn too_many_at_once_are_told_until_when() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let mut line = door.line().await.unwrap();
    for i in 0..120 {
        let r = say(&mut line, &get_("/projects").raw()).await.unwrap();
        assert_eq!(r.status, 200, "{i}: {}", r.body);
    }
    for _ in 0..3 {
        let r = say(&mut line, &get_("/projects").raw()).await.unwrap();
        assert_eq!((r.status, &r.json()["error"]), (429, &json!("slow")));
        let wait = r.json()["until"].as_i64().unwrap() - now_s();
        assert!((0..=61).contains(&wait), "{wait}");
    }
    let last = door.last().await;
    assert_eq!(
        (&last[0]["result"], &last[0]["times"]),
        (&json!("slow"), &json!(1))
    );
}

/// A request that names question `id` in the journal of code task `task`.
fn code_question(dir: &Path, task: &str, project: &str, id: &str, action: &str) {
    code_task(dir, task, project, "Paint the door");
    let file = account(dir, OWNER_A)
        .join("jobs")
        .join(format!("{task}.jsonl"));
    let text = std::fs::read_to_string(&file).unwrap();
    let mut rows: Vec<&str> = text.lines().take(2).collect();
    let asked =
        json!({"job": task, "seq": 3, "type": "approval.requested", "at": 1_798_000_002_000_i64,
        "data": {"action": action, "parked": {"id": id, "kind": "review"}}})
        .to_string();
    rows.push(&asked);
    std::fs::write(&file, format!("{}\n", rows.join("\n"))).unwrap();
}

#[tokio::test]
async fn a_question_in_a_tasks_journal_waits_too_and_none_of_a_hidden_project() {
    use noevia_server::approval_registry::{Kind, Question};
    const ASKS: &str = "44444444-4444-4444-8444-444444444444";
    const HIDDEN: &str = "55555555-5555-4555-8555-555555555555";
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    furnish(d.path());
    let file = account(d.path(), OWNER_A).join("projects.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    v["projects"][2]["chats"] = json!([{"id": "c-hidden", "title": MARK}]);
    std::fs::write(&file, v.to_string()).unwrap();
    chat(
        d.path(),
        "c-hidden",
        json!([{"role": "user", "content": "x"}]),
    );
    code_question(d.path(), ASKS, "proj-lamp", "q-asks", "review_change");
    code_question(d.path(), HIDDEN, "cowork-diary-extras", "q-hidden", MARK);
    let door = open_with(d.path(), &[]).await;
    door.set(true).await;
    let question = Question {
        id: "q-hidden-chat".into(),
        user: OWNER_A.into(),
        kind: Kind::Write,
        chat: Some("c-hidden".into()),
        scope: None,
        binding: None,
        once: false,
    };
    door.b.app.approvals.open(question).unwrap();
    let r = door.get("/waiting").await;
    assert!(
        !r.body.contains(MARK) && !r.body.contains("q-hidden"),
        "{}",
        r.body
    );
    assert_eq!(
        r.json()["pieces"],
        json!([{"id": "q-asks", "kind": "question", "by": "foreign", "title": "review_change: Paint the door", "state": "waiting"}])
    );
    let task = door.pieces(&format!("/code/{ASKS}")).await;
    assert_eq!(find(&task, "q-asks")["title"], "review_change");
    assert_eq!(
        door.no(&get_(&format!("/code/{HIDDEN}"))).await,
        no(404, "missing")
    );
}

#[tokio::test]
async fn nothing_of_hers_delays_his_off() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    // Her files are stuck for four seconds, and a request of hers hangs in them.
    novie_door::testing::busy_files(&door.b.app, Duration::from_secs(4));
    let mut hangs = door.line().await.unwrap();
    hangs.write_all(&get_("/projects").raw()).await.unwrap();
    hangs.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let since = std::time::Instant::now();
    let off = door.set(false).await.json();
    let page = door.his("GET", PAGE, "").await.json();
    assert!(
        since.elapsed() < Duration::from_millis(1500),
        "{:?}",
        since.elapsed()
    );
    assert_eq!(
        (&off["on"], &off["saved"], &off["connections"]),
        (&json!(false), &json!(true), &json!("closed"))
    );
    assert_eq!((&page["on"], &page["saved"]), (&json!(false), &json!(true)));
}

#[tokio::test]
async fn asking_while_it_is_off_writes_nothing_of_the_numbers_and_late_ones_count() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    assert_eq!(door.get("/projects").await.status, 200);
    let list = account(d.path(), OWNER_A).join("novie-door-used.txt");
    let before = std::fs::read_to_string(&list).unwrap();
    assert_eq!(before.lines().count(), 1);
    door.set(false).await;
    for _ in 0..5 {
        assert_eq!(door.no(&get_("/projects")).await, no(403, "off"));
    }
    assert_eq!(std::fs::read_to_string(&list).unwrap(), before);
    door.set(true).await;
    // One that comes twice counts like any other.
    let ask = get_("/projects");
    let mut line = door.line().await.unwrap();
    for i in 0..119 {
        let r = say(&mut line, &ask.raw()).await.unwrap();
        assert_eq!(r.status, if i == 0 { 200 } else { 403 }, "{i}: {}", r.body);
    }
    assert_eq!(say(&mut line, &ask.raw()).await.unwrap().status, 429);
    // So do late ones, with the wrong keys.
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let mut line = door.line().await.unwrap();
    for i in 0..31 {
        let mut ask = get_("/projects");
        ask.time -= 100;
        let r = say(&mut line, &ask.raw()).await.unwrap();
        assert_eq!(r.status, if i < 30 { 403 } else { 429 }, "{i}: {}", r.body);
    }
}

#[tokio::test]
async fn an_off_while_something_is_read_holds_the_answer_back() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    // The request is past the first look at the switch and waits for its turn to read.
    let place = novie_door::testing::hold_reading(&door.b.app, 2).unwrap();
    let ask = get_("/projects");
    let meanwhile = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        novie_door::testing::off_without_a_cut(&door.b.app);
        drop(place);
    };
    let (got, ()) = tokio::join!(door.no(&ask), meanwhile);
    assert_eq!(got, no(403, "off"));
}

#[tokio::test]
async fn no_more_than_two_read_at_a_time() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let place = novie_door::testing::hold_reading(&door.b.app, 2).unwrap();
    let since = std::time::Instant::now();
    let r = door.get("/projects").await;
    assert_eq!((r.status, &r.json()["error"]), (429, &json!("slow")));
    assert!(since.elapsed() >= Duration::from_secs(5));
    // His own page doesn't stand in that line.
    assert_eq!(door.last().await[0]["result"], "slow");
    drop(place);
    assert_eq!(door.get("/projects").await.status, 200);
}

#[tokio::test]
async fn a_very_long_one_comes_whole_and_is_read_alone() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    furnish(d.path());
    let home = account(d.path(), OWNER_A);
    let folder = home.join("project-sources/proj-lamp");
    std::fs::create_dir_all(&folder).unwrap();
    let (short, long, over) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
    let text: String = (0..1_300_000).map(|i| format!("tide {i:08}\n")).collect();
    assert!(text.len() > 16 << 20);
    std::fs::write(folder.join(format!("{short}.txt")), "short").unwrap();
    std::fs::write(folder.join(format!("{long}.txt")), &text).unwrap();
    let file = std::fs::File::create(folder.join(format!("{over}.txt"))).unwrap();
    file.set_len((64 << 20) + 1).unwrap();
    let file = home.join("projects.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    v["projects"][0]["files"] = json!([{"name": "short.md", "textRef": short}, {"name": "long.md", "textRef": long}, {"name": "over.md", "textRef": over}]);
    std::fs::write(&file, v.to_string()).unwrap();
    // A chat over 32 MiB, too.
    let said = "wave ".repeat(7 << 20);
    chat(
        d.path(),
        "c-plain",
        json!([{"role": "user", "content": said}, {"role": "assistant", "content": "the end"}]),
    );
    let door = open_with(d.path(), &[]).await;
    door.set(true).await;
    let parts = door.pieces("/projects/proj-lamp").await;
    let of = |title: &str| {
        let p = parts.iter().find(|p| p["title"] == title).unwrap();
        format!("/projects/proj-lamp/items/{}", p["id"].as_str().unwrap())
    };
    let (mut got, mut after) = (String::new(), String::new());
    loop {
        let v = door.get(&format!("{}{after}", of("long.md"))).await.json();
        got.push_str(v["pieces"][0]["text"].as_str().unwrap());
        match v["next"].as_str() {
            Some(next) => after = format!("?after={next}"),
            None => break,
        }
    }
    assert!(got == text, "{} of {}", got.len(), text.len());
    let chat = "/projects/proj-lamp/items/chat:c-plain";
    let v = door.get(chat).await.json();
    assert_eq!(
        v["pieces"][1]["text"].as_str().unwrap().len(),
        (1 << 20) - "Paint".len()
    );
    let v = door
        .get(&format!("{chat}?after=1.{}", said.len() - 5))
        .await
        .json();
    assert_eq!(
        (&v["pieces"][0]["text"], &v["pieces"][1]["text"]),
        (&json!("wave "), &json!("the end"))
    );
    // Beyond what Noevia reads for anybody: named, without text.
    let v = door.pieces(&of("over.md")).await;
    assert_eq!(
        (&v[0]["state"], v[0].get("text")),
        (&json!("too_long"), None)
    );
    // His list doesn't say that she read it.
    let how = |e: &Value| (e["kind"].clone(), e["result"].clone());
    let last = door.last().await;
    assert_eq!(how(&last[0]), (json!("document"), json!("too_long")));
    door.pieces(&of("short.md")).await;
    let last = door.last().await;
    assert_eq!(how(&last[0]), (json!("document"), json!("ok")));
    // While somebody else reads, a short one comes and the long ones wait.
    for path in [of("long.md"), chat.to_owned()] {
        let place = novie_door::testing::hold_reading(&door.b.app, 1).unwrap();
        assert_eq!(door.pieces(&of("short.md")).await[0]["text"], "short");
        let freed = std::sync::atomic::AtomicBool::new(false);
        let waits = async {
            let status = door.get(&path).await.status;
            (status, freed.load(Ordering::SeqCst))
        };
        let frees = async {
            // Longer than reading it takes.
            tokio::time::sleep(Duration::from_secs(8)).await;
            freed.store(true, Ordering::SeqCst);
            drop(place);
        };
        let (came, ()) = tokio::join!(waits, frees);
        assert_eq!(came, (200, true), "{path} didn't wait");
    }
}

#[tokio::test]
async fn eight_connections_and_no_more() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let mut lines = Vec::new();
    for i in 0..8 {
        let mut line = door.line().await.unwrap();
        let r = say(&mut line, &get_("/projects").raw()).await.unwrap();
        assert_eq!(r.status, 200, "{i}");
        lines.push(line);
    }
    assert!(door.line().await.is_err(), "a ninth");
    lines.pop();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(door.get("/projects").await.status, 200);
}

#[tokio::test]
async fn a_body_is_read_up_to_its_limit_only() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    // Both are signed as they are. The first is read and is no read of hers; the second isn't read to its end.
    for (long, want) in [
        (64 * 1024, no(404, "missing")),
        (64 * 1024 + 1, no(403, "signature")),
    ] {
        let body: &'static str = Box::leak("x".repeat(long).into_boxed_str());
        let mut ask = get_("/projects");
        ask.body = (body, body);
        assert_eq!(door.no(&ask).await, want, "{long}");
    }
}

#[tokio::test]
async fn a_page_of_his_from_another_site_gets_nothing() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let addr = door.b.public_addr;
    for path in [PAGE.to_owned(), format!("{PAGE}/last")] {
        for (site, open) in [
            ("same-origin", true),
            ("cross-site", false),
            ("same-site", false),
            ("none", false),
        ] {
            let mut h = cookie_hdrs(addr, COOKIE_A);
            h.push(format!("Sec-Fetch-Site: {site}"));
            let r = send(addr, "GET", &path, &h, "").await;
            assert_eq!(r.status == 200, open, "{path} {site}: {}", r.body);
        }
    }
}

#[tokio::test]
async fn every_page_of_a_diary_chat_is_a_diary_read_and_none_comes_without_its_line() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    furnish(d.path());
    let mut many: Vec<Value> = (0..250)
        .map(|i| json!({"role": "user", "content": format!("n{i}")}))
        .collect();
    many.push(json!({"role": "assistant", "content": MARK, "toolCalls": [{"name": "diary_search", "args": "{}"}]}));
    chat(d.path(), "c-diary", json!(many));
    let door = open_with(d.path(), &[]).await;
    door.set(true).await;
    door.diary(true).await;
    let log = account(d.path(), OWNER_A).join("hermes-diary-audit.jsonl");
    let reads = || {
        std::fs::read_to_string(&log)
            .unwrap()
            .matches("read_chat")
            .count()
    };
    let first = door
        .get("/projects/proj-lamp/items/chat:c-diary")
        .await
        .json();
    assert_eq!(reads(), 1);
    let next = format!(
        "/projects/proj-lamp/items/chat:c-diary?after={}",
        first["next"].as_str().unwrap()
    );
    let r = door.get(&next).await;
    assert!(r.status == 200 && r.body.contains(MARK));
    assert_eq!(reads(), 2, "the second page counts, too");
    // The line can't be written: nothing comes, on neither page, and his list names no read that wasn't one.
    let kept = std::fs::read(&log).unwrap();
    std::fs::remove_file(&log).unwrap();
    std::fs::create_dir(&log).unwrap();
    for path in ["/projects/proj-lamp/items/chat:c-diary", &next] {
        assert_eq!(door.no(&get_(path)).await, no(403, "diary_off"), "{path}");
    }
    std::fs::remove_dir(&log).unwrap();
    std::fs::write(&log, kept).unwrap();
    let list = owner_call(&door.b, "GET", "audit", COOKIE_A, Value::Null).await;
    assert_eq!(list.body.matches("read_chat").count(), 2, "{}", list.body);
}

#[tokio::test]
async fn three_hundred_knocks_a_minute_and_no_more_also_while_it_is_off() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    door.set(false).await;
    let mut line = door.line().await.unwrap();
    for i in 0..300 {
        let r = say(&mut line, &get_("/projects").raw()).await.unwrap();
        assert_eq!((r.status, &r.json()["error"]), (403, &json!("off")), "{i}");
    }
    for on in [false, true] {
        door.set(on).await;
        let r = door.get("/projects").await;
        assert_eq!(
            (r.status, &r.json()["error"]),
            (429, &json!("slow")),
            "{on}"
        );
        let wait = r.json()["until"].as_i64().unwrap() - now_s();
        assert!((0..=61).contains(&wait), "{wait}");
    }
}

#[tokio::test]
async fn guessing_is_slowed_down() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let mut line = door.line().await.unwrap();
    for _ in 0..30 {
        let mut ask = get_("/projects");
        ask.token = "nvs_qa-guess";
        assert_eq!(say(&mut line, &ask.raw()).await.unwrap().status, 401);
    }
    let r = say(&mut line, &get_("/projects").raw()).await.unwrap();
    assert_eq!((r.status, &r.json()["error"]), (429, &json!("slow")));
}

#[tokio::test]
async fn a_long_document_and_a_long_chat_come_in_pages() {
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    furnish(d.path());
    let file = account(d.path(), OWNER_A).join("projects.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let long = "tide €\n".repeat(280_000);
    v["projects"][0]["files"][0]["content"] = json!(long);
    std::fs::write(&file, v.to_string()).unwrap();
    let many: Vec<Value> = (0..450)
        .map(|i| json!({"role": "user", "content": format!("n{i}")}))
        .collect();
    chat(d.path(), "c-plain", json!(many));
    let door = open_with(d.path(), &[]).await;
    door.set(true).await;
    let parts = door.pieces("/projects/proj-lamp").await;
    let doc = parts.iter().find(|p| p["title"] == "plan.md").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (item, want_pages) in [(doc, 3), ("chat:c-plain".to_owned(), 3)] {
        let (mut texts, mut after, mut pages) = (Vec::new(), String::new(), 0);
        loop {
            let r = door
                .get(&format!("/projects/proj-lamp/items/{item}{after}"))
                .await;
            assert_eq!(r.status, 200, "{}", &r.body[..r.body.len().min(200)]);
            assert!(r.body.len() < 2 << 20);
            let v = r.json();
            for p in v["pieces"].as_array().unwrap() {
                texts.push(p["text"].as_str().unwrap_or("").to_owned());
            }
            pages += 1;
            match v["next"].as_str() {
                Some(next) => after = format!("?after={next}"),
                None => break,
            }
        }
        assert_eq!(pages, want_pages, "{item}");
        if item.starts_with("doc:") {
            assert!(texts.concat() == long);
        } else {
            assert_eq!(texts.len(), 451);
            assert_eq!(texts[450], "n449");
        }
    }
}

// ── his list says what she got ──

/// The word she got: the refusal; `ok` for a list, or if text of what she read is in the answer; else what a piece says.
fn hers(kind: &str, r: &Reply) -> String {
    let v = r.json();
    if let Some(word) = v["error"].as_str() {
        return word.to_owned();
    }
    let pieces = v["pieces"].as_array().unwrap();
    let list = ["projects", "project", "code", "waiting"].contains(&kind);
    let text = |p: &Value| p["text"].as_str().is_some_and(|t| !t.is_empty());
    if list || pieces.iter().any(text) {
        return "ok".to_owned();
    }
    let word = |w: &str| pieces.iter().any(|p| p["state"] == w);
    let word = ["too_long", "no_text"].into_iter().find(|w| word(w));
    word.unwrap_or("nothing that says so").to_owned()
}

impl Door {
    /// Asks, compares her word with the newest one in his list, and says which it was, and where it goes on.
    async fn both(&self, kind: &str, path: &str) -> (String, Option<String>) {
        let r = self.get(path).await;
        let word = hers(kind, &r);
        let last = self.last().await;
        assert_eq!(
            (&last[0]["kind"], &last[0]["result"]),
            (&json!(kind), &json!(word)),
            "{path}: {:.300}",
            r.body
        );
        (word, r.json()["next"].as_str().map(str::to_owned))
    }
}

#[tokio::test]
async fn the_word_in_his_list_is_the_word_she_got() {
    const WORDLESS: &str = "33333333-3333-4333-8333-333333333333";
    let d = tempfile::tempdir().unwrap();
    seed(d.path());
    furnish(d.path());
    let home = account(d.path(), OWNER_A);
    let folder = home.join("project-sources/proj-lamp");
    std::fs::create_dir_all(&folder).unwrap();
    let over = "c".repeat(64);
    let file = std::fs::File::create(folder.join(format!("{over}.txt"))).unwrap();
    file.set_len((64 << 20) + 1).unwrap();
    let projects = home.join("projects.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&projects).unwrap()).unwrap();
    let lamp = &mut v["projects"][0];
    lamp["files"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "over.md", "textRef": over}));
    for id in ["c-none", "c-silent", "c-tail"] {
        let chats = lamp["chats"].as_array_mut().unwrap();
        chats.push(json!({"id": id, "title": id}));
    }
    std::fs::write(&projects, v.to_string()).unwrap();
    chat(d.path(), "c-none", json!([]));
    chat(
        d.path(),
        "c-silent",
        json!([{"role": "user", "content": ""}, {"role": "assistant"}]),
    );
    // Its first page has words, the second has none.
    let tail: Vec<Value> = (0..250)
        .map(|i| json!({"role": "user", "content": if i < 150 { "tock" } else { "" }}))
        .collect();
    chat(d.path(), "c-tail", json!(tail));
    code_task(d.path(), WORDLESS, "proj-lamp", "");
    let door = open_with(d.path(), &[]).await;
    door.set(true).await;

    // Everything there is, with the Diary switch off and on, and every page of it.
    let mut seen = std::collections::BTreeSet::new();
    let parts = door.pieces("/projects/proj-lamp").await;
    let mut asks: Vec<(String, String)> = [
        ("projects", "/projects".to_owned()),
        ("project", "/projects/proj-lamp".to_owned()),
        ("project", "/projects/proj-old".to_owned()),
        ("project", "/projects/proj-none".to_owned()),
        ("code", "/code".to_owned()),
        ("code_task", format!("/code/{TASK}")),
        ("code_task", format!("/code/{WORDLESS}")),
        ("code_task", format!("/code/{HIDDEN_TASK}")),
        ("waiting", "/waiting".to_owned()),
        ("other", "/search".to_owned()),
        ("other", "/projects/proj-lamp/items/else".to_owned()),
        ("goal", "/projects/proj-old/items/goal".to_owned()),
    ]
    .map(|(kind, path)| (kind.to_owned(), path))
    .to_vec();
    asks.extend(parts.iter().map(|p| {
        let (kind, id) = (p["kind"].as_str().unwrap(), p["id"].as_str().unwrap());
        (kind.to_owned(), format!("/projects/proj-lamp/items/{id}"))
    }));
    let mut words = std::collections::BTreeMap::new();
    for diary in [false, true] {
        if diary {
            door.diary(true).await;
        }
        for (kind, path) in &asks {
            if diary && kind != "chat" {
                continue;
            }
            let mut after = String::new();
            loop {
                let (word, next) = door.both(kind, &format!("{path}{after}")).await;
                seen.insert(word.clone());
                words.insert((diary, format!("{path}{after}")), word);
                match next {
                    Some(next) => after = format!("?after={next}"),
                    None => break,
                }
            }
        }
    }
    let word = |diary: bool, path: &str| {
        let found: Vec<&str> = words
            .iter()
            .filter(|((d, p), _)| *d == diary && p.starts_with(path))
            .map(|(_, w)| w.as_str())
            .collect();
        found.join(" ")
    };
    let chat = |id: &str| format!("/projects/proj-lamp/items/chat:{id}");
    assert_eq!(word(false, &chat("c-none")), "no_text");
    assert_eq!(word(false, &chat("c-silent")), "no_text");
    assert_eq!(word(false, &chat("c-tail")), "ok no_text");
    assert_eq!(word(false, &chat("c-diary")), "diary_off");
    assert_eq!(word(true, &chat("c-diary")), "ok");
    assert_eq!(word(true, &chat("c-empty")), "no_text");
    assert_eq!(word(false, &format!("/code/{WORDLESS}")), "no_text");
    assert_eq!(word(false, &format!("/code/{TASK}")), "ok");

    // Something of ours is broken.
    let good = std::fs::read(&projects).unwrap();
    std::fs::write(&projects, r#"{"projects":[null]}"#).unwrap();
    let r = door.get("/projects").await;
    std::fs::write(&projects, good).unwrap();
    assert_eq!(hers("projects", &r), "unavailable");
    assert_eq!(door.last().await[0]["result"], "unavailable");
    seen.insert("unavailable".into());

    // Off while it is read.
    let place = novie_door::testing::hold_reading(&door.b.app, 2).unwrap();
    let meanwhile = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        novie_door::testing::off_without_a_cut(&door.b.app);
        drop(place);
    };
    let ((word, _), ()) = tokio::join!(
        door.both("goal", "/projects/proj-lamp/items/goal"),
        meanwhile
    );
    seen.insert(word);
    let all = "diary_off missing no_text off ok too_long unavailable";
    assert_eq!(seen.into_iter().collect::<Vec<_>>().join(" "), all);
}

#[tokio::test]
async fn an_off_right_after_the_row_changes_its_word() {
    let d = tempfile::tempdir().unwrap();
    let door = open(d.path()).await;
    let log = account(d.path(), OWNER_A).join("novie-door-log.jsonl");
    let rows = || std::fs::read_to_string(&log).map_or(0, |t| t.lines().count());
    let mut late = 0;
    for _ in 0..10 {
        door.set(true).await;
        let before = rows();
        // One thread runs the door and this test. While it sleeps here, only the disk goes on: so the row is seen, and
        // the switch pressed, before the door gets to its last look at the switch.
        let press = async {
            for _ in 0..400 {
                std::thread::sleep(Duration::from_millis(20));
                if rows() > before {
                    novie_door::testing::off_without_a_cut(&door.b.app);
                    return;
                }
                tokio::task::yield_now().await;
            }
        };
        let ((word, _), ()) =
            tokio::join!(door.both("goal", "/projects/proj-lamp/items/goal"), press);
        late += usize::from(word == "off");
        if late == 2 {
            return;
        }
    }
    panic!("the switch never came between the row and the answer: {late}");
}
