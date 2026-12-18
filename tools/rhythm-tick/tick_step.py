#!/usr/bin/env python3
"""Wave 4 Mechanic 1: Zero-LLM Background Check-In (stdlib-only sandbox runner).

Runs strictly offline inside the sealed rhythm container (--network none --read-only,
zero external dependencies, zero LLM calls). Mirrors `rs/crates/autorouter/src/tick.rs`
exact constants, clamping, 7.5x loss aversion, habituation curve, delayed `after` effects,
and fail-closed Diary-seal checks.

Usage:
  python3 -I tick_step.py --workspace <dir> --state <tick_state.json> --out <out_dir> \
      [--mode day|brief] [--now-ms <utc_ms>] [--local-hour <0..23>] \
      [--run-all-exit <int>] [--failure-sig <hex>]
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

TICK_SCHEMA_VERSION = 1

WIN_MOOD_DELTA = 0.04
LOSS_AVERSION_RATIO = 7.5
SETBACK_MOOD_DELTA = -(WIN_MOOD_DELTA * LOSS_AVERSION_RATIO)
SETBACK_ENERGY_DELTA = -0.10
WIN_ENERGY_DELTA = -0.04
GARDEN_ENERGY_DELTA = 0.08

HABITUATION_DECAY_BASE = 0.5
HABITUATION_FLOOR = 0.15
HABITUATION_LOCKOUT_RELIEF = 0.25
HABITUATION_THRESHOLD_PENALTY = 0.25
HABITUATION_WINDOW_MS = 86_400_000

QUIET_SUPPRESS_THRESHOLD = 0.70
DEFAULT_WAKE_THRESHOLD = 0.75
BRIEF_AFTER_DELAY_MS = 7_200_000

MAX_DELAYED_EFFECTS = 32
MAX_ACTION_HISTORY = 64

NEED_KEYS = ("maintenance", "curiosity", "creation", "follow_through", "quiet")
ACTION_NEEDS = ("maintenance", "follow_through", "creation", "curiosity")
DIARY_RE = re.compile(r"diary-reader|/diary|diary\.db|noevia-diary|diaryro", re.I)
MARKER_RE = re.compile(r"\b(awaiting|pending)\b", re.I)
RESOLVED_RE = re.compile(r"\b(resolved|closed)\b", re.I)
CURIOSITY_RE = re.compile(r"^\d+\.\s+\*\*(.+?)\*\*")
DATE_RE = re.compile(r"\d{4}-\d{2}-\d{2}")
ENTRY_START_RE = re.compile(r"^- \*\*D|^## ")


class DiarySealError(RuntimeError):
    """Raised fail-closed whenever any Diary marker is found in inputs or workspace."""


def _round4(val: float) -> float:
    return round(val * 10_000.0) / 10_000.0


def _clamp_range(val: Any, lo: float, hi: float, fallback: float) -> float:
    if isinstance(val, bool) or not isinstance(val, (int, float)):
        return fallback
    f = float(val)
    if not math.isfinite(f):
        return fallback
    return _round4(min(hi, max(lo, f)))


def contains_diary_marker(text: str) -> bool:
    return bool(DIARY_RE.search(text or ""))


def verify_workspace_diary_seal(workspace: Path) -> None:
    """Fail-closed scan over workspace text files for forbidden Diary references."""
    if not workspace.is_dir():
        return
    for p in sorted(workspace.rglob("*")):
        if not p.is_file():
            continue
        if p.suffix.lower() not in {".md", ".txt", ".json", ".jsonl", ".py", ".yaml", ".yml"}:
            continue
        try:
            body = p.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        if contains_diary_marker(body):
            raise DiarySealError(f"diary reference detected in {p.name}")


def habituation_relief_for_count(recent_count: int) -> float:
    n = max(0, min(16, int(recent_count)))
    return max(HABITUATION_FLOOR, HABITUATION_DECAY_BASE ** n)


def describe_feeling(mood: float, energy: float, needs: dict[str, float]) -> str:
    if mood >= 0.35:
        mood_phrase = "Steady and buoyant."
    elif mood >= 0.0:
        mood_phrase = "Calm and even."
    elif mood >= -0.35:
        mood_phrase = "Cautious after a recent setback."
    else:
        mood_phrase = "Low morale; keep the next step small and concrete."

    if energy >= 0.45:
        energy_phrase = "Alert with room to work."
    elif energy >= 0.0:
        energy_phrase = "Energy is moderate."
    else:
        energy_phrase = "Running low on steam; keep it light."

    top_kind = "maintenance"
    top_val = float(needs.get("maintenance", 0.0))
    for k in NEED_KEYS:
        v = float(needs.get(k, 0.0))
        if v > top_val:
            top_kind, top_val = k, v

    if top_val < 0.35:
        need_phrase = "Needs feel balanced."
    else:
        need_map = {
            "maintenance": "Pull toward checking health and tidying notes.",
            "curiosity": "Pull toward exploring an open curiosity.",
            "creation": "Pull toward advancing a concrete build step.",
            "follow_through": "Pull toward closing an aging thread or promise.",
            "quiet": "Pull toward staying quiet and giving space.",
        }
        need_phrase = need_map[top_kind]
    return f"{mood_phrase} {energy_phrase} {need_phrase}"


def default_tick_state() -> dict[str, Any]:
    needs = {
        "maintenance": 0.25,
        "curiosity": 0.35,
        "creation": 0.30,
        "follow_through": 0.25,
        "quiet": 0.20,
    }
    mood = 0.20
    energy = 0.60
    return {
        "v": TICK_SCHEMA_VERSION,
        "updated_at_utc_ms": 0,
        "feeling": {
            "mood": mood,
            "energy": energy,
            "words": describe_feeling(mood, energy, needs),
        },
        "needs": needs,
        "wake_threshold": DEFAULT_WAKE_THRESHOLD,
        "last_world_state_hash": None,
        "last_failure_signature": None,
        "action_history": [],
        "delayed_effects": [],
        "last_habituation_note": None,
        "last_reason_code": "no_change_keep_going",
        "wake_skipped_total": 0,
        "proposals_emitted_total": 0,
    }


def normalize_state(raw: Any) -> dict[str, Any]:
    base = default_tick_state()
    if not isinstance(raw, dict):
        return base
    out = json.loads(json.dumps(base))

    raw_needs = raw.get("needs") if isinstance(raw.get("needs"), dict) else {}
    defaults = base["needs"]
    for k in NEED_KEYS:
        out["needs"][k] = _clamp_range(raw_needs.get(k, defaults[k]), 0.0, 1.0, defaults[k])

    raw_feel = raw.get("feeling") if isinstance(raw.get("feeling"), dict) else {}
    mood = _clamp_range(raw_feel.get("mood", 0.20), -1.0, 1.0, 0.20)
    energy = _clamp_range(raw_feel.get("energy", 0.60), -1.0, 1.0, 0.60)
    out["feeling"] = {
        "mood": mood,
        "energy": energy,
        "words": describe_feeling(mood, energy, out["needs"]),
    }

    out["wake_threshold"] = _clamp_range(
        raw.get("wake_threshold", DEFAULT_WAKE_THRESHOLD), 0.30, 0.98, DEFAULT_WAKE_THRESHOLD
    )
    if isinstance(raw.get("updated_at_utc_ms"), int) and not isinstance(raw["updated_at_utc_ms"], bool):
        out["updated_at_utc_ms"] = max(0, raw["updated_at_utc_ms"])

    for key in ("last_world_state_hash", "last_failure_signature", "last_habituation_note"):
        val = raw.get(key)
        out[key] = str(val) if isinstance(val, str) and val else None

    if isinstance(raw.get("last_reason_code"), str) and raw["last_reason_code"]:
        out["last_reason_code"] = raw["last_reason_code"]

    for key in ("wake_skipped_total", "proposals_emitted_total"):
        val = raw.get(key)
        if isinstance(val, int) and not isinstance(val, bool) and val >= 0:
            out[key] = val

    if isinstance(raw.get("action_history"), list):
        cleaned_hist = []
        for item in raw["action_history"]:
            if isinstance(item, dict) and isinstance(item.get("family"), str):
                at_ms = item.get("at_utc_ms", 0)
                if isinstance(at_ms, int) and not isinstance(at_ms, bool) and at_ms >= 0:
                    cleaned_hist.append(
                        {"family": item["family"], "at_utc_ms": at_ms, "ok": bool(item.get("ok", True))}
                    )
        out["action_history"] = cleaned_hist[-MAX_ACTION_HISTORY:]

    if isinstance(raw.get("delayed_effects"), list):
        cleaned_eff = []
        for eff in raw["delayed_effects"]:
            if not isinstance(eff, dict):
                continue
            due = eff.get("due_at_utc_ms")
            if not isinstance(due, int) or isinstance(due, bool) or due < 0:
                continue
            nd_raw = eff.get("need_deltas") if isinstance(eff.get("need_deltas"), dict) else {}
            nd = {k: _clamp_range(v, -0.5, 0.5, 0.0) for k, v in nd_raw.items() if k in NEED_KEYS}
            cleaned_eff.append(
                {
                    "id": str(eff.get("id") or "after"),
                    "due_at_utc_ms": due,
                    "family": str(eff.get("family") or "brief_nudge"),
                    "mood_delta": _clamp_range(eff.get("mood_delta", 0.0), -0.5, 0.5, 0.0),
                    "need_deltas": nd,
                    "felt": str(eff.get("felt") or "")[:200],
                }
            )
        out["delayed_effects"] = cleaned_eff[:MAX_DELAYED_EFFECTS]

    return out


def world_state_hash(signals: dict[str, Any]) -> str:
    canonical = (
        f"run_all={signals['run_all_exit_code']}|"
        f"sig={signals['failure_signature']}|"
        f"aging={signals['aging_thread_count']}|"
        f"oldest_h={signals['oldest_thread_hours']}|"
        f"passions={signals['passion_count']}|"
        f"plans={signals['active_plan_count']}|"
        f"waiting={signals['waiting_room_count']}|"
        f"brief={1 if signals['is_brief_pass'] else 0}"
    )
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


def sense_workspace(
    workspace: Path,
    *,
    now_utc_ms: int,
    local_hour: int,
    run_all_exit_code: int = 0,
    failure_signature: str = "",
    waiting_room_count: int = 0,
    is_brief_pass: bool = False,
    gpu_idle: bool = True,
) -> dict[str, Any]:
    """Extract strictly structural counts from a workspace copy (zero prose stored)."""
    verify_workspace_diary_seal(workspace)
    if contains_diary_marker(failure_signature):
        raise DiarySealError("diary reference in failure signature")

    today = datetime.fromtimestamp(now_utc_ms / 1000.0, tz=timezone.utc).date()
    aging_count = 0
    oldest_hours = 0

    for rel in ("Wiki/decisions.md", "Wiki/open-threads.md"):
        p = workspace / rel
        if not p.is_file():
            continue
        lines = p.read_text(encoding="utf-8", errors="ignore").splitlines()
        for idx, line in enumerate(lines):
            if not MARKER_RE.search(line):
                continue
            resolved = False
            for follow in lines[idx + 1 : idx + 21]:
                if ENTRY_START_RE.match(follow):
                    break
                if RESOLVED_RE.search(follow):
                    resolved = True
                    break
            if resolved:
                continue
            aging_count += 1
            for up in reversed(lines[max(0, idx - 4) : idx + 1]):
                m = DATE_RE.search(up)
                if m:
                    try:
                        d = datetime.strptime(m.group(0), "%Y-%m-%d").date()
                        age_h = max(0, (today - d).days * 24)
                        oldest_hours = max(oldest_hours, age_h)
                    except ValueError:
                        pass
                    break

    passion_count = 0
    passions = workspace / "Journal" / "passions.md"
    if passions.is_file():
        for line in passions.read_text(encoding="utf-8", errors="ignore").splitlines():
            if CURIOSITY_RE.match(line):
                passion_count += 1

    active_plan_count = 0
    plans = workspace / "Shared" / "plans.md"
    if plans.is_file():
        for line in plans.read_text(encoding="utf-8", errors="ignore").splitlines():
            s = line.strip()
            if s.startswith("- ") and len(s) > 3 and "TBD" not in s:
                active_plan_count += 1

    return {
        "now_utc_ms": int(now_utc_ms),
        "local_hour": int(local_hour) % 24,
        "run_all_exit_code": int(run_all_exit_code),
        "failure_signature": str(failure_signature),
        "aging_thread_count": aging_count,
        "oldest_thread_hours": oldest_hours,
        "passion_count": passion_count,
        "active_plan_count": active_plan_count,
        "waiting_room_count": max(0, int(waiting_room_count)),
        "is_brief_pass": bool(is_brief_pass),
        "gpu_idle": bool(gpu_idle),
    }


def recent_family_count(state: dict[str, Any], family: str, now_utc_ms: int) -> int:
    cutoff = max(0, now_utc_ms - HABITUATION_WINDOW_MS)
    return sum(
        1
        for entry in state.get("action_history", [])
        if entry.get("family") == family and int(entry.get("at_utc_ms", 0)) >= cutoff
    )


def effective_wake_threshold(state: dict[str, Any], family: str, now_utc_ms: int) -> float:
    relief = habituation_relief_for_count(recent_family_count(state, family, now_utc_ms))
    penalty = HABITUATION_THRESHOLD_PENALTY if relief <= HABITUATION_LOCKOUT_RELIEF + 1e-12 else 0.0
    return min(0.99, float(state["wake_threshold"]) + penalty)


def primary_need_for_family(family: str) -> str:
    if family in ("health_check", "wiki_garden"):
        return "maintenance"
    if family in ("brief_nudge", "thread_followup"):
        return "follow_through"
    if family == "passion_explore":
        return "curiosity"
    return "creation"


def family_for_need(need: str) -> str:
    return {
        "maintenance": "wiki_garden",
        "curiosity": "passion_explore",
        "creation": "tool_task:project-docs",
        "follow_through": "thread_followup",
        "quiet": "thread_followup",
    }[need]


def record_outcome(
    raw_state: Any,
    *,
    family: str,
    ok: bool,
    rejected_approval: bool,
    now_utc_ms: int,
) -> dict[str, Any]:
    state = normalize_state(raw_state)
    relief = habituation_relief_for_count(recent_family_count(state, family, now_utc_ms))
    is_setback = (not ok) or bool(rejected_approval)

    if is_setback:
        state["feeling"]["mood"] = _clamp_range(
            state["feeling"]["mood"] + SETBACK_MOOD_DELTA, -1.0, 1.0, 0.0
        )
        state["feeling"]["energy"] = _clamp_range(
            state["feeling"]["energy"] + SETBACK_ENERGY_DELTA, -1.0, 1.0, 0.0
        )
        state["needs"]["quiet"] = _clamp_range(state["needs"]["quiet"] + 0.25, 0.0, 1.0, 0.20)
    else:
        state["feeling"]["mood"] = _clamp_range(
            state["feeling"]["mood"] + WIN_MOOD_DELTA * relief, -1.0, 1.0, 0.0
        )
        e_delta = GARDEN_ENERGY_DELTA if family == "wiki_garden" else WIN_ENERGY_DELTA
        state["feeling"]["energy"] = _clamp_range(
            state["feeling"]["energy"] + e_delta, -1.0, 1.0, 0.0
        )
        pn = primary_need_for_family(family)
        state["needs"][pn] = _clamp_range(state["needs"][pn] - 0.35 * relief, 0.0, 1.0, 0.25)
        if family == "brief_nudge":
            effs = list(state["delayed_effects"])
            if len(effs) >= MAX_DELAYED_EFFECTS:
                effs.pop(0)
            effs.append(
                {
                    "id": f"brief-after-{now_utc_ms}",
                    "due_at_utc_ms": now_utc_ms + BRIEF_AFTER_DELAY_MS,
                    "family": "brief_nudge",
                    "mood_delta": 0.0,
                    "need_deltas": {"quiet": 0.15},
                    "felt": "Morning brief settled; giving quiet space unless engaged.",
                }
            )
            state["delayed_effects"] = effs

    hist = list(state["action_history"])
    hist.append({"family": family, "at_utc_ms": int(now_utc_ms), "ok": not is_setback})
    state["action_history"] = hist[-MAX_ACTION_HISTORY:]

    new_relief = habituation_relief_for_count(recent_family_count(state, family, now_utc_ms))
    if new_relief <= HABITUATION_LOCKOUT_RELIEF + 1e-12:
        state["last_habituation_note"] = (
            f"{family} did less than earlier (repeated recently); stepping back."
        )

    state["updated_at_utc_ms"] = max(int(state["updated_at_utc_ms"]), int(now_utc_ms))
    state["feeling"]["words"] = describe_feeling(
        state["feeling"]["mood"], state["feeling"]["energy"], state["needs"]
    )
    return state


def step_tick(raw_state: Any, signals: dict[str, Any]) -> tuple[dict[str, Any], dict[str, Any]]:
    """Run one zero-LLM Sense -> Feel -> Habituation -> WakeGate step."""
    if contains_diary_marker(str(signals.get("failure_signature") or "")):
        raise DiarySealError("diary reference in failure signature")

    state = normalize_state(raw_state)
    now = int(signals["now_utc_ms"])

    # 1. Fire due delayed `after` effects once.
    fired_after = 0
    remaining = []
    for eff in state["delayed_effects"]:
        if int(eff["due_at_utc_ms"]) <= now:
            state["feeling"]["mood"] = _clamp_range(
                state["feeling"]["mood"] + float(eff.get("mood_delta", 0.0)), -1.0, 1.0, 0.0
            )
            for k, delta in (eff.get("need_deltas") or {}).items():
                if k in NEED_KEYS:
                    state["needs"][k] = _clamp_range(
                        state["needs"][k] + float(delta), 0.0, 1.0, 0.25
                    )
            fired_after += 1
        else:
            remaining.append(eff)
    state["delayed_effects"] = remaining

    w_hash = world_state_hash(signals)
    state_changed = state["last_world_state_hash"] != w_hash

    # 2. Time-based drift (capped at 4h per tick).
    prev_ts = int(state["updated_at_utc_ms"])
    elapsed_hours = min(4.0, max(0, now - prev_ts) / 3_600_000.0) if prev_ts > 0 else 0.0
    if elapsed_hours > 0.0:
        state["needs"]["curiosity"] = _clamp_range(
            state["needs"]["curiosity"] + 0.01 * elapsed_hours, 0.0, 1.0, 0.35
        )
        state["needs"]["creation"] = _clamp_range(
            state["needs"]["creation"] + 0.01 * elapsed_hours, 0.0, 1.0, 0.30
        )
        lh = int(signals["local_hour"])
        q_delta = 0.15 * elapsed_hours if (lh >= 22 or lh < 8) else -0.05 * elapsed_hours
        state["needs"]["quiet"] = _clamp_range(state["needs"]["quiet"] + q_delta, 0.0, 1.0, 0.20)
        state["feeling"]["energy"] = _clamp_range(
            state["feeling"]["energy"] + 0.02 * elapsed_hours, -1.0, 1.0, 0.60
        )

    # 3. Structural world deltas.
    sig = str(signals.get("failure_signature") or "")
    new_failure = (
        int(signals["run_all_exit_code"]) != 0
        and bool(sig)
        and state["last_failure_signature"] != sig
    )
    if int(signals["run_all_exit_code"]) == 0:
        state["last_failure_signature"] = None
    elif new_failure:
        state["needs"]["maintenance"] = _clamp_range(
            state["needs"]["maintenance"] + 0.45, 0.0, 1.0, 0.25
        )

    aging = int(signals.get("aging_thread_count", 0))
    oldest_h = int(signals.get("oldest_thread_hours", 0))
    if state_changed and aging > 0 and oldest_h >= 24:
        bump = min(0.20, 0.04 * min(5, aging))
        state["needs"]["follow_through"] = _clamp_range(
            state["needs"]["follow_through"] + bump, 0.0, 1.0, 0.25
        )
    if state_changed and int(signals.get("active_plan_count", 0)) > 0:
        state["needs"]["creation"] = _clamp_range(
            state["needs"]["creation"] + 0.02, 0.0, 1.0, 0.30
        )

    state["updated_at_utc_ms"] = now
    state["feeling"]["words"] = describe_feeling(
        state["feeling"]["mood"], state["feeling"]["energy"], state["needs"]
    )

    def _skip(reason: str) -> tuple[dict[str, Any], dict[str, Any]]:
        state["wake_skipped_total"] = int(state["wake_skipped_total"]) + 1
        state["last_reason_code"] = reason
        return state, {
            "decision": "skip_keep_going",
            "reason_code": reason,
            "world_state_hash": w_hash,
            "fired_after_count": fired_after,
        }

    def _propose(
        family: str, reason: str, urgency: str, title: str, prompt: str
    ) -> tuple[dict[str, Any], dict[str, Any]]:
        pn = primary_need_for_family(family)
        relief = habituation_relief_for_count(recent_family_count(state, family, now))
        state["proposals_emitted_total"] = int(state["proposals_emitted_total"]) + 1
        state["last_reason_code"] = reason
        return state, {
            "decision": "propose",
            "fired_after_count": fired_after,
            "proposal": {
                "schema_version": TICK_SCHEMA_VERSION,
                "at_utc_ms": now,
                "family": family,
                "reason_code": reason,
                "urgency": urgency,
                "title": title,
                "prompt": prompt,
                "world_state_hash": w_hash,
                "top_need": pn,
                "top_need_value": state["needs"][pn],
                "feeling_words": state["feeling"]["words"],
                "habituation_relief": relief,
                "provenance": "local",
            },
        }

    if new_failure:
        state["last_failure_signature"] = sig
        state["last_world_state_hash"] = w_hash
        return _propose(
            "health_check",
            "new_failure_signature",
            "high",
            "Background workspace health check failed",
            f"The sandboxed workspace check exited with code {signals['run_all_exit_code']} "
            f"(signature {sig}). Inspect the latest read-only report and summarize what changed.",
        )

    if signals.get("is_brief_pass"):
        state["last_world_state_hash"] = w_hash
        return _propose(
            "brief_nudge",
            "scheduled_brief",
            "normal",
            "Morning brief check-in",
            "Prepare today's concise morning brief from the overnight workspace summary and waiting room count.",
        )

    if state["needs"]["quiet"] >= QUIET_SUPPRESS_THRESHOLD:
        state["last_world_state_hash"] = w_hash
        return _skip("quiet_suppressed")

    top_need = ACTION_NEEDS[0]
    top_val = state["needs"][top_need]
    for k in ACTION_NEEDS:
        if state["needs"][k] > top_val:
            top_need, top_val = k, state["needs"][k]

    family = family_for_need(top_need)
    eff_thresh = effective_wake_threshold(state, family, now)

    if (not state_changed) and top_val < eff_thresh:
        return _skip("no_change_keep_going")

    state["last_world_state_hash"] = w_hash
    if top_val < eff_thresh:
        reason = (
            "habituation_cooled_down"
            if top_val >= float(state["wake_threshold"])
            else "no_change_keep_going"
        )
        return _skip(reason)

    copy_map = {
        "maintenance": (
            "Workspace tidying check",
            "Review workspace status and note any stale links or checks needing attention (read-only).",
        ),
        "curiosity": (
            "Curiosity thread check-in",
            f"Inspect the oldest open curiosity item ({signals['passion_count']} tracked) and draft one concise follow-up note.",
        ),
        "creation": (
            "Active plan next step",
            f"Check active project plan bullets ({signals['active_plan_count']} tracked) and suggest one bounded, verifiable next step.",
        ),
        "follow_through": (
            "Aging thread follow-up",
            f"Inspect {aging} unresolved decision/thread marker(s) (oldest {oldest_h}h) and propose one clear resolution.",
        ),
    }
    title, prompt = copy_map[top_need]
    return _propose(family, "need_threshold_crossed", "low", title, prompt)


def build_now_telemetry(state: dict[str, Any], now_utc_ms: int) -> dict[str, Any]:
    habituated = []
    for fam in ("health_check", "brief_nudge", "passion_explore", "thread_followup", "wiki_garden"):
        if habituation_relief_for_count(recent_family_count(state, fam, now_utc_ms)) <= HABITUATION_LOCKOUT_RELIEF + 1e-12:
            habituated.append(fam)
    return {
        "v": TICK_SCHEMA_VERSION,
        "at_utc_ms": int(now_utc_ms),
        "feeling": state["feeling"],
        "needs": state["needs"],
        "wake_skipped_total": int(state["wake_skipped_total"]),
        "proposals_emitted_total": int(state["proposals_emitted_total"]),
        "pending_after_count": len(state["delayed_effects"]),
        "habituated_families": habituated,
        "last_reason_code": state["last_reason_code"],
    }


def atomic_write_json(path: Path, payload: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(payload, indent=2, sort_keys=True) + "\n"
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=str(path.parent))
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(text)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp_name, path)
    except Exception:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Zero-LLM background check-in tick runner")
    parser.add_argument("--workspace", required=True, type=Path)
    parser.add_argument("--state", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--mode", choices=("day", "brief"), default="day")
    parser.add_argument("--now-ms", type=int, default=None)
    parser.add_argument("--local-hour", type=int, default=None)
    parser.add_argument("--run-all-exit", type=int, default=0)
    parser.add_argument("--failure-sig", default="")
    parser.add_argument("--waiting-count", type=int, default=0)
    args = parser.parse_args(argv)

    now_ms = args.now_ms if args.now_ms is not None else int(datetime.now(timezone.utc).timestamp() * 1000)
    local_hour = args.local_hour if args.local_hour is not None else datetime.fromtimestamp(now_ms / 1000.0, tz=timezone.utc).hour

    raw_state: Any = None
    if args.state.is_file():
        try:
            raw_state = json.loads(args.state.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            raw_state = None

    try:
        signals = sense_workspace(
            args.workspace,
            now_utc_ms=now_ms,
            local_hour=local_hour,
            run_all_exit_code=args.run_all_exit,
            failure_signature=args.failure_sig,
            waiting_room_count=args.waiting_count,
            is_brief_pass=(args.mode == "brief"),
        )
        next_state, decision = step_tick(raw_state, signals)
    except DiarySealError as exc:
        print(f"REFUSED: {exc}", file=sys.stderr)
        return 3

    atomic_write_json(args.out / "tick_state.json", next_state)
    atomic_write_json(args.out / "telemetry" / "now.json", build_now_telemetry(next_state, now_ms))
    if decision["decision"] == "propose":
        atomic_write_json(args.out / "tick_proposal.json", decision["proposal"])
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
