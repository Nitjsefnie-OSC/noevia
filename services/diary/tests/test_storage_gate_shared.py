"""The storage gate that all processes of the service share: asked by reading only, written when something changes, and never the
reason that something saved is called failed. Made-up storage and days."""
import sqlite3
import threading
import time
import uuid

import httpx
import pytest

import agent.app as appmod
from agent import storage_backoff as sb
from tests.test_words_first import diary, model, until  # noqa: F401
from tests.test_words_first_own_storage import Server
from tests.test_webdav_dialects import SPACE_HOME
from agent import webdav


def two(path):
    """The gate of one login, as two processes have it."""
    return [sb.StorageGate(shared_path=path, key="k", label="0123abcd") for _ in range(2)]


def rows(path):
    with sqlite3.connect(path) as db:
        return db.execute("SELECT kind, until FROM storage_gates").fetchall()


class Held:
    """Another process has the file: `writes` lets others read, else nobody gets in."""

    def __init__(self, path, writes):
        path.parent.mkdir(parents=True, exist_ok=True)
        self.db = sqlite3.connect(path, isolation_level=None, check_same_thread=False)
        self.db.execute("CREATE TABLE IF NOT EXISTS storage_gates (key TEXT PRIMARY KEY, until REAL NOT NULL, kind TEXT NOT NULL, last_reset REAL NOT NULL)")
        self.how = "BEGIN IMMEDIATE" if writes else "BEGIN EXCLUSIVE"

    def __enter__(self):
        self.db.execute(self.how)

    def __exit__(self, *exc):
        self.db.execute("ROLLBACK")


@pytest.fixture
def path(tmp_path):
    return tmp_path / "gate" / "storage-gates.db"


def test_ordinary_requests_write_nothing(path, monkeypatch):
    one, other = two(path)
    written = []
    real = sb.StorageGate._shared
    monkeypatch.setattr(sb.StorageGate, "_shared", lambda self: written.append(1) or real(self))
    for status in (200, 201, 204, 207, 304, 403, 404, 409, 412, 425, 500, 503):
        one.check()
        one.record(status)
    assert written == [] and not path.exists()
    one.record(401)
    before = path.read_bytes()
    for _ in range(5):
        for gate in (one, other):
            with pytest.raises(sb.StorageBackoff):
                gate.check()
    other.record(429, "30")  # the login cool-down covers it
    assert path.read_bytes() == before


def test_what_one_process_learns_the_other_knows(path):
    one, other = two(path)
    one.record(429, "30")
    assert other.state()[0] == "throttle"
    one.record(401)
    assert other.state()[0] == "login"
    other.record(200)  # a request that was under way: the login works
    assert one.state() == ("", 0.0) and rows(path) == [("", 0.0)]
    one.record(401)
    assert other.reset_login() is True and one.state() == ("", 0.0)


@pytest.mark.parametrize("writes", [True, False], ids=["held for writing", "held for everything"])
def test_a_file_that_cannot_be_written_makes_no_failure_of_an_answer(path, writes, monkeypatch):
    monkeypatch.setattr(sb, "UNTOLD_GAP_S", 0.0)
    one, other = two(path)
    with Held(path, writes):
        one.check()
        one.record(200)
        one.record(401)  # not to be told now; this process keeps to it all the same
        with pytest.raises(sb.StorageBackoff):
            one.check()
        assert one.reset_login() is False, "not without the others"
        assert one.state()[0] == "login"
    with pytest.raises(sb.StorageBackoff):
        one.check()
    assert other.state()[0] == "login", "the next request has told them"


def test_a_file_held_for_long_costs_a_second_now_and_then_and_not_with_each_request(path):
    one, _ = two(path)
    with Held(path, True):
        one.record(429, "0.2")
        began = time.monotonic()
        for _ in range(20):
            one.state()
        assert time.monotonic() - began < 0.5


def test_a_success_told_late_does_not_end_a_newer_cooldown(path, monkeypatch):
    monkeypatch.setattr(sb, "UNTOLD_GAP_S", 0.0)
    clock = [1000.0]
    monkeypatch.setattr(sb.time, "time", lambda: clock[0])
    one, other = two(path)
    one.record(401)
    with Held(path, True):
        one.record(200)
        assert one.state() == ("", 0.0)
    clock[0] += 1
    other._untold = None
    other._kind = ""
    other.record(401)
    assert one.state()[0] == "login" and other.state()[0] == "login"


def test_requests_side_by_side_and_another_login_do_not_lock_each_other_out(path):
    gates = [sb.StorageGate(shared_path=path, key=k) for k in ("a", "a", "b")]
    gates[0].record(429, "0.01")
    failed = []

    def work(gate):
        try:
            for _ in range(60):
                try:
                    gate.check()
                except sb.StorageBackoff:
                    pass
                gate.record(200)
        except Exception as exc:  # noqa: BLE001
            failed.append(exc)
    crowd = [threading.Thread(target=work, args=(g,)) for g in gates for _ in range(4)]
    began = time.monotonic()
    [t.start() for t in crowd]
    [t.join() for t in crowd]
    assert failed == [] and time.monotonic() - began < 10


# ---------------- what the person sees ----------------


@pytest.fixture
def server(monkeypatch, path):
    dav, real = Server(SPACE_HOME, spaces=True), webdav.make_client
    monkeypatch.setattr(sb, "_shared_path", path)
    monkeypatch.setattr(sb, "_gates", {})
    monkeypatch.setattr(webdav, "make_client", lambda **k: real(**{**k, "transport": httpx.MockTransport(dav)}))
    return dav


@pytest.fixture
def storage(server):
    return {"backend": "webdav", "index_enabled": False, "webdav": {"base_url": "https://qa-cloud.invalid" + SPACE_HOME, "username": "qa-user",
                                                                    "password": "qa-token", "remote_root": ""}}


def after_a_put(server, monkeypatch, do):
    """`do()` right after the storage has taken a file, before its answer is read."""
    real, seen = Server.__call__, []

    def call(self, request):
        response = real(self, request)
        if request.method == "PUT" and response.status_code < 300 and not seen:
            seen.append(1)
            do(request)
        return response
    monkeypatch.setattr(Server, "__call__", call)
    return seen


@pytest.mark.parametrize("what", ["the gate cannot be written", "the gate cannot even be read", "the answer of the storage is lost"])
def test_a_saved_message_is_never_written_twice_whatever_fails_after_it(diary, server, path, monkeypatch, what):  # noqa: F811
    diary.words("before")
    held = Held(path, what == "the gate cannot be written")

    def fails(request):
        if what.startswith("the answer"):
            raise httpx.ReadError("lost", request=request)
        held.__enter__()
        threading.Timer(1.5, held.__exit__).start()
    seen = after_a_put(server, monkeypatch, fails)
    xid = str(uuid.uuid4())
    said = [diary.words("the lamp by the door", xid)[1] for _ in range(3)]  # he presses Try again, with the same id
    assert seen == [1]
    assert [r.status_code for r in said][1:] == [200, 200] and said[0].status_code in (200, 202), [r.text for r in said]
    assert diary.file().count("the lamp by the door") == 1 and diary.file().count(xid) == 1
    if not what.startswith("the answer"):
        assert said[0].status_code == 200 and said[0].json()["queued"] is False, "it is saved, and that is said"


def test_a_saved_page_is_not_called_failed_and_the_next_save_goes_on(diary, server, path, monkeypatch):  # noqa: F811
    held = Held(path, True)
    after_a_put(server, monkeypatch, lambda _r: (held.__enter__(), threading.Timer(1.5, held.__exit__).start()))
    save = lambda content, version: diary.client.put("/api/file", json={"path": "Entries/2030-01-06.md", "content": content, "version": version})  # noqa: E731
    first = save("his page", None)
    assert first.status_code == 200
    second = save("his page, and more", first.json()["version"])
    assert second.status_code == 200, second.text
