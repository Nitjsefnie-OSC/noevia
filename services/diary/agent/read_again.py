"""A read that the storage could not answer just now is asked again: a server still works on an upload (425), a file is
locked, a gateway or a connection fails for a moment. All reads of one request share one short time for that, however many
files it needs; it begins with the first failure. Nothing is ever written again here. Without such a time (background work,
which comes back by itself) a read is asked once."""
import threading
import time
from contextvars import ContextVar

import httpx

from .storage_backoff import StorageBackoff, parse_retry_after

SECONDS = 2.0
_AGAIN = frozenset({423, 425, 502, 503, 504})


class _Time:
    def __init__(self, seconds):
        self._lock, self._seconds, self._until = threading.Lock(), seconds, None

    def left(self) -> float:
        with self._lock:
            now = time.monotonic()
            if self._until is None:
                self._until = now + self._seconds
            return self._until - now


TIME: ContextVar = ContextVar("read_again", default=None)


def begin() -> None:
    """This request's own time, for the context it runs in."""
    TIME.set(_Time(SECONDS))


def _pause(exc, usual, gate):
    """Seconds until it may be asked again, or None: never. A refused login never is."""
    status = exc.response.status_code if isinstance(exc, httpx.HTTPStatusError) else None
    if status == 429 or isinstance(exc, StorageBackoff):
        kind, closed = gate.state()  # it knows how long the storage wants to be left alone
        return None if kind == "login" else max(usual, closed + 0.01)
    if status in _AGAIN:
        wanted = exc.response.headers.get("Retry-After")
        return max(usual, parse_retry_after(wanted)) if wanted else usual
    if isinstance(exc, (httpx.NetworkError, httpx.RemoteProtocolError)):
        return usual
    return None


def reading(ask, gate):
    usual = 0.1
    while True:
        try:
            return ask()
        except (httpx.HTTPStatusError, httpx.TransportError, StorageBackoff) as exc:
            time_ = TIME.get()
            pause = _pause(exc, usual, gate) if time_ is not None else None
            if pause is None or pause >= time_.left():
                raise
        time.sleep(pause)
        usual = min(usual * 2, 0.5)
