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
  apply|restore|policy)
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

# Trims ASCII whitespace only (matching rs/bins/web-supervisor/src/profile.rs::trim_ws
# and build/web-supervisor.sh in the C locale: space, \t, \n, \r, \x0b, \x0c).
trim_ws() {
  local s="$1" ws=$' \t\n\r\v\f'
  s="${s#"${s%%[!$ws]*}"}"
  printf '%s' "${s%"${s##*[!$ws]}"}"
}

has_control_chars() {
  local LC_ALL=C s="$1"
  [[ "$s" =~ [[:cntrl:]] ]]
}

stat_ugm() {
  stat -c '%u %g %04a' "$1" 2>/dev/null
}

is_diary_path() {
  printf '%s' "$1" | grep -qiE '(^|/)noevia-diary(/|$)|/state/diary(/|$)|/backup-src/diary(/|$)'
}

is_cli_homes_path() {
  printf '%s' "$1" | grep -qiE '(^|/)(cli-homes(\.img|\.key)?|noevia-cli-homes|noevia-secrets)(/|$)'
}

# Walk every ancestor component of an absolute path (and optionally leaf) with lstat ([ -L ]).
# Returns: 0 clean, 2 symlink parent, 3 symlink leaf, 4 unsafe path syntax.
check_path_no_symlinks() {
  local p="$1" check_leaf="${2:-0}"
  [ -n "$p" ] && [[ "$p" == /* ]] && [ "$p" != "/" ] || return 4
  if has_control_chars "$p"; then
    return 4
  fi
  local trimmed="${p%/}"
  [ -n "$trimmed" ] || return 4
  local IFS='/' comp cur=""
  local -a raw_parts=() parts=()
  read -r -a raw_parts <<<"${trimmed#/}"
  for comp in "${raw_parts[@]}"; do
    if [ -z "$comp" ] || [ "$comp" = "." ]; then
      continue
    fi
    if [ "$comp" = ".." ]; then
      return 4
    fi
    parts+=("$comp")
  done
  local n="${#parts[@]}" i
  [ "$n" -gt 0 ] || return 4
  for ((i = 0; i < n; i++)); do
    cur="${cur}/${parts[$i]}"
    if [ "$i" -lt $((n - 1)) ]; then
      if [ -L "$cur" ]; then
        return 2
      fi
    elif [ "$check_leaf" = 1 ]; then
      if [ -L "$cur" ]; then
        return 3
      fi
    fi
  done
  return 0
}

# Component-by-component O_DIRECTORY|O_NOFOLLOW walk + metadata-only lstat on the leaf.
# Never opens the file for reading and never reads or outputs file contents.
stat_secret_nofollow() {
  python3 - "$1" <<'PY'
import errno, os, stat, sys

p = sys.argv[1]
if not p or not p.startswith("/") or p == "/" or p.endswith("/"):
    print("INVALID_PATH")
    sys.exit(0)
if any(ord(ch) < 0x20 or ord(ch) == 0x7F for ch in p):
    print("INVALID_PATH")
    sys.exit(0)
parts = []
for comp in p.split("/")[1:]:
    if comp in ("", "."):
        continue
    if comp == "..":
        print("INVALID_PATH")
        sys.exit(0)
    parts.append(comp)
if not parts:
    print("INVALID_PATH")
    sys.exit(0)

dir_flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
try:
    cur_fd = os.open("/", dir_flags)
except OSError as exc:
    print(f"ERR {exc.errno}")
    sys.exit(0)

try:
    for comp in parts[:-1]:
        try:
            pst = os.lstat(comp, dir_fd=cur_fd)
        except FileNotFoundError:
            print("MISSING")
            sys.exit(0)
        except OSError as exc:
            print(f"ERR {exc.errno}")
            sys.exit(0)
        if stat.S_ISLNK(pst.st_mode):
            print("SYMLINK_PARENT")
            sys.exit(0)
        if not stat.S_ISDIR(pst.st_mode):
            print("NOT_DIR_PARENT")
            sys.exit(0)
        try:
            nxt_fd = os.open(comp, dir_flags, dir_fd=cur_fd)
        except OSError as exc:
            if exc.errno in (errno.ELOOP, errno.ENOTDIR):
                print("SYMLINK_PARENT")
            else:
                print(f"ERR {exc.errno}")
            sys.exit(0)
        os.close(cur_fd)
        cur_fd = nxt_fd

    try:
        st = os.lstat(parts[-1], dir_fd=cur_fd)
    except FileNotFoundError:
        print("MISSING")
        sys.exit(0)
    except OSError as exc:
        print(f"ERR {exc.errno}")
        sys.exit(0)

    if stat.S_ISLNK(st.st_mode):
        print("SYMLINK_LEAF")
    elif not stat.S_ISREG(st.st_mode):
        print("NOT_REGULAR")
    else:
        mode = st.st_mode & 0o7777
        print(f"REG {st.st_uid} {st.st_gid} {mode:04o} {st.st_size}")
finally:
    os.close(cur_fd)
PY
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
if [[ ! "$want_uid" =~ ^[1-9][0-9]{0,9}$ ]] || [ "$want_uid" -gt 4294967294 ] \
   || [[ ! "$want_gid" =~ ^[1-9][0-9]{0,9}$ ]] || [ "$want_gid" -gt 4294967294 ]; then
  echo "web_nonroot_prep_error=invalid_uid_gid:${want_uid}:${want_gid}" >&2
  exit 64
fi

if ! command -v docker >/dev/null 2>&1 || ! command -v jq >/dev/null 2>&1 || ! command -v python3 >/dev/null 2>&1; then
  echo "web_nonroot_prep_error=docker_jq_and_python3_required" >&2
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

compose_base_args=(compose --project-directory "$compose_dir")
if [ -f "$env_file" ]; then
  compose_base_args+=(--env-file "$env_file")
fi
for cf in "${compose_files[@]}"; do
  compose_base_args+=(-f "$cf")
done

# Discover every profile defined across compose files and enable all of them so
# profiled sidecars (code-worktree-helper, code-verify, egress-rs, cli-runner,
# tick-executor) are always rendered into cfg_json for validation.
if ! compose_profiles_raw="$(docker "${compose_base_args[@]}" config --profiles 2>/dev/null)"; then
  echo "web_nonroot_prep_fail=compose_config_failed" >&2
  exit 1
fi

compose_args=("${compose_base_args[@]}")
while IFS= read -r prof; do
  prof="$(trim_ws "$prof")"
  [ -n "$prof" ] || continue
  compose_args+=("--profile=${prof}")
done < <(printf "%s\n" "$compose_profiles_raw" | sort -u)
compose_args+=(config --format json)

if ! cfg_json="$(docker "${compose_args[@]}" 2>/dev/null)"; then
  echo "web_nonroot_prep_fail=compose_config_failed" >&2
  exit 1
fi
if ! jq -e '.services | type == "object"' <<<"$cfg_json" >/dev/null 2>&1; then
  echo "web_nonroot_prep_fail=compose_config_invalid_json" >&2
  exit 1
fi

has_service() {
  jq -e --arg s "$1" '.services[$s] | type == "object"' <<<"$cfg_json" >/dev/null 2>&1
}

service_has_env() {
  jq -e --arg s "$1" --arg k "$2" '(.services[$s].environment // {}) | has($k)' <<<"$cfg_json" >/dev/null 2>&1
}

service_env_val() {
  jq -r --arg s "$1" --arg k "$2" '
    if ((.services[$s].environment // {}) | has($k)) then
      (.services[$s].environment[$k] // "") | tostring
    else
      ""
    end
  ' <<<"$cfg_json"
}

# Resolve effective service env var matching Docker Compose semantics:
# - If the owning service exists in cfg_json, its rendered .environment wins strictly (.env cannot mask it).
# - Otherwise fall back to optional secondary service, then .env.
resolve_peer_uid() {
  local svc="$1" var="$2" fallback_svc="${3:-}" v=""
  if has_service "$svc"; then
    v="$(service_env_val "$svc" "$var")"
  elif [ -n "$fallback_svc" ] && service_has_env "$fallback_svc" "$var"; then
    v="$(service_env_val "$fallback_svc" "$var")"
  else
    v="$(read_env_key "$env_file" "$var")"
  fi
  trim_ws "$v"
}

# For web-owned keys: rendered services.web.environment wins over .env (even if empty/0);
# fall back to .env only if key is absent from services.web.environment.
resolve_web_then_env() {
  local var="$1" v=""
  if service_has_env "web" "$var"; then
    v="$(service_env_val "web" "$var")"
  else
    v="$(read_env_key "$env_file" "$var")"
  fi
  trim_ws "$v"
}

anchor_relative_to_compose() {
  local p="$1"
  [ -n "$p" ] || return 0
  if [[ "$p" != /* ]]; then
    p="${compose_dir%/}/${p#./}"
  fi
  printf '%s' "$p"
}

WT_TOKEN_MOUNT_TARGET="/run/code-worktree-helper-secrets/token"

# Discover every live host path from merged services.web.volumes (bind mounts)
state_web_src=""
offsite_src=""
backup_key_src=""
diary_src=""
hermes_tok_src=""
n8n_login_src=""
project_store_tok_src=""
tick_tok_src=""
worktree_helper_tok_src=""
egress_ctrl_src=""
egress_ctrl_mounted=0

project_store_tok_target="$(trim_ws "$(service_env_val "web" "NOEVIA_PROJECT_STORE_TOKEN_FILE")")"

while IFS=$'\t' read -r hsrc raw_tgt; do
  [ -n "${hsrc:-}" ] && [ -n "${raw_tgt:-}" ] || continue
  hsrc="$(anchor_relative_to_compose "$hsrc")"
  if [ -n "$project_store_tok_target" ] && [ "$raw_tgt" = "$project_store_tok_target" ]; then
    project_store_tok_src="$hsrc"
    continue
  fi
  case "$raw_tgt" in
    /app/server/ui-data) state_web_src="$hsrc" ;;
    /offsite) offsite_src="$hsrc" ;;
    /run/offsite/backup.key) backup_key_src="$hsrc" ;;
    /backup-src/diary) diary_src="$hsrc" ;;
    /run/hermes/dashboard.token|*hermes*token*) hermes_tok_src="$hsrc" ;;
    /run/n8n/owner-login.json|*n8n*owner-login*) n8n_login_src="$hsrc" ;;
    /run/tick-executor-secrets/token) tick_tok_src="$hsrc" ;;
    /run/code-worktree-helper-secrets/token) worktree_helper_tok_src="$hsrc" ;;
    /run/noevia-egress-control) egress_ctrl_src="$hsrc"; egress_ctrl_mounted=1 ;;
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

# Compose-resolved CODE_EGRESS_KEY_GID wins over .env
egress_gid_explicit=0
if service_has_env "web" "CODE_EGRESS_KEY_GID"; then
  egress_gid="$(trim_ws "$(service_env_val "web" "CODE_EGRESS_KEY_GID")")"
  egress_gid_explicit=1
elif service_has_env "egress-rs" "CODE_EGRESS_CONTROL_KEY_GID"; then
  egress_gid="$(trim_ws "$(service_env_val "egress-rs" "CODE_EGRESS_CONTROL_KEY_GID")")"
  egress_gid_explicit=1
else
  egress_gid="$(trim_ws "$(read_env_key "$env_file" CODE_EGRESS_KEY_GID)")"
  if [ -n "$egress_gid" ]; then
    egress_gid_explicit=1
  else
    egress_gid="1006"
  fi
fi

# Load derived secret-file ownership & mode policy from the single table in prep-web-nonroot-apply.py.
declare -A SEC_POLICY_KIND=()
declare -A SEC_OWNER_UID=()
declare -A SEC_OWNER_GID=()
declare -A SEC_PLAN_MODE=()
declare -A SEC_CHECK_MODES=()
declare -A SEC_MIN_SIZE=()
declare -A SEC_MAX_SIZE=()

policy_egress_gid="$egress_gid"
if [[ ! "$policy_egress_gid" =~ ^[1-9][0-9]{0,9}$ ]] || [ "$policy_egress_gid" -gt 4294967294 ]; then
  policy_egress_gid="1006"
fi
if ! policy_tsv="$(python3 "$HERE/prep-web-nonroot-apply.py" policy --uid "$want_uid" --gid "$want_gid" --egress-gid "$policy_egress_gid" --format tsv)"; then
  echo "web_nonroot_prep_fail=secret_policy_load_failed" >&2
  exit 1
fi
while IFS=$'\t' read -r p_cat p_kind _p_readers _p_writer p_uid p_gid p_plan_m p_check_ms p_min_sz p_max_sz; do
  [ -n "${p_cat:-}" ] || continue
  SEC_POLICY_KIND["$p_cat"]="$p_kind"
  SEC_OWNER_UID["$p_cat"]="$p_uid"
  SEC_OWNER_GID["$p_cat"]="$p_gid"
  SEC_PLAN_MODE["$p_cat"]="$p_plan_m"
  SEC_CHECK_MODES["$p_cat"]="$p_check_ms"
  SEC_MIN_SIZE["$p_cat"]="$p_min_sz"
  SEC_MAX_SIZE["$p_cat"]="$p_max_sz"
done <<<"$policy_tsv"

# Canonicalized Diary exclusion guard: refuses raw or symlink-resolved paths into any Diary mount/root
is_diary_canon_path() {
  local p="$1" p_canon="" d d_canon
  [ -n "$p" ] || return 1
  if is_diary_path "$p"; then
    return 0
  fi
  if ! p_canon="$(readlink -m -- "$p" 2>/dev/null)" || [ -z "$p_canon" ]; then
    return 0
  fi
  if is_diary_path "$p_canon"; then
    return 0
  fi
  local d_candidates=("/var/lib/noevia-diary")
  [ -n "$diary_src" ] && d_candidates+=("$diary_src")
  [ -n "$appdata" ] && d_candidates+=("${appdata%/}/state/diary")
  [ -n "${CONF_DIARY_STATE:-}" ] && d_candidates+=("${CONF_DIARY_STATE}")
  local dm
  for dm in "${all_diary_mounts[@]+"${all_diary_mounts[@]}"}"; do
    d_candidates+=("$dm")
  done
  for d in "${d_candidates[@]}"; do
    [ -n "$d" ] || continue
    d_canon="$(readlink -m -- "$d" 2>/dev/null || printf '%s' "$d")"
    if [ "$p_canon" = "$d_canon" ] || [[ "$p_canon" == "$d_canon/"* ]]; then
      return 0
    fi
  done
  return 1
}

# H1: Hard Diary-seal, system-root, and ancestor-symlink walk guard
assert_safe_walk_root() {
  local cat="$1" root="$2" is_parent_dir="${3:-0}"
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
  local sym_rc=0
  check_path_no_symlinks "$root" 1 || sym_rc=$?
  if [ "$sym_rc" -eq 2 ] || { [ "$sym_rc" -eq 3 ] && [ "$is_parent_dir" = 1 ]; }; then
    echo "web_nonroot_prep_fail=symlink_parent_forbidden:${cat}" >&2
    exit 1
  elif [ "$sym_rc" -eq 3 ]; then
    echo "web_nonroot_prep_fail=symlink_root_forbidden:${cat}" >&2
    exit 1
  elif [ "$sym_rc" -ne 0 ]; then
    echo "web_nonroot_prep_fail=unsafe_walk_root_path:${cat}" >&2
    exit 1
  fi
}

# Peer / key UID resolution (compose environment wins over .env)
cur_egress_uid="$(resolve_web_then_env CODE_EGRESS_KEY_UID)"
cur_egress_ctrl_uid="$(resolve_peer_uid "egress-rs" CODE_EGRESS_CONTROL_KEY_UID)"
cur_cli_uid="$(resolve_peer_uid "cli-runner" CLI_RUNNER_PEER_UID "web")"
cur_tick_uid="$(resolve_peer_uid "tick-executor" TICK_EXECUTOR_PEER_UID)"
cur_wt_peer_uid="$(resolve_peer_uid "code-worktree-helper" WORKTREE_HELPER_PEER_UID)"
cur_verify_uid="$(resolve_peer_uid "code-verify" VERIFY_PEER_UID)"
cur_web_uid="$(resolve_web_then_env NOEVIA_WEB_UID)"

# Code mode detection matching build/web-supervisor.sh code_mode_detect & profile.rs (compose wins over .env)
flag_val="$(resolve_web_then_env NOEVIA_FEATURE_CODE_HARNESS)"
ep_val="$(resolve_web_then_env CODE_HARNESS_ENDPOINT)"
user_val="$(resolve_web_then_env CODE_HARNESS_USER)"

flag_lc="${flag_val,,}"
code_mode="unknown"
case "$flag_lc" in
  true|1|yes|on) code_mode="on" ;;
  false|0|no|off) code_mode="off" ;;
  *)
    if [ -n "$ep_val" ] || [ -n "$user_val" ]; then code_mode="on"; fi
    ;;
esac

# Worktree helper validation matching build/web-supervisor.sh / rs/bins/web-supervisor/src/profile.rs
# + strict compose parity checks on web and code-worktree-helper.
is_valid_helper_abs_path() {
  local p="$1"
  [ -n "$p" ] || return 1
  [[ "$p" == /* ]] || return 1
  [ "$p" != "/" ] || return 1
  [[ "$p" != */ ]] || return 1
  [[ "$p" != *..* ]] || return 1
  ! has_control_chars "$p" || return 1
  ! is_diary_path "$p" || return 1
  case "$p" in
    /etc|/etc/*|/proc|/proc/*|/sys|/sys/*|/dev|/dev/*|/boot|/boot/*|/root|/root/*|/usr|/usr/*)
      return 1
      ;;
  esac
  return 0
}

# Strictly from rendered services.web.environment ONLY (NO .env fallback!)
wt_sock_val="$(trim_ws "$(service_env_val "web" "NOEVIA_CODE_WORKTREE_HELPER_SOCKET")")"
wt_tok_val="$(trim_ws "$(service_env_val "web" "NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE")")"
wt_helper_reasons=()

validate_worktree_helper() {
  wt_helper_reasons=()
  local ok=1

  if ! is_valid_helper_abs_path "$wt_sock_val"; then
    wt_helper_reasons+=("code_worktree_helper:invalid_or_missing_web_socket_env")
    ok=0
  fi
  if ! is_valid_helper_abs_path "$wt_tok_val"; then
    wt_helper_reasons+=("code_worktree_helper:invalid_or_missing_web_token_env")
    ok=0
  fi

  if [ -n "$wt_tok_val" ] && [ "$wt_tok_val" != "$WT_TOKEN_MOUNT_TARGET" ]; then
    wt_helper_reasons+=("code_worktree_helper:token_env_path_mismatch:${wt_tok_val}")
    ok=0
  fi

  local web_tok_ro=""
  web_tok_ro="$(jq -r --arg tgt "$WT_TOKEN_MOUNT_TARGET" '
    [(.services.web.volumes // [])[] | select(.type == "bind" and .target == $tgt and .source != null and (.source | length > 0))]
    | if length == 0 then "missing"
      elif all(.read_only == true) then "ro"
      else "rw" end
  ' <<<"$cfg_json")"
  if [ "$web_tok_ro" = "missing" ]; then
    wt_helper_reasons+=("code_worktree_helper:web_missing_token_mount")
    ok=0
  elif [ "$web_tok_ro" != "ro" ]; then
    wt_helper_reasons+=("code_worktree_helper:web_token_mount_must_be_ro")
    ok=0
  fi

  local wt_sock_dir="" web_sock_src=""
  if is_valid_helper_abs_path "$wt_sock_val"; then
    wt_sock_dir="$(dirname -- "$wt_sock_val")"
    if [ -z "$wt_sock_dir" ] || [ "$wt_sock_dir" = "/" ]; then
      wt_helper_reasons+=("code_worktree_helper:invalid_socket_dir")
      ok=0
    else
      local web_sock_state=""
      web_sock_state="$(jq -r --arg tgt "$wt_sock_dir" '
        [(.services.web.volumes // [])[] | select(.target == $tgt and .source != null and (.source | length > 0))]
        | if length == 0 then "missing"
          elif all(.read_only == true) then "ro"
          else "rw" end
      ' <<<"$cfg_json")"
      if [ "$web_sock_state" = "missing" ]; then
        wt_helper_reasons+=("code_worktree_helper:web_missing_socket_mount")
        ok=0
      elif [ "$web_sock_state" != "ro" ]; then
        wt_helper_reasons+=("code_worktree_helper:web_socket_mount_must_be_ro")
        ok=0
      else
        web_sock_src="$(jq -r --arg tgt "$wt_sock_dir" '
          (.services.web.volumes // [])[] | select(.target == $tgt and .source != null) | .source
        ' <<<"$cfg_json" | head -n 1)"
      fi
    fi
  fi

  if ! has_service "code-worktree-helper"; then
    wt_helper_reasons+=("code_worktree_helper:missing_service")
    ok=0
  else
    local h_user h_peer h_sock h_tok h_priv h_net h_ro h_caps h_tok_state h_tok_src h_sock_state h_sock_src
    h_user="$(jq -r '.services["code-worktree-helper"].user // empty' <<<"$cfg_json")"
    if [ "$h_user" != "0:${want_gid}" ]; then
      wt_helper_reasons+=("code_worktree_helper:user_expected_0_${want_gid}_got_${h_user:-unset}")
      ok=0
    fi

    h_peer="$(trim_ws "$(service_env_val "code-worktree-helper" "WORKTREE_HELPER_PEER_UID")")"
    if [ "$h_peer" != "$want_uid" ]; then
      wt_helper_reasons+=("code_worktree_helper:peer_uid_expected_${want_uid}_got_${h_peer:-unset}")
      ok=0
    fi

    h_sock="$(trim_ws "$(service_env_val "code-worktree-helper" "WORKTREE_HELPER_SOCKET")")"
    if [ -n "$wt_sock_val" ] && [ "$h_sock" != "$wt_sock_val" ]; then
      wt_helper_reasons+=("code_worktree_helper:helper_socket_env_mismatch")
      ok=0
    fi

    h_tok="$(trim_ws "$(service_env_val "code-worktree-helper" "WORKTREE_HELPER_TOKEN_FILE")")"
    if [ -n "$wt_tok_val" ] && [ "$h_tok" != "$wt_tok_val" ]; then
      wt_helper_reasons+=("code_worktree_helper:helper_token_env_mismatch")
      ok=0
    fi

    if [ -n "$wt_sock_dir" ] && [ "$wt_sock_dir" != "/" ]; then
      h_sock_state="$(jq -r --arg tgt "$wt_sock_dir" '
        [(.services["code-worktree-helper"].volumes // [])[] | select(.target == $tgt and .source != null and (.source | length > 0))]
        | if length == 0 then "missing"
          elif any(.read_only == true) then "ro"
          else "rw" end
      ' <<<"$cfg_json")"
      if [ "$h_sock_state" = "missing" ]; then
        wt_helper_reasons+=("code_worktree_helper:helper_missing_socket_mount")
        ok=0
      elif [ "$h_sock_state" = "ro" ]; then
        wt_helper_reasons+=("code_worktree_helper:helper_socket_mount_must_be_rw")
        ok=0
      else
        h_sock_src="$(jq -r --arg tgt "$wt_sock_dir" '
          (.services["code-worktree-helper"].volumes // [])[] | select(.target == $tgt and .source != null) | .source
        ' <<<"$cfg_json" | head -n 1)"
        if [ -n "$web_sock_src" ] && [ "$h_sock_src" != "$web_sock_src" ]; then
          wt_helper_reasons+=("code_worktree_helper:socket_mount_source_mismatch")
          ok=0
        fi
      fi
    fi

    h_tok_state="$(jq -r --arg tgt "$WT_TOKEN_MOUNT_TARGET" '
      [(.services["code-worktree-helper"].volumes // [])[] | select(.type == "bind" and .target == $tgt and .source != null and (.source | length > 0))]
      | if length == 0 then "missing"
        elif all(.read_only == true) then "ro"
        else "rw" end
    ' <<<"$cfg_json")"
    if [ "$h_tok_state" = "missing" ]; then
      wt_helper_reasons+=("code_worktree_helper:helper_missing_token_mount")
      ok=0
    elif [ "$h_tok_state" != "ro" ]; then
      wt_helper_reasons+=("code_worktree_helper:helper_token_mount_must_be_ro")
      ok=0
    else
      h_tok_src="$(jq -r --arg tgt "$WT_TOKEN_MOUNT_TARGET" '
        (.services["code-worktree-helper"].volumes // [])[] | select(.type == "bind" and .target == $tgt and .source != null) | .source
      ' <<<"$cfg_json" | head -n 1)"
      h_tok_src="$(anchor_relative_to_compose "$h_tok_src")"
      if [ -n "$worktree_helper_tok_src" ] && [ "$h_tok_src" != "$worktree_helper_tok_src" ]; then
        wt_helper_reasons+=("code_worktree_helper:token_mount_source_mismatch")
        ok=0
      fi
    fi

    h_priv="$(jq -r '.services["code-worktree-helper"].privileged // false' <<<"$cfg_json")"
    if [ "$h_priv" != "false" ]; then
      wt_helper_reasons+=("code_worktree_helper:privileged_forbidden")
      ok=0
    fi
    h_net="$(jq -r '.services["code-worktree-helper"].network_mode // empty' <<<"$cfg_json")"
    if [ "$h_net" != "none" ]; then
      wt_helper_reasons+=("code_worktree_helper:network_mode_must_be_none")
      ok=0
    fi
    h_ro="$(jq -r '.services["code-worktree-helper"].read_only // false' <<<"$cfg_json")"
    if [ "$h_ro" != "true" ]; then
      wt_helper_reasons+=("code_worktree_helper:read_only_required")
      ok=0
    fi
    if ! jq -e '(.services["code-worktree-helper"].cap_drop // []) | index("ALL") != null' <<<"$cfg_json" >/dev/null 2>&1; then
      wt_helper_reasons+=("code_worktree_helper:missing_cap_drop_ALL")
      ok=0
    fi
    h_caps="$(jq -r '(.services["code-worktree-helper"].cap_add // [])[]' <<<"$cfg_json" | sed -e '/^$/d' -e 's/^CAP_//' | sort -u | paste -sd, -)"
    if [ "$h_caps" != "CHOWN,DAC_OVERRIDE,FOWNER" ]; then
      wt_helper_reasons+=("code_worktree_helper:cap_add_mismatch:${h_caps:-empty}")
      ok=0
    fi
    if jq -e '(.services["code-worktree-helper"].security_opt // []) | map(select(test("^no-new-privileges"; "i"))) | (length > 0) and any(test("^no-new-privileges([:=](true|t|1))?$"; "i") | not)' <<<"$cfg_json" >/dev/null 2>&1; then
      wt_helper_reasons+=("code_worktree_helper:no_new_privileges_disabled")
      ok=0
    elif ! jq -e '(.services["code-worktree-helper"].security_opt // []) | any(test("^no-new-privileges([:=](true|t|1))?$"; "i"))' <<<"$cfg_json" >/dev/null 2>&1; then
      wt_helper_reasons+=("code_worktree_helper:missing_no_new_privileges")
      ok=0
    fi
    if jq -e '(.services["code-worktree-helper"].volumes // []) | any(((.source // "") | test("docker\\.sock|diary"; "i")) or ((.target // "") | test("docker\\.sock|diary"; "i")))' <<<"$cfg_json" >/dev/null 2>&1; then
      wt_helper_reasons+=("code_worktree_helper:forbidden_mount")
      ok=0
    fi
  fi

  [ "$ok" = 1 ]
}

worktree_helper_configured=0
if validate_worktree_helper; then
  worktree_helper_configured=1
fi

# ---- plan subcommand (read-only recursive ownership plan + restore manifest) ----
if [ "$subcmd" = plan ]; then
  check_out_path_safe() {
    local label="$1" outp="$2"
    [ -n "$outp" ] || return 0
    if [ -L "$outp" ]; then
      echo "web_nonroot_prep_fail=${label}_symlink_forbidden:${outp}" >&2
      exit 1
    fi
    local abs_out="$outp"
    [[ "$abs_out" == /* ]] || abs_out="${PWD%/}/${abs_out#./}"
    local sym_rc=0
    check_path_no_symlinks "$abs_out" 1 || sym_rc=$?
    if [ "$sym_rc" -eq 2 ] || [ "$sym_rc" -eq 3 ]; then
      echo "web_nonroot_prep_fail=${label}_symlink_forbidden:${outp}" >&2
      exit 1
    fi
  }
  check_out_path_safe "plan_out" "$plan_out"
  check_out_path_safe "restore_out" "$restore_out"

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
    if is_diary_canon_path "$p"; then
      echo "web_nonroot_prep_fail=diary_path_forbidden_in_plan:${cat}" >&2
      exit 1
    fi
    local sym_rc=0
    check_path_no_symlinks "$p" 1 || sym_rc=$?
    if [ "$sym_rc" -eq 2 ]; then
      echo "web_nonroot_prep_fail=symlink_parent_forbidden:${cat}" >&2
      exit 1
    elif [ "$sym_rc" -eq 3 ]; then
      echo "web_nonroot_prep_fail=symlink_path_forbidden:${cat}" >&2
      exit 1
    elif [ "$sym_rc" -ne 0 ]; then
      echo "web_nonroot_prep_fail=unsafe_plan_path:${cat}" >&2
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
    local cat="$1" p="$2"
    [ -n "$p" ] || return 0
    local want_u="${SEC_OWNER_UID[$cat]:-}" want_g="${SEC_OWNER_GID[$cat]:-}" want_m="${SEC_PLAN_MODE[$cat]:-}"
    if [ -z "$want_u" ] || [ -z "$want_g" ] || [ -z "$want_m" ]; then
      echo "web_nonroot_prep_fail=${cat}:missing_secret_policy" >&2
      exit 1
    fi
    p="$(anchor_relative_to_compose "$p")"
    if is_diary_canon_path "$p"; then
      echo "web_nonroot_prep_fail=diary_path_forbidden_in_plan:${cat}" >&2
      exit 1
    fi
    assert_safe_walk_root "$cat" "$(dirname -- "$p")" 1
    local kind u g m sz
    read -r kind u g m sz < <(stat_secret_nofollow "$p") || {
      echo "web_nonroot_prep_fail=${cat}:stat_failed" >&2
      exit 1
    }
    case "$kind" in
      MISSING) return 0 ;;
      SYMLINK_PARENT)
        echo "web_nonroot_prep_fail=${cat}:symlink_parent" >&2
        exit 1
        ;;
      SYMLINK_LEAF)
        echo "web_nonroot_prep_fail=${cat}:symlink_forbidden" >&2
        exit 1
        ;;
      NOT_DIR_PARENT)
        echo "web_nonroot_prep_fail=${cat}:parent_not_directory" >&2
        exit 1
        ;;
      NOT_REGULAR)
        echo "web_nonroot_prep_fail=${cat}:not_regular_file" >&2
        exit 1
        ;;
      REG)
        if [ "${u}:${g}" != "${want_u}:${want_g}" ] || [ "$m" != "$want_m" ]; then
          emit_change "CHOWN_CHMOD" "$cat" "${u}:${g}" "$m" "${want_u}:${want_g}" "$want_m" "$p"
        fi
        ;;
      *)
        echo "web_nonroot_prep_fail=${cat}:stat_failed" >&2
        exit 1
        ;;
    esac
  }

  # reduced-root mode requires ZERO host ownership changes
  if [ "$hardening_mode" = "unprivileged" ]; then
    if [ -z "$state_web_src" ]; then
      echo "web_nonroot_prep_fail=state_web:mount_not_found_in_compose" >&2
      exit 1
    fi
    if [ "$egress_ctrl_mounted" = 1 ] || has_service "egress-rs" || [ "$egress_gid_explicit" = 1 ] || [ -n "$egress_ctrl_src" ]; then
      if [[ ! "$egress_gid" =~ ^[1-9][0-9]{0,9}$ ]] || [ "$egress_gid" -gt 4294967294 ]; then
        echo "web_nonroot_prep_fail=egress_control:invalid_egress_gid:${egress_gid:-empty}" >&2
        exit 1
      fi
    fi

    plan_recursive_dir "state_web" "$state_web_src" 0
    plan_recursive_dir "offsite" "$offsite_src" 1
    plan_secret_file "offsite_backup_key" "$backup_key_src"
    plan_secret_file "hermes_dashboard_token" "$hermes_tok_src"
    plan_secret_file "n8n_owner_login" "$n8n_login_src"
    plan_secret_file "project_store_token" "$project_store_tok_src"
    plan_secret_file "tick_executor_token" "$tick_tok_src"
    plan_secret_file "code_worktree_helper_token" "$worktree_helper_tok_src"

    if [ -n "$egress_ctrl_src" ] && { [ -e "$egress_ctrl_src" ] || [ -L "$egress_ctrl_src" ]; }; then
      assert_safe_walk_root "egress_control" "$egress_ctrl_src"
      if [ -d "$egress_ctrl_src" ] && [ ! -L "$egress_ctrl_src" ]; then
        ec_uid="${SEC_OWNER_UID[egress_control]}"
        ec_gid="${SEC_OWNER_GID[egress_control]}"
        ec_key_mode="${SEC_PLAN_MODE[egress_control]}"
        read -r u g m < <(stat_ugm "$egress_ctrl_src") || true
        if [ -n "${u:-}" ] && { [ "${u}:${g}" != "${ec_uid}:${ec_gid}" ] || [ "$m" != "0750" ]; }; then
          emit_change "CHOWN_CHMOD" "egress_control" "${u}:${g}" "$m" "${ec_uid}:${ec_gid}" "0750" "$egress_ctrl_src"
        fi
        if [ -L "$egress_ctrl_src/current.key" ]; then
          echo "web_nonroot_prep_fail=egress_control_key:symlink_forbidden" >&2
          exit 1
        elif [ -f "$egress_ctrl_src/current.key" ]; then
          read -r u g m < <(stat_ugm "$egress_ctrl_src/current.key") || true
          if [ -n "${u:-}" ] && { [ "${u}:${g}" != "${ec_uid}:${ec_gid}" ] || [ "$m" != "$ec_key_mode" ]; }; then
            emit_change "CHOWN_CHMOD" "egress_control" "${u}:${g}" "$m" "${ec_uid}:${ec_gid}" "$ec_key_mode" "$egress_ctrl_src/current.key"
          fi
        fi
        if [ -d "$egress_ctrl_src/issuer" ] && [ ! -L "$egress_ctrl_src/issuer" ]; then
          plan_recursive_dir "egress_issuer" "$egress_ctrl_src/issuer" 0
        fi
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

  if [ "$hardening_mode" = "reduced-root" ]; then
    env_line="# ENV_UID_CHANGES none (reduced-root mode: web runs 0:0 with CAP_CHOWN,CAP_DAC_OVERRIDE,CAP_FOWNER; zero host ownership changes required)"
  else
    env_line="# ENV_UID_CHANGES CODE_EGRESS_KEY_UID=${cur_egress_uid:-unset}->${want_uid} CODE_EGRESS_CONTROL_KEY_UID=${cur_egress_ctrl_uid:-unset}->${want_uid} CLI_RUNNER_PEER_UID=${cur_cli_uid:-unset}->${want_uid} TICK_EXECUTOR_PEER_UID=${cur_tick_uid:-unset}->${want_uid} WORKTREE_HELPER_PEER_UID=${cur_wt_peer_uid:-unset}->${want_uid} VERIFY_PEER_UID=${cur_verify_uid:-unset}->${want_uid} NOEVIA_WEB_UID=${cur_web_uid:-unset}->${want_uid}"
  fi

  header="# prep-web-nonroot plan hardening_mode=${hardening_mode} target=${want_uid}:${want_gid} code_mode=${code_mode} total_changes=${total_changes}
# DIARY_STAT_ONLY ${diary_note}
${env_line}
# COUNTS state_web=${cat_counts[state_web]:-0} offsite=${cat_counts[offsite]:-0} offsite_backup_key=${cat_counts[offsite_backup_key]:-0} hermes_dashboard_token=${cat_counts[hermes_dashboard_token]:-0} n8n_owner_login=${cat_counts[n8n_owner_login]:-0} project_store_token=${cat_counts[project_store_token]:-0} tick_executor_token=${cat_counts[tick_executor_token]:-0} code_worktree_helper_token=${cat_counts[code_worktree_helper_token]:-0} egress_control=${cat_counts[egress_control]:-0} egress_issuer=${cat_counts[egress_issuer]:-0}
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
  if has_service "code-worktree-helper" || [ -n "$wt_sock_val" ] || [ -n "$wt_tok_val" ] || [ -n "$worktree_helper_tok_src" ]; then
    for r in "${wt_helper_reasons[@]+"${wt_helper_reasons[@]}"}"; do
      fail_item "$r"
    done
  fi
elif [ "$code_mode" = "unknown" ]; then
  fail_item "code_mode:unset_or_unknown_requires_explicit_false_or_reduced_root"
fi

web_has_volume_target() {
  jq -e --arg tgt "$1" '(.services.web.volumes // []) | any(.target == $tgt and .source != null and (.source | length > 0))' <<<"$cfg_json" >/dev/null 2>&1
}

web_nonempty_env() {
  local v
  v="$(trim_ws "$(service_env_val "web" "$1")")"
  [ -n "$v" ]
}

web_truthy_env() {
  local v
  v="$(trim_ws "$(service_env_val "web" "$1")")"
  case "${v,,}" in
    1|true|yes|on) return 0 ;;
    *) return 1 ;;
  esac
}

# Returns 0 when web / the compose plan depends on the given sidecar service.
# Ensures peer-UID checks never silently skip a required sidecar that is absent from cfg_json.
service_depended_on() {
  local svc="$1"
  case "$svc" in
    cli-runner)
      web_has_volume_target "/run/noevia-cli" \
        || web_nonempty_env "NOEVIA_CLI_RUNNER_SOCKET" \
        || web_truthy_env "NOEVIA_FEATURE_CLI_SIGN_IN" \
        || service_has_env "web" "CLI_RUNNER_PEER_UID"
      ;;
    tick-executor)
      [ -n "$tick_tok_src" ] \
        || web_has_volume_target "/run/tick-executor" \
        || web_nonempty_env "NOEVIA_RHYTHM_TICK_EXECUTOR_SOCKET" \
        || web_nonempty_env "NOEVIA_RHYTHM_TICK_EXECUTOR_TOKEN_FILE" \
        || web_truthy_env "NOEVIA_RHYTHM_TICK_V1"
      ;;
    egress-rs)
      web_nonempty_env "CODE_EGRESS_RUST_HOST" \
        || web_nonempty_env "CODE_EGRESS_CONTROL_KEY_FILE" \
        || [ "$(trim_ws "$(service_env_val "web" "CODE_EGRESS_IMPL")" | tr '[:upper:]' '[:lower:]')" = "rust" ]
      ;;
    code-worktree-helper)
      [ "$code_mode" = "on" ] \
        || [ -n "$wt_sock_val" ] \
        || [ -n "$wt_tok_val" ] \
        || [ -n "$worktree_helper_tok_src" ] \
        || web_has_volume_target "/run/code-worktree-helper"
      ;;
    code-verify)
      web_has_volume_target "/run/noevia-verify" \
        || web_nonempty_env "CODE_VERIFY_ENDPOINT"
      ;;
    *)
      return 1
      ;;
  esac
}

# Peer / key UID validation: any peer UID of 0, invalid, unset on a configured service, or != want_uid MUST BLOCK.
# If web / the plan depends on a sidecar service that is absent from cfg_json, report a finding rather than skipping silently.
check_peer_uid() {
  local svc="$1" var="$2" val="$3"
  local svc_present=0
  if [ "$svc" = "web" ]; then
    if service_has_env "web" "$var" || has_service "egress-rs" || service_depended_on "egress-rs"; then
      svc_present=1
    fi
  elif has_service "$svc"; then
    svc_present=1
  elif service_depended_on "$svc"; then
    fail_item "peer_uid:${var}:missing_service_${svc}"
  fi

  if [ -z "$val" ]; then
    if [ "$svc_present" = 1 ]; then
      fail_item "peer_uid:${var}:unset_on_${svc}"
    fi
    return 0
  fi
  if [[ "$val" =~ ^0+$ ]]; then
    fail_item "peer_uid:${var}:zero_forbidden"
    return 0
  fi
  if [[ ! "$val" =~ ^[1-9][0-9]{0,9}$ ]] || [ "$val" -gt 4294967294 ]; then
    fail_item "peer_uid:${var}:invalid_${val}"
    return 0
  fi
  if [ "$val" != "$want_uid" ]; then
    fail_item "peer_uid:${var}:expected_${want_uid}_got_${val}"
  fi
}

check_peer_uid "cli-runner" "CLI_RUNNER_PEER_UID" "$cur_cli_uid"
check_peer_uid "tick-executor" "TICK_EXECUTOR_PEER_UID" "$cur_tick_uid"
check_peer_uid "egress-rs" "CODE_EGRESS_CONTROL_KEY_UID" "$cur_egress_ctrl_uid"
check_peer_uid "web" "CODE_EGRESS_KEY_UID" "$cur_egress_uid"
check_peer_uid "code-worktree-helper" "WORKTREE_HELPER_PEER_UID" "$cur_wt_peer_uid"
check_peer_uid "code-verify" "VERIFY_PEER_UID" "$cur_verify_uid"

mode_in_csv() {
  local want="$1" csv="$2" item
  local IFS=,
  for item in $csv; do
    [ "$item" = "$want" ] && return 0
  done
  return 1
}

# Validates a secret file strictly against the derived single-table policy in prep-web-nonroot-apply.py.
check_secret_file() {
  local label="$1" path="$2" required="${3:-0}"
  if [ -z "$path" ]; then
    [ "$required" = 1 ] && fail_item "${label}:missing_or_unmounted"
    return 0
  fi
  local pkind="${SEC_POLICY_KIND[$label]:-}" want_u="${SEC_OWNER_UID[$label]:-}" want_g="${SEC_OWNER_GID[$label]:-}"
  local allowed_ms="${SEC_CHECK_MODES[$label]:-}" min_sz="${SEC_MIN_SIZE[$label]:--}" max_sz="${SEC_MAX_SIZE[$label]:--}"
  if [ -z "$pkind" ] || [ -z "$want_u" ] || [ -z "$want_g" ] || [ -z "$allowed_ms" ]; then
    fail_item "${label}:missing_secret_policy"
    return 0
  fi
  path="$(anchor_relative_to_compose "$path")"
  if is_diary_canon_path "$path"; then
    fail_item "${label}:diary_path_forbidden"
    return 0
  fi
  assert_safe_walk_root "$label" "$(dirname -- "$path")" 1
  local kind u g m sz perm special world
  read -r kind u g m sz < <(stat_secret_nofollow "$path") || { fail_item "${label}:stat_failed"; return 0; }
  case "$kind" in
    MISSING)
      [ "$required" = 1 ] && fail_item "${label}:missing_or_unmounted"
      return 0
      ;;
    SYMLINK_PARENT)
      fail_item "${label}:symlink_parent"
      return 0
      ;;
    SYMLINK_LEAF)
      fail_item "${label}:symlink_forbidden"
      return 0
      ;;
    NOT_DIR_PARENT)
      fail_item "${label}:parent_not_directory"
      return 0
      ;;
    NOT_REGULAR)
      fail_item "${label}:not_regular_file"
      return 0
      ;;
    REG) ;;
    *)
      fail_item "${label}:stat_failed"
      return 0
      ;;
  esac

  perm=$((8#$m)); special=$((perm & 07000)); world=$((perm & 0007))

  if [ "$pkind" = "shared_root_web_gid" ]; then
    if ! mode_in_csv "$m" "$allowed_ms"; then
      if [ "$allowed_ms" = "0440" ]; then
        fail_item "${label}:insecure_mode_${m}_expected_0440"
      else
        fail_item "${label}:insecure_mode_${m}_expected_0640_or_0440"
      fi
    fi
    if [ "$min_sz" != "-" ] && [ "$max_sz" != "-" ]; then
      if [[ ! "$sz" =~ ^[0-9]+$ ]] || [ "$sz" -lt "$min_sz" ] || [ "$sz" -gt "$max_sz" ]; then
        fail_item "${label}:invalid_size_${sz}_expected_${min_sz}_to_${max_sz}"
      fi
    fi
    if [ "$u" != "$want_u" ] || [ "$g" != "$want_g" ]; then
      if [ "$label" = "tick_executor_token" ]; then
        fail_item "${label}:expected_${want_u}_${want_g}_0640_or_0440_got_${u}_${g}_${m}"
      else
        fail_item "${label}:expected_owner_${want_u}_${want_g}_got_${u}_${g}"
      fi
    fi
    return 0
  fi

  # web_only secrets: must be owner-only ((mode & 0o077) == 0, 0400 or 0600) owned by want_uid:want_gid.
  if [ "$special" -ne 0 ]; then fail_item "${label}:special_mode_bits_forbidden_${m}"; return 0; fi
  if [ "$world" -ne 0 ]; then fail_item "${label}:world_accessible_mode_${m}"; return 0; fi
  if ! mode_in_csv "$m" "$allowed_ms"; then
    fail_item "${label}:insecure_mode_${m}_expected_owner_only_0400_or_0600"
  fi
  if [ "$u" != "$want_u" ] || [ "$g" != "$want_g" ]; then
    fail_item "${label}:expected_owner_${want_u}_${want_g}_got_${u}_${g}"
  fi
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
# n8n may be retired and /run/n8n/owner-login.json unmounted; only verify when mounted in compose.
if [ -n "$n8n_login_src" ]; then
  check_secret_file "n8n_owner_login" "$n8n_login_src" 0
fi
check_secret_file "project_store_token" "$project_store_tok_src" 0
check_secret_file "tick_executor_token" "$tick_tok_src" 0
if [ "$worktree_helper_configured" = 1 ] || has_service "code-worktree-helper"; then
  check_secret_file "code_worktree_helper_token" "$worktree_helper_tok_src" 1
elif [ -n "$worktree_helper_tok_src" ]; then
  check_secret_file "code_worktree_helper_token" "$worktree_helper_tok_src" 0
fi

if [ "$egress_ctrl_mounted" = 1 ] || has_service "egress-rs" || [ "$egress_gid_explicit" = 1 ] || [ -n "$egress_ctrl_src" ]; then
  egress_gid_valid=1
  if [[ ! "$egress_gid" =~ ^[1-9][0-9]{0,9}$ ]] || [ "$egress_gid" -gt 4294967294 ]; then
    fail_item "egress_control:invalid_egress_gid:${egress_gid:-empty}"
    egress_gid_valid=0
  fi
  if service_has_env "egress-rs" "CODE_EGRESS_CONTROL_KEY_GID"; then
    egress_ctrl_gid="$(trim_ws "$(service_env_val "egress-rs" "CODE_EGRESS_CONTROL_KEY_GID")")"
    if [[ ! "$egress_ctrl_gid" =~ ^[1-9][0-9]{0,9}$ ]] || [ "$egress_ctrl_gid" -gt 4294967294 ]; then
      fail_item "egress_control:invalid_egress_control_gid:${egress_ctrl_gid:-empty}"
    elif [ "$egress_gid_valid" = 1 ] && [ "$egress_ctrl_gid" != "$egress_gid" ]; then
      fail_item "egress_control:gid_mismatch_web_${egress_gid}_egress_${egress_ctrl_gid}"
    fi
  fi
  if [ "$egress_gid_valid" = 1 ] && [ "$egress_gid" != "$want_gid" ]; then
    if ! jq -e --arg g "$egress_gid" '(.services.web.group_add // []) | map(tostring) | index($g) != null' <<<"$cfg_json" >/dev/null 2>&1; then
      fail_item "egress_control:web_missing_group_add_${egress_gid}"
    fi
  fi
  if [ -z "$egress_ctrl_src" ] || { [ ! -e "$egress_ctrl_src" ] && [ ! -L "$egress_ctrl_src" ]; }; then
    if [ "$egress_ctrl_mounted" = 1 ] || has_service "egress-rs"; then
      fail_item "egress_control:missing_directory"
    fi
  elif [ -L "$egress_ctrl_src" ] || [ ! -d "$egress_ctrl_src" ]; then
    fail_item "egress_control:not_directory"
  else
    assert_safe_walk_root "egress_control" "$egress_ctrl_src"
    read -r eu eg em < <(stat_ugm "$egress_ctrl_src") || { fail_item "egress_control:stat_failed"; eu=""; }
    if [ -n "${eu:-}" ] && [ "$egress_gid_valid" = 1 ] && { [ "$eu" != "$want_uid" ] || [ "$eg" != "$egress_gid" ] || [ "$em" != "0750" ]; }; then
      fail_item "egress_control:expected_${want_uid}_${egress_gid}_0750_got_${eu}_${eg}_${em}"
    fi
    if [ -e "$egress_ctrl_src/current.key" ] || [ -L "$egress_ctrl_src/current.key" ]; then
      if [ -L "$egress_ctrl_src/current.key" ] || [ ! -f "$egress_ctrl_src/current.key" ]; then
        fail_item "egress_control_key:not_regular_file"
      else
        read -r ku kg km < <(stat_ugm "$egress_ctrl_src/current.key") || { fail_item "egress_control_key:stat_failed"; ku=""; }
        if [ -n "${ku:-}" ] && [ "$egress_gid_valid" = 1 ]; then
          ec_key_mode="${SEC_PLAN_MODE[egress_control]}"
          if [ "$km" != "$ec_key_mode" ] || [ "$ku" != "$want_uid" ] || [ "$kg" != "$egress_gid" ]; then
            fail_item "egress_control_key:expected_${want_uid}_${egress_gid}_${ec_key_mode}_got_${ku}_${kg}_${km}"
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

# Compose checks for unprivileged mode (from merged JSON)
if ! jq -e '.services["web-init"] | type == "object" and ((.profiles // []) | length == 0)' <<<"$cfg_json" >/dev/null 2>&1; then
  fail_item "compose:missing_web_init_service"
fi
tmpfs_lines="$(jq -r '(.services.web.tmpfs // [])[]' <<<"$cfg_json")"
if ! grep -qE "^/srv/noevia-home:.*uid=${want_uid}([,[:space:]]|$)" <<<"$tmpfs_lines" \
   || ! grep -qE "^/srv/noevia-home:.*gid=${want_gid}([,[:space:]]|$)" <<<"$tmpfs_lines"; then
  fail_item "compose:missing_tmpfs_noevia_home_uid_${want_uid}_gid_${want_gid}"
fi

if [ "$FAILS" -gt 0 ]; then exit 1; fi
echo "web_nonroot_prep=ok mode=check hardening_mode=unprivileged uid=$want_uid gid=$want_gid code_mode=$code_mode"
