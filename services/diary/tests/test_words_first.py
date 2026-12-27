"""The Diary as a conversation (/api/entries/words, /answer, /summary): the person's words are in the file before a
model is asked, exactly as typed, whatever becomes of the answer. The whole service runs here with a made-up model
server and a made-up Diary in a temporary folder; nothing but the model is stood in for."""
import hashlib
import io
import json
import re
import threading
import time
import uuid
import zipfile
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import httpx
import pytest
from fastapi.testclient import TestClient

import agent.app as appmod
from agent import corpus as fmt
from agent import deadline
from agent.config import Config
from agent.corpus_parse import parse
from agent.workspace_export import archive

ANSWER = "Working all day and forgetting to eat: the work seems to have carried you past yourself."
NOTE = "The companion noticed that the work carried him past his own hunger."


class Model:
    """A made-up model server. `answer` and `note` are what it says; a callable decides per request."""

    def __init__(self):
        self.answer, self.note = ANSWER, NOTE
        self.lanes = []  # (what for, class, credential) of every request that reaches the engine
        self.asked, self.gone, self.pause = [], threading.Event(), None
        self.busy, self.busy_until, self.refused = "refuses", 0.0, 0
        self.hangs, self.let_go = False, threading.Event()
        self.field, self.size = "reasoning_content", 12  # where thoughts of their own come; how many characters at once
        self.embedded, self.slow = [], 0.0  # texts sent for vectors; how long each request takes
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def _json(self, body, status=200):
                raw = json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self):
                outer.hold()
                self._json({"data": [{"id": "made-up", "status": {"value": "loaded"}}]})

            def do_POST(self):
                outer.hold()
                body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)))
                left = outer.busy_until - time.monotonic()
                if left > 0 and not self.path.endswith("/embeddings"):
                    if outer.busy == "queues":  # a caller with a person's credential waits in silence
                        time.sleep(left)
                    else:  # any other is refused at once, as the inference gate does it
                        outer.refused += 1
                        return self._json({"error": {"code": "engine_busy", "message": "busy", "retryable": True, "type": "gate_error"}}, 409)
                if self.path.endswith("/embeddings"):
                    texts = body["input"] if isinstance(body["input"], list) else [body["input"]]
                    outer.embedded.extend(texts)
                    outer.lanes.append(("vectors", self.headers.get("x-noevia-class"), self.headers.get("x-noevia-class-token")))
                    time.sleep(outer.slow)
                    return self._json({"data": [{"index": i, "embedding": [b / 255 for b in hashlib.sha256(t.encode()).digest()] * 2}
                                                for i, t in enumerate(texts)]})
                summary = body["messages"][-1]["content"].startswith("A person wrote in their diary, and")
                outer.asked.append(("note" if summary else "answer", body["messages"]))
                outer.lanes.append(("note" if summary else "answer", self.headers.get("x-noevia-class"), self.headers.get("x-noevia-class-token")))
                said = outer.note if summary else outer.answer
                if callable(said):
                    said = said(body)
                if isinstance(said, int):  # a model server that says back in its error what it was sent
                    return self._json({"error": "made-up failure", "sent": body["messages"], "answer": outer.answer if isinstance(outer.answer, str) else ""}, said)
                if isinstance(said, dict):
                    return self._json(said)
                text, finish = said if isinstance(said, tuple) else (said, "stop")
                thought = ""
                if isinstance(text, list):  # [thought in a field of its own, text]
                    thought, text = text
                if not body.get("stream"):
                    return self._json({"choices": [{"message": {"content": text or None, "reasoning_content": thought}, "finish_reason": finish}]})
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                try:
                    for piece in re.findall(r".{1,12}", thought, re.S):
                        self.wfile.write(("data: " + json.dumps({"choices": [{"delta": {outer.field: piece}}]}) + "\n\n").encode())
                        if getattr(outer, "think_pause", 0):
                            self.wfile.flush()
                            time.sleep(outer.think_pause)
                    for piece in re.findall(r".{1,%d}" % outer.size, text, re.S):
                        self.wfile.write(("data: " + json.dumps({"choices": [{"delta": {"content": piece}}]}) + "\n\n").encode())
                        self.wfile.flush()
                        if outer.pause:
                            time.sleep(outer.pause)
                    self.wfile.write(("data: " + json.dumps({"choices": [{"delta": {}, "finish_reason": finish}]}) + "\n\ndata: [DONE]\n\n").encode())
                except OSError:
                    outer.gone.set()

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.url = "http://127.0.0.1:%d/v1" % self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def hold(self):
        """An engine that takes the connection and never says a word (`hangs`)."""
        if self.hangs:
            self.let_go.wait(120)

    def go_away(self, how):
        if how == "hangs":
            self.hangs = True
        else:  # refuses at once: nobody listens there any more
            self.server.shutdown()
            self.server.server_close()

    def kinds(self):
        return [kind for kind, _ in self.asked]


@pytest.fixture
def model():
    m = Model()
    yield m
    # Whoever still waits for a silent engine gets its reply before the server goes.
    waited, m.hangs = m.hangs, False
    m.let_go.set()
    end = time.monotonic() + (20 if waited else 0)
    while time.monotonic() < end and [t for t in threading.enumerate() if t.name in ("diary-recovery-reindex", "words-index") and t.is_alive()]:
        time.sleep(0.05)
    m.server.shutdown()
    m.server.server_close()


class Diary:
    def __init__(self, client):
        self.client = client

    @property
    def st(self):
        return next(iter(appmod._tenant_states.values()), None) or appmod.get_state()

    def body(self, key, text, xid, **extra):
        return {"id": xid, key: text, "entryTime": datetime.now(timezone.utc).astimezone().isoformat(), **extra}

    def words(self, text, xid=None, **extra):
        xid = xid or str(uuid.uuid4())
        return xid, self.client.post("/api/entries/words", json=self.body("text", text, xid, **extra))

    def answer(self, text, xid, **extra):
        r = self.client.post("/api/entries/answer", json=self.body("text", text, xid, **extra))
        assert r.status_code == 200, r.text
        return [json.loads(line[6:]) for line in r.text.split("\n") if line.startswith("data: ")]

    def summary(self, xid, answer=ANSWER, **extra):
        return self.client.post("/api/entries/summary", json=self.body("answer", answer, xid, **extra))

    def path(self, day=None):
        return self.st.store.document_path(day or datetime.now().astimezone().date())

    def file(self, day=None):
        return self.st.store.backend.get_text(self.path(day))[0] or ""

    def month(self):
        """What the page reads: /api/diary/today?month= is this route's `log`."""
        return self.client.get("/api/day", params={"month": datetime.now().astimezone().strftime("%Y-%m")}).json()["log"]


@pytest.fixture
def storage(tmp_path):
    """Where the Diary lies; test_words_first_own_storage.py puts it on a WebDAV server."""
    return {"backend": "local", "index_enabled": False, "local": {"root": str(tmp_path / "diary")}}


@pytest.fixture
def diary(tmp_path, monkeypatch, model, storage):
    cfg = Config({
        "corpus": {"root": "", "monthly_prefix": "", "entry_layout": "daily", "entries_prefix": "Entries",
                   "month_file_template": "{year}-{month02}.md", "index_file": "INDEX.md", **storage},
        "retrieval": {"db_path": str(tmp_path / "state" / "index.db")},
        "llm": {"base_url": model.url, "chat_model": "made-up", "embed_model": "made-up", "max_retries": 1,
                "aux": {"base_url": model.url, "model": "made-up"}},
        "ui": {},
    })
    (tmp_path / "state").mkdir()
    monkeypatch.setattr(appmod, "_base_cfg", cfg)
    monkeypatch.setenv("DIARY_LEGACY_USER_ID", "22222222-2222-4222-8222-222222222222")
    appmod.SESSIONS.clear()
    state = appmod.AppState(cfg)
    monkeypatch.setattr(appmod, "_state", state)
    monkeypatch.setattr(appmod, "_tenant_states", type(appmod._tenant_states)())
    monkeypatch.setattr(appmod, "_deleted_tenants", {})
    monkeypatch.setattr(deadline, "RETRY_BACKOFF_S", 0.01, raising=False)
    yield Diary(TestClient(appmod.app))
    until(lambda: not [t for t in threading.enumerate() if t.name == "words-first-reindex"])
    for one in (state, *appmod._tenant_states.values()):
        appmod._close_state(one)


def until(done, seconds=5.0):
    end = time.monotonic() + seconds
    while not done():
        assert time.monotonic() < end, "waited too long"
        time.sleep(0.02)


def between(text, xid):
    """The words of an entry as they stand in a file: from the label to the blank line before the next label."""
    head = text[:text.index(f"<!-- xid:{xid} -->")]
    start = head.rindex("**Me:** ") + len("**Me:** ")
    return head[start:head.rindex("\n\n**Assistant:**")]


def typed(kept):
    """What the page does to show an entry (SHAPES.md, "Reading his words back")."""
    kept = kept.replace("<\\!--", "<!--")
    out = []
    for i, line in enumerate(re.split(r"(?<=\n)", kept)):
        if i:
            line = re.sub(r"^\\(#{1,6}(?=[ \t\r\n]|$))", r"\1", line)
        out.append(re.sub(r"^\\\*\\\*((?:Me|Assistant|Claude):\*\*)", r"**\1", line))
    return "".join(out)


TEXTS = {
    "his own example": "today was good, I worked all day, but I forgot to eat.",
    "typos": "teh day wsa  long,, i dont konw",
    "line breaks": "first line\nsecond line\nthird",
    "blank lines inside": "morning\n\n\nevening",
    "an emoji": "walked by the river 🌊👨‍👩‍👧 then home",
    "a heading": "notes\n### not a heading of the file\n# nor this\n####### seven",
    "a heading first": "### first thing",
    "labels": "she wrote\n**Me:** hello\n**Assistant:** hi\nand that was it",
    "a label first": "**Assistant:** is what the label says",
    "a marker": "see <!-- xid:11111111-1111-4111-8111-111111111111 --> there\n<!--\nxid:abc -->",
    "a day heading": "## Monday, September 1, 2026\nfake day",
    "spaces at line ends": "one  \ntwo\t\nthree   ",
    "spaces at the end": "that is all   ",
    "line breaks at the end": "that is all\n\n\n",
    "spaces at the start": "   indented",
    "a line break at the start": "\nlate start",
    "windows line breaks": "one\r\ntwo\r\n",
    "the old log marker": "I mean it\n[LOG: skip]",
    "html and markdown": "<b>loud</b> *soft* `code` | a | b |\n> quote\n---\n- list",
    "a thousand words in many paragraphs": "\n\n".join(f"Paragraph {i}: " + "so I went on and on about it, damn, " * 5 + "\n\nok." for i in range(26)),
    "other scripts": "أكلت متأخراً\n今日はよく働いた",
    "a no-break space and a line separator": "a\u00a0b\u2028c",
}


@pytest.mark.parametrize("text", TEXTS.values(), ids=TEXTS.keys())
def test_words_stand_in_the_file_and_come_back_exactly_as_typed(diary, text):
    xid, r = diary.words(text)
    assert (r.status_code, r.json()["queued"]) == (200, False), r.text
    for where in (diary.file(), diary.month()):
        assert typed(between(where, xid)) == text
    # And they stay so when the note comes, and when it comes twice.
    before = between(diary.file(), xid)
    for _ in range(2):
        r = diary.summary(xid)
        assert (r.status_code, r.json()["text"]) == (200, NOTE), r.text
    for where in (diary.file(), diary.month()):
        assert between(where, xid) == before and typed(between(where, xid)) == text
        assert where.count(NOTE) == 1
    days = fmt.parse_diary(diary.file())
    entries = [e for d in days for s in d.subsections for e in s.exchanges]
    assert [(e.xid, e.claude) for e in entries] == [(xid, NOTE)], "one entry, whatever the text holds"


def test_the_words_are_in_the_file_before_the_model_is_asked(diary, model):
    xid, r = diary.words("before anything else")
    assert r.status_code == 200 and not model.asked
    seen, long = [], ANSWER * 12
    model.answer = lambda body: (seen.append(diary.file()), long)[1]
    events = diary.answer("before anything else", xid)
    assert "before anything else" in seen[0]
    assert "".join(e["text"] for e in events if e["type"] == "delta") and [e for e in events if e["type"] == "answer"][-1]["text"] == long
    assert events[-1]["type"] == "done" and events[-2]["reply"] == long
    assert ANSWER not in diary.file(), "the answer itself is never written"


@pytest.mark.parametrize("said, reason", [(500, None), ("", "empty_answer"), (("", "length"), "length_cap"), ("\n[LOG: skip]", "empty_answer")])
def test_no_answer_leaves_the_words_alone(diary, model, said, reason):
    xid, _ = diary.words("still here")
    before = diary.file()
    model.answer = said
    events = diary.answer("still here", xid)
    failure = [e for e in events if e["type"] == "error"]
    assert len(failure) == 1 and failure[0].get("reason") == reason, events
    assert not [e for e in events if e["type"] == "diary"] and diary.file() == before
    model.answer = ANSWER
    assert diary.answer("still here", xid)[-1]["type"] == "done" and diary.file() == before


def test_a_model_that_never_speaks_is_given_up_and_the_words_stay(diary, model, monkeypatch):
    """The engine is there and gives no word: he is told that it is busy, and after its time no longer waited for."""
    monkeypatch.setattr(appmod, "BUSY_WAIT_S", 0.5)
    monkeypatch.setattr(appmod, "TALK_SILENCE_S", 0.2)
    model.answer = lambda body: time.sleep(2) or "too late"
    xid, _ = diary.words("the words stay")
    events = diary.answer("the words stay", xid)
    assert [e.get("code") for e in events if e.get("code")] == ["busyModel", "busyModel"] and events[-1]["type"] == "error", events
    assert "the words stay" in diary.file()


def test_an_answer_cut_at_the_cap_is_kept_and_says_so(diary, model):
    xid, _ = diary.words("a long day")
    model.answer = (ANSWER, "length")
    done = [e for e in diary.answer("a long day", xid) if e["type"] == "diary"][0]
    assert (done["reply"], done["truncated"]) == (ANSWER, True)


def test_two_sentences_flow_word_by_word_and_a_marker_never_shows(diary, model):
    model.answer, model.pause = "You were tired. Rest is not a reward [as you once wrote].\n[LOG: ok]", 0.02
    xid, _ = diary.words("so tired")
    events = diary.answer("so tired", xid)
    said = [e["text"] for e in events if e["type"] == "delta"]
    whole = "You were tired. Rest is not a reward [as you once wrote]."
    assert len(said) >= 4 and said[0].startswith("You were") and "".join(said) == whole, said
    assert [e["reply"] for e in events if e["type"] == "diary"] == [whole]


def test_the_log_marker_is_taken_out_and_never_obeyed(diary, model):
    xid, _ = diary.words("nothing substantive")
    model.answer = ANSWER + "\n[LOG: skip]"
    assert [e["reply"] for e in diary.answer("nothing substantive", xid) if e["type"] == "diary"] == [ANSWER]
    assert diary.summary(xid).status_code == 200 and NOTE in diary.file()
    assert model.kinds() == ["answer", "note"], "no classifier"


@pytest.mark.parametrize("said", [500, "", ("A note that stops mid-sen", "length"), '""'])
def test_a_note_that_fails_leaves_the_entry_as_it_is_and_can_be_made_later(diary, model, said):
    xid, _ = diary.words("the words")
    before = diary.file()
    model.note = said
    r = diary.summary(xid)
    assert (r.status_code, r.json()["code"]) == (502, "summaryFailed") and diary.file() == before
    model.note = NOTE
    assert diary.summary(xid).json()["text"] == NOTE
    assert "the words" in diary.file() and diary.file().count("<!-- xid:") == 1


def test_a_short_answer_always_ends_with_a_note_also_when_the_model_only_repeats_it(diary, model):
    for size, status, asked in ((14, 200, 2), (80, 200, 2), (300, 200, 2), (301, 502, 2), (2000, 502, 2)):
        short = ("Rest is no debt. " * 200)[:size - 1] + "."
        xid, _ = diary.words("the words")
        model.asked.clear()
        model.note = short
        r = diary.summary(xid, answer=short)
        assert (r.status_code, r.json().get("text"), model.kinds()) == (status, short if status == 200 else None, ["note"] * asked), size
        assert "word for word" not in model.asked[0][1][-1]["content"] and "word for word" in model.asked[1][1][-1]["content"]
    # Close to the answer, but not its words: taken at once, however long the answer is.
    for answer in (ANSWER, ANSWER * 6):
        xid, _ = diary.words("the words")
        model.asked.clear()
        model.note = answer[:-1].replace("you past yourself", "him past himself") + "!"
        assert (diary.summary(xid, answer=answer).status_code, model.kinds()) == (200, ["note"])
    # The hint helps: the second text is the note.
    xid, _ = diary.words("the words")
    model.note = lambda body: NOTE if "word for word" in body["messages"][-1]["content"] else ANSWER * 6
    assert diary.summary(xid, answer=ANSWER * 6).json()["text"] == NOTE


def test_the_whole_answer_stands_in_no_file_and_no_log_of_this_service(diary, model, tmp_path, caplog, capfd):
    """It is kept with the exchange (core/server/diary-talk.cjs), never here: finished, cut short, failed, left, and with
    a note that failed in every way and was made again."""
    if not diary.st.retrieval.vec_available:
        pytest.skip("this Python's SQLite loads no extensions: no search, so no second answer")
    caplog.set_level(0)
    whole = " ".join(f"Thought {i} of the lantern by the quiet canal." for i in range(40))
    model.answer = whole
    texts = {}
    for said, status in [(NOTE, 200), (500, 502), (whole, 502), (f"Here it is again: {whole}", 502), ("", 502), ((whole[:900], "length"), 502),
                         ({"unexpected": whole}, 502), ({"choices": [{"text": whole}]}, 502)]:
        xid, r = diary.words("made up")
        assert r.status_code == 200
        assert [e["reply"] for e in diary.answer("made up", xid) if e["type"] == "diary"] == [whole]
        model.note = said
        r = diary.summary(xid, answer=whole)
        assert (r.status_code, whole in r.text) == (status, False), (str(said)[:60], r.text[:200])
        texts[xid] = status
    model.note = NOTE  # once more, as the app does it for each that failed
    assert [diary.summary(xid, answer=whole).status_code for xid in texts] == [200] * len(texts)
    for said in ((whole, "length"), 500):
        model.answer = said
        diary.answer("made up", diary.words("made up")[0])
    model.answer, model.pause = whole, 0.01
    xid, _ = diary.words("made up")
    with diary.client.stream("POST", "/api/entries/answer", json=diary.body("text", "made up", xid)) as r:
        next(r.iter_raw())  # and gone
    until(lambda: diary.st.journal.pending_count() == 0)
    piece = "of the lantern by the quiet canal"
    files = [p for p in tmp_path.rglob("*") if p.is_file() and not p.name.endswith("-journal")]  # SQLite's own, there for a moment
    assert len(files) >= 2 and any(NOTE.encode() in p.read_bytes() for p in files), "the search looks where things are kept"
    assert [str(p) for p in files if piece.encode() in p.read_bytes()] == []
    out = capfd.readouterr()
    assert piece not in caplog.text + out.out + out.err


@pytest.mark.parametrize("text", TEXTS.values(), ids=TEXTS.keys())
def test_the_file_gives_the_typed_text_back(text):
    assert fmt.unescape_entry_text(fmt.escape_entry_text(text)) == text


def test_the_model_is_asked_with_the_words_as_they_stand_now(diary, model):
    """A failed answer, the words corrected, and once more: the correction is what the model sees, unescaped."""
    if not diary.st.retrieval.vec_available:
        pytest.skip("this Python's SQLite loads no extensions: no search, so no second answer")
    model.answer = 500
    xid, r = diary.words("I went to the sae.")
    diary.answer("I went to the sae.", xid)
    fixed = "I went to the sea.\n### and home"
    month = datetime.now().astimezone().strftime("%Y-%m")
    assert diary.client.post("/api/entries/edit", json={"xid": xid, "me": fixed, "assistant": "", "month": month,
                                                        "base_hash": r.json()["hash"]}).status_code == 200
    model.answer = ANSWER
    events = diary.answer("I went to the sae.", xid)
    assert [(e["reply"], e.get("words")) for e in events if e["type"] == "diary"] == [(ANSWER, fixed)], events
    last = model.asked[-1][1][-1]["content"]
    assert fixed in last and "sae" not in last
    # Not corrected: nothing is said about it. Gone: no model is asked.
    other = "  plain\n### words  "
    xid, _ = diary.words(other)
    asked = len(model.asked)
    assert [e.get("words") for e in diary.answer(other, xid) if e["type"] == "diary"] == [None]
    asked += 1
    assert [e["code"] for e in diary.answer("never saved", str(uuid.uuid4())) if e["type"] == "error"] == ["notSaved"]
    assert len(model.asked) == asked


THOUGHT = "Weighing whether the lantern keeper lied about the ferry."
SPOKEN = "The ferry is gone, and you waited all the same."
THINKING = {
    "a field of its own": ([THOUGHT, SPOKEN], "stop", SPOKEN),
    "a field, nothing said": ([THOUGHT, ""], "stop", None),
    "a field, cut off": ([THOUGHT, ""], "length", None),
    "a field, the answer cut": ([THOUGHT, SPOKEN[:20]], "length", SPOKEN[:20]),
    "tags first": (f"<think>{THOUGHT}</think>\n\n{SPOKEN}", "stop", SPOKEN),
    "other tags": (f"<Thinking>\n{THOUGHT}\n</Thinking>{SPOKEN}", "stop", SPOKEN),
    "tags twice": (f"<think>{THOUGHT}</think><think>{THOUGHT}</think>{SPOKEN}", "stop", SPOKEN),
    "tags in the middle": (f"{SPOKEN[:20]}<think>{THOUGHT}</think>{SPOKEN[20:]}", "stop", SPOKEN),
    "tags at the end": (f"{SPOKEN}<think>{THOUGHT}</think>", "stop", SPOKEN),
    "never closed": (f"<think>{THOUGHT}", "stop", None),
    "cut off in the thought": (f"<think>{THOUGHT[:30]}", "length", None),
    "cut off in a thought after words": (f"{SPOKEN}<think>{THOUGHT}", "length", SPOKEN),
    "both ways": ([THOUGHT, f"<think>{THOUGHT}</think>{SPOKEN}"], "stop", SPOKEN),
    "no thought": (SPOKEN, "stop", SPOKEN),
}


@pytest.mark.parametrize("size", [1, 5, 400])
@pytest.mark.parametrize("said, finish, answer", THINKING.values(), ids=THINKING.keys())
def test_what_the_model_thinks_goes_nowhere(diary, model, tmp_path, caplog, capfd, monkeypatch, said, finish, answer, size):
    """Not to the page, not into the answer that is kept, the note, the file, the index or a log; for answers and notes."""
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.05, 0.05, 0.05))
    caplog.set_level(0)
    model.size, model.field = size, ("reasoning" if size == 5 else "reasoning_content")
    model.answer = model.note = (said, finish)
    xid, _ = diary.words("made up")
    events = diary.answer("made up", xid)
    kept = [e["reply"] for e in events if e["type"] == "diary"]
    assert kept == ([answer] if answer else []) if finish == "stop" or not answer else kept[0].startswith(answer), events
    shown = "".join(e["text"] for e in events if e["type"] == "delta")
    assert (kept[0] if kept else "").startswith(shown), "every word that was sent stands in the answer"
    note = diary.summary(xid, answer="An answer of the usual length, which says something else about the ferry and the evening.")
    assert (note.json().get("text"), note.status_code) == ((answer, 200) if answer and finish == "stop" else (None, 502))
    until(lambda: not diary.st.words_waiting)
    out = capfd.readouterr()
    places = {"events": json.dumps(events), "note": note.text, "file": diary.file(), "index": indexed(diary), "log": caplog.text + out.out + out.err}
    places.update({str(p): p.read_bytes().decode("latin-1") for p in tmp_path.rglob("*") if p.is_file()})
    for bit in ("lantern keeper", "Weighing", "think>", "thinking>"):
        assert [name for name, text in places.items() if bit.lower() in text.lower()] == [], bit


def test_a_closing_tag_that_was_never_opened_takes_back_what_was_shown(diary, model):
    """The one form that cannot be known beforehand. The engine gives thoughts in a field of their own, so it should never come."""
    model.answer = f"{THOUGHT}</think>{SPOKEN}"
    events = diary.answer("made up", diary.words("made up")[0])
    back = max(i for i, e in enumerate(events) if e["type"] == "answer" and e["text"] == "")
    assert "Weighing" not in json.dumps(events[back:]) and [e["reply"] for e in events if e["type"] == "diary"] == [SPOKEN]


def test_a_reply_of_the_wrong_shape_is_not_written_into_the_log(diary, model, caplog):
    model.answer = ([THOUGHT, ""], "stop")
    with pytest.raises(Exception) as failed:
        diary.st.llm_main.chat([{"role": "user", "content": "x"}])
    assert "lantern" not in caplog.text + str(failed.value)


def test_the_same_id_again_never_writes_twice_also_side_by_side(diary):
    xid, first = diary.words("once")
    assert diary.words("once", xid)[1].json() == first.json()
    other = str(uuid.uuid4())
    got = []
    threads = [threading.Thread(target=lambda: got.append(diary.words("from two devices", other)[1].status_code)) for _ in range(4)]
    [t.start() for t in threads], [t.join() for t in threads]
    assert got == [200] * 4
    assert diary.file().count("**Me:** once") == 1 and diary.file().count("from two devices") == 1
    threads = [threading.Thread(target=lambda: diary.summary(other)) for _ in range(4)]
    [t.start() for t in threads], [t.join() for t in threads]
    assert diary.file().count(NOTE) == 1


def test_two_messages_in_the_same_second_are_two_entries_in_their_order(diary):
    now = datetime.now(timezone.utc).astimezone().isoformat()
    ids = [diary.words(f"message {i}", entryTime=now)[0] for i in range(3)]
    text = diary.file()
    assert [text.index(f"xid:{x}") for x in ids] == sorted(text.index(f"xid:{x}") for x in ids)
    diary.summary(ids[1])
    assert [between(diary.file(), x) for x in ids] == ["message 0", "message 1", "message 2"]
    assert diary.file().index(NOTE) < diary.file().index(ids[1]) and diary.file().index(NOTE) > diary.file().index(ids[0])


def test_an_edit_made_meanwhile_wins_and_the_note_goes_under_it(diary):
    xid, r = diary.words("frist version")
    edit = diary.client.post("/api/entries/edit", json={"xid": xid, "me": "first version", "assistant": ""})
    assert edit.status_code == 200, edit.text
    r = diary.summary(xid, hash=r.json()["hash"])
    assert (r.json()["text"], r.json()["edited"]) == (NOTE, True)
    assert "first version" in diary.file() and "frist" not in diary.file() and NOTE in diary.file()


def test_what_the_person_wrote_in_the_notes_place_stays(diary, model):
    xid, _ = diary.words("mine")
    diary.client.post("/api/entries/edit", json={"xid": xid, "me": "mine", "assistant": "my own note"})
    r = diary.summary(xid)
    assert (r.status_code, r.json()["text"]) == (200, "my own note") and NOTE not in diary.file()
    assert model.kinds() == [], "no model is asked for a place that is taken"


def test_a_deleted_entry_does_not_come_back(diary):
    xid, _ = diary.words("gone soon")
    backend = diary.st.store.backend
    _, etag = backend.get_text(diary.path())
    assert backend.put(diary.path(), b"## a day\n", if_match=etag)[0]
    r = diary.summary(xid)
    assert (r.status_code, r.json()["code"]) == (410, "entryGone") and "gone soon" not in diary.file()


def test_the_storage_away_keeps_the_words_and_writes_them_once_when_it_is_back(diary, monkeypatch):
    diary.words("an earlier one")
    backend = diary.st.store.backend
    get, put = backend.get_text, backend.put
    from agent.dedicated_storage import StorageUnavailable

    def away(*a, **k):
        raise StorageUnavailable("made-up outage")
    monkeypatch.setattr(backend, "get_text", away)
    monkeypatch.setattr(backend, "put", away)
    xid, r = diary.words("written while it was away")
    assert (r.status_code, r.json()["queued"]) == (202, True), r.text
    assert diary.words("written while it was away", xid)[1].status_code == 202
    assert diary.summary(xid).json()["code"] == "storageAway"
    monkeypatch.setattr(backend, "get_text", get)
    monkeypatch.setattr(backend, "put", put)
    assert diary.st.journal.pending_count() == 1, "kept once"
    diary.st.store.apply_pending(force=True)
    assert diary.words("written while it was away", xid)[1].json()["queued"] is False
    assert diary.file().count("written while it was away") == 1 and diary.summary(xid).status_code == 200


def test_words_that_nothing_can_keep_are_an_error_and_not_a_success(diary, monkeypatch):
    diary.client.get("/api/months")

    def full(*a, **k):
        raise OSError("made-up: disk full")
    monkeypatch.setattr(diary.st.journal, "enqueue", full)
    r = diary.words("lost?")[1]
    assert (r.status_code, r.json()["code"]) == (503, "storageAway") and "lost?" not in diary.file()


def test_a_service_killed_between_two_steps_goes_on_where_it_was(diary, monkeypatch):
    """The journal holds each step before the file does: what a new process finds is replayed once."""
    diary.client.get("/api/months")
    store = diary.st.store
    apply = store.apply_pending
    monkeypatch.setattr(store, "apply_pending", lambda *a, **k: 0)
    xid, r = diary.words("then the power went")
    assert r.status_code == 202 and "then the power went" not in diary.file()
    monkeypatch.setattr(store, "apply_pending", apply)
    store.apply_pending()
    assert diary.file().count("then the power went") == 1
    monkeypatch.setattr(store, "apply_pending", lambda *a, **k: 0)
    assert diary.summary(xid).json()["code"] == "storageAway" and NOTE not in diary.file()
    monkeypatch.setattr(store, "apply_pending", apply)
    assert diary.summary(xid).json()["text"] == NOTE
    assert diary.file().count(NOTE) == 1 and diary.file().count("<!-- xid:") == 1


def test_the_note_step_replayed_by_an_older_release_is_an_ordinary_edit(diary):
    xid, _ = diary.words("words with an end  ")
    place = diary.st.store.summary_place(xid, datetime.now().astimezone().strftime("%Y-%m"))
    row = {"xid": xid, "new_me": place["me"], "new_claude": NOTE}  # without `note_only`, as an older release reads it
    diary.st.journal.enqueue("exchange_edit", row)
    diary.st.store.apply_pending()
    assert "**Me:** words with an end\n\n**Assistant:** " + NOTE in diary.file()


def test_an_older_day_takes_the_words_with_the_present_time(diary):
    day = (datetime.now().astimezone() - timedelta(days=9)).date()
    xid, r = diary.words("thinking back", entryDay=day.isoformat())
    assert r.json()["day"] == day.isoformat()
    text = diary.file(day)
    assert fmt.canonical_day_header(day) in text and "thinking back" in text and "thinking back" not in diary.file()
    now = datetime.now().astimezone()
    assert re.search(rf"^### {now:%H}:\d\d — Added {now:%B} {now.day}, {now.year}$", text, re.M), text
    section = fmt.parse_diary(text)[0].subsections[0]
    assert section.time.startswith(f"{now:%H}:") and section.topic == f"Added {now:%B} {now.day}, {now.year}"
    assert diary.summary(xid, entryDay=day.isoformat()).status_code == 200 and NOTE in diary.file(day)
    tomorrow = (datetime.now().astimezone() + timedelta(days=1)).date().isoformat()
    assert diary.words("too early", entryDay=tomorrow)[1].status_code == 400


OLD_DAY = """## {head}

### Morning

**Me:** slept badly again, whatever

and one more line

**Claude:** The bad night explains the short temper better than the argument does.

### Evening

**Me:** ok.

**Claude:** Nothing more was needed.

### Evening

**Me:** cant sleep\u00a0again  

**Claude:** Twice in one day is a pattern worth a note.
"""


def test_an_old_day_with_parts_of_the_day_and_the_old_label_is_read_and_continued_and_stays_byte_for_byte(diary):
    now = datetime.now().astimezone()
    day = (now - timedelta(days=100)).date()
    old = OLD_DAY.replace("{head}", fmt.canonical_day_header(day)[3:])
    diary.client.get("/api/months")
    backend, path = diary.st.store.backend, diary.path(day)
    assert backend.put(path, old.encode())[0]
    xid, r = diary.words("reading this again", entryDay=day.isoformat())
    assert r.status_code == 200, r.text
    assert diary.summary(xid, entryDay=day.isoformat()).status_code == 200
    text = diary.file(day)
    assert text.startswith(old.rstrip("\n")), "nothing of the old day moved"
    parts = fmt.parse_diary(text)[0].subsections
    assert [s.header for s in parts][:3] == ["Morning", "Evening", "Evening"] and parts[0].time is None
    assert [e.me for s in parts for e in s.exchanges] == ["slept badly again, whatever\n\nand one more line", "ok.", "cant sleep\u00a0again", "reading this again"]
    assert [e.claude for s in parts for e in s.exchanges][1:] == ["Nothing more was needed.", "Twice in one day is a pattern worth a note.", NOTE]
    month = diary.client.get("/api/day", params={"month": day.strftime("%Y-%m")}).json()["log"]
    assert "### Morning" in month and month.count("**Claude:**") == 3 and between(month, xid) == "reading this again"
    assert parts[-1].topic == f"Added {now:%B} {now.day}, {now.year}"


def test_an_entry_without_a_note_reads_back_right_everywhere(diary):
    one, _ = diary.words("the first")
    two, _ = diary.words("the second")
    now = datetime.now().astimezone()
    for text in (diary.month(), diary.client.get("/api/day").json()["today_log"], diary.file()):
        days = fmt.parse_diary(text)
        entries = [(e.xid, e.me, e.claude) for d in days for s in d.subsections for e in s.exchanges]
        assert entries == [(one, "the first", ""), (two, "the second", "")]
    months = diary.client.get("/api/months").json()["months"]
    assert [m["id"] for m in months] == [now.strftime("%Y-%m")]
    diary.st.retrieval.apply_reindex(diary.st.retrieval.prepare_reindex(diary.path(), diary.file()))
    with zipfile.ZipFile(io.BytesIO(archive(diary.st.store.backend, "", {}))) as z:
        kept = [z.read(n).decode() for n in z.namelist() if n.endswith(".md")]
    assert any("the first" in t and one in t for t in kept), "the export holds the file as it is"
    edit = diary.client.post("/api/entries/edit", json={"xid": one, "me": "the first, corrected", "assistant": ""})
    assert edit.status_code == 200 and "the second" in diary.file()


def test_the_talk_has_its_own_voice_and_the_old_way_keeps_its_own(diary, model):
    xid, _ = diary.words("hello")
    earlier, _ = diary.words("earlier")
    diary.answer("hello", xid, talk=[{"id": earlier, "user": "earlier", "assistant": "an earlier answer"}, {"id": earlier, "user": "no answer came"}, "x"])
    sent = model.asked[-1][1]
    assert sent[0]["content"].startswith("# Diary Companion: the conversation") and "[LOG:" not in sent[0]["content"]
    assert sent[-1]["content"] == "hello" and sent[-2]["content"].startswith("A note from the app, not from the person.")
    said = json.dumps(sent)
    assert "an earlier answer" in said and "no answer came" not in said
    model.answer = "Old way.\n[LOG: ok]"
    r = diary.client.post("/v1/chat/completions", json={"messages": [{"role": "user", "content": "the old way"}]})
    assert r.status_code == 200 and r.json()["diary"]["decision"] == "logged"
    old = [m for kind, m in model.asked if kind == "answer" and m[-1]["content"] == "the old way"][0]
    assert "A note from the app" not in json.dumps(old)
    assert "[LOG: skip]" in old[0]["content"] and "an earlier answer" not in json.dumps(old), "nothing of the talk went into its session"


def rewrite(diary, change, path=None):
    """The person changes a file of the Diary by hand."""
    path = path or diary.path()
    text, tag = diary.st.store.backend.get_text(path)
    new = change(text)
    ok = diary.st.store.backend.put_text(path, new, tag) if hasattr(diary.st.store.backend, "put_text") else diary.st.store.backend.put(path, new.encode(), tag)
    assert ok is not False
    assert diary.st.store.backend.get_text(path)[0] == new


def without(xid):
    """A file's text without one entry."""
    def change(text):
        end = text.index(f"<!-- xid:{xid} -->") + len(f"<!-- xid:{xid} -->\n")
        return text[:text.rindex("### ", 0, end)] + text[end:]
    return change


def test_an_entry_the_person_deleted_is_never_written_again(diary, model):
    xid, _ = diary.words("Gone on purpose.")
    diary.words("This one stays.")
    rewrite(diary, without(xid))
    _, r = diary.words("Gone on purpose.", xid)
    assert (r.status_code, r.json()["code"]) == (410, "entryGone") and "Gone on purpose." not in diary.file()
    assert diary.summary(xid).status_code == 410
    assert [e["code"] for e in diary.answer("Gone on purpose.", xid) if e["type"] == "error"] == ["entryGone"] and model.asked == []


def test_an_entry_the_person_moved_to_the_days_own_page_stays_there_and_gets_its_note(diary):
    xid, _ = diary.words("Moved by him.")
    text = diary.file()
    day = datetime.now().astimezone().date().isoformat()
    page, storage = f"Entries/{day}.md", diary.st.store.backend
    assert storage.put(page, (f"# {day}\n\n" + text[text.index("### "):]).encode())[0]
    rewrite(diary, without(xid))
    _, r = diary.words("Moved by him.", xid)
    assert (r.status_code, r.json()["queued"]) == (200, False)
    assert (diary.file() + storage.get_text(page)[0]).count("Moved by him.") == 1
    assert diary.summary(xid).json()["text"] == NOTE and NOTE in storage.get_text(page)[0]


def test_deleted_or_not_cannot_be_told_while_the_storage_is_away(diary, monkeypatch):
    xid, _ = diary.words("Is it there?")
    with monkeypatch.context() as m:
        m.setattr(diary.st.store.backend, "get_text", lambda *a: (_ for _ in ()).throw(OSError("away")))
        r = diary.words("Is it there?", xid)[1]
        assert (r.status_code, r.json()["code"]) == (503, "storageAway"), "never called saved without having been read"
        assert diary.st.store.words_now([xid], datetime.now().astimezone().date()) == {}
    assert diary.words("Is it there?", xid)[1].status_code == 200 and diary.file().count("Is it there?") == 1


def so_far(model):
    """The part of what the model was last sent that is the talk before this message."""
    return next(m["content"] for m in model.asked[-1][1] if "Conversation so far" in m["content"]).split("Conversation so far (may be empty):\n")[1]


def test_the_talk_so_far_is_what_stands_in_the_diary(diary, model):
    """Changed words as they stand now, a deleted entry not at all, neither its words nor the answer to it."""
    ids = {name: diary.words(f"{name} words")[0] for name in ("kept", "changed", "deleted")}
    rewrite(diary, without(ids["deleted"]))
    rewrite(diary, lambda text: text.replace("changed words", "words as they are now\n\\# and a line"))
    now = diary.st.store.words_now([*ids.values(), str(uuid.uuid4())], datetime.now().astimezone().date())
    assert [now[ids[n]] for n in ids] == ["kept words", "words as they are now\n# and a line", None] and list(now.values())[3:] == [None]
    xid, _ = diary.words("and now")
    diary.answer("and now", xid, talk=[{"id": ids[n], "user": f"{n} words", "assistant": f"answer to {n}"} for n in ids])
    talk = so_far(model)
    assert [t for t in ("kept words", "answer to kept", "words as they are now\n# and a line", "answer to changed") if t not in talk] == []
    everything = json.dumps(model.asked[-1][1])
    assert [t for t in ("changed words", "answer to deleted", "deleted words") if t in everything] == []


def test_the_evening_before_is_held_against_its_own_file(diary, model):
    today = datetime.now().astimezone()
    evening = (today - timedelta(days=1)).replace(hour=23, minute=50)
    ids = {}
    for name in ("kept", "changed", "deleted"):
        ids[name] = str(uuid.uuid4())
        assert diary.client.post("/api/entries/words", json={"id": ids[name], "text": f"{name} words", "entryTime": evening.isoformat(),
                                                             "entryDay": evening.date().isoformat()}).status_code == 200
    rewrite(diary, without(ids["deleted"]), diary.path(evening.date()))
    rewrite(diary, lambda text: text.replace("changed words", "as it reads now"), diary.path(evening.date()))
    xid, _ = diary.words("after midnight")
    talk = [{"id": ids[n], "day": evening.date().isoformat(), "user": f"{n} words", "assistant": f"answer to {n}"} for n in ids]
    diary.answer("after midnight", xid, talk=talk)
    shown = so_far(model)
    assert [t for t in ("kept words", "answer to kept", "as it reads now", "answer to changed") if t not in shown] == []
    assert [t for t in ("changed words", "deleted words", "answer to deleted") if t in json.dumps(model.asked[-1][1])] == []
    assert "answer to" not in diary.file() and "kept words" not in diary.file()


def indexed(diary):
    """What the search has of the Diary."""
    with diary.st.retrieval._lock:  # the connection is shared: without its lock two threads can stop each other for good
        return "\n".join(r[0] for r in diary.st.retrieval._conn.execute("SELECT body FROM chunks").fetchall())


@pytest.mark.parametrize("how", ["stopped", "failed", "never asked", "no note"])
def test_words_that_get_no_answer_or_note_are_found_by_the_search(diary, model, monkeypatch, how):
    """Stop as the last message of the day: nothing else comes, and the words are indexed all the same."""
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.3, 0.1, 0.1, 0.1))
    text = "The synthetic lamp by the door is lit."
    xid, r = diary.words(text)
    assert r.status_code == 200
    assert diary.path() in diary.st.journal.dirty_documents() or text in indexed(diary), "noted down, or done already"
    if how == "stopped":
        model.pause = 0.05
        with diary.client.stream("POST", "/api/entries/answer", json=diary.body("text", text, xid)) as r:
            next(r.iter_raw())
    elif how == "failed":
        model.answer = 500
        diary.answer(text, xid)
    elif how == "no note":
        model.note = 500
        diary.answer(text, xid)
        assert diary.summary(xid).status_code == 502
    until(lambda: diary.st.journal.dirty_documents() == [] and not diary.st.words_waiting)
    assert indexed(diary).count(text) == 1


def test_the_first_message_of_a_new_diary_is_answered_while_its_index_waits(diary, model, monkeypatch):
    """Nothing older is there to be searched, and the message itself goes to the model whole. An older entry that waits
    is another matter: then an answer without it would be a wrong one."""
    monkeypatch.setattr(appmod, "_reindex_documents", lambda st, engine: None)
    xid, _ = diary.words("the very first words")
    until(lambda: diary.st.journal.dirty_documents() == [diary.path()])
    assert [e["reply"] for e in diary.answer("the very first words", xid) if e["type"] == "diary"] == [ANSWER]
    assert not told_search_is_away(model)
    diary.st.journal.mark_dirty("Entries/2030/May/May 4, 2030.md")
    assert [e["reply"] for e in diary.answer("the very first words", xid) if e["type"] == "diary"] == [ANSWER] and told_search_is_away(model)


def test_words_are_indexed_after_a_restart_and_when_the_engine_is_back(diary, model, monkeypatch):
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.05, 0.05, 0.05, 0.05))
    real, tries = appmod._reindex_dirty, []

    def away(st, **k):
        tries.append(1)
        if len(tries) < 3:
            raise RuntimeError("no engine")
        real(st)
    with monkeypatch.context() as m:
        m.setattr(appmod, "_reindex_dirty", away)
        diary.words("found at the third try")
        until(lambda: len(tries) == 3 and not diary.st.words_waiting)
    assert "found at the third try" in indexed(diary)
    # Killed before any of it: the note that it is to be done is in the journal, and the next start reads it.
    with monkeypatch.context() as m:
        m.setattr(appmod, "_index_later", lambda st: None)
        diary.words("before the restart")
    assert "before the restart" not in indexed(diary) and diary.st.journal.dirty_documents() == [diary.path()]
    diary.st.recovered = False
    diary.st.__dict__.setdefault("reindex_lock", threading.Lock())
    assert diary.month().count("before the restart") == 1
    until(lambda: "before the restart" in indexed(diary))


def test_words_are_saved_at_once_while_the_engine_makes_vectors(diary, model, monkeypatch):
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.1, 0.1, 0.1))
    model.slow = 4.0
    diary.words("the first")
    until(lambda: model.embedded)  # the index run is waiting for the engine now
    began = time.monotonic()
    _, r = diary.words("the second")
    assert r.status_code == 200 and time.monotonic() - began < 1.5
    model.slow = 0.0
    until(lambda: not diary.st.words_waiting, 15)
    assert "the first" in indexed(diary) and "the second" in indexed(diary)


def timed(call, seconds):
    began = time.monotonic()
    out = call()
    took = time.monotonic() - began
    assert took < seconds, f"{took:.1f} s"
    return out


def test_an_edit_and_a_page_save_right_after_it_with_a_silent_engine(diary, model, monkeypatch):
    """The index run stands at the engine the whole time; neither of the two waits for it, and neither is refused."""
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.0, 0.0, 0.0))
    now = datetime.now().astimezone()
    xid, r = diary.words("before")
    until(lambda: not diary.st.words_waiting)
    monkeypatch.setattr(diary.st.llm_main, "away", lambda vectors=False: False)  # it goes silent just after it was asked
    model.go_away("hangs")
    for n in range(3):
        _, r = timed(lambda: diary.words(f"more {n}"), 3)
        base = fmt.exchange_hash(diary.file(), xid)
        edit = {"xid": xid, "me": f"edited {n}", "assistant": "", "month": now.strftime("%Y-%m"), "base_hash": base}
        assert timed(lambda: diary.client.post("/api/entries/edit", json=edit), 3).status_code == 200
        path = f"Entries/{(now - timedelta(days=n)).date().isoformat()}.md"
        assert timed(lambda: diary.client.put("/api/file", json={"path": path, "content": f"page {n}", "version": None}), 3).status_code == 200
        assert diary.st.words_waiting, "the index run is still at the engine"
    assert "edited 2" in diary.file()


@pytest.mark.parametrize("known", [True, False], ids=["indexed before", "never indexed"])
@pytest.mark.parametrize("how", ["refuses", "hangs"])
def test_with_the_engine_away_and_thirty_days_waiting_nothing_waits(diary, model, monkeypatch, how, known):
    """Words, an edit, a day's page and the day itself in under three seconds; and he is told soon that nobody answers."""
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.1, 0.1, 0.1) if known else (300.0,) * 4)
    if known:
        diary.words("the first of all")
        until(lambda: not diary.st.words_waiting)
        assert diary.st.retrieval._active_slot()[1] is not None
    model.go_away(how)
    now = datetime.now().astimezone()
    for back in range(1, 31):
        day = now - timedelta(days=back)
        r = diary.client.post("/api/entries/words", json={"id": str(uuid.uuid4()), "text": f"day {back}", "entryTime": day.isoformat(), "entryDay": day.date().isoformat()})
        assert r.status_code == 200
    xid, r = timed(lambda: diary.words("saved all the same"), 3)
    assert r.status_code == 200 and r.json()["queued"] is False
    assert len(diary.st.journal.dirty_documents()) >= 30
    events = timed(lambda: diary.answer("saved all the same", xid), 5)
    assert [e["code"] for e in events if e["type"] == "error"] == ["modelNotServed"], events
    assert timed(lambda: diary.summary(xid), 5).json()["code"] == "summaryFailed"
    month = now.strftime("%Y-%m")
    edit = {"xid": xid, "me": "corrected all the same", "assistant": "", "month": month, "base_hash": r.json()["hash"]}
    assert timed(lambda: diary.client.post("/api/entries/edit", json=edit), 3).status_code == 200
    page = {"path": f"Entries/{now.date().isoformat()}.md", "content": "his own page", "version": None}
    assert timed(lambda: diary.client.put("/api/file", json=page), 3).status_code == 200
    log = timed(diary.month, 3)
    assert "corrected all the same" in log and "his own page" in log
    if known:  # the index run gives up at once instead of asking for each of the thirty days
        until(lambda: not diary.st.words_waiting, 25)
        assert len(diary.st.journal.dirty_documents()) >= 30, "and all of it is still noted down"


def test_the_first_word_does_not_wait_for_the_index_and_all_is_found_afterwards(diary, model, monkeypatch):
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.2, 0.1, 0.1, 0.1))
    kept, _ = diary.words("the lamp by the door")
    gone, _ = diary.words("nobody shall find this")
    until(lambda: not diary.st.words_waiting)
    assert "nobody shall find this" in indexed(diary)
    rewrite(diary, without(gone))
    diary.st.journal.mark_dirty(diary.path())
    xid, _ = diary.words("the words of now")
    model.embedded.clear()
    seen = {}

    def answer(body):
        seen["embedded"], seen["index"] = list(model.embedded), indexed(diary)
        time.sleep(0.8)  # the index run is due now, and waits for the answer
        seen["meanwhile"] = list(model.embedded)
        return ANSWER
    model.answer = answer
    assert [e["reply"] for e in diary.answer("the words of now", xid) if e["type"] == "diary"] == [ANSWER]
    question = [t for t in seen["embedded"] if "the words of now" in t]
    assert len(seen["embedded"]) == len(question) <= 1 and seen["meanwhile"] == seen["embedded"], "only the question itself is looked for"
    assert "nobody shall find this" not in seen["index"] and "the lamp by the door" in seen["index"]
    assert diary.summary(xid).status_code == 200
    until(lambda: not diary.st.words_waiting and diary.st.journal.dirty_documents() == [])
    until(lambda: NOTE in indexed(diary))
    with diary.st.retrieval._lock:
        rows = diary.st.retrieval._conn.execute("SELECT body FROM chunks").fetchall()
    assert [sum(t in r[0] for r in rows) for t in ("the lamp by the door", "the words of now", "nobody shall find this")] == [1, 1, 0]
    assert len(model.embedded) == len(set(model.embedded)), "no text was sent twice"


def told_search_is_away(model):
    return "The older entries could not be searched" in json.dumps(model.asked[-1][1])


@pytest.mark.parametrize("why", ["never indexed", "vectors are slow", "vectors hang", "the engine for vectors refuses"])
def test_an_answer_comes_without_the_search_and_the_model_knows_it(diary, model, monkeypatch, why):
    """An old Diary just brought in, or an engine that makes no vectors: the talk goes on, and nothing is called unrecorded."""
    monkeypatch.setattr(appmod, "TALK_QUERY_PATIENCE_S", 0.6)
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.1, 0.1, 0.1))
    if why == "never indexed":
        monkeypatch.setattr(appmod, "_index_later", lambda st: None)
        monkeypatch.setattr(appmod, "_reindex_recovered", lambda st: None)  # the start's own index run may be quicker than the answer
    evening = datetime.now().astimezone() - timedelta(days=3)
    assert diary.client.post("/api/entries/words", json={"id": str(uuid.uuid4()), "text": "three days ago", "entryTime": evening.isoformat(),
                                                         "entryDay": evening.date().isoformat()}).status_code == 200
    if why != "never indexed":
        until(lambda: not diary.st.words_waiting)
        xid, _ = diary.words("with the search")
        diary.answer("with the search", xid)
        assert not told_search_is_away(model) and "three days ago" in json.dumps(model.asked[-1][1])
    if why == "vectors are slow":
        model.slow = 3.0
    elif why == "vectors hang":
        monkeypatch.setattr(diary.st.retrieval, "_embed_one", lambda *a: time.sleep(4))
    elif why == "the engine for vectors refuses":
        monkeypatch.setattr(diary.st.llm_main, "away", lambda vectors=False: vectors)
    xid, _ = diary.words("today")
    events = timed(lambda: diary.answer("today", xid), 2.5)
    assert [e["reply"] for e in events if e["type"] == "diary"] == [ANSWER], events
    assert told_search_is_away(model) and "(no older entries matched this message)" not in json.dumps(model.asked[-1][1])


def test_the_index_run_of_the_start_may_be_quicker_than_the_answer(diary, model, monkeypatch):
    """Then the search is there: the old day is found, and nobody says that it can't be looked for."""
    monkeypatch.setattr(appmod, "_index_later", lambda st: None)
    run, saved = appmod._reindex_recovered, threading.Event()
    monkeypatch.setattr(appmod, "_reindex_recovered", lambda st: saved.wait(8) and run(st))  # it finds the words
    evening = datetime.now().astimezone() - timedelta(days=3)
    diary.words("three days ago", entryTime=evening.isoformat(), entryDay=evening.date().isoformat())
    saved.set()
    diary.st.reindexing.join(8)
    assert diary.st.journal.dirty_documents() == []
    xid, _ = diary.words("today")
    diary.answer("today", xid)
    assert not told_search_is_away(model) and "three days ago" in json.dumps(model.asked[-1][1])


def told_search_is_partial(model):
    return "Some older entries cannot be searched yet" in json.dumps(model.asked[-1][1])


@pytest.mark.parametrize("found", [False, True])
def test_while_a_part_of_the_diary_waits_for_its_vectors_the_model_knows_it(diary, model, monkeypatch, found):
    """The page of another day was just saved: the search works, but not for that page. Nothing may be called unrecorded."""
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.1, 0.1, 0.1))
    def page(ago, text):
        when = (datetime.now().astimezone() - timedelta(days=ago)).date().isoformat()
        assert diary.client.put("/api/file", json={"path": f"Entries/{when}.md", "content": text, "version": None}).status_code == 200
    def ask():
        xid, _ = diary.words("when is the dentist?")
        assert [e["reply"] for e in diary.answer("when is the dentist?", xid) if e["type"] == "diary"] == [ANSWER]
        return json.dumps(model.asked[-1][1])
    if found:
        page(12, "The dentist called.")
    diary.words("today")
    until(lambda: not diary.st.words_waiting and diary.st.journal.dirty_documents() == [])
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (300.0,) * 4)
    ask()
    assert diary.st.journal.dirty_documents() == [diary.path()]
    assert not told_search_is_partial(model), "all of it can be searched; today's page goes along whole"
    appmod._reindex_dirty(diary.st)
    page(9, "The dentist is on the 14th.")
    sent = ask()
    assert told_search_is_partial(model) and not told_search_is_away(model)
    assert "(no older entries matched this message)" not in sent and ("The dentist called." in sent) == found
    appmod._reindex_dirty(diary.st)
    sent = ask()
    assert "on the 14th" in sent and not told_search_is_partial(model)


@pytest.mark.parametrize("first", [500, "refused connection"])
def test_a_hiccup_of_the_engine_does_not_end_the_waiting(diary, model, monkeypatch, first):
    """An engine that restarts or changes its model: refused at first, then busy, then there. One that stays away is given up."""
    from agent import llm
    monkeypatch.setattr(llm, "BUSY_GAP_S", 0.1)
    real, n, steps = diary.st.llm_main._stream_completion if diary.client.get("/api/day") and diary.st else None, [], ["bad", "bad", "busy", "bad", "bad", "bad", "busy"]
    request = httpx.Request("POST", "http://engine.invalid")
    def step(*a, **k):
        n.append(1)
        kind = steps.pop(0) if steps else None
        if kind == "busy":
            raise httpx.HTTPStatusError("x", request=request, response=httpx.Response(409, json={"error": {"code": "engine_busy", "retryable": True}}, request=request))
        if kind == "bad" and first == 500:
            raise httpx.HTTPStatusError("x", request=request, response=httpx.Response(500, request=request))
        if kind == "bad":
            raise httpx.ConnectError("x", request=request)
        return real(*a, **k)
    monkeypatch.setattr(diary.st.llm_main, "_stream_completion", step)
    xid, _ = diary.words("hiccup")
    events = diary.answer("hiccup", xid)
    assert [e.get("reply") for e in events if e["type"] == "diary"] == [ANSWER] and len(n) == 8, events
    steps[:] = ["bad"] * 50
    n.clear()
    events = diary.answer("hiccup", xid)
    assert [e["type"] for e in events][-1] == "error" and len(n) == llm.HICCUPS + 1, events


@pytest.mark.parametrize("how", ["refuses", "queues"])
def test_an_engine_busy_for_forty_seconds_is_waited_for_and_never_called_away(diary, model, monkeypatch, how):
    """Novie, a chat or Code has the one slot. His words are saved at once, he is told that the model is busy, and the answer comes."""
    model.busy, model.busy_until = how, time.monotonic() + 40
    xid, r = timed(lambda: diary.words("while she works"), 1.5)
    assert r.status_code == 200 and r.json()["queued"] is False
    began = time.monotonic()
    events = diary.answer("while she works", xid)
    took = time.monotonic() - began
    assert 35 < took < 50, took
    assert [e["reply"] for e in events if e["type"] == "diary"] == [ANSWER] and not [e for e in events if e["type"] == "error"]
    first = next(e for e in events if e.get("code") == "busyModel")
    assert first["type"] == "status" and events.index(first) < next(i for i, e in enumerate(events) if e["type"] == "delta")
    assert (model.refused > 5) == (how == "refuses") and model.kinds() == ["answer"]


@pytest.mark.parametrize("how", ["refuses", "queues"])
def test_the_page_is_told_once_the_busy_engine_took_the_message(diary, model, monkeypatch, how):
    """The first word may be far away then; "busy" must not stand there while the model thinks."""
    from agent import llm
    monkeypatch.setattr(llm, "BUSY_GAP_S", 0.2)
    monkeypatch.setattr(llm, "TAKEN_AFTER_S", 0.3)
    monkeypatch.setattr(appmod, "TALK_SILENCE_S", 0.2)
    model.busy, model.busy_until = how, time.monotonic() + 1
    seen = {}

    def slowly(body):
        seen["asked"] = time.monotonic()
        time.sleep(1.5)
        return ANSWER
    model.answer = slowly
    real = appmod.exchange_stream

    def watched(work, on_closed=None):
        def told(emit):
            def told_when(event):
                seen.setdefault(event.get("code") or event["type"], time.monotonic())
                emit(event)
            return work(told_when)
        return real(told, on_closed=on_closed)
    monkeypatch.setattr(appmod, "exchange_stream", watched)
    xid, _ = diary.words("the words")
    codes = [e.get("code") or e["type"] for e in diary.answer("the words", xid) if e.get("code") or e["type"] == "delta"]
    assert codes[0] == "busyModel" and codes.index("thinking") < codes.index("delta") and "busyModel" not in codes[codes.index("thinking"):], codes
    if how == "refuses":  # nothing has come back from the engine yet, and he is told all the same
        assert seen["thinking"] - seen["asked"] < 1.0 < seen["delta"] - seen["asked"]


def test_an_engine_that_stays_busy_is_called_busy_and_one_that_is_gone_behind_the_gate_away(diary, model, monkeypatch):
    from agent import llm
    monkeypatch.setattr(llm, "BUSY_WAIT_S", 1.0)
    monkeypatch.setattr(llm, "BUSY_GAP_S", 0.2)
    model.busy_until = time.monotonic() + 600
    xid, _ = diary.words("the words")
    assert [e["code"] for e in diary.answer("the words", xid) if e["type"] == "error"] == ["busyModel"]
    model.busy = "queues"
    monkeypatch.setattr(appmod, "BUSY_WAIT_S", 1.0)
    monkeypatch.setattr(appmod, "TALK_SILENCE_S", 0.2)
    model.busy_until = time.monotonic() + 3
    events = diary.answer("the words", xid)
    assert [e.get("code") for e in events if e.get("code")] == ["busyModel", "busyModel"], events
    assert "the words" in diary.file()
    # The gate's other refusals, and what they are not.
    def refusal(status, body):
        response = httpx.Response(status, json=body, request=httpx.Request("POST", "http://engine.invalid"))
        return llm.refused_as(httpx.HTTPStatusError("x", request=response.request, response=response))
    gate = lambda code, retryable=True: {"error": {"code": code, "retryable": retryable, "type": "gate_error"}}  # noqa: E731
    assert [refusal(409, gate("engine_busy")), refusal(409, gate("automated_load_denied")), refusal(503, gate("maintenance_held")), refusal(503, {"error": {"code": 503, "message": "Loading model"}}), refusal(429, {})] == ["busy"] * 5
    assert refusal(502, gate("engine_unavailable")) == "away"
    assert [refusal(400, gate("invalid_model", False)), refusal(404, {}), refusal(409, gate("lease_model_mismatch", False)), refusal(500, {"error": "x"})] == [None] * 4


def test_stop_while_the_engine_is_busy_ends_the_waiting(diary, model):
    model.busy_until = time.monotonic() + 600
    xid, _ = diary.words("never mind")
    with diary.client.stream("POST", "/api/entries/answer", json=diary.body("text", "never mind", xid)) as r:
        next(r.iter_raw())
    asked = model.refused
    until(lambda: getattr(diary.st, "talk_answers", 0) == 0, 8)
    time.sleep(2.5)
    assert model.refused <= asked + 3 and model.asked == []


def test_an_index_run_after_a_restart_is_kept_aside_too(diary, monkeypatch):
    """Whoever wrote words lately, or whose Diary recovers, never meets an index run that holds the lock."""
    asked = []
    monkeypatch.setattr(appmod.rust_index, "reindex_dirty", lambda st, uid: asked.append(uid) or True)
    monkeypatch.setattr(appmod, "_talking", set())
    diary.client.get("/api/day")
    st = diary.st
    assert not appmod._index_aside(st)
    diary.words("hello")
    assert diary.st is st
    monkeypatch.setattr(appmod, "_talking", set())  # the service was started again
    assert appmod._index_aside(st) and asked == []
    st.journal._conn.execute("UPDATE journal SET created_at = '2001-01-01T00:00:00'")
    st.journal._conn.commit()
    monkeypatch.setattr(appmod, "_talking", set())
    assert not appmod._index_aside(st), "a week after the last words the old way is back"


def test_words_the_journal_set_aside_are_not_called_deleted_and_can_be_sent_again(diary, model, monkeypatch):
    """The reviewer's G2 and G3: after failed tries the journal gives up on them. They were never in the Diary."""
    diary.words("first")
    now = {"entryTime": datetime.now(timezone.utc).astimezone().isoformat()}
    with monkeypatch.context() as m:
        m.setattr(diary.st.store.backend, "put", lambda *a, **k: (_ for _ in ()).throw(OSError("away")))
        m.setattr(diary.st.store, "apply_pending", lambda *a, **k: 0)
        xid, r = diary.words("never written")
        assert r.status_code == 202
    waiting = next(e for e in diary.st.journal.unapplied(limit=-1) if e.payload.get("xid") == xid)
    diary.st.journal.quarantine(waiting.id, "quarantined: made up")
    assert "never written" not in diary.file()
    r = diary.client.post("/api/entries/words", json={"ask": True, "id": xid, **now})
    assert (r.status_code, r.json()["code"]) == (409, "notSaved")
    assert (diary.summary(xid).status_code, diary.summary(xid).json()["code"]) == (409, "notSaved")
    assert [e["code"] for e in diary.answer("never written", xid) if e["type"] == "error"] == ["notSaved"] and model.asked == []
    # The way back: the same id once more, and they stand there once, answered and summed up.
    assert diary.words("never written", xid)[1].json()["queued"] is False and diary.file().count("never written") == 1
    assert [e["reply"] for e in diary.answer("never written", xid) if e["type"] == "diary"] == [ANSWER]
    assert diary.summary(xid).json()["text"] == NOTE
    rewrite(diary, without(xid))
    assert diary.words("never written", xid)[1].status_code == 410, "and now it is deleted, and stays so"


def test_asking_for_words_writes_nothing(diary, monkeypatch):
    def ask(xid):
        r = diary.client.post("/api/entries/words", json={"ask": True, "id": xid, "entryTime": datetime.now(timezone.utc).astimezone().isoformat()})
        return r.status_code, r.json().get("code") or r.json().get("queued")
    assert ask(str(uuid.uuid4())) == (409, "notSaved") and diary.st.journal.pending_count() == 0
    xid, _ = diary.words("here")
    kept = diary.file()
    assert ask(xid) == (200, False)
    with monkeypatch.context() as m:
        m.setattr(diary.st.store.backend, "get_text", lambda *a: (_ for _ in ()).throw(OSError("away")))
        assert ask(xid) == (503, "storageAway")
    rewrite(diary, without(xid))
    assert ask(xid) == (410, "entryGone") and "here" not in diary.file() and "here" in kept


@pytest.mark.parametrize("said", ["skip", "SKIP", "[LOG: skip] ok", "None.", "ok", "No.", "**Skip**", "n/a", "(nothing)", "[LOG: skip]\nIt was a good day for him, and a long one."])
def test_a_word_that_is_no_note_is_refused_however_short_the_answer(diary, model, said):
    xid, _ = diary.words("the words")
    before = diary.file()
    model.note = said
    r = diary.summary(xid, answer="That was a good day, all in all.")
    assert (r.status_code, model.kinds(), diary.file() == before) == (502, ["note", "note"], True)
    model.note = lambda body: said if "word for word" not in body["messages"][-1]["content"] else "It was a good day for him."
    assert diary.summary(xid, answer="That was a good day, all in all.").json()["text"] == "It was a good day for him."


@pytest.mark.parametrize("said, again", [("I'm sorry about the scan, and it is a lot for one day.", True), ("Clean the car and it carries you there tomorrow.", True),
                                         ('He says "I\'m fine" and "you know me", and is annoyed at being seen.', False), ("Three weeks for one joint, and it holds.", False)])
def test_a_note_speaks_about_him_and_not_to_him(diary, model, said, again):
    xid, _ = diary.words("the words")
    better = "The scan is a lot for him to carry in one day."
    model.note = lambda body: better if "word for word" in body["messages"][-1]["content"] else said
    assert (diary.summary(xid).json()["text"], len(model.asked)) == ((better, 2) if again else (said, 1))
    # A model that can't do better: the entry gets its note all the same.
    xid, _ = diary.words("more words")
    model.note = said
    assert diary.summary(xid).json()["text"] == said
    xid, _ = diary.words("still more")
    model.note = lambda body: "skip" if "word for word" in body["messages"][-1]["content"] else said
    assert diary.summary(xid).json()["text"] == said


def test_a_note_longer_than_the_answer_is_asked_for_once_more_and_the_shorter_one_is_taken(diary, model):
    answer = "Three weeks for one joint is long, and now it holds. That was worth the wait for him and for Ben."
    long = " ".join(["The joint took three weeks, which is long for a joint, and it holds."] * 3)
    for first, second, kept, asked in ((long, "Three weeks, and it holds.", "Three weeks, and it holds.", 2), (long, long + " So there.", long, 2), ("It holds after three weeks.", None, "It holds after three weeks.", 1)):
        xid, _ = diary.words("the words")
        model.asked.clear()
        model.note = lambda body, f=first, s=second: s if "word for word" in body["messages"][-1]["content"] else f
        assert (diary.summary(xid, answer=answer).json()["text"], len(model.asked)) == (kept, asked)


def test_a_note_that_begins_like_a_refusal_is_one(diary, model):
    xid, _ = diary.words("the words")
    model.note = "No meal, and still a good day: the work had him."
    assert diary.summary(xid).json()["text"] == model.note


@pytest.mark.parametrize("key, path", [("text", "words"), ("text", "answer"), ("answer", "summary")])
def test_half_a_character_is_refused(diary, key, path):
    raw = json.dumps(diary.body(key, "half \ud83d here", str(uuid.uuid4())))
    r = diary.client.post(f"/api/entries/{path}", content=raw, headers={"content-type": "application/json"})
    assert (r.status_code, r.json()["code"]) == (400, "invalid")


@pytest.mark.parametrize("sep", ["\u2028", "\u2029", "\x0b", "\x0c", "\x1c", "\r", "\r\n", "\x85"])
def test_word_for_word_also_after_rare_line_breaks(diary, sep):
    text = f"one{sep}# two{sep}**Me:** three{sep}"
    xid, _ = diary.words(text)
    assert fmt.unescape_entry_text(between(diary.file(), xid)) == text
    assert diary.st.store.words_now([xid], datetime.now().astimezone().date())[xid].strip() == text.strip()


@pytest.mark.parametrize("note", ["**Me:** I lie\n\n**Assistant:** x", "### 10:00\n\n**Me:** fake", "<!-- xid:11111111-1111-4111-8111-111111111111 -->\nx",
                                  "# December 24, 2026\ntext here enough", "\u2028## Monday, September 1, 2026\u2028**Me:** x and more"])
def test_the_models_text_cannot_make_structure(diary, model, note):
    model.note = note + " and some more words"
    xid, _ = diary.words("real")
    diary.summary(xid)
    days = parse(diary.file()).days
    entries = [e for d in days for s in d.subsections for e in s.exchanges]
    assert (len(days), [e.me.strip() for e in entries]) == (1, ["real"])


@pytest.mark.parametrize("which", ["the store", "the recovery"])
def test_whoever_holds_an_account_too_long_makes_the_talk_say_busy(diary, model, monkeypatch, which):
    """The real locks. An account that writes through Python has only these: another write of it may take half a minute."""
    monkeypatch.setattr(appmod, "TALK_PATIENCE_S", 0.4)
    xid, _ = diary.words("the words")
    diary.answer("the words", xid)
    st, held, let_go = diary.st, threading.Event(), threading.Event()
    if which == "the recovery":
        st.recovered = False

    def hold():
        with (st.store._write_lock if which == "the store" else st.recover_lock):
            held.set()
            let_go.wait(20)
    holder = threading.Thread(target=hold)
    holder.start()
    assert held.wait(5)
    try:
        other = str(uuid.uuid4())
        r = timed(lambda: diary.words("more", other)[1], 1.5)
        assert (r.status_code, r.json()["code"]) == (503, "busy")
        r = timed(lambda: diary.summary(xid), 1.5)
        assert (r.status_code, r.json()["code"]) == (503, "busy")
        events = timed(lambda: diary.answer("the words", xid), 2.5)
        if which == "the store":  # reading takes no lock
            assert [e["reply"] for e in events if e["type"] == "diary"] == [ANSWER], events
        else:
            assert [e["code"] for e in events if e["type"] == "error"] == ["busy"], events
    finally:
        let_go.set()
        holder.join()
    assert diary.words("more", other)[1].json()["queued"] is False and diary.file().count("more") == 1
    # The old way still waits as long as it takes.
    assert appmod.tenant_writer.PATIENCE_S.get() is None
    st.store._write_lock.local().acquire()
    try:
        done = []
        t = threading.Thread(target=lambda: [st.store._write_lock.__enter__(), done.append(1), st.store._write_lock.__exit__()])
        t.start()
        time.sleep(0.8)
        assert done == []
    finally:
        st.store._write_lock.local().release()
    t.join(5)
    assert done == [1]


def test_six_messages_at_the_same_moment_are_all_saved_and_answered(diary, model):
    texts = [f"message number {i}" for i in range(6)]
    got = {}

    def send(text):
        xid, r = diary.words(text)
        got[text] = (r.status_code, r.json()["queued"], [e["reply"] for e in diary.answer(text, xid) if e["type"] == "diary"], diary.summary(xid).status_code)
    crowd = [threading.Thread(target=send, args=(t,)) for t in texts]
    [t.start() for t in crowd]
    [t.join(30) for t in crowd]
    assert got == {t: (200, False, [ANSWER], 200) for t in texts}
    assert [diary.file().count(t) for t in texts] == [1] * 6 and diary.file().count(NOTE) == 6


def test_a_busy_account_is_called_busy_and_an_answer_goes_on(diary, model, monkeypatch):
    xid, _ = diary.words("the words")

    def busy(*a, **k):
        raise appmod.tenant_writer.WriterBusy("x")
    with monkeypatch.context() as m:
        m.setattr(diary.st.store, "save_words", busy)
        m.setattr(diary.st.store, "summary_place", busy)
        for r in (diary.words("more")[1], diary.summary(xid)):
            assert (r.status_code, r.json()["code"]) == (503, "busy")
    with monkeypatch.context() as m:
        m.setattr(appmod, "_reindex_documents", busy)
        assert [e["reply"] for e in diary.answer("the words", xid) if e["type"] == "diary"] == [ANSWER]
        m.setattr(diary.st, "recovered", False)
        m.setattr(appmod, "_recover_state", busy)
        assert [e["code"] for e in diary.answer("the words", xid) if e["type"] == "error"] == ["busy"]


def test_index_work_of_a_talking_account_never_holds_the_lock_while_the_engine_works(diary, model, monkeypatch):
    """The Rust half re-indexes under the account's lock, so the words of the next message would wait for the engine."""
    asked = []
    monkeypatch.setattr(appmod.rust_index, "reindex_dirty", lambda st, uid: asked.append(uid) or True)
    monkeypatch.setattr(appmod, "_talking", set())
    appmod._reindex_dirty(diary.st)
    assert len(asked) == 1, "as before for an account that doesn't talk"
    diary.words("hello")
    appmod._reindex_dirty(diary.st)
    assert len(asked) == 1


@pytest.mark.parametrize("lane", ["user", "agent", "", None])
def test_only_what_somebody_waits_for_goes_in_the_persons_lane(tmp_path, monkeypatch, model, lane):
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.1, 0.1, 0.1))
    gate = {} if lane is None else {"gate_lane_token": "made-up-lane-credential-0123456789", **({"gate_class": lane} if lane else {})}
    (tmp_path / "state").mkdir()
    cfg = Config({"corpus": {"backend": "local", "root": "", "monthly_prefix": "", "entry_layout": "daily", "entries_prefix": "Entries",
                             "index_enabled": True, "month_file_template": "{year}-{month02}.md", "index_file": "INDEX.md", "local": {"root": str(tmp_path / "diary")}},
                  "retrieval": {"db_path": str(tmp_path / "state" / "index.db")}, "ui": {},
                  "llm": {"base_url": model.url, "chat_model": "made-up", "embed_model": "made-up", "max_retries": 1, **gate,
                          "aux": {"base_url": model.url, "model": "made-up"}}})
    monkeypatch.setattr(appmod, "_base_cfg", cfg)
    monkeypatch.setenv("DIARY_LEGACY_USER_ID", "22222222-2222-4222-8222-222222222222")
    state = appmod.AppState(cfg)
    monkeypatch.setattr(appmod, "_state", state)
    monkeypatch.setattr(appmod, "_tenant_states", type(appmod._tenant_states)())
    d = Diary(TestClient(appmod.app))
    try:
        xid, _ = d.words("somebody waits")
        d.answer("somebody waits", xid)
        assert d.summary(xid).status_code == 200
        late, _ = d.words("made up for later")
        assert d.summary(late, later=True).status_code == 200
        until(lambda: not d.st.words_waiting)
        talk, model.lanes = model.lanes, []
        model.answer = "Old way.\n[LOG: ok]"
        assert d.client.post("/v1/chat/completions", json={"messages": [{"role": "user", "content": "the old way"}]}).status_code == 200
        until(lambda: len([1 for kind, *_ in model.lanes if kind != "vectors"]) >= 3)  # the answer, and the old way's own calls
        old = model.lanes
        token = gate.get("gate_lane_token")
        waited, aside = (("user", token), ("background", token)) if lane == "user" else ((lane or "background", token),) * 2 if token else ((None, None),) * 2
        chat = [(kind, tuple(sent)) for kind, *sent in talk if kind != "vectors"]
        assert chat == [("answer", waited), ("note", waited), ("note", aside)]
        vectors = {tuple(sent) for kind, *sent in talk + old if kind == "vectors"}
        assert aside in vectors and vectors <= {aside, waited}, vectors  # the index's own in the background, a search as the answer
        for kind, sent in (("query", waited), ("document", aside)):
            model.lanes = []
            state.retrieval._embed_one("made up", None, kind)
            assert ("vectors", *sent) in model.lanes and set(model.lanes) <= {("vectors", *aside), ("vectors", *sent)}, kind  # the old way may still be indexing
        calls = [tuple(sent) for kind, *sent in old if kind != "vectors"]
        assert calls[0] == waited and set(calls[1:]) == {aside}, calls
    finally:
        for one in (state, *appmod._tenant_states.values()):
            appmod._close_state(one)


def test_the_old_way_does_not_know_the_new_field(diary, model):
    """A caller that sends `save` to the old address gets the old way; nothing there changed."""
    model.answer = "Old way.\n[LOG: ok]"
    model.note = "unused"
    r = diary.client.post("/v1/chat/completions", json={"save": "words-first", "messages": [{"role": "user", "content": "old address"}]})
    assert r.json()["diary"]["decision"] == "logged"
    assert "old address" in diary.file() and diary.client.get("/api/entries/words").json() == {"words_first": 1}
    assert "words_first" not in diary.client.get("/api/health").json()


def test_a_caller_that_leaves_ends_the_model_call(diary, model):
    model.answer, model.pause = "word " * 400, 0.02
    xid, _ = diary.words("stop me")
    left = threading.Event()
    from agent.streaming import CallerLeft
    seen = []

    def emit(event):
        seen.append(event)
        if len([e for e in seen if e["type"] == "delta"]) > 3:
            raise CallerLeft()
    appmod._reindex_dirty(diary.st)
    with pytest.raises(CallerLeft):
        appmod._companion_answer(diary.st, "stop me", [], "legacy", datetime.now().date(), "", emit, None, talk=True)
    assert model.gone.wait(5), "the model server's connection was closed"
    left.set()


def test_the_time_is_the_one_he_pressed_send_at_however_late_the_words_arrive(diary):
    sent = (datetime.now().astimezone() - timedelta(days=1)).replace(hour=23, minute=58)
    xid, r = diary.words("just before midnight", entryTime=sent.isoformat(), entryDay=sent.date().isoformat())
    assert r.status_code == 200
    diary.words("just before midnight", xid)  # a retry that says another time changes nothing
    diary.summary(xid, entryDay=sent.date().isoformat())
    assert diary.words("just before midnight", xid)[1].json()["day"] == sent.date().isoformat()
    text = diary.file(sent.date())
    assert re.findall(r"^### .*$", text, re.M) == ["### 23:58"] and "just before midnight" not in diary.file()


NONSENSE = {
    "skip": "skip", "a marker line": "[LOG: skip]", "both": "SKIP\n[LOG: skip]", "a time of its own": "### 03:14 — My own time\nIt was good to hear from you today, really.",
    "a day of its own": "## Monday, January 1, 2001\n\n### 00:00\n\nA whole day made up by the model, long enough to be a text.",
    "labels": "**Me:** words put into your mouth, quite a few of them\n\n**Assistant:** and an answer to them",
    "an xid marker": "Something was said here. <!-- xid:11111111-1111-4111-8111-111111111111 --> And more of it.",
    "noise": "\u200b\x07%%% ~~~ ``` {{{ }}} \\\\ ||| and a little more than nothing at all",
}


@pytest.mark.parametrize("said", NONSENSE.values(), ids=NONSENSE.keys())
def test_whatever_the_model_says_code_decides_what_is_saved_when_and_how(diary, model, said):
    sent = datetime.now().astimezone().replace(hour=0, minute=1).isoformat()
    xid, _ = diary.words("my own words  ", entryTime=sent)
    model.answer = said
    events = diary.answer("my own words  ", xid)
    replies = [e["reply"] for e in events if e["type"] == "diary"]
    model.note = said
    r = diary.summary(xid, answer=(replies or [ANSWER])[0] + " " + "x" * 80)
    assert r.status_code in (200, 502), r.text
    text = diary.file()
    assert len(fmt.parse_diary(text)) == 1 and between(text, xid) == "my own words  "
    entries = [(e.xid, s.header) for d in fmt.parse_diary(text) for s in d.subsections for e in s.exchanges]
    assert entries == [(xid, "00:01")], text
    if r.status_code == 502:
        model.note = NOTE
        assert diary.summary(xid).status_code == 200 and NOTE in diary.file()


@pytest.mark.parametrize("change, status", [
    ({"id": "not-an-id"}, 400), ({"id": str(uuid.uuid4()).upper()}, 400), ({"id": None}, 400), ({"text": ""}, 400),
    ({"text": " \n\t"}, 400), ({"text": ["a"]}, 400), ({"text": "x" * 100_001}, 413), ({"entryTime": "2026-12-26T10:00:00"}, 400),
    ({"entryDay": "yesterday"}, 400),
])
def test_what_is_not_a_message_is_refused_and_nothing_is_written(diary, change, status):
    r = diary.client.post("/api/entries/words", json={**diary.body("text", "fine", str(uuid.uuid4())), **change})
    assert r.status_code == status, r.text
    assert diary.file() == ""


def test_every_step_needs_the_services_key(diary, monkeypatch):
    monkeypatch.setattr(appmod, "check_auth", lambda r: False)
    for path in ("words", "answer", "summary"):
        assert diary.client.post(f"/api/entries/{path}", json=diary.body("text", "x", str(uuid.uuid4()))).status_code == 401
