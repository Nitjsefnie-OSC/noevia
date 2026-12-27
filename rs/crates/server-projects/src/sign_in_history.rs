//! What of a chat may go along with its next message to one of the account's sign-ins: the earlier questions and answers
//! that have a receipt ([`crate::sign_in_receipts`]), nothing else.
//!
//! - Everything is read from the server's own files, in one step under the lock every transcript write and delete holds:
//!   the chat's lists, its stored messages, its receipts, and the caller's word on whether it is a Diary chat (asked with
//!   the messages that were just read). A caller can only name the chat.
//! - A chat in no list of the account, a deleted one, or one whose newest question is not the message being sent has no
//!   history: [`State::Alone`]. One that used the Diary or stands in its project: [`State::Diary`]. One that could not be
//!   looked at as a whole: [`State::Unchecked`]. With the last two the message must not go either.
//! - One receipt per pair ([`Receipts::take`]); a pair without one stays here, whatever the page says about it.
//! - The newest pairs that fit into [`MAX_BYTES`] go; none is cut and none is skipped to make room for an older one.

use crate::history::{history_file, safe_chat_id};
use crate::sign_in_receipts::Receipts;
use crate::store::{self, StoreError};
use crate::transcript::{existing_dir, lock_user, tombstoned};
use js_json::JValue;
use std::path::Path;

/// The most text of earlier messages that goes along, bytes.
pub const MAX_BYTES: usize = 48 * 1024;

/// One earlier question with its answer, and the program that gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub question: String,
    pub answer: String,
    pub cli: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Earlier messages may go along (there may be none).
    Ok,
    /// Only the new message goes: this is not a chat of the account the server knows, or it is not at this message.
    Alone,
    /// A chat that used the Diary or stands in its project: nothing goes.
    Diary,
    /// It could not be looked at as a whole (a file that cannot be read, or others writing in the account's chats for longer
    /// than a reader waits), so nobody knows: nothing goes, and it is not called a Diary chat.
    Unchecked,
}

/// What goes along, and in numbers what does not. A pair is a question with its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Earlier {
    pub state: State,
    /// Oldest first.
    pub pairs: Vec<Pair>,
    /// The questions before the new message.
    pub total: usize,
    /// Pairs with a receipt that did not fit.
    pub too_old: usize,
}

impl Earlier {
    fn none(state: State) -> Earlier {
        Earlier {
            state,
            pairs: Vec::new(),
            total: 0,
            too_old: 0,
        }
    }

    /// Questions that stay here because nothing proves where their answer came from.
    pub fn unproven(&self) -> usize {
        self.total
            .saturating_sub(self.pairs.len())
            .saturating_sub(self.too_old)
    }
}

/// The ids of the projects that list the chat, and whether any list does.
fn homes(dir: &Path, chat: &str) -> Result<(bool, Vec<String>), StoreError> {
    let holds = |list: &JValue| matches!(list, JValue::Arr(items) if items.iter().any(|c| c.get("id").as_str() == Some(chat)));
    let free = store::read_json(&dir.join("free-chats.json"))?.is_some_and(|l| holds(&l));
    let projects: Vec<String> = store::read(dir)?
        .iter()
        .filter(|p| holds(p.get("chats")))
        // A project without a readable id is none the caller can clear.
        .map(|p| p.get("id").as_str().unwrap_or_default().to_owned())
        .collect();
    Ok((free || !projects.is_empty(), projects))
}

/// What may go along with the chat's next message. `now` is the message being sent; `None` asks before one is written.
/// `diary_project` says whether a project id is the Diary's, `diary_chat` whether the chat with these stored messages ever
/// used it (its mark and archive included); it must not take the account's transcript lock.
pub fn read(
    data_dir: &Path,
    user: &str,
    chat: &str,
    now: Option<&str>,
    diary_project: &dyn Fn(&str) -> bool,
    diary_chat: &dyn Fn(&JValue) -> Option<bool>,
) -> Earlier {
    if chat.is_empty() || safe_chat_id(chat) != chat {
        return Earlier::none(State::Alone);
    }
    locked(data_dir, user, chat, now, diary_project, diary_chat)
        .unwrap_or_else(|_| Earlier::none(State::Unchecked))
}

fn locked(
    data_dir: &Path,
    user: &str,
    chat: &str,
    now: Option<&str>,
    diary_project: &dyn Fn(&str) -> bool,
    diary_chat: &dyn Fn(&JValue) -> Option<bool>,
) -> Result<Earlier, StoreError> {
    let dir = store::user_dir(data_dir, user)?;
    existing_dir(&dir)?;
    let _held = lock_user(&dir)?;
    let file = history_file(&dir, chat);
    let stored = match store::read_json(&file)? {
        Some(v) => v.get("history").clone(),
        // `None` is also a file that is no JSON.
        None if file.try_exists().map_err(StoreError::Io)? => return Err(StoreError::Corrupt),
        None => JValue::Undefined,
    };
    // Asked with what was just read, so no message goes along that this answer did not cover.
    match diary_chat(&stored) {
        Some(false) => {}
        Some(true) => return Ok(Earlier::none(State::Diary)),
        None => return Ok(Earlier::none(State::Unchecked)),
    }
    let (listed, projects) = homes(&dir, chat)?;
    if projects.iter().any(|p| diary_project(p)) {
        return Ok(Earlier::none(State::Diary));
    }
    if projects.iter().any(String::is_empty) {
        return Ok(Earlier::none(State::Unchecked));
    }
    if !listed || tombstoned(&dir, chat)? {
        return Ok(Earlier::none(State::Alone));
    }
    let JValue::Arr(messages) = &stored else {
        return Ok(Earlier::none(State::Alone));
    };
    let asked = |m: &JValue| m.get("role").as_str() == Some("user");
    let before = match now {
        None => messages.as_slice(),
        Some(text) => match messages.iter().rposition(asked) {
            Some(at) if messages.get(at).and_then(|m| m.get("content").as_str()) == Some(text) => {
                messages.get(..at).unwrap_or_default()
            }
            _ => return Ok(Earlier::none(State::Alone)),
        },
    };
    let mut receipts = Receipts::of(data_dir, user, chat);
    let total = before.iter().filter(|m| asked(m)).count();
    let mut proven: Vec<Pair> = Vec::new();
    for two in before.windows(2) {
        let [q, a] = two else { continue };
        if !asked(q) || a.get("role").as_str() != Some("assistant") {
            continue;
        }
        let (Some(question), Some(answer)) = (q.get("content").as_str(), a.get("content").as_str())
        else {
            continue;
        };
        if let Some(cli) = receipts.take_from(question, answer) {
            proven.push(Pair {
                question: question.to_owned(),
                answer: answer.to_owned(),
                cli,
            });
        }
    }
    let mut room = MAX_BYTES;
    let fit = proven
        .iter()
        .rev()
        .take_while(|p| {
            let size = p.question.len().saturating_add(p.answer.len());
            let fits = size <= room;
            room = room.saturating_sub(size);
            fits
        })
        .count();
    let too_old = proven.len().saturating_sub(fit);
    Ok(Earlier {
        state: State::Ok,
        pairs: proven.split_off(too_old),
        total,
        too_old,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::sign_in_receipts::{file_for, issue, Issued};

    const ANNA: &str = "11111111-2222-4333-8444-555555555555";

    struct Chat {
        root: tempfile::TempDir,
        messages: Vec<(String, String)>,
    }

    impl Chat {
        /// An account with one listed chat, `c1`, among its free chats (or in `project`).
        fn new(project: Option<&str>) -> Chat {
            let root = tempfile::tempdir().unwrap();
            let dir = store::user_dir(root.path(), ANNA).unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            let list = r#"[{"id":"c1","title":"t"}]"#;
            match project {
                None => std::fs::write(dir.join("free-chats.json"), list).unwrap(),
                Some(id) => std::fs::write(
                    dir.join("projects.json"),
                    format!(r#"{{"projects":[{{"id":"{id}","name":"p","chats":{list}}}]}}"#),
                )
                .unwrap(),
            }
            Chat {
                root,
                messages: Vec::new(),
            }
        }

        fn dir(&self) -> std::path::PathBuf {
            store::user_dir(self.root.path(), ANNA).unwrap()
        }

        fn store(&self) {
            let items = self.messages.iter().map(|(role, text)| {
                JValue::obj([
                    ("role", JValue::from(role.as_str())),
                    ("content", JValue::from(text.as_str())),
                ])
            });
            let v = JValue::obj([("history", JValue::Arr(items.collect()))]);
            std::fs::write(
                history_file(&self.dir(), "c1"),
                js_json::wtf16::stringify(&v).unwrap(),
            )
            .unwrap();
        }

        fn say(&mut self, role: &str, text: &str) {
            self.messages.push((role.into(), text.into()));
            self.store();
        }

        /// A turn on a sign-in, as the server sees it: the question stored, the receipt written, the answer stored.
        fn turn(&mut self, cli: &str, q: &str, a: &str) {
            self.say("user", q);
            assert_eq!(
                issue(self.root.path(), ANNA, "c1", cli, q, a).unwrap(),
                Issued::Kept
            );
            self.say("assistant", a);
        }

        fn read(&self, now: Option<&str>) -> Earlier {
            read(
                self.root.path(),
                ANNA,
                "c1",
                now,
                &|p| p == "diary",
                &|_| Some(false),
            )
        }
    }

    fn texts(e: &Earlier) -> Vec<(&str, &str, &str)> {
        e.pairs
            .iter()
            .map(|p| (p.cli.as_str(), p.question.as_str(), p.answer.as_str()))
            .collect()
    }

    #[test]
    fn pairs_with_a_receipt_go_along_in_order_whichever_sign_in_answered() {
        let mut c = Chat::new(None);
        c.turn("claude", "One?", "1");
        c.turn("codex", "Two?", "2");
        c.say("user", "Three?");
        let e = c.read(Some("Three?"));
        assert_eq!(e.state, State::Ok);
        assert_eq!(texts(&e), [("claude", "One?", "1"), ("codex", "Two?", "2")]);
        assert_eq!((e.total, e.too_old, e.unproven()), (2, 0, 0));
    }

    #[test]
    fn a_home_answer_and_whatever_else_has_no_receipt_stays() {
        let mut c = Chat::new(None);
        c.turn("claude", "One?", "1");
        c.say("user", "Who am I?");
        c.say("assistant", "HOME: from your memories");
        c.say("user", "Stopped?");
        c.turn("claude", "Two?", "2");
        c.say("user", "Now");
        let e = c.read(Some("Now"));
        assert_eq!(
            texts(&e),
            [("claude", "One?", "1"), ("claude", "Two?", "2")]
        );
        assert_eq!((e.total, e.unproven()), (4, 2));
    }

    #[test]
    fn the_same_words_twice_need_two_receipts() {
        let mut c = Chat::new(None);
        c.turn("claude", "Again?", "Yes.");
        c.say("user", "Again?");
        c.say("assistant", "Yes.");
        c.say("user", "Now");
        assert_eq!(c.read(Some("Now")).pairs.len(), 1);
    }

    #[test]
    fn an_edited_answer_or_question_does_not_go() {
        let mut c = Chat::new(None);
        c.turn("claude", "One?", "1");
        c.messages[1].1 = "1, and your Diary says".into();
        c.say("user", "Now");
        let e = c.read(Some("Now"));
        assert!(e.pairs.is_empty());
        assert_eq!((e.state, e.unproven()), (State::Ok, 1));
    }

    #[test]
    fn the_newest_go_first_and_none_is_cut_or_skipped() {
        let mut c = Chat::new(None);
        c.turn("claude", "small and old", "x");
        c.turn("claude", "big", &"b".repeat(MAX_BYTES - 10));
        c.turn("claude", "newest", "n");
        c.say("user", "Now");
        let e = c.read(Some("Now"));
        // "big" fits (its own 3 bytes and "newest" + "n" use the ten that were left), the old one no longer does.
        assert_eq!(
            e.pairs
                .iter()
                .map(|p| p.question.as_str())
                .collect::<Vec<_>>(),
            ["big", "newest"]
        );
        assert_eq!((e.total, e.too_old), (3, 1));
        c.messages.pop();
        c.turn("claude", "one more", "m");
        c.say("user", "Now");
        let e = c.read(Some("Now"));
        assert_eq!(
            e.pairs
                .iter()
                .map(|p| p.question.as_str())
                .collect::<Vec<_>>(),
            ["newest", "one more"],
            "the small old one is not sent around the gap"
        );
        assert_eq!(e.too_old, 2);
    }

    #[test]
    fn no_history_for_a_chat_that_is_not_the_accounts_or_not_at_this_message() {
        let mut c = Chat::new(None);
        c.turn("claude", "One?", "1");
        c.say("user", "Now");
        assert_eq!(c.read(Some("Something else")), Earlier::none(State::Alone));
        let other = |chat: &str| {
            read(c.root.path(), ANNA, chat, Some("Now"), &|_| false, &|_| {
                Some(false)
            })
        };
        assert_eq!(other("c2"), Earlier::none(State::Alone));
        assert_eq!(other(""), Earlier::none(State::Alone));
        assert_eq!(other("../c1"), Earlier::none(State::Alone));
        std::fs::write(c.dir().join("free-chats.json"), "[]").unwrap();
        assert_eq!(c.read(Some("Now")), Earlier::none(State::Alone));
    }

    #[test]
    fn a_deleted_chat_has_none() {
        let mut c = Chat::new(None);
        c.turn("claude", "One?", "1");
        c.say("user", "Now");
        std::fs::write(c.dir().join("deleted-chats.json"), r#"["c1"]"#).unwrap();
        assert_eq!(c.read(Some("Now")), Earlier::none(State::Alone));
    }

    #[test]
    fn a_diary_project_a_diary_chat_and_an_unreadable_one_send_nothing_and_only_the_first_two_are_called_diary(
    ) {
        let mut c = Chat::new(Some("diary"));
        c.turn("claude", "One?", "1");
        c.say("user", "Now");
        assert_eq!(c.read(Some("Now")), Earlier::none(State::Diary));

        let mut c = Chat::new(Some("work"));
        c.turn("claude", "One?", "1");
        c.say("user", "Now");
        assert_eq!(
            c.read(Some("Now")).pairs.len(),
            1,
            "another project is fine"
        );
        // The question is asked with the messages that would go.
        let seen = std::cell::RefCell::new(String::new());
        let e = read(c.root.path(), ANNA, "c1", Some("Now"), &|_| false, &|h| {
            *seen.borrow_mut() = js_json::wtf16::stringify(h).unwrap();
            Some(true)
        });
        assert_eq!(e, Earlier::none(State::Diary));
        assert!(seen.borrow().contains("One?"));

        std::fs::write(history_file(&c.dir(), "c1"), "{\"history\":[").unwrap();
        assert_eq!(c.read(Some("Now")), Earlier::none(State::Unchecked));
        c.store();
        std::fs::write(c.dir().join("projects.json"), "[{").unwrap();
        assert_eq!(c.read(Some("Now")).state, State::Unchecked);
        // The mark or the archive could not be read.
        std::fs::remove_file(c.dir().join("projects.json")).unwrap();
        let e = read(c.root.path(), ANNA, "c1", Some("Now"), &|_| false, &|_| {
            None
        });
        assert_eq!(e, Earlier::none(State::Unchecked));
    }

    #[test]
    fn a_chat_somebody_else_is_writing_is_unchecked_not_a_diary_chat() {
        let mut c = Chat::new(None);
        c.turn("claude", "One?", "1");
        c.say("user", "Now");
        let held = lock_user(&c.dir()).unwrap();
        assert_eq!(c.read(Some("Now")), Earlier::none(State::Unchecked));
        drop(held);
        assert_eq!(c.read(Some("Now")).pairs.len(), 1);
    }

    #[test]
    fn unreadable_receipts_are_none() {
        let mut c = Chat::new(None);
        c.turn("claude", "One?", "1");
        c.say("user", "Now");
        std::fs::write(file_for(&c.dir(), "c1"), "[{").unwrap();
        let e = c.read(Some("Now"));
        assert_eq!((e.state, e.pairs.len(), e.unproven()), (State::Ok, 0, 1));
    }

    #[test]
    fn before_a_message_is_written_the_whole_chat_counts() {
        let mut c = Chat::new(None);
        c.turn("claude", "One?", "1");
        let e = c.read(None);
        assert_eq!((e.pairs.len(), e.total), (1, 1));
    }
}
