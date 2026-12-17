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

After the hardening check, `--require-hardened` reads the environment and can only make the start stricter:

- Unprivileged profile with Code on (`NOEVIA_FEATURE_CODE_HARNESS` true/1/yes/on, or `CODE_HARNESS_USER` set with the
  feature not explicitly false/0/no/off): **refused**, with a message that points at `web-code-root.override.yml`.
  Otherwise every Code task would fail on its first chown while web looked healthy.
- Reduced root with Code off: a loud `WARNING` and nothing more. It is not refused because Code can also be switched on
  at run time, so the environment cannot prove it is off, and refusing would take web down for a working configuration.
- Every start logs `profile: run_as=unprivileged|reduced-root code_mode=on|off`.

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
   anyway, give web-init `NOEVIA_WEB_INIT_ALLOW_LEFTOVERS=1` (exactly `1`; default strict) in an override file. Walk cost: 100,000 entries took 0.73 s
   (tmpfs) and a second run 0.13 s; measure the real share first (`time find <state>/web -xdev | wc -l`).
3. web starts as 10001 with a tmpfs `/srv/noevia-home` (64 MiB, mode 0700, owned by 10001) as `HOME`.
4. Check `docker logs <web-init>` for `0 still root-owned`, and `docker logs <web>` for
   `hardening: uid=10001/10001/10001/10001 ... capprm=0000000000000000 ... nonewprivs=1` and
   `profile: run_as=unprivileged code_mode=off`.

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

Nothing else changes: `user` stays root (the default), no `web-init`, no `tmpfs`, no ownership change. It needs an image
that carries the new supervisor (a full build, or an overlay made with this change's `overlay-release.sh`, which now
refuses to cut over to an image that lacks the user or the flag). **The canary must see this exact line in
`docker logs <web>`**: `hardening: uid=0/0/0/0 gid=0/0/0/0 ... capprm=000000000000000b capeff=000000000000000b
capamb=0000000000000000 capbnd=000000000000000b nonewprivs=1`, then `profile: run_as=reduced-root code_mode=on`. An old
supervisor silently ignores `--require-hardened --root b` and starts root with three capabilities unchecked, so a missing
line means the old script is running. Equivalent:
add `-f deploy/examples/web-code-root.override.yml` as a third compose file. Watch the first 30 minutes of `docker logs`
for `EPERM` (a dropped capability: SETUID, SETGID, KILL, NET_BIND_SERVICE, NET_RAW, FSETID, MKNOD, SYS_CHROOT).

**Phase 2, Code off (or after the root helper exists): unprivileged.** First fix the table above (offsite dir and key,
hermes and n8n token files, diary read access, runner socket, llama/models/archive modes). Then add to the same `web:`
block the `user`, `cap_drop`, `security_opt`, `command` and `tmpfs` lines from `compose.yaml`, add the `web-init`
service and the `depends_on: web-init: condition: service_completed_successfully` entry, and run `up -d web`
without `--no-deps`. Keep `web-root.override.yml` beside it for the rollback.

## Canary (owner resumes; not part of this change)

0. Outside the backup window (04:10 server time) and any GPU hold. Back up the live `docker-compose.yml`, the override,
   `.env` and `state/web` (`tar --numeric-owner -cpf`).
1. Read-only inventory: `docker inspect <web> --format '{{json .Mounts}}'`; `find state/web -xdev ! -user 0 -printf
   '%u:%g\n' | sort | uniq -c`; the walk time above; the modes of the files in the table; `docker compose version`.
2. Phase 1 first (it is the production profile while Code is on). Phase 2 only with Code off for the window.
3. Full image at the merge commit; `docker run` dry-run of `web-init` against a copy of the state directory (count,
   time, exit code).
4. Edit the live YAML, `up -d web` (no `--no-deps`); check the logs lines above (Phase 1: the `uid=0/0/0/0` line;
   Phase 2: `web-init` reports `0 still root-owned` and exits 0), `grep -E '^(Uid|Gid|Groups|CapPrm|CapEff|CapAmb|NoNewPrivs)'
   /proc/self/status` in the container, and health.
5. Smoke on the live URL with a synthetic account: sign-in, a chat turn, a project upload and read, a Diary read and
   write, Settings → Models, embedding worker status, a Google Drive or ChatGPT status page, the quota view, the
   off-site backup writing and mirroring, and a Code task end to end (Phase 1). 30 minutes of `EACCES`/`EPERM` watch.
6. Run `up -d` again: `web-init` must report 0 entries. After the next 04:10 backup, check web came back hardened.
7. Rollback trigger: any `EACCES` on a user path, failed health or a broken Code task: add `web-root.override.yml`,
   `up -d web`.
