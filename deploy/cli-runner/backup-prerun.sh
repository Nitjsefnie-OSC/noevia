#!/usr/bin/env bash
# Appdata Backup pre-run (T2 F7, #3949 R2-2): the nightly backup is where plaintext homes could leak, so the check runs
# right before it, every night. The plugin runs this from its own working directory and IGNORES its exit code: the
# backup goes ahead whatever this returns. So the only job that counts is that nothing of the homes is mounted when it
# returns, if the check refuses.
#
# - No homes image on this host (the profile was never set up): nothing to protect, exit 0.
# - cli-homes.sh backup-check passes: exit 0, the backup runs as usual.
# - It refuses (an exclusion was edited away, a path moved under a backed-up one, the key re-moded): stop cli-egress and
#   cli-runner and lock the homes (release-hooks.sh stop; if that fails, docker stop by name, then cli-homes.sh close),
#   then verify the homes are neither open nor mounted. Exit 1 when they are locked, 2 (and shout) when they are not.
#   Sign-ins come back with release-hooks.sh start once the settings are fixed.
# Installed hosts run it through array-hooks.sh backup-prerun, which also notifies; CLI_RUNNER_COMPOSE and
# CLI_RUNNER_PROJECT_DIR are passed through to release-hooks.sh.
set -uo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
IMG=${CLI_HOMES_IMG:-/mnt/docker/appdata/cowork/cli-homes.img}
DOCKER=${CLI_HOMES_DOCKER:-${DOCKER:-docker}}
NOTIFY=${CLI_HOOKS_NOTIFY:-/usr/local/emhttp/webGui/scripts/notify}
[ -e "$IMG" ] || { echo "backup-prerun: no CLI homes on this host"; exit 0; }
# Never depend on the caller's working directory (the plugin's own).
cd -- "${CLI_RUNNER_PROJECT_DIR:-/}" 2>/dev/null || cd /
if CLI_HOMES_FROM_PRERUN=1 bash "$here/cli-homes.sh" backup-check; then exit 0; fi
echo "backup-prerun: backup-check refused: stopping cli-runner and locking the CLI homes so no plaintext can be copied" >&2
if ! bash "$here/release-hooks.sh" stop; then
  echo "backup-prerun: release-hooks.sh stop failed: stopping the containers by name, then closing the homes" >&2
  ids=$("$DOCKER" ps -q --filter name=cli-runner --filter name=cli-egress 2>/dev/null)
  # shellcheck disable=SC2086 # one container id per word
  [ -z "$ids" ] || timeout -k 5 60 "$DOCKER" stop -t 10 $ids >/dev/null
  timeout -k 5 60 bash "$here/cli-homes.sh" close || true
fi
# Last resort (T2): a mount that will not let go is detached lazily, so the backup sees an empty directory instead of
# the plaintext. The LUKS mapping may stay open until whatever holds the mount lets go; a person must still look.
detached=0
if bash "$here/cli-homes.sh" status 2>&1 | grep -q 'mounted=yes'; then
  echo "backup-prerun: the homes are still mounted: detaching them (umount -l) so the backup sees an empty directory" >&2
  timeout -k 5 30 "${CLI_HOMES_UMOUNT:-umount}" -l "${CLI_HOMES_MNT:-/mnt/docker/appdata/cowork/cli-homes}" && detached=1
fi
if [ "$detached" = 1 ] && bash "$here/cli-homes.sh" status 2>&1 | grep -q 'open=yes'; then
  # Whatever holds the detached mount also holds the encrypted mapping: ask for it to close as soon as that lets go
  # (non-destructive; the kernel closes it once nothing uses it).
  timeout -k 5 30 "${CLI_HOMES_CRYPTSETUP:-cryptsetup}" close --deferred "${CLI_HOMES_NAME:-noevia-cli-homes}" >/dev/null 2>&1 || true
fi
if [ "$detached" = 1 ] && ! bash "$here/cli-homes.sh" status 2>&1 | grep -q 'mounted=yes'; then
  if bash "$here/cli-homes.sh" status 2>&1 | grep -q 'open=yes'; then
    msg="backup-check refused and the CLI homes would not unmount: they were detached lazily (umount -l), so the backup sees an empty directory, but the encrypted mapping is STILL OPEN (a deferred close is requested); check the host and close it"
  else
    msg="backup-check refused and the CLI homes would not unmount: they were detached lazily (umount -l), so the backup sees an empty directory; check the host and close them"
  fi
  echo "backup-prerun: $msg" >&2
  if [ -x "$NOTIFY" ]; then timeout 10 "$NOTIFY" -e "Noevia CLI homes" -s "CLI homes need attention" -d "$msg" -i alert >/dev/null 2>&1 || true; fi
  exit 2
fi
if bash "$here/cli-homes.sh" status 2>&1 | grep -qE 'open=yes|mounted=yes'; then
  msg="backup-check refused and the CLI homes are STILL OPEN while Appdata Backup runs: stop the backup and close them"
  echo "backup-prerun: $msg" >&2
  if [ -x "$NOTIFY" ]; then timeout 10 "$NOTIFY" -e "Noevia CLI homes" -s "CLI homes need attention" -d "$msg" -i alert >/dev/null 2>&1 || true; fi
  exit 2
fi
exit 1
