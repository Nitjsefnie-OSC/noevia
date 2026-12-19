#!/bin/bash
# check-diary-legacy.sh [--conf <kit.conf>] [--env <.env>] (#3515): the legacy-owner check of diary-switch.sh (#3483) as a
# stand-alone step, for whatever releases a Diary image (a cutover onto a standalone `-standalone` image, which runs
# `noevia-diary --standalone` whatever DIARY_RUST_STANDALONE says) and for preflight. Counts the legacy (WebDAV) Diary owners
# with lib.sh diary_legacy_owners: accounts whose web workspace has migration.json, or the DIARY_LEGACY_USER_ID account, whose
# Diary tenant has no managed-diary.active marker. The standalone Diary binary refuses to start while the DIARY_LEGACY_USER_ID
# owner is not app-managed (it cannot see the web's migration.json owners; this check does). Note (#3559): this kit
# checks only managed-diary.active (noevia-diary also accepts managed-diary.db with meta.active=1), so any mismatch
# errs on the safe side (over-refusing rather than under-refusing); DIARY_LEGACY_USER_ID is normalised (quotes/CR/spaces).
# Prints `diary_legacy_owners=<count>` (a count, never an id). Exit 0: none (a standalone Diary may be released); 2: some
# (release the hybrid image, or move them to app-managed storage first); 3: unknown (the web users directory or the .env
# cannot be read: never read as "none"); 64: usage or kit.conf error.
set -euo pipefail
HERE=$(cd -- "$(dirname -- "$0")" && pwd)
. "$HERE/lib.sh"
conf=; envf=
while [ $# -gt 0 ]; do
  case "$1" in
    --conf) [ $# -ge 2 ] || { echo "diary_legacy_error=usage" >&2; exit 64; }; conf=$2; shift 2 ;;
    --env) [ $# -ge 2 ] || { echo "diary_legacy_error=usage" >&2; exit 64; }; envf=$2; shift 2 ;;
    *) echo "diary_legacy_error=usage" >&2; exit 64 ;;
  esac
done
kit_conf "${conf:-${KIT_CONF:-$HERE/kit.conf}}" >&2 || exit 64
# APPDATA is required here (no built-in default path).
[ -n "${CONF_APPDATA:-}" ] || { echo "diary_legacy_error=conf_appdata_missing (set APPDATA in kit.conf)" >&2; exit 64; }
A=$CONF_APPDATA
WS=${CONF_WEB_STATE:-$A/state/web}; DS=${CONF_DIARY_STATE:-$A/state/diary}; envf=${envf:-$A/config/.env}
kit_env_readable "$envf" || { echo "diary_legacy_owners=unknown (the .env cannot be read)"; exit 3; }
n=$(diary_legacy_owners "$WS/users" "$DS/users" "$(env_get_norm "$envf" DIARY_LEGACY_USER_ID)") \
  || { echo "diary_legacy_owners=unknown (the web users directory $WS/users cannot be read; set WEB_STATE in kit.conf)"; exit 3; }
echo "diary_legacy_owners=$n"
[ "$n" = 0 ] || exit 2
