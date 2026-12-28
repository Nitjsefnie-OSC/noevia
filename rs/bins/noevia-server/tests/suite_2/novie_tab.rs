//! `/api/novie-tab/*` (novie_tab.rs) against the made-up door (`rs/contracts/novie-door/made-up-door.cjs`): who gets in,
//! what the door hears, what a page is told, and that nothing said here is left anywhere. Synthetic accounts and words.
//! In place of `ssh` the app finds a script in its `PATH` that writes its arguments down and asks the made-up door.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::workspace_proxy::{hex, seed, A, ADMIN, MEMBER};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response};
use noevia_server::config::Config;
use noevia_server::serve::{serve, Limits};
use serde_json::{json, Value};
use server_store::rusqlite::Connection;
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, Read, Write};
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};

#[path = "novie_tab_key.rs"]
mod key;

const EXAMPLES: &str = include_str!("../../../../contracts/novie-door/examples.v1.json");
const OURS: &str = "http://127.0.0.1:18021";
/// The site the app's own passkeys are for: the host of its address.
const SITE: &str = "127.0.0.1";
const C: &str = "cccccccc-cccc-cccc-cccc-cccccccccccc";
const OTHER_ADMIN: &str = "cowork_session=other-admin-token; cowork_csrf=csrf";
const MARKER: &str = "MARKERword";
const DOORS_MARKER: &str = "MARKER-not-for-the-app";
/// The app's old shared token: it acts as the oldest administrator, who is him.
const SHARED: &str = "Bearer qa-shared-token-0123456789";
const UUID: &str = "e2b1c3d4-2222-4a5b-8c6d-7e8f9a0b1c04";

struct Door {
    dir: tempfile::TempDir,
    process: Child,
}

impl Drop for Door {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Door {
    fn open() -> Door {
        let node = std::env::var_os("PATH")
            .and_then(|p| {
                std::env::split_paths(&p)
                    .map(|d| d.join("node"))
                    .find(|f| f.exists())
            })
            .expect("these tests need node");
        let program = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/novie-door/made-up-door.cjs");
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let (socket, args) = (dir.path().join("s"), dir.path().join("args"));
        let ear = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts/novie-hear/made-up-ear.cjs");
        let ssh = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\ncase \"$*\" in *HostKeyAlias=novie-hear*) exec {} {} {};; esac\nexec {} {} --ask {}\n",
            args.display(),
            node.display(),
            ear.display(),
            dir.path().display(),
            node.display(),
            program.display(),
            socket.display()
        );
        write(&bin.join("ssh"), &ssh, 0o700);
        write(
            &dir.path().join("key"),
            "-----BEGIN OPENSSH PRIVATE KEY-----\nmade up\n",
            0o400,
        );
        write(
            &dir.path().join("host"),
            &format!("novie-door ssh-ed25519 {}\n", "MadeUp".repeat(11)),
            0o444,
        );
        write(
            &dir.path().join("ear-key"),
            "-----BEGIN OPENSSH PRIVATE KEY-----\nmade up too\n",
            0o400,
        );
        write(
            &dir.path().join("ear-host"),
            &format!("novie-hear ssh-ed25519 {}\n", "MadeUp".repeat(11)),
            0o444,
        );
        let mut process = Command::new(&node)
            .arg(&program)
            .arg("--serve")
            .arg(&socket)
            .args([SITE, OURS])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        std::io::BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready, "ready\n");
        Door { dir, process }
    }

    /// What only a test may ask the made-up door.
    fn test(&self, ask: Value) -> Value {
        let mut s = std::os::unix::net::UnixStream::connect(self.dir.path().join("s")).unwrap();
        s.write_all(format!("{ask}\n").as_bytes()).unwrap();
        let mut said = String::new();
        s.read_to_string(&mut said).unwrap();
        serde_json::from_str(&said).unwrap()
    }

    fn heard(&self) -> Vec<Value> {
        self.test(json!({"test": "heard"}))["heard"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn set(&self, what: Value) {
        let mut ask = json!({"test": "set"});
        ask.as_object_mut()
            .unwrap()
            .extend(what.as_object().unwrap().clone());
        self.test(ask);
    }

    fn touch(&self, challenge: &Value) -> Value {
        self.test(json!({"test": "touch", "options": challenge["options"]}))
    }

    fn settings(&self) -> HashMap<&'static str, String> {
        let at = |name: &str| self.dir.path().join(name).display().to_string();
        HashMap::from([
            ("NOEVIA_NOVIE_TAB", "1".into()),
            ("NOEVIA_NOVIE_TAB_ACCOUNT", A.into()),
            ("NOEVIA_NOVIE_TAB_DOOR", "novie@127.0.0.1:2222".into()),
            ("NOEVIA_NOVIE_TAB_KEY_FILE", at("key")),
            ("NOEVIA_NOVIE_TAB_HOST_KEY_FILE", at("host")),
            ("NOEVIA_NOVIE_TAB_SILENCE_MS", "1500".into()),
            ("PATH", at("bin")),
        ])
    }
}

impl Door {
    /// The same, and he may speak into the box.
    fn hearing(&self) -> HashMap<&'static str, String> {
        let at = |name: &str| self.dir.path().join(name).display().to_string();
        let mut all = self.settings();
        all.extend([
            ("NOEVIA_NOVIE_HEAR", "1".into()),
            ("NOEVIA_NOVIE_HEAR_AT", "novie-hear@127.0.0.1:2222".into()),
            ("NOEVIA_NOVIE_HEAR_KEY_FILE", at("ear-key")),
            ("NOEVIA_NOVIE_HEAR_HOST_KEY_FILE", at("ear-host")),
            ("NOEVIA_NOVIE_HEAR_WAIT_MS", "4000".into()),
            ("NOEVIA_NOVIE_HEAR_ARRIVES_MS", "3000".into()),
        ]);
        all
    }
    /// How the made-up listening service behaves from now on.
    fn ear(&self, mode: &str) {
        std::fs::write(self.dir.path().join("mode"), mode).unwrap();
    }
    /// How many bytes of sound came with each request it took.
    fn sounds(&self) -> Vec<u64> {
        std::fs::read_to_string(self.dir.path().join("heard"))
            .unwrap_or_default()
            .lines()
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["came"]
                    .as_u64()
                    .unwrap()
            })
            .collect()
    }
}

fn write(path: &Path, text: &str, mode: u32) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn accounts(dir: &Path) {
    seed(dir);
    let db = Connection::open(dir.join("cowork.db")).unwrap();
    let now = noevia_server::identity::now_ms();
    let later = now + 86_400_000;
    db.execute(
        "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic','admin','x',?1,1,1)",
        [C],
    )
    .unwrap();
    db.execute("UPDATE users SET created_at=0 WHERE id=?1", [A])
        .unwrap();
    for (token, user) in [("other-admin-token", C), ("second-session", A)] {
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (hex(token), user, hex("csrf"), now, later),
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO device_grants VALUES('qa-dev',?1,'Phone',?2,?2,?3,'127.0.0.1','ua')",
        (A, now, later),
    )
    .unwrap();
    db.execute(
        "INSERT INTO device_tokens VALUES(?1,'qa-dev','access',?2,?3,NULL,NULL)",
        (hex("nva_qa-device"), now, later),
    )
    .unwrap();
}

fn environment(data: &Path, door: Option<&Door>) -> HashMap<&'static str, String> {
    let mut env: HashMap<&str, String> = HashMap::from([
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into()),
        ("UI_PORT", "1".into()),
        ("UI_DATA_DIR", data.display().to_string()),
        ("NOEVIA_WEB_DIST", data.join("dist").display().to_string()),
        ("PUBLIC_ORIGIN", OURS.into()),
        ("LEGACY_AUTH_COMPAT", "true".into()),
        ("UI_AUTH_TOKEN", SHARED.replace("Bearer ", "")),
        ("NOEVIA_HERMES_DIARY_BRIDGE", "1".into()),
        ("NOEVIA_HERMES_DIARY_ALLOW_LOOPBACK", "1".into()),
        ("NOEVIA_HERMES_DIARY_ALLOWED_IPS", "127.0.0.1".into()),
    ]);
    if let Some(door) = door {
        env.extend(door.settings());
    }
    env
}

async fn front(data: &Path, door: Option<&Door>) -> SocketAddr {
    front_of(environment(data, door)).await
}

async fn front_of(env: HashMap<&'static str, String>) -> SocketAddr {
    let app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(
        listener,
        app,
        Limits::default(),
        std::future::pending(),
    ));
    addr
}

type Headers<'a> = Vec<(&'a str, &'a str)>;

struct Said {
    status: u16,
    headers: Vec<(String, String)>,
    text: String,
}

impl Said {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_else(|_| panic!("{} {}", self.status, self.text))
    }
    fn cookies(&self) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k == "set-cookie")
            .map(|(_, v)| v.as_str())
            .collect()
    }
    /// Without what differs from one call to the next.
    fn same(&self) -> (u16, Vec<(String, String)>, String) {
        let mut headers = self.headers.clone();
        headers.retain(|(k, _)| k != "date");
        headers.sort();
        (self.status, headers, self.text.clone())
    }
}

async fn start(
    at: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Response<Incoming> {
    let stream = TcpStream::connect(at).await.unwrap();
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "front.test");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = b
        .body(Full::new(Bytes::copy_from_slice(body.as_bytes())))
        .unwrap();
    send.send_request(req).await.unwrap()
}

async fn call(
    at: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Said {
    let all = async {
        let res = start(at, method, path, headers, body).await;
        let (status, headers) = (res.status().as_u16(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Said {
            status,
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_owned()))
                .collect(),
            text: String::from_utf8_lossy(&bytes).into_owned(),
        }
    };
    tokio::time::timeout(Duration::from_secs(20), all)
        .await
        .unwrap_or_else(|_| panic!("no answer to {method} {path}"))
}

/// His browser: his session, and her unlock once he has it.
struct Him {
    at: SocketAddr,
    cookie: String,
}

impl Him {
    fn new(at: SocketAddr) -> Him {
        Him {
            at,
            cookie: ADMIN.into(),
        }
    }
    fn headers(&self) -> Headers<'_> {
        vec![
            ("cookie", &self.cookie),
            ("origin", OURS),
            ("x-csrf-token", "csrf"),
            ("sec-fetch-site", "same-origin"),
        ]
    }
    async fn get(&self, path: &str) -> Said {
        call(
            self.at,
            "GET",
            &format!("/api/novie-tab{path}"),
            &self.headers(),
            "",
        )
        .await
    }
    async fn post(&self, path: &str, body: Value) -> Said {
        self.post_text(path, &body.to_string()).await
    }
    async fn post_text(&self, path: &str, body: &str) -> Said {
        call(
            self.at,
            "POST",
            &format!("/api/novie-tab{path}"),
            &self.headers(),
            body,
        )
        .await
    }
    async fn unlock(&mut self, door: &Door) {
        let asked = self.post("/unlock", json!({"step": "begin"})).await.json();
        let answer = json!({"step": "answer", "challenge_id": asked["challenge_id"], "credential": door.touch(&asked)});
        let said = self.post("/unlock", answer).await;
        assert_eq!(said.status, 200, "{}", said.text);
        self.keep(&said);
    }
    fn keep(&mut self, said: &Said) {
        let first = said.cookies()[0].split(';').next().unwrap().to_owned();
        self.cookie = format!("{ADMIN}; {first}");
    }
    async fn say(&self, text: &str) -> Vec<Value> {
        let said = self
            .post("/send", json!({"message_id": uuid(), "text": text}))
            .await;
        assert_eq!(said.status, 200, "{}", said.text);
        events(&said.text)
    }
    /// Sends and reads on until `event`; the rest of the answer is still to come.
    async fn say_until(&self, text: &str, event: &str) -> (Value, Incoming) {
        let body = json!({"message_id": uuid(), "text": text}).to_string();
        let res = start(
            self.at,
            "POST",
            "/api/novie-tab/send",
            &self.headers(),
            &body,
        )
        .await;
        assert_eq!(res.status(), 200);
        let mut body = res.into_body();
        let found = until(&mut body, event).await;
        (found, body)
    }
    async fn once(&self, card: &Value, door: &Door) -> (Value, Value) {
        let which = question(card, "once");
        let mut ask = which.clone();
        ask["step"] = json!("begin");
        let asked = self.post("/approval", ask).await;
        assert_eq!(asked.status, 200, "{}", asked.text);
        let asked = asked.json();
        let mut answer = which;
        answer["challenge_id"] = asked["challenge_id"].clone();
        answer["credential"] = door.touch(&asked);
        (answer, asked)
    }
}

async fn until(body: &mut Incoming, event: &str) -> Value {
    let read = async {
        let mut text = String::new();
        loop {
            let frame = body.frame().await.expect("the answer ended early").unwrap();
            text.push_str(std::str::from_utf8(frame.data_ref().unwrap()).unwrap());
            if let Some(found) = events(&text).into_iter().find(|e| e["event"] == event) {
                return found;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), read)
        .await
        .unwrap_or_else(|_| panic!("no {event}"))
}

fn uuid() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(1);
    format!(
        "e2b1c3d4-2222-4a5b-8c6d-7e8f{:08x}",
        N.fetch_add(1, Ordering::Relaxed)
    )
}

fn events(text: &str) -> Vec<Value> {
    text.split("\n\n")
        .filter_map(|f| f.strip_prefix("data: "))
        .filter_map(|v| serde_json::from_str(v).ok())
        .collect()
}

fn names(events: &[Value]) -> Vec<&str> {
    let mut names: Vec<&str> = events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .filter(|e| *e != "alive")
        .collect();
    names.dedup();
    names
}

fn question(card: &Value, choice: &str) -> Value {
    json!({"step": "answer", "run": card["run"], "request": card["request"], "generation": card["generation"], "choice": choice})
}

fn code(said: &Said) -> (u16, String) {
    (
        said.status,
        said.json()["code"].as_str().unwrap_or("none").to_owned(),
    )
}

async fn tab() -> (tempfile::TempDir, Door, Him) {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let door = Door::open();
    let at = front(data.path(), Some(&door)).await;
    let mut him = Him::new(at);
    him.unlock(&door).await;
    (data, door, him)
}

#[tokio::test]
async fn a_plain_chat_from_the_first_touch_to_the_history() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let door = Door::open();
    let at = front(data.path(), Some(&door)).await;
    let mut him = Him::new(at);
    // Locked: nothing but the way in.
    assert_eq!(him.get("/status").await.json(), json!({"unlocked": false}));
    let locked = him.get("/history").await;
    assert_eq!(code(&locked), (423, "locked".into()));
    let hello = json!({"message_id": UUID, "text": "What's up?"});
    assert_eq!(
        code(&him.post("/send", hello.clone()).await),
        (423, "locked".into())
    );

    let asked = him.post("/unlock", json!({"step": "begin"})).await.json();
    assert_eq!(asked["options"]["userVerification"], "required");
    let answer = json!({"step": "answer", "challenge_id": asked["challenge_id"], "credential": door.touch(&asked)});
    let said = him.post("/unlock", answer).await;
    // The pass goes into the cookie of this browser, for these two addresses, and is in no body.
    assert_eq!(said.json().as_object().unwrap().len(), 1, "{}", said.text);
    let cookies = said.cookies();
    assert_eq!(cookies.len(), 2);
    for (cookie, path) in cookies.iter().zip(["/api/novie-tab", "/api/auth/logout"]) {
        let parts: Vec<&str> = cookie.split("; ").collect();
        assert!(parts[0].starts_with("noevia_novie_pass="), "{cookie}");
        assert_eq!(parts[1], format!("Path={path}"));
        let age: u32 = parts[2].strip_prefix("Max-Age=").unwrap().parse().unwrap();
        assert!((43_100..=43_200).contains(&age), "{age}");
        assert_eq!(parts[3..], ["HttpOnly", "Secure", "SameSite=Strict"]);
    }
    him.keep(&said);

    let state = him.get("/status").await.json();
    assert_eq!(
        (&state["unlocked"], &state["novie"]),
        (&json!(true), &json!("awake"))
    );
    assert_eq!(
        him.get("/history").await.json(),
        json!({"messages": [], "older": null})
    );

    let answer = him.say("#tool What's my lemon tree called?").await;
    assert_eq!(
        names(&answer),
        ["accepted", "aside", "tool", "step", "tool", "step", "text", "reply", "end"]
    );
    let reply = answer.iter().find(|e| e["event"] == "reply").unwrap();
    assert_eq!(
        (&reply["text"], &reply["result"]),
        (&json!("Bertha, of course."), &json!("completed"))
    );
    let kept = him.get("/history?limit=1").await.json();
    assert_eq!(kept["messages"][0]["text"], "Bertha, of course.");
    let before = kept["older"].as_str().unwrap();
    let older = him
        .get(&format!("/history?limit=50&before={before}"))
        .await
        .json();
    assert_eq!(
        (&older["messages"][0]["who"], &older["older"]),
        (&json!("him"), &Value::Null)
    );

    // The same message again is not sent again, and says which answer it belongs to.
    let body = json!({"message_id": UUID, "text": "Hello"});
    let first = events(&him.post("/send", body.clone()).await.text);
    let again = events(&him.post("/send", body).await.text);
    assert_eq!(
        (&again[0]["code"], &again[0]["run"]),
        (&json!("already_sent"), &first[0]["run"])
    );

    // What the door heard has exactly the fields of the format, request by request.
    let file: Value = serde_json::from_str(EXAMPLES).unwrap();
    let shape =
        |v: &Value| -> BTreeSet<String> { v.as_object().unwrap().keys().cloned().collect() };
    let allowed: Vec<BTreeSet<String>> = file["exchanges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| shape(&e["request"]))
        .collect();
    for heard in door.heard() {
        let mut keys = shape(&heard);
        keys.remove("before");
        assert!(allowed.contains(&keys), "{keys:?}");
    }
    // And `ssh` was told the same every time: his words are never among the arguments.
    let args = std::fs::read_to_string(door.dir.path().join("args")).unwrap();
    let different: BTreeSet<&str> = args.lines().collect();
    assert_eq!(different.len(), 1, "{different:?}");
    // The real `ssh`, where there is one, reads them as they are meant.
    let args = different.first().unwrap();
    let Ok(said) = Command::new("ssh").arg("-G").args(args.split(' ')).output() else {
        eprintln!("no ssh on this machine: its reading of the arguments is not checked");
        return;
    };
    let why = String::from_utf8_lossy(&said.stderr).into_owned();
    assert!(said.status.success(), "{why}");
    let said = String::from_utf8(said.stdout).unwrap();
    for line in [
        "user novie",
        "hostname 127.0.0.1",
        "port 2222",
        "batchmode yes",
        "stricthostkeychecking true",
        "hostkeyalias novie-door",
        "clearallforwardings yes",
        "forwardagent no",
        "forwardx11 no",
        "identitiesonly yes",
        "requesttty false",
    ] {
        assert!(said.lines().any(|l| l == line), "{line}\n{said}");
    }
}

#[tokio::test]
async fn for_everybody_else_the_address_does_not_exist() {
    // What `GET /api/features` tells whom is checked in tests/novies_place.rs.
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    // The other administrator has the Diary too: that is a role, not a person.
    Connection::open(data.path().join("cowork.db"))
        .unwrap()
        .execute(
            "INSERT INTO user_features(user_id,diary_enabled,updated_at) SELECT id,1,1 FROM users",
            [],
        )
        .unwrap();
    let door = Door::open();
    let on = front(data.path(), Some(&door)).await;
    let off = front(data.path(), None).await;
    let (us, site, token) = (
        ("origin", OURS),
        ("sec-fetch-site", "same-origin"),
        ("x-csrf-token", "csrf"),
    );
    let him = ("cookie", ADMIN);
    let everybody: Vec<(&str, SocketAddr, Headers, bool)> = vec![
        ("signed out", on, vec![us, site, token], true),
        (
            "a member",
            on,
            vec![("cookie", MEMBER), us, site, token],
            true,
        ),
        (
            "another admin",
            on,
            vec![("cookie", OTHER_ADMIN), us, site, token],
            true,
        ),
        (
            "the old shared token",
            on,
            vec![("authorization", SHARED), us, site],
            true,
        ),
        (
            "his phone's token",
            on,
            vec![("authorization", "Bearer nva_qa-device"), us, site],
            true,
        ),
        (
            "from another site",
            on,
            vec![him, us, token, ("sec-fetch-site", "cross-site")],
            true,
        ),
        (
            "a sister site",
            on,
            vec![him, us, token, ("sec-fetch-site", "same-site")],
            true,
        ),
        ("him, switched off", off, vec![him, us, site, token], true),
        // A write needs what every other write needs.
        (
            "a page elsewhere",
            on,
            vec![him, token, ("origin", "https://evil.test")],
            false,
        ),
        ("without the token", on, vec![him, us, site], false),
        (
            "with a wrong token",
            on,
            vec![him, us, site, ("x-csrf-token", "guess")],
            false,
        ),
        ("a page that doesn't say", on, vec![him, token], false),
    ];
    let body = json!({"step": "begin"}).to_string();
    for (who, at, headers, reads) in &everybody {
        for (method, path) in [
            ("GET", "/status"),
            ("GET", "/history"),
            ("GET", "/things"),
            ("GET", "/thing?thing=h_q7m2x9k4ta"),
            ("POST", "/thing"),
            ("POST", "/unlock"),
            ("POST", "/send"),
            ("POST", "/stop"),
            ("POST", "/seen"),
            ("POST", "/approval"),
            ("POST", "/key"),
        ] {
            if method == "GET" && !reads {
                continue;
            }
            let here = call(
                *at,
                method,
                &format!("/api/novie-tab{path}"),
                headers,
                &body,
            )
            .await;
            let nowhere = call(
                *at,
                method,
                &format!("/api/novie-tap{path}"),
                headers,
                &body,
            )
            .await;
            assert!(here.status >= 400, "{who} {path}: {}", here.status);
            assert_eq!(here.same(), nowhere.same(), "{who} {method} {path}");
        }
    }
    assert!(door.heard().is_empty(), "the door was asked");
    assert!(!door.dir.path().join("args").exists());

    let he = Him::new(on);
    assert_eq!(he.get("/status").await.status, 200);
    // Losing the role ends it at once.
    Connection::open(data.path().join("cowork.db"))
        .unwrap()
        .execute("UPDATE users SET role='member' WHERE id=?1", [A])
        .unwrap();
    assert!(he.get("/status").await.status >= 400);
}

/// Stands where the app passes on what it doesn't answer itself, and keeps every byte that arrives.
async fn the_old_part() -> (SocketAddr, std::sync::Arc<std::sync::Mutex<String>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let heard = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (at, keeps) = (listener.local_addr().unwrap(), heard.clone());
    tokio::spawn(async move {
        while let Ok((mut io, _)) = listener.accept().await {
            let keeps = keeps.clone();
            tokio::spawn(async move {
                let mut piece = [0u8; 4096];
                // Until nothing more comes for a moment: the whole request, body included.
                while let Ok(Ok(n)) =
                    tokio::time::timeout(Duration::from_millis(300), io.read(&mut piece)).await
                {
                    if n == 0 {
                        break;
                    }
                    let text = String::from_utf8_lossy(&piece[..n]).into_owned();
                    keeps.lock().unwrap().push_str(&text);
                }
                let _ = io
                    .write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}")
                    .await;
            });
        }
    });
    (at, heard)
}

/// His session has just run out, or it is somebody else: his words and the unlock stay in the app.
#[tokio::test]
async fn a_request_that_is_turned_down_leaves_its_words_and_the_unlock_behind() {
    let (data, door, him) = tab().await;
    let pass = him.cookie.rsplit("; ").next().unwrap().to_owned();
    let secret = pass.split('.').nth(1).unwrap().to_owned();
    let (old, heard) = the_old_part().await;
    let mut env = environment(data.path(), Some(&door));
    env.insert("NOEVIA_LEGACY_UPSTREAM", format!("http://{old}"));
    let at = front_of(env).await;
    let body = json!({"message_id": UUID, "text": MARKER}).to_string();
    for session in ["run-out", "other-admin-token", "member-token"] {
        heard.lock().unwrap().clear();
        let cookie = format!("a=1; cowork_session={session}; {pass}; cowork_csrf=csrf");
        let headers = [
            ("cookie", cookie.as_str()),
            ("origin", OURS),
            ("x-csrf-token", "csrf"),
            ("sec-fetch-site", "same-origin"),
            ("content-type", "application/json"),
        ];
        let said = call(at, "POST", "/api/novie-tab/send", &headers, &body).await;
        assert_eq!(said.status, 401, "{session}: {}", said.text);
        let heard = heard.lock().unwrap().clone();
        assert!(heard.starts_with("POST /api/novie-tab/send "), "{heard}");
        for word in [MARKER, UUID, "noevia_novie_pass", secret.as_str()] {
            assert!(!heard.contains(word), "{session}: {word} went on: {heard}");
        }
        // The rest is as it was.
        let kept = format!("cookie: a=1; cowork_session={session}; cowork_csrf=csrf");
        assert!(heard.to_lowercase().contains(&kept), "{heard}");
    }
    // The stand-in does hear a body when one is passed on.
    heard.lock().unwrap().clear();
    let headers = [("cookie", "cowork_session=run-out"), ("origin", OURS)];
    call(at, "POST", "/api/novie-tap/send", &headers, &body).await;
    assert!(heard.lock().unwrap().contains(MARKER));
}

#[tokio::test]
async fn a_field_or_a_route_of_the_wider_api_is_refused_before_the_door() {
    let (_data, door, him) = tab().await;
    let before = door.heard().len();
    let (stop, deny) = (
        json!({"run": "r_1"}),
        json!({"step": "answer", "run": "r_1", "request": "a_1", "generation": 7, "choice": "deny"}),
    );
    let send = json!({"message_id": UUID, "text": "Hello"});
    let begin = json!({"step": "begin"});
    let seen = json!({"mark": "1798452727123", "chat": "t_1"});
    for (route, good) in [
        ("/send", &send),
        ("/stop", &stop),
        ("/seen", &seen),
        ("/approval", &deny),
        ("/unlock", &begin),
    ] {
        for (name, value) in [
            ("model", json!("other")),
            ("provider", json!("other")),
            ("model_options", json!({"x": 1})),
            ("system_message", json!("be someone else")),
            ("session_id", json!("another")),
            ("choice", json!("always")),
            ("resolve_all", json!(true)),
            ("pass", json!("p_made-up-pass-made-up")),
        ] {
            let mut body = good.clone();
            body[name] = value;
            let said = him.post(route, body).await;
            assert_eq!(code(&said), (400, "bad_request".into()), "{route} {name}");
        }
    }
    for body in ["", "[]", "{", "null", "{\"text\":\"x\"}"] {
        assert_eq!(him.post_text("/send", body).await.status, 400, "{body}");
    }
    for text in ["", "  \n ", "a\0b"] {
        let said = him
            .post("/send", json!({"message_id": UUID, "text": text}))
            .await;
        assert_eq!(said.status, 400);
    }
    let bad_id = him
        .post("/send", json!({"message_id": "1", "text": "Hello"}))
        .await;
    assert_eq!(bad_id.status, 400);
    let long = "x".repeat(64 * 1024 + 1);
    let said = him
        .post("/send", json!({"message_id": UUID, "text": long}))
        .await;
    assert_eq!(code(&said), (413, "too_large".into()));
    let far_too_long = "x".repeat(500 * 1024);
    let said = him
        .post("/send", json!({"message_id": UUID, "text": far_too_long}))
        .await;
    assert_eq!(code(&said), (413, "too_large".into()));
    for query in [
        "?limit=0",
        "?limit=101",
        "?limit=x",
        "?before=a/b",
        "?session=x",
        "?limit=1&chat=2",
    ] {
        assert_eq!(
            him.get(&format!("/history{query}")).await.status,
            400,
            "{query}"
        );
    }
    for (method, path) in [
        ("GET", "/sessions"),
        ("DELETE", "/history"),
        ("PATCH", "/status"),
        ("POST", "/jobs"),
        ("GET", "/send"),
        ("POST", "/status"),
        ("GET", "/v1/runs/r_1/approval"),
        ("GET", "/status/"),
        ("GET", "/../novie-tab/status"),
        ("GET", "//status"),
    ] {
        let path = format!("/api/novie-tab{path}");
        let said = call(him.at, method, &path, &him.headers(), "").await;
        assert!(said.status >= 400, "{method} {path}: {}", said.text);
    }
    assert_eq!(door.heard().len(), before, "the door was asked");
}

#[tokio::test]
async fn ids_the_door_did_not_give_out_get_nothing() {
    let (_data, door, him) = tab().await;
    let foreign = "r_4Xk9pS6dYv1HaM8tGj5CzE";
    let said = him.post("/stop", json!({"run": foreign})).await;
    assert_eq!(code(&said), (409, "not_found".into()));
    let said = him
        .get("/history?limit=5&before=m_4Xk9pS6dYv1HaM8tGj5CzE")
        .await;
    assert_eq!(code(&said), (409, "not_found".into()));

    let (card, _rest) = him.say_until("#command", "approval").await;
    let mut other = question(&card, "deny");
    other["run"] = json!(foreign);
    assert_eq!(
        code(&him.post("/approval", other).await),
        (409, "not_found".into())
    );
    for (name, value) in [("request", json!(foreign)), ("generation", json!(8))] {
        let mut other = question(&card, "deny");
        other[name] = value;
        assert_eq!(
            code(&him.post("/approval", other).await),
            (409, "approval_over".into())
        );
    }
    assert_eq!(
        door.test(json!({"test": "state"}))["history"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_touch_opens_one_thing_once() {
    let (_data, door, him) = tab().await;
    let fresh = Him::new(him.at);

    // Used twice, too late, or for something else: no pass, no cookie.
    let asked = fresh.post("/unlock", json!({"step": "begin"})).await.json();
    let answer = json!({"step": "answer", "challenge_id": asked["challenge_id"], "credential": door.touch(&asked)});
    assert_eq!(fresh.post("/unlock", answer.clone()).await.status, 200);
    let again = fresh.post("/unlock", answer).await;
    assert_eq!(code(&again), (409, "challenge_over".into()));
    assert!(again.cookies().is_empty());

    door.set(json!({"challengeMs": 30}));
    let asked = fresh.post("/unlock", json!({"step": "begin"})).await.json();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let late = json!({"step": "answer", "challenge_id": asked["challenge_id"], "credential": door.touch(&asked)});
    let late = fresh.post("/unlock", late).await;
    assert_eq!(code(&late), (409, "challenge_over".into()));
    assert!(late.cookies().is_empty());
    door.set(json!({"challengeMs": 120_000}));

    let (card, mut rest) = him.say_until("#command", "approval").await;
    let one = fresh.post("/unlock", json!({"step": "begin"})).await.json();
    let two = fresh.post("/unlock", json!({"step": "begin"})).await.json();
    let swapped = json!({"step": "answer", "challenge_id": one["challenge_id"], "credential": door.touch(&two)});
    let swapped = fresh.post("/unlock", swapped).await;
    assert_eq!(code(&swapped), (403, "touch_refused".into()));
    assert!(swapped.cookies().is_empty());

    // A touch for the unlock allows nothing.
    let unlock = him.post("/unlock", json!({"step": "begin"})).await.json();
    let mut once = question(&card, "once");
    once["challenge_id"] = unlock["challenge_id"].clone();
    once["credential"] = door.touch(&unlock);
    assert_eq!(
        code(&him.post("/approval", once).await),
        (403, "touch_refused".into())
    );
    // "Once" without a touch, "deny" with one, and a "begin" for "deny" are no requests at all.
    let (good, asked) = him.once(&card, &door).await;
    let mut without = good.clone();
    without.as_object_mut().unwrap().remove("credential");
    let mut deny = good.clone();
    deny["choice"] = json!("deny");
    let mut begin = question(&card, "deny");
    begin["step"] = json!("begin");
    let asked_before = door.heard().len();
    for body in [question(&card, "once"), without, deny, begin] {
        assert_eq!(
            code(&him.post("/approval", body).await),
            (400, "bad_request".into())
        );
    }
    // Another browser of his that isn't unlocked can't allow either.
    assert_eq!(
        code(&fresh.post("/approval", good.clone()).await),
        (423, "locked".into())
    );
    // None of them got as far as the door.
    assert_eq!(door.heard().len(), asked_before);
    // Its own touch, made for this question: she goes on.
    assert_eq!(
        him.post("/approval", good.clone()).await.json(),
        json!({"choice": "once"})
    );
    assert_eq!(
        until(&mut rest, "approval_over").await["result"],
        json!("once")
    );
    assert_eq!(
        until(&mut rest, "reply").await["text"],
        json!("I want to clear out a folder. Done. The folder is gone.")
    );
    // And not a second time, for the next question.
    let (next, _rest) = him.say_until("#command", "approval").await;
    let mut replay = question(&next, "once");
    replay["challenge_id"] = asked["challenge_id"].clone();
    replay["credential"] = good["credential"].clone();
    assert_eq!(
        code(&him.post("/approval", replay).await),
        (409, "challenge_over".into())
    );
}

/// A door that is not hers any more: whatever it sends, his touch is good for nothing else.
#[tokio::test]
async fn a_false_door_gets_no_touch_it_could_use() {
    let (data, door, him) = tab().await;
    let (card, _rest) = him.say_until("#command", "approval").await;
    let mut once = question(&card, "once");
    once["step"] = json!("begin");
    let (asked, _) = key::ask(&him, &door, "PC").await;
    let add = json!({"step": "begin", "ask": asked["ask"], "number": asked["number"]});
    let asks = [
        ("/unlock", json!({"step": "begin"})),
        ("/approval", once),
        ("/key", add),
    ];

    // It names another purpose than what he pressed, or sends no 32 bytes: nothing reaches the browser.
    let short = URL_SAFE_NO_PAD.encode([7u8; 31]);
    let long = URL_SAFE_NO_PAD.encode([7u8; 33]);
    for (route, body) in &asks {
        let other = if *route == "/unlock" {
            "once"
        } else {
            "unlock"
        };
        for falsely in [
            json!({"for": other}),
            json!({"for": "sign-in"}),
            json!({"options": {"challenge": short}}),
            json!({"options": {"challenge": long}}),
            json!({"options": {"challenge": ""}}),
            json!({"options": {"rpId": "elsewhere.example"}}),
            json!({"options": {"rpId": ""}}),
        ] {
            door.set(json!({"falsely": falsely}));
            let said = him.post(route, body.clone()).await;
            assert_eq!(
                code(&said),
                (503, "door_failed".into()),
                "{route} {falsely}"
            );
            assert!(!said.text.contains("options"), "{}", said.text);
        }
        // More fields than the five are left behind.
        door.set(json!({"falsely": {"options": {"extensions": {"appid": "https://elsewhere.invalid"}, "hints": ["x"],
            "allowCredentials": [{"type": "public-key", "id": "k", "transports": ["usb"]}]}}}));
        let said = him.post(route, body.clone()).await.json();
        let keys =
            |v: &Value| -> BTreeSet<String> { v.as_object().unwrap().keys().cloned().collect() };
        let five = [
            "allowCredentials",
            "challenge",
            "rpId",
            "timeout",
            "userVerification",
        ];
        let want =
            |names: &[&str]| -> BTreeSet<String> { names.iter().map(|n| n.to_string()).collect() };
        assert_eq!(keys(&said["options"]), want(&five));
        let key = &said["options"]["allowCredentials"][0];
        assert_eq!(keys(key), want(&["id", "type"]));
    }

    // The same passkey signs him in to the app.
    let key = door.test(json!({"test": "key"}));
    let part = |name: &str| URL_SAFE_NO_PAD.decode(key[name].as_str().unwrap()).unwrap();
    let mut cose = vec![0xa5, 1, 2, 3, 0x26, 0x20, 1, 0x21, 0x58, 0x20];
    cose.extend(part("x"));
    cose.extend([0x22, 0x58, 0x20]);
    cose.extend(part("y"));
    Connection::open(data.path().join("cowork.db"))
        .unwrap()
        .execute(
            "INSERT INTO passkeys(id,user_id,name,public_key,webauthn_user_id,counter,device_type,backed_up,transports,created_at,rp_id) VALUES(?1,?2,'k',?3,?2,0,'singleDevice',0,'[]',1,NULL)",
            (key["id"].as_str().unwrap(), A, cose),
        )
        .unwrap();
    let somebody = [("origin", OURS), ("content-type", "application/json")];
    let at = him.at;
    let sign_in = |step: &'static str, body: Value| async move {
        let path = format!("/api/auth/login/passkey/{step}");
        call(at, "POST", &path, &somebody, &body.to_string()).await
    };
    let begin = || async {
        let said = sign_in("options", json!({"username": A})).await;
        assert_eq!(said.status, 200, "{}", said.text);
        said.json()
    };
    let answer = |begun: &Value, signed: Value| json!({"challengeToken": begun["challengeToken"], "response": signed});
    let has_session = |said: &Said| {
        said.cookies()
            .iter()
            .any(|c| c.starts_with("cowork_session="))
    };

    // His own sign-in works with it, so the refusals below are not refusals of the passkey.
    let begun = begin().await;
    let own = sign_in("verify", answer(&begun, door.touch(&begun))).await;
    assert!(own.status == 200 && has_session(&own), "{}", own.text);

    // A thief begins a sign-in as him and has the false door ask for that very challenge.
    for (route, body) in &asks {
        let begun = begin().await;
        let options = &begun["options"];
        door.set(json!({"falsely": {"options": {"challenge": options["challenge"], "rpId": options["rpId"]}}}));
        let asked = him.post(route, body.clone()).await.json();
        assert_eq!(asked["options"]["rpId"], options["rpId"]);
        assert_ne!(asked["options"]["challenge"], options["challenge"]);
        let touched = door.touch(&asked);
        let stolen = sign_in("verify", answer(&begun, touched)).await;
        assert_eq!(stolen.status, 401, "{route}: {}", stolen.text);
        assert!(
            stolen.cookies().is_empty(),
            "{route}: {:?}",
            stolen.cookies()
        );
    }
}

/// A door that says yes to something else has not said that this question is answered.
#[tokio::test]
async fn an_answer_for_another_question_or_choice_is_none() {
    let (_data, door, him) = tab().await;
    for (wrong, status) in [
        (json!({"choice": "once"}), 503),
        (json!({"request": "a_another"}), 503),
        (json!({}), 200),
    ] {
        let (card, _rest) = him.say_until("#command", "approval").await;
        door.set(json!({"falsely": {"answered": wrong}}));
        let said = him.post("/approval", question(&card, "deny")).await;
        assert_eq!(said.status, status, "{wrong} {}", said.text);
        if status != 200 {
            assert_eq!(code(&said), (503, "door_failed".into()));
        }
    }
}

#[tokio::test]
async fn stop_and_deny_work_without_an_unlock_and_allowing_does_not() {
    let (_data, door, him) = tab().await;
    let (card, mut asking) = him.say_until("#command", "approval").await;
    let (started, mut slow) = him.say_until("#slow", "accepted").await;
    // The twelve hours are over in the middle of an answer.
    door.set(json!({"forget": true}));
    let said = him.post("/approval", {
        let mut b = question(&card, "once");
        b["step"] = json!("begin");
        b
    });
    let said = said.await;
    assert_eq!(code(&said), (423, "locked".into()));
    // Nothing about the cookie: the browser may hold another tab's new unlock by now (noevia#4689).
    assert!(said.cookies().is_empty(), "{:?}", said.cookies());

    let locked = Him::new(him.at);
    assert_eq!(
        locked
            .post("/approval", question(&card, "deny"))
            .await
            .json(),
        json!({"choice": "deny"})
    );
    assert_eq!(
        until(&mut asking, "reply").await["text"],
        json!("I want to clear out a folder. Fine, I left it alone.")
    );
    let run = json!({"run": started["run"]});
    assert_eq!(
        locked.post("/stop", run.clone()).await.json(),
        json!({"stopping": true})
    );
    assert_eq!(until(&mut slow, "reply").await["result"], json!("stopped"));
    assert_eq!(
        code(&locked.post("/stop", run).await),
        (409, "not_found".into())
    );
    for heard in door.heard() {
        if heard["do"] == "stop" || heard["choice"] == "deny" {
            assert!(heard.get("pass").is_none(), "{heard}");
        }
    }
}

/// He writes while she answers: five at once and no more, one after the other in their order, and what still waits can be
/// taken back without her ever reading it.
#[tokio::test]
async fn what_he_writes_while_she_answers_waits_for_its_turn() {
    let (_data, door, him) = tab().await;
    let (card, mut first) = him.say_until("#command one", "approval").await;
    let mut waiting = Vec::new();
    for text in ["two", "three", "four", "five"] {
        waiting.push(him.say_until(text, "accepted").await);
    }
    let sixth = him.say("six").await;
    assert_eq!(sixth.last().unwrap()["code"], "too_many");
    let runs = him.get("/status").await.json()["runs"].clone();
    let mut want = vec![card["run"].clone()];
    want.extend(waiting.iter().map(|(e, _)| e["run"].clone()));
    assert_eq!(runs, json!(want));
    // A page that is opened now is told what waits, in his own words. An older door has no such list.
    let told = him.get("/status").await.json()["waiting"].clone();
    let listed: Vec<(&str, &str, &str)> = told
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            let of = |k: &str| w[k].as_str().unwrap();
            assert!(w["since"].is_u64() && w["cut"] == false && of("message_id").len() == 36);
            (of("run"), of("why"), of("text"))
        })
        .collect();
    let same: Vec<(&str, &str, &str)> = waiting
        .iter()
        .zip(["two", "three", "four", "five"])
        .map(|((e, _), text)| (e["run"].as_str().unwrap(), "behind", text))
        .collect();
    assert_eq!(listed, same);
    for older in [json!("days"), json!(true)] {
        door.set(json!({"older": older}));
        let status = him.get("/status").await.json();
        assert_eq!((&status["waiting"], &status["runs"]), (&Value::Null, &runs));
    }
    door.set(json!({"older": false}));

    let (three, mut line) = waiting.remove(1);
    let stop = him.post("/stop", json!({"run": three["run"]})).await;
    assert_eq!(stop.json(), json!({"stopping": true}));
    let reply = until(&mut line, "reply").await;
    assert_eq!(
        (&reply["result"], &reply["text"]),
        (&json!("stopped"), &json!(""))
    );

    him.post("/approval", question(&card, "deny")).await;
    until(&mut first, "reply").await;
    for (_, line) in &mut waiting {
        assert_eq!(until(line, "reply").await["result"], "completed");
    }
    let said = him.get("/history").await.json();
    let his: Vec<&str> = said["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["who"] == "him")
        .map(|m| m["text"].as_str().unwrap())
        .collect();
    assert_eq!(his, ["#command one", "two", "four", "five"]);
    assert_eq!(door.test(json!({"test": "state"}))["left"], json!(0));
}

/// A hint in the middle of an answer: read after the step she is at, sent on as the next message when it came too late, and
/// never gone without a word.
#[tokio::test]
async fn a_hint_is_read_goes_on_as_the_next_message_or_comes_back() {
    let (_data, door, him) = tab().await;
    let hint = |run: &Value, text: &str| json!({"message_id": uuid(), "text": text, "while": "steer", "run": run});
    let all = |said: Said| events(&said.text);
    // She works through steps.
    let (first, mut answer) = him.say_until("#steps", "step").await;
    assert_eq!(first["event"], "step");
    let runs = him.get("/status").await.json();
    assert_eq!(runs["steer"], true);
    let run = runs["runs"][0].clone();
    let body = hint(&run, "left folder");
    let told = all(him.post("/send", body.clone()).await);
    assert_eq!(names(&told), ["added", "read", "end"]);
    assert_eq!((&told[0]["run"], &told[0]["at"]), (&run, &json!("step")));
    let again = all(him.post("/send", body).await);
    assert_eq!(
        (&again[0]["code"], &again[0]["run"]),
        (&json!("already_sent"), &run)
    );
    let reply = until(&mut answer, "reply").await;
    assert_eq!(reply["text"], "Thanks, that helped: left folder");

    // First one long thought, then a step begins: the same hint says so.
    let (_, mut thinks) = him.say_until("#thinks #steps", "accepted").await;
    let run = him.get("/status").await.json()["runs"][0].clone();
    let told = all(him.post("/send", hint(&run, "left folder first")).await);
    let at: Vec<&Value> = told
        .iter()
        .filter(|e| e["event"] == "added")
        .map(|e| &e["at"])
        .collect();
    assert_eq!(at, [&json!("thought"), &json!("step")]);
    assert_eq!(told[told.len() - 2]["event"], "read");
    until(&mut thinks, "end").await;

    // Her door starts again: the hint is gone from it without a word, its number is not.
    let (_, mut thinks) = him.say_until("#thinks", "accepted").await;
    let run = him.get("/status").await.json()["runs"][0].clone();
    let body = hint(&run, "forgotten folder");
    let mut waits = start_hint(&him, &body).await;
    until(&mut waits, "added").await;
    door.set(json!({"forgetHints": true}));
    assert_eq!(until(&mut waits, "error").await["code"], "lost");
    assert_eq!(him.get("/status").await.json()["added"], json!([]));
    assert_eq!(
        all(him.post("/send", body).await)[0]["code"],
        "already_sent"
    );
    until(&mut thinks, "end").await;

    // One long thought, and a page that is opened now is told what she has and hasn't read.
    let (_, mut slow) = him.say_until("#slow", "text").await;
    let run = him.get("/status").await.json()["runs"][0].clone();
    let first = hint(&run, "right folder");
    let mut waits = start_hint(&him, &first).await;
    assert_eq!(until(&mut waits, "added").await["at"], "thought");
    let mut more = Vec::new();
    for _ in 0..4 {
        let mut line = start_hint(&him, &hint(&run, "and more")).await;
        until(&mut line, "added").await;
        more.push(line);
    }
    let sixth = all(him.post("/send", hint(&run, "one too many")).await);
    assert_eq!(sixth[0]["code"], "too_many");
    let added = him.get("/status").await.json()["added"].clone();
    assert_eq!(
        (&added[0]["text"], &added[0]["run"], &added[0]["at"]),
        (&json!("right folder"), &run, &json!("thought"))
    );
    him.post("/stop", json!({"run": run})).await;
    assert_eq!(until(&mut waits, "error").await["code"], "not_read");
    until(&mut slow, "end").await;
    // Nobody read it, so its number is free again.
    let again = all(him.post("/send", first).await);
    assert_eq!(names(&again), ["queued", "text", "reply", "end"]);

    // Too late: her next message, once, and its answer comes on the same line.
    let late = all(him
        .post("/send", hint(&run, "What about the lemon tree?"))
        .await);
    assert_eq!(names(&late), ["queued", "text", "reply", "end"]);
    assert_ne!(late[0]["run"], run);
    let said = him.get("/history").await.json();
    assert!(
        !said.to_string().contains("forgotten folder"),
        "it was never sent on by itself"
    );
    let count = |text: &str| {
        said["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["text"] == text)
            .count()
    };
    assert_eq!(
        (
            count("left folder"),
            count("right folder"),
            count("What about the lemon tree?")
        ),
        (1, 1, 1)
    );

    let heard = door.heard().len();
    for bad in [
        json!({"message_id": uuid(), "text": "x", "while": "steer"}),
        json!({"message_id": uuid(), "text": "x", "run": run}),
        json!({"message_id": uuid(), "text": "x", "while": "redirect", "run": run}),
        json!({"message_id": uuid(), "text": "x", "while": "steer", "run": "../x"}),
        json!({"message_id": uuid(), "text": "x", "while": "steer", "run": run, "files": ["f_1"]}),
    ] {
        assert_eq!(
            code(&him.post("/send", bad.clone()).await),
            (400, "bad_request".into()),
            "{bad}"
        );
    }
    assert_eq!(door.heard().len(), heard, "none of it reached the door");
    // Doors without it: nothing is offered, and a hint all the same is refused, not swallowed.
    for older in [json!("waiting"), json!("days"), json!(true)] {
        door.set(json!({"older": older}));
        let status = him.get("/status").await.json();
        assert_eq!(
            (&status["steer"], &status["added"]),
            (&json!(false), &json!([]))
        );
        assert_eq!(
            all(him.post("/send", hint(&run, "x")).await)[0]["code"],
            "bad_request"
        );
        assert_eq!(names(&him.say("hi").await).last(), Some(&"end"));
    }
}

fn sha256(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Him {
    /// Sends a file the way the page does: what it is in a header, the bytes as they are.
    async fn file(&self, name: &str, size: usize, sha: &str, bytes: &str) -> Said {
        let said = format!("name={name}&size={size}&sha256={sha}");
        let mut headers = self.headers();
        headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
        headers.push(("content-type", "application/octet-stream"));
        headers.push(("x-novie-file", &said));
        call(self.at, "POST", "/api/novie-tab/file", &headers, bytes).await
    }
    async fn whole_file(&self, name: &str, bytes: &str) -> Value {
        let said = self.file(name, bytes.len(), &sha256(bytes), bytes).await;
        assert_eq!(said.status, 200, "{}", said.text);
        said.json()["file"].clone()
    }
}

/// Files go straight through in pieces, on where they broke off, and are there when he sends them. Her pictures come back
/// as pictures and as nothing else.
#[tokio::test]
async fn files_go_to_her_and_pictures_come_back() {
    let (data, door, him) = tab().await;
    let long = format!("{MARKER}{}", "0123456789".repeat(60_000));
    door.set(json!({"breakFile": 2}));
    let broke = him
        .file("list%20one.txt", long.len(), &sha256(&long), &long)
        .await;
    assert_eq!(code(&broke), (503, "lost".into()));
    let list = him.whole_file("list%20one.txt", &long).await;
    assert_eq!(
        him.whole_file("list%20one.txt", &long).await,
        list,
        "it is all there already"
    );
    let dot = him.whole_file("dot.gif", "GIF89a made up").await;
    let body = json!({"message_id": uuid(), "text": "", "files": [list, dot]});
    let said = events(&him.post("/send", body).await.text);
    assert_eq!(said.last().unwrap()["event"], "end");
    let kept = him.get("/history").await.json();
    let mine = &kept["messages"][0];
    assert_eq!(
        (&mine["files"], &mine["pictures"]),
        (&json!(["list one.txt"]), &json!(1))
    );
    assert_eq!(
        (&mine["shown"][0]["type"], &mine["shown"][0]["size"]),
        (&json!("image/gif"), &json!(14))
    );
    let id = mine["shown"][0]["picture"].as_str().unwrap().to_owned();
    let picture = him.get(&format!("/picture?picture={id}")).await;
    let header = |name: &str| {
        picture
            .headers
            .iter()
            .find(|(k, _)| k == name)
            .unwrap()
            .1
            .clone()
    };
    assert_eq!(
        (picture.status, picture.text.as_str()),
        (200, "GIF89a made up")
    );
    assert_eq!(header("content-type"), "image/gif");
    assert_eq!(header("x-content-type-options"), "nosniff");
    assert_eq!(
        header("content-security-policy"),
        "default-src 'none'; sandbox"
    );
    assert!(header("cache-control").starts_with("no-store"));
    let hers = him.say("#draw me something").await;
    let reply = hers.iter().find(|e| e["event"] == "reply").unwrap();
    assert_eq!(
        (&reply["pictures"], reply["shown"].as_array().unwrap().len()),
        (&json!(1), 1)
    );

    // Used up; another content than was said; too much, too little, too large; a door without room or folder.
    let again = json!({"message_id": uuid(), "text": "x", "files": [dot]});
    assert_eq!(
        events(&him.post("/send", again).await.text)[0]["code"],
        "not_found"
    );
    let wrong = him.file("a", 2, &sha256("ho"), "hi").await;
    assert_eq!(code(&wrong), (409, "file_broken".into()));
    assert_eq!(
        code(&him.file("a", 2, &sha256("hi"), "hi!").await),
        (400, "bad_request".into())
    );
    assert_eq!(
        code(&him.file("a", 3, &sha256("hi!"), "hi").await),
        (409, "unfinished".into())
    );
    let large = him.file("a", 26 * 1024 * 1024, &sha256("hi"), "hi").await;
    assert_eq!(code(&large), (413, "too_large".into()));
    door.set(json!({"fileFail": "no_room"}));
    assert_eq!(
        code(&him.file("a", 2, &sha256("hi"), "hi").await),
        (503, "no_room".into())
    );
    door.set(json!({"fileFail": "no_folder"}));
    assert_eq!(
        code(&him.file("a", 2, &sha256("hi"), "hi").await),
        (503, "no_folder".into())
    );
    door.set(json!({"fileFail": null}));

    let heard = door.heard().len();
    let id_twice = json!({"message_id": uuid(), "text": "x", "files": ["f_1", "f_1"]});
    assert_eq!(
        code(&him.post("/send", id_twice).await),
        (400, "bad_request".into())
    );
    let eleven: Vec<String> = (0..11).map(|i| format!("f_{i}")).collect();
    let eleven = json!({"message_id": uuid(), "text": "x", "files": eleven});
    assert_eq!(
        code(&him.post("/send", eleven).await),
        (400, "bad_request".into())
    );
    for bad in [
        json!({"files": []}),
        json!({"files": ["../x"]}),
        json!({"files": vec!["f_1"; 11]}),
        json!({"files": ["f_1"], "all": true}),
    ] {
        assert_eq!(code(&him.post("/drop", bad).await).0, 400);
    }
    assert_eq!(door.heard().len(), heard, "none of it reached the door");

    // Nobody else, and not without an unlock.
    let locked = Him::new(him.at);
    assert_eq!(
        code(&locked.file("a", 2, &sha256("hi"), "hi").await),
        (423, "locked".into())
    );
    assert_eq!(
        code(&locked.post("/drop", json!({"files": ["f_1"]})).await),
        (423, "locked".into())
    );
    assert_eq!(
        files_with(data.path().to_path_buf(), MARKER),
        Vec::<PathBuf>::new()
    );

    // Doors before files: no files accepted, history reports an empty list, and the talk goes on.
    for older in [
        json!({"older": "days"}),
        json!({"older": "steer"}),
        json!({"older": true}),
        json!({"older": null, "noFiles": true}),
    ] {
        door.set(older.clone());
        let state = him.get("/status").await.json();
        assert_eq!(state["files"], json!(false), "{older}");
        assert_eq!(
            code(&him.file("a", 2, &sha256("hi"), "hi").await),
            (400, "bad_request".into()),
            "{older}"
        );
        assert_eq!(
            code(&him.post("/drop", json!({"files": ["f_1"]})).await),
            (400, "bad_request".into()),
            "{older}"
        );
        let old = him.get("/history").await.json();
        assert_eq!(old["messages"][0]["files"], json!([]), "{older}");
        assert_eq!(names(&him.say("hi").await).last(), Some(&"end"));
    }
}

/// A stalled file upload ends as `unfinished` after one silence window, not two,
/// and never drains for a second 25 s afterwards.
#[tokio::test]
async fn stalled_file_upload_ends_without_a_second_drain() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (_data, _door, him) = tab().await;
    let body_size = 1024usize;
    let body_sha = sha256(&"a".repeat(body_size));
    let said_header = format!("name=stall.bin&size={body_size}&sha256={body_sha}");
    let mut socket = TcpStream::connect(him.at).await.unwrap();
    let mut head = format!(
        "POST /api/novie-tab/file HTTP/1.1\r\nhost: front.test\r\ncontent-type: application/octet-stream\r\ncontent-length: {body_size}\r\nx-novie-file: {said_header}\r\n"
    );
    for (k, v) in him.headers() {
        if !k.eq_ignore_ascii_case("content-type") {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    head.push_str("\r\n");
    let started = std::time::Instant::now();
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(b"a").await.unwrap();
    socket.flush().await.unwrap();
    let mut buf = vec![0u8; 4096];
    let n = tokio::time::timeout(std::time::Duration::from_secs(60), socket.read(&mut buf))
        .await
        .expect("server must answer stalled upload")
        .unwrap();
    let elapsed = started.elapsed();
    let reply = String::from_utf8_lossy(&buf[..n]).into_owned();
    assert!(reply.starts_with("HTTP/1.1 409"), "{reply}");
    assert!(reply.contains("unfinished"), "{reply}");
    assert!(
        elapsed < std::time::Duration::from_secs(35),
        "expected no second 25 s drain after stall, took {elapsed:?}"
    );
    drop(socket);
}

/// What waits names its files. Stopped before she read it, its files keep their ids; dropped ones are forgotten.
#[tokio::test]
async fn a_waiting_message_names_its_files_and_drop_forgets_them() {
    let (_data, door, him) = tab().await;
    let (_, _answer) = him.say_until("#slow", "accepted").await;
    let file = him.whole_file("list.txt", "made up").await;
    let waits = json!({"message_id": uuid(), "text": "waiting with a file", "files": [file]});
    let _line = start_hint(&him, &waits).await;
    let mut state = him.get("/status").await.json();
    for _ in 0..200 {
        if state["waiting"][0].is_object() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        state = him.get("/status").await.json();
    }
    assert_eq!(state["files"], true);
    let one = &state["waiting"][0];
    assert_eq!(
        one["files"],
        json!([{"file": file, "name": "list.txt", "size": 7}])
    );
    let run = one["run"].clone();
    assert_eq!(
        him.post("/stop", json!({"run": run})).await.json(),
        json!({"stopping": true})
    );
    // The same id goes with the next message; one that is dropped is unknown afterwards.
    let again = json!({"message_id": uuid(), "text": "x", "files": [file]});
    let _line = start_hint(&him, &again).await;
    let other = him.whole_file("b.txt", "made up too").await;
    let dropped = him.post("/drop", json!({"files": [other]})).await;
    assert_eq!(dropped.json(), json!({"dropped": true}));
    let gone = json!({"message_id": uuid(), "text": "x", "files": [other]});
    let gone = events(&him.post("/send", gone).await.text);
    assert_eq!(gone[0]["code"], "not_found");
    door.set(json!({"noFiles": true}));
    assert_eq!(him.get("/status").await.json()["files"], json!(false));
}

async fn start_hint(him: &Him, body: &Value) -> Incoming {
    let mut headers = him.headers();
    headers.push(("content-type", "application/json"));
    let res = start(
        him.at,
        "POST",
        "/api/novie-tab/send",
        &headers,
        &body.to_string(),
    )
    .await;
    assert_eq!(res.status().as_u16(), 200);
    res.into_body()
}

#[tokio::test]
async fn she_goes_on_when_the_phone_is_gone() {
    let (_data, door, him) = tab().await;
    let (_, rest) = him.say_until("#slow", "text").await;
    drop(rest);
    let state = him.get("/status").await.json();
    assert_eq!(state["novie"], "answering");
    assert_eq!(state["runs"].as_array().unwrap().len(), 1);
    let mut whole = Value::Null;
    for _ in 0..300 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if him.get("/status").await.json()["runs"] == json!([]) {
            whole = him.get("/history").await.json();
            break;
        }
    }
    let text = whole["messages"][1]["text"].as_str().unwrap().to_owned();
    assert!(
        text.starts_with("word1 word2") && text.ends_with("word400"),
        "{}",
        text.len()
    );
    // The door never noticed: the app read on, so an approval in between could still have been answered.
    assert_eq!(door.test(json!({"test": "state"}))["left"], json!(0));
}

#[tokio::test]
async fn a_line_that_breaks_goes_quiet_or_says_too_much() {
    let (_data, door, him) = tab().await;
    let last = |events: Vec<Value>| events.last().unwrap().clone();
    let lost = json!({"event": "error", "code": "lost", "retry_after": null});
    assert_eq!(last(him.say("#cut").await), lost);
    let since = std::time::Instant::now();
    assert_eq!(last(him.say("#silent").await), lost);
    assert!(since.elapsed() >= Duration::from_millis(1400));

    let much = him.say("#extra #newer").await;
    assert_eq!(names(&much), ["accepted", "tool", "text", "reply", "end"]);
    let heard = json!(much).to_string();
    assert!(!heard.contains(DOORS_MARKER), "{heard}");

    assert_eq!(last(him.say("#away").await)["code"], "away");
    let failed = him.say("#fail").await;
    let reply = failed.iter().find(|e| e["event"] == "reply").unwrap();
    assert_eq!(reply["result"], "failed");

    door.set(json!({"fail": "too_many"}));
    assert_eq!(code(&him.get("/status").await), (429, "too_many".into()));
    door.set(json!({"fail": "something_new"}));
    assert_eq!(code(&him.get("/status").await), (503, "door_failed".into()));
    door.set(json!({"fail": null, "version": 2}));
    assert_eq!(code(&him.get("/status").await), (503, "update".into()));
    drop(door);
    assert_eq!(code(&him.get("/status").await), (503, "lost".into()));
}

/// What she is up to elsewhere, and what of it he may see. Locked, and with an older door, nothing.
#[tokio::test]
async fn her_status_says_what_she_is_doing_elsewhere() {
    let (_data, door, him) = tab().await;
    assert_eq!(him.get("/status").await.json()["doing"], Value::Null);
    door.set(json!({"doing": {"kind": "elsewhere", "words": "Fixing the search", "done": null, "of": null, "since": 7, "step": "browsing", "where": "t3", "thread": "Search in Noevia"}}));
    assert_eq!(
        him.get("/status").await.json()["doing"],
        json!({"kind": "elsewhere", "words": "Fixing the search", "done": null, "of": null, "since": 7, "step": "browsing", "where": "t3", "thread": "Search in Noevia"})
    );
    // The door of today has five fields.
    door.set(
        json!({"doing": {"kind": "own", "words": null, "done": null, "of": null, "since": 7}}),
    );
    assert_eq!(
        him.get("/status").await.json()["doing"],
        json!({"kind": "own", "words": null, "done": null, "of": null, "since": 7, "step": null, "where": null, "thread": null})
    );
    // A door that says more than belongs to something of her own: no place and no thread go on to his page.
    door.set(json!({"doing": {"kind": "own", "words": "Drawing", "done": null, "of": null, "since": 7, "step": "drawing", "where": "t3", "thread": "Search in Noevia"}}));
    assert_eq!(
        him.get("/status").await.json()["doing"],
        json!({"kind": "own", "words": "Drawing", "done": null, "of": null, "since": 7, "step": "drawing", "where": null, "thread": null})
    );
    assert_eq!(
        Him::new(him.at).get("/status").await.json(),
        json!({"unlocked": false})
    );
    door.set(json!({"older": true}));
    assert_eq!(him.get("/status").await.json()["doing"], Value::Null);
}

/// She writes first: his page hears which one is the newest and whether he has seen it, on all his devices; the words are in the history only.
#[tokio::test]
async fn what_she_writes_first_is_in_the_history_and_seen_is_kept_for_all_his_devices() {
    let (_data, door, him) = tab().await;
    let status = him.get("/status").await.json();
    assert_eq!(status["began"], Value::Null);
    assert!(
        status.as_object().unwrap().contains_key("began"),
        "there is none"
    );
    assert!(status["chat"].is_string());
    let answer = him.say("What's my lemon tree called?").await;
    assert_eq!(names(&answer).last(), Some(&"end"));

    door.set(json!({"begins": ["Bertha has her first bud.", "And a second one."]}));
    let status = him.get("/status").await.json();
    let (began, chat) = (status["began"].clone(), status["chat"].clone());
    let fields: BTreeSet<&String> = began.as_object().unwrap().keys().collect();
    assert_eq!(fields.len(), 4, "{began}");
    assert_eq!(began["seen"], json!(false));
    assert!(
        !status.to_string().contains("bud"),
        "the words are not in the status"
    );
    let history = him.get("/history").await.json();
    let hers: Vec<&Value> = history["messages"].as_array().unwrap().iter().collect();
    let marked: Vec<bool> = hers.iter().map(|m| m["began"] == json!(true)).collect();
    assert_eq!(marked, [false, false, true, true]);
    assert!(
        hers[1].get("began").is_none(),
        "an answer has no such field"
    );
    assert_eq!(hers[3]["message"], began["message"]);

    // Another device, unlocked by itself: seen there is seen here.
    let mut other = Him::new(him.at);
    other.unlock(&door).await;
    let seen = json!({"mark": began["mark"], "chat": chat});
    let said = other.post("/seen", seen.clone()).await;
    assert_eq!(
        (said.status, said.json()),
        (200, json!({"mark": began["mark"]}))
    );
    assert_eq!(
        him.get("/status").await.json()["began"]["seen"],
        json!(true)
    );

    // Locked, another chat, an odd mark: nothing.
    let before = door.heard().len();
    assert_eq!(
        code(&Him::new(him.at).post("/seen", seen).await),
        (423, "locked".into())
    );
    for odd in [
        json!({}),
        json!({"mark": "1"}),
        json!({"mark": 1798452727123u64}),
        json!({"mark": "1798452727123", "chat": "a/b"}),
    ] {
        assert_eq!(
            code(&him.post("/seen", odd.clone()).await),
            (400, "bad_request".into()),
            "{odd}"
        );
    }
    assert_eq!(door.heard().len(), before, "none of it reached the door");
    let elsewhere = json!({"mark": began["mark"], "chat": "t_another"});
    assert_eq!(
        code(&him.post("/seen", elsewhere).await),
        (409, "not_found".into())
    );

    // Nobody can say just now, and a door from before this: the field is not there, which is something else than "none".
    for less in [
        json!({"mute": true}),
        json!({"mute": false, "older": "silent"}),
    ] {
        door.set(less.clone());
        let status = him.get("/status").await.json();
        assert!(!status.as_object().unwrap().contains_key("began"), "{less}");
    }
    let history = him.get("/history").await.json();
    assert!(!history.to_string().contains("began"));
    assert_eq!(
        code(&him.post("/seen", json!({"mark": began["mark"]})).await),
        (400, "bad_request".into())
    );
}

/// Newer than the first version of the door: what she is doing, why an answer failed, asleep in the middle of one. And the
/// same with a door that says none of it.
#[tokio::test]
async fn an_older_door_and_a_newer_one_both_work() {
    let (_data, door, him) = tab().await;
    let of = |events: &[Value], name: &str| -> Vec<Value> {
        let found = events.iter().filter(|e| e["event"] == name);
        found.cloned().collect()
    };
    let steps = of(&him.say("#tool").await, "step");
    assert_eq!(
        (&steps[0]["state"], &steps[1]["state"]),
        (&json!("started"), &json!("done"))
    );
    assert_eq!(
        (&steps[0]["step"], &steps[0]["kind"]),
        (&steps[1]["step"], &json!("memory"))
    );
    assert!(steps[0]["since"].is_u64());

    let bad = him.say("#badstep #newer").await;
    assert_eq!(names(&bad), ["accepted", "step", "text", "reply", "end"]);
    let steps = of(&bad, "step");
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0]["title"], "Juggling  with three balls");
    assert_eq!(steps[0]["detail"].as_str().unwrap().chars().count(), 60);
    assert!(!json!(bad).to_string().contains(DOORS_MARKER));

    let dozed = him.say("#dozes").await;
    assert_eq!(
        names(&dozed),
        ["accepted", "text", "asleep", "text", "reply", "end"]
    );
    for (word, code) in [
        ("#fail-kept", "kept"),
        ("#fail-away", "away"),
        ("#fail-limit", "limit"),
        ("#fail-too_long", "too_long"),
        ("#fail-moonstruck", "failed"),
    ] {
        let reply = of(&him.say(word).await, "reply").remove(0);
        assert_eq!(
            (&reply["result"], &reply["code"]),
            (&json!("failed"), &json!(code))
        );
    }
    // What she does is only in the answer itself.
    let status = him.get("/status").await.json();
    let keys: Vec<&String> = status.as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 14, "{keys:?}");

    door.set(json!({"older": true}));
    let older = him.say("#tool What's my lemon tree called?").await;
    assert_eq!(
        names(&older),
        ["accepted", "aside", "tool", "text", "reply", "end"]
    );
    let reply = of(&older, "reply").remove(0);
    assert_eq!(
        (&reply["text"], &reply["code"], &reply["steps"]),
        (&json!("Bertha, of course."), &Value::Null, &Value::Null)
    );
    let reply = of(&him.say("#fail").await, "reply").remove(0);
    assert_eq!(
        (&reply["code"], &reply["text"]),
        (&json!("failed"), &json!("I was about to say"))
    );
}

/// Her pictures come back as pictures and as nothing else, to him alone, and never through a side door.
#[tokio::test]
async fn her_pictures_come_back_as_pictures_and_as_nothing_else() {
    let (data, door, him) = tab().await;
    let said = him.say("#draw me a lemon").await;
    let reply = said.iter().find(|e| e["event"] == "reply").unwrap();
    assert_eq!(
        (&reply["pictures"], &reply["shown"][0]["type"]),
        (&json!(1), &json!("image/png"))
    );
    let id = reply["shown"][0]["picture"].as_str().unwrap().to_owned();
    let kept = him.get("/history").await.json();
    assert_eq!(kept["messages"][1]["shown"], reply["shown"]);
    let address = format!("/picture?picture={id}");
    let picture = him.get(&address).await;
    let header = |name: &str| {
        let found = picture.headers.iter().find(|(k, _)| k == name);
        found.unwrap().1.clone()
    };
    assert_eq!(picture.status, 200);
    assert_eq!(header("content-type"), "image/png");
    assert_eq!(header("x-content-type-options"), "nosniff");
    assert_eq!(
        header("content-security-policy"),
        "default-src 'none'; sandbox"
    );
    assert!(header("cache-control").starts_with("no-store"));

    // What isn't a picture never leaves as one, whatever the door says of it; pieces out of order are none either.
    for not_one in [
        "<svg onload=alert(1)>",
        "<html><script>1</script>",
        "%PDF-1.7 hello",
    ] {
        let bytes = base64::engine::general_purpose::STANDARD.encode(not_one);
        door.set(json!({"picture": bytes}));
        let named = {
            let hash = <sha2::Sha256 as sha2::Digest>::digest(not_one.as_bytes());
            let whole = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash);
            format!("p_{}", &whole[..22])
        };
        let got = him.get(&format!("/picture?picture={named}")).await;
        assert_eq!(got.status, 503, "{not_one}");
        assert!(!got.text.contains(not_one));
    }
    door.set(json!({"falsely": "piece"}));
    assert_eq!(him.get(&address).await.status, 503);
    door.set(json!({"falsely": null}));

    let heard = door.heard().len();
    for wrong in [
        "/picture",
        "/picture?picture=../x",
        "/picture?picture=p_1&x=1",
        "/picture?file=p_1",
    ] {
        assert_eq!(code(&him.get(wrong).await), (400, "bad_request".into()));
    }
    let locked = Him::new(him.at);
    assert_eq!(code(&locked.get(&address).await), (423, "locked".into()));
    assert_eq!(door.heard().len(), heard, "none of it reached the door");
    door.set(json!({"forgetPictures": true}));
    assert_eq!(code(&him.get(&address).await), (409, "not_found".into()));
    let _ = data;

    // A door from before pictures: none are named, and the talk goes on.
    door.set(json!({"older": true}));
    assert_eq!(code(&him.get(&address).await), (400, "bad_request".into()));
    let old = him.get("/history").await.json();
    assert_eq!(old["messages"][1]["shown"], json!([]));
    assert_eq!(names(&him.say("hi").await).last(), Some(&"end"));
}

/// noevia#4689: tab A asked with the unlock from before her door started again, tab B unlocked meanwhile, and A's answer
/// comes last. Both share one cookie, so A's answer must leave it alone.
#[tokio::test]
async fn a_late_locked_leaves_the_new_unlock_of_another_tab_alone() {
    let (_data, door, a) = tab().await;
    door.set(json!({"forget": true}));
    let mut b = Him::new(a.at);
    b.unlock(&door).await;
    let status = a.get("/status").await;
    assert_eq!(status.json(), json!({"unlocked": false}));
    assert!(status.cookies().is_empty(), "{:?}", status.cookies());
    let history = a.get("/history").await;
    assert_eq!(code(&history), (423, "locked".into()));
    assert!(history.cookies().is_empty(), "{:?}", history.cookies());
    assert_eq!(b.get("/status").await.json()["unlocked"], json!(true));
    // Locking on purpose still takes it away, in every tab.
    let gone = b.post("/unlock", json!({"step": "lock"})).await;
    assert_eq!(gone.cookies().len(), 2);
    assert!(gone.cookies().iter().all(|c| c.contains("Max-Age=0")));
}

#[tokio::test]
async fn signing_out_locks_the_door_and_a_new_session_starts_locked() {
    let (_data, door, him) = tab().await;
    let pass = him.cookie.rsplit("; ").next().unwrap().to_owned();
    // His cookie in another session of his, or in somebody else's, opens nothing.
    for session in ["second-session", "other-admin-token"] {
        let other = Him {
            at: him.at,
            cookie: format!("cowork_session={session}; cowork_csrf=csrf; {pass}"),
        };
        let state = other.get("/status").await;
        assert!(state.status >= 400 || state.json() == json!({"unlocked": false}));
        // Nor does somebody else's sign-out lock him out.
        let out = call(him.at, "POST", "/api/auth/logout", &other.headers(), "{}").await;
        assert_eq!(out.status, 200, "{}", out.text);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(him.get("/status").await.json()["unlocked"], json!(true));

    let out = call(him.at, "POST", "/api/auth/logout", &him.headers(), "{}").await;
    assert_eq!(out.status, 200, "{}", out.text);
    let cookies = out.cookies();
    let gone = cookies
        .iter()
        .filter(|c| c.starts_with("noevia_novie_pass=;"));
    assert_eq!(gone.count(), 2, "{cookies:?}");
    for _ in 0..50 {
        if door.test(json!({"test": "state"}))["passes"] == json!(0) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the door was not told");
}

/// The Diary lock on his account and on the other administrator's.
fn lock_the_diary(data: &Path) {
    let now = noevia_server::identity::now_ms();
    let lock = json!({"version": 3, "taint": {
        "tainted": true, "firstTaintedAtMs": now - 60_000, "lastReadAtMs": now - 60_000,
        "minClearAtMs": now + 86_400_000, "lastGrantId": "g", "lastTokenId": "t", "clearedAtMs": null
    }});
    for account in [A, C] {
        let dir = data.join("users").join(account);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hermes-diary-tainted.json"), lock.to_string()).unwrap();
    }
}

#[tokio::test]
async fn the_diary_lock_does_not_close_his_chat_and_opens_nothing_for_others() {
    let (data, _door, him) = tab().await;
    lock_the_diary(data.path());
    // The lock is really on: an address that may lead out is refused.
    let out = call(him.at, "GET", "/api/novie-tap/status", &him.headers(), "").await;
    assert_eq!(out.status, 403, "{}", out.text);
    assert_eq!(him.get("/status").await.json()["unlocked"], json!(true));
    assert_eq!(
        names(&him.say("Hello").await),
        ["accepted", "text", "reply", "end"]
    );
    let other = [("cookie", OTHER_ADMIN), ("origin", OURS)];
    let other = call(him.at, "GET", "/api/novie-tab/status", &other, "").await;
    assert_eq!(other.status, 403);
}

fn files_with(root: PathBuf, word: &str) -> Vec<PathBuf> {
    let (mut todo, mut found) = (vec![root], Vec::new());
    while let Some(p) = todo.pop() {
        if p.is_dir() {
            todo.extend(std::fs::read_dir(p).unwrap().map(|e| e.unwrap().path()));
        } else if std::fs::read(&p)
            .unwrap_or_default()
            .windows(word.len())
            .any(|w| w == word.as_bytes())
        {
            found.push(p);
        }
    }
    found
}

/// The running program. It ends with the test, however the test ends.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The real program, with its real log.
#[tokio::test]
async fn nothing_he_or_she_says_is_left_in_the_app() {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let door = Door::open();
    let port = test_ports::free_port();
    let logs = tempfile::tempdir().unwrap();
    let log = |name: &str| std::fs::File::create(logs.path().join(name)).unwrap();
    let mut env = environment(data.path(), Some(&door));
    env.insert("UI_PORT", port.to_string());
    env.insert("UI_HOST", "127.0.0.1".into());
    env.insert("RUST_BACKTRACE", "1".into());
    let app = Command::new(env!("CARGO_BIN_EXE_noevia-server"))
        .env_clear()
        .envs(&env)
        .stdin(Stdio::null())
        .stdout(log("out"))
        .stderr(log("err"))
        .spawn()
        .unwrap();
    let mut app = Program(app);
    let at = SocketAddr::from(([127, 0, 0, 1], port));
    for _ in 0..200 {
        if TcpStream::connect(at).await.is_ok() {
            break;
        }
        assert!(
            app.0.try_wait().unwrap().is_none(),
            "{}",
            std::fs::read_to_string(logs.path().join("err")).unwrap()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut him = Him::new(at);
    him.unlock(&door).await;
    let pass = him.cookie.rsplit('.').next().unwrap().to_owned();
    let mut told = Vec::new();
    let word = format!("My {MARKER} lemon #extra");
    for text in [
        word.as_str(),
        &format!("{MARKER} #cut"),
        &format!("{MARKER} #fail #away"),
        &format!("{MARKER} #search #badstep"),
    ] {
        let said = him
            .post("/send", json!({"message_id": uuid(), "text": text}))
            .await;
        told.push(("send", said));
    }
    let (card, _rest) = him
        .say_until(&format!("{MARKER} #command"), "approval")
        .await;
    told.push(("deny", him.post("/approval", question(&card, "deny")).await));
    // Refused, with the word in it: the answer must not quote it.
    for (route, body) in [
        (
            "/send",
            format!("{{\"message_id\":\"{UUID}\",\"text\":\"{MARKER}\",\"{MARKER}\":1}}"),
        ),
        ("/send", format!("{{\"text\":\"{MARKER}")),
        (
            "/send",
            format!("{{\"message_id\":\"{MARKER}\",\"text\":\"{MARKER}\"}}"),
        ),
        ("/stop", format!("{{\"run\":\"{MARKER}\"}}")),
        ("/seen", format!("{{\"mark\":\"{MARKER}\"}}")),
        ("/unlock", format!("{{\"step\":\"{MARKER}\"}}")),
    ] {
        let said = him.post_text(route, &body).await;
        assert!(said.status >= 400);
        assert!(!said.text.contains(MARKER), "{route}: {}", said.text);
        told.push((route, said));
    }
    let step = told
        .iter()
        .any(|(_, s)| s.text.contains("\"event\":\"step\"") && s.text.contains(MARKER));
    assert!(step, "his words were in a step, and are looked for below");
    let history = him.get("/history").await;
    assert!(history.text.contains(MARKER), "she does remember");
    told.push(("history", history));
    told.push(("status", him.get("/status").await));
    // A further device: its name, the number and the key it brings.
    let (asked, made) = key::ask(&him, &door, MARKER).await;
    let new_key = made["credential"]["id"].as_str().unwrap().to_owned();
    let number = asked["number"].as_str().unwrap().to_owned();
    let which = json!({"step": "wait", "ask": asked["ask"]});
    assert_eq!(
        him.post("/key", which).await.json(),
        json!({"state": "waiting"})
    );
    let bad = json!({"step": "begin", "ask": asked["ask"], "number": MARKER});
    let bad = him.post("/key", bad).await;
    assert!(
        bad.status == 400 && !bad.text.contains(MARKER),
        "{}",
        bad.text
    );
    let added = key::confirm(&him, &door, &asked).await;
    assert_eq!(added.status, 200, "{}", added.text);
    told.push(("key", added));
    told.push(("lock", him.post("/unlock", json!({"step": "lock"})).await));
    for (what, said) in &told {
        let store = said.headers.iter().find(|(k, _)| k == "cache-control");
        assert!(
            store.is_some_and(|(_, v)| v.starts_with("no-store")),
            "{what} {store:?}"
        );
        assert!(
            !said.text.contains(&pass) && !said.text.contains(DOORS_MARKER),
            "{what}"
        );
    }
    // The other places a word could turn up for him.
    for path in [
        "/api/workspace",
        "/api/freechats",
        "/api/export/conversations",
        "/api/features",
    ] {
        let said = call(at, "GET", path, &him.headers(), "").await;
        assert!(!said.text.contains(MARKER), "{path}");
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(app);

    let err = std::fs::read_to_string(logs.path().join("err")).unwrap();
    let out = std::fs::read_to_string(logs.path().join("out")).unwrap();
    for secret in [
        MARKER,
        DOORS_MARKER,
        pass.as_str(),
        new_key.as_str(),
        "Bertha",
        "made-up-folder",
        "rm -rf",
    ] {
        assert!(
            !err.contains(secret) && !out.contains(secret),
            "{secret} is in the log"
        );
        assert_eq!(
            files_with(data.path().to_path_buf(), secret),
            Vec::<PathBuf>::new(),
            "{secret}"
        );
    }
    assert!(!err.contains(&number) && !out.contains(&number));
    // The log does say what happened: the kind, one word, and how long.
    let ours: Vec<&str> = err.lines().filter(|l| l.contains("novie-tab")).collect();
    assert!(ours.len() >= 10, "{err}");
    for line in &ours {
        let words: Vec<&str> = line.split(' ').collect();
        assert_eq!(words.len(), 4, "{line}");
        assert!(
            words[0] == "[novie-tab]" && words[3].starts_with("ms="),
            "{line}"
        );
    }
    for want in [
        "send ok",
        "send lost",
        "send away",
        "history ok",
        "unlock ok",
        "approval ok",
        "stop not_found",
        "key ok",
        "key bad_request",
    ] {
        assert!(ours.iter().any(|l| l.contains(want)), "{want}: {ours:?}");
    }
}

// ── Speaking into the box ────────────────────────────────────────────────────────────────────

const LONGEST: usize = 3_840_000;

/// Sound with something in it: `bytes` of a made-up tone.
fn tone(bytes: usize) -> Vec<u8> {
    (0..bytes).map(|i| (i % 251) as u8).collect()
}

async fn send_sound(at: SocketAddr, headers: &[(&str, &str)], kind: &str, sound: Vec<u8>) -> Said {
    let stream = TcpStream::connect(at).await.unwrap();
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    let mut b = Request::builder()
        .method("POST")
        .uri("/api/novie-tab/hear")
        .header("host", "front.test")
        .header("content-type", kind);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = b.body(Full::new(Bytes::from(sound))).unwrap();
    let all = async {
        let res = send.send_request(req).await.unwrap();
        let (status, headers) = (res.status().as_u16(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Said {
            status,
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_owned()))
                .collect(),
            text: String::from_utf8_lossy(&bytes).into_owned(),
        }
    };
    tokio::time::timeout(Duration::from_secs(20), all)
        .await
        .expect("no answer to the sound")
}

const PLAIN: &str = "application/octet-stream";

impl Him {
    async fn speak(&self, sound: Vec<u8>) -> Said {
        send_sound(self.at, &self.headers(), PLAIN, sound).await
    }
}

async fn ear() -> (tempfile::TempDir, Door, Him) {
    let data = tempfile::tempdir().unwrap();
    accounts(data.path());
    let door = Door::open();
    let mut env = environment(data.path(), None);
    env.extend(door.hearing());
    let mut him = Him::new(front_of(env).await);
    him.unlock(&door).await;
    (data, door, him)
}

#[tokio::test]
async fn what_he_says_comes_back_as_words_and_goes_nowhere_else() {
    let (_data, door, him) = ear().await;
    let before = door.heard().len();
    let said = him.speak(tone(32_000)).await;
    assert_eq!(said.status, 200, "{}", said.text);
    assert_eq!(said.json(), json!({"text": "Novi, water the lemon tree."}));
    assert!(said
        .headers
        .iter()
        .any(|(k, v)| k == "cache-control" && v == "no-store"));
    assert_eq!(door.sounds(), [32_000]);
    // Her door was asked only whether the chat is open. Nothing was said to her.
    let asked: Vec<Value> = door.heard().split_off(before);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0]["do"], "status");
    // Silence has no words, and that is a good answer.
    assert_eq!(him.speak(vec![0; 32_000]).await.json(), json!({"text": ""}));
    // Two minutes are fine, one sample more is not, and neither is half a sample or nothing at all.
    assert_eq!(him.speak(tone(LONGEST)).await.status, 200);
    let heard = door.sounds().len();
    for (sound, want) in [
        (tone(LONGEST + 2), (413, "too_long")),
        (tone(8 * 1024 * 1024 + 1), (413, "too_long")),
        (tone(32_001), (400, "bad_request")),
        (Vec::new(), (400, "bad_request")),
    ] {
        let said = him.speak(sound).await;
        assert_eq!(code(&said), (want.0, want.1.into()));
    }
    for kind in [
        "audio/webm",
        "application/json",
        "application/octet-stream; x",
    ] {
        let said = send_sound(him.at, &him.headers(), kind, tone(320)).await;
        assert_eq!(code(&said), (400, "bad_request".into()), "{kind}");
    }
    assert_eq!(door.sounds().len(), heard, "none of it went on");
}

#[tokio::test]
async fn a_listening_service_that_says_no_breaks_off_or_says_nothing() {
    let (_data, door, him) = ear().await;
    for (mode, want) in [
        ("busy", (429, "busy")),
        ("no_room", (503, "no_room")),
        ("broken", (503, "broken")),
        ("odd", (503, "lost")),
        ("update", (503, "lost")),
        ("new_code", (503, "lost")),
        ("cut", (503, "lost")),
        ("quiet", (503, "lost")),
        // It says no before it has taken two minutes of sound.
        ("early", (429, "busy")),
    ] {
        door.ear(mode);
        let said = him.speak(tone(LONGEST)).await;
        assert_eq!(code(&said), (want.0, want.1.into()), "{mode}");
        assert_eq!(said.json().as_object().unwrap().len(), 2, "{}", said.text);
    }
    // And afterwards it listens again.
    door.ear("ok");
    assert_eq!(him.speak(tone(320)).await.status, 200);
}

#[tokio::test]
async fn one_voice_at_a_time_and_a_page_that_goes_away_frees_the_place() {
    let (_data, door, him) = ear().await;
    door.ear("slow");
    let (first, second) = tokio::join!(him.speak(tone(320)), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        him.speak(tone(320)).await
    });
    assert_eq!(first.status, 200, "{}", first.text);
    assert_eq!(code(&second), (429, "busy".into()));
    // Cancel: the page drops the request, and the next one need not wait for it.
    door.ear("quiet");
    let gone = tokio::time::timeout(Duration::from_millis(700), him.speak(tone(320))).await;
    assert!(gone.is_err());
    door.ear("ok");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(him.speak(tone(320)).await.status, 200);
}

#[tokio::test]
async fn only_in_his_open_chat_and_nobody_gets_words_after_a_sign_out() {
    let (data, door, him) = ear().await;
    // Not unlocked in this browser; then an unlock her door has forgotten.
    let locked = Him::new(him.at);
    assert_eq!(code(&locked.speak(tone(320)).await), (423, "locked".into()));
    let other = {
        let mut other = Him::new(him.at);
        other.unlock(&door).await;
        other.post("/unlock", json!({"step": "lock"})).await;
        other
    };
    assert_eq!(code(&other.speak(tone(320)).await), (423, "locked".into()));
    assert!(door.sounds().is_empty(), "no sound went on");
    // Everybody else finds nothing there, whatever they send along.
    let nothing = |h: Vec<(&'static str, String)>| {
        let at = him.at;
        async move {
            let h: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
            send_sound(at, &h, PLAIN, tone(320)).await
        }
    };
    let ours = |cookie: &str| {
        vec![
            ("cookie", cookie.to_owned()),
            ("origin", OURS.to_owned()),
            ("x-csrf-token", "csrf".to_owned()),
        ]
    };
    for who in [
        ours(OTHER_ADMIN),
        ours(MEMBER),
        vec![("authorization", SHARED.to_owned())],
        vec![("authorization", "Bearer nva_qa-device".to_owned())],
        // His cookie without the token, and from another site.
        vec![("cookie", him.cookie.clone()), ("origin", OURS.to_owned())],
        {
            let mut h = ours(&him.cookie);
            h.push(("sec-fetch-site", "cross-site".into()));
            h
        },
    ] {
        let said = nothing(who).await;
        assert_ne!(said.status, 200, "{}", said.text);
        assert!(!said.text.contains("lemon"), "{}", said.text);
    }
    assert!(door.sounds().is_empty(), "no sound went on");
    // Signed out while it was being written down.
    door.ear("slow");
    let (said, ()) = tokio::join!(him.speak(tone(320)), async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        let db = Connection::open(data.path().join("cowork.db")).unwrap();
        db.execute("DELETE FROM sessions WHERE user_id=?1", [A])
            .unwrap();
    });
    assert_eq!(door.sounds().len(), 1);
    assert_ne!(said.status, 200);
    assert!(!said.text.contains("lemon"), "{}", said.text);
}

/// A phone that loses its network in the middle of its sound. The connection stays open, as it does then.
#[tokio::test]
async fn sound_that_stops_coming_does_not_keep_the_place() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (_data, door, him) = ear().await;
    let mut phone = TcpStream::connect(him.at).await.unwrap();
    let mut head = format!(
        "POST /api/novie-tab/hear HTTP/1.1\r\nhost: front.test\r\ncontent-type: {PLAIN}\r\ncontent-length: 32000\r\n"
    );
    for (k, v) in him.headers() {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    phone.write_all(head.as_bytes()).await.unwrap();
    phone.write_all(&tone(16_000)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(code(&him.speak(tone(320)).await), (429, "busy".into()));
    let mut said = vec![0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(10), phone.read(&mut said))
        .await
        .expect("it still waits for the rest")
        .unwrap();
    let said = String::from_utf8_lossy(&said[..n]).into_owned();
    assert!(said.starts_with("HTTP/1.1 400"), "{said}");
    // The place is free with the old connection still open, and the half of a sentence went nowhere.
    assert_eq!(him.speak(tone(320)).await.status, 200);
    assert_eq!(door.sounds(), [320]);
    drop(phone);
}

/// His voice goes to one private address of his own, so the lock leaves it open; for everybody else it stays shut.
#[tokio::test]
async fn under_the_diary_lock_he_can_speak_and_others_cannot() {
    let (data, door, him) = ear().await;
    lock_the_diary(data.path());
    let out = call(him.at, "GET", "/api/novie-tap/status", &him.headers(), "").await;
    assert_eq!(out.status, 403, "the lock is on: {}", out.text);
    let said = him.speak(tone(320)).await;
    assert_eq!(said.json(), json!({"text": "Novi, water the lemon tree."}));
    assert_eq!(door.sounds(), [320]);
    for cookie in [OTHER_ADMIN, MEMBER] {
        let who = [
            ("cookie", cookie),
            ("origin", OURS),
            ("x-csrf-token", "csrf"),
        ];
        let said = send_sound(him.at, &who, PLAIN, tone(320)).await;
        assert_ne!(said.status, 200, "{cookie}: {}", said.text);
        assert!(!said.text.contains("lemon"), "{}", said.text);
    }
    let said = send_sound(him.at, &[("cookie", OTHER_ADMIN)], PLAIN, tone(320)).await;
    assert_eq!(said.status, 403, "{}", said.text);
    assert_eq!(door.sounds(), [320], "no sound of theirs went on");
}

#[tokio::test]
async fn without_its_switch_there_is_no_address() {
    let (_data, door, him) = tab().await;
    assert_eq!(him.speak(tone(320)).await.status, 404);
    assert!(door.sounds().is_empty());
}

/// `microphone=()` everywhere, except on the app's page when it is his.
#[tokio::test]
async fn the_microphone_is_open_on_his_page_only() {
    let policy = |said: &Said| {
        said.headers
            .iter()
            .find(|(k, _)| k == "permissions-policy")
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    for on in [true, false] {
        let data = tempfile::tempdir().unwrap();
        accounts(data.path());
        let dist = data.path().join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><title>made up</title>",
        )
        .unwrap();
        std::fs::write(dist.join("a.js"), "1").unwrap();
        let door = Door::open();
        let mut env = environment(data.path(), None);
        env.extend(if on { door.hearing() } else { door.settings() });
        let at = front_of(env).await;
        // A typed address, a link from elsewhere: what counts is whose page it is.
        for site in ["none", "same-origin", "cross-site"] {
            let h = [("cookie", ADMIN), ("sec-fetch-site", site)];
            for path in ["/", "/chat"] {
                let said = call(at, "GET", path, &h, "").await;
                assert_eq!(said.status, 200, "{path}");
                let open = policy(&said).contains("microphone=(self)");
                assert_eq!(open, on, "{path} {site}: {}", policy(&said));
                assert!(policy(&said).contains("camera=()"));
            }
            for path in [
                "/a.js",
                "/api/features",
                "/api/novie-tab/status",
                "/nothing/here",
            ] {
                let said = call(at, "GET", path, &h, "").await;
                assert!(policy(&said).contains("microphone=()"), "{path}");
            }
        }
        for cookie in ["", MEMBER, OTHER_ADMIN] {
            let said = call(at, "GET", "/", &[("cookie", cookie)], "").await;
            assert!(policy(&said).contains("microphone=()"), "{cookie}");
        }
    }
}

/// The marker stands in the sound and in a word that is never one of the made-up service's: neither is anywhere in the app's files afterwards.
#[tokio::test]
async fn nothing_of_his_voice_is_left_in_the_app() {
    let (data, _door, him) = ear().await;
    let mut sound = MARKER.repeat(400).into_bytes();
    sound.truncate(sound.len() / 2 * 2);
    assert_eq!(him.speak(sound).await.status, 200);
    tokio::time::sleep(Duration::from_millis(300)).await;
    for word in [MARKER, "lemon tree"] {
        let found = files_with(data.path().to_owned(), word);
        assert!(found.is_empty(), "{word}: {found:?}");
    }
}

/// Live things (Section 15): tick list, open list, one step back, concurrent edits, planted faults, older door, and no storage.
#[tokio::test]
async fn live_things_follow_section_15_and_refuse_planted_faults() {
    let (data, door, him) = tab().await;

    // Before any thing exists, status omits `things` and `GET /things` is empty.
    let before = him.get("/status").await.json();
    assert!(!before.as_object().unwrap().contains_key("things"));
    assert_eq!(him.get("/things").await.json(), json!({"things": []}));

    // She creates a checklist in her answer; reply, history, status and GET /things all see it.
    let said = him.say("#list Garden shed").await;
    let reply = said.iter().find(|e| e["event"] == "reply").unwrap();
    assert_eq!(reply["things"][0]["title"], "Garden shed");
    let tid = reply["things"][0]["thing"].as_str().unwrap().to_owned();
    assert!(tid.starts_with("h_"), "{tid}");

    let kept = him.get("/history").await.json();
    assert_eq!(kept["messages"][1]["things"], reply["things"]);
    let st = him.get("/status").await.json();
    assert_eq!(st["things"], json!([{"thing": tid, "rev": 1}]));

    // A second thing she opened elsewhere (under no message) still appears in GET /things and status.
    door.set(json!({
        "openThing": {
            "id": "h_elsewhere01",
            "title": "Weekend errands",
            "values": {"items": [{"text": "Pick up seed packets", "done": false}]}
        }
    }));
    let all = him.get("/things").await;
    assert_eq!(all.status, 200);
    assert_eq!(all.json()["things"].as_array().unwrap().len(), 2);

    // Fetch one thing: security + no-store headers, exact Section 15 fields.
    let fetched = him.get(&format!("/thing?thing={tid}")).await;
    assert_eq!(fetched.status, 200);
    let cache = fetched
        .headers
        .iter()
        .find(|(k, _)| k == "cache-control")
        .unwrap()
        .1
        .clone();
    assert!(cache.starts_with("no-store"), "{cache}");
    let snap = fetched.json();
    assert_eq!((&snap["rev"], &snap["by"], &snap["back"]), (&json!(1), &json!("her"), &json!(false)));

    // Step back at rev 1 has nothing before it -> bad_thing (422).
    assert_eq!(
        code(&him.post("/thing", json!({"thing": tid, "base": 1, "back": true})).await),
        (422, "bad_thing".into())
    );

    // Tick item 1 and add an item at the end -> rev 2, by him, back true, exact `last`.
    let mut items = snap["values"]["items"].as_array().unwrap().clone();
    items[1]["done"] = json!(true);
    items.push(json!({"text": "Wood glue", "done": false}));
    let saved = him
        .post(
            "/thing",
            json!({"thing": tid, "base": 1, "set": {"items": items}}),
        )
        .await;
    assert_eq!(saved.status, 200, "{}", saved.text);
    let v2 = saved.json();
    assert_eq!(v2["rev"], 2);
    assert_eq!(v2["by"], "him");
    assert_eq!(v2["back"], true);
    assert_eq!(v2["last"]["ticked"], json!(["Screws, 5 x 60 mm"]));
    assert_eq!(v2["last"]["added"], json!(["Wood glue"]));

    // A no-op set returns the same rev.
    let noop = him
        .post(
            "/thing",
            json!({"thing": tid, "base": 2, "set": {"items": v2["values"]["items"]}}),
        )
        .await;
    assert_eq!(noop.status, 200);
    assert_eq!(noop.json()["rev"], 2);

    // Rewriting or removing an existing item is refused with 422 bad_thing.
    let mut rewritten = v2["values"]["items"].as_array().unwrap().clone();
    rewritten[0]["text"] = json!("Rewritten");
    assert_eq!(
        code(
            &him.post(
                "/thing",
                json!({"thing": tid, "base": 2, "set": {"items": rewritten}})
            )
            .await
        ),
        (422, "bad_thing".into())
    );
    let shorter = v2["values"]["items"].as_array().unwrap()[..2].to_vec();
    assert_eq!(
        code(
            &him.post(
                "/thing",
                json!({"thing": tid, "base": 2, "set": {"items": shorter}})
            )
            .await
        ),
        (422, "bad_thing".into())
    );

    // One step back saves rev 1 as rev 3; a second step back restores rev 2 as rev 4.
    let back1 = him
        .post("/thing", json!({"thing": tid, "base": 2, "back": true}))
        .await;
    assert_eq!(back1.status, 200, "{}", back1.text);
    let v3 = back1.json();
    assert_eq!(v3["rev"], 3);
    assert_eq!(v3["values"], snap["values"]);
    let back2 = him
        .post("/thing", json!({"thing": tid, "base": 3, "back": true}))
        .await;
    assert_eq!(back2.status, 200, "{}", back2.text);
    let v4 = back2.json();
    assert_eq!(v4["rev"], 4);
    assert_eq!(v4["values"], v2["values"]);

    // Concurrent edit: Novie updates to rev 5 while he sends base 4 -> 409 changed with full newest thing.
    let mut hers = v4["values"]["items"].as_array().unwrap().clone();
    hers.push(json!({"text": "Roof felt, 5 m", "done": false}));
    door.set(json!({"herThingEdit": {"thing": tid, "values": {"items": hers}}}));
    let mut his_late = v4["values"]["items"].as_array().unwrap().clone();
    his_late[2]["done"] = json!(true);
    let conflict = him
        .post(
            "/thing",
            json!({"thing": tid, "base": 4, "set": {"items": his_late}}),
        )
        .await;
    assert_eq!(conflict.status, 409, "{}", conflict.text);
    let cj = conflict.json();
    assert_eq!((&cj["changed"], &cj["rev"], &cj["by"]), (&json!(true), &json!(5), &json!("her")));
    assert_eq!(cj["look"]["title"], "Garden shed");
    assert_eq!(cj["last"]["added"], json!(["Roof felt, 5 m"]));

    // Planted faults from door: unknown kind, extra field, > 64 KB -> 422 bad_thing.
    for (bad_id, bad_look, bad_values) in [
        (
            "h_badkind01",
            json!({"title": "Bad", "parts": [{"kind": "slider", "name": "s"}]}),
            json!({"s": []}),
        ),
        (
            "h_badbutton",
            json!({"title": "Bad", "parts": [{"kind": "button", "label": "Go", "say": "Hi"}]}),
            json!({}),
        ),
        (
            "h_badfield1",
            json!({"title": "Bad", "parts": [{"kind": "list", "name": "items", "css": "x"}]}),
            json!({"items": []}),
        ),
        (
            "h_toobig001",
            json!({"title": "Big", "parts": [{"kind": "list", "name": "a"}, {"kind": "list", "name": "b"}]}),
            json!({
                "a": (0..200).map(|i| json!({"text": format!("{i:03}{}", "x".repeat(197)), "done": false})).collect::<Vec<_>>(),
                "b": (0..200).map(|i| json!({"text": format!("{i:03}{}", "y".repeat(197)), "done": false})).collect::<Vec<_>>()
            }),
        ),
    ] {
        door.set(json!({
            "rawThing": {
                "thing": bad_id,
                "rev": 1,
                "look": bad_look,
                "values": bad_values,
                "by": "her",
                "at": "2026-12-28T14:00:00Z",
                "back": false,
                "last": {"added": [], "removed": [], "ticked": [], "unticked": []}
            }
        }));
        assert_eq!(
            code(&him.get(&format!("/thing?thing={bad_id}")).await),
            (422, "bad_thing".into()),
            "{bad_id}"
        );
    }
    door.set(json!({"clearRawThings": true}));

    // Oversized POST body -> 413 too_large; bad query / bad post -> 400 bad_request; locked -> 423 locked.
    let huge = format!(
        "{{\"thing\":\"{tid}\",\"base\":5,\"set\":{{\"items\":[{{\"text\":\"{}\",\"done\":false}}]}}}}",
        "a".repeat(70_000)
    );
    assert_eq!(
        code(&him.post_text("/thing", &huge).await),
        (413, "too_large".into())
    );
    let heard = door.heard().len();
    for bad_q in ["/thing", "/thing?thing=../x", "/thing?thing=h_1&x=1", "/things?x=1"] {
        assert_eq!(code(&him.get(bad_q).await), (400, "bad_request".into()), "{bad_q}");
    }
    let locked = Him::new(him.at);
    assert_eq!(code(&locked.get("/things").await), (423, "locked".into()));
    assert_eq!(
        code(&locked.get(&format!("/thing?thing={tid}")).await),
        (423, "locked".into())
    );
    assert_eq!(
        code(&locked.post("/thing", json!({"thing": tid, "base": 5, "back": true})).await),
        (423, "locked".into())
    );
    assert_eq!(door.heard().len(), heard, "bad/locked requests must not reach door");

    // HTML/URL/script strings in title/label/item stay plain text and nothing of them is stored on disk.
    let hostile_said = him.say("#list-hostile").await;
    let h_reply = hostile_said.iter().find(|e| e["event"] == "reply").unwrap();
    let h_id = h_reply["things"][0]["thing"].as_str().unwrap().to_owned();
    let h_got = him.get(&format!("/thing?thing={h_id}")).await;
    assert_eq!(h_got.status, 200);
    assert!(h_got.json()["look"]["title"].as_str().unwrap().contains("<script>"));
    assert!(files_with(data.path().to_owned(), "Garden shed").is_empty());
    assert!(files_with(data.path().to_owned(), "Roof felt").is_empty());

    // Mismatched answers from the door (wrong thing id, rev < base on set, rev == base on back or changed) are rejected.
    door.set(json!({"falsely": "thing-id"}));
    assert_eq!(code(&him.get(&format!("/thing?thing={tid}")).await), (503, "door_failed".into()));
    door.set(json!({"falsely": "thing-old-rev"}));
    assert_eq!(
        code(&him.post("/thing", json!({"thing": tid, "base": 5, "set": {"items": cj["values"]["items"]}})).await),
        (503, "door_failed".into())
    );
    door.set(json!({"falsely": "thing-same-changed"}));
    assert_eq!(
        code(&him.post("/thing", json!({"thing": tid, "base": 5, "set": {"items": cj["values"]["items"]}})).await),
        (503, "door_failed".into())
    );
    door.set(json!({"falsely": "thing-back-same"}));
    assert_eq!(
        code(&him.post("/thing", json!({"thing": tid, "base": 5, "back": true})).await),
        (503, "door_failed".into())
    );
    door.set(json!({"falsely": null}));

    // Closing a thing -> 409 not_found and gone from status/things.
    door.set(json!({"closeThing": tid}));
    assert_eq!(
        code(&him.get(&format!("/thing?thing={tid}")).await),
        (409, "not_found".into())
    );

    // Older door (no things): status omits `things`, routes return 400 bad_request, normal chat works.
    door.set(json!({"older": true}));
    assert!(!him.get("/status").await.json().as_object().unwrap().contains_key("things"));
    assert_eq!(code(&him.get("/things").await), (400, "bad_request".into()));
    assert_eq!(names(&him.say("hi").await).last(), Some(&"end"));
}
