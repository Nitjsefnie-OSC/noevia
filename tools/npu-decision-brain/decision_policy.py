"""NPU Decision Brain policy contract, hard invariants, and model-family translation.

Pure stdlib Python 3 reference module for docs/spec-npu-decision-brain.md.
Zero network I/O, zero filesystem mutation, zero Diary access.
"""
from __future__ import annotations

import hashlib
import json
import re
from dataclasses import dataclass, field
from typing import Any

# ---------------------------------------------------------------------------
# Hardcoded Residency & Shared Constants
# ---------------------------------------------------------------------------

S1_SERVICE_ID = "noevia-s1-router"
S1_HARDCODED_RESIDENT = True

# All new capabilities ship default OFF behind strict ("1") admin flags.
FLAG_MASTER = "NOEVIA_NPU_DECISION_BRAIN_V1"
FLAG_AUTO_THINKING = "NOEVIA_AUTO_THINKING_DEPTH_V1"
FLAG_BRAIN_SWITCH = "NOEVIA_NPU_BRAIN_SWITCH_V1"
FLAG_TOOL_GATE = "NOEVIA_NPU_TOOL_GATE_V1"
FLAG_DECIDE_SPEAK = "NOEVIA_NPU_DECIDE_SPEAK_V1"

DEPTH_LADDER = ("off", "low", "medium", "high", "max")
DEPTH_INDEX = {d: i for i, d in enumerate(DEPTH_LADDER)}

BACKGROUND_LANES = frozenset(
    {"background", "agent_aux", "rhythm", "compaction", "titling", "decide_speak", "summarisation"}
)
AUTOMATION_TASKS = frozenset(
    {"compaction", "titling", "summarisation", "rhythm_tick", "decide_speak", "routing", "auto_thinking"}
)

CONSTANTS = {
    "s1_hardcoded_resident": 1,
    "s1_max_tokens": 512,
    "s1_latency_budget_p50_ms": 25,
    "s1_latency_budget_p95_ms": 60,
    "s1_deadline_ms": 150,
    "min_dwell_ms": 120_000,
    "urgent_min_dwell_ms": 5_000,
    "scale_back_cooldown_ms": 1_200_000,
    "quiesce_timeout_ms": 120_000,
    "tool_gate_threshold_milli": 600,
    "vision_dual_threshold_milli": 550,
    "vision_tool_threshold_milli": 500,
    "nemochonk_low_budget_tokens": 128,
    "nemochonk_medium_budget_tokens": 512,
    "qwen4_low_budget_tokens": 256,
}

EXPLICIT_THINK_RE = re.compile(
    r"\b(think (deeply|carefully|step by step|through this)|reason carefully|show your reasoning|deep analysis)\b",
    re.IGNORECASE,
)
BG_PARALLEL_RE = re.compile(
    r"\b(in the background|background agent|background (audit|migration|code-review|security|verification|dependency)|"
    r"while (we|i) keep (chatting|working|designing)|specialist worker|parallel background|overnight background|"
    r"keep(ing)? this (main )?chat (responsive|free|idle))\b",
    re.IGNORECASE,
)
BRAIN_SLASH_RE = re.compile(r"^\s*/brain\s+(single|dual|auto)\b", re.IGNORECASE)
DIARY_LOCAL_RE = re.compile(
    r"\b(my (?:private |personal )?(?:diary|journal)|sealed diary|in my journal|diary entry|"
    r"local only|stay local|no cloud|offline only|without using the internet)\b",
    re.IGNORECASE,
)
# Zero-cost deterministic web/recency/URL/tool cues (evaluated strictly after Rung-0 privacy seal).
WEB_URL_RE = re.compile(r"https?://\S+", re.IGNORECASE)
WEB_RECENCY_RE = re.compile(
    r"\b("
    r"today'?s\s+(?:weather|news|price|prices|score|scores|headlines|forecast|rate|rates)|"
    r"(?:current|live)\s+(?:stock\s+price|price|exchange\s+rate|weather|forecast|status|score|scores|news|version|release|ceo)|"
    r"latest\s+(?:news|breaking\s+news|release|version|update|cve|cves|advisory|advisories|price|score|benchmark|headlines)|"
    r"breaking\s+news|"
    r"stock\s+price\s+of|"
    r"exchange\s+rate\s+(?:between|from|for)|"
    r"weather\s+(?:forecast\s+)?(?:in|for)\s+[a-z]|"
    r"(?:price|weather|score|status)\s+.{0,24}\bright\s+now"
    r")\b",
    re.IGNORECASE,
)
WEB_TOOL_CUE_RE = re.compile(
    r"\b("
    r"search\s+(?:the\s+web|online|github|the\s+internet)|"
    r"look\s+up\s+(?:the\s+)?(?:current|latest|today'?s|live|price|weather|exchange|status)|"
    r"use\s+(?:the\s+)?[a-z0-9_-]+\s+tool|"
    r"run\s+(?:pytest|cargo\s+test|npm\s+test|the\s+(?:unit\s+)?test(?:s|\s+suite))|"
    r"check\s+if\s+port\s+\d+|"
    r"query\s+(?:the\s+)?(?:local\s+)?(?:sqlite|postgres|database|db)"
    r")\b",
    re.IGNORECASE,
)


def constants_digest() -> str:
    canon = json.dumps(CONSTANTS, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(canon).hexdigest()


# ---------------------------------------------------------------------------
# Binding 11:21 AM ET Hard Invariants
# ---------------------------------------------------------------------------


class ResidencyViolation(RuntimeError):
    """Raised when any caller attempts to unload or evict the permanently resident s1-router."""


class GlobalDisableForbidden(ValueError):
    """Raised when any caller attempts to disable automated work globally instead of per model."""


class EvictionBlocked(RuntimeError):
    """Raised when a background call attempts to load a side model or evict the active GPU model."""


def guard_s1_lifecycle(operation: str, target_service: str = S1_SERVICE_ID) -> None:
    """Hard invariant 1: s1-router is permanently resident and may never be unloaded or evicted."""
    op = operation.strip().lower()
    if target_service == S1_SERVICE_ID and S1_HARDCODED_RESIDENT:
        if op in {"unload", "evict", "stop_for_vram", "reclaim"}:
            raise ResidencyViolation(
                f"forbidden lifecycle op {op!r} on permanently resident {S1_SERVICE_ID}"
            )


@dataclass
class PerModelAutomationPolicy:
    """Hard invariant 2: automated work runs per model and is never disabled globally."""

    per_model: dict[str, dict[str, bool]] = field(default_factory=dict)

    def set_model_task(self, model_id: str, task: str, enabled: bool) -> None:
        if not model_id or not model_id.strip():
            raise ValueError("model_id is required for per-model automation policy")
        if task not in AUTOMATION_TASKS:
            raise ValueError(f"unknown automation task: {task!r}")
        self.per_model.setdefault(model_id, {})[task] = bool(enabled)

    def set_global_disable(self, disabled: bool) -> None:
        if disabled:
            raise GlobalDisableForbidden(
                "automated work runs per model and must never be disabled globally"
            )

    def is_enabled(self, model_id: str, task: str) -> bool:
        if task not in AUTOMATION_TASKS:
            raise ValueError(f"unknown automation task: {task!r}")
        return self.per_model.get(model_id, {}).get(task, True)


@dataclass(frozen=True)
class DispatchRequest:
    lane: str
    target_device: str  # "NPU" | "NPU_CPU_FALLBACK" | "GPU"
    target_model: str
    autoload: bool = False


def guard_background_dispatch(req: DispatchRequest, resident_gpu_model: str | None) -> str:
    """Hard invariant 3: background calls must NEVER load a side model or evict the active GPU model.

    Returns the authorized dispatch route ("npu_resident" | "gpu_resident" | "interactive_pass").
    Raises EvictionBlocked if a background call would load a side model or cause GPU eviction.
    """
    lane = req.lane.strip().lower()
    if lane not in BACKGROUND_LANES:
        return "interactive_pass"

    dev = req.target_device.strip().upper()
    if dev in {"NPU", "NPU_CPU_FALLBACK"}:
        if req.target_model != "s1-llm-auto-router":
            raise EvictionBlocked(
                f"NPU resident slot serves only s1-llm-auto-router, got {req.target_model!r}"
            )
        return "npu_resident"

    if dev == "GPU":
        if req.autoload:
            raise EvictionBlocked(
                f"background lane {lane!r} attempted autoload=True for {req.target_model!r}"
            )
        if resident_gpu_model is None:
            raise EvictionBlocked(
                f"background lane {lane!r} cannot load {req.target_model!r} onto cold GPU"
            )
        if req.target_model != resident_gpu_model:
            raise EvictionBlocked(
                f"background lane {lane!r} requested {req.target_model!r} while {resident_gpu_model!r} is resident"
            )
        return "gpu_resident"

    raise EvictionBlocked(f"background lane {lane!r} targeted unknown device {dev!r}")


# ---------------------------------------------------------------------------
# Feature Flag Parsing (Strict Default OFF)
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class FeatureFlags:
    master: bool = False
    auto_thinking: bool = False
    brain_switch: bool = False
    tool_gate: bool = False
    decide_speak: bool = False

    @classmethod
    def from_env(cls, env: dict[str, str]) -> "FeatureFlags":
        def on(key: str) -> bool:
            return env.get(key, "").strip() == "1"

        master = on(FLAG_MASTER)
        return cls(
            master=master,
            auto_thinking=master and on(FLAG_AUTO_THINKING),
            brain_switch=master and on(FLAG_BRAIN_SWITCH),
            tool_gate=master and on(FLAG_TOOL_GATE),
            decide_speak=master and on(FLAG_DECIDE_SPEAK),
        )


# ---------------------------------------------------------------------------
# Auto Thinking Depth Policy & Per-Model Wire Translation
# ---------------------------------------------------------------------------


def map_s1_to_thinking_depth(
    s1: dict[str, Any],
    message: str = "",
    *,
    flags: FeatureFlags,
    explicit_effort: str | None = None,
    admin_max_depth: str = "max",
    allow_above_high: bool = False,
) -> dict[str, Any]:
    """Map s1-router classification + overrides to canonical depth tier (off|low|medium|high|max)."""
    if not flags.auto_thinking:
        return {"applied": False, "reason": "flag_off", "depth": explicit_effort or "default"}

    cap = admin_max_depth if admin_max_depth in DEPTH_INDEX else "high"
    if not allow_above_high and DEPTH_INDEX[cap] > DEPTH_INDEX["high"]:
        cap = "high"

    # Precedence 1: explicit caller / project / request override always wins (clamped to admin cap).
    if explicit_effort and explicit_effort in DEPTH_INDEX:
        clamped = DEPTH_LADDER[min(DEPTH_INDEX[explicit_effort], DEPTH_INDEX[cap])]
        return {"applied": True, "reason": "manual_override", "depth": clamped}

    diff_idx = int(s1.get("difficulty_index", 2))
    stakes_idx = int(s1.get("stakes_index", 1))
    cat = str(s1.get("category", "general"))
    s1_flags = s1.get("flags", {}) or {}
    long_ctx = float(s1_flags.get("needs_long_context", 0.0)) >= 0.5

    # Base mapping from calibrated s1 difficulty (0..4) + stakes (0..3) + category
    if diff_idx == 0 and stakes_idx <= 1 and cat in {"general", "knowledge", "summarisation"}:
        tier = "off"
    elif diff_idx == 0:
        tier = "low"
    elif diff_idx == 1:
        tier = "low" if stakes_idx <= 1 else "medium"
    elif diff_idx == 2:
        if stakes_idx >= 3:
            tier = "high"
        else:
            tier = "medium"
    elif diff_idx == 3:
        if stakes_idx >= 3 or (cat in {"coding", "math", "agentic"} and long_ctx):
            tier = "max"
        else:
            tier = "high"
    else:  # diff_idx >= 4 (frontier)
        tier = "max"

    # Explicit user think request never drops below high
    if message and EXPLICIT_THINK_RE.search(message):
        if DEPTH_INDEX[tier] < DEPTH_INDEX["high"]:
            tier = "high"

    # Admin / safety ceiling
    clamped = DEPTH_LADDER[min(DEPTH_INDEX[tier], DEPTH_INDEX[cap])]
    return {"applied": True, "reason": "npu_auto", "depth": clamped, "raw_depth": tier}


@dataclass(frozen=True)
class ModelReasoningCaps:
    family: str  # "qwen4" | "nemochonk" | "generic"
    supports_enable_thinking: bool
    supports_reasoning_effort: bool
    levels: tuple[str, ...]
    template_ignores_none_effort: bool = False


QWEN4_CAPS = ModelReasoningCaps(
    family="qwen4",
    supports_enable_thinking=True,
    supports_reasoning_effort=True,
    levels=("low", "medium", "high"),
    template_ignores_none_effort=True,
)

NEMOCHONK_CAPS = ModelReasoningCaps(
    family="nemochonk",
    supports_enable_thinking=False,
    supports_reasoning_effort=True,
    levels=("low", "high"),
    template_ignores_none_effort=True,
)


def translate_depth_for_model(
    depth: str,
    caps: ModelReasoningCaps,
    *,
    allow_above_high: bool = False,
) -> dict[str, Any]:
    """Translate canonical depth (off|low|medium|high|max) into model-specific wire fields.

    Honors chat-template-caps/src/reasoning_effort.rs and L61 NemoChonk findings:
    - Qwen4 `off` -> chat_template_kwargs.enable_thinking = False, drop reasoning_effort.
    - NemoChonk `off` -> reasoning_budget = 0 (true 0-char thinking, ~0.81s vs 4.47s), drop reasoning_effort.
    - NemoChonk `low` -> reasoning_effort = "low" + reasoning_budget = 128 (prevents 1349-char overthinking).
    """
    d = depth.strip().lower()
    if d not in DEPTH_INDEX:
        return {"reasoning_effort": None, "enable_thinking": None, "reasoning_budget": None}

    if d == "off":
        if caps.family == "nemochonk" or (caps.template_ignores_none_effort and not caps.supports_enable_thinking):
            return {"reasoning_effort": None, "enable_thinking": False if caps.supports_enable_thinking else None, "reasoning_budget": 0}
        if caps.supports_enable_thinking:
            return {"reasoning_effort": None, "enable_thinking": False, "reasoning_budget": 0}
        return {"reasoning_effort": "none" if "none" in caps.levels else None, "enable_thinking": None, "reasoning_budget": 0}

    if caps.family == "nemochonk":
        if d == "low":
            return {"reasoning_effort": "low", "enable_thinking": None, "reasoning_budget": CONSTANTS["nemochonk_low_budget_tokens"]}
        if d == "medium":
            return {"reasoning_effort": "low", "enable_thinking": None, "reasoning_budget": CONSTANTS["nemochonk_medium_budget_tokens"]}
        if d == "high":
            return {"reasoning_effort": "high", "enable_thinking": None, "reasoning_budget": None}
        # max
        lvl = "xhigh" if (allow_above_high and "xhigh" in caps.levels) else "high"
        return {"reasoning_effort": lvl, "enable_thinking": None, "reasoning_budget": None}

    if caps.family == "qwen4":
        if d == "low":
            return {"reasoning_effort": "low", "enable_thinking": True, "reasoning_budget": CONSTANTS["qwen4_low_budget_tokens"]}
        if d == "medium":
            return {"reasoning_effort": "medium", "enable_thinking": True, "reasoning_budget": None}
        if d == "high":
            return {"reasoning_effort": "high", "enable_thinking": True, "reasoning_budget": None}
        lvl = "xhigh" if (allow_above_high and "xhigh" in caps.levels) else "high"
        return {"reasoning_effort": lvl, "enable_thinking": True, "reasoning_budget": None}

    # Generic fallback respecting caps.levels
    if d == "max" and not allow_above_high:
        d = "high"
    lvl = d if d in caps.levels else (caps.levels[0] if caps.levels else None)
    return {"reasoning_effort": lvl, "enable_thinking": True if caps.supports_enable_thinking else None, "reasoning_budget": None}


# ---------------------------------------------------------------------------
# Single / Dual Brain Switching & Manual /brain Override Precedence
# ---------------------------------------------------------------------------


def parse_brain_slash_override(message: str) -> str | None:
    m = BRAIN_SLASH_RE.match(message or "")
    return m.group(1).lower() if m else None


def decide_brain_mode(
    s1: dict[str, Any],
    message: str = "",
    *,
    flags: FeatureFlags,
    session_override: str | None = None,  # "single" | "dual" | "auto" | None
    current_mode: str = "single",
    ms_since_last_switch: int = 999_999,
) -> dict[str, Any]:
    """Decide single (Mode1FullMachine) vs dual (Mode2SplitMultitask) keeping resident GPU weights.

    Precedence:
      1. Inline `/brain single|dual|auto` command in message (strongest).
      2. Session-level manual override (`single` | `dual`).
      3. Feature flag OFF -> no-op, stay in `current_mode`.
      4. Auto policy using NPU router signals + anti-thrash dwell guard.
    """
    inline = parse_brain_slash_override(message)
    effective_override = inline if inline is not None else (session_override.lower() if session_override else None)

    if effective_override == "single":
        return {"mode": "single", "reason": "manual_override_single", "preserve_resident_weights": True}
    if effective_override == "dual":
        return {"mode": "dual", "reason": "manual_override_dual", "preserve_resident_weights": True}

    if not flags.brain_switch:
        return {"mode": current_mode, "reason": "flag_off", "preserve_resident_weights": True}

    s1_flags = s1.get("flags", {}) or {}
    needs_vision = float(s1_flags.get("needs_vision", 0.0)) >= (CONSTANTS["vision_dual_threshold_milli"] / 1000.0)
    cat = str(s1.get("category", "general"))
    diff_idx = int(s1.get("difficulty_index", 0))
    wants_bg_parallel = bool(BG_PARALLEL_RE.search(message or ""))

    target = "single"
    if needs_vision:
        target = "dual"
    elif wants_bg_parallel:
        target = "dual"
    elif cat == "agentic" and diff_idx >= 3 and float(s1_flags.get("needs_tools", 0.0)) >= 0.65:
        target = "dual"

    # Anti-thrash dwell guard (matching autorouter/src/mode_switch.rs ModeSwitchConfig::min_dwell_ms)
    if target != current_mode and ms_since_last_switch < CONSTANTS["min_dwell_ms"]:
        return {
            "mode": current_mode,
            "reason": "dwell_guard_held",
            "desired_mode": target,
            "preserve_resident_weights": True,
        }

    return {"mode": target, "reason": "npu_auto", "preserve_resident_weights": True}


# ---------------------------------------------------------------------------
# Auto Web / Tool Gating (Fail-Closed Privacy Seal)
# ---------------------------------------------------------------------------


def decide_web_tool_gate(
    s1: dict[str, Any],
    message: str = "",
    *,
    flags: FeatureFlags,
    is_diary_or_local_only: bool = False,
    selected_toolboxes: tuple[str, ...] = ("web", "core"),
) -> dict[str, Any]:
    """Decide whether to activate web/tool gating while enforcing Rung-0 Diary seal & toolbox ceiling."""
    if not flags.tool_gate:
        return {"enable_tools": False, "enable_web": False, "reason": "flag_off"}

    # Rung 0: fail-closed privacy / Diary seal — NEVER enable external web search.
    diary_locked = is_diary_or_local_only or bool(DIARY_LOCAL_RE.search(message or ""))
    if diary_locked:
        return {"enable_tools": False, "enable_web": False, "reason": "rung0_privacy_local_lock"}

    if not selected_toolboxes:
        return {"enable_tools": False, "enable_web": False, "reason": "no_selected_toolboxes"}

    s1_flags = s1.get("flags", {}) or {}
    p_tools = float(s1_flags.get("needs_tools", 0.0))
    p_vision = float(s1_flags.get("needs_vision", 0.0))
    cat = str(s1.get("category", "general"))
    thresh = CONSTANTS["tool_gate_threshold_milli"] / 1000.0
    vis_thresh = CONSTANTS["vision_tool_threshold_milli"] / 1000.0
    msg = message or ""

    reason = "npu_no_tools"
    needs_tools = False
    if WEB_URL_RE.search(msg):
        needs_tools, reason = True, "deterministic_url_cue"
    elif WEB_RECENCY_RE.search(msg):
        needs_tools, reason = True, "deterministic_recency_cue"
    elif WEB_TOOL_CUE_RE.search(msg):
        needs_tools, reason = True, "deterministic_tool_cue"
    elif BG_PARALLEL_RE.search(msg):
        needs_tools, reason = True, "deterministic_bg_worker_cue"
    elif p_vision >= vis_thresh:
        needs_tools, reason = True, "npu_vision_gate"
    elif (p_tools >= thresh) or (cat == "tool_use"):
        needs_tools, reason = True, "npu_tool_gate"

    enable_web = needs_tools and ("web" in selected_toolboxes)
    return {
        "enable_tools": needs_tools,
        "enable_web": enable_web,
        "reason": reason,
        "p_tools": round(p_tools, 3),
    }


# ---------------------------------------------------------------------------
# Wave 4 Decide-Before-Speaking (#4300) Tier-1 NPU Adapter
# ---------------------------------------------------------------------------

VALID_WAVE4_DECISIONS = frozenset(
    {"silent", "defer_to_waiting_room", "run_tool_proposal", "notify_owner"}
)


def npu_tier1_decide_speak(
    s1: dict[str, Any],
    *,
    flags: FeatureFlags,
    state_changed: bool,
    in_quiet_hours: bool = False,
    rationale_repeat_count: int = 0,
    is_diary_tainted: bool = False,
) -> dict[str, Any]:
    """Tier-1 NPU adapter for Wave 4 Decide-Then-Speak (#4300 decide_speak_contract.py).

    Runs on the permanently resident NPU router (0 MiB GPU VRAM, 0 GPU slot contention).
    Enforces: flag-off no-op, Diary fail-closed seal, zero unchanged-state repeats,
    3-strike anti-repetition cap, and quiet-hours deferral for non-high urgency.
    """
    if not flags.decide_speak:
        return {"applied": False, "decision": "silent", "reason_code": "flag_off", "urgency": "low", "moves": []}

    if is_diary_tainted:
        return {
            "applied": True,
            "decision": "silent",
            "reason_code": "diary_sealed_fail_closed",
            "urgency": "low",
            "moves": [],
        }

    if not state_changed:
        return {
            "applied": True,
            "decision": "silent",
            "reason_code": "unchanged_state",
            "urgency": "low",
            "moves": [],
        }

    if rationale_repeat_count >= 2:
        return {
            "applied": True,
            "decision": "silent",
            "reason_code": "duplicate_cooldown",
            "urgency": "low",
            "moves": [],
        }

    stakes_idx = int(s1.get("stakes_index", 1))
    s1_flags = s1.get("flags", {}) or {}
    p_tools = float(s1_flags.get("needs_tools", 0.0))

    urgency = "high" if stakes_idx >= 3 else ("normal" if stakes_idx == 2 else "low")
    if in_quiet_hours and urgency != "high":
        return {
            "applied": True,
            "decision": "defer_to_waiting_room",
            "reason_code": "quiet_hours_deferred",
            "urgency": urgency,
            "moves": [],
        }

    if p_tools >= (CONSTANTS["tool_gate_threshold_milli"] / 1000.0):
        return {
            "applied": True,
            "decision": "run_tool_proposal",
            "reason_code": "maintenance",
            "urgency": urgency,
            "moves": [],
        }

    if urgency in ("normal", "high"):
        return {
            "applied": True,
            "decision": "notify_owner",
            "reason_code": "routine_alert" if urgency == "normal" else "new_failure",
            "urgency": urgency,
            "moves": [],
        }

    return {
        "applied": True,
        "decision": "defer_to_waiting_room",
        "reason_code": "curiosity",
        "urgency": "low",
        "moves": [],
    }
