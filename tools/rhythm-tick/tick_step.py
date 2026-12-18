#!/usr/bin/env python3
"""Wave 4 Mechanic 1: Zero-LLM Background Check-In (Sealed Companion Script).

Pure Python standard-library implementation of the deterministic zero-LLM tick engine
with bit-exact integer milli-unit parity against `rs/crates/autorouter/src/tick.rs`:
- Zero network calls, zero LLM calls, zero third-party packages.
- Structural Diary isolation:
  1. In production, invoked via `run-sealed-tick.sh` inside a read-only container with
     ONLY the non-Diary workspace (:ro) and tick output dir (:rw) mounted, so the Diary
     is physically absent from the container mount namespace.
  2. Rust (`autorouter::tick` + `noevia-server::agents_tick`) is the single authority
     running canonical Unicode/percent Diary matching and control-char/non-UTF-8 rejection
     on everything this runner returns.
  3. Here, `verify_workspace_diary_seal` acts as a structural defence-in-depth filesystem
     seal: resolves realpath of the workspace root and every entry (all must stay strictly
     under root), refuses symlinks outright via `lstat`/`O_NOFOLLOW`, refuses non-regular
     files (FIFOs/sockets/devices) and `.db`/`.sqlite*` files, and fails closed on `OSError`.
- Exact integer milli-unit math (`1000 == 1.000`, IEEE half-to-even rounding) with
  pre-scale float clamping, flat `"tool_task:<slug>"` wire format, pending-proposal
  cooldown, per-family AND per-need exponential failure backoff, deterministic `< 32 KiB`
  state trimming, fail-closed stale proposal cleanup, and `--record-outcome` / `--gpu-idle`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import stat
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

TICK_SCHEMA_VERSION = 1

MILLI_SCALE = 1000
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
PENDING_PROPOSAL_COOLDOWN_MS = 6 * 3_600_000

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
MAX_WORKSPACE_SCAN_ENTRIES = 10_000

NEED_KINDS = ("maintenance", "curiosity", "creation", "follow_through", "quiet")
ACTION_NEEDS = ("maintenance", "follow_through", "creation", "curiosity")
BUILTIN_FAMILIES = (
    "health_check",
    "brief_nudge",
    "passion_explore",
    "thread_followup",
    "wiki_garden",
)

FORBIDDEN_DB_SUFFIXES = (".db", ".sqlite", ".sqlite3", ".db-wal", ".db-shm")
FORBIDDEN_PATH_SEGMENTS = (
    "diary",
    "diaries",
    "noevia-diary",
    "noevia_diary",
    "diaryro",
    "diary-ro",
    "diary-reader",
    "cowork-diary-extras",
)

HEX_RE = re.compile(r"\A[0-9a-fA-F]{1,64}\Z")
EXIT_SIG_RE = re.compile(r"\Aexit-[0-9a-fA-F]{8}\Z")
SLUG_BAD_RE = re.compile(r"[^a-zA-Z0-9_-]+")


class DiarySealError(RuntimeError):
    """Raised when structural filesystem seal or containment check fails."""


class TickValidationError(ValueError):
    """Raised when tick signals, state, or CLI arguments fail fail-closed validation."""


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


def _path_has_forbidden_segment(path_str: str) -> bool:
    if _has_control_chars(path_str):
        return True
    lower = path_str.replace("\\", "/").lower()
    if "/var/lib/noevia-diary" in lower or "noevia-diary" in lower or "noevia_diary" in lower:
        return True
    for seg in lower.split("/"):
        if not seg:
            continue
        if seg in FORBIDDEN_PATH_SEGMENTS or any(seg.endswith(suf) for suf in FORBIDDEN_DB_SUFFIXES):
            return True
    return False


def _milli_to_float(milli: int) -> float:
    return milli / float(MILLI_SCALE)


def _float_to_milli_clamped(val: Any, lo_m: int, hi_m: int, default_m: int) -> int:
    if isinstance(val, bool) or not isinstance(val, (int, float)):
        return default_m
    f = float(val)
    if not math.isfinite(f):
        return default_m
    # Clamp BEFORE multiplying by 1000 so huge finite floats like 1e306 never overflow.
    lo_f = lo_m / float(MILLI_SCALE)
    hi_f = hi_m / float(MILLI_SCALE)
    if f < lo_f:
        f = lo_f
    elif f > hi_f:
        f = hi_f
    m = int(round(f * MILLI_SCALE))
    return max(lo_m, min(hi_m, m))


def _sanitize_slug(raw: str) -> str:
    cleaned = SLUG_BAD_RE.sub("", raw)[:MAX_TOOL_SLUG_CHARS].lower()
    return cleaned if cleaned else "unknown"


def _truncate_chars(text: str, limit: int) -> str:
    return text[:limit]


def parse_family_wire(raw: Any) -> str:
    """Parse canonical flat family string matching Rust `TickActionFamily::parse_wire`."""
    if not isinstance(raw, str):
        raise TickValidationError("invalid_family_type")
    if _has_control_chars(raw):
        raise TickValidationError("control_chars_in_family")
    trimmed = raw.strip()
    if trimmed in BUILTIN_FAMILIES:
        return trimmed
    if trimmed.startswith("tool_task:"):
        rest = trimmed[len("tool_task:") :]
        if not rest or _path_has_forbidden_segment(rest):
            raise TickValidationError("invalid_tool_task_family")
        slug = _sanitize_slug(rest)
        if slug == "unknown":
            raise TickValidationError("invalid_tool_task_slug")
        return f"tool_task:{slug}"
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
    """Validate failure signature strictly (`[0-9a-fA-F]{1,64}` or `exit-[0-9a-f]{8}`)."""
    if not isinstance(raw, str) or _has_control_chars(raw):
        raise TickValidationError("invalid_failure_signature")
    trimmed = raw.strip()
    if not trimmed:
        raise TickValidationError("empty_failure_signature")
    if EXIT_SIG_RE.match(trimmed):
        return trimmed.lower()
    if HEX_RE.match(trimmed):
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
            code_u32 = exit_code & 0xFFFFFFFF
            return f"exit-{code_u32:08x}"
        return ""
    return validate_failure_signature(trimmed)


def _open_dir_nofollow(path: str, dir_fd: int | None = None) -> int:
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_DIRECTORY", 0)
    if dir_fd is None:
        return os.open(path, flags)
    return os.open(path, flags, dir_fd=dir_fd)


def _read_regular_file_nofollow(dfd: int, name: str, expected_dev: int, expected_ino: int) -> bytes:
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(name, flags, dir_fd=dfd)
    try:
        fst = os.fstat(fd)
        if not stat.S_ISREG(fst.st_mode):
            raise DiarySealError("non_regular_file_refused")
        if fst.st_dev != expected_dev or fst.st_ino != expected_ino:
            raise DiarySealError("file_replaced_during_scan")
        if fst.st_size > MAX_WORKSPACE_SCAN_FILE_BYTES:
            raise DiarySealError("workspace_file_exceeds_scan_limit")
        chunks: list[bytes] = []
        remaining = MAX_WORKSPACE_SCAN_FILE_BYTES + 1
        while True:
            chunk = os.read(fd, min(65536, remaining))
            if not chunk:
                break
            chunks.append(chunk)
            remaining -= len(chunk)
            if remaining <= 0:
                raise DiarySealError("workspace_file_exceeds_scan_limit")
        return b"".join(chunks)
    finally:
        os.close(fd)


def verify_workspace_diary_seal(
    workspace: Path,
    capture_rel_paths: tuple[str, ...] = (),
) -> dict[str, str]:
    """Structural defence-in-depth filesystem seal over `workspace` (fail-closed).

    - Refuses symlink workspace root or non-directory root (`lstat`).
    - Resolves `ws_real = os.path.realpath(workspace, strict=True)` and checks root path.
    - Walks subdirectories strictly via `dir_fd` + `O_NOFOLLOW | O_DIRECTORY`:
      - refuses ALL symlinks outright (files AND directories),
      - refuses ALL non-regular files (FIFOs, sockets, device nodes),
      - enforces `os.path.realpath` containment strictly under `ws_real + os.sep`,
      - refuses `.db`/`.sqlite*` files and forbidden Diary path segments,
      - opens regular files via `O_NOFOLLOW` + `fstat` identity check,
      - fails closed on ANY `OSError`.
    - Optionally captures UTF-8 text of requested relative workspace files in the SAME
      `dir_fd` + `O_NOFOLLOW` pass, eliminating any double-open TOCTOU in `sense_workspace`.
    """
    ws_str = str(workspace)
    if _path_has_forbidden_segment(ws_str):
        raise DiarySealError("forbidden_workspace_root_path")
    try:
        root_lst = os.lstat(workspace)
    except OSError as exc:
        raise DiarySealError(f"workspace_lstat_failed:{exc.errno}") from exc
    if stat.S_ISLNK(root_lst.st_mode):
        raise DiarySealError("workspace_root_symlink_refused")
    if not stat.S_ISDIR(root_lst.st_mode):
        raise DiarySealError("workspace_root_not_directory")

    try:
        ws_real = os.path.realpath(workspace, strict=True)
        real_lst = os.lstat(ws_real)
    except OSError as exc:
        raise DiarySealError(f"workspace_realpath_failed:{exc.errno}") from exc
    if not stat.S_ISDIR(real_lst.st_mode):
        raise DiarySealError("workspace_real_not_directory")
    if _path_has_forbidden_segment(ws_real):
        raise DiarySealError("forbidden_workspace_realpath")

    wanted = set(capture_rel_paths)
    captured: dict[str, str] = {}
    ws_prefix = ws_real if ws_real.endswith(os.sep) else ws_real + os.sep
    entries_seen = 0

    def walk_dir(dfd: int, rel_prefix: str, cur_abs: str) -> None:
        nonlocal entries_seen
        try:
            names = sorted(os.listdir(dfd))
        except OSError as exc:
            raise DiarySealError(f"workspace_listdir_failed:{exc.errno}") from exc

        for name in names:
            entries_seen += 1
            if entries_seen > MAX_WORKSPACE_SCAN_ENTRIES:
                raise DiarySealError("workspace_entry_limit_exceeded")
            if _has_control_chars(name) or "/" in name or "\\" in name:
                raise DiarySealError("invalid_workspace_entry_name")
            rel = f"{rel_prefix}/{name}" if rel_prefix else name
            if _path_has_forbidden_segment(rel):
                raise DiarySealError("forbidden_workspace_entry_path")

            try:
                st = os.lstat(name, dir_fd=dfd)
            except OSError as exc:
                raise DiarySealError(f"workspace_entry_lstat_failed:{exc.errno}") from exc

            if stat.S_ISLNK(st.st_mode):
                raise DiarySealError(f"symlink_refused:{rel}")

            entry_abs = os.path.join(cur_abs, name)
            try:
                entry_real = os.path.realpath(entry_abs, strict=True)
            except OSError as exc:
                raise DiarySealError(f"workspace_entry_realpath_failed:{exc.errno}") from exc
            if not entry_real.startswith(ws_prefix):
                raise DiarySealError(f"workspace_escape_refused:{rel}")

            if stat.S_ISDIR(st.st_mode):
                try:
                    child_fd = _open_dir_nofollow(name, dir_fd=dfd)
                except OSError as exc:
                    raise DiarySealError(f"workspace_open_dir_failed:{exc.errno}") from exc
                try:
                    cst = os.fstat(child_fd)
                    if not stat.S_ISDIR(cst.st_mode) or cst.st_dev != st.st_dev or cst.st_ino != st.st_ino:
                        raise DiarySealError("dir_replaced_during_scan")
                    walk_dir(child_fd, rel, entry_real)
                finally:
                    os.close(child_fd)
            elif stat.S_ISREG(st.st_mode):
                try:
                    raw = _read_regular_file_nofollow(dfd, name, st.st_dev, st.st_ino)
                except DiarySealError:
                    raise
                except OSError as exc:
                    raise DiarySealError(f"workspace_read_failed:{exc.errno}") from exc
                if rel in wanted:
                    if b"\x00" in raw:
                        raise DiarySealError(f"nul_byte_in_workspace_file:{rel}")
                    try:
                        text = raw.decode("utf-8")
                    except UnicodeDecodeError as exc:
                        raise DiarySealError(f"non_utf8_workspace_file:{rel}") from exc
                    captured[rel] = text
            else:
                raise DiarySealError(f"non_regular_file_refused:{rel}")

    try:
        root_fd = _open_dir_nofollow(ws_real)
    except OSError as exc:
        raise DiarySealError(f"workspace_open_root_failed:{exc.errno}") from exc
    try:
        rfst = os.fstat(root_fd)
        if not stat.S_ISDIR(rfst.st_mode) or rfst.st_dev != real_lst.st_dev or rfst.st_ino != real_lst.st_ino:
            raise DiarySealError("workspace_root_replaced")
        walk_dir(root_fd, "", ws_real)
    finally:
        os.close(root_fd)

    return captured


def habituation_relief_milli_for_count(recent_count: int) -> int:
    if recent_count == 0:
        return 1000
    if recent_count == 1:
        return 500
    if recent_count == 2:
        return 250
    return HABITUATION_FLOOR_MILLI


def habituation_relief_for_count(recent_count: int) -> float:
    return _milli_to_float(habituation_relief_milli_for_count(recent_count))


def describe_feeling(mood: float, energy: float, needs: dict[str, float]) -> str:
    mood_m = _float_to_milli_clamped(mood, -1000, 1000, 200)
    energy_m = _float_to_milli_clamped(energy, -1000, 1000, 600)
    quiet_m = _float_to_milli_clamped(needs.get("quiet", 0.2), 0, 1000, 200)

    if quiet_m >= QUIET_SUPPRESS_MILLI:
        return "Quietly holding back and giving space."
    if mood_m <= -300:
        return "Bruised from a recent setback; cautious and reflective."
    if energy_m <= 150:
        return "Low energy; preferring rest or light tidying."

    best_k = "maintenance"
    best_v = _float_to_milli_clamped(needs.get("maintenance", 0.25), 0, 1000, 250)
    for k in NEED_KINDS:
        v = _float_to_milli_clamped(needs.get(k, 0.25), 0, 1000, 250)
        if v > best_v:
            best_k, best_v = k, v

    if best_k == "maintenance" and best_v >= 650:
        return "Noticing unfinished maintenance; eager to keep the workspace clean."
    if best_k == "curiosity" and best_v >= 650:
        return "Curious and alert; ready to explore an open thread."
    if best_k == "creation" and best_v >= 650:
        return "Restless to build something useful next."
    if best_k == "follow_through" and best_v >= 650:
        return "Aware of aging threads that deserve follow-through."
    if mood_m >= 400 and energy_m >= 500:
        return "Steady, bright, and attentive."
    return "Calm and watchful."


def default_state() -> dict[str, Any]:
    needs = {
        "maintenance": 0.25,
        "curiosity": 0.35,
        "creation": 0.30,
        "follow_through": 0.25,
        "quiet": 0.20,
    }
    return {
        "v": TICK_SCHEMA_VERSION,
        "updated_at_utc_ms": 0,
        "feeling": {
            "mood": 0.20,
            "energy": 0.60,
            "words": describe_feeling(0.20, 0.60, needs),
        },
        "needs": needs,
        "wake_threshold": _milli_to_float(DEFAULT_WAKE_THRESHOLD_MILLI),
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


def _serialize_state_pretty(state: dict[str, Any]) -> bytes:
    return (json.dumps(state, indent=2, sort_keys=True) + "\n").encode("utf-8")


def trim_state_to_byte_budget(state: dict[str, Any]) -> None:
    """Deterministically trim oldest entries so serialized JSON fits <= MAX_TICK_STATE_BYTES."""
    for _ in range(512):
        encoded = _serialize_state_pretty(state)
        if len(encoded) <= MAX_TICK_STATE_BYTES:
            return
        hist = state.get("action_history", [])
        if hist:
            hist.pop(0)
            continue
        emitted = state.get("emitted_failure_sigs_day", {})
        if emitted:
            oldest_k = min(emitted.items(), key=lambda kv: (kv[1], kv[0]))[0]
            del emitted[oldest_k]
            continue
        effects = state.get("delayed_effects", [])
        if effects:
            oldest_idx = min(range(len(effects)), key=lambda i: (effects[i]["due_at_utc_ms"], i))
            effects.pop(oldest_idx)
            continue
        fam_bo = state.get("family_failure_backoff", {})
        if fam_bo:
            oldest_f = min(fam_bo.items(), key=lambda kv: (kv[1]["cooldown_until_utc_ms"], kv[0]))[0]
            del fam_bo[oldest_f]
            continue
        need_bo = state.get("need_failure_backoff", {})
        if need_bo:
            oldest_n = min(need_bo.items(), key=lambda kv: (kv[1]["cooldown_until_utc_ms"], kv[0]))[0]
            del need_bo[oldest_n]
            continue
        if state.get("last_habituation_note") is not None:
            state["last_habituation_note"] = None
            continue
        break


def normalize_state(raw: dict[str, Any] | None) -> dict[str, Any]:
    st = default_state()
    if not isinstance(raw, dict):
        return st

    st["v"] = TICK_SCHEMA_VERSION
    updated = raw.get("updated_at_utc_ms", 0)
    st["updated_at_utc_ms"] = int(updated) if isinstance(updated, int) and not isinstance(updated, bool) and updated >= 0 else 0

    feeling = raw.get("feeling") if isinstance(raw.get("feeling"), dict) else {}
    mood_m = _float_to_milli_clamped(feeling.get("mood", 0.2), -1000, 1000, 200)
    energy_m = _float_to_milli_clamped(feeling.get("energy", 0.6), -1000, 1000, 600)

    raw_needs = raw.get("needs") if isinstance(raw.get("needs"), dict) else {}
    defaults_m = {
        "maintenance": 250,
        "curiosity": 350,
        "creation": 300,
        "follow_through": 250,
        "quiet": 200,
    }
    needs: dict[str, float] = {}
    for k in NEED_KINDS:
        needs[k] = _milli_to_float(_float_to_milli_clamped(raw_needs.get(k), 0, 1000, defaults_m[k]))
    st["needs"] = needs
    st["feeling"] = {
        "mood": _milli_to_float(mood_m),
        "energy": _milli_to_float(energy_m),
        "words": describe_feeling(_milli_to_float(mood_m), _milli_to_float(energy_m), needs),
    }

    st["wake_threshold"] = _milli_to_float(
        _float_to_milli_clamped(raw.get("wake_threshold"), 300, 980, DEFAULT_WAKE_THRESHOLD_MILLI)
    )

    lwh = raw.get("last_world_state_hash")
    if isinstance(lwh, str) and not _has_control_chars(lwh) and HEX_RE.match(lwh):
        st["last_world_state_hash"] = lwh.lower()
    else:
        st["last_world_state_hash"] = None

    lfs = raw.get("last_failure_signature")
    if isinstance(lfs, str) and lfs.strip():
        try:
            st["last_failure_signature"] = validate_failure_signature(lfs)
        except TickValidationError:
            st["last_failure_signature"] = None
    else:
        st["last_failure_signature"] = None

    emitted_raw = raw.get("emitted_failure_sigs_day")
    clean_emitted: dict[str, int] = {}
    if isinstance(emitted_raw, dict):
        for k, v in sorted(emitted_raw.items()):
            if isinstance(v, int) and not isinstance(v, bool) and v >= 0:
                try:
                    clean_k = validate_failure_signature(k)
                    clean_emitted[clean_k] = v
                    if len(clean_emitted) >= MAX_EMITTED_SIGS:
                        break
                except TickValidationError:
                    continue
    st["emitted_failure_sigs_day"] = clean_emitted

    lbd = raw.get("last_brief_utc_day")
    st["last_brief_utc_day"] = int(lbd) if isinstance(lbd, int) and not isinstance(lbd, bool) and lbd >= 0 else None

    hist_raw = raw.get("action_history")
    clean_hist: list[dict[str, Any]] = []
    if isinstance(hist_raw, list):
        for item in hist_raw:
            if not isinstance(item, dict):
                continue
            try:
                fam = parse_family_wire(item.get("family"))
            except TickValidationError:
                continue
            at_ms = item.get("at_utc_ms", 0)
            if not isinstance(at_ms, int) or isinstance(at_ms, bool) or at_ms < 0:
                continue
            clean_hist.append(
                {
                    "family": fam,
                    "at_utc_ms": at_ms,
                    "ok": bool(item.get("ok", False)),
                }
            )
    if len(clean_hist) > MAX_ACTION_HISTORY:
        clean_hist = clean_hist[-MAX_ACTION_HISTORY:]
    st["action_history"] = clean_hist

    bo_raw = raw.get("family_failure_backoff")
    clean_bo: dict[str, dict[str, int]] = {}
    if isinstance(bo_raw, dict):
        for k, v in sorted(bo_raw.items()):
            if not isinstance(v, dict):
                continue
            try:
                fam = parse_family_wire(k)
            except TickValidationError:
                continue
            cf = v.get("consecutive_failures", 1)
            cu = v.get("cooldown_until_utc_ms", 0)
            if isinstance(cf, int) and not isinstance(cf, bool) and isinstance(cu, int) and not isinstance(cu, bool) and cu >= 0:
                clean_bo[fam] = {
                    "consecutive_failures": max(1, min(MAX_CONSECUTIVE_FAILURES, cf)),
                    "cooldown_until_utc_ms": cu,
                }
                if len(clean_bo) >= MAX_ACTION_HISTORY:
                    break
    st["family_failure_backoff"] = clean_bo

    need_bo_raw = raw.get("need_failure_backoff")
    clean_need_bo: dict[str, dict[str, int]] = {}
    if isinstance(need_bo_raw, dict):
        for k, v in sorted(need_bo_raw.items()):
            if k not in NEED_KINDS or not isinstance(v, dict):
                continue
            cf = v.get("consecutive_failures", 1)
            cu = v.get("cooldown_until_utc_ms", 0)
            if isinstance(cf, int) and not isinstance(cf, bool) and isinstance(cu, int) and not isinstance(cu, bool) and cu >= 0:
                clean_need_bo[k] = {
                    "consecutive_failures": max(1, min(MAX_CONSECUTIVE_FAILURES, cf)),
                    "cooldown_until_utc_ms": cu,
                }
    st["need_failure_backoff"] = clean_need_bo

    pending_raw = raw.get("pending_proposal")
    if isinstance(pending_raw, dict):
        try:
            pfam = parse_family_wire(pending_raw.get("family"))
            emitted_at = pending_raw.get("emitted_at_utc_ms", 0)
            until_ms = pending_raw.get("cooldown_until_utc_ms", 0)
            if (
                isinstance(emitted_at, int)
                and not isinstance(emitted_at, bool)
                and emitted_at >= 0
                and isinstance(until_ms, int)
                and not isinstance(until_ms, bool)
                and until_ms >= 0
            ):
                st["pending_proposal"] = {
                    "family": pfam,
                    "emitted_at_utc_ms": emitted_at,
                    "cooldown_until_utc_ms": until_ms,
                }
        except TickValidationError:
            pass

    eff_raw = raw.get("delayed_effects")
    clean_eff: list[dict[str, Any]] = []
    if isinstance(eff_raw, list):
        for eff in eff_raw:
            if not isinstance(eff, dict):
                continue
            try:
                efam = parse_family_wire(eff.get("family"))
            except TickValidationError:
                continue
            eid_raw = str(eff.get("id", "after")).strip()
            felt_raw = str(eff.get("felt", "")).strip()
            if _has_control_chars(eid_raw) or _has_control_chars(felt_raw):
                raise TickValidationError("control_chars_in_delayed_effect")
            eid = _truncate_chars(eid_raw, MAX_EFFECT_ID_CHARS) or "after"
            felt = _truncate_chars(felt_raw, MAX_NOTE_CHARS)
            due = eff.get("due_at_utc_ms", 0)
            if not isinstance(due, int) or isinstance(due, bool) or due < 0:
                continue
            md = _milli_to_float(_float_to_milli_clamped(eff.get("mood_delta", 0.0), -500, 500, 0))
            nd_raw = eff.get("need_deltas") if isinstance(eff.get("need_deltas"), dict) else {}
            nd_clean: dict[str, float] = {}
            for nk, nv in nd_raw.items():
                if nk in NEED_KINDS:
                    nd_clean[nk] = _milli_to_float(_float_to_milli_clamped(nv, -500, 500, 0))
            clean_eff.append(
                {
                    "id": eid,
                    "due_at_utc_ms": due,
                    "family": efam,
                    "mood_delta": md,
                    "need_deltas": nd_clean,
                    "felt": felt,
                }
            )
            if len(clean_eff) >= MAX_DELAYED_EFFECTS:
                break
    st["delayed_effects"] = clean_eff

    note_raw = raw.get("last_habituation_note")
    if isinstance(note_raw, str):
        if _has_control_chars(note_raw):
            raise TickValidationError("control_chars_in_note")
        trimmed_note = _truncate_chars(note_raw.strip(), MAX_NOTE_CHARS)
        st["last_habituation_note"] = trimmed_note if trimmed_note else None
    else:
        st["last_habituation_note"] = None

    reason = raw.get("last_reason_code", "no_change_keep_going")
    if isinstance(reason, str) and not _has_control_chars(reason):
        st["last_reason_code"] = reason
    wst = raw.get("wake_skipped_total", 0)
    st["wake_skipped_total"] = int(wst) if isinstance(wst, int) and not isinstance(wst, bool) and wst >= 0 else 0
    pet = raw.get("proposals_emitted_total", 0)
    st["proposals_emitted_total"] = int(pet) if isinstance(pet, int) and not isinstance(pet, bool) and pet >= 0 else 0

    trim_state_to_byte_budget(st)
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


def sense_workspace(workspace: Path) -> dict[str, int]:
    """Single-pass sealed workspace sensor (zero double-open TOCTOU)."""
    rel_files = (
        "Wiki/decisions.md",
        "Wiki/open-threads.md",
        "Journal/passions.md",
        "Shared/plans.md",
    )
    captured = verify_workspace_diary_seal(workspace, capture_rel_paths=rel_files)

    aging_threads = 0
    oldest_h = 0
    for rel in ("Wiki/decisions.md", "Wiki/open-threads.md"):
        body = captured.get(rel, "")
        for line in body.splitlines():
            low = line.strip().lower()
            if low.startswith("- [ ]") or "open:" in low or "todo:" in low:
                aging_threads += 1
                oldest_h = max(oldest_h, 24)

    passion_count = 0
    for line in captured.get("Journal/passions.md", "").splitlines():
        if line.strip().startswith(("- ", "* ")):
            passion_count += 1

    active_plan_count = 0
    for line in captured.get("Shared/plans.md", "").splitlines():
        if line.strip().startswith(("- [ ]", "- ", "* ")):
            active_plan_count += 1

    return {
        "aging_thread_count": aging_threads,
        "oldest_thread_hours": oldest_h,
        "passion_count": passion_count,
        "active_plan_count": active_plan_count,
    }


def _need_milli(state: dict[str, Any], kind: str) -> int:
    return _float_to_milli_clamped(state["needs"].get(kind, 0.25), 0, 1000, 250)


def _add_need_milli(state: dict[str, Any], kind: str, delta_m: int) -> None:
    cur = _need_milli(state, kind)
    nxt = max(0, min(1000, cur + delta_m))
    state["needs"][kind] = _milli_to_float(nxt)


def _top_action_need_milli(state: dict[str, Any]) -> tuple[str, int]:
    best_k = "maintenance"
    best_v = _need_milli(state, "maintenance")
    for k in ACTION_NEEDS:
        v = _need_milli(state, k)
        if v > best_v:
            best_k, best_v = k, v
    return best_k, best_v


def recent_family_count(state: dict[str, Any], family: str, now_utc_ms: int) -> int:
    fam_key = parse_family_wire(family)
    cutoff = max(0, now_utc_ms - HABITUATION_WINDOW_MS)
    return sum(
        1
        for e in state.get("action_history", [])
        if e.get("at_utc_ms", 0) >= cutoff and e.get("family") == fam_key
    )


def habituation_relief_milli(state: dict[str, Any], family: str, now_utc_ms: int) -> int:
    return habituation_relief_milli_for_count(recent_family_count(state, family, now_utc_ms))


def effective_wake_threshold_milli(state: dict[str, Any], family: str, now_utc_ms: int) -> int:
    base = _float_to_milli_clamped(state.get("wake_threshold"), 300, 980, DEFAULT_WAKE_THRESHOLD_MILLI)
    relief = habituation_relief_milli(state, family, now_utc_ms)
    if relief <= HABITUATION_LOCKOUT_RELIEF_MILLI:
        penalized = base + HABITUATION_THRESHOLD_PENALTY_MILLI
        return 1001 if penalized >= 1000 else penalized
    return base


def failure_backoff_until(state: dict[str, Any], family: str) -> int | None:
    fam_key = parse_family_wire(family)
    bo = state.get("family_failure_backoff", {}).get(fam_key)
    if isinstance(bo, dict):
        return int(bo.get("cooldown_until_utc_ms", 0))
    return None


def need_failure_backoff_until(state: dict[str, Any], need: str) -> int | None:
    bo = state.get("need_failure_backoff", {}).get(need)
    if isinstance(bo, dict):
        return int(bo.get("cooldown_until_utc_ms", 0))
    return None


def is_family_or_need_backed_off(state: dict[str, Any], family: str, need: str, now_utc_ms: int) -> bool:
    fam_until = failure_backoff_until(state, family)
    if fam_until is not None and now_utc_ms < fam_until:
        return True
    need_until = need_failure_backoff_until(state, need)
    if need_until is not None and now_utc_ms < need_until:
        return True
    return False


def _apply_due_after_effects(state: dict[str, Any], now_utc_ms: int) -> int:
    remaining: list[dict[str, Any]] = []
    fired = 0
    for eff in state.get("delayed_effects", []):
        if eff["due_at_utc_ms"] <= now_utc_ms:
            mood_m = _float_to_milli_clamped(state["feeling"]["mood"], -1000, 1000, 200)
            dm = _float_to_milli_clamped(eff.get("mood_delta", 0.0), -500, 500, 0)
            state["feeling"]["mood"] = _milli_to_float(max(-1000, min(1000, mood_m + dm)))
            for nk, nv in eff.get("need_deltas", {}).items():
                if nk in NEED_KINDS:
                    _add_need_milli(state, nk, _float_to_milli_clamped(nv, -500, 500, 0))
            fired += 1
        else:
            remaining.append(eff)
    state["delayed_effects"] = remaining
    return fired


def _emit_skip(state: dict[str, Any], reason_code: str, whash: str, fired_after: int) -> dict[str, Any]:
    state["wake_skipped_total"] = int(state.get("wake_skipped_total", 0)) + 1
    state["last_reason_code"] = reason_code
    trim_state_to_byte_budget(state)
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
) -> dict[str, Any]:
    fam_key = parse_family_wire(family)
    top_need = primary_need_for_family(fam_key)
    top_need_val = _milli_to_float(_need_milli(state, top_need))
    relief = _milli_to_float(habituation_relief_milli(state, fam_key, now_utc_ms))
    state["proposals_emitted_total"] = int(state.get("proposals_emitted_total", 0)) + 1
    state["last_reason_code"] = reason_code
    state["pending_proposal"] = {
        "family": fam_key,
        "emitted_at_utc_ms": now_utc_ms,
        "cooldown_until_utc_ms": now_utc_ms + PENDING_PROPOSAL_COOLDOWN_MS,
    }
    trim_state_to_byte_budget(state)
    return {
        "decision": "propose",
        "proposal": {
            "schema_version": TICK_SCHEMA_VERSION,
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
        return (
            "Workspace tidying check",
            "Review workspace status and note any stale links or checks needing attention (read-only).",
        )
    if kind == "curiosity":
        return (
            "Curiosity thread check-in",
            f"Inspect the oldest open curiosity item ({int(signals.get('passion_count', 0))} tracked) and draft one concise follow-up note.",
        )
    if kind == "creation":
        return (
            "Active plan next step",
            f"Check active project plan bullets ({int(signals.get('active_plan_count', 0))} tracked) and suggest one bounded, verifiable next step.",
        )
    return (
        "Aging thread follow-up",
        f"Inspect {int(signals.get('aging_thread_count', 0))} unresolved decision/thread marker(s) (oldest {int(signals.get('oldest_thread_hours', 0))}h) and propose one clear resolution.",
    )


def _trunc_div(a: int, b: int) -> int:
    """Truncating integer division matching Rust `i32 / i32`."""
    return int(a / b)


def step_tick(state: dict[str, Any], signals: dict[str, Any]) -> tuple[dict[str, Any], dict[str, Any]]:
    st = normalize_state(state)
    validated_sig = validated_signal_failure_sig(signals)
    now = int(signals["now_utc_ms"])
    utc_day = now // DAY_MS

    # 1. Fire due delayed `after` effects once (may raise `quiet` BEFORE quiet check).
    fired_after = _apply_due_after_effects(st, now)
    pre_drift_quiet_m = _need_milli(st, "quiet")

    # 2. Deterministic integer time-based drift (backward clock skew yields 0 elapsed).
    prev_ts = int(st.get("updated_at_utc_ms", 0))
    elapsed_ms = 0 if prev_ts == 0 else max(0, now - prev_ts)
    elapsed_min = min(240, elapsed_ms // 60_000)
    local_hour = int(signals.get("local_hour", 11))
    if elapsed_min > 0:
        _add_need_milli(st, "curiosity", _trunc_div(10 * elapsed_min, 60))
        _add_need_milli(st, "creation", _trunc_div(10 * elapsed_min, 60))
        energy_m = _float_to_milli_clamped(st["feeling"]["energy"], -1000, 1000, 600)
        if local_hour >= 22 or local_hour < 6:
            _add_need_milli(st, "quiet", _trunc_div(150 * elapsed_min, 60))
            st["feeling"]["energy"] = _milli_to_float(
                max(-1000, min(1000, energy_m + _trunc_div(80 * elapsed_min, 60)))
            )
        else:
            _add_need_milli(st, "quiet", -_trunc_div(50 * elapsed_min, 60))

    # 3. Sense structural world deltas into needs (no LLM).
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
        _add_need_milli(st, "maintenance", 450)

    aging_cnt = int(signals.get("aging_thread_count", 0))
    oldest_h = int(signals.get("oldest_thread_hours", 0))
    if state_changed and aging_cnt > 0 and oldest_h >= 24:
        bump = min(200, 40 * min(5, aging_cnt))
        _add_need_milli(st, "follow_through", bump)
    if state_changed and int(signals.get("active_plan_count", 0)) > 0:
        _add_need_milli(st, "creation", 20)

    # Clamp backward clock skew: updated_at_utc_ms never moves backwards.
    st["updated_at_utc_ms"] = max(prev_ts, now)
    st["feeling"]["words"] = describe_feeling(st["feeling"]["mood"], st["feeling"]["energy"], st["needs"])

    # Prune stale previous-day failure signatures.
    min_day = max(0, utc_day - 1)
    st["emitted_failure_sigs_day"] = {
        k: d for k, d in st["emitted_failure_sigs_day"].items() if d >= min_day
    }

    # 4. Pending-proposal gate: nothing re-emits while a previous proposal awaits decision/outcome.
    if pending_active:
        st["last_world_state_hash"] = whash
        return st, _emit_skip(st, "pending_proposal_active", whash, fired_after)
    st.pop("pending_proposal", None)

    # 5. Wake Gate: urgent failure & scheduled brief first, then GPU/quiet/backoff/habituation.
    if flap_deduped:
        st["last_failure_signature"] = validated_sig
        st["last_world_state_hash"] = whash
        return st, _emit_skip(st, "flap_dedup_suppressed", whash, fired_after)

    if new_failure:
        if is_family_or_need_backed_off(st, "health_check", "maintenance", now):
            st["last_world_state_hash"] = whash
            return st, _emit_skip(st, "failure_backoff_active", whash, fired_after)
        st["last_failure_signature"] = validated_sig
        if len(st["emitted_failure_sigs_day"]) >= MAX_EMITTED_SIGS:
            first_k = sorted(st["emitted_failure_sigs_day"].keys())[0]
            del st["emitted_failure_sigs_day"][first_k]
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
        )

    gpu_idle = bool(signals.get("gpu_idle", True))
    if bool(signals.get("is_brief_pass", False)):
        st["last_world_state_hash"] = whash
        if st.get("last_brief_utc_day") == utc_day:
            return st, _emit_skip(st, "brief_already_emitted_today", whash, fired_after)
        if not gpu_idle:
            return st, _emit_skip(st, "gpu_busy_deferred", whash, fired_after)
        if is_family_or_need_backed_off(st, "brief_nudge", "follow_through", now):
            return st, _emit_skip(st, "failure_backoff_active", whash, fired_after)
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
        )

    if not gpu_idle:
        st["last_world_state_hash"] = whash
        return st, _emit_skip(st, "gpu_busy_deferred", whash, fired_after)

    if pre_drift_quiet_m >= QUIET_SUPPRESS_MILLI or _need_milli(st, "quiet") >= QUIET_SUPPRESS_MILLI:
        st["last_world_state_hash"] = whash
        return st, _emit_skip(st, "quiet_suppressed", whash, fired_after)

    top_kind, top_val_m = _top_action_need_milli(st)
    candidate_family = family_for_need(top_kind)
    base_threshold_m = _float_to_milli_clamped(st.get("wake_threshold"), 300, 980, DEFAULT_WAKE_THRESHOLD_MILLI)
    eff_threshold_m = effective_wake_threshold_milli(st, candidate_family, now)

    st["last_world_state_hash"] = whash

    if is_family_or_need_backed_off(st, candidate_family, top_kind, now):
        return st, _emit_skip(st, "failure_backoff_active", whash, fired_after)

    if top_val_m < eff_threshold_m:
        reason = "habituation_cooled_down" if top_val_m >= base_threshold_m else "no_change_keep_going"
        return st, _emit_skip(st, reason, whash, fired_after)

    title, prompt = _proposal_copy_for_need(top_kind, signals)
    return st, _emit_proposal(
        st,
        now,
        candidate_family,
        "need_threshold_crossed",
        "low",
        title,
        prompt,
        whash,
        fired_after,
    )


def record_outcome(
    state: dict[str, Any],
    family: str,
    ok: bool,
    rejected_approval: bool,
    now_utc_ms: int,
) -> dict[str, Any]:
    st = normalize_state(state)
    fam_key = parse_family_wire(family)
    primary_need = primary_need_for_family(fam_key)

    # Any resolved outcome clears the pending-proposal lock immediately.
    st.pop("pending_proposal", None)

    relief_m = habituation_relief_milli(st, fam_key, now_utc_ms)
    is_setback = (not ok) or rejected_approval
    mood_m = _float_to_milli_clamped(st["feeling"]["mood"], -1000, 1000, 200)
    energy_m = _float_to_milli_clamped(st["feeling"]["energy"], -1000, 1000, 600)

    if is_setback:
        st["feeling"]["mood"] = _milli_to_float(max(-1000, min(1000, mood_m + SETBACK_MOOD_MILLI)))
        st["feeling"]["energy"] = _milli_to_float(max(-1000, min(1000, energy_m + SETBACK_ENERGY_MILLI)))
        _add_need_milli(st, "quiet", 250)
        _add_need_milli(st, primary_need, SETBACK_NEED_RELIEF_MILLI)

        prev_bo = st["family_failure_backoff"].get(fam_key)
        prev_fail = int(prev_bo["consecutive_failures"]) if isinstance(prev_bo, dict) else 0
        next_fail = min(MAX_CONSECUTIVE_FAILURES, prev_fail + 1)
        shift = min(5, max(0, next_fail - 1))
        cooldown_ms = min(FAILURE_BACKOFF_MAX_MS, FAILURE_BACKOFF_BASE_MS * (1 << shift))
        if len(st["family_failure_backoff"]) >= MAX_ACTION_HISTORY and fam_key not in st["family_failure_backoff"]:
            first_k = sorted(st["family_failure_backoff"].keys())[0]
            del st["family_failure_backoff"][first_k]
        st["family_failure_backoff"][fam_key] = {
            "consecutive_failures": next_fail,
            "cooldown_until_utc_ms": now_utc_ms + cooldown_ms,
        }

        prev_need_bo = st["need_failure_backoff"].get(primary_need)
        prev_need_fail = int(prev_need_bo["consecutive_failures"]) if isinstance(prev_need_bo, dict) else 0
        next_need_fail = min(MAX_CONSECUTIVE_FAILURES, prev_need_fail + 1)
        need_shift = min(5, max(0, next_need_fail - 1))
        need_cooldown_ms = min(FAILURE_BACKOFF_MAX_MS, FAILURE_BACKOFF_BASE_MS * (1 << need_shift))
        st["need_failure_backoff"][primary_need] = {
            "consecutive_failures": next_need_fail,
            "cooldown_until_utc_ms": now_utc_ms + need_cooldown_ms,
        }
    else:
        win_delta = _trunc_div(WIN_MOOD_MILLI * relief_m, MILLI_SCALE)
        st["feeling"]["mood"] = _milli_to_float(max(-1000, min(1000, mood_m + win_delta)))
        e_delta = GARDEN_ENERGY_MILLI if fam_key == "wiki_garden" else WIN_ENERGY_MILLI
        st["feeling"]["energy"] = _milli_to_float(max(-1000, min(1000, energy_m + e_delta)))
        need_relief = -_trunc_div(350 * relief_m, MILLI_SCALE)
        _add_need_milli(st, primary_need, need_relief)
        st["family_failure_backoff"].pop(fam_key, None)
        st["need_failure_backoff"].pop(primary_need, None)

        if fam_key == "brief_nudge":
            if len(st["delayed_effects"]) >= MAX_DELAYED_EFFECTS:
                st["delayed_effects"].pop(0)
            st["delayed_effects"].append(
                {
                    "id": _truncate_chars(f"brief-after-{now_utc_ms}", MAX_EFFECT_ID_CHARS),
                    "due_at_utc_ms": now_utc_ms + BRIEF_AFTER_DELAY_MS,
                    "family": "brief_nudge",
                    "mood_delta": 0.0,
                    "need_deltas": {"quiet": 0.15},
                    "felt": "Morning brief settled; giving quiet space unless engaged.",
                }
            )

    st["action_history"].append(
        {
            "family": fam_key,
            "at_utc_ms": now_utc_ms,
            "ok": not is_setback,
        }
    )
    if len(st["action_history"]) > MAX_ACTION_HISTORY:
        st["action_history"] = st["action_history"][-MAX_ACTION_HISTORY:]

    if habituation_relief_milli(st, fam_key, now_utc_ms) <= HABITUATION_LOCKOUT_RELIEF_MILLI:
        st["last_habituation_note"] = _truncate_chars(
            f"{fam_key} did less than earlier (repeated recently); stepping back.",
            MAX_NOTE_CHARS,
        )

    st["updated_at_utc_ms"] = max(int(st.get("updated_at_utc_ms", 0)), now_utc_ms)
    st["feeling"]["words"] = describe_feeling(st["feeling"]["mood"], st["feeling"]["energy"], st["needs"])
    trim_state_to_byte_budget(st)
    return st


def build_now_telemetry(state: dict[str, Any], now_utc_ms: int) -> dict[str, Any]:
    all_families = set(BUILTIN_FAMILIES)
    for entry in state.get("action_history", []):
        if isinstance(entry.get("family"), str):
            all_families.add(entry["family"])
    for k in state.get("family_failure_backoff", {}).keys():
        all_families.add(k)

    habituated: list[str] = []
    backed_off: list[str] = []
    for fam in sorted(all_families):
        try:
            fam_key = parse_family_wire(fam)
        except TickValidationError:
            continue
        if habituation_relief_milli(state, fam_key, now_utc_ms) <= HABITUATION_LOCKOUT_RELIEF_MILLI:
            habituated.append(fam_key)
        until = failure_backoff_until(state, fam_key)
        if until is not None and now_utc_ms < until:
            backed_off.append(fam_key)

    backed_off_needs = [
        k
        for k in NEED_KINDS
        if (nu := need_failure_backoff_until(state, k)) is not None and now_utc_ms < nu
    ]
    pending = state.get("pending_proposal")
    pending_active = isinstance(pending, dict) and now_utc_ms < int(pending.get("cooldown_until_utc_ms", 0))

    return {
        "v": TICK_SCHEMA_VERSION,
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
        "last_reason_code": state["last_reason_code"],
    }


def load_state_file(path: Path) -> dict[str, Any] | None:
    """Fail-closed state loader: refuses symlink parent/file (even broken symlinks), non-regular
    files, oversized files (>32 KiB), non-UTF-8 bytes, and control characters."""
    if _path_has_forbidden_segment(str(path)):
        raise DiarySealError("forbidden_state_path")
    try:
        parent_st = os.lstat(path.parent)
    except OSError as exc:
        raise DiarySealError(f"state_parent_lstat_failed:{exc.errno}") from exc
    if stat.S_ISLNK(parent_st.st_mode) or not stat.S_ISDIR(parent_st.st_mode):
        raise DiarySealError("state_parent_invalid")

    try:
        st = os.lstat(path)
    except FileNotFoundError:
        return None
    except OSError as exc:
        raise DiarySealError(f"state_lstat_failed:{exc.errno}") from exc

    if stat.S_ISLNK(st.st_mode):
        raise DiarySealError("state_file_symlink_refused")
    if not stat.S_ISREG(st.st_mode):
        raise DiarySealError("state_file_not_regular")

    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    try:
        fd = os.open(path, flags)
    except OSError as exc:
        raise DiarySealError(f"state_open_failed:{exc.errno}") from exc
    try:
        fst = os.fstat(fd)
        if not stat.S_ISREG(fst.st_mode) or fst.st_dev != st.st_dev or fst.st_ino != st.st_ino:
            raise DiarySealError("state_file_replaced")
        if fst.st_size > MAX_TICK_STATE_BYTES:
            raise TickValidationError("state_exceeds_32kib")
        raw_bytes = os.read(fd, MAX_TICK_STATE_BYTES + 1)
    except (DiarySealError, TickValidationError):
        raise
    except OSError as exc:
        raise DiarySealError(f"state_read_failed:{exc.errno}") from exc
    finally:
        os.close(fd)

    if len(raw_bytes) > MAX_TICK_STATE_BYTES:
        raise TickValidationError("state_exceeds_32kib")
    try:
        raw_text = raw_bytes.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise TickValidationError("state_file_non_utf8") from exc
    if _has_non_ws_control_chars(raw_text):
        raise TickValidationError("control_chars_in_state_file")
    try:
        parsed = json.loads(raw_text)
    except json.JSONDecodeError as exc:
        raise TickValidationError("state_json_invalid") from exc
    if not isinstance(parsed, dict):
        raise TickValidationError("state_json_not_object")
    return normalize_state(parsed)


def atomic_write_json(path: Path, data: dict[str, Any], *, max_bytes: int | None = None) -> None:
    if _path_has_forbidden_segment(str(path)):
        raise DiarySealError("forbidden_output_path")
    parent = path.parent
    try:
        pst = os.lstat(parent)
    except FileNotFoundError:
        parent.mkdir(parents=True, exist_ok=True)
        pst = os.lstat(parent)
    if stat.S_ISLNK(pst.st_mode) or not stat.S_ISDIR(pst.st_mode):
        raise DiarySealError("output_dir_symlink_refused")
    if os.path.islink(path):
        raise DiarySealError("output_file_symlink_refused")

    payload = (json.dumps(data, indent=2, sort_keys=True) + "\n").encode("utf-8")
    if max_bytes is not None and len(payload) > max_bytes:
        raise TickValidationError(f"json_payload_exceeds_{max_bytes}_bytes")
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=str(parent))
    try:
        os.fchmod(fd, 0o600)
        os.write(fd, payload)
        os.fsync(fd)
        os.close(fd)
        fd = -1
        os.replace(tmp_name, path)
    finally:
        if fd >= 0:
            os.close(fd)
        if os.path.exists(tmp_name):
            os.unlink(tmp_name)


def remove_stale_proposal_fail_closed(proposal_path: Path) -> None:
    """Fail-closed removal of any stale `tick_proposal.json` on a skipped tick."""
    try:
        st = os.lstat(proposal_path)
    except FileNotFoundError:
        return
    except OSError as exc:
        raise TickValidationError(f"stale_proposal_lstat_failed:{exc.errno}") from exc
    if stat.S_ISLNK(st.st_mode):
        raise DiarySealError("stale_proposal_symlink_refused")
    if not stat.S_ISREG(st.st_mode):
        raise DiarySealError("stale_proposal_not_regular")
    try:
        os.unlink(proposal_path)
    except FileNotFoundError:
        return
    except OSError as exc:
        raise TickValidationError(f"stale_proposal_unlink_failed:{exc.errno}") from exc


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Wave 4 zero-LLM background tick step")
    parser.add_argument("--workspace", type=Path, help="Read-only Noevia workspace root (never Diary)")
    parser.add_argument("--out", required=True, type=Path, help="Output directory for tick_state.json / now.json")
    parser.add_argument("--mode", choices=("day", "brief"), default="day")
    parser.add_argument("--run-all-exit", type=int, default=0)
    parser.add_argument("--failure-sig", default="")
    parser.add_argument("--waiting-room-count", type=int, default=0)
    parser.add_argument("--gpu-idle", type=int, choices=(0, 1), default=1)
    parser.add_argument("--now-ms", type=int, default=None)
    parser.add_argument("--local-hour", type=int, default=None)
    parser.add_argument(
        "--record-outcome",
        choices=("ok", "fail", "rejected"),
        default=None,
        help="Record a verified outcome or approval rejection instead of stepping",
    )
    parser.add_argument("--family", default="", help="Action family key for --record-outcome")
    args = parser.parse_args(argv)

    now_ms = args.now_ms if args.now_ms is not None else int(time.time() * 1000)
    local_hour = args.local_hour if args.local_hour is not None else time.localtime(now_ms / 1000.0).tm_hour

    try:
        out_dir = args.out
        if _path_has_forbidden_segment(str(out_dir)):
            raise DiarySealError("forbidden_out_dir")
        if os.path.islink(out_dir):
            raise DiarySealError("out_dir_symlink_refused")
        out_dir.mkdir(parents=True, exist_ok=True)
        state_path = out_dir / "tick_state.json"
        proposal_path = out_dir / "tick_proposal.json"

        state = load_state_file(state_path)
        if state is None:
            state = default_state()

        if args.record_outcome is not None:
            if not args.family:
                raise TickValidationError("record_outcome_requires_family")
            ok_flag = args.record_outcome == "ok"
            rej_flag = args.record_outcome == "rejected"
            state = record_outcome(state, args.family, ok_flag, rej_flag, now_ms)
            atomic_write_json(state_path, state, max_bytes=MAX_TICK_STATE_BYTES)
            atomic_write_json(out_dir / "now.json", build_now_telemetry(state, now_ms))
            print(json.dumps({"recorded": args.record_outcome, "family": parse_family_wire(args.family)}))
            return 0

        if args.workspace is None:
            raise TickValidationError("workspace_required_for_step")
        sensed = sense_workspace(args.workspace)
        signals = {
            "now_utc_ms": now_ms,
            "local_hour": local_hour,
            "run_all_exit_code": args.run_all_exit,
            "failure_signature": args.failure_sig,
            "aging_thread_count": sensed["aging_thread_count"],
            "oldest_thread_hours": sensed["oldest_thread_hours"],
            "passion_count": sensed["passion_count"],
            "active_plan_count": sensed["active_plan_count"],
            "waiting_room_count": max(0, args.waiting_room_count),
            "is_brief_pass": args.mode == "brief",
            "gpu_idle": bool(args.gpu_idle),
        }
        state, decision = step_tick(state, signals)
        atomic_write_json(state_path, state, max_bytes=MAX_TICK_STATE_BYTES)
        atomic_write_json(out_dir / "now.json", build_now_telemetry(state, now_ms))
        if decision["decision"] == "propose":
            atomic_write_json(proposal_path, decision["proposal"], max_bytes=MAX_TICK_STATE_BYTES)
        else:
            remove_stale_proposal_fail_closed(proposal_path)

        print(json.dumps({"decision": decision["decision"], "reason_code": state["last_reason_code"]}))
        return 0
    except DiarySealError as exc:
        print(f"diary_seal_violation: {exc}", file=sys.stderr)
        return 3
    except (TickValidationError, OSError) as exc:
        print(f"tick_validation_error: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
