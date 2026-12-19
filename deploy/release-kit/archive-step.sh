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
#   * the archive must carry the sentinel file .noevia-bind-id (placed by the owner/operator, never by this script) and
#     something besides it and README.PROTECTED, so a Docker-created empty directory is never taken for the archive;
#   * the mount is written in long syntax with bind.create_host_path: false and its source is
#     ${NOEVIA_ARCHIVE_SOURCE:-<empty-bind>}. deploy/preflight/up.sh sets the variable from an `optional-var` line in
#     bind-guard.conf (written here, idempotently): when the archive later goes missing or loses its sentinel, up.sh starts
#     web WITHOUT the archive (the empty fallback directory is mounted, the feature reads as unavailable), logs loudly and
#     runs BIND_ALERT_CMD. A fresh Compose call that does not go through up.sh (the release kit's `config`, a manual
#     `docker compose up`) does not set the variable: the default is the same empty directory, so `config` resolves and
#     an `up` mounts it. <empty-bind> is the directory install.sh creates beside up.sh (empty, root-owned, 0555); this
#     script refuses to write the override unless it is empty and read-only. REAL LIMIT (M-I): a restart of the EXISTING
#     container (the 04:10 Appdata Backup stop/start, a daemon restart, a reboot) is a plain `docker start` with the mount
#     source the container was created with, the real archive path; with create_host_path: false a missing archive makes
#     that start FAIL and web stays down until someone recreates it through up.sh. Recovery: `archive-step.sh rollback`
#     first (restores the override and recreates web through up.sh), or `up.sh -- -d --no-deps web` (falls back to the
#     empty directory). A missing optional archive therefore never keeps web down only for starts through up.sh;
#     required binds still refuse (bind_source_missing / bind_sentinel_missing);
#   * a failed recreate in apply restores the override and recreates web again; rollback is allowed at any hour, only
#     apply is bound to the release window.
set -euo pipefail
MODE=${1:-}; HERE=$(cd -- "$(dirname -- "$0")" && pwd)
[ ! -f "$HERE/kit.conf" ] || { set -a; source "$HERE/kit.conf"; set +a; }
ARC=${ARCHIVE_DIR:-}
OVR=${ARCHIVE_OVERRIDE:-/boot/config/plugins/compose.manager/projects/Cowork/docker-compose.override.yml}
PROJ=${ARCHIVE_PROJECT_DIR:-$(dirname "$OVR")}
ST=${ARCHIVE_STATE:-/mnt/docker/appdata/cowork/release-prep/archive-step.state}
UP=${ARCHIVE_UP:-/mnt/docker/appdata/cowork/tools/preflight/up.sh}
WEB=${ARCHIVE_WEB_CONTAINER:-cowork-web-1}
GUARD_CONF=${ARCHIVE_GUARD_CONF:-$(dirname "$UP")/bind-guard.conf}
EMPTY=${ARCHIVE_EMPTY_DIR:-$(dirname "$UP")/empty-bind}
SENT=.noevia-bind-id; VARNAME=NOEVIA_ARCHIVE_SOURCE
ANCH='      - ${LLAMACPP_CACHE_DIR}:/cache:ro'; ENVANCH='      LLAMACPP_MODELS_PATH: /models'
fail() { echo "archive_error=$1"; exit "${2:-1}"; }
empty_ok() { # the fallback that stands in for the archive: a real directory, empty, no write bit for anyone
  local m
  [ -d "$EMPTY" ] && [ ! -L "$EMPTY" ] || fail "empty_bind_dir_missing $EMPTY (run deploy/preflight/install.sh; the override falls back to it when up.sh does not set the variable)"
  [ -z "$(ls -A -- "$EMPTY" 2>/dev/null)" ] || fail "empty_bind_dir_not_empty $EMPTY (it would be mounted as the archive)"
  m=$(ls -ld -- "$EMPTY" | cut -c1-10)
  [ "${m:2:1}${m:5:1}${m:8:1}" = --- ] || fail "empty_bind_dir_writable $EMPTY ($m; chmod 0555 it, install.sh does)"
}

[ "$MODE" = rollback ] || { # rollback must work when the archive is already gone: it only removes the mount
  [ -n "$ARC" ] && [ "${ARC#/}" != "$ARC" ] || fail archive_dir_not_set_use_ARCHIVE_DIR_in_kit_conf 64
  [ -d "$ARC" ] || fail "archive_missing $ARC (not creating it; Docker would create it empty)"
  [ -f "$ARC/$SENT" ] || fail "archive_sentinel_missing $ARC/$SENT (not creating it; an operator places it on the real archive)"
  empty_ok
  [ "${ARCHIVE_ALLOW_EMPTY:-0}" = 1 ] || [ -n "$(ls -A "$ARC" 2>/dev/null | grep -vxF -e "$SENT" -e README.PROTECTED || true)" ] || fail "archive_empty $ARC (refusing to mount an empty archive; ARCHIVE_ALLOW_EMPTY=1 for a deliberate first fill)"
}
if [ "$MODE" = apply ] && [ -z "${ARCHIVE_NO_WINDOW:-}" ]; then
  hm=$(date -u +%H%M); { [ "$hm" -ge 0720 ] && [ "$hm" -lt 0930 ]; } || fail release_window_0720_0930Z 64
fi
[ "$(grep -cxF "$ANCH" "$OVR")" = 1 ] && [ "$(grep -cxF "$ENVANCH" "$OVR")" = 1 ] || fail anchor_not_unique
render() {
  awk -v a="$ANCH" -v e="$ENVANCH" -v var="$VARNAME" -v emp="$EMPTY" '{print}
    $0==a{print "      - type: bind";  print "        source: ${" var ":-" emp "}"; print "        target: /archive"; print "        read_only: true"; print "        bind:"; print "          create_host_path: false"}
    $0==e{print "      NOEVIA_MODEL_ARCHIVE_PATH: /archive"}' "$OVR"
}
health() { for _ in $(seq 1 40); do [ "$(docker inspect -f '{{.State.Health.Status}}' "$WEB" 2>/dev/null)" = healthy ] && return 0; sleep 3; done; return 1; }
recreate() { local rc; ( cd "$PROJ" && bash "$UP" -- -d --no-deps web ) 2>&1 | tail -3; rc=${PIPESTATUS[0]}; return "$rc"; }
set_conf() { # idempotent: exactly one optional-var line for the archive, nothing else touched
  local tmp="$GUARD_CONF.new.$$"; mkdir -p "$(dirname "$GUARD_CONF")"
  { grep -v "^optional-var $VARNAME=" "$GUARD_CONF" 2>/dev/null || true; echo "optional-var $VARNAME=$ARC"; } >"$tmp" && mv "$tmp" "$GUARD_CONF"
}
unset_conf() { # the mount is gone: drop its optional-var line so up.sh stops reporting a degraded mount nobody uses
  [ -f "$GUARD_CONF" ] || return 0
  local tmp="$GUARD_CONF.new.$$"; { grep -v "^optional-var $VARNAME=" "$GUARD_CONF" || true; } >"$tmp" && mv "$tmp" "$GUARD_CONF"
}
undo() { cp -p "$B" "$OVR"; unset_conf; recreate >/dev/null 2>&1 || true; rm -f "$ST"; }
case "$MODE" in
dry) echo "DRY override diff:"; diff <(cat "$OVR") <(render) || true
     echo "DRY: bind-guard.conf gets: optional-var $VARNAME=$ARC ($GUARD_CONF); the override falls back to $EMPTY"
     echo "DRY: web-only recreate via up.sh; web restarts=$(docker inspect -f '{{.RestartCount}}' "$WEB")";;
apply) [ ! -e "$ST" ] || fail "already_applied_see_$ST"
     B=$OVR.bak-archive-$(date -u +%Y%m%dT%H%M%SZ); cp -p "$OVR" "$B"; echo "$B" > "$ST"; set_conf; render > "$OVR.new" && mv "$OVR.new" "$OVR"
     if ! recreate; then echo "archive_error=web_recreate_failed: restoring the override"; undo; exit 1; fi
     health || { echo "archive_error=web_not_healthy: rolling back"; undo; exit 1; }
     chk=$(docker exec "$WEB" sh -c 'test -d /archive && test -f /archive/'"$SENT"' && ! touch /archive/.rwtest 2>/dev/null && echo mount_ro_ok; printenv NOEVIA_MODEL_ARCHIVE_PATH') || chk=
     case "$chk" in *mount_ro_ok*) echo "$chk";; *) echo "archive_error=mount_check_failed (read-only archive with its sentinel not seen in web): rolling back"; undo; exit 1;; esac
     echo "archive=applied backup=$B restarts=$(docker inspect -f '{{.RestartCount}}' "$WEB")";;
rollback) [ -f "$ST" ] || fail nothing_to_roll_back; B=$(cat "$ST"); [ -f "$B" ] || fail "backup_missing $B"
     cp -p "$B" "$OVR"; unset_conf; recreate || fail web_recreate_failed_override_restored
     health || fail web_not_healthy_after_rollback_override_restored
     rm -f "$ST"; echo "archive=rolled_back restarts=$(docker inspect -f '{{.RestartCount}}' "$WEB")";;
*) echo "usage: archive-step.sh dry|apply|rollback"; exit 64;;
esac
