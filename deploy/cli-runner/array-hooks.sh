#!/usr/bin/env bash
# Array start/stop hooks for the CLI homes (Unraid emhttp events; run as root on the host).
#
#   array-hooks.sh install       write the event scripts and the backup pre-run entry (call it from /boot/config/go,
#                                before emhttp starts; /usr/local is rebuilt at every boot)
#   array-hooks.sh started       event "started": wait for Docker (bounded), then release-hooks.sh start
#   array-hooks.sh stopping      event "stopping_docker": release-hooks.sh stop, bounded; if it fails or hangs, stop the
#                                two containers with docker and close the homes again
#   array-hooks.sh unmounting    event "unmounting_disks": last chance, close the homes if they are still open
#   array-hooks.sh backup-prerun Appdata Backup's pre-run script: backup-prerun.sh, then make sure the homes are closed
#                                if it refused (the plugin ignores a pre-run script's exit code)
#
# emhttp waits for every event script, so nothing here may block without a bound: each step has a time limit, and
# "started" runs in the background. Every failure is logged and raised as an Unraid notification.
#
# Settings: array-hooks.conf next to this script, KEY=VALUE lines that are read, never sourced (the last one wins):
#   CLI_RUNNER_COMPOSE=<the host's Compose command for the project>
#   CLI_RUNNER_PROJECT_DIR=<the Compose project directory>
#
# Root runs these at every array start and stop and before every backup, so they refuse to run unless this directory,
# every script in it and the settings file are owned by root, are not symlinks, and are not group- or world-writable.
set -uo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
EVENT_DIR=${CLI_HOOKS_EVENT_DIR:-/usr/local/emhttp/plugins/noevia-cli/event}
PRERUN=${CLI_HOOKS_PRERUN:-/usr/local/emhttp/plugins/noevia-cli/backup-prerun}
LOG=${CLI_HOOKS_LOG:-/var/log/noevia-cli-hooks.log}
NOTIFY=${CLI_HOOKS_NOTIFY:-/usr/local/emhttp/webGui/scripts/notify}
ROOT_UID=${CLI_HOMES_ROOT_UID:-0}
DOCKER=${DOCKER:-docker}
STOP_S=${CLI_HOOKS_STOP_TIMEOUT_S:-150}
STEP_S=${CLI_HOOKS_STEP_TIMEOUT_S:-30}
CONF=$here/array-hooks.conf

say() { echo "array-hooks: $(date -u +%Y-%m-%dT%H:%M:%SZ) $*"; }
# A failure a person must act on: logged, and an Unraid notification (the log is in RAM).
alert() {
  say "ALERT: $*" >&2
  if [ -x "$NOTIFY" ]; then
    timeout 10 "$NOTIFY" -e "Noevia CLI homes" -s "CLI homes need attention" -d "$*" -i alert >/dev/null 2>&1 || true
  fi
}
fail() { alert "$*"; exit 1; }

safe() {
  case "$here$EVENT_DIR$PRERUN$LOG" in
    *"'"*|*'"'*|*'\'*|*'$'*|*'`'*) fail "refused: a path holds a quote, a backslash, \$ or a backtick" ;;
  esac
  local p u m
  for p in "$here" "$here/array-hooks.sh" "$here/release-hooks.sh" "$here/cli-homes.sh" "$here/backup-prerun.sh" "$CONF"; do
    [ -e "$p" ] || fail "refused: $p is missing"
    [ -L "$p" ] && fail "refused: $p is a symlink"
    read -r u m < <(stat -c '%u %a' -- "$p") || fail "refused: cannot stat $p"
    [ "$u" = "$ROOT_UID" ] || fail "refused: $p must be owned by root (it is uid $u)"
    (( 8#$m & 8#022 )) && fail "refused: $p must not be group- or world-writable (mode $m)"
  done
  compose_line=$(sed -n 's/^CLI_RUNNER_COMPOSE=//p' "$CONF" | tail -n 1)
  project=$(sed -n 's/^CLI_RUNNER_PROJECT_DIR=//p' "$CONF" | tail -n 1)
  [ -n "$compose_line" ] || fail "refused: CLI_RUNNER_COMPOSE is not set in $CONF"
  [ -n "$project" ] && [ -d "$project" ] || fail "refused: CLI_RUNNER_PROJECT_DIR is not a directory in $CONF"
  read -r -a compose <<<"$compose_line"
  cd -- "$project" || fail "refused: cannot enter $project"
}

hooks() { CLI_RUNNER_COMPOSE=$compose_line timeout -k 5 "$1" bash "$here/release-hooks.sh" "$2"; }
homes_open() { timeout -k 5 "$STEP_S" bash "$here/cli-homes.sh" status 2>&1 | grep -qE 'open=yes|mounted=yes'; }

# release-hooks.sh stop, bounded; if it fails or hangs: docker stop the two containers, then close the homes again.
stop_and_close() {
  hooks "$STOP_S" stop && return 0
  say "release-hooks.sh stop failed or timed out: stopping the containers with docker, then closing the homes"
  local ids
  ids=$(timeout -k 5 "$STEP_S" "${compose[@]}" --profile cli-runner ps -q cli-runner cli-egress 2>/dev/null)
  # shellcheck disable=SC2086 # one container id per word
  [ -z "$ids" ] || timeout -k 5 "$STEP_S" "$DOCKER" stop -t 10 $ids >/dev/null
  timeout -k 5 "$STEP_S" bash "$here/cli-homes.sh" close
}

case "${1:-}" in
  install)
    safe
    install -d -m 0755 "$EVENT_DIR" || fail "cannot create $EVENT_DIR"
    printf '#!/bin/bash\nnohup bash %s started >> %s 2>&1 </dev/null &\n' "'$here/array-hooks.sh'" "'$LOG'" > "$EVENT_DIR/started"
    printf '#!/bin/bash\nbash %s stopping >> %s 2>&1\n' "'$here/array-hooks.sh'" "'$LOG'" > "$EVENT_DIR/stopping_docker"
    printf '#!/bin/bash\nbash %s unmounting >> %s 2>&1\n' "'$here/array-hooks.sh'" "'$LOG'" > "$EVENT_DIR/unmounting_disks"
    # Appdata Backup skips a pre-run script that is not executable, and nothing on /boot (vfat) is: this entry lives
    # in /usr/local (rebuilt from here at every boot) and is what the plugin's preRunScript names.
    printf '#!/bin/bash\nexec bash %s backup-prerun\n' "'$here/array-hooks.sh'" > "$PRERUN"
    chmod 0755 "$EVENT_DIR/started" "$EVENT_DIR/stopping_docker" "$EVENT_DIR/unmounting_disks" "$PRERUN"
    say "installed $EVENT_DIR/{started,stopping_docker,unmounting_disks} and $PRERUN"
    ;;
  started)
    safe
    ok=0
    for _ in $(seq 1 "${CLI_HOOKS_DOCKER_WAIT_S:-120}"); do
      if timeout -k 2 10 "$DOCKER" info >/dev/null 2>&1; then ok=1; break; fi
      sleep 1
    done
    [ "$ok" = 1 ] || fail "Docker did not come up; the CLI homes stay locked (run release-hooks.sh start by hand)"
    say "array started: release-hooks.sh start"
    hooks "${CLI_HOOKS_START_TIMEOUT_S:-300}" start && say "start done" \
      || fail "release-hooks.sh start failed (the runner stays down; sign-ins are kept)"
    ;;
  stopping)
    safe
    say "array stopping: release-hooks.sh stop"
    stop_and_close && say "stop done" \
      || fail "the CLI homes could not be closed before the disks unmount; the array stop may wait on them (cli-homes.sh close)"
    ;;
  unmounting)
    safe
    if homes_open; then
      say "the homes are still open at unmount: closing them"
      timeout -k 5 "$STEP_S" bash "$here/cli-homes.sh" close && say "closed" \
        || fail "the CLI homes are still open at unmount; the array cannot stop until they are closed (cli-homes.sh close)"
    fi
    ;;
  backup-prerun)
    safe
    if CLI_RUNNER_COMPOSE=$compose_line CLI_RUNNER_PROJECT_DIR=$project timeout -k 5 "$STOP_S" bash "$here/backup-prerun.sh"; then exit 0; fi
    # The plugin runs the backup whatever this returns, so the homes must be closed by now.
    if homes_open; then stop_and_close || true; fi
    if homes_open; then
      fail "backup-check refused and the CLI homes are STILL OPEN while Appdata Backup runs: stop the backup and close them"
    fi
    fail "backup-check refused: the CLI homes are locked and cli-runner is stopped; fix the backup settings, then release-hooks.sh start"
    ;;
  *) echo "usage: array-hooks.sh install|started|stopping|unmounting|backup-prerun" >&2; exit 2 ;;
esac
