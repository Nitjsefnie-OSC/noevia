#!/usr/bin/env bash
# Run only in the ephemeral GitHub runner, using exact reviewed companion checkouts.
# All created containers/networks/key files belong to this one synthetic test.
set -euo pipefail
[[ ${GITHUB_ACTIONS:-} == true && ${NOEVIA_EGRESS_ISOLATED_QUALIFICATION:-} == 1 ]] || { echo 'isolated GitHub qualification context required' >&2; exit 2; }
root=$(cd "$(dirname "$0")/../.." && pwd)
layout=$(sed -n 's/^NOEVIA_LAYOUT=//p' "$root/release/versions.lock" | tail -1)
# Monorepo layout only: the reviewed Rust is the egress Dockerfile's pinned noevia-rs commit from this repo's history
# and the reviewed Core is this commit's core/. Nothing is downloaded and no token or secret is read.
[[ "$layout" == monorepo ]] || { echo 'qualify-egress-native-image.sh needs the monorepo layout (NOEVIA_LAYOUT=monorepo)' >&2; exit 2; }
[[ $# == 0 ]] || { echo 'usage: qualify-egress-native-image.sh' >&2; exit 2; }
core="$root/core"
rs_ref=$(sed -n 's/^ARG NOEVIA_RS_REF=//p' "$root/deploy/egress-proxy/Dockerfile" | tail -1)
rs_sub=$(sed -n 's/^ARG NOEVIA_RS_SUBTREE=//p' "$root/deploy/egress-proxy/Dockerfile" | tail -1)
rs_sha=$(sed -n 's/^ARG NOEVIA_RS_SHA256=//p' "$root/deploy/egress-proxy/Dockerfile" | tail -1)
[[ $rs_ref =~ ^[0-9a-f]{40}$ && $rs_sha =~ ^[0-9a-f]{64}$ ]] || { echo 'egress Dockerfile has no exact Rust ref and sha256' >&2; exit 2; }
[[ -z "$rs_sub" || "$rs_sub" == rs ]] || { echo "egress Dockerfile NOEVIA_RS_SUBTREE '$rs_sub' is unsupported" >&2; exit 2; }
git -C "$root" merge-base --is-ancestor "$rs_ref" HEAD 2>/dev/null || { echo "egress Dockerfile Rust ref $rs_ref is not in this repo's history" >&2; exit 2; }
if [[ "$rs_sub" == rs ]]; then
  git -C "$root" rev-parse --verify --quiet origin/main^{commit} >/dev/null || { echo 'no origin/main to check the egress rs/ subtree pin against' >&2; exit 2; }
  git -C "$root" merge-base --is-ancestor "$rs_ref" origin/main 2>/dev/null || { echo "egress Dockerfile rs/ subtree pin $rs_ref is not in origin/main's history" >&2; exit 2; }
  git -C "$root" cat-file -e "$rs_ref:rs/Cargo.toml" 2>/dev/null || { echo "egress Dockerfile rs/ subtree pin $rs_ref has no rs/Cargo.toml" >&2; exit 2; }
else
  git -C "$root" cat-file -e "$rs_ref:Cargo.toml" 2>/dev/null || { echo "egress Dockerfile Rust ref $rs_ref is not a noevia-rs commit" >&2; exit 2; }
fi
[[ -z $(git -C "$root" status --porcelain -- core deploy/egress-proxy) ]] || { echo 'monorepo core/ or deploy/egress-proxy/ working tree is dirty' >&2; exit 2; }
for f in tests/reference/code-egress-control.cjs tests/reference/code-egress.cjs server/code-egress.cjs server/code-egress-client.cjs; do
  git -C "$root" ls-files --error-unmatch -- "core/$f" >/dev/null 2>&1 || { echo "reviewed Core lacks tracked core/$f" >&2; exit 2; }
done
grep -qF 'FROZEN ORACLE' "$core/tests/reference/code-egress-control.cjs" || { echo 'reviewed Core control oracle is not the frozen one' >&2; exit 2; }
work=$(mktemp -d)
name="noevia-egress-${work##*/}"
name=${name,,}
name=${name//./-}
created=0
cleanup() {
  if [[ $created == 1 ]]; then
    docker compose -p "$name" -f "$work/native.json" --profile code down --timeout 5 >/dev/null 2>&1 || true
  fi
  # Only this run's owned synthetic files. Never prune Docker or touch operator volumes.
  sudo rm -rf -- "$work"
}
trap cleanup EXIT
# The build context is a copy of deploy/egress-proxy with the pinned snapshot staged from history
# (stage-rs-pins.sh checks its sha256 against the Dockerfile's). Its path set, executable modes, types, links and file
# contents are compared with the reviewed export without extracting it; the Dockerfile then checks the same sha256.
mkdir "$work/ctx"
cp -R "$root/deploy/egress-proxy/." "$work/ctx/"
bash "$root/deploy/tools/stage-rs-pins.sh" "$work/ctx" >/dev/null
if [[ "$rs_sub" == rs ]]; then
  git -C "$root" -c tar.umask=0002 archive --format=tar --mtime="$(git -C "$root" show -s --format=%cI "$rs_ref")" "$rs_ref:rs" > "$work/expected.tar"
else
  git -C "$root" archive --format=tar "$rs_ref" > "$work/expected.tar"
fi
archive_sum=$(python3 "$root/deploy/tools/verify-egress-source-archive.py" "$work/expected.tar" "$work/ctx/rs-pins/$rs_ref.tar" "noevia-rs-$rs_ref")
[[ "$archive_sum" == "$rs_sha" ]] || { echo "staged egress source sha256 $archive_sum is not the Dockerfile's $rs_sha" >&2; exit 1; }
image="$name:native"
oci_rev="$(git -C "$root" rev-parse HEAD)"
oci_args=()
while IFS= read -r line; do
  oci_args+=("$line")
done < <(bash "$root/deploy/tools/oci-build-args.sh" "$oci_rev")
docker build --target native-control --build-arg "NOEVIA_RS_REF=$rs_ref" --build-arg "NOEVIA_RS_SHA256=$archive_sum" "${oci_args[@]}" -t "$image" "$work/ctx"
# Prepare only the new owned synthetic profile; never repair an old operator volume.
sudo install -d -m 0750 -o 0 -g 1006 "$work/key"
CODE_EGRESS_CONTROL_KEY_DIR="$work/key" CODE_EGRESS_KEY_UID=0 CODE_EGRESS_KEY_GID=1006 CODE_EGRESS_IMPL=rust CODE_EGRESS_PORT=8040 \
 docker compose --env-file "$root/.env.example" --project-directory "$root" --profile code -f "$root/compose.yaml" \
 -f "$root/deploy/examples/code-sandbox.override.yml" -f "$root/deploy/examples/code-egress-rust.override.yml" config --format json > "$work/profile.json"
python3 "$root/deploy/tools/check-egress-native-profile.py" --project-root "$root" < "$work/profile.json"
python3 - "$work" "$name" "$image" <<'PY'
import json, pathlib, sys
work, name, image = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3]
config = json.loads((work / 'profile.json').read_text())
service = config['services']['egress-rs']
service.pop('build'); service['image'] = image
# Use the actual rendered native service, with fresh isolated network names.
config = {'services': {'egress-rs': service}, 'networks': {'code': {'name': name + '-code', 'internal': True}, 'default': {'name': name + '-default'}}}
(work / 'native.json').write_text(json.dumps(config))
web = json.loads((work / 'profile.json').read_text())['services']['web']['environment']
(work / 'client.env').write_text('\n'.join(k + '=' + str(v) for k, v in web.items() if k.startswith('CODE_EGRESS_')) + '\nNOEVIA_EGRESS_CORE_ROOT=/reviewed-core\n')
PY
# Select the same Node runtime family as build/web.Dockerfile; no model or live web runtime.
docker pull node:22-bookworm
created=1
docker compose -p "$name" -f "$work/native.json" --profile code up -d --no-build egress-rs
container=$(docker compose -p "$name" -f "$work/native.json" --profile code ps -q egress-rs)
[[ -n "$container" && $(docker exec "$container" id -u) == 65532 ]] || { echo 'native runtime UID mismatch' >&2; exit 1; }
docker inspect "$container" > "$work/runtime.json"
python3 - "$work/runtime.json" "$name" "$work/key" <<'PY'
import json, sys
runtime = json.load(open(sys.argv[1]))[0]
name, key = sys.argv[2:]
assert runtime['Config']['User'] == '65532:65532'
host = runtime['HostConfig']
assert host['ReadonlyRootfs'] and 'ALL' in host['CapDrop']
assert '1006' in host['GroupAdd']
assert any(v.startswith('no-new-privileges') for v in host['SecurityOpt'])
assert not host['PortBindings']
mount = next(v for v in runtime['Mounts'] if v['Destination'] == '/run/noevia-egress-control')
assert mount['Type'] == 'bind' and mount['Source'] == key and not mount['RW']
networks = runtime['NetworkSettings']['Networks']
assert 'egress-rs-code' in networks[name + '-code']['Aliases']
assert 'egress-rs-code' not in networks[name + '-default']['Aliases']
PY
# No native published ports, no client external network, no sandbox key access.
docker run --rm --pull never --read-only --cap-drop ALL --security-opt no-new-privileges --pids-limit 128 --memory 512m --cpus 1 \
 --network "$name-code" --group-add 1006 --env-file "$work/client.env" \
 --mount "type=bind,src=$work/key,dst=/run/noevia-egress-control" \
 --mount "type=bind,src=$core,dst=/reviewed-core,readonly" \
 --mount "type=bind,src=$root/deploy/tools/qualify-egress-native-client.cjs,dst=/qualification.cjs,readonly" \
 node:22-bookworm node /qualification.cjs
