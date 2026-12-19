//! The Brain's memory view layer (buildout 1E, phase 1): the seven memory kinds as VIEWS over the stores that
//! exist, with provenance, correction, expiry, deletion and deterministic conflict resolution, plus a
//! retrieval, ranking and grounded-answer path with abstention.
//!
//! No schema change. An [`Item`] is read from a block of the existing markdown pages (or built from a flat
//! list such as the legacy account memory); what the pages never had (a subject to conflict on, an expiry,
//! a correction, a tombstone) is carried as extra block properties (`subject::`, `at::`, `expires::`,
//! `status::`, `superseded-by::`, `deleted-at::`, `pinned::`) that older code ignores and the writer keeps
//! (user blocks are kept byte for byte). See `docs/brain/INVENTORY.md` for the stores and the kind table.
//!
//! The Diary is sealed: nothing here names, reads or indexes it, and [`Source`] has no Diary variant.
//!
//! Isolation: every item has an owner account; [`MemoryView`] keeps one index per owner and every read takes
//! the viewer's account, so account B can never get account A's item, text or vector. Scope (global,
//! project, chat) is then checked by the existing [`crate::scope::PolicyGate`].
mod answer;
mod block;
mod index;
mod load;
mod model;
mod retrieve;
mod view;

pub use answer::{answer, Abstain, Answer, AnswerConfig};
pub use block::{parse_block, render_block};
pub use index::{cosine, Embedder};
pub use load::{load_graph, Hidden, LoadConfig, Loaded};
pub use model::{kind_of, Item, Kind, Note, Provenance, Source, Status, ALL_KINDS};
pub use retrieve::{tokens, Hit, Query, SEMANTIC_FLOOR};
pub use view::{resolve, MemoryError, MemoryView};
