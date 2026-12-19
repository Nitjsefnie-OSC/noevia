//! Calibrated NPU web/tool gating policy (`#4308`) wired behind `NOEVIA_NPU_TOOL_GATE_V1`
//! (default **OFF**).
//!
//! Hard invariants (`docs/spec-npu-decision-brain.md`):
//! 1. Default OFF (`enabled == false`) -> returns `None` / `FlagOff` without mutating a single
//!    byte of `TurnPlan` (byte-identical legacy path).
//! 2. Permanently resident NPU router (`resident == true`, `autoload == false`,
//!    `latency_ms <= 150`) — background/gating calls NEVER load or evict a GPU model.
//! 3. Rung-0 Diary / local-only privacy seal is evaluated **first** and fails closed:
//!    URL, recency, price, news, or tool cues can NEVER override Diary/local isolation.
//! 4. Zero-cost deterministic linear-scan cues (no regex backtracking, zero extra deps)
//!    combined with `#4308` calibrated NPU thresholds (`0.60` tools, `0.50` vision).
//! 5. Never mutates thinking depth, role, category, or `local_only`.

use serde::{Deserialize, Serialize};

use crate::types::{Category, ToolGroup, ToolsPlan, TurnPlan};

/// Strict environment variable enabling the calibrated NPU web/tool gate (default OFF).
pub const NPU_TOOL_GATE_V1_ENV: &str = "NOEVIA_NPU_TOOL_GATE_V1";

/// Hardcoded residency invariant: `noevia-s1-router` is permanently resident on the NPU.
pub const S1_HARDCODED_RESIDENT: bool = true;

/// Maximum acceptable wall-clock latency for resident NPU signals (ms).
pub const NPU_S1_DEADLINE_MS: u64 = 150;

/// Calibrated `#4308` NPU `flags.needs_tools` threshold in milli-units (`0.60`, tuned from `0.45`).
pub const TOOL_GATE_THRESHOLD_MILLI: u16 = 600;

/// Calibrated `#4308` NPU `flags.needs_vision` threshold in milli-units (`0.50`, tuned from `0.55`).
pub const VISION_TOOL_THRESHOLD_MILLI: u16 = 500;

/// Signals returned by the permanently resident NPU `s1-llm-auto-router` (`/classify`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NpuToolGateSignals {
    /// Must be `true` (`S1_HARDCODED_RESIDENT = true`).
    pub resident: bool,
    /// Must be `false` (gating calls must never trigger a GPU model load/eviction).
    pub autoload: bool,
    /// Measured wall-clock latency in milliseconds; must be `<= NPU_S1_DEADLINE_MS`.
    pub latency_ms: u64,
    /// Predicted S1 category string (e.g. `"tool_use"`, `"coding"`, `"general"`).
    pub category: String,
    /// Sigmoid probability for `flags.needs_tools` (`0.0..=1.0`).
    pub needs_tools: f32,
    /// Sigmoid probability for `flags.needs_vision` (`0.0..=1.0`).
    pub needs_vision: f32,
}

/// Counts-only reason code explaining a web/tool gate decision (never stores raw prompt text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NpuToolGateReason {
    FlagOff,
    Rung0PrivacyLocalLock,
    NoSelectedToolboxes,
    GuardNonResidentOrAutoload,
    GuardDeadlineExceeded,
    GuardInvalidSignal,
    DeterministicUrlCue,
    DeterministicRecencyCue,
    DeterministicToolCue,
    DeterministicBgWorkerCue,
    NpuVisionGate,
    NpuToolGate,
    NpuNoTools,
}

/// Outcome of the calibrated NPU web/tool gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpuToolGateDecision {
    /// `true` when the calibrated policy actually ran (`enabled == true` and guards passed).
    pub applied: bool,
    pub enable_tools: bool,
    pub enable_web: bool,
    pub reason: NpuToolGateReason,
    /// Rounded `needs_tools` in milli-units (`0..=1000`), for counts-only telemetry.
    pub p_tools_milli: u16,
}

/// Evaluate the `#4308` calibrated NPU web/tool gate policy.
///
/// Enforces all binding invariants before inspecting any deterministic cues or NPU scores.
#[must_use]
pub fn decide_npu_web_tool_gate(
    enabled: bool,
    signals: Option<&NpuToolGateSignals>,
    message: &str,
    is_diary_or_local_only: bool,
    web_toolbox_selected: bool,
    any_toolbox_selected: bool,
) -> NpuToolGateDecision {
    if !enabled {
        return NpuToolGateDecision {
            applied: false,
            enable_tools: false,
            enable_web: false,
            reason: NpuToolGateReason::FlagOff,
            p_tools_milli: 0,
        };
    }

    // Rung 0: fail-closed Diary / local-only privacy lock — NEVER bypassed by URL/recency cues.
    let lower = message.to_ascii_lowercase();
    if is_diary_or_local_only || matches_diary_local_lock(&lower) {
        return NpuToolGateDecision {
            applied: true,
            enable_tools: false,
            enable_web: false,
            reason: NpuToolGateReason::Rung0PrivacyLocalLock,
            p_tools_milli: 0,
        };
    }

    if !any_toolbox_selected {
        return NpuToolGateDecision {
            applied: true,
            enable_tools: false,
            enable_web: false,
            reason: NpuToolGateReason::NoSelectedToolboxes,
            p_tools_milli: 0,
        };
    }

    // Hard residency / never-evict / deadline guards.
    let Some(sig) = signals else {
        return NpuToolGateDecision {
            applied: false,
            enable_tools: false,
            enable_web: false,
            reason: NpuToolGateReason::GuardInvalidSignal,
            p_tools_milli: 0,
        };
    };
    if !S1_HARDCODED_RESIDENT || !sig.resident || sig.autoload {
        return NpuToolGateDecision {
            applied: false,
            enable_tools: false,
            enable_web: false,
            reason: NpuToolGateReason::GuardNonResidentOrAutoload,
            p_tools_milli: 0,
        };
    }
    if sig.latency_ms > NPU_S1_DEADLINE_MS {
        return NpuToolGateDecision {
            applied: false,
            enable_tools: false,
            enable_web: false,
            reason: NpuToolGateReason::GuardDeadlineExceeded,
            p_tools_milli: 0,
        };
    }
    if !sig.needs_tools.is_finite() || !sig.needs_vision.is_finite() {
        return NpuToolGateDecision {
            applied: false,
            enable_tools: false,
            enable_web: false,
            reason: NpuToolGateReason::GuardInvalidSignal,
            p_tools_milli: 0,
        };
    }

    let p_tools = sig.needs_tools.clamp(0.0, 1.0);
    let p_vision = sig.needs_vision.clamp(0.0, 1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let p_tools_milli = (p_tools * 1000.0).round() as u16;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let p_vision_milli = (p_vision * 1000.0).round() as u16;

    let (enable_tools, reason) = if matches_url_cue(&lower) {
        (true, NpuToolGateReason::DeterministicUrlCue)
    } else if matches_recency_cue(&lower) {
        (true, NpuToolGateReason::DeterministicRecencyCue)
    } else if matches_tool_cue(&lower) {
        (true, NpuToolGateReason::DeterministicToolCue)
    } else if matches_bg_worker_cue(&lower) {
        (true, NpuToolGateReason::DeterministicBgWorkerCue)
    } else if p_vision_milli >= VISION_TOOL_THRESHOLD_MILLI {
        (true, NpuToolGateReason::NpuVisionGate)
    } else if p_tools_milli >= TOOL_GATE_THRESHOLD_MILLI || sig.category == "tool_use" {
        (true, NpuToolGateReason::NpuToolGate)
    } else {
        (false, NpuToolGateReason::NpuNoTools)
    };

    let enable_web = enable_tools && web_toolbox_selected;
    NpuToolGateDecision {
        applied: true,
        enable_tools,
        enable_web,
        reason,
        p_tools_milli,
    }
}

/// Apply the calibrated NPU web/tool gate to a routed `TurnPlan`.
///
/// - When `enabled == false`, returns `None` immediately without touching `plan`
///   (byte-identical OFF path).
/// - When `enabled == true` and the decision applies, updates `plan.tools` only,
///   preserving `category`, `role`, `thinking`, `local_only`, and `DiaryOnly` isolation.
pub fn apply_npu_tool_gate_to_plan(
    plan: &mut TurnPlan,
    enabled: bool,
    signals: Option<&NpuToolGateSignals>,
    message: &str,
    is_diary_or_local_only: bool,
) -> Option<NpuToolGateDecision> {
    if !enabled {
        return None;
    }

    let privacy_locked = is_diary_or_local_only || plan.category == Category::DiaryPrivate;
    let decision = decide_npu_web_tool_gate(
        true,
        signals,
        message,
        privacy_locked,
        !privacy_locked,
        true,
    );

    if !decision.applied {
        return Some(decision);
    }

    // Preserve DiaryOnly fence on DiaryPrivate turns unconditionally.
    if plan.category == Category::DiaryPrivate {
        plan.tools = ToolsPlan::scoped(vec![ToolGroup::DiaryOnly]);
        return Some(decision);
    }

    if !decision.enable_tools {
        plan.tools = ToolsPlan::off();
    } else {
        plan.tools.enabled = true;
        if decision.enable_web && !plan.tools.allowed_groups.contains(&ToolGroup::Web) {
            plan.tools.allowed_groups.push(ToolGroup::Web);
        }
        if plan.tools.allowed_groups.is_empty() {
            plan.tools.allowed_groups.push(ToolGroup::Code);
        }
    }

    Some(decision)
}

// ---------------------------------------------------------------------------
// Zero-cost, linear-scan deterministic cue matchers (ASCII word-boundary safe)
// ---------------------------------------------------------------------------

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn left_boundary(bytes: &[u8], pos: usize) -> bool {
    pos == 0 || bytes.get(pos - 1).is_none_or(|b| !is_word_byte(*b))
}

fn right_boundary(bytes: &[u8], end: usize) -> bool {
    bytes.get(end).is_none_or(|b| !is_word_byte(*b))
}

/// Returns `true` if `needle` appears in `haystack` at ASCII word boundaries.
fn contains_phrase(haystack: &str, needle: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    let (Some(&first_n), Some(&last_n)) = (nb.first(), nb.last()) else {
        return false;
    };
    if nb.len() > hb.len() {
        return false;
    }
    let mut start = 0;
    while let Some(slice) = haystack.get(start..) {
        let Some(pos) = slice.find(needle) else {
            break;
        };
        let abs = start + pos;
        let end = abs + nb.len();
        let left_ok = left_boundary(hb, abs) || !is_word_byte(first_n);
        let right_ok = right_boundary(hb, end) || !is_word_byte(last_n);
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Collapse ASCII whitespace runs to single spaces for simple phrase matching.
fn normalize_ws(lower: &str) -> String {
    let mut out = String::with_capacity(lower.len());
    let mut prev_ws = true;
    for ch in lower.chars() {
        if ch.is_ascii_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn matches_diary_local_lock(lower: &str) -> bool {
    let norm = normalize_ws(lower);
    const PHRASES: &[&str] = &[
        "my diary",
        "my private diary",
        "my personal diary",
        "my journal",
        "my private journal",
        "my personal journal",
        "sealed diary",
        "in my journal",
        "diary entry",
        "local only",
        "stay local",
        "no cloud",
        "offline only",
        "without using the internet",
    ];
    PHRASES.iter().any(|p| contains_phrase(&norm, p))
}

fn matches_url_cue(lower: &str) -> bool {
    for scheme in ["https://", "http://"] {
        let mut start = 0;
        while let Some(pos) = lower.get(start..).and_then(|sl| sl.find(scheme)) {
            let after = start + pos + scheme.len();
            if let Some(next) = lower.as_bytes().get(after) {
                if !next.is_ascii_whitespace() {
                    return true;
                }
            }
            start = after;
        }
    }
    false
}

fn matches_recency_cue(lower: &str) -> bool {
    let norm = normalize_ws(lower);

    // "today's <live noun>" / "todays <live noun>"
    const TODAY_NOUNS: &[&str] = &[
        "weather",
        "news",
        "price",
        "prices",
        "score",
        "scores",
        "headlines",
        "forecast",
        "rate",
        "rates",
    ];
    for prefix in ["today's ", "todays "] {
        for noun in TODAY_NOUNS {
            let pat = format!("{prefix}{noun}");
            if contains_phrase(&norm, &pat) {
                return true;
            }
        }
    }

    // "(current|live) <live noun>"
    const CURRENT_LIVE_NOUNS: &[&str] = &[
        "stock price",
        "price",
        "exchange rate",
        "weather",
        "forecast",
        "status",
        "score",
        "scores",
        "news",
        "version",
        "release",
        "ceo",
    ];
    for prefix in ["current ", "live "] {
        for noun in CURRENT_LIVE_NOUNS {
            let pat = format!("{prefix}{noun}");
            if contains_phrase(&norm, &pat) {
                return true;
            }
        }
    }

    // "latest <live noun>"
    const LATEST_NOUNS: &[&str] = &[
        "news",
        "breaking news",
        "release",
        "version",
        "update",
        "cve",
        "cves",
        "advisory",
        "advisories",
        "price",
        "score",
        "benchmark",
        "headlines",
    ];
    for noun in LATEST_NOUNS {
        let pat = format!("latest {noun}");
        if contains_phrase(&norm, &pat) {
            return true;
        }
    }

    // Direct live-data phrases
    const DIRECT: &[&str] = &[
        "breaking news",
        "stock price of",
        "exchange rate between",
        "exchange rate from",
        "exchange rate for",
    ];
    if DIRECT.iter().any(|p| contains_phrase(&norm, p)) {
        return true;
    }

    // "weather [forecast] (in|for) <letter>"
    for pat in [
        "weather in ",
        "weather for ",
        "weather forecast in ",
        "weather forecast for ",
    ] {
        let mut start = 0;
        while let Some(pos) = norm.get(start..).and_then(|sl| sl.find(pat)) {
            let abs = start + pos;
            let left_ok = left_boundary(norm.as_bytes(), abs);
            let after = abs + pat.len();
            if left_ok
                && norm
                    .as_bytes()
                    .get(after)
                    .is_some_and(u8::is_ascii_alphabetic)
            {
                return true;
            }
            start = abs + 1;
        }
    }

    // "(price|weather|score|status) ... right now" within 24 chars
    if let Some(rn_pos) = norm.find("right now") {
        let rn_ok =
            left_boundary(norm.as_bytes(), rn_pos) && right_boundary(norm.as_bytes(), rn_pos + 9);
        if rn_ok {
            for kw in ["price", "weather", "score", "status"] {
                let mut start = 0;
                while let Some(pos) = norm.get(start..rn_pos).and_then(|sl| sl.find(kw)) {
                    let abs = start + pos;
                    let end = abs + kw.len();
                    let kw_ok =
                        left_boundary(norm.as_bytes(), abs) && right_boundary(norm.as_bytes(), end);
                    if kw_ok && rn_pos.saturating_sub(end) <= 25 {
                        return true;
                    }
                    start = abs + 1;
                }
            }
        }
    }

    false
}

fn matches_tool_cue(lower: &str) -> bool {
    let norm = normalize_ws(lower);

    const DIRECT: &[&str] = &[
        "search the web",
        "search online",
        "search github",
        "search the internet",
        "run pytest",
        "run cargo test",
        "run npm test",
        "run the unit test",
        "run the unit tests",
        "run the test",
        "run the tests",
        "run the test suite",
        "run the unit test suite",
    ];
    if DIRECT.iter().any(|p| contains_phrase(&norm, p)) {
        return true;
    }

    // "look up [the] (current|latest|today's|live|price|weather|exchange|status)"
    const LOOKUP_NOUNS: &[&str] = &[
        "current", "latest", "today's", "todays", "live", "price", "weather", "exchange", "status",
    ];
    for prefix in ["look up ", "look up the "] {
        for noun in LOOKUP_NOUNS {
            let pat = format!("{prefix}{noun}");
            if contains_phrase(&norm, &pat) {
                return true;
            }
        }
    }

    // "use [the] <word> tool"
    for prefix in ["use the ", "use "] {
        let mut start = 0;
        while let Some(pos) = norm.get(start..).and_then(|sl| sl.find(prefix)) {
            let abs = start + pos;
            let left_ok = left_boundary(norm.as_bytes(), abs);
            let Some(rest) = norm.get(abs + prefix.len()..) else {
                break;
            };
            if left_ok {
                if let Some(sp) = rest.find(' ') {
                    let (Some(word), Some(after)) = (rest.get(..sp), rest.get(sp + 1..)) else {
                        start = abs + 1;
                        continue;
                    };
                    let word_ok = !word.is_empty()
                        && word
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
                    let tool_ok = after == "tool"
                        || (after.starts_with("tool")
                            && after.as_bytes().get(4).is_some_and(|b| !is_word_byte(*b)));
                    if word_ok && tool_ok {
                        return true;
                    }
                }
            }
            start = abs + 1;
        }
    }

    // "check if port <digits>"
    let pat = "check if port ";
    let mut start = 0;
    while let Some(pos) = norm.get(start..).and_then(|sl| sl.find(pat)) {
        let abs = start + pos;
        let left_ok = left_boundary(norm.as_bytes(), abs);
        let after = abs + pat.len();
        if left_ok && norm.as_bytes().get(after).is_some_and(u8::is_ascii_digit) {
            return true;
        }
        start = abs + 1;
    }

    // "query [the] [local] (sqlite|postgres|database|db)"
    const DB_NOUNS: &[&str] = &["sqlite", "postgres", "database", "db"];
    for prefix in ["query ", "query the ", "query local ", "query the local "] {
        for noun in DB_NOUNS {
            let pat = format!("{prefix}{noun}");
            if contains_phrase(&norm, &pat) {
                return true;
            }
        }
    }

    false
}

fn matches_bg_worker_cue(lower: &str) -> bool {
    let norm = normalize_ws(lower);
    const PHRASES: &[&str] = &[
        "in the background",
        "background agent",
        "background audit",
        "background migration",
        "background code-review",
        "background security",
        "background verification",
        "background dependency",
        "while we keep chatting",
        "while we keep working",
        "while we keep designing",
        "while i keep chatting",
        "while i keep working",
        "while i keep designing",
        "specialist worker",
        "parallel background",
        "overnight background",
        "keep this chat responsive",
        "keep this chat free",
        "keep this chat idle",
        "keep this main chat responsive",
        "keep this main chat free",
        "keep this main chat idle",
        "keeping this chat responsive",
        "keeping this chat free",
        "keeping this chat idle",
        "keeping this main chat responsive",
        "keeping this main chat free",
        "keeping this main chat idle",
    ];
    PHRASES.iter().any(|p| contains_phrase(&norm, p))
}
