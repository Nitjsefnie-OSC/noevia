#!/usr/bin/env bash
# Compose global options precede --; up options follow it. Run on the Docker host.
set -euo pipefail
preflight_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
compose_args=()
up_args=()
reading_up=false
for argument in "$@"; do
  if [[ "$reading_up" == false && "$argument" == -- ]]; then
    reading_up=true
  elif [[ "$reading_up" == true ]]; then
    up_args+=("$argument")
  else
    compose_args+=("$argument")
  fi
done
# #1148: refuse any compose build of the diary image (the running Diary tag must not be retagged).
if [[ ! -f "$preflight_dir/diary-image-guard.sh" ]]; then
  echo "error: diary-image-guard.sh is missing next to up.sh; not starting (#1148)" >&2
  exit 2
fi
# shellcheck source=diary-image-guard.sh
source "$preflight_dir/diary-image-guard.sh"
guard_diary_image docker compose ${compose_args[@]+"${compose_args[@]}"} up ${up_args[@]+"${up_args[@]}"} || exit $?
# Compose resolves the project (compose file, .env, project name) from the cwd, so
# a caller in the wrong directory used to fail closed with a confusing error (#574).
# Resolve it here: COWORK_PROJECT_DIR, else the Compose Manager default when it
# exists, else the caller's cwd only if it holds a Compose file. Skipped when the
# caller already pins the project with -f/--file/--project-directory.
default_project_dir=/boot/config/plugins/compose.manager/projects/Cowork
pinned=false
for argument in "${compose_args[@]+"${compose_args[@]}"}"; do
  case "$argument" in -f|--file|-f?*|--file=*|--project-directory|--project-directory=*) pinned=true ;; esac
done
if [[ "$pinned" == false ]]; then
  project_dir="${COWORK_PROJECT_DIR:-}"
  if [[ -z "$project_dir" && -d "$default_project_dir" ]]; then
    project_dir="$default_project_dir"
  fi
  if [[ -n "$project_dir" ]]; then
    if [[ ! -d "$project_dir" ]]; then
      echo "error: Compose project directory not found: $project_dir" >&2
      exit 2
    fi
    cd -- "$project_dir"
  elif ! compgen -G 'compose.y*ml' >/dev/null && ! compgen -G 'docker-compose.y*ml' >/dev/null; then
    echo "error: no Compose file in $PWD and $default_project_dir does not exist; set COWORK_PROJECT_DIR to the project directory" >&2
    exit 2
  fi
fi
expect_args=()
# The live Compose file is a hand-maintained third copy; a key dropped while
# copying it turns MCP off silently. Advisory only — it never blocks the start.
if [[ -f "$preflight_dir/web-env-keys.txt" ]]; then
  expect_args=(--expect-env "$preflight_dir/web-env-keys.txt")
fi
# Bind-source guard (incident 2026-12-11). Docker silently creates a MISSING bind source as an empty root-owned directory,
# so a service whose data was deleted starts "fine" on an empty mount and nobody notices. Rules, all fail closed
# (needs jq; BIND_SOURCE_GUARD=off skips the checks, loudly):
#  1. A bind source of a service about to be (re)created that does not exist stops the start (exit 3, bind_source_missing).
#     Services = the names in the up arguments and, unless --no-deps is given, everything they depend_on (transitively);
#     every service when none is named. A source meant to be created on first start is listed, one absolute path per
#     line, in BIND_SOURCE_ALLOW_FILE (default bind-source-allow.txt beside this script).
#  2. Existence is not enough (Docker, or a restart, can leave an empty directory): REQUIRED binds must hold a
#     .noevia-bind-id file and something besides it, or the start is refused (exit 3, bind_sentinel_missing).
#     `sentinel <path>` names a required bind by its host path; `sentinel-target <container path>` names it by where
#     it is mounted (the shipped default conf uses that for the web state and the Diary data, whose host paths differ
#     per install). Paths are compared by REAL path: a trailing slash, a symlink alias or a bind of a subdirectory of a
#     sentinel directory cannot dodge a sentinel.
#  3. An OPTIONAL feature must not keep a service down: `optional-var NOEVIA_<NAME>_SOURCE=<path>` lines name a Compose
#     variable that the Compose files use as the source of an optional READ-ONLY mount (`source: ${VAR:-<empty-bind>}`).
#     When <path> is missing or lacks its sentinel/contents, VAR is pointed at an empty fallback directory
#     (BIND_FALLBACK_DIR, default empty-bind beside this script, created by install.sh: empty, root-owned, read-only) so
#     the service starts WITHOUT that data, and the degradation is logged loudly to stderr and to BIND_GUARD_LOG (default
#     bind-guard.log beside this script) and handed to BIND_ALERT_CMD if set (run with the message as $1; never fatal).
#     An optional-var can never stand in for a required bind: one whose path is, is under or contains a `sentinel` path
#     is refused (exit 2), and a bind whose source is the fallback directory must be read_only (exit 3). The fallback
#     is checked (a real directory, empty, no write bits) before every use; anything else is refused (exit 2).
#     optional-var lines are exported even with the guard off, so the archive mount keeps working.
# bind-guard.conf (BIND_GUARD_CONF) is one directive per line, # comments allowed.
bind_conf="${BIND_GUARD_CONF:-$preflight_dir/bind-guard.conf}"
bind_log="${BIND_GUARD_LOG:-$preflight_dir/bind-guard.log}"
bind_fallback="${BIND_FALLBACK_DIR:-$preflight_dir/empty-bind}"
bind_off=false
[[ "${BIND_SOURCE_GUARD:-on}" == off ]] && bind_off=true
bind_alert() {
  echo "WARN: $1" >&2
  printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$1" >>"$bind_log" 2>/dev/null || true
  if [[ -n "${BIND_ALERT_CMD:-}" ]]; then bash -c "$BIND_ALERT_CMD" bind-guard "$1" >/dev/null 2>&1 || true; fi
}
# A bind directory is trustworthy when it carries the sentinel and holds something besides the sentinel/marker files.
bind_dir_ok() {
  [[ -d "$1" && -f "$1/.noevia-bind-id" ]] || return 1
  [[ -n "$(ls -A "$1" 2>/dev/null | grep -vxF -e .noevia-bind-id -e README.PROTECTED || true)" ]]
}
# The real path of a directory or file: symlinks, trailing and doubled slashes and . / .. resolved. A path that cannot
# be resolved (missing parent) is returned as written, without a trailing slash.
bind_real() {
  local p="${1%/}" d base
  [[ -n "$p" ]] || p=/
  if [[ -d "$p" ]]; then
    base="$(cd -P -- "$p" 2>/dev/null && pwd -P)" || base="$p"
    printf '%s\n' "$base"
  else
    d="$(dirname -- "$p")"
    if base="$(cd -P -- "$d" 2>/dev/null && pwd -P)"; then printf '%s/%s\n' "${base%/}" "$(basename -- "$p")"; else printf '%s\n' "$p"; fi
  fi
}
bind_within() { [[ "$1" == "$2" || "$1" == "${2%/}"/* ]]; }  # real path $1 is $2 or below it
bind_fail_conf() {
  if [[ "$bind_off" == true ]]; then bind_alert "BIND_SOURCE_GUARD=off: ignoring $1 in $bind_conf"; return 0; fi
  echo "error: $1 in $bind_conf; not starting" >&2
  exit 2
}
# The fallback must be a real directory that is empty and has no write bit for anyone: it is mounted in place of data.
bind_fallback_ready=0
bind_prepare_fallback() {
  [[ "$bind_fallback_ready" == 1 ]] && return 0
  if [[ ! -e "$bind_fallback" && ! -L "$bind_fallback" ]]; then
    mkdir -p -- "$bind_fallback" && chmod 0555 "$bind_fallback" || { echo "error: cannot create the empty fallback directory $bind_fallback (run deploy/preflight/install.sh)" >&2; exit 2; }
  fi
  if [[ -L "$bind_fallback" || ! -d "$bind_fallback" ]]; then
    echo "error: bind_fallback_unsafe: $bind_fallback is not a plain directory; not starting" >&2; exit 2
  fi
  if [[ -n "$(ls -A -- "$bind_fallback" 2>/dev/null)" ]]; then
    echo "error: bind_fallback_unsafe: $bind_fallback is not empty (it would be mounted as the missing data); not starting" >&2; exit 2
  fi
  local mode
  mode="$(ls -ld -- "$bind_fallback" | cut -c1-10)"
  if [[ "${mode:2:1}${mode:5:1}${mode:8:1}" != --- ]]; then
    echo "error: bind_fallback_unsafe: $bind_fallback is writable ($mode); chmod 0555 it (install.sh does); not starting" >&2; exit 2
  fi
  bind_fallback_ready=1
}
sentinel_paths=()
sentinel_targets=()
optional_vars=()
optional_paths=()
if [[ "$bind_off" == true ]]; then
  bind_alert "BIND_SOURCE_GUARD=off; bind sources are NOT checked"
fi
if [[ -f "$bind_conf" ]]; then
  # Read even with the guard off: the optional-var lines still decide where the optional mounts point.
  while IFS= read -r conf_line; do
    conf_line="${conf_line%%#*}"
    read -r conf_kind conf_rest <<<"$conf_line" || true
    [[ -n "${conf_kind:-}" && -n "${conf_rest:-}" ]] || continue
    case "$conf_kind" in
      optional-var)
        conf_var="${conf_rest%%=*}"; conf_path="${conf_rest#*=}"
        if [[ "$conf_var" =~ ^NOEVIA_[A-Z0-9_]+_SOURCE$ && "$conf_path" == /* ]]; then
          optional_vars+=("$conf_var"); optional_paths+=("$conf_path")
        else
          bind_fail_conf "bad optional-var line (the name must match NOEVIA_*_SOURCE and the path be absolute): $conf_line"
        fi ;;
      sentinel)
        if [[ "$conf_rest" == /* ]]; then sentinel_paths+=("$conf_rest"); else bind_fail_conf "bad sentinel line (absolute path needed): $conf_line"; fi ;;
      sentinel-target)
        if [[ "$conf_rest" == /* ]]; then sentinel_targets+=("$conf_rest"); else bind_fail_conf "bad sentinel-target line (absolute container path needed): $conf_line"; fi ;;
      *) bind_fail_conf "unknown directive: $conf_line" ;;
    esac
  done <"$bind_conf"
fi
if [[ "$bind_off" == false ]]; then
  # An optional mount must never stand in for a required one (the empty fallback would be mounted as its data).
  for ((oi = 0; oi < ${#optional_vars[@]}; oi++)); do
    real_optional="$(bind_real "${optional_paths[oi]}")"
    for sentinel_path in ${sentinel_paths[@]+"${sentinel_paths[@]}"}; do
      real_sentinel="$(bind_real "$sentinel_path")"
      if bind_within "$real_optional" "$real_sentinel" || bind_within "$real_sentinel" "$real_optional"; then
        echo "error: optional-var ${optional_vars[oi]}=${optional_paths[oi]} covers the required (sentinel) path $sentinel_path in $bind_conf; an optional mount can never stand in for a required bind; not starting" >&2
        exit 2
      fi
    done
  done
fi
for ((oi = 0; oi < ${#optional_vars[@]}; oi++)); do
  if [[ "$bind_off" == true ]] || bind_dir_ok "${optional_paths[oi]}"; then
    export "${optional_vars[oi]}=${optional_paths[oi]}"
  else
    bind_prepare_fallback
    export "${optional_vars[oi]}=$bind_fallback"
    bind_alert "BIND DEGRADED: optional mount ${optional_vars[oi]}=${optional_paths[oi]} is missing or has no .noevia-bind-id / contents; starting WITHOUT it (empty directory $bind_fallback mounted instead). Restore the data and recreate the service."
  fi
done
fallback_real=""
if [[ -d "$bind_fallback" ]]; then fallback_real="$(bind_real "$bind_fallback")"; fi
# ${arr[@]+...} keeps empty arrays safe under set -u on bash 3.2 (macOS).
config_json="$(docker compose ${compose_args[@]+"${compose_args[@]}"} config --format json)"
printf '%s' "$config_json" | php "$preflight_dir/check.php" --config-json - ${expect_args[@]+"${expect_args[@]}"}
if [[ "$bind_off" == false ]]; then
  command -v jq >/dev/null 2>&1 || { echo "error: jq is required for the bind-source guard (BIND_SOURCE_GUARD=off to skip, not advised)" >&2; exit 2; }
  allow_file="${BIND_SOURCE_ALLOW_FILE:-$preflight_dir/bind-source-allow.txt}"
  want_services="$(printf '%s\n' ${up_args[@]+"${up_args[@]}"} | jq -R . | jq -sc .)"
  no_deps=false
  for argument in ${up_args[@]+"${up_args[@]}"}; do [[ "$argument" == --no-deps ]] && no_deps=true; done
  bind_lines="$(printf '%s' "$config_json" | jq -r --argjson want "$want_services" --argjson nodeps "$no_deps" '
      (.services // {}) as $all
      | ([$want[] | select(. as $n | $all | has($n))]) as $named
      | (if ($named | length) == 0 then ($all | keys)
         elif $nodeps then $named
         else ({seen: [], todo: $named}
               | until(.todo | length == 0;
                       .todo[0] as $n | .todo = .todo[1:]
                       | if (.seen | index($n)) != null then .
                         else .seen += [$n]
                              | .todo += ((($all[$n].depends_on // {}) | if type == "array" then . else keys end) | map(select(. as $d | $all | has($d)))) end)
               | .seen) end) as $selected
      | $selected[] as $svc | ($all[$svc].volumes // [])[]
      | select(type == "object" and .type == "bind" and (.source | type) == "string")
      | [$svc, .source, ((.read_only // false) | tostring), (.target // "")] | @tsv')" || { echo "error: could not read bind sources from the resolved Compose config; not starting" >&2; exit 2; }
  bind_bad=0
  while IFS=$'\t' read -r svc src ro dst; do
    [[ -n "$src" ]] || continue
    if [[ ! -e "$src" ]]; then
      if [[ -f "$allow_file" ]] && grep -Fxq -- "$src" <(sed -e 's/[[:space:]]*#.*$//' -e '/^[[:space:]]*$/d' "$allow_file"); then
        echo "WARN: bind source $src (service $svc) is missing but listed in $allow_file; Docker will create it" >&2
        continue
      fi
      echo "error: bind_source_missing service=$svc source=$src target=$dst: Docker would create an empty root-owned directory there; restore the data or list the path in $allow_file; not starting" >&2
      bind_bad=1
      continue
    fi
    real_src="$(bind_real "$src")"
    if [[ -n "$fallback_real" ]] && bind_within "$real_src" "$fallback_real" && [[ "$ro" != true ]]; then
      echo "error: bind_fallback_not_read_only service=$svc source=$src target=$dst: the empty fallback directory stands in for a mount that is not read_only (only an optional READ-ONLY mount may fall back); not starting" >&2
      bind_bad=1
    fi
    for sentinel_path in ${sentinel_paths[@]+"${sentinel_paths[@]}"}; do
      real_sentinel="$(bind_real "$sentinel_path")"
      if bind_within "$real_src" "$real_sentinel" && ! bind_dir_ok "$real_sentinel"; then
        echo "error: bind_sentinel_missing service=$svc source=$src target=$dst sentinel=$sentinel_path: a required data directory without its .noevia-bind-id (or empty); not starting" >&2
        bind_bad=1
      fi
    done
    for sentinel_target in ${sentinel_targets[@]+"${sentinel_targets[@]}"}; do
      if [[ "$dst" == "$sentinel_target" ]] && ! bind_dir_ok "$real_src"; then
        echo "error: bind_sentinel_missing service=$svc source=$src target=$dst: a required data directory (sentinel-target $sentinel_target) without its .noevia-bind-id (or empty); place the file only on the real data, see README.md; not starting" >&2
        bind_bad=1
      fi
    done
  done <<<"$bind_lines"
  [[ "$bind_bad" == 0 ]] || exit 3
fi
# #1843: services assigned to another Inference machine. Inert unless NOEVIA_REMOTE_SERVICES is set,
# advisory only (never blocks, never fatal), and bounded: one health probe per listed service, a few
# seconds at most, LAN/Tailscale hosts only. A stopped local sidecar is not an error for these.
# The library is tools/remote-services.sh (server layout: next to tools/preflight/; checkout: deploy/tools/).
if [[ -n "${NOEVIA_REMOTE_SERVICES:-}" || -n "${NOEVIA_REMOTE_ENV_FILE:-}" ]]; then
  remote_lib=""
  for candidate in "${REMOTE_SERVICES_SCRIPT:-}" "$preflight_dir/../remote-services.sh" "$preflight_dir/../tools/remote-services.sh"; do
    if [[ -n "$candidate" && -f "$candidate" ]]; then remote_lib="$candidate"; break; fi
  done
  if [[ -z "$remote_lib" ]]; then
    echo "WARN: NOEVIA_REMOTE_SERVICES is set but remote-services.sh was not found; remote services are not checked (set REMOTE_SERVICES_SCRIPT)" >&2
  else
    # shellcheck source=../tools/remote-services.sh
    source "$remote_lib"
    remote_load_env
    remote_report || true
    # An assigned service whose sidecar is still enabled in this Compose project will start locally too.
    # remote_services prints roles; remote_local_service names the Compose service behind each one.
    active_services="$(docker compose ${compose_args[@]+"${compose_args[@]}"} config --services 2>/dev/null || true)"
    while IFS= read -r remote_name; do
      [[ -n "$remote_name" ]] || continue
      local_name="$(remote_local_service "$remote_name")"
      if [[ -n "$local_name" ]] && printf '%s\n' "$active_services" | grep -qx -- "$local_name"; then
        echo "WARN: $remote_name is assigned to another machine but its local sidecar is still enabled in this Compose project and will also start here (docs/deployment.md, \"Services on other Inference machines\")" >&2
      fi
    done < <(remote_services 2>/dev/null)
  fi
fi
docker compose ${compose_args[@]+"${compose_args[@]}"} up ${up_args[@]+"${up_args[@]}"}
# A successful up is a known deploy: re-baseline the restart alert if installed
# (../sidecar-restart-alert.sh). Set SIDECAR_ALERT_ACK=0 to skip. Never fatal.
# The default path only resolves in the server layout, where deploy/tools/ is installed as
# $base/tools/ next to $base/tools/preflight/ (so ../sidecar-restart-alert.sh exists). In a repo
# checkout the script lives at deploy/tools/sidecar-restart-alert.sh, the default does not exist,
# and the ack is silently skipped; point SIDECAR_ALERT_SCRIPT at it to ack from a checkout.
alert_script="${SIDECAR_ALERT_SCRIPT:-$preflight_dir/../sidecar-restart-alert.sh}"
if [[ "${SIDECAR_ALERT_ACK:-1}" != 0 && -x "$alert_script" ]]; then
  "$alert_script" --ack || echo "warning: sidecar-restart-alert --ack failed" >&2
fi
