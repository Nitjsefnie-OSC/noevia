#!/usr/bin/env bash
# Release build of the web image with the version stamp guaranteed (issue #574).
# A plain `docker build` without --build-arg COWORK_VERSION stamps version.json as
# 0.2.0+...; this always passes it, turns on the Dockerfile guard, and checks the
# built image's dist/version.json before returning.
#
# Since the repo split cutover (#952) the build context is an ASSEMBLED release tree: the
# unpacked deploy/tools/assemble-release.sh tarball (noevia/, web/, core/, services/, rs/,
# rs-pins/, release-refs), built with noevia/build/web.Dockerfile. Since the monorepo
# consolidation every part of that tree comes from this repo at <sha>. On the server that tree is
# releases/<sha>/ itself.
#
# Usage: build-web-release.sh [options] <sha> [tree-dir]
#   --build-host <ssh-target>   Build on a remote Docker host over SSH (default: $NOEVIA_BUILD_HOST_SSH if set).
#   --local-build               Force building on the local Docker daemon, overriding $NOEVIA_BUILD_HOST_SSH.
#   --ssh-opt <opt>             Extra option passed to ssh (repeatable; also $NOEVIA_BUILD_HOST_SSH_OPTS).
#   --remote-dir <dir>          Remote staging root for --build-host (default: $NOEVIA_BUILD_HOST_REMOTE_DIR or /tmp).
#   tree-dir defaults to $COWORK_SOURCE_DIR when set, else the current directory.
# Tag: cowork-web:<sha> (the tag compose.yaml expects).
set -euo pipefail

usage() {
  echo "usage: build-web-release.sh [--build-host <ssh-target>|--local-build] [--ssh-opt <opt>]... [--remote-dir <dir>] <release-sha> [tree-dir]" >&2
  exit 2
}

build_host="${NOEVIA_BUILD_HOST_SSH:-}"
local_build="${NOEVIA_LOCAL_BUILD:-0}"
remote_dir="${NOEVIA_BUILD_HOST_REMOTE_DIR:-/tmp}"
ssh_opts=()
if [ -n "${NOEVIA_BUILD_HOST_SSH_OPTS:-}" ]; then
  # Split space-separated SSH options (e.g. "-p 2222 -o BatchMode=yes").
  read -r -a ssh_opts <<< "$NOEVIA_BUILD_HOST_SSH_OPTS"
fi

while [ $# -gt 0 ]; do
  case "$1" in
    --build-host)
      [ $# -ge 2 ] || usage
      build_host="$2"
      local_build=0
      shift 2
      ;;
    --local-build)
      local_build=1
      shift
      ;;
    --ssh-opt)
      [ $# -ge 2 ] || usage
      ssh_opts+=("$2")
      shift 2
      ;;
    --remote-dir)
      [ $# -ge 2 ] || usage
      remote_dir="$2"
      shift 2
      ;;
    --)
      shift
      break
      ;;
    -h|--help)
      usage
      ;;
    -*)
      echo "error: unknown option '$1'" >&2
      usage
      ;;
    *)
      break
      ;;
  esac
done

if [ "$local_build" = "1" ]; then
  build_host=""
fi

sha="${1:-}"
if [[ ! "$sha" =~ ^[0-9a-f]{7,40}$ ]]; then
  usage
fi
tree="${2:-${COWORK_SOURCE_DIR:-.}}"
dockerfile="$tree/noevia/build/web.Dockerfile"
if [[ ! -f "$dockerfile" || ! -f "$tree/release-refs" ]]; then
  echo "error: $tree is not an assembled release tree (needs noevia/build/web.Dockerfile and release-refs; see deploy/tools/assemble-release.sh)" >&2
  exit 2
fi
# The tree must be the release being tagged: release-refs names the noevia sha it was assembled at.
tree_sha="$(sed -n 's/^NOEVIA_SHA=//p' "$tree/release-refs")"
if [[ "$tree_sha" != "$sha" ]]; then
  echo "error: $tree was assembled at noevia ${tree_sha:-<none>}, not $sha" >&2
  exit 2
fi
image="cowork-web:$sha"
# #1148: this helper never builds or tags Diary; the guard makes that a refusal, not a convention.
guard_script="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/../preflight/diary-image-guard.sh"
[[ -f "$guard_script" ]] || { echo "error: $guard_script is missing; not building (#1148)" >&2; exit 2; }
# shellcheck source=../preflight/diary-image-guard.sh
source "$guard_script"
guard_diary_image docker build -f "$dockerfile" --build-arg "COWORK_VERSION=$sha" -t "$image" "$tree" || exit $?
# A tree from before the monorepo consolidation fetches the private noevia-rs pin through the BuildKit secret
# gh_read (lib/gh-read.sh; never an ARG). A monorepo tree carries its Rust snapshots (rs/, rs-pins/) and its
# Dockerfile mounts no secret, so none is read or passed.
secret_args=()
if grep -q 'id=gh_read' "$dockerfile"; then
  if [ -n "$build_host" ]; then
    echo "error: pre-consolidation tree mounts gh_read secret; refusing remote build on $build_host (use --local-build)" >&2
    exit 2
  fi
  # shellcheck source=lib/gh-read.sh
  source "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/lib/gh-read.sh"
  gh_secret="$(gh_read_secret_arg)" || exit 2
  secret_args=(--secret "$gh_secret")
fi
oci_args=()
while IFS= read -r line; do
  oci_args+=("$line")
done < <(bash "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/oci-build-args.sh" "$sha")

if [ -n "$build_host" ]; then
  if [[ ! "$build_host" =~ ^[A-Za-z0-9._@:-]+$ ]]; then
    echo "error: invalid --build-host '$build_host'" >&2
    exit 2
  fi
  if [[ ! "$remote_dir" =~ ^/[A-Za-z0-9._/-]+$ ]]; then
    echo "error: invalid --remote-dir '$remote_dir' (must be an absolute path)" >&2
    exit 2
  fi
  tree_kib=""
  if ! tree_kib="$(du -sk "$tree" | awk '{print $1}')"; then
    echo "error: could not determine size of release tree $tree" >&2
    exit 2
  fi
  if [[ ! "$tree_kib" =~ ^[0-9]+$ ]]; then
    echo "error: could not determine size of release tree $tree" >&2
    exit 2
  fi
  need_kib=$(( tree_kib * 3 ))
  avail_kib=""
  # shellcheck disable=SC2029
  if ! avail_kib="$(
    ssh ${ssh_opts[@]+"${ssh_opts[@]}"} "$build_host" \
      "target='$remote_dir'; while [ ! -e \"\$target\" ] && [ \"\$target\" != / ]; do target=\$(dirname -- \"\$target\"); done; out=\$(LC_ALL=C df -Pk -- \"\$target\") || exit 1; printf '%s\n' \"\$out\" | awk 'NR==2 && NF>=6 {print \$(NF-2)}'" </dev/null
  )"; then
    echo "error: could not determine free disk space on $build_host:$remote_dir (got '${avail_kib}')" >&2
    exit 2
  fi
  if [[ ! "$avail_kib" =~ ^[0-9]+$ ]]; then
    echo "error: could not determine free disk space on $build_host:$remote_dir (got '${avail_kib}')" >&2
    exit 2
  fi
  if [ "$avail_kib" -lt "$need_kib" ]; then
    echo "error: insufficient disk space on $build_host:$remote_dir: need at least ${need_kib} KiB (3x release tree size ${tree_kib} KiB), have ${avail_kib} KiB free" >&2
    exit 2
  fi
  remote_tree="${remote_dir%/}/noevia-web-build-${sha}-$$"
  # shellcheck disable=SC2029
  tar -C "$tree" -cf - . | ssh ${ssh_opts[@]+"${ssh_opts[@]}"} "$build_host" \
    "rm -rf -- '$remote_tree' && mkdir -p -- '$remote_tree' && tar -xf - -C '$remote_tree'"
  # ssh joins its arguments into one string that the remote shell re-parses, so shell-quote each
  # argument here: an OCI value with spaces or metacharacters stays one argument.
  remote_args="$(printf '%q ' "$sha" "$remote_tree" "$image" "${oci_args[@]}")"
  stamped="$(
    # shellcheck disable=SC2029
    ssh ${ssh_opts[@]+"${ssh_opts[@]}"} "$build_host" \
      "bash -s -- $remote_args" <<'REMOTE_BUILD'
set -euo pipefail
sha="$1"
remote_tree="$2"
image="$3"
shift 3
trap 'rm -rf -- "$remote_tree"' EXIT
export PATH="$HOME/.local/bin:$PATH"
if [ -z "${XDG_RUNTIME_DIR:-}" ]; then
  XDG_RUNTIME_DIR="/run/user/$(id -u)"
  export XDG_RUNTIME_DIR
fi
docker build -f "$remote_tree/noevia/build/web.Dockerfile" \
  --build-arg "COWORK_VERSION=$sha" \
  --build-arg REQUIRE_RELEASE_VERSION=1 \
  "$@" \
  -t "$image" "$remote_tree" >&2
if grep -q 'noevia-web-supervisor' "$remote_tree/noevia/build/web.Dockerfile"; then
  bash "$remote_tree/noevia/deploy/tools/check-web-supervisor-image.sh" "$image" >&2
fi
docker run --rm --entrypoint cat "$image" /app/dist/version.json
REMOTE_BUILD
  )"
else
  # CI only: WEB_QUALIFY_TESTS=0 leaves the in-image client/server test run to the sharded jobs that run the same
  # files (deploy/tools/web-qualification.sh); NOEVIA_WEB_BUILD_EXTRA_ARGS adds docker build flags (build cache).
  # A release build sets neither, so it still runs the whole suite inside the build, as before.
  extra_args=()
  if [ "${WEB_QUALIFY_TESTS:-1}" = 0 ]; then extra_args+=(--build-arg WEB_QUALIFY_TESTS=0); fi
  if [ -n "${NOEVIA_WEB_BUILD_EXTRA_ARGS:-}" ]; then
    read -r -a more_args <<< "$NOEVIA_WEB_BUILD_EXTRA_ARGS"
    extra_args+=("${more_args[@]}")
  fi
  docker build ${secret_args[@]+"${secret_args[@]}"} -f "$dockerfile" \
    --build-arg "COWORK_VERSION=$sha" \
    --build-arg REQUIRE_RELEASE_VERSION=1 \
    ${extra_args[@]+"${extra_args[@]}"} \
    "${oci_args[@]}" \
    -t "$image" "$tree"
  if grep -q 'noevia-web-supervisor' "$dockerfile"; then
    bash "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/check-web-supervisor-image.sh" "$image"
  fi
  stamped="$(docker run --rm --entrypoint cat "$image" /app/dist/version.json)"
fi
if ! grep -q "\"version\":\"$sha\"" <<<"$stamped"; then
  echo "error: $image dist/version.json is not stamped with $sha: $stamped" >&2
  exit 1
fi
echo "ok: $image stamped $sha ($stamped)"
