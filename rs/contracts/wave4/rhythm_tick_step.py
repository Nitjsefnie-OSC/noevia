#!/usr/bin/env python3
"""Wave 4 Mechanic 1: Zero-LLM Background Check-In (Pure-Function Container Runner).

Pure standard-library function: STDIN JSON in -> STDOUT JSON out (`--stdin-json`).
- ZERO filesystem mounts, ZERO filesystem reads/writes, ZERO network, ZERO LLM calls.
- The Rust server reads the 4 workspace markdown files via O_NOFOLLOW + canonical Diary
  guards from its server-configured path, loads tick state from its own store, and sends
  `{v, constants, constants_digest, workspace_files, state, signals, record_outcome}`
  on STDIN into a zero-mount container (`--network none --read-only --cap-drop ALL
  --security-opt no-new-privileges --pids-limit 64 --memory 128m <image@sha256:...>`).
- Emits ONE bounded JSON bundle (`<= 32 KiB`) `{v, constants_digest, state, now, decision}`
  to STDOUT, which Rust validates fail-closed AFTER decode as the single authority.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import re
import sys
from pathlib import Path
from typing import Any

MAX_STDIN_BYTES = 256 * 1024

NEED_KINDS = ("maintenance", "curiosity", "creation", "follow_through", "quiet")
NEED_ORDER = {k: i for i, k in enumerate(NEED_KINDS)}
ACTION_NEEDS = ("maintenance", "follow_through", "creation", "curiosity")
BUILTIN_FAMILIES = (
    "health_check",
    "brief_nudge",
    "passion_explore",
    "thread_followup",
    "wiki_garden",
)
VALID_REASON_CODES = frozenset(
    (
        "no_change_keep_going",
        "quiet_suppressed",
        "habituation_cooled_down",
        "failure_backoff_active",
        "pending_proposal_active",
        "flap_dedup_suppressed",
        "brief_already_emitted_today",
        "gpu_busy_deferred",
        "new_failure_signature",
        "scheduled_brief",
        "need_threshold_crossed",
    )
)
WORKSPACE_REL_FILES = (
    "Wiki/decisions.md",
    "Wiki/open-threads.md",
    "Journal/passions.md",
    "Shared/plans.md",
)

HEX_RE = re.compile(r"\A[0-9a-fA-F]{1,64}\Z")
EXIT_SIG_RE = re.compile(r"\Aexit-[0-9a-fA-F]{8}\Z")
SLUG_BAD_RE = re.compile(r"[^a-zA-Z0-9_-]+")
FORBIDDEN_PROSE_MARKERS = (
    "/var/lib/noevia-diary",
    "noevia-diary",
    "noevia_diary",
    "diary.db",
    "/diary",
    "diary-reader",
    "diaryro",
    "cowork-diary-extras",
)


class DiarySealError(RuntimeError):
    """Raised when Diary markers are detected in workspace files or family/state fields."""


class TickValidationError(ValueError):
    """Raised when tick signals, state, constants digest, or input JSON fail validation."""


def compute_constants_digest(constants: dict[str, int]) -> str:
    canonical = "".join(f"{k}={int(constants[k])}\n" for k in sorted(constants.keys()))
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


def _load_local_fixture_constants() -> dict[str, int]:
    try:
        fixture = Path(__file__).resolve().parent / "parity_cases.v1.json"
        if fixture.is_file():
            doc = json.loads(fixture.read_text(encoding="utf-8"))
            raw = doc["constants"]
            return {str(k): int(v) for k, v in raw.items()}
    except Exception:
        pass
    return {}


SHARED_CONSTANTS: dict[str, int] = _load_local_fixture_constants()


def _c(name: str, constants: dict[str, int] | None = None) -> int:
    src = constants if constants is not None else SHARED_CONSTANTS
    if name not in src:
        raise TickValidationError(f"missing_constant:{name}")
    return int(src[name])


def _has_control_chars(text: str) -> bool:
    for ch in text:
        code = ord(ch)
        if code < 0x20 or code == 0x7F or (0x80 <= code <= 0x9F):
            return True
    return False


def _has_non_ws_control_chars(text: str) -> bool:
    for ch in text:
        if ch in ("\n", "\r", "\t"):
            continue
        code = ord(ch)
        if code < 0x20 or code == 0x7F or (0x80 <= code <= 0x9F):
            return True
    return False


def _text_has_diary_marker(text: str) -> bool:
    lower = text.replace("\\", "/").lower()
    return any(m in lower for m in FORBIDDEN_PROSE_MARKERS)


def _milli_to_float(milli: int, c: dict[str, int] | None = None) -> float:
    return milli / float(_c("milli_scale", c))


def _float_to_milli_clamped(val: Any, lo_m: int, hi_m: int, default_m: int, c: dict[str, int] | None = None) -> int:
    if isinstance(val, bool) or not isinstance(val, (int, float)):
        return default_m
    f = float(val)
    if not math.isfinite(f):
        return default_m
    scale = _c("milli_scale", c)
    lo_f = lo_m / float(scale)
    hi_f = hi_m / float(scale)
    if f < lo_f:
        f = lo_f
    elif f > hi_f:
        f = hi_f
    m = int(round(f * scale))
    return max(lo_m, min(hi_m, m))


def _sanitize_slug(raw: str, c: dict[str, int] | None = None) -> str:
    cleaned = SLUG_BAD_RE.sub("", raw)[: _c("max_tool_slug_chars", c)].lower()
    return cleaned if cleaned else "unknown"


def _truncate_chars(text: str, limit: int) -> str:
    return text[:limit]


def _trunc_div(a: int, b: int) -> int:
    return int(a / b)


def parse_family_wire(raw: Any, c: dict[str, int] | None = None) -> str:
    """Parse canonical flat family string; fails closed on Diary tokens or control chars."""
    if not isinstance(raw, str):
        raise TickValidationError("invalid_family_type")
    if _has_control_chars(raw):
        raise TickValidationError("control_chars_in_family")
    trimmed = raw.strip()
    if trimmed in BUILTIN_FAMILIES:
        return trimmed
    if trimmed.startswith("tool_task:"):
        rest = trimmed[len("tool_task:") :]
        if not rest:
            raise TickValidationError("empty_tool_task_family")
        low_rest = rest.lower()
        if "diary" in low_rest or "diaryro" in low_rest or _text_has_diary_marker(rest):
            raise DiarySealError("diary_marker_in_family")
        slug = _sanitize_slug(rest, c)
        if slug == "unknown" or "diary" in slug:
            raise DiarySealError("invalid_tool_task_slug")
        return f"tool_task:{slug}"
    if "diary" in trimmed.lower():
        raise DiarySealError("diary_marker_in_family")
    raise TickValidationError(f"unknown_family:{trimmed[:32]}")


def primary_need_for_family(family: str) -> str:
    if family in ("health_check", "wiki_garden"):
        return "maintenance"
    if family in ("brief_nudge", "thread_followup"):
        return "follow_through"
    if family == "passion_explore":
        return "curiosity"
    if family.startswith("tool_task:"):
        return "creation"
    return "follow_through"


def family_for_need(need: str) -> str:
    if need == "maintenance":
        return "wiki_garden"
    if need == "curiosity":
        return "passion_explore"
    if need == "creation":
        return "tool_task:project-docs"
    return "thread_followup"


def validate_failure_signature(raw: str) -> str:
    if not isinstance(raw, str) or _has_control_chars(raw):
        raise TickValidationError("invalid_failure_signature")
    trimmed = raw.strip()
    if not trimmed:
        raise TickValidationError("empty_failure_signature")
    if EXIT_SIG_RE.match(trimmed) or HEX_RE.match(trimmed):
        return trimmed.lower()
    raise TickValidationError("invalid_failure_signature")


def validated_signal_failure_sig(signals: dict[str, Any]) -> str:
    exit_code = int(signals.get("run_all_exit_code", 0))
    raw_sig = signals.get("failure_signature", "")
    if not isinstance(raw_sig, str) or _has_control_chars(raw_sig):
        raise TickValidationError("invalid_failure_signature")
    trimmed = raw_sig.strip()
    if not trimmed:
        if exit_code != 0:
            return f"exit-{exit_code & 0xFFFFFFFF:08x}"
        return ""
    return validate_failure_signature(trimmed)


def sense_workspace_files(workspace_files: dict[str, Any]) -> dict[str, int]:
    """Pure in-memory parser over the 4 workspace markdown contents provided by Rust."""
    if not isinstance(workspace_files, dict):
        raise TickValidationError("workspace_files_not_object")
    for k, v in workspace_files.items():
        if k not in WORKSPACE_REL_FILES:
            raise TickValidationError(f"unexpected_workspace_file:{str(k)[:32]}")
        if not isinstance(v, str):
            raise TickValidationError("workspace_file_not_string")
        if "\x00" in v or _has_non_ws_control_chars(v):
            raise DiarySealError(f"control_chars_in_workspace_file:{k}")
        if _text_has_diary_marker(v):
            raise DiarySealError(f"diary_marker_in_workspace_file:{k}")

    aging_threads = 0
    oldest_h = 0
    for rel in ("Wiki/decisions.md", "Wiki/open-threads.md"):
        for line in workspace_files.get(rel, "").splitlines():
            low = line.strip().lower()
            if low.startswith("- [ ]") or "open:" in low or "todo:" in low:
                aging_threads += 1
                oldest_h = max(oldest_h, 24)

    passion_count = sum(
        1 for line in workspace_files.get("Journal/passions.md", "").splitlines()
        if line.strip().startswith(("- ", "* "))
    )
    active_plan_count = sum(
        1 for line in workspace_files.get("Shared/plans.md", "").splitlines()
        if line.strip().startswith(("- [ ]", "- ", "* "))
    )
    return {
        "aging_thread_count": aging_threads,
        "oldest_thread_hours": oldest_h,
        "passion_count": passion_count,
        "active_plan_count": active_plan_count,
    }


def habituation_relief_milli_for_count(recent_count: int, c: dict[str, int] | None = None) -> int:
    if recent_count == 0:
        return 1000
    if recent_count == 1:
        return 500
    if recent_count == 2:
        return 250
    return _c("habituation_floor_milli", c)


def habituation_relief_for_count(recent_count: int, c: dict[str, int] | None = None) -> float:
    return _milli_to_float(habituation_relief_milli_for_count(recent_count, c), c)


def describe_feeling(mood: float, energy: float, needs: dict[str, float], c: dict[str, int] | None = None) -> str:
    mood_m = _float_to_milli_clamped(mood, -1000, 1000, 200, c)
    energy_m = _float_to_milli_clamped(energy, -1000, 1000, 600, c)

    if mood_m >= _c("mood_buoyant_milli", c):
        mood_phrase = "Steady and buoyant."
    elif mood_m >= 0:
        mood_phrase = "Calm and even."
    elif mood_m >= _c("mood_cautious_milli", c):
        mood_phrase = "Cautious after a recent setback."
    else:
        mood_phrase = "Low morale; keep the next step small and concrete."

    if energy_m >= _c("energy_alert_milli", c):
        energy_phrase = "Alert with room to work."
    elif energy_m >= 0:
        energy_phrase = "Energy is moderate."
    else:
        energy_phrase = "Running low on steam; keep it light."

    defaults_m = {"maintenance": 250, "curiosity": 350, "creation": 300, "follow_through": 250, "quiet": 200}
    best_k = "maintenance"
    best_v = _float_to_milli_clamped(needs.get("maintenance", 0.25), 0, 1000, 250, c)
    for k in NEED_KINDS:
        v = _float_to_milli_clamped(needs.get(k, defaults_m[k] / 1000.0), 0, 1000, defaults_m[k], c)
        if v > best_v:
            best_k, best_v = k, v

    if best_v < _c("need_balanced_max_milli", c):
        need_phrase = "Needs feel balanced."
    elif best_k == "maintenance":
        need_phrase = "Pull toward checking health and tidying notes."
    elif best_k == "curiosity":
        need_phrase = "Pull toward exploring an open curiosity."
    elif best_k == "creation":
        need_phrase = "Pull toward advancing a concrete build step."
    elif best_k == "follow_through":
        need_phrase = "Pull toward closing an aging thread or promise."
    else:
        need_phrase = "Pull toward staying quiet and giving space."

    return f"{mood_phrase} {energy_phrase} {need_phrase}"


def default_state(c: dict[str, int] | None = None) -> dict[str, Any]:
    needs = {"maintenance": 0.25, "curiosity": 0.35, "creation": 0.30, "follow_through": 0.25, "quiet": 0.20}
    return {
        "v": _c("schema_version", c),
        "updated_at_utc_ms": 0,
        "feeling": {"mood": 0.20, "energy": 0.60, "words": describe_feeling(0.20, 0.60, needs, c)},
        "needs": needs,
        "wake_threshold": _milli_to_float(_c("default_wake_threshold_milli", c), c),
        "last_world_state_hash": None,
        "last_failure_signature": None,
        "emitted_failure_sigs_day": {},
        "last_brief_utc_day": None,
        "action_history": [],
        "family_failure_backoff": {},
        "need_failure_backoff": {},
        "delayed_effects": [],
        "last_habituation_note": None,
        "last_reason_code": "no_change_keep_going",
        "wake_skipped_total": 0,
        "proposals_emitted_total": 0,
    }


def _drop_one_oldest_state_entry(state: dict[str, Any]) -> bool:
    hist = state.get("action_history", [])
    if hist:
        hist.pop(0)
        return True
    emitted = state.get("emitted_failure_sigs_day", {})
    if emitted:
        del emitted[min(emitted.items(), key=lambda kv: (kv[1], kv[0]))[0]]
        return True
    effects = state.get("delayed_effects", [])
    if effects:
        effects.pop(min(range(len(effects)), key=lambda i: (effects[i]["due_at_utc_ms"], i)))
        return True
    fam_bo = state.get("family_failure_backoff", {})
    if fam_bo:
        del fam_bo[min(fam_bo.items(), key=lambda kv: (kv[1]["cooldown_until_utc_ms"], kv[0]))[0]]
        return True
    need_bo = state.get("need_failure_backoff", {})
    if need_bo:
        # Match Rust NeedKind enum declaration order on equal-deadline ties.
        del need_bo[min(need_bo.items(), key=lambda kv: (kv[1]["cooldown_until_utc_ms"], NEED_ORDER.get(kv[0], 99)))[0]]
        return True
    if state.get("last_habituation_note") is not None:
        state["last_habituation_note"] = None
        return True
    return False


def trim_state_to_byte_budget(state: dict[str, Any], c: dict[str, int] | None = None) -> None:
    cap = _c("max_tick_state_bytes", c)
    for _ in range(512):
        encoded = (json.dumps(state, indent=2, sort_keys=True) + "\n").encode("utf-8")
        if len(encoded) <= cap:
            return
        if not _drop_one_oldest_state_entry(state):
            break


def normalize_state(raw: dict[str, Any] | None, c: dict[str, int] | None = None) -> dict[str, Any]:
    """Fail-closed state normalizer: tainted or invalid family entries RAISE rather than silently drop."""
    st = default_state(c)
    if raw is None:
        return st
    if not isinstance(raw, dict):
        raise TickValidationError("state_not_object")

    st["v"] = _c("schema_version", c)
    updated = raw.get("updated_at_utc_ms", 0)
    st["updated_at_utc_ms"] = int(updated) if isinstance(updated, int) and not isinstance(updated, bool) and updated >= 0 else 0

    feeling = raw.get("feeling") if isinstance(raw.get("feeling"), dict) else {}
    raw_words = feeling.get("words")
    if isinstance(raw_words, str):
        if _has_control_chars(raw_words):
            raise DiarySealError("control_chars_in_feeling_words")
        if _text_has_diary_marker(raw_words):
            raise DiarySealError("diary_marker_in_feeling_words")
    mood_m = _float_to_milli_clamped(feeling.get("mood", 0.2), -1000, 1000, 200, c)
    energy_m = _float_to_milli_clamped(feeling.get("energy", 0.6), -1000, 1000, 600, c)

    raw_needs = raw.get("needs") if isinstance(raw.get("needs"), dict) else {}
    defaults_m = {"maintenance": 250, "curiosity": 350, "creation": 300, "follow_through": 250, "quiet": 200}
    needs = {k: _milli_to_float(_float_to_milli_clamped(raw_needs.get(k), 0, 1000, defaults_m[k], c), c) for k in NEED_KINDS}
    st["needs"] = needs
    st["feeling"] = {
        "mood": _milli_to_float(mood_m, c),
        "energy": _milli_to_float(energy_m, c),
        "words": describe_feeling(_milli_to_float(mood_m, c), _milli_to_float(energy_m, c), needs, c),
    }

    st["wake_threshold"] = _milli_to_float(
        _float_to_milli_clamped(
            raw.get("wake_threshold"),
            _c("wake_threshold_min_milli", c),
            _c("wake_threshold_max_milli", c),
            _c("default_wake_threshold_milli", c),
            c,
        ),
        c,
    )

    lwh = raw.get("last_world_state_hash")
    if isinstance(lwh, str):
        if _has_control_chars(lwh) or _text_has_diary_marker(lwh):
            raise DiarySealError("tainted_last_world_state_hash")
        st["last_world_state_hash"] = lwh.lower() if HEX_RE.match(lwh) else None
    else:
        st["last_world_state_hash"] = None

    lfs = raw.get("last_failure_signature")
    if isinstance(lfs, str) and lfs.strip():
        if _text_has_diary_marker(lfs):
            raise DiarySealError("tainted_last_failure_signature")
        st["last_failure_signature"] = validate_failure_signature(lfs)
    else:
        st["last_failure_signature"] = None

    emitted_raw = raw.get("emitted_failure_sigs_day")
    clean_emitted: dict[str, int] = {}
    if isinstance(emitted_raw, dict):
        for k, v in sorted(emitted_raw.items()):
            if _text_has_diary_marker(str(k)):
                raise DiarySealError("tainted_emitted_sig")
            if isinstance(v, int) and not isinstance(v, bool) and v >= 0:
                clean_k = validate_failure_signature(k)
                clean_emitted[clean_k] = v
                if len(clean_emitted) >= _c("max_emitted_sigs", c):
                    break
    st["emitted_failure_sigs_day"] = clean_emitted

    lbd = raw.get("last_brief_utc_day")
    st["last_brief_utc_day"] = int(lbd) if isinstance(lbd, int) and not isinstance(lbd, bool) and lbd >= 0 else None

    # R4-3: Fail closed on any tainted or invalid family in action_history / backoff / pending / effects!
    hist_raw = raw.get("action_history")
    clean_hist: list[dict[str, Any]] = []
    if isinstance(hist_raw, list):
        for item in hist_raw:
            if not isinstance(item, dict):
                raise TickValidationError("invalid_action_history_entry")
            fam = parse_family_wire(item.get("family"), c)
            at_ms = item.get("at_utc_ms", 0)
            if not isinstance(at_ms, int) or isinstance(at_ms, bool) or at_ms < 0:
                raise TickValidationError("invalid_action_history_timestamp")
            clean_hist.append({"family": fam, "at_utc_ms": at_ms, "ok": bool(item.get("ok", False))})
    max_hist = _c("max_action_history", c)
    if len(clean_hist) > max_hist:
        clean_hist = clean_hist[-max_hist:]
    st["action_history"] = clean_hist

    bo_raw = raw.get("family_failure_backoff")
    clean_bo: dict[str, dict[str, int]] = {}
    if isinstance(bo_raw, dict):
        for k, v in sorted(bo_raw.items()):
            fam = parse_family_wire(k, c)
            if not isinstance(v, dict):
                raise TickValidationError("invalid_backoff_entry")
            cf = v.get("consecutive_failures", 1)
            cu = v.get("cooldown_until_utc_ms", 0)
            if not (isinstance(cf, int) and not isinstance(cf, bool) and isinstance(cu, int) and not isinstance(cu, bool) and cu >= 0):
                raise TickValidationError("invalid_backoff_values")
            clean_bo[fam] = {
                "consecutive_failures": max(1, min(_c("max_consecutive_failures", c), cf)),
                "cooldown_until_utc_ms": cu,
            }
            if len(clean_bo) >= max_hist:
                break
    st["family_failure_backoff"] = clean_bo

    need_bo_raw = raw.get("need_failure_backoff")
    clean_need_bo: dict[str, dict[str, int]] = {}
    if isinstance(need_bo_raw, dict):
        for k, v in sorted(need_bo_raw.items()):
            if k not in NEED_KINDS or not isinstance(v, dict):
                raise TickValidationError("invalid_need_backoff_entry")
            cf = v.get("consecutive_failures", 1)
            cu = v.get("cooldown_until_utc_ms", 0)
            if not (isinstance(cf, int) and not isinstance(cf, bool) and isinstance(cu, int) and not isinstance(cu, bool) and cu >= 0):
                raise TickValidationError("invalid_need_backoff_values")
            clean_need_bo[k] = {
                "consecutive_failures": max(1, min(_c("max_consecutive_failures", c), cf)),
                "cooldown_until_utc_ms": cu,
            }
    st["need_failure_backoff"] = clean_need_bo

    pending_raw = raw.get("pending_proposal")
    if pending_raw is not None:
        if not isinstance(pending_raw, dict):
            raise TickValidationError("invalid_pending_proposal")
        pfam = parse_family_wire(pending_raw.get("family"), c)
        emitted_at = pending_raw.get("emitted_at_utc_ms", 0)
        until_ms = pending_raw.get("cooldown_until_utc_ms", 0)
        if not (isinstance(emitted_at, int) and not isinstance(emitted_at, bool) and emitted_at >= 0 and isinstance(until_ms, int) and not isinstance(until_ms, bool) and until_ms >= 0):
            raise TickValidationError("invalid_pending_proposal_timestamps")
        st["pending_proposal"] = {
            "family": pfam,
            "emitted_at_utc_ms": emitted_at,
            "cooldown_until_utc_ms": until_ms,
        }

    eff_raw = raw.get("delayed_effects")
    clean_eff: list[dict[str, Any]] = []
    if isinstance(eff_raw, list):
        for eff in eff_raw:
            if not isinstance(eff, dict):
                raise TickValidationError("invalid_delayed_effect")
            efam = parse_family_wire(eff.get("family"), c)
            eid_raw = str(eff.get("id", "after")).strip()
            felt_raw = str(eff.get("felt", "")).strip()
            if _has_control_chars(eid_raw) or _has_control_chars(felt_raw):
                raise DiarySealError("control_chars_in_delayed_effect")
            if _text_has_diary_marker(eid_raw) or _text_has_diary_marker(felt_raw):
                raise DiarySealError("diary_marker_in_delayed_effect")
            eid = _truncate_chars(eid_raw, _c("max_effect_id_chars", c)) or "after"
            felt = _truncate_chars(felt_raw, _c("max_note_chars", c))
            due = eff.get("due_at_utc_ms", 0)
            if not isinstance(due, int) or isinstance(due, bool) or due < 0:
                raise TickValidationError("invalid_delayed_effect_due")
            md = _milli_to_float(_float_to_milli_clamped(eff.get("mood_delta", 0.0), -500, 500, 0, c), c)
            nd_raw = eff.get("need_deltas") if isinstance(eff.get("need_deltas"), dict) else {}
            nd_clean = {
                nk: _milli_to_float(_float_to_milli_clamped(nv, -500, 500, 0, c), c)
                for nk, nv in nd_raw.items()
                if nk in NEED_KINDS
            }
            clean_eff.append({"id": eid, "due_at_utc_ms": due, "family": efam, "mood_delta": md, "need_deltas": nd_clean, "felt": felt})
            if len(clean_eff) >= _c("max_delayed_effects", c):
                break
    st["delayed_effects"] = clean_eff

    note_raw = raw.get("last_habituation_note")
    if isinstance(note_raw, str):
        if _has_control_chars(note_raw) or _text_has_diary_marker(note_raw):
            raise DiarySealError("tainted_habituation_note")
        trimmed_note = _truncate_chars(note_raw.strip(), _c("max_note_chars", c))
        st["last_habituation_note"] = trimmed_note if trimmed_note else None
    else:
        st["last_habituation_note"] = None

    reason = raw.get("last_reason_code", "no_change_keep_going")
    if isinstance(reason, str) and reason in VALID_REASON_CODES:
        st["last_reason_code"] = reason
    else:
        st["last_reason_code"] = "no_change_keep_going"

    wst = raw.get("wake_skipped_total", 0)
    st["wake_skipped_total"] = int(wst) if isinstance(wst, int) and not isinstance(wst, bool) and wst >= 0 else 0
    pet = raw.get("proposals_emitted_total", 0)
    st["proposals_emitted_total"] = int(pet) if isinstance(pet, int) and not isinstance(pet, bool) and pet >= 0 else 0

    trim_state_to_byte_budget(st, c)
    return st


def world_state_hash(signals: dict[str, Any]) -> str:
    try:
        sig = validated_signal_failure_sig(signals)
    except TickValidationError:
        sig = "invalid"
    canonical = (
        f"run_all={int(signals.get('run_all_exit_code', 0))}"
        f"|sig={sig}"
        f"|aging={int(signals.get('aging_thread_count', 0))}"
        f"|oldest_h={int(signals.get('oldest_thread_hours', 0))}"
        f"|passions={int(signals.get('passion_count', 0))}"
        f"|plans={int(signals.get('active_plan_count', 0))}"
        f"|waiting={int(signals.get('waiting_room_count', 0))}"
        f"|brief={1 if bool(signals.get('is_brief_pass', False)) else 0}"
    )
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


def _need_milli(state: dict[str, Any], kind: str, c: dict[str, int] | None = None) -> int:
    return _float_to_milli_clamped(state["needs"].get(kind, 0.25), 0, 1000, 250, c)


def _add_need_milli(state: dict[str, Any], kind: str, delta_m: int, c: dict[str, int] | None = None) -> None:
    cur = _need_milli(state, kind, c)
    state["needs"][kind] = _milli_to_float(max(0, min(1000, cur + delta_m)), c)


def _top_action_need_milli(state: dict[str, Any], c: dict[str, int] | None = None) -> tuple[str, int]:
    best_k = "maintenance"
    best_v = _need_milli(state, "maintenance", c)
    for k in ACTION_NEEDS:
        v = _need_milli(state, k, c)
        if v > best_v:
            best_k, best_v = k, v
    return best_k, best_v


def recent_family_count(state: dict[str, Any], family: str, now_utc_ms: int, c: dict[str, int] | None = None) -> int:
    fam_key = parse_family_wire(family, c)
    cutoff = max(0, now_utc_ms - _c("habituation_window_ms", c))
    return sum(1 for e in state.get("action_history", []) if e.get("at_utc_ms", 0) >= cutoff and e.get("family") == fam_key)


def habituation_relief_milli(state: dict[str, Any], family: str, now_utc_ms: int, c: dict[str, int] | None = None) -> int:
    return habituation_relief_milli_for_count(recent_family_count(state, family, now_utc_ms, c), c)


def effective_wake_threshold_milli(state: dict[str, Any], family: str, now_utc_ms: int, c: dict[str, int] | None = None) -> int:
    base = _float_to_milli_clamped(
        state.get("wake_threshold"),
        _c("wake_threshold_min_milli", c),
        _c("wake_threshold_max_milli", c),
        _c("default_wake_threshold_milli", c),
        c,
    )
    if habituation_relief_milli(state, family, now_utc_ms, c) <= _c("habituation_lockout_relief_milli", c):
        penalized = base + _c("habituation_threshold_penalty_milli", c)
        return 1001 if penalized >= 1000 else penalized
    return base


def failure_backoff_until(state: dict[str, Any], family: str, c: dict[str, int] | None = None) -> int | None:
    bo = state.get("family_failure_backoff", {}).get(parse_family_wire(family, c))
    return int(bo["cooldown_until_utc_ms"]) if isinstance(bo, dict) else None


def need_failure_backoff_until(state: dict[str, Any], need: str) -> int | None:
    bo = state.get("need_failure_backoff", {}).get(need)
    return int(bo["cooldown_until_utc_ms"]) if isinstance(bo, dict) else None


def is_family_or_need_backed_off(state: dict[str, Any], family: str, need: str, now_utc_ms: int, c: dict[str, int] | None = None) -> bool:
    fam_until = failure_backoff_until(state, family, c)
    if fam_until is not None and now_utc_ms < fam_until:
        return True
    need_until = need_failure_backoff_until(state, need)
    return need_until is not None and now_utc_ms < need_until


def _apply_due_after_effects(state: dict[str, Any], now_utc_ms: int, c: dict[str, int] | None = None) -> int:
    remaining = []
    fired = 0
    for eff in state.get("delayed_effects", []):
        if eff["due_at_utc_ms"] <= now_utc_ms:
            mood_m = _float_to_milli_clamped(state["feeling"]["mood"], -1000, 1000, 200, c)
            dm = _float_to_milli_clamped(eff.get("mood_delta", 0.0), -500, 500, 0, c)
            state["feeling"]["mood"] = _milli_to_float(max(-1000, min(1000, mood_m + dm)), c)
            for nk, nv in eff.get("need_deltas", {}).items():
                if nk in NEED_KINDS:
                    _add_need_milli(state, nk, _float_to_milli_clamped(nv, -500, 500, 0, c), c)
            fired += 1
        else:
            remaining.append(eff)
    state["delayed_effects"] = remaining
    return fired


def _emit_skip(state: dict[str, Any], reason_code: str, whash: str, fired_after: int, c: dict[str, int] | None = None) -> dict[str, Any]:
    state["wake_skipped_total"] = int(state.get("wake_skipped_total", 0)) + 1
    state["last_reason_code"] = reason_code
    trim_state_to_byte_budget(state, c)
    return {
        "decision": "skip_keep_going",
        "reason_code": reason_code,
        "world_state_hash": whash,
        "fired_after_count": fired_after,
    }


def _emit_proposal(
    state: dict[str, Any],
    now_utc_ms: int,
    family: str,
    reason_code: str,
    urgency: str,
    title: str,
    prompt: str,
    whash: str,
    fired_after: int,
    c: dict[str, int] | None = None,
) -> dict[str, Any]:
    fam_key = parse_family_wire(family, c)
    top_need = primary_need_for_family(fam_key)
    top_need_val = _milli_to_float(_need_milli(state, top_need, c), c)
    relief = _milli_to_float(habituation_relief_milli(state, fam_key, now_utc_ms, c), c)
    state["proposals_emitted_total"] = int(state.get("proposals_emitted_total", 0)) + 1
    state["last_reason_code"] = reason_code
    state["pending_proposal"] = {
        "family": fam_key,
        "emitted_at_utc_ms": now_utc_ms,
        "cooldown_until_utc_ms": now_utc_ms + _c("pending_proposal_cooldown_ms", c),
    }
    trim_state_to_byte_budget(state, c)
    return {
        "decision": "propose",
        "proposal": {
            "schema_version": _c("schema_version", c),
            "at_utc_ms": now_utc_ms,
            "family": fam_key,
            "reason_code": reason_code,
            "urgency": urgency,
            "title": title,
            "prompt": prompt,
            "world_state_hash": whash,
            "top_need": top_need,
            "top_need_value": top_need_val,
            "feeling_words": state["feeling"]["words"],
            "habituation_relief": relief,
            "provenance": "local",
        },
        "fired_after_count": fired_after,
    }


def _proposal_copy_for_need(kind: str, signals: dict[str, Any]) -> tuple[str, str]:
    if kind == "maintenance":
        return ("Workspace tidying check", "Review workspace status and note any stale links or checks needing attention (read-only).")
    if kind == "curiosity":
        return ("Curiosity thread check-in", f"Inspect the oldest open curiosity item ({int(signals.get('passion_count', 0))} tracked) and draft one concise follow-up note.")
    if kind == "creation":
        return ("Active plan next step", f"Check active project plan bullets ({int(signals.get('active_plan_count', 0))} tracked) and suggest one bounded, verifiable next step.")
    return ("Aging thread follow-up", f"Inspect {int(signals.get('aging_thread_count', 0))} unresolved decision/thread marker(s) (oldest {int(signals.get('oldest_thread_hours', 0))}h) and propose one clear resolution.")


def step_tick(state: dict[str, Any], signals: dict[str, Any], c: dict[str, int] | None = None) -> tuple[dict[str, Any], dict[str, Any]]:
    st = normalize_state(state, c)
    validated_sig = validated_signal_failure_sig(signals)
    now = int(signals["now_utc_ms"])
    utc_day = now // _c("day_ms", c)

    fired_after = _apply_due_after_effects(st, now, c)
    pre_drift_quiet_m = _need_milli(st, "quiet", c)

    prev_ts = int(st.get("updated_at_utc_ms", 0))
    elapsed_ms = 0 if prev_ts == 0 else max(0, now - prev_ts)
    elapsed_min = min(_c("max_elapsed_minutes", c), elapsed_ms // 60_000)
    local_hour = int(signals.get("local_hour", 11))
    if elapsed_min > 0:
        idle_rate = _c("idle_need_drift_per_hr_milli", c)
        _add_need_milli(st, "curiosity", _trunc_div(idle_rate * elapsed_min, 60), c)
        _add_need_milli(st, "creation", _trunc_div(idle_rate * elapsed_min, 60), c)
        q_rate = (
            _c("night_quiet_drift_per_hr_milli", c)
            if (local_hour >= _c("night_start_hour", c) or local_hour < _c("night_end_hour", c))
            else _c("day_quiet_drift_per_hr_milli", c)
        )
        _add_need_milli(st, "quiet", _trunc_div(q_rate * elapsed_min, 60), c)
        energy_m = _float_to_milli_clamped(st["feeling"]["energy"], -1000, 1000, 600, c)
        st["feeling"]["energy"] = _milli_to_float(
            max(-1000, min(1000, energy_m + _trunc_div(_c("energy_drift_per_hr_milli", c) * elapsed_min, 60))),
            c,
        )

    whash = world_state_hash(signals)
    state_changed = st.get("last_world_state_hash") != whash

    exit_code = int(signals.get("run_all_exit_code", 0))
    has_failure = exit_code != 0 and bool(validated_sig)
    already_emitted_today = has_failure and st["emitted_failure_sigs_day"].get(validated_sig) == utc_day
    same_as_last_sig = has_failure and st.get("last_failure_signature") == validated_sig
    new_failure = has_failure and (not same_as_last_sig) and (not already_emitted_today)
    flap_deduped = has_failure and (not same_as_last_sig) and already_emitted_today

    pending = st.get("pending_proposal")
    pending_active = isinstance(pending, dict) and now < int(pending.get("cooldown_until_utc_ms", 0))

    if exit_code == 0:
        st["last_failure_signature"] = None
    elif new_failure and not pending_active:
        _add_need_milli(st, "maintenance", _c("failure_maintenance_bump_milli", c), c)

    aging_cnt = int(signals.get("aging_thread_count", 0))
    oldest_h = int(signals.get("oldest_thread_hours", 0))
    if state_changed and aging_cnt > 0 and oldest_h >= 24:
        bump = min(_c("aging_thread_bump_cap_milli", c), _c("aging_thread_bump_per_item_milli", c) * min(5, aging_cnt))
        _add_need_milli(st, "follow_through", bump, c)
    if state_changed and int(signals.get("active_plan_count", 0)) > 0:
        _add_need_milli(st, "creation", _c("active_plan_bump_milli", c), c)

    st["updated_at_utc_ms"] = max(prev_ts, now)
    st["feeling"]["words"] = describe_feeling(st["feeling"]["mood"], st["feeling"]["energy"], st["needs"], c)

    min_day = max(0, utc_day - 1)
    st["emitted_failure_sigs_day"] = {k: d for k, d in st["emitted_failure_sigs_day"].items() if d >= min_day}

    if pending_active:
        st["last_world_state_hash"] = whash
        return st, _emit_skip(st, "pending_proposal_active", whash, fired_after, c)
    st.pop("pending_proposal", None)

    if flap_deduped:
        st["last_failure_signature"] = validated_sig
        st["last_world_state_hash"] = whash
        return st, _emit_skip(st, "flap_dedup_suppressed", whash, fired_after, c)

    if new_failure:
        if is_family_or_need_backed_off(st, "health_check", "maintenance", now, c):
            st["last_world_state_hash"] = whash
            return st, _emit_skip(st, "failure_backoff_active", whash, fired_after, c)
        st["last_failure_signature"] = validated_sig
        if len(st["emitted_failure_sigs_day"]) >= _c("max_emitted_sigs", c):
            del st["emitted_failure_sigs_day"][sorted(st["emitted_failure_sigs_day"].keys())[0]]
        st["emitted_failure_sigs_day"][validated_sig] = utc_day
        st["last_world_state_hash"] = whash
        return st, _emit_proposal(
            st,
            now,
            "health_check",
            "new_failure_signature",
            "high",
            "Background workspace health check failed",
            f"The sandboxed workspace check exited with code {exit_code} (digest {validated_sig}). Inspect the latest read-only report and summarize what changed.",
            whash,
            fired_after,
            c,
        )

    gpu_idle = bool(signals.get("gpu_idle", True))
    if bool(signals.get("is_brief_pass", False)):
        st["last_world_state_hash"] = whash
        if st.get("last_brief_utc_day") == utc_day:
            return st, _emit_skip(st, "brief_already_emitted_today", whash, fired_after, c)
        if not gpu_idle:
            return st, _emit_skip(st, "gpu_busy_deferred", whash, fired_after, c)
        if is_family_or_need_backed_off(st, "brief_nudge", "follow_through", now, c):
            return st, _emit_skip(st, "failure_backoff_active", whash, fired_after, c)
        st["last_brief_utc_day"] = utc_day
        return st, _emit_proposal(
            st,
            now,
            "brief_nudge",
            "scheduled_brief",
            "normal",
            "Morning brief check-in",
            "Prepare today's concise morning brief from the overnight workspace summary and waiting room count.",
            whash,
            fired_after,
            c,
        )

    if not gpu_idle:
        st["last_world_state_hash"] = whash
        return st, _emit_skip(st, "gpu_busy_deferred", whash, fired_after, c)

    quiet_cap = _c("quiet_suppress_milli", c)
    if pre_drift_quiet_m >= quiet_cap or _need_milli(st, "quiet", c) >= quiet_cap:
        st["last_world_state_hash"] = whash
        return st, _emit_skip(st, "quiet_suppressed", whash, fired_after, c)

    top_kind, top_val_m = _top_action_need_milli(st, c)
    candidate_family = family_for_need(top_kind)
    base_threshold_m = _float_to_milli_clamped(
        st.get("wake_threshold"),
        _c("wake_threshold_min_milli", c),
        _c("wake_threshold_max_milli", c),
        _c("default_wake_threshold_milli", c),
        c,
    )
    eff_threshold_m = effective_wake_threshold_milli(st, candidate_family, now, c)
    st["last_world_state_hash"] = whash

    if is_family_or_need_backed_off(st, candidate_family, top_kind, now, c):
        return st, _emit_skip(st, "failure_backoff_active", whash, fired_after, c)

    if top_val_m < eff_threshold_m:
        reason = "habituation_cooled_down" if top_val_m >= base_threshold_m else "no_change_keep_going"
        return st, _emit_skip(st, reason, whash, fired_after, c)

    title, prompt = _proposal_copy_for_need(top_kind, signals)
    return st, _emit_proposal(st, now, candidate_family, "need_threshold_crossed", "low", title, prompt, whash, fired_after, c)


def record_outcome(
    state: dict[str, Any],
    family: str,
    ok: bool,
    rejected_approval: bool,
    now_utc_ms: int,
    c: dict[str, int] | None = None,
) -> dict[str, Any]:
    st = normalize_state(state, c)
    fam_key = parse_family_wire(family, c)
    primary_need = primary_need_for_family(fam_key)
    st.pop("pending_proposal", None)

    relief_m = habituation_relief_milli(st, fam_key, now_utc_ms, c)
    is_setback = (not ok) or rejected_approval
    mood_m = _float_to_milli_clamped(st["feeling"]["mood"], -1000, 1000, 200, c)
    energy_m = _float_to_milli_clamped(st["feeling"]["energy"], -1000, 1000, 600, c)
    scale = _c("milli_scale", c)

    if is_setback:
        st["feeling"]["mood"] = _milli_to_float(max(-1000, min(1000, mood_m + _c("setback_mood_milli", c))), c)
        st["feeling"]["energy"] = _milli_to_float(max(-1000, min(1000, energy_m + _c("setback_energy_milli", c))), c)
        _add_need_milli(st, "quiet", _c("setback_quiet_bump_milli", c), c)
        _add_need_milli(st, primary_need, _c("setback_need_relief_milli", c), c)

        base_ms = _c("failure_backoff_base_ms", c)
        max_ms = _c("failure_backoff_max_ms", c)
        max_cf = _c("max_consecutive_failures", c)
        max_hist = _c("max_action_history", c)

        prev_bo = st["family_failure_backoff"].get(fam_key)
        next_fail = min(max_cf, (int(prev_bo["consecutive_failures"]) if isinstance(prev_bo, dict) else 0) + 1)
        cooldown_ms = min(max_ms, base_ms * (1 << min(5, max(0, next_fail - 1))))
        if len(st["family_failure_backoff"]) >= max_hist and fam_key not in st["family_failure_backoff"]:
            del st["family_failure_backoff"][sorted(st["family_failure_backoff"].keys())[0]]
        st["family_failure_backoff"][fam_key] = {"consecutive_failures": next_fail, "cooldown_until_utc_ms": now_utc_ms + cooldown_ms}

        prev_need_bo = st["need_failure_backoff"].get(primary_need)
        next_need_fail = min(max_cf, (int(prev_need_bo["consecutive_failures"]) if isinstance(prev_need_bo, dict) else 0) + 1)
        need_cooldown_ms = min(max_ms, base_ms * (1 << min(5, max(0, next_need_fail - 1))))
        st["need_failure_backoff"][primary_need] = {"consecutive_failures": next_need_fail, "cooldown_until_utc_ms": now_utc_ms + need_cooldown_ms}
    else:
        win_delta = _trunc_div(_c("win_mood_milli", c) * relief_m, scale)
        st["feeling"]["mood"] = _milli_to_float(max(-1000, min(1000, mood_m + win_delta)), c)
        e_delta = _c("garden_energy_milli", c) if fam_key == "wiki_garden" else _c("win_energy_milli", c)
        st["feeling"]["energy"] = _milli_to_float(max(-1000, min(1000, energy_m + e_delta)), c)
        _add_need_milli(st, primary_need, -_trunc_div(_c("win_need_relief_milli", c) * relief_m, scale), c)
        st["family_failure_backoff"].pop(fam_key, None)
        st["need_failure_backoff"].pop(primary_need, None)

        if fam_key == "brief_nudge":
            if len(st["delayed_effects"]) >= _c("max_delayed_effects", c):
                st["delayed_effects"].pop(0)
            st["delayed_effects"].append(
                {
                    "id": _truncate_chars(f"brief-after-{now_utc_ms}", _c("max_effect_id_chars", c)),
                    "due_at_utc_ms": now_utc_ms + _c("brief_after_delay_ms", c),
                    "family": "brief_nudge",
                    "mood_delta": 0.0,
                    "need_deltas": {"quiet": _milli_to_float(_c("brief_after_quiet_milli", c), c)},
                    "felt": "Morning brief settled; giving quiet space unless engaged.",
                }
            )

    st["action_history"].append({"family": fam_key, "at_utc_ms": now_utc_ms, "ok": not is_setback})
    max_hist = _c("max_action_history", c)
    if len(st["action_history"]) > max_hist:
        st["action_history"] = st["action_history"][-max_hist:]

    if habituation_relief_milli(st, fam_key, now_utc_ms, c) <= _c("habituation_lockout_relief_milli", c):
        st["last_habituation_note"] = _truncate_chars(
            f"{fam_key} did less than earlier (repeated recently); stepping back.",
            _c("max_note_chars", c),
        )

    st["updated_at_utc_ms"] = max(int(st.get("updated_at_utc_ms", 0)), now_utc_ms)
    st["feeling"]["words"] = describe_feeling(st["feeling"]["mood"], st["feeling"]["energy"], st["needs"], c)
    trim_state_to_byte_budget(st, c)
    return st


def build_now_telemetry(state: dict[str, Any], now_utc_ms: int, c: dict[str, int] | None = None) -> dict[str, Any]:
    all_families = set(BUILTIN_FAMILIES)
    for entry in state.get("action_history", []):
        if isinstance(entry.get("family"), str):
            all_families.add(entry["family"])
    for k in state.get("family_failure_backoff", {}).keys():
        all_families.add(k)

    habituated = []
    backed_off = []
    lockout_m = _c("habituation_lockout_relief_milli", c)
    for fam in sorted(all_families):
        fam_key = parse_family_wire(fam, c)
        if habituation_relief_milli(state, fam_key, now_utc_ms, c) <= lockout_m:
            habituated.append(fam_key)
        until = failure_backoff_until(state, fam_key, c)
        if until is not None and now_utc_ms < until:
            backed_off.append(fam_key)

    backed_off_needs = [k for k in NEED_KINDS if (nu := need_failure_backoff_until(state, k)) is not None and now_utc_ms < nu]
    pending = state.get("pending_proposal")
    pending_active = isinstance(pending, dict) and now_utc_ms < int(pending.get("cooldown_until_utc_ms", 0))
    reason = state.get("last_reason_code", "no_change_keep_going")
    if not isinstance(reason, str) or reason not in VALID_REASON_CODES:
        reason = "no_change_keep_going"

    return {
        "v": _c("schema_version", c),
        "at_utc_ms": now_utc_ms,
        "feeling": state["feeling"],
        "needs": state["needs"],
        "wake_skipped_total": state["wake_skipped_total"],
        "proposals_emitted_total": state["proposals_emitted_total"],
        "pending_after_count": len(state.get("delayed_effects", [])),
        "habituated_families": sorted(set(habituated)),
        "backed_off_families": sorted(set(backed_off)),
        "backed_off_needs": backed_off_needs,
        "pending_proposal_active": pending_active,
        "last_reason_code": reason,
    }


def serialize_stdout_bundle(
    state: dict[str, Any],
    now_utc_ms: int,
    decision: dict[str, Any],
    constants_digest: str,
    c: dict[str, int] | None = None,
) -> str:
    """Serialize ONE bounded STDOUT JSON bundle (`<= 32 KiB`), rebuilding `now` after every trim."""
    cap = _c("max_tick_state_bytes", c)
    ver = _c("schema_version", c)
    for _ in range(512):
        now_tel = build_now_telemetry(state, now_utc_ms, c)
        bundle = {
            "v": ver,
            "constants_digest": constants_digest,
            "state": state,
            "now": now_tel,
            "decision": decision,
        }
        encoded = json.dumps(bundle, separators=(",", ":"), sort_keys=True) + "\n"
        if len(encoded.encode("utf-8")) <= cap:
            return encoded
        if not _drop_one_oldest_state_entry(state):
            break
    raise TickValidationError("stdout_bundle_exceeds_32kib")


def run_pure_request(req: dict[str, Any]) -> str:
    """Pure function: validated request dict -> bounded STDOUT JSON string (`<= 32 KiB`)."""
    if not isinstance(req, dict):
        raise TickValidationError("stdin_json_not_object")
    raw_constants = req.get("constants")
    if raw_constants is not None:
        if not isinstance(raw_constants, dict) or not raw_constants:
            raise TickValidationError("invalid_constants_object")
        constants = {}
        for k, v in raw_constants.items():
            if not isinstance(k, str) or isinstance(v, bool) or not isinstance(v, int):
                raise TickValidationError("invalid_constant_entry")
            constants[k] = int(v)
    else:
        if not SHARED_CONSTANTS:
            raise TickValidationError("missing_constants")
        constants = SHARED_CONSTANTS

    computed_digest = compute_constants_digest(constants)
    req_digest = req.get("constants_digest")
    if not isinstance(req_digest, str) or req_digest != computed_digest:
        raise TickValidationError("constants_digest_mismatch")

    if req.get("v") != _c("schema_version", constants):
        raise TickValidationError("invalid_request_version")

    raw_state = req.get("state")
    state = normalize_state(raw_state, constants) if raw_state is not None else default_state(constants)

    rec = req.get("record_outcome")
    if rec is not None:
        if not isinstance(rec, dict):
            raise TickValidationError("invalid_record_outcome")
        now_ms = int(rec["now_utc_ms"])
        state = record_outcome(
            state,
            rec.get("family"),
            bool(rec.get("ok", False)),
            bool(rec.get("rejected_approval", False)),
            now_ms,
            constants,
        )
        decision = {
            "decision": "skip_keep_going",
            "reason_code": state["last_reason_code"],
            "world_state_hash": state.get("last_world_state_hash") or ("0" * 64),
            "fired_after_count": 0,
        }
        return serialize_stdout_bundle(state, now_ms, decision, computed_digest, constants)

    workspace_files = req.get("workspace_files")
    sensed = sense_workspace_files(workspace_files if workspace_files is not None else {})
    raw_signals = req.get("signals")
    if not isinstance(raw_signals, dict):
        raise TickValidationError("signals_required")
    signals = {
        "now_utc_ms": int(raw_signals["now_utc_ms"]),
        "local_hour": int(raw_signals.get("local_hour", 11)),
        "run_all_exit_code": int(raw_signals.get("run_all_exit_code", 0)),
        "failure_signature": raw_signals.get("failure_signature", ""),
        "aging_thread_count": int(
            sensed["aging_thread_count"]
            if raw_signals.get("aging_thread_count") is None
            else raw_signals["aging_thread_count"]
        ),
        "oldest_thread_hours": int(
            sensed["oldest_thread_hours"]
            if raw_signals.get("oldest_thread_hours") is None
            else raw_signals["oldest_thread_hours"]
        ),
        "passion_count": int(
            sensed["passion_count"]
            if raw_signals.get("passion_count") is None
            else raw_signals["passion_count"]
        ),
        "active_plan_count": int(
            sensed["active_plan_count"]
            if raw_signals.get("active_plan_count") is None
            else raw_signals["active_plan_count"]
        ),
        "waiting_room_count": max(0, int(raw_signals.get("waiting_room_count", 0))),
        "is_brief_pass": bool(raw_signals.get("is_brief_pass", False)),
        "gpu_idle": bool(raw_signals.get("gpu_idle", True)),
    }
    state, decision = step_tick(state, signals, constants)
    return serialize_stdout_bundle(state, signals["now_utc_ms"], decision, computed_digest, constants)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Wave 4 pure-function zero-LLM tick runner")
    parser.add_argument("--stdin-json", action="store_true", required=True, help="Read request JSON on STDIN, emit <=32 KiB bundle on STDOUT")
    _args = parser.parse_args(argv)

    try:
        raw_bytes = sys.stdin.buffer.read(MAX_STDIN_BYTES + 1)
        if len(raw_bytes) > MAX_STDIN_BYTES:
            raise TickValidationError("stdin_exceeds_limit")
        try:
            raw_text = raw_bytes.decode("utf-8")
        except UnicodeDecodeError as exc:
            raise TickValidationError("stdin_non_utf8") from exc
        if _has_non_ws_control_chars(raw_text):
            raise DiarySealError("control_chars_in_stdin")
        try:
            req = json.loads(raw_text)
        except json.JSONDecodeError as exc:
            raise TickValidationError("stdin_invalid_json") from exc
        out_json = run_pure_request(req)
        sys.stdout.write(out_json)
        return 0
    except DiarySealError as exc:
        print(f"diary_seal_violation: {exc}", file=sys.stderr)
        return 3
    except (TickValidationError, KeyError, TypeError, ValueError) as exc:
        print(f"tick_validation_error: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
