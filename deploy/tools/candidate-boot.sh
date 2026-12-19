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

name="cowork-candidate-$sha-$$"
# The data dir must be writable on a tmpfs. Startup runs mkdirSync(UI_DATA_DIR) and then writes the
# sqlite database and the secrets key there. The image default (/app/server/ui-data) sits on the
# read-only root, so without UI_DATA_DIR the candidate exits at startup with EROFS.
data_root="/candidate-data"
data_dir="$data_root/ui-data"
random_token() { head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n'; }
diary_token="$(random_token)"
ui_token="$(random_token)"

egress_name="$name-egress"; net_name="$name-net"; key_dir=""
helper_name="$name-worktree-helper"; helper_dir=""
helper_ws_vol="$name-helper-ws"; helper_sock_vol="$name-helper-sock"
rm_host_dir() {
  local dir="$1" img="$2" sub="$3"
  [ -n "$dir" ] || return 0
  if ! rm -rf -- "$dir" 2>/dev/null; then
    docker run --rm --network none --user 0:0 \
      --entrypoint rm \
      -v "$dir:/d" \
      "$img" -rf "/d/$sub" >/dev/null 2>&1 || true
    rm -rf -- "$dir" >/dev/null 2>&1 || true
  fi
}
cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  if [ -n "$egress_image" ]; then
    docker rm -f "$egress_name" >/dev/null 2>&1 || true
    docker network rm "$net_name" >/dev/null 2>&1 || true
    rm_host_dir "$key_dir" "$egress_image" key
  fi
  if [ -n "$helper_image" ]; then
    docker rm -f "$helper_name" >/dev/null 2>&1 || true
    docker volume rm "$helper_sock_vol" "$helper_ws_vol" >/dev/null 2>&1 || true
    rm_host_dir "$helper_dir" "$helper_image" token
  fi
}
trap cleanup EXIT

web_net=(--network none); egress_args=(); helper_args=()
if [ -n "$egress_image" ]; then
  # #4317: unprivileged web runs as 10001:1006 (--group-add 1006); explicit reduced-root Code mode runs as 0:0 with CHOWN/DAC_OVERRIDE/FOWNER.
  eg_uid=10001
  if [ "$hardening_mode" = "reduced-root" ]; then eg_uid=0; fi
  key_dir="$(mktemp -d)"
  if [ "$(id -u)" -eq 0 ]; then
    install -d -m 0750 -o "$eg_uid" -g 1006 "$key_dir/key"
  else
    # Avoid host EPERM when running as a non-root operator without weakening mode or ownership.
    docker run --rm --network none --user 0:0 \
      --entrypoint install \
      -v "$key_dir:/d" \
      "$egress_image" -d -m 0750 -o "$eg_uid" -g 1006 /d/key >/dev/null
  fi
  docker network create --internal "$net_name" >/dev/null
  key_mount=/run/noevia-egress-control
  docker run -d --name "$egress_name" --network "$net_name" --network-alias egress-rs-code \
    --read-only --cap-drop ALL --security-opt no-new-privileges --group-add 1006 \
    -v "$key_dir/key:$key_mount:ro" \
    -e CODE_EGRESS_BIND=egress-rs-code -e CODE_EGRESS_PORT=8040 \
    -e CODE_EGRESS_CONTROL_KEY_FILE="$key_mount/current.key" \
    -e CODE_EGRESS_CONTROL_KEY_UID="$eg_uid" -e CODE_EGRESS_CONTROL_KEY_GID=1006 \
    "$egress_image" --native-control-v1 >/dev/null
  web_net=(--network "$net_name")
  egress_args=(-v "$key_dir/key:$key_mount"
    -e CODE_EGRESS_PORT=8040 -e CODE_EGRESS_IMPL=rust -e CODE_EGRESS_RUST_HOST=egress-rs-code
    -e CODE_EGRESS_CONTROL_KEY_FILE="$key_mount/current.key" -e CODE_EGRESS_KEY_UID="$eg_uid" -e CODE_EGRESS_KEY_GID=1006)
  if [ "$hardening_mode" = "unprivileged" ]; then
    egress_args=(--group-add 1006 "${egress_args[@]}")
  fi
fi

if [ -n "$helper_image" ]; then
  helper_token="$(random_token)"
  helper_dir="$(mktemp -d)"
  if [ "$(id -u)" -eq 0 ]; then
    (umask 0337 && printf '%s\n' "$helper_token" > "$helper_dir/token")
    chown 0:10001 "$helper_dir/token"
    chmod 0440 "$helper_dir/token"
  else
    # Pipe token over stdin so it never appears in argv, env, or logs.
    printf '%s\n' "$helper_token" | docker run -i --rm --network none --user 0:0 \
      --entrypoint sh \
      -v "$helper_dir:/d" \
      "$helper_image" -c 'umask 0337 && cat > /d/token && chown 0:10001 /d/token && chmod 0440 /d/token' >/dev/null
  fi
  docker volume create "$helper_ws_vol" >/dev/null
  docker volume create "$helper_sock_vol" >/dev/null
  docker run -d --name "$helper_name" \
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
    -v "$helper_dir/token:/run/code-worktree-helper-secrets/token:ro" \
    "$helper_image" >/dev/null
  helper_args=(
    -e NOEVIA_CODE_WORKTREE_HELPER_SOCKET=/run/code-worktree-helper/helper.sock
    -e NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE=/run/code-worktree-helper-secrets/token
    -v "$helper_sock_vol:/run/code-worktree-helper:ro"
    -v "$helper_dir/token:/run/code-worktree-helper-secrets/token:ro"
  )
fi

# sbstndalton/noevia#4317: shared non-root check (deploy/release-kit/check-web-nonroot.sh).
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
NONROOT_CHECK="$SCRIPT_DIR/../release-kit/check-web-nonroot.sh"
if [ ! -f "$NONROOT_CHECK" ]; then
  echo "error: missing shared non-root checker $NONROOT_CHECK" >&2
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

docker run -d --name "$name" \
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
  "$image" ${mode_cmd[@]+"${mode_cmd[@]}"} >/dev/null

# The probe runs inside the container (the network is disabled, so the host cannot reach it).
probe='fetch("http://127.0.0.1:"+(process.env.UI_PORT||8021)+"/api/ready",{signal:AbortSignal.timeout(4000)})'
probe+='.then(r=>r.text()).then(t=>console.log(t)).catch(()=>process.exit(1))'
deadline=$(( $(date +%s) + wait_s ))
body=""
ready=0
while :; do
  if [ "$(docker inspect -f '{{.State.Running}}' "$name" 2>/dev/null || echo false)" != true ]; then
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
  sleep 2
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
    sleep 2
  done
fi

# Count, never print, the log lines: they can carry paths and request detail.
errors="$(docker logs "$name" 2>&1 | grep -Eci 'error|EROFS|FATAL' || true)"
if [ "$ready" = 1 ]; then
  # sbstndalton/noevia#4317: verify container Config.User and ps processes via shared checker.
  nonroot_out="$(bash "$NONROOT_CHECK" --mode "$hardening_mode" "$image" "$name")" || exit 1
  helper_said=""
  if [ -n "$helper_image" ]; then
    HELPER_CHECK="$SCRIPT_DIR/../release-kit/check-code-worktree-helper.sh"
    if [ ! -f "$HELPER_CHECK" ]; then
      echo "error: missing shared worktree helper checker $HELPER_CHECK" >&2
      exit 1
    fi
    if [ "$(docker inspect -f '{{.State.Running}}' "$helper_name" 2>/dev/null || echo false)" != true ]; then
      echo "error: worktree helper container $helper_name is not running" >&2
      exit 1
    fi
    bash "$HELPER_CHECK" --expected-uid 10001 --expected-gid 10001 "$helper_name" >/dev/null || exit 1
    helper_said=", helper qualified beside $helper_image"
  fi
  if [ -n "$egress_image" ]; then egress_said="qualified beside $egress_image"; else egress_said="NOT qualified"; fi
  if [ "$egress_ready" = 1 ]; then echo "ok: $image ready at $sha ($body), $nonroot_out, error lines: $errors (front $front, egress $egress_said${helper_said})"; else
    echo "error: $image has no authenticated egress Ready beside $egress_image within ${wait_s}s (front $front, error lines: $errors)" >&2; exit 1; fi
  if [ "$egress_ready" = 1 ]; then exit 0; fi
fi
echo "error: $image not ready at $sha within ${wait_s}s (front $front, last answer: ${body:-none}, error lines: $errors)" >&2
exit 1
