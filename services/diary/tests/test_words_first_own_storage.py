"""Words first for an account that writes through Python and has its Diary on a WebDAV server, with DIARY_RUST_ANSWER and
DIARY_RUST_INDEX on: the same tests as on the app's own storage, and what only such a storage can go through."""
import threading
import time
from datetime import datetime, timedelta

import httpx
import pytest

import agent.app as appmod
from agent import tenant_writer, webdav
from tests.test_webdav_dialects import SPACE_HOME, Dav
from tests.test_words_first import *  # noqa: F401,F403
from tests.test_words_first import ANSWER

del test_only_what_somebody_waits_for_goes_in_the_persons_lane  # noqa: F821 - has a storage of its own


class Server(Dav):
    """One request at a time changes something; each takes `trip` seconds on its way, side by side."""

    def __init__(self, *a, **k):
        super().__init__(*a, **k)
        self.lock, self.trip, self.now, self.most = threading.Lock(), 0.0, 0, 0

    def __call__(self, request):
        with self.lock:
            self.now += 1
            self.most = max(self.most, self.now)
        try:
            time.sleep(self.trip)
            with self.lock:
                return super().__call__(request)
        finally:
            with self.lock:
                self.now -= 1


@pytest.fixture
def server(monkeypatch):
    dav, real = Server(SPACE_HOME, spaces=True), webdav.make_client
    monkeypatch.setattr(webdav, "make_client", lambda **k: real(**{**k, "transport": httpx.MockTransport(dav)}))
    return dav


@pytest.fixture
def storage(server, monkeypatch):
    monkeypatch.setenv("DIARY_RUST_ANSWER", "on")
    monkeypatch.setenv("DIARY_RUST_INDEX", "on")
    monkeypatch.setenv("DIARY_RUST_WRITES", "99999999-9999-4999-8999-999999999999")
    return {"backend": "webdav", "index_enabled": True, "webdav": {"base_url": "https://qa-cloud.invalid" + SPACE_HOME, "username": "qa-user",
                                                                   "password": "qa-token", "remote_root": ""}}


@pytest.mark.parametrize("waiting", [2, 40])
def test_the_model_is_asked_after_a_few_round_trips_however_many_days_wait(diary, model, server, monkeypatch, waiting):
    """It was fourteen requests one after the other, and two more for every day that still waited for its vectors."""
    monkeypatch.setattr(appmod, "_index_later", lambda st: None)
    assert not tenant_writer.is_writer("22222222-2222-4222-8222-222222222222")
    for ago in range(1, waiting + 1):
        when = datetime.now().astimezone() - timedelta(days=ago)
        diary.words("a day before", entryTime=when.isoformat(), entryDay=when.date().isoformat())
    for name in ("one", "two"):
        assert diary.client.put("/api/file", json={"path": f"memory/{name}.md", "content": f"note {name}", "version": None}).status_code == 200
    assert len(diary.st.journal.dirty_documents()) >= waiting
    xid, _ = diary.words("what did I do?")
    asked = []
    model.answer = lambda body: asked.append((time.monotonic(), str(body["messages"]))) or ANSWER
    server.trip, server.seen, server.most, began = 0.1, [], 0, time.monotonic()
    assert [e["reply"] for e in diary.answer("what did I do?", xid) if e["type"] == "diary"] == [ANSWER]
    took, sent = asked[0][0] - began, asked[0][1]
    assert "note one" in sent and "note two" in sent and "what did I do?" in sent
    assert took < 1.0, (took, [method + " " + path[-30:] for method, path in server.seen])
    assert 1 < server.most <= 6 and len(server.seen) < 20
    assert len(server.seen) == len(set(server.seen)), "nothing is read twice"


def test_a_read_that_fails_is_asked_again_and_not_kept(diary, model, server, monkeypatch):
    from agent.once_read import OnceRead

    class Storage:
        concurrent_reads, n = 6, 0

        def get_text(self, path):
            self.n += 1
            if self.n == 1:
                raise OSError("away")
            return "text", str(self.n)
    storage = Storage()
    reads = OnceRead(storage)
    with pytest.raises(OSError):
        reads.get_text("a")
    assert [reads.get_text("a"), reads.get_text("a"), storage.n] == [("text", "2"), ("text", "2"), 2]
