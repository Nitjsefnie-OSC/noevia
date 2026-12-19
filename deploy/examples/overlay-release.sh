#!/bin/bash
# Guarded overlay release for the live Apphost install. Run ON the server as root.
#
# For releases where the web and server dependencies (noevia-web's package-lock.json, noevia-core's
# server/package-lock.json) are unchanged since OLD: reuse OLD's
# installed node_modules instead of running npm on the box (its IPv6 route to the
# registry is broken). Builds cowork-web:NEW from OLD's image with dist/, server/ and contracts/ replaced,
# bumps COWORK_VERSION, repoints the release, and rolls back automatically if the health wait
# fails. The native engine (llama) must stay untouched.
#
# THIS IS NOT A WEB-ONLY RELEASE. Besides web, it recreates diary and ocr
# (`up -d --no-build --no-deps --wait web diary ocr`) and brings up docling and code-sandbox
# when the deployment defines them. On one host it first starts inference-gate (#2115), by name. The sidecars keep their own DIARY_VERSION / OCR_VERSION /
# MODEL_MANAGER_VERSION / DOCLING_VERSION / CODE_SANDBOX_VERSION tags (nothing is retagged
# forward), but each recreate is a restart. When the sidecars must stay up, release web by hand
# instead: layer dist/, server/ and contracts/ onto the previous cowork-web:<sha>, point `current` and
# COWORK_VERSION at the new release (back up .env first), then
#   tools/preflight/up.sh --env-file <abs path to .env> -- -d --no-build --no-deps --wait web
# (docs/deployment.md, "Web-only release"). A Diary change to agent/ ships separately with
# diary-overlay.sh (it never replaces config/ or scripts/; a prompt or config change needs a Diary image rebuild).
#
# Before running:
#   1. Locally, from a clean noevia checkout (repo split, #952: the client and server come from the
#      repos pinned in release/versions.lock at $NEW, not from this repo):
#        deploy/tools/assemble-release.sh $NEW <out>        # writes <out>/noevia-release-$NEW.tar.gz
#        mkdir <out>/tree && tar -xzf <out>/noevia-release-$NEW.tar.gz -C <out>/tree
#        cd <out>/tree/web && npm ci && STAMP_VERSION=$NEW npm run build    # a fresh dist/
#        cd <out>/tree && COPYFILE_DISABLE=1 tar --no-xattrs -czf <out>/app-$NEW.tar.gz \
#          -C web dist -C ../core server contracts
#      Use the same $NEW string for both (release-refs records it and is checked below).
#   2. scp <out>/noevia-release-$NEW.tar.gz and <out>/app-$NEW.tar.gz to /tmp on the server.
#   3. Take the appdata backup:
#      php /usr/local/emhttp/plugins/appdata.backup/scripts/backup.php
# Usage: overlay-release.sh OLD NEW
# Afterwards: record the release in docs/deployment.md and the Apphost changelog.
set -euo pipefail
OLD=${1:?old release sha}; NEW=${2:?new release sha}
# Both become path components, image tags and a sed replacement below: only a hex SHA is allowed.
for sha in "$OLD" "$NEW"; do
  [[ $sha =~ ^[0-9a-f]{7,40}$ ]] || { echo "release sha must be 7 to 40 lowercase hex characters, got: $sha" >&2; exit 1; }
done
base=/mnt/docker/appdata/cowork; config=$base/config/.env
manager=/boot/config/plugins/compose.manager/projects/Cowork

# BEGIN preflight-installed (deploy/tests/test_overlay_scripts.py runs this block)
# #1597: up.sh fails closed unless the rest of deploy/preflight is installed beside it. Check the installed
# copy before anything is built, stopped or changed, so a partial install cannot strand a service.
for f in up.sh diary-image-guard.sh check.php diary-models-check.sh; do
  [ -f "$base/tools/preflight/$f" ] || { echo "$base/tools/preflight/$f is missing; install the whole deploy/preflight directory with deploy/preflight/install.sh; not deploying" >&2; exit 1; }
done
# END preflight-installed
[ "$(readlink -f "$base/current")" = "$base/releases/$OLD" ]
[ "$(sed -n 's/^COWORK_VERSION=//p' "$config")" = "$OLD" ]
# Every sidecar tag the .env pins must already exist locally: this release builds none of
# them and `up --no-build` would otherwise try to pull a tag nobody built.
for pair in diary:DIARY_VERSION ocr:OCR_VERSION model-loader:MODEL_MANAGER_VERSION docling:DOCLING_VERSION code-sandbox:CODE_SANDBOX_VERSION; do
  svc=${pair%%:*}; key=${pair#*:}; tag=$(sed -n "s/^$key=//p" "$config")
  case $key in DIARY_VERSION|OCR_VERSION) [ -n "$tag" ] || { echo "$key is not set in $config; see docs/deployment.md 'Migrating an existing .env'" >&2; exit 1; } ;; esac
  [ -z "$tag" ] || docker image inspect "cowork-$svc:$tag" >/dev/null 2>&1 \
    || { echo "$key=$tag but image cowork-$svc:$tag does not exist; not deploying" >&2; exit 1; }
done
# Any required tag the deployment's compose files use but .env lacks fails here, before anything changes.
(cd "$manager" && docker compose --env-file "$config" --profile code config -q) \
  || { echo "compose config fails with $config; set the missing *_VERSION keys first" >&2; exit 1; }
# BEGIN inference-gate (deploy/tests/test_inference_gate_2115.py runs this block with a fake docker)
# noevia#2115: on one host, web and Diary reach the chat router only through inference-gate, so it must be
# running before the Diary model check below (which resolves it from the Diary side) and before the cutover.
# Start it by name with --no-deps: the router (llama) is already on the models network and is never
# recreated here, and the model loader is not needed by the gate. A split layout runs the gate on the
# inference machine, defines no inference-gate service here, and this step does nothing.
if (cd "$manager" && docker compose --env-file "$config" --profile code config --services) | grep -x inference-gate >/dev/null; then
  (cd "$manager" && docker compose --env-file "$config" --profile code up -d --no-build --no-deps --wait --wait-timeout 120 inference-gate) \
    || { echo "inference-gate did not become healthy; chat and the Diary model check need it (#2115); not deploying" >&2; exit 1; }
fi
# END inference-gate
# BEGIN diary-models-check (deploy/tests/test_diary_models_check_2105.py)
# #2105: the diary refuses every answer when the chat or aux model id it receives is not served by the chat router
# (services#2099). Resolve the Compose project this cutover deploys with the same .env, read the diary service's
# environment, and compare it with the router's model list (one read-only GET, nothing is woken). Refuse here, before
# anything is built, stopped or changed. Fails closed.
bash "$base/tools/preflight/diary-models-check.sh" --env-file "$config" --project-dir "$manager" \
  || { echo "the diary model settings the cutover would deploy name models the chat router does not serve (or could not be checked); not deploying (#2105)" >&2; exit 1; }
# END diary-models-check

# The engine and the model loader are optional (a deployment without llama.cpp has neither).
# A missing engine is "" before and after, so the untouched check at the end still holds. Only
# docker's "No such object" means absent: any other inspect failure (daemon hiccup, permissions)
# must stop the release here, before anything changes, not be read as "no engine".
# BEGIN container-id (deploy/tests/test_overlay_scripts.py runs this block with a fake docker)
container_id() {
  local out
  if out=$(docker inspect "$1" --format '{{.Id}}' 2>&1); then
    # stderr is folded into $out, so a CLI warning may precede the id. Take only a line that is
    # exactly a 64-hex id; anything else (no id, two ids) stops the release rather than being
    # compared as if it were an id and reported later as "the engine container changed".
    local ids
    ids=$(printf '%s\n' "$out" | grep -E '^[0-9a-f]{64}$' || true)
    if [ -n "$ids" ] && [ "$(printf '%s\n' "$ids" | wc -l)" -eq 1 ]; then printf '%s' "$ids"; return 0; fi
    echo "docker inspect $1 returned unexpected output, not deploying: $out" >&2
    return 1
  fi
  case $out in
    *"No such object"*|*"No such container"*) return 0 ;;
  esac
  echo "docker inspect $1 failed, not deploying: $out" >&2
  return 1
}
# END container-id
old_native=$(container_id cowork-llama-1) || exit 1

# The release folder is the assembled tree (noevia/, web/, core/, services/, release-refs; #952),
# so COWORK_SOURCE_DIR=current keeps every sidecar's build context at services/<name>. It must be
# the tree for NEW, not a stale or monorepo-era archive.
src="/tmp/noevia-release-$NEW.tar.gz"
[ -f "$src" ] || { echo "$src missing; assemble it with deploy/tools/assemble-release.sh $NEW" >&2; exit 1; }
src_sha=$(tar -xzOf "$src" release-refs | sed -n 's/^NOEVIA_SHA=//p')
[ "$src_sha" = "$NEW" ] || { echo "$src was assembled at noevia '${src_sha}', not $NEW; not deploying" >&2; exit 1; }
mkdir -p "$base/releases/$NEW"
tar -xzf "$src" -C "$base/releases/$NEW"
for need in noevia/compose.yaml noevia/build/web-supervisor.sh web/package.json core/server/index.cjs services/diary/Dockerfile; do
  [ -e "$base/releases/$NEW/$need" ] || { echo "releases/$NEW lacks $need; not deploying" >&2; exit 1; }
done

work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
tar -xzf "/tmp/app-$NEW.tar.gz" -C "$work"
rm -rf "$work/server/node_modules" "$work/server/ui-data"
# A failed local build leaves dist empty or missing; never ship that.
[ -f "$work/dist/index.html" ] && ls "$work"/dist/assets/*.js >/dev/null 2>&1 || { echo "app-$NEW.tar.gz has no built dist/; rebuild locally" >&2; exit 1; }
# server/ requires ../contracts (#897); an archive without it would boot-crash the new image.
ls "$work"/contracts/*.json >/dev/null 2>&1 || { echo "app-$NEW.tar.gz has no contracts/; pack dist server contracts" >&2; exit 1; }
# Each overlay adds layers on top of the previous image, and Docker refuses to build past 127
# (release 96371d5 failed with "max depth exceeded" on 2026-09-18). Past 100 layers, build the
# release on a flattened copy of OLD instead: one layer with the same files, and the same
# settings (env, workdir, ports, user, entrypoint, cmd, health check) read back from the image.
# ($base is the appdata directory above, so the image lives in $web_image.)
# OLD's own image and tag are untouched, so rollback to OLD is unaffected.
web_image="cowork-web:$OLD"
layers=$(docker image inspect "$web_image" --format '{{len .RootFS.Layers}}')
if [ "$layers" -gt 100 ]; then
  flat="$(mktemp -d)"
  docker image inspect "$web_image" --format '{{json .Config}}' | jq -r --arg src "$web_image" '
    "FROM scratch", "COPY --from=\($src) / /",
    ((.Env // [])[] | (split("=") as $kv | "ENV \($kv[0])=\($kv[1:] | join("=") | @json)")),
    (if (.WorkingDir // "") != "" then "WORKDIR \(.WorkingDir)" else empty end),
    ((.ExposedPorts // {}) | keys[] | "EXPOSE \(.)"),
    (if (.User // "") != "" then "USER \(.User)" else empty end),
    (if .Entrypoint then "ENTRYPOINT \(.Entrypoint | tojson)" else empty end),
    (if .Cmd then "CMD \(.Cmd | tojson)" else empty end),
    (if .Healthcheck and .Healthcheck.Test[0] == "CMD-SHELL" then
      "HEALTHCHECK --interval=\(.Healthcheck.Interval / 1e9 | floor)s --timeout=\(.Healthcheck.Timeout / 1e9 | floor)s --start-period=\(.Healthcheck.StartPeriod / 1e9 | floor)s --retries=\(.Healthcheck.Retries) CMD \(.Healthcheck.Test[1])"
     elif .Healthcheck and .Healthcheck.Test[0] == "CMD" then
      "HEALTHCHECK --interval=\(.Healthcheck.Interval / 1e9 | floor)s --timeout=\(.Healthcheck.Timeout / 1e9 | floor)s --start-period=\(.Healthcheck.StartPeriod / 1e9 | floor)s --retries=\(.Healthcheck.Retries) CMD \(.Healthcheck.Test[1:] | tojson)"
     else empty end)' > "$flat/Dockerfile"
  docker build -q -t "cowork-web:$OLD-flat" "$flat" >/dev/null
  rm -rf "$flat"
  # The flattened copy must carry the same settings as the original before anything uses it.
  for field in .Config.Env .Config.WorkingDir .Config.ExposedPorts .Config.User .Config.Entrypoint .Config.Cmd .Config.Healthcheck; do
    [ "$(docker image inspect "$web_image" --format "{{json $field}}")" = "$(docker image inspect "cowork-web:$OLD-flat" --format "{{json $field}}")" ] \
      || { echo "flattened image differs in $field; not deploying" >&2; exit 1; }
  done
  echo "flattened $web_image ($layers layers) to cowork-web:$OLD-flat ($(docker image inspect "cowork-web:$OLD-flat" --format '{{len .RootFS.Layers}}') layers)"
  web_image="cowork-web:$OLD-flat"
fi
# #4183: a hardened web (compose user 10001, --require-hardened) needs the release's supervisor and a passwd entry for
# uid 10001 in the image. The overlay builds on the previous image, which has neither, so both come from this release.
cp "$base/releases/$NEW/noevia/build/web-supervisor.sh" "$work/web-supervisor.sh"
cat > "$work/Dockerfile" <<DOCKER
FROM $web_image
USER 0:0
# Replace every application-owned entry, including old nested routes. Dependencies
# and the runtime data mount point stay in place; this runs only in the image build.
RUN find /app/server -mindepth 1 -maxdepth 1 ! -name node_modules ! -name ui-data -exec rm -rf {} + && rm -rf /app/dist /app/contracts
COPY dist /app/dist
COPY server /app/server
COPY contracts /app/contracts
COPY web-supervisor.sh /app/web-supervisor.sh
RUN getent group 10001 >/dev/null || groupadd --gid 10001 noevia; getent passwd 10001 >/dev/null || useradd --uid 10001 --gid 10001 --no-create-home --home-dir /srv/noevia-home --shell /usr/sbin/nologin noevia
RUN install -d -o 10001 -g 10001 -m 0700 /srv/noevia-home /var/lib/noevia-owner-loop \
 && install -d -o 10001 -g 10001 -m 0750 /app/server/ui-data \
 && install -d -o 0 -g 10001 -m 0750 /run/tick-executor
USER 10001:10001
DOCKER
docker build -q -t "cowork-web:$NEW" "$work" >/dev/null
# #4183: the image that was just built must really carry what the hardened compose depends on: the uid 10001 user and a
# supervisor that knows --require-hardened (an old one ignores it and starts unchecked). Not deploying otherwise.
# The supervisor is sourced and asked for its newest functions (the profile gate, the Code-mode reader, the mount check), so a
# stale web-supervisor.sh in the release tree is caught too and a word in a comment cannot satisfy it; --require-hardened
# alone is in every version since the first. Sourcing defines functions only (the script returns before it starts anything).
docker run --rm --network none --entrypoint sh "cowork-web:$NEW" -c 'test "$(id -u)" = 10001 && test "$(id -g)" = 10001 && test "$(id -u noevia)" = 10001 && grep -q -- --require-hardened /app/web-supervisor.sh && bash -c ". /app/web-supervisor.sh; declare -F check_hardened chown_state nested_mounts code_mode_detect profile_gate" >/dev/null' >/dev/null 2>&1 \
  || { echo "cowork-web:$NEW lacks the uid 10001 user or the current web-supervisor.sh (--require-hardened; check_hardened, chown_state, nested_mounts, code_mode_detect, profile_gate); not deploying" >&2; exit 1; }
# And it is the release's own script, byte for byte.
[ "$(docker run --rm --network none --entrypoint sha256sum "cowork-web:$NEW" /app/web-supervisor.sh 2>/dev/null | cut -d' ' -f1)" = "$(sha256sum "$base/releases/$NEW/noevia/build/web-supervisor.sh" | cut -d' ' -f1)" ] \
  || { echo "cowork-web:$NEW does not carry the release's web-supervisor.sh; not deploying" >&2; exit 1; }

cp -p "$config" "$config.bak.before-$NEW"
cd "$manager"
ln -sfn "$base/releases/$NEW" "$base/current"
sed -i "s/^COWORK_VERSION=.*/COWORK_VERSION=$NEW/" "$config"
# D1: the preflight blocks a model-loader without MODEL_LOADER_TOKEN or sharing a network with
# diary; after start, confirm at runtime that the Diary sidecar cannot resolve it.
diary_isolated() {
  ! docker exec cowork-diary-1 python -c 'import socket; socket.gethostbyname("model-loader")' >/dev/null 2>&1
}
# #4183: `--no-deps` also skips web-init, the one-shot that hands root-owned state to uid 10001 before a hardened web
# starts. Run it first when this deployment defines it (a release that is not hardened yet has none, and the
# reduced-root and rollback overrides switch it off).
run_web_init() {
  docker compose --env-file "$config" config --services 2>/dev/null | grep -qx web-init || return 0
  docker compose --env-file "$config" run --rm --no-deps web-init
}
if ! { run_web_init && bash "$base/tools/preflight/up.sh" --env-file "$config" -- -d --no-build --no-deps --wait --wait-timeout 180 web diary ocr && diary_isolated; }; then
  ln -sfn "$base/releases/$OLD" "$base/current"
  cp -p "$config.bak.before-$NEW" "$config"
  bash "$base/tools/preflight/up.sh" --env-file "$config" -- -d --no-build --no-deps --wait --wait-timeout 180 web diary ocr
  echo "ROLLED BACK to $OLD (web, diary and ocr only; inference-gate is not rolled back and stays in front of the router, so the old web runs behind the gate, #2115)" >&2; exit 1
fi
new_native=$(container_id cowork-llama-1) || { echo "cannot confirm the engine is untouched; check it by hand" >&2; exit 1; }
[ "$new_native" = "$old_native" ] || { echo "the engine container changed during this release (was ${old_native:-absent}, now ${new_native:-absent}); check it by hand" >&2; exit 1; }
# Sidecars that live outside the web release (Docling, the Code sandbox) are tagged by what they
# contain (DOCLING_VERSION, CODE_SANDBOX_VERSION), not by COWORK_VERSION, so a release does not replace them. Make sure the ones this
# deployment defines are running -- `--no-deps` and by name, so nothing else (the model loader,
# the engine) is recreated as a side effect.
sidecars=$(docker compose --env-file "$config" --profile code config --services 2>/dev/null | grep -xE 'docling|code-sandbox' || true)
if [ -n "$sidecars" ]; then
  docker compose --env-file "$config" --profile code up -d --no-deps $sidecars >/dev/null
  for s in $sidecars; do docker inspect "cowork-$s-1" --format "{{.Name}} {{.State.Status}}"; done
fi
present=()
for c in web diary ocr inference-gate llama model-loader; do
  docker inspect "cowork-$c-1" >/dev/null 2>&1 && present+=("cowork-$c-1")
done
docker inspect "${present[@]}" \
  --format '{{.Name}} {{if .State.Health}}{{.State.Health.Status}}{{else}}no-healthcheck{{end}} restarts={{.RestartCount}}'
rm -f "$src" "/tmp/app-$NEW.tar.gz"
echo "RELEASE_${NEW}_COMPLETE"
