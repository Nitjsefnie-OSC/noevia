//! What a chat read from the Diary never leaves it by the notes (the Brain graph) or by its name, through whole turns of a
//! real front.
//!
//! A small model reads a made-up Diary entry with a Diary tool and quotes it; asked for a title, it would name the chat
//! after it. The marker of that entry must then be in no title and in no note: not on the chat's page, not on the project's
//! page (which lists its chats by title), not in the journal. So it is not in a later chat's request, not in what a model
//! that repeats all it was shown answers there, and not in that chat's request to a cloud model, which carries that answer.
//! The same must hold when the stored history lost the tool call and only the quoting reply is left, and for a chat an
//! older version already named after the Diary. Controls: the Diary tool ran, the old title holds the marker, an ordinary
//! chat is noted, its notes are read back and repeated, and the repeated text does reach the cloud model. Made-up accounts
//! and data only; local ports only.
#![cfg(feature = "rust-storage-reads")]
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod brain_front;

use brain_front::*;
use chat_turn::js;
use js_json::{wtf16, JValue};
use server_store::rusqlite::Connection;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ORDINARY: &str = "QA-ORDINARY-NOTE-2284";
const DIARY_CHAT: &str = "qa-lake-chat";
const CLEAN_CHAT: &str = "qa-clean-chat";
/// A chat an older version named after what it read.
const OLD_CHAT: &str = "qa-old-chat";

struct World {
    seen: Shared,
    f: Front,
    prepared: JValue,
    engine_url: String,
    provider_url: String,
    /// The page saves a Diary reply without the tool call it was shown.
    cut: bool,
}

impl World {
    async fn new(v2: bool, providers: bool, cut: bool) -> World {
        let (_, before, prepared, answer) = recorded("tool_read");
        let seen: Shared = Arc::new(Mutex::new(Seen {
            before: before.into_iter().filter(|l| !l.contains("tool")).collect(),
            answer,
            ..Seen::default()
        }));
        let s = Arc::clone(&seen);
        let core = listen(move |r| core_service(Arc::clone(&s), r)).await;
        let s = Arc::clone(&seen);
        let engine = listen(move |r| engine_service(Arc::clone(&s), r)).await;
        let s = Arc::clone(&seen);
        let provider = listen(move |r| provider_service(Arc::clone(&s), r)).await;
        let f = front_with(core, v2, providers, &[("NOEVIA_RUST_CHAT_SAVES", "1")]).await;
        server_projects::store::ensure_user_dir(&f.data, &f.user).unwrap();
        let dir = f.data.join("users").join(&f.user);
        seen.lock().unwrap().diary = Some(dir.clone());
        let base = format!("http://{provider}/v1");
        std::fs::write(
            dir.join("providers.json"),
            format!(
                r#"{{"providers":[{}]}}"#,
                provider_row("qa-cloud", &base, false)
            ),
        )
        .unwrap();
        let now = noevia_server::identity::now_ms();
        let chat = |id: &str, title: &str| {
            format!(r#"{{"id":"{id}","title":"{title}","createdAt":{now},"updatedAt":{now}}}"#)
        };
        std::fs::write(
            dir.join("projects.json"),
            format!(
                r#"{{"projects":[{{"id":"qa-project","name":"QA Project","model":"qa-model","routing":"manual","toolboxes":["core","diary"],"files":[],"createdAt":{now},"updatedAt":{now},"chats":[{},{},{}]}}]}}"#,
                chat(DIARY_CHAT, "New task"),
                chat(CLEAN_CHAT, "New task"),
                chat(OLD_CHAT, &format!("Old walk {MARKER}"))
            ),
        )
        .unwrap();
        // The owner always allows the Diary tool, so no card is asked.
        let c = Connection::open(server_store::db_path(&f.data)).unwrap();
        c.execute_batch("CREATE TABLE IF NOT EXISTS tool_policies(user_id TEXT NOT NULL, tool TEXT NOT NULL, mode TEXT NOT NULL, updated_at INTEGER NOT NULL, PRIMARY KEY(user_id, tool))").unwrap();
        c.execute(
            "INSERT OR REPLACE INTO tool_policies VALUES(?1,?2,'allow',1)",
            [f.user.as_str(), TOOL],
        )
        .unwrap();
        let mut old = vec![
            ("id", js::s("qa-old-m1")),
            ("role", js::s("assistant")),
            ("content", js::s(format!("{QUOTE} {MARKER}"))),
        ];
        if cut {
            // Only core's mark is left of the Diary call.
            let marks = dir.join("diary-touched");
            std::fs::create_dir_all(&marks).unwrap();
            std::fs::write(marks.join(server_auth::js::digest(OLD_CHAT)), "").unwrap();
        } else {
            let call = js::obj([("name", js::s(TOOL)), ("status", js::s("done"))]);
            old.push(("toolCalls", JValue::Arr(vec![call])));
        }
        server_projects::transcript::write(
            &f.data,
            &f.user,
            OLD_CHAT,
            &[js::obj(old)],
            &server_projects::transcript::Base::Any,
            None,
        )
        .unwrap();
        World {
            seen,
            f,
            prepared,
            engine_url: format!("http://{engine}/v1/chat/completions"),
            provider_url: format!("{base}/chat/completions"),
            cut,
        }
    }

    fn dir(&self) -> std::path::PathBuf {
        self.f.data.join("users").join(&self.f.user)
    }

    fn notes(&self, needle: &str) -> Vec<String> {
        let root = self.dir().join(noevia_server::chat_graph::FOLDER);
        let mut out = Vec::new();
        holding(&root, &root, needle, &mut out);
        out
    }

    fn stored(&self, chat: &str) -> Vec<JValue> {
        match server_projects::transcript::read(&self.f.data, &self.f.user, chat)
            .unwrap()
            .history
        {
            JValue::Arr(a) => a,
            _ => Vec::new(),
        }
    }

    fn store(&self, chat: &str, history: &[JValue]) {
        server_projects::transcript::write(
            &self.f.data,
            &self.f.user,
            chat,
            history,
            &server_projects::transcript::Base::Any,
            None,
        )
        .unwrap();
    }

    /// The recorded frame for this chat and message, with the Diary tool offered; a local turn may name the chat.
    fn frame(&self, chat: &str, message: &str, cloud: bool, first: bool) -> JValue {
        let text = js::stringify(&self.prepared)
            .replace("qa-chat-1", chat)
            .replace("QA hello", message)
            .replace("drive_read_file", TOOL);
        let mut prepared = wtf16::parse(&text).unwrap();
        // What was said before goes along, as the page sends it.
        let JValue::Arr(mut messages) = prepared.get("messages").clone() else {
            panic!("no messages")
        };
        let mut before = self.stored(chat);
        before.pop();
        let at = messages.len() - 1;
        messages.splice(
            at..at,
            before.iter().map(|m| {
                js::obj([
                    ("role", m.get("role").clone()),
                    ("content", m.get("content").clone()),
                ])
            }),
        );
        js::set(&mut prepared, "messages", JValue::Arr(messages));
        if cloud {
            return frame_for(&prepared, &self.provider_url, Some("qa-cloud"), false);
        }
        let mut p = with_local_engine(frame_for(&prepared, &self.engine_url, None, false), true);
        let mut c = p.get("chat").clone();
        let mut title = c.get("title").clone();
        js::set(&mut title, "enabled", JValue::Bool(true));
        js::set(&mut title, "firstReply", JValue::Bool(first));
        js::set(&mut c, "title", title);
        js::set(&mut p, "chat", c);
        js::set(&mut p, "titleEnabled", JValue::Bool(true));
        p
    }

    /// One turn as the page makes it: it saves the message, sends it, and saves the reply. Returns what the engine and
    /// the cloud provider were sent, once the notes had time to be written.
    async fn say(&self, chat: &str, message: &str, cloud: bool) -> (Vec<String>, Vec<String>) {
        let mut history = self.stored(chat);
        let first = history.is_empty();
        let id = |n: usize| ("id", js::s(format!("{chat}-m{n}")));
        history.push(js::obj([
            id(history.len()),
            ("role", js::s("user")),
            ("content", js::s(message)),
        ]));
        self.store(chat, &history);
        let body = js::obj([
            ("message", js::s(message)),
            ("projectId", js::s("qa-project")),
            ("chatId", js::s(chat)),
            ("history", JValue::Arr(Vec::new())),
        ]);
        self.seen.lock().unwrap().executed.clear();
        let frame = self.frame(chat, message, cloud, first);
        let (status, sse) = turn(&self.seen, &self.f, &body, frame).await;
        assert_eq!(status, 200, "{sse}");
        assert!(sse.contains("\"type\":\"done\""), "{sse}");
        let said: String = sse
            .lines()
            .filter_map(|l| wtf16::parse(l.strip_prefix("data: ")?).ok())
            .filter(|e| e.get("type").as_str() == Some("delta"))
            .filter_map(|e| e.get("text").as_str().map(str::to_owned))
            .collect();
        assert!(!said.is_empty(), "{sse}");
        let read_diary = !self.seen.lock().unwrap().executed.is_empty();
        assert!(!read_diary || said.contains(MARKER), "{said}");
        let mut reply = vec![
            id(history.len()),
            ("role", js::s("assistant")),
            ("content", js::s(said)),
        ];
        if read_diary && !self.cut {
            reply.push((
                "toolCalls",
                JValue::Arr(vec![js::obj([
                    ("name", js::s(TOOL)),
                    ("args", js::s("{}")),
                    ("status", js::s("done")),
                    ("result", js::s(format!("Walked by the lake. {MARKER}"))),
                ])]),
            ));
        }
        history.push(js::obj(reply));
        self.store(chat, &history);
        tokio::time::sleep(noevia_server::chat_graph::SETTLE + Duration::from_secs(2)).await;
        let s = self.seen.lock().unwrap();
        (s.engine.clone(), s.provider.clone())
    }
}

/// Every file under the notes whose name or text holds `needle`.
fn holding(root: &Path, dir: &Path, needle: &str, out: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            holding(root, &p, needle, out);
            continue;
        }
        let rel = p.strip_prefix(root).unwrap().display().to_string();
        let text = std::fs::read_to_string(&p).unwrap();
        if rel.contains(needle) || text.contains(needle) {
            out.push(rel);
        }
    }
}

async fn proof(v2: bool, providers: bool, cut: bool) {
    let tag = format!("v2={v2} providers={providers} cut={cut}");
    let w = World::new(v2, providers, cut).await;

    // A chat reads the Diary.
    let asked = format!("{ASK} what did I write today?");
    let (sent, _) = w.say(DIARY_CHAT, &asked, false).await;
    assert!(
        sent.iter().any(|b| b.contains(MARKER)),
        "{tag}: control: the Diary tool did not run"
    );
    let listed = std::fs::read_to_string(w.dir().join("projects.json")).unwrap();
    assert!(
        listed.contains(&format!("Old walk {MARKER}")),
        "{tag}: control: no chat is named after the Diary: {listed}"
    );
    assert_eq!(
        listed.matches(MARKER).count(),
        1,
        "{tag}: the chat was named after what it read: {listed}"
    );
    assert!(
        listed.contains(&format!("\"{asked}\"")),
        "{tag}: it has no name of its own: {listed}"
    );
    assert_eq!(
        w.notes(MARKER),
        Vec::<String>::new(),
        "{tag}: the Diary chat"
    );

    // An ordinary chat in the same project writes the project's page.
    let (sent, _) = w
        .say(
            CLEAN_CHAT,
            &format!("How do tomatoes grow in clay? {ORDINARY}"),
            false,
        )
        .await;
    assert!(
        !w.notes(ORDINARY).is_empty(),
        "{tag}: control: nothing noted"
    );
    assert!(
        !w.notes("QA Project").is_empty(),
        "{tag}: control: no project page"
    );
    assert_eq!(w.notes(MARKER), Vec::<String>::new(), "{tag}: the project");
    assert!(sent.iter().all(|b| !b.contains(MARKER)), "{tag}: a request");

    // Its next turn reads the notes back.
    let (sent, _) = w.say(CLEAN_CHAT, "How far apart?", false).await;
    let round = sent
        .iter()
        .find(|b| b.contains("How far apart?") && b.contains(FENCE_TEXT))
        .unwrap_or_else(|| panic!("{tag}: control: no notes were read back"));
    assert!(round.contains(ORDINARY), "{tag}: control: its own notes");
    assert!(sent.iter().all(|b| !b.contains(MARKER)), "{tag}: read back");

    // A model that repeats all it was shown there repeats its notes, and nothing of the Diary.
    w.say(CLEAN_CHAT, &format!("{REPEAT} what do you know?"), false)
        .await;
    let answer = js::stringify(w.stored(CLEAN_CHAT).last().unwrap());
    assert!(
        answer.contains("I was shown") && answer.contains(ORDINARY),
        "{tag}: control: nothing was repeated: {answer}"
    );
    assert!(!answer.contains(MARKER), "{tag}: repeated: {answer}");

    // The Diary chat goes on without the Diary: it neither reads the notes nor is written to them.
    let (sent, _) = w.say(DIARY_CHAT, "Thanks", false).await;
    assert!(
        sent.iter().all(|b| !b.contains(FENCE_TEXT)),
        "{tag}: notes were read into the Diary chat"
    );
    assert_eq!(w.notes(MARKER), Vec::<String>::new(), "{tag}: a later turn");

    // The ordinary chat on a cloud model, which is sent that answer.
    if providers {
        let (_, cloud) = w.say(CLEAN_CHAT, "And watering?", true).await;
        assert_eq!(cloud.len(), 1, "{tag}: control: the provider was not asked");
        assert!(
            cloud[0].contains("I was shown"),
            "{tag}: control: the chat's history did not go along"
        );
        assert!(
            !cloud[0].contains(MARKER) && !cloud[0].contains(FENCE_TEXT),
            "{tag}: the cloud request"
        );
    }
}

/// One front process per binary run (the admission authority is process-wide), so the cases run one after the other.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_chat_read_from_the_diary_stays_out_of_notes_titles_and_other_chats() {
    std::env::remove_var("DEFAULT_PROVIDER_ID");
    std::env::remove_var("SECRETS_KEY_PREVIOUS");
    std::env::set_var("NOEVIA_RUST_CHAT_FACTS", "1");
    engine_admission::authority::global()
        .node_session("qa-brain-diary-boot", 1)
        .unwrap();
    noevia_server::chat_native::install_approvals(None);
    for (v2, providers, cut) in [
        (false, false, false),
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        proof(v2, providers, cut).await;
    }
}
