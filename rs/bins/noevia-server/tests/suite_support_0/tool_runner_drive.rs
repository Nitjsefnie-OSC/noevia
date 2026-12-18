//! Chat executor slices 2 and 3 together: a Drive write of a native turn run in this process
//! (src/tool_runner.rs, `drive`) under a card or under "Allow for this chat" (src/chat_grants.rs), over the real
//! front, its real token broker and registry, and a synthetic Google that counts what reaches it. Contract:
//! Drive receives exactly one PATCH per call that was inside its turn's fence and, when it named a grant, held
//! a handle redeemed for exactly that account, chat, scope and exchange; every other call sends nothing.
//! Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::gdrive_support;

use chat_turn::host::{GrantRun, Ran, Target, ToolRun};
use gdrive_support::*;
use noevia_server::approval_registry::{Kind, Question, Registry};
use noevia_server::tool_runner::{self, Call, Ended, TurnFence};
use noevia_server::{chat_grants, App};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

// The golden account file of tests/gdrive.rs (core's gdrive.cjs sealer, key [7;32]) for account A.
const NODE_FILE: &str = "AQIDBAUGBwgJCgsMgIgxgDi+UwWrjb2pgZHTVk5Oe2S+sxp0cQhofG56mOyqJu4MKObbx2YjiOIp95XFlLRpoFsgDgJ1/IeS38BvXz/+MZVPwozLiOOvRCG99kgyZhbaVBN47NmtMEBpqgbKbH3pg0zMV/11xgL0BXiHW9DA/DYPs9ifgguMcyvGCrLfU3M/fg5aQqY2xrOOpQtYrhaJqw43qj4B6g==";
const FILE: &str =
    r#"{"id":"f1","name":"QA f1.txt","mimeType":"text/plain","size":"5","version":"7"}"#;
const START: &str = "0123456789abcdef0123456789abcdef";
const SCOPE: &str = "space:free";
const CHAT: &str = "c1";
const FENCED: &str =
    "ERROR: The permission changed before the write was sent; tool was not run. Ask again.";

fn google(up: &Upstream) {
    up.set(move |r: &Seen| {
        let path = r.path.split('?').next().unwrap_or("");
        match (r.method.as_str(), path) {
            ("POST", "/token") => {
                reply("200 OK", r#"{"access_token":"access-1","expires_in":3600}"#)
            }
            ("GET", "/drive/v3/files/f1") if r.path.contains("alt=media") => (
                Duration::ZERO,
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nqa ok".to_vec(),
            ),
            ("GET", "/drive/v3/files/f1") => reply("200 OK", FILE),
            ("PATCH", "/upload/drive/v3/files/f1") => reply(
                "200 OK",
                r#"{"id":"f1","name":"QA f1.txt","mimeType":"text/plain","version":"8"}"#,
            ),
            _ => reply("404 Not Found", ""),
        }
    });
}

struct World {
    dir: tempfile::TempDir,
    up: Upstream,
    app: Arc<App>,
    exchanges: AtomicUsize,
}

async fn world(switches: &[(&str, &str)]) -> World {
    let dir = tempfile::tempdir().unwrap();
    let db = seed(dir.path());
    // The chat's own Drive is a member's; an administrator's slot is the backup's.
    db.execute("UPDATE users SET role='member' WHERE id=?1", [A])
        .unwrap();
    drop(db);
    let up = upstream().await;
    google(&up);
    let sealed = dir.path().join("google-drive-users");
    std::fs::create_dir_all(&sealed).unwrap();
    std::fs::write(sealed.join(format!("{A}.sealed")), NODE_FILE).unwrap();
    for user in [A, B] {
        let u = server_projects::store::user_dir(dir.path(), user).unwrap();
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
    let mut extra = vec![
        ("NOEVIA_START_ID", START.to_string()),
        ("NOEVIA_PROJECT_STORE_TOKEN", STORE_TOKEN.to_string()),
    ];
    extra.extend(switches.iter().map(|(k, v)| (*k, (*v).to_string())));
    let f = front(dir.path(), &up.base(), &extra).await;
    World {
        dir,
        up,
        app: f.app,
        exchanges: AtomicUsize::new(0),
    }
}

const ON: &[(&str, &str)] = &[
    ("NOEVIA_RUST_DRIVE_TOOLS", "1"),
    ("NOEVIA_RUST_TURN_FENCE", "1"),
    ("NOEVIA_RUST_TOOL_EXEC", "drive"),
    ("NOEVIA_RUST_CHAT_GRANTS", "1"),
];

fn binding(user: &str) -> Value {
    json!({"user":user,"canonicalChatId":CHAT,"scope":SCOPE,"context":{
        "canonicalChatId":CHAT,"holder":{"kind":"free"},"generation":"0","start":START,"tombstoned":false}})
}

static IDS: AtomicUsize = AtomicUsize::new(0);

/// "Allow for this chat" answered on a card of `user`.
fn allow(r: &Registry, user: &str) {
    let id = format!("qa-card-{}", IDS.fetch_add(1, Ordering::SeqCst));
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

impl World {
    fn patches(&self) -> usize {
        self.up
            .seen()
            .iter()
            .filter(|s| s.method == "PATCH")
            .count()
    }

    fn exchange(&self) -> String {
        format!("qa-ex-{}", self.exchanges.fetch_add(1, Ordering::SeqCst))
    }

    fn tool(&self, name: &str, args: Value, exchange: &str) -> ToolRun {
        ToolRun {
            project_id: None,
            name: name.into(),
            args: args.to_string(),
            allowed: vec![name.into()],
            routes: Vec::new(),
            chat_key: Some(CHAT.into()),
            exchange_key: exchange.into(),
            edit_target: None,
            grant: None,
        }
    }

    fn call(&self, user: &str, run: ToolRun, token: &str) -> Call {
        Call {
            app: Arc::clone(&self.app),
            user: user.into(),
            data_dir: self.dir.path().to_path_buf(),
            user_dir: server_projects::store::user_dir(self.dir.path(), user).unwrap(),
            run,
            held: false,
            local_turn: None,
            fence: Some(TurnFence {
                chat: CHAT.into(),
                token: token.into(),
                approved_at: None,
            }),
            stopped: Arc::new(|| false),
            diary_turn: false,
            time_zone: None,
        }
    }

    /// A new exchange in which the file was read in full (what an update needs), by the runner itself.
    async fn read(&self, token: &str) -> String {
        let x = self.exchange();
        let read = self.tool("drive_read_file", json!({"fileId": "f1"}), &x);
        let ended = tool_runner::run(self.call(A, read, token)).await.unwrap();
        assert_eq!(
            ended,
            Ended {
                ran: Ran::Done {
                    text: "QA f1.txt:\nqa ok".into(),
                    failed: false,
                    not_run: false
                },
                count: true
            }
        );
        x
    }

    fn update(&self, exchange: &str) -> ToolRun {
        self.tool(
            "drive_update_file",
            json!({"fileId": "f1", "content": "qa new"}),
            exchange,
        )
    }

    async fn handle(&self, user: &str, exchange: &str) -> Option<String> {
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

    fn granted(&self, exchange: &str, handle: &str, user: &str) -> ToolRun {
        let mut run = self.update(exchange);
        run.grant = Some(GrantRun {
            handle: handle.into(),
            chat: CHAT.into(),
            scope: SCOPE.into(),
            binding: js_json::parse(&binding(user).to_string()).unwrap(),
        });
        run
    }

    async fn mint(&self, turn: char) -> String {
        self.app
            .turn_fences
            .as_ref()
            .unwrap()
            .mint(A, CHAT, &turn.to_string().repeat(32))
            .await
            .expect("a turn token")
    }
}

fn updated(e: &Option<Ended>) -> bool {
    matches!(e, Some(Ended { ran: Ran::Done { text, failed: false, not_run: false }, count: true })
        if text == "Updated QA f1.txt (id f1).")
}

fn fenced(e: &Option<Ended>) -> bool {
    matches!(e, Some(Ended { ran: Ran::Done { text, failed: true, not_run: true }, count: false })
        if text == FENCED)
}

fn ran(e: &Option<Ended>) -> Ran {
    e.as_ref().expect("run here").ran.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drive_gets_one_patch_per_call_inside_its_fence_and_none_otherwise() {
    let w = world(ON).await;
    let t1 = w.mint('a').await;

    // The card's target, from this front's own Drive tools.
    let target = |name: &'static str, args: Value| {
        let (app, dir) = (Arc::clone(&w.app), w.dir.path().to_path_buf());
        async move { tool_runner::target(&app, &dir, A, name, &args.to_string(), Some(CHAT)).await }
    };
    assert_eq!(
        target("drive_update_file", json!({"fileId": "f1"})).await,
        Some(Target::Found {
            target: "QA f1.txt (id f1)".into(),
            kind: Some("drive".into())
        })
    );
    assert_eq!(
        target("drive_create_file", json!({"name": " QA new.txt "})).await,
        Some(Target::Found {
            target: "QA new.txt".into(),
            kind: Some("drive-new".into())
        })
    );
    assert_eq!(
        target("drive_read_file", json!({"fileId": "f1"})).await,
        Some(Target::None)
    );
    assert_eq!(target("qa_other_tool", json!({})).await, Some(Target::None));
    assert!(matches!(
        target("drive_trash_file", json!({"fileId": "not a drive id!"})).await,
        Some(Target::Refused(_))
    ));
    assert_eq!(w.patches(), 0);

    // Approved on its card: one PATCH.
    let x = w.read(&t1).await;
    let e = tool_runner::run(w.call(A, w.update(&x), &t1)).await;
    assert!(updated(&e), "{e:?}");
    assert_eq!(w.patches(), 1);

    // Stopped before the send, and stopped after the send but before the PATCH: nothing reaches Drive.
    let x = w.read(&t1).await;
    let mut stopped = w.call(A, w.update(&x), &t1);
    stopped.stopped = Arc::new(|| true);
    assert!(fenced(&tool_runner::run(stopped).await));
    let asked = Arc::new(AtomicUsize::new(0));
    let mut late = w.call(A, w.update(&x), &t1);
    late.stopped = {
        let asked = Arc::clone(&asked);
        Arc::new(move || asked.fetch_add(1, Ordering::SeqCst) >= 1)
    };
    let e = tool_runner::run(late).await;
    assert!(fenced(&e), "{e:?}");
    assert!(
        asked.load(Ordering::SeqCst) >= 2,
        "asked again before the PATCH"
    );
    assert_eq!(w.patches(), 1);

    // Under "Allow for this chat": no grant, no handle; with one, exactly one PATCH and the handle is spent.
    assert_eq!(w.handle(A, &x).await, None);
    allow(&w.app.approvals, A);
    let x = w.read(&t1).await;
    let h = w.handle(A, &x).await.expect("a handle");
    let e = tool_runner::run(w.call(A, w.granted(&x, &h, A), &t1)).await;
    assert!(updated(&e), "{e:?}");
    assert_eq!(w.patches(), 2);
    assert_eq!(
        ran(&tool_runner::run(w.call(A, w.granted(&x, &h, A), &t1)).await),
        Ran::Refused,
        "a handle is single use"
    );
    assert_eq!(w.patches(), 2);

    // A handle for another exchange, scope or chat, or with a binding that is not the one checked: refused, and
    // spent by the attempt.
    for wrong in 0..3 {
        let x = w.read(&t1).await;
        let h = w.handle(A, &x).await.expect("a handle");
        let mut run = w.granted(&x, &h, A);
        match wrong {
            0 => run.exchange_key = "qa-another-exchange".into(),
            1 => run.grant.as_mut().unwrap().scope = "space:other".into(),
            _ => {
                let mut moved = binding(A);
                moved["context"]["generation"] = json!("1");
                run.grant.as_mut().unwrap().binding = js_json::parse(&moved.to_string()).unwrap();
            }
        }
        assert_eq!(
            ran(&tool_runner::run(w.call(A, run, &t1)).await),
            Ran::Refused,
            "wrong {wrong}"
        );
        assert_eq!(
            ran(&tool_runner::run(w.call(A, w.granted(&x, &h, A), &t1)).await),
            Ran::Refused,
            "spent {wrong}"
        );
    }
    assert_eq!(w.patches(), 2);

    // Another account: no handle from this account's grant, and this account's handle runs nothing for it.
    assert_eq!(w.handle(B, "qa-b").await, None);
    let x = w.read(&t1).await;
    let h = w.handle(A, &x).await.expect("a handle");
    let theirs = tool_runner::run(w.call(B, w.granted(&x, &h, B), &t1)).await;
    assert!(
        matches!(ran(&theirs), Ran::Refused | Ran::Aborted),
        "{theirs:?}"
    );
    assert_eq!(w.patches(), 2);

    // Revoked between the check and the run: refused, whatever was allowed again since.
    let x = w.read(&t1).await;
    let h = w.handle(A, &x).await.expect("a handle");
    assert!(w.app.approvals.revoke(A, CHAT));
    allow(&w.app.approvals, A);
    assert_eq!(
        ran(&tool_runner::run(w.call(A, w.granted(&x, &h, A), &t1)).await),
        Ran::Refused
    );
    assert_eq!(w.patches(), 2);

    // A grant does not stand in for the turn fence: a newer turn ends the older turn's writes, grant or not.
    let x = w.read(&t1).await;
    let h = w.handle(A, &x).await.expect("a handle");
    let t2 = w.mint('b').await;
    assert_eq!(
        ran(&tool_runner::run(w.call(A, w.granted(&x, &h, A), &t1)).await),
        Ran::Aborted
    );
    assert_eq!(w.patches(), 2);
    let x = w.read(&t2).await;
    let h = w.handle(A, &x).await.expect("a handle");
    assert!(updated(
        &tool_runner::run(w.call(A, w.granted(&x, &h, A), &t2)).await
    ));
    assert_eq!(w.patches(), 3);
    // The access token never appears in what a call answers.
    let e = tool_runner::run(w.call(A, w.update("qa-unread"), &t2)).await;
    let Ran::Done { text, .. } = ran(&e) else {
        panic!("{e:?}")
    };
    assert!(text.starts_with("ERROR: drive_update_file replaces the whole file"));
    assert!(!text.contains("access-1"));
    assert_eq!(w.patches(), 3);
}

/// noevia#3293: a slow Drive before the write (its connect, token and reads) is not counted against the
/// grant's 2 s dispatch window: the window ends as the call is handed to the executor, and the PATCH still
/// goes out once, inside the turn's fence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_drive_before_the_write_does_not_use_up_the_dispatch_window() {
    let w = world(ON).await;
    let t1 = w.mint('a').await;
    allow(&w.app.approvals, A);
    let x = w.read(&t1).await;
    let h = w.handle(A, &x).await.expect("a handle");
    // From here every Drive answer before the write takes longer than the whole window.
    let slow = noevia_server::approval_registry::DISPATCH_WINDOW + Duration::from_millis(600);
    w.up.set(move |r: &Seen| {
        let path = r.path.split('?').next().unwrap_or("");
        match (r.method.as_str(), path) {
            ("PATCH", "/upload/drive/v3/files/f1") => reply(
                "200 OK",
                r#"{"id":"f1","name":"QA f1.txt","mimeType":"text/plain","version":"8"}"#,
            ),
            ("POST", "/token") => (
                slow,
                reply("200 OK", r#"{"access_token":"access-1","expires_in":3600}"#).1,
            ),
            ("GET", "/drive/v3/files/f1") if !r.path.contains("alt=media") => {
                (slow, reply("200 OK", FILE).1)
            }
            ("GET", "/drive/v3/files/f1") => (
                slow,
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nqa ok".to_vec(),
            ),
            _ => reply("404 Not Found", ""),
        }
    });
    let before = w.up.seen().len();
    let began = std::time::Instant::now();
    let e = tool_runner::run(w.call(A, w.granted(&x, &h, A), &t1)).await;
    assert!(updated(&e), "{e:?}");
    assert_eq!(w.patches(), 1);
    let seen = w.up.seen();
    let patch = seen
        .iter()
        .rposition(|s| s.method == "PATCH")
        .expect("a PATCH");
    assert!(
        seen[before..patch].iter().any(|s| s.method != "PATCH"),
        "Drive was asked before the write"
    );
    assert!(
        began.elapsed() > noevia_server::approval_registry::DISPATCH_WINDOW,
        "the write went out after the window would have ended"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_family_or_without_the_grants_switch_the_call_stays_cores() {
    // The family off: nothing runs here, and the card target is core's.
    let w = world(&[
        ("NOEVIA_RUST_DRIVE_TOOLS", "1"),
        ("NOEVIA_RUST_TURN_FENCE", "1"),
        ("NOEVIA_RUST_TOOL_EXEC", "page-save"),
    ])
    .await;
    let token = "a".repeat(32);
    assert_eq!(
        tool_runner::run(w.call(A, w.update("qa-x"), &token)).await,
        None
    );
    assert_eq!(
        tool_runner::target(
            &w.app,
            w.dir.path(),
            A,
            "drive_update_file",
            "{}",
            Some(CHAT)
        )
        .await,
        None
    );
    // This front runs no Drive tools (NOEVIA_RUST_DRIVE_TOOLS unset): core's.
    let w = world(&[
        ("NOEVIA_RUST_TURN_FENCE", "1"),
        ("NOEVIA_RUST_TOOL_EXEC", "drive"),
    ])
    .await;
    assert_eq!(
        tool_runner::run(w.call(A, w.update("qa-x"), &token)).await,
        None
    );
    // The family on without NOEVIA_RUST_CHAT_GRANTS: a call naming a grant handle is core's to take out.
    let w = world(&[
        ("NOEVIA_RUST_DRIVE_TOOLS", "1"),
        ("NOEVIA_RUST_TURN_FENCE", "1"),
        ("NOEVIA_RUST_TOOL_EXEC", "drive"),
    ])
    .await;
    let cores = w.granted("qa-x", &"c".repeat(32), A);
    assert_eq!(tool_runner::run(w.call(A, cores, &token)).await, None);
    assert_eq!(w.patches(), 0);
}
