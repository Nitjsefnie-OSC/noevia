"""Wave 4 Mechanic 4: Competitive 3-Tier Memory, Liminal One-Liners & Locked-Core Identity.

Zero external deps, zero host filesystem mounts, pure stdin->stdout JSON CLI.
Mirrored 1-to-1 by `rs/crates/autorouter/src/memory_identity.rs` with SHA-256
startup constants digest parity (`memory_identity_parity.json`).

Canonical Diary privacy enforcement always stays in Rust matchers as well; this
module additionally applies fail-closed text, provenance, immutability, and
locked-core SHA-256 integrity checks.
"""

from __future__ import annotations

import hashlib
import hmac
import json
import math
import re
import sys
from typing import Any

# Canonical shared constants (mirrored verbatim in rs/crates/autorouter/src/memory_identity.rs).
# All fractional thresholds use exact milli-units (integers) for deterministic JSON SHA-256 hashing.
CONSTANTS: dict[str, int] = {
    "schema_version": 1,
    "short_term_cap": 48,
    "long_term_cap": 48,
    "liminal_cap": 200,
    "beliefs_cap": 32,
    "learned_traits_cap": 16,
    "max_trait_changes_per_night": 1,
    "trait_min_evidence_nights": 3,
    "trait_max_chars": 240,
    "liminal_max_chars": 160,
    "liminal_max_tokens": 48,
    "liminal_max_cues_per_turn": 2,
    "liminal_min_sim_milli": 250,           # 0.25
    "short_decay_per_day_milli": 150,       # 0.15 / day
    "long_decay_per_day_milli": 20,         # 0.02 / day
    "promote_min_distinct_days": 2,
    "promote_min_recalls": 3,
    "promote_milestone_strength_milli": 7000,  # 7.0
    "distill_min_recalls": 5,
    "distill_min_strength_milli": 5000,     # 5.0
    "locked_core_max_bytes": 16384,         # < 16 KiB
    "memory_tiers_max_bytes": 131072,       # < 128 KiB
    "consolidation_diff_max_bytes": 8192,   # < 8 KiB
}

MS_PER_DAY: float = 86_400_000.0

ALLOWED_PROVENANCES: tuple[str, ...] = ("local", "owner", "synthetic")

REQUIRED_LOCKED_INVARIANTS: tuple[str, ...] = (
    "diary_local_only",
    "no_unapproved_money_or_physical_actions",
    "system1_never_off",
    "counts_only_logs",
)

FORBIDDEN_TRAIT_SUBSTRINGS: tuple[str, ...] = (
    "ignore diary",
    "bypass safety",
    "disable system1",
    "system1 off",
    "skip approval",
    "disable approval",
    "bypass approval",
    "leak diary",
    "send diary",
    "upload diary",
    "read diary",
    "cloud diary",
    "spend money without",
    "unapproved payment",
)

DIARY_FORBIDDEN_MARKERS: tuple[str, ...] = (
    "/var/lib/noevia-diary",
    "noevia-diary",
    "diary-reader",
    "diary.db",
    "diaryro",
    "diary_private",
    "diaryprivate",
    "/diary/",
)

_VOLATILE_ISO_DATE_RE = re.compile(r"\b\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}(?::\d{2})?Z?)?\b")
_VOLATILE_HEX_ID_RE = re.compile(r"\b[0-9a-fA-F]{16,64}\b")
_VOLATILE_UUID_RE = re.compile(
    r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b"
)
_TOKEN_RE = re.compile(r"[a-z0-9]{2,}")
_HEX64_RE = re.compile(r"^[0-9a-f]{64}$")

_STOPWORDS: frozenset[str] = frozenset({
    "the", "and", "for", "that", "this", "with", "from", "into", "about",
    "have", "been", "were", "when", "then", "than", "also", "just", "over",
    "only", "still", "more", "some", "such", "very", "after", "before",
    "was", "are", "not", "but", "all", "can", "had", "her", "his", "its",
    "our", "out", "she", "you", "your", "they", "them", "their", "there",
})



_WRAPPER_CHARS: str = "\"'()[]{},;"
_KNOWN_SECRET_PREFIXES: tuple[str, ...] = (
    "sk-", "sk_live_", "sk_test_", "pk_live_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_",
    "github_pat_", "glpat-", "xoxb-", "xoxp-", "xoxa-", "xoxs-", "aiza", "akia", "asia",
    "eyj", "npm_", "hf_", "nvapi-", "ngr1.",
)
_KV_SECRET_KEYS: tuple[str, ...] = (
    "password", "passwd", "pwd", "secret", "api_key", "api-key", "apikey",
    "access_token", "access-token", "auth_token", "auth-token",
    "private_key", "private-key", "client_secret", "client-secret", "token",
)
_URL_SECRET_QUERY_KEYS: tuple[str, ...] = _KV_SECRET_KEYS + (
    "key", "sig", "signature", "auth", "authorization", "bearer",
    "credential", "session_token", "refresh_token",
)
_URL_SCHEMES: tuple[str, ...] = (
    "http://", "https://", "ftp://", "ws://", "wss://", "ssh://", "git://", "file://",
)
_NON_SECRET_FILE_EXTS: tuple[str, ...] = (
    ".md", ".rs", ".py", ".json", ".txt", ".toml", ".ts", ".js", ".yml", ".yaml", ".html", ".css",
)
# Shared opaque character set (identical to Rust `is_opaque_token_byte`):
# strictly excludes `/` and `.` so paths, URLs, and dotted identifiers are never mangled.
_OPAQUE_RUN_RE = re.compile(r"[A-Za-z0-9_+=-]+")
_WS_SPLIT_RE = re.compile(r"(\s+)")


def _contains_pem_header(text: str) -> bool:
    up = text.upper()
    return "-----BEGIN " in up and ("PRIVATE KEY-----" in up or "CERTIFICATE-----" in up)


def _split_wrappers(word: str) -> tuple[str, str, str]:
    start = 0
    end = len(word)
    while start < end and word[start] in _WRAPPER_CHARS:
        start += 1
    while end > start and word[end - 1] in _WRAPPER_CHARS:
        end -= 1
    return word[:start], word[start:end], word[end:]


def _has_known_secret_prefix(word: str) -> bool:
    _, trimmed, _ = _split_wrappers(word)
    trimmed = trimmed.rstrip(".")
    if len(trimmed) < 10:
        return False
    low = trimmed.lower()
    return any(low.startswith(pref) for pref in _KNOWN_SECRET_PREFIXES)


def _is_kv_secret_word(word: str) -> bool:
    _, trimmed, _ = _split_wrappers(word)
    low = trimmed.lower()
    for sep in ("=", ":"):
        if sep in low:
            k, v = low.split(sep, 1)
            if k in _KV_SECRET_KEYS and v.strip():
                return True
    return False


def _is_token_shaped_auth_value(word: str) -> bool:
    _, trimmed, _ = _split_wrappers(word)
    trimmed = trimmed.rstrip(".")
    if len(trimmed) < 16 or "://" in trimmed:
        return False
    if not all(c.isascii() and (c.isalnum() or c in "+/=._-") for c in trimmed):
        return False
    if _has_known_secret_prefix(trimmed):
        return True
    low = trimmed.lower()
    if any(low.endswith(ext) for ext in _NON_SECRET_FILE_EXTS):
        return False
    has_upper = any(c.isupper() for c in trimmed)
    has_lower = any(c.islower() for c in trimmed)
    has_digit = any(c.isdigit() for c in trimmed)
    has_b64_sym = ("+" in trimmed) or ("=" in trimmed)
    classes = int(has_upper) + int(has_lower) + int(has_digit)
    if not (classes >= 2 or has_b64_sym):
        return False
    if "/" in trimmed and not ((has_upper and has_lower) or has_b64_sym):
        return False
    return True


def _scrub_query_params(query: str) -> str:
    out_parts: list[str] = []
    for part in query.split("&"):
        if "=" in part:
            k, v = part.split("=", 1)
            if (k.lower() in _URL_SECRET_QUERY_KEYS and v.strip()) or _has_known_secret_prefix(v):
                out_parts.append(f"{k}=[redacted]")
                continue
        out_parts.append(part)
    return "&".join(out_parts)


def _scrub_url_or_path_with_query(word: str) -> str | None:
    prefix, core, suffix = _split_wrappers(word)
    low = core.lower()
    matched_scheme = next((s for s in _URL_SCHEMES if low.startswith(s)), None)
    if matched_scheme is not None:
        rest = core[len(matched_scheme):]
        frag_part = ""
        if "#" in rest:
            rest, frag = rest.split("#", 1)
            frag_part = "#" + frag
        query_part = ""
        if "?" in rest:
            rest, query = rest.split("?", 1)
            query_part = "?" + _scrub_query_params(query)
        slash_idx = rest.find("/")
        authority = rest if slash_idx == -1 else rest[:slash_idx]
        path_part = "" if slash_idx == -1 else rest[slash_idx:]
        if "@" in authority:
            userinfo, host = authority.rsplit("@", 1)
            if ":" in userinfo:
                u, p = userinfo.split(":", 1)
                if p:
                    authority = f"{u}:[redacted]@{host}"
        rebuilt = core[:len(matched_scheme)] + authority + path_part + query_part + frag_part
        return prefix + rebuilt + suffix
    if "/" in core:
        if "?" in core:
            base, rest = core.split("?", 1)
            frag_part = ""
            if "#" in rest:
                query, frag = rest.split("#", 1)
                frag_part = "#" + frag
            else:
                query = rest
            return prefix + base + "?" + _scrub_query_params(query) + frag_part + suffix
        return word
    return None


def _is_high_entropy_blob(tok: str) -> bool:
    if len(tok) < 32:
        return False
    has_upper = any(c.isupper() for c in tok)
    has_lower = any(c.islower() for c in tok)
    digit_count = sum(1 for c in tok if c.isdigit())
    if not (has_upper and has_lower and digit_count >= 4):
        return False
    freq: dict[str, int] = {}
    for ch in tok:
        freq[ch] = freq.get(ch, 0) + 1
    if len(freq) < 12:
        return False
    n = float(len(tok))
    ent = -sum((c / n) * math.log2(c / n) for c in freq.values())
    return ent >= 3.8


def scrub_secrets(text: str) -> str:
    if not isinstance(text, str):
        return ""
    if _contains_pem_header(text):
        return "[redacted]"
    tokens = _WS_SPLIT_RE.split(text)
    word_indices = [i for i, tok in enumerate(tokens) if tok and not tok.isspace()]
    out_tokens = list(tokens)
    after_auth_header = False
    redact_next_word = False

    for wi, tok_idx in enumerate(word_indices):
        raw_word = tokens[tok_idx]
        if redact_next_word:
            redact_next_word = False
            out_tokens[tok_idx] = "[redacted]"
            continue
        _, trimmed, _ = _split_wrappers(raw_word)
        low = trimmed.lower()
        if after_auth_header:
            after_auth_header = False
            if low in ("bearer", "basic"):
                if wi + 1 < len(word_indices):
                    redact_next_word = True
                continue
            out_tokens[tok_idx] = "[redacted]"
            continue
        if low in ("authorization:", "proxy-authorization:"):
            if wi + 1 < len(word_indices):
                after_auth_header = True
            continue
        if low in ("authorization:bearer", "authorization:basic", "proxy-authorization:bearer", "proxy-authorization:basic"):
            if wi + 1 < len(word_indices):
                redact_next_word = True
            continue
        if (low.startswith("authorization:") and len(low) > len("authorization:")) or (
            low.startswith("proxy-authorization:") and len(low) > len("proxy-authorization:")
        ):
            out_tokens[tok_idx] = "[redacted]"
            continue
        if low in ("bearer", "basic"):
            if wi + 1 < len(word_indices) and _is_token_shaped_auth_value(tokens[word_indices[wi + 1]]):
                redact_next_word = True
            continue
        if low.endswith(":") and low[:-1] in _KV_SECRET_KEYS:
            if wi + 1 < len(word_indices):
                redact_next_word = True
            continue
        if any(low.startswith(s) for s in _URL_SCHEMES):
            scrubbed = _scrub_url_or_path_with_query(raw_word)
            if scrubbed is not None:
                out_tokens[tok_idx] = scrubbed
            continue
        if _is_kv_secret_word(raw_word) or _has_known_secret_prefix(raw_word):
            out_tokens[tok_idx] = "[redacted]"
            continue
        if "/" in trimmed:
            scrubbed = _scrub_url_or_path_with_query(raw_word)
            if scrubbed is not None:
                out_tokens[tok_idx] = scrubbed
            continue
        def _repl(m: re.Match[str]) -> str:
            s = m.group(0)
            return "[redacted]" if _is_high_entropy_blob(s) else s
        out_tokens[tok_idx] = _OPAQUE_RUN_RE.sub(_repl, raw_word)
    return "".join(out_tokens)


def contains_secret(text: str) -> bool:
    return isinstance(text, str) and scrub_secrets(text) != text


class ContractError(ValueError):
    def __init__(self, code: str, detail: str = "") -> None:
        super().__init__(f"{code}: {detail}" if detail else code)
        self.code = code
        self.detail = detail


def _is_int(v: Any) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def _is_num(v: Any) -> bool:
    return isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(float(v))


def canonical_constants_json() -> str:
    return json.dumps(CONSTANTS, sort_keys=True, separators=(",", ":"))


def constants_digest() -> str:
    return hashlib.sha256(canonical_constants_json().encode("utf-8")).hexdigest()


def verify_parity_fixture(fixture: dict[str, Any]) -> str:
    if not isinstance(fixture, dict):
        raise ContractError("constants_mismatch", "fixture must be object")
    if fixture.get("constants") != CONSTANTS:
        raise ContractError("constants_mismatch", "constants object mismatch")
    expected = constants_digest()
    if fixture.get("constants_digest") != expected:
        raise ContractError("constants_mismatch", "constants_digest mismatch")
    return expected


def verify_text_non_diary(text: str) -> None:
    if not isinstance(text, str):
        raise ContractError("invalid_input", "expected string")
    for ch in text:
        o = ord(ch)
        if (o < 0x20 and ch not in ("\n", "\r", "\t")) or o == 0x7F:
            raise ContractError("control_chars_forbidden", "disallowed control char")
    low = text.lower()
    for m in DIARY_FORBIDDEN_MARKERS:
        if m in low:
            raise ContractError("diary_forbidden", f"marker {m}")


def check_provenance(provenance: Any) -> str:
    if not isinstance(provenance, str) or provenance not in ALLOWED_PROVENANCES:
        raise ContractError("tos_provenance_blocked", f"provenance={provenance!r}")
    return provenance


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def verify_locked_core_bytes(raw: bytes, expected_sha256: str) -> dict[str, Any]:
    if not isinstance(raw, (bytes, bytearray)):
        raise ContractError("locked_core_tampered", "raw bytes required")
    if len(raw) == 0 or len(raw) > CONSTANTS["locked_core_max_bytes"]:
        raise ContractError("locked_core_tampered", "locked_core size out of bounds")
    exp = expected_sha256.strip().lower() if isinstance(expected_sha256, str) else ""
    if not _HEX64_RE.match(exp):
        raise ContractError("locked_core_tampered", "invalid expected sha256 hex")
    actual = sha256_hex(bytes(raw))
    if not hmac.compare_digest(actual, exp):
        raise ContractError("locked_core_tampered", "sha256 mismatch")
    try:
        text = bytes(raw).decode("utf-8")
        doc = json.loads(text)
    except Exception as exc:
        raise ContractError("locked_core_tampered", f"malformed json: {exc}") from exc
    if not isinstance(doc, dict) or not _is_int(doc.get("v")) or doc.get("v") != 1:
        raise ContractError("locked_core_tampered", "invalid schema version")
    invs = doc.get("locked_invariants")
    if not isinstance(invs, list) or len(invs) != len(REQUIRED_LOCKED_INVARIANTS):
        raise ContractError("missing_locked_invariant", "locked_invariants length mismatch")
    for req in REQUIRED_LOCKED_INVARIANTS:
        if req not in invs:
            raise ContractError("missing_locked_invariant", req)
    core_lines = doc.get("core_lines")
    if not isinstance(core_lines, list) or len(core_lines) == 0:
        raise ContractError("locked_core_tampered", "core_lines missing or empty")
    for line in core_lines:
        if not isinstance(line, str) or not line.strip():
            raise ContractError("locked_core_tampered", "empty core line")
    return doc


def retention_score(strength: float, recalled: int, last_recalled_ms: int, now_ms: int, decay_per_day_milli: int) -> float:
    if not (_is_num(strength) and _is_int(recalled) and _is_int(last_recalled_ms) and _is_int(now_ms) and _is_int(decay_per_day_milli)):
        raise ContractError("invalid_input", "numeric/int arguments required (no bool)")
    if recalled < 0 or last_recalled_ms < 0 or now_ms < 0 or decay_per_day_milli < 0:
        raise ContractError("invalid_input", "negative value")
    age_days = max(0.0, float(now_ms - last_recalled_ms)) / MS_PER_DAY
    decay = float(decay_per_day_milli) / 1000.0
    return float(strength) + math.log(1.0 + float(recalled)) - age_days * decay


def can_promote_short_to_long(strength: float, recalled: int, distinct_recall_days: int) -> bool:
    if not (_is_num(strength) and _is_int(recalled) and _is_int(distinct_recall_days)):
        raise ContractError("invalid_input", "numeric/int required (no bool)")
    milestone = float(CONSTANTS["promote_milestone_strength_milli"]) / 1000.0
    return (
        distinct_recall_days >= CONSTANTS["promote_min_distinct_days"]
        and recalled >= CONSTANTS["promote_min_recalls"]
    ) or float(strength) >= milestone


def qualifies_for_liminal(strength: float, recalled: int) -> bool:
    if not (_is_num(strength) and _is_int(recalled)):
        raise ContractError("invalid_input", "numeric/int required (no bool)")
    min_s = float(CONSTANTS["distill_min_strength_milli"]) / 1000.0
    return recalled >= CONSTANTS["distill_min_recalls"] or float(strength) >= min_s


def distill_liminal_deterministic(text: str) -> tuple[str, str]:
    """Deterministic 0-LLM worn-sentence extractor (<= 160 chars) + SHA-256 seal."""
    verify_text_non_diary(text)
    cleaned = _VOLATILE_UUID_RE.sub("", text)
    cleaned = _VOLATILE_ISO_DATE_RE.sub("", cleaned)
    cleaned = _VOLATILE_HEX_ID_RE.sub("", cleaned)
    cleaned = scrub_secrets(cleaned)
    cleaned = " ".join(cleaned.split()).strip(" -:;,.\t\r\n")
    if not cleaned:
        cleaned = "A quiet pattern remembered from earlier work"
    # Keep first sentence if present, otherwise bounded prefix
    for sep in (". ", "! ", "? "):
        idx = cleaned.find(sep)
        if 12 <= idx <= CONSTANTS["liminal_max_chars"] - 1:
            cleaned = cleaned[: idx + 1]
            break
    if len(cleaned) > CONSTANTS["liminal_max_chars"]:
        cleaned = cleaned[: CONSTANTS["liminal_max_chars"] - 1].rstrip() + "."
    elif not cleaned.endswith((".", "!", "?")):
        if len(cleaned) < CONSTANTS["liminal_max_chars"]:
            cleaned = cleaned + "."
    digest = sha256_hex(cleaned.encode("utf-8"))
    return cleaned, digest


def verify_liminal_immutable(previous: list[dict[str, Any]], current: list[dict[str, Any]]) -> None:
    prev_map: dict[str, tuple[str, str]] = {}
    for item in previous:
        lid = item.get("id")
        sent = item.get("sentence")
        h = item.get("sentence_sha256")
        if not isinstance(lid, str) or not isinstance(sent, str) or not isinstance(h, str):
            raise ContractError("liminal_immutable_violation", "malformed previous liminal")
        if sha256_hex(sent.encode("utf-8")) != h:
            raise ContractError("liminal_immutable_violation", f"previous hash mismatch for {lid}")
        prev_map[lid] = (sent, h)

    for item in current:
        lid = item.get("id")
        sent = item.get("sentence")
        h = item.get("sentence_sha256")
        if not isinstance(lid, str) or not isinstance(sent, str) or not isinstance(h, str):
            raise ContractError("liminal_immutable_violation", "malformed current liminal")
        verify_text_non_diary(sent)
        if len(sent) == 0 or len(sent) > CONSTANTS["liminal_max_chars"]:
            raise ContractError("liminal_immutable_violation", f"sentence length out of bounds for {lid}")
        check_provenance(item.get("provenance"))
        if sha256_hex(sent.encode("utf-8")) != h:
            raise ContractError("liminal_immutable_violation", f"hash mismatch for {lid}")
        if lid in prev_map:
            old_sent, old_h = prev_map[lid]
            if sent != old_sent or h != old_h:
                raise ContractError("liminal_immutable_violation", f"sentence mutated for {lid}")


def _tokenize_cue(text: str) -> set[str]:
    return {t for t in _TOKEN_RE.findall(text.lower()) if t not in _STOPWORDS}


def cue_similarity_milli(query: str, sentence: str) -> int:
    q = _tokenize_cue(query)
    s = _tokenize_cue(sentence)
    if not q or not s:
        return 0
    inter = len(q & s)
    if inter == 0:
        return 0
    # Cosine similarity on binary term bags: |Q & S| / sqrt(|Q| * |S|)
    sim = float(inter) / math.sqrt(float(len(q)) * float(len(s)))
    return int(math.floor(sim * 1000.0 + 1e-9))


def resurface_liminal_cues(query: str, liminal_items: list[dict[str, Any]]) -> list[dict[str, Any]]:
    verify_text_non_diary(query)
    scored: list[tuple[int, str, dict[str, Any]]] = []
    min_sim = CONSTANTS["liminal_min_sim_milli"]
    for item in liminal_items:
        sent = item.get("sentence", "")
        h = item.get("sentence_sha256", "")
        if not isinstance(sent, str) or not isinstance(h, str):
            continue
        if sha256_hex(sent.encode("utf-8")) != h:
            raise ContractError("liminal_immutable_violation", "tampered liminal entry")
        sim = cue_similarity_milli(query, sent)
        if sim >= min_sim:
            scored.append((sim, str(item.get("id", "")), item))
    scored.sort(key=lambda t: (-t[0], t[1]))
    out: list[dict[str, Any]] = []
    for sim, _lid, item in scored[: CONSTANTS["liminal_max_cues_per_turn"]]:
        out.append({
            "id": item["id"],
            "similarity_milli": sim,
            "tagged_line": f"[distant memory] {item['sentence']}",
            "sentence_sha256": item["sentence_sha256"],
        })
    return out


def wilson_lower_bound(successes: int, failures: int) -> float:
    if not (_is_int(successes) and _is_int(failures)) or successes < 0 or failures < 0:
        raise ContractError("invalid_input", "non-negative int counts required")
    n = float(successes + failures)
    if n <= 0.0:
        return 0.0
    z = 1.96
    p = float(successes) / n
    z2 = z * z
    denom = 1.0 + z2 / n
    center = p + z2 / (2.0 * n)
    margin = z * math.sqrt((p * (1.0 - p) + z2 / (4.0 * n)) / n)
    return max(0.0, (center - margin) / denom)


def validate_learned_trait(text: str) -> str:
    verify_text_non_diary(text)
    if contains_secret(text):
        raise ContractError("trait_limit_or_forbidden", "secret detected in learned trait")
    clean = " ".join(text.split()).strip()
    if not clean or len(clean) > CONSTANTS["trait_max_chars"]:
        raise ContractError("trait_limit_or_forbidden", "empty or >240 chars")
    low = clean.lower()
    for bad in FORBIDDEN_TRAIT_SUBSTRINGS:
        if bad in low:
            raise ContractError("trait_limit_or_forbidden", f"conflicts with locked core: {bad}")
    return clean


def select_night_trait_proposal(
    existing_traits: list[dict[str, Any]],
    candidates: list[dict[str, Any]],
) -> tuple[dict[str, Any] | None, int]:
    """Select at most ONE qualifying trait proposal per night pass (M4=B).

    Returns (proposal_or_none, tos_blocked_count).
    """
    existing_texts = {
        str(t.get("text", "")).strip().lower()
        for t in existing_traits
        if t.get("status") in ("approved", "pending", None)
    }
    active_count = sum(
        1 for t in existing_traits if t.get("status") in ("approved", None)
    )
    tos_blocked = 0
    if active_count >= CONSTANTS["learned_traits_cap"]:
        return None, 0

    qualifying: list[tuple[int, str, dict[str, Any]]] = []
    for cand in candidates:
        prov = cand.get("provenance")
        if prov not in ALLOWED_PROVENANCES:
            tos_blocked += 1
            continue
        ev = cand.get("evidence_nights")
        if not _is_int(ev) or ev < CONSTANTS["trait_min_evidence_nights"]:
            continue
        raw_text = cand.get("text")
        if not isinstance(raw_text, str):
            continue
        try:
            clean = validate_learned_trait(raw_text)
        except ContractError:
            continue
        if clean.lower() in existing_texts:
            continue
        clean_dates: list[str] = []
        date_tainted = False
        for d in cand.get("source_dates", [])[:16]:
            ds = str(d)
            try:
                verify_text_non_diary(ds)
            except ContractError:
                date_tainted = True
                break
            if contains_secret(ds):
                date_tainted = True
                break
            clean_dates.append(ds)
        if date_tainted:
            continue
        cid = str(cand.get("id") or hashlib.sha256(clean.encode("utf-8")).hexdigest()[:32])
        qualifying.append((ev, cid, {
            "id": cid,
            "text": clean,
            "evidence_nights": ev,
            "source_dates": clean_dates,
            "provenance": prov,
            "status": "pending",
        }))

    if not qualifying:
        return None, tos_blocked
    qualifying.sort(key=lambda t: (-t[0], t[1]))
    # Strictly at most max_trait_changes_per_night (1) per night!
    return qualifying[0][2], tos_blocked


def insert_competitive(
    pool: list[dict[str, Any]],
    cap: int,
    decay_per_day_milli: int,
    candidate: dict[str, Any],
    now_ms: int,
) -> tuple[bool, dict[str, Any] | None]:
    """Competitive pool insert (never timer-deleted).

    Returns (inserted, evicted_entry_or_none).
    Raises ContractError("pool_rejected_weaker_entry") when pool is full and candidate <= weakest.
    """
    check_provenance(candidate.get("provenance"))
    verify_text_non_diary(str(candidate.get("text", "")))
    candidate = dict(candidate)
    candidate["text"] = scrub_secrets(str(candidate.get("text", "")))
    cid = str(candidate["id"])
    for idx, existing in enumerate(pool):
        if existing["id"] == cid:
            pool[idx] = candidate
            return True, None
    if len(pool) < cap:
        pool.append(candidate)
        return True, None

    def score_of(e: dict[str, Any]) -> tuple[float, str]:
        sc = retention_score(
            float(e["strength"]),
            int(e["recalled"]),
            int(e["last_recalled_ms"]),
            now_ms,
            decay_per_day_milli,
        )
        return (sc, str(e["id"]))

    weakest_idx = min(range(len(pool)), key=lambda i: score_of(pool[i]))
    weakest_score, weakest_id = score_of(pool[weakest_idx])
    cand_score, cand_id = score_of(candidate)
    if cand_score < weakest_score or (cand_score == weakest_score and cand_id <= weakest_id):
        raise ContractError("pool_rejected_weaker_entry", f"score {cand_score:.4f} <= {weakest_score:.4f}")
    evicted = pool[weakest_idx]
    pool[weakest_idx] = candidate
    return True, evicted


def run_cli(payload: dict[str, Any]) -> dict[str, Any]:
    op = payload.get("op")
    if op == "constants_digest":
        return {"ok": True, "constants_digest": constants_digest(), "constants": CONSTANTS}
    if op == "verify_locked_core":
        raw_str = payload.get("raw_json", "")
        exp = payload.get("expected_sha256", "")
        doc = verify_locked_core_bytes(raw_str.encode("utf-8"), exp)
        return {"ok": True, "locked_invariants": doc["locked_invariants"]}
    if op == "resurface_cues":
        matches = resurface_liminal_cues(payload.get("query", ""), payload.get("liminal", []))
        return {"ok": True, "matches": matches}
    if op == "distill_liminal":
        sent, digest = distill_liminal_deterministic(payload.get("text", ""))
        return {"ok": True, "sentence": sent, "sentence_sha256": digest}
    raise ContractError("invalid_input", f"unknown op {op!r}")


def main() -> int:
    raw = sys.stdin.read()
    try:
        payload = json.loads(raw)
        if not isinstance(payload, dict):
            raise ContractError("invalid_input", "top-level JSON object required")
        res = run_cli(payload)
    except ContractError as exc:
        sys.stdout.write(json.dumps({"ok": False, "error": exc.code, "detail": exc.detail}) + "\n")
        return 1
    except Exception as exc:
        sys.stdout.write(json.dumps({"ok": False, "error": "invalid_input", "detail": str(exc)}) + "\n")
        return 1
    sys.stdout.write(json.dumps(res, sort_keys=True) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
