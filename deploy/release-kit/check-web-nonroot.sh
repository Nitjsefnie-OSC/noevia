#!/bin/bash
# check-web-nonroot.sh [--conf <kit.conf>] [--expected-uid <uid>] [--expected-gid <gid>] <image> [container] (#4317):
# Shared, read-only release-kit & candidate check verifying that web runs unprivileged (default 10001:10001).
#   1. Image Config.User must match the exact allowlist `<expected_uid>:<expected_gid>` (or `noevia`/`noevia:noevia`
#      ONLY when `/etc/passwd` inside the image maps `noevia` to `<expected_uid>:<expected_gid>`).
#      Rejects empty, 0, root, Root, +0, :10001, 10001:0, 10001:root, whitespace, and extra fields.
#   2. If [container] is given:
#      - Container Config.User must satisfy the same strict allowlist.
#      - Runs `docker exec <container> ps -eo pid=,uid=,ruid=,suid=,gid=,comm=`:
#        * Fails if ps errors, is empty, or has malformed numeric IDs.
#        * Exempts uid/ruid/suid/gid == 0 ONLY for `pid == 1` with `comm == "docker-init"`.
#        * Fails if any other process has uid/ruid/suid/gid == 0 or != expected uid/gid.
#        * Requires at least one process running as expected uid/gid.
# Exit 0 on pass, 1 on check failure, 64 on usage/config error. Never prints secrets.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
if [ -f "$HERE/lib.sh" ]; then
  . "$HERE/lib.sh"
fi

conf=""
conf_explicit=0
expected_uid=""
expected_gid=""
while [ $# -gt 0 ]; do
  case "$1" in
    --conf) [ $# -ge 2 ] || { echo "web_nonroot_error=usage" >&2; exit 64; }; conf=$2; conf_explicit=1; shift 2 ;;
    --expected-uid) [ $# -ge 2 ] || { echo "web_nonroot_error=usage" >&2; exit 64; }; expected_uid=$2; shift 2 ;;
    --expected-gid) [ $# -ge 2 ] || { echo "web_nonroot_error=usage" >&2; exit 64; }; expected_gid=$2; shift 2 ;;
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
  if [ -n "${KIT_CONF:-}" ]; then conf=$KIT_CONF; conf_explicit=1
  elif [ -f "$HERE/kit.conf" ]; then conf=$HERE/kit.conf; fi
fi
if [ "$conf_explicit" = 1 ] && [ ! -f "$conf" ]; then
  echo "web_nonroot_error=conf_missing:$conf" >&2
  exit 64
fi
if [ -n "$conf" ] && [ -f "$conf" ] && declare -F kit_conf >/dev/null 2>&1; then
  kit_conf "$conf" >&2 || exit 1
fi

if [ -z "$expected_uid" ]; then
  expected_uid="${CONF_NOEVIA_WEB_UID:-${NOEVIA_WEB_UID:-10001}}"
fi
if [ -z "$expected_gid" ]; then
  expected_gid="${NOEVIA_WEB_GID:-$expected_uid}"
fi
if [[ ! "$expected_uid" =~ ^[1-9][0-9]*$ ]] || [[ ! "$expected_gid" =~ ^[1-9][0-9]*$ ]]; then
  echo "web_nonroot_error=invalid_expected_uid_gid:${expected_uid}:${expected_gid}" >&2
  exit 64
fi

verify_noevia_passwd_mapping() {
  local check_group="${1:-0}" line="" pname="" px="" puid="" pgid="" rest="" gline="" gname="" gx="" ggid="" grest=""
  line="$(docker run --rm --pull never --network none --entrypoint sh "$image" -c 'getent passwd noevia' 2>/dev/null)" || {
    echo "web_nonroot_fail=passwd_lookup_failed" >&2
    return 1
  }
  line="${line%$'\r'}"
  IFS=: read -r pname px puid pgid rest <<<"$line"
  if [ "$pname" != "noevia" ] || [ "$puid" != "$expected_uid" ] || [ "$pgid" != "$expected_gid" ]; then
    echo "web_nonroot_fail=noevia_passwd_mismatch:${puid:-}:${pgid:-}:expected_${expected_uid}_${expected_gid}" >&2
    return 1
  fi
  if [ "$check_group" = 1 ]; then
    gline="$(docker run --rm --pull never --network none --entrypoint sh "$image" -c 'getent group noevia' 2>/dev/null)" || {
      echo "web_nonroot_fail=group_lookup_failed" >&2
      return 1
    }
    gline="${gline%$'\r'}"
    IFS=: read -r gname gx ggid grest <<<"$gline"
    if [ "$gname" != "noevia" ] || [ "$ggid" != "$expected_gid" ]; then
      echo "web_nonroot_fail=noevia_group_mismatch:${ggid:-}:expected_${expected_gid}" >&2
      return 1
    fi
  fi
  return 0
}

check_user_spec() {
  local label="$1" spec="$2"
  # Strip only trailing CR (command substitution already strips trailing LF). Never collapse internal whitespace.
  spec="${spec%$'\r'}"
  if [ -z "$spec" ]; then
    echo "web_nonroot_fail=${label}_user_empty" >&2
    return 1
  fi
  if [[ "$spec" =~ ^([1-9][0-9]*):([1-9][0-9]*)$ ]]; then
    local uid_part="${BASH_REMATCH[1]}" gid_part="${BASH_REMATCH[2]}"
    if [ "$uid_part" != "$expected_uid" ] || [ "$gid_part" != "$expected_gid" ]; then
      echo "web_nonroot_fail=${label}_user_mismatch:${spec}:expected_${expected_uid}_${expected_gid}" >&2
      return 1
    fi
    return 0
  fi
  if [ "$spec" = "noevia" ]; then
    verify_noevia_passwd_mapping 0 || return 1
    return 0
  fi
  if [ "$spec" = "noevia:noevia" ]; then
    verify_noevia_passwd_mapping 1 || return 1
    return 0
  fi
  echo "web_nonroot_fail=${label}_user_invalid:${spec}" >&2
  return 1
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

  ps_out="$(docker exec "$container" ps -eo pid=,uid=,ruid=,suid=,gid=,comm= 2>/dev/null)" || {
    echo "web_nonroot_fail=ps_exec_failed" >&2
    exit 1
  }
  if [ -z "$(printf '%s' "$ps_out" | tr -d '[:space:]')" ]; then
    echo "web_nonroot_fail=ps_empty" >&2
    exit 1
  fi

  bad_procs=""
  seen_expected=0
  while read -r ppid puid pruid psuid pgid pcomm; do
    [ -z "${ppid:-}" ] && continue
    if [[ ! "$ppid" =~ ^[0-9]+$ ]] || [[ ! "$puid" =~ ^[0-9]+$ ]] || [[ ! "$pruid" =~ ^[0-9]+$ ]] || [[ ! "$psuid" =~ ^[0-9]+$ ]] || [[ ! "$pgid" =~ ^[0-9]+$ ]] || [ -z "${pcomm:-}" ]; then
      echo "web_nonroot_fail=ps_malformed_row" >&2
      exit 1
    fi
    if [ "$((10#$ppid))" -eq 1 ] && [ "$pcomm" = "docker-init" ]; then
      continue
    fi
    if [ "$((10#$puid))" -eq 0 ] || [ "$((10#$pruid))" -eq 0 ] || [ "$((10#$psuid))" -eq 0 ] || [ "$((10#$pgid))" -eq 0 ]; then
      bad_procs="${bad_procs:+$bad_procs,}${pcomm}(pid=${ppid},ids=${puid}/${pruid}/${psuid}/${pgid})"
      continue
    fi
    if [ "$((10#$puid))" -ne "$expected_uid" ] || [ "$((10#$pruid))" -ne "$expected_uid" ] || [ "$((10#$psuid))" -ne "$expected_uid" ] || [ "$((10#$pgid))" -ne "$expected_gid" ]; then
      bad_procs="${bad_procs:+$bad_procs,}${pcomm}(pid=${ppid},unexpected_ids=${puid}/${pruid}/${psuid}/${pgid})"
      continue
    fi
    seen_expected=$((seen_expected + 1))
  done <<<"$ps_out"

  if [ -n "$bad_procs" ]; then
    echo "web_nonroot_fail=disallowed_process:${bad_procs}" >&2
    exit 1
  fi
  if [ "$seen_expected" -lt 1 ]; then
    echo "web_nonroot_fail=no_expected_uid_process" >&2
    exit 1
  fi
fi

echo "web_nonroot=ok expected_uid=$expected_uid expected_gid=$expected_gid image_user=$img_user${container:+ container=$container}"
