//! Request classes and the queue policy (priority queue of the inference gate).
//!
//! One local chat model serves one request at a time, so a long background job used to hold the
//! slot while an interactive user waited behind it (first come, first served). Every request now
//! carries a class, `user > agent > background`; when the slot frees, the best class that waits goes
//! next (arrival order within a class). A generation that is running is never cancelled.

use serde::Serialize;

/// The class of a request. The derived order is the service order: `User` is served first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    /// Brain jobs, n8n, QA and canary probes, and anything that does not say what it is.
    #[default]
    Background,
    /// An agent loop or a tool continuation.
    Agent,
    /// A signed-in person's interactive chat.
    User,
}

impl Priority {
    /// The class named by `word`: exactly `user`, `agent` or `background`, in any letter case.
    /// Anything else (empty, padded, another word) is `None`.
    pub fn parse(word: &str) -> Option<Self> {
        if word.eq_ignore_ascii_case("user") {
            Some(Self::User)
        } else if word.eq_ignore_ascii_case("agent") {
            Some(Self::Agent)
        } else if word.eq_ignore_ascii_case("background") {
            Some(Self::Background)
        } else {
            None
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Agent => "agent",
            Self::User => "user",
        }
    }

    /// The next class up (the starvation guard); `User` stays `User`.
    #[must_use]
    pub fn promoted(self) -> Self {
        match self {
            Self::Background => Self::Agent,
            Self::Agent | Self::User => Self::User,
        }
    }

    /// `levels` classes up, stopping at `User`.
    #[must_use]
    pub fn promoted_by(self, levels: u64) -> Self {
        (0..levels.min(2)).fold(self, |class, _| class.promoted())
    }
}

/// Longest ticket id the gate accepts.
pub const MAX_TICKET_BYTES: usize = 64;

/// A ticket id is opaque: 1 to 64 characters of `[A-Za-z0-9_-]`.
pub fn valid_ticket(ticket: &str) -> bool {
    !ticket.is_empty()
        && ticket.len() <= MAX_TICKET_BYTES
        && ticket
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// What the caller says about an arriving request: its class and an optional ticket id, by which
/// its place in the queue can be read back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArrivalMeta {
    pub class: Priority,
    pub ticket: Option<String>,
    /// The request does not wait for the timed owner hold, on the model the last listing shows as loaded and
    /// awake. During the hold it gives way to a person who waits, whatever its class, keeps out of the
    /// reserved slot (when [`QueuePolicy::reserve_user_slot`] is on), and is never a reason to switch. The
    /// listing can be some seconds old, so the caller must forward it with `autoload=false`. Leases, and
    /// requests under one, are always held.
    pub hold_exempt: bool,
}

/// How waiting work is ordered and how much of one model runs at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuePolicy {
    /// Most requests (and leases) running on the resident model at once; `0` is no limit, which is
    /// the behaviour from before the priority queue (the engine's own parallel slots then queue
    /// whatever the gate lets through, first come first served).
    pub slots: usize,
    /// A waiter is promoted one class for every this-long it has waited (up to `user`), and among equals the oldest goes first, so a flood of better work delays but cannot starve it: a background request is served ahead of newer work after twice this long.
    pub max_background_wait_ms: u64,
    /// When true (opt-in; default false), derive each model's effective slot limit from its
    /// observed `total_slots` (capped by `slots` when `slots > 0`) and cap non-user admissions at
    /// `max(1, effective_slots - 1)` so one slot stays reserved for `Priority::User` whenever
    /// `effective_slots >= 2`.
    pub reserve_user_slot: bool,
}

impl Default for QueuePolicy {
    fn default() -> Self {
        Self {
            slots: 0,
            max_background_wait_ms: 600_000,
            reserve_user_slot: false,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn order_is_user_agent_background() {
        assert!(Priority::User > Priority::Agent);
        assert!(Priority::Agent > Priority::Background);
        assert_eq!(Priority::default(), Priority::Background);
    }

    #[test]
    fn parse_is_exact_words_in_any_case() {
        assert_eq!(Priority::parse("user"), Some(Priority::User));
        assert_eq!(Priority::parse("USER"), Some(Priority::User));
        assert_eq!(Priority::parse("Agent"), Some(Priority::Agent));
        assert_eq!(Priority::parse("bAcKgRoUnD"), Some(Priority::Background));
        for bad in ["", " user", "user ", "users", "admin", "u", "user,agent"] {
            assert_eq!(Priority::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn promotion_stops_at_user() {
        assert_eq!(Priority::Background.promoted(), Priority::Agent);
        assert_eq!(Priority::Agent.promoted(), Priority::User);
        assert_eq!(Priority::User.promoted(), Priority::User);
    }

    #[test]
    fn ticket_ids() {
        assert!(valid_ticket("a1_B-2"));
        assert!(valid_ticket(&"x".repeat(64)));
        assert!(!valid_ticket(""));
        assert!(!valid_ticket(&"x".repeat(65)));
        assert!(!valid_ticket("a b"));
        assert!(!valid_ticket("a/b"));
        assert!(!valid_ticket("é"));
    }
}
