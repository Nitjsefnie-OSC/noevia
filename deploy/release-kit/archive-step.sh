#!/bin/bash
# archive-step.sh dry|apply|rollback: mount the model archive READ-ONLY into the web container as /archive and point
# NOEVIA_MODEL_ARCHIVE_PATH at it (Models Library archive section). Web-only recreate through the installed up.sh.
#   dry      print the override diff, change nothing
#   apply    backup + two-line override edit + web-only recreate + checks (rolls back by itself if web is not healthy)
#   rollback restore the pre-edit override and recreate web (the backup name is kept in archive-step.state)
# Config (kit.conf, or the environment): ARCHIVE_DIR = the absolute host path of the archive. No default on purpose.
#
# Incident 2026-12-11 (docs: agents/plans/2026-12-14-INCIDENT-*): the first version of this script had no check that
# the archive existed, and mounted it with Compose's short syntax. When the directory was later deleted, Docker
# created an EMPTY root-owned one at the next web recreate and the loss stayed hidden for days. So now:
#   * the archive must exist, be a directory, and hold at least one entry on dry AND apply (ARCHIVE_ALLOW_EMPTY=1 for a
#     deliberate first fill); a missing or empty source stops the step before the override is touched;
#   * the mount is written in long syntax with bind.create_host_path: false, so Compose itself refuses a missing source;
#   * deploy/preflight/up.sh refuses to start a service whose bind source is missing (bind_source_missing).
set -euo pipefail
MODE=${1:-}; HERE=$(cd -- "$(dirname -- "$0")" && pwd)
[ ! -f "$HERE/kit.conf" ] || { set -a; source "$HERE/kit.conf"; set +a; }
ARC=${ARCHIVE_DIR:-}
OVR=${ARCHIVE_OVERRIDE:-/boot/config/plugins/compose.manager/projects/Cowork/docker-compose.override.yml}
PROJ=${ARCHIVE_PROJECT_DIR:-$(dirname "$OVR")}
ST=${ARCHIVE_STATE:-/mnt/docker/appdata/cowork/release-prep/archive-step.state}
UP=${ARCHIVE_UP:-/mnt/docker/appdata/cowork/tools/preflight/up.sh}
WEB=${ARCHIVE_WEB_CONTAINER:-cowork-web-1}
ANCH='      - ${LLAMACPP_CACHE_DIR}:/cache:ro'; ENVANCH='      LLAMACPP_MODELS_PATH: /models'
fail() { echo "archive_error=$1"; exit "${2:-1}"; }

[ "$MODE" = rollback ] || { # rollback must work when the archive is already gone: it only removes the mount
  [ -n "$ARC" ] && [ "${ARC#/}" != "$ARC" ] || fail archive_dir_not_set_use_ARCHIVE_DIR_in_kit_conf 64
  [ -d "$ARC" ] || fail "archive_missing $ARC (not creating it; Docker would create it empty)"
  [ "${ARCHIVE_ALLOW_EMPTY:-0}" = 1 ] || [ -n "$(ls -A "$ARC" 2>/dev/null)" ] || fail "archive_empty $ARC (refusing to mount an empty archive; ARCHIVE_ALLOW_EMPTY=1 for a deliberate first fill)"
}
if [ "$MODE" != dry ] && [ -z "${ARCHIVE_NO_WINDOW:-}" ]; then
  hm=$(date -u +%H%M); { [ "$hm" -ge 0720 ] && [ "$hm" -lt 0930 ]; } || fail release_window_0720_0930Z 64
fi
[ "$(grep -cxF "$ANCH" "$OVR")" = 1 ] && [ "$(grep -cxF "$ENVANCH" "$OVR")" = 1 ] || fail anchor_not_unique
render() {
  awk -v a="$ANCH" -v e="$ENVANCH" -v arc="$ARC" '{print}
    $0==a{print "      - type: bind"; print "        source: " arc; print "        target: /archive"; print "        read_only: true"; print "        bind:"; print "          create_host_path: false"}
    $0==e{print "      NOEVIA_MODEL_ARCHIVE_PATH: /archive"}' "$OVR"
}
health() { for _ in $(seq 1 40); do [ "$(docker inspect -f '{{.State.Health.Status}}' "$WEB" 2>/dev/null)" = healthy ] && return 0; sleep 3; done; return 1; }
recreate() { ( cd "$PROJ" && bash "$UP" -- -d --no-deps web ) 2>&1 | tail -3; }
case "$MODE" in
dry) echo "DRY override diff:"; diff <(cat "$OVR") <(render) || true
     echo "DRY: web-only recreate via up.sh; web restarts=$(docker inspect -f '{{.RestartCount}}' "$WEB")";;
apply) [ ! -e "$ST" ] || fail "already_applied_see_$ST"
     B=$OVR.bak-archive-$(date -u +%Y%m%dT%H%M%SZ); cp -p "$OVR" "$B"; echo "$B" > "$ST"; render > "$OVR.new" && mv "$OVR.new" "$OVR"
     recreate
     health || { echo "archive_error=web_not_healthy: rolling back"; cp -p "$B" "$OVR"; recreate >/dev/null 2>&1; rm -f "$ST"; exit 1; }
     docker exec "$WEB" sh -c 'test -d /archive && ! touch /archive/.rwtest 2>/dev/null && echo mount_ro_ok; printenv NOEVIA_MODEL_ARCHIVE_PATH'
     echo "archive=applied backup=$B restarts=$(docker inspect -f '{{.RestartCount}}' "$WEB")";;
rollback) [ -f "$ST" ] || fail nothing_to_roll_back; B=$(cat "$ST"); [ -f "$B" ] || fail "backup_missing $B"
     cp -p "$B" "$OVR"; recreate; health && rm -f "$ST" && echo "archive=rolled_back restarts=$(docker inspect -f '{{.RestartCount}}' "$WEB")";;
*) echo "usage: archive-step.sh dry|apply|rollback"; exit 64;;
esac
