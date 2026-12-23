//! Engine Live: `GET /api/v1/engine-slots`, how full each slot of the running engine is and how many
//! of its drafted tokens it kept.
//!
//! The engine's own `/slots` would say it too, but asking it wakes a sleeping model and restarts its
//! idle timer, and `/metrics` only has totals per model. The engine already writes both figures to its
//! log for every request, with the slot's number, and this service already reads that log. So this
//! reads the log and asks the engine nothing.
//!
//! Only numbers leave this module. A log can quote what people wrote, so a line counts only when it
//! starts the way the engine starts its own slot lines, and nothing but its digits is kept. A figure
//! the log does not have is null, never a guess.

use crate::backend_stats::{BackendStats, Logs};
use serde_json::{json, Value};
use std::{
    collections::{hash_map::DefaultHasher, BTreeMap, HashMap, VecDeque},
    hash::{Hash as _, Hasher as _},
    sync::Arc,
    time::{Duration, Instant},
};

/// One answer serves every caller for this long; a failed read is not repeated for longer.
const CACHE: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(30);
/// Finding the engine's containers inspects every container, so it is not done on each read.
const NAMES: Duration = Duration::from_secs(60);
/// The longest one read of every container may take.
const BOUND: Duration = Duration::from_secs(10);
/// The usual read, and the one that starts over (both are reads the Docker allowlist already has).
const SHORT_LINES: usize = 800;
const MAX_CONTAINERS: usize = 4;
/// Engine processes remembered per container (each model load starts a new one, on a new port).
const MAX_PROCESSES: usize = 16;
const MAX_SLOTS: u32 = 64;
/// Draft acceptance covers this many finished replies of a slot: one short reply says little.
const REPLIES: usize = 20;

#[derive(Debug, Default, Clone, PartialEq)]
struct Slot {
    working: bool,
    used: Option<u64>,
    size: Option<u64>,
    /// (accepted, drafted) of the last replies that drafted anything, oldest first.
    drafts: VecDeque<(u64, u64)>,
}

/// One engine process, named by the port in its log prefix.
#[derive(Debug, Default, Clone, PartialEq)]
struct Process {
    /// Whether its slots draw on one shared context; `None` when its start is not in the log.
    shared: Option<bool>,
    slots: BTreeMap<u32, Slot>,
    /// When it last wrote (a running count, not a time).
    seen: u64,
}

#[derive(Debug, Default)]
struct Reading {
    processes: HashMap<u16, Process>,
    lines: u64,
}

/// The digits after `key` in `msg`.
fn after(msg: &str, key: &str) -> Option<u64> {
    let rest = msg.get(msg.find(key)? + key.len()..)?.trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest.get(..end)?.parse().ok()
}

/// `text` past its first word and the spaces after it.
fn skip_word(text: &str) -> Option<&str> {
    let text = text.trim_start();
    Some(text.get(text.find(' ')?..)?.trim_start())
}

/// A log line as the engine writes it: the port, the slot when a slot wrote it, and the message.
/// `<docker time> [<port>] <engine time> <level> slot <function>: id <n> | task <n> | <message>` or
/// `… srv <function>: <message>`.
fn split(line: &str) -> Option<(u16, Option<u32>, &str)> {
    let rest = skip_word(line)?.strip_prefix('[')?;
    let (port, rest) = rest.split_once("] ")?;
    let port = port.parse().ok()?;
    let rest = skip_word(skip_word(rest)?)?;
    if let Some(rest) = rest.strip_prefix("srv ") {
        let (function, message) = rest.split_once(": ")?;
        return (!function.trim().contains(' ')).then_some((port, None, message.trim()));
    }
    let (function, rest) = rest.strip_prefix("slot ")?.split_once(": id ")?;
    if function.trim().contains(' ') {
        return None;
    }
    let (id, rest) = rest.split_once('|')?;
    let id = id.trim().parse().ok().filter(|id| *id < MAX_SLOTS)?;
    let (task, message) = rest.split_once('|')?;
    task.trim().strip_prefix("task ")?;
    Some((port, Some(id), message.trim()))
}

impl Reading {
    fn line(&mut self, line: &str) {
        let Some((port, slot, msg)) = split(line) else {
            return;
        };
        self.lines += 1;
        if !self.processes.contains_key(&port) && self.processes.len() >= MAX_PROCESSES {
            let oldest = self.processes.iter().min_by_key(|(_, p)| p.seen);
            if let Some(port) = oldest.map(|(port, _)| *port) {
                self.processes.remove(&port);
            }
        }
        let process = self.processes.entry(port).or_default();
        process.seen = self.lines;
        let Some(id) = slot else {
            if msg.starts_with("initializing") && msg.contains("n_slots = ") {
                // A new process: nothing an earlier one on this port said is true of it.
                let size = after(msg, "n_ctx_slot = ");
                let count = after(msg, "n_slots = ").unwrap_or(0);
                process.shared = msg
                    .split_once("kv_unified = '")
                    .map(|(_, v)| v.starts_with("true"));
                process.slots = (0..MAX_SLOTS)
                    .take_while(|id| u64::from(*id) < count)
                    .map(|id| {
                        let slot = Slot {
                            used: Some(0),
                            size,
                            ..Slot::default()
                        };
                        (id, slot)
                    })
                    .collect();
            } else if msg.starts_with("server is entering sleeping state") {
                for slot in process.slots.values_mut() {
                    slot.used = Some(0);
                    slot.working = false;
                }
            }
            return;
        };
        let slot = process.slots.entry(id).or_default();
        if msg.starts_with("processing task") {
            slot.working = true;
        } else if msg.starts_with("new slot, n_ctx = ") {
            slot.size = after(msg, "n_ctx = ").or(slot.size);
        } else if msg.starts_with("new prompt, n_ctx_slot = ") {
            slot.size = after(msg, "n_ctx_slot = ").or(slot.size);
        } else if msg.starts_with("clearing prompt with ") {
            slot.used = Some(0);
        } else if msg.starts_with("cached n_tokens = ") || msg.starts_with("prompt processing") {
            slot.used = after(msg, "n_tokens = ").or(slot.used);
        } else if msg.starts_with("init sampler, ") {
            // The whole prompt is in; the reply grows from here, and its length comes at its end.
            slot.used = after(msg, ", total = ").or(slot.used);
        } else if msg.starts_with("stop processing: ") {
            slot.used = after(msg, "n_tokens = ").or(slot.used);
            slot.working = false;
        } else if msg.starts_with("draft acceptance = ") {
            let counts = after(msg, "(").zip(after(msg, "accepted /"));
            if let Some((accepted, drafted)) = counts.filter(|(a, d)| *d > 0 && a <= d) {
                slot.drafts.push_back((accepted, drafted));
                if slot.drafts.len() > REPLIES {
                    slot.drafts.pop_front();
                }
            }
        }
    }

    /// The processes that have slots, the one that wrote last first.
    fn view(&self) -> Vec<Value> {
        let mut processes: Vec<_> = self
            .processes
            .iter()
            .filter(|(_, p)| !p.slots.is_empty())
            .collect();
        processes.sort_by_key(|(_, p)| std::cmp::Reverse(p.seen));
        processes
            .into_iter()
            .map(|(port, p)| {
                let slots: Vec<Value> = p.slots.iter().map(|(id, s)| s.view(*id)).collect();
                json!({"port": port, "sharedContext": p.shared, "slots": slots})
            })
            .collect()
    }
}

impl Slot {
    fn view(&self, id: u32) -> Value {
        let sum = |pick: fn(&(u64, u64)) -> u64| -> Option<u64> {
            (!self.drafts.is_empty()).then(|| self.drafts.iter().map(pick).sum())
        };
        json!({
            "id": id,
            "working": self.working,
            "contextUsed": self.used,
            "contextSize": self.size,
            "draftAccepted": sum(|d| d.0),
            "draftGenerated": sum(|d| d.1),
            "draftReplies": self.drafts.len(),
        })
    }
}

fn fingerprint(line: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    hasher.finish()
}

/// What one container's log has said so far.
#[derive(Default)]
struct Follower {
    id: String,
    /// The last line read (its fingerprint: the text itself is not kept). Docker's time is part of
    /// it, so no two lines are the same.
    last: Option<u64>,
    reading: Reading,
}

impl Follower {
    /// Takes the lines after the last one read; `false` when that one is not in `text` any more.
    fn advance(&mut self, text: &str) -> bool {
        let lines: Vec<&str> = text.lines().collect();
        let Some(last) = self.last else {
            return false;
        };
        let Some(at) = lines.iter().rposition(|l| fingerprint(l) == last) else {
            return false;
        };
        self.take(lines.get(at + 1..).unwrap_or_default());
        true
    }

    fn restart(&mut self, id: String, text: &str) {
        *self = Follower {
            id,
            ..Follower::default()
        };
        self.take(&text.lines().collect::<Vec<_>>());
    }

    fn take(&mut self, lines: &[&str]) {
        for line in lines {
            self.reading.line(line);
        }
        if let Some(line) = lines.last() {
            self.last = Some(fingerprint(line));
        }
    }
}

#[derive(Default)]
struct State {
    names: Option<(Instant, Vec<String>)>,
    followers: HashMap<String, Follower>,
    answer: Option<(Instant, Option<Value>)>,
}

pub struct EngineSlots {
    stats: Arc<BackendStats>,
    state: tokio::sync::Mutex<State>,
}

impl EngineSlots {
    pub fn new(stats: Arc<BackendStats>) -> Self {
        Self {
            stats,
            state: Default::default(),
        }
    }

    /// `{"engines":[{"port":…,"sharedContext":…,"slots":[…]}]}`; `None` when no log could be read.
    /// The read runs on its own, so a caller that gives up does not throw a long first read away.
    pub async fn get(self: &Arc<Self>) -> Option<Value> {
        let this = Arc::clone(self);
        tokio::spawn(async move { this.answer().await })
            .await
            .ok()
            .flatten()
    }

    async fn answer(&self) -> Option<Value> {
        let mut state = self.state.lock().await;
        if let Some((at, answer)) = &state.answer {
            if at.elapsed() < if answer.is_some() { CACHE } else { RETRY } {
                return answer.clone();
            }
        }
        let read = tokio::time::timeout(BOUND, self.read(&mut state)).await;
        let answer = read
            .ok()
            .flatten()
            .map(|engines| json!({ "engines": engines }));
        state.answer = Some((Instant::now(), answer.clone()));
        answer
    }

    async fn read(&self, state: &mut State) -> Option<Vec<Value>> {
        let names = match state.names.take().filter(|(at, _)| at.elapsed() < NAMES) {
            Some(known) => known,
            None => {
                let mut names = self.stats.effective_names().await;
                names.truncate(MAX_CONTAINERS);
                (Instant::now(), names)
            }
        };
        state.names = Some(names.clone());
        let (names, followers) = (names.1, &mut state.followers);
        followers.retain(|name, _| names.contains(name));
        let mut engines = Vec::new();
        let mut any = false;
        for name in names {
            let follower = followers.entry(name.clone()).or_default();
            if self.follow(&name, follower).await {
                any = true;
                engines.extend(follower.reading.view());
            } else {
                // Not read: what it said before may no longer be so.
                followers.remove(&name);
            }
        }
        any.then_some(engines)
    }

    async fn follow(&self, name: &str, follower: &mut Follower) -> bool {
        if follower.last.is_some() {
            match self.stats.log_tail(name, SHORT_LINES).await {
                Some((id, Logs::Text(text))) if id == follower.id && follower.advance(&text) => {
                    return true
                }
                Some((_, Logs::Text(_))) => {}
                _ => return false,
            }
        }
        match self.stats.log_tail(name, 20_000).await {
            Some((id, Logs::Text(text))) => {
                follower.restart(id, &text);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
#[path = "engine_slots/tests.rs"]
mod tests;
