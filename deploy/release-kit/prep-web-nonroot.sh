#!/bin/bash
# prep-web-nonroot.sh <check|apply> [--conf <kit.conf>] [--appdata <dir>] [--compose-dir <dir>] [--offsite <dir>] [--uid <uid>] [--gid <gid>] (#4317):
# Host-side ownership prep and pre-cutover validator for running web as unprivileged uid:gid (default 10001:10001).
#   check: read-only pre-cutover gate; fails (exit 1) if compose files are missing, if any present prod
#          bind mount or secret cannot be accessed by uid:gid 10001:10001, if web-init or /srv/noevia-home
#          tmpfs (uid=10001,gid=10001) is missing, or if Code mode is on/unknown without web-code-root.override.yml.
#   apply: idempotently re-owns writable/readable non-Diary host paths to 10001 (never follows symlinks,
#          never runs recursive chown, never reads or modifies Diary contents — only stats metadata on state/diary).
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
  kit_conf "$conf" >&2 || exit 1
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
  stat -c '%u %g %04a' "$1" 2>/dev/null
}

strip_yaml_comments() {
  sed -E 's/(^|[[:space:]])#.*$//' "$@"
}

read_env_key() {
  local envf="$1" key="$2"
  [ -f "$envf" ] || return 0
  awk -v k="$key" '
    {
      line=$0
      sub(/\r$/, "", line)
      sub(/^[[:space:]]*(export[[:space:]]+)?/, "", line)
      if (substr(line, 1, length(k)+1) == k "=") {
        v = substr(line, length(k)+2)
        gsub(/^[[:space:]]+|[[:space:]]+$/, "", v)
        if ((substr(v,1,1) == "\"" && substr(v,length(v),1) == "\"") || (substr(v,1,1) == "'"'"'" && substr(v,length(v),1) == "'"'"'")) {
          v = substr(v, 2, length(v)-2)
        }
        gsub(/^[[:space:]]+|[[:space:]]+$/, "", v)
        val = v
      }
    }
    END { print val }
  ' "$envf"
}

read_compose_env_key() {
  local key="$1"; shift
  [ $# -gt 0 ] || return 0
  strip_yaml_comments "$@" | awk -v k="$key" '
    {
      line=$0
      sub(/\r$/, "", line)
      if (match(line, "^[[:space:]]*" k ":[[:space:]]*(.*)$")) {
        v = line
        sub("^[[:space:]]*" k ":[[:space:]]*", "", v)
        gsub(/^[[:space:]]+|[[:space:]]+$/, "", v)
        if ((substr(v,1,1) == "\"" && substr(v,length(v),1) == "\"") || (substr(v,1,1) == "'"'"'" && substr(v,length(v),1) == "'"'"'")) {
          v = substr(v, 2, length(v)-2)
        }
        # Ignore pure ${VAR:-...} interpolations (the .env value wins; fallback handled below)
        if (v ~ /^\$\{[^}]+\}$/) {
          if (match(v, /:-[^}]*\}/)) {
            fb = substr(v, RSTART+2, RLENGTH-3)
            val = fb
          }
        } else if (v != "") {
          val = v
        }
      }
    }
    END { print val }
  '
}

# POSIX DAC owner-bit precedence: if file_uid == want_uid, ONLY owner bits apply;
# else if file_gid == want_gid, ONLY group bits apply; else other bits apply.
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
  if [ "$u" = "$want_uid" ]; then
    [ $((usr & 4)) -ne 0 ] && return 0
  elif [ "$g" = "$want_gid" ]; then
    [ $((grp & 4)) -ne 0 ] && return 0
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
  if [ "$u" = "$want_uid" ]; then
    [ $((usr & 7)) -eq 7 ] && return 0
  elif [ "$g" = "$want_gid" ]; then
    [ $((grp & 7)) -eq 7 ] && return 0
  fi
  fail_item "${label}:not_writable_by_${want_uid}_${want_gid}_got_${u}_${g}_${m}"
}

compose_files=()
for cf in "$compose_dir/docker-compose.yml" "$compose_dir/docker-compose.override.yml"; do
  [ -f "$cf" ] && compose_files+=("$cf")
done
if [ "${#compose_files[@]}" -eq 0 ]; then
  fail_item "compose:missing_compose_files_in_${compose_dir}"
fi

# 1. Code mode detection matching build/web-supervisor.sh code_mode_detect (env + compose)
env_file="$appdata/config/.env"
flag_val="$(read_env_key "$env_file" NOEVIA_FEATURE_CODE_HARNESS)"
if [ -z "$flag_val" ] && [ "${#compose_files[@]}" -gt 0 ]; then
  flag_val="$(read_compose_env_key NOEVIA_FEATURE_CODE_HARNESS "${compose_files[@]}")"
fi
ep_val="$(read_env_key "$env_file" CODE_HARNESS_ENDPOINT)"
if [ -z "$ep_val" ] && [ "${#compose_files[@]}" -gt 0 ]; then
  ep_val="$(read_compose_env_key CODE_HARNESS_ENDPOINT "${compose_files[@]}")"
fi
user_val="$(read_env_key "$env_file" CODE_HARNESS_USER)"
if [ -z "$user_val" ] && [ "${#compose_files[@]}" -gt 0 ]; then
  user_val="$(read_compose_env_key CODE_HARNESS_USER "${compose_files[@]}")"
fi

flag_lc="${flag_val,,}"
code_mode="unknown"
case "$flag_lc" in
  true|1|yes|on) code_mode="on" ;;
  false|0|no|off) code_mode="off" ;;
  *)
    if [ -n "$ep_val" ] || [ -n "$user_val" ]; then
      code_mode="on"
    fi
    ;;
esac

has_code_root_override=0
if [ "${#compose_files[@]}" -gt 0 ]; then
  if strip_yaml_comments "${compose_files[@]}" | grep -qE -- '--require-hardened.*--root' 2>/dev/null; then
    has_code_root_override=1
  fi
fi

if [ "$code_mode" = "on" ]; then
  if [ "$has_code_root_override" != 1 ]; then
    fail_item "code_mode:requires_web_code_root_override"
  fi
elif [ "$code_mode" = "unknown" ]; then
  if [ "$has_code_root_override" != 1 ]; then
    fail_item "code_mode:unset_or_unknown_requires_explicit_false_or_override"
  fi
fi

# 2. state/web (top-level dir + check for root-owned files inside state/web; plus web-init in compose)
check_writable_dir "state_web" "$appdata/state/web"
if [ "$code_mode" = "off" ] && [ -d "$appdata/state/web" ] && [ ! -L "$appdata/state/web" ]; then
  if [ "$mode" = apply ]; then
    # Non-recursive hand-over of direct root-owned regular files (e.g. sqlite db/-wal/-shm, secrets.key); never follows symlinks.
    while IFS= read -r -d '' f; do
      [ -L "$f" ] && continue
      chown -h "${want_uid}:${want_gid}" "$f" || fail_item "state_web_files:chown_failed"
    done < <(find "$appdata/state/web" -maxdepth 1 -mindepth 1 -xdev -user 0 ! -type l -print0 2>/dev/null)
  fi
  root_entries="$(find "$appdata/state/web" -maxdepth 1 -mindepth 1 -xdev -user 0 -printf . 2>/dev/null | wc -c | tr -d '[:space:]')"
  if [ "${root_entries:-0}" -gt 0 ]; then
    fail_item "state_web:root_owned_entries_present:${root_entries}"
  fi
fi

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
      diary_ok=0
      if [ "$du" = "$want_uid" ]; then
        [ $((dusr & 5)) -eq 5 ] && diary_ok=1
      elif [ "$dg" = "$want_gid" ]; then
        [ $((dgrp & 5)) -eq 5 ] && diary_ok=1
      else
        [ $((doth & 5)) -eq 5 ] && diary_ok=1
      fi
      if [ "$diary_ok" != 1 ]; then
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

# 9. Compose checks for unprivileged mode: web-init service + /srv/noevia-home tmpfs with exact uid/gid
if [ "$code_mode" = "off" ] && [ "${#compose_files[@]}" -gt 0 ]; then
  stripped="$(strip_yaml_comments "${compose_files[@]}")"
  if ! grep -qE '^[[:space:]]*web-init:[[:space:]]*$' <<<"$stripped"; then
    fail_item "compose:missing_web_init_service"
  fi
  if ! grep -qE "/srv/noevia-home:.*uid=${want_uid}([,[:space:]]|$)" <<<"$stripped" \
     || ! grep -qE "/srv/noevia-home:.*gid=${want_gid}([,[:space:]]|$)" <<<"$stripped"; then
    fail_item "compose:missing_tmpfs_noevia_home_uid_${want_uid}_gid_${want_gid}"
  fi
fi

if [ "$FAILS" -gt 0 ]; then
  exit 1
fi
echo "web_nonroot_prep=ok mode=$mode uid=$want_uid gid=$want_gid code_mode=$code_mode"
