//! Dynamic preset compaction policy, pre-compaction checkpointing, deterministic prefix rebuilding,
//! and mid-task overflow compaction (owner rule 2026-12-13).
//!
//! - Threshold: `T = min(300_000, hard_ctx - R)` with `R = max(32_768, 12% of hard_ctx)` (clamped
//!   proportionally on small windows under 80K so `T` stays positive and usable).
//! - Target after compaction: `0.5 * T`.
//! - Deterministic C6 prefix order: system prompt -> active goal -> open decisions -> tool state
//!   -> earlier conversation summary -> last N turns (all preserved word for word).
//! - Save hook runs strictly BEFORE compaction.
//! - Zero model names in code; `hard_ctx` is extracted generically from router `/models` args or
//!   reported `ctx_size` with a safe fallback when unknown.

use std::future::Future;

use js_json::JValue;

use crate::{
    fingerprint, keep_head_and_tail, measure, role, thinking, tokens, tokens_of, usable,
    valid_tool_groups, Meter, Refused, Saved, TOOL_RESULT_FLOOR,
};

/// Maximum compaction threshold before context rot (owner rule 2026-12-13).
pub const COMPACTION_THRESHOLD_CAP: u64 = 300_000;
/// Minimum finish-and-save overflow reserve `R` for large windows (owner rule 2026-12-13).
pub const OVERFLOW_RESERVE_FLOOR: u64 = 32_768;
/// Percentage of `hard_ctx` reserved for finish-and-save headroom `R` (`12%`).
pub const OVERFLOW_RESERVE_PCT: u64 = 12;
/// Safe conservative fallback when the router/engine does not report a valid context size.
pub const FALLBACK_HARD_CTX: u64 = 8_192;
/// Smallest valid `ctx_size` accepted from the router/engine.
pub const MIN_VALID_CTX: u64 = 2_048;

/// Deterministic section headers for the compacted state block (C6 prompt-cache stability).
pub const HEADER_ACTIVE_GOAL: &str = "[Active Goal]";
pub const HEADER_OPEN_DECISIONS: &str = "[Open Decisions]";
pub const HEADER_TOOL_STATE: &str = "[Tool State]";
pub const HEADER_SUMMARY: &str = "[Earlier Conversation Summary]";

/// Computed compaction budget for a model preset's real `hard_ctx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionPolicy {
    /// Real loaded hard context window in tokens.
    pub hard_ctx: u64,
    /// Finish-and-save overflow reserve `R`.
    pub reserve: u64,
    /// Compaction trigger threshold `T = min(300_000, hard_ctx - R)`.
    pub threshold: u64,
    /// Post-compaction target size (`0.5 * T`).
    pub target: u64,
    /// Output token budget kept for the reply (`max_tokens`).
    pub output_reserve: u64,
    /// Upper boundary inside `R` beyond which `R` is considered exhausted before a step starts.
    pub hard_ceiling: u64,
}

impl CompactionPolicy {
    /// Computes `T = min(300_000, hard_ctx - R)` with `R = max(32_768, ceil(12% of hard_ctx))`.
    ///
    /// For small windows where `32_768` would consume more than 40% of `hard_ctx` (such as 32K or
    /// the 8K fallback), `R` is bounded to `floor(0.25 * hard_ctx) + ceil(0.15 * hard_ctx)` (40%)
    /// so `T` stays positive, monotonic, and aligned with legacy 2K–32K presets while every preset
    /// at or above 81,920 tokens (128K, 262K, 341K, 1M) uses `max(32_768, 12%)` verbatim.
    pub fn for_hard_ctx(hard_ctx: u64) -> Self {
        let pct_reserve = hard_ctx.saturating_mul(OVERFLOW_RESERVE_PCT).div_ceil(100);
        let raw_reserve = OVERFLOW_RESERVE_FLOOR.max(pct_reserve);
        let output_reserve = thinking::output_budget(hard_ctx);
        let small_window_cap =
            (hard_ctx / 4).saturating_add(hard_ctx.saturating_mul(15).div_ceil(100));
        let reserve = raw_reserve.min(small_window_cap);
        let threshold = COMPACTION_THRESHOLD_CAP.min(hard_ctx.saturating_sub(reserve));
        let target = threshold / 2;
        let hard_margin = 4_096.min(hard_ctx.saturating_mul(5).div_ceil(100));
        let hard_ceiling = hard_ctx.saturating_sub(output_reserve.saturating_add(hard_margin));
        Self {
            hard_ctx,
            reserve,
            threshold,
            target,
            output_reserve,
            hard_ceiling,
        }
    }

    /// True when `used` has crossed `T` and is running inside the finish-and-save reserve `R`.
    pub fn in_reserve_zone(&self, used: u64) -> bool {
        used > self.threshold && used <= self.hard_ceiling
    }

    /// True when `R` has run out before the step can safely be sent to the engine.
    pub fn reserve_exhausted(&self, used: u64) -> bool {
        used > self.hard_ceiling
    }
}

/// Resolves a reported `hard_ctx` value, returning [`FALLBACK_HARD_CTX`] when absent or below
/// [`MIN_VALID_CTX`].
pub fn resolve_hard_ctx(reported: Option<u64>) -> u64 {
    match reported {
        Some(n) if n >= MIN_VALID_CTX => n,
        _ => FALLBACK_HARD_CTX,
    }
}

fn parse_positive_or_zero_u64(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let digits = trimmed.strip_prefix('+').unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()
}

/// Parses `--ctx-size`, `-c`, or `--n-ctx` from router `/models` `status.args`.
///
/// The last matching flag wins (matching llama.cpp CLI precedence). Returns `Some(0)` when the
/// preset explicitly specifies `0` (meaning native model context `meta.n_ctx_train`), `Some(n)`
/// when `n >= MIN_VALID_CTX`, or `None` when no valid context flag is present.
pub fn parse_ctx_size_from_args(args: &[String]) -> Option<u64> {
    let mut found: Option<u64> = None;
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let value = if arg == "--ctx-size" || arg == "-c" || arg == "--n-ctx" {
            i += 1;
            args.get(i).map(String::as_str)
        } else if let Some(v) = arg.strip_prefix("--ctx-size=") {
            Some(v)
        } else if let Some(v) = arg.strip_prefix("-c=") {
            Some(v)
        } else {
            arg.strip_prefix("--n-ctx=")
        };
        if let Some(raw) = value {
            if let Some(n) = parse_positive_or_zero_u64(raw) {
                if n == 0 || n >= MIN_VALID_CTX {
                    found = Some(n);
                }
            }
        }
        i += 1;
    }
    found
}

fn json_ctx_u64(v: &JValue) -> Option<u64> {
    match v {
        JValue::Num(n) if n.is_finite() && *n >= MIN_VALID_CTX as f64 =>
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Some(n.floor() as u64)
        }
        JValue::Str(s) => parse_positive_or_zero_u64(s).filter(|n| *n >= MIN_VALID_CTX),
        _ => None,
    }
}

fn json_string_vec(v: &JValue) -> Option<Vec<String>> {
    match v {
        JValue::Arr(items) => {
            let out: Vec<String> = items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect();
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

/// Extracts `hard_ctx` from a loaded model entry (either `health().all_models_loaded[i]` or a
/// `/models` row):
/// 1. `recipe_options.ctx_size` (populated from live `/props` `n_ctx` or router args);
/// 2. `status.args` / `args` (`--ctx-size`, `-c`, `--n-ctx`; `0` resolves to `meta.n_ctx_train`);
/// 3. direct `ctx_size` / `n_ctx` / `context_length` fields on the entry or `status`.
pub fn extract_hard_ctx_from_model_entry(entry: &JValue) -> Option<u64> {
    if let Some(n) = json_ctx_u64(entry.get("recipe_options").get("ctx_size")) {
        return Some(n);
    }
    let args = json_string_vec(entry.get("status").get("args"))
        .or_else(|| json_string_vec(entry.get("args")));
    if let Some(args) = args {
        if let Some(parsed) = parse_ctx_size_from_args(&args) {
            if parsed >= MIN_VALID_CTX {
                return Some(parsed);
            }
            if parsed == 0 {
                if let Some(native) = json_ctx_u64(entry.get("meta").get("n_ctx_train"))
                    .or_else(|| json_ctx_u64(entry.get("meta").get("contextLength")))
                {
                    return Some(native);
                }
            }
        }
    }
    for candidate in [
        entry.get("ctx_size"),
        entry.get("n_ctx"),
        entry.get("context_length"),
        entry.get("status").get("ctx_size"),
        entry.get("status").get("n_ctx"),
    ] {
        if let Some(n) = json_ctx_u64(candidate) {
            return Some(n);
        }
    }
    None
}

/// Task state preserved word for word across compaction in deterministic order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreservedState {
    /// Active task or project goal kept verbatim.
    pub active_goal: Option<String>,
    /// Open decisions / pending approvals kept verbatim in deterministic order.
    pub open_decisions: Vec<String>,
    /// Tool call & outcome state kept verbatim in deterministic order.
    pub tool_state: Vec<String>,
}

impl PreservedState {
    pub fn is_empty(&self) -> bool {
        self.active_goal
            .as_deref()
            .is_none_or(|g| g.trim().is_empty())
            && self.open_decisions.is_empty()
            && self.tool_state.is_empty()
    }

    /// Merges explicit caller-supplied state with auto-extracted state without duplicating items
    /// and preserving deterministic order.
    pub fn merged_with(&self, extracted: &PreservedState) -> PreservedState {
        let active_goal = self
            .active_goal
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| extracted.active_goal.clone());
        let mut open_decisions = Vec::new();
        for item in self
            .open_decisions
            .iter()
            .chain(extracted.open_decisions.iter())
        {
            let t = item.trim();
            if !t.is_empty() && !open_decisions.iter().any(|existing: &String| existing == t) {
                open_decisions.push(t.to_owned());
            }
        }
        let mut tool_state = Vec::new();
        for item in self.tool_state.iter().chain(extracted.tool_state.iter()) {
            let t = item.trim();
            if !t.is_empty() && !tool_state.iter().any(|existing: &String| existing == t) {
                tool_state.push(t.to_owned());
            }
        }
        PreservedState {
            active_goal,
            open_decisions,
            tool_state,
        }
    }
}

/// Durable checkpoint payload passed to the pre-compaction save hook strictly BEFORE compaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionCheckpoint {
    pub reason: String,
    pub hard_ctx: u64,
    pub threshold: u64,
    pub target: u64,
    pub used_before: u64,
    pub message_count: usize,
    pub preserved: PreservedState,
    pub prefix_digest: String,
}

/// Output of [`compact_overflow`].
#[derive(Debug, Clone, PartialEq)]
pub struct OverflowCompacted {
    pub messages: Vec<JValue>,
    pub meter: Meter,
    pub state: Saved,
    pub checkpoint: CompactionCheckpoint,
    pub compacted: bool,
    pub used_extractive_fallback: bool,
}

fn push_unique(list: &mut Vec<String>, item: String) {
    let trimmed = item.trim();
    if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
        list.push(trimmed.to_owned());
    }
}

fn extract_tagged_line(line: &str, prefixes: &[&str]) -> Option<String> {
    let trimmed = line.trim();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in prefixes {
        if lower.starts_with(prefix) {
            let rest = trimmed.get(prefix.len()..).unwrap_or("").trim();
            if !rest.is_empty() {
                return Some(rest.to_owned());
            }
        }
    }
    None
}

fn content_text(msg: &JValue) -> Option<&str> {
    msg.get("content").as_str()
}

/// Deterministically extracts active goal, open decisions, and tool state from conversation
/// messages so they survive compaction word for word in canonical order.
pub fn extract_preserved_state(messages: &[JValue]) -> PreservedState {
    let mut active_goal: Option<String> = None;
    let mut open_decisions: Vec<String> = Vec::new();
    let mut tool_state: Vec<String> = Vec::new();
    let mut call_names: Vec<(String, String, String)> = Vec::new();

    for m in messages {
        let r = role(m).unwrap_or("");
        if let Some(text) = content_text(m) {
            for line in text.lines() {
                if active_goal.is_none() {
                    if let Some(g) =
                        extract_tagged_line(line, &["project goal:", "active goal:", "goal:"])
                    {
                        active_goal = Some(g);
                    }
                }
                if let Some(d) = extract_tagged_line(
                    line,
                    &[
                        "open decision:",
                        "pending decision:",
                        "pending approval:",
                        "decision:",
                    ],
                ) {
                    push_unique(&mut open_decisions, d);
                }
            }
        }
        if r == "assistant" {
            if let JValue::Arr(calls) = m.get("tool_calls") {
                for call in calls {
                    let id = call.get("id").as_str().unwrap_or("").to_owned();
                    let name = call
                        .get("function")
                        .get("name")
                        .as_str()
                        .unwrap_or("tool")
                        .to_owned();
                    let args = call
                        .get("function")
                        .get("arguments")
                        .as_str()
                        .unwrap_or("{}")
                        .to_owned();
                    call_names.push((id, name, args));
                }
            }
        } else if r == "tool" {
            let call_id = m.get("tool_call_id").as_str().unwrap_or("");
            let matched = call_names.iter().find(|(id, _, _)| id == call_id);
            let label = match matched {
                Some((_, name, args)) => format!("{name}({args})"),
                None if !call_id.is_empty() => format!("tool[{call_id}]"),
                None => "tool".to_owned(),
            };
            let result_preview = content_text(m)
                .map(|c| {
                    let trimmed = c.trim();
                    if trimmed.chars().count() <= 160 {
                        trimmed.to_owned()
                    } else {
                        let head: String = trimmed.chars().take(160).collect();
                        format!("{head}…")
                    }
                })
                .unwrap_or_default();
            let entry = if result_preview.is_empty() {
                format!("{label} => completed")
            } else {
                format!("{label} => {result_preview}")
            };
            push_unique(&mut tool_state, entry);
        }
    }

    // Record any tool call that has no result yet (in-flight tool state).
    for (id, name, args) in &call_names {
        let has_result = messages.iter().any(|m| {
            role(m) == Some("tool") && m.get("tool_call_id").as_str() == Some(id.as_str())
        });
        if !has_result {
            push_unique(&mut tool_state, format!("{name}({args}) => pending"));
        }
    }

    if active_goal.is_none() {
        if let Some(first_user) = messages
            .iter()
            .find(|m| role(m) == Some("user"))
            .and_then(content_text)
        {
            let trimmed = first_user.trim();
            if !trimmed.is_empty() && trimmed.len() <= 4096 {
                active_goal = Some(trimmed.to_owned());
            }
        }
    }

    PreservedState {
        active_goal,
        open_decisions,
        tool_state,
    }
}

/// Formats the preserved-state + summary block in strictly deterministic order (C6 stability:
/// no timestamps, no random IDs).
pub fn format_preserved_block(preserved: &PreservedState, summary: Option<&str>) -> Option<String> {
    let mut sections: Vec<String> = Vec::new();
    if let Some(goal) = preserved
        .active_goal
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sections.push(format!("{HEADER_ACTIVE_GOAL}\n{goal}"));
    }
    if !preserved.open_decisions.is_empty() {
        let body = preserved
            .open_decisions
            .iter()
            .map(|d| format!("- {d}"))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("{HEADER_OPEN_DECISIONS}\n{body}"));
    }
    if !preserved.tool_state.is_empty() {
        let body = preserved
            .tool_state
            .iter()
            .map(|t| format!("- {t}"))
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(format!("{HEADER_TOOL_STATE}\n{body}"));
    }
    if let Some(sum) = summary.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("{HEADER_SUMMARY}\n{sum}"));
    }
    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}

/// Builds the compacted message list in strictly deterministic order:
/// 1. `system` prompt messages verbatim;
/// 2. canonical assistant block with `[Active Goal]`, `[Open Decisions]`, `[Tool State]`,
///    and `[Earlier Conversation Summary]` (omitting empty sections, never changing order);
/// 3. `tail` (`last N turns`) verbatim.
pub fn build_compacted_prefix(
    system: &[JValue],
    preserved: &PreservedState,
    summary: Option<&str>,
    tail: &[JValue],
) -> Vec<JValue> {
    let mut out: Vec<JValue> = Vec::with_capacity(system.len() + 1 + tail.len());
    out.extend(system.iter().cloned());
    if let Some(block) = format_preserved_block(preserved, summary) {
        out.push(JValue::obj([
            ("role", JValue::Str("assistant".into())),
            ("content", JValue::Str(block)),
        ]));
    }
    out.extend(tail.iter().cloned());
    out
}

/// Deterministic, zero-LLM fallback summary used when model summarization is unavailable or fails
/// during overflow recovery so compaction never fails with a hard error.
pub fn extractive_summary(older: &[JValue], max_tokens: u64) -> String {
    let budget_chars = (max_tokens.saturating_sub(24).saturating_mul(3)) as usize;
    let budget_chars = budget_chars.max(128);
    let mut out = String::new();
    for m in older {
        let r = role(m).unwrap_or("message");
        let text = match content_text(m) {
            Some(c) if !c.trim().is_empty() => c.trim().to_owned(),
            _ if r == "assistant" => match m.get("tool_calls") {
                JValue::Arr(calls) if !calls.is_empty() => {
                    let names: Vec<&str> = calls
                        .iter()
                        .filter_map(|c| c.get("function").get("name").as_str())
                        .collect();
                    format!("called tools: {}", names.join(", "))
                }
                _ => continue,
            },
            _ => continue,
        };
        let snippet: String = text
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(180)
            .collect();
        if snippet.is_empty() {
            continue;
        }
        let line = format!("- [{r}] {snippet}\n");
        if out.len() + line.len() > budget_chars {
            break;
        }
        out.push_str(&line);
    }
    if out.is_empty() {
        format!("Compacted {} earlier messages.", older.len())
    } else {
        out.trim_end().to_owned()
    }
}

/// Indices in `original` where a complete user turn starts and tool groups are balanced.
fn valid_turn_boundaries(original: &[JValue]) -> Vec<usize> {
    let mut out = Vec::new();
    for (idx, msg) in original.iter().enumerate() {
        if role(msg) == Some("user")
            && original.get(idx..).is_some_and(valid_tool_groups)
            && original.get(..idx).is_some_and(valid_tool_groups)
        {
            out.push(idx);
        }
    }
    out
}

/// Shrinks oversized tool-result contents in `tail` ONLY when a single active turn alone exceeds
/// `ceiling`, preserving tool-call/result structure and keeping every user message untouched.
fn shrink_tail_tool_results_to_ceiling(
    system: &[JValue],
    preserved: &PreservedState,
    summary: Option<&str>,
    tail: &[JValue],
    tools: &JValue,
    limit: u64,
    ceiling: u64,
) -> (Vec<JValue>, bool) {
    let mut out: Vec<JValue> = tail.to_vec();
    let mut trimmed = false;
    let measure_current = |list: &[JValue]| -> u64 {
        let wire = build_compacted_prefix(system, preserved, summary, list);
        measure(&wire, tools, limit).used
    };
    if measure_current(&out) <= ceiling {
        return (out, false);
    }
    let mut indices: Vec<usize> = out
        .iter()
        .enumerate()
        .filter(|(_, m)| role(m) == Some("tool") && m.get("content").as_str().is_some())
        .map(|(i, _)| i)
        .collect();
    indices.sort_by(|&a, &b| {
        let la = out
            .get(a)
            .and_then(|m| m.get("content").as_str())
            .map_or(0, str::len);
        let lb = out
            .get(b)
            .and_then(|m| m.get("content").as_str())
            .map_or(0, str::len);
        lb.cmp(&la)
    });
    for i in indices {
        let used = measure_current(&out);
        if used <= ceiling {
            break;
        }
        let excess_tokens = used.saturating_sub(ceiling);
        let Some(text) = out
            .get(i)
            .and_then(|m| m.get("content").as_str())
            .map(str::to_owned)
        else {
            continue;
        };
        let cur_chars = text.encode_utf16().count();
        if cur_chars <= TOOL_RESULT_FLOOR {
            continue;
        }
        let cut_chars = (excess_tokens.saturating_mul(3)) as usize + 128;
        let keep = cur_chars.saturating_sub(cut_chars).max(TOOL_RESULT_FLOOR);
        let shortened = keep_head_and_tail(&text, keep);
        if shortened != text {
            if let Some(JValue::Obj(items)) = out.get_mut(i) {
                if let Some((_, val)) = items.iter_mut().find(|(k, _)| k == "content") {
                    *val = JValue::Str(shortened);
                    trimmed = true;
                }
            }
        }
    }
    (out, trimmed)
}

/// Runs the owner-rule overflow compaction path:
/// 1. Computes `policy = CompactionPolicy::for_hard_ctx(limit)` and `target = 0.5 * T`.
/// 2. Extracts & merges [`PreservedState`] (`active_goal`, `open_decisions`, `tool_state`).
/// 3. Builds [`CompactionCheckpoint`] and invokes `before_compact` strictly BEFORE compaction.
/// 4. Compacts older turns down toward `target = 0.5 * T`, keeping the maximum `last N turns`
///    verbatim without splitting user/assistant or tool groups.
/// 5. Falls back deterministically to [`extractive_summary`] if `summarize` fails, so overflow
///    compaction never produces a cache-full or hard error.
/// 6. Rebuilds the prefix in deterministic C6 order via [`build_compacted_prefix`].
#[allow(clippy::too_many_arguments)]
pub async fn compact_overflow<B, BF, S, SF>(
    messages: &[JValue],
    tools: &JValue,
    limit: u64,
    reason: &str,
    explicit_preserved: Option<&PreservedState>,
    now: i64,
    before_compact: B,
    summarize: S,
    on_status: &mut (dyn FnMut(&str, &str) + Send),
) -> Result<OverflowCompacted, Refused>
where
    B: FnOnce(CompactionCheckpoint) -> BF,
    BF: Future<Output = Result<(), String>>,
    S: FnMut(String, Vec<JValue>, u64) -> SF,
    SF: Future<Output = Result<JValue, Refused>>,
{
    compact_overflow_with_ceiling(
        messages,
        tools,
        limit,
        reason,
        explicit_preserved,
        now,
        None,
        before_compact,
        summarize,
        on_status,
    )
    .await
}

/// Like [`compact_overflow`], with an optional tighter `trim_ceiling` (for example `policy.target`
/// when recovering from an upstream `ContextFull` error where the real tokenizer exceeded our
/// conservative token estimate).
#[allow(clippy::too_many_arguments)]
pub async fn compact_overflow_with_ceiling<B, BF, S, SF>(
    messages: &[JValue],
    tools: &JValue,
    limit: u64,
    reason: &str,
    explicit_preserved: Option<&PreservedState>,
    now: i64,
    trim_ceiling: Option<u64>,
    before_compact: B,
    mut summarize: S,
    on_status: &mut (dyn FnMut(&str, &str) + Send),
) -> Result<OverflowCompacted, Refused>
where
    B: FnOnce(CompactionCheckpoint) -> BF,
    BF: Future<Output = Result<(), String>>,
    S: FnMut(String, Vec<JValue>, u64) -> SF,
    SF: Future<Output = Result<JValue, Refused>>,
{
    let policy = CompactionPolicy::for_hard_ctx(limit);
    let before_meter = measure(messages, tools, limit);
    let system_count = messages
        .iter()
        .take_while(|m| role(m) == Some("system"))
        .count();
    let system = messages.get(..system_count).unwrap_or(&[]);
    let original = messages.get(system_count..).unwrap_or(&[]);

    let extracted = extract_preserved_state(messages);
    let preserved = match explicit_preserved {
        Some(exp) => exp.merged_with(&extracted),
        None => extracted,
    };

    let checkpoint = CompactionCheckpoint {
        reason: reason.to_owned(),
        hard_ctx: policy.hard_ctx,
        threshold: policy.threshold,
        target: policy.target,
        used_before: before_meter.used,
        message_count: messages.len(),
        preserved: preserved.clone(),
        prefix_digest: fingerprint(&JValue::Arr(messages.to_vec())),
    };

    // Owner rule §3(b): save/checkpoint hook MUST run strictly BEFORE compaction.
    if let Err(err) = before_compact(checkpoint.clone()).await {
        return Err(Refused::new(err));
    }

    let boundaries = valid_turn_boundaries(original);
    let summary_max_tokens = 1536.min(256.max(policy.target / 4));
    let summary_allowance = 2048.min(512.max(policy.target / 3));

    // Pick the earliest valid turn boundary `cut` (keeping the largest `last N turns` verbatim)
    // whose resulting compacted message list fits within `target = 0.5 * T`.
    // When `trim_ceiling` is explicitly set (upstream ContextFull recovery where the engine'''s
    // real tokenizer exceeded our estimate), never keep `cut == 0` when older turns exist.
    let force_reduce = trim_ceiling.is_some();
    let mut chosen_cut: usize = 0;
    if !boundaries.is_empty() {
        let mut found = None;
        for &cut in &boundaries {
            if cut == 0 {
                if force_reduce && boundaries.len() > 1 {
                    continue;
                }
                let candidate = build_compacted_prefix(system, &preserved, None, original);
                if measure(&candidate, tools, limit).used <= policy.target {
                    found = Some(0);
                    break;
                }
                continue;
            }
            let tail = original.get(cut..).unwrap_or(&[]);
            let probe = build_compacted_prefix(system, &preserved, None, tail);
            let estimated = measure(&probe, tools, limit).used + summary_allowance;
            if estimated <= policy.target {
                found = Some(cut);
                break;
            }
        }
        chosen_cut = match found {
            Some(c) if force_reduce && c == 0 && boundaries.len() > 1 => {
                *boundaries.last().unwrap_or(&0)
            }
            Some(c) => c,
            None => *boundaries.last().unwrap_or(&0),
        };
    }

    let older = original.get(..chosen_cut).unwrap_or(&[]);
    let tail_raw = original.get(chosen_cut..).unwrap_or(&[]);
    let mut used_extractive_fallback = false;
    let summary_text: Option<String> = if older.is_empty() {
        None
    } else {
        on_status(
            "Compacting older messages… Your full transcript stays available.",
            "compactingOlder",
        );
        let batch_budget = 512.max((policy.threshold as f64 * 0.45).floor() as u64);
        let mut summary = String::new();
        let mut batch: Vec<JValue> = Vec::new();
        let mut calls = 0usize;
        let mut failed = false;

        for msg in older {
            if tokens(msg) > batch_budget {
                failed = true;
                break;
            }
            if tokens_of(&batch) + tokens(msg) + tokens(&JValue::Str(summary.clone()))
                > batch_budget
            {
                calls += 1;
                if calls > 24 {
                    failed = true;
                    break;
                }
                if !batch.is_empty() {
                    match summarize(
                        summary.clone(),
                        std::mem::take(&mut batch),
                        summary_max_tokens,
                    )
                    .await
                    {
                        Ok(res) => match usable(&res, summary_allowance as f64) {
                            Some(s) => summary = s,
                            None => {
                                failed = true;
                                break;
                            }
                        },
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
            }
            batch.push(msg.clone());
        }
        if !failed && !batch.is_empty() {
            match summarize(
                summary.clone(),
                std::mem::take(&mut batch),
                summary_max_tokens,
            )
            .await
            {
                Ok(res) => match usable(&res, summary_allowance as f64) {
                    Some(s) => summary = s,
                    None => failed = true,
                },
                Err(_) => failed = true,
            }
        }
        if failed || summary.trim().is_empty() {
            used_extractive_fallback = true;
            Some(extractive_summary(older, summary_max_tokens))
        } else {
            Some(summary)
        }
    };

    let effective_ceiling = trim_ceiling.unwrap_or(policy.hard_ceiling);
    let (tail, trimmed) = shrink_tail_tool_results_to_ceiling(
        system,
        &preserved,
        summary_text.as_deref(),
        tail_raw,
        tools,
        limit,
        effective_ceiling,
    );

    let next = build_compacted_prefix(system, &preserved, summary_text.as_deref(), &tail);
    let meter = measure(&next, tools, limit);
    let state = if chosen_cut > 0 {
        Saved {
            summary: format_preserved_block(&preserved, summary_text.as_deref()),
            covered: chosen_cut,
            prefix: Some(fingerprint(&JValue::Arr(older.to_vec()))),
            compacted_at: Some(now),
        }
    } else {
        Saved::default()
    };

    Ok(OverflowCompacted {
        messages: next,
        meter,
        state,
        checkpoint,
        compacted: chosen_cut > 0 || trimmed,
        used_extractive_fallback,
    })
}
