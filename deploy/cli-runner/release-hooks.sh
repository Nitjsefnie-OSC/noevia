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
    bash "$here/cli-homes.sh" open
    "${compose[@]}" --profile cli-runner up -d --no-deps cli-runner
    # The runner loads or writes /run/cli-egress/grants.json BEFORE it binds its socket, and binds a new socket at every
    # start; the proxy reads the grants once, at its own start. So the proxy is recreated only once the runner's socket
    # is newer than this runner container's start: a grants file left on the volume by the previous runner (T2 #3944 F2)
    # is never mistaken for this one's.
    cid=$("${compose[@]}" --profile cli-runner ps -q cli-runner)
    started=$(date -d "$("${DOCKER:-docker}" inspect -f '{{.State.StartedAt}}' "$cid" 2>/dev/null)" +%s 2>/dev/null) \
      || { echo "release-hooks: cannot read cli-runner's start time; cli-egress not started" >&2; exit 1; }
    ok=0
    for _ in $(seq 1 "${CLI_EGRESS_WAIT_S:-30}"); do
      if "${compose[@]}" --profile cli-runner exec -T cli-runner sh -c \
          'test -S /run/noevia-cli/runner.sock && test -s /run/cli-egress/grants.json && [ "$(stat -c %Y /run/noevia-cli/runner.sock)" -ge "$1" ]' \
          fresh "$started"; then ok=1; break; fi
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
