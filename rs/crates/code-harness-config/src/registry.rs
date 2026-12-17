//! The harness registry (plan 2026-12-03-9slot-autorouter §3.1, `GET /api/code/harnesses`): every
//! coding harness this build knows, the ways each signs in, and whether its permissions can be
//! pinned. Compiled in and static: what a deployment runs or what an account has signed in to is
//! the route's to say, never this table's. Nothing here names a token, a credential file or a path.

/// How an account makes a harness usable (§3.1 "Auth modes").
pub const API_KEY: &str = "api_key";
/// The CLI's own login, run by the person in the sandbox terminal (never scraped).
pub const CLI_LOGIN: &str = "cli_login";
/// The server's own models, no account.
pub const LOCAL: &str = "local";

/// One harness of the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// The id Code tasks and `pin_files_for` use (trimmed, exact).
    pub id: &'static str,
    /// The words the person sees.
    pub label: &'static str,
    /// The ways to sign in or to use it, in the order they are offered.
    pub auth_modes: &'static [&'static str],
    /// Whether it can run against this server's own models.
    pub local_endpoint: bool,
    /// The CLI runner's program whose own status command says whether this account is signed in
    /// (`claude`, `codex`); `None` for a harness that signs in with a key or none.
    pub cli: Option<&'static str>,
    /// Whether its permissions can be pinned (codex cannot: it is listed as `cannot_pin`).
    pub pinnable: bool,
}

/// The registry, in the order it is shown.
pub const REGISTRY: [Entry; 6] = [
    Entry {
        id: "opencode",
        label: "OpenCode",
        auth_modes: &[API_KEY, LOCAL],
        local_endpoint: true,
        cli: None,
        pinnable: true,
    },
    Entry {
        id: "claude-code",
        label: "Claude Code",
        auth_modes: &[CLI_LOGIN, API_KEY],
        local_endpoint: true,
        cli: Some("claude"),
        pinnable: true,
    },
    Entry {
        id: "qwen-code",
        label: "Qwen Code",
        auth_modes: &[API_KEY, LOCAL],
        local_endpoint: true,
        cli: None,
        pinnable: true,
    },
    Entry {
        id: "pi",
        label: "pi",
        auth_modes: &[LOCAL, API_KEY],
        local_endpoint: true,
        cli: None,
        pinnable: true,
    },
    Entry {
        id: "deepseek",
        label: "DeepSeek Harness",
        auth_modes: &[LOCAL],
        local_endpoint: true,
        cli: None,
        pinnable: true,
    },
    Entry {
        id: "codex",
        label: "Codex",
        auth_modes: &[CLI_LOGIN, API_KEY],
        local_endpoint: true,
        cli: Some("codex"),
        pinnable: false,
    },
];

/// The entry of a harness id (trimmed and exact, as `pin_files_for` reads it).
pub fn entry(id: &str) -> Option<&'static Entry> {
    REGISTRY.iter().find(|e| e.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{pin_files_for, PinOptions};

    #[test]
    fn the_registry_agrees_with_what_can_be_pinned() {
        for e in REGISTRY {
            let pinned = pin_files_for(&PinOptions {
                harness: Some(e.id),
                model: Some("qa-model"),
                engine: Some("http://127.0.0.1:9/v1"),
                ..PinOptions::default()
            });
            assert_eq!(pinned.is_ok(), e.pinnable, "{}: {:?}", e.id, pinned.err());
        }
    }

    #[test]
    fn ids_are_unique_and_every_row_can_be_used_some_way() {
        for (i, e) in REGISTRY.iter().enumerate() {
            assert!(!e.auth_modes.is_empty(), "{}", e.id);
            assert!(
                REGISTRY.iter().skip(i + 1).all(|o| o.id != e.id),
                "{}",
                e.id
            );
            assert_eq!(
                e.cli.is_some(),
                e.auth_modes.contains(&CLI_LOGIN),
                "{}",
                e.id
            );
        }
        assert!(entry("opencode").is_some());
        assert!(entry(" opencode").is_none());
    }
}
