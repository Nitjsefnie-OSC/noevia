#!/bin/bash
# prep-web-nonroot.sh <check|plan|apply|restore> [options] (#4317 Phase 2 + Phase 3):
# Dynamic, config-driven read-only pre-cutover validator (`check`) and recursive ownership/restore
# plan generator (`plan`) for migrating web to unprivileged uid:gid (default 10001:10001) or
# explicit reduced-root Code mode. Uses `docker compose config --format json` (captured in memory)
# + `jq` so list merges, YAML anchors, and booleans match Docker Compose exactly.
#
#   check   --conf <kit.conf> | --appdata <dir> --compose-dir <dir> [--mode <unprivileged|reduced-root>] [--uid <uid>] [--gid <gid>]
#   plan    --conf <kit.conf> | --appdata <dir> --compose-dir <dir> [--mode <unprivileged|reduced-root>] [--plan-out <plan.tsv>] [--restore-out <restore.tsv>] [--uid <uid>] [--gid <gid>]
#   apply   --plan <plan.tsv> --plan-sha256 <hex64> --restore <restore.tsv> --allow-root <dir> [--journal <path>]
#   restore --restore <restore.tsv> --restore-sha256 <hex64> [--plan <plan.tsv>] --allow-root <dir> [--journal <path>] [--allow-partial]
#
# Exit 0 on pass, 1 on check/plan failure, 64 on usage/config error. Never prints secrets.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
if [ -f "$HERE/lib.sh" ]; then
  . "$HERE/lib.sh"
fi

subcmd="${1:-}"
case "$subcmd" in
  check|plan) shift ;;
  apply|restore)
    shift
    exec python3 "$HERE/prep-web-nonroot-apply.py" "$subcmd" "$@"
    ;;
  *) echo "web_nonroot_prep_error=usage" >&2; exit 64 ;;
esac

conf=""
conf_explicit=0
appdata=""
compose_dir=""
want_uid=""
want_gid=""
hardening_mode=""
plan_out=""
restore_out=""

while [ $# -gt 0 ]; do
  case "$1" in
    --conf) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; conf=$2; conf_explicit=1; shift 2 ;;
    --appdata) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; appdata=$2; shift 2 ;;
    --compose-dir) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; compose_dir=$2; shift 2 ;;
    --uid) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; want_uid=$2; shift 2 ;;
    --gid) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; want_gid=$2; shift 2 ;;
    --mode) [ $# -ge 2 ] || { echo "web_nonroot_prep_error=usage" >&2; exit 64; }; hardening_mode=$2; shift 2 ;;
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

# Require kit.conf or explicit --appdata + --compose-dir (NO hardcoded host paths)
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

if ! command -v docker >/dev/null 2>&1 || ! command -v jq >/dev/null 2>&1; then
  echo "web_nonroot_prep_error=docker_and_jq_required" >&2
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

# Render fully merged compose config into memory via `docker compose config --format json` (H2 + L3: never write secrets to temp files)
tmp_plan=""
tmp_restore=""
tmp_find=""
tmp_err=""
cleanup_tmp() {
  rm -f ${tmp_plan:+"$tmp_plan"} ${tmp_restore:+"$tmp_restore"} ${tmp_find:+"$tmp_find"} ${tmp_err:+"$tmp_err"}
}
trap cleanup_tmp EXIT

compose_args=(compose --project-directory "$compose_dir")
if [ -f "$env_file" ]; then
  compose_args+=(--env-file "$env_file")
fi
for cf in "${compose_files[@]}"; do
  compose_args+=(-f "$cf")
done
compose_args+=(config --format json)

if ! cfg_json="$(docker "${compose_args[@]}" 2>/dev/null)"; then
  echo "web_nonroot_prep_fail=compose_config_failed" >&2
  exit 1
fi
if ! jq -e '.services | type == "object"' <<<"$cfg_json" >/dev/null 2>&1; then
  echo "web_nonroot_prep_fail=compose_config_invalid_json" >&2
  exit 1
fi

anchor_relative_to_compose() {
  local p="$1"
  [ -n "$p" ] || return 0
  if [[ "$p" != /* ]]; then
    p="${compose_dir%/}/${p#./}"
  fi
  printf '%s' "$p"
}

# Discover every live host path from merged services.web.volumes (bind mounts)
state_web_src=""
offsite_src=""
backup_key_src=""
diary_src=""
hermes_tok_src=""
n8n_login_src=""
tick_tok_src=""
worktree_helper_tok_src=""
egress_ctrl_src=""

while IFS=$'\t' read -r hsrc raw_tgt; do
  [ -n "${hsrc:-}" ] && [ -n "${raw_tgt:-}" ] || continue
  hsrc="$(anchor_relative_to_compose "$hsrc")"
  case "$raw_tgt" in
    /app/server/ui-data) state_web_src="$hsrc" ;;
    /offsite) offsite_src="$hsrc" ;;
    /run/offsite/backup.key) backup_key_src="$hsrc" ;;
    /backup-src/diary) diary_src="$hsrc" ;;
    /run/hermes/dashboard.token|*hermes*token*) hermes_tok_src="$hsrc" ;;
    /run/n8n/owner-login.json|*n8n*owner-login*) n8n_login_src="$hsrc" ;;
    /run/tick-executor-secrets/token) tick_tok_src="$hsrc" ;;
    /run/code-worktree-helper-secrets/token) worktree_helper_tok_src="$hsrc" ;;
    /run/noevia-egress-control) egress_ctrl_src="$hsrc" ;;
  esac
done < <(jq -r '(.services.web.volumes // [])[] | select(.type == "bind" and .source != null and .target != null) | [.source, .target] | @tsv' <<<"$cfg_json")

# Collect ALL Diary mount sources across EVERY service in the merged compose config (H1)
all_diary_mounts=()
while IFS= read -r dm; do
  [ -n "${dm:-}" ] || continue
  all_diary_mounts+=("$(anchor_relative_to_compose "$dm")")
done < <(jq -r '
  (.services // {}) | to_entries[] | .key as $svc | (.value.volumes // [])[]
  | select(.type == "bind" and .source != null and .target != null)
  | select(($svc | test("diary"; "i")) or (.source | test("diary"; "i")) or (.target | test("diary"; "i")))
  | .source
' <<<"$cfg_json")

if [ -z "$egress_ctrl_src" ]; then
  egress_ctrl_src="$(anchor_relative_to_compose "$(read_env_key "$env_file" CODE_EGRESS_CONTROL_KEY_DIR)")"
fi
egress_gid="$(read_env_key "$env_file" CODE_EGRESS_KEY_GID)"
[ -n "$egress_gid" ] || egress_gid="$(jq -r '.services.web.environment.CODE_EGRESS_KEY_GID // empty' <<<"$cfg_json")"
[ -n "$egress_gid" ] || egress_gid="1006"

# H1: Hard Diary-seal & system-root walk guard
assert_safe_walk_root() {
  local cat="$1" root="$2"
  [ -n "$root" ] || return 0
  root="$(anchor_relative_to_compose "$root")"
  local r_canon=""
  if ! r_canon="$(readlink -m -- "$root" 2>/dev/null)" || [ -z "$r_canon" ]; then
    echo "web_nonroot_prep_fail=walk_root_canonicalize_failed:${cat}" >&2
    exit 1
  fi
  if [[ "$r_canon" != /* ]]; then
    echo "web_nonroot_prep_fail=walk_root_not_absolute:${cat}" >&2
    exit 1
  fi
  # Unconditionally refuse `/` and top-level system directories
  case "$r_canon" in
    /|/var|/var/lib|/etc|/mnt|/srv|/usr|/root|/home|/boot|/proc|/sys|/dev)
      echo "web_nonroot_prep_fail=system_root_walk_forbidden:${cat}:${r_canon}" >&2
      exit 1
      ;;
  esac
  if is_diary_path "$r_canon"; then
    echo "web_nonroot_prep_fail=diary_walk_forbidden:${cat}" >&2
    exit 1
  fi
  if is_cli_homes_path "$r_canon"; then
    echo "web_nonroot_prep_fail=protected_homes_walk_forbidden:${cat}" >&2
    exit 1
  fi
  local d_candidates=("/var/lib/noevia-diary")
  [ -n "$diary_src" ] && d_candidates+=("$diary_src")
  [ -n "$appdata" ] && d_candidates+=("${appdata%/}/state/diary")
  [ -n "${CONF_DIARY_STATE:-}" ] && d_candidates+=("${CONF_DIARY_STATE}")
  local dm
  for dm in "${all_diary_mounts[@]+"${all_diary_mounts[@]}"}"; do
    d_candidates+=("$dm")
  done
  local d d_canon
  for d in "${d_candidates[@]}"; do
    [ -n "$d" ] || continue
    d_canon="$(readlink -m -- "$d" 2>/dev/null || printf '%s' "$d")"
    if [ "$d_canon" = "$r_canon" ] || [[ "$d_canon" == "$r_canon/"* ]]; then
      echo "web_nonroot_prep_fail=diary_ancestor_walk_forbidden:${cat}" >&2
      exit 1
    fi
    if [[ "$r_canon" == "$d_canon/"* ]]; then
      echo "web_nonroot_prep_fail=diary_walk_forbidden:${cat}" >&2
      exit 1
    fi
  done
}

# Code mode detection matching build/web-supervisor.sh code_mode_detect
flag_val="$(read_env_key "$env_file" NOEVIA_FEATURE_CODE_HARNESS)"
if [ -z "$flag_val" ]; then flag_val="$(jq -r '.services.web.environment.NOEVIA_FEATURE_CODE_HARNESS // empty' <<<"$cfg_json")"; fi
ep_val="$(read_env_key "$env_file" CODE_HARNESS_ENDPOINT)"
if [ -z "$ep_val" ]; then ep_val="$(jq -r '.services.web.environment.CODE_HARNESS_ENDPOINT // empty' <<<"$cfg_json")"; fi
user_val="$(read_env_key "$env_file" CODE_HARNESS_USER)"
if [ -z "$user_val" ]; then user_val="$(jq -r '.services.web.environment.CODE_HARNESS_USER // empty' <<<"$cfg_json")"; fi

flag_lc="${flag_val,,}"
code_mode="unknown"
case "$flag_lc" in
  true|1|yes|on) code_mode="on" ;;
  false|0|no|off) code_mode="off" ;;
  *)
    if [ -n "$ep_val" ] || [ -n "$user_val" ]; then code_mode="on"; fi
    ;;
esac

# Worktree helper detection matching build/web-supervisor.sh worktree_helper_configured (#4325)
wt_sock_val="$(jq -r '.services.web.environment.NOEVIA_CODE_WORKTREE_HELPER_SOCKET // empty' <<<"$cfg_json")"
if [ -z "$wt_sock_val" ]; then wt_sock_val="$(read_env_key "$env_file" NOEVIA_CODE_WORKTREE_HELPER_SOCKET)"; fi
wt_tok_val="$(jq -r '.services.web.environment.NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE // empty' <<<"$cfg_json")"
if [ -z "$wt_tok_val" ]; then wt_tok_val="$(read_env_key "$env_file" NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE)"; fi
worktree_helper_configured=0
if [ -n "$wt_sock_val" ] && [ -n "$wt_tok_val" ] \
  && [[ "$wt_sock_val" == /* ]] && [[ "$wt_sock_val" != *..* ]] && ! is_diary_path "$wt_sock_val" \
  && [[ "$wt_tok_val" == /* ]] && [[ "$wt_tok_val" != *..* ]] && ! is_diary_path "$wt_tok_val" \
  && jq -e '.services["code-worktree-helper"] | type == "object"' <<<"$cfg_json" >/dev/null 2>&1; then
  worktree_helper_configured=1
fi

# ---- plan subcommand (read-only recursive ownership plan + restore manifest) ----
if [ "$subcmd" = plan ]; then
  if [ -n "$plan_out" ] && [ -L "$plan_out" ]; then
    echo "web_nonroot_prep_fail=plan_out_symlink_forbidden:${plan_out}" >&2
    exit 1
  fi
  if [ -n "$restore_out" ] && [ -L "$restore_out" ]; then
    echo "web_nonroot_prep_fail=restore_out_symlink_forbidden:${restore_out}" >&2
    exit 1
  fi

  tmp_plan="$(mktemp)"
  tmp_restore="$(mktemp)"
  tmp_find="$(mktemp)"
  tmp_err="$(mktemp)"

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
    [ -n "$root" ] || return 0
    assert_safe_walk_root "$cat" "$root"
    [ -d "$root" ] && [ ! -L "$root" ] || return 0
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

  # reduced-root mode requires ZERO host ownership changes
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
    plan_secret_file "code_worktree_helper_token" "$worktree_helper_tok_src" "0440"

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
  [ -n "$cur_egress_uid" ] || cur_egress_uid="$(jq -r '.services.web.environment.CODE_EGRESS_KEY_UID // empty' <<<"$cfg_json")"
  cur_egress_ctrl_uid="$(read_env_key "$env_file" CODE_EGRESS_CONTROL_KEY_UID)"
  [ -n "$cur_egress_ctrl_uid" ] || cur_egress_ctrl_uid="$(jq -r '.services["egress-rs"].environment.CODE_EGRESS_CONTROL_KEY_UID // empty' <<<"$cfg_json")"
  cur_cli_uid="$(read_env_key "$env_file" CLI_RUNNER_PEER_UID)"
  [ -n "$cur_cli_uid" ] || cur_cli_uid="$(jq -r '.services["cli-runner"].environment.CLI_RUNNER_PEER_UID // .services.web.environment.CLI_RUNNER_PEER_UID // empty' <<<"$cfg_json")"
  cur_tick_uid="$(read_env_key "$env_file" TICK_EXECUTOR_PEER_UID)"
  [ -n "$cur_tick_uid" ] || cur_tick_uid="$(jq -r '.services["tick-executor"].environment.TICK_EXECUTOR_PEER_UID // empty' <<<"$cfg_json")"
  cur_web_uid="$(read_env_key "$env_file" NOEVIA_WEB_UID)"

  if [ "$hardening_mode" = "reduced-root" ]; then
    env_line="# ENV_UID_CHANGES none (reduced-root mode: web runs 0:0 with CAP_CHOWN,CAP_DAC_OVERRIDE,CAP_FOWNER; zero host ownership changes required)"
  else
    env_line="# ENV_UID_CHANGES CODE_EGRESS_KEY_UID=${cur_egress_uid:-unset}->${want_uid} CODE_EGRESS_CONTROL_KEY_UID=${cur_egress_ctrl_uid:-unset}->${want_uid} CLI_RUNNER_PEER_UID=${cur_cli_uid:-unset}->${want_uid} TICK_EXECUTOR_PEER_UID=${cur_tick_uid:-unset}->${want_uid} NOEVIA_WEB_UID=${cur_web_uid:-unset}->${want_uid}"
  fi

  header="# prep-web-nonroot plan hardening_mode=${hardening_mode} target=${want_uid}:${want_gid} code_mode=${code_mode} total_changes=${total_changes}
# DIARY_STAT_ONLY ${diary_note}
${env_line}
# COUNTS state_web=${cat_counts[state_web]:-0} offsite=${cat_counts[offsite]:-0} offsite_backup_key=${cat_counts[offsite_backup_key]:-0} hermes_dashboard_token=${cat_counts[hermes_dashboard_token]:-0} n8n_owner_login=${cat_counts[n8n_owner_login]:-0} tick_executor_token=${cat_counts[tick_executor_token]:-0} code_worktree_helper_token=${cat_counts[code_worktree_helper_token]:-0} egress_control=${cat_counts[egress_control]:-0} egress_issuer=${cat_counts[egress_issuer]:-0}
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

# Explicit reduced-root mode (Code mode on): validate merged services.web JSON directly (H2)
if [ "$hardening_mode" = "reduced-root" ]; then
  if ! jq -e '.services.web | type == "object"' <<<"$cfg_json" >/dev/null 2>&1; then
    fail_item "reduced_root:missing_services_web"
  else
    w_priv="$(jq -r '.services.web.privileged // false' <<<"$cfg_json")"
    if [ "$w_priv" != "false" ]; then
      fail_item "reduced_root:privileged_forbidden"
    fi

    w_user="$(jq -r '.services.web.user // empty' <<<"$cfg_json")"
    if [ "$w_user" != "0:0" ] && [ "$w_user" != "0" ]; then
      fail_item "reduced_root:missing_user_0_0"
    fi

    if ! jq -e '(.services.web.cap_drop // []) | index("ALL") != null' <<<"$cfg_json" >/dev/null 2>&1; then
      fail_item "reduced_root:missing_cap_drop_ALL"
    fi

    sorted_caps="$(jq -r '(.services.web.cap_add // [])[]' <<<"$cfg_json" | sed -e '/^$/d' -e 's/^CAP_//' | sort -u | paste -sd, -)"
    if [ "$sorted_caps" != "CHOWN,DAC_OVERRIDE,FOWNER" ]; then
      fail_item "reduced_root:cap_add_mismatch:${sorted_caps:-empty}"
    fi

    if jq -e '(.services.web.security_opt // []) | map(select(test("^no-new-privileges"; "i"))) | (length > 0) and any(test("^no-new-privileges([:=](true|t|1))?$"; "i") | not)' <<<"$cfg_json" >/dev/null 2>&1; then
      fail_item "reduced_root:no_new_privileges_disabled"
    elif ! jq -e '(.services.web.security_opt // []) | any(test("^no-new-privileges([:=](true|t|1))?$"; "i"))' <<<"$cfg_json" >/dev/null 2>&1; then
      fail_item "reduced_root:missing_no_new_privileges"
    fi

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
    done < <(jq -r '(.services.web.command // []) | if type == "array" then .[] else split(" ")[] end' <<<"$cfg_json")
    if [ "$cmd_ok_req" != 1 ] || [ "$cmd_ok_root" != 1 ]; then
      fail_item "reduced_root:missing_require_hardened_root_b"
    fi
  fi

  if [ "$FAILS" -gt 0 ]; then exit 1; fi
  echo "web_nonroot_prep=ok mode=check hardening_mode=reduced-root code_mode=$code_mode"
  exit 0
fi

# Unprivileged mode checks
if [ "$code_mode" = "on" ] && [ "$worktree_helper_configured" != 1 ]; then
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
  local tmp_cnt tmp_lerr bad_entries
  tmp_cnt="$(mktemp)"; tmp_lerr="$(mktemp)"
  if [ "$exclude_offsite_meta" = 1 ]; then
    if ! find "$root" -xdev ! -type l ! -name '.mirror-status*' ! -name '.tmp-*' \( ! -uid "$want_uid" -o ! -gid "$want_gid" \) -printf . >"$tmp_cnt" 2>"$tmp_lerr"; then
      rm -f "$tmp_cnt" "$tmp_lerr"
      fail_item "${label}:find_failed"
      return 0
    fi
  else
    if ! find "$root" -xdev ! -type l \( ! -uid "$want_uid" -o ! -gid "$want_gid" \) -printf . >"$tmp_cnt" 2>"$tmp_lerr"; then
      rm -f "$tmp_cnt" "$tmp_lerr"
      fail_item "${label}:find_failed"
      return 0
    fi
  fi
  bad_entries="$(wc -c < "$tmp_cnt" | tr -d '[:space:]')"
  rm -f "$tmp_cnt" "$tmp_lerr"
  if [ "${bad_entries:-0}" -gt 0 ]; then
    fail_item "${label}:entries_not_owned_by_${want_uid}_${want_gid}:${bad_entries}"
  fi
}

if [ -z "$state_web_src" ]; then
  fail_item "state_web:mount_not_found_in_compose"
else
  assert_safe_walk_root "state_web" "$state_web_src"
  check_writable_dir "state_web" "$state_web_src"
  if [ -d "$state_web_src" ] && [ ! -L "$state_web_src" ]; then
    check_recursive_ownership "state_web" "$state_web_src" 0
  fi
fi

if [ -n "$offsite_src" ] && { [ -e "$offsite_src" ] || [ -L "$offsite_src" ]; }; then
  assert_safe_walk_root "offsite" "$offsite_src"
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
if [ "$worktree_helper_configured" = 1 ]; then
  if [ -z "$worktree_helper_tok_src" ] || [ ! -e "$worktree_helper_tok_src" ]; then
    fail_item "code_worktree_helper_token:missing_or_unmounted"
  else
    check_secret_file "code_worktree_helper_token" "$worktree_helper_tok_src" 1
  fi
elif [ -n "$worktree_helper_tok_src" ]; then
  check_secret_file "code_worktree_helper_token" "$worktree_helper_tok_src" 1
fi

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
    if [ "$egress_gid" != "$want_gid" ]; then
      if ! jq -e --arg g "$egress_gid" '(.services.web.group_add // []) | map(tostring) | index($g) != null' <<<"$cfg_json" >/dev/null 2>&1; then
        fail_item "egress_control:web_missing_group_add_${egress_gid}"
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

# Compose checks for unprivileged mode (from merged JSON)
if ! jq -e '.services["web-init"] | type == "object"' <<<"$cfg_json" >/dev/null 2>&1; then
  fail_item "compose:missing_web_init_service"
fi
tmpfs_lines="$(jq -r '(.services.web.tmpfs // [])[]' <<<"$cfg_json")"
if ! grep -qE "^/srv/noevia-home:.*uid=${want_uid}([,[:space:]]|$)" <<<"$tmpfs_lines" \
   || ! grep -qE "^/srv/noevia-home:.*gid=${want_gid}([,[:space:]]|$)" <<<"$tmpfs_lines"; then
  fail_item "compose:missing_tmpfs_noevia_home_uid_${want_uid}_gid_${want_gid}"
fi

if [ "$FAILS" -gt 0 ]; then exit 1; fi
echo "web_nonroot_prep=ok mode=check hardening_mode=unprivileged uid=$want_uid gid=$want_gid code_mode=$code_mode"
