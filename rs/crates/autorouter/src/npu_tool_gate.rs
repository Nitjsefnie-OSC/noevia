//! Calibrated NPU web/tool gating policy (`#4308`) wired behind `NOEVIA_NPU_TOOL_GATE_V1`
//! (default **OFF**).
//!
//! Hard invariants (`docs/spec-npu-decision-brain.md`):
//! 1. Default OFF (`enabled == false`) -> returns `None` / `FlagOff` without mutating a single
//!    byte of `TurnPlan` (byte-identical legacy path).
//! 2. Narrow-only ceiling: `apply_npu_tool_gate_to_plan` may ONLY narrow `plan.tools.allowed_groups`,
//!    never widen it, and never add `ToolGroup::Web` when `plan.local_only`,
//!    `plan.audit.privacy_locked_local`, `CallerClass::BackgroundJob`, or local-only cues apply.
//! 3. Permanently resident NPU router (`resident == true`, `autoload == false`,
//!    `latency_ms <= 150`, probabilities strictly in `0.0..=1.0`) — background/gating calls NEVER
//!    load or evict a GPU model.
//! 4. Rung-0 Diary / local-only privacy seal reuses `crate::decider::extract_features` and is
//!    evaluated **first** (fail-closed): URL, recency, price, news, or tool cues can NEVER
//!    override Diary/local isolation.
//! 5. Never weakens `local_only`, thinking depth, role, or category.

use serde::{Deserialize, Serialize};

use crate::decider::extract_features;
use crate::types::{CallerClass, Capability, Category, ToolGroup, ToolsPlan, TurnPlan};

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
    /// Sigmoid probability for `flags.needs_tools` (strictly in `0.0..=1.0`).
    pub needs_tools: f32,
    /// Sigmoid probability for `flags.needs_vision` (strictly in `0.0..=1.0`).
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

/// Returns `true` if `message` triggers the canonical Rung-0 Diary/privacy detector
/// (`crate::decider::extract_features`) or an explicit local-only/offline instruction.
#[must_use]
pub fn is_privacy_locked_message(message: &str) -> bool {
    if extract_features(message).has_diary_mention {
        return true;
    }
    let norm = normalize_ws(&message.to_ascii_lowercase());
    const LOCAL_ONLY_PHRASES: &[&str] = &[
        "local only",
        "local-only",
        "stay local",
        "no cloud",
        "no-cloud",
        "offline only",
        "offline-only",
        "without using the internet",
    ];
    LOCAL_ONLY_PHRASES.iter().any(|p| contains_phrase(&norm, p))
}

/// Evaluate the `#4308` calibrated NPU web/tool gate policy.
///
/// Enforces all binding invariants before inspecting any deterministic cues or NPU scores.
/// Local-only tool cues (`run pytest`, `query local sqlite`, `use <x> tool`, `check if port`,
/// `DeterministicBgWorkerCue`, `NpuVisionGate`, and `coding` category) never enable web egress.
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

    // Rung 0: fail-closed Diary / local-only privacy lock — reuses canonical decider::extract_features.
    if is_diary_or_local_only || is_privacy_locked_message(message) {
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

    // Hard residency / never-evict / deadline / range guards (fail-closed).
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
    if !sig.needs_tools.is_finite()
        || !sig.needs_vision.is_finite()
        || !(0.0..=1.0).contains(&sig.needs_tools)
        || !(0.0..=1.0).contains(&sig.needs_vision)
    {
        return NpuToolGateDecision {
            applied: false,
            enable_tools: false,
            enable_web: false,
            reason: NpuToolGateReason::GuardInvalidSignal,
            p_tools_milli: 0,
        };
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let p_tools_milli = (sig.needs_tools * 1000.0).round() as u16;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let p_vision_milli = (sig.needs_vision * 1000.0).round() as u16;
    let lower = message.to_ascii_lowercase();

    // Tuple: (enable_tools, web_eligible, reason)
    // Purely local cues (local tests/db/port/tool, bg-worker, vision, coding) never enable web.
    let (enable_tools, web_eligible, reason) = if matches_url_cue(&lower) {
        (true, true, NpuToolGateReason::DeterministicUrlCue)
    } else if matches_recency_cue(&lower) {
        (true, true, NpuToolGateReason::DeterministicRecencyCue)
    } else if matches_web_search_cue(&lower) {
        (true, true, NpuToolGateReason::DeterministicToolCue)
    } else if matches_local_tool_cue(&lower) {
        (true, false, NpuToolGateReason::DeterministicToolCue)
    } else if matches_bg_worker_cue(&lower) {
        (true, false, NpuToolGateReason::DeterministicBgWorkerCue)
    } else if p_vision_milli >= VISION_TOOL_THRESHOLD_MILLI {
        (true, false, NpuToolGateReason::NpuVisionGate)
    } else if p_tools_milli >= TOOL_GATE_THRESHOLD_MILLI || sig.category == "tool_use" {
        let web_ok = sig.category != "coding";
        (true, web_ok, NpuToolGateReason::NpuToolGate)
    } else {
        (false, false, NpuToolGateReason::NpuNoTools)
    };

    let enable_web = enable_tools && web_eligible && web_toolbox_selected;
    NpuToolGateDecision {
        applied: true,
        enable_tools,
        enable_web,
        reason,
        p_tools_milli,
    }
}

/// Apply the calibrated NPU web/tool gate to a routed `TurnPlan` (narrow-only ceiling).
///
/// - When `enabled == false`, returns `None` immediately without touching `plan`
///   (byte-identical OFF path).
/// - Treats `plan.tools.allowed_groups` as a strict ceiling: NEVER adds any `ToolGroup` that
///   was not already granted by `RouteTable`, and NEVER adds `ToolGroup::Web` when
///   `plan.local_only`, `plan.audit.privacy_locked_local`, or `CallerClass::BackgroundJob` applies.
/// - On a Rung-0 privacy lock triggered by `message`, enforces fail-closed `plan.local_only = true`
///   and `plan.audit.privacy_locked_local = true`.
/// - On non-Diary `local_only_policy` / privacy-locked turns, strips only `Web` and `Full`
///   (preserving local `Code`/`Rag`/`DiaryOnly`/`FileShell` groups, matching legacy `route()`).
pub fn apply_npu_tool_gate_to_plan(
    plan: &mut TurnPlan,
    enabled: bool,
    signals: Option<&NpuToolGateSignals>,
    message: &str,
    is_diary_or_local_only: bool,
    caller_class: CallerClass,
) -> Option<NpuToolGateDecision> {
    if !enabled {
        return None;
    }

    let msg_privacy_locked = is_privacy_locked_message(message);
    let privacy_locked = is_diary_or_local_only
        || plan.category == Category::DiaryPrivate
        || plan.audit.privacy_locked_local
        || msg_privacy_locked;

    // Fail-closed: if message triggered Rung-0 privacy lock, enforce local_only on the plan.
    if privacy_locked {
        plan.local_only = true;
        plan.audit.privacy_locked_local = true;
        if !plan.capability_req.contains(&Capability::LocalOnly) {
            plan.capability_req.push(Capability::LocalOnly);
        }
    }

    // Strict ceiling derived from plan.tools.allowed_groups & caller/privacy context.
    let any_toolbox_selected = plan.tools.enabled && !plan.tools.allowed_groups.is_empty();
    let plan_allows_web = plan
        .tools
        .allowed_groups
        .iter()
        .any(|g| matches!(g, ToolGroup::Web | ToolGroup::Full));
    let web_toolbox_selected = plan_allows_web
        && !privacy_locked
        && !plan.local_only
        && caller_class != CallerClass::BackgroundJob;

    let decision = decide_npu_web_tool_gate(
        true,
        signals,
        message,
        privacy_locked,
        web_toolbox_selected,
        any_toolbox_selected,
    );

    // Always strip Web/Full when privacy_locked (preserving local tools on non-Diary turns).
    if plan.category == Category::DiaryPrivate {
        plan.tools = ToolsPlan::scoped(vec![ToolGroup::DiaryOnly]);
        return Some(decision);
    }
    if privacy_locked {
        plan.tools.allowed_groups.retain(|g| {
            matches!(
                g,
                ToolGroup::Code | ToolGroup::Rag | ToolGroup::DiaryOnly | ToolGroup::FileShell
            )
        });
        plan.tools.enabled = !plan.tools.allowed_groups.is_empty();
        return Some(decision);
    }

    if !decision.applied {
        return Some(decision);
    }

    // Narrow-only: never add groups not already in plan.tools.allowed_groups.
    if !decision.enable_tools {
        plan.tools = ToolsPlan::off();
    } else if !decision.enable_web {
        plan.tools
            .allowed_groups
            .retain(|g| !matches!(g, ToolGroup::Web | ToolGroup::Full));
        plan.tools.enabled = !plan.tools.allowed_groups.is_empty();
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

    // Check EVERY occurrence of "right now" (LOW-2).
    let mut rn_start = 0;
    while let Some(rel) = norm.get(rn_start..).and_then(|sl| sl.find("right now")) {
        let rn_pos = rn_start + rel;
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
        rn_start = rn_pos + 1;
    }

    false
}

/// Web/remote search & live-lookup cues (web-eligible).
fn matches_web_search_cue(lower: &str) -> bool {
    let norm = normalize_ws(lower);

    const WEB_DIRECT: &[&str] = &[
        "search the web",
        "search online",
        "search github",
        "search the internet",
    ];
    if WEB_DIRECT.iter().any(|p| contains_phrase(&norm, p)) {
        return true;
    }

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

    false
}

/// Local-only tool invocation cues (never grant `ToolGroup::Web`).
fn matches_local_tool_cue(lower: &str) -> bool {
    let norm = normalize_ws(lower);

    const LOCAL_DIRECT: &[&str] = &[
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
    if LOCAL_DIRECT.iter().any(|p| contains_phrase(&norm, p)) {
        return true;
    }

    // Negation-aware "use [the] <tool_name> tool" (LOW-3).
    const NEGATORS: &[&str] = &[
        "not ", "never ", "don't ", "dont ", "do not ", "cannot ", "can't ", "cant ", "avoid ",
        "without ",
    ];
    const STOP_WORDS: &[&str] = &["any", "a", "an", "no", "some", "this", "that", "every"];
    for prefix in ["use the ", "use "] {
        let mut start = 0;
        while let Some(pos) = norm.get(start..).and_then(|sl| sl.find(prefix)) {
            let abs = start + pos;
            let left_ok = left_boundary(norm.as_bytes(), abs);
            let before = norm.get(..abs).unwrap_or("");
            let negated = NEGATORS.iter().any(|neg| before.ends_with(neg));
            let Some(rest) = norm.get(abs + prefix.len()..) else {
                break;
            };
            if left_ok && !negated {
                if let Some(sp) = rest.find(' ') {
                    let (Some(word), Some(after)) = (rest.get(..sp), rest.get(sp + 1..)) else {
                        start = abs + 1;
                        continue;
                    };
                    let word_ok = !word.is_empty()
                        && !STOP_WORDS.contains(&word)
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
