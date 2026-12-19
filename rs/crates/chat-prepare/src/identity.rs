//! noevia-rs#994 / #4031: re-export of `chat_turn::identity` so `chat-prepare` and `chat-turn`
//! share a single source of truth for the runtime identity and bound-tool capability block.

pub use chat_turn::identity::*;
