# archive-integrity

Compares an archive's `MANIFEST.tsv` with the disk and alerts when they disagree. It exists because the 2026-12-11
wipe of a model archive went unnoticed for three and a half days: the archive is only read when someone needs a model,
and Docker re-created the deleted directory empty, so everything still "looked fine".

It runs on a DIFFERENT machine than the archive and only reads it over ssh (`find`, `cat`, `sha256sum`, `test`). It
never writes to the archive host. Python 3 standard library only on the checking machine; nothing but coreutils and
GNU find on the archive host.

## Manifest

`MANIFEST.tsv`, header `path<TAB>size<TAB>sha256`, paths relative to the archive directory (the format the archive
copy tool writes). A change to the archive without a manifest update is reported as a warning (extra files) or a problem
(missing, resized, rehashed).

## What each run checks

| finding | meaning | alert |
|---|---|---|
| `ARCHIVE_DIR_MISSING`, `MANIFEST_MISSING`, `MANIFEST_UNREADABLE`, `MANIFEST_EMPTY` | the directory is gone, or was re-created empty | CRITICAL |
| `FILES_MISSING n of N (x%, y GB)` | manifest files not on disk | CRITICAL |
| `SIZE_MISMATCH` | a file has the wrong size | yes |
| `SHA_MISMATCH` | a sampled file hashes differently (silent corruption or a swapped file) | yes |
| `PROTECTED_MARKER_MISSING` | `README.PROTECTED` is gone from the archive | yes |
| `CANNOT_CHECK` | ssh or listing failed (exit 2): not being able to look is itself an alert | CRITICAL |
| `EXTRA_FILES_NOT_IN_MANIFEST` | files on disk the manifest does not list | warning only |

Every run re-hashes a rotating sample (default 8 files, 64 GiB, oldest-verified first, state in `--state`), so the
whole archive is verified within a bounded number of runs; `--full` hashes everything (do it after a big restore).
The first pick may exceed the byte budget so very large files are still reached.

Alerts are one line in the coordination inbox: `<ISO time> ARCHIVE-INTEGRITY -> Overseer: ARCHIVE ALERT [CRITICAL] (<host>:<dir>): ...`.
An identical problem is repeated at most every `--realert-hours` (6); a different problem alerts at once; recovery
clears the memory. Exit 0 ok, 1 problem, 2 could not check.

## Run

```sh
python3 tools/archive-integrity/archive_integrity.py --host <ssh-target> --ssh-opt=-oHostKeyAlias=<alias> \
  --archive /absolute/archive/dir --inbox /path/to/inbox.md            # one check; omit --inbox to only print
```

## Timer (not installed by this change)

`systemd/archive-integrity.service` + `.timer` run it daily at 05:30 after the host's backup window. Installing it is a
change on the checking machine and waits for an explicit decision:

```sh
mkdir -p ~/archive-integrity ~/.config ~/.config/systemd/user
cp tools/archive-integrity/archive_integrity.py ~/archive-integrity/
cp tools/archive-integrity/archive-integrity.env.example ~/.config/archive-integrity.env   # then edit it; absolute paths only (systemd does not expand %h or $HOME there)
cp tools/archive-integrity/systemd/archive-integrity.* ~/.config/systemd/user/
systemctl --user daemon-reload && systemctl --user enable --now archive-integrity.timer
```

A stalled timer is the quiet failure: look at `last_ok` in the state file (or `systemctl --user list-timers`) from
the Overseer's regular checks.

Tests: `python3 tools/archive-integrity/test_archive_integrity.py` (16; the two ssh tests need GNU find and are
skipped on macOS).
