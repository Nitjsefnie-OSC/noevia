#!/usr/bin/env bash
# Release start/stop for the CLI runner profile (run as root on the host, from the Compose project directory).
#
#   release-hooks.sh start   unlock and mount the homes (cli-homes.sh open), start cli-runner, then (re)create
#                            cli-egress once the runner has written its grants (the proxy reads them at start)
#   release-hooks.sh stop    stop cli-egress and cli-runner, then unmount and lock the homes (cli-homes.sh close)
#
# A web release never needs either: it recreates web only, and the homes stay mounted and untouched. Neither step
# deletes, recreates or chowns anything (check-cli-homes.sh scan passes on this file).
# CLI_RUNNER_COMPOSE: the Compose command (default: docker compose -f compose.yaml -f compose.cli-runner.yaml).
set -euo pipefail
here=$(cd -- "$(dirname -- "$0")" && pwd)
read -r -a compose <<<"${CLI_RUNNER_COMPOSE:-docker compose -f compose.yaml -f compose.cli-runner.yaml}"
case "${1:-}" in
  start)
    # SEC-1 K1/K3: no start while a backup could copy the plaintext homes or the key.
    bash "$here/cli-homes.sh" backup-check
    bash "$here/cli-homes.sh" open
    "${compose[@]}" --profile cli-runner up -d --no-deps cli-runner
    # The runner loads or writes /run/cli-egress/grants.json BEFORE it binds its socket, and binds a new socket at every
    # start; the proxy reads the grants once, at its own start. So the proxy is recreated only once the runner's socket
    # is newer than this runner container's start: a grants file left on the volume by the previous runner (T2 #3944 F2)
    # is never mistaken for this one's.
    # (At boot, Docker's restart policy may start cli-egress before any hook, on the grants file on the volume. That is
    # the file the runner itself reuses when it is valid, so it is not stale; a release that changes the host lists
    # always comes through here, and every proxy this hook starts reads grants newer than its runner's start.)
    # Exactly one running cli-runner, and a real start time: an empty id or an empty or zero StartedAt must never
    # become `date -d ""` (today's midnight), which would make this morning's stale socket and grants "fresh" (T2 Q1).
    cid=$("${compose[@]}" --profile cli-runner ps -q cli-runner)
    [ "$(wc -w <<<"$cid")" = 1 ] \
      || { echo "release-hooks: cli-runner is not running (exactly one container expected); cli-egress not started" >&2; exit 1; }
    start_of() {
      local sa
      sa=$("${DOCKER:-docker}" inspect -f '{{.State.StartedAt}}' "$cid" 2>/dev/null) || return 1
      [ -n "$sa" ] && [ "${sa#0001-}" = "$sa" ] || return 1
      date -d "$sa" +%s
    }
    started=$(start_of) || { echo "release-hooks: cannot read cli-runner's start time; cli-egress not started" >&2; exit 1; }
    ok=0
    for _ in $(seq 1 "${CLI_EGRESS_WAIT_S:-30}"); do
      if "${compose[@]}" --profile cli-runner exec -T cli-runner sh -c \
          'test -S /run/noevia-cli/runner.sock && test -s /run/cli-egress/grants.json && [ "$(stat -c %Y /run/noevia-cli/runner.sock)" -ge "$1" ]' \
          fresh "$started"; then
        # Read the start time again: if the runner restarted meanwhile, its own socket must be newer than its new start.
        again=$(start_of) || again=
        if [ "$again" = "$started" ]; then ok=1; break; fi
        [ -n "$again" ] && started=$again
      fi
      sleep 1
    done
    [ "$ok" = 1 ] || { echo "release-hooks: cli-runner did not finish its start (no fresh socket); cli-egress not started" >&2; exit 1; }
    "${compose[@]}" --profile cli-runner up -d --no-deps --force-recreate cli-egress
    ;;
  stop)
    "${compose[@]}" --profile cli-runner stop cli-egress cli-runner
    bash "$here/cli-homes.sh" close
    ;;
  *) echo "usage: release-hooks.sh start|stop" >&2; exit 2 ;;
esac
