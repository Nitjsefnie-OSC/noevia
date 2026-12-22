#!/usr/bin/env python3
"""Rewrites a Diary lock file (hermes-diary-tainted.json) from version 4 to version 3.

  diary-lock-v4-to-v3.py <file> ...

A build from before per-token locks reads version 4 as corrupt and then refuses external calls for
every account. Run this with the web container stopped, right before starting such a build.

No lock is dropped: any active token, session or account lock becomes one whole-account lock with
the latest clear time. The file holds times and ids, never Diary text; nothing of it is printed.
The original stays beside it as <file>.v4. A version 3 file is left as it is.
"""
import json
import os
import sys


def v3_of(doc: dict) -> dict:
    account = doc["accountTaint"]
    locks = [account, *doc["tokens"].values(), *doc["sessionLineages"].values()]
    active = [r for r in locks if r["tainted"]]
    if doc["version"] != 4 or any(type(r["tainted"]) is not bool for r in locks):
        raise ValueError("not a version 4 lock file")
    seen = active or [r for r in locks if r["lastReadAtMs"] > 0]
    first = min((r["firstTaintedAtMs"] for r in seen), default=1)
    last = max((r["lastReadAtMs"] for r in seen), default=1)
    floor = max((r["minClearAtMs"] for r in seen), default=1)
    if not 0 < first <= last <= floor:
        raise ValueError("impossible times")
    cleared = max((r["clearedAtMs"] or 0 for r in locks), default=0) or None
    return {
        "version": 3,
        "taint": {
            "tainted": bool(active),
            "firstTaintedAtMs": first,
            "lastReadAtMs": last,
            "minClearAtMs": floor,
            "lastGrantId": None,
            "lastTokenId": None,
            "clearedAtMs": None if active else cleared,
        },
    }


def convert(path: str) -> str:
    st = os.lstat(path)
    if not os.path.isfile(path) or os.path.islink(path):
        raise ValueError("not a regular file")
    with open(path, encoding="utf-8") as f:
        doc = json.load(f)
    if doc.get("version") == 3:
        return "already version 3"
    out = v3_of(doc)
    tmp = path + ".v3.tmp"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0), 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2)
        f.flush()
        os.fsync(f.fileno())
    if os.geteuid() == 0:
        os.chown(tmp, st.st_uid, st.st_gid)
    os.link(path, path + ".v4")
    os.replace(tmp, path)
    return "locked" if out["taint"]["tainted"] else "not locked"


def main(paths: list) -> int:
    if not paths:
        print("usage: diary-lock-v4-to-v3.py <file> ...", file=sys.stderr)
        return 64
    bad = 0
    for i, path in enumerate(paths, 1):
        try:
            print(f"diary_lock_v3 file={i} {convert(path)}")
        except (OSError, ValueError, KeyError, TypeError) as e:
            bad = 1
            print(f"diary_lock_v3 file={i} REFUSED {type(e).__name__}")
    return bad


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
