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

A web release (cutover, rollback) recreates `web` only. `cli-runner` and the homes are not touched, so nobody is
signed out. Recreating `cli-runner` itself (a runner image bump) keeps every sign-in too: the homes and the runner's
state live on the volume, not in the container. The release kit refuses any step that would delete, recreate, move or
chown the image, the mount point or the key, or remove Compose volumes (`deploy/release-kit/check-cli-homes.sh`, run by
every kit step through `kit_conf`; the cutover runs `scan` on itself and `snapshot`/`verify` around its recreate).

## Unlock after a host reboot: unattended

Unraid starts the Compose project when the array starts. Add one Unraid **User Scripts** entry, schedule **At Startup
of Array**:

```
#!/bin/bash
bash /mnt/docker/appdata/cowork/tools/cli-runner/release-hooks.sh start
```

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

## Network

`cli` is an internal network: no route out. The CLIs reach their providers only through `CLI_RUNNER_HTTPS_PROXY`
(the egress proxy with a static per-CLI host allowlist, plan §E3), which this slice does not configure; with it unset,
sign-in cannot reach Anthropic or Google. Turning the profile on for real needs that egress row first.
