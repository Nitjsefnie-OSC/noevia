//! Chat executor slice 2: the native tool runner (src/tool_runner.rs) end to end over a real `App`, the real
//! turn-fence owner and the real page store on a temp dir. Contract: the page is written exactly when the call
//! carried its chat's newest turn token, was not stopped, its chat was not deleted and its held approval (if
//! any) was in force; every other call writes nothing and says so (`aborted`, or `notRun` when the fence closed
//! at the write); the call runs for the turn's own account only; with the switch unset nothing runs here.
//! Synthetic data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
use super::approval_front as support;

use chat_turn::host::{Ran, ToolRun};
use noevia_server::tool_runner::{self, Call, Ended, TurnFence, PAGE_SAVE};
use noevia_server::turn_fence::{ExecuteFacts, ExecuteFence, GrantHandles, TurnFences};
use noevia_server::{config::Config, App};
use server_specialists::{Backing, NewSpace, NewSpecialist, Store as Specialists};
use server_store::rusqlite::Connection;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

struct World {
    _dir: tempfile::TempDir,
    app: Arc<App>,
    data: std::path::PathBuf,
    mine: Specialists,
    space: String,
    project: String,
    chat: String,
}

fn account(root: &std::path::Path, id: &str) -> Specialists {
    let dir = server_projects::store::user_dir(root, id).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    Specialists::new(dir).with_backing(Backing {
        data_dir: root.to_path_buf(),
        user_id: id.to_owned(),
    })
}

async fn world(switches: &[(&str, &str)]) -> World {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let c = Connection::open(server_store::db_path(&data)).unwrap();
    c.execute_batch(support::SCHEMA).unwrap();
    for (id, name) in [(A, "qa-a"), (B, "qa-b")] {
        c.execute(
            "INSERT INTO users(id,username,username_norm,display_name,role,password_hash,webauthn_user_id,created_at,updated_at) VALUES(?1,?2,?2,'Synthetic','member','x',?1,1,1)",
            (id, name),
        )
        .unwrap();
    }
    drop(c);
    let mine = account(&data, A);
    let _theirs = account(&data, B);
    let space = mine
        .create_space(NewSpace {
            name: "QA notes".into(),
        })
        .unwrap()
        .1
        .id;
    let who = mine
        .create_specialist(NewSpecialist {
            name: "QA writer".into(),
            spaces: Some(vec![space.clone()]),
            default_space: Some(space.clone()),
            ..Default::default()
        })
        .unwrap()
        .1;
    let mut env: HashMap<String, String> = [
        // Nothing listens there: Node is absent for the whole test.
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9".to_owned()),
        ("UI_DATA_DIR", data.to_str().unwrap().to_owned()),
        (
            "NOEVIA_PROJECT_STORE_TOKEN",
            "synthetic-store-token-0123456789abcdef".to_owned(),
        ),
        (
            "NOEVIA_START_ID",
            "0123456789abcdef0123456789abcdef".to_owned(),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    for (k, v) in switches {
        env.insert((*k).to_owned(), (*v).to_owned());
    }
    let app = App::new(Config::from_lookup(|k| env.get(k).cloned()).unwrap());
    World {
        _dir: dir,
        app,
        data,
        mine,
        space,
        project: who.project_id.clone().unwrap(),
        chat: who.chat_id.clone().unwrap(),
    }
}

const ON: &[(&str, &str)] = &[
    ("NOEVIA_RUST_TURN_FENCE", "1"),
    ("NOEVIA_RUST_TOOL_EXEC", "page-save"),
];

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

impl World {
    fn pages(&self) -> usize {
        self.mine
            .list_pages(&self.space, None, None, 0, None)
            .unwrap()
            .total
    }

    fn save(&self, title: &str) -> ToolRun {
        ToolRun {
            project_id: Some(self.project.clone()),
            name: PAGE_SAVE.into(),
            args: serde_json::json!({"title": title, "content": format!("# {title}\nsynthetic")})
                .to_string(),
            allowed: vec![PAGE_SAVE.into()],
            routes: Vec::new(),
            chat_key: Some(self.chat.clone()),
            exchange_key: "qa-x".into(),
            edit_target: None,
            grant: None,
        }
    }

    fn call(&self, run: ToolRun, fence: Option<TurnFence>) -> Call {
        Call {
            app: Arc::clone(&self.app),
            user: A.into(),
            data_dir: self.data.clone(),
            user_dir: server_projects::store::user_dir(&self.data, A).unwrap(),
            run,
            held: false,
            local_turn: None,
            fence,
            stopped: Arc::new(|| false),
            diary_turn: false,
            time_zone: None,
        }
    }

    fn fence(&self, token: &str) -> Option<TurnFence> {
        Some(TurnFence {
            chat: self.chat.clone(),
            token: token.into(),
            approved_at: None,
        })
    }

    async fn mint(&self, turn: char) -> String {
        self.app
            .turn_fences
            .as_ref()
            .unwrap()
            .mint(A, &self.chat, &turn.to_string().repeat(32))
            .await
            .expect("a turn token")
    }
}

fn saved(e: &Option<Ended>) -> bool {
    matches!(
        e,
        Some(Ended {
            ran: Ran::Done {
                failed: false,
                not_run: false,
                ..
            },
            count: true
        })
    )
}

fn aborted(e: &Option<Ended>) -> bool {
    matches!(
        e,
        Some(Ended {
            ran: Ran::Aborted,
            count: false
        })
    )
}

fn not_run(e: &Option<Ended>) -> bool {
    match e {
        Some(Ended {
            ran:
                Ran::Done {
                    text,
                    failed: true,
                    not_run: true,
                },
            count: false,
        }) => text == &format!("ERROR: {}", tool_dispatch_message()),
        _ => false,
    }
}

/// tool-write-fence.cjs: the text of a write refused at its closed fence.
fn tool_dispatch_message() -> &'static str {
    "The permission changed before the write was sent; tool was not run. Ask again."
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_is_saved_exactly_when_its_call_is_inside_its_turns_fence() {
    let w = world(ON).await;
    let t1 = w.mint('a').await;
    assert_eq!(w.pages(), 0);

    // The turn's own call: saved once, counted, answered with the page as core's tool answers it.
    let first = tool_runner::run(w.call(w.save("QA one"), w.fence(&t1))).await;
    assert!(saved(&first), "{first:?}");
    let Some(Ended {
        ran: Ran::Done { text, .. },
        ..
    }) = &first
    else {
        unreachable!()
    };
    let page: serde_json::Value = serde_json::from_str(text).unwrap();
    assert!(page["pageId"].is_string() && page["link"].is_string());
    assert!(text.starts_with(r#"{"pageId":"#), "core's key order");
    assert_eq!(w.pages(), 1);

    // A write without its chat's fence, with another chat's, or with no chat id at all: aborted, nothing saved.
    assert!(aborted(
        &tool_runner::run(w.call(w.save("QA no fence"), None)).await
    ));
    let elsewhere = Some(TurnFence {
        chat: "qa-other-chat".into(),
        token: t1.clone(),
        approved_at: None,
    });
    assert!(aborted(
        &tool_runner::run(w.call(w.save("QA other chat"), elsewhere)).await
    ));
    let mut no_chat = w.save("QA no chat");
    no_chat.chat_key = None;
    assert!(aborted(
        &tool_runner::run(w.call(no_chat, w.fence(&t1))).await
    ));
    let forged = w.fence(&"f".repeat(32));
    assert!(aborted(
        &tool_runner::run(w.call(w.save("QA forged"), forged)).await
    ));
    assert_eq!(w.pages(), 1);

    // Stopped before the send: not run. Stopped between the send and the write: not run either (the store asks
    // the fence again under its writer lock).
    let mut stopped = w.call(w.save("QA stopped"), w.fence(&t1));
    stopped.stopped = Arc::new(|| true);
    assert!(not_run(&tool_runner::run(stopped).await));
    let asked = Arc::new(AtomicUsize::new(0));
    let mut late = w.call(w.save("QA stopped late"), w.fence(&t1));
    late.stopped = {
        let asked = Arc::clone(&asked);
        Arc::new(move || asked.fetch_add(1, Ordering::SeqCst) >= 1)
    };
    assert!(not_run(&tool_runner::run(late).await));
    assert!(
        asked.load(Ordering::SeqCst) >= 2,
        "asked again at the write"
    );
    assert_eq!(w.pages(), 1);

    // A held call (its card answered after the client left) needs its answer time, in force.
    let held = |title: &str, at: Option<i64>| {
        let mut c = w.call(w.save(title), w.fence(&t1));
        c.held = true;
        c.fence.as_mut().unwrap().approved_at = at;
        c
    };
    assert!(aborted(
        &tool_runner::run(held("QA held no time", None)).await
    ));
    let old = now_ms() - 6 * 60 * 1000;
    assert!(aborted(
        &tool_runner::run(held("QA held old", Some(old))).await
    ));
    let ahead = now_ms() + 2 * 60 * 1000;
    assert!(aborted(
        &tool_runner::run(held("QA held ahead", Some(ahead))).await
    ));
    assert_eq!(w.pages(), 1);
    assert!(saved(
        &tool_runner::run(held("QA held", Some(now_ms()))).await
    ));
    assert_eq!(w.pages(), 2);

    // A newer turn in the chat: the older turn's calls write nothing from then on; the newer turn's do.
    let t2 = w.mint('b').await;
    assert_ne!(t1, t2);
    assert!(aborted(
        &tool_runner::run(w.call(w.save("QA stale"), w.fence(&t1))).await
    ));
    assert!(aborted(
        &tool_runner::run(held("QA stale held", Some(now_ms()))).await
    ));
    assert_eq!(w.pages(), 2);
    assert!(saved(
        &tool_runner::run(w.call(w.save("QA two"), w.fence(&t2))).await
    ));
    assert_eq!(w.pages(), 3);

    // core's refusals before any executor, with its texts: failed, counted, nothing saved.
    let mut unoffered = w.save("QA unoffered");
    unoffered.allowed = vec!["qa_other".into()];
    let e = tool_runner::run(w.call(unoffered, w.fence(&t2)))
        .await
        .unwrap();
    assert_eq!(
        e,
        Ended {
            ran: Ran::Done {
                text: format!("ERROR: tool \"{PAGE_SAVE}\" is not enabled for this project"),
                failed: true,
                not_run: false
            },
            count: true
        }
    );
    let mut untitled = w.save("QA untitled");
    untitled.args = r#"{"content":"synthetic"}"#.into();
    let e = tool_runner::run(w.call(untitled, w.fence(&t2)))
        .await
        .unwrap();
    assert_eq!(
        e.ran,
        Ran::Done {
            text: "ERROR: title and content are required. Nothing was saved.".into(),
            failed: true,
            not_run: false
        }
    );
    assert_eq!(w.pages(), 3);

    // Another account naming this account's project and chat: its own account has no such project. An
    // account that does not exist runs nothing.
    let mut other = w.call(w.save("QA cross tenant"), w.fence(&t2));
    other.user = B.into();
    other.user_dir = server_projects::store::user_dir(&w.data, B).unwrap();
    assert_eq!(
        tool_runner::run(other).await.unwrap().ran,
        Ran::Threw("no such project".into())
    );
    let mut nobody = w.call(w.save("QA nobody"), w.fence(&t2));
    nobody.user = "cccccccc-cccc-4ccc-8ccc-cccccccccccc".into();
    assert_eq!(
        tool_runner::run(nobody).await.unwrap().ran,
        Ran::Threw("no such account".into())
    );
    assert_eq!(w.pages(), 3);

    // The chat is deleted: its turn's calls write nothing.
    let dir = server_projects::store::user_dir(&w.data, A).unwrap();
    std::fs::write(
        dir.join(server_projects::chats::TOMBSTONES_FILE),
        serde_json::json!([w.chat]).to_string(),
    )
    .unwrap();
    assert!(aborted(
        &tool_runner::run(w.call(w.save("QA deleted"), w.fence(&t2))).await
    ));
    assert_eq!(w.pages(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unset_or_another_family_runs_nothing_here() {
    for switches in [
        &[("NOEVIA_RUST_TURN_FENCE", "1")][..],
        &[
            ("NOEVIA_RUST_TURN_FENCE", "1"),
            ("NOEVIA_RUST_TOOL_EXEC", "0"),
        ][..],
        &[
            ("NOEVIA_RUST_TURN_FENCE", "1"),
            ("NOEVIA_RUST_TOOL_EXEC", "drive"),
        ][..],
        // Without the turn-fence owner no write is run here.
        &[("NOEVIA_RUST_TOOL_EXEC", "page-save")][..],
    ] {
        let w = world(switches).await;
        let fence = w.fence(&"a".repeat(32));
        assert_eq!(
            tool_runner::run(w.call(w.save("QA off"), fence)).await,
            None,
            "{switches:?}"
        );
        assert_eq!(w.pages(), 0);
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn property_pages_written_equal_calls_answered_saved_and_only_fenced_calls_save() {
    let w = world(ON).await;
    let current = w.mint('c').await;
    let mut rng = Rng(0xd1b5_4a32_d192_ed03);
    let mut expected = 0;
    for round in 0..60 {
        let fence = match rng.next() % 4 {
            0 => None,
            1 => w.fence(&format!("{:032x}", rng.next())),
            _ => w.fence(&current),
        };
        let stopped = rng.next().is_multiple_of(4);
        let held = match rng.next() % 5 {
            0 => Some(None),
            1 => Some(Some(now_ms() - 10 * 60 * 1000)),
            2 => Some(Some(now_ms())),
            _ => None,
        };
        let inside = fence.as_ref().is_some_and(|f| f.token == current)
            && !stopped
            && held.is_none_or(|at| at.is_some_and(|at| now_ms() - at < 60 * 1000));
        let mut call = w.call(w.save(&format!("QA property {round}")), fence);
        if let Some(at) = held {
            call.held = true;
            if let Some(f) = call.fence.as_mut() {
                f.approved_at = at;
            }
        }
        if stopped {
            call.stopped = Arc::new(|| true);
        }
        let ended = tool_runner::run(call).await;
        assert_eq!(saved(&ended), inside, "round {round}: {ended:?}");
        if inside {
            expected += 1;
        }
        assert_eq!(w.pages(), expected, "round {round}");
    }
    assert!(expected > 0);
}

fn facts(write: bool, chat_key: Option<&str>, fence: Option<(&str, &str)>) -> ExecuteFacts {
    ExecuteFacts {
        user: A.into(),
        chat_key: chat_key.map(str::to_owned),
        write,
        never_standing: false,
        held: false,
        fence: fence.map(|(chat, token)| ExecuteFence {
            chat: chat.into(),
            token: token.into(),
            approved_at: None,
        }),
        grant: None,
        exchange_key: Some("qa-x".into()),
        redeem_available: true,
    }
}

#[test]
fn with_the_front_owning_the_fences_a_write_without_a_chat_id_never_runs() {
    use noevia_server::turn_fence::Admission;
    let mut fences = TurnFences::new();
    let token = fences.start(A, "qa-chat").unwrap();
    let mut handles = GrantHandles::<()>::new();
    let proceeds = |a: Admission<()>| matches!(a, Admission::Proceed { .. });
    for chat_key in [None, Some(""), Some("!!!")] {
        // A fence for some chat does not stand in for the call's own chat id.
        for fence in [None, Some(("qa-chat", token.as_str()))] {
            let write = facts(true, chat_key, fence);
            assert_eq!(
                tool_runner::admit(&fences, &mut handles, &write, false, 1, true),
                Admission::Aborted,
                "{chat_key:?} {fence:?}"
            );
            // The recorded core (before the front owned the fences) ran it; a read is never held to this.
            assert!(proceeds(tool_runner::admit(
                &fences,
                &mut handles,
                &write,
                false,
                1,
                false
            )));
            let read = facts(false, chat_key, fence);
            assert!(proceeds(tool_runner::admit(
                &fences,
                &mut handles,
                &read,
                false,
                1,
                true
            )));
        }
    }
    // With its chat id and that chat's newest token it runs; with a stale token it does not.
    let ok = facts(true, Some("qa-chat"), Some(("qa-chat", token.as_str())));
    assert!(proceeds(tool_runner::admit(
        &fences,
        &mut handles,
        &ok,
        false,
        1,
        true
    )));
    let newer = fences.start(A, "qa-chat").unwrap();
    assert_ne!(newer, token);
    assert_eq!(
        tool_runner::admit(&fences, &mut handles, &ok, false, 1, true),
        Admission::Aborted
    );
}

#[test]
fn both_switches_are_off_by_default_strict_and_never_echo_a_value() {
    let base = [
        ("NOEVIA_LEGACY_UPSTREAM", "http://127.0.0.1:9"),
        ("UI_DATA_DIR", "/tmp"),
    ];
    let lookup = |extra: &[(&str, &str)]| {
        let env: HashMap<String, String> = base
            .iter()
            .chain(extra)
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_lookup(|k| env.get(k).cloned())
    };
    let off = lookup(&[]).unwrap();
    assert!(!off.tool_exec.any() && !off.chat_grants);
    for unset in ["", "0"] {
        let c = lookup(&[
            (tool_runner::SWITCH, unset),
            (noevia_server::chat_grants::SWITCH, unset),
        ])
        .unwrap();
        assert!(!c.tool_exec.any() && !c.chat_grants, "{unset:?}");
    }
    let on = lookup(&[
        (tool_runner::SWITCH, "drive,page-save"),
        (noevia_server::chat_grants::SWITCH, "1"),
    ])
    .unwrap();
    assert!(on.tool_exec.drive && on.tool_exec.page_save && on.chat_grants);
    // One switch never turns the other on.
    let one = lookup(&[(tool_runner::SWITCH, "drive")]).unwrap();
    assert!(one.tool_exec.drive && !one.tool_exec.page_save && !one.chat_grants);
    let other = lookup(&[(noevia_server::chat_grants::SWITCH, "1")]).unwrap();
    assert!(!other.tool_exec.any() && other.chat_grants);
    for (key, bad) in [
        (tool_runner::SWITCH, "1"),
        (tool_runner::SWITCH, "qa-secret-value"),
        (tool_runner::SWITCH, "drive,unknown"),
        (noevia_server::chat_grants::SWITCH, "true"),
        (noevia_server::chat_grants::SWITCH, "qa-secret-value"),
    ] {
        let Err(refused) = lookup(&[(key, bad)]) else {
            panic!("started with a bad {key}")
        };
        let text = format!("{refused:?}");
        assert!(text.contains(key), "{text}");
        assert!(!text.contains("qa-secret"), "{text}");
    }
}
