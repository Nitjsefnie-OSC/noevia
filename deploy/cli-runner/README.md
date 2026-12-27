# CLI runner (subscription sign-in slice 1)

The `cli-runner` service runs the unmodified official CLIs (`claude`, `agy`, `freebuff`) so each Noevia account can
sign in to its own Claude or Google account from the AI pane. Code: noevia-rs `bins/cli-runner` (contract
`agents/plans/2026-12-04-cli-runner-contract.md`). It is **off by default**: nothing runs unless the stack is started
with `-f compose.cli-runner.yaml --profile cli-runner`, and web serves `/api/cli-providers` only with
`NOEVIA_FEATURE_CLI_SIGN_IN=1`.

## What lives where (contract §13: sign-ins survive every release)

| What | Default path (the production host) | Notes |
|---|---|---|
| Encrypted backing (LUKS2 image, 4 GiB) | `/mnt/docker/appdata/cowork/cli-homes.img` | persistent appdata storage; **not backed up** (see Backup) |
| Its mount point = the homes | `/mnt/docker/appdata/cowork/cli-homes` | bind-mounted into `cli-runner` only (`/homes`), never into web |
| Unlock key (64 random bytes, 0400) | `/mnt/docker/noevia-secrets/cli-homes.key` | root-only directory (0700) on the persistent pool, outside appdata and off the flash, so no backup holds it; never in an image, a compose file or the kit |
| Per-account homes | `/homes/<uid>/{claude,agy,freebuff}` in the volume | uid 20001+, mode 0700, one uid per account (runner's own map: `/homes/.runner/state.json`) |

The runner refuses to start unless `/homes/.noevia-cli-homes` exists: that marker is inside the encrypted file system,
so an unmounted (locked) volume never receives homes in plain text on the array.

## The runner's rights

The runner starts as root to give each account's CLI its own uid. Everything below an account's home it does with that
account's own file rights, so it needs no right over other users' files: `compose.cli-runner.yaml` gives it `SETUID`,
`SETGID`, `CHOWN` and `KILL` only, and it would give up `DAC_OVERRIDE` when it starts. `deploy/tools/candidate-boot.sh`
starts it with the same four. A runner pinned before 5dfcdffb needs `DAC_OVERRIDE` back in the compose file: going back
to one, put it back in the same step.

Web signs every request to the runner for that one request, for at most a minute and one use. A runner built from this
version needs a web of at least the same version: release web first, then bump the runner. (A newer web works with an
older runner.)

A sign-in may take 10 minutes. `agy` and `codex` run one process at a time for all accounts, so once another account
waits for the slot, a sign-in ends after 3.

## Release gate

The live rows that must pass before the sign-in flag is switched on, and the
known limits, are in [RELEASE-GATE.md](RELEASE-GATE.md).

## Operations (as root on the host)

```
bash deploy/cli-runner/cli-homes.sh create   # once: key, image, file system, marker (refuses if either exists)
bash deploy/cli-runner/release-hooks.sh start   # unlock + mount, then start cli-runner
bash deploy/cli-runner/release-hooks.sh stop    # stop cli-runner, then unmount + lock
bash deploy/cli-runner/cli-homes.sh status
```

### Rolling the runner

1. Web first, at least as new as the runner (see "The runner's rights").
2. The proxy beside it: `bash deploy/cli-runner/check-cli-egress.sh <the cli-egress image>` must say `ok`. The runner
   writes exact-host rules (`=host`) into the grants; a proxy older than 15ca67ac does not read them, and every request of
   all three programs is refused. If it refuses, roll `cli-egress` first. A roll script runs this check before it changes
   anything and stops when it fails.
3. The runner's image, then `release-hooks.sh stop` and `start`.
4. Back to a runner that still writes plain hosts: the newer proxy reads those too, so it can stay.

A web release (cutover, rollback) recreates `web` only. `cli-runner` and the homes are not touched, so nobody is
signed out. Recreating `cli-runner` itself (a runner image bump) keeps every sign-in too: the homes and the runner's
state live on the volume, not in the container. The release kit refuses any step that would delete, recreate, move or
chown the image, the mount point or the key, or remove Compose volumes (`deploy/release-kit/check-cli-homes.sh`, run by
every kit step through `kit_conf`; the cutover runs `scan` on itself and `snapshot`/`verify` around its recreate).

## Unlock after a host reboot: unattended

Unraid starts the Compose project when the array starts. `array-hooks.sh` hooks the homes into the array's own events
(no plugin needed), the same way as the host's other emhttp event hooks. emhttp waits for every event script, so every
step is bounded and every failure also raises an Unraid notification (the log is in RAM):

- `array-hooks.sh install` writes `/usr/local/emhttp/plugins/noevia-cli/event/{started,stopping_docker,unmounting_disks}`
  and the executable backup entry `/usr/local/emhttp/plugins/noevia-cli/backup-prerun`. Call it from `/boot/config/go`
  (before `emhttp` starts), because `/usr/local` is rebuilt at every boot.
- **started:** runs in the background (the array start never waits on it); waits for Docker (at most 120 s), then
  `release-hooks.sh start`, logged to `/var/log/noevia-cli-hooks.log`.
- **stopping_docker:** `release-hooks.sh stop`, at most 150 s. If it fails or hangs: `docker stop -t 10` of the two
  containers, then `cli-homes.sh close` again, so the open LUKS loop file never keeps the array from stopping.
- **unmounting_disks:** last chance: if the homes are still open, close them.
- **backup-prerun:** Appdata Backup's pre-run script (`preRunScript` names it). The plugin skips a script that is not
  executable (nothing on the vfat flash is) and ignores its exit code, so this entry runs `backup-prerun.sh` and, when
  that refuses, makes sure the homes are closed before it returns, and notifies.
- Settings live in `array-hooks.conf` next to it (`CLI_RUNNER_COMPOSE=`, `CLI_RUNNER_PROJECT_DIR=`; the last line
  wins), read, never sourced.
- Root runs these at every array start and stop and before every backup, so they refuse unless their directory, every
  script and the settings are root-owned, not symlinks and not group- or world-writable, and no path holds a quote.
  Keep them on the flash (`/boot/config/noevia-cli`, root-only), never in a path a container maps.
- A Docker-only restart (Settings → Docker) probably fires none of these events: the homes then simply stay open
  (checked by the release-gate row R-ARRAY).

The key is on the persistent pool, readable by root at array start, so no person is needed. Until the script has run,
`cli-runner` restarts and refuses to start (no marker); web's rows read "Unavailable". The trade-off, plainly: the key
and the image are on the same machine. Encryption protects **backups and removed array disks**; it does not protect
against someone with the whole server (flash and disks) or root on the running host — the same limit every Noevia
secret has today.

## Backup (Appdata Backup, 04:10 server time) — SEC-1 K1/K3

Stance: **nothing of the sign-ins is backed up.** No plaintext home, no image, no key. Losing the disk means each
person signs in again (one click and the provider's own page); no backup can ever leak a sign-in.

- The plugin backs up every container's volume mappings, and `cli-runner`'s mapping is the plaintext mount point.
  So `/mnt/docker/appdata/cowork/cli-homes` must be in the plugin's **global exclusions** before the profile ever
  starts.
- The plugin's **extra files** must not contain the mount point, the image or the key (today they include
  `/mnt/docker/appdata/cowork/config`, so nothing of ours may live there).
- The key is not on the flash (`flashBackup` copies all of `/boot`, and Unraid Connect may copy it off the host)
  and not in the `appdata` share.
- The key's directory is on a user share (any top-level directory of a pool is one), so the share is not what keeps
  it private: the owner and mode are. `backup-check` refuses unless the directory is root-owned 0700 and the key is
  root:root 0400; file shares then cannot read it, whatever the share settings say. Turn the share's export off as
  well (release prep).
- **Exclusions are matched as the plugin matches them:** the plugin skips a container mapping only when its host path
  is, as text, one of the exclusions with trailing `/` stripped, and nothing else. So the exclusion must be **exactly**
  `/mnt/docker/appdata/cowork/cli-homes` (a trailing `/` is fine). A parent, an alias (`/mnt/user/…`), a padded,
  tabbed, dotted (`/./`, `..`) or doubled (`//`) spelling is refused: the plugin would back the homes up. When a
  `cli-runner` is running, its `/homes` bind source must be that same text. The `extra` schedule's own exclusions are
  checked the same way when `extraGlobalExclusionsOwn` is `yes`.
- **Extra backed-up paths** (`includeFiles` and `extraIncludeFiles`) are compared the other way, conservatively: each is
  canonicalised (`realpath -m`) and compared as an Unraid share (`/mnt/user/S`, `/mnt/cache/S`, `/mnt/diskN/S` or any
  pool's `/mnt/<pool>/S` are all share `S`), so any spelling that reaches the homes, the image, the key or the key's
  directory is refused, and a longer look-alike name (`cli-homes2`) is not.
- The lists are split as the plugin splits them (`\r?\n` or a lone `\r`); blank lines are skipped.
- `cli-homes.sh backup-check` checks all of this from `/boot/config/plugins/appdata.backup/config.json` (read only;
  it prints paths and modes, never the key or other settings). It runs first in `create`, `open`,
  `release-hooks.sh start` and the release kit's `check-cli-homes.sh snapshot`, which all refuse to go on. With no
  Appdata Backup plugin at all, set `CLI_HOMES_NO_APPDATA_BACKUP=1`.
- **Pre-run script:** the plugin's `preRunScript` (and `extraPreRunScript` when `extraScripts` is `own`) must be the
  executable entry `/usr/local/emhttp/plugins/noevia-cli/backup-prerun` that `array-hooks.sh install` writes at every
  boot (the plugin skips a script that is not executable, and nothing on the vfat flash is); `backup-check` refuses
  otherwise. The one other script it accepts is the host's backup guard (`/usr/local/sbin/ops-safety/backup-guard.sh`),
  and only when that guard's settings call the entry (`OPS_NEXT_PRERUN`, given once) and nobody but root can change
  the guard, its directory or its settings. The plugin **ignores the pre-run script's exit code** and backs up anyway, so `backup-prerun.sh`'s only job
  when the check refuses is to make sure nothing of the homes is mounted when it returns: `release-hooks.sh stop`, or,
  if that fails (it does not depend on the caller's working directory), `docker stop` of the two containers by name
  and `cli-homes.sh close`; then it verifies the homes are neither open nor mounted, and alerts when they still are.
  As a last resort it detaches a stuck mount lazily (`umount -l`) and asks for a deferred close of a mapping still
  held (`cryptsetup close --deferred`); a later `open` reuses that mapping, and the removal fires at the next full close.

## Image and pins

`Dockerfile` builds `cli-runner` from an `rs-pins/` snapshot (sha256-checked) and copies the CLIs staged by
`stage-cli-pins.sh` from `pins.env` (each sha256/sha512 checked at staging and again in the build). Nothing is
downloaded at run time; auto-update is off. Empty pins leave a CLI out of the image ("Not installed").
`NOEVIA_RS_REF` pins the `rs/` subtree (`ARG NOEVIA_RS_SUBTREE=rs`) of a main commit of this repo; `assemble-release.sh`
stages it with the other image contexts, and `deploy/tools/stage-rs-pins.sh deploy/cli-runner` stages it by hand.

## Codex turns

A Codex turn needs no sidecar: the runner drives the pinned `codex app-server --stdio` itself, as the account's uid,
one message per process (text in, text out; each message starts fresh). The thread is ephemeral and read-only,
approvals are never granted, tool features are off, and a turn that reports a command, a tool call or a web search is
stopped. `app-server` reads `config.toml` from its home and would start an MCP server named there, so before and after
each turn the runner removes everything in the account's Codex home except the sign-in (`auth.json`) and
`installation_id`. Turns are shown only while `NOEVIA_FEATURE_CLI_TURNS` is on and the runner says it can run them, so
an older runner pin keeps the row hidden.

## Claude turns leave nothing behind

`check-claude-pin.sh` runs the pinned claude through the sidecar's own turn code against a mock, with a made-up sign-in,
and searches the account's home and the shared temporary directories for the question and the answer afterwards: after a
turn that ended well, one with a very long question, one stopped half way and one that failed. Required for every bump of
claude or of the Agent SDK.

## Network (slice 1b)

`cli` is an internal network: no route out. The CLIs reach their providers only through **`cli-egress`**, the egress
proxy (`deploy/egress-proxy`, image `CLI_EGRESS_IMAGE`) on `cli` and its own `cli-out` network:

- At start the runner writes `/run/cli-egress/grants.json` (volume `cli-egress-grants`, root:65532, file 0640 in a
  0750 directory: no account's CLI can read it) with **one grant per CLI**: a random token and that CLI's hosts
  (`bins/cli-runner/src/egress.rs`: claude = `api.anthropic.com`, `claude.ai`, `platform.claude.com`,
  `console.anthropic.com`; agy = `accounts.google.com`, `oauth2.googleapis.com`,
  `daily-cloudcode-pa.googleapis.com`, `antigravity.google`; codex =
  `auth.openai.com`, `chatgpt.com`; freebuff = none, so no egress). Each grant uses `=host` rules for exact host
  matching. The runner reuses the file on restart only
  while its rules match this list, and rewrites it otherwise. Codex starts with analytics and telemetry export off.
- Each CLI is started with its own grant in its proxy URL (`http://cli:<token>@cli-egress:8041`), so claude can reach
  only Anthropic, agy only Google and codex only OpenAI's sign-in and ChatGPT hosts. The proxy refuses any other host (403), any request without a grant (407), and
  any host with a private, loopback, link-local or metadata address. It sees TLS tunnels, never their content.
- The tokens are the runner's own, never anyone's sign-in. The terminal redacts any `//user:secret@` it would show.
- `release-hooks.sh start` recreates `cli-egress` after the runner has written the grants (the proxy reads them once).
- The agy list is checked live in the release gate (row R-AGY-HOSTS): `docker logs cli-egress` names every refused
  host; a missing one is added in `egress.rs` by a reviewed change.
