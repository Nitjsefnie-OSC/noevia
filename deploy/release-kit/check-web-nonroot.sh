#!/bin/bash
# check-web-nonroot.sh [--conf <kit.conf>] [--expected-uid <uid>] <image> [container] (#4317):
# Read-only release-kit / candidate check verifying that web runs unprivileged (default uid 10001).
#   1. Fails if the image Config.User is empty, 0, 0:*, root, root:*, or does not match expected UID.
#   2. If [container] is given:
#      - Fails if the container Config.User is empty, 0, 0:*, root, root:*, or does not match expected UID.
#      - Runs `docker exec <container> ps -eo uid=,comm=` and fails if ps errors, returns empty output,
#        or shows ANY uid 0 process other than `docker-init`.
# Exit 0 on pass, 1 on check failure, 64 on usage/config error. Never prints secrets.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
if [ -f "$HERE/lib.sh" ]; then
  . "$HERE/lib.sh"
fi

conf=""
expected_uid=""
while [ $# -gt 0 ]; do
  case "$1" in
    --conf) [ $# -ge 2 ] || { echo "web_nonroot_error=usage" >&2; exit 64; }; conf=$2; shift 2 ;;
    --expected-uid) [ $# -ge 2 ] || { echo "web_nonroot_error=usage" >&2; exit 64; }; expected_uid=$2; shift 2 ;;
    --) shift; break ;;
    -*) echo "web_nonroot_error=usage" >&2; exit 64 ;;
    *) break ;;
  esac
done

image="${1:-}"
container="${2:-}"
[ -n "$image" ] || { echo "web_nonroot_error=usage" >&2; exit 64; }
[ $# -le 2 ] || { echo "web_nonroot_error=usage" >&2; exit 64; }

if [ -z "$conf" ]; then
  if [ -n "${KIT_CONF:-}" ]; then conf=$KIT_CONF
  elif [ -f "$HERE/kit.conf" ]; then conf=$HERE/kit.conf; fi
fi
if [ -n "$conf" ] && [ -f "$conf" ] && declare -F kit_conf >/dev/null 2>&1; then
  kit_conf "$conf" >/dev/null || exit 1
fi

if [ -z "$expected_uid" ]; then
  expected_uid="${CONF_NOEVIA_WEB_UID:-${NOEVIA_WEB_UID:-10001}}"
fi
if [[ ! "$expected_uid" =~ ^[1-9][0-9]*$ ]]; then
  echo "web_nonroot_error=invalid_expected_uid:$expected_uid" >&2
  exit 64
fi

check_user_spec() {
  local label="$1" spec="$2" uid_part=""
  spec="$(printf '%s' "$spec" | tr -d '[:space:]')"
  if [ -z "$spec" ]; then
    echo "web_nonroot_fail=${label}_user_empty" >&2
    return 1
  fi
  uid_part="${spec%%:*}"
  case "$uid_part" in
    0|root|ROOT)
      echo "web_nonroot_fail=${label}_user_root:${spec}" >&2
      return 1
      ;;
  esac
  if [[ "$uid_part" =~ ^[0-9]+$ ]] && [ "$((10#$uid_part))" -eq 0 ]; then
    echo "web_nonroot_fail=${label}_user_root:${spec}" >&2
    return 1
  fi
  if [ "$uid_part" != "$expected_uid" ] && [ "$uid_part" != "noevia" ]; then
    echo "web_nonroot_fail=${label}_user_mismatch:${spec}:expected_${expected_uid}" >&2
    return 1
  fi
  return 0
}

img_user="$(docker image inspect -f '{{.Config.User}}' "$image" 2>/dev/null)" || {
  echo "web_nonroot_fail=image_inspect_failed" >&2
  exit 1
}
check_user_spec "image" "$img_user" || exit 1

if [ -n "$container" ]; then
  ctr_user="$(docker inspect -f '{{.Config.User}}' "$container" 2>/dev/null)" || {
    echo "web_nonroot_fail=container_inspect_failed" >&2
    exit 1
  }
  check_user_spec "container" "$ctr_user" || exit 1

  ps_out="$(docker exec "$container" ps -eo uid=,comm= 2>/dev/null)" || {
    echo "web_nonroot_fail=ps_exec_failed" >&2
    exit 1
  }
  if [ -z "$(printf '%s' "$ps_out" | tr -d '[:space:]')" ]; then
    echo "web_nonroot_fail=ps_empty" >&2
    exit 1
  fi

  bad_procs=""
  while read -r puid pcomm; do
    [ -z "${puid:-}" ] && continue
    if [[ ! "$puid" =~ ^[0-9]+$ ]]; then
      echo "web_nonroot_fail=ps_malformed_uid" >&2
      exit 1
    fi
    if [ "$((10#$puid))" -eq 0 ] && [ "${pcomm:-}" != "docker-init" ]; then
      bad_procs="${bad_procs:+$bad_procs,}${pcomm:-unknown}"
    fi
  done <<<"$ps_out"

  if [ -n "$bad_procs" ]; then
    echo "web_nonroot_fail=root_process_detected:${bad_procs}" >&2
    exit 1
  fi
fi

echo "web_nonroot=ok expected_uid=$expected_uid image_user=$img_user${container:+ container=$container}"
