"""Wave 4 Mechanic 2: Decide-Then-Speak Python contract & parity reference.

Pure functions sharing the exact constants and SHA-256 startup digest from
`decide_speak_parity.json` with `rs/crates/autorouter/src/decide_speak.rs`.
Provides the `decider_contract`-compatible interface (`predict_tier1`, `verify_constants`)
so a future 0-VRAM CPU/NPU micro-decider can plug into Tier 1 without changing
Phase B (Verify/Execute) or Phase C (Speak).

No filesystem side effects, no Diary access, no network access.
"""

from __future__ import annotations

import hashlib
import json
import re
from pathlib import Path
from typing import Any, Callable

FIXTURE_PATH = Path(__file__).with_name("decide_speak_parity.json")

_FIXTURE_DATA = json.loads(FIXTURE_PATH.read_text(encoding="utf-8"))
CONSTANTS: dict[str, int] = dict(_FIXTURE_DATA["constants"])
EXPECTED_DIGEST: str = str(_FIXTURE_DATA["constants_digest"])

MAX_ENVELOPE_BYTES = 16 * 1024
ENVELOPE_KEYS = frozenset({"decision", "moves", "reason_code", "rationale", "urgency"})
MOVE_KEYS = frozenset({"tool", "args"})

VALID_DECISIONS = frozenset(
    {"silent", "defer_to_waiting_room", "run_tool_proposal", "notify_owner"}
)
VALID_URGENCIES = frozenset({"low", "normal", "high"})
VALID_REASON_CODES = frozenset(
    {
        "unchanged_state",
        "duplicate_cooldown",
        "quiet_hours_deferred",
        "budget_cap_deferred",
        "owner_active_deferred",
        "no_model_loaded_deferred",
        "tier1_parse_fallback",
        "new_failure",
        "aging_thread",
        "brief",
        "curiosity",
        "maintenance",
        "policy_escalation",
        "routine_alert",
    }
)
TOOL_NAME_RE = re.compile(r"^[a-z0-9_.-]{1,64}$")
SHA256_HEX_RE = re.compile(r"^[0-9a-f]{64}$")
ISO_DATE_RE = re.compile(
    r"(?<![a-z0-9])[0-9]{4}-[0-9]{2}-[0-9]{2}(?:[t ][0-9]{2}:[0-9]{2}(?::[0-9]{2})?z?)?(?![a-z0-9])",
    re.ASCII,
)
NUMBER_RE = re.compile(r"^[0-9]+(?:\.[0-9]+)?$", re.ASCII)


def constants_digest() -> str:
    canon = json.dumps(CONSTANTS, sort_keys=True, separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(canon).hexdigest()


def verify_constants() -> str:
    got = constants_digest()
    if got != EXPECTED_DIGEST:
        raise ValueError(f"decide_speak constants digest mismatch: {got} != {EXPECTED_DIGEST}")
    return got


def contains_any_control_chars(s: str) -> bool:
    for ch in s:
        code = ord(ch)
        if code < 0x20 or code == 0x7F:
            return True
    return False


def contains_non_ws_control_chars(s: str) -> bool:
    for ch in s:
        code = ord(ch)
        if code < 0x20 and ch not in ("\n", "\r", "\t"):
            return True
        if code == 0x7F:
            return True
    return False


def _validate_json_strings_no_ctrl(val: Any) -> None:
    if isinstance(val, str):
        if contains_non_ws_control_chars(val):
            raise ValueError("move_args_control_chars")
    elif isinstance(val, dict):
        for k, v in val.items():
            if not isinstance(k, str) or contains_non_ws_control_chars(k):
                raise ValueError("move_args_control_chars")
            _validate_json_strings_no_ctrl(v)
    elif isinstance(val, list):
        for item in val:
            _validate_json_strings_no_ctrl(item)


def normalize_rationale(raw: str) -> str:
    s = ISO_DATE_RE.sub(" ", raw.lower())
    out: list[str] = []
    cur: list[str] = []
    for ch in s:
        if ch.isalnum() and ch != "_":
            cur.append(ch)
        else:
            if cur:
                tok = "".join(cur)
                if not NUMBER_RE.match(tok):
                    out.append(tok)
                cur = []
    if cur:
        tok = "".join(cur)
        if not NUMBER_RE.match(tok):
            out.append(tok)
    return " ".join(out)


def rationale_sha256(norm: str) -> str:
    return hashlib.sha256(norm.encode("utf-8")).hexdigest()


def fnv1a_64(data: bytes) -> int:
    h = 0xCBF29CE484222325
    for b in data:
        h ^= b
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def trigram_fingerprints(norm: str) -> list[int]:
    words = norm.split()
    if not words:
        return []
    grams: list[str] = []
    if len(words) >= 3:
        for i in range(len(words) - 2):
            grams.append(f"{words[i]} {words[i+1]} {words[i+2]}")
    else:
        joined = " ".join(words)
        if len(joined) <= 3:
            grams.append(joined)
        else:
            for i in range(len(joined) - 2):
                grams.append(joined[i : i + 3])
    fps = sorted({fnv1a_64(g.encode("utf-8")) for g in grams})
    return fps[: CONSTANTS["ngram_max_fingerprints"]]


def jaccard_similarity_milli(a: list[int], b: list[int]) -> int:
    if not a and not b:
        return 1000
    sa, sb = set(a), set(b)
    union = len(sa | sb)
    if union == 0:
        return 0
    inter = len(sa & sb)
    return (inter * 1000 + union // 2) // union


def strip_optional_code_fence(s: str) -> str:
    t = s.strip()
    if t.startswith("```json"):
        rest = t[7:].strip()
        if rest.endswith("```"):
            return rest[:-3].strip()
    elif t.startswith("```"):
        rest = t[3:].strip()
        if rest.endswith("```"):
            return rest[:-3].strip()
    return t


def validate_decision_envelope(raw_obj: Any) -> dict[str, Any]:
    """Validate a Tier-1 DecisionEnvelope strictly (deny unknown keys, semantic decision/moves)."""
    if not isinstance(raw_obj, dict):
        raise ValueError("envelope_not_object")
    if not set(raw_obj.keys()).issubset(ENVELOPE_KEYS):
        raise ValueError("unknown_envelope_field")
    decision = raw_obj.get("decision")
    if not isinstance(decision, str) or decision not in VALID_DECISIONS:
        raise ValueError("invalid_decision")
    reason_code = raw_obj.get("reason_code")
    if not isinstance(reason_code, str) or reason_code not in VALID_REASON_CODES:
        raise ValueError("invalid_reason_code")
    urgency = raw_obj.get("urgency")
    if not isinstance(urgency, str) or urgency not in VALID_URGENCIES:
        raise ValueError("invalid_urgency")
    rationale = raw_obj.get("rationale")
    if (
        not isinstance(rationale, str)
        or contains_any_control_chars(rationale)
        or not rationale.strip()
        or len(rationale) > CONSTANTS["tier1_rationale_max_chars"]
    ):
        raise ValueError("invalid_rationale")
    moves_raw = raw_obj.get("moves", [])
    if not isinstance(moves_raw, list) or len(moves_raw) > CONSTANTS["tier1_max_moves"]:
        raise ValueError("invalid_moves")
    if decision == "run_tool_proposal" and len(moves_raw) == 0:
        raise ValueError("run_tool_proposal_requires_moves")
    if decision != "run_tool_proposal" and len(moves_raw) > 0:
        raise ValueError("non_tool_decision_forbids_moves")
    moves: list[dict[str, Any]] = []
    for mv in moves_raw:
        if not isinstance(mv, dict) or not set(mv.keys()).issubset(MOVE_KEYS):
            raise ValueError("move_not_object")
        tool = mv.get("tool")
        if not isinstance(tool, str) or not TOOL_NAME_RE.match(tool):
            raise ValueError("invalid_tool_name")
        args = mv.get("args", {})
        if not isinstance(args, dict):
            raise ValueError("invalid_move_args")
        _validate_json_strings_no_ctrl(args)
        encoded = json.dumps(args, separators=(",", ":")).encode("utf-8")
        if len(encoded) > CONSTANTS["tier1_move_args_max_bytes"]:
            raise ValueError("move_args_too_large")
        moves.append({"tool": tool, "args": args})
    return {
        "decision": decision,
        "moves": moves,
        "reason_code": reason_code,
        "rationale": rationale.strip(),
        "urgency": urgency,
    }


def predict_tier1(
    envelope_input: dict[str, Any],
    backend_fn: Callable[[dict[str, Any]], bytes],
) -> tuple[dict[str, Any], str | None]:
    """Plug-in `decider_contract` entrypoint (deterministic, fail-closed to silent)."""
    verify_constants()
    try:
        raw_bytes = backend_fn(envelope_input)
        if len(raw_bytes) > MAX_ENVELOPE_BYTES:
            raise ValueError("envelope_too_large")
        text = raw_bytes.decode("utf-8")
        if contains_non_ws_control_chars(text):
            raise ValueError("control_chars")
        parsed = json.loads(strip_optional_code_fence(text))
        return validate_decision_envelope(parsed), None
    except Exception:
        return (
            {
                "decision": "silent",
                "moves": [],
                "reason_code": "tier1_parse_fallback",
                "rationale": "Suppressed after Tier-1 parse error.",
                "urgency": "low",
            },
            "decide_parse_error",
        )
