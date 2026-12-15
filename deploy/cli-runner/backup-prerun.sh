#!/usr/bin/env bash
# Appdata Backup pre-run script (T2 F7): the nightly backup is where plaintext homes could leak, so the check runs
# there too, every night. Set it as the plugin's pre-run script (as root on the host).
#
# - No homes image on this host (the profile was never set up): nothing to protect, exit 0.
# - cli-homes.sh backup-check passes: exit 0, the backup runs as usual.
# - It refuses (an exclusion was edited away, a path moved under a backed-up one, the key re-moded): stop cli-runner and
#   cli-egress and lock the homes (release-hooks.sh stop), so the mount point is an empty directory and no plaintext
#   can be copied, then exit 1 so the plugin aborts the backup if it honours a failed pre-run script. Sign-ins come back
#   with release-hooks.sh start once the settings are fixed.
# CLI_RUNNER_COMPOSE is passed through to release-hooks.sh (the host's Compose command for the project).
set -uo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
IMG=${CLI_HOMES_IMG:-/mnt/docker/appdata/cowork/cli-homes.img}
[ -e "$IMG" ] || { echo "backup-prerun: no CLI homes on this host"; exit 0; }
if bash "$here/cli-homes.sh" backup-check; then exit 0; fi
echo "backup-prerun: backup-check refused: stopping cli-runner and locking the CLI homes so no plaintext can be copied" >&2
bash "$here/release-hooks.sh" stop || echo "backup-prerun: release-hooks.sh stop failed: check the homes by hand" >&2
exit 1
