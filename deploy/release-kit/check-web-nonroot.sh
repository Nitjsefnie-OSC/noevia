#!/bin/bash
# check-web-nonroot.sh [--conf <kit.conf>] [--mode <unprivileged|reduced-root>] [--expected-uid <uid>] [--expected-gid <gid>] <image> [container] (#4317):
# Shared, read-only release-kit & candidate check verifying web's hardening profile:
#   - unprivileged (default):
#     1. Image & container Config.User must match exact `<expected_uid>:<expected_gid>` (default 10001:10001)
#        or `noevia`/`noevia:noevia` verified against image `/etc/passwd` (and `/etc/group`).
#     2. `ps -eo pid=,uid=,ruid=,suid=,gid=,comm=` exempts uid 0 ONLY at PID 1 `docker-init` and requires >=1
#        process running as expected uid:gid.
#   - reduced-root (EXPLICIT opt-in via `--mode reduced-root` or `WEB_HARDENING_MODE=reduced-root` in kit.conf;
#     never a silent fallback — used when Code mode is enabled):
#     1. Image Config.User must still be unprivileged (`10001:10001`).
#     2. Container Config.User must be `0:0` (or `0`), HostConfig.CapDrop must contain `ALL`,
#        HostConfig.CapAdd must be EXACTLY `{CHOWN, DAC_OVERRIDE, FOWNER}`, HostConfig.SecurityOpt must
#        include `no-new-privileges`, and Config.Cmd must include `--require-hardened` and `--root b`.
#     3. `/proc/1/status` inside the container must show `CapEff`, `CapPrm`, `CapBnd` = `000000000000000b`
#        and `NoNewPrivs: 1`.
# Exit 0 on pass, 1 on check failure, 64 on usage/config error. Never prints secrets.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
if [ -f "$HERE/lib.sh" ]; then
  . "$HERE/lib.sh"
fi

conf=""
conf_explicit=0
mode=""
expected_uid=""
expected_gid=""
while [ $# -gt 0 ]; do
  case "$1" in
    --conf) [ $# -ge 2 ] || { echo "web_nonroot_error=usage" >&2; exit 64; }; conf=$2; conf_explicit=1; shift 2 ;;
    --mode) [ $# -ge 2 ] || { echo "web_nonroot_error=usage" >&2; exit 64; }; mode=$2; shift 2 ;;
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

if [ -z "$mode" ]; then
  mode="${CONF_WEB_HARDENING_MODE:-unprivileged}"
fi
case "$mode" in
  unprivileged|reduced-root) ;;
  *) echo "web_nonroot_error=invalid_mode:$mode" >&2; exit 64 ;;
esac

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

# Image default must ALWAYS be unprivileged (even when running a reduced-root Code-mode container).
img_user="$(docker image inspect -f '{{.Config.User}}' "$image" 2>/dev/null)" || {
  echo "web_nonroot_fail=image_inspect_failed" >&2
  exit 1
}
check_user_spec "image" "$img_user" || exit 1

if [ "$mode" = "reduced-root" ]; then
  if [ -z "$container" ]; then
    echo "web_nonroot=ok mode=reduced-root image_user=$img_user"
    exit 0
  fi
  ctr_user="$(docker inspect -f '{{.Config.User}}' "$container" 2>/dev/null)" || {
    echo "web_nonroot_fail=container_inspect_failed" >&2
    exit 1
  }
  ctr_user="${ctr_user%$'\r'}"
  if [ "$ctr_user" != "0:0" ] && [ "$ctr_user" != "0" ]; then
    echo "web_nonroot_fail=reduced_root_user_expected_0_0_got:${ctr_user}" >&2
    exit 1
  fi

  cap_drop="$(docker inspect -f '{{range .HostConfig.CapDrop}}{{.}} {{end}}' "$container" 2>/dev/null)" || {
    echo "web_nonroot_fail=cap_drop_inspect_failed" >&2
    exit 1
  }
  if ! grep -qE '(^|[[:space:]])ALL([[:space:]]|$)' <<<"$cap_drop"; then
    echo "web_nonroot_fail=reduced_root_missing_cap_drop_ALL" >&2
    exit 1
  fi

  cap_add="$(docker inspect -f '{{range .HostConfig.CapAdd}}{{.}} {{end}}' "$container" 2>/dev/null)" || {
    echo "web_nonroot_fail=cap_add_inspect_failed" >&2
    exit 1
  }
  sorted_caps="$(tr ' \t\r' '\n' <<<"$cap_add" | sed -e '/^$/d' -e 's/^CAP_//' | sort -u | paste -sd, -)"
  if [ "$sorted_caps" != "CHOWN,DAC_OVERRIDE,FOWNER" ]; then
    echo "web_nonroot_fail=reduced_root_cap_add_mismatch:${sorted_caps}" >&2
    exit 1
  fi

  sec_opt="$(docker inspect -f '{{range .HostConfig.SecurityOpt}}{{.}} {{end}}' "$container" 2>/dev/null)" || {
    echo "web_nonroot_fail=security_opt_inspect_failed" >&2
    exit 1
  }
  if ! grep -qE '(^|[[:space:]])no-new-privileges([:=]true)?([[:space:]]|$)' <<<"$sec_opt"; then
    echo "web_nonroot_fail=reduced_root_missing_no_new_privileges" >&2
    exit 1
  fi

  ctr_cmd="$(docker inspect -f '{{range .Config.Cmd}}{{.}} {{end}}' "$container" 2>/dev/null)" || {
    echo "web_nonroot_fail=cmd_inspect_failed" >&2
    exit 1
  }
  if ! grep -qE -- '(^|[[:space:]])--require-hardened([[:space:]]|$)' <<<"$ctr_cmd" || ! grep -qE -- '(^|[[:space:]])--root[[:space:]]+b([[:space:]]|$)' <<<"$ctr_cmd"; then
    echo "web_nonroot_fail=reduced_root_missing_require_hardened_root_b" >&2
    exit 1
  fi

  proc_status="$(docker exec "$container" cat /proc/1/status 2>/dev/null)" || {
    echo "web_nonroot_fail=proc1_status_read_failed" >&2
    exit 1
  }
  cap_eff="$(awk '$1=="CapEff:"{print $2; exit}' <<<"$proc_status")"
  cap_prm="$(awk '$1=="CapPrm:"{print $2; exit}' <<<"$proc_status")"
  cap_bnd="$(awk '$1=="CapBnd:"{print $2; exit}' <<<"$proc_status")"
  cap_amb="$(awk '$1=="CapAmb:"{print $2; exit}' <<<"$proc_status")"
  nnp="$(awk '$1=="NoNewPrivs:"{print $2; exit}' <<<"$proc_status")"
  if [ "$cap_eff" != "000000000000000b" ] || [ "$cap_prm" != "000000000000000b" ] || [ "$cap_bnd" != "000000000000000b" ] || [ "$cap_amb" != "0000000000000000" ] || [ "$nnp" != "1" ]; then
    echo "web_nonroot_fail=reduced_root_proc1_status_mismatch:eff=${cap_eff:-}:prm=${cap_prm:-}:bnd=${cap_bnd:-}:amb=${cap_amb:-}:nnp=${nnp:-}" >&2
    exit 1
  fi

  echo "web_nonroot=ok mode=reduced-root cap_eff=$cap_eff image_user=$img_user container=$container"
  exit 0
fi

# Unprivileged mode container checks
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

echo "web_nonroot=ok mode=unprivileged expected_uid=$expected_uid expected_gid=$expected_gid image_user=$img_user${container:+ container=$container}"
