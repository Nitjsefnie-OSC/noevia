#!/usr/bin/env bash
# Array start/stop hooks for the CLI homes (Unraid emhttp events; run as root on the host).
#
#   array-hooks.sh install    write the event scripts (call it from /boot/config/go, before emhttp starts)
#   array-hooks.sh started    event "started": wait for Docker (bounded), then release-hooks.sh start
#   array-hooks.sh stopping   event "stopping_docker": release-hooks.sh stop, so the open LUKS loop file under the pool
#                             never keeps the array from stopping
#
# Settings: array-hooks.conf next to this script, KEY=VALUE lines that are read, never sourced:
#   CLI_RUNNER_COMPOSE=<the host's Compose command for the project>
#   CLI_RUNNER_PROJECT_DIR=<the Compose project directory>
#
# These scripts run as root at every array start and stop, so they refuse to run unless this directory, every script
# in it and the settings file are owned by root, are not symlinks, and are not group- or world-writable: a path a
# container or another user could write must never hold a script that root runs at boot.
set -uo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
EVENT_DIR=${CLI_HOOKS_EVENT_DIR:-/usr/local/emhttp/plugins/noevia-cli/event}
LOG=${CLI_HOOKS_LOG:-/var/log/noevia-cli-hooks.log}
ROOT_UID=${CLI_HOMES_ROOT_UID:-0}
DOCKER=${DOCKER:-docker}
CONF=$here/array-hooks.conf

say() { echo "array-hooks: $(date -u +%Y-%m-%dT%H:%M:%SZ) $*"; }
refuse() { say "refused: $*" >&2; exit 1; }

safe() {
  case "$here$EVENT_DIR$LOG" in *"'"*|*'"'*|*'\'*|*'$'*|*'`'*) refuse "a path holds a quote, a backslash, \$ or a backtick" ;; esac
  local p u m
  for p in "$here" "$here/array-hooks.sh" "$here/release-hooks.sh" "$here/cli-homes.sh" "$CONF"; do
    [ -e "$p" ] || refuse "$p is missing"
    [ -L "$p" ] && refuse "$p is a symlink"
    read -r u m < <(stat -c '%u %a' -- "$p") || refuse "cannot stat $p"
    [ "$u" = "$ROOT_UID" ] || refuse "$p must be owned by root (it is uid $u)"
    (( 8#$m & 8#022 )) && refuse "$p must not be group- or world-writable (mode $m)"
  done
  return 0
}

conf() { sed -n "s/^$1=//p" "$CONF" | tail -n 1; }

run_hooks() {
  local compose dir
  compose=$(conf CLI_RUNNER_COMPOSE); dir=$(conf CLI_RUNNER_PROJECT_DIR)
  [ -n "$compose" ] || refuse "CLI_RUNNER_COMPOSE is not set in $CONF"
  [ -n "$dir" ] && [ -d "$dir" ] || refuse "CLI_RUNNER_PROJECT_DIR is not a directory in $CONF"
  cd -- "$dir" || refuse "cannot enter $dir"
  CLI_RUNNER_COMPOSE=$compose bash "$here/release-hooks.sh" "$1"
}

case "${1:-}" in
  install)
    safe
    install -d -m 0755 "$EVENT_DIR" || refuse "cannot create $EVENT_DIR"
    printf '#!/bin/bash\nnohup bash %s started >> %s 2>&1 </dev/null &\n' "'$here/array-hooks.sh'" "'$LOG'" > "$EVENT_DIR/started"
    printf '#!/bin/bash\nbash %s stopping >> %s 2>&1\n' "'$here/array-hooks.sh'" "'$LOG'" > "$EVENT_DIR/stopping_docker"
    chmod 0755 "$EVENT_DIR/started" "$EVENT_DIR/stopping_docker"
    say "installed $EVENT_DIR/started and $EVENT_DIR/stopping_docker"
    ;;
  started)
    safe
    ok=0
    for _ in $(seq 1 "${CLI_HOOKS_DOCKER_WAIT_S:-120}"); do
      if "$DOCKER" info >/dev/null 2>&1; then ok=1; break; fi
      sleep 1
    done
    [ "$ok" = 1 ] || refuse "Docker did not come up; the CLI homes stay locked (run release-hooks.sh start by hand)"
    say "array started: release-hooks.sh start"
    run_hooks start && say "start done" || refuse "release-hooks.sh start failed (the runner stays down; sign-ins are kept)"
    ;;
  stopping)
    safe
    say "array stopping: release-hooks.sh stop"
    run_hooks stop && say "stop done" || refuse "release-hooks.sh stop failed: close the homes by hand (cli-homes.sh close)"
    ;;
  *) echo "usage: array-hooks.sh install|started|stopping" >&2; exit 2 ;;
esac
