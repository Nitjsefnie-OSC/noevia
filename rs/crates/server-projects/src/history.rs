//! A chat's transcript as the client loads and saves it: core routes/chat-lists.cjs `GET` and
//! `POST /api/chats/{chatId}/history`, with the store reads it makes (projects.cjs `readHistory`,
//! chat-partial.cjs `partialFor`), answer for answer. Moved from Node for sbstndalton/noevia#1071
//! (`GET` slice 2, a read that takes no lock; `POST` slice 5, a save through [`crate::transcript`],
//! the file's only writer). See [`post`] for the save.
//!
//! - The chat id from the URL is percent-decoded as `decodeURIComponent` (a malformed escape is
//!   400 `invalid chat id`, core http.cjs `decodePathPart`, #812), then reduced to `[A-Za-z0-9_-]`
//!   (chat-lists.cjs `safeChatId`); an id that reduces to nothing is 400 `invalid chat id` too.
//! - `history` is `JSON.parse(history-<id>.json).history || []` from the user's directory: `[]`
//!   when the file is missing or not JSON, or its `history` is missing or falsy; any other value is
//!   served as stored (Node does not check it is an array).
//! - `revision` is the sha256 hex of `JSON.stringify(history)`, byte for byte, because Node's
//!   `POST` compares a save's `baseRevision` with the revision it computes the same way.
//! - `partial` (#1507) is the chat's saved partial reply (`chat-partials/<sha256 of id>.json`)
//!   without its internal `running` marker, present only when it is a plain object and the reply
//!   that wrote it is not still running ([`partial::state`]).
//! - `archived` (sbstndalton/noevia#4499, not in Node) is how many of the chat's oldest messages were
//!   moved to its archive file, present only when some were. Only the number: no text of theirs.
//!
//! Fixed against Node:
//! - Node hid a partial while a reply ran for the same chat id in its own memory, a set shared by
//!   every account and cleared by the first of two concurrent replies to end
//!   (sbstndalton/noevia#2144). Here the partial file itself says which start wrote it, and the file
//!   is per account, so another account's reply never hides it and a second running reply keeps it
//!   hidden.
//! - A deleted (tombstoned) chat answers exactly like one that never existed, `{ history: [] }`
//!   with no `partial`, as the context meter does (#554); Node served whatever a late writer or a
//!   delete that could not remove the files had left (sbstndalton/noevia#2147).
//!
//! Stricter than Node, as a refusal: a transcript or tombstone list this port cannot hold (a
//! character or nesting the lossless reader refuses, see [`store::read_json`]) is 422 with a reason
//! the client can show, on read and on save, and the file is never overwritten from here
//! (sbstndalton/noevia#2156). Such a partial is left out instead, as if still running, so the
//! transcript itself stays readable.

use crate::chats::TOMBSTONES_FILE;
use crate::js;
use crate::partial::{self, State};
use crate::store;
use crate::{Ctx, Reply};
use js_json::wtf16;
use js_json::JValue;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// chat-lists.cjs `safeChatId`: the id reduced to `[A-Za-z0-9_-]`.
pub(crate) fn safe_chat_id(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect()
}

/// workspace.cjs `historyPath(id)` for an id already reduced by [`safe_chat_id`].
pub fn history_file(dir: &Path, safe_id: &str) -> PathBuf {
    dir.join(format!("history-{safe_id}.json"))
}

/// The chat's archive, next to its transcript: the oldest entries the size and entry caps moved out of
/// the transcript, one compact JSON entry a line, oldest first ([`crate::transcript`], #763,
/// sbstndalton/noevia#4507). The history route answers only how many there are ([`archived_count`]); the
/// person's exports hold them; removed with the chat.
pub fn archive_file(dir: &Path, safe_id: &str) -> PathBuf {
    dir.join(format!("history-{safe_id}.archive.jsonl"))
}

/// How many messages the chat's archive holds (sbstndalton/noevia#4499). Counted as different lines:
/// before that change a page still showing messages it had already archived sent them again with its next save,
/// and each such save archived them once more. No archive, or one that cannot be read, is 0.
fn archived_count(dir: &Path, safe_id: &str) -> usize {
    use std::io::BufRead;
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(archive_file(dir, safe_id))
    else {
        return 0;
    };
    let mut lines = std::io::BufReader::with_capacity(256 * 1024, file);
    let mut seen = std::collections::HashSet::new();
    // A chunk at a time, so a message of many MiB is never held whole.
    let mut line = Sha256::new();
    let mut empty = true;
    loop {
        let Ok(chunk) = lines.fill_buf() else {
            return 0;
        };
        if chunk.is_empty() {
            return seen.len();
        }
        let end = chunk.iter().position(|b| *b == b'\n');
        let text = chunk.get(..end.unwrap_or(chunk.len())).unwrap_or(chunk);
        empty &= text.is_empty();
        line.update(text);
        let used = end.map_or(chunk.len(), |at| at + 1);
        lines.consume(used);
        if end.is_some() {
            let done = line.finalize_reset();
            if !empty {
                seen.insert(done);
            }
            empty = true;
        }
    }
}

/// The revision Node's history routes answer: sha256 hex of `JSON.stringify(history)`.
pub fn revision_of(history: &JValue) -> Option<String> {
    let text = wtf16::stringify(history)?;
    Some(
        Sha256::digest(text.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// projects.cjs `readHistory`: `.history || []` of the parsed file, `[]` on any failure.
fn read_history(dir: &Path, safe_id: &str) -> Result<JValue, store::StoreError> {
    let stored = match store::read_json(&history_file(dir, safe_id))? {
        Some(v @ JValue::Obj(_)) => v.get("history").clone(),
        // `null.history` throws (caught: []); a primitive or an array has no `history`.
        _ => JValue::Undefined,
    };
    Ok(if stored.truthy() {
        stored
    } else {
        JValue::Arr(Vec::new())
    })
}

/// chat-partial.cjs `partialFor`, with the running check made from the file's marker.
fn offered_partial(dir: &Path, safe_id: &str, start_id: &str) -> Option<JValue> {
    let saved = store::read_json(&partial::file_for(dir, safe_id)).ok()??;
    match partial::state(&saved, start_id) {
        State::Running => None,
        State::Interrupted => partial::offered(saved),
    }
}

fn answer(history: JValue, partial: Option<JValue>, archived: usize) -> Reply {
    let Some(revision) = revision_of(&history) else {
        return Reply::internal();
    };
    let mut items = vec![
        ("history".to_string(), history),
        ("revision".to_string(), JValue::Str(revision)),
    ];
    if let Some(p) = partial {
        items.push(("partial".to_string(), p));
    }
    if archived > 0 {
        items.push(("archived".to_string(), JValue::Num(archived as f64)));
    }
    match wtf16::stringify(&JValue::Obj(items)) {
        Some(text) => Reply::json(200, text),
        None => Reply::internal(),
    }
}

/// GET /api/chats/{chatId}/history; `raw_chat` is the path segment as the URL spelled it and
/// `start_id` this container start's NOEVIA_START_ID (empty when the front runs without Node, so
/// no reply can be running and every saved partial is offered).
pub fn get(ctx: Ctx<'_>, raw_chat: &str, start_id: &str) -> Reply {
    let Some(id) = js::decode_uri_component(raw_chat) else {
        return Reply::error(400, "invalid chat id");
    };
    let safe = safe_chat_id(&id);
    if safe.is_empty() {
        return Reply::error(400, "invalid chat id");
    }
    let Ok(dir) = store::user_dir(ctx.data_dir, ctx.user_id) else {
        return Reply::internal();
    };
    let tombstones = match store::read_json(&dir.join(TOMBSTONES_FILE)) {
        Ok(v) => v,
        Err(e) => return store_failure(&e),
    };
    if let Some(JValue::Arr(ids)) = &tombstones {
        if ids.iter().any(|t| t.as_str() == Some(safe.as_str())) {
            return answer(JValue::Arr(Vec::new()), None, 0);
        }
    }
    let history = match read_history(&dir, &safe) {
        Ok(h) => h,
        Err(e) => return store_failure(&e),
    };
    answer(
        history,
        offered_partial(&dir, &safe, start_id),
        archived_count(&dir, &safe),
    )
}

/// core index.cjs `STORED_HISTORY_BYTES`: the largest save body.
pub const BODY_LIMIT: usize = 32 * 1024 * 1024;

fn deleted() -> Reply {
    Reply::error(410, "This chat was deleted.")
}

/// The 422 reason for a stored transcript this port cannot hold (see
/// [`store::StoreError::Unsupported`]): Node wrote it before the port, so it is not a server fault,
/// and it is never overwritten from here.
pub const UNSUPPORTED_TRANSCRIPT: &str =
    "This chat has content that cannot be opened or saved here.";

fn store_failure(e: &store::StoreError) -> Reply {
    match e {
        store::StoreError::Gone => Reply::error(410, "account no longer exists"),
        // An existing transcript this port cannot hold: a clear reason, not a 500 (noevia#2156).
        store::StoreError::Unsupported => Reply::error(422, UNSUPPORTED_TRANSCRIPT),
        // The same 503 PROJECTS_BUSY with Retry-After: 1 as the other project routes (#1406/#1419).
        store::StoreError::Busy => crate::chats::save_failure(e, ""),
        _ => Reply::internal(),
    }
}

/// The 400 reason for a save body this port cannot hold: a code point above U+10F800, or JSON
/// nested deeper than the reader allows.
const UNSUPPORTED_BODY: &str = "This chat has content that cannot be saved.";

/// POST /api/chats/{chatId}/history: `body` was read up to [`BODY_LIMIT`] (`over` when longer);
/// `start_id` as for [`get`]. Node's answers, in Node's order:
///
/// - a malformed or empty id 400 `invalid chat id`; a tombstoned chat 410 `This chat was deleted.`
///   (checked again under the lock, so a delete landing meanwhile is never undone);
/// - a body over the limit 413 `This chat is too large to save; start a new chat to keep going.`;
/// - not JSON 400 `invalid JSON`; not an object 400 `request body must be a JSON object`;
/// - `baseRevision` (a string) not the transcript's revision: 409 `{ error: "This chat changed on
///   another device.", history, revision }` with the current copy, to merge;
/// - else the last 5,000 entries, sanitised, are saved, older ones go to the chat's archive (413 and nothing
///   saved when that cannot be written): 200 `{ ok: true, revision }`, and the saved
///   partial reply is superseded unless its reply still runs in this start (chat-partial.cjs
///   `supersedePartial`; per account here, see the module).
///
/// Fixed against Node (sbstndalton/noevia#1071 slice 5):
/// - The compare and the write are one hold of the transcript lock: two saves from the same base
///   cannot both succeed (Node read, compared and wrote with nothing held, so the first save was
///   lost without a conflict).
/// - A body whose `history` is not a list is 400 `history must be a list`; Node saved an empty
///   transcript, erasing the chat.
/// - A store failure is answered as one (410 for a removed account, 503 busy, 500), not as Node's
///   400 `invalid JSON`.
/// - A body this port cannot hold (see `UNSUPPORTED_BODY`) is 400 with that reason
///   (sbstndalton/noevia#2156), not a 500.
pub fn post(ctx: Ctx<'_>, raw_chat: &str, body: &[u8], over: bool, start_id: &str) -> Reply {
    post_with(ctx, raw_chat, body, over, start_id, false)
}

/// [`post`], with `cards` saying whether a saved card may keep its spec (the `generativeUi` switch); off, it is text.
pub fn post_with(
    ctx: Ctx<'_>,
    raw_chat: &str,
    body: &[u8],
    over: bool,
    start_id: &str,
    cards: bool,
) -> Reply {
    let Some(id) = js::decode_uri_component(raw_chat) else {
        return Reply::error(400, "invalid chat id");
    };
    let safe = safe_chat_id(&id);
    if safe.is_empty() {
        return Reply::error(400, "invalid chat id");
    }
    let dir = match store::user_dir(ctx.data_dir, ctx.user_id) {
        Ok(d) => d,
        Err(e) => return store_failure(&e),
    };
    match crate::transcript::tombstoned(&dir, &safe) {
        Ok(true) => return deleted(),
        Ok(false) => {}
        Err(e) => return store_failure(&e),
    }
    if over {
        return Reply::error(
            413,
            "This chat is too large to save; start a new chat to keep going.",
        );
    }
    let parsed = match wtf16::parse(&String::from_utf8_lossy(body)) {
        Ok(v) => v,
        Err(wtf16::Refusal::Invalid) => return Reply::error(400, "invalid JSON"),
        // JSON.parse would take it; this port cannot hold it (see the module). That is the
        // caller's body, not a server fault (sbstndalton/noevia#2156): a clear 4xx the client can show.
        Err(wtf16::Refusal::Unsupported) => return Reply::error(400, UNSUPPORTED_BODY),
    };
    if !matches!(parsed, JValue::Obj(_)) {
        return Reply::error(400, "request body must be a JSON object");
    }
    let base = match parsed.get("baseRevision") {
        JValue::Str(r) => crate::transcript::Base::Revision(r.clone()),
        _ => crate::transcript::Base::Any,
    };
    let JValue::Arr(history) = parsed.get("history") else {
        return Reply::error(400, "history must be a list");
    };
    let mut history = history.clone();
    if !cards {
        crate::history_bounds::cards_as_text(&mut history);
    }
    use crate::transcript::{Saved, TranscriptError};
    match crate::transcript::write_as(
        ctx.data_dir,
        ctx.user_id,
        &safe,
        &history,
        &base,
        Some(start_id),
        crate::transcript::Origin::History,
    ) {
        Ok(Saved::Saved { revision }) => {
            Reply::json(200, format!("{{\"ok\":true,\"revision\":\"{revision}\"}}"))
        }
        Ok(Saved::Conflict { current, .. }) => {
            let items = vec![
                (
                    "error".to_string(),
                    JValue::Str("This chat changed on another device.".into()),
                ),
                ("history".to_string(), current.history),
                ("revision".to_string(), JValue::Str(current.revision)),
            ];
            match wtf16::stringify(&JValue::Obj(items)) {
                Some(text) => Reply::json(409, text),
                None => Reply::internal(),
            }
        }
        Ok(Saved::Deleted) => deleted(),
        Err(TranscriptError::InvalidChat) => Reply::error(400, "invalid chat id"),
        Err(TranscriptError::Unsanitisable) => Reply::error(400, "invalid JSON"),
        Err(TranscriptError::TooLong) => Reply::error(413, crate::transcript::TOO_LONG),
        Err(TranscriptError::Store(e)) => store_failure(&e),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const USER: &str = "11111111-2222-4333-8444-555555555555";
    const OTHER: &str = "99999999-2222-4333-8444-555555555555";
    const NOW: &str = "0123456789abcdef0123456789abcdef";
    const BEFORE: &str = "ffffffffffffffffffffffffffffffff";
    /// Node: crypto.createHash('sha256').update(JSON.stringify([])).digest('hex').
    const EMPTY_REVISION: &str = "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";

    /// A busy store answers 503 PROJECTS_BUSY with Retry-After: 1, as chats.rs does (the web
    /// client's save retry reads it).
    #[test]
    #[allow(clippy::panic)]
    fn a_busy_store_is_a_503_with_retry_after() {
        let r = store_failure(&store::StoreError::Busy);
        assert_eq!(r.status, 503);
        let crate::Body::Bytes { headers, bytes } = &r.body else {
            panic!("a busy reply carries headers: {r:?}")
        };
        assert!(headers.contains(&("retry-after", "1".to_string())));
        assert_eq!(
            std::str::from_utf8(bytes).unwrap(),
            r#"{"error":"The project store is busy. Try again shortly.","code":"PROJECTS_BUSY"}"#
        );
    }

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = store::user_dir(root.path(), USER).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        (root, dir)
    }

    fn call_as(root: &Path, user: &str, raw: &str, start: &str) -> Reply {
        get(
            Ctx {
                data_dir: root,
                user_id: user,
                switch: server_store::RustProjects::owned(),
                now_ms: 0,
            },
            raw,
            start,
        )
    }

    fn call(root: &Path, raw: &str) -> Reply {
        call_as(root, USER, raw, NOW)
    }

    fn empty() -> Reply {
        Reply::json(
            200,
            format!("{{\"history\":[],\"revision\":\"{EMPTY_REVISION}\"}}"),
        )
    }

    /// The `archived` number of a GET, `None` when the answer has none.
    fn archived_in(reply: &Reply) -> Option<f64> {
        let crate::Body::Json(text) = &reply.body else {
            panic!("not JSON: {reply:?}")
        };
        wtf16::parse(text).unwrap().get("archived").as_num()
    }

    /// noevia#4499: a chat whose oldest messages were archived says how many, and none of their text.
    #[test]
    fn the_answer_says_how_many_messages_were_archived() {
        let (root, dir) = setup();
        std::fs::write(
            history_file(&dir, "c1"),
            r#"{"history":[{"role":"user","content":"qa kept"}]}"#,
        )
        .unwrap();
        assert_eq!(archived_in(&call(root.path(), "c1")), None);
        // Three messages, the first two stored twice (an open page saved them again before this change),
        // and a long one that does not fit one read.
        let (a, b) = (
            r#"{"role":"user","content":"qa old question"}"#,
            r#"{"role":"assistant","content":"qa old answer"}"#,
        );
        let long = format!(r#"{{"role":"user","content":"{}"}}"#, "x".repeat(700_000));
        std::fs::write(
            archive_file(&dir, "c1"),
            format!("{a}\n{b}\n{a}\n{b}\n{long}\n"),
        )
        .unwrap();
        let got = call(root.path(), "c1");
        assert_eq!(archived_in(&got), Some(3.0));
        assert!(!format!("{got:?}").contains("qa old"));
        // Not another chat's, not another account's; an archive that cannot be read says nothing.
        assert_eq!(archived_in(&call(root.path(), "c2")), None);
        std::fs::create_dir(archive_file(&dir, "c3")).unwrap();
        assert_eq!(archived_in(&call(root.path(), "c3")), None);
        // A deleted chat answers like one that never was.
        std::fs::write(dir.join(TOMBSTONES_FILE), r#"["c1"]"#).unwrap();
        assert_eq!(call(root.path(), "c1"), empty());
    }

    fn write_partial(dir: &Path, id: &str, body: &str) {
        let file = partial::file_for(dir, id);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }

    #[test]
    fn revisions_are_nodes_sha256_of_json_stringify() {
        // Node: crypto.createHash('sha256').update(JSON.stringify(v)).digest('hex').
        for (text, hex) in [
            ("[]", EMPTY_REVISION),
            (
                r#"[{"role":"user","content":"qa é \ud83d"},{"n":1e21,"m":0.1}]"#,
                "97472c31022b4ae4d2e38582a54b08b69837acb4efd4d57d0458dc2a54c26921",
            ),
        ] {
            let v = wtf16::parse(text).unwrap();
            assert_eq!(revision_of(&v).unwrap(), hex, "{text}");
        }
    }

    #[test]
    fn nothing_saved_is_an_empty_history() {
        let (root, _dir) = setup();
        assert_eq!(call(root.path(), "c1"), empty());
    }

    #[test]
    fn the_saved_transcript_is_served_as_stored_with_its_revision() {
        let (root, dir) = setup();
        let history = r#"[{"role":"user","content":"qa hello"},{"role":"assistant","content":"qa hi","sources":[{"1":2,"b":1,"0":3}]}]"#;
        std::fs::write(
            history_file(&dir, "c-1"),
            format!("{{\n  \"history\": {history},\n  \"x\": 1\n}}"),
        )
        .unwrap();
        // JS key order: array-index keys first.
        let served = r#"[{"role":"user","content":"qa hello"},{"role":"assistant","content":"qa hi","sources":[{"0":3,"1":2,"b":1}]}]"#;
        let revision = revision_of(&wtf16::parse(served).unwrap()).unwrap();
        assert_eq!(
            call(root.path(), "c-1"),
            Reply::json(
                200,
                format!("{{\"history\":{served},\"revision\":\"{revision}\"}}")
            )
        );
    }

    #[test]
    fn the_url_id_is_decoded_then_reduced_like_safe_chat_id() {
        let (root, dir) = setup();
        std::fs::write(history_file(&dir, "ab"), r#"{"history":[1]}"#).unwrap();
        let revision = revision_of(&wtf16::parse("[1]").unwrap()).unwrap();
        let want = Reply::json(
            200,
            format!("{{\"history\":[1],\"revision\":\"{revision}\"}}"),
        );
        assert_eq!(call(root.path(), "a%20b"), want);
        assert_eq!(call(root.path(), "a.b"), want);
    }

    #[test]
    fn a_bad_id_is_400() {
        let (root, _dir) = setup();
        for raw in ["%E0%A4", "%", "%25%25", "..", "%2F"] {
            assert_eq!(
                call(root.path(), raw),
                Reply::error(400, "invalid chat id"),
                "{raw}"
            );
        }
    }

    #[test]
    fn odd_or_falsy_transcripts_are_empty_and_truthy_ones_are_kept() {
        let (root, dir) = setup();
        for body in [
            "not json",
            "null",
            "42",
            "\"history\"",
            "[1]",
            "{}",
            r#"{"history":null}"#,
            r#"{"history":0}"#,
            r#"{"history":""}"#,
            r#"{"history":false}"#,
        ] {
            std::fs::write(history_file(&dir, "c1"), body).unwrap();
            assert_eq!(call(root.path(), "c1"), empty(), "{body}");
        }
        // Node does not check the stored value is an array; neither is it changed here, so the
        // revision still matches what Node's POST computes.
        std::fs::write(history_file(&dir, "c1"), r#"{"history":{"a":1}}"#).unwrap();
        let revision = revision_of(&wtf16::parse(r#"{"a":1}"#).unwrap()).unwrap();
        assert_eq!(
            call(root.path(), "c1"),
            Reply::json(
                200,
                format!("{{\"history\":{{\"a\":1}},\"revision\":\"{revision}\"}}")
            )
        );
    }

    #[test]
    fn an_interrupted_partial_is_offered_without_its_marker() {
        let (root, dir) = setup();
        for body in [
            // A crash or restart cut off the previous start's reply.
            format!(
                r#"{{"role":"assistant","content":"qa part","savedAt":1,"interrupted":true,"running":{{"start":"{BEFORE}"}}}}"#
            ),
            // Saved before the marker existed.
            r#"{"role":"assistant","content":"qa part","savedAt":1,"interrupted":true}"#
                .to_string(),
        ] {
            write_partial(&dir, "c1", &body);
            assert_eq!(
                call(root.path(), "c1"),
                Reply::json(
                    200,
                    format!("{{\"history\":[],\"revision\":\"{EMPTY_REVISION}\",\"partial\":{{\"role\":\"assistant\",\"content\":\"qa part\",\"savedAt\":1,\"interrupted\":true}}}}")
                ),
                "{body}"
            );
        }
    }

    #[test]
    fn a_running_replys_partial_is_hidden() {
        let (root, dir) = setup();
        write_partial(
            &dir,
            "c1",
            &format!(
                r#"{{"content":"qa streaming","interrupted":true,"running":{{"start":"{NOW}"}}}}"#
            ),
        );
        assert_eq!(call(root.path(), "c1"), empty());
        // A front with no start id (no Node beside it) runs no reply: it is offered.
        assert_eq!(
            call_as(root.path(), USER, "c1", ""),
            Reply::json(
                200,
                format!("{{\"history\":[],\"revision\":\"{EMPTY_REVISION}\",\"partial\":{{\"content\":\"qa streaming\",\"interrupted\":true}}}}")
            )
        );
    }

    #[test]
    fn another_accounts_running_reply_never_hides_this_accounts_partial() {
        // sbstndalton/noevia#2144: Node's in-memory set was keyed by the chat id alone, so a reply
        // running for the same chat id in another account hid this account's interrupted partial.
        let (root, dir) = setup();
        let other = store::user_dir(root.path(), OTHER).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        write_partial(
            &other,
            "c1",
            &format!(r#"{{"content":"qa other","running":{{"start":"{NOW}"}}}}"#),
        );
        write_partial(
            &dir,
            "c1",
            &format!(r#"{{"content":"qa mine","running":{{"start":"{BEFORE}"}}}}"#),
        );
        assert_eq!(
            call(root.path(), "c1"),
            Reply::json(
                200,
                format!("{{\"history\":[],\"revision\":\"{EMPTY_REVISION}\",\"partial\":{{\"content\":\"qa mine\"}}}}")
            )
        );
        // ... and the other account's running partial is neither offered nor read here.
        assert_eq!(call_as(root.path(), OTHER, "c1", NOW), empty());
    }

    #[test]
    fn a_partial_that_is_not_a_plain_object_is_not_offered() {
        let (root, dir) = setup();
        for body in ["[1]", "null", "\"x\"", "7", "not json"] {
            write_partial(&dir, "c1", body);
            assert_eq!(call(root.path(), "c1"), empty(), "{body}");
        }
    }

    #[test]
    fn the_partial_is_keyed_by_the_reduced_id() {
        let (root, dir) = setup();
        write_partial(&dir, "ab", r#"{"content":"qa"}"#);
        assert_eq!(
            call(root.path(), "a%20b"),
            Reply::json(
                200,
                format!("{{\"history\":[],\"revision\":\"{EMPTY_REVISION}\",\"partial\":{{\"content\":\"qa\"}}}}")
            )
        );
    }

    #[test]
    fn a_deleted_chat_reads_like_one_that_never_existed() {
        let (root, dir) = setup();
        std::fs::write(
            history_file(&dir, "c-gone"),
            r#"{"history":[{"role":"user","content":"qa"}]}"#,
        )
        .unwrap();
        write_partial(&dir, "c-gone", r#"{"content":"qa late"}"#);
        assert_ne!(call(root.path(), "c-gone"), empty());
        std::fs::write(dir.join(TOMBSTONES_FILE), "[7,\"c-gone\"]").unwrap();
        assert_eq!(call(root.path(), "c-gone"), empty());
        assert_eq!(call(root.path(), "c-gone%21"), empty());
    }

    #[test]
    fn another_users_transcript_is_never_read() {
        let (root, _dir) = setup();
        let other = store::user_dir(root.path(), OTHER).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            history_file(&other, "c1"),
            r#"{"history":[{"content":"qa theirs"}]}"#,
        )
        .unwrap();
        assert_eq!(call(root.path(), "c1"), empty());
    }

    #[test]
    fn a_transcript_this_port_cannot_hold_is_refused_but_such_a_partial_is_left_out() {
        let (root, dir) = setup();
        // U+10F800 is the lossless reader's own range: refused.
        write_partial(&dir, "c1", "{\"content\":\"\u{10F800}\"}");
        assert_eq!(call(root.path(), "c1"), empty());
        std::fs::write(history_file(&dir, "c1"), "{\"history\":[\"\u{10F800}\"]}").unwrap();
        assert_eq!(call(root.path(), "c1"), unsupported_transcript());
    }

    fn unsupported_transcript() -> Reply {
        Reply::error(
            422,
            "This chat has content that cannot be opened or saved here.",
        )
    }

    #[test]
    fn an_existing_transcript_this_port_cannot_hold_is_a_422_on_read_and_save_never_a_500() {
        // sbstndalton/noevia#2156: Node wrote these before the port (a code point from U+10F800,
        // nesting past the reader's limit). Reading and saving answer a reason the client can
        // show, and the stored file is left exactly as it was.
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        for stored in [
            "{\"history\":[{\"role\":\"user\",\"content\":\"qa \u{10F800}\"}]}".to_string(),
            format!("{{\"history\":[{deep}]}}"),
        ] {
            let (root, dir) = setup();
            std::fs::write(history_file(&dir, "c1"), &stored).unwrap();
            assert_eq!(call(root.path(), "c1"), unsupported_transcript());
            let body = r#"{"history":[{"role":"user","content":"qa new"}]}"#;
            assert_eq!(save(root.path(), "c1", body), unsupported_transcript());
            assert_eq!(
                std::fs::read_to_string(history_file(&dir, "c1")).unwrap(),
                stored
            );
        }
    }

    fn save(root: &Path, raw: &str, body: &str) -> Reply {
        save_as(root, raw, body.as_bytes(), false, NOW)
    }

    fn save_as(root: &Path, raw: &str, body: &[u8], over: bool, start: &str) -> Reply {
        post(
            Ctx {
                data_dir: root,
                user_id: USER,
                switch: server_store::RustProjects::owned(),
                now_ms: 0,
            },
            raw,
            body,
            over,
            start,
        )
    }

    fn saved(history: &str) -> Reply {
        let revision = revision_of(&wtf16::parse(history).unwrap()).unwrap();
        Reply::json(200, format!("{{\"ok\":true,\"revision\":\"{revision}\"}}"))
    }

    #[test]
    fn a_save_answers_ok_with_the_revision_the_get_then_serves() {
        let (root, _dir) = setup();
        let h = r#"[{"role":"user","content":"qa hello"}]"#;
        assert_eq!(
            save(root.path(), "c%201", &format!(r#"{{"history":{h}}}"#)),
            saved(h)
        );
        let revision = revision_of(&wtf16::parse(h).unwrap()).unwrap();
        assert_eq!(
            call(root.path(), "c1"),
            Reply::json(
                200,
                format!("{{\"history\":{h},\"revision\":\"{revision}\"}}")
            )
        );
    }

    #[test]
    fn a_stale_base_revision_gets_the_current_copy_to_merge() {
        let (root, _dir) = setup();
        assert_eq!(save(root.path(), "c1", r#"{"history":[1]}"#), saved("[1]"));
        let got = save(
            root.path(),
            "c1",
            &format!(r#"{{"history":[2],"baseRevision":"{EMPTY_REVISION}"}}"#),
        );
        let revision = revision_of(&wtf16::parse("[1]").unwrap()).unwrap();
        assert_eq!(
            got,
            Reply::json(
                409,
                format!("{{\"error\":\"This chat changed on another device.\",\"history\":[1],\"revision\":\"{revision}\"}}")
            )
        );
        assert_eq!(
            save(
                root.path(),
                "c1",
                &format!(r#"{{"history":[2],"baseRevision":"{revision}"}}"#)
            ),
            saved("[2]")
        );
        // A non-string base revision is a save without one, as in Node.
        assert_eq!(
            save(root.path(), "c1", r#"{"history":[3],"baseRevision":5}"#),
            saved("[3]")
        );
    }

    #[test]
    fn a_body_this_port_cannot_hold_is_a_400_not_a_500() {
        let (root, _dir) = setup();
        // U+10F800 is outside the reader's range; depth past the reader's limit likewise.
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        for body in [
            "{\"history\":[{\"role\":\"user\",\"content\":\"\u{10F800}\"}]}".to_string(),
            format!("{{\"history\":[{deep}]}}"),
        ] {
            assert_eq!(
                save(root.path(), "c1", &body),
                Reply::error(400, "This chat has content that cannot be saved.")
            );
        }
        // Nothing was written for the refused saves.
        assert_eq!(call(root.path(), "c1"), empty());
    }

    #[test]
    fn nodes_refusals_in_nodes_order() {
        let (root, dir) = setup();
        assert_eq!(
            save(root.path(), "%E0%A4", "{}"),
            Reply::error(400, "invalid chat id")
        );
        assert_eq!(
            save(root.path(), "..", "{}"),
            Reply::error(400, "invalid chat id")
        );
        std::fs::write(dir.join(TOMBSTONES_FILE), r#"["c-gone"]"#).unwrap();
        // The tombstone wins over everything after it, as Node checks it before reading the body.
        assert_eq!(
            save_as(root.path(), "c-gone", b"x", true, NOW),
            Reply::error(410, "This chat was deleted.")
        );
        assert_eq!(
            save_as(root.path(), "c1", b"x", true, NOW),
            Reply::error(
                413,
                "This chat is too large to save; start a new chat to keep going."
            )
        );
        for body in ["", "nope", "{"] {
            assert_eq!(
                save(root.path(), "c1", body),
                Reply::error(400, "invalid JSON"),
                "{body}"
            );
        }
        for body in ["[]", "null", "5", "\"x\""] {
            assert_eq!(
                save(root.path(), "c1", body),
                Reply::error(400, "request body must be a JSON object"),
                "{body}"
            );
        }
        // Fixed: Node saved [] here, erasing the chat.
        std::fs::write(history_file(&dir, "c1"), r#"{"history":[1]}"#).unwrap();
        for body in ["{}", r#"{"history":null}"#, r#"{"history":{"0":1}}"#] {
            assert_eq!(
                save(root.path(), "c1", body),
                Reply::error(400, "history must be a list"),
                "{body}"
            );
        }
        assert!(std::fs::read_to_string(history_file(&dir, "c1"))
            .unwrap()
            .contains('1'));
        // Node's sanitiser throws here; Node answered invalid JSON.
        assert_eq!(
            save(
                root.path(),
                "c1",
                r#"{"history":[{"role":"assistant","sources":[{"file":"f","snippet":{"toString":1}}]}]}"#
            ),
            Reply::error(400, "invalid JSON")
        );
    }

    #[test]
    fn a_save_for_a_removed_account_is_410_and_recreates_nothing() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            save(root.path(), "c1", r#"{"history":[]}"#),
            Reply::error(410, "account no longer exists")
        );
        assert!(!store::user_dir(root.path(), USER).unwrap().exists());
    }

    #[test]
    fn a_save_supersedes_the_partial_unless_its_reply_still_runs() {
        let (root, dir) = setup();
        write_partial(
            &dir,
            "c1",
            &format!(r#"{{"content":"qa","running":{{"start":"{NOW}"}}}}"#),
        );
        assert_eq!(save(root.path(), "c1", r#"{"history":[]}"#), saved("[]"));
        assert!(
            partial::file_for(&dir, "c1").exists(),
            "still streaming: kept, as Node did"
        );
        write_partial(
            &dir,
            "c1",
            &format!(r#"{{"content":"qa","running":{{"start":"{BEFORE}"}}}}"#),
        );
        assert_eq!(save(root.path(), "c1", r#"{"history":[]}"#), saved("[]"));
        assert!(!partial::file_for(&dir, "c1").exists());
        // A front with no start id runs no reply: superseded.
        write_partial(&dir, "c1", &format!(r#"{{"running":{{"start":"{NOW}"}}}}"#));
        assert_eq!(
            save_as(root.path(), "c1", br#"{"history":[]}"#, false, ""),
            saved("[]")
        );
        assert!(!partial::file_for(&dir, "c1").exists());
    }

    #[test]
    fn the_saved_history_is_capped_and_sanitised() {
        let (root, dir) = setup();
        let body = r#"{"history":[{"role":"assistant","content":"a","skill":"skill_x","failure":"  qa failed  "}]}"#;
        assert_eq!(
            save(root.path(), "c1", body),
            saved(r#"[{"role":"assistant","content":"a","failure":"qa failed"}]"#)
        );
        assert!(!std::fs::read_to_string(history_file(&dir, "c1"))
            .unwrap()
            .contains("skill_x"));
    }
    // ---- B5a: what the save route stores beyond the fields the app knows (history_bounds) ----

    /// A chat as the app really saves one: `pairs` question/answer turns, each answer with its reasoning,
    /// `calls` tool calls carrying `result_bytes` of output, stats and sources; each question with
    /// a pinned skill; every tenth turn with a regenerated answer and an edited version. Nothing in it
    /// is an unknown field.
    fn legit_chat(pairs: usize, calls: usize, result_bytes: usize) -> String {
        let result = "r".repeat(result_bytes);
        let mut entries = Vec::new();
        for i in 0..pairs {
            let extra = if i % 10 == 0 {
                format!(
                    r#","answers":[{{"content":"first try {i}","reasoning":"{r}","toolCalls":[{{"id":"c0","name":"web_search","status":"done","result":"{result}"}}],"stats":{{"outputTokens":9}}}},{{"content":"second try {i}"}}],"answer":1,"branches":[{{"content":"older wording {i}","tail":[{{"role":"assistant","content":"older reply {i}","toolCalls":[{{"id":"c1","name":"read_project_file","status":"done","result":"{result}"}}]}}]}}],"branch":1"#,
                    r = "t".repeat(3000)
                )
            } else {
                String::new()
            };
            entries.push(format!(
                r#"{{"role":"user","content":"question {i} {pad}","skill":"skill_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa@bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"{extra}}}"#,
                pad = "q".repeat(400)
            ));
            let tool_calls = (0..calls)
                .map(|c| {
                    format!(
                        r#"{{"id":"call_{i}_{c}","name":"read_project_file","args":"{{\"file\":\"doc-{c}.md\"}}","status":"done","result":"{result}"}}"#
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            entries.push(format!(
                r#"{{"role":"assistant","content":"answer {i} {pad}","model":"qa-model","routingDecision":{{"target":"local","reason":"qa"}},"reasoning":"{r}","reasoningMs":1234,"toolCalls":[{tool_calls}],"stats":{{"inputTokens":1200,"outputTokens":400,"elapsedMs":8000}},"sources":[{{"id":"s{i}","file":"doc-{i}.md","snippet":"a short excerpt","kind":"excerpt","score":0.5}}]}}"#,
                pad = "a".repeat(1500),
                r = "t".repeat(3000)
            ));
        }
        format!("[{}]", entries.join(","))
    }

    fn stored_text(dir: &Path, id: &str) -> String {
        std::fs::read_to_string(history_file(dir, id)).unwrap()
    }

    /// The history a GET serves for `id`, as parsed values.
    fn got(root: &Path, id: &str) -> Vec<JValue> {
        let Reply { body, .. } = call(root, id);
        let text = match body {
            crate::Body::Json(text) => text,
            crate::Body::Bytes { bytes, .. } => String::from_utf8(bytes).unwrap(),
        };
        match wtf16::parse(&text).unwrap().get("history") {
            JValue::Arr(items) => items.clone(),
            _ => panic!("no history"),
        }
    }

    #[test]
    fn a_long_chat_with_many_tool_calls_and_skills_saves_and_reads_back_whole() {
        let (root, dir) = setup();
        // 600 entries, 25 tool calls of 1.5 KiB each per answer: about 11 MiB of known fields.
        let h = legit_chat(300, 25, 1500);
        assert!(h.len() > 10 * 1024 * 1024, "{}", h.len());
        let input = match wtf16::parse(&h).unwrap() {
            JValue::Arr(items) => items,
            _ => panic!("not a list"),
        };
        let sanitised = crate::history_sanitize::sanitize_history(&input).unwrap();
        // What the sanitiser (which ran before the bounds existed) stores is exactly what is stored now.
        let want = revision_of(&JValue::Arr(sanitised.clone())).unwrap();
        let reply = save(root.path(), "long", &format!(r#"{{"history":{h}}}"#));
        assert_eq!(
            reply,
            Reply::json(200, format!("{{\"ok\":true,\"revision\":\"{want}\"}}"))
        );
        let back = got(root.path(), "long");
        assert_eq!(back.len(), 600);
        assert_eq!(back, sanitised);
        // The fields the app owns come back value for value, whatever their size.
        for (a, b) in input.iter().zip(back.iter()) {
            for key in [
                "role",
                "content",
                "model",
                "routingDecision",
                "reasoning",
                "reasoningMs",
                "toolCalls",
                "stats",
                "skill",
                "sources",
                "answers",
                "answer",
                "branches",
                "branch",
            ] {
                assert_eq!(a.get(key), b.get(key), "{key}");
            }
        }
        // And nothing was cut on disk: the file holds every tool result.
        assert!(stored_text(&dir, "long").len() > h.len());
        // Saving it again (the client's next save) changes nothing.
        let again = save(root.path(), "long", &format!(r#"{{"history":{h}}}"#));
        assert_eq!(
            again,
            Reply::json(200, format!("{{\"ok\":true,\"revision\":\"{want}\"}}"))
        );
    }

    #[test]
    fn a_save_of_unknown_junk_stores_at_most_a_mib_of_extras() {
        let (root, dir) = setup();
        // 1,000 entries each with 16 unknown 1 KiB keys: 16 MiB of junk in a save under the 32 MiB limit.
        let keys = (0..16)
            .map(|k| format!(r#""j{k:02}":"{}""#, "x".repeat(1024)))
            .collect::<Vec<_>>()
            .join(",");
        let entry = format!(r#"{{"role":"user","content":"hi",{keys}}}"#);
        let h = format!("[{}]", vec![entry; 1000].join(","));
        let reply = save(root.path(), "junk", &format!(r#"{{"history":{h}}}"#));
        assert_eq!(reply.status, 200);
        let stored = stored_text(&dir, "junk");
        assert!(stored.len() < 2 * 1024 * 1024, "{}", stored.len());
        let back = got(root.path(), "junk");
        assert_eq!(back.len(), 1000);
        assert!(back.iter().all(|e| e.get("content").as_str() == Some("hi")));
        // The newest turns kept their extras, the oldest none.
        assert!(back[999].get("j00").as_str().is_some());
        assert_eq!(back[0].get("j00"), &JValue::Undefined);
    }

    #[test]
    fn a_chat_saved_before_the_bounds_stays_readable_and_is_never_cut_by_a_save_that_sends_it_back()
    {
        let (root, dir) = setup();
        // Written the way the old server wrote it: a 3 MiB unknown field, and 40 unknown keys on one entry.
        let big = "z".repeat(3 * 1024 * 1024);
        let many = (0..40)
            .map(|k| format!(r#""old{k:02}":{k}"#))
            .collect::<Vec<_>>()
            .join(",");
        let old = format!(
            r#"[{{"role":"user","content":"first","legacy":"{big}",{many}}},{{"role":"assistant","content":"reply","note":"{big}"}}]"#
        );
        std::fs::write(
            history_file(&dir, "old"),
            format!("{{\n  \"history\": {old}\n}}"),
        )
        .unwrap();
        // A read serves all of it and never fails on size.
        let want = revision_of(&wtf16::parse(&old).unwrap()).unwrap();
        let first = call(root.path(), "old");
        assert_eq!(first.status, 200);
        let before = got(root.path(), "old");
        assert_eq!(
            before[0].get("legacy").as_str().map(str::len),
            Some(big.len())
        );
        assert_eq!(before[0].get("old39"), &JValue::Num(39.0));
        // The client sends the chat back with a new turn that carries a new oversize key of its own.
        let fresh = "n".repeat(100 * 1024);
        let next = format!(
            r#"{},{{"role":"user","content":"second","fresh":"{fresh}"}}]"#,
            old.trim_end_matches(']')
        );
        let reply = save(
            root.path(),
            "old",
            &format!(r#"{{"history":{next},"baseRevision":"{want}"}}"#),
        );
        assert_eq!(reply.status, 200);
        let after = got(root.path(), "old");
        assert_eq!(after.len(), 3);
        // Everything the chat already stored is still there, byte for byte.
        assert_eq!(after[0], before[0]);
        assert_eq!(after[1], before[1]);
        // The new turn's text is kept; the new oversize key is not.
        assert_eq!(after[2].get("content").as_str(), Some("second"));
        assert_eq!(after[2].get("fresh"), &JValue::Undefined);
        // Sending the stored chat back unchanged is a no-op: the same revision.
        let current = revision_of(&JValue::Arr(after.clone())).unwrap();
        let stored = format!(
            r#"{{"history":{},"baseRevision":"{current}"}}"#,
            wtf16::stringify(&JValue::Arr(after)).unwrap()
        );
        assert_eq!(
            save(root.path(), "old", &stored),
            Reply::json(200, format!("{{\"ok\":true,\"revision\":\"{current}\"}}"))
        );
    }

    // ---- #763: the known fields and the whole chat have caps too (history_known) ----

    /// The real-shaped long chat, built once: 600 entries, 25 tool calls on every answer, each with a
    /// 3,000-unit result (the record keeps up to 4,000), plus reasoning, stats, sources, skills and
    /// stored alternatives (about 25 MiB, see [`crate::history_known`] for why the caps sit above it).
    fn long_chat() -> &'static String {
        static CHAT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        CHAT.get_or_init(|| legit_chat(300, 25, 3000))
    }

    /// A 32 MiB-limit save made only of known fields, built once: 1,800 entries with 16 KiB of
    /// `content`, 2 KiB of `reasoning` and a tool call each (about 31.9 MiB).
    fn known_junk() -> &'static String {
        static BODY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        BODY.get_or_init(|| {
            let content = "k".repeat(16 * 1024);
            let reasoning = "r".repeat(2 * 1024);
            let entries = (0..1800)
                .map(|i| {
                    format!(
                        r#"{{"role":"assistant","content":"{i:04} {content}","reasoning":"{reasoning}","toolCalls":[{{"name":"t","args":"{{}}","result":"x","status":"done"}}],"stats":{{"elapsedMs":{i}}}}}"#
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            format!(r#"{{"history":[{entries}]}}"#)
        })
    }

    #[test]
    fn a_real_shaped_long_chat_is_stored_unchanged_under_the_known_caps() {
        let (root, dir) = setup();
        let h = long_chat();
        assert!(h.len() > 20 * 1024 * 1024, "{}", h.len());
        assert!(
            h.len() < crate::history_known::CHAT_MAX_BYTES,
            "{}",
            h.len()
        );
        let input = match wtf16::parse(h).unwrap() {
            JValue::Arr(items) => items,
            _ => panic!("not a list"),
        };
        let sanitised = crate::history_sanitize::sanitize_history(&input).unwrap();
        let mut bounded = sanitised.clone();
        let report = crate::history_bounds::bound(&mut bounded, None);
        assert!(!report.changed(), "{report:?}");
        assert_eq!(bounded, sanitised);
        let want = revision_of(&JValue::Arr(sanitised.clone())).unwrap();
        let body = format!(r#"{{"history":{h}}}"#);
        assert!(body.len() < BODY_LIMIT);
        assert_eq!(
            save(root.path(), "long2", &body),
            Reply::json(200, format!("{{\"ok\":true,\"revision\":\"{want}\"}}"))
        );
        let back = got(root.path(), "long2");
        assert_eq!(back.len(), 600);
        assert_eq!(back, sanitised);
        // Every tool result is on disk, whole.
        let JValue::Arr(calls) = back[1].get("toolCalls") else {
            panic!("no tool calls")
        };
        assert_eq!(calls.len(), 25);
        assert_eq!(calls[24].get("result").as_str().map(str::len), Some(3000));
        assert!(stored_text(&dir, "long2").len() > h.len());
    }

    #[test]
    fn a_32_mib_save_through_known_fields_is_stored_within_the_chat_cap() {
        let (root, dir) = setup();
        let body = known_junk();
        assert!(body.len() > 31 * 1024 * 1024, "{}", body.len());
        assert!(body.len() <= BODY_LIMIT, "{}", body.len());
        let reply = save(root.path(), "heavy", body);
        assert_eq!(reply.status, 200);
        let back = got(root.path(), "heavy");
        let stored = wtf16::stringify(&JValue::Arr(back.clone())).unwrap().len();
        assert!(stored <= crate::history_known::CHAT_MAX_BYTES, "{stored}");
        assert!(
            stored > crate::history_known::CHAT_MAX_BYTES - 64 * 1024,
            "{stored}"
        );
        // The newest turns are the ones kept, each whole.
        assert!(back.len() < 1800);
        let last = back.last().unwrap();
        assert!(last.get("content").as_str().unwrap().starts_with("1799 "));
        assert_eq!(
            last.get("content").as_str().map(str::len),
            Some(16 * 1024 + 5)
        );
        let first = back[0].get("content").as_str().unwrap();
        assert_eq!(
            first.get(..4).and_then(|n| n.parse::<usize>().ok()),
            Some(1800 - back.len())
        );
        // The oldest ones are archived, not deleted: every one of them, whole and in order.
        let archive = std::fs::read_to_string(archive_file(&dir, "heavy")).unwrap();
        let lines: Vec<JValue> = archive.lines().map(|l| wtf16::parse(l).unwrap()).collect();
        assert_eq!(lines.len() + back.len(), 1800);
        for (i, entry) in lines.iter().enumerate() {
            let content = entry.get("content").as_str().unwrap();
            assert!(content.starts_with(&format!("{i:04} ")), "{i}");
            assert_eq!(content.len(), 16 * 1024 + 5);
        }
    }

    #[test]
    fn a_save_whose_newest_entry_alone_is_over_the_chat_cap_is_a_413_and_keeps_the_file() {
        let (root, dir) = setup();
        let h = r#"[{"role":"user","content":"q"},{"role":"assistant","content":"a"}]"#;
        save(root.path(), "c413", &format!(r#"{{"history":{h}}}"#));
        let before = stored_text(&dir, "c413");
        // Within every field cap and the 32 MiB body limit, over the whole chat's cap: four stored
        // answers of 40 tool calls with 200 Ki-unit results (about 31.3 MiB).
        let call = format!(r#"{{"name":"t","result":"{}"}}"#, "r".repeat(200 * 1024));
        let calls = format!("[{}]", [call.as_str(); 40].join(","));
        let answer = format!(r#"{{"content":"a","toolCalls":{calls}}}"#);
        let newest = format!(
            r#"{{"role":"user","content":"q2","answers":[{}],"answer":0}}"#,
            [answer.as_str(); 4].join(",")
        );
        let body = format!(r#"{{"history":{},{newest}]}}"#, h.trim_end_matches(']'));
        assert!(newest.len() > crate::history_known::CHAT_MAX_BYTES);
        assert!(body.len() <= BODY_LIMIT, "{}", body.len());
        let reply = save(root.path(), "c413", &body);
        assert_eq!(
            reply,
            Reply::error(413, "this chat is too long, start a new chat")
        );
        assert_eq!(stored_text(&dir, "c413"), before);
        assert!(!archive_file(&dir, "c413").exists());
    }

    #[test]
    fn an_old_oversized_chat_on_disk_keeps_what_it_holds_when_saved_back() {
        let (root, dir) = setup();
        // Written by the old server, over every cap: 11 entries with 2.75 Mi units of content (over
        // the 2 Mi `content` cap), about 30.3 MiB in all (over the 30 MiB chat cap, under the 32 MiB save limit).
        let big = "o".repeat(2 * 1024 * 1024 + 768 * 1024);
        let old = format!(
            "[{}]",
            (0..11)
                .map(|i| format!(r#"{{"role":"user","content":"{i:02}{big}"}}"#))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(old.len() > crate::history_known::CHAT_MAX_BYTES);
        assert!(old.len() < BODY_LIMIT);
        std::fs::write(
            history_file(&dir, "big"),
            format!("{{\n  \"history\": {old}\n}}"),
        )
        .unwrap();
        // A read serves all of it.
        let before = got(root.path(), "big");
        assert_eq!(before.len(), 11);
        assert_eq!(
            before[0].get("content").as_str().map(str::len),
            Some(big.len() + 2)
        );
        // Sent back unchanged: stored unchanged, the same revision.
        let want = revision_of(&JValue::Arr(before.clone())).unwrap();
        let reply = save(
            root.path(),
            "big",
            &format!(r#"{{"history":{old},"baseRevision":"{want}"}}"#),
        );
        assert_eq!(
            reply,
            Reply::json(200, format!("{{\"ok\":true,\"revision\":\"{want}\"}}"))
        );
        assert_eq!(got(root.path(), "big"), before);
    }

    #[test]
    fn a_card_is_stored_as_text_and_only_on_assistant_turns() {
        let (root, _dir) = setup();
        let h = r#"[{"role":"user","content":"q","ui":{"v":1,"uiId":"ui_a","fallback":"x"}},{"role":"assistant","content":"r","ui":{"v":1,"uiId":"ui_a","spec":{"v":1,"nodes":[]},"fallback":"1. A\n2. B"}}]"#;
        save(root.path(), "card", &format!(r#"{{"history":{h}}}"#));
        let back = got(root.path(), "card");
        assert_eq!(back[0].get("ui"), &JValue::Undefined);
        assert_eq!(
            wtf16::stringify(back[1].get("ui")).unwrap(),
            r#"{"v":1,"uiId":"ui_a","fallback":"1. A\n2. B"}"#
        );
    }
}
