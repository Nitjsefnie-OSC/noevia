#!/bin/bash
# prep-web-nonroot.sh <check|apply> [--conf <kit.conf>] [--appdata <dir>] [--compose-dir <dir>] [--offsite <dir>] [--uid <uid>] [--gid <gid>] (#4317):
# Host-side ownership prep and pre-cutover validator for running web as unprivileged uid:gid (default 10001:10001).
#   check: read-only pre-cutover gate; fails (exit 1) if any present prod bind mount or secret cannot be
#          accessed by uid:gid 10001:10001, if /srv/noevia-home tmpfs lacks uid=10001/gid=10001, or if
#          Code mode is enabled without web-code-root.override.yml.
#   apply: idempotently re-owns writable/readable non-Diary host paths to 10001 (never follows symlinks,
#          never reads or modifies Diary contents — only stats metadata on state/diary).
# Exit 0 on pass, 1 on failure, 64 on usage/config error. Never prints secrets.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
if [ -f "$HERE/lib.sh" ]; then
  . "$HERE/lib.sh"
fi

mode="${1:-}"
case "$mode" in
  check|apply) shift ;;
  *) echo "web_nonroot_prep_error=usage" >&2; exit 64 ;;
esac

conf=""
conf_explicit=0
appdata=""
compose_dir=""
offsite_dir=""
want_uid=""
want_gid=""

while [ $# -gt 0 ]; do
  case "$1" in
    --conf) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; conf=$2; conf_explicit=1; shift 2 ;;
    --appdata) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; appdata=$2; shift 2 ;;
    --compose-dir) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; compose_dir=$2; shift 2 ;;
    --offsite) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; offsite_dir=$2; shift 2 ;;
    --uid) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; want_uid=$2; shift 2 ;;
    --gid) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; want_gid=$2; shift 2 ;;
    *) echo "web_nonroot_prep_error=usage" >&2; exit 64 ;;
  esac
done

if [ -z "$conf" ]; then
  if [ -n "${KIT_CONF:-}" ]; then conf=$KIT_CONF; conf_explicit=1
  elif [ -f "$HERE/kit.conf" ]; then conf=$HERE/kit.conf; fi
fi
if [ "$conf_explicit" = 1 ] && [ ! -f "$conf" ]; then
  echo "web_nonroot_prep_error=conf_missing:$conf" >&2
  exit 64
fi
if [ -n "$conf" ] && [ -f "$conf" ] && declare -F kit_conf >/dev/null 2>&1; then
  kc_out=""
  if ! kc_out="$(kit_conf "$conf" 2>&1)"; then
    [ -n "$kc_out" ] && printf '%s\n' "$kc_out" >&2
    exit 1
  fi
fi

[ -n "$want_uid" ] || want_uid="${CONF_NOEVIA_WEB_UID:-${NOEVIA_WEB_UID:-10001}}"
[ -n "$want_gid" ] || want_gid="${NOEVIA_WEB_GID:-$want_uid}"
if [[ ! "$want_uid" =~ ^[1-9][0-9]*$ ]] || [[ ! "$want_gid" =~ ^[1-9][0-9]*$ ]]; then
  echo "web_nonroot_prep_error=invalid_uid_gid:${want_uid}:${want_gid}" >&2
  exit 64
fi

[ -n "$appdata" ] || appdata="${CONF_APPDATA:-/mnt/docker/appdata/cowork}"
[ -n "$compose_dir" ] || compose_dir="${CONF_COMPOSE_DIR:-/boot/config/plugins/compose.manager/projects/Cowork}"
[ -n "$offsite_dir" ] || offsite_dir="$appdata/offsite"

FAILS=0
fail_item() {
  echo "web_nonroot_prep_fail=$1" >&2
  FAILS=$((FAILS + 1))
}

stat_ugm() {
  # prints "<uid> <gid> <octal_perm_4digits>" without following symlinks
  stat -c '%u %g %04a' "$1" 2>/dev/null
}

# Check if uid:gid can read a regular file without world-accessible bits (0o007 == 0).
check_secret_file() {
  local label="$1" path="$2" require_owner_zero="${3:-0}"
  [ -e "$path" ] || [ -L "$path" ] || return 0
  if [ -L "$path" ] || [ ! -f "$path" ]; then
    fail_item "${label}:not_regular_file"
    return 0
  fi
  if [ "$mode" = apply ]; then
    if [ "$require_owner_zero" = 1 ]; then
      chown -h "0:${want_gid}" "$path" && chmod 0640 "$path" || { fail_item "${label}:chown_failed"; return 0; }
    else
      chown -h "0:${want_gid}" "$path" && chmod 0440 "$path" || { fail_item "${label}:chown_failed"; return 0; }
    fi
  fi
  local u g m perm world grp usr
  read -r u g m < <(stat_ugm "$path") || { fail_item "${label}:stat_failed"; return 0; }
  perm=$((8#$m))
  world=$((perm & 0007))
  grp=$(((perm >> 3) & 0007))
  usr=$(((perm >> 6) & 0007))
  if [ "$world" -ne 0 ]; then
    fail_item "${label}:world_accessible_mode_${m}"
    return 0
  fi
  if [ "$require_owner_zero" = 1 ]; then
    if [ "$u" != "0" ] || [ "$g" != "$want_gid" ] || [ $((grp & 4)) -eq 0 ]; then
      fail_item "${label}:expected_0_${want_gid}_0640_or_0440_got_${u}_${g}_${m}"
    fi
    return 0
  fi
  if { [ "$u" = "$want_uid" ] && [ $((usr & 4)) -ne 0 ]; } || { [ "$g" = "$want_gid" ] && [ $((grp & 4)) -ne 0 ]; }; then
    return 0
  fi
  fail_item "${label}:unreadable_by_${want_uid}_${want_gid}_got_${u}_${g}_${m}"
}

check_writable_dir() {
  local label="$1" path="$2"
  [ -e "$path" ] || [ -L "$path" ] || return 0
  if [ -L "$path" ] || [ ! -d "$path" ]; then
    fail_item "${label}:not_directory"
    return 0
  fi
  if [ "$mode" = apply ]; then
    chown -h "${want_uid}:${want_gid}" "$path" || { fail_item "${label}:chown_failed"; return 0; }
  fi
  local u g m perm usr grp
  read -r u g m < <(stat_ugm "$path") || { fail_item "${label}:stat_failed"; return 0; }
  perm=$((8#$m))
  usr=$(((perm >> 6) & 0007))
  grp=$(((perm >> 3) & 0007))
  if { [ "$u" = "$want_uid" ] && [ $((usr & 7)) -eq 7 ]; } || { [ "$g" = "$want_gid" ] && [ $((grp & 7)) -eq 7 ]; }; then
    return 0
  fi
  fail_item "${label}:not_writable_by_${want_uid}_${want_gid}_got_${u}_${g}_${m}"
}

# 1. Code mode check (if NOEVIA_FEATURE_CODE_HARNESS=true|1 in .env, web-code-root.override.yml is required)
env_file="$appdata/config/.env"
code_on=0
if [ -f "$env_file" ]; then
  raw_code="$(awk -F= '/^[[:space:]]*NOEVIA_FEATURE_CODE_HARNESS=/{v=$2} END{print v}' "$env_file" | tr -d '[:space:]"\x27\r')"
  case "$raw_code" in
    true|1|TRUE|yes) code_on=1 ;;
  esac
fi

compose_files=()
for cf in "$compose_dir/docker-compose.yml" "$compose_dir/docker-compose.override.yml"; do
  [ -f "$cf" ] && compose_files+=("$cf")
done

if [ "$code_on" = 1 ]; then
  if [ "${#compose_files[@]}" -eq 0 ] || ! grep -q -- '--root' "${compose_files[@]}" 2>/dev/null; then
    fail_item "code_mode:requires_web_code_root_override"
  fi
fi

# 2. state/web (writable by 10001:10001)
check_writable_dir "state_web" "$appdata/state/web"

# 3. offsite backup dir (writable by 10001:10001)
check_writable_dir "offsite" "$offsite_dir"

# 4. backup key (readable by 10001, not world-accessible)
check_secret_file "offsite_backup_key" "$appdata/secrets/offsite-backup.key" 0

# 5. backup-src/diary (metadata stat ONLY — NEVER reads, lists, or modifies Diary contents)
diary_dir="$appdata/state/diary"
if [ -e "$diary_dir" ] || [ -L "$diary_dir" ]; then
  if [ -L "$diary_dir" ] || [ ! -d "$diary_dir" ]; then
    fail_item "backup_src_diary:not_directory"
  else
    read -r du dg dm < <(stat_ugm "$diary_dir") || { fail_item "backup_src_diary:stat_failed"; du=""; }
    if [ -n "${du:-}" ]; then
      dperm=$((8#$dm))
      dusr=$(((dperm >> 6) & 0007))
      dgrp=$(((dperm >> 3) & 0007))
      doth=$((dperm & 0007))
      if { [ "$du" = "$want_uid" ] && [ $((dusr & 5)) -eq 5 ]; } \
         || { [ "$dg" = "$want_gid" ] && [ $((dgrp & 5)) -eq 5 ]; } \
         || [ $((doth & 5)) -eq 5 ]; then
        :
      else
        fail_item "backup_src_diary:untraversable_by_${want_uid}_${want_gid}_got_${du}_${dg}_${dm}"
      fi
    fi
  fi
fi

# 6. hermes dashboard token
check_secret_file "hermes_dashboard_token" "$appdata/secrets/hermes-dashboard.token" 0

# 7. n8n owner-login
check_secret_file "n8n_owner_login" "$appdata/secrets/n8n-owner-login.json" 0

# 8. tick-executor token (0:10001 0640 or 0440)
check_secret_file "tick_executor_token" "$appdata/secrets/tick-executor.token" 1

# 9. tmpfs /srv/noevia-home with uid=10001,gid=10001 when compose files are present and not Code-mode root
if [ "$code_on" = 0 ] && [ "${#compose_files[@]}" -gt 0 ]; then
  if ! grep -Eq "/srv/noevia-home:.*uid=${want_uid}.*gid=${want_gid}|/srv/noevia-home:.*gid=${want_gid}.*uid=${want_uid}" "${compose_files[@]}" 2>/dev/null; then
    fail_item "compose:missing_tmpfs_noevia_home_uid_${want_uid}_gid_${want_gid}"
  fi
fi

if [ "$FAILS" -gt 0 ]; then
  exit 1
fi
echo "web_nonroot_prep=ok mode=$mode uid=$want_uid gid=$want_gid"
