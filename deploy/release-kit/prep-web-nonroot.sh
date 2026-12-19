#!/bin/bash
# prep-web-nonroot.sh <check|plan|apply|restore> [options] (#4317 Phase 2):
# Dynamic, config-driven host-prep, recursive plan/restore generator, and pre-cutover validator
# for migrating web to unprivileged uid:gid (default 10001:10001) or explicit reduced-root Code mode.
#
#   check   --conf <kit.conf> | --appdata <dir> --compose-dir <dir> [--mode <unprivileged|reduced-root>] [--uid <uid>] [--gid <gid>]
#   plan    --conf <kit.conf> | --appdata <dir> --compose-dir <dir> [--mode <unprivileged|reduced-root>] [--plan-out <plan.tsv>] [--restore-out <restore.tsv>] [--uid <uid>] [--gid <gid>]
#   apply   --plan <plan.tsv> --plan-sha256 <sha256> --restore <restore.tsv> --allow-root <dir> [--allow-root <dir>...]
#   restore --restore <restore.tsv> --restore-sha256 <sha256> --allow-root <dir> [--allow-root <dir>...]
#
# Exit 0 on pass, 1 on check/apply/restore failure, 64 on usage/config error. Never prints secrets.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
if [ -f "$HERE/lib.sh" ]; then
  . "$HERE/lib.sh"
fi

subcmd="${1:-}"
case "$subcmd" in
  check|plan|apply|restore) shift ;;
  *) echo "web_nonroot_prep_error=usage" >&2; exit 64 ;;
esac

conf=""
conf_explicit=0
appdata=""
compose_dir=""
want_uid=""
want_gid=""
hardening_mode=""
plan_file=""
plan_sha_arg=""
restore_file=""
restore_sha_arg=""
plan_out=""
restore_out=""
allow_roots=()

while [ $# -gt 0 ]; do
  case "$1" in
    --conf) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; conf=$2; conf_explicit=1; shift 2 ;;
    --appdata) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; appdata=$2; shift 2 ;;
    --compose-dir) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; compose_dir=$2; shift 2 ;;
    --uid) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; want_uid=$2; shift 2 ;;
    --gid) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; want_gid=$2; shift 2 ;;
    --mode) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; hardening_mode=$2; shift 2 ;;
    --plan) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; plan_file=$2; shift 2 ;;
    --plan-sha256) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; plan_sha_arg=$2; shift 2 ;;
    --restore) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; restore_file=$2; shift 2 ;;
    --restore-sha256) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; restore_sha_arg=$2; shift 2 ;;
    --allow-root) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; allow_roots+=("$2"); shift 2 ;;
    --plan-out) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; plan_out=$2; shift 2 ;;
    --restore-out) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; restore_out=$2; shift 2 ;;
    *) echo "web_nonroot_prep_error=usage" >&2; exit 64 ;;
  esac
done

stat_ugm() {
  stat -c '%u %g %04a' "$1" 2>/dev/null
}

is_diary_path() {
  printf '%s' "$1" | grep -qiE '(^|/)noevia-diary(/|$)|/state/diary(/|$)|/backup-src/diary(/|$)'
}

is_cli_homes_path() {
  printf '%s' "$1" | grep -qiE '(^|/)(cli-homes(\.img|\.key)?|noevia-cli-homes|noevia-secrets)(/|$)'
}

# Validate a path is absolute, normalized (no //, /./, /../, trailing /), has no control chars,
# exists, has NO symlink in any path component, and is not Diary or CLI-homes.
validate_canonical_path() {
  local p="$1" ctx="${2:-apply}"
  if [ -z "$p" ] || [[ "$p" != /* ]] || [[ "$p" == "/" ]] || [[ "$p" == */ ]]; then
    echo "web_nonroot_prep_fail=unsafe_plan_path:${ctx}:${p}" >&2
    return 1
  fi
  if [[ "$p" == *"//"* ]] || [[ "$p" == *"/./"* ]] || [[ "$p" == *"/../"* ]] || [[ "$p" == *"/." ]] || [[ "$p" == *"/.." ]]; then
    echo "web_nonroot_prep_fail=unnormalized_plan_path:${ctx}:${p}" >&2
    return 1
  fi
  if [[ "$p" == *$'\n'* ]] || [[ "$p" == *$'\r'* ]] || [[ "$p" == *$'\t'* ]]; then
    echo "web_nonroot_prep_fail=control_char_in_path:${ctx}" >&2
    return 1
  fi
  if [ -L "$p" ] || [ ! -e "$p" ]; then
    echo "web_nonroot_prep_fail=missing_or_symlink:${ctx}:${p}" >&2
    return 1
  fi
  local canon=""
  canon="$(readlink -e -- "$p" 2>/dev/null)" || {
    echo "web_nonroot_prep_fail=canonicalize_failed:${ctx}:${p}" >&2
    return 1
  }
  if [ "$canon" != "$p" ]; then
    echo "web_nonroot_prep_fail=symlink_in_path_component:${ctx}:${p}" >&2
    return 1
  fi
  if is_diary_path "$canon"; then
    echo "web_nonroot_prep_fail=diary_path_forbidden:${ctx}:${canon}" >&2
    return 1
  fi
  if is_cli_homes_path "$canon"; then
    echo "web_nonroot_prep_fail=protected_homes_path_forbidden:${ctx}:${canon}" >&2
    return 1
  fi
  return 0
}

validate_allow_roots() {
  local ctx="$1"
  if [ "${#allow_roots[@]}" -eq 0 ]; then
    echo "web_nonroot_prep_error=allow_root_required" >&2
    exit 64
  fi
  canon_allow_roots=()
  local r
  for r in "${allow_roots[@]}"; do
    validate_canonical_path "$r" "${ctx}_allow_root" || exit 1
    if [ ! -d "$r" ]; then
      echo "web_nonroot_prep_fail=allow_root_not_directory:${r}" >&2
      exit 1
    fi
    canon_allow_roots+=("$r")
  done
}

path_in_allow_roots() {
  local p="$1" r
  for r in "${canon_allow_roots[@]}"; do
    if [ "$p" = "$r" ] || [[ "$p" == "$r/"* ]]; then
      return 0
    fi
  done
  return 1
}

# Split a line on literal single TAB characters without collapsing empty fields.
# Populates array SPLIT_FIELDS.
split_tsv_exact() {
  local rest="$1"
  SPLIT_FIELDS=()
  while [[ "$rest" == *$'\t'* ]]; do
    SPLIT_FIELDS+=("${rest%%$'\t'*}")
    rest="${rest#*$'\t'}"
  done
  SPLIT_FIELDS+=("$rest")
}

# ---- apply mode: two-phase validated apply consuming --plan + --plan-sha256 + --restore + --allow-root ----
if [ "$subcmd" = apply ]; then
  if [ -z "$plan_file" ] || [ ! -f "$plan_file" ] || [ -L "$plan_file" ]; then
    echo "web_nonroot_prep_error=plan_file_required_and_regular" >&2
    exit 64
  fi
  if [[ ! "$plan_sha_arg" =~ ^[0-9a-f]{64}$ ]]; then
    echo "web_nonroot_prep_error=plan_sha256_required_64hex" >&2
    exit 64
  fi
  if [ -z "$restore_file" ] || [ ! -f "$restore_file" ] || [ -L "$restore_file" ]; then
    echo "web_nonroot_prep_error=restore_file_required_and_regular" >&2
    exit 64
  fi
  validate_allow_roots "apply"

  actual_plan_sha="$(sha256sum "$plan_file" | awk '{print $1}')"
  if [ "$actual_plan_sha" != "$plan_sha_arg" ]; then
    echo "web_nonroot_prep_fail=plan_sha256_mismatch:expected_${plan_sha_arg}_got_${actual_plan_sha}" >&2
    exit 1
  fi

  # Parse restore manifest and verify header binds to plan_sha256
  restore_header="$(head -n 1 "$restore_file")"
  if [[ ! "$restore_header" =~ ^#\ prep-web-nonroot\ restore\ manifest\ plan_sha256=([0-9a-f]{64})\ total_entries=([0-9]+)$ ]]; then
    echo "web_nonroot_prep_fail=restore_manifest_bad_header" >&2
    exit 1
  fi
  r_plan_sha="${BASH_REMATCH[1]}"
  r_total_entries="${BASH_REMATCH[2]}"
  if [ "$r_plan_sha" != "$plan_sha_arg" ]; then
    echo "web_nonroot_prep_fail=restore_manifest_plan_sha_mismatch" >&2
    exit 1
  fi

  restore_rows=()
  while IFS= read -r rline || [ -n "$rline" ]; do
    case "$rline" in ''|'#'*) continue ;; esac
    if [[ "$rline" == *$'\r'* ]]; then
      echo "web_nonroot_prep_fail=restore_manifest_cr_forbidden" >&2
      exit 1
    fi
    restore_rows+=("$rline")
  done < "$restore_file"
  if [ "${#restore_rows[@]}" -ne "$r_total_entries" ]; then
    echo "web_nonroot_prep_fail=restore_manifest_count_mismatch:header_${r_total_entries}_actual_${#restore_rows[@]}" >&2
    exit 1
  fi

  # Phase 1: validate EVERY plan row, restore row parity, canonical path, allowed roots, and live stat BEFORE any mutation
  plan_actions=()
  plan_old_ugs=()
  plan_old_ms=()
  plan_new_ugs=()
  plan_new_ms=()
  plan_paths=()
  idx=0

  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in ''|'#'*) continue ;; esac
    if [[ "$line" == *$'\r'* ]]; then
      echo "web_nonroot_prep_fail=plan_cr_forbidden" >&2
      exit 1
    fi
    split_tsv_exact "$line"
    if [ "${#SPLIT_FIELDS[@]}" -ne 7 ]; then
      echo "web_nonroot_prep_fail=malformed_plan_columns:got_${#SPLIT_FIELDS[@]}" >&2
      exit 1
    fi
    action="${SPLIT_FIELDS[0]}"
    cat_name="${SPLIT_FIELDS[1]}"
    old_ug="${SPLIT_FIELDS[2]}"
    old_m="${SPLIT_FIELDS[3]}"
    new_ug="${SPLIT_FIELDS[4]}"
    new_m="${SPLIT_FIELDS[5]}"
    target_path="${SPLIT_FIELDS[6]}"

    if [ "$action" != "CHOWN_CHMOD" ] && [ "$action" != "CHOWN" ]; then
      echo "web_nonroot_prep_fail=invalid_plan_action:${action}" >&2
      exit 1
    fi
    if [ -z "$cat_name" ] || [[ ! "$old_ug" =~ ^[0-9]+:[0-9]+$ ]] || [[ ! "$new_ug" =~ ^[0-9]+:[0-9]+$ ]] || [[ ! "$old_m" =~ ^[0-7]{4}$ ]] || [[ ! "$new_m" =~ ^[0-7]{4}$ ]]; then
      echo "web_nonroot_prep_fail=malformed_plan_row:${target_path}" >&2
      exit 1
    fi
    validate_canonical_path "$target_path" "apply" || exit 1
    if ! path_in_allow_roots "$target_path"; then
      echo "web_nonroot_prep_fail=path_outside_allow_roots:${target_path}" >&2
      exit 1
    fi

    # Verify 1:1 match with restore manifest row
    if [ "$idx" -ge "${#restore_rows[@]}" ]; then
      echo "web_nonroot_prep_fail=restore_manifest_missing_row:${idx}" >&2
      exit 1
    fi
    split_tsv_exact "${restore_rows[$idx]}"
    if [ "${#SPLIT_FIELDS[@]}" -ne 6 ] || [ "${SPLIT_FIELDS[0]}" != "RESTORE" ] \
       || [ "${SPLIT_FIELDS[1]}" != "$old_ug" ] || [ "${SPLIT_FIELDS[2]}" != "$old_m" ] \
       || [ "${SPLIT_FIELDS[3]}" != "$new_ug" ] || [ "${SPLIT_FIELDS[4]}" != "$new_m" ] \
       || [ "${SPLIT_FIELDS[5]}" != "$target_path" ]; then
      echo "web_nonroot_prep_fail=restore_manifest_row_mismatch:${idx}:${target_path}" >&2
      exit 1
    fi

    read -r cu cg cm < <(stat_ugm "$target_path") || { echo "web_nonroot_prep_fail=stat_failed:${target_path}" >&2; exit 1; }
    if [ "${cu}:${cg}" != "$old_ug" ] || [ "$cm" != "$old_m" ]; then
      echo "web_nonroot_prep_fail=plan_drift:${target_path}:expected_${old_ug}_${old_m}_got_${cu}:${cg}_${cm}" >&2
      exit 1
    fi

    plan_actions+=("$action")
    plan_old_ugs+=("$old_ug")
    plan_old_ms+=("$old_m")
    plan_new_ugs+=("$new_ug")
    plan_new_ms+=("$new_m")
    plan_paths+=("$target_path")
    idx=$((idx + 1))
  done < "$plan_file"

  if [ "$idx" -ne "${#restore_rows[@]}" ]; then
    echo "web_nonroot_prep_fail=restore_manifest_extra_rows:plan_${idx}_restore_${#restore_rows[@]}" >&2
    exit 1
  fi

  # Phase 2: apply all validated rows
  applied=0
  for ((i=0; i<idx; i++)); do
    target_path="${plan_paths[$i]}"
    new_ug="${plan_new_ugs[$i]}"
    new_m="${plan_new_ms[$i]}"
    validate_canonical_path "$target_path" "apply_exec" || exit 1
    chown -h "$new_ug" "$target_path" || { echo "web_nonroot_prep_fail=chown_failed:${target_path}" >&2; exit 1; }
    # Always enforce target mode after chown (Linux chown clears setuid/setgid bits on regular files)
    read -r _ _ post_m < <(stat_ugm "$target_path") || { echo "web_nonroot_prep_fail=post_stat_failed:${target_path}" >&2; exit 1; }
    if [ "$post_m" != "$new_m" ]; then
      chmod "$new_m" "$target_path" || { echo "web_nonroot_prep_fail=chmod_failed:${target_path}" >&2; exit 1; }
    fi
    applied=$((applied + 1))
  done
  echo "web_nonroot_prep=ok mode=apply applied=$applied plan=$plan_file plan_sha256=$plan_sha_arg"
  exit 0
fi

# ---- restore mode: two-phase validated rollback consuming --restore + --restore-sha256 + --allow-root ----
if [ "$subcmd" = restore ]; then
  if [ -z "$restore_file" ] || [ ! -f "$restore_file" ] || [ -L "$restore_file" ]; then
    echo "web_nonroot_prep_error=restore_file_required_and_regular" >&2
    exit 64
  fi
  if [[ ! "$restore_sha_arg" =~ ^[0-9a-f]{64}$ ]]; then
    echo "web_nonroot_prep_error=restore_sha256_required_64hex" >&2
    exit 64
  fi
  validate_allow_roots "restore"

  actual_restore_sha="$(sha256sum "$restore_file" | awk '{print $1}')"
  if [ "$actual_restore_sha" != "$restore_sha_arg" ]; then
    echo "web_nonroot_prep_fail=restore_sha256_mismatch:expected_${restore_sha_arg}_got_${actual_restore_sha}" >&2
    exit 1
  fi

  restore_header="$(head -n 1 "$restore_file")"
  if [[ ! "$restore_header" =~ ^#\ prep-web-nonroot\ restore\ manifest\ plan_sha256=([0-9a-f]{64})\ total_entries=([0-9]+)$ ]]; then
    echo "web_nonroot_prep_fail=restore_manifest_bad_header" >&2
    exit 1
  fi
  r_total_entries="${BASH_REMATCH[2]}"

  res_old_ugs=()
  res_old_ms=()
  res_paths=()
  idx=0

  # Phase 1: validate every row + post-apply drift check before mutating anything
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in ''|'#'*) continue ;; esac
    if [[ "$line" == *$'\r'* ]]; then
      echo "web_nonroot_prep_fail=restore_cr_forbidden" >&2
      exit 1
    fi
    split_tsv_exact "$line"
    if [ "${#SPLIT_FIELDS[@]}" -ne 6 ]; then
      echo "web_nonroot_prep_fail=malformed_restore_columns:got_${#SPLIT_FIELDS[@]}" >&2
      exit 1
    fi
    action="${SPLIT_FIELDS[0]}"
    old_ug="${SPLIT_FIELDS[1]}"
    old_m="${SPLIT_FIELDS[2]}"
    new_ug="${SPLIT_FIELDS[3]}"
    new_m="${SPLIT_FIELDS[4]}"
    target_path="${SPLIT_FIELDS[5]}"

    if [ "$action" != "RESTORE" ]; then
      echo "web_nonroot_prep_fail=invalid_restore_action:${action}" >&2
      exit 1
    fi
    if [[ ! "$old_ug" =~ ^[0-9]+:[0-9]+$ ]] || [[ ! "$new_ug" =~ ^[0-9]+:[0-9]+$ ]] || [[ ! "$old_m" =~ ^[0-7]{4}$ ]] || [[ ! "$new_m" =~ ^[0-7]{4}$ ]]; then
      echo "web_nonroot_prep_fail=malformed_restore_row:${target_path}" >&2
      exit 1
    fi
    validate_canonical_path "$target_path" "restore" || exit 1
    if ! path_in_allow_roots "$target_path"; then
      echo "web_nonroot_prep_fail=path_outside_allow_roots:${target_path}" >&2
      exit 1
    fi

    read -r cu cg cm < <(stat_ugm "$target_path") || { echo "web_nonroot_prep_fail=stat_failed:${target_path}" >&2; exit 1; }
    if [ "${cu}:${cg}" != "$new_ug" ] || [ "$cm" != "$new_m" ]; then
      echo "web_nonroot_prep_fail=restore_drift:${target_path}:expected_${new_ug}_${new_m}_got_${cu}:${cg}_${cm}" >&2
      exit 1
    fi

    res_old_ugs+=("$old_ug")
    res_old_ms+=("$old_m")
    res_paths+=("$target_path")
    idx=$((idx + 1))
  done < "$restore_file"

  if [ "$idx" -ne "$r_total_entries" ]; then
    echo "web_nonroot_prep_fail=restore_manifest_count_mismatch:header_${r_total_entries}_actual_${idx}" >&2
    exit 1
  fi

  # Phase 2: execute restore (in reverse order so directory permissions are restored cleanly)
  restored=0
  for ((i=idx-1; i>=0; i--)); do
    target_path="${res_paths[$i]}"
    old_ug="${res_old_ugs[$i]}"
    old_m="${res_old_ms[$i]}"
    validate_canonical_path "$target_path" "restore_exec" || exit 1
    chown -h "$old_ug" "$target_path" || { echo "web_nonroot_prep_fail=restore_chown_failed:${target_path}" >&2; exit 1; }
    chmod "$old_m" "$target_path" || { echo "web_nonroot_prep_fail=restore_chmod_failed:${target_path}" >&2; exit 1; }
    restored=$((restored + 1))
  done
  echo "web_nonroot_prep=ok mode=restore restored=$restored restore=$restore_file restore_sha256=$restore_sha_arg"
  exit 0
fi

# ---- check / plan modes: require kit.conf or explicit --appdata + --compose-dir (NO hardcoded host paths) ----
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

[ -n "$appdata" ] || appdata="${CONF_APPDATA:-}"
[ -n "$compose_dir" ] || compose_dir="${CONF_COMPOSE_DIR:-}"
if [ -z "$appdata" ] || [ -z "$compose_dir" ]; then
  echo "web_nonroot_prep_error=appdata_and_compose_dir_required" >&2
  exit 64
fi

[ -n "$hardening_mode" ] || hardening_mode="${CONF_WEB_HARDENING_MODE:-unprivileged}"
case "$hardening_mode" in
  unprivileged|reduced-root) ;;
  *) echo "web_nonroot_prep_error=invalid_mode:${hardening_mode}" >&2; exit 64 ;;
esac

[ -n "$want_uid" ] || want_uid="${CONF_NOEVIA_WEB_UID:-${NOEVIA_WEB_UID:-10001}}"
[ -n "$want_gid" ] || want_gid="${NOEVIA_WEB_GID:-$want_uid}"
if [[ ! "$want_uid" =~ ^[1-9][0-9]*$ ]] || [[ ! "$want_gid" =~ ^[1-9][0-9]*$ ]]; then
  echo "web_nonroot_prep_error=invalid_uid_gid:${want_uid}:${want_gid}" >&2
  exit 64
fi

compose_files=()
for cf in "$compose_dir/docker-compose.yml" "$compose_dir/docker-compose.override.yml"; do
  [ -f "$cf" ] && compose_files+=("$cf")
done
if [ "${#compose_files[@]}" -eq 0 ]; then
  echo "web_nonroot_prep_fail=compose:missing_compose_files_in_${compose_dir}" >&2
  exit 1
fi

env_file="$appdata/config/.env"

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
        if (v ~ /^\$\{[^}]+\}$/) {
          if (match(v, /:-[^}]*\}/)) {
            val = substr(v, RSTART+2, RLENGTH-3)
          }
        } else if (v != "") {
          val = v
        }
      }
    }
    END { print val }
  '
}

# Resolve nested ${VAR:-${OTHER:-def}/sub} / ${VAR:?msg} / ${VAR} innermost-first (no eval!).
# Fails closed on unresolved required vars or leftover braces.
resolve_expr() {
  local s="$1" guard=0
  while [[ "$s" =~ \$\{([A-Za-z_][A-Za-z0-9_]*)(:?([-?])([^{}]*))?\} ]] && [ "$guard" -lt 32 ]; do
    local full="${BASH_REMATCH[0]}" var="${BASH_REMATCH[1]}" op="${BASH_REMATCH[3]}" arg="${BASH_REMATCH[4]}"
    local val=""
    val="$(read_env_key "$env_file" "$var")"
    if [ -z "$val" ]; then
      if [ "$op" = "-" ]; then
        val="$arg"
      elif [ "$op" = "?" ]; then
        echo "web_nonroot_prep_fail=compose_unresolved_required_var:${var}" >&2
        return 1
      fi
    fi
    s="${s/"$full"/"$val"}"
    guard=$((guard + 1))
  done
  if [[ "$s" == *'${'* ]] || [[ "$s" == *'}'* ]]; then
    echo "web_nonroot_prep_fail=compose_unresolved_expr:${s}" >&2
    return 1
  fi
  if [[ "$s" == "./"* ]]; then
    s="${compose_dir%/}/${s#./}"
  fi
  printf '%s' "$s"
}

# Extract all bind mounts (host_src<TAB>container_dst) under `services.web.volumes` from compose files.
# Supports both short syntax and unordered YAML long-syntax bind mounts.
extract_web_mounts() {
  strip_yaml_comments "$@" | awk '
    function flush_long() {
      if (in_long && is_bind && src != "" && tgt != "") print src "\t" tgt
      in_long=0; is_bind=0; src=""; tgt=""
    }
    function strip_q(s) {
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", s)
      if ((substr(s,1,1) == "\"" && substr(s,length(s),1) == "\"") || (substr(s,1,1) == "'"'"'" && substr(s,length(s),1) == "'"'"'")) {
        s = substr(s, 2, length(s)-2)
      }
      return s
    }
    function handle_long_kv(kv) {
      if (kv ~ /^type:[[:space:]]*/) {
        sub(/^type:[[:space:]]*/, "", kv)
        kv = strip_q(kv)
        if (kv == "bind") is_bind=1
        else is_bind=0
      } else if (kv ~ /^source:[[:space:]]*/) {
        sub(/^source:[[:space:]]*/, "", kv)
        src = strip_q(kv)
      } else if (kv ~ /^target:[[:space:]]*/) {
        sub(/^target:[[:space:]]*/, "", kv)
        tgt = strip_q(kv)
      }
    }
    BEGIN { in_services=0; in_web=0; in_vol=0; in_long=0; is_bind=0; src=""; tgt="" }
    /^[A-Za-z0-9_-]+:[[:space:]]*$/ {
      flush_long()
      in_web=0; in_vol=0
      in_services = ($0 ~ /^services:[[:space:]]*$/)
      next
    }
    in_services && /^  [A-Za-z0-9_-]+:[[:space:]]*$/ {
      flush_long()
      in_vol=0
      in_web = ($0 ~ /^  web:[[:space:]]*$/)
      next
    }
    in_web && /^    [A-Za-z0-9_-]+:/ {
      flush_long()
      in_vol = ($0 ~ /^    volumes:[[:space:]]*$/)
      next
    }
    in_web && in_vol {
      line=$0; sub(/\r$/, "", line)
      if (line ~ /^[[:space:]]*$/) next
      if (line ~ /^[[:space:]]*-[[:space:]]+/) {
        flush_long()
        rest = line
        sub(/^[[:space:]]*-[[:space:]]+/, "", rest)
        if (rest ~ /^(type|source|target|read_only|bind|volume|tmpfs|consistency):/) {
          in_long=1
          handle_long_kv(rest)
          next
        }
        # Short syntax: - /host/path:/container/path[:ro|rw]
        rest = strip_q(rest)
        depth=0; p1=0; p2=0
        for (i=1; i<=length(rest); i++) {
          ch=substr(rest,i,1)
          if (ch == "{") depth++
          else if (ch == "}" && depth > 0) depth--
          else if (ch == ":" && depth == 0) {
            if (p1 == 0) p1=i
            else { p2=i; break }
          }
        }
        if (p1 > 0) {
          s=substr(rest,1,p1-1)
          t=(p2 > 0) ? substr(rest,p1+1,p2-p1-1) : substr(rest,p1+1)
          if (s ~ /^(\/|\$\{|\.\/)/) print s "\t" t
        }
        next
      }
      if (in_long) {
        kv = line
        sub(/^[[:space:]]+/, "", kv)
        handle_long_kv(kv)
        next
      }
    }
    END { flush_long() }
  '
}

# Discover every live host path from compose/.env (latest mount wins if override replaces base)
state_web_src=""
offsite_src=""
backup_key_src=""
diary_src=""
hermes_tok_src=""
n8n_login_src=""
tick_tok_src=""
egress_ctrl_src=""

while IFS=$'\t' read -r raw_src raw_tgt; do
  [ -n "${raw_src:-}" ] && [ -n "${raw_tgt:-}" ] || continue
  hsrc="$(resolve_expr "$raw_src")" || exit 1
  case "$raw_tgt" in
    /app/server/ui-data) state_web_src="$hsrc" ;;
    /offsite) offsite_src="$hsrc" ;;
    /run/offsite/backup.key) backup_key_src="$hsrc" ;;
    /backup-src/diary) diary_src="$hsrc" ;;
    /run/hermes/dashboard.token|*hermes*token*) hermes_tok_src="$hsrc" ;;
    /run/n8n/owner-login.json|*n8n*owner-login*) n8n_login_src="$hsrc" ;;
    /run/tick-executor-secrets/token) tick_tok_src="$hsrc" ;;
    /run/noevia-egress-control) egress_ctrl_src="$hsrc" ;;
  esac
done < <(extract_web_mounts "${compose_files[@]}")

if [ -z "$egress_ctrl_src" ]; then
  egress_ctrl_src="$(read_env_key "$env_file" CODE_EGRESS_CONTROL_KEY_DIR)"
fi
egress_gid="$(read_env_key "$env_file" CODE_EGRESS_KEY_GID)"
[ -n "$egress_gid" ] || egress_gid="$(read_compose_env_key CODE_EGRESS_KEY_GID "${compose_files[@]}")"
[ -n "$egress_gid" ] || egress_gid="1006"

# Hard Diary-seal guard: NEVER walk a directory that IS or CONTAINS the Diary state dir
assert_safe_walk_root() {
  local cat="$1" root="$2"
  [ -n "$root" ] || return 0
  local r_canon=""
  r_canon="$(readlink -m -- "$root" 2>/dev/null || printf '%s' "$root")"
  if is_diary_path "$r_canon"; then
    echo "web_nonroot_prep_fail=diary_walk_forbidden:${cat}" >&2
    exit 1
  fi
  if is_cli_homes_path "$r_canon"; then
    echo "web_nonroot_prep_fail=protected_homes_walk_forbidden:${cat}" >&2
    exit 1
  fi
  local d_candidates=()
  [ -n "$diary_src" ] && d_candidates+=("$diary_src")
  [ -n "$appdata" ] && d_candidates+=("${appdata%/}/state/diary")
  local d d_canon
  for d in "${d_candidates[@]}"; do
    d_canon="$(readlink -m -- "$d" 2>/dev/null || printf '%s' "$d")"
    if [ "$d_canon" = "$r_canon" ] || [[ "$d_canon" == "$r_canon/"* ]]; then
      echo "web_nonroot_prep_fail=diary_ancestor_walk_forbidden:${cat}" >&2
      exit 1
    fi
  done
}

# Code mode detection matching build/web-supervisor.sh code_mode_detect
flag_val="$(read_env_key "$env_file" NOEVIA_FEATURE_CODE_HARNESS)"
if [ -z "$flag_val" ]; then flag_val="$(read_compose_env_key NOEVIA_FEATURE_CODE_HARNESS "${compose_files[@]}")"; fi
ep_val="$(read_env_key "$env_file" CODE_HARNESS_ENDPOINT)"
if [ -z "$ep_val" ]; then ep_val="$(read_compose_env_key CODE_HARNESS_ENDPOINT "${compose_files[@]}")"; fi
user_val="$(read_env_key "$env_file" CODE_HARNESS_USER)"
if [ -z "$user_val" ]; then user_val="$(read_compose_env_key CODE_HARNESS_USER "${compose_files[@]}")"; fi

flag_lc="${flag_val,,}"
code_mode="unknown"
case "$flag_lc" in
  true|1|yes|on) code_mode="on" ;;
  false|0|no|off) code_mode="off" ;;
  *)
    if [ -n "$ep_val" ] || [ -n "$user_val" ]; then code_mode="on"; fi
    ;;
esac

# ---- plan subcommand (read-only recursive ownership plan + restore manifest) ----
if [ "$subcmd" = plan ]; then
  tmp_plan="$(mktemp)"
  tmp_restore="$(mktemp)"
  tmp_find="$(mktemp)"
  tmp_err="$(mktemp)"
  trap 'rm -f "$tmp_plan" "$tmp_restore" "$tmp_find" "$tmp_err"' EXIT

  declare -A cat_counts=()
  total_changes=0

  emit_change() {
    local action="$1" cat="$2" old_ug="$3" old_m="$4" new_ug="$5" new_m="$6" p="$7"
    if [[ "$p" == *$'\n'* ]] || [[ "$p" == *$'\r'* ]] || [[ "$p" == *$'\t'* ]]; then
      echo "web_nonroot_prep_fail=unsafe_filename_control_char:${cat}" >&2
      exit 1
    fi
    if is_diary_path "$p"; then
      echo "web_nonroot_prep_fail=diary_path_forbidden_in_plan:${cat}" >&2
      exit 1
    fi
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$action" "$cat" "$old_ug" "$old_m" "$new_ug" "$new_m" "$p" >> "$tmp_plan"
    printf 'RESTORE\t%s\t%s\t%s\t%s\t%s\n' "$old_ug" "$old_m" "$new_ug" "$new_m" "$p" >> "$tmp_restore"
    cat_counts["$cat"]=$(( ${cat_counts["$cat"]:-0} + 1 ))
    total_changes=$((total_changes + 1))
  }

  plan_recursive_dir() {
    local cat="$1" root="$2" exclude_offsite_meta="${3:-0}" u g m p
    [ -n "$root" ] && [ -d "$root" ] && [ ! -L "$root" ] || return 0
    assert_safe_walk_root "$cat" "$root"
    if [ "$exclude_offsite_meta" = 1 ]; then
      if [ ! -f "$root/config" ]; then
        echo "web_nonroot_prep_fail=offsite_missing_store_config:${root}" >&2
        exit 1
      fi
      if ! find "$root" -xdev ! -type l ! -name '.mirror-status*' ! -name '.tmp-*' \( ! -uid "$want_uid" -o ! -gid "$want_gid" \) -printf '%U\t%G\t%m\t%p\0' >"$tmp_find" 2>"$tmp_err"; then
        echo "web_nonroot_prep_fail=find_failed:${cat}" >&2
        exit 1
      fi
    else
      if ! find "$root" -xdev ! -type l \( ! -uid "$want_uid" -o ! -gid "$want_gid" \) -printf '%U\t%G\t%m\t%p\0' >"$tmp_find" 2>"$tmp_err"; then
        echo "web_nonroot_prep_fail=find_failed:${cat}" >&2
        exit 1
      fi
    fi
    while IFS=$'\t' read -r -d '' u g m p; do
      m="$(printf '%04o' "$((8#$m))")"
      emit_change "CHOWN" "$cat" "${u}:${g}" "$m" "${want_uid}:${want_gid}" "$m" "$p"
    done < "$tmp_find"
  }

  plan_secret_file() {
    local cat="$1" p="$2" want_m="$3"
    [ -n "$p" ] && [ -f "$p" ] && [ ! -L "$p" ] || return 0
    read -r u g m < <(stat_ugm "$p") || return 0
    if [ "${u}:${g}" != "0:${want_gid}" ] || [ "$m" != "$want_m" ]; then
      emit_change "CHOWN_CHMOD" "$cat" "${u}:${g}" "$m" "0:${want_gid}" "$want_m" "$p"
    fi
  }

  # M2: reduced-root mode requires ZERO host ownership changes (never re-own egress issuer or bind mounts)
  if [ "$hardening_mode" = "unprivileged" ]; then
    if [ -z "$state_web_src" ]; then
      echo "web_nonroot_prep_fail=state_web:mount_not_found_in_compose" >&2
      exit 1
    fi
    plan_recursive_dir "state_web" "$state_web_src" 0
    plan_recursive_dir "offsite" "$offsite_src" 1
    plan_secret_file "offsite_backup_key" "$backup_key_src" "0440"
    plan_secret_file "hermes_dashboard_token" "$hermes_tok_src" "0440"
    plan_secret_file "n8n_owner_login" "$n8n_login_src" "0440"
    plan_secret_file "tick_executor_token" "$tick_tok_src" "0640"

    if [ -n "$egress_ctrl_src" ] && [ -d "$egress_ctrl_src" ] && [ ! -L "$egress_ctrl_src" ]; then
      assert_safe_walk_root "egress_control" "$egress_ctrl_src"
      read -r u g m < <(stat_ugm "$egress_ctrl_src") || true
      if [ -n "${u:-}" ] && { [ "${u}:${g}" != "${want_uid}:${egress_gid}" ] || [ "$m" != "0750" ]; }; then
        emit_change "CHOWN_CHMOD" "egress_control" "${u}:${g}" "$m" "${want_uid}:${egress_gid}" "0750" "$egress_ctrl_src"
      fi
      if [ -f "$egress_ctrl_src/current.key" ] && [ ! -L "$egress_ctrl_src/current.key" ]; then
        read -r u g m < <(stat_ugm "$egress_ctrl_src/current.key") || true
        if [ -n "${u:-}" ] && { [ "${u}:${g}" != "${want_uid}:${egress_gid}" ] || [ "$m" != "0440" ]; }; then
          emit_change "CHOWN_CHMOD" "egress_control" "${u}:${g}" "$m" "${want_uid}:${egress_gid}" "0440" "$egress_ctrl_src/current.key"
        fi
      fi
      if [ -d "$egress_ctrl_src/issuer" ] && [ ! -L "$egress_ctrl_src/issuer" ]; then
        plan_recursive_dir "egress_issuer" "$egress_ctrl_src/issuer" 0
      fi
    fi
  fi

  # Diary stat-only report (NEVER listed, NEVER traversed, NEVER in plan)
  diary_note="not_mounted"
  if [ -n "$diary_src" ] && [ -e "$diary_src" ] && [ ! -L "$diary_src" ]; then
    read -r du dg dm < <(stat_ugm "$diary_src") || true
    dperm=$((8#${dm:-0000}))
    dusr=$(((dperm >> 6) & 0007)); dgrp=$(((dperm >> 3) & 0007)); doth=$((dperm & 0007))
    dok="no"
    if [ "$hardening_mode" = "reduced-root" ]; then
      dok="yes"
    elif [ "$du" = "$want_uid" ]; then [ $((dusr & 5)) -eq 5 ] && dok="yes"
    elif [ "$dg" = "$want_gid" ]; then [ $((dgrp & 5)) -eq 5 ] && dok="yes"
    else [ $((doth & 5)) -eq 5 ] && dok="yes"; fi
    diary_note="path=${diary_src} current=${du}:${dg}:${dm} accessible_by_${hardening_mode}=${dok}"
  fi

  cur_egress_uid="$(read_env_key "$env_file" CODE_EGRESS_KEY_UID)"
  cur_cli_uid="$(read_env_key "$env_file" CLI_RUNNER_PEER_UID)"
  [ -n "$cur_cli_uid" ] || cur_cli_uid="$(read_compose_env_key CLI_RUNNER_PEER_UID "${compose_files[@]}")"
  cur_web_uid="$(read_env_key "$env_file" NOEVIA_WEB_UID)"

  if [ "$hardening_mode" = "reduced-root" ]; then
    env_line="# ENV_UID_CHANGES none (reduced-root mode: web runs 0:0 with CAP_CHOWN,CAP_DAC_OVERRIDE,CAP_FOWNER; zero host ownership changes required)"
  else
    env_line="# ENV_UID_CHANGES CODE_EGRESS_KEY_UID=${cur_egress_uid:-unset}->${want_uid} CLI_RUNNER_PEER_UID=${cur_cli_uid:-unset}->${want_uid} NOEVIA_WEB_UID=${cur_web_uid:-unset}->${want_uid}"
  fi

  header="# prep-web-nonroot plan hardening_mode=${hardening_mode} target=${want_uid}:${want_gid} code_mode=${code_mode} total_changes=${total_changes}
# DIARY_STAT_ONLY ${diary_note}
${env_line}
# COUNTS state_web=${cat_counts[state_web]:-0} offsite=${cat_counts[offsite]:-0} offsite_backup_key=${cat_counts[offsite_backup_key]:-0} hermes_dashboard_token=${cat_counts[hermes_dashboard_token]:-0} n8n_owner_login=${cat_counts[n8n_owner_login]:-0} tick_executor_token=${cat_counts[tick_executor_token]:-0} egress_control=${cat_counts[egress_control]:-0} egress_issuer=${cat_counts[egress_issuer]:-0}
# ACTION	CATEGORY	OLD_UID:OLD_GID	OLD_MODE	NEW_UID:NEW_GID	NEW_MODE	PATH"

  if [ -n "$plan_out" ]; then
    { printf '%s\n' "$header"; cat "$tmp_plan"; } > "$plan_out"
  fi
  if [ -n "$restore_out" ]; then
    plan_sha="$( { printf '%s\n' "$header"; cat "$tmp_plan"; } | sha256sum | cut -d' ' -f1 )"
    {
      printf '# prep-web-nonroot restore manifest plan_sha256=%s total_entries=%s\n' "$plan_sha" "$total_changes"
      printf '# ACTION\tOLD_UID:OLD_GID\tOLD_MODE\tNEW_UID:NEW_GID\tNEW_MODE\tPATH\n'
      cat "$tmp_restore"
    } > "$restore_out"
  fi

  printf '%s\n' "$header"
  cat "$tmp_plan"
  exit 0
fi

# ---- check subcommand (read-only pre-cutover gate) ----
FAILS=0
fail_item() {
  echo "web_nonroot_prep_fail=$1" >&2
  FAILS=$((FAILS + 1))
}

stripped="$(strip_yaml_comments "${compose_files[@]}")"

# Extract merged services.web reduced-root properties across compose files (override replaces base keys)
parse_web_service_reduced_root() {
  awk '
    function strip_q(s) {
      gsub(/^[[:space:]]+|[[:space:]]+$/, "", s)
      if ((substr(s,1,1) == "\"" && substr(s,length(s),1) == "\"") || (substr(s,1,1) == "'"'"'" && substr(s,length(s),1) == "'"'"'")) {
        s = substr(s, 2, length(s)-2)
      }
      return s
    }
    function parse_inline_list(s, arr,   n, i, item, out) {
      sub(/^\[/, "", s); sub(/\]$/, "", s)
      n = split(s, arr, ",")
      out = ""
      for (i=1; i<=n; i++) {
        item = strip_q(arr[i])
        if (item != "") out = (out == "" ? item : out "\034" item)
      }
      return out
    }
    BEGIN {
      in_services=0; in_web=0; cur_key=""
      web_seen=0; user=""; priv=""; cap_drop=""; cap_add=""; sec_opt=""; cmd=""
    }
    FNR == 1 { in_services=0; in_web=0; cur_key="" }
    /^[A-Za-z0-9_-]+:[[:space:]]*$/ {
      in_web=0; cur_key=""
      in_services = ($0 ~ /^services:[[:space:]]*$/)
      next
    }
    in_services && /^  [A-Za-z0-9_-]+:[[:space:]]*$/ {
      cur_key=""
      in_web = ($0 ~ /^  web:[[:space:]]*$/)
      if (in_web) web_seen=1
      next
    }
    in_web && /^    [A-Za-z0-9_-]+:/ {
      line=$0; sub(/\r$/, "", line)
      key=line; sub(/^    /, "", key); sub(/:.*$/, "", key)
      val=line; sub(/^    [A-Za-z0-9_-]+:[[:space:]]*/, "", val)
      gsub(/[[:space:]]+$/, "", val)
      cur_key=key
      if (key == "user") { user = strip_q(val) }
      else if (key == "privileged") { priv = tolower(strip_q(val)) }
      else if (key == "cap_drop") {
        cap_drop = (val ~ /^\[.*\]$/) ? parse_inline_list(val) : (val != "" ? strip_q(val) : "")
      }
      else if (key == "cap_add") {
        cap_add = (val ~ /^\[.*\]$/) ? parse_inline_list(val) : (val != "" ? strip_q(val) : "")
      }
      else if (key == "security_opt") {
        sec_opt = (val ~ /^\[.*\]$/) ? parse_inline_list(val) : (val != "" ? strip_q(val) : "")
      }
      else if (key == "command") {
        if (val ~ /^\[.*\]$/) {
          cmd = parse_inline_list(val)
        } else if (val != "") {
          v = strip_q(val)
          gsub(/[[:space:]]+/, "\034", v)
          cmd = v
        } else {
          cmd = ""
        }
      }
      next
    }
    in_web && /^    +[[:space:]]*-[[:space:]]+/ {
      line=$0; sub(/\r$/, "", line)
      item=line; sub(/^    +[[:space:]]*-[[:space:]]+/, "", item)
      item=strip_q(item)
      if (cur_key == "cap_drop") cap_drop = (cap_drop == "" ? item : cap_drop "\034" item)
      else if (cur_key == "cap_add") cap_add = (cap_add == "" ? item : cap_add "\034" item)
      else if (cur_key == "security_opt") sec_opt = (sec_opt == "" ? item : sec_opt "\034" item)
      else if (cur_key == "command") cmd = (cmd == "" ? item : cmd "\034" item)
      next
    }
    END {
      print "web_seen=" web_seen
      print "user=" user
      print "privileged=" priv
      print "cap_drop=" cap_drop
      print "cap_add=" cap_add
      print "sec_opt=" sec_opt
      print "cmd=" cmd
    }
  ' <<<"$stripped"
}

# Explicit reduced-root mode (Code mode on): validate services.web strictly (H3)
if [ "$hardening_mode" = "reduced-root" ]; then
  web_seen=0; w_user=""; w_priv=""; w_cap_drop=""; w_cap_add=""; w_sec_opt=""; w_cmd=""
  while IFS='=' read -r k v; do
    case "$k" in
      web_seen) web_seen="$v" ;;
      user) w_user="$v" ;;
      privileged) w_priv="$v" ;;
      cap_drop) w_cap_drop="$v" ;;
      cap_add) w_cap_add="$v" ;;
      sec_opt) w_sec_opt="$v" ;;
      cmd) w_cmd="$v" ;;
    esac
  done < <(parse_web_service_reduced_root)

  if [ "$web_seen" != "1" ]; then
    fail_item "reduced_root:missing_services_web"
  fi
  if [ "$w_priv" = "true" ]; then
    fail_item "reduced_root:privileged_forbidden"
  fi
  if [ "$w_user" != "0:0" ] && [ "$w_user" != "0" ]; then
    fail_item "reduced_root:missing_user_0_0"
  fi

  # cap_drop must contain exact token ALL
  if ! printf '%s' "$w_cap_drop" | tr '\034' '\n' | grep -qx 'ALL'; then
    fail_item "reduced_root:missing_cap_drop_ALL"
  fi

  # cap_add must equal exact sorted set {CHOWN,DAC_OVERRIDE,FOWNER} (no missing, no extra caps)
  sorted_caps="$(printf '%s' "$w_cap_add" | tr '\034' '\n' | sed -e '/^$/d' -e 's/^CAP_//' | sort -u | paste -sd, -)"
  if [ "$sorted_caps" != "CHOWN,DAC_OVERRIDE,FOWNER" ]; then
    fail_item "reduced_root:cap_add_mismatch:${sorted_caps:-empty}"
  fi

  # security_opt must contain no-new-privileges[:=true] and NOT :false/=false
  if printf '%s' "$w_sec_opt" | tr '\034' '\n' | grep -qE '^no-new-privileges[:=]false$'; then
    fail_item "reduced_root:no_new_privileges_disabled"
  elif ! printf '%s' "$w_sec_opt" | tr '\034' '\n' | grep -qE '^no-new-privileges([:=]true)?$'; then
    fail_item "reduced_root:missing_no_new_privileges"
  fi

  # command must contain exact token --require-hardened and exact anchored --root b
  cmd_ok_req=0; cmd_ok_root=0; prev_tok=""
  while IFS= read -r tok; do
    [ -n "$tok" ] || continue
    [ "$tok" = "--require-hardened" ] && cmd_ok_req=1
    if [ "$prev_tok" = "--root" ] && [ "$tok" = "b" ]; then
      cmd_ok_root=1
    fi
    if [ "$tok" = "--root=b" ]; then
      cmd_ok_root=1
    fi
    prev_tok="$tok"
  done < <(printf '%s\n' "$w_cmd" | tr '\034' '\n')
  if [ "$cmd_ok_req" != 1 ] || [ "$cmd_ok_root" != 1 ]; then
    fail_item "reduced_root:missing_require_hardened_root_b"
  fi

  if [ "$FAILS" -gt 0 ]; then exit 1; fi
  echo "web_nonroot_prep=ok mode=check hardening_mode=reduced-root code_mode=$code_mode"
  exit 0
fi

# Unprivileged mode checks
if [ "$code_mode" = "on" ]; then
  fail_item "code_mode:on_requires_explicit_WEB_HARDENING_MODE_reduced_root"
elif [ "$code_mode" = "unknown" ]; then
  fail_item "code_mode:unset_or_unknown_requires_explicit_false_or_reduced_root"
fi

check_secret_file() {
  local label="$1" path="$2" require_owner_zero="${3:-0}"
  [ -n "$path" ] || return 0
  [ -e "$path" ] || [ -L "$path" ] || return 0
  if [ -L "$path" ] || [ ! -f "$path" ]; then fail_item "${label}:not_regular_file"; return 0; fi
  local u g m perm world grp usr
  read -r u g m < <(stat_ugm "$path") || { fail_item "${label}:stat_failed"; return 0; }
  perm=$((8#$m)); world=$((perm & 0007)); grp=$(((perm >> 3) & 0007)); usr=$(((perm >> 6) & 0007))
  if [ "$world" -ne 0 ]; then fail_item "${label}:world_accessible_mode_${m}"; return 0; fi
  if [ "$require_owner_zero" = 1 ]; then
    if [ "$u" != "0" ] || [ "$g" != "$want_gid" ] || [ $((grp & 4)) -eq 0 ]; then
      fail_item "${label}:expected_0_${want_gid}_0640_or_0440_got_${u}_${g}_${m}"
    fi
    return 0
  fi
  if [ "$u" = "$want_uid" ]; then [ $((usr & 4)) -ne 0 ] && return 0
  elif [ "$g" = "$want_gid" ]; then [ $((grp & 4)) -ne 0 ] && return 0
  fi
  fail_item "${label}:unreadable_by_${want_uid}_${want_gid}_got_${u}_${g}_${m}"
}

check_writable_dir() {
  local label="$1" path="$2"
  [ -n "$path" ] || return 0
  [ -e "$path" ] || [ -L "$path" ] || return 0
  if [ -L "$path" ] || [ ! -d "$path" ]; then fail_item "${label}:not_directory"; return 0; fi
  local u g m perm usr grp
  read -r u g m < <(stat_ugm "$path") || { fail_item "${label}:stat_failed"; return 0; }
  perm=$((8#$m)); usr=$(((perm >> 6) & 0007)); grp=$(((perm >> 3) & 0007))
  if [ "$u" = "$want_uid" ]; then [ $((usr & 7)) -eq 7 ] && return 0
  elif [ "$g" = "$want_gid" ]; then [ $((grp & 7)) -eq 7 ] && return 0
  fi
  fail_item "${label}:not_writable_by_${want_uid}_${want_gid}_got_${u}_${g}_${m}"
}

check_recursive_ownership() {
  local label="$1" root="$2" exclude_offsite_meta="${3:-0}"
  assert_safe_walk_root "$label" "$root"
  local tmp_cnt tmp_err bad_entries
  tmp_cnt="$(mktemp)"; tmp_err="$(mktemp)"
  if [ "$exclude_offsite_meta" = 1 ]; then
    if ! find "$root" -xdev ! -type l ! -name '.mirror-status*' ! -name '.tmp-*' \( ! -uid "$want_uid" -o ! -gid "$want_gid" \) -printf . >"$tmp_cnt" 2>"$tmp_err"; then
      rm -f "$tmp_cnt" "$tmp_err"
      fail_item "${label}:find_failed"
      return 0
    fi
  else
    if ! find "$root" -xdev ! -type l \( ! -uid "$want_uid" -o ! -gid "$want_gid" \) -printf . >"$tmp_cnt" 2>"$tmp_err"; then
      rm -f "$tmp_cnt" "$tmp_err"
      fail_item "${label}:find_failed"
      return 0
    fi
  fi
  bad_entries="$(wc -c < "$tmp_cnt" | tr -d '[:space:]')"
  rm -f "$tmp_cnt" "$tmp_err"
  if [ "${bad_entries:-0}" -gt 0 ]; then
    fail_item "${label}:entries_not_owned_by_${want_uid}_${want_gid}:${bad_entries}"
  fi
}

# M3: state_web_src must be discovered in compose
if [ -z "$state_web_src" ]; then
  fail_item "state_web:mount_not_found_in_compose"
else
  check_writable_dir "state_web" "$state_web_src"
  if [ -d "$state_web_src" ] && [ ! -L "$state_web_src" ]; then
    check_recursive_ownership "state_web" "$state_web_src" 0
  fi
fi

# M3: /offsite check (store config + recursive ownership excluding host mirror metadata)
if [ -n "$offsite_src" ] && { [ -e "$offsite_src" ] || [ -L "$offsite_src" ]; }; then
  check_writable_dir "offsite" "$offsite_src"
  if [ -d "$offsite_src" ] && [ ! -L "$offsite_src" ]; then
    if [ ! -f "$offsite_src/config" ]; then
      fail_item "offsite:missing_store_config"
    else
      check_recursive_ownership "offsite" "$offsite_src" 1
    fi
  fi
fi

check_secret_file "offsite_backup_key" "$backup_key_src" 0
check_secret_file "hermes_dashboard_token" "$hermes_tok_src" 0
check_secret_file "n8n_owner_login" "$n8n_login_src" 0
check_secret_file "tick_executor_token" "$tick_tok_src" 1

# M3: egress-control checks in unprivileged mode
if [ -n "$egress_ctrl_src" ] && { [ -e "$egress_ctrl_src" ] || [ -L "$egress_ctrl_src" ]; }; then
  if [ -L "$egress_ctrl_src" ] || [ ! -d "$egress_ctrl_src" ]; then
    fail_item "egress_control:not_directory"
  else
    assert_safe_walk_root "egress_control" "$egress_ctrl_src"
    read -r eu eg em < <(stat_ugm "$egress_ctrl_src") || { fail_item "egress_control:stat_failed"; eu=""; }
    if [ -n "${eu:-}" ] && { [ "$eu" != "$want_uid" ] || [ "$eg" != "$egress_gid" ]; }; then
      fail_item "egress_control:expected_${want_uid}_${egress_gid}_got_${eu}_${eg}_${em}"
    fi
    if [ -e "$egress_ctrl_src/current.key" ] || [ -L "$egress_ctrl_src/current.key" ]; then
      if [ -L "$egress_ctrl_src/current.key" ] || [ ! -f "$egress_ctrl_src/current.key" ]; then
        fail_item "egress_control_key:not_regular_file"
      else
        read -r ku kg km < <(stat_ugm "$egress_ctrl_src/current.key") || { fail_item "egress_control_key:stat_failed"; ku=""; }
        if [ -n "${ku:-}" ]; then
          kworld=$(( (8#$km) & 0007 ))
          if [ "$kworld" -ne 0 ] || [ "$ku" != "$want_uid" ] || [ "$kg" != "$egress_gid" ]; then
            fail_item "egress_control_key:expected_${want_uid}_${egress_gid}_nonworld_got_${ku}_${kg}_${km}"
          fi
        fi
      fi
    fi
    if [ -e "$egress_ctrl_src/issuer" ] || [ -L "$egress_ctrl_src/issuer" ]; then
      if [ -L "$egress_ctrl_src/issuer" ] || [ ! -d "$egress_ctrl_src/issuer" ]; then
        fail_item "egress_issuer:not_directory"
      else
        check_recursive_ownership "egress_issuer" "$egress_ctrl_src/issuer" 0
      fi
    fi
  fi
fi

# Diary metadata-only stat check (NEVER listed or traversed)
if [ -n "$diary_src" ] && { [ -e "$diary_src" ] || [ -L "$diary_src" ]; }; then
  if [ -L "$diary_src" ] || [ ! -d "$diary_src" ]; then
    fail_item "backup_src_diary:not_directory"
  else
    read -r du dg dm < <(stat_ugm "$diary_src") || { fail_item "backup_src_diary:stat_failed"; du=""; }
    if [ -n "${du:-}" ]; then
      dperm=$((8#$dm)); dusr=$(((dperm >> 6) & 0007)); dgrp=$(((dperm >> 3) & 0007)); doth=$((dperm & 0007))
      diary_ok=0
      if [ "$du" = "$want_uid" ]; then [ $((dusr & 5)) -eq 5 ] && diary_ok=1
      elif [ "$dg" = "$want_gid" ]; then [ $((dgrp & 5)) -eq 5 ] && diary_ok=1
      else [ $((doth & 5)) -eq 5 ] && diary_ok=1; fi
      [ "$diary_ok" = 1 ] || fail_item "backup_src_diary:untraversable_by_${want_uid}_${want_gid}_got_${du}_${dg}_${dm}"
    fi
  fi
fi

# Compose checks for unprivileged mode
if ! grep -qE '^[[:space:]]*web-init:[[:space:]]*$' <<<"$stripped"; then
  fail_item "compose:missing_web_init_service"
fi
if ! grep -qE "/srv/noevia-home:.*uid=${want_uid}([,[:space:]]|$)" <<<"$stripped" \
   || ! grep -qE "/srv/noevia-home:.*gid=${want_gid}([,[:space:]]|$)" <<<"$stripped"; then
  fail_item "compose:missing_tmpfs_noevia_home_uid_${want_uid}_gid_${want_gid}"
fi

if [ "$FAILS" -gt 0 ]; then exit 1; fi
echo "web_nonroot_prep=ok mode=check hardening_mode=unprivileged uid=$want_uid gid=$want_gid code_mode=$code_mode"
