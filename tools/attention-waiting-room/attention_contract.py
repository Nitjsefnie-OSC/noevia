"""Wave 4 Mechanic 3: Attention Budget & Waiting Room — Shared Pure-Stdlib Contract.

Zero external deps, zero host filesystem mounts, pure stdin->stdout JSON CLI.
Mirrored 1-to-1 by `rs/crates/autorouter/src/attention.rs` with SHA-256 startup
constants digest parity (`attention_parity.json`).

Diary privacy enforcement stays strictly in canonical Rust matchers.
"""

from __future__ import annotations

import hashlib
import json
import math
import sys
from typing import Any

# Canonical shared constants (mirrored verbatim in rs/crates/autorouter/src/attention.rs).
# All float values are expressed in exact milli-units (integers) so JSON hashing is
# 100% cross-language deterministic without float formatting drift.
CONSTANTS: dict[str, int] = {
    "schema_version": 1,
    "base_max_load_milli": 6000,          # 6.0
    "fatigue_penalty_milli": 350,         # 0.35 -> 6.0 * (1 - 0.35) = 3.9
    "min_load_floor_milli": 1500,         # 1.5
    "admit_ratio_milli": 750,             # 0.75 (strict < 0.75)
    "default_max_promises": 4,
    "min_promises": 1,
    "max_promises_upper": 10,
    "weight_goal_milli": 1000,            # 1.0
    "weight_wip_milli": 600,              # 0.6
    "weight_question_milli": 500,         # 0.5
    "weight_want_milli": 400,             # 0.4
    "weight_promise_milli": 350,          # 0.35
    "default_max_proactive_per_day": 3,
    "min_proactive_per_day": 1,
    "max_proactive_per_day_upper": 24,
    "default_min_proactive_gap_secs": 7200,
    "min_proactive_gap_secs_lower": 60,
    "max_proactive_gap_secs_upper": 86400,
    "default_quiet_start_min": 1350,      # 22:30 local
    "default_quiet_end_min": 480,         # 08:00 local
    "default_waiting_fade_hours": 72,
    "min_waiting_fade_hours": 1,
    "max_waiting_fade_hours": 720,
    "max_waiting_items_per_user": 64,
    "archive_prune_days": 30,
    "urgent_dedup_window_secs": 3600,
    "after_quiet_boost_milli": 150,       # quiet += 0.15 in 2h
    "after_quiet_delay_secs": 7200,
    "max_telemetry_bytes": 16384,         # < 16 KiB
    # Resident NPU decision brain hook constants (docs/spec-npu-decision-brain.md)
    "npu_s1_hardcoded_resident": 1,
    "npu_s1_deadline_ms": 150,
    "npu_priority_boost_max": 10,
}

KIND_WEIGHT_MILLI: dict[str, int] = {
    "goal": CONSTANTS["weight_goal_milli"],
    "work_in_progress": CONSTANTS["weight_wip_milli"],
    "question": CONSTANTS["weight_question_milli"],
    "want": CONSTANTS["weight_want_milli"],
    "promise": CONSTANTS["weight_promise_milli"],
}


def constants_digest() -> str:
    """Compute canonical SHA-256 hex digest of CONSTANTS (sorted keys, compact JSON)."""
    canon = json.dumps(CONSTANTS, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(canon).hexdigest()


def effective_max_load_milli(base_max_load_milli: int, fatigue_milli: int) -> int:
    """Energy-adjusted cognitive attention cap in milli-load units.

    Matches `max(min(1.5, base), base * (1.0 - 0.35 * clamp(fatigue, 0, 1)))`.
    """
    base = base_max_load_milli if base_max_load_milli > 0 else CONSTANTS["min_load_floor_milli"]
    fat = max(0, min(1000, int(fatigue_milli)))
    floor = min(CONSTANTS["min_load_floor_milli"], base)
    # Exact integer calculation: base * (1_000_000 - 350 * fat) / 1_000_000
    scaled = (base * (1_000_000 - CONSTANTS["fatigue_penalty_milli"] * fat)) // 1_000_000
    return max(floor, scaled)


def is_quiet_minute(local_min: int, quiet_start_min: int, quiet_end_min: int) -> bool:
    """Check whether `local_min` (0..1439) falls in half-open `[start, end)`.

    Equal start and end disables quiet hours. Wraps cleanly across midnight.
    """
    m = local_min % 1440
    s = quiet_start_min % 1440
    e = quiet_end_min % 1440
    if s == e:
        return False
    if s < e:
        return s <= m < e
    return m >= s or m < e


def can_admit_from_waiting_room(active_load_milli: int, cap_milli: int) -> bool:
    """Strict `< 0.75` admit ratio check (`active_load * 1000 < cap * 750`)."""
    if cap_milli <= 0:
        return False
    return active_load_milli * 1000 < cap_milli * CONSTANTS["admit_ratio_milli"]


def should_fade(last_touched_ms: int, now_ms: int, fade_hours: int) -> bool:
    """Natural 72-hour fading (`elapsed >= fade_hours * 3_600_000`)."""
    if fade_hours <= 0:
        return False
    fade_ms = fade_hours * 3_600_000
    elapsed = max(0, now_ms - last_touched_ms)
    return elapsed >= fade_ms


def evaluate_npu_priority_hint(
    hook_enabled: bool,
    signals: dict[str, Any] | None,
) -> int:
    """Bounded, fail-closed NPU priority adjustment in `[-10, +10]`.

    Enforces docs/spec-npu-decision-brain.md hard invariants:
    - Default OFF (`hook_enabled=False`) -> 0 (never invoked).
    - `resident` must be True and `autoload` must be False.
    - `latency_ms` must be <= 150 ms (`npu_s1_deadline_ms`).
    - Non-finite floats or out-of-range indices fall back deterministically to 0.
    """
    if not hook_enabled or not isinstance(signals, dict):
        return 0
    if signals.get("resident") is not True:
        return 0
    if signals.get("autoload", False) is not False:
        return 0
    lat = signals.get("latency_ms")
    if isinstance(lat, bool) or not isinstance(lat, int) or lat < 0 or lat > CONSTANTS["npu_s1_deadline_ms"]:
        return 0
    stakes = signals.get("stakes_index")
    diff = signals.get("difficulty_index")
    follow_up = signals.get("follow_up", 0.0)
    if (
        isinstance(stakes, bool)
        or not isinstance(stakes, int)
        or not (0 <= stakes <= 3)
        or isinstance(diff, bool)
        or not isinstance(diff, int)
        or not (0 <= diff <= 4)
        or isinstance(follow_up, bool)
        or not isinstance(follow_up, (int, float))
        or not math.isfinite(follow_up)
    ):
        return 0
    fu = max(0.0, min(1.0, float(follow_up)))
    # Bounded scoring strictly inside [-10, +10] — cannot bypass caps, quiet hours, or privacy.
    raw = (stakes - 1) * 3 + (1 if diff >= 3 else 0) + (2 if fu >= 0.6 else 0)
    cap = CONSTANTS["npu_priority_boost_max"]
    return max(-cap, min(cap, raw))


def evaluate_attention_gate(req: dict[str, Any]) -> dict[str, Any]:
    """Pure deterministic Attention Budget & Waiting Room gate evaluation."""
    is_owner_started = bool(req.get("is_owner_started", False))
    is_urgent_integrity = bool(req.get("is_urgent_integrity", False))
    urgent_dup = bool(req.get("urgent_sig_recently_alerted", False))
    is_brief = bool(req.get("is_brief", False))
    is_night_pass = bool(req.get("is_night_pass", False))

    # Check 1: Owner-started approval cards & urgent integrity alerts bypass interruption cap.
    if is_owner_started:
        return {
            "action": "deliver_immediate",
            "deferred_reason": None,
            "counts_toward_budget": False,
            "reason": "owner_started",
        }
    if is_urgent_integrity:
        if urgent_dup:
            return {
                "action": "suppress_duplicate_urgent",
                "deferred_reason": None,
                "counts_toward_budget": False,
                "reason": "urgent_signature_dedup",
            }
        return {
            "action": "deliver_immediate",
            "deferred_reason": None,
            "counts_toward_budget": False,
            "reason": "urgent_integrity",
        }

    # Check 2: Hard night-pass silence (always silent even if quiet hours manually shortened).
    if is_night_pass:
        return {
            "action": "park_waiting_room",
            "deferred_reason": "quiet_hours",
            "counts_toward_budget": False,
            "reason": "night_pass_silent",
        }

    # Check 3: Quiet hours in owner's local timezone.
    local_min = int(req.get("local_minute_of_day", 720))
    quiet_start = int(req.get("quiet_start_min", CONSTANTS["default_quiet_start_min"]))
    quiet_end = int(req.get("quiet_end_min", CONSTANTS["default_quiet_end_min"]))
    if is_quiet_minute(local_min, quiet_start, quiet_end):
        return {
            "action": "park_waiting_room",
            "deferred_reason": "quiet_hours",
            "counts_toward_budget": False,
            "reason": "quiet_hours",
        }

    # Check 4: Owner interruption budget (daily cap + min gap; morning brief is exempt).
    if not is_brief:
        used_today = int(req.get("used_in_last_24h", 0))
        daily_cap = int(req.get("max_proactive_per_day", CONSTANTS["default_max_proactive_per_day"]))
        if used_today >= daily_cap:
            return {
                "action": "park_waiting_room",
                "deferred_reason": "interruption_budget",
                "counts_toward_budget": False,
                "reason": "daily_cap_reached",
            }
        last_at = req.get("last_proactive_at_ms")
        now_ms = int(req.get("now_ms", 0))
        min_gap_ms = int(req.get("min_proactive_gap_secs", CONSTANTS["default_min_proactive_gap_secs"])) * 1000
        if last_at is not None and (now_ms - int(last_at)) < min_gap_ms:
            return {
                "action": "park_waiting_room",
                "deferred_reason": "interruption_budget",
                "counts_toward_budget": False,
                "reason": "min_gap_active",
            }

    # Check 5: Internal cognitive attention cap & separate promise cap.
    kind = str(req.get("kind", "want"))
    open_promises = int(req.get("open_promises", 0))
    max_promises = int(req.get("max_promises", CONSTANTS["default_max_promises"]))
    if kind == "promise" and open_promises >= max_promises:
        return {
            "action": "park_waiting_room",
            "deferred_reason": "promise_cap",
            "counts_toward_budget": False,
            "reason": "promise_cap_reached",
        }

    base_max_milli = int(req.get("base_max_load_milli", CONSTANTS["base_max_load_milli"]))
    fatigue_milli = int(req.get("fatigue_milli", 0))
    cap_milli = effective_max_load_milli(base_max_milli, fatigue_milli)
    active_load_milli = int(req.get("active_load_milli", 0))
    item_weight_milli = int(req.get("item_weight_milli", KIND_WEIGHT_MILLI.get(kind, 400)))
    if active_load_milli + item_weight_milli > cap_milli:
        return {
            "action": "park_waiting_room",
            "deferred_reason": "attention_cap",
            "counts_toward_budget": False,
            "reason": "attention_cap_reached",
        }

    return {
        "action": "deliver",
        "deferred_reason": None,
        "counts_toward_budget": not is_brief,
        "reason": "headroom_open",
    }


def format_morning_brief_waiting_line(
    waiting_count: int,
    oldest_title: str | None,
    oldest_age_hours: int,
) -> str | None:
    """Deterministic template for the 1-line 8:05 AM brief Waiting Room summary."""
    if waiting_count <= 0:
        return None
    title = (oldest_title or "queued item").replace("\n", " ").replace("\r", " ").strip()
    if len(title) > 60:
        title = title[:57].rstrip() + "..."
    age = max(0, int(oldest_age_hours))
    return f"Waiting room: {waiting_count} queued (oldest: '{title}', {age}h)."


def main() -> int:
    raw = sys.stdin.read()
    if not raw.strip():
        print(json.dumps({"ok": False, "error": "empty_input"}))
        return 1
    try:
        req = json.loads(raw)
    except json.JSONDecodeError:
        print(json.dumps({"ok": False, "error": "invalid_json"}))
        return 1
    if not isinstance(req, dict):
        print(json.dumps({"ok": False, "error": "expected_object"}))
        return 1
    op = req.get("op")
    if op == "digest":
        print(json.dumps({"ok": True, "constants_digest": constants_digest()}))
        return 0
    if op == "gate":
        print(json.dumps({"ok": True, "result": evaluate_attention_gate(req)}))
        return 0
    print(json.dumps({"ok": False, "error": "unknown_op"}))
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
