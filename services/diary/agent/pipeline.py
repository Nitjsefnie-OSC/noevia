"""Log pipeline — decides whether/how each exchange is logged, then logs it durably.

Decision sequence per exchange:
  1. skip_classifier (aux LLM): LOG or SKIP — meta/administrative exchanges are skipped.
  2. summarizer (aux LLM): assistant reply -> third-person prose for the assistant field.
  3. log_exchange: write-ahead journal + conditional backend append (idempotent replay).
  4. standing-section maintenance (gated, cheap aux call): INDEX.md update only when warranted.
"""
from __future__ import annotations

import logging
import re
from dataclasses import dataclass
from datetime import date, datetime
from typing import Optional

from . import deadline as _deadline
from . import corpus_write_native as native_write
from .corpus_store import CorpusStore
from .deadline import ExchangeBudget
from .llm import LLMClient, strip_reasoning, without_thoughts

log = logging.getLogger(__name__)

THINKING_MODEL_HINT = (
    "Output must be the final answer only. Do not show reasoning; do not wrap the answer in "
    "quotes or code fences."
)


@dataclass
class LogOutcome:
    decision: str           # 'logged' | 'skipped' | 'error'
    xid: Optional[str]
    reason: str


# talk_summary: words a model gives instead of a note ("skip", "None.", "[LOG: skip] ok"); never a note, however short the
# answer is.
MARKER_RE = re.compile(r"\[\s*log\b", re.I)
NO_NOTE_RE = re.compile(r"^\W*(?:(?:log|skip(?:ped)?|ok(?:ay)?|none|null|nil|nothing|n/?a|no|yes|done|empty|undefined|"
                        r"no (?:note|summary|text|output)|not applicable|nichts|keine?r?|ja|nein)\W*)+$", re.I)
# talk_summary: a note speaks about the person. "I" and "you" outside of quoted words mean that the answer was only said again.
_QUOTED_RE = re.compile(r'"[^"]*"|\u201c[^\u201d]*\u201d')
_SPOKEN_TO_RE = re.compile(r"\bI(?:['\u2019]m|['\u2019]d|['\u2019]ll|['\u2019]ve)?\b|\b(?:[Yy]ou(?:rs?|rself)?|[Mm]y)\b")
# talk_summary: up to this many characters an answer is so short that a note may be the same words.
SHORT_ANSWER = 300
NOTE_HINT = ("\n\nYour last text could not be used: it was empty, longer than the answer, the answer word for word, or it spoke to him (\"you\", \"I\") instead of about him. Say the thought of the "
             "answer about him, shorter than the answer and so that it can be understood without it. Output only the text.")


class LoggingPipeline:
    def __init__(self, store: CorpusStore, llm_main: LLMClient, llm_aux: LLMClient, templates: dict):
        self.store = store
        self.llm_main = llm_main
        self.llm_aux = llm_aux
        self.templates = templates

    # ---------------- LLM template calls (aux server) ----------------

    def _aux_call(self, template_key: str, system_prompt: str, budget: Optional[ExchangeBudget] = None, hint: str = "", client: Optional[LLMClient] = None, **fields) -> str:
        prompt = self.templates[template_key].format(**fields) + hint

        def call(gate, alive):
            # #1505: nothing of an aux call reaches the user (no gate is passed on). #172: with the deadline's
            # `alive` the call is streamed internally and its connection is closed when the deadline gives it
            # up, so the model server stops generating instead of holding its slot until max_tokens.
            return (client or self.llm_aux).chat(
                messages=[
                    {"role": "system", "content": system_prompt},
                    {"role": "user", "content": prompt},
                ],
                temperature=0.1,
                max_tokens=2048,
                stop=None,
                alive=alive,
            )

        if budget is None:
            return call(None, None)
        return budget.run(call, cap=_deadline.AUX_STEP_DEADLINE_S)

    # ---------------- steps ----------------

    def classify(self, user_message: str, assistant_message: str, budget: Optional[ExchangeBudget] = None) -> bool:
        """True => log, False => skip."""
        try:
            verdict = self._aux_call(
                "skip_classifier",
                THINKING_MODEL_HINT,
                budget=budget,
                user_message=user_message,
                assistant_message=assistant_message,
            )
        except Exception as exc:  # noqa: BLE001 — classifier failure must never lose a diary entry
            log.warning("skip classifier failed (%s); defaulting to LOG", exc)
            return True
        # Judge the verdict by its first token, not a fixed-width slice:
        # verdict.upper()[:12] misfires on leading whitespace or on phrasing
        # like "I would not skip this" ("skip" lands inside the first 12
        # chars). The classifier is prompted to answer LOG or SKIP; anything
        # unparseable defaults to LOG (fail-open, keep the entry).
        first_line = verdict.strip().splitlines()[0] if verdict.strip() else ""
        tokens = first_line.split()
        first_token = tokens[0].strip(".,:;!").upper() if tokens else ""
        return first_token != "SKIP"

    def summarize(self, assistant_message: str, budget: Optional[ExchangeBudget] = None) -> str:
        try:
            out = self._aux_call("summarizer", THINKING_MODEL_HINT, budget=budget, assistant_message=assistant_message)
            if getattr(out, "truncated", False):
                # services#166: a summary cut at the length cap ends mid-sentence; never save it as the entry.
                log.warning("summarizer reached its length cap; logging verbatim assistant reply")
                return assistant_message.strip()
            prose = out.strip()
            if prose.startswith('"') and prose.endswith('"') and len(prose) >= 2:
                prose = prose[1:-1].strip()
            return prose
        except Exception as exc:  # noqa: BLE001 — summary failure must not drop the exchange
            log.error("summarizer failed (%s); logging verbatim assistant reply", exc)
            return assistant_message.strip()

    def talk_summary(self, user_message: str, assistant_message: str, budget: Optional[ExchangeBudget] = None,
                     waited_for: bool = False) -> str:
        """The short note under the person's words. Unlike `summarize` it never falls back to the whole answer: a call
        that fails, a cut note or an empty one is an error, and the caller says so. A note that is none is asked for
        once more, with a hint. The whole answer is kept with the exchange and nowhere else, so its text said again
        is no note either, except for an answer of one or two sentences (SHORT_ANSWER) at the second try: there
        is little left to shorten, and such an entry would never get one."""
        budget, repeated, spoken, spoke = budget or ExchangeBudget(), False, None, False
        for hint in ("", NOTE_HINT):
            out = self._aux_call("talk_summary", THINKING_MODEL_HINT, budget=budget, hint=hint,
                                 client=getattr(self, "llm_note", None) if waited_for else None,
                                 user_message=user_message, assistant_message=assistant_message)
            if getattr(out, "truncated", False):
                raise RuntimeError("the note reached its length cap")
            note, _ = LLMClient.strip_log_marker(without_thoughts(strip_reasoning(out)))
            if note.startswith('"') and note.endswith('"') and len(note) >= 2:
                note = note[1:-1].strip()
            # What the model says decides nothing but this text, so a word like "skip" or something longer than what
            # it is a note of is no note.
            if MARKER_RE.search(note) or NO_NOTE_RE.match(note[:80]) or not note or (len(note) < 12 and len(assistant_message) > 60) or len(note) > max(1200, len(assistant_message)):
                continue
            said, whole = (" ".join(x.split()).casefold() for x in (note, assistant_message))
            repeated = said == whole or (len(whole) >= 60 and whole in said)
            to_him = bool(_SPOKEN_TO_RE.search(_QUOTED_RE.sub("", note)))
            longer = len(note.split()) > max(12, len(assistant_message.split()))
            if not hint and not repeated and (to_him or longer):
                spoken, spoke = note, to_him  # asked for once more; this alone never leaves an entry without a note
                continue
            if spoken and not spoke and longer and len(spoken) <= len(note):
                return spoken
            if not repeated or (hint and len(assistant_message.strip()) <= SHORT_ANSWER):
                return note
        if spoken:
            return spoken
        raise RuntimeError("the note is the answer itself" if repeated else "the note is not usable")

    def maintain_index(self, user_message: str, assistant_summary: str, today: str, budget: Optional[ExchangeBudget] = None) -> bool:
        """Gate then edit INDEX.md standing sections. Returns True if INDEX.md changed."""
        if not getattr(self.store, "index_enabled", True):
            return False  # corpus runs without an INDEX.md — skip the gate call entirely
        try:
            import json as _json

            current_sections = self.store.get_standing_sections_text(max_chars=4000)
            gate = self._aux_call(
                "index_maintenance",
                THINKING_MODEL_HINT,
                budget=budget,
                user_message=user_message,
                assistant_summary=assistant_summary,
                current_sections=current_sections,
            ).strip().upper()
            if not gate.startswith("UPDATE"):
                return False
            raw = self._aux_call(
                "index_edit",
                THINKING_MODEL_HINT,
                budget=budget,
                user_message=user_message,
                assistant_summary=assistant_summary,
                current_sections=current_sections,
                today=today,
            )
            data = _json.loads(_json_extract(raw))
            changed = self.store.update_standing_sections(
                data.get("open_questions") or [], data.get("timeline") or [], today
            )
            return changed is not None
        except Exception as exc:  # noqa: BLE001
            log.warning("index maintenance failed: %s", exc)
            return False

    # ---------------- entry point ----------------

    def log_exchange(
        self,
        user_message: str,
        assistant_message: str,
        topic: str = "",
        now: Optional[datetime] = None,
        day: Optional[date] = None,
        progress=None,
        budget: Optional[ExchangeBudget] = None,
    ) -> LogOutcome:
        now = now or datetime.now()
        day = day or now.date()
        # #1505: the classifier and summary share the exchange's deadline; each falls back when it
        # runs out, so a stuck aux call can delay the save but never hold it open.
        if budget is None:
            budget = ExchangeBudget()

        if progress:
            progress({"type": "status", "text": "Checking whether to save this exchange…"})
        if not self.classify(user_message, assistant_message, budget=budget):
            return LogOutcome(decision="skipped", xid=None, reason="meta/administrative or non-substantive")

        if progress:
            progress({"type": "status", "text": "Summarizing the saved diary entry…"})
        summary = self.summarize(assistant_message, budget=budget)
        if progress:
            progress({"type": "status", "text": "Saving diary entry…"})
        try:
            xid = self.store.log_exchange(
                day=day,
                sub_header=topic,
                me_text=user_message,
                claude_text=summary,
                now=now,
            )
        except native_write.NativeWriteUnavailable:
            # A selected native write may already hold a durable pending intent.
            # The app must return 503 and must not record the turn as saved history.
            raise
        except Exception as exc:  # noqa: BLE001
            log.exception("durable logging failed")
            return LogOutcome(decision="error", xid=None, reason=str(exc))

        # Standing sections: opportunistic; failures never affect the logged exchange.
        if progress:
            progress({"type": "status", "text": "Checking diary memory updates…"})
        # After the save, index upkeep gets its own short budget: a slow exchange must not skip it,
        # and it can never hold the reply open for longer than one aux step.
        self.maintain_index(user_message, summary, day.isoformat(), budget=ExchangeBudget(total_s=_deadline.AUX_STEP_DEADLINE_S))
        return LogOutcome(decision="logged", xid=xid, reason="")


def _json_extract(text: str) -> str:
    """Extract the first JSON object from a model reply (defensive against prose/fences)."""
    text = text.strip()
    if text.startswith("```"):
        text = text.strip("`")
        if text.lower().startswith("json"):
            text = text[4:]
    start = text.find("{")
    end = text.rfind("}")
    if start == -1 or end == -1 or end <= start:
        raise ValueError("no JSON object in model reply")
    return text[start : end + 1]
