# CLI runner (subscription sign-in slice 1)

The `cli-runner` service runs the unmodified official CLIs (`claude`, `agy`, `freebuff`) so each Noevia account can
sign in to its own Claude or Google account from the AI pane. Code: noevia-rs `bins/cli-runner` (contract
`agents/plans/2026-12-04-cli-runner-contract.md`). It is **off by default**: nothing runs unless the stack is started
with `-f compose.cli-runner.yaml --profile cli-runner`, and web serves `/api/cli-providers` only with
`NOEVIA_FEATURE_CLI_SIGN_IN=1`.

## What lives where (contract §13: sign-ins survive every release)

| What | Default path (the production host) | Notes |
|---|---|---|
| Encrypted backing (LUKS2 image, 4 GiB) | `/mnt/docker/appdata/cowork/cli-homes.img` | persistent appdata storage; the only form that is ever backed up |
| Its mount point = the homes | `/mnt/docker/appdata/cowork/cli-homes` | bind-mounted into `cli-runner` only (`/homes`), never into web |
| Unlock key (64 random bytes, 0400) | `/boot/config/noevia/cli-homes.key` | on the flash, outside the appdata share; never in an image, a compose file or the kit |
| Per-account homes | `/homes/<uid>/{claude,agy,freebuff}` in the volume | uid 20001+, mode 0700, one uid per account (runner's own map: `/homes/.runner/state.json`) |

The runner refuses to start unless `/homes/.noevia-cli-homes` exists: that marker is inside the encrypted file system,
so an unmounted (locked) volume never receives homes in plain text on the array.

## Operations (as root on the host)

```
bash deploy/cli-runner/cli-homes.sh create   # once: key, image, file system, marker (refuses if either exists)
bash deploy/cli-runner/release-hooks.sh start   # unlock + mount, then start cli-runner
bash deploy/cli-runner/release-hooks.sh stop    # stop cli-runner, then unmount + lock
bash deploy/cli-runner/cli-homes.sh status
```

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

The key is on the flash (`/boot`), which is readable at boot, so no person is needed. Until the script has run,
`cli-runner` restarts and refuses to start (no marker); web's rows read "Unavailable". The trade-off, plainly: the key
and the image are on the same machine. Encryption protects **backups and removed array disks**; it does not protect
against someone with the whole server (flash and disks) or root on the running host — the same limit every Noevia
secret has today.

## Backup (Appdata Backup, 04:10 server time)

Stance: **the backup covers the encrypted image only; a plaintext copy of a home is never backed up.**

- Set the Appdata Backup plugin's **pre-run script** to `release-hooks.sh stop` and its **post-run script** to
  `release-hooks.sh start`. During the backup the volume is locked: `cli-homes.img` is copied closed and consistent, and
  the mount point is an empty directory.
- Also add `/mnt/docker/appdata/cowork/cli-homes` (the mount point) to the plugin's **exclusions**, so a failed pre-run
  script still never copies plaintext.
- The key is not under appdata. If the plugin's **flash backup** is turned on, the key lands in that backup too (in its
  own archive): then a backup set holds both, and only the backup destination's own protection remains. Owner decision.

## Image and pins

`Dockerfile` builds `cli-runner` from an `rs-pins/` snapshot (sha256-checked) and copies the CLIs staged by
`stage-cli-pins.sh` from `pins.env` (each sha256/sha512 checked at staging and again in the build). Nothing is
downloaded at run time; auto-update is off. Empty pins leave a CLI out of the image ("Not installed").
`assemble-release.sh` does not stage this context yet: the pin pull request that sets `NOEVIA_RS_REF` to the merged
noevia-rs commit adds `noevia/deploy/cli-runner` to its context list.

## Network (slice 1b)

`cli` is an internal network: no route out. The CLIs reach their providers only through **`cli-egress`**, the egress
proxy (`deploy/egress-proxy`, image `CLI_EGRESS_IMAGE`) on `cli` and its own `cli-out` network:

- At start the runner writes `/run/cli-egress/grants.json` (volume `cli-egress-grants`, root:65532, file 0640 in a
  0750 directory: no account's CLI can read it) with **one grant per CLI**: a random token and that CLI's hosts
  (`bins/cli-runner/src/egress.rs`: claude = `api.anthropic.com`, `claude.ai`, `platform.claude.com`,
  `console.anthropic.com`; agy = `accounts.google.com`, `oauth2.googleapis.com`, `www.googleapis.com`,
  `cloudcode-pa.googleapis.com`, `antigravity.google`; freebuff = none, so no egress). It reuses the file on restart.
- Each CLI is started with its own grant in its proxy URL (`http://cli:<token>@cli-egress:8041`), so claude can reach
  only Anthropic and agy only Google. The proxy refuses any other host (403), any request without a grant (407), and
  any host with a private, loopback, link-local or metadata address. It sees TLS tunnels, never their content.
- The tokens are the runner's own, never anyone's sign-in. The terminal redacts any `//user:secret@` it would show.
- `release-hooks.sh start` recreates `cli-egress` after the runner has written the grants (the proxy reads them once).
- The agy list is checked live in the release gate (row R-AGY-HOSTS): `docker logs cli-egress` names every refused
  host; a missing one is added in `egress.rs` by a reviewed change.
