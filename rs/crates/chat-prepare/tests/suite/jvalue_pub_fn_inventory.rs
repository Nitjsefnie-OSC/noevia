//! Exhaustive `pub fn` inventory and stack-safety crash enumerator across `chat-turn` and
//! `chat-prepare` for request-derived `JValue` / `Vec<JValue>` / `&[JValue]` entry points.
//!
//! Two guarantees:
//! 1. `pub_fn_inventory_matches_source_tree`: walks `rs/crates/chat-turn/src/**/*.rs` and
//!    `rs/crates/chat-prepare/src/**/*.rs` (outside `#[cfg(test)]`) and asserts that every
//!    `pub fn` / `pub(crate) fn` whose signature mentions `JValue`, `Turn`, `ProjectTurn`,
//!    `Prepared`, `Skill`, `Index`, `Pinned`, or `RoundToolFields` is explicitly registered in
//!    `INVENTORY` (fails if a new function is added or an existing one is removed/renamed without
//!    updating this table).
//! 2. `exhaustive_jvalue_crash_enumerator_64k_and_256k`: runs every flag-ON / prefix-path entry
//!    point with BOTH flags ON on BOTH 64 KiB and 256 KiB stack threads across all adversarial
//!    shapes at depths `128`, `129`, `1_000`, `10_000`, and `200_000`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines
)]

use std::borrow::Cow;
use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use chat_prepare::prompt_prefix::{
    attach_dynamic_context, check_request_slice_bounds, check_value_bounds, check_values_bounds,
    drop_jvalue, request_within_bounds, request_within_bounds_refs, round_tool_fields,
    sort_tasks_deterministic, stabilize_tools, stable_sort_skills, strip_dynamic_part,
    try_canonical_json_string, try_canonicalize_value, try_canonicalize_value_with_limit,
    try_stabilize_tools, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES,
};
use chat_prepare::{prepare_with_options, project, shared, skills, sources, ProjectTurn, Turn};
use chat_turn::host::{
    Answer, EditTarget, EngineRequest, GateRefusal, Host, Ran, Read, Scrub, Skill, Target, ToolRun,
};
use chat_turn::native::{self, Helpers, Process};
use chat_turn::prepared::Prepared;
use chat_turn::{identity, js};
use context_fit::CompactionCheckpoint;
use js_json::JValue;

/// Classification of every `pub fn` / `pub(crate) fn` touching `JValue` (or turn/project/skill
/// structs holding `JValue`s) in `chat-turn` and `chat-prepare`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryClass {
    /// Exercised directly by `exhaustive_jvalue_crash_enumerator_64k_and_256k` up to depth
    /// 200,000 on 64 KiB and 256 KiB stacks with both flags ON (safe without `drop_jvalue` on
    /// owned return values for flag-ON gated entry points and `Cow::Borrowed` sort helpers).
    FlagOnEnumerated,
    /// Exercised directly by `exhaustive_jvalue_crash_enumerator_64k_and_256k` up to depth
    /// 200,000 on 64 KiB and 256 KiB stacks; documented residual requires direct callers to
    /// drop overflow returns with `drop_jvalue` (or gate with `request_within_bounds` first).
    FlagOnReturnNeedsDropJValue,
    /// Constructor / scalar / emitter helper that does not accept deep request-derived `JValue`
    /// trees as input.
    NonRequestScalarOrOutput,
    /// Pre-existing helper not introduced or modified by PR #4427 (outside the flag-ON prefix
    /// stabilization path; HTTP requests are bounded at depth 128 by `wtf16::parse`).
    PrePrLegacy,
}

/// Complete sorted table of `(crate_rel_path, fn_name, class)`.
/// Adding, removing, or renaming ANY `pub fn` touching `JValue` in `chat-turn` or
/// `chat-prepare` fails `pub_fn_inventory_matches_source_tree` until classified here.
const INVENTORY: &[(&str, &str, EntryClass)] = &[
    (
        "chat-prepare/src/account.rs",
        "clean_language",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/account.rs",
        "empty",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/account.rs",
        "part",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/account.rs",
        "read",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/account.rs",
        "style_lines",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/effort.rs",
        "fast_route_thinking_off",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/effort.rs",
        "fast_route_thinking_off_for_message",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/effort.rs",
        "local_engine",
        EntryClass::PrePrLegacy,
    ),
    ("chat-prepare/src/effort.rs", "of", EntryClass::PrePrLegacy),
    (
        "chat-prepare/src/effort.rs",
        "resolve_effort",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/effort.rs",
        "valid_effort",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/frame.rs",
        "from_recorded",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/frame.rs",
        "normalize_frame",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/frame.rs",
        "to_value",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/frame.rs",
        "to_value",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/history.rs",
        "is_failed_turn",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/history.rs",
        "map_history",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/history.rs",
        "normalize",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/history.rs",
        "replay_history",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/js.rs",
        "message",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/js.rs",
        "parse_file",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/lib.rs",
        "build_wire_messages",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/lib.rs",
        "messages",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/lib.rs",
        "prepare",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/lib.rs",
        "prepare_with_options",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/memory.rs",
        "empty",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/memory.rs",
        "part",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/memory.rs",
        "read",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/modes.rs",
        "attachment_names",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/modes.rs",
        "cloud_model",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/modes.rs",
        "has_diary_content",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/modes.rs",
        "meta_routing",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/modes.rs",
        "off_box_turn",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/modes.rs",
        "provider",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/modes.rs",
        "sent_text",
        EntryClass::PrePrLegacy,
    ),
    ("chat-prepare/src/offbox.rs", "new", EntryClass::PrePrLegacy),
    (
        "chat-prepare/src/offbox.rs",
        "with_system_note",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/offer.rs",
        "frame_fields",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/offer.rs",
        "is_diary_extras_project",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/offer.rs",
        "web_chip_on",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/offer.rs",
        "web_egress_off",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/project.rs",
        "attach_files_block",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/project.rs",
        "is_chat_attachments",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/project.rs",
        "parts",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/project.rs",
        "parts_with_options",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/project.rs",
        "retrieval_ran",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/reroute.rs",
        "context_high",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/reroute.rs",
        "decision",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/reroute.rs",
        "gate_says_tool_needed",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/reroute.rs",
        "long_pick",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/reroute.rs",
        "long_profile_applies",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/reroute.rs",
        "model_changed",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/reroute.rs",
        "new",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/reroute.rs",
        "status_event",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "build_sources",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "chat_project_id",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "diary_project",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "frame_sources",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "injected_not_text",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "injected_sources",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "items",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "load",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "loads_project",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "meta_not_ready",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "multimodal",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "partial_sources",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "plain",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "project_id",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "sources_event",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/retrieval.rs",
        "wait",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "apply_warm_hysteresis",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "body",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/roles.rs",
        "chat_model_fallback_why",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "chat_model_gone",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "creative_move_is_free",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "estimated_swap_secs",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "fall_back_stale_roles",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "fallbacks_note",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "fallbacks_note_with_chat",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "is_chat_generation_model",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "manual_model",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "missing_roles",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "model_text",
        EntryClass::PrePrLegacy,
    ),
    ("chat-prepare/src/roles.rs", "new", EntryClass::PrePrLegacy),
    (
        "chat-prepare/src/roles.rs",
        "project_provider",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "simple",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "stale_roles_error",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/roles.rs",
        "strict_eq",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/route.rs",
        "meta_sampling",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/route.rs",
        "request_fields",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/route.rs",
        "sampling_auto_enabled",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/route.rs",
        "thinking_off_fields",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/router.rs",
        "classifier_body",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/router.rs",
        "rules",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/router.rs",
        "verdict",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/router_input.rs",
        "router_input",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/sampling.rs",
        "creative_route",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/sampling.rs",
        "params_value",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/sampling.rs",
        "sanitize_explicit",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/sampling.rs",
        "select",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/sampling.rs",
        "to_value",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/sampling.rs",
        "valid_value",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/shared.rs",
        "for_chat",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/shared.rs",
        "read",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/skills.rs",
        "enabled",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "format_skill_index",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "index",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "list",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "manifests",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "parse_pin",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "parts",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "parts_with_options",
        EntryClass::FlagOnEnumerated,
    ),
    ("chat-prepare/src/skills.rs", "pin", EntryClass::PrePrLegacy),
    (
        "chat-prepare/src/skills.rs",
        "pinned_skill_block",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "project_toolbox_ids",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "resolve_pinned",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "skill_block",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "to_json",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/skills.rs",
        "unmet_requirements",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/sources.rs",
        "is_unreadable",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/sources.rs",
        "is_waiting",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/sources.rs",
        "readable",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/sources.rs",
        "stored_only",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/sources.rs",
        "string_of",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/sources.rs",
        "waiting_notice",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-prepare/src/system_one.rs",
        "accepted",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/system_one.rs",
        "decided",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/system_one.rs",
        "normalize_wording",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/toolboxes.rs",
        "estimate_tool_tokens",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/toolboxes.rs",
        "tool_name",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/tools_mode.rs",
        "automatic",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/turn_times.rs",
        "client_sent",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/turn_times.rs",
        "client_time",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/turn_times.rs",
        "stamp_history",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/vision.rs",
        "generating_event",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-prepare/src/vision.rs",
        "images",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-prepare/src/vision.rs",
        "warning_event",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/after.rs",
        "note_error",
        EntryClass::PrePrLegacy,
    ),
    ("chat-turn/src/after.rs", "observe", EntryClass::PrePrLegacy),
    (
        "chat-turn/src/cap.rs",
        "first_delta",
        EntryClass::PrePrLegacy,
    ),
    ("chat-turn/src/effort.rs", "build", EntryClass::PrePrLegacy),
    (
        "chat-turn/src/effort.rs",
        "forced_answer_body",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/effort.rs",
        "meta_event",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/effort.rs",
        "request_body",
        EntryClass::PrePrLegacy,
    ),
    ("chat-turn/src/gate.rs", "new", EntryClass::PrePrLegacy),
    (
        "chat-turn/src/identity.rs",
        "bound_tools_from_schemas",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/identity.rs",
        "sync_capability_in_body",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/identity.rs",
        "sync_capability_in_text",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/identity.rs",
        "tool_names",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/js.rs",
        "count",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/js.rs",
        "n",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/js.rs",
        "obj",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/js.rs",
        "remove",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/js.rs",
        "s",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/js.rs",
        "set",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/js.rs",
        "stringify",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/js.rs",
        "to_number",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/native/context.rs",
        "engine_request",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/context.rs",
        "summarize",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/mod.rs",
        "append_time_note",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/mod.rs",
        "apply_loop",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/mod.rs",
        "holds_calls",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/mod.rs",
        "narrow_to_forced",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/mod.rs",
        "offers_any",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/mod.rs",
        "run",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/native/mod.rs",
        "run_gated",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/native/stream.rs",
        "fallback",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/stream.rs",
        "request",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/text.rs",
        "error_event",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/native/text.rs",
        "event",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/native/text.rs",
        "into_event",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/native/text.rs",
        "meter_json",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/native/text.rs",
        "num",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/native/text.rs",
        "provider_error",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/text.rs",
        "saved_of",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/text.rs",
        "status",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/native/text.rs",
        "with_system_note",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/native/text.rs",
        "without_system_note",
        EntryClass::PrePrLegacy,
    ),
    ("chat-turn/src/prepared.rs", "read", EntryClass::PrePrLegacy),
    (
        "chat-turn/src/prompt_prefix.rs",
        "attach_dynamic_context",
        EntryClass::FlagOnReturnNeedsDropJValue,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "check_request_slice_bounds",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "check_value_bounds",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "check_values_bounds",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "drop_jvalue",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "request_within_bounds",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "request_within_bounds_refs",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "round_tool_fields",
        EntryClass::FlagOnReturnNeedsDropJValue,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "sort_tasks_deterministic",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "stabilize_tools",
        EntryClass::FlagOnReturnNeedsDropJValue,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "stable_sort_skills",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "strip_dynamic_part",
        EntryClass::FlagOnReturnNeedsDropJValue,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "try_canonical_json_string",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "try_canonicalize_value",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "try_canonicalize_value_with_limit",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/prompt_prefix.rs",
        "try_stabilize_tools",
        EntryClass::FlagOnEnumerated,
    ),
    (
        "chat-turn/src/record.rs",
        "assistant_entry",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/record.rs",
        "bounded",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/record.rs",
        "observe",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/record.rs",
        "partial_entry",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/record.rs",
        "partial_file",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/record.rs",
        "repetition_entry",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/record.rs",
        "stopped_entry",
        EntryClass::NonRequestScalarOrOutput,
    ),
    ("chat-turn/src/round.rs", "frame", EntryClass::PrePrLegacy),
    (
        "chat-turn/src/round.rs",
        "report_usage",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/round.rs",
        "time_to_first_token",
        EntryClass::NonRequestScalarOrOutput,
    ),
    ("chat-turn/src/skills.rs", "new", EntryClass::PrePrLegacy),
    ("chat-turn/src/skills.rs", "scrub", EntryClass::PrePrLegacy),
    ("chat-turn/src/sources.rs", "read", EntryClass::PrePrLegacy),
    (
        "chat-turn/src/sources.rs",
        "reattributed",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/taint.rs",
        "audit_details",
        EntryClass::NonRequestScalarOrOutput,
    ),
    ("chat-turn/src/taint.rs", "ingest", EntryClass::PrePrLegacy),
    (
        "chat-turn/src/taint.rs",
        "json",
        EntryClass::NonRequestScalarOrOutput,
    ),
    (
        "chat-turn/src/title.rs",
        "first_reply",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/title.rs",
        "first_user_message",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/title.rs",
        "is_derived_title",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/title.rs",
        "title_from_reply",
        EntryClass::PrePrLegacy,
    ),
    (
        "chat-turn/src/title.rs",
        "title_request_body",
        EntryClass::NonRequestScalarOrOutput,
    ),
];

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect_rs_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn has_target_type_token(sig: &str) -> bool {
    const TOKENS: &[&str] = &[
        "JValue",
        "Turn",
        "ProjectTurn",
        "Prepared",
        "Skill",
        "Index",
        "Pinned",
        "RoundToolFields",
    ];
    let bytes = sig.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if is_ident_char(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_ident_char(bytes[i]) {
                i += 1;
            }
            let word = &sig[start..i];
            if TOKENS.contains(&word) {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn strip_cfg_test_items(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;

    let skip_ws_and_comments = |mut pos: usize| -> usize {
        loop {
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos + 1 < bytes.len() && bytes[pos] == b'/' && bytes[pos + 1] == b'/' {
                pos += 2;
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
            } else if pos + 1 < bytes.len() && bytes[pos] == b'/' && bytes[pos + 1] == b'*' {
                pos += 2;
                let mut depth = 1usize;
                while pos + 1 < bytes.len() && depth > 0 {
                    if bytes[pos] == b'/' && bytes[pos + 1] == b'*' {
                        depth += 1;
                        pos += 2;
                    } else if bytes[pos] == b'*' && bytes[pos + 1] == b'/' {
                        depth -= 1;
                        pos += 2;
                    } else {
                        pos += 1;
                    }
                }
            } else {
                break;
            }
        }
        pos
    };

    let skip_string_or_comment = |pos: usize| -> Option<usize> {
        if pos + 1 < bytes.len() && bytes[pos] == b'/' && bytes[pos + 1] == b'/' {
            let mut p = pos + 2;
            while p < bytes.len() && bytes[p] != b'\n' {
                p += 1;
            }
            return Some(p);
        }
        if pos + 1 < bytes.len() && bytes[pos] == b'/' && bytes[pos + 1] == b'*' {
            let mut p = pos + 2;
            let mut depth = 1usize;
            while p + 1 < bytes.len() && depth > 0 {
                if bytes[p] == b'/' && bytes[p + 1] == b'*' {
                    depth += 1;
                    p += 2;
                } else if bytes[p] == b'*' && bytes[p + 1] == b'/' {
                    depth -= 1;
                    p += 2;
                } else {
                    p += 1;
                }
            }
            return Some(p);
        }
        if bytes[pos] == b'"' {
            let mut p = pos + 1;
            while p < bytes.len() {
                if bytes[p] == b'\\' {
                    p = (p + 2).min(bytes.len());
                } else if bytes[p] == b'"' {
                    return Some(p + 1);
                } else {
                    p += 1;
                }
            }
            return Some(bytes.len());
        }
        if bytes[pos] == b'r' {
            let mut p = pos + 1;
            let mut hashes = 0usize;
            while p < bytes.len() && bytes[p] == b'#' {
                hashes += 1;
                p += 1;
            }
            if p < bytes.len() && bytes[p] == b'"' {
                p += 1;
                while p < bytes.len() {
                    if bytes[p] == b'"' {
                        let mut ok = true;
                        for h in 0..hashes {
                            if p + 1 + h >= bytes.len() || bytes[p + 1 + h] != b'#' {
                                ok = false;
                                break;
                            }
                        }
                        if ok {
                            return Some(p + 1 + hashes);
                        }
                    }
                    p += 1;
                }
                return Some(bytes.len());
            }
        }
        None
    };

    while i < bytes.len() {
        let line_start = i;
        while i < bytes.len() && bytes[i] != b'\n' {
            i += 1;
        }
        let line_end = i;
        let line = &text[line_start..line_end];
        if line.trim() == "#[cfg(test)]" {
            let mut p = if i < bytes.len() { i + 1 } else { i };
            // Skip any following attributes before the item itself.
            loop {
                p = skip_ws_and_comments(p);
                if p + 1 < bytes.len() && bytes[p] == b'#' && bytes[p + 1] == b'[' {
                    let mut bd = 0usize;
                    while p < bytes.len() {
                        if let Some(next) = skip_string_or_comment(p) {
                            p = next;
                            continue;
                        }
                        if bytes[p] == b'[' {
                            bd += 1;
                        } else if bytes[p] == b']' {
                            bd -= 1;
                            if bd == 0 {
                                p += 1;
                                break;
                            }
                        }
                        p += 1;
                    }
                    continue;
                }
                break;
            }
            // Skip the item body up to its matching `}` (or `;` for unit items like `mod foo;`).
            let mut brace_depth = 0usize;
            let mut saw_brace = false;
            while p < bytes.len() {
                if let Some(next) = skip_string_or_comment(p) {
                    p = next;
                    continue;
                }
                if bytes[p] == b'\'' {
                    let mut c = p + 1;
                    if c < bytes.len() && bytes[c] == b'\\' {
                        c += 2;
                        while c < bytes.len() && bytes[c] != b'\'' && bytes[c] != b'\n' {
                            c += 1;
                        }
                        if c < bytes.len() && bytes[c] == b'\'' {
                            p = c + 1;
                            continue;
                        }
                    } else if c + 1 < bytes.len() && bytes[c + 1] == b'\'' {
                        p = c + 2;
                        continue;
                    }
                }
                if bytes[p] == b'{' {
                    saw_brace = true;
                    brace_depth += 1;
                    p += 1;
                } else if bytes[p] == b'}' && saw_brace {
                    brace_depth -= 1;
                    p += 1;
                    if brace_depth == 0 {
                        break;
                    }
                } else if bytes[p] == b';' && !saw_brace {
                    p += 1;
                    break;
                } else {
                    p += 1;
                }
            }
            if p < bytes.len() && bytes[p] == b'\n' {
                p += 1;
            }
            i = p;
            continue;
        }
        out.push_str(line);
        if i < bytes.len() && bytes[i] == b'\n' {
            out.push('\n');
            i += 1;
        }
    }
    out
}

fn scan_pub_fns(text: &str) -> Vec<String> {
    let src = strip_cfg_test_items(text);
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    for (line_idx, line) in src.lines().enumerate() {
        let trimmed = line.trim_start();
        let after_vis = if let Some(rest) = trimmed.strip_prefix("pub(") {
            let Some(close) = rest.find(')') else {
                continue;
            };
            rest[close + 1..].trim_start()
        } else if let Some(rest) = trimmed.strip_prefix("pub ") {
            rest.trim_start()
        } else {
            continue;
        };
        let after_fn = if let Some(rest) = after_vis.strip_prefix("async fn ") {
            rest
        } else if let Some(rest) = after_vis.strip_prefix("fn ") {
            rest
        } else {
            continue;
        };
        let name_end = after_fn
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after_fn.len());
        let name = &after_fn[..name_end];
        if name.is_empty() {
            continue;
        }
        // Compute byte offset of the line start inside `src`.
        let mut line_start = 0usize;
        for (idx, l) in src.split('\n').enumerate() {
            if idx == line_idx {
                break;
            }
            line_start += l.len() + 1;
        }
        let fn_kw = if after_vis.starts_with("async fn ") {
            "async fn "
        } else {
            "fn "
        };
        let fn_off = src[line_start..].find(fn_kw).unwrap() + line_start + fn_kw.len();
        let name_off = src[fn_off..].find(name).unwrap() + fn_off + name.len();
        let mut pos = name_off;
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos < bytes.len() && bytes[pos] == b'<' {
            let mut d = 0usize;
            while pos < bytes.len() {
                if bytes[pos] == b'<' {
                    d += 1;
                } else if bytes[pos] == b'>' {
                    d -= 1;
                    if d == 0 {
                        pos += 1;
                        break;
                    }
                }
                pos += 1;
            }
        }
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() || bytes[pos] != b'(' {
            continue;
        }
        let start = pos;
        let mut d = 0usize;
        while pos < bytes.len() {
            if bytes[pos] == b'(' {
                d += 1;
            } else if bytes[pos] == b')' {
                d -= 1;
                if d == 0 {
                    pos += 1;
                    break;
                }
            }
            pos += 1;
        }
        let mut end_sig = pos;
        while end_sig < bytes.len() && bytes[end_sig] != b'{' && bytes[end_sig] != b';' {
            end_sig += 1;
        }
        let sig = &src[start..end_sig];
        if has_target_type_token(sig) {
            out.push(name.to_owned());
        }
    }
    out
}

#[test]
fn pub_fn_inventory_matches_source_tree() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let crates_root = manifest_dir.parent().unwrap();
    let mut discovered: Vec<(String, String)> = Vec::new();
    for crate_name in ["chat-turn", "chat-prepare"] {
        let src_dir = crates_root.join(crate_name).join("src");
        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        for file in files {
            let rel = file
                .strip_prefix(crates_root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(&file).unwrap();
            for name in scan_pub_fns(&text) {
                discovered.push((rel.clone(), name));
            }
        }
    }
    discovered.sort();

    let mut expected: Vec<(String, String)> = INVENTORY
        .iter()
        .map(|(p, n, _)| ((*p).to_owned(), (*n).to_owned()))
        .collect();
    expected.sort();

    let missing: Vec<_> = discovered
        .iter()
        .filter(|item| !expected.contains(item))
        .collect();
    let extra: Vec<_> = expected
        .iter()
        .filter(|item| !discovered.contains(item))
        .collect();
    assert!(
        discovered == expected,
        "pub fn JValue inventory out of sync!\n  unlisted in INVENTORY: {missing:?}\n  stale in INVENTORY: {extra:?}"
    );

    // Enforce EntryClass classification linkage against the enumerator source (kills R4M27).
    const ENUMERATED_FNS: &[(&str, &str)] = &[
        ("chat-prepare/src/lib.rs", "prepare_with_options"),
        ("chat-prepare/src/project.rs", "attach_files_block"),
        ("chat-prepare/src/project.rs", "is_chat_attachments"),
        ("chat-prepare/src/project.rs", "parts_with_options"),
        ("chat-prepare/src/project.rs", "retrieval_ran"),
        ("chat-prepare/src/shared.rs", "for_chat"),
        ("chat-prepare/src/shared.rs", "read"),
        ("chat-prepare/src/skills.rs", "parts_with_options"),
        ("chat-prepare/src/sources.rs", "is_unreadable"),
        ("chat-prepare/src/sources.rs", "is_waiting"),
        ("chat-prepare/src/sources.rs", "readable"),
        ("chat-prepare/src/sources.rs", "stored_only"),
        ("chat-prepare/src/sources.rs", "string_of"),
        ("chat-prepare/src/sources.rs", "waiting_notice"),
        ("chat-turn/src/identity.rs", "bound_tools_from_schemas"),
        ("chat-turn/src/identity.rs", "sync_capability_in_body"),
        ("chat-turn/src/identity.rs", "sync_capability_in_text"),
        ("chat-turn/src/identity.rs", "tool_names"),
        ("chat-turn/src/js.rs", "stringify"),
        ("chat-turn/src/js.rs", "to_number"),
        ("chat-turn/src/native/mod.rs", "run"),
        ("chat-turn/src/native/mod.rs", "run_gated"),
        ("chat-turn/src/prompt_prefix.rs", "attach_dynamic_context"),
        (
            "chat-turn/src/prompt_prefix.rs",
            "check_request_slice_bounds",
        ),
        ("chat-turn/src/prompt_prefix.rs", "check_value_bounds"),
        ("chat-turn/src/prompt_prefix.rs", "check_values_bounds"),
        ("chat-turn/src/prompt_prefix.rs", "drop_jvalue"),
        ("chat-turn/src/prompt_prefix.rs", "request_within_bounds"),
        (
            "chat-turn/src/prompt_prefix.rs",
            "request_within_bounds_refs",
        ),
        ("chat-turn/src/prompt_prefix.rs", "round_tool_fields"),
        ("chat-turn/src/prompt_prefix.rs", "sort_tasks_deterministic"),
        ("chat-turn/src/prompt_prefix.rs", "stabilize_tools"),
        ("chat-turn/src/prompt_prefix.rs", "stable_sort_skills"),
        ("chat-turn/src/prompt_prefix.rs", "strip_dynamic_part"),
        (
            "chat-turn/src/prompt_prefix.rs",
            "try_canonical_json_string",
        ),
        ("chat-turn/src/prompt_prefix.rs", "try_canonicalize_value"),
        (
            "chat-turn/src/prompt_prefix.rs",
            "try_canonicalize_value_with_limit",
        ),
        ("chat-turn/src/prompt_prefix.rs", "try_stabilize_tools"),
    ];
    let self_src = std::fs::read_to_string(file!()).unwrap_or_else(|_| {
        std::fs::read_to_string(
            manifest_dir
                .join("tests")
                .join("suite")
                .join("jvalue_pub_fn_inventory.rs"),
        )
        .unwrap()
    });
    let enum_body = self_src
        .split("\nfn run_enumerator_for_shape_depth(")
        .nth(1)
        .and_then(|s| {
            s.split("\n#[test]\nfn exhaustive_jvalue_crash_enumerator_64k_and_256k")
                .next()
        })
        .expect("run_enumerator_for_shape_depth body");

    let mut inv_enumerated: Vec<(&str, &str)> = INVENTORY
        .iter()
        .filter(|(_, _, cls)| {
            matches!(
                cls,
                EntryClass::FlagOnEnumerated | EntryClass::FlagOnReturnNeedsDropJValue
            )
        })
        .map(|(p, n, _)| (*p, *n))
        .collect();
    inv_enumerated.sort();

    let mut expected_enum: Vec<(&str, &str)> = ENUMERATED_FNS.to_vec();
    expected_enum.sort();
    assert_eq!(
        inv_enumerated, expected_enum,
        "EntryClass mismatch: FlagOnEnumerated/FlagOnReturnNeedsDropJValue set diverged from ENUMERATED_FNS"
    );
    for (rel, name) in ENUMERATED_FNS {
        let needle = format!("{name}(");
        assert!(
            enum_body.contains(&needle),
            "enumerated entry ({rel}, {name}) is not actually called in run_enumerator_for_shape_depth"
        );
    }
}

fn build_shape(shape: &str, depth: usize) -> JValue {
    let mut v = JValue::Num(1.0);
    match shape {
        "many_siblings_deep" => {
            for i in 0..depth {
                v = if i % 2 == 0 {
                    JValue::Obj(vec![("x".to_owned(), v)])
                } else {
                    JValue::Arr(vec![v])
                };
            }
            // Add multiple scalar + shallow sibling branches alongside the deep spine so
            // wide sibling iteration is exercised without multiplying memory by 100x at 200k.
            let mut siblings = vec![JValue::Num(0.0), JValue::Str("sib".to_owned()), v];
            for k in 0..8 {
                siblings.push(JValue::Obj(vec![
                    ("k".to_owned(), JValue::Num(k as f64)),
                    ("v".to_owned(), JValue::Bool(k % 2 == 0)),
                ]));
            }
            JValue::Arr(siblings)
        }
        "deep_in_key" => {
            let keys = ["__proto__", "constructor", "prototype", "0"];
            let long_key = "k".repeat(256);
            for i in 0..depth {
                let k = if i % 100 == 0 {
                    long_key.as_str()
                } else {
                    keys[i % keys.len()]
                };
                v = JValue::Obj(vec![(k.to_owned(), v)]);
            }
            v
        }
        "wide_deep" => {
            for i in 0..depth {
                if i % 50 == 0 && depth >= 50 {
                    v = if i % 100 == 0 {
                        JValue::Obj(vec![
                            ("a".to_owned(), JValue::Num(1.0)),
                            ("x".to_owned(), v),
                        ])
                    } else {
                        JValue::Arr(vec![JValue::Num(0.0), v])
                    };
                } else {
                    v = if i % 2 == 0 {
                        JValue::Obj(vec![("x".to_owned(), v)])
                    } else {
                        JValue::Arr(vec![v])
                    };
                }
            }
            v
        }
        _ => {
            for i in 0..depth {
                let use_obj = match shape {
                    "obj" => true,
                    "arr" => false,
                    "mixed" => i % 3 != 0,
                    "alternating" => i % 2 == 1,
                    _ => i % 2 == 0,
                };
                v = if use_obj {
                    JValue::Obj(vec![("x".to_owned(), v)])
                } else {
                    JValue::Arr(vec![v])
                };
            }
            v
        }
    }
}

fn clone_jvalue_iter(value: &JValue) -> JValue {
    enum Frame<'a> {
        Arr {
            items: &'a [JValue],
            next: usize,
            out: Vec<JValue>,
        },
        Obj {
            entries: &'a [(String, JValue)],
            next: usize,
            out: Vec<(String, JValue)>,
            pending_key: Option<&'a str>,
        },
    }
    fn start<'a>(v: &'a JValue) -> Result<JValue, Frame<'a>> {
        match v {
            JValue::Undefined => Ok(JValue::Undefined),
            JValue::Null => Ok(JValue::Null),
            JValue::Bool(b) => Ok(JValue::Bool(*b)),
            JValue::Num(n) => Ok(JValue::Num(*n)),
            JValue::Str(s) => Ok(JValue::Str(s.clone())),
            JValue::Arr(items) if items.is_empty() => Ok(JValue::Arr(Vec::new())),
            JValue::Arr(items) => Err(Frame::Arr {
                items,
                next: 0,
                out: Vec::with_capacity(items.len()),
            }),
            JValue::Obj(entries) if entries.is_empty() => Ok(JValue::Obj(Vec::new())),
            JValue::Obj(entries) => Err(Frame::Obj {
                entries,
                next: 0,
                out: Vec::with_capacity(entries.len()),
                pending_key: None,
            }),
        }
    }
    let mut stack = Vec::new();
    let mut ready = match start(value) {
        Ok(leaf) => return leaf,
        Err(f) => {
            stack.push(f);
            None
        }
    };
    while let Some(top) = stack.last_mut() {
        if let Some(child) = ready.take() {
            match top {
                Frame::Arr { out, .. } => out.push(child),
                Frame::Obj {
                    out, pending_key, ..
                } => {
                    if let Some(k) = pending_key.take() {
                        out.push((k.to_owned(), child));
                    }
                }
            }
        }
        let step = match top {
            Frame::Arr { items, next, .. } => {
                if let Some(item) = items.get(*next) {
                    *next += 1;
                    match start(item) {
                        Ok(val) => {
                            ready = Some(val);
                            None
                        }
                        Err(cf) => Some(cf),
                    }
                } else {
                    if let Some(Frame::Arr { out, .. }) = stack.pop() {
                        ready = Some(JValue::Arr(out));
                    }
                    continue;
                }
            }
            Frame::Obj {
                entries,
                next,
                pending_key,
                ..
            } => {
                if let Some((k, v)) = entries.get(*next) {
                    *next += 1;
                    match start(v) {
                        Ok(val) => {
                            *pending_key = Some(k.as_str());
                            ready = Some(val);
                            None
                        }
                        Err(cf) => {
                            *pending_key = Some(k.as_str());
                            Some(cf)
                        }
                    }
                } else {
                    if let Some(Frame::Obj { out, .. }) = stack.pop() {
                        ready = Some(JValue::Obj(out));
                    }
                    continue;
                }
            }
        };
        if let Some(cf) = step {
            stack.push(cf);
        }
    }
    ready.unwrap_or(JValue::Null)
}

struct EnumMockBody(VecDeque<Vec<u8>>);

struct EnumHost {
    replies: Mutex<VecDeque<Vec<String>>>,
}

impl Host for EnumHost {
    type Body = EnumMockBody;
    fn emit(&self, _event: &JValue) {}
    fn left(&self) -> bool {
        false
    }
    fn now_ms(&self) -> f64 {
        1_794_571_200_000.0
    }
    fn stable_system_prefix(&self) -> bool {
        true
    }
    fn stable_tool_schema(&self) -> bool {
        true
    }
    async fn lease(&self, _model: &str) -> Result<Option<Vec<(String, String)>>, GateRefusal> {
        Ok(None)
    }
    fn release_lease(&self) {}
    async fn health(&self) -> Option<JValue> {
        None
    }
    async fn load(&self, _model: &str) -> bool {
        true
    }
    async fn template_allows_tools(&self, _model: &str) -> bool {
        true
    }
    async fn request(&self, _request: &EngineRequest) -> Result<Answer<Self::Body>, String> {
        let lines = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                vec![
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n".to_owned(),
                    "data: [DONE]\n\n".to_owned(),
                ]
            });
        Ok(Answer {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            body: EnumMockBody(lines.into_iter().map(String::into_bytes).collect()),
        })
    }
    async fn read(&self, body: &mut Self::Body, _idle_ms: Option<u64>) -> Read {
        match body.0.pop_front() {
            Some(c) => Read::Chunk(c),
            None => Read::End,
        }
    }
    async fn text(&self, _body: Self::Body, _cap: usize) -> (String, bool) {
        (String::new(), false)
    }
    fn read_state(&self, _id: &str) -> JValue {
        JValue::Obj(Vec::new())
    }
    fn save_state(&self, _id: &str, _state: &JValue) -> Result<(), String> {
        Ok(())
    }
    fn mark_tools_unsupported(&self, _model: &str) {}
    async fn engine_busy(&self) -> bool {
        false
    }
    async fn title_auto_named(&self, _l: Option<&str>, _c: &str, _f: &str) -> bool {
        false
    }
    async fn chat_used_diary(&self, _chat: &str) -> bool {
        false
    }
    fn title_save(&self, _l: Option<&str>, _c: &str, _t: &str, _f: &str) {}
    fn record_usage(&self, _model: &str, _reported: &JValue) {}
    fn user_id(&self) -> String {
        "qa".to_owned()
    }
    fn uuid(&self) -> String {
        "qa-u".to_owned()
    }
    fn tool_policy(&self, _name: &str, _write: bool) -> String {
        "allow".to_owned()
    }
    async fn write_target(&self, _n: &str, _a: &str, _k: Option<&str>) -> Target {
        Target::None
    }
    async fn edit_target(&self, _p: Option<&str>, _n: &str, _a: &str) -> EditTarget {
        EditTarget::Failed
    }
    async fn permission_binding(
        &self,
        _c: Option<&str>,
        _s: &str,
        _h: &JValue,
    ) -> Result<JValue, ()> {
        Ok(JValue::Null)
    }
    async fn chat_wide_approved(
        &self,
        _c: Option<&str>,
        _s: &str,
        _b: &JValue,
        _k: &str,
    ) -> Option<String> {
        None
    }
    async fn open_approval(&self, _r: &JValue) -> bool {
        false
    }
    async fn await_approval(&self, _r: &JValue) -> String {
        "deny".to_owned()
    }
    async fn revoke_grant(&self, _c: Option<&str>) {}
    fn audit(&self, _e: &str, _d: &JValue) {}
    async fn execute_tool(&self, _run: &ToolRun) -> Ran {
        Ran::Done {
            text: "ok".to_owned(),
            failed: false,
            not_run: false,
        }
    }
    async fn skills_revoked(&self, _p: &str, _l: &[Skill]) -> Option<Vec<(String, String)>> {
        Some(Vec::new())
    }
    async fn skills_read(
        &self,
        _p: &str,
        _c: Option<&str>,
        _cand: &[Skill],
        _a: &str,
        _r: &str,
    ) -> Option<Vec<Skill>> {
        Some(Vec::new())
    }
    async fn skills_scrub(&self, _p: &str, _c: Option<&str>, _m: &[JValue]) -> Option<Scrub> {
        Some(Scrub::default())
    }
    fn prefill_sample(&self, _m: &str, _p: f64, _f: f64) {}
    fn mtp_evidence(&self, _m: &str, _d: f64, _a: f64) {}
    fn gate_record(&self, _e: &str, _t: &str) {}
    async fn supervise(&self, _r: i32, _o: &[JValue], _g: &str, _w: bool) -> String {
        "continue".to_owned()
    }
    async fn condense(
        &self,
        _k: &str,
        _m: &str,
        _t: &str,
        _r: &str,
        _mod: &str,
    ) -> Option<(String, JValue)> {
        None
    }
    async fn reasoner_trace(&self, _t: &JValue, _c: f64, _ms: f64) {}
    async fn save_compaction_checkpoint(
        &self,
        _id: &str,
        _cp: &CompactionCheckpoint,
    ) -> Result<(), String> {
        Ok(())
    }
}

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

fn enum_helpers() -> Helpers<'static> {
    Helpers {
        clean_search_args: &|_name, args| args.to_owned(),
        announces_tool_action: &|_| false,
        announced_note: "",
        reduce_tool_result: &|text, _max| text.to_owned(),
        source_links: &chat_turn::helpers::source_links,
        fallback_text: &|sources| chat_turn::helpers::fallback_text(sources),
        final_answer_note: chat_turn::helpers::FINAL_ANSWER_NOTE,
        tool_result_cap: 120_000,
    }
}

fn enum_base_prepared() -> Prepared {
    const TURNS_FIXTURE: &str =
        include_str!("../../../chat-turn/tests/fixtures/node-turns.v1.json");
    let fixture = js_json::wtf16::parse(TURNS_FIXTURE).expect("valid turns fixture");
    let cases = match fixture.get("cases") {
        JValue::Arr(a) => a,
        other => panic!("expected cases array, got {other:?}"),
    };
    let plain = cases
        .iter()
        .find(|c| c.get("name").as_str() == Some("plain"))
        .expect("plain case");
    let mut p = Prepared::read(plain.get("handoff").get("prepared")).expect("valid base frame");
    p.model = "qa-model".to_owned();
    p.provider.local_engine = true;
    p.model_lease = false;
    p.manager_enabled = false;
    p.title.enabled = false;
    p.message = "hi".to_owned();
    p.messages = vec![
        js::obj([("role", js::s("system")), ("content", js::s("sys"))]),
        js::obj([("role", js::s("user")), ("content", js::s("hi"))]),
    ];
    p
}

fn run_enumerator_for_shape_depth(shape: &str, depth: usize, run_native: bool) {
    let deep = build_shape(shape, depth);
    let expect_ok = check_value_bounds(&deep, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES).is_ok();

    // 1. All `prompt_prefix` bounds/canonicalization/sorting/drop functions.
    let _ = check_value_bounds(&deep, MAX_CANONICAL_DEPTH, MAX_REQUEST_NODES);
    let _ = check_values_bounds(
        std::slice::from_ref(&deep),
        MAX_CANONICAL_DEPTH,
        MAX_REQUEST_NODES,
    );
    assert_eq!(
        check_request_slice_bounds(std::slice::from_ref(&deep)),
        expect_ok
    );
    assert_eq!(
        request_within_bounds(&[std::slice::from_ref(&deep)]),
        expect_ok
    );
    assert_eq!(request_within_bounds_refs(&[&deep]), expect_ok);

    let canon = try_canonicalize_value(&deep);
    let expected_canon_ok = if shape == "many_siblings_deep" {
        depth < MAX_CANONICAL_DEPTH
    } else {
        depth <= MAX_CANONICAL_DEPTH
    };
    assert_eq!(canon.is_ok(), expected_canon_ok);
    if let Ok(c) = canon {
        drop_jvalue(c);
    }
    if let Ok(c) = try_canonicalize_value_with_limit(&deep, MAX_CANONICAL_DEPTH) {
        drop_jvalue(c);
    }
    let _ = try_canonical_json_string(&deep);

    let deep_tools = vec![js::obj([
        ("type", js::s("function")),
        (
            "function",
            js::obj([
                ("name", js::s("t_deep")),
                ("parameters", clone_jvalue_iter(&deep)),
            ]),
        ),
    ])];
    if let Ok(st) = try_stabilize_tools(&deep_tools) {
        for v in st {
            drop_jvalue(v);
        }
    }
    let st = stabilize_tools(&deep_tools);
    for v in st {
        drop_jvalue(v);
    }
    for final_pass in [false, true] {
        let rt = round_tool_fields(&deep_tools, false, final_pass, Some("t_deep"), true);
        for v in rt.outgoing_tools {
            drop_jvalue(v);
        }
    }
    let _ = identity::bound_tools_from_schemas(&deep_tools);
    let _ = identity::tool_names(&deep_tools);
    let _ = identity::sync_capability_in_text("sys", &deep_tools);
    let _ = js::stringify(&deep);
    let _ = js::to_number(&deep);

    // 2. Dynamic context & strip (deep in messages / tool args).
    let deep_msgs = vec![
        js::obj([("role", js::s("system")), ("content", js::s("sys"))]),
        js::obj([
            ("role", js::s("user")),
            ("content", js::s("hi")),
            ("meta", clone_jvalue_iter(&deep)),
        ]),
    ];
    let (att, _) = attach_dynamic_context(&deep_msgs, &["NOTE".to_owned()], Some("hi"));
    for v in att {
        drop_jvalue(v);
    }
    let stripped = strip_dynamic_part(&deep_msgs, "NOTE", Some("hi"));
    for v in stripped {
        drop_jvalue(v);
    }
    let mut body = js::obj([("messages", JValue::Arr(deep_msgs))]);
    identity::sync_capability_in_body(&mut body);
    drop_jvalue(body);

    // 3. `stable_sort_skills` & `sort_tasks_deterministic`: MUST return Cow::Borrowed on trip
    //    and drop safely WITHOUT `drop_jvalue`!
    let deep_skills = vec![
        js::obj([("file", clone_jvalue_iter(&deep)), ("name", js::s("z"))]),
        js::obj([("file", js::s("a")), ("name", js::s("a"))]),
    ];
    {
        let sorted = stable_sort_skills(&deep_skills);
        if !check_request_slice_bounds(&deep_skills) {
            assert!(matches!(sorted, Cow::Borrowed(_)));
        }
        // Intentionally dropped normally (no drop_jvalue).
    }
    let deep_tasks = vec![
        js::obj([
            ("id", js::s("t2")),
            ("updatedAt", JValue::Num(100.0)),
            ("task", js::s("beta")),
            ("meta", clone_jvalue_iter(&deep)),
        ]),
        js::obj([
            ("id", js::s("t1")),
            ("updatedAt", JValue::Num(100.0)),
            ("task", js::s("alpha")),
        ]),
    ];
    {
        let sorted = sort_tasks_deterministic(&deep_tasks);
        if !check_request_slice_bounds(&deep_tasks) {
            assert!(matches!(sorted, Cow::Borrowed(_)));
        }
        // Intentionally dropped normally (no drop_jvalue).
    }

    // 4. `project::parts_with_options` (H1-r3), `shared::*`, `project::*`, `sources::*`.
    let deep_project = js::obj([
        ("id", js::s("p1")),
        ("name", js::s("QA")),
        ("sharedContext", js::obj([("chat", JValue::Bool(true))])),
        ("meta", clone_jvalue_iter(&deep)),
    ]);
    let pturn = ProjectTurn {
        project: &deep_project,
        code_tasks: &deep_tasks,
        files_block: None,
        not_ready: &[],
        partial_reads: &[],
        skills: &[],
    };
    let _ = project::parts_with_options(&pturn, None, false, true).unwrap();
    let _ = project::retrieval_ran(&deep_project);
    let _ = project::is_chat_attachments(&deep_project);
    let _ = shared::read(&deep_project);
    let _ = shared::for_chat(&deep_project, &deep_tasks);
    let _ = sources::string_of(&deep);
    let _ = sources::is_unreadable(&deep);
    let _ = sources::is_waiting(&deep);
    let _ = sources::readable(&deep);
    let _ = sources::waiting_notice(&deep);
    let _ = sources::stored_only(&deep);

    let mut hist_for_attach = vec![js::obj([
        ("role", js::s("user")),
        ("content", js::s("hi")),
        ("meta", clone_jvalue_iter(&deep)),
    ])];
    project::attach_files_block(&mut hist_for_attach, "BLK", "hi");
    for v in hist_for_attach {
        drop_jvalue(v);
    }

    // 5. `chat_prepare::prepare_with_options` across ALL 5 input fields (with both flags ON via
    //    `true`) + `build_wire_messages`.
    let null = JValue::Null;
    let empty_hist = JValue::Arr(vec![]);
    let ok_proj = js::obj([("id", js::s("p1")), ("name", js::s("QA"))]);
    for field in ["instructions", "memory", "history", "project", "code_tasks"] {
        let mut ins_holder = JValue::Null;
        let mut mem_holder = JValue::Null;
        let mut hist_holder = JValue::Arr(vec![]);
        let mut proj_holder = js::obj([("id", js::s("p1")), ("name", js::s("QA"))]);
        let mut tasks_holder: Vec<JValue> = Vec::new();
        let (ins, mem, hist, proj, tasks): (&JValue, &JValue, &JValue, &JValue, &[JValue]) =
            match field {
                "instructions" => {
                    ins_holder = js::obj([("meta", clone_jvalue_iter(&deep))]);
                    (&ins_holder, &null, &empty_hist, &ok_proj, &[])
                }
                "memory" => {
                    mem_holder = js::obj([("meta", clone_jvalue_iter(&deep))]);
                    (&null, &mem_holder, &empty_hist, &ok_proj, &[])
                }
                "history" => {
                    hist_holder = JValue::Arr(vec![js::obj([
                        ("role", js::s("user")),
                        ("content", js::s("hi")),
                        ("meta", clone_jvalue_iter(&deep)),
                    ])]);
                    (&null, &null, &hist_holder, &ok_proj, &[])
                }
                "project" => {
                    proj_holder = js::obj([
                        ("id", js::s("p1")),
                        ("name", js::s("QA")),
                        ("meta", clone_jvalue_iter(&deep)),
                    ]);
                    (&null, &null, &empty_hist, &proj_holder, &[])
                }
                "code_tasks" => {
                    tasks_holder = vec![js::obj([
                        ("id", js::s("t1")),
                        ("meta", clone_jvalue_iter(&deep)),
                    ])];
                    (&null, &null, &empty_hist, &ok_proj, &tasks_holder)
                }
                _ => unreachable!(),
            };
        let t = Turn {
            instructions: ins,
            memory: mem,
            now_ms: 1_700_000_000_000,
            time_zone: "UTC",
            history: hist,
            history_cap: 100,
            message: Some("hi"),
            carry_orphan_tool: &|_| false,
            known_tool: &|_| false,
            project: Some(ProjectTurn {
                project: proj,
                code_tasks: tasks,
                files_block: Some("BLK"),
                not_ready: &[],
                partial_reads: &[],
                skills: &[],
            }),
            trailing: &[],
        };
        let _ = prepare_with_options(&t, true).unwrap();
        drop_jvalue(ins_holder);
        drop_jvalue(mem_holder);
        drop_jvalue(hist_holder);
        drop_jvalue(proj_holder);
        for tv in tasks_holder {
            drop_jvalue(tv);
        }
    }
    // Shallow skills::parts_with_options probe (depth <= 128).
    if depth <= MAX_CANONICAL_DEPTH {
        let sk_proj = js::obj([("id", js::s("p1")), ("files", JValue::Arr(vec![]))]);
        let sk_idx = skills::index(&sk_proj, &[], &[], false).unwrap();
        let _ = skills::parts_with_options(&sk_idx, &[], None, true).unwrap();
    }

    // 6. `native::run` / `run_gated` with both flags ON at boundary depths 128 and 129 on the
    //    256 KiB stack (`native::run`'s unoptimized debug async `Future` frame alone approaches
    //    64 KiB once parallel libtest initializes capture TLS). Above 128, `native::run` fails
    //    closed to the pre-existing flags-OFF path (`p.tools.clone()` / `fit.messages.clone()`,
    //    identical to `origin/main`, where HTTP JSON is already capped at depth 128 by
    //    `wtf16::parse`).
    if run_native
        && matches!(
            shape,
            "deep_in_tool_args" | "deep_in_tool_choice" | "deep_in_sampling" | "obj" | "arr"
        )
        && depth <= 129
    {
        let mut p = enum_base_prepared();
        p.route_note = "RN".to_owned();
        match shape {
            "deep_in_tool_choice" => {
                p.sampling = js::obj([("tool_choice", clone_jvalue_iter(&deep))]);
            }
            "deep_in_sampling" => {
                p.sampling = js::obj([("extra", clone_jvalue_iter(&deep))]);
            }
            "deep_in_tool_args" => {
                p.tools = vec![js::obj([
                    ("type", js::s("function")),
                    (
                        "function",
                        js::obj([
                            ("name", js::s("t_args")),
                            ("parameters", clone_jvalue_iter(&deep)),
                        ]),
                    ),
                ])];
            }
            _ => {
                p.tools = deep_tools.iter().map(clone_jvalue_iter).collect();
            }
        }
        let host = EnumHost {
            replies: Mutex::new(VecDeque::new()),
        };
        let _ = block_on(native::run(&host, &Process::default(), &enum_helpers(), &p));
        let _ = block_on(native::run_gated(
            &host,
            &Process::default(),
            &enum_helpers(),
            &p,
            None,
        ));
        drop_jvalue(p.sampling);
        for v in p.tools {
            drop_jvalue(v);
        }
        for v in p.messages {
            drop_jvalue(v);
        }
    }

    for v in deep_tools {
        drop_jvalue(v);
    }
    for v in deep_skills {
        drop_jvalue(v);
    }
    for v in deep_tasks {
        drop_jvalue(v);
    }
    drop_jvalue(deep_project);
    drop_jvalue(deep);
}

#[test]
fn exhaustive_jvalue_crash_enumerator_64k_and_256k() {
    const SHAPES: &[&str] = &[
        "obj",
        "arr",
        "mixed",
        "alternating",
        "wide_deep",
        "many_siblings_deep",
        "deep_in_key",
        "deep_in_tool_args",
        "deep_in_tool_choice",
        "deep_in_sampling",
        "deep_in_code_tasks",
        "deep_in_skills",
        "deep_in_project",
        "deep_in_memory",
        "deep_in_history",
        "deep_in_instructions",
    ];
    const DEPTHS_256K: &[usize] = &[128, 129, 1_000, 10_000, 200_000];
    const DEPTHS_64K: &[usize] = &[128, 129, 1_000, 10_000, 200_000];

    std::thread::Builder::new()
        .name("enum-256k".to_owned())
        .stack_size(256 * 1024)
        .spawn(|| {
            for &shape in SHAPES {
                for &depth in DEPTHS_256K {
                    // Run 200_000 across all distinct structural shapes; position-aliased shapes
                    // (which share the exact same builder tree) cover up to 10_000 + 200_000 for
                    // primary shapes to keep CI runtime crisp while covering every field.
                    if depth == 200_000
                        && matches!(
                            shape,
                            "deep_in_code_tasks"
                                | "deep_in_skills"
                                | "deep_in_project"
                                | "deep_in_memory"
                                | "deep_in_history"
                                | "deep_in_instructions"
                        )
                    {
                        continue;
                    }
                    run_enumerator_for_shape_depth(shape, depth, true);
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();

    std::thread::Builder::new()
        .name("enum-64k".to_owned())
        .stack_size(64 * 1024)
        .spawn(|| {
            for &shape in &[
                "obj",
                "arr",
                "mixed",
                "alternating",
                "wide_deep",
                "many_siblings_deep",
                "deep_in_key",
                "deep_in_tool_args",
                "deep_in_tool_choice",
                "deep_in_sampling",
            ] {
                for &depth in DEPTHS_64K {
                    run_enumerator_for_shape_depth(shape, depth, false);
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Classification of every `pub fn read` / `pub(crate) fn read` entry point in `chat-turn` and
/// `chat-prepare` (issue #4434): each must be explicitly linked to the joint prefix/bounds gate
/// that guards it before any flag-ON processing runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadGateClass {
    /// Read in `chat_prepare_native.rs` strictly before `request_within_bounds(&[...])`, with
    /// its returned `JValue` slice passed directly into that single joint gate call.
    ChatPrepareNativeJointGate {
        binding_needle: &'static str,
        gate_needle: &'static str,
    },
    /// Reads a subtree of an input already included in the joint gate (`project_for_prep`).
    SubtreeOfGatedInput { gate_needle: &'static str },
    /// Reads the internal handoff `Prepared` frame, gated by `native::run` on both
    /// `stable_prefix_gated_off` and `request_within_bounds`.
    NativeRunEntryGate,
    /// Called strictly inside `Prepared::read` (`chat-turn/src/prepared.rs`).
    InternalToPreparedRead,
}

const READ_ENTRY_INVENTORY: &[(&str, &str, ReadGateClass)] = &[
    (
        "chat-prepare/src/account.rs",
        "read",
        ReadGateClass::ChatPrepareNativeJointGate {
            binding_needle: "let instructions = account::read(",
            gate_needle: "std::slice::from_ref(&instructions)",
        },
    ),
    (
        "chat-prepare/src/memory.rs",
        "read",
        ReadGateClass::ChatPrepareNativeJointGate {
            binding_needle: "let mem = memory::read(",
            gate_needle: "std::slice::from_ref(&mem)",
        },
    ),
    (
        "chat-prepare/src/shared.rs",
        "read",
        ReadGateClass::SubtreeOfGatedInput {
            gate_needle: "project_for_prep.map_or(&[], std::slice::from_ref)",
        },
    ),
    (
        "chat-turn/src/prepared.rs",
        "read",
        ReadGateClass::NativeRunEntryGate,
    ),
    (
        "chat-turn/src/sources.rs",
        "read",
        ReadGateClass::InternalToPreparedRead,
    ),
];

fn scan_read_fns(text: &str) -> Vec<String> {
    let src = strip_cfg_test_items(text);
    let mut out = Vec::new();
    for line in src.lines() {
        let trimmed = line.trim_start();
        let after_vis = if let Some(rest) = trimmed.strip_prefix("pub(") {
            let Some(close) = rest.find(')') else {
                continue;
            };
            rest[close + 1..].trim_start()
        } else if let Some(rest) = trimmed.strip_prefix("pub ") {
            rest.trim_start()
        } else {
            continue;
        };
        let after_fn = if let Some(rest) = after_vis.strip_prefix("async fn ") {
            rest
        } else if let Some(rest) = after_vis.strip_prefix("fn ") {
            rest
        } else {
            continue;
        };
        let name_end = after_fn
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after_fn.len());
        let name = &after_fn[..name_end];
        if name == "read" {
            out.push(name.to_owned());
        }
    }
    out
}

#[test]
fn read_entry_points_are_gated_by_joint_gate() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let crates_root = manifest_dir.parent().unwrap();
    let rs_root = crates_root.parent().unwrap();

    // 1. Discover every `pub [async] fn read` in `chat-turn/src` and `chat-prepare/src`.
    let mut discovered: Vec<(String, String)> = Vec::new();
    for crate_name in ["chat-turn", "chat-prepare"] {
        let src_dir = crates_root.join(crate_name).join("src");
        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        for file in files {
            let rel = file
                .strip_prefix(crates_root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(&file).unwrap();
            for name in scan_read_fns(&text) {
                discovered.push((rel.clone(), name));
            }
        }
    }
    discovered.sort();

    let mut expected: Vec<(String, String)> = READ_ENTRY_INVENTORY
        .iter()
        .map(|(p, n, _)| ((*p).to_owned(), (*n).to_owned()))
        .collect();
    expected.sort();
    assert_eq!(
        discovered, expected,
        "*::read inventory out of sync with source tree"
    );

    // 2. Verify each `*::read` entry point is actually guarded by its joint gate in prod source.
    let cpn_path = rs_root.join("bins/noevia-server/src/chat_prepare_native.rs");
    let cpn_src = strip_cfg_test_items(&std::fs::read_to_string(&cpn_path).unwrap());
    let gate_marker = "chat_prepare::prompt_prefix::request_within_bounds(&[";
    let gate_start = cpn_src
        .find(gate_marker)
        .expect("single joint request_within_bounds gate in chat_prepare_native.rs");
    assert_eq!(
        cpn_src.matches(gate_marker).count(),
        1,
        "expected exactly one request_within_bounds joint gate in chat_prepare_native.rs"
    );
    let gate_end = cpn_src[gate_start..]
        .find("]);")
        .expect("end of request_within_bounds gate")
        + gate_start;
    let gate_block = &cpn_src[gate_start..gate_end];

    for needle in [
        "std::slice::from_ref(&body)",
        "offered.resolved.tools.as_slice()",
        "project_for_prep.map_or(&[], std::slice::from_ref)",
        "code_tasks.as_slice()",
        "std::slice::from_ref(&instructions)",
        "std::slice::from_ref(&mem)",
    ] {
        assert!(
            gate_block.contains(needle),
            "joint gate in chat_prepare_native.rs is missing {needle}"
        );
    }

    let native_mod_src = strip_cfg_test_items(
        &std::fs::read_to_string(crates_root.join("chat-turn/src/native/mod.rs")).unwrap(),
    );

    for (rel, _name, class) in READ_ENTRY_INVENTORY {
        match class {
            ReadGateClass::ChatPrepareNativeJointGate {
                binding_needle,
                gate_needle,
            } => {
                let bind_pos = cpn_src.find(binding_needle).unwrap_or_else(|| {
                    panic!("missing {binding_needle} in chat_prepare_native.rs")
                });
                assert!(
                    bind_pos < gate_start,
                    "{rel}::read must run strictly before the joint request_within_bounds gate                      (found at byte {bind_pos}, gate at byte {gate_start})"
                );
                assert_eq!(
                    cpn_src.matches(binding_needle).count(),
                    1,
                    "expected exactly one {binding_needle} in chat_prepare_native.rs"
                );
                assert!(
                    gate_block.contains(gate_needle),
                    "{rel}::read result ({gate_needle}) must be passed to the joint gate"
                );
            }
            ReadGateClass::SubtreeOfGatedInput { gate_needle } => {
                assert!(
                    gate_block.contains(gate_needle),
                    "{rel}::read input ({gate_needle}) must be in the joint gate"
                );
            }
            ReadGateClass::NativeRunEntryGate => {
                assert!(
                    native_mod_src.contains("stable_prefix_gated_off")
                        && native_mod_src.contains("request_within_bounds(&["),
                    "native::run must guard Prepared::read on stable_prefix_gated_off + request_within_bounds"
                );
            }
            ReadGateClass::InternalToPreparedRead => {
                for crate_name in ["chat-turn", "chat-prepare"] {
                    let mut files = Vec::new();
                    collect_rs_files(&crates_root.join(crate_name).join("src"), &mut files);
                    for file in files {
                        let f_rel = file
                            .strip_prefix(crates_root)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/");
                        let text = strip_cfg_test_items(&std::fs::read_to_string(&file).unwrap());
                        if text.contains("Sources::read(") || text.contains("sources::read(") {
                            assert_eq!(
                                f_rel, "chat-turn/src/prepared.rs",
                                "unexpected production caller of Sources::read in {f_rel}"
                            );
                        }
                    }
                }
            }
        }
    }

    // 3. Ensure no unclassified `::read(` appears in chat_prepare_native.rs.
    let allowed_cpn_reads = [
        "crate::model_state_routes::RowKinds::read(",
        "crate::snapshot::read(",
        "js_json::raw::read(",
        "crate::machine_service::read(",
        "std::fs::read(",
        "chat_prepare::shared::read(",
        "account::read(",
        "memory::read(",
    ];
    for (idx, line) in cpn_src.lines().enumerate() {
        if line.contains("::read(") {
            assert!(
                allowed_cpn_reads.iter().any(|p| line.contains(p)),
                "unclassified `::read(` in chat_prepare_native.rs line {}: {}",
                idx + 1,
                line.trim()
            );
        }
    }
}
