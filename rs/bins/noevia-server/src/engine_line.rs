//! One line for one whole answer (`NOEVIA_LIVE_STATUS=1`, live_state.rs). An answer with tools is many model calls, each
//! with a feed of its own at the inference gate; here they become one: the event `engine` on the chat's own stream,
//! always the whole state, and the same object for a page that comes back (`POST /api/chat/running`).
//!
//! - The gate's feed (`GET /gate/v1/events`, server-sent events) is followed from inside the turn, with the turn's own
//!   ticket and the user lane's secret. Neither goes any further, and of the gate's object only known fields do:
//!   numbers, yes/no and short code words.
//! - What only this server knows wins while it lasts: summing up older messages, a tool at work, a card that waits.
//! - `final` comes once, when the answer is over, never between two calls.
//! - A change of `state` always goes out at once; anything else once a second, the newest one.
//! - A gate without the feed (404), one that is full or one that breaks off: the turn's own events are what is left,
//!   and the place in line is read as before (`queue`).
//!
//! Nothing here is written to a file, a log or the saved reply.
use crate::chat_detach::Detach;
use crate::live_state::{Doing, Live};
use axum::body::Bytes;
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Same state, new numbers: this often at most.
const EVERY: Duration = Duration::from_secs(1);
/// The gate says something every 15 s; after this long without a byte the feed is given up.
const SILENT: Duration = Duration::from_secs(45);
/// One event of the feed is a few hundred bytes.
const EVENT_CAP: usize = 16 * 1024;
/// A feed that broke off is asked for again this often.
const TRIES: u32 = 3;

/// Where the events go: the turn's stream, held weakly.
pub type Out = Box<dyn Fn(Bytes) + Send + Sync>;

#[derive(Default)]
struct State {
    own: Option<Live>,
    /// The gate's newest object of the lease followed now.
    gate: Option<Map<String, Value>>,
    /// Which lease is followed; what an earlier one still says is dropped.
    lease: u64,
    /// The last thing sent, without its running number and time.
    sent: Option<Value>,
    sent_at: Option<Instant>,
    seq: u64,
    over: bool,
}

pub struct Line {
    state: Mutex<State>,
    out: Out,
    detach: Option<Arc<Detach>>,
}

/// A code word, never a text: short, lower case, nothing else in it.
fn word(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        (1..=24).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    })
}

fn plain(v: &Value) -> bool {
    v.is_null() || v.is_number() || v.is_boolean() || word(v)
}

/// The gate's object with its known fields only. `None`: it is not one (`v` other than 1, no state).
pub fn known(raw: &Value) -> Option<Map<String, Value>> {
    const PARTS: [(&str, &[&str]); 5] = [
        ("wait", &["position", "behind", "leftS"]),
        (
            "read",
            &[
                "total", "kept", "done", "pct", "tokPerS", "leftS", "anew", "why",
            ],
        ),
        ("write", &["tokens", "tokPerS", "thinking"]),
        ("slowedBy", &["kind"]),
        ("end", &["why", "retry", "readS", "writeS", "tokens"]),
    ];
    if raw.get("v")?.as_u64()? != 1 || !word(raw.get("state")?) {
        return None;
    }
    let mut out = Map::new();
    for k in ["v", "at", "state", "since"] {
        let v = raw.get(k).filter(|v| plain(v)).cloned();
        out.insert(k.into(), v.unwrap_or(Value::Null));
    }
    for (part, fields) in PARTS {
        let taken = raw.get(part).and_then(Value::as_object).map(|o| {
            let kept = fields.iter().filter_map(|f| {
                let v = o.get(*f).filter(|v| plain(v))?;
                Some(((*f).to_owned(), v.clone()))
            });
            Value::Object(kept.collect())
        });
        out.insert(part.into(), taken.unwrap_or(Value::Null));
    }
    Some(out)
}

impl State {
    /// What holds now: this server's own word where only it knows, else the gate's, else its own again.
    fn now(&self) -> Option<Map<String, Value>> {
        let own = || match self.own.as_ref().map(Live::json) {
            Some(Value::Object(o)) => Some(o),
            _ => None,
        };
        let Some(gate) = &self.gate else {
            return own();
        };
        let says = gate.get("state").and_then(Value::as_str).unwrap_or("");
        let busy = !matches!(says, "between" | "done" | "stopped" | "failed");
        let mine = match self.own.as_ref().map(Live::doing) {
            Some(Doing::Tool | Doing::Asking | Doing::Shortening) => true,
            // Words have come: the gate is a moment behind.
            Some(Doing::Writing { .. }) => says != "writing",
            _ => false,
        };
        if busy && !mine {
            Some(gate.clone())
        } else {
            own()
        }
    }
}

/// Whether going from one to the other is a change to tell at once.
fn turns(from: Option<&Value>, to: &Value) -> bool {
    from.is_none_or(|f| {
        let thinks = |v: &Value| v.pointer("/write/thinking").and_then(Value::as_bool);
        // One that doesn't say whether it thinks tells no change.
        let turned = matches!((thinks(f), thinks(to)), (Some(a), Some(b)) if a != b);
        f.get("state") != to.get("state") || turned
    })
}

impl Line {
    pub fn new(out: Out, detach: Option<Arc<Detach>>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            out,
            detach,
        })
    }

    /// What the turn itself knows it is doing.
    pub fn own(&self, doing: Doing, now: i64) {
        self.change(|s| s.own = Some(Live::after(s.own.as_ref(), doing, now)));
    }

    /// A new lease: its feed replaces the one before.
    pub fn lease(&self) -> u64 {
        let mut n = 0;
        self.change(|s| {
            s.lease += 1;
            s.gate = None;
            n = s.lease;
        });
        n
    }

    /// The gate's word about `lease`; `None` when its feed is over.
    pub fn gate(&self, lease: u64, told: Option<Map<String, Value>>) {
        self.change(|s| {
            if s.lease == lease {
                s.gate = told;
            }
        });
    }

    /// Whether the gate's feed speaks now, so that nobody has to ask for the place in line.
    pub fn followed(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.gate.is_some())
    }

    /// The answer is over: `state` is `done` or `failed`. The last word, and the only one with `final`.
    pub fn end(&self, state: &str, now: i64) {
        let Ok(mut s) = self.state.lock() else { return };
        if s.over {
            return;
        }
        let last = s.gate.as_ref().and_then(|g| g.get("end")).cloned();
        let object = json!({
            "v": 1, "at": now, "state": state, "since": now, "wait": null, "read": null, "write": null,
            "slowedBy": null, "end": last,
        });
        self.send(&mut s, object, true);
        s.over = true;
    }

    /// Sends what waited for its second ([`EVERY`]).
    pub fn tick(&self) {
        self.change(|_| {});
    }

    fn change(&self, f: impl FnOnce(&mut State)) {
        let Ok(mut s) = self.state.lock() else { return };
        if s.over {
            return;
        }
        f(&mut s);
        let Some(now) = s.now().map(Value::Object) else {
            return;
        };
        if let Some(d) = &self.detach {
            d.note_live(with_final(now.clone(), false));
        }
        let mut same = now.clone();
        if let Some(o) = same.as_object_mut() {
            o.remove("at");
        }
        if s.sent.as_ref() == Some(&same) {
            return;
        }
        let due = s.sent_at.is_none_or(|t| t.elapsed() >= EVERY);
        if turns(s.sent.as_ref(), &same) || due {
            s.sent = Some(same);
            self.send(&mut s, now, false);
        }
    }

    fn send(&self, s: &mut State, object: Value, last: bool) {
        s.seq += 1;
        s.sent_at = Some(Instant::now());
        let mut object = with_final(object, last);
        if let Some(o) = object.as_object_mut() {
            o.insert("seq".into(), s.seq.into());
        }
        // `type` first: that is how the stream's reader knows an event (chat_wire.rs).
        let fields = object.to_string();
        let line = format!("{{\"type\":\"engine\",{}\n", fields.trim_start_matches('{'));
        (self.out)(Bytes::from(line));
    }
}

fn with_final(mut object: Value, last: bool) -> Value {
    if let Some(o) = object.as_object_mut() {
        o.insert("final".into(), last.into());
    }
    object
}

/// Takes the feed's bytes and gives its objects.
#[derive(Default)]
pub struct Reader {
    held: Vec<u8>,
}

impl Reader {
    /// The objects that `bytes` completed. `None`: this is no such feed.
    pub fn take(&mut self, bytes: &[u8]) -> Option<Vec<Value>> {
        self.held.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(end) = self.held.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.held.drain(..=end).collect();
            // One object, one `data:` line; names, numbers and keep-alives say nothing more.
            let Some(data) = line.strip_prefix(b"data:") else {
                continue;
            };
            out.push(serde_json::from_slice(data).ok()?);
        }
        if self.held.len() > EVENT_CAP {
            return None;
        }
        Some(out)
    }
}

/// Follows the gate's feed for one lease until it says `final`, the turn is gone or it cannot be had.
pub async fn follow(
    line: std::sync::Weak<Line>,
    gate: Arc<crate::model_maint::gate::Gate>,
    ticket: String,
    lease: u64,
) {
    for _ in 0..TRIES {
        let Some(mut res) = gate.events(&ticket).await else {
            break;
        };
        let mut reader = Reader::default();
        while let Ok(Ok(Some(bytes))) = tokio::time::timeout(SILENT, res.chunk()).await {
            let Some(objects) = reader.take(&bytes) else {
                break;
            };
            let Some(line) = line.upgrade() else { return };
            for object in objects {
                line.gate(lease, known(&object));
                if object.get("final") == Some(&Value::Bool(true)) {
                    return;
                }
            }
        }
        // Old numbers are no longer true.
        let Some(line) = line.upgrade() else { return };
        line.gate(lease, None);
        drop(line);
        tokio::time::sleep(EVERY).await;
    }
}

/// Lets the newest numbers out each second while the turn is there.
pub async fn keep_time(line: std::sync::Weak<Line>) {
    loop {
        tokio::time::sleep(EVERY).await;
        let Some(line) = line.upgrade() else { return };
        line.tick();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    type Sent = Arc<Mutex<Vec<Value>>>;

    fn line() -> (Arc<Line>, Sent) {
        let sent = Sent::default();
        let to = Arc::clone(&sent);
        let out = move |b: Bytes| {
            assert!(b.starts_with(b"{\"type\":\"engine\","), "{b:?}");
            to.lock().unwrap().push(serde_json::from_slice(&b).unwrap());
        };
        (Line::new(Box::new(out), None), sent)
    }

    fn told(state: &str, more: Value) -> Map<String, Value> {
        let mut o = json!({"v": 1, "seq": 9, "call": 1, "at": 5, "state": state, "since": 1, "final": false});
        for (k, v) in more.as_object().unwrap() {
            o[k] = v.clone();
        }
        known(&o).unwrap()
    }

    fn states(sent: &Sent) -> Vec<String> {
        let sent = sent.lock().unwrap();
        let state = |v: &Value| v["state"].as_str().unwrap().to_owned();
        sent.iter().map(state).collect()
    }

    #[test]
    fn only_known_numbers_and_code_words_get_through() {
        let raw = json!({"v": 1, "state": "reading", "at": 3, "since": 2, "ticket": "qsecret", "seq": 4,
            "read": {"total": 100, "pct": 45, "anew": "partly", "why": "Some words of a chat", "title": "x"},
            "wait": "text", "end": {"why": "finished", "readS": 2.5}, "model": "private name"});
        let got = Value::Object(known(&raw).unwrap());
        assert_eq!(
            got,
            json!({"v": 1, "state": "reading", "at": 3, "since": 2, "wait": null, "write": null, "slowedBy": null,
                "read": {"total": 100, "pct": 45, "anew": "partly"}, "end": {"why": "finished", "readS": 2.5}})
        );
        for not in [
            json!({"v": 2, "state": "reading"}),
            json!({"v": 1}),
            json!({"v": 1, "state": "Reading a private chat"}),
            json!([]),
        ] {
            assert!(known(&not).is_none(), "{not}");
        }
        // A new word is passed on: the page treats it as working.
        assert!(known(&json!({"v": 1, "state": "dreaming"})).is_some());
    }

    #[test]
    fn many_calls_are_one_line_with_one_end() {
        let (l, sent) = line();
        l.own(Doing::Working, 1);
        let one = l.lease();
        l.gate(one, Some(told("waiting", json!({"wait": {"position": 2}}))));
        l.gate(one, Some(told("reading", json!({"read": {"pct": 1}}))));
        l.own(Doing::Writing { thinking: false }, 2);
        l.gate(one, Some(told("writing", json!({"write": {"tokens": 3}}))));
        l.gate(
            one,
            Some(told("between", json!({"end": {"why": "finished"}}))),
        );
        l.own(Doing::Tool, 3);
        // The tool runs on whatever the gate says, and a second lease in the middle of it changes nothing.
        let two = l.lease();
        l.gate(two, Some(told("waiting", json!({}))));
        l.own(Doing::Working, 4);
        l.gate(two, Some(told("reading", json!({}))));
        // The first lease's feed is no longer listened to.
        l.gate(one, Some(told("loading", json!({}))));
        l.gate(two, Some(told("done", json!({"end": {"why": "length"}}))));
        l.own(Doing::Working, 5);
        l.end("done", 6);
        l.end("failed", 7);
        l.own(Doing::Tool, 8);
        let all = states(&sent);
        assert_eq!(
            all,
            [
                "working", "waiting", "reading", "writing", "tool", "waiting", "reading",
                "working", "done"
            ],
        );
        let sent = sent.lock().unwrap();
        let last = sent.last().unwrap();
        assert_eq!(
            (&last["final"], &last["end"]["why"]),
            (&json!(true), &json!("length"))
        );
        assert_eq!(sent.iter().filter(|v| v["final"] == true).count(), 1);
        let seqs: Vec<u64> = sent.iter().map(|v| v["seq"].as_u64().unwrap()).collect();
        assert_eq!(seqs, (1..=9).collect::<Vec<u64>>());
    }

    #[test]
    fn numbers_wait_their_second_and_the_newest_wins_but_a_change_never_waits() {
        let (l, sent) = line();
        let n = l.lease();
        for pct in 1..=50 {
            l.gate(n, Some(told("reading", json!({"read": {"pct": pct}}))));
        }
        assert_eq!(sent.lock().unwrap().len(), 1);
        std::thread::sleep(EVERY);
        l.tick();
        assert_eq!(sent.lock().unwrap()[1]["read"]["pct"], 50);
        l.tick();
        l.gate(
            n,
            Some(told(
                "writing",
                json!({"write": {"tokens": 1, "thinking": true}}),
            )),
        );
        l.gate(
            n,
            Some(told(
                "writing",
                json!({"write": {"tokens": 2, "thinking": false}}),
            )),
        );
        l.gate(n, None);
        assert_eq!(states(&sent), ["reading", "reading", "writing", "writing"]);
    }

    #[test]
    fn the_feed_is_read_in_any_pieces() {
        let feed = b": keep-alive\n\nevent: status\ndata: {\"v\":1,\"state\":\"waiting\"}\n\nevent: status\ndata: {\"v\":1,\"state\":\"reading\"}\n\n";
        for size in [1, 7, 500] {
            let mut r = Reader::default();
            let mut got = Vec::new();
            for piece in feed.chunks(size) {
                got.extend(r.take(piece).unwrap());
            }
            let states: Vec<_> = got.iter().map(|v| v["state"].clone()).collect();
            assert_eq!(states, ["waiting", "reading"], "{size}");
        }
        assert!(Reader::default().take(&vec![b'x'; EVENT_CAP + 1]).is_none());
        assert!(Reader::default().take(b"data: <html>\n").is_none());
    }
}
