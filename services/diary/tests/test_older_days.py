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
    until(lambda: not running(), 20)


def test_days_that_were_there_before_come_into_the_search(older, server, model, caplog):  # noqa: F811
    caplog.set_level(logging.INFO)
    assert indexed(older) == ""
    xid, _ = older.words("what do you remember?")
    until(lambda: not running(), 20)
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
    until(lambda: not running(), 20)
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
    until(lambda: not running(), 20)


def test_one_without_vectors_is_taken_later_and_whole(older, monkeypatch):
    real, tries = older.st.retrieval.__class__._embed_one, []

    def sometimes(self, text, *a, **k):
        if "boat" in text and not tries:
            tries.append(1)
            return None
        return real(self, text, *a, **k)
    monkeypatch.setattr(older.st.retrieval.__class__, "_embed_one", sometimes)
    older.words("one")
    until(lambda: not running(), 20)
    assert tries and "the boat at noon" in indexed(older) and not older.st.older_waiting


def test_a_listing_that_fails_is_tried_again(older, monkeypatch):
    older.words("one")
    until(lambda: not running(), 20)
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
    until(lambda: not running(), 20)
