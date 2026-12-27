//! GET /api/export/conversations through the front (#1315, permanent since #1071): Node's gate
//! first, the signed-in user's own files only, the audit row before the download, Node's headers,
//! Node's 413 and a 500 when the audit cannot be written. The ZIP's bytes are
//! `server_export::route::export`'s, which crates/server-export/tests/route.rs holds to Node's own
//! answers. Synthetic data only.
#![cfg(all(feature = "rust-export", feature = "rust-free-chats"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use noevia_server::config::Config;
use noevia_server::export_routes::{Exports, PLACES};
use noevia_server::serve::{serve, Limits};
use server_export::disk::{Room, Space};
use server_store::rusqlite::Connection;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

const SCHEMA: &str = include_str!("../../../../crates/server-store/tests/fixtures/node-schema.sql");
const CODE: &str = "synthetic-export-code";
const ORIGIN: &str = "http://127.0.0.1:18021";
const OTHER: &str = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";

struct Front {
    _data: tempfile::TempDir,
    data: PathBuf,
    addr: SocketAddr,
    jar: String,
    user: String,
}

impl Front {
    fn db(&self) -> Connection {
        Connection::open(server_store::db_path(&self.data)).unwrap()
    }
    fn audits(&self) -> Vec<(String, String, String, String)> {
        let c = self.db();
        let mut st = c
            .prepare("SELECT actor_user_id,target_user_id,action,detail FROM audit_events WHERE action='export.conversations' ORDER BY id")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
    fn write(&self, user: &str, name: &str, text: &str) {
        let dir = self.data.join("users").join(user);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }
}

/// One GET: the status, the response head (lower-case) and the body bytes.
async fn get(addr: SocketAddr, path: &str, cookie: Option<&str>) -> (u16, String, Vec<u8>) {
    call(addr, "GET", path, cookie).await
}

async fn call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\n");
    if let Some(c) = cookie {
        req.push_str(&format!("cookie: {c}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(out[..split].to_vec()).unwrap();
    let status = head[9..12].parse().unwrap();
    (status, head.to_ascii_lowercase(), out[split + 4..].to_vec())
}

async fn front() -> Front {
    front_with(Limits::default(), server_export::disk::space()).await
}

async fn front_with(limits: Limits, space: Space) -> Front {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let c = Connection::open(server_store::db_path(&data)).unwrap();
    c.execute_batch(SCHEMA).unwrap();
    c.execute(
        "INSERT INTO settings VALUES('setup_code_hash', ?1)",
        [server_auth::js::digest(CODE)],
    )
    .unwrap();
    // Node answers nothing here (nothing listens on the upstream).
    let mut env: HashMap<&str, String> = HashMap::new();
    env.insert("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".into());
    env.insert("UI_PORT", "1".into());
    env.insert("UI_DATA_DIR", data.display().to_string());
    env.insert("NOEVIA_WEB_DIST", data.join("dist").display().to_string());
    env.insert("PUBLIC_ORIGIN", ORIGIN.into());
    // #1071: the retired switch, left over with an "off" value, changes nothing: the export is
    // still the front's (every test below is answered natively; Node is not running).
    env.insert("NOEVIA_RUST_PROJECTS", "0".into());
    let mut app = noevia_server::App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    Arc::get_mut(&mut app).unwrap().export = Exports::new(space);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(serve(listener, app, limits, std::future::pending()));
    let setup = format!(
        r#"{{"setupCode":"{CODE}","username":"owner","password":"synthetic export password","diaryEnabled":false}}"#
    );
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST /api/setup/complete HTTP/1.1\r\nhost: front.test\r\nconnection: close\r\norigin: {ORIGIN}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{setup}",
        setup.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.starts_with("HTTP/1.1 201"), "{text}");
    let jar = text
        .lines()
        .filter_map(|l| {
            l.strip_prefix("set-cookie: ")
                .map(|v| v.split(';').next().unwrap().to_string())
        })
        .collect::<Vec<_>>()
        .join("; ");
    let user: String = c
        .query_row("SELECT id FROM users", [], |r| r.get(0))
        .unwrap();
    let f = Front {
        _data: dir,
        data,
        addr,
        jar,
        user,
    };
    // Another tenant's files sit beside the owner's, under the same chat ids.
    f.write(
        OTHER,
        "free-chats.json",
        r#"[{"id":"c1","title":"OTHER TENANT TITLE"}]"#,
    );
    f.write(
        OTHER,
        "history-c1.json",
        r#"{"history":[{"role":"user","content":"OTHER TENANT CONTENT"}]}"#,
    );
    f
}

/// The clock reading the export was built at, from its README.md ("Exported <ISO>.").
fn exported_at(zip: &[u8]) -> i64 {
    let text = String::from_utf8_lossy(zip);
    let at = text.split("Exported ").nth(1).unwrap();
    let iso = &at[..24];
    chrono_ms(iso)
}

fn chrono_ms(iso: &str) -> i64 {
    // YYYY-MM-DDTHH:MM:SS.mmmZ, UTC.
    let n = |a: usize, b: usize| iso[a..b].parse::<i64>().unwrap();
    let (y, mo, d) = (n(0, 4), n(5, 7), n(8, 10));
    let (h, mi, s, ms) = (n(11, 13), n(14, 16), n(17, 19), n(20, 23));
    // Days from civil (Howard Hinnant's algorithm).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    ((days * 24 + h) * 60 + mi) * 60_000 + s * 1000 + ms
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_in_export_is_the_users_own_audited_and_nodes_bytes() {
    let f = front().await;
    f.write(
        &f.user,
        "free-chats.json",
        r#"[{"id":"c1","title":"Mine","updatedAt":1800000000000}]"#,
    );
    f.write(
        &f.user,
        "history-c1.json",
        r#"{"history":[{"role":"user","content":"MY CONTENT"},{"role":"assistant","content":"ok","reasoning":"SECRET_REASONING"}]}"#,
    );
    let (status, head, body) = get(f.addr, "/api/export/conversations", Some(&f.jar)).await;
    assert_eq!(status, 200, "{head}");
    let when = exported_at(&body);
    let want = server_export::route::export(&f.data, &f.user, when);
    let server_export::route::Outcome::Zip { mut zip, day, .. } = want else {
        panic!("{want:?}");
    };
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut zip, &mut bytes).unwrap();
    assert_eq!(body, bytes);
    for line in [
        "content-type: application/zip".to_string(),
        format!("content-length: {}", bytes.len()),
        format!("content-disposition: attachment; filename=\"noevia-conversations-{day}.zip\""),
        "cache-control: no-store".to_string(),
        "x-noevia-api: 1".to_string(),
        "x-content-type-options: nosniff".to_string(),
        "strict-transport-security: max-age=15552000".to_string(),
    ] {
        assert!(head.lines().any(|l| l == line), "{line} missing in {head}");
    }
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("MY CONTENT"));
    assert!(!text.contains("OTHER TENANT"));
    assert!(!text.contains("SECRET_REASONING"));
    assert_eq!(
        f.audits(),
        vec![(
            f.user.clone(),
            f.user.clone(),
            "export.conversations".into(),
            format!("{{\"bytes\":{}}}", bytes.len())
        )]
    );
    // Nothing names the other tenant either.
    assert!(!text.contains(OTHER));
}

#[tokio::test(flavor = "multi_thread")]
async fn signed_out_is_refused_before_anything_is_read_or_audited() {
    let f = front().await;
    for cookie in [None, Some("cowork_session=not-a-session")] {
        let (status, head, body) = get(f.addr, "/api/export/conversations", cookie).await;
        assert_eq!(status, 401, "{head}");
        assert!(!String::from_utf8_lossy(&body).contains("OTHER TENANT"));
    }
    assert!(f.audits().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_chats_is_a_413_neither_audited_nor_sent() {
    let f = front().await;
    let many = format!("[{}]", vec![r#"{"id":"c"}"#; 19_999].join(","));
    f.write(&f.user, "free-chats.json", &many);
    let (status, head, body) = get(f.addr, "/api/export/conversations", Some(&f.jar)).await;
    assert_eq!(status, 413, "{head}");
    assert_eq!(
        String::from_utf8(body).unwrap(),
        r#"{"error":"You have too many conversations to export in one file (the limit is 20,000 chats). Delete conversations you no longer need and try again."}"#
    );
    assert!(head.lines().any(|l| l == "content-type: application/json"));
    assert!(head.lines().any(|l| l == "cache-control: no-store"));
    assert!(f.audits().is_empty());
}

/// noevia#4507: an export too large for memory is sent whole from its file, which leaves nothing behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_export_is_sent_whole_and_leaves_no_file() {
    let f = front().await;
    f.write(
        &f.user,
        "free-chats.json",
        r#"[{"id":"c1","title":"Long"},{"id":"c2","title":"Small"}]"#,
    );
    let line = |i: usize| {
        format!(
            "{{\"role\":\"user\",\"content\":\"m{i} {}\"}}\n",
            "x".repeat(1024 * 1024)
        )
    };
    let archive: String = (0..14).map(line).collect();
    f.write(&f.user, "history-c1.archive.jsonl", &archive);
    f.write(
        &f.user,
        "history-c1.json",
        r#"{"history":[{"role":"user","content":"m14 end"}]}"#,
    );
    f.write(
        &f.user,
        "history-c2.json",
        r#"{"history":[{"role":"user","content":"small one"}]}"#,
    );
    let (status, head, body) = get(f.addr, "/api/export/conversations", Some(&f.jar)).await;
    assert_eq!(status, 200, "{head}");
    assert!(head
        .lines()
        .any(|l| l == format!("content-length: {}", body.len())));
    let want = server_export::route::export(&f.data, &f.user, exported_at(&body));
    let server_export::route::Outcome::Zip { mut zip, .. } = want else {
        panic!("{want:?}");
    };
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut zip, &mut bytes).unwrap();
    assert!(body == bytes, "{} of {} bytes", body.len(), bytes.len());
    let text = String::from_utf8_lossy(&body);
    for said in ["m0 ", "m13 ", "m14 end", "small one"] {
        assert_eq!(text.matches(said).count(), 2, "{said}");
    }
    let left: Vec<String> = std::fs::read_dir(&f.data)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains("tmp"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_audit_that_cannot_be_written_is_a_500_and_nothing_is_sent() {
    let f = front().await;
    f.write(
        &f.user,
        "free-chats.json",
        r#"[{"id":"c1","title":"Mine"}]"#,
    );
    f.db()
        .execute_batch("CREATE TRIGGER export_audit_abort BEFORE INSERT ON audit_events WHEN NEW.action='export.conversations' BEGIN SELECT RAISE(ABORT,'synthetic audit refusal'); END;")
        .unwrap();
    let (status, head, body) = get(f.addr, "/api/export/conversations", Some(&f.jar)).await;
    assert_eq!(status, 500, "{head}");
    assert_eq!(body, br#"{"error":"Internal error"}"#);
    assert!(f.audits().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_store_file_is_a_500_not_a_smaller_export() {
    let f = front().await;
    f.write(&f.user, "projects.json", r#"{"projects":{"0":{"id":"p"}}}"#);
    let (status, _, body) = get(f.addr, "/api/export/conversations", Some(&f.jar)).await;
    assert_eq!(status, 500);
    assert_eq!(body, br#"{"error":"Internal error"}"#);
    assert!(f.audits().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn other_methods_and_paths_stay_nodes() {
    let f = front().await;
    // Node is down in this harness: a forwarded request is the proxy's 502, never an export.
    for (m, p) in [
        ("POST", "/api/export/conversations"),
        ("GET", "/api/export/conversations/"),
    ] {
        let (status, head, _) = call(f.addr, m, p, Some(&f.jar)).await;
        assert_ne!(status, 200, "{m} {p}: {head}");
        assert!(!head.contains("application/zip"), "{m} {p}: {head}");
    }
    assert!(f.audits().is_empty());
}

// noevia#4507: an export's file is on the drive everybody's chats are on until it is sent.

#[cfg(target_os = "linux")]
impl Front {
    /// A user whose export is a file of about 10 MiB, and their cookie.
    fn user_with_a_large_export(&self, n: usize) -> String {
        let id = format!("cccccccc-3333-4333-8333-{n:012}");
        let now = noevia_server::identity::now_ms();
        let db = self.db();
        db.execute("INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?1,?1,'Synthetic','member','x',?1,1,1)", [&id]).unwrap();
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,?3,?4,?4,?5,'ua','127.0.0.1')",
            (
                server_auth::js::digest(&format!("session-{n}")),
                &id,
                server_auth::js::digest("csrf"),
                now,
                now + 86_400_000,
            ),
        )
        .unwrap();
        self.large(&id);
        format!("cowork_session=session-{n}; cowork_csrf=csrf")
    }

    fn large(&self, user: &str) {
        let line = format!(
            "{{\"role\":\"user\",\"content\":\"{}\"}}\n",
            "x".repeat(1024 * 1024)
        );
        self.write(user, "free-chats.json", r#"[{"id":"c1","title":"Long"}]"#);
        self.write(user, "history-c1.archive.jsonl", &line.repeat(5));
        self.write(user, "history-c1.json", r#"{"history":[]}"#);
    }

    /// The exports' files that are still open: they have no name.
    fn open_files(&self) -> usize {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|e| std::fs::read_link(e.unwrap().path()).ok())
            .map(|to| to.to_string_lossy().into_owned())
            .filter(|to| to.starts_with(&*self.data.to_string_lossy()) && to.ends_with("(deleted)"))
            .count()
    }

    /// Asks for an export with a small receive buffer and reads the head of the answer.
    async fn begin(&self, jar: &str) -> (u16, String, TcpStream) {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(64 * 1024).unwrap();
        let mut s = socket.connect(self.addr).await.unwrap();
        let req = format!(
            "GET /api/export/conversations HTTP/1.1\r\nhost: front.test\r\ncookie: {jar}\r\n\r\n"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
        (head[9..12].parse().unwrap(), head, s)
    }

    /// Whether the user can export again, within a few seconds.
    async fn free_again(&self, jar: &str) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if get(self.addr, "/api/export/conversations", Some(jar))
                .await
                .0
                == 200
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }
}

fn length(head: &str) -> usize {
    let line = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "));
    line.unwrap().parse().unwrap()
}

const SHORT: Duration = Duration::from_secs(1);

fn short_stall() -> Limits {
    Limits {
        keep_alive_idle: Duration::from_millis(400),
        download_stall: SHORT,
        ..Limits::default()
    }
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn readers_that_take_only_the_head_hold_no_more_files_than_there_are_places() {
    let f = front().await;
    let jars: Vec<String> = (0..PLACES + 2)
        .map(|n| f.user_with_a_large_export(n))
        .collect();
    let mut open = Vec::new();
    let mut got = Vec::new();
    for jar in jars.iter().chain(&jars) {
        let (status, head, s) = f.begin(jar).await;
        let retry = head.lines().any(|l| l == "retry-after: 30");
        assert_eq!(retry, status != 200, "{head}");
        got.push(status);
        open.push(s);
    }
    let mut want = vec![200; PLACES];
    want.extend([503, 503]);
    want.extend(vec![429; PLACES]);
    want.extend([503, 503]);
    assert_eq!(got, want);
    assert_eq!(f.open_files(), PLACES);
    // They hang up: the files are gone and the places free.
    drop(open);
    assert!(f.free_again(&jars[PLACES]).await);
    let until = Instant::now() + Duration::from_secs(5);
    while f.open_files() > 0 && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(f.open_files(), 0);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_second_export_of_the_same_user_waits_for_the_first_to_be_sent_or_dropped() {
    let f = front().await;
    f.large(&f.user);
    let (status, head, mut first) = f.begin(&f.jar).await;
    assert_eq!(status, 200, "{head}");
    let len = length(&head);
    let (status, head, body) = get(f.addr, "/api/export/conversations", Some(&f.jar)).await;
    assert_eq!(status, 429, "{head}");
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["code"], "exportRunning");
    assert!(body["error"].as_str().unwrap().contains("still running"));
    assert_eq!(f.audits().len(), 1);
    // Sent: at once.
    let mut whole = vec![0u8; len];
    first.read_exact(&mut whole).await.unwrap();
    let (status, _, second) = f.begin(&f.jar).await;
    assert_eq!(status, 200);
    // Dropped.
    drop(second);
    assert!(f.free_again(&f.jar).await);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_reader_that_takes_nothing_loses_the_connection_the_file_and_the_place() {
    let f = front_with(short_stall(), server_export::disk::space()).await;
    f.large(&f.user);
    let (status, head, mut s) = f.begin(&f.jar).await;
    assert_eq!((status, f.open_files()), (200, 1), "{head}");
    tokio::time::sleep(SHORT * 2).await;
    assert_eq!(f.open_files(), 0);
    let (status, head2, _) = get(f.addr, "/api/export/conversations", Some(&f.jar)).await;
    assert_eq!(status, 200, "{head2}");
    // What was on its way still comes, never the whole.
    let mut rest = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut rest))
        .await
        .expect("the connection was kept");
    assert!(rest.len() < length(&head), "{} bytes", rest.len());
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_but_steady_reader_gets_everything() {
    let f = front_with(short_stall(), server_export::disk::space()).await;
    f.large(&f.user);
    let (status, head, mut s) = f.begin(&f.jar).await;
    assert_eq!(status, 200, "{head}");
    let (begun, len) = (Instant::now(), length(&head));
    let mut block = vec![0u8; 64 * 1024];
    let mut got = 0;
    while got < len {
        let n = s.read(&mut block).await.unwrap();
        assert!(n > 0, "cut after {got} of {len} bytes");
        got += n;
        // About 640 KB/s, however the bytes arrive.
        let due = Duration::from_micros(got as u64 * 100_000 / (64 * 1024));
        tokio::time::sleep(due.saturating_sub(begun.elapsed())).await;
    }
    assert_eq!(got, len);
    assert!(begun.elapsed() > SHORT * 8, "too fast to show anything");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn an_export_on_an_almost_full_drive_is_a_507_and_leaves_nothing() {
    let room = |free: u64| -> Space {
        Arc::new(move |_: &std::path::Path| -> std::io::Result<Room> {
            Ok(Room {
                free,
                total: 1 << 40,
            })
        })
    };
    let f = front_with(Limits::default(), room(server_export::disk::RESERVE)).await;
    f.large(&f.user);
    for _ in 0..2 {
        // Twice: the place is free again after a refusal.
        let (status, head, body) = get(f.addr, "/api/export/conversations", Some(&f.jar)).await;
        assert_eq!(status, 507, "{head}");
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], "exportNoSpace");
        assert!(body["error"].as_str().unwrap().contains("almost full"));
    }
    assert!(f.audits().is_empty());
    assert_eq!(f.open_files(), 0);
}

/// Ten bytes of the hundred it says, a pause in which they are sent, then an error.
struct Broken(u8);

impl http_body::Body for Broken {
    type Data = bytes::Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        use std::task::Poll;
        self.0 += 1;
        match self.0 {
            1 => {
                let data = bytes::Bytes::from_static(b"0123456789");
                Poll::Ready(Some(Ok(http_body::Frame::data(data))))
            }
            2 => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            _ => Poll::Ready(Some(Err(std::io::Error::other("synthetic")))),
        }
    }
}

/// `/whole` and `/broken` are marked as an export is; `/slow` begins its answer after more than the stall limit.
async fn marked_and_slow() -> SocketAddr {
    use axum::body::Body;
    use axum::http::{Request, Response};
    let router = axum::Router::new().fallback(|req: Request<Body>| async move {
        let path = req.uri().path().to_owned();
        drop(req);
        let body = match path.as_str() {
            "/whole" => Body::from(vec![b'x'; 1024 * 1024]),
            "/broken" => Body::new(Broken(0)),
            _ => {
                tokio::time::sleep(SHORT * 5 / 2).await;
                return Response::new(Body::from("slow"));
            }
        };
        let mut res = Response::new(body);
        if path == "/broken" {
            res.headers_mut().insert(
                "content-length",
                axum::http::HeaderValue::from_static("100"),
            );
        }
        res.extensions_mut().insert(noevia_server::serve::Download);
        res
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(noevia_server::serve::serve_router(
        listener,
        router,
        short_stall(),
        std::future::pending(),
    ));
    addr
}

/// Sends a request on the open connection and reads the head of its answer: nothing when the connection is cut.
async fn ask(s: &mut TcpStream, path: &str) -> Option<String> {
    let req = format!("GET {path} HTTP/1.1\r\nhost: front.test\r\n\r\n");
    s.write_all(req.as_bytes()).await.ok()?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.ok()?);
    }
    Some(String::from_utf8(head).unwrap().to_ascii_lowercase())
}

/// The stall limit is the export's alone: whoever has the connection next may wait longer for an answer to begin.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_request_after_an_export_on_the_same_connection_is_answered() {
    let mut s = TcpStream::connect(marked_and_slow().await).await.unwrap();
    let head = ask(&mut s, "/whole").await.unwrap();
    let mut whole = vec![0u8; length(&head)];
    s.read_exact(&mut whole).await.unwrap();
    let head = ask(&mut s, "/slow").await;
    let head = head.expect("the slow request was cut");
    assert!(head.starts_with("http/1.1 200"), "{head}");
    let mut body = [0u8; 4];
    s.read_exact(&mut body).await.unwrap();
    assert_eq!(&body, b"slow");
}

/// An export broken off by an error takes its connection with it, so no later request can meet its limit.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_broken_off_ends_its_connection_and_the_next_one_is_free_of_it() {
    let addr = marked_and_slow().await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    ask(&mut s, "/broken").await.unwrap();
    let mut rest = Vec::new();
    let ended = tokio::time::timeout(SHORT / 2, s.read_to_end(&mut rest)).await;
    assert!(ended.is_ok(), "the connection was kept");
    assert!(rest.len() < 100);
    assert!(ask(&mut s, "/slow").await.is_none());
    let mut s = TcpStream::connect(addr).await.unwrap();
    assert!(ask(&mut s, "/slow").await.is_some());
}
