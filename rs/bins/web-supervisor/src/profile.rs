//! Hardening profile gate and Code-mode worktree helper detection.
//!
//! Native port of `trim_ws()`, `code_mode_detect()`, `worktree_helper_configured()`, and
//! `profile_gate()` from `build/web-supervisor.sh` (including the #4325 worktree-helper gate).
//! Both `build/web-supervisor.sh` and this module fail closed on invalid or partial helper
//! configuration.

use crate::env::Env;

/// Environment variable holding the absolute Unix socket path for `code-worktree-helper`.
pub const WORKTREE_HELPER_SOCKET_ENV: &str = "NOEVIA_CODE_WORKTREE_HELPER_SOCKET";
/// Environment variable holding the absolute token file path for `code-worktree-helper`.
pub const WORKTREE_HELPER_TOKEN_FILE_ENV: &str = "NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE";

/// Detected Code-mode state from the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeMode {
    On,
    Off,
    Unknown,
}

impl CodeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Unknown => "unknown",
        }
    }
}

/// Source that determined [`CodeMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeModeSource {
    Flag,
    Endpoint,
    User,
    FlagUnparsed,
    Unset,
}

impl CodeModeSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Endpoint => "endpoint",
            Self::User => "user",
            Self::FlagUnparsed => "flag-unparsed",
            Self::Unset => "unset",
        }
    }
}

/// Result of evaluating the supervisor profile gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileOutcome {
    pub allowed: bool,
    pub code_mode: CodeMode,
    pub code_mode_source: CodeModeSource,
    pub worktree_helper_configured: bool,
    pub profile_line: String,
    pub refusal: Option<String>,
    pub warning: Option<String>,
}

/// Trims ASCII whitespace (matching POSIX `[[:space:]]` in the C locale: space, `\t`, `\n`, `\r`,
/// `\x0b`, `\x0c`). Exotic Unicode spaces are intentionally left untrimmed so unparsed values fail
/// closed into [`CodeMode::Unknown`].
pub fn trim_ws(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'))
}

/// Mirrors `code_mode_detect()` in `build/web-supervisor.sh`.
pub fn code_mode_detect(env: &Env) -> (CodeMode, CodeModeSource) {
    let f = trim_ws(env.get("NOEVIA_FEATURE_CODE_HARNESS")).to_ascii_lowercase();
    let e = trim_ws(env.get("CODE_HARNESS_ENDPOINT"));
    let u = trim_ws(env.get("CODE_HARNESS_USER"));
    match f.as_str() {
        "true" | "1" | "yes" | "on" => return (CodeMode::On, CodeModeSource::Flag),
        "false" | "0" | "no" | "off" => return (CodeMode::Off, CodeModeSource::Flag),
        _ => {}
    }
    if !e.is_empty() {
        return (CodeMode::On, CodeModeSource::Endpoint);
    }
    if !u.is_empty() {
        return (CodeMode::On, CodeModeSource::User);
    }
    if !f.is_empty() {
        (CodeMode::Unknown, CodeModeSource::FlagUnparsed)
    } else {
        (CodeMode::Unknown, CodeModeSource::Unset)
    }
}

/// True when both `NOEVIA_CODE_WORKTREE_HELPER_SOCKET` and `NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE`
/// are set (after ASCII whitespace trimming) to absolute paths that contain no `..` substring and
/// no NUL byte. Matches `worktree_helper_configured()` in `build/web-supervisor.sh` and fails
/// closed on unset, partial, or invalid values.
pub fn worktree_helper_configured(env: &Env) -> bool {
    let sock = trim_ws(env.get(WORKTREE_HELPER_SOCKET_ENV));
    let tok = trim_ws(env.get(WORKTREE_HELPER_TOKEN_FILE_ENV));
    is_valid_helper_path(sock) && is_valid_helper_path(tok)
}

fn is_valid_helper_path(path: &str) -> bool {
    !path.is_empty() && path.starts_with('/') && !path.contains("..") && !path.contains('\0')
}

/// Mirrors `profile_gate()` in `build/web-supervisor.sh`.
///
/// When `reduced_root` is `false` (unprivileged profile):
/// - `code_mode = on` is allowed only if [`worktree_helper_configured`] is `true`; otherwise refused.
/// - `code_mode = unknown` is always refused (even if the worktree helper is configured), because
///   the saved admin setting is not visible from the supervisor environment.
/// - `code_mode = off` is allowed.
///
/// When `reduced_root` is `true`, startup is allowed; if `code_mode != on`, a warning is recorded.
pub fn profile_gate(env: &Env, reduced_root: bool) -> ProfileOutcome {
    let (code_mode, code_mode_source) = code_mode_detect(env);
    let helper = worktree_helper_configured(env);
    let run_as = if reduced_root {
        "reduced-root"
    } else {
        "unprivileged"
    };
    let helper_label = if helper { "configured" } else { "off" };
    let profile_line = format!(
        "web-supervisor: profile: run_as={run_as} code_mode={} code_mode_source={} worktree_helper={helper_label}",
        code_mode.as_str(),
        code_mode_source.as_str()
    );

    if !reduced_root && code_mode == CodeMode::On && !helper {
        let refusal = match code_mode_source {
            CodeModeSource::Endpoint => "web-supervisor: refusing: Code mode looks on: CODE_HARNESS_ENDPOINT is set and NOEVIA_FEATURE_CODE_HARNESS is not. An unprivileged web cannot hand worktrees to the sandbox user or take them back. Use deploy/examples/web-code-root.override.yml (reduced root) or configure code-worktree-helper (NOEVIA_CODE_WORKTREE_HELPER_SOCKET + NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE); if Code really is off, set NOEVIA_FEATURE_CODE_HARNESS=false",
            CodeModeSource::User => "web-supervisor: refusing: Code mode looks on: CODE_HARNESS_USER is set and NOEVIA_FEATURE_CODE_HARNESS is not (detected from CODE_HARNESS_USER alone). An unprivileged web cannot hand worktrees to the sandbox user or take them back. Use deploy/examples/web-code-root.override.yml (reduced root) or configure code-worktree-helper (NOEVIA_CODE_WORKTREE_HELPER_SOCKET + NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE); if Code really is off, set NOEVIA_FEATURE_CODE_HARNESS=false",
            _ => "web-supervisor: refusing: Code mode is on (NOEVIA_FEATURE_CODE_HARNESS), and an unprivileged web cannot hand worktrees to the sandbox user or take them back. Use deploy/examples/web-code-root.override.yml (reduced root) or configure code-worktree-helper (NOEVIA_CODE_WORKTREE_HELPER_SOCKET + NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE), or set NOEVIA_FEATURE_CODE_HARNESS=false",
        }
        .to_owned();
        return ProfileOutcome {
            allowed: false,
            code_mode,
            code_mode_source,
            worktree_helper_configured: helper,
            profile_line,
            refusal: Some(refusal),
            warning: None,
        };
    }

    if !reduced_root && code_mode == CodeMode::Unknown {
        let reason = if code_mode_source == CodeModeSource::FlagUnparsed {
            "its value is not true/false"
        } else {
            "it is not set"
        };
        let refusal = format!(
            "web-supervisor: refusing: the unprivileged profile needs NOEVIA_FEATURE_CODE_HARNESS=false set explicitly ({reason}). The saved admin setting can also turn Code on and is not visible from here; an explicit false locks it out. If Code is on, use deploy/examples/web-code-root.override.yml"
        );
        return ProfileOutcome {
            allowed: false,
            code_mode,
            code_mode_source,
            worktree_helper_configured: helper,
            profile_line,
            refusal: Some(refusal),
            warning: None,
        };
    }

    let warning = (reduced_root && code_mode != CodeMode::On).then(|| {
        format!(
            "web-supervisor: WARNING: the reduced-root profile (uid 0 with CHOWN, DAC_OVERRIDE, FOWNER) is in use but Code mode is not on in the environment (code_mode={}); if Code is off, switch to the unprivileged profile (remove web-code-root.override.yml). The saved admin setting is not visible from here",
            code_mode.as_str()
        )
    });

    ProfileOutcome {
        allowed: true,
        code_mode,
        code_mode_source,
        worktree_helper_configured: helper,
        profile_line,
        refusal: None,
        warning,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOCK: &str = "/run/noevia-worktree-helper/helper.sock";
    const TOK: &str = "/run/noevia-worktree-helper/helper.token";

    #[test]
    fn worktree_helper_unset_and_empty_fail_closed() {
        assert!(!worktree_helper_configured(&Env::default()));
        assert!(!worktree_helper_configured(&Env::from_pairs([
            (WORKTREE_HELPER_SOCKET_ENV, ""),
            (WORKTREE_HELPER_TOKEN_FILE_ENV, ""),
        ])));
        assert!(!worktree_helper_configured(&Env::from_pairs([
            (WORKTREE_HELPER_SOCKET_ENV, "  \t\n "),
            (WORKTREE_HELPER_TOKEN_FILE_ENV, "\r\x0b\x0c "),
        ])));
    }

    #[test]
    fn worktree_helper_partially_set_fails_closed() {
        assert!(!worktree_helper_configured(&Env::from_pairs([(
            WORKTREE_HELPER_SOCKET_ENV,
            SOCK
        )])));
        assert!(!worktree_helper_configured(&Env::from_pairs([(
            WORKTREE_HELPER_TOKEN_FILE_ENV,
            TOK
        )])));
        assert!(!worktree_helper_configured(&Env::from_pairs([
            (WORKTREE_HELPER_SOCKET_ENV, SOCK),
            (WORKTREE_HELPER_TOKEN_FILE_ENV, "   "),
        ])));
        assert!(!worktree_helper_configured(&Env::from_pairs([
            (WORKTREE_HELPER_SOCKET_ENV, ""),
            (WORKTREE_HELPER_TOKEN_FILE_ENV, TOK),
        ])));
    }

    #[test]
    fn worktree_helper_fully_set_valid_and_trimmed() {
        assert!(worktree_helper_configured(&Env::from_pairs([
            (WORKTREE_HELPER_SOCKET_ENV, SOCK),
            (WORKTREE_HELPER_TOKEN_FILE_ENV, TOK),
        ])));
        assert!(worktree_helper_configured(&Env::from_pairs([
            (WORKTREE_HELPER_SOCKET_ENV, " \t/run/h/sock\r\n "),
            (WORKTREE_HELPER_TOKEN_FILE_ENV, "\x0b\x0c/run/h/tok "),
        ])));
    }

    #[test]
    fn worktree_helper_invalid_values_fail_closed() {
        for (sock, tok) in [
            ("run/helper.sock", TOK),
            ("./helper.sock", TOK),
            (SOCK, "run/helper.token"),
            (SOCK, "./helper.token"),
            ("/run/../etc/helper.sock", TOK),
            (SOCK, "/run/../etc/helper.token"),
            ("/run/foo..bar/helper.sock", TOK),
            (SOCK, "/run/foo..bar/helper.token"),
            ("..", ".."),
            ("/run/h/sock\0bad", TOK),
            (SOCK, "/run/h/tok\0bad"),
            ("\u{00a0}/run/h/sock", TOK),
        ] {
            let env = Env::from_pairs([
                (WORKTREE_HELPER_SOCKET_ENV, sock),
                (WORKTREE_HELPER_TOKEN_FILE_ENV, tok),
            ]);
            assert!(
                !worktree_helper_configured(&env),
                "expected invalid helper config to fail closed: sock={sock:?} tok={tok:?}"
            );
        }
    }

    #[test]
    fn code_mode_detect_covers_all_sources() {
        assert_eq!(
            code_mode_detect(&Env::default()),
            (CodeMode::Unknown, CodeModeSource::Unset)
        );
        for v in ["true", "TRUE", " 1 ", "\tYes\n", "ON"] {
            let env = Env::from_pairs([("NOEVIA_FEATURE_CODE_HARNESS", v)]);
            assert_eq!(
                code_mode_detect(&env),
                (CodeMode::On, CodeModeSource::Flag),
                "value={v:?}"
            );
        }
        for v in ["false", "FALSE", " 0 ", "\tNo\n", "OFF"] {
            let env = Env::from_pairs([
                ("NOEVIA_FEATURE_CODE_HARNESS", v),
                ("CODE_HARNESS_ENDPOINT", "http://sandbox:8030"),
                ("CODE_HARNESS_USER", "sandbox"),
            ]);
            assert_eq!(
                code_mode_detect(&env),
                (CodeMode::Off, CodeModeSource::Flag),
                "value={v:?}"
            );
        }
        assert_eq!(
            code_mode_detect(&Env::from_pairs([(
                "CODE_HARNESS_ENDPOINT",
                "http://sandbox:8030"
            )])),
            (CodeMode::On, CodeModeSource::Endpoint)
        );
        assert_eq!(
            code_mode_detect(&Env::from_pairs([("CODE_HARNESS_USER", "sandbox")])),
            (CodeMode::On, CodeModeSource::User)
        );
        assert_eq!(
            code_mode_detect(&Env::from_pairs([
                ("CODE_HARNESS_ENDPOINT", "http://sandbox:8030"),
                ("CODE_HARNESS_USER", "sandbox"),
            ])),
            (CodeMode::On, CodeModeSource::Endpoint)
        );
        assert_eq!(
            code_mode_detect(&Env::from_pairs([("NOEVIA_FEATURE_CODE_HARNESS", "maybe")])),
            (CodeMode::Unknown, CodeModeSource::FlagUnparsed)
        );
        // Non-ASCII space leaves the value unparsed -> stricter unknown.
        assert_eq!(
            code_mode_detect(&Env::from_pairs([(
                "NOEVIA_FEATURE_CODE_HARNESS",
                "\u{00a0}false"
            )])),
            (CodeMode::Unknown, CodeModeSource::FlagUnparsed)
        );
    }

    #[test]
    fn profile_gate_enforces_helper_and_code_mode_matrix() {
        // Unprivileged + code on (flag/endpoint/user) without helper -> refused.
        for (env, expected_needle) in [
            (
                Env::from_pairs([("NOEVIA_FEATURE_CODE_HARNESS", "true")]),
                "Code mode is on (NOEVIA_FEATURE_CODE_HARNESS)",
            ),
            (
                Env::from_pairs([("CODE_HARNESS_ENDPOINT", "http://sandbox:8030")]),
                "CODE_HARNESS_ENDPOINT is set",
            ),
            (
                Env::from_pairs([("CODE_HARNESS_USER", "sandbox")]),
                "CODE_HARNESS_USER is set",
            ),
        ] {
            let out = profile_gate(&env, false);
            assert!(!out.allowed);
            assert!(!out.worktree_helper_configured);
            assert!(out.profile_line.contains("worktree_helper=off"));
            let refusal = out.refusal.as_deref().unwrap_or("");
            assert!(refusal.contains(expected_needle), "{refusal}");
            assert!(refusal.contains("code-worktree-helper"), "{refusal}");
            assert!(out.warning.is_none());
        }

        // Unprivileged + code on + partial/invalid helper -> refused.
        for (sock, tok) in [
            (SOCK, ""),
            ("", TOK),
            ("relative/sock", TOK),
            (SOCK, "/run/../bad"),
        ] {
            let env = Env::from_pairs([
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                (WORKTREE_HELPER_SOCKET_ENV, sock),
                (WORKTREE_HELPER_TOKEN_FILE_ENV, tok),
            ]);
            let out = profile_gate(&env, false);
            assert!(!out.allowed);
            assert!(!out.worktree_helper_configured);
            assert!(out.profile_line.contains("worktree_helper=off"));
        }

        // Unprivileged + code on (flag/endpoint/user) + valid helper -> allowed.
        for env in [
            Env::from_pairs([
                ("NOEVIA_FEATURE_CODE_HARNESS", "true"),
                (WORKTREE_HELPER_SOCKET_ENV, SOCK),
                (WORKTREE_HELPER_TOKEN_FILE_ENV, TOK),
            ]),
            Env::from_pairs([
                ("CODE_HARNESS_ENDPOINT", "http://sandbox:8030"),
                (WORKTREE_HELPER_SOCKET_ENV, SOCK),
                (WORKTREE_HELPER_TOKEN_FILE_ENV, TOK),
            ]),
            Env::from_pairs([
                ("CODE_HARNESS_USER", "sandbox"),
                (WORKTREE_HELPER_SOCKET_ENV, SOCK),
                (WORKTREE_HELPER_TOKEN_FILE_ENV, TOK),
            ]),
        ] {
            let out = profile_gate(&env, false);
            assert!(out.allowed);
            assert!(out.worktree_helper_configured);
            assert!(out.profile_line.contains("run_as=unprivileged"));
            assert!(out.profile_line.contains("worktree_helper=configured"));
            assert!(out.refusal.is_none());
            assert!(out.warning.is_none());
        }

        // Unprivileged + unknown code mode -> still refused even when helper is configured.
        for (env, expected_reason) in [
            (
                Env::from_pairs([
                    (WORKTREE_HELPER_SOCKET_ENV, SOCK),
                    (WORKTREE_HELPER_TOKEN_FILE_ENV, TOK),
                ]),
                "it is not set",
            ),
            (
                Env::from_pairs([
                    ("NOEVIA_FEATURE_CODE_HARNESS", "maybe"),
                    (WORKTREE_HELPER_SOCKET_ENV, SOCK),
                    (WORKTREE_HELPER_TOKEN_FILE_ENV, TOK),
                ]),
                "its value is not true/false",
            ),
        ] {
            let out = profile_gate(&env, false);
            assert!(!out.allowed);
            assert!(out.worktree_helper_configured);
            assert!(out.profile_line.contains("worktree_helper=configured"));
            assert!(out
                .refusal
                .as_deref()
                .unwrap_or("")
                .contains(expected_reason));
        }

        // Unprivileged + code off -> allowed with or without helper.
        let off_plain = profile_gate(
            &Env::from_pairs([("NOEVIA_FEATURE_CODE_HARNESS", "false")]),
            false,
        );
        assert!(off_plain.allowed);
        assert!(!off_plain.worktree_helper_configured);
        assert!(off_plain.warning.is_none());

        let off_helper = profile_gate(
            &Env::from_pairs([
                ("NOEVIA_FEATURE_CODE_HARNESS", "false"),
                (WORKTREE_HELPER_SOCKET_ENV, SOCK),
                (WORKTREE_HELPER_TOKEN_FILE_ENV, TOK),
            ]),
            false,
        );
        assert!(off_helper.allowed);
        assert!(off_helper.worktree_helper_configured);
        assert!(off_helper.warning.is_none());

        // Reduced root + code on -> allowed, no warning.
        let root_on = profile_gate(
            &Env::from_pairs([("NOEVIA_FEATURE_CODE_HARNESS", "true")]),
            true,
        );
        assert!(root_on.allowed);
        assert!(root_on.profile_line.contains("run_as=reduced-root"));
        assert!(root_on.warning.is_none());

        // Reduced root + code off/unknown -> allowed with warning.
        let root_off = profile_gate(
            &Env::from_pairs([("NOEVIA_FEATURE_CODE_HARNESS", "false")]),
            true,
        );
        assert!(root_off.allowed);
        assert!(root_off
            .warning
            .as_deref()
            .unwrap_or("")
            .contains("code_mode=off"));

        let root_unk = profile_gate(&Env::default(), true);
        assert!(root_unk.allowed);
        assert!(root_unk
            .warning
            .as_deref()
            .unwrap_or("")
            .contains("code_mode=unknown"));
    }
}
