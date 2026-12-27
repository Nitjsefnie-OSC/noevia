"""A storage that still works on an upload answers 425 for a moment, or a gateway fails for one. That is waited out for a short
while, and what still cannot be read then is said as a failure: never an empty or a shorter day. Made-up days only."""
import re
import threading
import time
import uuid
from datetime import date, datetime, timedelta

import httpx
import pytest

import agent.app as appmod
from agent import read_again, webdav
from agent.context import UNREAD_NOTE
from agent.storage_backoff import StorageGate
from tests.test_webdav_dialects import SPACE_HOME
from tests.test_words_first import ANSWER, diary, model, until  # noqa: F401
from tests.test_words_first_own_storage import Server, storage  # noqa: F401

EVER = 10 ** 9


class Early(Server):
    """`busy[(method, part of the path)] = [until, status, headers]`: that is the answer until then, or while a count lasts."""

    def __init__(self, *a, **k):
        super().__init__(*a, **k)
        self.busy, self.after_put = {}, None

    def __call__(self, request):
        path = httpx.URL(str(request.url)).path
        with self.lock:
            for (method, part), rule in self.busy.items():
                if request.method == method and re.search(part, path) and (rule[0] > 0 if isinstance(rule[0], int) else time.monotonic() < rule[0]):
                    if isinstance(rule[0], int):
                        rule[0] -= 1
                    self.seen.append((method, path))
                    if rule[1] == "broken":
                        raise httpx.RemoteProtocolError("server disconnected", request=request)
                    return httpx.Response(rule[1], headers=rule[2] if len(rule) > 2 else {})
        reply = super().__call__(request)
        if request.method == "PUT" and self.after_put:
            self.busy[("GET", re.escape(path.rsplit("/", 1)[-1]) + "$")] = [self.after_put, 425]
        return reply


@pytest.fixture
def server(monkeypatch):
    dav, real, gate = Early(SPACE_HOME, spaces=True), webdav.make_client, StorageGate()
    monkeypatch.setattr(webdav, "gate_for", lambda *a, **k: gate)
    monkeypatch.setattr(webdav, "make_client", lambda **k: real(**{**k, "transport": httpx.MockTransport(dav)}))
    dav.gate = gate
    return dav


TODAY = date.today()
OTHER = TODAY - timedelta(days=1) if TODAY.day > 1 else TODAY + timedelta(days=1)
MONTH = TODAY.strftime("%Y-%m")
NAMES = {"today": r" %d, \d{4}\.md$" % TODAY.day, "another day": r" %d, \d{4}\.md$" % OTHER.day}
LISTINGS = {"the month's folder": f"/{TODAY.strftime('%B')}/$", "the entries' folder": "/Entries/$", "the root": "/$"}


BEFORE = set()  # threads an earlier test has left running: not ours to wait for


def nobody_else():
    until(lambda: not [t for t in threading.enumerate() if t not in BEFORE and t.name in ("diary-recovery-reindex", "words-index", "diary-read-ahead")], 30)


@pytest.fixture(autouse=True)
def quiet(monkeypatch):
    """No index work beside a test, and none that runs on into the next one."""
    BEFORE.clear()
    BEFORE.update(threading.enumerate())
    monkeypatch.setattr(appmod, "_index_later", lambda st: None)
    monkeypatch.setattr(appmod, "_reindex_recovered", lambda st: setattr(st, "reindex_running", False))
    yield
    nobody_else()


def logged(caplog):
    """What the reading itself says; the index names its documents in a log of its own."""
    return "\n".join(x.getMessage() for x in caplog.records if x.name in ("agent.corpus_store", "agent.context", "agent.webdav", "diary", "diary.app", appmod.log.name))


@pytest.fixture
def days(diary, server):  # noqa: F811
    """Two days with an entry each, and nobody else who reads."""
    diary.words("the lamp by the door")
    st = diary.st
    st.store.log_exchange(OTHER, "", "the boat at noon", "")
    nobody_else()
    server.seen.clear()
    return diary


def month(diary):  # noqa: F811
    return diary.client.get("/api/day", params={"month": MONTH})


def rule(server, where, first, status=425, *more):
    key = ("GET", NAMES[where]) if where in NAMES else ("PROPFIND", LISTINGS[where])
    server.busy[key] = [first, status, *more]


WHERE = [*NAMES, *LISTINGS]


@pytest.mark.parametrize("status", [423, 425, 502, 503, 504, "broken"])
@pytest.mark.parametrize("where", WHERE)
def test_once_is_not_noticed(days, server, where, status):
    rule(server, where, 1, status)
    r = month(days)
    assert r.status_code == 200 and "the lamp" in r.json()["log"] and "the boat" in r.json()["log"]


@pytest.mark.parametrize("where", WHERE)
def test_for_a_second_it_is_waited_for(days, server, where):
    rule(server, where, time.monotonic() + 1.0)
    r = month(days)
    assert r.status_code == 200 and "the lamp" in r.json()["log"] and "the boat" in r.json()["log"]


@pytest.mark.parametrize("where", WHERE)
def test_for_ever_is_a_failure_and_never_a_shorter_text(days, server, where, caplog):
    rule(server, where, EVER)
    began = time.monotonic()
    r = month(days)
    assert (r.status_code, r.json()["code"]) == (503, "storageAway") and "log" not in r.json()
    assert 1.0 < time.monotonic() - began < 3.5
    if where != "another day":  # today's own reading needs neither his other days nor their files
        now = days.client.get("/api/day")
        assert (now.status_code, now.json()["code"]) == (503, "storageAway") and "today_log" not in now.json()
    text = logged(caplog)
    assert "status=425" in text and ".md" not in text and "the lamp" not in text and "qa-cloud" not in text
    server.busy.clear()
    assert "the lamp" in month(days).json()["log"]


def test_a_whole_month_that_cannot_be_read_takes_one_short_time(days, server):
    for n in range(1, 29):
        days.st.store.log_exchange(TODAY.replace(day=n), "", f"entry {n}", "")
    server.busy[("GET", r"\.md$")] = [EVER, 425]
    began = time.monotonic()
    assert month(days).status_code == 503
    assert time.monotonic() - began < 3.5


def test_an_ordinary_reading_asks_each_thing_once(days, server):
    assert month(days).status_code == 200
    assert len(server.seen) == len(set(server.seen)) and all(m in ("GET", "PROPFIND") for m, _ in server.seen)


def test_a_file_that_is_not_there_is_not_asked_for_again(days, server):
    server.busy[("PROPFIND", "/Entries/$")] = [1, 404]
    began = time.monotonic()
    assert month(days).status_code == 200 and time.monotonic() - began < 0.5


@pytest.mark.parametrize("status", [401, 403])
def test_a_refused_login_is_never_tried_again(days, server, status):
    rule(server, "today", EVER, status)
    r = month(days)
    assert r.status_code == 424 and r.json()["code"] == "storageLoginRejected"
    assert len([1 for m, p in server.seen if m == "GET" and re.search(NAMES["today"], p)]) == 1


def test_a_login_cool_down_is_not_waited_out(days, server):
    server.gate._kind, server.gate._until = "login", time.monotonic() + 0.6
    began = time.monotonic()
    r = month(days)
    assert r.status_code == 424 and time.monotonic() - began < 0.5 and server.seen == []


def test_an_index_that_cannot_be_read_is_not_an_empty_one(days, server, model):  # noqa: F811
    server.busy[("GET", r"/INDEX\.md$")] = [EVER, 425]
    r = days.client.get("/api/day")
    assert (r.status_code, r.json()["code"]) == (503, "storageAway")
    xid = days.words("what is open?")[0]
    assert [e["reply"] for e in days.answer("what is open?", xid) if e["type"] == "diary"] == [ANSWER]
    assert "no standing sections yet" not in str(model.asked[-1])


def test_a_storage_that_wants_a_pause_gets_it(days, server):
    rule(server, "today", 1, 429, {"Retry-After": "1"})
    began = time.monotonic()
    r = month(days)
    assert r.status_code == 200 and "the lamp" in r.json()["log"] and time.monotonic() - began >= 1.0
    server.seen.clear()
    rule(server, "today", EVER, 429, {"Retry-After": "120"})
    began = time.monotonic()
    r = month(days)
    assert (r.status_code, r.json()["code"]) == (503, "storageThrottled") and time.monotonic() - began < 1.0
    asked = len(server.seen)
    assert month(days).status_code == 503 and len(server.seen) == asked, "it is left alone until then"


def test_a_gateway_that_names_a_longer_time_is_not_asked_before(days, server):
    rule(server, "today", EVER, 503, {"Retry-After": "30"})
    began = time.monotonic()
    assert month(days).status_code == 503 and time.monotonic() - began < 1.0


@pytest.mark.parametrize("how_long", ["once", "a second", "for ever"])
def test_the_next_message_while_the_storage_still_works_on_the_last(diary, server, model, how_long):  # noqa: F811
    server.after_put = {"once": 1, "a second": None, "for ever": EVER}[how_long]
    sent = []
    for n in range(4):
        if how_long == "a second":
            server.after_put = time.monotonic() + 1.0
        xid, r = diary.words(f"message {n}")
        assert r.status_code in (200, 202), r.text
        assert r.status_code == 200 or how_long == "for ever"
        sent.append((xid, f"message {n}"))
        again = diary.words(f"message {n}", xid)[1]  # the page sends it once more
        assert again.status_code in (200, 202, 503)
    server.busy.clear()
    server.after_put = None
    for xid, text in sent:
        assert diary.words(text, xid)[1].status_code == 200
    log = month(diary).json()["log"]
    assert [log.count(text) for _, text in sent] == [1, 1, 1, 1]


def test_a_message_that_waits_long_is_never_set_aside(diary, server, caplog):  # noqa: F811
    diary.words("before it")
    rule(server, "today", EVER)
    read_again.SECONDS, kept = 0.0, read_again.SECONDS
    try:
        xid = str(uuid.uuid4())
        assert {diary.words("the lamp", xid)[1].status_code for _ in range(25)} == {202}
    finally:
        read_again.SECONDS = kept
    text = logged(caplog)
    assert "status=425" in text and "Entries" not in text and "the lamp" not in text
    server.busy.clear()
    assert diary.words("the lamp", xid)[1].status_code == 200 and month(diary).json()["log"].count("the lamp") == 1


@pytest.mark.parametrize("where", ["today", "every listing and file"])
def test_an_edit_is_never_written_on_a_text_that_was_not_read(diary, server, where):  # noqa: F811
    xid = diary.words("the lamp by the door")[0]
    before = dict(server.files)
    if where == "today":
        rule(server, "today", EVER)
    else:
        server.busy.update({("GET", "."): [EVER, 425], ("PROPFIND", "."): [EVER, 425]})
    r = diary.client.post("/api/entries/edit", json={"xid": xid, "me": "the lamp by the window", "assistant": "", "month": MONTH})
    assert (r.status_code, r.json()["code"]) == (503, "storageAway") and "queued" not in r.text
    page = diary.client.put("/api/file", json={"path": diary.st.store.daily_path(TODAY), "content": "x", "version": None})
    assert page.status_code >= 500
    server.busy.clear()
    assert server.files == before
    r = diary.client.post("/api/entries/edit", json={"xid": xid, "me": "the lamp by the window", "assistant": "", "month": MONTH})
    assert r.status_code == 200 and "the window" in month(diary).json()["log"] and "the door" not in month(diary).json()["log"]


def test_nothing_is_called_gone_and_no_summary_doubled(diary, server, model):  # noqa: F811
    xid = diary.words("the lamp by the door")[0]
    server.busy.update({("GET", r"\.md$"): [EVER, 425]})
    ask = diary.client.post("/api/entries/words", json={"id": xid, "ask": True, "entryTime": datetime.now().astimezone().isoformat()})
    assert (ask.status_code, ask.json()["code"]) == (503, "storageAway")
    note = diary.summary(xid)
    assert (note.status_code, note.json()["code"]) == (503, "storageAway")
    server.busy.clear()
    assert diary.summary(xid).status_code == 200 and diary.summary(xid).status_code == 200
    assert month(diary).json()["log"].count("the lamp") == 1


def test_an_answer_goes_on_and_the_model_is_told_what_could_not_be_read(days, server, model):  # noqa: F811
    xid = days.words("what did I write today?")[0]
    server.busy.update({("GET", r"/Entries/.*\.md$"): [EVER, 425]})
    events = days.answer("what did I write today?", xid)
    assert [e["reply"] for e in events if e["type"] == "diary"] == [ANSWER]
    asked = str(model.asked[-1])
    assert UNREAD_NOTE in asked and "nothing logged yet today" not in asked


def test_work_nobody_waits_for_asks_once(server):
    store = webdav.WebDAVCorpusBackend("https://qa-cloud.invalid" + SPACE_HOME, "qa-user", "qa-token")
    server.busy[("GET", ".")] = [EVER, 425]
    read_again.TIME.set(None)  # an earlier test may have asked for an account in this thread
    with pytest.raises(httpx.HTTPStatusError):
        store.get_text("a.md")
    assert len(server.seen) == 1
