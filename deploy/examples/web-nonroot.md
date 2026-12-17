# Web runs hardened (#4183)

The web container used to run as root with Docker's default capabilities (14 of them). It now has two hardened
profiles, and `web-supervisor.sh --require-hardened` (web's `command`) refuses to start unless the one that was asked
for is really in force.

| Profile | When | user | capabilities | file |
|---|---|---|---|---|
| **Unprivileged** (the compose default) | Code mode off | `10001:10001` | none | `compose.yaml`, `unraid-compose-manager.yml` |
| **Reduced root** | Code mode on (production today) | `0:0` | CHOWN, DAC_OVERRIDE, FOWNER only | `web-code-root.override.yml` |
| Rollback | any time | `0:0`, Docker defaults | default 14 | `web-root.override.yml` |

All three need Docker Compose 2.24 or newer for the override files (`!reset`, `!override`): run `docker compose version`
on the host first. no-new-privileges is on in both hardened profiles.

## What "hardened" is checked as

From `/proc/self/status`, at start: no real, effective, saved or fs uid 0; no gid 0 and no supplementary group 0;
NoNewPrivs set; and the **permitted, effective, ambient and bounding** capability sets all inside the allowed mask
(default none; `--root b` for the reduced-root profile, which also accepts uid 0 and gid/group 0). The inheritable set
grants nothing by itself and is not checked. A missing or malformed status file refuses the start. Nothing in the
environment changes what is read; the tests source the supervisor's functions and give them a fixture.

## The profile must match Code mode

After the hardening check, `--require-hardened` reads the environment and can only make the start stricter. The app turns
Code on from `NOEVIA_FEATURE_CODE_HARNESS` or, when that is unset, from the **saved admin setting** (Settings → Features),
which the supervisor cannot see. An explicit flag overrides the setting and locks it. So the supervisor reads three
states:

| state | when | source field |
|---|---|---|
| `on` | the flag is true/1/yes/on (trimmed, any case, as the app reads it) | `flag` |
| `on` | the flag is unset and `CODE_HARNESS_ENDPOINT` is set (not blank) | `endpoint` |
| `on` | the flag is unset and `CODE_HARNESS_USER` is set | `user` |
| `off` | the flag is explicitly false/0/no/off | `flag` |
| `unknown` | none of the above: the saved setting may still turn Code on | `unset`, or `flag-unparsed` |

- **Unprivileged profile (uid 10001) needs `off`, that is, `NOEVIA_FEATURE_CODE_HARNESS=false` set explicitly.** `on` is
  refused with a message that names where it was detected (a refusal from `CODE_HARNESS_USER` or `CODE_HARNESS_ENDPOINT`
  alone says so, and says to set the flag to false if Code really is off) and points at `web-code-root.override.yml`.
  `unknown` is refused too, because the saved setting could switch Code on later and every Code task would then fail on
  its first chown while web looked healthy. `compose.yaml` passes the flag with the default `false`, so the unprivileged
  default needs nothing, and someone on that default who wants Code on sets `NOEVIA_FEATURE_CODE_HARNESS=true` in `.env`.
  **Neither override file touches the flag**: a file added after the live one that set it (even to an empty value) would
  replace what the live file says and could switch Code off without a trace, so the overrides inherit whatever the
  earlier files state.
- Reduced root with anything but `on`: a loud `WARNING` and nothing more. It is not refused because Code can also be
  switched on at run time, so refusing would take web down for a working configuration.
- Every start logs `profile: run_as=unprivileged|reduced-root code_mode=on|off|unknown code_mode_source=<source>`.

## Why root stays while Code mode is on

Code mode hands each worktree to the sandbox user (`CODE_HARNESS_USER`: a chown), reads and removes trees that user
owns, and seals `.git` again before web runs git on it (#2529, `core/server/code-workspace.cjs`). The verifier's socket
is root-owned. Docker gives a non-root process **no effective capability even when one is added** (measured on Docker
29.9: `--user 10001 --cap-add CHOWN` leaves `CapEff` 0), so an unprivileged web cannot do any of that.
Running the sandbox as 10001 as well would remove the boundary the seal exists for: a harness that shares web's uid
could plant `core.fsmonitor` or hook settings in a tree and have web run them. So while Code is on web is root with
only CHOWN, DAC_OVERRIDE and FOWNER; SETUID, SETGID, SETPCAP, NET_RAW, NET_BIND_SERVICE, MKNOD, KILL, SYS_CHROOT,
FSETID, SETFCAP and AUDIT_WRITE are gone. DAC_OVERRIDE stays, so in this profile file modes do not separate web from
files other users own (this matters to #4182's mode-based separation).

Later: a small root helper limited to the Code trees (CHOWN, FOWNER, DAC_READ_SEARCH; `openat2` with
RESOLVE_BENEATH and RESOLVE_NO_SYMLINKS under `/workspaces/trees`) would let web run unprivileged with Code on.

## Same uid inside web

With 10001 the front, Node, noevia-server, the workers and any local child all run as one uid. File modes therefore do
not separate them from each other (and `/proc/<pid>/{fd,environ,mem}` of a same-uid process is reachable, subject to
dumpable status and Yama). Separation between those processes needs separate containers per trust domain, or a launcher
that starts as root with SETUID and SETGID, sets per-child uids and then drops everything. Not done here.

## Upgrade (unprivileged profile)

1. Build a **full** image (not an overlay) at the release commit. An overlay release now also copies the release's
   `web-supervisor.sh` and adds the uid 10001 passwd entry, and `overlay-release.sh` runs `web-init` before starting web
   (`--no-deps` would skip it), but a first hardened start is safest from a full build.
   Check: `docker run --rm --entrypoint id <image> noevia` and `grep -c require-hardened /app/web-supervisor.sh`.
2. `web-init` (one-shot, before web) hands root-owned entries in the state directory to 10001: `CHOWN` and
   `DAC_READ_SEARCH` only, no network, read-only root, one mount. It is one `find -xdev -user 0 ... -execdir chown -h`
   pass (nothing is re-resolved from the top at chown time; a link is changed, never followed), idempotent. Entries owned
   by other uids stay as they are. After the walk it counts what root still owns (a count, never names) and **fails when any remain**: a root-owned SQLite
   database or its `-wal`/`-shm` stays readable but not writable, and web would pass its health check and fail on the
   first write. The log line reads `N root-owned entries found, M handed to 10001:10001, L still root-owned`. To continue
   anyway, give web-init `NOEVIA_WEB_INIT_ALLOW_LEFTOVERS=1` (exactly `1`; default strict) in an override file; while it
   is set, web-init logs a `WARNING` on every start, with nothing left over or not. To find what refused, on the host:
   `find <host state dir> -xdev -user 0` (the container log gives counts, never names), and `lsattr -d` on any entry
   that will not change (an immutable or append-only flag, a read-only bind inside the tree, a file system that refuses
   chown). **The state directory must be one filesystem:** the hand-over does not cross a mount (`-xdev`), but web sees
   a mount below it, with whatever root owns there. web-init counts mounts below the directory (from the mount table, a
   count only) and refuses, or warns when the opt-out is set; hand such a mount over on the host instead. Walk cost: 100,000 entries took 0.73 s
   (tmpfs) and a second run 0.13 s; measure the real share first (`time find <state>/web -xdev | wc -l`).
3. web starts as 10001 with a tmpfs `/srv/noevia-home` (64 MiB, mode 0700, owned by 10001) as `HOME`.
4. Check `docker logs <web-init>` for `0 still root-owned`, and `docker logs <web>` for
   `hardening: uid=10001/10001/10001/10001 ... capprm=0000000000000000 ... nonewprivs=1` and
   `profile: run_as=unprivileged code_mode=off code_mode_source=flag`.

## Rollback

Add `-f deploy/examples/web-root.override.yml` and `up -d web`. It returns web to root with Docker's defaults, drops
`--require-hardened`, removes only web's wait for `web-init` (`web-init: !reset null` under `depends_on`, so the start order other compose files add, such as docling, embed and n8n, is kept) and switches `web-init` off (profile), so an image from before
this change (no `--chown-state`) cannot hang the start. Nothing is chowned back: root reads files 10001 owns, and the next
hardened start hands over anything root wrote meanwhile. Roll the image back only together with the compose file (an old
image has no passwd entry for 10001 and ignores `--require-hardened`).

## What still needs root, by service (repo compose and the live project)

The live project is the Cowork project in the Unraid host's Compose Manager (a `docker-compose.yml` and a
`docker-compose.override.yml`; `.env` was not read). Its `web` block mounts and reads more than the repo's. Under the
**unprivileged** profile each of these must be readable (or writable, where marked) by 10001 first, or stays on the reduced
root profile:

| Item (live path or setting) | Needs | As 10001 |
|---|---|---|
| State dir `state/web` → `/app/server/ui-data` | read/write | handed over by `web-init` |
| `/offsite` ← the host's off-site backup directory | **write** (sealed backups), also read by the rclone mirror | breaks until the host dir is owned by 10001 (and the mirror can still read it) |
| `/run/offsite/backup.key` ← the host's `offsite-backup.key` | read | breaks if the file is root 0600; chown 10001, mode 0400 |
| `/backup-src/diary` ← `state/diary` (`:ro`) | read | check that 10001 can traverse and read it (the Diary data's owner and modes were not read here) |
| `/run/hermes/dashboard.token`, `/run/n8n/owner-login.json` (`:ro`) | read | break if root 0600 |
| `cli-run:/run/noevia-cli:ro` (`runner.sock`) | connect | the socket's owner and mode decide; needs group or other access |
| `code-workspaces:/workspaces`, `code-verify-socket` (root 0770), `code-egress` key dir and `CODE_EGRESS_KEY_UID/GID` | root-level | breaks: Code profile (reduced root) |
| Hand-over of worktrees (`CODE_HARNESS_USER`), take-back and seal | CHOWN, FOWNER, DAC_OVERRIDE | breaks: Code profile |
| `/llamacpp-config`, `/models`, `/cache`, `/archive` (`:ro`) | read | fine if other-readable; `models.ini` or its directory 0600/0700 root breaks; `MODELS_INI_WRITER=web` would also need write (default is `model-loader`) |
| Ports 127.0.0.1:8031 (Diary DAV), 8021, 8022, 9021 | bind | fine (above 1024); a `COWORK_DAV_PORT` below 1024 would fail |
| Docker socket | none mounted | nothing |
| `/proc/meminfo`, `/proc/self/fd`, `/sys` GTT counters | read | fine |
| `restart: "on-failure:5"` | | a start that `--require-hardened` refuses is retried five times, then stays down |

Also: an Unraid "New Permissions" or Docker Safe Perms run resets appdata to 99:100 with loose modes; `web-init` then
skips those files (they are not root-owned), which stay readable but world-readable.

## Live compose diff (no live edits were made; the owner applies it)

**Phase 1, Code on, now: reduced root.** In the live `docker-compose.override.yml`, under `services: web:`, add:

```yaml
    cap_drop: [ALL]
    cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]
    security_opt: [no-new-privileges:true]
    command: ["bash", "/app/web-supervisor.sh", "--require-hardened", "--root", "b"]
```

**The flag in the live file.** The preflight list now includes `NOEVIA_FEATURE_CODE_HARNESS`, so `up.sh` warns
(`missing env keys versus the repository`) when the live web block does not state it. While Code is on, state it there as
`NOEVIA_FEATURE_CODE_HARNESS: "true"`. **Never copy the examples' `${NOEVIA_FEATURE_CODE_HARNESS:-false}` line into the
live file**: it locks the saved admin setting out and turns Code off with no error (only the reduced-root supervisor's
`WARNING` would show it). Record the current state first (canary step 1).

Nothing else changes: `user` stays root (the default), no `web-init`, no `tmpfs`, no ownership change. It needs an image
that carries the new supervisor (a full build, or an overlay made with this change's `overlay-release.sh`, which now
refuses to cut over to an image that lacks the user or the flag). **The canary must see this exact line in
`docker logs <web>`**: `hardening: uid=0/0/0/0 gid=0/0/0/0 ... capprm=000000000000000b capeff=000000000000000b
capamb=0000000000000000 capbnd=000000000000000b nonewprivs=1`, then `profile: run_as=reduced-root code_mode=on code_mode_source=flag` (`endpoint` or `user` also count as on, but the
flag is what production should set) and **no** `WARNING: the reduced-root profile` line: if that warning shows, the flag
is not reaching the container's environment. An old
supervisor silently ignores `--require-hardened --root b` and starts root with three capabilities unchecked, so a missing
line means the old script is running. Equivalent:
add `-f deploy/examples/web-code-root.override.yml` as a third compose file. Watch the first 30 minutes of `docker logs`
for `EPERM` (a dropped capability: SETUID, SETGID, KILL, NET_BIND_SERVICE, NET_RAW, FSETID, MKNOD, SYS_CHROOT).

**Phase 2, Code off (or after the root helper exists): unprivileged.** First fix the table above (offsite dir and key,
hermes and n8n token files, diary read access, runner socket, llama/models/archive modes). Then add to the same `web:`
block the `user`, `cap_drop`, `security_opt`, `command` and `tmpfs` lines from `compose.yaml`, add the `web-init`
service and the `depends_on: web-init: condition: service_completed_successfully` entry, and run `up -d web`
without `--no-deps`. Set `NOEVIA_FEATURE_CODE_HARNESS: "false"` explicitly in the same block (the supervisor refuses an
unprivileged start without it). Keep `web-root.override.yml` beside it for the rollback.

## Canary (owner resumes; not part of this change)

0. Outside the backup window (04:10 server time) and any GPU hold. Back up the live `docker-compose.yml`, the override,
   `.env` and `state/web` (`tar --numeric-owner -cpf`).
1. Read-only inventory, **before any change**: the flag as web sees it (`docker exec <web> printenv
   NOEVIA_FEATURE_CODE_HARNESS`, a `true`/`false` or empty, nothing secret), which live file sets it (`grep -n
   NOEVIA_FEATURE_CODE_HARNESS docker-compose.yml docker-compose.override.yml`: key names and the line only), and what
   Settings → Features → Code shows (on or off, and whether it is locked). Then `docker inspect <web> --format '{{json .Mounts}}'`; `find state/web -xdev ! -user 0 -printf
   '%u:%g\n' | sort | uniq -c`; the walk time above; the modes of the files in the table; `docker compose version`.
2. Phase 1 first (it is the production profile while Code is on). Phase 2 only with Code off for the window, and only
   with all of these:
   - `NOEVIA_FEATURE_CODE_HARNESS=false` set explicitly in web's environment (`docker exec <web> printenv
     NOEVIA_FEATURE_CODE_HARNESS` after the start, or in the compose render). Unset is refused: the saved admin setting
     cannot be seen by the supervisor.
   - Settings → Features shows Code off (with the flag false it is locked and cannot turn on, but confirm it).
   - `CODE_HARNESS_ENDPOINT` and `CODE_HARNESS_USER` may stay set; with the flag false they are ignored.
3. **Mandatory before any manual Phase 2 `up -d`:** full image at the merge commit; `docker run` dry-run of `web-init`
   against a copy of the state directory (count, time, exit code, and no mount below it). A web-init that refuses holds
   web down (`condition: service_completed_successfully`), and this run is what finds that before the window.
4. Edit the live YAML, `up -d web` (no `--no-deps`); check the logs lines above (Phase 1: the `uid=0/0/0/0` line;
   Phase 2: `web-init` reports `0 still root-owned` and exits 0, the opt-out is not set, and web logs
   `profile: run_as=unprivileged code_mode=off code_mode_source=flag`), `grep -E '^(Uid|Gid|Groups|CapPrm|CapEff|CapAmb|NoNewPrivs)'
   /proc/self/status` in the container, and health.
5. Smoke on the live URL with a synthetic account: sign-in, a chat turn, a project upload and read, a Diary read and
   write, Settings → Models, embedding worker status, a Google Drive or ChatGPT status page, the quota view, the
   off-site backup writing and mirroring, and a Code task end to end (Phase 1). 30 minutes of `EACCES`/`EPERM` watch.
6. Run `up -d` again: `web-init` must report 0 entries. After the next 04:10 backup, check web came back hardened.
7. Rollback trigger: any `EACCES` on a user path, failed health or a broken Code task: add `web-root.override.yml`,
   `up -d web`.
