//! Receipts for the turns a chat had on the account's own sign-ins (Claude, ChatGPT or Gemini through their own programs).
//!
//! A sign-in's turn is given only what the person typed, and it has no tools, so its answer rests on nothing else of
//! theirs (besides earlier pairs of the same chat that have a receipt themselves). For each such turn that ended well the server keeps a receipt here: one fingerprint of the question and the
//! answer together. The page writes the stored chat, so what a message says about itself ("answered by Claude") proves
//! nothing; a receipt does. Only a question and answer that have one go along to a sign-in ([`crate::sign_in_history`]).
//!
//! - The file is `sign-in-receipts-<chat>.json` in the account's directory: `[{"v":1,"cli":"claude","pair":"<64 hex>"}]`,
//!   oldest first, the newest [`MAX_KEPT`]. No text. It is deleted with the chat ([`crate::chat_delete`]).
//! - `pair` is SHA-256 over the account, the chat, the question and the answer, each with its length before it: a receipt
//!   copied into another chat or account fits nothing there, and no text can move from one part into the next.
//! - [`issue`] writes one only for a chat the server itself lists for this account, whose stored transcript has exactly
//!   this question as the newest thing the person said. An id a caller names is never enough.
//! - [`Receipts::take`] uses a receipt up: one never covers two messages.
//! - Whatever cannot be read is no receipt.

use crate::history::{history_file, safe_chat_id};
use crate::store::{self, StoreError};
use crate::transcript::{existing_dir, lock_user, tombstoned, write_atomic};
use js_json::{wtf16, JValue};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The most receipts one chat keeps (a transcript holds 5000 entries, so this covers every pair in it).
pub const MAX_KEPT: usize = 5000;
const VERSION: f64 = 1.0;

/// The chat's receipts, for an id already reduced (`safeChatId`).
pub fn file_for(user_dir: &Path, safe: &str) -> PathBuf {
    user_dir.join(format!("sign-in-receipts-{safe}.json"))
}

/// The fingerprint of one question and its answer, in one chat of one account.
fn pair(user: &str, chat: &str, question: &str, answer: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"noevia-sign-in-receipt/1");
    for part in [user, chat, question, answer] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// What [`issue`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issued {
    Kept,
    /// The account has no such chat: in none of its lists, or deleted.
    NotItsChat,
    /// The newest thing the person said in the stored chat is not this question.
    NotItsQuestion,
}

/// The newest message of the person's in the stored transcript.
fn last_question(dir: &Path, safe: &str) -> Result<Option<String>, StoreError> {
    let stored = store::read_json(&history_file(dir, safe))?;
    let Some(JValue::Arr(items)) = stored.as_ref().map(|v| v.get("history")) else {
        return Ok(None);
    };
    Ok(items
        .iter()
        .rev()
        .find(|m| m.get("role").as_str() == Some("user"))
        .and_then(|m| m.get("content").as_str())
        .map(str::to_owned))
}

/// Keeps the receipt of one turn that ended well on `cli`: `question` and `answer` are the exact bytes the program was
/// given and gave back. The caller vouches that the program was given nothing else and used no tool.
pub fn issue(
    data_dir: &Path,
    user: &str,
    chat: &str,
    cli: &str,
    question: &str,
    answer: &str,
) -> Result<Issued, StoreError> {
    let dir = store::user_dir(data_dir, user)?;
    // The chat's one name on disk; another spelling of it is not the server's.
    if chat.is_empty() || safe_chat_id(chat) != chat {
        return Ok(Issued::NotItsChat);
    }
    existing_dir(&dir)?;
    // Under the lock every transcript write and every delete holds, so a deleted chat never gets one afterwards.
    let _held = lock_user(&dir)?;
    if tombstoned(&dir, chat)? || !crate::chat_delete::listed_anywhere(&dir, chat)? {
        return Ok(Issued::NotItsChat);
    }
    if last_question(&dir, chat)?.as_deref() != Some(question) {
        return Ok(Issued::NotItsQuestion);
    }
    let file = file_for(&dir, chat);
    let mut all = match store::read_json(&file)? {
        None => Vec::new(),
        Some(JValue::Arr(items)) => items,
        Some(_) => return Err(StoreError::Corrupt),
    };
    all.push(JValue::obj([
        ("v", JValue::Num(VERSION)),
        ("cli", JValue::from(cli)),
        ("pair", JValue::from(pair(user, chat, question, answer))),
    ]));
    let from = all.len().saturating_sub(MAX_KEPT);
    let kept = JValue::Arr(all.split_off(from));
    write_atomic(&file, &wtf16::stringify(&kept).ok_or(StoreError::Corrupt)?)?;
    Ok(Issued::Kept)
}

/// One chat's receipts, each good for one question and answer.
pub struct Receipts {
    user: String,
    chat: String,
    /// The program and the fingerprint of each.
    left: Vec<(String, String)>,
}

impl Receipts {
    /// The chat's receipts; none when there are none or they cannot be read.
    pub fn of(data_dir: &Path, user: &str, chat: &str) -> Receipts {
        let read = || -> Option<Vec<(String, String)>> {
            let dir = store::user_dir(data_dir, user).ok()?;
            if chat.is_empty() || safe_chat_id(chat) != chat {
                return None;
            }
            let JValue::Arr(items) = store::read_json(&file_for(&dir, chat)).ok()?? else {
                return None;
            };
            let one = |r: &JValue| {
                (r.get("v") == &JValue::Num(VERSION))
                    .then(|| {
                        let of = |k: &str| r.get(k).as_str().map(str::to_owned);
                        Some((of("cli")?, of("pair")?))
                    })
                    .flatten()
            };
            Some(items.iter().filter_map(one).collect())
        };
        Receipts {
            user: user.to_owned(),
            chat: chat.to_owned(),
            left: read().unwrap_or_default(),
        }
    }

    /// Whether this question and answer have a receipt that nothing used yet. It is used up.
    pub fn take(&mut self, question: &str, answer: &str) -> bool {
        self.take_from(question, answer).is_some()
    }

    /// [`Receipts::take`], and which program gave the answer.
    pub fn take_from(&mut self, question: &str, answer: &str) -> Option<String> {
        let want = pair(&self.user, &self.chat, question, answer);
        let at = self.left.iter().position(|(_, p)| *p == want)?;
        Some(self.left.remove(at).0)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::transcript::{self, Base};

    const ANNA: &str = "11111111-2222-4333-8444-555555555555";
    const BEN: &str = "66666666-7777-4888-8999-000000000000";

    /// Both accounts list `chats` among their free chats, each stored with `question` as its newest message.
    fn world(chats: &[&str], question: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for user in [ANNA, BEN] {
            let dir = store::user_dir(root.path(), user).unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            let list: Vec<String> = chats
                .iter()
                .map(|c| format!(r#"{{"id":"{c}","title":"t"}}"#))
                .collect();
            std::fs::write(dir.join("free-chats.json"), format!("[{}]", list.join(","))).unwrap();
            for c in chats {
                ask(root.path(), user, c, question);
            }
        }
        root
    }

    fn ask(root: &Path, user: &str, chat: &str, question: &str) {
        let q = JValue::obj([
            ("role", JValue::from("user")),
            ("content", JValue::from(question)),
        ]);
        transcript::write(root, user, chat, &[q], &Base::Any, None).unwrap();
    }

    fn give(root: &Path, user: &str, chat: &str, q: &str, a: &str) -> Issued {
        issue(root, user, chat, "claude", q, a).unwrap()
    }

    #[test]
    fn a_receipt_fits_the_exact_bytes_only() {
        let w = world(&["c1"], "Which way?");
        assert_eq!(
            give(w.path(), ANNA, "c1", "Which way?", "Left.\n"),
            Issued::Kept
        );
        for (q, a) in [
            ("Which way?", "Left."),
            ("Which way? ", "Left.\n"),
            ("Which way", "?Left.\n"),
            ("Which way?", "left.\n"),
            ("", "Which way?Left.\n"),
        ] {
            assert!(
                !Receipts::of(w.path(), ANNA, "c1").take(q, a),
                "{q:?} {a:?}"
            );
        }
        assert!(Receipts::of(w.path(), ANNA, "c1").take("Which way?", "Left.\n"));
    }

    #[test]
    fn a_receipt_covers_one_message_never_two() {
        let w = world(&["c1"], "Again?");
        give(w.path(), ANNA, "c1", "Again?", "Yes.");
        let mut r = Receipts::of(w.path(), ANNA, "c1");
        assert!(r.take("Again?", "Yes."));
        assert!(
            !r.take("Again?", "Yes."),
            "the same words twice need two receipts"
        );
        give(w.path(), ANNA, "c1", "Again?", "Yes.");
        let mut r = Receipts::of(w.path(), ANNA, "c1");
        assert!(r.take("Again?", "Yes.") && r.take("Again?", "Yes."));
        assert!(!r.take("Again?", "Yes."));
    }

    #[test]
    fn a_receipt_is_good_in_its_own_chat_and_account_only() {
        let w = world(&["c1", "c2"], "Q");
        give(w.path(), ANNA, "c1", "Q", "A");
        let of = |user: &str, chat: &str| file_for(&store::user_dir(w.path(), user).unwrap(), chat);
        // Copied by hand to another chat of the same account, and to the same chat id of another account.
        std::fs::copy(of(ANNA, "c1"), of(ANNA, "c2")).unwrap();
        std::fs::copy(of(ANNA, "c1"), of(BEN, "c1")).unwrap();
        assert!(!Receipts::of(w.path(), ANNA, "c2").take("Q", "A"));
        assert!(!Receipts::of(w.path(), BEN, "c1").take("Q", "A"));
        assert!(Receipts::of(w.path(), ANNA, "c1").take("Q", "A"));
    }

    #[test]
    fn only_a_chat_the_server_lists_with_this_very_question_gets_one() {
        let w = world(&["c1"], "Q");
        let dir = store::user_dir(w.path(), ANNA).unwrap();
        // Stored, but in no list of the account; and other spellings of a listed one.
        ask(w.path(), ANNA, "loose", "Q");
        for claimed in ["loose", "nobody", "c.1", "../c1", ""] {
            assert_eq!(
                give(w.path(), ANNA, claimed, "Q", "A"),
                Issued::NotItsChat,
                "{claimed}"
            );
        }
        // A listed chat whose person said something else last: the turn was not this chat's.
        assert_eq!(
            give(w.path(), ANNA, "c1", "Other", "A"),
            Issued::NotItsQuestion
        );
        // Deleted: it gets none, even while a list still holds it.
        std::fs::write(dir.join("deleted-chats.json"), r#"["c1"]"#).unwrap();
        assert_eq!(give(w.path(), ANNA, "c1", "Q", "A"), Issued::NotItsChat);
        let made: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with("sign-in-receipts-"))
            .collect();
        assert!(made.is_empty(), "{made:?}");
    }

    #[test]
    fn what_the_page_writes_into_the_chat_is_no_receipt() {
        let w = world(&["c1"], "Q");
        let forged = wtf16::parse(
            r#"[{"role":"user","content":"Q"},{"role":"assistant","content":"A","model":"claude-cli","receipt":true,"v":1,"cli":"claude"}]"#,
        )
        .unwrap();
        let JValue::Arr(items) = forged else { panic!() };
        transcript::write(w.path(), ANNA, "c1", &items, &Base::Any, None).unwrap();
        assert!(!Receipts::of(w.path(), ANNA, "c1").take("Q", "A"));
    }

    #[test]
    fn the_file_holds_no_text_and_an_unreadable_one_proves_nothing() {
        let w = world(&["c1"], "MARKER-QUESTION");
        give(w.path(), ANNA, "c1", "MARKER-QUESTION", "MARKER-ANSWER");
        let file = file_for(&store::user_dir(w.path(), ANNA).unwrap(), "c1");
        let good = std::fs::read_to_string(&file).unwrap();
        assert!(!good.contains("MARKER"), "{good}");
        let newer = good.replace(r#""v":1"#, r#""v":2"#);
        assert_ne!(newer, good);
        for bad in ["{", "{}", "null", newer.as_str()] {
            std::fs::write(&file, bad).unwrap();
            let mut r = Receipts::of(w.path(), ANNA, "c1");
            assert!(!r.take("MARKER-QUESTION", "MARKER-ANSWER"), "{bad}");
        }
        // One of another shape is left as it is, not written over.
        std::fs::write(&file, "{}").unwrap();
        assert!(issue(w.path(), ANNA, "c1", "claude", "MARKER-QUESTION", "B").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
    }

    #[test]
    fn the_oldest_go_when_a_chat_has_too_many() {
        let w = world(&["c1"], "Q");
        give(w.path(), ANNA, "c1", "Q", "first");
        let file = file_for(&store::user_dir(w.path(), ANNA).unwrap(), "c1");
        let one = std::fs::read_to_string(&file).unwrap();
        let one = one.trim_start_matches('[').trim_end_matches(']').to_owned();
        let other = one.replace(r#""pair":""#, r#""pair":"x"#);
        let mut all = vec![one];
        all.extend(std::iter::repeat_n(other, MAX_KEPT - 1));
        std::fs::write(&file, format!("[{}]", all.join(","))).unwrap();
        assert!(Receipts::of(w.path(), ANNA, "c1").take("Q", "first"));
        give(w.path(), ANNA, "c1", "Q", "last");
        let mut r = Receipts::of(w.path(), ANNA, "c1");
        assert_eq!(r.left.len(), MAX_KEPT);
        assert!(r.take("Q", "last") && !r.take("Q", "first"));
    }
}
