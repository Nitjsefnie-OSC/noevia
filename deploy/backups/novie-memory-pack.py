#!/usr/bin/env python3
"""Packs Novie's home into one tar.gz on standard output, for the server's nightly copy. Runs as her own user.

The server's key may start this and nothing else (authorized_keys: restrict,command="python3 .../novie-memory-pack.py --skip ...").
Nobody reads anything: no name and no line is printed, only a fixed word when something fails. Her memory is hers.

    --skip PATH        a folder or file below the home to leave out (repeat)
    --skip-name NAME   every folder with this name, wherever it is (repeat): caches and environments that can be built again

Other drives inside the home are always left out. Name the Mac's folder with --skip as well: when the Mac sleeps, even asking what
that folder is can hang. Databases are copied by SQLite itself, because a plain copy of a live file can be torn.
The last entry, .copy-record, says what must have arrived:
    FILES BYTES DATABASES         then one line for each database: SIZE ./HASH-OF-ITS-NAME
"""
import argparse, hashlib, io, os, shutil, signal, sqlite3, stat, sys, tarfile, tempfile, time
from pathlib import Path

RECORD = ".copy-record"
WORK = ".copy-work-"
HELPERS = ("-wal", "-shm", "-journal")


class Broken(Exception):
    pass


def is_database(path):
    with open(path, "rb") as f:
        return f.read(16) == b"SQLite format 3\0"


def walk(home, skip, names, drive):
    """Every folder, file and link below the home, folders first. Links are kept as links and never followed."""
    todo = [home]
    while todo:
        folder = todo.pop()
        try:
            entries = sorted(os.scandir(folder), key=lambda e: e.name)
        except FileNotFoundError:
            continue  # gone since the list was made
        for e in entries:
            path = Path(e.path)
            if path in skip or (folder == home and e.name.startswith(WORK)):
                continue
            try:
                info = e.stat(follow_symlinks=False)
            except FileNotFoundError:
                continue
            if info.st_dev != drive:
                continue
            if stat.S_ISDIR(info.st_mode):
                if e.name in names:
                    continue
                todo.append(path)
            elif not (stat.S_ISREG(info.st_mode) or stat.S_ISLNK(info.st_mode)):
                continue  # sockets and pipes hold nothing
            yield path


def steady(path):
    """A file's content, read again if it changed meanwhile. The last try counts: a log that never rests is no reason for no copy."""
    for last in (False, False, True):
        with open(path, "rb") as f:
            before = os.fstat(f.fileno())
            data = f.read()
            after = os.fstat(f.fileno())
        if last or (before.st_size, before.st_mtime_ns) == (after.st_size, after.st_mtime_ns) == (len(data), before.st_mtime_ns):
            return data
        time.sleep(0.2)


def database(path, work):
    copy = os.path.join(work, "db")
    source = sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True, timeout=30)
    target = sqlite3.connect(copy)
    try:
        source.backup(target)
        target.execute("pragma journal_mode=delete")
        if target.execute("pragma integrity_check").fetchone()[0] != "ok":
            raise Broken
    finally:
        source.close()
        target.close()
    data = open(copy, "rb")
    os.unlink(copy)  # readable until it is closed
    return data


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--home", default=str(Path.home()))
    a.add_argument("--skip", action="append", default=[])
    a.add_argument("--skip-name", action="append", default=[])
    a = a.parse_args()
    home = Path(a.home)
    skip = {home / s for s in a.skip}
    files = size = 0
    databases = []
    for old in home.glob(WORK + "*"):  # from a run that was killed
        if time.time() - old.stat().st_mtime > 7200:
            shutil.rmtree(old, ignore_errors=True)
    # If anything fails, .copy-record is missing at the end, so half an archive can never pass for a whole one
    with tempfile.TemporaryDirectory(prefix=WORK, dir=home) as work, tarfile.open(fileobj=sys.stdout.buffer, mode="w|gz") as tar:
        for path in walk(home, skip, set(a.skip_name), os.stat(home).st_dev):
            rel = f"./{path.relative_to(home)}"
            helper = next((h for h in HELPERS if path.name.endswith(h)), None)
            try:
                if helper and is_database(path.with_name(path.name[: -len(helper)])):
                    continue  # SQLite merges what is in it
            except OSError:
                pass
            try:
                entry = tar.gettarinfo(path, rel)
                entry.type, entry.linkname = (tarfile.REGTYPE, "") if entry.islnk() else (entry.type, entry.linkname)
                if entry.isdir():
                    tar.addfile(entry)
                    continue
                if entry.issym():
                    data = io.BytesIO()
                elif is_database(path):
                    data = database(path, work)
                    databases.append(f"{data.seek(0, 2)} ./{hashlib.sha256(os.fsencode(rel)).hexdigest()[:16]}")
                else:
                    data = io.BytesIO(steady(path))
            except FileNotFoundError:
                continue
            entry.size = data.seek(0, 2)
            data.seek(0)
            with data:
                tar.addfile(entry, data)
            files += 1
            size += entry.size
        record = "\n".join([f"{files} {size} {len(databases)}", *databases, ""]).encode()
        entry = tarfile.TarInfo(RECORD)
        entry.size = len(record)
        tar.addfile(entry, io.BytesIO(record))


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))  # so the work folder goes too
    try:
        main()
    except Exception as e:  # only its kind: the text could hold a name
        sys.exit(f"pack: {type(e).__name__}")
