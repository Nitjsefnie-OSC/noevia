"""A storage that was connected brings days of its own. The search has to know them too. Made-up days only."""
import logging
import re
import threading
import time
from datetime import date, datetime, timedelta

import pytest

import agent.app as appmod
from tests.test_words_first import ANSWER, diary, indexed, model, until  # noqa: F401
from tests.test_words_first_own_storage import Server, server, storage  # noqa: F401

TODAY = datetime.now().astimezone().date()


def running():
    return [t for t in threading.enumerate() if t.name == "diary-older-index"]


def all_in(diary):
    until(lambda: diary.st.__dict__.get("older_waiting") is False, 20)


@pytest.fixture
def older(diary, server, monkeypatch):  # noqa: F811
    """Three days that were never written through the app, in the current year and the one before."""
    monkeypatch.setattr(appmod, "OLDER_INDEX_S", (0.05, 0.2, 0.2, 0.2))
    backend, store = diary.st.store.backend, diary.st.store
    days = {}
    for ago, text in ((40, "the heron on the roof"), (80, "the boat at noon"), (400, "the blue lamp")):
        day = TODAY - timedelta(days=ago)
        path = store.document_path(day)
        assert backend.put(path, f"## {day.strftime('%A, %B')} {day.day}, {day.year}\n\n### 7:42 PM\n\n**Me:** {text}\n".encode())[0]
        days[text] = path
    diary.days = days
    yield diary
    for st in list(appmod._tenant_states.values()):
        st.store.closed = True
    until(lambda: not running(), 20)


def test_days_that_were_there_before_come_into_the_search(older, server, model, caplog):  # noqa: F811
    caplog.set_level(logging.INFO)
    assert indexed(older) == ""
    xid, _ = older.words("what do you remember?")
    all_in(older)
    assert [text for text in older.days if text not in indexed(older)] == []
    assert not older.st.older_waiting and not [d for d in older.st.journal.dirty_documents() if d in older.days.values()]
    assert [e["reply"] for e in older.answer("what do you remember?", xid) if e["type"] == "diary"] == [ANSWER]
    asked = str(model.asked[-1])
    assert all(text in asked for text in older.days) and "cannot be searched yet" not in asked
    said = [x.getMessage() for x in caplog.records if "older documents:" in x.getMessage()]
    assert len(said) == 1 and re.search(r": [34] in the storage, 3 newly in the search, \d without searchable text, 0 left$", said[0]), said
    assert not [x for x in caplog.records if any(text in x.getMessage() for text in older.days)]


def test_until_they_are_in_the_answer_knows_that_days_are_missing(older, model, monkeypatch):  # noqa: F811
    monkeypatch.setattr(appmod, "OLDER_INDEX_S", (1.5,))
    xid, _ = older.words("what do you remember?")
    older.answer("what do you remember?", xid)
    assert "cannot be searched yet" in str(model.asked[-1])


def test_nothing_is_embedded_twice_and_nothing_is_written(older, server):  # noqa: F811
    older.words("one")
    all_in(older)
    before = {p: older.st.store.backend.get_text(p) for p in older.days.values()}
    asked = []
    real = older.st.retrieval._embed_one
    older.st.retrieval._embed_one = lambda *a, **k: asked.append(1) or real(*a, **k)
    server.seen.clear()
    assert appmod._index_older_once(older.st, set()) == 0
    assert asked == [] and {m for m, _ in server.seen} <= {"PROPFIND", "GET"}
    assert {p: older.st.store.backend.get_text(p) for p in older.days.values()} == before


def test_it_stands_still_while_an_answer_is_written(older, monkeypatch):
    monkeypatch.setattr(appmod, "OLDER_INDEX_S", (0.5,))
    older.words("one")
    st = older.st
    st.talk_answers = 1
    time.sleep(1.5)
    assert "heron" not in indexed(older)
    st.talk_answers = 0
    all_in(older)


def test_one_without_vectors_is_taken_later_and_whole(older, monkeypatch):
    real, tries = older.st.retrieval.__class__._embed_one, []

    def sometimes(self, text, *a, **k):
        if "boat" in text and not tries:
            tries.append(1)
            return None
        return real(self, text, *a, **k)
    monkeypatch.setattr(older.st.retrieval.__class__, "_embed_one", sometimes)
    older.words("one")
    all_in(older)
    assert tries and "the boat at noon" in indexed(older) and not older.st.older_waiting


def test_a_listing_that_fails_is_tried_again(older, monkeypatch):
    older.words("one")
    all_in(older)
    real = older.st.store.discover_documents
    monkeypatch.setattr(older.st.store, "discover_documents", lambda *a, errors=None, **k: (errors.append(OSError("away")), real(*a, **k))[1])
    assert appmod._index_older_once(older.st, set()) == 1


def test_his_next_message_does_not_wait_for_it(older, monkeypatch):
    """The vectors take long: neither the words nor the lock wait."""
    slow = threading.Event()
    real = older.st.retrieval.__class__._embed_one
    monkeypatch.setattr(older.st.retrieval.__class__, "_embed_one", lambda self, text, *a, **k: slow.wait(10) and real(self, text, *a, **k))
    older.words("one")
    time.sleep(0.6)
    began = time.monotonic()
    assert older.words("two")[1].status_code == 200 and time.monotonic() - began < 2
    slow.set()
    all_in(older)


def put(diary, path, text):
    backend = diary.st.store.backend
    etag = backend.get_text(path)[1]
    assert backend.put(path, text.encode(), if_match=etag)[0]


def test_what_he_deletes_or_changes_outside_the_app_leaves_the_search(older, server, monkeypatch):  # noqa: F811
    monkeypatch.setattr(appmod, "OLDER_AGAIN_S", 0.3)
    older.words("one")
    all_in(older)
    gone, changed = older.days["the boat at noon"], older.days["the blue lamp"]
    put(older, changed, older.st.store.backend.get_text(changed)[0].replace("the blue lamp", "the green lamp"))
    real = older.st.store.backend.get_text
    found = older.st.store.discover_documents
    monkeypatch.setattr(older.st.store.backend, "get_text", lambda p: (None, None) if p == gone else real(p), raising=False)
    monkeypatch.setattr(older.st.store, "discover_documents", lambda *a, **k: [d for d in found(*a, **k) if d.path != gone])
    until(lambda: "the boat" not in indexed(older) and "the green lamp" in indexed(older), 20)
    assert "the blue lamp" not in indexed(older) and "the heron on the roof" in indexed(older)


def test_a_storage_that_shows_nothing_empties_no_search(older, monkeypatch):
    older.words("one")
    all_in(older)
    before = indexed(older)
    monkeypatch.setattr(older.st.store, "discover_documents", lambda *a, **k: [])
    monkeypatch.setattr(older.st.store.backend, "get_text", lambda p: (None, None), raising=False)
    assert appmod._index_older_once(older.st, set()) == 1 and indexed(older) == before


def test_a_file_outside_the_chosen_folder_is_none_of_his_diary(older, monkeypatch):
    older.words("one")
    all_in(older)
    old = older.days["the boat at noon"]
    with older.st.retrieval._lock:
        older.st.retrieval._conn.execute("UPDATE chunks SET file = 'Elsewhere/' || file WHERE file = ?", (old,))
        older.st.retrieval._conn.commit()
    monkeypatch.setattr(older.st.store, "remote_root", "Entries")
    appmod._index_older_once(older.st, set())
    assert not [r for r in older.st.retrieval.files() if r.startswith("Elsewhere/")]


def test_with_another_storage_the_run_rests_and_begins_anew_when_he_comes_back(older, monkeypatch):
    monkeypatch.setattr(appmod, "OLDER_INDEX_S", (0.6, 0.2))
    older.words("one")
    st = older.st

    class Newer:
        tenant_id, last_used = st.tenant_id, st.last_used + 1000
    newer = Newer()
    with monkeypatch.context() as other:
        other.setattr(appmod, "_tenant_states", {**appmod._tenant_states, "newer": newer})
        time.sleep(1.5)
        has = lambda: "".join(r[0] for r in st.retrieval._conn.execute("SELECT body FROM chunks").fetchall())  # noqa: E731
        with st.retrieval._lock:
            assert "heron" not in has()
        assert st.older_waiting and running()
        newer.last_used = 0
        until(lambda: st.older_waiting is False, 20)
        with st.retrieval._lock:
            assert "heron" in has()


def test_what_the_index_holds_is_only_asked_under_its_lock(older):
    """Two threads on one connection without it stop each other, and the whole service with them."""
    index, held = older.st.retrieval, threading.Event()
    index.files(), index.hashes("x")
    asked = []
    with index._lock:
        t = [threading.Thread(target=lambda f=f: (f(), asked.append(1)), daemon=True) for f in (index.files, lambda: index.hashes("x"), lambda: index.holds("x"))]
        [x.start() for x in t]
        held.wait(0.3)
        assert asked == []
    [x.join(5) for x in t]
    assert len(asked) == 3


def test_it_goes_on_until_all_are_in(older, monkeypatch):
    """The engine was away longer than all the pauses: they are in the search when it is back."""
    back = threading.Event()
    real = older.st.retrieval.__class__._embed_one
    monkeypatch.setattr(older.st.retrieval.__class__, "_embed_one", lambda self, text, *a, **k: real(self, text, *a, **k) if back.is_set() else None)
    older.words("one")
    time.sleep(2)
    assert "heron" not in indexed(older) and older.st.older_waiting
    back.set()
    all_in(older)
    assert "heron" in indexed(older)


def test_a_second_recovery_starts_no_second_run(older):
    older.words("one")
    all_in(older)
    older.st.recovered = False
    older.words("two")
    assert len(running()) == 1
