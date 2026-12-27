"""Words first with the switches as they are live: DIARY_RUST_WRITES for the account (the real noevia-diary beside this
process, one writer per tenant), DIARY_RUST_INDEX=on and DIARY_RUST_ANSWER=on. Made-up accounts and days, a made-up model."""
import json
import threading
import time
import uuid
from datetime import datetime, timedelta, timezone

import pytest

import agent.app as appmod
from agent import rust_answer, rust_forward, rust_index, tenant_writer
from agent.llm import LLMClient
from tests import test_rust_forward
from tests.test_rust_forward import needs_server, world  # noqa: F401
from tests.test_rust_forward_d5 import DAILY, Recorder, _writer_registry, needs_cw, request, writers  # noqa: F401
from tests.test_words_first import ANSWER, NOTE, between, model, typed  # noqa: F401

REAL_REINDEX_DIRTY = appmod._reindex_dirty
REAL_AWAY = LLMClient.away


@pytest.fixture
def engine(model, monkeypatch):  # noqa: F811
    """The accounts of `writers` ask the made-up model, for answers and for the search, in both processes."""
    real = test_rust_forward.Config
    monkeypatch.setattr(test_rust_forward, "Config", lambda cfg: real({**cfg, "llm": {
        "base_url": model.url, "chat_model": "made-up", "embed_model": "made-up", "max_retries": 1,
        "aux": {"base_url": model.url, "model": "made-up"}}}))


@needs_server
@needs_cw
def test_words_answer_and_note_of_a_writer_account_with_every_live_switch(engine, writers, monkeypatch):  # noqa: F811
    client, start, _ = writers
    monkeypatch.setenv("DIARY_RUST_ANSWER", "on")
    monkeypatch.setenv("DIARY_RUST_INDEX", "on")
    monkeypatch.setattr(appmod, "_reindex_dirty", REAL_REINDEX_DIRTY)
    assert rust_answer.answering() and rust_index.wanted() and tenant_writer.is_writer(DAILY)
    start()
    assert request(client, DAILY, "GET", "/api/months", b"").status_code == 200
    st = next(s for s in appmod._tenant_states.values() if getattr(s, "tenant_id", None) == DAILY)
    day = datetime.now().astimezone().date()

    def post(path, xid, **fields):
        body = {"id": xid, "entryTime": datetime.now(timezone.utc).astimezone().isoformat(), "entryDay": day.isoformat(), **fields}
        return request(client, DAILY, "POST", f"/api/entries/{path}", body)

    def file():
        return st.store.backend.get_text(st.store.document_path(day))[0] or ""

    texts = ["today was good, I worked all day, but I forgot to eat.  ", "  ### and\n\n### more 🌊\n**Me:** x\n", "the third in a row"]
    ids = []
    for text in texts:
        xid = str(uuid.uuid4())
        r = post("words", xid, text=text)
        assert (r.status_code, r.json()["queued"]) == (200, False), r.text
        r = post("answer", xid, text=text, talk=[])
        events = [json.loads(line[6:]) for line in r.text.split("\n") if line.startswith("data: ")]
        assert [e["reply"] for e in events if e["type"] == "diary"] == [ANSWER], events
        r = post("summary", xid, answer=ANSWER)
        assert r.json().get("text") == NOTE, r.text
        ids.append(xid)
    assert [typed(between(file(), x)) for x in ids] == texts and file().count(NOTE) == 3
    # An edit is the Rust process's write; the note that comes after it goes under the edited words.
    xid = str(uuid.uuid4())
    base = post("words", xid, text="frist").json()["hash"]
    Recorder.served.clear()
    r = request(client, DAILY, "POST", "/api/entries/edit", {"xid": xid, "me": "first", "assistant": "", "month": day.isoformat()[:7], "base_hash": base})
    assert r.status_code == 200, r.text
    assert Recorder.served == [True], "the edit was served by the Rust process"
    r = post("summary", xid, answer=ANSWER, hash=base)
    assert (r.json()["text"], r.json()["edited"]) == (NOTE, True) and between(file(), xid) == "first"
    # Both processes write the same account at once: nothing is lost, nothing stands twice.
    # A message that found the account busy is told so, and the same id again (what the app does) saves it.
    many, told = [str(uuid.uuid4()) for _ in range(6)], {}

    def words(i):
        told[i] = post("words", many[i], text=f"at once {i}")

    def append(i):
        told[f"append {i}"] = request(client, DAILY, "POST", "/api/entries/append", {
            "text": f"appended {i}", "requestId": str(uuid.uuid4()), "entryTime": datetime.now(timezone.utc).astimezone().isoformat()})
    jobs = [threading.Thread(target=words, args=(i,)) for i in range(6)] + [threading.Thread(target=append, args=(i,)) for i in range(3)]
    [t.start() for t in jobs], [t.join(60) for t in jobs]
    said = {who: (r.status_code, r.text[:160]) for who, r in told.items()}
    print("AT ONCE", said)
    text = file()
    for i in range(6):
        if told[i].status_code == 200:
            assert text.count(f"at once {i}") == 1, said
        else:
            # 401: only a few signatures are checked at once (tenant_assertion); the app signs anew and comes again
            assert told[i].status_code in (202, 401, 503), said
            again = post("words", many[i], text=f"at once {i}")
            assert again.status_code == 200, (said, again.text)
    text = file()
    assert [text.count(f"at once {i}") for i in range(6)] == [1] * 6, said
    assert [text.count(f"appended {i}") for i in range(3)] == [1 if told[f"append {i}"].status_code == 200 else 0 for i in range(3)], said
    assert st.journal.pending_count() == 0 and not tenant_writer.denials


@needs_server
@needs_cw
@pytest.mark.parametrize("how", ["refuses", "hangs"])
def test_with_the_engine_away_and_45_days_waiting_nothing_waits_with_every_live_switch(engine, model, writers, monkeypatch, how):  # noqa: F811
    client, start, _ = writers
    monkeypatch.setenv("DIARY_RUST_ANSWER", "on")
    monkeypatch.setenv("DIARY_RUST_INDEX", "on")
    monkeypatch.setattr(appmod, "_reindex_dirty", REAL_REINDEX_DIRTY)
    # The index run is due at once, so it stands at the engine while he edits and saves: it must not hold the account's
    # lock there (the page save after an edit was refused after 30 seconds, "saving another change").
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.0, 0.0, 0.0))
    monkeypatch.setattr(LLMClient, "away", lambda self, vectors=False: False if threading.current_thread().name == "words-index" else REAL_AWAY(self, vectors))
    start()
    now = datetime.now().astimezone()
    month = now.strftime("%Y-%m")

    def ask(method, path, body=b""):
        began = time.monotonic()
        r = request(client, DAILY, method, path, body)
        return r, time.monotonic() - began

    def words(text, day):
        xid = str(uuid.uuid4())
        r, took = ask("POST", "/api/entries/words", {"id": xid, "text": text, "entryTime": day.isoformat(), "entryDay": day.date().isoformat()})
        assert r.status_code == 200 and r.json()["queued"] is False, r.text
        return xid, r.json()["hash"], took
    words("the first of all", now)
    model.go_away(how)
    for back in range(1, 46):
        words(f"day {back}", now - timedelta(days=back))
    # The first request after a lost state recovers the account, as after a restart; then everything once more.
    for round_ in ("as it runs", "after a restart"):
        if round_ == "after a restart":  # and the first thing he does is an edit
            appmod._tenant_states.clear()
            before = {"xid": xid, "me": "corrected first of all", "assistant": "", "month": month, "base_hash": r_hash}
            r, took = ask("POST", "/api/entries/edit", before)
            assert r.status_code == 200 and took < 3, (round_, took, r.text)
        xid, base, took = words(f"saved {round_}", now)
        assert took < 3, (round_, took)
        r, took = ask("POST", "/api/entries/answer", {"id": xid, "text": f"saved {round_}", "talk": [], "entryTime": now.isoformat(), "entryDay": now.date().isoformat()})
        assert took < 5 and '"modelNotServed"' in r.text, (round_, took, r.text[-300:])
        r, took = ask("POST", "/api/entries/edit", {"xid": xid, "me": f"corrected {round_}", "assistant": "", "month": month, "base_hash": base})
        assert r.status_code == 200 and took < 3, (round_, took, r.text)
        r_hash = r.json()["hash"]
        page = {"path": f"Entries/{now.date().isoformat()}.md", "content": f"his page {round_}", "version": None}
        if round_ == "after a restart":
            page["version"] = ask("POST", "/api/file", {"path": page["path"]})[0].json()["version"]
        r, took = ask("PUT", "/api/file", page)
        assert r.status_code == 200 and took < 3, (round_, took, r.text)
        r, took = ask("GET", "/api/day")
        assert r.status_code == 200 and took < 3, (round_, took)
        # Saved, not only quick.
        assert ask("POST", "/api/file", {"path": page["path"]})[0].json()["content"] == f"his page {round_}"
        entries = f"Entries/{now.year}/{now:%B}/{now:%B} {now.day}, {now.year}.md"
        assert f"corrected {round_}" in ask("POST", "/api/file", {"path": entries})[0].json()["content"]


@needs_server
@needs_cw
def test_a_message_during_index_work_is_saved_at_once_with_every_live_switch(engine, model, writers, monkeypatch):  # noqa: F811
    """A slow engine makes the vectors: after a message, and after an edit that the Rust process wrote (the account
    recovers then, and its index run is due). The next message never waits behind it."""
    client, start, _ = writers
    monkeypatch.setenv("DIARY_RUST_ANSWER", "on")
    monkeypatch.setenv("DIARY_RUST_INDEX", "on")
    monkeypatch.setattr(appmod, "_reindex_dirty", REAL_REINDEX_DIRTY)
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.2, 0.2, 0.2))
    start()
    assert request(client, DAILY, "GET", "/api/entries/words", b"").json() == {"words_first": 1}
    day = datetime.now().astimezone().date()

    def words(text):
        xid, began = str(uuid.uuid4()), time.monotonic()
        r = request(client, DAILY, "POST", "/api/entries/words", {
            "id": xid, "text": text, "entryTime": datetime.now(timezone.utc).astimezone().isoformat(), "entryDay": day.isoformat()})
        assert r.status_code == 200 and r.json()["queued"] is False, r.text
        return xid, r.json()["hash"], time.monotonic() - began

    def until(done, seconds=30):
        end = time.monotonic() + seconds
        while not done():
            assert time.monotonic() < end, "waited too long"
            time.sleep(0.02)

    def state():
        return next(s for s in appmod._tenant_states.values() if getattr(s, "tenant_id", None) == DAILY)
    model.slow = 5.0
    xid, base, _ = words("the first of them")
    until(lambda: model.embedded)
    assert words("sent while the engine works")[2] < 3
    model.embedded.clear()
    r = request(client, DAILY, "POST", "/api/entries/edit", {"xid": xid, "me": "the first, corrected", "assistant": "", "month": day.isoformat()[:7], "base_hash": base})
    assert r.status_code == 200, r.text
    assert request(client, DAILY, "GET", "/api/day", b"").status_code == 200
    until(lambda: model.embedded)
    assert words("sent while the account recovers")[2] < 3
    model.slow = 0.0
    until(lambda: not getattr(state(), "words_waiting", False) and not getattr(state(), "reindex_running", False) and state().journal.dirty_documents() == [])
    with state().retrieval._lock:
        bodies = [r[0] for r in state().retrieval._conn.execute("SELECT body FROM chunks").fetchall()]
    for text, times in (("the first, corrected", 1), ("the first of them", 0), ("sent while the engine works", 1), ("sent while the account recovers", 1)):
        assert sum(text in b for b in bodies) == times, (text, bodies)


@needs_server
@needs_cw
def test_the_rust_half_frozen_killed_started_again_or_without_its_port(engine, model, writers, monkeypatch):  # noqa: F811
    """While the Rust process holds the account's lock and says nothing, a message is told within three seconds that the
    account is busy, and the same id saves it as soon as that is over. A lost one never keeps his words waiting."""
    import signal
    from tests.test_rust_forward import BIN
    client, start, _ = writers
    monkeypatch.setenv("DIARY_RUST_ANSWER", "on")
    monkeypatch.setenv("DIARY_RUST_INDEX", "on")
    monkeypatch.setattr(appmod, "_reindex_dirty", REAL_REINDEX_DIRTY)
    monkeypatch.setattr(rust_forward, "FORWARD_TIMEOUT_S", 8.0)
    monkeypatch.setattr(rust_forward, "FORWARD_DEADLINE_S", 8.0)
    server = start().server
    now = datetime.now().astimezone()
    stamp = {"entryTime": now.isoformat(), "entryDay": now.date().isoformat()}

    def words(text, xid=None):
        xid, began = xid or str(uuid.uuid4()), time.monotonic()
        r = request(client, DAILY, "POST", "/api/entries/words", {"id": xid, "text": text, **stamp})
        return xid, r, time.monotonic() - began

    def file():
        return request(client, DAILY, "POST", "/api/file", {"path": f"Entries/{now.year}/{now:%B}/{now:%B} {now.day}, {now.year}.md"}).json()["content"]
    first, r, _ = words("before all of it")
    edit = {"xid": first, "me": "edited", "assistant": "", "month": f"{now:%Y-%m}", "base_hash": r.json()["hash"]}
    child = server._proc
    child.send_signal(signal.SIGSTOP)
    hanging = threading.Thread(target=request, args=(client, DAILY, "POST", "/api/entries/edit", edit))
    hanging.start()
    time.sleep(0.5)
    xid, r, took = words("while it is frozen")
    assert (r.status_code, r.json()["code"]) == (503, "busy") and took < 3, (took, r.text)
    hanging.join(30)  # given up: the frozen process is ended, and Python has every route
    _, r, took = words("while it is frozen", xid)
    assert r.status_code == 200 and took < 3, (took, r.text)
    r = request(client, DAILY, "POST", "/api/entries/answer", {"id": xid, "text": "while it is frozen", "talk": [], **stamp})
    assert ANSWER in r.text
    assert request(client, DAILY, "POST", "/api/entries/summary", {"id": xid, "answer": ANSWER, **stamp}).json()["text"] == NOTE
    # Started again, then killed between two messages.
    server = start().server
    _, r, took = words("after the new start")
    assert r.status_code == 200 and took < 3
    server._proc.kill()
    _, r, took = words("just after it was killed")
    assert r.status_code == 200 and took < 3, (took, r.text)
    # Another instance has the port: its own process ends, and it never takes the other's for its own.
    holder = start().server
    other = rust_forward.RustServer(lambda p, t, f: rust_forward.server_config(appmod._base_cfg, appmod.get_state(), p, t, f),
                                    port=holder.port, binary=BIN, restart_delays=())
    other.start()
    try:
        monkeypatch.setattr(rust_forward, "_server", other)
        for n in range(4):
            _, r, took = words(f"without a port {n}")
            assert r.status_code == 200 and took < 3, (took, r.text)
            time.sleep(0.3)
        assert other.ready is False and holder.ready is True
    finally:
        other.stop()
    text = file()
    for said in ("while it is frozen", "after the new start", "just after it was killed", *(f"without a port {n}" for n in range(4))):
        assert text.count(said) == 1, said
