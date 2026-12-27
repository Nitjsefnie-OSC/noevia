#!/usr/bin/env bash
# Whether a cli-egress image reads the exact-host rules ("=host") that this runner writes into its grants. An older proxy
# takes "=host" for a name nobody has and refuses every request of every program. Run before a roll; changes nothing.
#
#   check-cli-egress.sh <image>
#
# It asks the image itself, not its tag: a proxy that knows the rules refuses to start on a broken one ("="), an older
# one starts. The container has no network, no grants and no volume, and is removed again.
set -euo pipefail
image=${1:?usage: check-cli-egress.sh <image>}
docker=${DOCKER:-docker}
die() { echo "check-cli-egress: REFUSED: $*" >&2; exit 1; }
"$docker" image inspect "$image" >/dev/null 2>&1 || die "$image is not on this host"
id=$("$docker" run -d --network none --read-only --cap-drop ALL --security-opt no-new-privileges \
  -e CODE_EGRESS_BIND=127.0.0.1 -e CODE_EGRESS_PORT=8041 -e CODE_EGRESS_STATIC_TOKEN=probe-only-not-a-secret \
  -e CODE_EGRESS_STATIC_TASK=probe -e CODE_EGRESS_STATIC_DOMAINS== "$image") || die "$image could not be started"
[ -n "$id" ] || die "$image could not be started"
trap '"$docker" rm -f "$id" >/dev/null 2>&1 || true' EXIT
said=
for _ in $(seq 1 "${CLI_EGRESS_CHECK_S:-10}"); do
  said=$("$docker" logs "$id" 2>&1 || true)
  case "$said" in
    *"invalid exact-host entry"*) echo "check-cli-egress: ok: $image reads =host rules"; exit 0;;
    *egress.listening*) die "$image does not read =host rules: every request of the runner's programs would be refused. Roll cli-egress first (deploy/egress-proxy at 15ca67ac or later)";;
  esac
  sleep 1
done
die "$image did not say whether it reads =host rules"
