# Application backup and restore

This guide describes backup coverage and verification. Configure schedules, destinations,
retention, selected services, and recovery receipts in the installation's local operator
runbook, excluded from Git. It is not a record of a running backup job.

## Coverage

- Include application state, configuration, tenant mappings, encryption keys, and the effective
  Compose inputs required to restore the same release. Match each key with the databases and
  provider files it encrypts.
- Coordinate writers before taking a consistent snapshot. Record service shutdown/startup
  dependencies and the expected interruption locally.
- Verify that each configured Diary storage backend is actually covered. A remote corpus is
  not backed up merely because the application's local configuration is included.
- Keep the destination outside application writable roots and file-sharing exports. A backup
  on the same machine is local recovery; it is not an independent off-site copy.

An operator may use a host backup plugin or another qualified mechanism. Inspect the selected
tool's current configuration and logs rather than assuming a historical schedule still runs.
Check archive completeness and writer recovery; a successful process exit is insufficient.

## Restore verification

Restore into a new private directory first and validate extraction paths. Check SQLite integrity,
configuration presence, encryption-key compatibility, and readable restored credentials without
printing their values. Load any required database extensions when checking vector databases.
Never send restored private content to an inference provider for verification.

Use synthetic state to test login, prior entries, continued writes, and stale-write conflicts.
The historical `qa/restore-http.cjs` workflow exercised these behaviors with real web/Diary
processes and a synthetic HTTP provider. A synthetic workflow does not prove a particular
production archive is complete, nor a disaster-site or container-image restore.

Before an authorized live restore, stop writers, preserve displaced state, and reconcile writes
newer than the backup. Preserve tenant boundaries and storage identity markers. An image rollback
does not authorize replacing application databases or a Diary corpus.

## Encrypted backups (noevia#3586)

Every backup file the server writes is encrypted with [age](https://age-encryption.org) to the owner's **public**
post-quantum recipients (`age1pq1…`, at least two). No private key is ever on the server, on a build host or in Git:
reading the backup disk gives nothing. Only the owner, with a key kept offline, can decrypt:
`age -d -i <identity> <file>.age`, then `sha256sum -c checksums.plain.sha256` (or `SHA256SUMS.plain`) in the
decrypted folder.

| File | Role |
|---|---|
| `encrypt-lib.sh` | shared helpers, sourced. The safe-delete rule: a plaintext is removed only when deletion is on (`DELETE=1`) AND every pipeline stage exited 0, the ciphertext was fsynced, its header has exactly one ML-KEM stanza per recipient and a MAC line, its size is exactly what age gives that plaintext, the plaintext did not change while read, and the ciphertext read back from disk (O_DIRECT where possible) hashes to what age wrote. The record goes to the folder's `encrypt.log` before the rename, the rename before any delete. |
| `backup-crypt-prerun.sh` | Appdata Backup **pre-run** hook: records the planned set, repeats open alerts, checks the pinned binary and recipients, catches up small leftovers of earlier sets within a time budget |
| `backup-crypt-container.sh` | **post-container** hook: encrypts each container archive up to `SMALL_MAX` (2 GiB) right after the plugin verified it |
| `backup-crypt-postrun.sh` | **post-run** wrapper: encrypts everything else of the set (big archives, the flash zip, extra files, XML, logs) and leftovers of earlier sets, writes `checksums.plain.sha256`, rewrites the plugin's `checksums.sha256` for the `.age` names, runs the scanner, then `exec`s the existing post-run script with the same arguments, whatever happened |
| `backup-crypt-scan.sh` | read-only tripwire: every entry made since the cut-over holds only valid `.age` files and allow-listed plain records (names, hashes, ids, counts) |
| `backup-crypt-monitor.sh` | cron checks every 15 min: pins, setup, containers that mount the backup disk or the Docker socket, open markers, a sweep that stopped or never ran, the scanner |
| `install-backup-crypt.sh` | `install` (pinned age tarball and binary, recipients, scripts, `crypt.conf` with `DELETE=0`, baseline list, pins, monitor cron, self-test; `--dry-run`), `verify`, `timing`, `uninstall`. It never sets a plugin hook |
| `crypt.conf.example` | the settings, read as `KEY=VALUE` (never sourced) |

Every failure is loud (an Unraid alert-level notification, optionally ntfy, and a marker that is repeated until a person
removes it) and keeps the plaintext. Scripts print and log names, sizes, counts and hashes only, never contents or
environment values, and never run with `set -x`. Deletion stays off until the owner has decrypted a full real set.

The release kit uses the same library (`deploy/release-kit/seal-backup.sh`): a release backup holds `env.sha256` and the
release-key values instead of a copy of the `.env`, its archives and databases as `.age`, and its records plain; a
Diary stop-backup keeps its plain copy (needed for a rollback with no key) on the SSD next to the live data.

Tests: `tests/test-backup-crypt.sh` (synthetic sets, stub notify and borg, throwaway keys in `/dev/shm`; needs age,
`AGE_BIN_DIR`; `AGE_TARBALL` adds the installer cases). `tests/web-restore-harness.sh` proves a real restore of an
encrypted web archive into a scratch container.

## Nightly copy of the Diary

`diary-nightly-copy.sh` copies the owner's Diary notes and the Diary service's own files for that account to the backup drive,
one packed file per part and night, and keeps seven days. Nobody reads anything: it prints, logs and sends only counts, sizes
and fixed words. The copies are not encrypted yet; the folder is open to root only.

- Each copy is compared with its source, byte by byte, before it counts. Databases are copied by SQLite itself while the app runs
  and must pass an integrity check.
- Old copies are deleted only after a good new one, only by the exact names the script makes.
- It refuses, keeps the old copies and alerts when: the notes folder is missing, empty, a link or not the only match; more than
  half of the files or of the text are gone since last time; a database is missing or half as big; the app folder holds a link;
  the backup drive is not mounted or has no room; the settings are missing or misspelt.
- After a real clear-out, delete `last-good-notes`, `last-good-app` or `last-good-novie` in the copy folder once, or it keeps refusing.
- The databases are put together inside the closed copy folder, never in memory. What a killed run leaves there goes with the next one.
- An app that writes to a database many times a second for five minutes on end can make SQLite give up. That is an alert, not a bad copy.

Install (root): put the script and `diary-nightly-copy.conf` (see the example, mode 0600) in one folder that survives a boot, run it
once by hand, then add two cron lines: the copy at 3:30 AM, `--check` at noon. Undo: remove the two lines; the copies stay.

**Novie's home** (third part, only with `NOVIE_HOST` in the settings). The server fetches it over ssh; the engine host gets no way to
reach a copy. There `novie-memory-pack.py` runs as her own user and sends everything as one packed file, links as links, databases
through SQLite. The server unpacks nothing: it checks that the file is whole and holds as much as its record says. Same seven days,
same refusals, same alarm. Install, after the two parts above work:

1. On the server: `ssh-keygen -t ed25519 -N '' -f KEY-FILE`, and one connection by hand to learn the engine host's key.
2. On the engine host, one line in her `~/.ssh/authorized_keys` (the script belongs to root, outside her home):
   `restrict,from="SERVER-ADDRESS",command="python3 /PATH/novie-memory-pack.py --skip MAC-FOLDER --skip .ssh --skip-name '.env*' --skip-name auth.json …" ssh-ed25519 …`
   Leave out: the Mac's folder, programs and caches that can be fetched again, and every key and sign-in (`.ssh`, `.env*`, `auth.json`, `secrets`).
   Keep the quotes and the star: a key change leaves an `.env.bak` behind, and the copy is not encrypted.
   **After a restore those keys are made anew or put back by hand.** When in doubt about a folder, keep it.
3. The `NOVIE_` lines in the settings, then once by hand. Any other command over this key also starts only the packer.
4. After that first run compare two numbers: the files below her memory folder, and the entries below it in the copy (`tar -tzf … | grep -c`,
   no names). A memory folder that is a link or on another drive is not followed, and no alarm says so.

Undo: remove the `NOVIE_` lines and that one key line. A restored database is not in WAL mode until her software opens it again.

Restore into an empty, closed folder: `tar --no-overwrite-dir -xzf notes-DATE.tar.gz -C EMPTY-FOLDER` (without that option the
folder takes over the rights of the original), then put the files back by hand. Never unpack over the live notes.

Tests: `tests/test-diary-nightly-copy.sh` (made-up data; `MUTANTS=1` also breaks the script on purpose). Needs Linux, `sqlite3` and `python3`.

## Restore drill

`restore-drill.sh` is a reproducible restore drill on synthetic data (tests: `tests/test-restore-drill.sh`). It seeds an app-shaped data
set (SQLite task DBs with queued, in-flight and completed tasks plus evidence, an FTS5 index, a workflow export, files with set modes),
backs it up through the real post-run hook (`backup-crypt-postrun.sh`, age to two throwaway recipients, `DELETE=1` in the sandbox),
restores into a fresh empty directory with no network (`unshare -rn`), and checks hashes, modes, owners, SQLite integrity, search hits,
workflow import and task state. It also proves that a restored in-flight external action is held as `needs_reconcile` and never run,
and records the drill RTO and the data-loss window (RPO). `DRILL_FAULT=bitflip|tamper|replay` injects a failure the drill must catch.
It reads no real key, backup or disk. The task-state policy is the drill's own stand-in, so it does not prove the production app
implements it. Run: `AGE_BIN_DIR=<dir with age> bash restore-drill.sh --report <dir>`; needs zstd or Python 3.14+.

### Real-app restore-startup reconcile drill

`restore-real-app.sh` (tests: `tests/test-restore-real-app.sh`) extends the synthetic drill against the real `noevia-server`
binary on loopback ephemeral ports (`NOEVIA_FRONT_ONLY=1`). It seeds a throwaway `UI_DATA_DIR` through the real server
(admin account, sealed provider key, synthetic project, chat transcript, member session, n8n workflow export, and in-flight
agent runs and Code/Browser task journals including tasks that already sent external effects), encrypts through the real
`backup-crypt-postrun.sh` hook with throwaway post-quantum age keys, restores into a fresh directory, starts the real binary
beside a loopback mock inference/external-effect sink, and asserts: startup reconcile holds in-flight tasks/runs as
`interrupted`/`needs_reconcile` with zero replayed external calls, workflows and conversations import, workspace/chat indexes
answer, file modes and RBAC/secret unsealing hold, and `/api/ready` + `/api/health` report healthy. `REAL_FAULT=corrupt|missing_key|replay_external|corrupt_journal`
injects faults that the drill must catch.

## Off-site copies

Store encryption recovery material separately from the encrypted backup. Verify the off-site
copy and restore process independently. Provider selection, account configuration, cost, and
retention are operator decisions; see [the off-site guide](../offsite/README.md).
