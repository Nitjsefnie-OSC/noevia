"""LLM client for OpenAI-compatible chat and embedding endpoints."""
from __future__ import annotations

from contextlib import contextmanager
import json
import logging
import re
import socket
import threading
import time
from typing import Any, Dict, Iterator, List, Optional, Tuple
from urllib.parse import urlsplit

import httpx

from .util import ensure_not_redirect, make_client

log = logging.getLogger(__name__)

_LOG_MARKER_RE = re.compile(r"\n?\s*\[LOG:\s*(ok|skip)\s*\]\s*$")
# #1505: a model that writes its reasoning inline puts it FIRST: one or more complete leading blocks are
# removed, and a leading opener with no closer means the reasoning never ended, so nothing follows it as an
# answer. A literal "<think>" later in a reply (a question about the tag, a quoted snippet) is the user's
# text and stays.
_THINK_LEAD_BLOCK_RE = re.compile(r"\s*<(think|thinking)>.*?</\1>\s*", re.DOTALL | re.IGNORECASE)
_THINK_LEAD_OPEN_RE = re.compile(r"\s*<(think|thinking)>", re.IGNORECASE)
_THINK_OPENERS = ("<think>", "<thinking>")


def strip_reasoning(text: str, final: bool = True) -> str:
    """Visible text without a model's leading inline reasoning. With final=False (while streaming) the
    text is held back while it could still turn into a leading opener (nothing but whitespace, or a
    prefix of one), so a streamed prefix never shrinks."""
    while True:
        block = _THINK_LEAD_BLOCK_RE.match(text)
        if not block:
            break
        text = text[block.end():]
    if _THINK_LEAD_OPEN_RE.match(text):
        return ""
    if not final:
        head = text.lstrip().lower()
        if not head or (len(head) < len("<thinking>") and any(opener.startswith(head) for opener in _THINK_OPENERS)):
            return ""
    return text


# The talk (the Diary as a conversation) is stricter: whatever stands between thinking tags is thought, wherever it is.
_THINK_ANY_BLOCK_RE = re.compile(r"<(think|thinking)>.*?</\1>", re.DOTALL | re.IGNORECASE)
_THINK_ANY_OPEN_RE = re.compile(r"<(?:think|thinking)>", re.IGNORECASE)
_THINK_LONE_CLOSE_RE = re.compile(r".*</(?:think|thinking)>", re.DOTALL | re.IGNORECASE)
_THINK_TAG_START_RE = re.compile(r"</?(?:t(?:h(?:i(?:n(?:k(?:i(?:n(?:g)?)?)?)?)?)?)?)?\Z", re.IGNORECASE)


def without_thoughts(text: str, final: bool = True) -> str:
    """The text of a talk without any of the model's thinking: whole blocks, one that never ended (nothing after it is an
    answer), and everything before a closing tag that was never opened. With final=False (while streaming) the start
    of a tag is held back too, so that nothing shown has to be taken away again."""
    text = _THINK_ANY_BLOCK_RE.sub("", text)
    opened = _THINK_ANY_OPEN_RE.search(text)
    if opened:
        text = text[:opened.start()]
    text = _THINK_LONE_CLOSE_RE.sub("", text)
    if not final:
        text = text[:m.start()] if (m := _THINK_TAG_START_RE.search(text)) else text
    return text.lstrip()


# The end of a growing text that may still turn out to be the log marker, or space before it.
_MARKER_START_RE = re.compile(r"\s*(?:\[(?:L(?:O(?:G[^\]\n]{0,24}\]?\s*)?)?)?)?\Z", re.IGNORECASE)


class _AnswerStart:
    """services#166: the offset in a growing reply at which strip_reasoning(content, final=False).lstrip() starts.
    The leading reasoning is not scanned again on every delta: once the answer has begun the offset is fixed, and
    inside an unclosed block only a closing tag can change anything."""

    def __init__(self) -> None:
        self.at, self.found, self.in_block = 0, False, False

    def find(self, content: str, added: str) -> Optional[int]:
        if self.found:
            return self.at
        if self.in_block and not (">" in added and "</" in content[-len(added) - 10:]):
            return None
        while block := _THINK_LEAD_BLOCK_RE.match(content, self.at):
            self.at = block.end()
        self.in_block = bool(_THINK_LEAD_OPEN_RE.match(content, self.at))
        rest = content[self.at:]
        if self.in_block or not strip_reasoning(rest, final=False):
            return None
        self.at, self.found = len(content) - len(rest.lstrip()), True
        return self.at


# #127: the default answer-length cap (tokens) of the companion answer; llm.max_answer_tokens overrides it.
DEFAULT_MAX_ANSWER_TOKENS = 1024
# #164: the extra tokens a model that streams reasoning may spend before its answer. The model call is sent
# max_tokens = answer cap + this allowance, and the answer cap is then enforced on the visible answer only, so
# private reasoning never uses up the answer. llm.max_reasoning_tokens overrides it; 0 restores the #127 request.
DEFAULT_MAX_REASONING_TOKENS = 4096
# #164: the answer cap is in approximate tokens, enforced on the visible answer as characters: cap tokens times
# this fixed ratio. A streamed content piece is not a token (servers merge or split them), so the cap is measured
# on text, never on pieces. The server's max_tokens (answer cap + reasoning allowance) stays the hard bound.
CHARS_PER_TOKEN = 4
# #164: a stream is read this many visible characters past the cap before it is closed, so a trailing log
# marker (never counted) is not mistaken for answer text. Longer than any "[LOG: ok]" / "[LOG: skip]" line.
MARKER_SLACK_CHARS = 64


def visible_char_cap(max_tokens) -> Optional[int]:
    """#164: the visible-answer limit in characters for an answer cap in tokens (None: no cap)."""
    return None if max_tokens is None else int(max_tokens) * CHARS_PER_TOKEN


def cap_visible(content: str, max_tokens) -> tuple:
    """#164: (text, cut). The visible answer is `content` after inline reasoning and the trailing log marker
    are removed (and outer whitespace stripped). When it is longer than the character cap it is cut exactly
    there and returned without the marker (cut=True); otherwise `content` is returned unchanged."""
    limit = visible_char_cap(max_tokens)
    if limit is None:
        return content, False
    text = strip_reasoning(content)
    marker = _LOG_MARKER_RE.search(text)
    visible = (text[: marker.start()] if marker else text).strip()
    if len(visible) <= limit:
        return content, False
    return visible[:limit], True
# #127: appended to an answer the model server cut off at the cap, so a shortened answer is never silent.
SHORTENED_NOTE = "(This answer was shortened: it reached the answer length limit.)"


def with_shortened_note(text: str) -> str:
    return (text.rstrip() + "\n\n" + SHORTENED_NOTE) if text.strip() else SHORTENED_NOTE


class ChatReply(str):
    """Answer text with optional provider reasoning, never part of stored prose. `truncated` is True when
    the provider stopped at the length cap (finish_reason "length", #127)."""
    def __new__(cls, content: str, reasoning: str = "", truncated: bool = False):
        reply = super().__new__(cls, content)
        reply.reasoning = reasoning
        reply.truncated = truncated
        return reply


def _shutdown_upstream(holder: Dict[str, Any]) -> None:
    """#127: close the connection of a given-up model call so the model server notices the disconnect and
    stops generating. A socket shutdown also wakes the thread still blocked reading it; with no socket (an
    in-process transport) the response is closed instead."""
    response = holder.get("response")
    stream = holder.get("network") or (response.extensions.get("network_stream") if response is not None else None)
    sock = None
    if stream is not None:
        try:
            sock = stream.get_extra_info("socket")
        except Exception:  # noqa: BLE001
            sock = None
    if sock is not None:
        try:
            sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        return
    if response is not None:
        response.close()


class LLMError(RuntimeError):
    pass


# #135: the reason code and text for an answer the cap cut off before any answer text (reasoning used it all).
LENGTH_CAP_TEXT = ("The answer cap (LLM_MAX_ANSWER_TOKENS) was reached before any answer text; "
                   "nothing was saved. You can resend or raise the cap (or the reasoning allowance, "
                   "LLM_MAX_REASONING_TOKENS).")


class LengthCapError(LLMError):
    """#135: finish_reason "length" with an empty visible answer. Nothing was saved. Told apart from other
    model failures so /v1 and the stream can report reason "length_cap"."""
    def __init__(self, message: str = LENGTH_CAP_TEXT):
        super().__init__(message)


# #146: the text for an answer that stopped normally but held no answer text (empty, or only the log marker).
EMPTY_ANSWER_TEXT = "The model returned no final answer — nothing was saved. You can resend."


class EmptyAnswerError(LLMError):
    """#146: an empty answer after a normal stop (or a reply holding only the log marker). Nothing was saved.
    Told apart from other model failures, and from LengthCapError (the cap is not why it is empty), so /v1,
    the local exchange and the stream can report reason "empty_answer" with saved false."""
    def __init__(self, message: str = EMPTY_ANSWER_TEXT):
        super().__init__(message)


class _Redirected(LLMError):
    """An embeddings server answered with a redirect; never retried."""


class InputTooLarge(LLMError):
    """#1759: the embeddings server refused an input as longer than it can take in one batch or
    context (llama.cpp: "input (N tokens) is too large to process. increase the physical batch size
    (current batch size: B)", or the context-size form). Never retried: the answer would be the same.
    ``tokens`` and ``limit`` are what the server reported, when it did."""

    def __init__(self, message: str, tokens: Optional[int] = None, limit: Optional[int] = None):
        super().__init__(message)
        self.tokens = tokens
        self.limit = limit


_TOO_LARGE_RE = re.compile(r"too large to process|exceeds the available context size|larger than the max context size"
                           r"|exceed_context_size", re.IGNORECASE)
_TOO_LARGE_TOKENS_RE = re.compile(r"input \((\d+) tokens\)|\"n_prompt_tokens\"\s*:\s*(\d+)")
_TOO_LARGE_LIMIT_RE = re.compile(r"current batch size:\s*(\d+)|\"n_ctx\"\s*:\s*(\d+)")


def _first_int(rx: "re.Pattern[str]", text: str) -> Optional[int]:
    m = rx.search(text)
    if not m:
        return None
    return int(next(g for g in m.groups() if g))


def too_large_from_response(resp: httpx.Response) -> Optional[InputTooLarge]:
    """An InputTooLarge for an error answer that says the input is too long; None for any other answer."""
    if resp.status_code < 400:
        return None
    try:
        body = resp.text[:4000]
    except Exception:  # noqa: BLE001
        return None
    if not _TOO_LARGE_RE.search(body):
        return None
    return InputTooLarge(f"embeddings refused as too long (HTTP {resp.status_code}): {body[:300]}",
                         _first_int(_TOO_LARGE_TOKENS_RE, body), _first_int(_TOO_LARGE_LIMIT_RE, body))


# #1422 / #1065: the model the companion is configured for need not be an id the local engine
# serves. The served list is read at call time and remembered this long.
SERVED_TTL_S = 60.0
_LIST_TIMEOUT_S = 3.0
# Router launch flags that make a section something other than a chat model. Read from the router's
# own per-model status (flags, never names).
_NON_CHAT_FLAGS = frozenset({"--embedding", "--embeddings", "--reranking", "--rerank"})


# #112: the listing scope of one GET /api/health check (per thread; None outside a check).
_listing_scope = threading.local()


@contextmanager
def one_listing_per_check() -> Iterator[None]:
    """#112: inside this block each engine (base URL and credential) is listed at most once. Every
    client that asks gets the same answer, a failure included, so the chat and aux clients on one
    engine cost one /models call per health check. A nested block shares the outer block answers."""
    if getattr(_listing_scope, "memo", None) is not None:
        yield
        return
    _listing_scope.memo = {}
    try:
        yield
    finally:
        _listing_scope.memo = None


class EngineBusy(LLMError):
    """The engine is there and works for somebody else (or loads a model) for longer than anybody should wait."""


BUSY_STATUS = {"type": "status", "code": "busyModel", "text": "Just a moment, the model is busy."}
# The engine has taken the request after all: nobody is waited for any more.
THINKING_STATUS = {"type": "status", "code": "thinking", "text": "The model has read it and is thinking."}
# A refusal comes at once; after this long without one the request was taken, though its first byte may be far away.
TAKEN_AFTER_S = 1.5
# The talk waits for a busy engine this long, asking again every few seconds. The inference gate does not queue a caller
# without a person's credential: it refuses at once (409 engine_busy) while somebody else has the slot.
BUSY_WAIT_S = 300.0
BUSY_GAP_S = 2.0
# Refused connections and 5xx in a row before the talk gives up: an engine that restarts or changes its model looks like that.
HICCUPS = 4


def _quietly(emit, event) -> None:
    try:
        emit(event)
    except Exception:  # noqa: BLE001 - nobody listens any more; the call itself ends by that too
        pass


def refused_as(exc) -> Optional[str]:
    """What an engine's refusal means, told by its status and the gate's error code: "busy" (the same request may succeed in a
    moment), "away" (the gate has no engine behind it), or None (something else)."""
    response = getattr(exc, "response", None)
    if response is None:
        return None
    try:
        error = response.json().get("error")
    except Exception:  # noqa: BLE001 - no JSON, or a body that was not read
        error = None
    error = error if isinstance(error, dict) else {}
    if error.get("code") == "engine_unavailable":
        return "away"
    return "busy" if response.status_code in (429, 503) or (response.status_code == 409 and error.get("retryable") is True) else None


class EngineUnreachable(LLMError):
    """The model engine could not be contacted at all (transport failure)."""


class ModelNotServed(LLMError):
    """#2099: no model id the engine serves is configured for this role. The request is refused
    before anything is sent, so the engine never loads (and evicts for) a model nobody chose.
    `setting` names the configuration key; the message carries no model id."""

    def __init__(self, setting: str, message: str):
        super().__init__(message)
        self.setting = setting


def _served_entries(data: Any) -> List[Dict[str, Any]]:
    """The router's /v1/models body as [{id, loaded, chat}]. A fixed single-model server has no
    per-model `status`; it only answers once that model is loaded."""
    items = data.get("data") if isinstance(data, dict) else None
    if not isinstance(items, list):
        raise ValueError("unexpected model list shape")
    out = []
    for item in items:
        if not isinstance(item, dict) or not isinstance(item.get("id"), str) or not item["id"]:
            continue
        status = item.get("status")
        args = status.get("args") if isinstance(status, dict) else None
        out.append({
            "id": item["id"],
            "loaded": not isinstance(status, dict) or status.get("value") == "loaded",
            "chat": not (isinstance(args, list) and _NON_CHAT_FLAGS.intersection(a for a in args if isinstance(a, str))),
        })
    return out


_GATE_CLASS_HEADER = "x-noevia-class"
_GATE_TOKEN_HEADER = "x-noevia-class-token"
_VALID_GATE_CLASSES = frozenset(("user", "agent", "background"))


def _clean_gate_token(raw: str) -> str:
    token = (raw or "").strip()
    if not token:
        return ""
    if not all(0x21 <= ord(ch) <= 0x7E for ch in token):
        log.warning("INFERENCE_GATE_LANE_TOKEN contains invalid characters; ignoring it")
        return ""
    return token


def _clean_gate_class(raw: str) -> str:
    word = (raw or "").strip().lower()
    if not word:
        return "background"
    if word not in _VALID_GATE_CLASSES:
        log.warning("INFERENCE_GATE_CLASS must be user, agent, or background; defaulting to background")
        return "background"
    return word


def _origin_of(url: str) -> Optional[Tuple[str, str, int]]:
    try:
        parsed = urlsplit(url)
    except ValueError:
        return None
    scheme = (parsed.scheme or "").lower()
    if scheme not in ("http", "https") or not parsed.hostname:
        return None
    port = parsed.port if parsed.port is not None else (443 if scheme == "https" else 80)
    return (scheme, parsed.hostname.lower(), port)


class LLMClient:
    def __init__(
        self,
        base_url: str,
        api_key: str = "",
        chat_model: str = "",
        embed_model: str = "",
        timeout_s: float = 300.0,
        max_retries: int = 3,
        retry_backoff_s: float = 2.0,
        embed_base_url: str = "",
        resolve_served_model: bool = False,
        prefer_model_from: Optional["LLMClient"] = None,
        fallback_model: str = "",
        setting_key: str = "LLM_CHAT_MODEL",
        fallback_setting_key: str = "LLM_CHAT_FALLBACK_MODEL",
        gate_token: str = "",
        gate_class: str = "background",
    ):
        self.base_url = base_url.rstrip("/")
        self.chat_model = chat_model
        # Opt-in so a client built for a fixed endpoint behaves exactly as before. When on, every
        # chat call uses a model the endpoint serves (see resolve_chat_model).
        self.resolve_served_model = resolve_served_model
        self._prefer_from = prefer_model_from
        # #2099: the only substitute ever used is one the operator named; never "first listed".
        self.fallback_model = (fallback_model or "").strip()
        self.setting_key = setting_key
        self.fallback_setting_key = fallback_setting_key
        self._resolve_lock = threading.Lock()
        self._resolved: Optional[Tuple[float, str, str]] = None  # (expires, model, source)
        self._logged: Optional[Tuple[str, str]] = None
        self.embed_model = embed_model
        self.max_retries = max_retries
        # #164: added to every capped request; the cap itself is enforced on the visible answer.
        self.reasoning_tokens = DEFAULT_MAX_REASONING_TOKENS
        self.retry_backoff_s = retry_backoff_s
        self._gate_token = _clean_gate_token(gate_token)
        self._gate_class = _clean_gate_class(gate_class)
        self._origin = _origin_of(self.base_url)
        headers = {"Content-Type": "application/json"}
        if api_key:
            headers["Authorization"] = f"Bearer {api_key}"
        if self._gate_token:
            headers[_GATE_CLASS_HEADER] = self._gate_class
            headers[_GATE_TOKEN_HEADER] = self._gate_token
        event_hooks = None
        if self._gate_token:
            expected_origin = self._origin

            def _strip_gate_token_cross_origin(request: httpx.Request) -> None:
                if expected_origin is None or _origin_of(str(request.url)) != expected_origin:
                    request.headers.pop(_GATE_TOKEN_HEADER, None)
                    request.headers.pop(_GATE_CLASS_HEADER, None)

            event_hooks = {"request": [_strip_gate_token_cross_origin]}
        # Operator-configured endpoint (not user-supplied), so redirects stay allowed; any
        # cross-origin redirect strips the inference-gate lane headers before dispatch.
        self._client = make_client(
            base_url=self.base_url,
            timeout_s=timeout_s,
            headers=headers,
            follow_redirects=True,
            event_hooks=event_hooks,
        )
        # #697: embeddings may have their own server (the CPU `embed` sidecar), so they never ask
        # the one-model inference engine to swap its chat model out. Like web's EMBEDDING_BASE_URL,
        # the inference credential and gate lane token are not sent there.
        embed_base = (embed_base_url or "").rstrip("/")
        # Embedding calls never follow a redirect, on either path: the administrator can point them at
        # another address at runtime (embedding_migration), and a 307/308 would carry the Diary's text
        # wherever it says. The chat client above stays as it was.
        self._embed_client = (
            make_client(base_url=embed_base, timeout_s=timeout_s, headers={"Content-Type": "application/json"}, follow_redirects=False)
            if embed_base and embed_base != self.base_url
            else make_client(base_url=self.base_url, timeout_s=timeout_s, headers=headers, follow_redirects=False)
        )
        # In a person's lane, the vectors of the index still go in the background: nobody waits for them.
        self._index_client = (
            make_client(base_url=self.base_url, timeout_s=timeout_s, headers={**headers, _GATE_CLASS_HEADER: "background"}, follow_redirects=False)
            if self._gate_token and self._gate_class == "user" and embed_base in ("", self.base_url) else None
        )

    def __repr__(self) -> str:
        return (
            f"LLMClient(base_url={self.base_url!r}, chat_model={self.chat_model!r}, "
            f"gate_token_set={bool(self._gate_token)}, gate_class={self._gate_class!r})"
        )
    # ---------------- served-model resolution ----------------

    def _list_served(self) -> List[Dict[str, Any]]:
        # #112: inside one_listing_per_check, clients that reach the same endpoint with the same
        # credential share one listing, a failed one included.
        memo = getattr(_listing_scope, "memo", None)
        key = (self.base_url, self._client.headers.get("Authorization", ""), self._gate_class, self._gate_token)
        if memo is not None and key in memo:
            shared = memo[key]
            if isinstance(shared, Exception):
                raise shared
            return shared
        try:
            entries = self._fetch_served()
        except Exception as exc:
            if memo is not None:
                memo[key] = exc
            raise
        if memo is not None:
            memo[key] = entries
        return entries

    def away(self, vectors: bool = False) -> bool:
        """Whether the engine for chat (or, with `vectors`, the one for embeddings) cannot be reached or gives no sign
        of life within _LIST_TIMEOUT_S. Any reply, a refusal too, means that it is there. Asked before work that
        would otherwise wait for its own long timeouts, one after the other."""
        client = (self._embed_client or self._client) if vectors else self._client
        try:
            client.get("/models", timeout=_LIST_TIMEOUT_S)
            return False
        except httpx.TransportError:
            return True

    def _fetch_served(self) -> List[Dict[str, Any]]:
        try:
            resp = self._client.get("/models", timeout=_LIST_TIMEOUT_S)
        except httpx.TransportError as exc:
            raise EngineUnreachable(f"model engine unreachable ({type(exc).__name__})") from exc
        resp.raise_for_status()
        return _served_entries(resp.json())

    def resolve_chat_model(self) -> Tuple[str, str]:
        """(model id, source) to send as `model`. Source is "configured" (the endpoint serves the
        configured id), "fallback" (it does not, so the explicitly configured fallback id, or the id
        the partner client resolved to, is used; both are served) or "unverified" (the endpoint cannot
        list models, so the configured id is kept). #2099: a request never goes out without an
        explicit id the endpoint serves. When neither the configured id nor a configured substitute is
        served, raises ModelNotServed (naming the setting key, not its value) and sends nothing; the
        engine is never left to pick a model. Raises EngineUnreachable when the engine cannot be
        contacted and LLMError when it serves no chat model. The answer is remembered for
        SERVED_TTL_S (a refusal is not). Never leaves the configured endpoint."""
        if not self.resolve_served_model:
            if not self.chat_model.strip():
                raise self._not_configured()
            return self.chat_model, "configured"
        with self._resolve_lock:
            now = time.monotonic()
            if self._resolved and self._resolved[0] > now:
                return self._resolved[1], self._resolved[2]
            try:
                entries = self._list_served()
            except EngineUnreachable:
                self._resolved = None
                log.error("Diary model engine could not be reached to list its models")
                raise
            except Exception as exc:  # noqa: BLE001 - endpoint without a usable model list
                status = getattr(getattr(exc, "response", None), "status_code", None)
                if not self.chat_model.strip():
                    self._resolved = None
                    raise self._not_configured() from exc
                log.warning("model list unavailable (%s%s); using the model set in %s",
                            type(exc).__name__, f" {status}" if status else "", self.setting_key)
                model, source, why = self.chat_model, "unverified", "the endpoint did not list its models"
            else:
                try:
                    model, source, why = self._choose(entries)
                except ModelNotServed as refusal:
                    self._resolved = None
                    if self._logged != ("", "not_served"):
                        self._logged = ("", "not_served")
                        log.error("%s", refusal)
                    raise
            self._resolved = (now + SERVED_TTL_S, model, source)
            if self._logged != (model, source):
                self._logged = (model, source)
                if source == "fallback":
                    log.warning("Diary chat model: the id set in %s is not served; using %s", self.setting_key, why)
                else:
                    log.info("Diary chat model chosen (%s): %s", source, why)
            return model, source

    def _not_configured(self) -> ModelNotServed:
        return ModelNotServed(
            self.setting_key,
            f"no model id is set in {self.setting_key}; set it to an id the model engine serves "
            "(the diary never lets the engine choose a model)")

    def _choose(self, entries: List[Dict[str, Any]]) -> Tuple[str, str, str]:
        # #112: the configured id must be a chat-capable served id (not an embedding or reranking
        # section), not merely a listed one.
        chat_ids = {e["id"] for e in entries if e["chat"]}
        if not chat_ids:
            raise LLMError("the model engine serves no chat model")
        if self.chat_model in chat_ids:
            return self.chat_model, "configured", "the configured model is served"
        if self.fallback_model and self.fallback_model in chat_ids:
            return self.fallback_model, "fallback", f"the explicit fallback set in {self.fallback_setting_key}"
        # #112: the last substitute of the aux role is the resolved id of the chat client. The caller
        # sets prefer_model_from only when both roles name the same engine. This is not an explicit
        # fallback: the operator named no id for aux here, and the chat id is whatever chat resolved
        # to, including the chat fallback. It is used only after the aux id and the aux fallback are
        # both unserved.
        partner = ""
        if self._prefer_from is not None and self._prefer_from is not self:
            try:
                partner = self._prefer_from.resolve_chat_model()[0]
            except LLMError:
                pass
        if partner and partner in chat_ids:
            return partner, "fallback", "the chat model's id"
        raise ModelNotServed(
            self.setting_key,
            f"the model id set in {self.setting_key} is not served by the model engine; "
            f"set {self.setting_key} to a served id"
            + (f" (the fallback set in {self.fallback_setting_key} is not served either)" if self.fallback_model else
               f" or set {self.fallback_setting_key} to a served id")
            + ". No request was sent.")

    def invalidate_resolution(self) -> None:
        with self._resolve_lock:
            self._resolved = None

    # ---------------- shared retry plumbing ----------------

    def _post_with_retries(self, path: str, payload: Dict[str, Any], describe: str, parse, client=None,
                           refuse_redirect: bool = False, detect_too_large: bool = False) -> Any:
        """POST with bounded retries; `parse` validates the response body and
        returns the result. Shared by chat() and embed(), which previously
        duplicated the retry loop (including its bug of sleeping after the
        final failed attempt before raising)."""
        last_exc: Optional[Exception] = None
        for attempt in range(self.max_retries):
            try:
                resp = (client or self._client).post(path, json=payload)
                if refuse_redirect:
                    try:
                        ensure_not_redirect(resp)  # raise_for_status() counts a 3xx as success
                    except RuntimeError as redirected:
                        raise _Redirected(f"{describe} server redirected (HTTP {resp.status_code}); redirects are refused") from redirected
                if detect_too_large:
                    too_large = too_large_from_response(resp)
                    if too_large is not None:
                        raise too_large
                resp.raise_for_status()
                return parse(resp.json())
            except (_Redirected, InputTooLarge):
                raise  # not retried: the answer would be the same, and each try would send the text again
            except Exception as exc:  # noqa: BLE001 - retry any transport/parse failure
                last_exc = exc
                if attempt == self.max_retries - 1:
                    break  # last attempt: no point sleeping before raising
                wait = self.retry_backoff_s * (2**attempt)
                log.warning("%s attempt %d failed (%s); retrying in %.1fs", describe, attempt + 1, exc, wait)
                self._sleep(wait)
        raise LLMError(f"{describe} failed after {self.max_retries} attempts: {last_exc}") from last_exc

    # ---------------- chat ----------------

    def chat(
        self,
        messages: List[Dict[str, str]],
        model: Optional[str] = None,
        temperature: float = 0.7,
        max_tokens: Optional[int] = None,
        stop: Optional[List[str]] = None,
        alive=None,
    ) -> str:
        """One chat completion. With `alive` (the exchange deadline hook, #127) the request is streamed
        internally and its connection is closed when the deadline gives the call up, so the model server
        stops generating; the reply is the same as the non-streamed one."""
        if alive is not None:
            try:
                return self._chat_cancellable(messages, model, temperature, max_tokens, stop, alive)
            except LLMError:
                self.invalidate_resolution()  # the served list may have changed; look again next time
                raise
        payload: Dict[str, Any] = {
            "model": model or self.resolve_chat_model()[0],
            "messages": messages,
            "temperature": temperature,
            "stream": False,
        }
        if max_tokens is not None:
            payload["max_tokens"] = self._request_tokens(max_tokens)
        if stop:
            payload["stop"] = stop

        def parse_chat(data: Any) -> str:
            content = data["choices"][0]["message"]["content"]
            if not isinstance(content, str):
                raise LLMError("unexpected chat response shape: no text")  # never the reply itself: this reaches the log
            message = data["choices"][0]["message"]
            reasoning = message.get("reasoning_content") or message.get("reasoning") or ""
            content, cut = cap_visible(content, max_tokens)  # #164/#166: the same visible cap as the stream
            if cut:
                log.warning("Diary model answer reached its length cap (%s tokens, as %s characters) and was shortened",
                            max_tokens, visible_char_cap(max_tokens))
            return ChatReply(strip_reasoning(content), reasoning if isinstance(reasoning, str) else "",
                             cut or data["choices"][0].get("finish_reason") == "length")

        try:
            return self._post_with_retries("/chat/completions", payload, "chat", parse_chat)
        except LLMError:
            self.invalidate_resolution()  # the served list may have changed; look again next time
            raise

    def _chat_cancellable(self, messages, model, temperature, max_tokens, stop, alive):
        """#127: chat() for a call bounded by the exchange deadline. Streamed internally (a model server
        notices a client disconnect while it streams), accumulated, and closed when the call is given up.
        A failure before the provider answered (no connection, a 5xx) is retried as chat() does; once the
        answer has begun, or after the call was given up, nothing is sent again."""
        last_exc: Optional[Exception] = None
        for attempt in range(self.max_retries):
            if getattr(alive, "abandoned", False):
                break
            try:
                content, reasoning, finish = self._stream_completion(messages, model, temperature, max_tokens, stop, alive, None)
                return ChatReply(strip_reasoning(content), reasoning, finish == "length")
            except (httpx.ConnectError, httpx.ConnectTimeout, httpx.HTTPStatusError) as exc:
                status = getattr(getattr(exc, "response", None), "status_code", 500)
                if status < 500:
                    raise LLMError(f"chat failed: HTTP {status}") from exc
                last_exc = exc
                if attempt == self.max_retries - 1:
                    break
                wait = self.retry_backoff_s * (2**attempt)
                log.warning("chat attempt %d failed (%s); retrying in %.1fs", attempt + 1, type(exc).__name__, wait)
                self._sleep(wait)
            except LLMError:
                raise
            except Exception as exc:  # noqa: BLE001 - transport/parse failure after the answer began
                raise LLMError(f"chat failed: {type(exc).__name__}") from exc
        raise LLMError(f"chat failed after {self.max_retries} attempts: {last_exc}") from last_exc

    def _sleep(self, seconds: float) -> None:
        """The retry backoff: one seam per client, so a test records only this client's waits (#3150)."""
        time.sleep(seconds)

    def chat_stream(self, messages, emit, temperature=0.7, alive=None, max_tokens=None, flowing=False):
        """Stream real provider output once; retain log markers only for capture. `alive`, when given,
        is called on every line the provider sends (#1505: the exchange deadline counts it as progress).
        `max_tokens` caps the answer (#127); an answer cut off there ends with SHORTENED_NOTE. `flowing`: every
        word is sent as it comes; only what may be the start of a log marker waits."""
        try:
            return self._chat_stream(messages, emit, temperature, alive, max_tokens, flowing)
        except Exception:
            self.invalidate_resolution()  # the served list may have changed; look again next time
            raise

    def _chat_stream(self, messages, emit, temperature, alive=None, max_tokens=None, flowing=False):
        content, reasoning, finish = self._stream_before_answer(messages, temperature, max_tokens, alive, emit, flowing)
        content = strip_reasoning(content)  # #1505: the final answer never carries inline reasoning
        visible, _ = self.strip_log_marker(content)
        truncated = finish == "length"
        if not visible and truncated:
            raise LengthCapError()  # #135: the cap, not the provider, is why there is no answer
        if not visible:
            raise EmptyAnswerError()  # #146: a normal stop with no answer text
        emit({"type": "answer", "text": with_shortened_note(visible) if truncated else visible})
        return ChatReply(content, reasoning, truncated)

    def _stream_before_answer(self, messages, temperature, max_tokens, alive, emit, flowing=False):
        """#2940: the streamed exchange, retried like chat(alive=...) while the model server has not
        answered yet: a refused or timed-out connection or a 5xx (a model still loading after a restart).
        Nothing reached `emit` before such a failure, so a retry never repeats an event. A 4xx, a failure
        after the answer began, or a call the exchange deadline gave up is not retried; when every
        attempt fails the last failure is raised unchanged."""
        since, hiccups, told = time.monotonic(), 0, False
        while flowing:  # the talk: ends with the answer or an error
            taken = threading.Timer(TAKEN_AFTER_S, _quietly, (emit, THINKING_STATUS))
            taken.daemon = True
            try:
                if told:
                    taken.start()
                return self._stream_completion(messages, None, temperature, max_tokens, None, alive, emit, flowing)
            except httpx.HTTPStatusError as exc:
                taken.cancel()  # before the page is told again that the engine is busy
                if refused_as(exc) != "busy":
                    if exc.response.status_code < 500 or refused_as(exc) == "away" or hiccups >= HICCUPS:
                        raise
                    hiccups += 1
                    self._wait_for_the_engine(alive)
                    continue
                hiccups = 0  # it is there
                if time.monotonic() - since > BUSY_WAIT_S:
                    raise EngineBusy("the engine stayed busy") from exc
                emit(BUSY_STATUS)
                told = True
                self._wait_for_the_engine(alive)
            except (httpx.ConnectError, httpx.ConnectTimeout, EngineUnreachable):
                if hiccups >= HICCUPS:
                    raise
                hiccups += 1
                self._wait_for_the_engine(alive)
            finally:
                taken.cancel()
        for attempt in range(max(1, self.max_retries)):
            try:
                return self._stream_completion(messages, None, temperature, max_tokens, None, alive, emit, flowing)
            except (httpx.ConnectError, httpx.ConnectTimeout, httpx.HTTPStatusError, EngineUnreachable) as exc:
                # EngineUnreachable: the served-model listing could not connect (Python only; the Rust
                # answer half sends the configured id without listing).
                status = getattr(getattr(exc, "response", None), "status_code", 500)
                if (status < 500 or attempt >= self.max_retries - 1
                        or getattr(alive, "abandoned", False)):
                    raise
                wait = self.retry_backoff_s * (2**attempt)
                log.warning("chat stream attempt %d failed (%s); retrying in %.1fs", attempt + 1, type(exc).__name__, wait)
                self._sleep(wait)

    def _wait_for_the_engine(self, alive) -> None:
        if getattr(alive, "abandoned", False):
            raise LLMError("the answer was given up")
        if alive is not None:
            alive()  # a sign of life, and the end of it when the caller has gone
        self._sleep(BUSY_GAP_S)

    def _request_tokens(self, answer_cap: int) -> int:
        """#164: the max_tokens sent to the model server: the visible-answer cap plus the reasoning allowance."""
        try:
            allowance = max(0, int(getattr(self, "reasoning_tokens", 0) or 0))
        except (TypeError, ValueError):
            allowance = 0
        return int(answer_cap) + allowance

    def _stream_completion(self, messages, model, temperature, max_tokens, stop, alive, emit, flowing=False):
        """One streamed request: (content, reasoning, finish_reason). `emit` (optional) receives deltas and
        telemetry. #127: when `alive` offers on_abandon, the connection is shut down as soon as the
        exchange deadline gives the call up, also while waiting for the first byte."""
        chat_model = model or self.resolve_chat_model()[0]
        payload: Dict[str, Any] = {"model": chat_model, "messages": messages,
                                   "temperature": temperature, "stream": True}
        if max_tokens is not None:
            payload["max_tokens"] = self._request_tokens(max_tokens)
        if stop:
            payload["stop"] = stop

        def telemetry(data):
            if emit is None:
                return
            timings = data.get("timings")
            if isinstance(timings, dict) and "draft_n" in timings and "draft_n_accepted" in timings:
                emit({"type": "mtp", "model": data.get("model") or chat_model,
                      "timings": {"draft_n": timings["draft_n"], "draft_n_accepted": timings["draft_n_accepted"]}})
        holder: Dict[str, Any] = {}

        def trace(name, info):
            # The connection, as soon as it exists: a reply that has not started yet can still be closed.
            if name == "connection.connect_tcp.complete" and isinstance(info, dict):
                holder["network"] = info.get("return_value")

        on_abandon = getattr(alive, "on_abandon", None)
        unregister = on_abandon(lambda: _shutdown_upstream(holder)) if callable(on_abandon) else None
        content, reasoning, sent, finish = "", "", 0, None
        completed = False
        # #164: the answer cap is enforced on visible characters (cap_visible), never on how the stream is
        # chunked; reasoning, separate or inline, and the trailing log marker are not counted. Once the visible
        # text runs MARKER_SLACK_CHARS past the cap the stream is closed, which stops the model server.
        limit = visible_char_cap(max_tokens)
        capped = False
        answer = _AnswerStart()
        try:
            with self._client.stream("POST", "/chat/completions", json=payload, extensions={"trace": trace}) as response:
                holder["response"] = response
                if flowing and response.status_code >= 400:
                    response.read()  # why it was refused: refused_as
                response.raise_for_status()
                if flowing:
                    emit(THINKING_STATUS)
                if "text/event-stream" not in response.headers.get("content-type", ""):
                    data = json.loads(response.read())
                    if alive is not None:
                        alive()
                    telemetry(data)
                    completed = True
                    choice = data["choices"][0]
                    finish = choice.get("finish_reason")
                    message = choice["message"]
                    content = message.get("content") or ""
                    reasoning = message.get("reasoning_content") or message.get("reasoning") or ""
                    if not isinstance(content, str) or not isinstance(reasoning, str):
                        raise LLMError("invalid provider answer")
                    # #1505: provider reasoning is kept request-local, never streamed or stored as the answer.
                    content = strip_reasoning(content)
                else:
                    for line in response.iter_lines():
                        if alive is not None:
                            alive()
                        if not line.startswith("data:"):
                            continue
                        raw = line[5:].strip()
                        if raw == "[DONE]":
                            completed = True
                            break
                        data = json.loads(raw)
                        telemetry(data)
                        if data.get("error"):
                            raise LLMError("provider stream failed")
                        choices = data.get("choices") or []
                        if not choices:
                            continue
                        if choices[0].get("finish_reason"):
                            completed = True
                            finish = choices[0]["finish_reason"]
                        delta = choices[0].get("delta") or {}
                        thought = delta.get("reasoning_content") or delta.get("reasoning") or ""
                        if isinstance(thought, str) and thought:
                            reasoning += thought  # #1505: retained request-local only; never streamed
                        text = delta.get("content") or ""
                        if isinstance(text, str) and text:
                            content += text
                            if emit is None and limit is None:
                                continue
                            # One visible-text computation per delta, shared by the cap and the deltas sent.
                            # services#166: lstrip, as the saved answer is stripped: joined deltas must be a prefix of it.
                            if flowing:
                                shown = without_thoughts(content, final=False)
                                if len(shown) < sent:  # a closing tag that was never opened: what was shown was thought
                                    sent = 0
                                    emit({"type": "answer", "text": ""})
                            else:
                                start = answer.find(content, text)
                                shown = "" if start is None else content[start:]
                            if limit is not None and len(shown.strip()) > limit + MARKER_SLACK_CHARS:
                                completed, capped = True, True
                                break  # leaving the block closes the stream; the cut is made below
                            if emit is None:
                                continue
                            # Keep inline reasoning and the trailing protocol marker out of visible tokens.
                            # (The 128 held back exceed MARKER_SLACK_CHARS, so no delta passes the cap.)
                            ready = _MARKER_START_RE.search(shown).start() if flowing else len(shown) - 128
                            end = max(sent, min(ready, limit if limit is not None else len(shown)))
                            if end > sent:
                                emit({"type": "delta", "text": shown[sent:end]})
                                sent = end
        finally:
            if unregister is not None:
                unregister()
        if not completed:
            raise LLMError("provider stream ended before completion")
        if flowing:
            content = without_thoughts(content)
        content, cut = cap_visible(content, max_tokens)  # #164: exact, whatever the chunking
        if cut:
            finish = "length"
            # #127: the cap is logged, never the text.
            log.warning("Diary model answer reached its length cap (%s tokens, as %s characters) and was shortened",
                        max_tokens, limit)
        elif finish == "length":
            # #164: the server's hard bound (answer cap + reasoning allowance) stopped the call.
            log.warning("Diary model call reached its server token limit (%s tokens) and was shortened",
                        payload.get("max_tokens"))
        return content, reasoning, finish

    # ---------------- log-marker handling ----------------

    @staticmethod
    def strip_log_marker(reply: str) -> tuple:
        """Split a reply into (visible_text, decision) where decision is 'ok'|'skip'|None.

        The marker must be the last line; if it appears anywhere else it is treated as
        ordinary text (defensive: keeps prompt-injection markers in diary text harmless).
        """
        m = _LOG_MARKER_RE.search(reply)
        if not m:
            return reply.strip(), None
        return reply[: m.start()].strip(), m.group(1)

    # ---------------- embeddings ----------------

    def embed(self, texts: List[str], model: Optional[str] = None, for_index: bool = False) -> List[List[float]]:
        if not texts:
            return []

        def parse_embed(data: Any) -> List[List[float]]:
            items = data.get("data", [])
            if len(items) != len(texts):
                raise LLMError(f"embedding count mismatch: sent {len(texts)}, got {len(items)}")
            # API may return embeddings out of order; 'index' restores order.
            items = sorted(items, key=lambda d: d.get("index", 0))
            return [item["embedding"] for item in items]

        return self._post_with_retries(
            "/embeddings",
            {"model": model or self.embed_model, "input": texts},
            "embeddings",
            parse_embed,
            client=(self._index_client if for_index else None) or self._embed_client,
            refuse_redirect=True,
            detect_too_large=True,
        )

    def close(self) -> None:
        self._embed_client.close()
        if self._index_client is not None:
            self._index_client.close()
        self._client.close()
