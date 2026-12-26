"""Words first for an account that writes through Python and has its Diary on a WebDAV server, with DIARY_RUST_ANSWER and
DIARY_RUST_INDEX on: the same tests as on the app's own storage, and what only such a storage can go through."""
import threading
import time
from datetime import datetime, timedelta

import httpx
import pytest

import agent.app as appmod
from agent import tenant_writer, webdav
from agent.storage_backoff import StorageGate
from tests.test_webdav_dialects import SPACE_HOME, Dav
from tests.test_words_first import *  # noqa: F401,F403
from tests.test_words_first import ANSWER, NOTE, indexed, until

del test_only_what_somebody_waits_for_goes_in_the_persons_lane  # noqa: F821 - has a storage of its own


class Server(Dav):
    """One request at a time changes something; each takes `trip` seconds on its way, side by side."""

    def __init__(self, *a, **k):
        super().__init__(*a, **k)
        self.lock, self.trip, self.now, self.most, self.when = threading.Lock(), 0.0, 0, 0, []

    def __call__(self, request):
        with self.lock:
            self.now += 1
            self.most = max(self.most, self.now)
        began = time.monotonic()
        try:
            time.sleep(self.trip)
            with self.lock:
                return super().__call__(request)
        finally:
            with self.lock:
                self.now -= 1
                self.when.append((began, time.monotonic()))

    def in_a_row(self):
        """How many requests had to wait for the one before: the longest chain of which none overlap. However slow the
        machine is, that is what the person waits for."""
        chain, free = 0, 0.0
        for began, ended in sorted(self.when, key=lambda t: t[1]):
            if began >= free:
                chain, free = chain + 1, ended
        return chain


@pytest.fixture
def server(monkeypatch):
    dav, real = Server(SPACE_HOME, spaces=True), webdav.make_client
    # The gate that all of the service's processes share is a file, written twice for each request: on a busy disk these
    # tests would measure the disk.
    monkeypatch.setattr(webdav, "gate_for", lambda *a, **k: StorageGate())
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
    model.answer = lambda body: asked.append((server.in_a_row(), str(body["messages"]))) or ANSWER
    server.trip, server.seen, server.most, server.when = 0.1, [], 0, []
    assert [e["reply"] for e in diary.answer("what did I do?", xid) if e["type"] == "diary"] == [ANSWER]
    in_a_row, sent = asked[0]
    assert "note one" in sent and "note two" in sent and "what did I do?" in sent
    assert in_a_row <= 8, (in_a_row, [method + " " + path[-30:] for method, path in server.seen])
    assert 1 < server.most <= 6 and len(server.seen) < 20
    assert len(server.seen) == len(set(server.seen)), "nothing is read twice"


def a_month(diary, days):
    for ago in range(1, days + 1):
        when = datetime.now().astimezone() - timedelta(days=ago)
        diary.words(f"day {ago}", entryTime=when.isoformat(), entryDay=when.date().isoformat())


@pytest.mark.parametrize("days", [3, 25])
def test_an_edit_a_summary_and_a_page_read_a_few_files_however_long_the_month_is(diary, model, server, monkeypatch, days):
    """Each of them read every day of the month, twice; a saved page also every day that waited for its vectors."""
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.1, 0.1, 0.1))
    a_month(diary, days)
    until(lambda: not diary.st.words_waiting and diary.st.journal.dirty_documents() == [], 20)
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (300.0,) * 4)  # no run of its own in the count
    for ago in range(1, days + 1):  # all of them wait for their vectors now, with old text in the index
        path, storage = diary.path((datetime.now().astimezone() - timedelta(days=ago)).date()), diary.st.store.backend
        text, etag = storage.get_text(path)
        assert storage.put(path, (text + "\n### 23:59\n\n**Me:** one thing more\n").encode(), if_match=etag)[0]
        diary.st.journal.mark_dirty(path)
    monkeypatch.setattr(diary.st.retrieval, "_embed_one", lambda *a: None)  # and no vectors are made for the new text
    assert diary.client.put("/api/file", json={"path": "memory/one.md", "content": "note", "version": None}).status_code == 200
    today = datetime.now().astimezone()
    xid, r = diary.words("hello")

    def count(call):
        server.seen = []
        assert call().status_code == 200
        return [method for method, _ in server.seen]
    counts = {
        "edit": count(lambda: diary.client.post("/api/entries/edit", json={"xid": xid, "me": "hello you", "assistant": "", "month": today.strftime("%Y-%m")})),
        "edit without a month": count(lambda: diary.client.post("/api/entries/edit", json={"xid": xid, "me": "hello all", "assistant": ""})),
        "summary": count(lambda: diary.summary(xid)),
        "page": count(lambda: diary.client.put("/api/file", json={"path": f"Entries/{today.date().isoformat()}.md", "content": "his page", "version": None})),
    }
    assert "hello all" in diary.file() and all(len(c) <= 10 for c in counts.values()), {k: len(c) for k, c in counts.items()}


def test_an_entry_that_was_moved_or_deleted_is_still_looked_for_in_the_whole_month(diary, server):
    """Where it was last is only the first place to look."""
    a_month(diary, 3)
    xid, r = diary.words("Moved by him.")
    text, storage = diary.file(), diary.st.store.backend
    today = datetime.now().astimezone().date()
    page = f"Entries/{today.isoformat()}.md"
    edit = lambda me: diary.client.post("/api/entries/edit", json={"xid": xid, "me": me, "assistant": "", "month": today.strftime("%Y-%m")})  # noqa: E731
    assert edit("Edited once.").status_code == 200
    text = diary.file()
    assert storage.put(page, (f"# {today}\n\n" + text[text.index("### "):]).encode())[0]
    current, etag = storage.get_text(diary.path())
    assert storage.put(diary.path(), current[:current.index("### ")].encode(), if_match=etag)[0]
    assert edit("Edited where it is now.").status_code == 200
    assert "Edited where it is now." in storage.get_text(page)[0] and "Edited" not in diary.file()
    current, etag = storage.get_text(page)
    assert storage.put(page, b"# empty\n", if_match=etag)[0]
    assert edit("Gone.").status_code == 404 and "Gone." not in diary.file() + storage.get_text(page)[0]
    other = (today - timedelta(days=40)).strftime("%Y-%m")
    xid, _ = diary.words("Here.")
    assert diary.client.post("/api/entries/edit", json={"xid": xid, "me": "x", "assistant": "", "month": other}).status_code == 404, "the month that is given counts"


def own_page(day):
    return f"Entries/{day.isoformat()}.md"


def put(diary, path, text):
    storage = diary.st.store.backend
    _, etag = storage.get_text(path)
    assert storage.put(path, text.encode(), if_match=etag)[0]


def as_the_page_shows_it(diary, xid):
    from agent import corpus as fmt
    log = diary.month()
    return fmt.split_exchange(fmt.exchange_text(log, xid))[0], fmt.exchange_hash(log, xid)


@pytest.mark.parametrize("where", ["the day's own page", "the page of another day"])
@pytest.mark.parametrize("same", [True, False], ids=["with the same words", "with other words"])
def test_of_an_entry_that_stands_twice_the_one_he_sees_is_edited(diary, server, same, where):
    """He copied it, its hidden mark included, onto a page of his own. The page shows one of the two, and that one is meant."""
    today = datetime.now().astimezone().date()
    other = today.replace(day=today.day - 1 or 2)
    a_month(diary, 2)
    xid, _ = diary.words("the text")
    page = own_page(today if where == "the day's own page" else other)
    block = diary.file()[diary.file().index("### "):]
    put(diary, page, "# page\n\n" + (block if same else block.replace("the text", "the text on my page")))
    shown, seen = as_the_page_shows_it(diary, xid)
    if where == "the day's own page":
        assert shown == ("the text" if same else "the text on my page")
    edit = {"xid": xid, "me": "corrected", "assistant": "", "month": today.strftime("%Y-%m"), "base_hash": seen}
    assert diary.client.post("/api/entries/edit", json=edit).status_code == 200
    texts = [diary.file(), diary.st.store.backend.get_text(page)[0]]
    assert sum("corrected" in t for t in texts) == 1, "only one of them"
    if where == "the day's own page":
        assert as_the_page_shows_it(diary, xid)[0] == "corrected" and "corrected" in texts[1]
    elif not same:
        assert ("corrected" in texts[1]) == (shown == "the text on my page"), "the one whose text he had before him"
    # Neither of them any more: somebody else was quicker, and that is said.
    stale = diary.client.post("/api/entries/edit", json={**edit, "me": "too late", "base_hash": "0" * 64})
    assert stale.status_code == 409 and "too late" not in diary.file() + diary.st.store.backend.get_text(page)[0]


def twice(diary):
    """An entry in the day's file, and on his own page with other words: (id, that page, the hash of what he sees)."""
    page = own_page(datetime.now().astimezone().date())
    xid, _ = diary.words("the text")
    put(diary, page, "# page\n\n" + diary.file()[diary.file().index("### "):].replace("the text", "the text on my page"))
    return xid, page, as_the_page_shows_it(diary, xid)[1]


def test_if_his_page_cannot_be_read_in_that_moment_no_other_copy_is_written(diary, server, monkeypatch):
    """The storage stumbles between the look at the text and the write. The other copy has other words, and they stay."""
    xid, page, seen = twice(diary)
    storage, real, read = diary.st.store.backend, diary.st.store.backend.get_text, []

    def stumbles(path):
        if path == page:
            read.append(path)
            if len(read) == 2:
                raise httpx.ConnectError("made up", request=httpx.Request("GET", "https://qa-cloud.invalid/"))
        return real(path)
    monkeypatch.setattr(storage, "get_text", stumbles)
    r = diary.client.post("/api/entries/edit", json={"xid": xid, "me": "corrected", "assistant": "", "month": page[8:15], "base_hash": seen})
    assert r.status_code == 503 and len(read) == 2, "said to be waiting, and not saved"
    assert "corrected" not in diary.file() and "the text" in diary.file()
    diary.st.store.apply_pending(force=True)  # the storage is back
    assert "corrected" in real(page)[0] and "corrected" not in diary.file() and diary.st.journal.pending_count() == 0


@pytest.mark.parametrize("moved", ["as it was", "with other words"])
def test_an_edit_that_waits_follows_the_entry_only_with_the_text_he_saw(diary, server, monkeypatch, moved):
    xid, page, seen = twice(diary)
    storage, real = diary.st.store.backend, diary.st.store.backend.get_text
    with monkeypatch.context() as m:
        m.setattr(storage, "put", lambda *a, **k: (_ for _ in ()).throw(httpx.ConnectError("away", request=httpx.Request("PUT", "https://qa-cloud.invalid/"))))
        assert diary.client.post("/api/entries/edit", json={"xid": xid, "me": "corrected", "assistant": "", "month": page[8:15], "base_hash": seen}).status_code == 503
    today = datetime.now().astimezone().date()
    other = own_page(today.replace(day=2 if today.day != 2 else 3))
    text = real(page)[0]
    put(diary, other, text if moved == "as it was" else text.replace("on my page", "changed again"))
    put(diary, page, "# page\n")
    diary.st.store.apply_pending(force=True)
    assert ("corrected" in real(other)[0]) == (moved == "as it was")
    assert "corrected" not in diary.file() + real(page)[0] and "the text" in diary.file(), "the other copy keeps its words"


def test_the_summary_of_an_entry_on_his_own_page_goes_there(diary, server):
    today = datetime.now().astimezone().date()
    xid, _ = diary.words("the text")
    put(diary, own_page(today), "# page\n\n" + diary.file()[diary.file().index("### "):].replace("the text", "the text on my page"))
    assert diary.summary(xid).status_code == 200
    assert NOTE in diary.st.store.backend.get_text(own_page(today))[0] and NOTE not in diary.file()


@pytest.mark.parametrize("who", ["this process", "the Rust half, or a file put there directly"])
def test_text_deleted_while_the_page_waits_for_its_vectors_leaves_the_index(diary, model, server, monkeypatch, who):
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (0.0, 0.1, 0.1, 0.1))
    day = (datetime.now().astimezone() - timedelta(days=5)).date()
    one = lambda n, words: f"### 0{n}:00\n\n**Me:** {words}\n\n**Assistant:** \n\n"  # noqa: E731
    head = f"## {day.strftime('%A, %B')} {day.day}, {day.year}\n\n"
    version = [None]

    def save(text):
        r = diary.client.put("/api/file", json={"path": own_page(day), "content": text, "version": version[0]})
        assert r.status_code == 200, r.text
        version[0] = r.json()["version"]
    save(head + one(1, "red boat") + one(2, "green kite"))
    until(lambda: not diary.st.words_waiting and diary.st.journal.dirty_documents() == [])
    monkeypatch.setattr(appmod, "INDEX_LATER_S", (300.0,) * 4)
    save(head + one(1, "blue boat") + one(2, "green kite"))
    assert "red boat" not in indexed(diary) and "green kite" in indexed(diary)
    if who == "this process":
        save(head + one(1, "blue boat"))
    else:  # it is marked already, so nothing but the text says that it was changed again
        put(diary, own_page(day), head + one(1, "blue boat"))
    xid, _ = diary.words("what about the kite?")
    diary.answer("what about the kite?", xid)
    assert "green kite" not in indexed(diary) and "green kite" not in str(model.asked[-1][1])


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
