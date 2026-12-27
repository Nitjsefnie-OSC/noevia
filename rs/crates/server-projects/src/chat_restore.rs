//! Brings back the chats the old cut dropped (sbstndalton/noevia#4710), once per account.
//!
//! Until then a saved list kept its newest 1,000 chats and forgot the others without a tombstone, so
//! their transcripts (`history-<id>.json`) are still in the account's folder and in no list. The first
//! `GET /api/workspace` after the cut is gone lists them again.
//!
//! A chat its owner deleted must never come back, so a transcript is listed again only when all of this
//! holds, and is otherwise left where it is:
//! - The account can have reached the cut: its listed chats and its tombstones are [`OLD_CUT`] or more
//!   together (a chat leaves a list only by a tombstoned delete, a move, or the cut).
//! - Its tombstones were never cut themselves: fewer than [`OLD_TOMBSTONE_CUT`].
//! - The chat has no tombstone, and its id (the time it was made, as the page and the server write it) is from
//!   [`TOMBSTONED_SINCE`] on: before that a deleted project left its chats' transcripts without one.
//! - It holds a message, and nothing was written to it for a day (a chat just started is not listed yet).
//!
//! The list a chat was dropped from is not recorded. It goes back to the one project whose list is at the
//! old cut, if there is exactly one such list and the chat is older than everything in it; else to the
//! free chats. Its own settings went with its list entry: the title is its first message again, and
//! `forceLocal` is set, because a chat kept on the person's own machines must not lose that.
//!
//! The date shown stays the old one; `restoredAt` says when it came back, and "delete old chats" counts from there.
//!
//! Runs under the transcript lock, which every delete holds. A list that cannot be read is no proof that a
//! chat is not listed: nothing is done, and the next load tries again.

use crate::chat_delete::{ids_of, tombstone_list};
use crate::chats::{self, FREE_CHATS_FILE};
use crate::history::history_file;
use crate::retention::RESTORED_AT;
use crate::store::{self, StoreError};
use crate::{free_chats, transcript, Ctx};
use js_json::{wtf16, JValue};
use std::collections::HashSet;
use std::path::Path;

/// The account's note that this has been done.
/// Its name says which rules it was done by: the first ones left imported chats out.
pub const DONE_FILE: &str = "chat-lists-restored-2.json";
/// How many chats a list kept.
const OLD_CUT: usize = 1000;
/// How many tombstones an account kept; at that many, older ones may be forgotten.
const OLD_TOMBSTONE_CUT: usize = 5000;
/// 2026-10-05 00:00 UTC, a week after a deleted project's chats began to leave tombstones (#554).
const TOMBSTONED_SINCE: i64 = 1_791_158_400_000;
const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// When the chat was made, from an id as the page (`<ms>-<random>`), the server (`p-<ms>-<random>`) or an import
/// (`c-<ms>-<random>`) makes it; no other id is a person's chat.
fn made_at(id: &str) -> Option<i64> {
    let (ms, random) = ["p-", "c-"]
        .iter()
        .find_map(|made_by| id.strip_prefix(made_by))
        .unwrap_or(id)
        .split_once('-')?;
    let plain = !random.is_empty()
        && random.len() <= 12
        && random
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    (plain && ms.len() == 13).then(|| ms.parse().ok()).flatten()
}

/// The list entry for a transcript, or `None` when it holds no message.
#[allow(clippy::cast_precision_loss)]
fn meta_of(id: &str, made: i64, now_ms: i64, history: &JValue) -> Option<JValue> {
    let JValue::Arr(entries) = history else {
        return None;
    };
    let said = |e: &&JValue| matches!(e.get("role").as_str(), Some("user" | "assistant"));
    entries.iter().find(said)?;
    let asked = |e: &&JValue| e.get("role").as_str() == Some("user");
    let text = |e: Option<&JValue>, max| {
        let text = e.and_then(|e| e.get("content").as_str()).unwrap_or("");
        wtf16::slice(crate::js::trim(text), max)
    };
    // The page's own title for a first message (chat-title.ts), so the next generated one may replace it.
    let title = Some(text(entries.iter().find(asked), 80)).filter(|t| !t.is_empty());
    let last = entries
        .iter()
        .filter_map(|e| e.get("at").as_num())
        .filter(|at| at.is_finite())
        .fold(made as f64, f64::max);
    Some(JValue::obj([
        ("id", JValue::from(id)),
        (
            "title",
            JValue::Str(title.unwrap_or_else(|| "New chat".into())),
        ),
        ("updatedAt", JValue::Num(last)),
        (
            "preview",
            JValue::Str(text(entries.iter().rfind(asked), 200)),
        ),
        ("pinned", JValue::Bool(false)),
        ("archived", JValue::Bool(false)),
        ("forceLocal", JValue::Bool(true)),
        ("createdAt", JValue::Num(made as f64)),
        (RESTORED_AT, JValue::Num(now_ms as f64)),
    ]))
}

/// `free-chats.json` read strictly: no file is an empty list, anything unreadable is an error.
fn free_list(dir: &Path) -> Result<Vec<JValue>, StoreError> {
    match std::fs::read(dir.join(FREE_CHATS_FILE)) {
        Ok(bytes) => match wtf16::parse(&String::from_utf8_lossy(&bytes)) {
            Ok(JValue::Arr(items)) => Ok(items),
            _ => Err(StoreError::Corrupt),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(StoreError::Io(e)),
    }
}

fn items(list: &JValue) -> &[JValue] {
    match list {
        JValue::Arr(items) => items,
        _ => &[],
    }
}

fn done(dir: &Path, now_ms: i64, restored: usize, left: usize) -> Result<(), StoreError> {
    transcript::write_atomic(
        &dir.join(DONE_FILE),
        &format!("{{\"at\":{now_ms},\"restored\":{restored},\"left\":{left}}}"),
    )
}

/// Lists the dropped chats again; how many. A failure is logged and tried again by the next load.
pub fn restore(ctx: Ctx<'_>) -> usize {
    let Ok(dir) = store::user_dir(ctx.data_dir, ctx.user_id) else {
        return 0;
    };
    if std::fs::symlink_metadata(dir.join(DONE_FILE)).is_ok() {
        return 0;
    }
    restore_in(ctx, &dir).unwrap_or_else(|e| {
        eprintln!("noevia-server: chats dropped from their lists could not be listed again: {e:?}");
        0
    })
}

fn restore_in(ctx: Ctx<'_>, dir: &Path) -> Result<usize, StoreError> {
    transcript::existing_dir(dir)?;
    let _held = transcript::lock_user(dir)?;
    let projects = store::read(dir)?;
    let free = free_list(dir)?;
    let tombstones = tombstone_list(dir)?;
    let lists = || {
        projects
            .iter()
            .map(|p| items(p.get("chats")))
            .chain([&free[..]])
    };
    let listed: HashSet<String> = lists()
        .flatten()
        .filter_map(|c| c.get("id").as_str())
        .flat_map(ids_of)
        .collect();
    if lists().map(<[JValue]>::len).sum::<usize>() + tombstones.len() < OLD_CUT {
        return done(dir, ctx.now_ms, 0, 0).map(|()| 0);
    }
    let sure = tombstones.len() < OLD_TOMBSTONE_CUT;
    let deleted: HashSet<String> = tombstones.into_iter().collect();
    let (mut found, mut left, mut fresh) = (Vec::new(), 0, false);
    for entry in std::fs::read_dir(dir).map_err(StoreError::Io)? {
        let entry = entry.map_err(StoreError::Io)?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|n| n.strip_prefix("history-")?.strip_suffix(".json"))
        else {
            continue;
        };
        let Some(made) = made_at(id) else { continue };
        if listed.contains(id) || deleted.contains(id) {
            continue;
        }
        let file = std::fs::symlink_metadata(entry.path()).map_err(StoreError::Io)?;
        if !file.is_file() {
            continue;
        }
        if !sure || made < TOMBSTONED_SINCE {
            left += 1;
            continue;
        }
        // A clock that runs behind the file counts as fresh.
        if file
            .modified()
            .map_err(StoreError::Io)?
            .elapsed()
            .unwrap_or_default()
            < DAY
        {
            fresh = true;
            continue;
        }
        let Some(meta) = store::read_json(&history_file(dir, id))
            .ok()
            .flatten()
            .and_then(|v| meta_of(id, made, ctx.now_ms, v.get("history")))
        else {
            left += 1;
            continue;
        };
        found.push(meta);
    }
    let restored = found.len();
    let (home, rest) = match cut_project(&projects, &free) {
        Some((id, oldest)) => {
            let (home, rest) = found
                .into_iter()
                .partition(|m| m.get("updatedAt").as_num().is_some_and(|at| at <= oldest));
            (Some((id, home)), rest)
        }
        None => (None, found),
    };
    if let Some((id, metas)) = home.filter(|(_, metas): &(_, Vec<JValue>)| !metas.is_empty()) {
        into_project(ctx, dir, &id, &metas)?;
    }
    if !rest.is_empty() {
        into_free(ctx, dir, &rest)?;
    }
    if !fresh {
        done(dir, ctx.now_ms, restored, left)?;
    }
    if restored > 0 || (left > 0 && !fresh) {
        eprintln!("noevia-server: {restored} chats dropped from a full list are listed again; {left} unlisted transcripts left as they are");
    }
    Ok(restored)
}

/// The one list at the old cut, when it is a person's project, with the time of its oldest chat.
fn cut_project(projects: &[JValue], free: &[JValue]) -> Option<(String, f64)> {
    let mut full = projects
        .iter()
        .filter(|p| items(p.get("chats")).len() >= OLD_CUT);
    let project = full.next()?;
    if full.next().is_some() || free.len() >= OLD_CUT {
        return None;
    }
    let id = project
        .get("id")
        .as_str()
        .filter(|id| !store::internal_project_id(id))?;
    let oldest = items(project.get("chats"))
        .iter()
        .filter_map(|c| c.get("updatedAt").as_num())
        .fold(f64::INFINITY, f64::min);
    Some((id.to_owned(), oldest))
}

fn into_free(ctx: Ctx<'_>, dir: &Path, metas: &[JValue]) -> Result<(), StoreError> {
    store::update_free(dir, ctx.switch, |stored| {
        let Ok(projects) = free_chats::workspace_projects(dir) else {
            return (Err(StoreError::Corrupt), None);
        };
        match free_chats::save(dir, &projects, stored, metas, false) {
            Ok((list, _)) => (Ok(()), Some(list)),
            Err(_) => (Err(StoreError::Corrupt), None),
        }
    })?
}

fn into_project(ctx: Ctx<'_>, dir: &Path, id: &str, metas: &[JValue]) -> Result<(), StoreError> {
    store::update(dir, ctx.switch, |projects| {
        let Ok(Some(at)) = chats::locate(projects, id) else {
            return (Err(StoreError::Corrupt), false);
        };
        let Some(Ok(effects)) = projects.get(at).map(chats::get_project_effects) else {
            return (Err(StoreError::Corrupt), false);
        };
        match chats::save_chats(dir, projects, at, effects.memory, metas) {
            Ok(_) => (Ok(()), true),
            Err(_) => (Err(StoreError::Corrupt), false),
        }
    })?
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const USER: &str = "11111111-2222-4333-8444-555555555555";
    const NOW: i64 = 1_798_160_000_000;
    /// 2026-11-01, and one before every delete left a tombstone.
    const MADE: i64 = 1_793_491_200_000;
    const EARLY: i64 = 1_789_000_000_000;

    struct Account {
        root: tempfile::TempDir,
        dir: std::path::PathBuf,
    }

    impl Account {
        fn new(free: usize, project: usize, tombstones: &[String]) -> Self {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("users").join(USER);
            std::fs::create_dir_all(&dir).unwrap();
            let chats = |tag: &str, n: usize| -> Vec<Value> {
                (0..n)
                    .map(|i| json!({"id": format!("{tag}{i}"), "title": "T", "updatedAt": NOW - i as i64}))
                    .collect()
            };
            let a = Account { root, dir };
            a.put(FREE_CHATS_FILE, &json!(chats("f", free)));
            a.put(
                store::PROJECTS_FILE,
                &json!({"projects": [{"id": "proj-a", "name": "A", "chats": chats("p", project)}]}),
            );
            a.put(chats::TOMBSTONES_FILE, &json!(tombstones));
            a
        }
        fn put(&self, name: &str, value: &Value) {
            std::fs::write(self.dir.join(name), value.to_string()).unwrap();
        }
        /// A transcript last written two days ago.
        fn transcript(&self, id: &str, history: Value) {
            self.put(
                &format!("history-{id}.json"),
                &json!({ "history": history }),
            );
            let old = std::time::SystemTime::now() - 2 * DAY;
            let file = std::fs::File::options()
                .write(true)
                .open(self.dir.join(format!("history-{id}.json")))
                .unwrap();
            file.set_modified(old).unwrap();
        }
        fn talk(&self, id: &str) {
            self.transcript(
                id,
                json!([
                    {"role": "user", "content": " first question ", "at": MADE + 5},
                    {"role": "assistant", "content": "an answer", "at": MADE + 9},
                    {"role": "user", "content": "second question"},
                ]),
            );
        }
        fn run(&self) -> usize {
            restore(Ctx {
                data_dir: self.root.path(),
                user_id: USER,
                switch: server_store::RustProjects::owned(),
                now_ms: NOW,
            })
        }
        fn read(&self, name: &str) -> Value {
            serde_json::from_str(&std::fs::read_to_string(self.dir.join(name)).unwrap()).unwrap()
        }
        fn free(&self) -> Vec<Value> {
            self.read(FREE_CHATS_FILE).as_array().unwrap().clone()
        }
        fn project(&self) -> Vec<Value> {
            self.read(store::PROJECTS_FILE)["projects"][0]["chats"]
                .as_array()
                .unwrap()
                .clone()
        }
        fn is_done(&self) -> bool {
            self.dir.join(DONE_FILE).exists()
        }
    }

    #[test]
    fn a_dropped_chat_comes_back_to_the_end_of_the_free_list_once() {
        let a = Account::new(1000, 0, &[]);
        let id = format!("{MADE}-abc123");
        a.talk(&id);
        assert_eq!(a.run(), 1);
        let free = a.free();
        assert_eq!(free.len(), 1001);
        assert_eq!(
            free[1000],
            json!({"id": id, "title": "first question", "updatedAt": MADE + 9, "preview": "second question",
                "pinned": false, "archived": false, "forceLocal": true, "createdAt": MADE, "restoredAt": NOW})
        );
        assert!(a.is_done());
        // Once: a transcript that turns up later is not looked for again.
        a.talk(&format!("{MADE}-later1"));
        assert_eq!(a.run(), 0);
        assert_eq!(a.free().len(), 1001);
    }

    #[test]
    fn an_imported_chat_comes_back_too() {
        let a = Account::new(1000, 0, &[]);
        let id = format!("c-{MADE}-abc123");
        a.talk(&id);
        a.talk("c-not-a-time");
        assert_eq!(a.run(), 1);
        assert_eq!(a.free()[1000]["id"], json!(id));
    }

    /// "Delete old chats" is on: the chat came back unseen, so the sweep leaves it for the whole time from then on, also
    /// when it was renamed meanwhile, and takes it after that.
    #[test]
    fn the_sweep_of_old_chats_counts_from_the_day_it_came_back() {
        let a = Account::new(1000, 0, &[]);
        // The other chats are pinned, so the sweep has only this one to decide on.
        let mut others = a.free();
        for c in &mut others {
            c["pinned"] = json!(true);
        }
        a.put(FREE_CHATS_FILE, &json!(others));
        let id = format!("{MADE}-abc123");
        a.talk(&id);
        a.put(crate::retention::FILE, &json!({"days": 30, "lastSweep": 0}));
        let ctx = |now_ms| Ctx {
            data_dir: a.root.path(),
            user_id: USER,
            switch: server_store::RustProjects::owned(),
            now_ms,
        };
        let listed = || a.free().into_iter().find(|c| c["id"] == json!(id));
        let kept = || a.dir.join(format!("history-{id}.json")).exists();
        const DAY_MS: i64 = 86_400_000;
        // It is far older than 30 days on the day it comes back.
        const { assert!(NOW - MADE > 31 * DAY_MS) };
        assert_eq!(restore(ctx(NOW)), 1);
        assert_eq!(listed().unwrap()["updatedAt"], json!(MADE + 9));
        let rename =
            json!({"chats": [{"id": id, "title": "Mine", "updatedAt": MADE + 9}]}).to_string();
        assert_eq!(
            free_chats::post(ctx(NOW), rename.as_bytes(), false, false).status,
            200
        );
        for days in [0, 1, 30] {
            crate::retention::sweep(ctx(NOW + days * DAY_MS)).unwrap();
            assert_eq!(listed().unwrap()["title"], json!("Mine"), "day {days}");
            assert!(kept(), "day {days}");
        }
        crate::retention::sweep(ctx(NOW + 31 * DAY_MS)).unwrap();
        assert!(listed().is_none() && !kept());
        assert_eq!(a.free().len(), 1000);
    }

    #[test]
    fn it_goes_back_to_the_one_project_that_was_cut() {
        let a = Account::new(3, 1000, &[]);
        let id = format!("p-{MADE}-abc123");
        a.talk(&id);
        assert_eq!(a.run(), 1);
        assert_eq!(a.free().len(), 3);
        assert_eq!(a.project().len(), 1001);
        assert_eq!(a.project()[1000]["id"], json!(id));
        // Two lists at the cut: which one it was is not known.
        let a = Account::new(1000, 1000, &[]);
        a.talk(&id);
        assert_eq!(a.run(), 1);
        assert_eq!((a.free().len(), a.project().len()), (1001, 1000));
    }

    #[test]
    fn a_deleted_chat_never_comes_back() {
        let id = format!("{MADE}-abc123");
        let a = Account::new(1000, 0, std::slice::from_ref(&id));
        a.talk(&id);
        assert_eq!(a.run(), 0);
        // Older than the rule that a delete always leaves a tombstone.
        let a = Account::new(1000, 0, &[]);
        a.talk(&format!("{EARLY}-abc123"));
        assert_eq!(a.run(), 0);
        assert!(a.is_done());
        // The tombstones were cut themselves, so a missing one says nothing.
        let gone: Vec<String> = (0..5000).map(|i| format!("gone-{i}")).collect();
        let a = Account::new(1000, 0, &gone);
        a.talk(&id);
        assert_eq!(a.run(), 0);
        assert_eq!(a.free().len(), 1000);
        assert!(a.dir.join(format!("history-{id}.json")).exists());
    }

    #[test]
    fn an_account_that_never_reached_the_cut_is_left_alone() {
        let id = format!("{MADE}-abc123");
        let a = Account::new(998, 0, &["gone".into()]);
        a.talk(&id);
        assert_eq!(a.run(), 0);
        assert_eq!(a.free().len(), 998);
        assert!(a.is_done());
        // One more delete, and the list may have stood at the cut before it.
        let a = Account::new(998, 0, &["gone".into(), "gone-2".into()]);
        a.talk(&id);
        assert_eq!(a.run(), 1);
    }

    #[test]
    fn only_a_persons_finished_chat_is_listed() {
        let a = Account::new(1000, 0, &[]);
        a.transcript(&format!("{MADE}-empty1"), json!([]));
        a.talk("specialist-chat-1");
        a.talk("f7");
        assert_eq!(a.run(), 0);
        assert_eq!(a.free().len(), 1000);
        // A chat just started waits, and so does the note that this is done.
        let a = Account::new(1000, 0, &[]);
        let id = format!("{MADE}-abc123");
        a.put(
            &format!("history-{id}.json"),
            &json!({"history": [{"role": "user", "content": "q"}]}),
        );
        assert_eq!(a.run(), 0);
        assert!(!a.is_done());
    }

    #[test]
    fn a_list_that_cannot_be_read_restores_nothing() {
        for (file, text) in [
            (FREE_CHATS_FILE, "[{\"id\":"),
            (store::PROJECTS_FILE, "{\"projects\":"),
        ] {
            let a = Account::new(1000, 1000, &[]);
            a.talk(&format!("{MADE}-abc123"));
            std::fs::write(a.dir.join(file), text).unwrap();
            assert_eq!(a.run(), 0);
            assert!(!a.is_done());
            assert_eq!(std::fs::read_to_string(a.dir.join(file)).unwrap(), text);
        }
    }
}
