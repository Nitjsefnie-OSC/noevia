#!/usr/bin/env bash
# Synthetic candidate boot of a web image (#1416): no network, read-only root, all capabilities
# dropped, tmpfs for everything writable, throwaway tokens. It proves the image starts and answers
# GET /api/ready with the release sha before anything is switched. The container is removed on exit.
#
# Usage: candidate-boot.sh <release-sha> [image]
#   image defaults to cowork-web:<sha>.
#   CANDIDATE_FRONT=rust        the only front since sbstndalton/noevia#1071 (the web supervisor
#                               refuses node); no switches (#1071: sign-in, the project routes and
#                               the store are the front's with no switch).
#   CANDIDATE_WAIT_SECONDS=N    bound on the readiness wait (default 120).
#   CANDIDATE_EGRESS_IMAGE=I    a native egress image (deploy/egress-proxy, target native-control). The
#                               candidate then boots with CODE_EGRESS_PORT set beside a disposable egress-rs
#                               on an internal network, as an installation with egress does (#2226).
#                               This proves boot and authenticated Ready only: no traffic passes through it.
#   CANDIDATE_EGRESS=off        boot without egress. Says plainly that the egress path was not qualified.
#                               One of these two is required: a boot without egress missed #2226.
#   CANDIDATE_WORKTREE_HELPER_IMAGE=I
#                               optional code-worktree-helper image (docker/Dockerfile.code-worktree-helper).
#                               Boots a sealed helper sidecar matching deploy/examples/code-worktree-helper.override.yml
#                               in unprivileged mode with a throwaway 0440 token and verifies it with
#                               deploy/release-kit/check-code-worktree-helper.sh.
#   CANDIDATE_CLI_RUNNER_IMAGE=I
#                               optional cli-runner image (deploy/cli-runner/Dockerfile). Boots cli-runner
#                               with exact Stage-3 caps (SETUID, SETGID, CHOWN, DAC_OVERRIDE, KILL; NO FOWNER),
#                               CLI_RUNNER_PEER_UID matching web, and a synthetic /homes marker, and verifies
#                               web can see cap.key + runner.sock with 0 EPERM/EACCES.
#   CANDIDATE_TICK_EXECUTOR_IMAGE=I
#                               optional tick-executor image (docker/Dockerfile.tick-executor). Boots sealed
#                               tick-executor (user 0:10001, cap_drop ALL, network none, read-only,
#                               TICK_EXECUTOR_PEER_UID matching web) and verifies web can see token + tick.sock.
#   CANDIDATE_KIT_SECRETS=1     generate synthetic production-shaped secret files (offsite-backup.key,
#                               hermes-dashboard.token, n8n-owner-login.json, plus helper/tick tokens when
#                               those sidecars are enabled), apply their ownership & modes using
#                               deploy/release-kit/prep-web-nonroot.sh plan + apply, and mount them into web
#                               with NOEVIA_WORKSPACE_{N8N,HERMES}_* and OFFSITE_BACKUP_KEY_FILE enabled.
#
# Runs on the Docker host. Nothing here reads .env, and the throwaway tokens are never printed.
set -euo pipefail
sha="${1:-}"
if [[ ! "$sha" =~ ^[0-9a-f]{7,40}$ ]]; then
  echo "usage: candidate-boot.sh <release-sha> [image]" >&2
  exit 2
fi
image="${2:-cowork-web:$sha}"
front="${CANDIDATE_FRONT:-rust}"
case "$front" in
  rust) ;;
  node) echo "candidate-boot: the node front is gone (sbstndalton/noevia#1071); the web supervisor refuses it" >&2; exit 2 ;;
  *) echo "candidate-boot: CANDIDATE_FRONT must be rust" >&2; exit 2 ;;
esac
hardening_mode="${CANDIDATE_HARDENING_MODE:-unprivileged}"
case "$hardening_mode" in
  unprivileged|reduced-root) ;;
  *) echo "candidate-boot: CANDIDATE_HARDENING_MODE must be unprivileged or reduced-root" >&2; exit 2 ;;
esac
wait_s="${CANDIDATE_WAIT_SECONDS:-120}"
if [[ ! "$wait_s" =~ ^[0-9]{1,6}$ ]]; then
  echo "candidate-boot: CANDIDATE_WAIT_SECONDS must be a whole number of seconds" >&2
  exit 2
fi
wait_s=$((10#$wait_s)) # decimal: a leading zero is not octal (#2926)

egress_image="${CANDIDATE_EGRESS_IMAGE:-}"
if [ -z "$egress_image" ] && [ "${CANDIDATE_EGRESS:-}" != off ]; then
  echo "candidate-boot: set CANDIDATE_EGRESS_IMAGE to qualify the egress path, or CANDIDATE_EGRESS=off to skip it (#2226)" >&2
  exit 2
fi
helper_image="${CANDIDATE_WORKTREE_HELPER_IMAGE:-}"
if [ -n "$helper_image" ] && [ "$hardening_mode" != "unprivileged" ]; then
  echo "candidate-boot: CANDIDATE_WORKTREE_HELPER_IMAGE requires CANDIDATE_HARDENING_MODE=unprivileged" >&2
  exit 2
fi
cli_runner_image="${CANDIDATE_CLI_RUNNER_IMAGE:-}"
tick_image="${CANDIDATE_TICK_EXECUTOR_IMAGE:-}"
if [ -n "$tick_image" ] && [ "$hardening_mode" != "unprivileged" ]; then
  echo "candidate-boot: CANDIDATE_TICK_EXECUTOR_IMAGE requires CANDIDATE_HARDENING_MODE=unprivileged" >&2
  exit 2
fi
kit_secrets="${CANDIDATE_KIT_SECRETS:-0}"
case "$kit_secrets" in
  0|1) ;;
  *) echo "candidate-boot: CANDIDATE_KIT_SECRETS must be 0 or 1" >&2; exit 2 ;;
esac
kit_py_image="${CANDIDATE_KIT_PYTHON_IMAGE:-}"
if [ "$kit_secrets" = 1 ] && [ "$(id -u)" -ne 0 ] && [ -z "$kit_py_image" ]; then
  kit_py_image="${tick_image:-python:3-alpine@sha256:f45f653bdb4fe612ace86462b88f185fbcd54d2a000bff80be87fc09e1605732}"
fi

validate_image_ref() {
  local label="$1" ref="$2"
  if [ -z "$ref" ] || [ "${#ref}" -gt 256 ] || [[ "$ref" == -* ]] || [[ "$ref" == *".."* ]] || [[ "$ref" == *"//"* ]]; then
    echo "candidate-boot: invalid ${label} image reference" >&2
    exit 2
  fi
  if [[ ! "$ref" =~ ^([A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?(:[0-9]{1,5})?/)?[A-Za-z0-9]([A-Za-z0-9._/-]*[A-Za-z0-9_-])?(:[A-Za-z0-9_][A-Za-z0-9._-]{0,127})?(@sha256:[0-9a-f]{64})?$ ]]; then
    echo "candidate-boot: invalid ${label} image reference" >&2
    exit 2
  fi
}

validate_image_ref "candidate" "$image"
if [ -n "$egress_image" ]; then
  validate_image_ref "egress" "$egress_image"
fi
if [ -n "$helper_image" ]; then
  validate_image_ref "worktree-helper" "$helper_image"
fi
if [ -n "$cli_runner_image" ]; then
  validate_image_ref "cli-runner" "$cli_runner_image"
fi
if [ -n "$tick_image" ]; then
  validate_image_ref "tick-executor" "$tick_image"
fi
if [ -n "$kit_py_image" ]; then
  validate_image_ref "kit-python" "$kit_py_image"
fi

require_local_image() {
  local label="$1" ref="$2"
  if ! docker image inspect -- "$ref" >/dev/null 2>&1; then
    echo "candidate-boot: ${label} image is not present locally: $ref" >&2
    exit 1
  fi
}

require_local_image "candidate" "$image"
if [ -n "$egress_image" ]; then
  require_local_image "egress" "$egress_image"
fi
if [ -n "$helper_image" ]; then
  require_local_image "worktree-helper" "$helper_image"
fi
if [ -n "$cli_runner_image" ]; then
  require_local_image "cli-runner" "$cli_runner_image"
fi
if [ -n "$tick_image" ]; then
  require_local_image "tick-executor" "$tick_image"
fi
if [ -n "$kit_py_image" ]; then
  require_local_image "kit-python" "$kit_py_image"
fi

# Single source of truth for forbidden production path prefixes (never mount or write under these).
FORBIDDEN_PROD_PREFIXES=(
  /mnt/docker
  /mnt/user
  /mnt/user0
  /mnt/cache
  /mnt/disks
  /mnt/remotes
  /var/lib/noevia-diary
  /srv/noevia
  /etc
  /root
)

is_forbidden_prod_path() {
  local p="$1" prefix
  for prefix in "${FORBIDDEN_PROD_PREFIXES[@]}"; do
    case "$p" in
      "$prefix"|"$prefix"/*) return 0 ;;
    esac
  done
  case "$p" in
    /mnt/disk*|/mnt/disk*/*) return 0 ;;
  esac
  return 1
}

dir_uid_mode() {
  if stat -c "%u %a" -- "$1" 2>/dev/null; then
    return 0
  fi
  stat -f "%u %Mp%Lp" -- "$1" 2>/dev/null | awk '{ sub(/^0+/, "", $2); if ($2 == "") $2 = "0"; print $1, $2 }'
}

canonical_dir_path() {
  realpath -- "$1" 2>/dev/null || (cd -P -- "$1" 2>/dev/null && pwd -P)
}

THROWAWAY_ROOT_FLAGS=(
  --rm
  --pull=never
  --network none
  --read-only
  --user 0:0
  --cap-drop ALL
  --cap-add CHOWN
  --cap-add FOWNER
  --cap-add DAC_OVERRIDE
  --security-opt no-new-privileges:true
  --pids-limit 64
  --memory 64m
)

random_hex() { head -c "$1" /dev/urandom | od -An -tx1 | tr -d " \n"; }
random_token() { random_hex 24; }

run_id="$(random_hex 6)"
name="cowork-candidate-$sha-$$-$run_id"
# The data dir must be writable on a tmpfs. Startup runs mkdirSync(UI_DATA_DIR) and then writes the
# sqlite database and the secrets key there. The image default (/app/server/ui-data) sits on the
# read-only root, so without UI_DATA_DIR the candidate exits at startup with EROFS.
data_root="/candidate-data"
data_dir="$data_root/ui-data"
diary_token="$(random_token)"
ui_token="$(random_token)"

egress_name="$name-egress"; net_name="$name-net"
helper_name="$name-worktree-helper"
helper_ws_vol="$name-helper-ws"; helper_sock_vol="$name-helper-sock"
cli_runner_name="$name-cli-runner"
cli_run_vol="$name-cli-run"
tick_name="$name-tick-executor"
tick_sock_vol="$name-tick-sock"

tmp_base=""
cand_tmp_dir=""
key_dir=""
helper_dir=""
cli_homes_dir=""
tick_dir=""
kit_sec_dir=""
kit_stage_dir=""
cleaned=0
cleanup_failed=0
sleep_pid=""
created_containers=()
created_networks=()
created_volumes=()

init_tmp_base() {
  local base="/tmp" real_base=""
  if [ ! -d "$base" ]; then
    echo "candidate-boot: fixed temp base $base is not a directory" >&2
    exit 2
  fi
  real_base="$(canonical_dir_path "$base")" || {
    echo "candidate-boot: failed to canonicalize temp base $base" >&2
    exit 2
  }
  if [[ "$real_base" != /* ]] || [[ "$real_base" == *:* ]] || [[ "$real_base" == *,* ]] || [[ "$real_base" == *".."* ]]; then
    echo "candidate-boot: invalid canonical temp base: $real_base" >&2
    exit 2
  fi
  if [ -L "$real_base" ] || [ ! -d "$real_base" ]; then
    echo "candidate-boot: canonical temp base is not a real directory: $real_base" >&2
    exit 2
  fi
  if is_forbidden_prod_path "$real_base"; then
    echo "candidate-boot: refusing to use temp base under forbidden prod path: $real_base" >&2
    exit 2
  fi
  local base_uid="" base_mode=""
  read -r base_uid base_mode < <(dir_uid_mode "$real_base") || {
    echo "candidate-boot: failed to stat canonical temp base: $real_base" >&2
    exit 2
  }
  if [ "$base_uid" != "0" ] || [ ! -k "$real_base" ]; then
    echo "candidate-boot: canonical temp base must be owned by uid 0 with sticky bit set (got uid=${base_uid:-?} mode=${base_mode:-?}): $real_base" >&2
    exit 2
  fi
  tmp_base="$real_base"
}

validate_owned_0700_dir() {
  local dir="$1" label="$2" real_dir="" uid="" mode=""
  if [ -z "$dir" ] || [[ "$dir" != /* ]] || [[ "$dir" == *:* ]] || [[ "$dir" == *,* ]]; then
    echo "candidate-boot: invalid ${label} path (must be absolute without : or ,)" >&2
    return 1
  fi
  case "/$dir/" in
    */../*|*/./*)
      echo "candidate-boot: invalid ${label} path (contains relative segment)" >&2
      return 1 ;;
  esac
  if is_forbidden_prod_path "$dir"; then
    echo "candidate-boot: refusing ${label} under forbidden prod path: $dir" >&2
    return 1
  fi
  if [ -L "$dir" ] || [ ! -d "$dir" ]; then
    echo "candidate-boot: ${label} must be a real non-symlink directory: $dir" >&2
    return 1
  fi
  real_dir="$(canonical_dir_path "$dir")" || {
    echo "candidate-boot: failed to canonicalize ${label}: $dir" >&2
    return 1
  }
  if [ "$real_dir" != "$dir" ]; then
    echo "candidate-boot: ${label} path is not canonical (symlink in path): $dir -> $real_dir" >&2
    return 1
  fi
  if is_forbidden_prod_path "$real_dir"; then
    echo "candidate-boot: refusing ${label} resolved under forbidden prod path: $real_dir" >&2
    return 1
  fi
  read -r uid mode < <(dir_uid_mode "$real_dir") || {
    echo "candidate-boot: failed to stat ${label}: $real_dir" >&2
    return 1
  }
  if [ "$uid" != "$EUID" ] || [ "$mode" != "700" ]; then
    echo "candidate-boot: ${label} must be owned by uid $EUID with mode 0700 (got uid=${uid:-?} mode=${mode:-?}): $real_dir" >&2
    return 1
  fi
  return 0
}

create_candidate_tmp_dir() {
  init_tmp_base
  local created="" base_leaf=""
  # Ignore inherited TMPDIR: always anchor mktemp under the fixed, validated base.
  created="$(env -u TMPDIR mktemp -d "${tmp_base}/cowork-candidate-XXXXXXXXXX")" || {
    echo "candidate-boot: failed to create candidate temp directory" >&2
    exit 2
  }
  if ! validate_owned_0700_dir "$created" "candidate temp dir"; then
    exit 2
  fi
  case "$created" in
    "${tmp_base}/cowork-candidate-"*) base_leaf="${created#"${tmp_base}/"}" ;;
    *)
      echo "candidate-boot: candidate temp dir escaped fixed base ${tmp_base}: $created" >&2
      exit 2 ;;
  esac
  if [[ ! "$base_leaf" =~ ^cowork-candidate-[A-Za-z0-9._-]+$ ]]; then
    echo "candidate-boot: unexpected candidate temp dir name: $created" >&2
    exit 2
  fi
  cand_tmp_dir="$created"
}

validate_root_bind_subdir() {
  local dir="$1" leaf=""
  if [ -z "$cand_tmp_dir" ]; then
    echo "candidate-boot: candidate temp dir not initialized" >&2
    return 1
  fi
  validate_owned_0700_dir "$cand_tmp_dir" "candidate temp dir" || return 1
  case "$dir" in
    "${cand_tmp_dir}/"*) leaf="${dir#"${cand_tmp_dir}/"}" ;;
    *)
      echo "candidate-boot: bind mount dir outside validated candidate temp dir: $dir" >&2
      return 1 ;;
  esac
  if [[ ! "$leaf" =~ ^[A-Za-z0-9._-]+$ ]] || [ "$leaf" = "." ] || [ "$leaf" = ".." ]; then
    echo "candidate-boot: invalid bind mount subdir name: $dir" >&2
    return 1
  fi
  validate_owned_0700_dir "$dir" "bind mount subdir" || return 1
  return 0
}

rm_host_dir() {
  local dir="$1" img="$2" sensitive="${3:-0}"
  shift 3
  local subs=("$@")
  [ -n "$dir" ] || return 0
  if [ ! -e "$dir" ] && [ ! -L "$dir" ]; then
    return 0
  fi
  if ! validate_root_bind_subdir "$dir"; then
    echo "candidate-boot: WARNING: refusing to remove unvalidated temp dir $dir" >&2
    if [ "$sensitive" = 1 ]; then
      cleanup_failed=1
    fi
    return 1
  fi
  if [ "${#subs[@]}" -eq 0 ]; then
    echo "candidate-boot: WARNING: refusing to remove temp dir $dir without subdir list" >&2
    if [ "$sensitive" = 1 ]; then
      cleanup_failed=1
    fi
    return 1
  fi
  local sub rm_args=()
  for sub in "${subs[@]}"; do
    if [[ ! "$sub" =~ ^[A-Za-z0-9._-]+$ ]] || [ "$sub" = "." ] || [ "$sub" = ".." ]; then
      echo "candidate-boot: WARNING: refusing to remove invalid subdir entry $sub in $dir" >&2
      if [ "$sensitive" = 1 ]; then
        cleanup_failed=1
      fi
      return 1
    fi
    rm_args+=("/d/$sub")
  done
  if ! rm -rf -- "$dir" 2>/dev/null; then
    if validate_root_bind_subdir "$dir"; then
      docker run "${THROWAWAY_ROOT_FLAGS[@]}" \
        --entrypoint rm \
        --mount "type=bind,source=$dir,target=/d" \
        "$img" -rf -- "${rm_args[@]}" >/dev/null 2>&1 || true
    fi
    rm -rf -- "$dir" >/dev/null 2>&1 || true
  fi
  if [ -e "$dir" ] || [ -L "$dir" ]; then
    echo "candidate-boot: WARNING: failed to remove temp dir $dir" >&2
    if [ "$sensitive" = 1 ]; then
      echo "candidate-boot: ERROR: helper token file may remain under $dir" >&2
      cleanup_failed=1
    fi
    return 1
  fi
  return 0
}

cleanup() {
  local rc=$?
  trap - EXIT INT TERM
  if [ "$cleaned" = 1 ]; then
    return 0
  fi
  cleaned=1
  if [ -n "$sleep_pid" ]; then
    kill "$sleep_pid" 2>/dev/null || true
    wait "$sleep_pid" 2>/dev/null || true
    sleep_pid=""
  fi
  local i
  for (( i=${#created_containers[@]}-1; i>=0; i-- )); do
    docker rm -f "${created_containers[$i]}" >/dev/null 2>&1 || true
  done
  for (( i=${#created_networks[@]}-1; i>=0; i-- )); do
    docker network rm "${created_networks[$i]}" >/dev/null 2>&1 || true
  done
  if [ "${#created_volumes[@]}" -gt 0 ]; then
    docker volume rm "${created_volumes[@]}" >/dev/null 2>&1 || true
  fi
  if [ -n "$key_dir" ]; then
    rm_host_dir "$key_dir" "$egress_image" 0 key || true
  fi
  if [ -n "$helper_dir" ]; then
    rm_host_dir "$helper_dir" "$helper_image" 1 token || true
  fi
  if [ -n "$cli_homes_dir" ]; then
    rm_host_dir "$cli_homes_dir" "$cli_runner_image" 0 homes || true
  fi
  if [ -n "$tick_dir" ]; then
    rm_host_dir "$tick_dir" "$tick_image" 1 token || true
  fi
  local ks_rm_img="${kit_py_image:-${tick_image:-${helper_image:-$image}}}"
  if [ -n "$kit_sec_dir" ]; then
    rm_host_dir "$kit_sec_dir" "$ks_rm_img" 1 appdata out compose || true
  fi
  if [ -n "$kit_stage_dir" ]; then
    rm_host_dir "$kit_stage_dir" "$ks_rm_img" 0 prep-web-nonroot.sh prep-web-nonroot-apply.py || true
  fi
  if [ -n "$cand_tmp_dir" ] && { [ -e "$cand_tmp_dir" ] || [ -L "$cand_tmp_dir" ]; }; then
    if validate_owned_0700_dir "$cand_tmp_dir" "candidate temp dir" 2>/dev/null; then
      rmdir -- "$cand_tmp_dir" 2>/dev/null || true
    fi
    if [ -e "$cand_tmp_dir" ] || [ -L "$cand_tmp_dir" ]; then
      echo "candidate-boot: WARNING: failed to remove candidate temp dir $cand_tmp_dir" >&2
    fi
  fi
  if [ "$cleanup_failed" = 1 ] && [ "$rc" -eq 0 ]; then
    exit 1
  fi
  exit "$rc"
}
trap cleanup EXIT
trap "exit 130" INT
trap "exit 143" TERM

interruptible_sleep() {
  sleep "$1" </dev/null >/dev/null 2>&1 &
  sleep_pid=$!
  wait "$sleep_pid" 2>/dev/null || true
  sleep_pid=""
}

start_detached_container() {
  local fallback_name="$1"
  shift
  local cid=""
  if ! cid="$(docker create --pull=never "$@")"; then
    cid="${cid%$'\r'}"
    if [ -n "$cid" ]; then
      created_containers+=("$cid")
    fi
    return 1
  fi
  cid="${cid%$'\r'}"
  created_containers+=("${cid:-$fallback_name}")
  docker start "${cid:-$fallback_name}" >/dev/null
}

if [ -n "$egress_image" ] || [ -n "$helper_image" ] || [ -n "$cli_runner_image" ] || [ -n "$tick_image" ] || [ "$kit_secrets" = 1 ]; then
  create_candidate_tmp_dir
fi

validate_kit_file() {
  local f="$1" label="$2" uid="" mode=""
  if [ -L "$f" ] || [ ! -f "$f" ]; then
    echo "candidate-boot: ${label} must be a real regular non-symlink file: $f" >&2
    return 1
  fi
  read -r uid mode < <(dir_uid_mode "$f") || {
    echo "candidate-boot: failed to stat ${label}: $f" >&2
    return 1
  }
  if [ "$uid" != "$EUID" ] && [ "$uid" != "0" ]; then
    echo "candidate-boot: ${label} must be owned by uid $EUID or 0 (got uid=${uid:-?}): $f" >&2
    return 1
  fi
  if [ $(( 8#$mode & 0002 )) -ne 0 ]; then
    echo "candidate-boot: refusing world-writable ${label} (mode=${mode:-?}): $f" >&2
    return 1
  fi
  return 0
}

validate_kit_dir() {
  local raw="" real_dir="" uid="" mode="" explicit=0
  if [ -n "${CANDIDATE_KIT_DIR:-}" ]; then
    explicit=1
    raw="$CANDIDATE_KIT_DIR"
    if [[ "$raw" != /* ]] || [[ "$raw" == *:* ]] || [[ "$raw" == *,* ]]; then
      echo "candidate-boot: invalid CANDIDATE_KIT_DIR (must be absolute without : or ,)" >&2
      exit 2
    fi
    case "/$raw/" in
      */../*|*/./*)
        echo "candidate-boot: invalid CANDIDATE_KIT_DIR (contains relative segment)" >&2
        exit 2 ;;
    esac
    if [ -L "$raw" ] || [ ! -d "$raw" ]; then
      echo "candidate-boot: CANDIDATE_KIT_DIR must be a real non-symlink directory: $raw" >&2
      exit 2
    fi
    real_dir="$(canonical_dir_path "$raw")" || {
      echo "candidate-boot: failed to canonicalize CANDIDATE_KIT_DIR: $raw" >&2
      exit 2
    }
    if [ "$real_dir" != "$raw" ]; then
      echo "candidate-boot: CANDIDATE_KIT_DIR is not canonical (symlink in path): $raw -> $real_dir" >&2
      exit 2
    fi
  else
    real_dir="$(canonical_dir_path "$SCRIPT_DIR/../release-kit")" || {
      echo "candidate-boot: failed to canonicalize default release-kit dir" >&2
      exit 2
    }
  fi
  if [ -z "$real_dir" ] || [[ "$real_dir" != /* ]] || [[ "$real_dir" == *:* ]] || [[ "$real_dir" == *,* ]]; then
    echo "candidate-boot: invalid canonical kit dir: $real_dir" >&2
    exit 2
  fi
  if [ -L "$real_dir" ] || [ ! -d "$real_dir" ]; then
    echo "candidate-boot: kit dir must be a real non-symlink directory: $real_dir" >&2
    exit 2
  fi
  if is_forbidden_prod_path "$real_dir"; then
    echo "candidate-boot: refusing kit dir under forbidden prod path: $real_dir" >&2
    exit 2
  fi
  read -r uid mode < <(dir_uid_mode "$real_dir") || {
    echo "candidate-boot: failed to stat kit dir: $real_dir" >&2
    exit 2
  }
  if [ "$uid" != "$EUID" ] && [ "$uid" != "0" ]; then
    echo "candidate-boot: kit dir must be owned by uid $EUID or 0 (got uid=${uid:-?}): $real_dir" >&2
    exit 2
  fi
  if [ $(( 8#$mode & 0002 )) -ne 0 ]; then
    echo "candidate-boot: refusing world-writable kit dir (mode=${mode:-?}): $real_dir" >&2
    exit 2
  fi
  KIT_DIR="$real_dir"
}

SCRIPT_DIR="$(cd -P -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
KIT_DIR=""
validate_kit_dir

web_net=(--network none); egress_args=(); helper_args=(); cli_args=(); tick_args=(); secret_args=()
kit_helper_token_host=""
kit_tick_token_host=""

if [ "$kit_secrets" = 1 ]; then
  validate_kit_file "$KIT_DIR/prep-web-nonroot.sh" "prep-web-nonroot.sh" || exit 2
  validate_kit_file "$KIT_DIR/prep-web-nonroot-apply.py" "prep-web-nonroot-apply.py" || exit 2
  # Stage only the two validated kit scripts inside the 0700 candidate dir and mount that read-only.
  kit_stage_dir="${cand_tmp_dir}/kit-stage"
  mkdir -m 0700 -- "$kit_stage_dir"
  validate_root_bind_subdir "$kit_stage_dir" || exit 2
  cp -P -- "$KIT_DIR/prep-web-nonroot.sh" "$kit_stage_dir/prep-web-nonroot.sh"
  cp -P -- "$KIT_DIR/prep-web-nonroot-apply.py" "$kit_stage_dir/prep-web-nonroot-apply.py"
  validate_kit_file "$kit_stage_dir/prep-web-nonroot.sh" "staged prep-web-nonroot.sh" || exit 2
  validate_kit_file "$kit_stage_dir/prep-web-nonroot-apply.py" "staged prep-web-nonroot-apply.py" || exit 2
  chmod 0500 "$kit_stage_dir/prep-web-nonroot.sh" "$kit_stage_dir/prep-web-nonroot-apply.py"
  PREP_SH="$kit_stage_dir/prep-web-nonroot.sh"
  PREP_PY="$kit_stage_dir/prep-web-nonroot-apply.py"

  kit_sec_dir="${cand_tmp_dir}/kit-secrets"
  mkdir -m 0700 -- "$kit_sec_dir"
  validate_root_bind_subdir "$kit_sec_dir" || exit 2
  mkdir -p "$kit_sec_dir/appdata/state/web" "$kit_sec_dir/appdata/config" "$kit_sec_dir/appdata/secrets" "$kit_sec_dir/compose" "$kit_sec_dir/out"
  chmod 0700 "$kit_sec_dir/appdata" "$kit_sec_dir/appdata/state" "$kit_sec_dir/appdata/state/web" \
             "$kit_sec_dir/appdata/config" "$kit_sec_dir/appdata/secrets" "$kit_sec_dir/compose" "$kit_sec_dir/out"

  ks_offsite="$(random_hex 32)"
  ks_hermes="$(random_token)"
  ks_n8n_pw="Synth$(random_hex 12)!"
  ks_tick="$(random_token)"
  ks_helper="$(random_token)"
  (
    set -C
    umask 0177
    printf '%s\n' "$ks_offsite" > "$kit_sec_dir/appdata/config/offsite-backup.key"
    printf '%s\n' "$ks_hermes" > "$kit_sec_dir/appdata/config/hermes-dashboard.token"
    printf '{"email":"synth@example.invalid","password":"%s"}\n' "$ks_n8n_pw" > "$kit_sec_dir/appdata/config/n8n-owner-login.json"
    printf 'NOEVIA_FEATURE_CODE_HARNESS=false\nCODE_EGRESS_KEY_GID=1006\n' > "$kit_sec_dir/appdata/config/.env"
    if [ -n "$tick_image" ]; then
      printf '%s\n' "$ks_tick" > "$kit_sec_dir/appdata/secrets/tick-executor.token"
      chmod 0640 "$kit_sec_dir/appdata/secrets/tick-executor.token"
    fi
    if [ -n "$helper_image" ]; then
      printf '%s\n' "$ks_helper" > "$kit_sec_dir/appdata/secrets/code-worktree-helper.token"
      chmod 0640 "$kit_sec_dir/appdata/secrets/code-worktree-helper.token"
    fi
  )
  cat > "$kit_sec_dir/compose/docker-compose.yml" <<YAML
services:
  web-init:
    image: busybox
  web:
    image: ${image}
    tmpfs:
      - /srv/noevia-home:size=64m,uid=10001,gid=10001,mode=0700
    volumes:
      - ${kit_sec_dir}/appdata/state/web:/app/server/ui-data
      - ${kit_sec_dir}/appdata/config/offsite-backup.key:/run/offsite/backup.key:ro
      - ${kit_sec_dir}/appdata/config/hermes-dashboard.token:/run/hermes/dashboard.token:ro
      - ${kit_sec_dir}/appdata/config/n8n-owner-login.json:/run/n8n/owner-login.json:ro
YAML
  if [ -n "$tick_image" ]; then
    printf '      - %s/appdata/secrets/tick-executor.token:/run/tick-executor-secrets/token:ro\n' "$kit_sec_dir" >> "$kit_sec_dir/compose/docker-compose.yml"
  fi
  if [ -n "$helper_image" ]; then
    printf '      - %s/appdata/secrets/code-worktree-helper.token:/run/code-worktree-helper-secrets/token:ro\n' "$kit_sec_dir" >> "$kit_sec_dir/compose/docker-compose.yml"
  fi

  # Seed realistic pre-Stage-3 0:0 ownership on the synthetic files when possible, then let the kit plan+apply them.
  if [ "$(id -u)" -eq 0 ]; then
    chown 0:0 "$kit_sec_dir/appdata/config/offsite-backup.key" \
              "$kit_sec_dir/appdata/config/hermes-dashboard.token" \
              "$kit_sec_dir/appdata/config/n8n-owner-login.json"
    chmod 0600 "$kit_sec_dir/appdata/config/offsite-backup.key" \
               "$kit_sec_dir/appdata/config/hermes-dashboard.token" \
               "$kit_sec_dir/appdata/config/n8n-owner-login.json"
    if [ -n "$tick_image" ]; then
      chown 0:10001 "$kit_sec_dir/appdata/secrets/tick-executor.token"
    fi
    if [ -n "$helper_image" ]; then
      chown 0:10001 "$kit_sec_dir/appdata/secrets/code-worktree-helper.token"
    fi
  else
    docker run "${THROWAWAY_ROOT_FLAGS[@]}" \
      --entrypoint sh \
      --mount "type=bind,source=$kit_sec_dir,target=/d" \
      "$kit_py_image" -c '
        chown 0:0 /d/appdata/config/offsite-backup.key /d/appdata/config/hermes-dashboard.token /d/appdata/config/n8n-owner-login.json
        chmod 0600 /d/appdata/config/offsite-backup.key /d/appdata/config/hermes-dashboard.token /d/appdata/config/n8n-owner-login.json
        if [ -f /d/appdata/secrets/tick-executor.token ]; then chown 0:10001 /d/appdata/secrets/tick-executor.token; fi
        if [ -f /d/appdata/secrets/code-worktree-helper.token ]; then chown 0:10001 /d/appdata/secrets/code-worktree-helper.token; fi
      ' >/dev/null
  fi

  kit_plan="$kit_sec_dir/out/plan.tsv"
  kit_restore="$kit_sec_dir/out/restore.tsv"
  kit_journal="$kit_sec_dir/out/apply.journal"
  bash "$PREP_SH" plan --mode "$hardening_mode" \
    --appdata "$kit_sec_dir/appdata" --compose-dir "$kit_sec_dir/compose" \
    --uid 10001 --gid 10001 \
    --plan-out "$kit_plan" --restore-out "$kit_restore" >/dev/null
  kit_plan_sha="$(sha256sum "$kit_plan" | awk '{print $1}')"

  if [ "$(id -u)" -eq 0 ]; then
    python3 "$PREP_PY" apply \
      --plan "$kit_plan" --plan-sha256 "$kit_plan_sha" \
      --restore "$kit_restore" --allow-root "$kit_sec_dir/appdata" \
      --journal "$kit_journal" >/dev/null
  else
    validate_root_bind_subdir "$kit_stage_dir" || exit 2
    docker run "${THROWAWAY_ROOT_FLAGS[@]}" \
      --cap-add DAC_READ_SEARCH \
      --entrypoint python3 \
      --mount "type=bind,source=$kit_stage_dir,target=/kit,readonly" \
      --mount "type=bind,source=$kit_sec_dir,target=$kit_sec_dir" \
      "$kit_py_image" /kit/prep-web-nonroot-apply.py apply \
        --plan "$kit_plan" --plan-sha256 "$kit_plan_sha" \
        --restore "$kit_restore" --allow-root "$kit_sec_dir/appdata" \
        --journal "$kit_journal" >/dev/null
  fi

  secret_args=(
    --mount "type=bind,source=$kit_sec_dir/appdata/config/offsite-backup.key,target=/run/offsite/backup.key,readonly"
    --mount "type=bind,source=$kit_sec_dir/appdata/config/hermes-dashboard.token,target=/run/hermes/dashboard.token,readonly"
    --mount "type=bind,source=$kit_sec_dir/appdata/config/n8n-owner-login.json,target=/run/n8n/owner-login.json,readonly"
    -e OFFSITE_BACKUP_KEY_FILE=/run/offsite/backup.key
    -e NOEVIA_WORKSPACE_HERMES_UPSTREAM=http://127.0.0.1:8642
    -e NOEVIA_WORKSPACE_HERMES_TOKEN_FILE=/run/hermes/dashboard.token
    -e NOEVIA_WORKSPACE_N8N_UPSTREAM=http://127.0.0.1:5678
    -e NOEVIA_WORKSPACE_N8N_LOGIN_FILE=/run/n8n/owner-login.json
  )
  if [ -n "$tick_image" ]; then
    kit_tick_token_host="$kit_sec_dir/appdata/secrets/tick-executor.token"
  fi
  if [ -n "$helper_image" ]; then
    kit_helper_token_host="$kit_sec_dir/appdata/secrets/code-worktree-helper.token"
  fi
fi
if [ -n "$egress_image" ]; then
  # #4317: unprivileged web runs as 10001:1006 (--group-add 1006); explicit reduced-root Code mode runs as 0:0 with CHOWN/DAC_OVERRIDE/FOWNER.
  eg_uid=10001
  if [ "$hardening_mode" = "reduced-root" ]; then eg_uid=0; fi
  key_dir="${cand_tmp_dir}/egress"
  mkdir -m 0700 -- "$key_dir"
  validate_root_bind_subdir "$key_dir" || exit 2
  if [ "$(id -u)" -eq 0 ]; then
    install -d -m 0750 -o "$eg_uid" -g 1006 "$key_dir/key"
  else
    # Avoid host EPERM when running as a non-root operator without weakening mode or ownership.
    docker run "${THROWAWAY_ROOT_FLAGS[@]}" \
      --entrypoint install \
      --mount "type=bind,source=$key_dir,target=/d" \
      "$egress_image" -d -m 0750 -o "$eg_uid" -g 1006 /d/key >/dev/null
  fi
  nid="$(docker network create --internal "$net_name")"
  nid="${nid%$'\r'}"
  created_networks+=("${nid:-$net_name}")
  key_mount=/run/noevia-egress-control
  start_detached_container "$egress_name" --name "$egress_name" --network "$net_name" --network-alias egress-rs-code \
    --read-only --cap-drop ALL --security-opt no-new-privileges --group-add 1006 \
    -v "$key_dir/key:$key_mount:ro" \
    -e CODE_EGRESS_BIND=egress-rs-code -e CODE_EGRESS_PORT=8040 \
    -e CODE_EGRESS_CONTROL_KEY_FILE="$key_mount/current.key" \
    -e CODE_EGRESS_CONTROL_KEY_UID="$eg_uid" -e CODE_EGRESS_CONTROL_KEY_GID=1006 \
    "$egress_image" --native-control-v1
  web_net=(--network "$net_name")
  egress_args=(-v "$key_dir/key:$key_mount"
    -e CODE_EGRESS_PORT=8040 -e CODE_EGRESS_IMPL=rust -e CODE_EGRESS_RUST_HOST=egress-rs-code
    -e CODE_EGRESS_CONTROL_KEY_FILE="$key_mount/current.key" -e CODE_EGRESS_KEY_UID="$eg_uid" -e CODE_EGRESS_KEY_GID=1006)
  if [ "$hardening_mode" = "unprivileged" ]; then
    egress_args=(--group-add 1006 "${egress_args[@]}")
  fi
fi

if [ -n "$helper_image" ]; then
  if [ -n "$kit_helper_token_host" ]; then
    helper_token_host="$kit_helper_token_host"
  else
    helper_token="$(random_token)"
    helper_dir="${cand_tmp_dir}/helper"
    mkdir -m 0700 -- "$helper_dir"
    validate_root_bind_subdir "$helper_dir" || exit 2
    if [ "$(id -u)" -eq 0 ]; then
      (set -C && umask 0337 && printf "%s\n" "$helper_token" > "$helper_dir/token")
      chown 0:10001 "$helper_dir/token"
      chmod 0440 "$helper_dir/token"
    else
      # Pipe token over stdin so it never appears in argv, env, or logs.
      printf "%s\n" "$helper_token" | docker run -i "${THROWAWAY_ROOT_FLAGS[@]}" \
        --entrypoint sh \
        --mount "type=bind,source=$helper_dir,target=/d" \
        "$helper_image" -c 'set -C && umask 0337 && cat > /d/token && chown 0:10001 /d/token && chmod 0440 /d/token' >/dev/null
    fi
    helper_token_host="$helper_dir/token"
  fi
  ws_vol_id="$(docker volume create "$helper_ws_vol")"
  ws_vol_id="${ws_vol_id%$'\r'}"
  created_volumes+=("${ws_vol_id:-$helper_ws_vol}")
  sock_vol_id="$(docker volume create "$helper_sock_vol")"
  sock_vol_id="${sock_vol_id%$'\r'}"
  created_volumes+=("${sock_vol_id:-$helper_sock_vol}")
  start_detached_container "$helper_name" --name "$helper_name" \
    --user 0:10001 --init --network none --read-only \
    --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER \
    --security-opt no-new-privileges:true \
    --pids-limit 64 --memory 128m \
    --tmpfs /tmp:size=16m,noexec,nosuid,nodev \
    -e WORKTREE_HELPER_SOCKET=/run/code-worktree-helper/helper.sock \
    -e WORKTREE_HELPER_SOCKET_MODE=0660 \
    -e WORKTREE_HELPER_PEER_UID=10001 \
    -e WORKTREE_HELPER_TOKEN_FILE=/run/code-worktree-helper-secrets/token \
    -e WORKTREE_HELPER_ROOT=/workspaces/trees \
    -e WORKTREE_HELPER_SANDBOX_UID=1000 \
    -e WORKTREE_HELPER_SANDBOX_GID=1000 \
    -e WORKTREE_HELPER_WEB_UID=10001 \
    -e WORKTREE_HELPER_WEB_GID=10001 \
    -v "$helper_ws_vol:/workspaces" \
    -v "$helper_sock_vol:/run/code-worktree-helper" \
    --mount "type=bind,source=$helper_token_host,target=/run/code-worktree-helper-secrets/token,readonly" \
    "$helper_image"
  helper_args=(
    -e NOEVIA_CODE_WORKTREE_HELPER_SOCKET=/run/code-worktree-helper/helper.sock
    -e NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE=/run/code-worktree-helper-secrets/token
    -v "$helper_sock_vol:/run/code-worktree-helper:ro"
    --mount "type=bind,source=$helper_token_host,target=/run/code-worktree-helper-secrets/token,readonly"
  )
fi

# sbstndalton/noevia#4317: shared non-root check (deploy/release-kit/check-web-nonroot.sh).
if [ -n "$cli_runner_image" ]; then
  cli_peer_uid=10001
  if [ "$hardening_mode" = "reduced-root" ]; then cli_peer_uid=0; fi
  cli_homes_dir="${cand_tmp_dir}/cli-homes"
  mkdir -m 0700 -- "$cli_homes_dir"
  validate_root_bind_subdir "$cli_homes_dir" || exit 2
  if [ "$(id -u)" -eq 0 ]; then
    install -d -m 0711 -o 0 -g 0 "$cli_homes_dir/homes"
    install -m 0600 -o 0 -g 0 /dev/null "$cli_homes_dir/homes/.noevia-cli-homes"
  else
    docker run "${THROWAWAY_ROOT_FLAGS[@]}" \
      --entrypoint sh \
      --mount "type=bind,source=$cli_homes_dir,target=/d" \
      "$cli_runner_image" -c 'mkdir -p /d/homes && chmod 0711 /d/homes && : > /d/homes/.noevia-cli-homes && chmod 0600 /d/homes/.noevia-cli-homes && chown -R 0:0 /d/homes' >/dev/null
  fi
  cli_vol_id="$(docker volume create "$cli_run_vol")"
  cli_vol_id="${cli_vol_id%$'\r'}"
  created_volumes+=("${cli_vol_id:-$cli_run_vol}")
  # Exact Stage-3 cli-runner caps: SETUID, SETGID, CHOWN, DAC_OVERRIDE, KILL (explicitly NO FOWNER).
  start_detached_container "$cli_runner_name" --name "$cli_runner_name" \
    --init --network none --read-only \
    --user 0:0 \
    --cap-drop ALL \
    --cap-add SETUID --cap-add SETGID --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add KILL \
    --security-opt no-new-privileges:true \
    --pids-limit 512 --memory 512m \
    --tmpfs /tmp:size=64m,mode=1777 \
    -e CLI_RUNNER_HOMES=/homes \
    -e CLI_RUNNER_RUN_DIR=/run/noevia-cli \
    -e CLI_RUNNER_HOMES_MARKER=.noevia-cli-homes \
    -e CLI_RUNNER_PEER_UID="$cli_peer_uid" \
    -e CLI_RUNNER_MEM_LIMIT_BYTES=536870912 \
    --mount "type=bind,source=$cli_homes_dir/homes,target=/homes" \
    -v "$cli_run_vol:/run/noevia-cli" \
    "$cli_runner_image"
  cli_args=(
    -v "$cli_run_vol:/run/noevia-cli:ro"
    -e NOEVIA_CLI_RUNNER_SOCKET=/run/noevia-cli/runner.sock
  )
fi

if [ -n "$tick_image" ]; then
  if [ -n "$kit_tick_token_host" ]; then
    tick_token_host="$kit_tick_token_host"
  else
    tick_token="$(random_token)"
    tick_dir="${cand_tmp_dir}/tick"
    mkdir -m 0700 -- "$tick_dir"
    validate_root_bind_subdir "$tick_dir" || exit 2
    if [ "$(id -u)" -eq 0 ]; then
      (set -C && umask 0337 && printf "%s\n" "$tick_token" > "$tick_dir/token")
      chown 0:10001 "$tick_dir/token"
      chmod 0440 "$tick_dir/token"
    else
      printf "%s\n" "$tick_token" | docker run -i "${THROWAWAY_ROOT_FLAGS[@]}" \
        --entrypoint sh \
        --mount "type=bind,source=$tick_dir,target=/d" \
        "$tick_image" -c 'set -C && umask 0337 && cat > /d/token && chown 0:10001 /d/token && chmod 0440 /d/token' >/dev/null
    fi
    tick_token_host="$tick_dir/token"
  fi
  tick_vol_id="$(docker volume create "$tick_sock_vol")"
  tick_vol_id="${tick_vol_id%$'\r'}"
  created_volumes+=("${tick_vol_id:-$tick_sock_vol}")
  start_detached_container "$tick_name" --name "$tick_name" \
    --user 0:10001 --init --network none --read-only \
    --cap-drop ALL \
    --security-opt no-new-privileges:true \
    --pids-limit 64 --memory 128m \
    --tmpfs /tmp:size=16m,noexec,nosuid,nodev \
    -e TICK_EXECUTOR_SOCKET=/run/tick-executor/tick.sock \
    -e TICK_EXECUTOR_SOCKET_MODE=0660 \
    -e TICK_EXECUTOR_PEER_UID=10001 \
    -e TICK_EXECUTOR_TOKEN_FILE=/run/tick-executor-secrets/token \
    -e TICK_EXECUTOR_IMAGE=python@sha256:f45f653bdb4fe612ace86462b88f185fbcd54d2a000bff80be87fc09e1605732 \
    -e TICK_EXECUTOR_INSTANCE=default \
    -e TICK_EXECUTOR_STEP_PY=/opt/tick-executor/rhythm_tick_step.py \
    -v "$tick_sock_vol:/run/tick-executor" \
    --mount "type=bind,source=$tick_token_host,target=/run/tick-executor-secrets/token,readonly" \
    "$tick_image"
  tick_args=(
    -v "$tick_sock_vol:/run/tick-executor:ro"
    --mount "type=bind,source=$tick_token_host,target=/run/tick-executor-secrets/token,readonly"
    -e NOEVIA_RHYTHM_TICK_EXECUTOR_SOCKET=/run/tick-executor/tick.sock
    -e NOEVIA_RHYTHM_TICK_EXECUTOR_TOKEN_FILE=/run/tick-executor-secrets/token
  )
fi

NONROOT_CHECK="$KIT_DIR/check-web-nonroot.sh"
if ! validate_kit_file "$NONROOT_CHECK" "check-web-nonroot.sh"; then
  echo "error: missing or unsafe shared non-root checker $NONROOT_CHECK" >&2
  exit 1
fi
bash "$NONROOT_CHECK" "$image" >/dev/null || exit 1

mode_args=()
mode_cmd=()
if [ "$hardening_mode" = "reduced-root" ]; then
  mode_args=(
    --user 0:0
    --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER
    -e NOEVIA_FEATURE_CODE_HARNESS=true
    -e CODE_EXECUTOR=rust
  )
  mode_cmd=(bash /app/web-supervisor.sh --require-hardened --root b)
fi

home_tmpfs_opts="size=64m,uid=10001,gid=10001,mode=0700"
if [ "$hardening_mode" = reduced-root ]; then
  home_tmpfs_opts="size=64m,uid=0,gid=0,mode=0700"
fi

start_detached_container "$name" --name "$name" \
  "${web_net[@]}" --read-only --cap-drop ALL --security-opt no-new-privileges \
  --tmpfs /tmp:size=64m,mode=1777 \
  --tmpfs "/srv/noevia-home:${home_tmpfs_opts}" \
  --tmpfs "$data_root:size=256m,mode=0777" \
  -e UI_DATA_DIR="$data_dir" \
  -e UI_PORT=8021 \
  -e NOEVIA_FRONT="$front" \
  -e PUBLIC_ORIGIN=http://127.0.0.1:8021 \
  -e LEGACY_AUTH_COMPAT=false \
  -e DIARY_AUTH_TOKEN="$diary_token" \
  -e UI_AUTH_TOKEN="$ui_token" \
  ${mode_args[@]+"${mode_args[@]}"} \
  ${egress_args[@]+"${egress_args[@]}"} \
  ${helper_args[@]+"${helper_args[@]}"} \
  ${cli_args[@]+"${cli_args[@]}"} \
  ${tick_args[@]+"${tick_args[@]}"} \
  ${secret_args[@]+"${secret_args[@]}"} \
  "$image" ${mode_cmd[@]+"${mode_cmd[@]}"}

# The probe runs inside the container (the network is disabled, so the host cannot reach it).
probe='fetch("http://127.0.0.1:"+(process.env.UI_PORT||8021)+"/api/ready",{signal:AbortSignal.timeout(4000)})'
probe+='.then(r=>r.text()).then(t=>console.log(t)).catch(()=>process.exit(1))'
deadline=$(( $(date +%s) + wait_s ))
body=""
ready=0
while :; do
  if [ "$(docker inspect -f "{{.State.Running}}" "$name" 2>/dev/null || echo false)" != true ]; then
    break
  fi
  body="$(docker exec "$name" node -e "$probe" 2>/dev/null || true)"
  if grep -q '"ready":true' <<<"$body" && grep -q "\"version\":\"$sha\"" <<<"$body"; then
    ready=1
    break
  fi
  if [ "$(date +%s)" -ge "$deadline" ]; then
    break
  fi
  interruptible_sleep 2
done

# Web no longer waits for egress at startup (#2226), so ready alone says nothing about the pair. With a
# native listener beside it, the candidate must also have logged an authenticated Ready.
egress_ready=1
if [ "$ready" = 1 ] && [ -n "$egress_image" ]; then
  egress_ready=0
  while :; do
    logs="$(docker logs "$name" 2>&1 || true)"
    if grep -qF '"event":"egress.control_ready"' <<<"$logs"; then egress_ready=1; break; fi
    if [ "$(date +%s)" -ge "$deadline" ]; then break; fi
    interruptible_sleep 2
  done
fi

# Count, never print, the log lines: they can carry paths and request detail.
errors="$(docker logs "$name" 2>&1 | grep -Eci "error|EROFS|FATAL" || true)"
if [ "$ready" = 1 ]; then
  # sbstndalton/noevia#4317: verify container Config.User and ps processes via shared checker.
  nonroot_out="$(bash "$NONROOT_CHECK" --mode "$hardening_mode" "$image" "$name")" || exit 1
  helper_said=""
  probe_unix_socket_connect() {
    local probe_img="$1" probe_uid="$2" probe_gid="$3" sock_vol="$4" mount_dir="$5" sock_path="$6"
    local extra_grp=()
    if [ -n "$egress_image" ]; then
      extra_grp=(--group-add 1006)
    fi
    if [ "$probe_img" = "$image" ]; then
      # Do not assume python3 exists in the web image; use node (same runtime as the readiness probe).
      docker run --rm --pull=never --network none --read-only \
        --user "${probe_uid}:${probe_gid}" ${extra_grp[@]+"${extra_grp[@]}"} \
        --cap-drop ALL --security-opt no-new-privileges:true \
        --pids-limit 32 --memory 64m \
        -v "${sock_vol}:${mount_dir}:ro" \
        --entrypoint node "$probe_img" -e 'const net=require("net"); const p=process.argv[1]; const d=Date.now()+3000; (function attempt(){ const s=net.createConnection(p); let done=false; const finish=(code)=>{ if(done)return; done=true; s.destroy(); process.exit(code); }; s.setTimeout(2000, ()=>finish(1)); s.on("connect", ()=>finish(0)); s.on("error", (e)=>{ if(done)return; done=true; s.destroy(); if(e.code==="EACCES"||e.code==="EPERM") process.exit(13); if((e.code==="ENOENT"||e.code==="ECONNREFUSED")&&Date.now()<d) return setTimeout(attempt,200); process.exit(1); }); })();' "$sock_path" >/dev/null 2>&1
    else
      docker run --rm --pull=never --network none --read-only \
        --user "${probe_uid}:${probe_gid}" ${extra_grp[@]+"${extra_grp[@]}"} \
        --cap-drop ALL --security-opt no-new-privileges:true \
        --pids-limit 32 --memory 64m \
        -v "${sock_vol}:${mount_dir}:ro" \
        --entrypoint python3 "$probe_img" -c 'import errno,socket,sys,time; p=sys.argv[1]; d=time.monotonic()+3.0; exec("while True:\n s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM); s.settimeout(2.0)\n try: s.connect(p); s.close(); sys.exit(0)\n except PermissionError: s.close(); sys.exit(13)\n except OSError as e:\n  s.close()\n  if e.errno in (errno.ENOENT,errno.ECONNREFUSED) and time.monotonic()<d: time.sleep(0.2); continue\n  sys.exit(1)")' "$sock_path" >/dev/null 2>&1
    fi
  }

  if [ -n "$helper_image" ]; then
    HELPER_CHECK="$KIT_DIR/check-code-worktree-helper.sh"
    if ! validate_kit_file "$HELPER_CHECK" "check-code-worktree-helper.sh"; then
      echo "error: missing or unsafe shared worktree helper checker $HELPER_CHECK" >&2
      exit 1
    fi
    if [ "$(docker inspect -f "{{.State.Running}}" "$helper_name" 2>/dev/null || echo false)" != true ]; then
      echo "error: worktree helper container $helper_name is not running" >&2
      exit 1
    fi
    bash "$HELPER_CHECK" --expected-uid 10001 --expected-gid 10001 "$helper_name" >/dev/null || exit 1
    helper_said=", helper qualified beside $helper_image"
  fi
  cli_said=""
  if [ -n "$cli_runner_image" ]; then
    if [ "$(docker inspect -f "{{.State.Running}}" "$cli_runner_name" 2>/dev/null || echo false)" != true ]; then
      echo "error: cli-runner container $cli_runner_name is not running" >&2
      exit 1
    fi
    cli_rc="$(docker inspect -f "{{.RestartCount}}" "$cli_runner_name" 2>/dev/null || echo 1)"
    if [ "$cli_rc" != "0" ]; then
      echo "error: cli-runner container $cli_runner_name restarted (RestartCount=$cli_rc)" >&2
      exit 1
    fi
    cli_errs="$(docker logs "$cli_runner_name" 2>&1 | grep -Eci "Operation not permitted|EPERM|EACCES|could not start" || true)"
    if [ "${cli_errs:-0}" -gt 0 ]; then
      echo "error: cli-runner container $cli_runner_name logged $cli_errs permission/startup error(s)" >&2
      exit 1
    fi
    if ! docker exec "$name" sh -c 'test -r /run/noevia-cli/cap.key' >/dev/null 2>&1; then
      echo "error: web candidate cannot read /run/noevia-cli/cap.key" >&2
      exit 1
    fi
    if ! probe_unix_socket_connect "$image" "$cli_peer_uid" "$cli_peer_uid" "$cli_run_vol" "/run/noevia-cli" "/run/noevia-cli/runner.sock"; then
      echo "error: uid ${cli_peer_uid}:${cli_peer_uid} cannot connect to /run/noevia-cli/runner.sock" >&2
      exit 1
    fi
    cli_said=", cli-runner qualified beside $cli_runner_image"
  fi
  tick_said=""
  if [ -n "$tick_image" ]; then
    if [ "$(docker inspect -f "{{.State.Running}}" "$tick_name" 2>/dev/null || echo false)" != true ]; then
      echo "error: tick-executor container $tick_name is not running" >&2
      exit 1
    fi
    tick_rc="$(docker inspect -f "{{.RestartCount}}" "$tick_name" 2>/dev/null || echo 1)"
    if [ "$tick_rc" != "0" ]; then
      echo "error: tick-executor container $tick_name restarted (RestartCount=$tick_rc)" >&2
      exit 1
    fi
    tick_errs="$(docker logs "$tick_name" 2>&1 | grep -Eci "Operation not permitted|EPERM|EACCES|Permission denied|startup refused|Traceback|FATAL" || true)"
    if [ "${tick_errs:-0}" -gt 0 ]; then
      echo "error: tick-executor container $tick_name logged $tick_errs permission/startup error(s)" >&2
      exit 1
    fi
    if ! docker exec "$name" sh -c 'test -r /run/tick-executor-secrets/token' >/dev/null 2>&1; then
      echo "error: web candidate cannot read /run/tick-executor-secrets/token" >&2
      exit 1
    fi
    if ! probe_unix_socket_connect "$tick_image" 10001 10001 "$tick_sock_vol" "/run/tick-executor" "/run/tick-executor/tick.sock"; then
      echo "error: uid 10001:10001 cannot connect to /run/tick-executor/tick.sock" >&2
      exit 1
    fi
    tick_said=", tick-executor qualified beside $tick_image"
  fi
  kit_sec_said=""
  if [ "$kit_secrets" = 1 ]; then
    kit_sec_said=", kit-secrets applied"
  fi
  if [ -n "$egress_image" ]; then egress_said="qualified beside $egress_image"; else egress_said="NOT qualified"; fi
  if [ "$egress_ready" = 1 ]; then echo "ok: $image ready at $sha ($body), $nonroot_out, error lines: $errors (front $front, egress $egress_said${helper_said}${cli_said}${tick_said}${kit_sec_said})"; else
    echo "error: $image has no authenticated egress Ready beside $egress_image within ${wait_s}s (front $front, error lines: $errors)" >&2; exit 1; fi
  if [ "$egress_ready" = 1 ]; then exit 0; fi
fi
echo "error: $image not ready at $sha within ${wait_s}s (front $front, last answer: ${body:-none}, error lines: $errors)" >&2
exit 1
