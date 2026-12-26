"""One answer of the Diary talk reads its storage once: the same file or folder asked for again comes from the first
reading, and what is needed in any case is fetched side by side where the storage allows it. On a WebDAV storage each of
these requests is a round trip, and the person waits for all of them before the model is even asked. It lives for one
answer and is only read from; nothing of it is kept."""
import copy
import threading
from concurrent.futures import Future
from contextlib import nullcontext

from .read_again import TIME


class OnceRead:
    def __init__(self, backend):
        self._backend, self._lock, self._kept = backend, threading.Lock(), {}
        self._at_once = int(getattr(backend, "concurrent_reads", 0) or 0)  # how many requests the storage takes side by side
        self._turn = threading.BoundedSemaphore(self._at_once) if self._at_once > 1 else nullcontext()

    def __getattr__(self, name):
        return getattr(self._backend, name)

    def _once(self, name, path):
        key = (name, path.strip("/"))
        with self._lock:
            kept = self._kept.get(key)
            mine = kept is None
            if mine:
                kept = self._kept[key] = Future()
        if mine:
            try:
                with self._turn:
                    found = getattr(self._backend, name)(path)
                kept.set_result(found)
            except BaseException as exc:  # noqa: BLE001 - raised below, here and wherever it is waited for
                with self._lock:
                    del self._kept[key]  # the next one asks the storage again
                kept.set_exception(exc)
        return kept.result()

    def get_text(self, path):
        return self._once("get_text", path)

    def list_dir(self, path):
        return list(self._once("list_dir", path))

    def ahead(self, *reads):
        """Start these reads now; whoever needs one waits for it. A failure is told to the one who needs it."""
        if self._at_once <= 1:
            return

        again = TIME.get()

        def quietly(read):
            TIME.set(again)  # one time for all reads of the request
            try:
                read()
            except Exception:  # noqa: BLE001 - asked for again where it is needed
                pass
        for read in reads:
            threading.Thread(target=quietly, args=(read,), name="diary-read-ahead", daemon=True).start()


def reading_once(store, assembler, day):
    """(store, assembler) for one answer, on top of the account's own."""
    from .workspace_files import memory_text

    once, context = copy.copy(store), copy.copy(assembler)
    once.backend = reads = OnceRead(store.backend)
    context.store = once
    folders = [store.entries_prefix, "AI Memory", "memory", "Memory", "context", "Context"]
    reads.ahead(lambda: once.get_day_text(day), lambda: reads.get_text(once.document_path(day)), lambda: memory_text(once),
                lambda: once.get_standing_sections_text(), *(lambda f=f: reads.list_dir(store._join(f)) for f in folders))
    return once, context
