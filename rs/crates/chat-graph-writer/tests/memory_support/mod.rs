//! Synthetic fixtures for the memory view tests. Invented people, places and facts only: no real Diary
//! content and no real user data.
#![allow(dead_code)]
use chat_graph_writer::memory::{Embedder, Item, Kind, MemoryView, Source};
use chat_graph_writer::scope::{Caller, Settings, Target};
use std::sync::Arc;

pub const A: &str = "acct-a";
pub const B: &str = "acct-b";
pub const NOW: i64 = 1_800_000_000_000;
pub const DAY: i64 = 86_400_000;

/// A hashed bag-of-words embedder: deterministic, no model. `salt` makes a different "model".
pub struct Hashed {
    pub name: String,
    pub salt: u64,
    pub dim: usize,
}

impl Hashed {
    pub fn arc(name: &str, salt: u64) -> Arc<dyn Embedder> {
        Arc::new(Hashed {
            name: name.to_owned(),
            salt,
            dim: 1024,
        })
    }
}

impl Embedder for Hashed {
    fn id(&self) -> &str {
        &self.name
    }
    fn embed(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0f32; self.dim];
        for t in chat_graph_writer::memory::tokens(text) {
            let mut h = self.salt ^ 0xcbf2_9ce4_8422_2325;
            for b in t.bytes() {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
            let slot = (h % self.dim as u64) as usize;
            if let Some(x) = v.get_mut(slot) {
                *x += 1.0;
            }
        }
        v
    }
}

pub fn item(id: &str, owner: &str, scope: Target, source: Source, text: &str, at: i64) -> Item {
    Item::new(id, owner, scope, source, text, at)
}

pub fn global(id: &str, owner: &str, source: Source, text: &str, at: i64) -> Item {
    item(id, owner, Target::Global, source, text, at)
}

/// A free chat on a local model with everything switched on.
pub fn caller() -> Caller {
    Caller::free_chat("chat-1")
}

pub fn settings() -> Settings {
    Settings::ON
}

/// The shared synthetic corpus of account A.
pub fn corpus() -> MemoryView {
    let mut v = MemoryView::new();
    let items = [
        global(
            "p1",
            A,
            Source::Profile,
            "Maren prefers metric units in every plan",
            NOW - 10 * DAY,
        ),
        global(
            "p2",
            A,
            Source::AccountMemory,
            "Maren keeps bees behind the orchard fence",
            NOW - 200 * DAY,
        ),
        global(
            "t1",
            A,
            Source::TopicPage,
            "Tomato seedlings need 14 hours of grow light",
            NOW - 30 * DAY,
        ),
        global(
            "t2",
            A,
            Source::TopicPage,
            "Compost heap turns every second Sunday",
            NOW - 60 * DAY,
        ),
        global(
            "j1",
            A,
            Source::Journal,
            "Repotted the lemon tree after the cold snap",
            NOW - 5 * DAY,
        ),
        global(
            "r1",
            A,
            Source::CorrectionLog,
            "Never schedule watering before sunrise",
            NOW - 20 * DAY,
        ),
        global(
            "m1",
            A,
            Source::ToolLog,
            "The soil probe needs recalibration after battery swaps",
            NOW - 40 * DAY,
        ),
    ];
    for i in items {
        v.insert(i).unwrap_or(false);
    }
    v
}

pub fn kinds() -> [Kind; 7] {
    chat_graph_writer::memory::ALL_KINDS
}
