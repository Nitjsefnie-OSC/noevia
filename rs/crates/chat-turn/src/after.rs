//! What a native turn keeps when it ends: chat.cjs `handleChatTurn`'s `finally` (lines 345-371).
//!
//! The turn record follows every event the client was sent, the relayed ones before the hand-off
//! included (an `error` after the client left is not a failed reply, #679 review). When the client
//! went away, the reply as it stood is appended to the stored transcript after the user message
//! this turn carried (`transcripts.appendIfLast`, the Rust store); when the store did not take it
//! (no user message to follow, or a failure), the partial file keeps it, unmarked, as the only
//! copy. A detached turn (noevia-rs#918: its client asked the front to keep the reply) that ran to
//! its end is appended the same way, as the finished reply, not marked interrupted; one ended by an
//! explicit Stop (noevia-rs#974) keeps its reply so far marked `stopped`, as the client marks a reply it
//! stopped itself. Otherwise the partial is cleared. A chat deleted while the turn ran has its state removed.

use js_json::JValue;

use crate::record::TurnRecord;

/// The account store calls the end of a turn makes.
pub trait Keep {
    /// `transcripts.appendIfLast(chatId, message, entry, { origin: 'turn' })`: "saved", or why not.
    fn append_if_last(&self, chat: &str, message: &str, entry: &JValue) -> Result<String, String>;
    /// Writes the chat's partial file with this content (no running marker).
    fn keep_partial(&self, chat: &str, file: &JValue);
    /// Removes the chat's partial file (or its running marker when it cannot be removed).
    fn end_partial(&self, chat: &str);
    /// The chat is in the account's tombstones.
    fn tombstoned(&self, chat: &str) -> bool;
    /// The store's delete of a chat no list holds (`deleteChat(id, { kind: 'unlisted', origin: 'turn' })`).
    fn delete_unlisted(&self, chat: &str);
}

/// chat-lists.cjs `safeChatId`: the characters a chat id may keep.
pub fn safe_chat_id(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect()
}

/// Who keeps the reply when the turn ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Client {
    /// The client read the turn to its end and saves the reply itself.
    Stayed,
    /// The client went away (or stopped the turn): the reply as it stood, marked interrupted.
    Left,
    /// The client asked the front to keep the reply (noevia-rs#918): the finished reply when the turn ended on
    /// `done`, else the reply so far marked interrupted, as for [`Client::Left`].
    Detached { done: bool },
    /// The client stopped its kept detached turn (`POST /api/chat/stop`, noevia-rs#974): the reply so far marked
    /// `stopped`, not interrupted (the shape the web client saves for its own Stop).
    Stopped,
}

/// The record and what it saw.
pub struct Saving {
    pub record: TurnRecord,
    /// #3603: why a kept detached turn failed ([`Saving::note_error`]).
    failure: Option<JValue>,
    /// #4160: true when the turn ended with a `repetition_loop` cut, so server-recorded saves
    /// keep the trimmed reply plus the "stopped repeating" note on every path.
    repetition_cut: bool,
}

impl Saving {
    pub fn new(record: TurnRecord) -> Self {
        Saving {
            record,
            failure: None,
            repetition_cut: false,
        }
    }

    /// chat.cjs `send`: every event, except an error once the client has left.
    /// #4160: a `repetition_loop` error always trims the recorded content and records the
    /// "stopped repeating" failure note, even on kept/detached or left turns.
    pub fn observe(&mut self, event: &JValue, left: bool) {
        let is_error = event.get("type").as_str() == Some("error");
        if is_error && event.get("code").as_str() == Some("repetition_loop") {
            if event.get("repetitionSource").as_str() != Some("reasoning") {
                self.record
                    .trim_repeated_content(event.get("trimmedContent").as_str());
            }
            self.repetition_cut = true;
            let text = event.get("text");
            self.failure = Some(if text.truthy() {
                text.clone()
            } else {
                JValue::from(crate::native::text::REPETITION_STOP_WARNING)
            });
        }
        if !(left && is_error) {
            self.record.observe(event);
        }
    }

    /// #3603: an error that ended a kept detached turn. [`Saving::observe`] does not count it as a failed reply,
    /// so that what had streamed is kept; this remembers its words for a turn with nothing to keep.
    pub fn note_error(&mut self, event: &JValue) {
        let text = event.get("text");
        if event.get("type").as_str() == Some("error") && text.truthy() {
            self.failure = Some(text.clone());
        }
    }

    /// The failed reply as the web client saves its own (#2116): no text, `error` and the sentence shown.
    fn failed_entry(&self) -> Option<JValue> {
        Some(JValue::obj([
            ("role", JValue::from("assistant")),
            ("content", JValue::from("")),
            ("error", JValue::Bool(true)),
            ("failure", self.failure.clone()?),
        ]))
    }

    /// The end of the turn. `chat`: the request's own chat id (`body.chatId` when it is text).
    /// `record`: the turn keeps a record (and so a partial; chat.cjs has none for a compaction).
    /// `client`: who keeps the reply ([`Client`]). `now_ms`: the partial's `savedAt`.
    pub fn finish<K: Keep>(
        &self,
        keep: &K,
        chat: Option<&str>,
        record: bool,
        message: &str,
        client: Client,
        now_ms: i64,
    ) {
        let Some(raw) = chat else { return };
        let id = safe_chat_id(raw);
        if !record {
            // handleChatTurn's finally still removes a chat deleted while the turn ran.
            if !id.is_empty() && keep.tombstoned(&id) {
                keep.delete_unlisted(&id);
            }
            return;
        }
        let mut kept = None;
        if client != Client::Stayed {
            let entry = match client {
                // #4160: a repetition-cut turn always stores the (trimmed-if-content) reply plus
                // the "stopped repeating" failure note, even if Client::Stopped raced the cut.
                Client::Detached { done: false } | Client::Left | Client::Stopped
                    if self.repetition_cut =>
                {
                    self.failure
                        .as_ref()
                        .map(|f| self.record.repetition_entry(f))
                }
                Client::Detached { done: true } => self.record.assistant_entry(),
                // #2968: a card answered (or left unanswered) after the client went ended the reply: nothing was cut off. Kept as
                // interrupted, an approved call that has run would be offered for a Retry, which runs it again.
                Client::Left if self.record.ended_on_a_card() => self.record.assistant_entry(),
                Client::Stopped => self
                    .record
                    .stopped_entry()
                    .or_else(|| self.record.assistant_entry()),
                // #3603: a kept turn that failed with nothing to show is saved as that failure, not as an empty
                // reply, which the client reads back over the error it had shown.
                Client::Detached { done: false } => self
                    .record
                    .partial_entry()
                    .or_else(|| self.failed_entry())
                    .or_else(|| self.record.assistant_entry()),
                _ => self
                    .record
                    .partial_entry()
                    .or_else(|| self.record.assistant_entry()),
            };
            // chat-interrupted-turn.cjs saveInterruptedTurn.
            let outcome = match &entry {
                _ if id.is_empty() => Ok("no-chat".to_string()),
                None => Ok("nothing-to-keep".to_string()),
                Some(_) if keep.tombstoned(&id) => Ok("deleted".to_string()),
                Some(e) => keep.append_if_last(&id, message, e),
            };
            match outcome {
                Ok(o) if o == "no-user-message" => kept = entry,
                Ok(_) => {}
                Err(_) => kept = entry,
            }
        }
        if !id.is_empty() {
            match kept {
                Some(entry) => keep.keep_partial(&id, &crate::record::partial_file(&entry, now_ms)),
                None => keep.end_partial(&id),
            }
            if keep.tombstoned(&id) {
                keep.delete_unlisted(&id);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn safe_ids_keep_only_the_allowed_characters() {
        assert_eq!(safe_chat_id("qa-chat_1/../x y"), "qa-chat_1xy");
    }

    /// What the end of a turn asked of the store.
    #[derive(Default)]
    struct Store {
        appended: std::cell::RefCell<Vec<JValue>>,
    }

    impl Keep for Store {
        fn append_if_last(
            &self,
            _chat: &str,
            _message: &str,
            entry: &JValue,
        ) -> Result<String, String> {
            self.appended.borrow_mut().push(entry.clone());
            Ok("saved".into())
        }
        fn keep_partial(&self, _chat: &str, _file: &JValue) {}
        fn end_partial(&self, _chat: &str) {}
        fn tombstoned(&self, _chat: &str) -> bool {
            false
        }
        fn delete_unlisted(&self, _chat: &str) {}
    }

    /// #3603: a kept turn that failed before any text is saved as the failure, not as an empty reply.
    #[test]
    fn a_kept_turn_that_failed_with_nothing_to_show_is_saved_as_the_failure() {
        let mut saving = Saving::new(TurnRecord::at(1));
        let error = JValue::obj([
            ("type", JValue::from("error")),
            ("text", JValue::from("QA refusal")),
        ]);
        saving.observe(&error, true);
        saving.note_error(&error);
        let store = Store::default();
        let client = Client::Detached { done: false };
        saving.finish(&store, Some("qa-chat"), true, "QA", client, 2);
        let entry = store.appended.borrow()[0].clone();
        assert_eq!(entry.get("error"), &JValue::Bool(true));
        assert_eq!(entry.get("failure").as_str(), Some("QA refusal"));
        assert_eq!(entry.get("content").as_str(), Some(""));
    }

    fn kept(client: Client, error: bool) -> JValue {
        let mut saving = Saving::new(TurnRecord::at(1));
        let delta = JValue::obj([
            ("type", JValue::from("delta")),
            ("text", JValue::from("QA partial words")),
        ]);
        // A kept detached turn observes its error as a left client's (chat_native.rs `observe`).
        saving.observe(&delta, false);
        if error {
            let e = JValue::obj([
                ("type", JValue::from("error")),
                ("text", JValue::from("QA failed")),
            ]);
            saving.observe(&e, true);
        }
        let store = Store::default();
        saving.finish(&store, Some("qa-chat"), true, "QA message", client, 1);
        let appended = store.appended.borrow();
        assert_eq!(appended.len(), 1, "{client:?}");
        appended[0].clone()
    }

    /// noevia-rs#918 review m5: a detached turn that did not end on `done` keeps its reply so far, interrupted; a
    /// finished one keeps it whole.
    #[test]
    fn a_detached_turn_keeps_its_reply_so_far_when_it_did_not_finish() {
        let failed = kept(Client::Detached { done: false }, true);
        assert_eq!(failed.get("content").as_str(), Some("QA partial words"));
        assert_eq!(failed.get("interrupted"), &JValue::Bool(true));
        let finished = kept(Client::Detached { done: true }, false);
        assert_eq!(finished.get("content").as_str(), Some("QA partial words"));
        assert_eq!(finished.get("interrupted"), &JValue::Undefined);
        let left = kept(Client::Left, false);
        assert_eq!(left.get("interrupted"), &JValue::Bool(true));
        assert_eq!(left.get("stopped"), &JValue::Undefined);
        assert_eq!(failed.get("stopped"), &JValue::Undefined);
    }

    /// #2968: a reply that ended on its card's answer after the client left is kept as that, not as interrupted.
    #[test]
    fn a_card_answered_after_the_client_left_is_not_an_interruption() {
        for reason in ["declined", "unanswered", "withdrawn"] {
            let mut saving = Saving::new(TurnRecord::at(1));
            for event in [
                r#"{"type":"tool","index":0,"name":"qa_write","args":"{}"}"#.to_owned(),
                r#"{"type":"tool_result","index":0,"name":"qa_write","text":"ERROR: not run","declined":true}"#.to_owned(),
                format!(r#"{{"type":"paused","reason":"{reason}","applied":0,"declined":["qa_write"]}}"#),
            ] {
                saving.observe(&js_json::parse(&event).unwrap(), true);
            }
            let store = Store::default();
            saving.finish(&store, Some("qa-chat"), true, "QA", Client::Left, 2);
            let entry = store.appended.borrow()[0].clone();
            assert_eq!(entry.get("interrupted"), &JValue::Undefined, "{reason}");
            assert_eq!(entry.get("paused").get("reason").as_str(), Some(reason));
            assert_eq!(
                js_json::stringify(entry.get("paused").get("declined")).unwrap(),
                r#"["qa_write"]"#
            );
            let JValue::Arr(calls) = entry.get("toolCalls") else {
                panic!("{reason}: no calls")
            };
            assert_eq!(calls[0].get("status").as_str(), Some("denied"));
        }
    }

    /// #2968: an approved call that ran after the client left ends the reply; it counts its change, or says that it ended there.
    #[test]
    fn a_call_approved_after_the_client_left_ends_the_reply_whole() {
        for applied in [true, false] {
            let mut saving = Saving::new(TurnRecord::at(1));
            for event in [
                r#"{"type":"tool","index":0,"name":"qa_write","args":"{}"}"#.to_owned(),
                format!(
                    r#"{{"type":"tool_result","index":0,"name":"qa_write","text":"ok","applied":{applied}}}"#
                ),
                r#"{"type":"paused","reason":"approved"}"#.to_owned(),
            ] {
                saving.observe(&js_json::parse(&event).unwrap(), true);
            }
            let store = Store::default();
            saving.finish(&store, Some("qa-chat"), true, "QA", Client::Left, 2);
            let entry = store.appended.borrow()[0].clone();
            assert_eq!(entry.get("interrupted"), &JValue::Undefined);
            assert_eq!(
                js_json::stringify(entry.get("paused")).unwrap(),
                format!(r#"{{"reason":"approved","applied":{}}}"#, u8::from(applied))
            );
        }
    }

    /// noevia-rs#974: a kept turn ended by `POST /api/chat/stop` keeps its reply so far marked `stopped`, never
    /// `interrupted`; one whose client only left keeps it interrupted.
    #[test]
    fn an_explicit_stop_keeps_the_reply_so_far_as_stopped() {
        let stopped = kept(Client::Stopped, false);
        assert_eq!(stopped.get("content").as_str(), Some("QA partial words"));
        assert_eq!(stopped.get("stopped"), &JValue::Bool(true));
        assert_eq!(stopped.get("interrupted"), &JValue::Undefined);
        let left = kept(Client::Left, false);
        assert_eq!(left.get("content").as_str(), Some("QA partial words"));
        assert_eq!(left.get("interrupted"), &JValue::Bool(true));
        assert_eq!(left.get("stopped"), &JValue::Undefined);
    }

    /// noevia-rs#974: stopped before any answer, the thinking is kept under the Stopped placeholder, as for an
    /// interrupted reply.
    #[test]
    fn an_explicit_stop_before_the_answer_keeps_the_thinking() {
        let mut saving = Saving::new(TurnRecord::at(1));
        let thinking = JValue::obj([
            ("type", JValue::from("reasoning")),
            ("text", JValue::from("QA thinking")),
        ]);
        saving.observe(&thinking, false);
        let store = Store::default();
        saving.finish(
            &store,
            Some("qa-chat"),
            true,
            "QA message",
            Client::Stopped,
            1,
        );
        let appended = store.appended.borrow();
        let entry = &appended[0];
        assert_eq!(entry.get("content").as_str(), Some(""));
        assert_eq!(
            entry.get("model").as_str(),
            Some(crate::record::STOPPED_SENDER)
        );
        assert_eq!(entry.get("reasoning").as_str(), Some("QA thinking"));
        assert_eq!(entry.get("stopped"), &JValue::Bool(true));
        assert_eq!(entry.get("interrupted"), &JValue::Undefined);
    }

    /// #4160: a repetition-cut turn saves the trimmed reply plus the "stopped repeating" failure
    /// note on every server-recorded path (kept detached web chat and left client), with or
    /// without `trimmedContent` on the error event.
    #[test]
    fn repetition_cut_saves_trimmed_reply_and_note_on_detached_and_left_paths() {
        let unit = "The quick brown fox jumps over the lazy dog. ";
        let looped = format!("Summary:\n{}", unit.repeat(96));
        let expected = format!("Summary:\n{}", unit.trim_end());
        for (client, send_trimmed) in [
            (Client::Detached { done: false }, true),
            (Client::Detached { done: false }, false),
            (Client::Left, true),
            (Client::Left, false),
        ] {
            let mut saving = Saving::new(TurnRecord::at(1));
            saving.observe(
                &JValue::obj([
                    ("type", JValue::from("delta")),
                    ("text", JValue::from(looped.as_str())),
                ]),
                false,
            );
            let mut err_fields = vec![
                ("type", JValue::from("error")),
                ("code", JValue::from("repetition_loop")),
                (
                    "text",
                    JValue::from(crate::native::text::REPETITION_STOP_WARNING),
                ),
            ];
            if send_trimmed {
                err_fields.push(("trimmedContent", JValue::from(expected.as_str())));
            }
            let err = JValue::obj(err_fields);
            // Kept detached turns observe errors with left=true (chat_native.rs `observe`).
            saving.observe(&err, true);
            saving.note_error(&err);
            let store = Store::default();
            saving.finish(&store, Some("qa-4160"), true, "QA prompt", client, 2);
            let appended = store.appended.borrow();
            assert_eq!(appended.len(), 1, "{client:?} send_trimmed={send_trimmed}");
            let entry = &appended[0];
            let content = entry.get("content").as_str().unwrap();
            assert!(
                content.starts_with("Summary:\n"),
                "prefix must survive: {content:?}"
            );
            assert!(
                content
                    .matches("The quick brown fox jumps over the lazy dog.")
                    .count()
                    <= 2,
                "stored message must be trimmed to <=2 copies: {content:?}"
            );
            assert_eq!(entry.get("error"), &JValue::Bool(true));
            assert_eq!(
                entry.get("failure").as_str(),
                Some(crate::native::text::REPETITION_STOP_WARNING)
            );
            assert_eq!(entry.get("interrupted"), &JValue::Undefined);
        }
    }

    /// #4160 (LOW #3): when `Client::Stopped` races a repetition cut, the saved entry keeps
    /// `error: true` and the "stopped repeating" failure note (with trimmed content).
    #[test]
    fn client_stopped_racing_repetition_cut_keeps_error_and_failure_note_4160() {
        let unit = "The quick brown fox jumps over the lazy dog. ";
        let looped = format!("Summary:\n{}", unit.repeat(96));
        let expected = format!("Summary:\n{}", unit.trim_end());
        let mut saving = Saving::new(TurnRecord::at(1));
        saving.observe(
            &JValue::obj([
                ("type", JValue::from("delta")),
                ("text", JValue::from(looped.as_str())),
            ]),
            false,
        );
        let err = JValue::obj([
            ("type", JValue::from("error")),
            ("code", JValue::from("repetition_loop")),
            ("repetitionSource", JValue::from("content")),
            (
                "text",
                JValue::from(crate::native::text::REPETITION_STOP_WARNING),
            ),
            ("trimmedContent", JValue::from(expected.as_str())),
        ]);
        saving.observe(&err, true);
        saving.note_error(&err);
        let store = Store::default();
        saving.finish(
            &store,
            Some("qa-4160-race"),
            true,
            "QA prompt",
            Client::Stopped,
            2,
        );
        let appended = store.appended.borrow();
        assert_eq!(appended.len(), 1);
        let entry = &appended[0];
        assert_eq!(entry.get("content").as_str(), Some(expected.as_str()));
        assert_eq!(entry.get("error"), &JValue::Bool(true));
        assert_eq!(
            entry.get("failure").as_str(),
            Some(crate::native::text::REPETITION_STOP_WARNING)
        );
        assert_eq!(entry.get("stopped"), &JValue::Undefined);
    }

    /// #4160 (HIGH #1): a reasoning-loop cut after a 300-row CSV keeps all 300 rows untouched.
    #[test]
    fn reasoning_loop_cut_preserves_300_row_csv_content_4160() {
        let header = "date,item,qty,price,status,warehouse\n";
        let row = "2026-01-01,widget,0,0.00,pending,warehouse-a\n";
        let csv = format!("{header}{}", row.repeat(300));
        let mut saving = Saving::new(TurnRecord::at(1));
        saving.observe(
            &JValue::obj([
                ("type", JValue::from("delta")),
                ("text", JValue::from(csv.as_str())),
            ]),
            false,
        );
        let err = JValue::obj([
            ("type", JValue::from("error")),
            ("code", JValue::from("repetition_loop")),
            ("repetitionSource", JValue::from("reasoning")),
            (
                "text",
                JValue::from(crate::native::text::REPETITION_STOP_WARNING),
            ),
        ]);
        saving.observe(&err, true);
        saving.note_error(&err);
        let store = Store::default();
        saving.finish(
            &store,
            Some("qa-4160-csv-reasoning"),
            true,
            "QA prompt",
            Client::Detached { done: false },
            2,
        );
        let appended = store.appended.borrow();
        assert_eq!(appended.len(), 1);
        let entry = &appended[0];
        assert_eq!(entry.get("content").as_str(), Some(csv.as_str()));
        assert_eq!(entry.get("error"), &JValue::Bool(true));
        assert_eq!(
            entry.get("failure").as_str(),
            Some(crate::native::text::REPETITION_STOP_WARNING)
        );
    }
}
