"""One known state the live checks must recognise: while any account's Diary key is locked, the app refuses callers it
cannot bind to an account with a fixed 403 instead of 401. That is still a refusal. It counts only when the caller of the
check says a lock exists on the server (NOEVIA_DIARY_LOCKED=1, set from the number of lock files) and the answer is
exactly this text; any other 403, and every 2xx, stays a failure."""
import json
import os

REFUSAL = {"code": "diary_tainted_external_refused", "error": "diary_tainted_external_refused"}


def refused_by_lock(status, text):
    if os.environ.get("NOEVIA_DIARY_LOCKED") != "1" or status != 403:
        return False
    try:
        hit = json.loads(text) == REFUSAL
    except ValueError:
        return False
    if hit:
        print("NOTE: refused by the Diary lock (403), counted as signed-out refusal")
    return hit
