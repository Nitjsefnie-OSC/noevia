#!/usr/bin/env python3
"""Wave 4 Mechanic 1: Zero-LLM Background Check-In (stdlib-only sandbox runner).

Runs strictly offline inside the sealed rhythm container (--network none --read-only,
zero external dependencies, zero LLM calls). Bit-exact parity with
`rs/crates/autorouter/src/tick.rs` using exact integer milli-unit math (`1000 == 1.000`),
flat string wire format (`"tool_task:<slug>"`), canonical Diary sealing (fail-closed on
OSError, paths, filenames, `.db`, symlinks, and persisted state), per-family failure backoff,
flap/brief dedup, `gpu_idle` deferral, backward clock-skew clamping, `< 32 KiB` state cap,
stale `tick_proposal.json` cleanup on skip, and CLI `--record-outcome`.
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
from urllib.parse import unquote

TICK_SCHEMA_VERSION = 1

MILLI_SCALE = 1_000
WIN_MOOD_MILLI = 40
LOSS_AVERSION_RATIO = 7.5
SETBACK_MOOD_MILLI = -300
SETBACK_ENERGY_MILLI = -100
SETBACK_NEED_RELIEF_MILLI = -100
WIN_ENERGY_MILLI = -40
GARDEN_ENERGY_MILLI = 80

HABITUATION_FLOOR_MILLI = 150
HABITUATION_LOCKOUT_RELIEF_MILLI = 250
HABITUATION_THRESHOLD_PENALTY_MILLI = 250
HABITUATION_WINDOW_MS = 86_400_000
FAILURE_BACKOFF_BASE_MS = 3_600_000
FAILURE_BACKOFF_MAX_MS = 86_400_000
MAX_CONSECUTIVE_FAILURES = 10

QUIET_SUPPRESS_MILLI = 700
DEFAULT_WAKE_THRESHOLD_MILLI = 750
BRIEF_AFTER_DELAY_MS = 7_200_000
DAY_MS = 86_400_000

MAX_DELAYED_EFFECTS = 32
MAX_ACTION_HISTORY = 64
MAX_EMITTED_SIGS = 32
MAX_TICK_STATE_BYTES = 32 * 1024
MAX_FAILURE_SIG_CHARS = 64
MAX_NOTE_CHARS = 200
MAX_EFFECT_ID_CHARS = 64
MAX_TOOL_SLUG_CHARS = 40
MAX_WORKSPACE_SCAN_FILE_BYTES = 2 * 1024 * 1024

NEED_KEYS = ("maintenance", "curiosity", "creation", "follow_through", "quiet")
ACTION_NEEDS = ("maintenance", "follow_through", "creation", "curiosity")
BUILTIN_FAMILIES = (
    "health_check",
    "brief_nudge",
    "passion_explore",
    "thread_followup",
    "wiki_garden",
)
MARKER_RE = re.compile(r"\b(awaiting|pending)\b", re.I)
RESOLVED_RE = re.compile(r"\b(resolved|closed)\b", re.I)
CURIOSITY_RE = re.compile(r"^\d+\.\s+\*\*(.+?)\*\*")
DATE_RE = re.compile(r"\d{4}-\d{2}-\d{2}")
ENTRY_START_RE = re.compile(r"^- \*\*D|^## ")
HEX_RE = re.compile(r"^[0-9a-fA-F]{1,64}$")
EXIT_SIG_RE = re.compile(r"^exit-[0-9a-fA-F]{8}$")
NON_ALNUM_RE = re.compile(r"[^0-9a-z]+")

# Exact Unicode White_Space (25 code points) and Default_Ignorable_Code_Point (17 ranges)
# mirroring `rs/crates/policy-leaves/src/diary_scope.rs`.
_UNICODE_WS = frozenset(
    list(range(0x0009, 0x000E))
    + [0x0020, 0x0085, 0x00A0, 0x1680]
    + list(range(0x2000, 0x200B))
    + [0x2028, 0x2029, 0x202F, 0x205F, 0x3000]
)
_INVISIBLE_RANGES = (
    (0x00AD, 0x00AD),
    (0x034F, 0x034F),
    (0x061C, 0x061C),
    (0x115F, 0x1160),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x206F),
    (0x3164, 0x3164),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF0, 0xFFF8),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0000, 0xE0FFF),
)
_DIARY_NEEDLES = (
    "diary-reader",
    "/diary",
    "diary.db",
    "noevia-diary",
    "noevia_diary",
    "diaryro",
    "diary-ro",
    "cowork-diary-extras",
    "diary_read",
    "diary_write",
    "diary_search",
    "diary_entry",
    "diary_",
    "diary-",
    "sealed diary",
    "private diary",
    "/var/lib/noevia-diary",
)
_DB_SUFFIXES = frozenset({".db", ".sqlite", ".sqlite3", ".db-wal", ".db-shm"})


class DiarySealError(RuntimeError):
    """Raised fail-closed whenever any Diary marker or unreadable/escaping path is detected."""


class TickValidationError(ValueError):
    """Raised fail-closed on invalid signature, family, or oversized state."""


def _is_invisible(cp: int) -> bool:
    for lo, hi in _INVISIBLE_RANGES:
        if lo <= cp <= hi:
            return True
    return False


def normalise_diary_scope(s: str) -> str:
    """Mirror `policy_leaves::diary_scope::normalise` exactly."""
    cleaned = [ch for ch in s if not _is_invisible(ord(ch))]
    start = 0
    end = len(cleaned)
    while start < end and ord(cleaned[start]) in _UNICODE_WS:
        start += 1
    while end > start and ord(cleaned[end - 1]) in _UNICODE_WS:
        end -= 1
    out: list[str] = []
    for ch in cleaned[start:end]:
        cp = ord(ch)
        if 0xFF01 <= cp <= 0xFF5E:
            ch = chr(cp - 0xFEE0)
        if ch == "\u0130":
            out.append("i")
        else:
            out.append(ch.lower())
    return "".join(out)


def _check_diary_single(text: str) -> bool:
    norm = normalise_diary_scope(text).replace("\\", "/")
    if not norm:
        return False
    if norm.startswith("diary"):
        return True
    for part in norm.split("__"):
        for seg in re.split(r"[./:]", part):
            seg = seg.strip()
            if (
                seg == "diary"
                or seg.startswith("diary_")
                or seg.startswith("diary-")
                or seg.startswith("noevia_diary")
                or seg.startswith("noevia-diary")
            ):
                return True
    if any(n in norm for n in _DIARY_NEEDLES):
        return True
    return any(tok in ("diary", "diaries", "diaryro") for tok in NON_ALNUM_RE.split(norm) if tok)


def contains_diary_marker(raw: str) -> bool:
    """Canonical fail-closed Diary marker check matching `autorouter::tick::contains_diary_marker`."""
    if not raw:
        return False
    if _check_diary_single(raw):
        return True
    if "%" in raw:
        d1 = unquote(raw, errors="replace")
        if d1 != raw and _check_diary_single(d1):
            return True
        if "%" in d1:
            d2 = unquote(d1, errors="replace")
            if d2 != d1 and _check_diary_single(d2):
                return True
    return False


def verify_workspace_diary_seal(workspace: Path) -> None:
    """Fail-closed scan over workspace tree: paths, filenames, .db files, symlinks, and bodies."""
    try:
        ws_real = os.path.realpath(str(workspace))
        if not os.path.isdir(ws_real):
            raise DiarySealError("workspace directory missing or inaccessible")
    except OSError as exc:
        raise DiarySealError(f"cannot stat workspace: {exc}") from exc

    if contains_diary_marker(workspace.name):
        raise DiarySealError("diary reference in workspace name")

    def _on_walk_err(exc: OSError) -> None:
        raise DiarySealError(f"unreadable workspace directory: {exc}")

    for dirpath, dirnames, filenames in os.walk(ws_real, followlinks=False, onerror=_on_walk_err):
        dirnames.sort()
        filenames.sort()
        rel_dir = os.path.relpath(dirpath, ws_real)
        if rel_dir != "." and contains_diary_marker(rel_dir):
            raise DiarySealError(f"diary reference in directory path: {rel_dir}")

        for dname in dirnames:
            dpath = os.path.join(dirpath, dname)
            if contains_diary_marker(dname):
                raise DiarySealError(f"diary reference in directory name: {dname}")
            if os.path.islink(dpath):
                try:
                    raw_target = os.readlink(dpath)
                    real_target = os.path.realpath(dpath)
                except OSError as exc:
                    raise DiarySealError(f"unreadable symlink {dname}: {exc}") from exc
                if contains_diary_marker(raw_target) or contains_diary_marker(real_target):
                    raise DiarySealError(f"diary symlink target detected: {dname}")
                if not (real_target == ws_real or real_target.startswith(ws_real + os.sep)):
                    raise DiarySealError(f"symlink escapes workspace: {dname}")

        for fname in filenames:
            fpath = os.path.join(dirpath, fname)
            rel_file = os.path.relpath(fpath, ws_real)
            if contains_diary_marker(fname) or contains_diary_marker(rel_file):
                raise DiarySealError(f"diary reference in file path: {rel_file}")

            if os.path.islink(fpath):
                try:
                    raw_target = os.readlink(fpath)
                    real_target = os.path.realpath(fpath)
                except OSError as exc:
                    raise DiarySealError(f"unreadable symlink {rel_file}: {exc}") from exc
                if contains_diary_marker(raw_target) or contains_diary_marker(real_target):
                    raise DiarySealError(f"diary symlink target detected: {rel_file}")
                if not (real_target == ws_real or real_target.startswith(ws_real + os.sep)):
                    raise DiarySealError(f"symlink escapes workspace: {rel_file}")

            low_name = fname.lower()
            if any(low_name.endswith(suf) for suf in _DB_SUFFIXES):
                # Never allow arbitrary SQLite databases inside the rhythm workspace copy.
                raise DiarySealError(f"forbidden database file in workspace: {rel_file}")

            try:
                st = os.stat(fpath)
            except OSError as exc:
                raise DiarySealError(f"cannot stat {rel_file}: {exc}") from exc
            if not os.path.isfile(fpath):
                continue
            if st.st_size > MAX_WORKSPACE_SCAN_FILE_BYTES:
                raise DiarySealError(f"oversized file in workspace ({st.st_size} bytes): {rel_file}")
            try:
                raw_bytes = Path(fpath).read_bytes()
            except OSError as exc:
                raise DiarySealError(f"unreadable file {rel_file}: {exc}") from exc
            text = raw_bytes.decode("utf-8", errors="ignore")
            if contains_diary_marker(text):
                raise DiarySealError(f"diary reference detected in {rel_file}")


def _float_to_milli_clamped(val: Any, lo_milli: int, hi_milli: int, fallback_milli: int) -> int:
    if isinstance(val, bool) or not isinstance(val, (int, float)):
        return fallback_milli
    f = float(val)
    if not math.isfinite(f):
        return fallback_milli
    scaled = round(f * MILLI_SCALE)  # IEEE half-to-even, matches Rust f64::round_ties_even()
    return max(lo_milli, min(hi_milli, int(scaled)))


def _milli_to_float(milli: int) -> float:
    return milli / float(MILLI_SCALE)


def sanitize_slug(raw: str) -> str:
    cleaned = "".join(c for c in raw if c.isascii() and (c.isalnum() or c in "-_"))[:MAX_TOOL_SLUG_CHARS]
    return cleaned.lower() if cleaned else "unknown"


def parse_family_wire(raw: Any) -> str:
    if not isinstance(raw, str):
        raise TickValidationError("family must be canonical string")
    if contains_diary_marker(raw):
        raise DiarySealError("diary reference in family")
    s = raw.strip()
    if s in BUILTIN_FAMILIES:
        return s
    if s.startswith("tool_task:"):
        rest = s[len("tool_task:") :]
        if not rest or contains_diary_marker(rest):
            raise DiarySealError("diary reference in tool_task") if contains_diary_marker(rest) else TickValidationError("empty tool_task slug")
        slug = sanitize_slug(rest)
        if slug == "unknown" or contains_diary_marker(slug):
            raise TickValidationError("invalid tool_task slug")
        return f"tool_task:{slug}"
    raise TickValidationError(f"invalid action family: {raw!r}")


def validate_failure_signature(raw: str) -> str:
    s = (raw or "").strip()
    if contains_diary_marker(s):
        raise DiarySealError("diary reference in failure signature")
    if not s:
        raise TickValidationError("empty failure signature")
    if EXIT_SIG_RE.match(s):
        return s.lower()
    if HEX_RE.match(s):
        return s.lower()
    raise TickValidationError("failure signature must be 1..=64 hex chars")


def resolve_failure_signature(run_all_exit_code: int, raw_sig: str) -> str:
    s = (raw_sig or "").strip()
    if contains_diary_marker(s):
        raise DiarySealError("diary reference in failure signature")
    if not s:
        if int(run_all_exit_code) != 0:
            code_u32 = int(run_all_exit_code) & 0xFFFFFFFF
            return f"exit-{code_u32:08x}"
        return ""
    return validate_failure_signature(s)


def habituation_relief_milli_for_count(recent_count: int) -> int:
    n = max(0, int(recent_count))
    if n == 0:
        return 1_000
    if n == 1:
        return 500
    if n == 2:
        return 250
    return HABITUATION_FLOOR_MILLI


def habituation_relief_for_count(recent_count: int) -> float:
    return _milli_to_float(habituation_relief_milli_for_count(recent_count))


def describe_feeling(mood: float, energy: float, needs: dict[str, float]) -> str:
    mood_m = _float_to_milli_clamped(mood, -1_000, 1_000, 200)
    energy_m = _float_to_milli_clamped(energy, -1_000, 1_000, 600)
    if mood_m >= 350:
        mood_phrase = "Steady and buoyant."
    elif mood_m >= 0:
        mood_phrase = "Calm and even."
    elif mood_m >= -350:
        mood_phrase = "Cautious after a recent setback."
    else:
        mood_phrase = "Low morale; keep the next step small and concrete."

    if energy_m >= 450:
        energy_phrase = "Alert with room to work."
    elif energy_m >= 0:
        energy_phrase = "Energy is moderate."
    else:
        energy_phrase = "Running low on steam; keep it light."

    defaults = {"maintenance": 250, "curiosity": 350, "creation": 300, "follow_through": 250, "quiet": 200}
    top_kind = "maintenance"
    top_val = _float_to_milli_clamped(needs.get("maintenance", 0.25), 0, 1_000, 250)
    for k in NEED_KEYS:
        v = _float_to_milli_clamped(needs.get(k, defaults[k] / 1000.0), 0, 1_000, defaults[k])
        if v > top_val:
            top_kind, top_val = k, v

    if top_val < 350:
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
    mood = 0.2
    energy = 0.6
    return {
        "v": TICK_SCHEMA_VERSION,
        "updated_at_utc_ms": 0,
        "feeling": {
            "mood": mood,
            "energy": energy,
            "words": describe_feeling(mood, energy, needs),
        },
        "needs": needs,
        "wake_threshold": _milli_to_float(DEFAULT_WAKE_THRESHOLD_MILLI),
        "last_world_state_hash": None,
        "last_failure_signature": None,
        "emitted_failure_sigs_day": {},
        "last_brief_utc_day": None,
        "action_history": [],
        "family_failure_backoff": {},
        "delayed_effects": [],
        "last_habituation_note": None,
        "last_reason_code": "no_change_keep_going",
        "wake_skipped_total": 0,
        "proposals_emitted_total": 0,
    }


def _scan_raw_state_for_diary(obj: Any) -> None:
    if isinstance(obj, str):
        if contains_diary_marker(obj):
            raise DiarySealError("diary reference in persisted tick state")
    elif isinstance(obj, list):
        for item in obj:
            _scan_raw_state_for_diary(item)
    elif isinstance(obj, dict):
        for k, v in obj.items():
            if isinstance(k, str) and contains_diary_marker(k):
                raise DiarySealError("diary reference in persisted tick state key")
            _scan_raw_state_for_diary(v)


def normalize_state(raw: Any) -> dict[str, Any]:
    base = default_tick_state()
    if raw is None:
        return base
    if not isinstance(raw, dict):
        raise TickValidationError("tick state must be a JSON object")
    _scan_raw_state_for_diary(raw)
    out = json.loads(json.dumps(base))

    raw_needs = raw.get("needs") if isinstance(raw.get("needs"), dict) else {}
    def_m = {"maintenance": 250, "curiosity": 350, "creation": 300, "follow_through": 250, "quiet": 200}
    for k in NEED_KEYS:
        out["needs"][k] = _milli_to_float(
            _float_to_milli_clamped(raw_needs.get(k, def_m[k] / 1000.0), 0, 1_000, def_m[k])
        )

    raw_feel = raw.get("feeling") if isinstance(raw.get("feeling"), dict) else {}
    mood = _milli_to_float(_float_to_milli_clamped(raw_feel.get("mood", 0.2), -1_000, 1_000, 200))
    energy = _milli_to_float(_float_to_milli_clamped(raw_feel.get("energy", 0.6), -1_000, 1_000, 600))
    out["feeling"] = {
        "mood": mood,
        "energy": energy,
        "words": describe_feeling(mood, energy, out["needs"]),
    }

    out["wake_threshold"] = _milli_to_float(
        _float_to_milli_clamped(
            raw.get("wake_threshold", 0.75), 300, 980, DEFAULT_WAKE_THRESHOLD_MILLI
        )
    )
    if isinstance(raw.get("updated_at_utc_ms"), int) and not isinstance(raw["updated_at_utc_ms"], bool):
        out["updated_at_utc_ms"] = max(0, raw["updated_at_utc_ms"])

    lwh = raw.get("last_world_state_hash")
    if isinstance(lwh, str) and HEX_RE.match(lwh):
        out["last_world_state_hash"] = lwh.lower()

    lfs = raw.get("last_failure_signature")
    if isinstance(lfs, str) and lfs.strip():
        try:
            out["last_failure_signature"] = validate_failure_signature(lfs)
        except TickValidationError:
            out["last_failure_signature"] = None

    lhn = raw.get("last_habituation_note")
    if isinstance(lhn, str) and lhn.strip():
        out["last_habituation_note"] = lhn.strip()[:MAX_NOTE_CHARS]

    if isinstance(raw.get("emitted_failure_sigs_day"), dict):
        clean_sigs: dict[str, int] = {}
        for k, v in sorted(raw["emitted_failure_sigs_day"].items()):
            if isinstance(k, str) and isinstance(v, int) and not isinstance(v, bool) and v >= 0:
                try:
                    clean_sigs[validate_failure_signature(k)] = v
                except TickValidationError:
                    continue
                if len(clean_sigs) >= MAX_EMITTED_SIGS:
                    break
        out["emitted_failure_sigs_day"] = clean_sigs

    lbd = raw.get("last_brief_utc_day")
    if isinstance(lbd, int) and not isinstance(lbd, bool) and lbd >= 0:
        out["last_brief_utc_day"] = lbd

    if isinstance(raw.get("last_reason_code"), str) and raw["last_reason_code"]:
        out["last_reason_code"] = raw["last_reason_code"]

    for key in ("wake_skipped_total", "proposals_emitted_total"):
        val = raw.get(key)
        if isinstance(val, int) and not isinstance(val, bool) and val >= 0:
            out[key] = val

    if isinstance(raw.get("action_history"), list):
        cleaned_hist = []
        for item in raw["action_history"]:
            if not isinstance(item, dict):
                continue
            try:
                fam = parse_family_wire(item.get("family"))
            except TickValidationError:
                continue
            at_ms = item.get("at_utc_ms", 0)
            if isinstance(at_ms, int) and not isinstance(at_ms, bool) and at_ms >= 0:
                cleaned_hist.append({"family": fam, "at_utc_ms": at_ms, "ok": bool(item.get("ok", True))})
        out["action_history"] = cleaned_hist[-MAX_ACTION_HISTORY:]

    if isinstance(raw.get("family_failure_backoff"), dict):
        clean_bo: dict[str, dict[str, int]] = {}
        for k, bo in sorted(raw["family_failure_backoff"].items()):
            if not isinstance(bo, dict):
                continue
            try:
                fam = parse_family_wire(k)
            except TickValidationError:
                continue
            cf = bo.get("consecutive_failures")
            until = bo.get("cooldown_until_utc_ms")
            if (
                isinstance(cf, int)
                and not isinstance(cf, bool)
                and isinstance(until, int)
                and not isinstance(until, bool)
                and until >= 0
            ):
                clean_bo[fam] = {
                    "consecutive_failures": max(1, min(MAX_CONSECUTIVE_FAILURES, cf)),
                    "cooldown_until_utc_ms": until,
                }
                if len(clean_bo) >= MAX_ACTION_HISTORY:
                    break
        out["family_failure_backoff"] = clean_bo

    if isinstance(raw.get("delayed_effects"), list):
        cleaned_eff = []
        for eff in raw["delayed_effects"]:
            if not isinstance(eff, dict):
                continue
            due = eff.get("due_at_utc_ms")
            if not isinstance(due, int) or isinstance(due, bool) or due < 0:
                continue
            try:
                fam = parse_family_wire(eff.get("family", "brief_nudge"))
            except TickValidationError:
                continue
            nd_raw = eff.get("need_deltas") if isinstance(eff.get("need_deltas"), dict) else {}
            nd = {
                k: _milli_to_float(_float_to_milli_clamped(v, -500, 500, 0))
                for k, v in nd_raw.items()
                if k in NEED_KEYS
            }
            eff_id = str(eff.get("id") or "after").strip()[:MAX_EFFECT_ID_CHARS] or "after"
            cleaned_eff.append(
                {
                    "id": eff_id,
                    "due_at_utc_ms": due,
                    "family": fam,
                    "mood_delta": _milli_to_float(_float_to_milli_clamped(eff.get("mood_delta", 0.0), -500, 500, 0)),
                    "need_deltas": nd,
                    "felt": str(eff.get("felt") or "").strip()[:MAX_NOTE_CHARS],
                }
            )
        out["delayed_effects"] = cleaned_eff[:MAX_DELAYED_EFFECTS]

    return out


def world_state_hash(signals: dict[str, Any]) -> str:
    try:
        sig_norm = resolve_failure_signature(
            int(signals["run_all_exit_code"]), str(signals.get("failure_signature") or "")
        )
    except (DiarySealError, TickValidationError):
        sig_norm = "invalid"
    canonical = (
        f"run_all={int(signals['run_all_exit_code'])}|"
        f"sig={sig_norm}|"
        f"aging={int(signals['aging_thread_count'])}|"
        f"oldest_h={int(signals['oldest_thread_hours'])}|"
        f"passions={int(signals['passion_count'])}|"
        f"plans={int(signals['active_plan_count'])}|"
        f"waiting={int(signals['waiting_room_count'])}|"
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
    """Extract strictly structural counts from a workspace copy (fail-closed Diary seal)."""
    verify_workspace_diary_seal(workspace)
    validated_sig = resolve_failure_signature(run_all_exit_code, failure_signature)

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
        "failure_signature": validated_sig,
        "aging_thread_count": aging_count,
        "oldest_thread_hours": oldest_hours,
        "passion_count": passion_count,
        "active_plan_count": active_plan_count,
        "waiting_room_count": max(0, int(waiting_room_count)),
        "is_brief_pass": bool(is_brief_pass),
        "gpu_idle": bool(gpu_idle),
    }


def recent_family_count(state: dict[str, Any], family: str, now_utc_ms: int) -> int:
    fam_key = parse_family_wire(family)
    cutoff = max(0, int(now_utc_ms) - HABITUATION_WINDOW_MS)
    return sum(
        1
        for entry in state.get("action_history", [])
        if entry.get("family") == fam_key and int(entry.get("at_utc_ms", 0)) >= cutoff
    )


def effective_wake_threshold_milli(state: dict[str, Any], family: str, now_utc_ms: int) -> int:
    base = _float_to_milli_clamped(state["wake_threshold"], 300, 980, DEFAULT_WAKE_THRESHOLD_MILLI)
    relief_m = habituation_relief_milli_for_count(recent_family_count(state, family, now_utc_ms))
    if relief_m <= HABITUATION_LOCKOUT_RELIEF_MILLI:
        penalized = base + HABITUATION_THRESHOLD_PENALTY_MILLI
        return 1_001 if penalized >= 1_000 else penalized
    return base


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
    fam_key = parse_family_wire(family)
    state = normalize_state(raw_state)
    relief_m = habituation_relief_milli_for_count(recent_family_count(state, fam_key, now_utc_ms))
    is_setback = (not ok) or bool(rejected_approval)

    mood_m = _float_to_milli_clamped(state["feeling"]["mood"], -1_000, 1_000, 200)
    energy_m = _float_to_milli_clamped(state["feeling"]["energy"], -1_000, 1_000, 600)

    def _add_need(need_name: str, delta_m: int) -> None:
        cur = _float_to_milli_clamped(state["needs"][need_name], 0, 1_000, 250)
        state["needs"][need_name] = _milli_to_float(max(0, min(1_000, cur + delta_m)))

    if is_setback:
        state["feeling"]["mood"] = _milli_to_float(max(-1_000, min(1_000, mood_m + SETBACK_MOOD_MILLI)))
        state["feeling"]["energy"] = _milli_to_float(
            max(-1_000, min(1_000, energy_m + SETBACK_ENERGY_MILLI))
        )
        _add_need("quiet", 250)
        _add_need(primary_need_for_family(fam_key), SETBACK_NEED_RELIEF_MILLI)

        bo_map = dict(state["family_failure_backoff"])
        prev_fail = int((bo_map.get(fam_key) or {}).get("consecutive_failures", 0))
        next_fail = min(MAX_CONSECUTIVE_FAILURES, prev_fail + 1)
        shift = min(5, max(0, next_fail - 1))
        cooldown_ms = min(FAILURE_BACKOFF_MAX_MS, FAILURE_BACKOFF_BASE_MS * (1 << shift))
        if len(bo_map) >= MAX_ACTION_HISTORY and fam_key not in bo_map:
            bo_map.pop(sorted(bo_map.keys())[0])
        bo_map[fam_key] = {
            "consecutive_failures": next_fail,
            "cooldown_until_utc_ms": int(now_utc_ms) + cooldown_ms,
        }
        state["family_failure_backoff"] = bo_map
    else:
        win_delta = (WIN_MOOD_MILLI * relief_m) // MILLI_SCALE
        state["feeling"]["mood"] = _milli_to_float(max(-1_000, min(1_000, mood_m + win_delta)))
        e_delta = GARDEN_ENERGY_MILLI if fam_key == "wiki_garden" else WIN_ENERGY_MILLI
        state["feeling"]["energy"] = _milli_to_float(max(-1_000, min(1_000, energy_m + e_delta)))
        need_relief = -((350 * relief_m) // MILLI_SCALE)
        _add_need(primary_need_for_family(fam_key), need_relief)
        state["family_failure_backoff"].pop(fam_key, None)

        if fam_key == "brief_nudge":
            effs = list(state["delayed_effects"])
            if len(effs) >= MAX_DELAYED_EFFECTS:
                effs.pop(0)
            effs.append(
                {
                    "id": f"brief-after-{int(now_utc_ms)}"[:MAX_EFFECT_ID_CHARS],
                    "due_at_utc_ms": int(now_utc_ms) + BRIEF_AFTER_DELAY_MS,
                    "family": "brief_nudge",
                    "mood_delta": 0.0,
                    "need_deltas": {"quiet": 0.15},
                    "felt": "Morning brief settled; giving quiet space unless engaged.",
                }
            )
            state["delayed_effects"] = effs

    hist = list(state["action_history"])
    hist.append({"family": fam_key, "at_utc_ms": int(now_utc_ms), "ok": not is_setback})
    state["action_history"] = hist[-MAX_ACTION_HISTORY:]

    new_relief_m = habituation_relief_milli_for_count(recent_family_count(state, fam_key, now_utc_ms))
    if new_relief_m <= HABITUATION_LOCKOUT_RELIEF_MILLI:
        state["last_habituation_note"] = (
            f"{fam_key} did less than earlier (repeated recently); stepping back."
        )[:MAX_NOTE_CHARS]

    state["updated_at_utc_ms"] = max(int(state["updated_at_utc_ms"]), int(now_utc_ms))
    state["feeling"]["words"] = describe_feeling(
        state["feeling"]["mood"], state["feeling"]["energy"], state["needs"]
    )
    return state


def step_tick(raw_state: Any, signals: dict[str, Any]) -> tuple[dict[str, Any], dict[str, Any]]:
    """Run one zero-LLM Sense -> Feel -> Habituation/Backoff -> WakeGate step."""
    validated_sig = resolve_failure_signature(
        int(signals["run_all_exit_code"]), str(signals.get("failure_signature") or "")
    )
    state = normalize_state(raw_state)
    now = int(signals["now_utc_ms"])
    utc_day = now // DAY_MS

    def _add_need(need_name: str, delta_m: int) -> None:
        cur = _float_to_milli_clamped(state["needs"][need_name], 0, 1_000, 250)
        state["needs"][need_name] = _milli_to_float(max(0, min(1_000, cur + delta_m)))

    # 1. Fire due delayed `after` effects once.
    fired_after = 0
    remaining = []
    for eff in state["delayed_effects"]:
        if int(eff["due_at_utc_ms"]) <= now:
            mood_m = _float_to_milli_clamped(state["feeling"]["mood"], -1_000, 1_000, 200)
            dm = _float_to_milli_clamped(eff.get("mood_delta", 0.0), -500, 500, 0)
            state["feeling"]["mood"] = _milli_to_float(max(-1_000, min(1_000, mood_m + dm)))
            for k, delta in (eff.get("need_deltas") or {}).items():
                if k in NEED_KEYS:
                    _add_need(k, _float_to_milli_clamped(delta, -500, 500, 0))
            fired_after += 1
        else:
            remaining.append(eff)
    state["delayed_effects"] = remaining

    pre_drift_quiet_m = _float_to_milli_clamped(state["needs"]["quiet"], 0, 1_000, 200)

    # 2. Integer time-based drift (backward clock skew yields 0 elapsed).
    prev_ts = int(state["updated_at_utc_ms"])
    elapsed_ms = max(0, now - prev_ts) if prev_ts > 0 else 0
    elapsed_min = min(240, elapsed_ms // 60_000)
    if elapsed_min > 0:
        _add_need("curiosity", (10 * elapsed_min) // 60)
        _add_need("creation", (10 * elapsed_min) // 60)
        lh = int(signals["local_hour"])
        q_delta = (150 * elapsed_min) // 60 if (lh >= 22 or lh < 8) else -((50 * elapsed_min) // 60)
        _add_need("quiet", q_delta)
        e_now = _float_to_milli_clamped(state["feeling"]["energy"], -1_000, 1_000, 600)
        state["feeling"]["energy"] = _milli_to_float(
            max(-1_000, min(1_000, e_now + (20 * elapsed_min) // 60))
        )

    # 3. Structural world deltas.
    w_hash = world_state_hash(signals)
    state_changed = state["last_world_state_hash"] != w_hash

    has_failure = int(signals["run_all_exit_code"]) != 0 and bool(validated_sig)
    already_emitted_today = has_failure and (state["emitted_failure_sigs_day"].get(validated_sig) == utc_day)
    same_as_last_sig = has_failure and (state["last_failure_signature"] == validated_sig)
    new_failure = has_failure and (not same_as_last_sig) and (not already_emitted_today)
    flap_deduped = has_failure and (not same_as_last_sig) and already_emitted_today

    if int(signals["run_all_exit_code"]) == 0:
        state["last_failure_signature"] = None
    elif new_failure:
        _add_need("maintenance", 450)

    aging = int(signals.get("aging_thread_count", 0))
    oldest_h = int(signals.get("oldest_thread_hours", 0))
    if state_changed and aging > 0 and oldest_h >= 24:
        bump = min(200, 40 * min(5, aging))
        _add_need("follow_through", bump)
    if state_changed and int(signals.get("active_plan_count", 0)) > 0:
        _add_need("creation", 20)

    # Clamp backward clock skew.
    state["updated_at_utc_ms"] = max(prev_ts, now)
    state["feeling"]["words"] = describe_feeling(
        state["feeling"]["mood"], state["feeling"]["energy"], state["needs"]
    )
    state["emitted_failure_sigs_day"] = {
        k: d for k, d in state["emitted_failure_sigs_day"].items() if d >= max(0, utc_day - 1)
    }

    def _backoff_until(fam_key: str) -> int | None:
        bo = state["family_failure_backoff"].get(fam_key)
        return int(bo["cooldown_until_utc_ms"]) if isinstance(bo, dict) else None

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

    if flap_deduped:
        state["last_failure_signature"] = validated_sig
        state["last_world_state_hash"] = w_hash
        return _skip("flap_dedup_suppressed")

    if new_failure:
        until = _backoff_until("health_check")
        if until is not None and now < until:
            state["last_world_state_hash"] = w_hash
            return _skip("failure_backoff_active")
        state["last_failure_signature"] = validated_sig
        if len(state["emitted_failure_sigs_day"]) >= MAX_EMITTED_SIGS:
            state["emitted_failure_sigs_day"].pop(sorted(state["emitted_failure_sigs_day"].keys())[0])
        state["emitted_failure_sigs_day"][validated_sig] = utc_day
        state["last_world_state_hash"] = w_hash
        return _propose(
            "health_check",
            "new_failure_signature",
            "high",
            "Background workspace health check failed",
            f"The sandboxed workspace check exited with code {int(signals['run_all_exit_code'])} "
            f"(digest {validated_sig}). Inspect the latest read-only report and summarize what changed.",
        )

    if signals.get("is_brief_pass"):
        state["last_world_state_hash"] = w_hash
        if state["last_brief_utc_day"] == utc_day:
            return _skip("brief_already_emitted_today")
        if not signals.get("gpu_idle", True):
            return _skip("gpu_busy_deferred")
        until = _backoff_until("brief_nudge")
        if until is not None and now < until:
            return _skip("failure_backoff_active")
        state["last_brief_utc_day"] = utc_day
        return _propose(
            "brief_nudge",
            "scheduled_brief",
            "normal",
            "Morning brief check-in",
            "Prepare today's concise morning brief from the overnight workspace summary and waiting room count.",
        )

    if not signals.get("gpu_idle", True):
        state["last_world_state_hash"] = w_hash
        return _skip("gpu_busy_deferred")

    post_drift_quiet_m = _float_to_milli_clamped(state["needs"]["quiet"], 0, 1_000, 200)
    if pre_drift_quiet_m >= QUIET_SUPPRESS_MILLI or post_drift_quiet_m >= QUIET_SUPPRESS_MILLI:
        state["last_world_state_hash"] = w_hash
        return _skip("quiet_suppressed")

    top_need = ACTION_NEEDS[0]
    top_val_m = _float_to_milli_clamped(state["needs"][top_need], 0, 1_000, 250)
    for k in ACTION_NEEDS:
        vm = _float_to_milli_clamped(state["needs"][k], 0, 1_000, 250)
        if vm > top_val_m:
            top_need, top_val_m = k, vm

    family = family_for_need(top_need)
    base_thresh_m = _float_to_milli_clamped(state["wake_threshold"], 300, 980, DEFAULT_WAKE_THRESHOLD_MILLI)
    eff_thresh_m = effective_wake_threshold_milli(state, family, now)

    state["last_world_state_hash"] = w_hash
    until = _backoff_until(family)
    if until is not None and now < until:
        return _skip("failure_backoff_active")

    if top_val_m < eff_thresh_m:
        reason = "habituation_cooled_down" if top_val_m >= base_thresh_m else "no_change_keep_going"
        return _skip(reason)

    copy_map = {
        "maintenance": (
            "Workspace tidying check",
            "Review workspace status and note any stale links or checks needing attention (read-only).",
        ),
        "curiosity": (
            "Curiosity thread check-in",
            f"Inspect the oldest open curiosity item ({int(signals['passion_count'])} tracked) and draft one concise follow-up note.",
        ),
        "creation": (
            "Active plan next step",
            f"Check active project plan bullets ({int(signals['active_plan_count'])} tracked) and suggest one bounded, verifiable next step.",
        ),
        "follow_through": (
            "Aging thread follow-up",
            f"Inspect {aging} unresolved decision/thread marker(s) (oldest {oldest_h}h) and propose one clear resolution.",
        ),
    }
    title, prompt = copy_map[top_need]
    return _propose(family, "need_threshold_crossed", "low", title, prompt)


def build_now_telemetry(state: dict[str, Any], now_utc_ms: int) -> dict[str, Any]:
    all_fams = set(BUILTIN_FAMILIES)
    for entry in state.get("action_history", []):
        if isinstance(entry.get("family"), str):
            all_fams.add(entry["family"])
    for k in state.get("family_failure_backoff", {}).keys():
        all_fams.add(k)

    habituated = []
    backed_off = []
    for fam in sorted(all_fams):
        if habituation_relief_milli_for_count(recent_family_count(state, fam, now_utc_ms)) <= HABITUATION_LOCKOUT_RELIEF_MILLI:
            habituated.append(fam)
        bo = state.get("family_failure_backoff", {}).get(fam)
        if isinstance(bo, dict) and int(now_utc_ms) < int(bo.get("cooldown_until_utc_ms", 0)):
            backed_off.append(fam)

    return {
        "v": TICK_SCHEMA_VERSION,
        "at_utc_ms": int(now_utc_ms),
        "feeling": state["feeling"],
        "needs": state["needs"],
        "wake_skipped_total": int(state["wake_skipped_total"]),
        "proposals_emitted_total": int(state["proposals_emitted_total"]),
        "pending_after_count": len(state["delayed_effects"]),
        "habituated_families": habituated,
        "backed_off_families": backed_off,
        "last_reason_code": state["last_reason_code"],
    }


def load_state_file(path: Path) -> Any:
    if not path.exists():
        return None
    try:
        st = path.stat()
    except OSError as exc:
        raise DiarySealError(f"cannot stat state file: {exc}") from exc
    if st.st_size > MAX_TICK_STATE_BYTES:
        raise TickValidationError(f"state file exceeds {MAX_TICK_STATE_BYTES} bytes")
    try:
        raw_text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise DiarySealError(f"cannot read state file: {exc}") from exc
    if contains_diary_marker(raw_text):
        raise DiarySealError("diary reference in state file")
    try:
        return json.loads(raw_text)
    except json.JSONDecodeError as exc:
        raise TickValidationError(f"corrupt state JSON: {exc}") from exc


def atomic_write_json(path: Path, payload: dict[str, Any], *, max_bytes: int | None = None) -> None:
    text = json.dumps(payload, indent=2, sort_keys=True) + "\n"
    encoded = text.encode("utf-8")
    if max_bytes is not None and len(encoded) > max_bytes:
        raise TickValidationError(f"serialized payload exceeds {max_bytes} bytes")
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=str(path.parent))
    try:
        with os.fdopen(fd, "wb") as fh:
            fh.write(encoded)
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
    parser.add_argument("--workspace", type=Path, default=None)
    parser.add_argument("--state", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--mode", choices=("day", "brief"), default="day")
    parser.add_argument("--now-ms", type=int, default=None)
    parser.add_argument("--local-hour", type=int, default=None)
    parser.add_argument("--run-all-exit", type=int, default=0)
    parser.add_argument("--failure-sig", default="")
    parser.add_argument("--waiting-count", type=int, default=0)
    parser.add_argument("--gpu-idle", choices=("0", "1"), default="1")
    parser.add_argument("--record-outcome", choices=("ok", "fail", "rejected"), default=None)
    parser.add_argument("--family", default=None)
    args = parser.parse_args(argv)

    now_ms = args.now_ms if args.now_ms is not None else int(datetime.now(timezone.utc).timestamp() * 1000)
    local_hour = args.local_hour if args.local_hour is not None else datetime.fromtimestamp(now_ms / 1000.0, tz=timezone.utc).hour

    try:
        raw_state = load_state_file(args.state)
        if args.record_outcome is not None:
            if not args.family:
                raise TickValidationError("--family is required with --record-outcome")
            next_state = record_outcome(
                raw_state,
                family=args.family,
                ok=(args.record_outcome == "ok"),
                rejected_approval=(args.record_outcome == "rejected"),
                now_utc_ms=now_ms,
            )
            atomic_write_json(args.out / "tick_state.json", next_state, max_bytes=MAX_TICK_STATE_BYTES)
            atomic_write_json(args.out / "telemetry" / "now.json", build_now_telemetry(next_state, now_ms))
            return 0

        if args.workspace is None:
            raise TickValidationError("--workspace is required for tick step")
        signals = sense_workspace(
            args.workspace,
            now_utc_ms=now_ms,
            local_hour=local_hour,
            run_all_exit_code=args.run_all_exit,
            failure_signature=args.failure_sig,
            waiting_room_count=args.waiting_count,
            is_brief_pass=(args.mode == "brief"),
            gpu_idle=(args.gpu_idle == "1"),
        )
        next_state, decision = step_tick(raw_state, signals)
    except DiarySealError as exc:
        print(f"REFUSED: {exc}", file=sys.stderr)
        return 3
    except TickValidationError as exc:
        print(f"INVALID: {exc}", file=sys.stderr)
        return 2

    atomic_write_json(args.out / "tick_state.json", next_state, max_bytes=MAX_TICK_STATE_BYTES)
    atomic_write_json(args.out / "telemetry" / "now.json", build_now_telemetry(next_state, now_ms))
    proposal_path = args.out / "tick_proposal.json"
    if decision["decision"] == "propose":
        atomic_write_json(proposal_path, decision["proposal"])
    else:
        try:
            proposal_path.unlink(missing_ok=True)
        except OSError:
            pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
