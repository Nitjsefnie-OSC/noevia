#!/usr/bin/env bash
# The web image's entrypoint (full-Rust migration M1, docs/adr-0001-rust-and-repo-split.md
# "Amendment 2026-10-10"). noevia-server (noevia-rs bins/noevia-server) faces the network on
# UI_HOST:UI_PORT, Node behind it on UI_PORT+1000 (NOEVIA_LEGACY_UPSTREAM). The front answers the
# routes noevia-rs contracts/http/routes.toml gives to Rust and streams the rest to Node.
#
# sbstndalton/noevia#1071: the front read routes (usage, sampling and reasoning settings, routing
# mode and default, engine statistics, ChatGPT status, connected-storage metadata/list/read and the
# conversation export) and sign-in and the account (rust-auth) are the Rust front's permanently;
# Node no longer has them. So are the project routes (images, project and free chat lists) and the
# project store. The deployment switches NOEVIA_RUST_AUTH and NOEVIA_RUST_PROJECTS are retired: a
# leftover value only warns. So the image runs only with NOEVIA_FRONT=rust and a noevia-server
# whose --features lists rust-auth and every front route feature (FRONT_ROUTE_FEATURES). Anything else stops here, non-zero, before either process starts.
# NOEVIA_FRONT=node is refused for the same reason: Node alone would answer those routes 503.
# If either process exits, the other is stopped and the container exits non-zero, so Docker's
# restart policy brings both back together.
set -uo pipefail
# The native supervisor (sbstndalton/noevia#2702, port-25): NOEVIA_RUST_SUPERVISOR selects who supervises the
# web container. Strict: unset, "" or 0 = this script's pair supervisor exactly as before (nothing below runs);
# 1 = the native supervisor: tini (Debian's tini, MIT, the init Docker's --init ships) is PID 1 and reaps
# zombies and forwards signals to this script, which starts noevia-server alone, restarts it on a crash
# with backoff and stops it on SIGTERM/SIGINT. Node runs only with NOEVIA_RUST_SUPERVISOR_NODE=1 (same
# strict rule), and then only as the supervised child "this script in pair mode", so every Core/front
# pairing probe below still runs before Node starts. Any other value of either switch refuses startup,
# without echoing the value.
# Node-free boot step 2 (nfboot2): the native supervisor is not released (noevia-rs#605, noevia#2984), so
# it also needs NOEVIA_RUST_SUPERVISOR_ACK=1 (strict; anything else refuses, naming the variable only).
# Alone it runs `noevia-server --ensure-schema` then `--ensure-secrets-key` (either failing stops it,
# non-zero), then the front with NOEVIA_FRONT_ONLY=1, which only this block ever sets (an inherited value
# is scrubbed below, so a front beside Node never answers /api/ready without asking Node). More than 5
# restarts within 60 s, or more than 10 within 15 min (a slow loop the 30 s backoff keeps under the first cap,
# noevia#3199), ends it non-zero, so Docker's restart policy and health see a crash loop (crash_cap below).
strict_switch() { # name -> prints 0 or 1; returns 1 on any other value
  local v
  if [ -z "${!1+set}" ]; then echo 0; return 0; fi
  v="${!1}"
  case "$v" in ''|0) echo 0 ;; 1) echo 1 ;; *) return 1 ;; esac
}
health_probe() { # the image HEALTHCHECK: GET /api/setup/status on the front, bounded at 5 s
  local p="${UI_PORT:-8021}"
  if [ "$(strict_switch NOEVIA_RUST_SUPERVISOR 2>/dev/null || echo bad)" = 1 ] || ! command -v node >/dev/null 2>&1; then
    if command -v curl >/dev/null 2>&1; then
      local code
      code="$(curl -sS -o /dev/null -m 5 -w '%{http_code}' "http://127.0.0.1:$p/api/setup/status")" || return 1
      [[ "$code" =~ ^2[0-9][0-9]$ ]]; return
    fi
    # No curl either: a bare HTTP/1.0 GET over bash's /dev/tcp, 2xx only.
    local line
    exec 3<>"/dev/tcp/127.0.0.1/$p" || return 1
    printf 'GET /api/setup/status HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n' >&3
    IFS= read -r -t 5 line <&3 || return 1
    exec 3>&-
    [[ "$line" =~ ^HTTP/1\.[01]\ 2[0-9][0-9] ]]; return
  fi
  node -e "fetch('http://127.0.0.1:'+(process.env.UI_PORT||8021)+'/api/setup/status',{redirect:'manual',signal:AbortSignal.timeout(5000)}).then(r=>process.exit(r.status>=200&&r.status<300?0:1)).catch(()=>process.exit(1))"
}
# #4250 L2: NOEVIA_WEB_SUPERVISOR_BIN may override /usr/local/bin/noevia-web-supervisor ONLY in
# non-image test harnesses that set NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE=1 when the shipped
# binary does not exist. In a shipped image (or without the test marker) an override refuses (exit 2).
resolve_rust_web_supervisor_bin() {
  local shipped="/usr/local/bin/noevia-web-supervisor"
  if [ -n "${NOEVIA_WEB_SUPERVISOR_BIN:-}" ]; then
    if [ "${NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE:-}" = "1" ] && [ ! -e "$shipped" ]; then
      printf '%s\n' "$NOEVIA_WEB_SUPERVISOR_BIN"
      return 0
    fi
    echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_BIN override is not allowed; refusing to start" >&2
    return 2
  fi
  printf '%s\n' "$shipped"
}
if [ "${1:-}" = --health ]; then
  if ! web_sup_rust_h="$(strict_switch NOEVIA_WEB_SUPERVISOR_RUST)"; then
    echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_RUST must be unset, empty, 0 or 1; refusing health check" >&2
    exit 2
  fi
  if [ "$web_sup_rust_h" = 1 ]; then
    if ! web_sup_bin="$(resolve_rust_web_supervisor_bin)"; then
      exit 2
    fi
    if [ -x "$web_sup_bin" ]; then
      exec "$web_sup_bin" --health
    fi
    echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_RUST=1 but this image has no noevia-web-supervisor; update the image" >&2
    exit 2
  fi
  health_probe; exit $?
fi

# sbstndalton/noevia#4183: the web container runs hardened (compose `user:`, `cap_drop`, `security_opt`). Three modes
# support that; the default start never reaches them.
#   --check-hardened [--root] [MASK]    prints the process's ids and capability sets and exits non-zero unless it is
#                                       hardened (below).
#   --require-hardened [--root] [MASK]  the same check, then the normal start (the compose `command`): a container
#                                       started without the hardening refuses to run instead of running unhardened.
#   --chown-state UID:GID DIR...        one-shot, idempotent hand-over of root-owned state to that user (the
#                                       `web-init` compose service). Only entries owned by root move.
# Hardened means, read from /proc/self/status: no real/effective/saved/fs uid 0, no gid 0 and no supplementary group 0;
# NoNewPrivs set; and the permitted, effective, ambient and bounding capability sets all inside MASK (hex, default 0,
# so none). The inheritable set grants nothing by itself and is not checked. With --root (the reduced-root profile
# while Code mode is on) uid 0, gid 0 and group 0 are accepted, and MASK is then the exact set compose adds back
# (`b` = CHOWN, DAC_OVERRIDE, FOWNER). The status file is /proc/self/status and nothing in the environment changes that;
# tests source this file (functions only) and hand the functions a fixture.
hardening_verdict() { # STATUS_FILE ALLOW_ROOT(0|1) MASK_HEX -> 0 hardened, 1 not, 2 unreadable or malformed
  local f="$1" root="$2" mask="$3" ids line k v nnp=""
  local uids gids groups
  [[ "$mask" =~ ^[0-9a-fA-F]{1,16}$ ]] || { echo "web-supervisor: hardening check: the capability mask is not hex" >&2; return 2; }
  [ -r "$f" ] || { echo "web-supervisor: hardening check: cannot read the process status; refusing" >&2; return 2; }
  uids=$(awk '$1=="Uid:"{print $2,$3,$4,$5; exit}' "$f") && gids=$(awk '$1=="Gid:"{print $2,$3,$4,$5; exit}' "$f") || return 2
  groups=$(awk '$1=="Groups:"{$1=""; print; exit}' "$f")
  nnp=$(awk '$1=="NoNewPrivs:"{print $2; exit}' "$f")
  [[ "$uids" =~ ^[0-9]+\ [0-9]+\ [0-9]+\ [0-9]+$ && "$gids" =~ ^[0-9]+\ [0-9]+\ [0-9]+\ [0-9]+$ && "$nnp" =~ ^[01]$ ]] \
    || { echo "web-supervisor: hardening check: the process status is not readable as expected; refusing" >&2; return 2; }
  [[ -z "${groups// /}" || "$groups" =~ ^[\ 0-9]+$ ]] || { echo "web-supervisor: hardening check: the group list is malformed; refusing" >&2; return 2; }
  local caps="" bad=0
  for k in CapPrm CapEff CapAmb CapBnd; do
    v=$(awk -v k="$k:" '$1==k{print $2; exit}' "$f")
    [[ "$v" =~ ^[0-9a-fA-F]{1,16}$ ]] || { echo "web-supervisor: hardening check: $k is missing or malformed; refusing" >&2; return 2; }
    caps="$caps ${k,,}=$v"
    if (( (16#$v & ~16#$mask) != 0 )); then bad=1; echo "web-supervisor: not hardened: $k holds capabilities beyond the allowed set" >&2; fi
  done
  echo "web-supervisor: hardening: uid=${uids// //} gid=${gids// /\/} groups=[${groups# }]$caps nonewprivs=$nnp" >&2
  if [ "$root" != 1 ]; then
    for ids in $uids; do [ "$ids" -ne 0 ] || { echo "web-supervisor: not hardened: running as root (a uid is 0)" >&2; bad=1; break; }; done
    for ids in $gids; do [ "$ids" -ne 0 ] || { echo "web-supervisor: not hardened: gid 0 (the root group)" >&2; bad=1; break; }; done
    for ids in $groups; do [ "$ids" -ne 0 ] || { echo "web-supervisor: not hardened: a supplementary group is 0" >&2; bad=1; break; }; done
  fi
  [ "$nnp" = 1 ] || { echo "web-supervisor: not hardened: no-new-privileges is not set" >&2; bad=1; }
  return "$bad"
}
check_hardened() { # [--root] [MASK]
  local root=0
  if [ "${1:-}" = --root ]; then root=1; shift; fi
  hardening_verdict /proc/self/status "$root" "${1:-0}"
}
# nested_mounts DIR [MOUNTINFO] -> prints how many mounts lie strictly below DIR (a count, never names); rc 1 if the table
# cannot be read. Field 5 of a mountinfo line is the mount point, with space, tab, newline and backslash written as \040,
# \011, \012 and \134.
nested_mounts() {
  local d info="${2:-/proc/self/mountinfo}" n=0 mp line f
  d=$(cd -P -- "$1" 2>/dev/null && pwd -P) || return 1
  [ -r "$info" ] || return 1
  while IFS= read -r line; do
    read -r -a f <<< "$line"
    mp=${f[4]:-}
    mp=${mp//\\040/ }; mp=${mp//\\011/$'\t'}; mp=${mp//\\012/$'\n'}; mp=${mp//\\134/\\}
    case "$mp" in "${d%/}"/*) n=$((n + 1)) ;; esac
  done < "$info"
  echo "$n"
}
chown_state() { # UID:GID DIR...
  local owner="${1:-}" dir dots left rc rc2 uid matched handed nested
  shift || true
  [[ "$owner" =~ ^[0-9]+:[0-9]+$ ]] || { echo "web-supervisor: chown-state needs UID:GID" >&2; return 2; }
  uid="${owner%%:*}"
  [ "$((10#$uid))" -ne 0 ] || { echo "web-supervisor: chown-state refuses to hand state to root" >&2; return 2; }
  [ "$#" -ge 1 ] || { echo "web-supervisor: chown-state needs a directory" >&2; return 2; }
  for dir in "$@"; do
    case "$dir" in /|.|..|'') echo "web-supervisor: chown-state refuses '$dir'" >&2; return 2 ;; esac
    if [ -L "$dir" ] || [ ! -d "$dir" ]; then echo "web-supervisor: chown-state: not a plain directory: $dir" >&2; return 2; fi
    # An opt-out that is left in place must show on every start, with nothing left over or not.
    if [ "${NOEVIA_WEB_INIT_ALLOW_LEFTOVERS:-}" = 1 ]; then
      echo "web-supervisor: chown-state: $dir: WARNING: NOEVIA_WEB_INIT_ALLOW_LEFTOVERS=1 is set: leftovers and nested mounts will not stop this start. Remove the override once the state directory is clean" >&2
    fi
    # Both walks stay on this filesystem (-xdev), but web sees a mount below the directory too, with whatever root owns
    # there. Count them (a count only) and refuse, so strict mode cannot pass while web fails on a mount it never walked.
    nested=$(nested_mounts "$dir") || { echo "web-supervisor: chown-state: $dir: cannot read the mount table; refusing" >&2; [ "${NOEVIA_WEB_INIT_ALLOW_LEFTOVERS:-}" = 1 ] || return 1; nested=0; }
    if [ "$nested" -gt 0 ]; then
      echo "web-supervisor: chown-state: $dir: $nested mount(s) lie below it; this hand-over does not cross filesystems, but web does. Keep the state directory on one filesystem (no sub-dataset or bind inside it), or hand those mounts over on the host" >&2
      [ "${NOEVIA_WEB_INIT_ALLOW_LEFTOVERS:-}" = 1 ] || return 1
    fi
    # One walk. Only what root owns; -xdev stays on this volume; no -L. -execdir runs chown from the entry's own
    # directory with a bare ./name, so nothing is resolved from the top again at chown time and a directory renamed
    # to a link in between cannot send the chown elsewhere; -h changes a link itself, never its target.
    rc=0
    # The tools' own error text names files, so it is dropped: the log says how many, never which.
    dots=$(find "$dir" -xdev -user 0 -printf . -execdir chown -h "$owner" {} + 2>/dev/null) || rc=$?
    matched=${#dots}
    # Then count what root still owns (a count only, never names). The matches printed before the batched chown ran, so
    # `matched` over-counts when a chown failed; what was handed over is matched less what is left.
    rc2=0
    left=$(find "$dir" -xdev -user 0 -printf . 2>/dev/null) || rc2=$?
    left=${#left}
    handed=$((matched - left)); [ "$handed" -ge 0 ] || handed=0
    echo "web-supervisor: chown-state: $dir: $matched root-owned entries found, $handed handed to $owner, $left still root-owned" >&2
    if [ "$rc" -ne 0 ] || [ "$rc2" -ne 0 ] || [ "$left" -gt 0 ]; then
      # A root-owned file left in the state directory (a database, its -wal or -shm) is readable but not writable by the
      # unprivileged web: it would pass its health check and fail on its first write. Fail here instead.
      if [ "${NOEVIA_WEB_INIT_ALLOW_LEFTOVERS:-}" = 1 ]; then
        echo "web-supervisor: chown-state: $dir: WARNING: $left root-owned entries remain (find exit $rc/$rc2); continuing because NOEVIA_WEB_INIT_ALLOW_LEFTOVERS=1" >&2
      else
        echo "web-supervisor: chown-state: $dir: refusing: $left root-owned entries remain (find exit $rc/$rc2); web would fail on them later. On the host, list them with: find <host state dir> -xdev -user 0 (and lsattr -d on any that will not change: an immutable or append-only flag, a read-only bind or a file system that refuses chown). Fix them, or set NOEVIA_WEB_INIT_ALLOW_LEFTOVERS=1 on web-init to continue anyway" >&2
        return 1
      fi
    fi
  done
}
# The profile must match Code mode. Code on needs root (the reduced-root profile): the hand-over of worktrees to the
# sandbox user, taking them back and sealing them need capabilities an unprivileged web does not have. The check reads
# the environment and can only make the start stricter: it never lets anything through that the hardening check refused.
#
# What the supervisor can see is the environment; the app turns Code on from the environment flag OR, when the flag is
# unset, from the saved admin setting, which is out of sight here (an explicit flag locks the setting out). So:
#   - "on":      NOEVIA_FEATURE_CODE_HARNESS is true/1/yes/on, or (flag unset) CODE_HARNESS_ENDPOINT or CODE_HARNESS_USER is set
#   - "off":     the flag is explicitly false/0/no/off (the app then ignores the saved setting)
#   - "unknown": nothing says either way; the saved setting could still turn Code on
# The flag is read the way the app reads it (trimmed, case-insensitive; ASCII spaces only here, so an exotic space leaves
# the value unparsed, which lands on the stricter "unknown"). Unprivileged needs "off". Reduced root with anything but
# "on" gets a warning only: Code can be switched on later, and refusing would take web down for a working configuration.
trim_ws() { local s="$1"; s="${s#"${s%%[![:space:]]*}"}"; printf '%s' "${s%"${s##*[![:space:]]}"}"; }
code_mode_detect() { # prints "STATE SOURCE": on|off|unknown, and what it came from
  local f e u
  f=$(trim_ws "${NOEVIA_FEATURE_CODE_HARNESS:-}"); f="${f,,}"
  e=$(trim_ws "${CODE_HARNESS_ENDPOINT:-}"); u=$(trim_ws "${CODE_HARNESS_USER:-}")
  case "$f" in
    true|1|yes|on) echo "on flag"; return ;;
    false|0|no|off) echo "off flag"; return ;;
  esac
  if [ -n "$e" ]; then echo "on endpoint"; return; fi
  if [ -n "$u" ]; then echo "on user"; return; fi
  if [ -n "$f" ]; then echo "unknown flag-unparsed"; else echo "unknown unset"; fi
}
code_mode_state() { local st; st=$(code_mode_detect); echo "${st%% *}"; }
worktree_helper_configured() {
  local sock tok
  sock=$(trim_ws "${NOEVIA_CODE_WORKTREE_HELPER_SOCKET:-}")
  tok=$(trim_ws "${NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE:-}")
  [ -n "$sock" ] && [ -n "$tok" ] || return 1
  [[ "$sock" == /* ]] && [[ "$sock" != *..* ]] || return 1
  [[ "$tok" == /* ]] && [[ "$tok" != *..* ]] || return 1
  return 0
}
profile_gate() { # ROOT(0|1) -> 0 ok, 1 refused; logs the profile
  local root="$1" code why helper=0
  read -r code why <<< "$(code_mode_detect)"
  worktree_helper_configured && helper=1
  echo "web-supervisor: profile: run_as=$([ "$root" = 1 ] && echo reduced-root || echo unprivileged) code_mode=$code code_mode_source=$why worktree_helper=$([ "$helper" = 1 ] && echo configured || echo off)" >&2
  if [ "$root" != 1 ] && [ "$code" = on ] && [ "$helper" != 1 ]; then
    case "$why" in
      endpoint) echo "web-supervisor: refusing: Code mode looks on: CODE_HARNESS_ENDPOINT is set and NOEVIA_FEATURE_CODE_HARNESS is not. An unprivileged web cannot hand worktrees to the sandbox user or take them back. Use deploy/examples/web-code-root.override.yml (reduced root) or configure code-worktree-helper (NOEVIA_CODE_WORKTREE_HELPER_SOCKET + NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE); if Code really is off, set NOEVIA_FEATURE_CODE_HARNESS=false" >&2 ;;
      user) echo "web-supervisor: refusing: Code mode looks on: CODE_HARNESS_USER is set and NOEVIA_FEATURE_CODE_HARNESS is not (detected from CODE_HARNESS_USER alone). An unprivileged web cannot hand worktrees to the sandbox user or take them back. Use deploy/examples/web-code-root.override.yml (reduced root) or configure code-worktree-helper (NOEVIA_CODE_WORKTREE_HELPER_SOCKET + NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE); if Code really is off, set NOEVIA_FEATURE_CODE_HARNESS=false" >&2 ;;
      *) echo "web-supervisor: refusing: Code mode is on (NOEVIA_FEATURE_CODE_HARNESS), and an unprivileged web cannot hand worktrees to the sandbox user or take them back. Use deploy/examples/web-code-root.override.yml (reduced root) or configure code-worktree-helper (NOEVIA_CODE_WORKTREE_HELPER_SOCKET + NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE), or set NOEVIA_FEATURE_CODE_HARNESS=false" >&2 ;;
    esac
    return 1
  fi
  if [ "$root" != 1 ] && [ "$code" = unknown ]; then
    echo "web-supervisor: refusing: the unprivileged profile needs NOEVIA_FEATURE_CODE_HARNESS=false set explicitly ($([ "$why" = flag-unparsed ] && echo "its value is not true/false" || echo "it is not set")). The saved admin setting can also turn Code on and is not visible from here; an explicit false locks it out. If Code is on, use deploy/examples/web-code-root.override.yml" >&2
    return 1
  fi
  if [ "$root" = 1 ] && [ "$code" != on ]; then
    echo "web-supervisor: WARNING: the reduced-root profile (uid 0 with CHOWN, DAC_OVERRIDE, FOWNER) is in use but Code mode is not on in the environment (code_mode=$code); if Code is off, switch to the unprivileged profile (remove web-code-root.override.yml). The saved admin setting is not visible from here" >&2
  fi
  return 0
}
# Sourced by a test: the functions above are all it wants.
[[ "${BASH_SOURCE[0]}" == "$0" ]] || return 0
case "${1:-}" in
  --check-hardened) shift; check_hardened "$@"; exit $? ;;
  --chown-state) shift; chown_state "$@"; exit $? ;;
  --require-hardened)
    shift
    _root=0; [ "${1:-}" = --root ] && _root=1
    check_hardened "$@" || exit $?
    profile_gate "$_root" || exit 1
    unset _root; set -- ;;
esac

# sbstndalton/noevia#4205: opt-in cutover to the Rust pair supervisor (/usr/local/bin/noevia-web-supervisor).
# Distinct from NOEVIA_RUST_SUPERVISOR (the shell-under-tini single-process/restart loop below).
# Default OFF (unset, "" or 0 = shell supervisor); 1 = exec noevia-web-supervisor directly so the Rust
# binary owns memory hardening (RLIMIT_CORE=0/0 + PR_SET_DUMPABLE=0), zeroized secret pipes, and the
# owner-loop secret pipe. #4250 L1: any malformed value (true, " 1", 2, etc.) refuses to start (exit 2)
# without echoing the value rather than falling back to OFF, so a typo never silently runs the shell supervisor.
if ! web_sup_rust="$(strict_switch NOEVIA_WEB_SUPERVISOR_RUST)"; then
  echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_RUST must be unset, empty, 0 or 1; refusing to start" >&2
  exit 2
fi
if [ "$web_sup_rust" = 1 ]; then
  if ! rust_sup_conflict="$(strict_switch NOEVIA_RUST_SUPERVISOR)"; then
    echo "web-supervisor: NOEVIA_RUST_SUPERVISOR must be unset, empty, 0 or 1; refusing to start" >&2
    exit 2
  fi
  if [ "$rust_sup_conflict" = 1 ]; then
    echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_RUST=1 cannot be combined with NOEVIA_RUST_SUPERVISOR=1; refusing to start" >&2
    exit 2
  fi
  if ! web_sup_bin="$(resolve_rust_web_supervisor_bin)"; then
    exit 2
  fi
  if [ ! -x "$web_sup_bin" ]; then
    echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_RUST=1 but this image has no noevia-web-supervisor; update the image" >&2
    exit 2
  fi
  exec "$web_sup_bin" "$@"
fi

# Only this script may hand out the project store (below);
# never trust a value from the environment. (The retired confirmations, rust-auth's, the projects'
# and the front routes', are scrubbed too, so an inherited value can never reach a Node of either age.)
unset NOEVIA_RUST_AUTH_CONFIRMED NOEVIA_RUST_PROJECTS_CONFIRMED NOEVIA_RUST_PROJECT_CHATS_CONFIRMED NOEVIA_RUST_FREE_CHATS_CONFIRMED NOEVIA_RUST_USAGE_CONFIRMED NOEVIA_RUST_SAMPLING_SETTINGS_CONFIRMED NOEVIA_RUST_REASONING_SETTINGS_CONFIRMED NOEVIA_RUST_ROUTING_MODE_CONFIRMED NOEVIA_RUST_ROUTING_DEFAULT_CONFIRMED NOEVIA_RUST_STATS_CONFIRMED NOEVIA_RUST_EXPORT_CONFIRMED NOEVIA_RUST_STORAGE_READS_CONFIRMED NOEVIA_RUST_STORAGE_BROWSE_CONFIRMED NOEVIA_RUST_CHATGPT_STATUS_CONFIRMED NOEVIA_RUST_PROJECT_WRITES_CONFIRMED NOEVIA_RUST_PROJECT_STORE_CONFIRMED NOEVIA_PROJECT_STORE_PORT NOEVIA_PROJECT_STORE_TOKEN NOEVIA_PROJECT_STORE_TOKEN_FD NOEVIA_PROJECT_STORE_TOKEN_FILE NOEVIA_FRONT_CLIENT_IP NOEVIA_LEGACY_CLAIM_BIN NOEVIA_START_ID
# NOEVIA_FRONT_ONLY (noevia-rs#712) is the native supervisor's to set, for a front it starts without Node.
unset NOEVIA_FRONT_ONLY
# The owner loop's secret is the Rust supervisor's to hand out, through a pipe, and only there: the shell
# supervisor never makes one, so an inherited value (any of the three spellings) is dropped, never passed on.
unset NOEVIA_OWNER_LOOP_SIGNING_KEY NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE NOEVIA_OWNER_LOOP_SIGNING_KEY_FD NOEVIA_OWNER_LOOP_VERIFY_KEY NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE NOEVIA_OWNER_LOOP_VERIFY_KEY_FD NOEVIA_OWNER_LOOP_SECRET NOEVIA_OWNER_LOOP_SECRET_FILE NOEVIA_OWNER_LOOP_SECRET_FD

# sbstndalton/noevia#4204 (F1/F2): hardening of what holds or can reach the per-start store secret.
# Same checks and the same refusal text as the native supervisor (rs/bins/web-supervisor).
#  - No core files: `ulimit -c 0` here, before the secret is made, is inherited by Core and the front.
#    (A host that pipes core dumps to a helper ignores the limit, core(5); that host setting is the operator's
#    to check, owner-loop spec AT-25.)
#  - Core is started with --disable-sigusr1 (below): without it any same-uid process can `kill -USR1` Node
#    and open the inspector on 127.0.0.1:9229, which runs code inside Core. None of the flags that open
#    the inspector, write a heap snapshot or a diagnostic report may come in through NODE_OPTIONS or
#    Core's argv either, nor a preload (-r, --require, --import, --loader, --experimental-loader: a preload
#    can open the inspector itself; --snapshot-blob runs a snapshot's main function instead of Core's entry
#    script; --openssl-config and OPENSSL_CONF can load a native library), and NODE_OPTIONS may hold no `"` or `\`: Node drops every `"` inside a
#    flag and reads `\x` as `x`, so `--ins"pect"` is the inspector.
# What a shell cannot do (tracked in sbstndalton/noevia#4205, the cutover to the Rust supervisor): bash
# cannot make itself non-dumpable (no prctl, and execve resets it), so a same-uid process can still read
# this supervisor's /proc/<pid>/mem and environ; and it cannot wipe the secret from memory (`unset` frees
# the variable, it does not overwrite it). The secret is therefore made as late as possible, never
# exported, and unset the moment both pipes are written; full protection waits for the Rust supervisor.
if ! ulimit -c 0 2>/dev/null || [ "$(ulimit -c)" != 0 ]; then
  echo "web-supervisor: cannot set the core file limit to 0; refusing to start" >&2
  exit 2
fi
forbidden_node_flag() { # text -> prints the first forbidden Node flag (as Node reads it), returns 0; 1 if none
  local -a words
  local raw tok name
  read -r -d '' -a words <<<"$1" || true
  for raw in ${words[@]+"${words[@]}"}; do
    tok="$raw"
    while [[ "$tok" == [\"\']* ]]; do tok="${tok#?}"; done
    while [[ "$tok" == *[\"\'] ]]; do tok="${tok%?}"; done
    name="${tok%%=*}"
    name="${name//_/-}"
    case "$name" in
      --inspect*|--debug-port*|--heapsnapshot*|--report-*|--diagnostic-dir*) printf '%s' "$name"; return 0 ;;
      -r|--require|--import|--loader|--experimental-loader) printf '%s' "$name"; return 0 ;;
      --snapshot-blob|--build-snapshot|--build-snapshot-config|--openssl-config|--openssl-shared-config) printf '%s' "$name"; return 0 ;;
    esac
  done
  return 1
}
node_args=(--disable-sigusr1 server/index.cjs)
case "${NODE_OPTIONS-}" in
  *\"*|*\\*)
    echo "web-supervisor: NODE_OPTIONS carries a double quote or a backslash, which Node reads inside a flag name; refusing to start" >&2
    exit 2 ;;
esac
# An OpenSSL config can load a provider or engine shared object into Core: a set OPENSSL_CONF is refused like
# the flag --openssl-config (set but empty is not a config). Only NODE_OPTIONS, Core's argv and OPENSSL_CONF are
# checked; the rest of the environment (NODE_PATH, NODE_DEBUG, ...) is trusted operator input.
if [ -n "${OPENSSL_CONF-}" ]; then
  echo "web-supervisor: OPENSSL_CONF is set: an OpenSSL config can load a native library into Core; refusing to start" >&2
  exit 2
fi
node_flag_what=""
if node_flag="$(forbidden_node_flag "${NODE_OPTIONS-}")"; then
  node_flag_what="NODE_OPTIONS"
elif node_flag="$(forbidden_node_flag "${node_args[*]}")"; then
  node_flag_what="Core's arguments"
fi
if [ -n "$node_flag_what" ]; then
  echo "web-supervisor: $node_flag_what carries $node_flag: the inspector, heap snapshots, diagnostic reports, preloaded code, startup snapshots and OpenSSL configs open a way into Core's memory; refusing to start" >&2
  exit 2
fi
FRONT_ROUTE_FEATURES="rust-chatgpt-status rust-storage-reads rust-storage-browse rust-export rust-free-chats rust-usage rust-stats rust-routing-default rust-sampling-settings rust-reasoning-settings rust-routing-mode rust-projects rust-project-chats rust-project-writes project-store"
# Their old switches only earn a warning now (noevia-server says the same), and neither process
# gets them (each would only warn again).
for retired in NOEVIA_RUST_AUTH NOEVIA_RUST_USAGE NOEVIA_RUST_SAMPLING_SETTINGS NOEVIA_RUST_REASONING_SETTINGS NOEVIA_RUST_ROUTING_MODE \
  NOEVIA_RUST_ROUTING_DEFAULT NOEVIA_RUST_STATS NOEVIA_RUST_EXPORT NOEVIA_RUST_CHATGPT_STATUS NOEVIA_RUST_STORAGE_READS \
  NOEVIA_RUST_STORAGE_BROWSE NOEVIA_RUST_PROJECTS NOEVIA_RUST_PROJECT_WRITES; do
  if [ -n "${!retired+set}" ]; then
    echo "web-supervisor: $retired is retired (sbstndalton/noevia#1071) and ignored; remove it from the environment" >&2
    unset "$retired"
  fi
done
if ! rust_supervisor="$(strict_switch NOEVIA_RUST_SUPERVISOR)"; then
  echo "web-supervisor: NOEVIA_RUST_SUPERVISOR must be unset, empty, 0 or 1; refusing to start" >&2
  exit 2
fi
if [ "$rust_supervisor" = 1 ]; then
  if ! supervisor_node="$(strict_switch NOEVIA_RUST_SUPERVISOR_NODE)"; then
    echo "web-supervisor: NOEVIA_RUST_SUPERVISOR_NODE must be unset, empty, 0 or 1; refusing to start" >&2
    exit 2
  fi
  # The hard guard (nfboot2): until the Node-free boot is released, the switch alone never starts it.
  if [ "${NOEVIA_RUST_SUPERVISOR_ACK-}" != 1 ]; then
    echo "web-supervisor: NOEVIA_RUST_SUPERVISOR=1 needs NOEVIA_RUST_SUPERVISOR_ACK=1 (the native supervisor is not released); refusing to start" >&2
    exit 2
  fi
  # As PID 1 (the container's first process) hand PID 1 to tini, which reaps every orphan and forwards
  # signals here; outside PID 1 (tests, a shell) there is nothing to reap for.
  if [ "$$" = 1 ]; then
    tini_bin=/usr/bin/tini
    [ -x "$tini_bin" ] || { echo "web-supervisor: NOEVIA_RUST_SUPERVISOR=1 needs tini as PID 1 and this image has none; update the image" >&2; exit 2; }
    exec "$tini_bin" -- bash "$0" "$@"
  fi
else
  supervisor_node=0
fi
# Rust is the only front (sbstndalton/noevia#1071, #2094): unset or empty means rust, matching the image
# default; node and anything else are refused below.
front="${NOEVIA_FRONT:-rust}"
case "$front" in
  rust) ;;
  node) echo "web-supervisor: NOEVIA_FRONT=node is no longer supported: the Rust front owns sign-in and routes Node no longer has (sbstndalton/noevia#1071); set NOEVIA_FRONT=rust" >&2; exit 2 ;;
  *) echo "web-supervisor: NOEVIA_FRONT must be rust, got '$front'" >&2; exit 2 ;;
esac

bin="${NOEVIA_SERVER_BIN:-/usr/local/bin/noevia-server}"
if [ ! -x "$bin" ]; then
  echo "web-supervisor: NOEVIA_FRONT=rust but this image has no noevia-server (its NOEVIA_RS_REF predates bins/noevia-server); update the image" >&2
  exit 2
fi
# The code-network guard (sbstndalton/noevia#1246): with COWORK_CODE_NET_ADDR set, Node behind
# the front sees every request arrive on loopback, so only the front can refuse code-network
# requests. A front that does not report the guard must not face the network.
# (Captured first: with pipefail, grep -q exiting early could fail the pipeline via SIGPIPE.)
if [ -n "${COWORK_CODE_NET_ADDR:-}" ]; then
  features="$("$bin" --features 2>/dev/null || true)"
else
  features=code-net-guard
fi
if ! grep -qx 'code-net-guard' <<<"$features"; then
  echo "web-supervisor: COWORK_CODE_NET_ADDR is set but this noevia-server has no code-net-guard; update the image" >&2
  exit 2
fi
# The client address (noevia-core server/auth.cjs, #1578): Node believes X-Noevia-Client-Ip from its
# loopback peer only when this front drops client copies of it, which a front reports with
# client-address-header. Node is told so with NOEVIA_FRONT_CLIENT_IP=1; a front that predates the
# strip (a core/rs pin mismatch or an rs rollback) leaves Node on the socket address, never a
# header a client chose. Not an error: the address is the proxy's until the image catches up.
client_features="$("$bin" --features 2>/dev/null || true)"
client_ip_confirmed=""
if grep -qx 'client-address-header' <<<"$client_features"; then
  client_ip_confirmed=1
else
  echo "web-supervisor: this noevia-server has no client-address-header; Node ignores X-Noevia-Client-Ip and sees every client as the front" >&2
fi
# Rust-owned sign-in (noevia-core server/rust-auth.cjs), permanent since #1071: Node always refuses
# to write the account tables and no longer answers sign-in, so the front facing the network must.
# A front whose --features does not list rust-auth never starts.
rust_features="$("$bin" --features 2>/dev/null || true)"
if ! grep -qx 'rust-auth' <<<"$rust_features"; then
  echo "web-supervisor: this noevia-server has no rust-auth; Node no longer answers sign-in (sbstndalton/noevia#1071), so update the image" >&2
  exit 2
fi
# The permanent front read routes (#1071): every feature, or nothing starts.
missing=""
for feature in $FRONT_ROUTE_FEATURES; do
  grep -qx -- "$feature" <<<"$rust_features" || missing="$missing $feature"
done
if [ -n "$missing" ]; then
  echo "web-supervisor: this noevia-server lacks the front route feature(s):$missing; Node no longer answers those routes (sbstndalton/noevia#1071), so update the image" >&2
  exit 2
fi
# sbstndalton/noevia#4174: this supervisor passes the per-start store secret via
# NOEVIA_PROJECT_STORE_TOKEN_FD (never in the environment). Refuse an older front before
# starting either process so a mismatched image never restart-loops.
if ! grep -qx 'store-token-fd' <<<"$rust_features"; then
  echo "web-supervisor: this noevia-server lacks store-token-fd (--features); update the paired image" >&2
  exit 2
fi
# The native supervisor's run (NOEVIA_RUST_SUPERVISOR=1, block above). The checks so far read only the
# front's --features; the Core/front pairing checks below need Node and a Core tree, and they guard
# one thing: that two processes never both own a job or a file. With no Node process there is no second
# owner, so the front alone skips them; with NOEVIA_RUST_SUPERVISOR_NODE=1 the supervised child is this
# script in pair mode, which runs every one of them before Node starts.
if [ "$rust_supervisor" = 1 ]; then
  if [ "$supervisor_node" = 1 ]; then
    child_desc="the Core/front pair"
    start_child() { NOEVIA_RUST_SUPERVISOR=0 NOEVIA_RUST_SUPERVISOR_NODE= bash "$0" </dev/null & child_pid=$!; }
  else
    child_desc="noevia-server"
    port="${UI_PORT:-8021}"
    if ! [[ "$port" =~ ^[0-9]{1,5}$ ]] || [ "$port" -lt 1 ] || [ "$port" -gt 64535 ]; then
      echo "web-supervisor: UI_PORT '$port' leaves no room for the legacy port UI_PORT+1000" >&2
      exit 2
    fi
    port=$((10#$port)) # decimal, as the check read it: a leading zero is not octal (#2690); 1 to 5 digits, so
    # a long number never reaches the test or the arithmetic (#3512)
    # The front still names a legacy upstream (its config requires one); nothing listens there, so a
    # route it does not own answers 502 instead of reaching a Node.
    legacy=$((port + 1000))
    # Same lock as the pair: a pair on this data directory (an older container) and this front never overlap.
    pair_data="${UI_DATA_DIR:-$PWD/server/ui-data}"
    mkdir -p "$pair_data" || exit 2
    exec 9>"$pair_data/embedding-pair.lock" || exit 2
    if ! flock -n 9; then
      echo "web-supervisor: previous Core/front pair is not quiescent" >&2
      exit 2
    fi
    # The front and both steps read the same data directory (the front requires UI_DATA_DIR).
    export UI_DATA_DIR="$pair_data"
    # Node's start-up, without Node (noevia-rs track R12): cowork.db's boot, then the credential key.
    # Once, under the pair lock, before the first front; each must succeed or nothing starts.
    for step in --ensure-schema --ensure-secrets-key; do
      "$bin" "$step" </dev/null; code=$?
      if [ "$code" != 0 ]; then
        echo "web-supervisor: noevia-server $step failed ($code); refusing to start" >&2
        exit 1
      fi
    done
    # The pair's shaping is Node's alone: no project store (UI_PORT+2000 and its secret are for Node's
    # writes), no NOEVIA_LEGACY_CLAIM_BIN, no client-address flag; UI_HOST, UI_PORT and COWORK_DAV_PORT
    # reach the front as given (it binds the network and DAV itself).
    start_child() {
      # One start id per front start: a reply cut off by a crash reads as cut off after the restart.
      local sid
      sid="$(od -An -tx1 -N16 /dev/urandom | tr -d ' \n')"
      [[ "$sid" =~ ^[0-9a-f]{32}$ ]] || { echo "web-supervisor: could not make the start id" >&2; return 1; }
      NOEVIA_FRONT_ONLY=1 NOEVIA_START_ID="$sid" NOEVIA_LEGACY_UPSTREAM="http://127.0.0.1:$legacy" "$bin" </dev/null & child_pid=$!
    }
  fi
  child_pid="" stopping=0 backoff=1 restarts=()
  # crash-cap:begin (deploy/tools/test-web-supervisor-native.sh replays this block on synthetic clocks)
  # Two caps over the restarts of the last 15 min. Fast: at most 5 restarts in any 60 s (an instant crash loop
  # ends at its 6th start, ~31 s into the backoff). Slow (noevia#3199): at most 10 restarts in any 15 min; a loop
  # that backs off 30 s, or crashes again within a few minutes of each start, stays under the fast cap forever
  # but not under this one. A run of 15 min or more is a sustained healthy run: it clears the history, so the
  # front's next crash is treated as a first one (a run of 60 s or more already resets the backoff to 1 s).
  # crash_cap <now> <started>: returns 0 and records the restart, 1 at the fast cap, 2 at the slow cap.
  crash_cap() {
    local now=$1 started=$2 t fast=0 kept=()
    [ $((now - started)) -ge 60 ] && backoff=1
    [ $((now - started)) -ge 900 ] && restarts=()
    for t in ${restarts[@]+"${restarts[@]}"}; do
      [ $((now - t)) -lt 900 ] || continue
      kept+=("$t")
      [ $((now - t)) -lt 60 ] && fast=$((fast + 1))
    done
    restarts=(${kept[@]+"${kept[@]}"})
    [ "$fast" -ge 5 ] && return 1
    [ "${#restarts[@]}" -ge 10 ] && return 2
    restarts+=("$now")
    return 0
  }
  # crash-cap:end
  # A signal can land between a check of $stopping and `child_pid=$!` (the trap then sees no child):
  # every start is followed by stop_if_stopping, which stops what was just started.
  native_stop() {
    stopping=1
    stop_child
  }
  stop_if_stopping() { [ "$stopping" = 1 ] && { stop_child; return 0; }; return 1; }
  stop_child() {
    [ -n "$child_pid" ] || return 0
    kill -TERM "$child_pid" 2>/dev/null || { wait "$child_pid" 2>/dev/null; child_pid=""; return 0; }
    # Inside Docker's default 10 s stop: a front that ignores SIGTERM is killed at 8 s.
    local deadline=$((SECONDS + 8))
    while kill -0 "$child_pid" 2>/dev/null; do
      if [ "$SECONDS" -ge "$deadline" ]; then
        echo "web-supervisor: $child_desc stop deadline reached; killing it" >&2
        kill -KILL "$child_pid" 2>/dev/null || true
        break
      fi
      sleep 0.05
    done
    wait "$child_pid" 2>/dev/null || true
    child_pid=""
  }
  trap 'native_stop' TERM INT
  echo "web-supervisor: native supervisor: running $child_desc$([ "$supervisor_node" = 1 ] || echo ' alone, no Node')" >&2
  while [ "$stopping" = 0 ]; do
    started=$SECONDS
    start_child || exit 2
    stop_if_stopping && break
    wait "$child_pid"; code=$?
    # A trapped signal interrupts the wait; native_stop has already joined the child.
    [ "$stopping" = 1 ] && break
    wait "$child_pid" 2>/dev/null; child_pid=""
    # The crash caps (crash_cap): the 6th crash within 60 s, or the 11th within 15 min, ends the container.
    crash_cap "$SECONDS" "$started"; cap=$?
    if [ "$cap" = 1 ]; then
      echo "web-supervisor: $child_desc exited ($code); 5 restarts within 60 s, giving up (crash loop)" >&2
      exit 1
    fi
    if [ "$cap" = 2 ]; then
      echo "web-supervisor: $child_desc exited ($code); 10 restarts within 15 min, giving up (slow crash loop)" >&2
      exit 1
    fi
    echo "web-supervisor: $child_desc exited ($code); restarting in ${backoff}s" >&2
    sleep "$backoff" & child_pid=$!
    stop_if_stopping && break
    wait "$child_pid" 2>/dev/null; child_pid=""
    [ "$stopping" = 1 ] && break
    backoff=$((backoff * 2)); [ "$backoff" -gt 30 ] && backoff=30
  done
  exit 0
fi
# Compare the baked Core entrypoint with the actual selected binary, independently of
# environment switches. Old/old images remain usable for rollback; mixed owners do not.
feature_core_owner=""
feature_front_owner=""
grep -qF '.createReadOnlyFeatures(' "$PWD/server/index.cjs" 2>/dev/null && feature_core_owner=rust
grep -qx 'rust-feature-owner' <<<"$rust_features" && feature_front_owner=rust
if [ "$feature_core_owner" != "$feature_front_owner" ]; then
  echo "web-supervisor: feature ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# The five proxy-only Diary routes (sbstndalton/noevia#2185): a Core that refuses them
# (server/rust-diary.cjs) needs a front that answers them (rust-diary), and a rust-diary front
# needs that Core. Old/old images remain usable for rollback; mixed owners do not.
diary_core_owner=""
diary_front_owner=""
grep -qF "require('./rust-diary.cjs')" "$PWD/server/index.cjs" 2>/dev/null && diary_core_owner=rust
grep -qx 'rust-diary' <<<"$rust_features" && diary_front_owner=rust
if [ "$diary_core_owner" != "$diary_front_owner" ]; then
  echo "web-supervisor: Diary route ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# The two configuration-only model reads (sbstndalton/noevia#2187, GET /api/models/capabilities and
# GET /api/models/hardware): a Core that refuses them (server/rust-models.cjs) needs a front that
# answers them (rust-model-reads), and a rust-model-reads front needs that Core. Old/old images
# remain usable for rollback; mixed owners do not.
models_core_owner=""
models_front_owner=""
grep -qF "require('./rust-models.cjs')" "$PWD/server/index.cjs" 2>/dev/null && models_core_owner=rust
grep -qx 'rust-model-reads' <<<"$rust_features" && models_front_owner=rust
if [ "$models_core_owner" != "$models_front_owner" ]; then
  echo "web-supervisor: model read route ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# A project source's stored reads (sbstndalton/noevia#2191: GET .../sources/text, .../documents/original
# and .../uploads/original): a Core that refuses them (server/rust-project-reads.cjs) needs a front that
# answers them (rust-project-reads), and a rust-project-reads front needs that Core. Old/old images
# remain usable for rollback; mixed owners do not.
project_reads_core_owner=""
project_reads_front_owner=""
grep -qF "require('./rust-project-reads.cjs')" "$PWD/server/index.cjs" 2>/dev/null && project_reads_core_owner=rust
grep -qx 'rust-project-reads' <<<"$rust_features" && project_reads_front_owner=rust
if [ "$project_reads_core_owner" != "$project_reads_front_owner" ]; then
  echo "web-supervisor: project source read ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# A project's create and delete (sbstndalton/noevia#2191 round 2: POST /api/projects, DELETE
# /api/projects/{projectId}): a Core that refuses them (server/rust-project-lifecycle.cjs) needs a front
# that answers them (rust-project-lifecycle), and a rust-project-lifecycle front needs that Core (it also
# publishes the toolbox catalogue the create reads and drains the index outbox). Old/old images remain
# usable for rollback; mixed owners do not.
project_lifecycle_core_owner=""
project_lifecycle_front_owner=""
grep -qF "require('./rust-project-lifecycle.cjs')" "$PWD/server/index.cjs" 2>/dev/null && project_lifecycle_core_owner=rust
grep -qx 'rust-project-lifecycle' <<<"$rust_features" && project_lifecycle_front_owner=rust
if [ "$project_lifecycle_core_owner" != "$project_lifecycle_front_owner" ]; then
  echo "web-supervisor: project create/delete ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# A project's storage writes (sbstndalton/noevia#2191 round 3): a Core whose outbox executor claims only
# its own job kinds (server/rust-project-storage.cjs, required by index.cjs) needs a front that runs the
# storage sweep jobs and #687's create-time storage step itself (rust-project-storage), and such a front
# needs that Core (an older one would run the same sweeps). Old/old images remain usable for rollback.
# Since noevia-core b6e2238 index.cjs loads the split through the outbox view it requires
# (server/rust-index-outbox.cjs requires rust-project-storage.cjs), so either chain counts. Each require
# must be a real require call in the file that loads it (core_requires, the same tokenizer release assembly uses: a comment
# or a string that spells it is not one, #2436); an unscannable file refuses.
project_storage_core_owner=""
project_storage_front_owner=""
# Whether a Core module really calls require('<module>'): prints yes, no or invalid. The file is
# tokenized (line and block comments, '...' and "..." strings, template literals with nested ${...},
# regex literals) and only the token run  require ( <module> )  counts, with `require` not a property
# (x.require) and <module> a literal whose value (escapes decoded, as node reads it) is the module: a
# quoted string or a template without substitutions. A comment, a string or a template that spells
# the call is not one. An unterminated comment, string, template or regex, an undecodable literal, a
# missing node or a timeout is invalid (callers refuse it); a missing file is no.
core_requires() {
  [ -f "$1" ] || { echo no; return; }
  command -v node >/dev/null 2>&1 || { echo invalid; return; }
  timeout -k 2 10 node -e '
    const raw = require("node:fs").readFileSync(process.argv[1], "utf8"), want = process.argv[2];
    const vm = require("node:vm");
    const s = raw.charCodeAt(0) === 0xfeff ? raw.slice(1) : raw, n = s.length, toks = [], stack = [];
    const bad = () => { process.stdout.write("invalid"); process.exit(0); };
    let i = 0;
    if (s.startsWith("#!")) while (i < n && s[i] !== "\n") i++;
    const kw = new Set(["return", "typeof", "instanceof", "in", "of", "new", "delete", "void", "throw", "case", "do", "else", "yield", "await"]);
    // A slash starts a regex after an operator, an opening bracket or a keyword; after a value it divides.
    const regexOk = () => {
      const t = toks[toks.length - 1];
      if (!t) return true;
      if (t.k === "p") return t.v !== ")" && t.v !== "]";
      return t.k === "id" && kw.has(t.v);
    };
    // The value of one complete string or template literal (only a literal: the scanner delimited it).
    const cooked = (lit) => {
      if (!lit.includes("\\")) return lit.slice(1, -1);
      try { const v = vm.runInNewContext(lit, {}, { timeout: 500 }); return typeof v === "string" ? v : bad(); } catch { bad(); }
    };
    // Template text from i (just past the backtick, or the closing brace of ${...} when first is false)
    // to its end or the next ${. A whole template without substitutions is a string value.
    const tmpl = (first) => {
      const start = i - 1;
      for (;;) {
        if (i >= n) bad();
        const c = s[i];
        if (c === "\\") { i += 2; continue; }
        if (c === "`") { i++; toks.push(first ? { k: "s", v: cooked(s.slice(start, i)) } : { k: "t" }); return; }
        if (c === "$" && s[i + 1] === "{") { i += 2; stack.push("t"); toks.push({ k: "p", v: "(" }); return; }
        i++;
      }
    };
    while (i < n) {
      const c = s[i];
      if (/\s/.test(c)) { i++; continue; }
      if (c === "/" && s[i + 1] === "/") { while (i < n && s[i] !== "\n") i++; continue; }
      if (c === "/" && s[i + 1] === "*") { const e = s.indexOf("*/", i + 2); if (e < 0) bad(); i = e + 2; continue; }
      if (c === "\x27" || c === "\"") {
        let j = i + 1;
        for (;; j++) {
          if (j >= n || s[j] === "\n") bad();
          if (s[j] === "\\") { j++; continue; }
          if (s[j] === c) break;
        }
        toks.push({ k: "s", v: cooked(s.slice(i, j + 1)) }); i = j + 1; continue;
      }
      if (c === "`") { i++; tmpl(true); continue; }
      if (c === "{") { stack.push("{"); toks.push({ k: "p", v: c }); i++; continue; }
      if (c === "}") {
        if (stack[stack.length - 1] === "t") { stack.pop(); toks.push({ k: "p", v: ")" }); i++; tmpl(false); continue; }
        stack.pop(); toks.push({ k: "p", v: c }); i++; continue;
      }
      if (c === "/" && regexOk()) {
        let j = i + 1, cls = false;
        for (;; j++) {
          if (j >= n || s[j] === "\n") bad();
          const d = s[j];
          if (d === "\\") { j++; continue; }
          if (cls) { if (d === "]") cls = false; continue; }
          if (d === "[") cls = true; else if (d === "/") break;
        }
        j++; while (j < n && /[A-Za-z]/.test(s[j])) j++;
        toks.push({ k: "r" }); i = j; continue;
      }
      if (/[A-Za-z_$\u0080-\uffff]/.test(c)) {
        let j = i + 1; while (j < n && /[\w$\u0080-\uffff]/.test(s[j])) j++;
        toks.push({ k: "id", v: s.slice(i, j) }); i = j; continue;
      }
      if (/[0-9]/.test(c) || (c === "." && /[0-9]/.test(s[i + 1] || ""))) {
        let j = i + 1; while (j < n && /[\w.]/.test(s[j])) j++;
        toks.push({ k: "n" }); i = j; continue;
      }
      toks.push({ k: "p", v: c }); i++;
    }
    let found = false;
    for (let k = 0; k + 3 < toks.length; k++) {
      const a = toks[k], b = toks[k + 1], m = toks[k + 2], e = toks[k + 3], before = toks[k - 1];
      if (a.k === "id" && a.v === "require" && !(before && before.k === "p" && before.v === ".")
        && b.k === "p" && b.v === "(" && m.k === "s" && m.v === want && e.k === "p" && e.v === ")") found = true;
    }
    process.stdout.write(found ? "yes" : "no");
  ' "$1" "$2" 2>/dev/null || echo invalid
}
ps_direct="$(core_requires "$PWD/server/index.cjs" ./rust-project-storage.cjs)"
ps_outbox="$(core_requires "$PWD/server/index.cjs" ./rust-index-outbox.cjs)"
ps_chain=no
[ "$ps_outbox" = yes ] && ps_chain="$(core_requires "$PWD/server/rust-index-outbox.cjs" ./rust-project-storage.cjs)"
case "$ps_direct $ps_outbox $ps_chain" in
  *invalid*)
    echo "web-supervisor: project storage write ownership cannot be read from noevia-core (an unscannable require); update the paired image" >&2
    exit 2 ;;
esac
{ [ "$ps_direct" = yes ] || [ "$ps_chain" = yes ]; } && project_storage_core_owner=rust
grep -qx 'rust-project-storage' <<<"$rust_features" && project_storage_front_owner=rust
if [ "$project_storage_core_owner" != "$project_storage_front_owner" ]; then
  echo "web-supervisor: project storage write ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# A project source file's delete (sbstndalton/noevia#2191 round 3: DELETE /api/projects/{id}/files): a
# Core that refuses it (server/rust-project-files.cjs) and runs the `unindex` jobs needs a front that
# answers it (rust-project-files), and such a front needs that Core. Old/old remains usable for rollback.
project_files_core_owner=""
project_files_front_owner=""
grep -qF "require('./rust-project-files.cjs')" "$PWD/server/index.cjs" 2>/dev/null && project_files_core_owner=rust
grep -qx 'rust-project-files' <<<"$rust_features" && project_files_front_owner=rust
if [ "$project_files_core_owner" != "$project_files_front_owner" ]; then
  echo "web-supervisor: project file delete ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# A stored document's page reader (sbstndalton/noevia#2191 round 4: GET /api/projects/{id}/documents/pages):
# a Core that refuses it (server/rust-project-document-pages.cjs) needs a front that answers it
# (rust-project-document-pages), and such a front needs that Core. Old/old remains usable for rollback.
document_pages_core_owner=""
document_pages_front_owner=""
grep -qF "require('./rust-project-document-pages.cjs')" "$PWD/server/index.cjs" 2>/dev/null && document_pages_core_owner=rust
grep -qx 'rust-project-document-pages' <<<"$rust_features" && document_pages_front_owner=rust
if [ "$document_pages_core_owner" != "$document_pages_front_owner" ]; then
  echo "web-supervisor: project document page reader ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# The conversation import (sbstndalton/noevia#2191 round 4: POST /api/import/conversations): a Core that
# refuses it (server/rust-conversation-import.cjs) needs a front that answers it (rust-conversation-import),
# and such a front needs that Core. Old/old remains usable for rollback.
conversation_import_core_owner=""
conversation_import_front_owner=""
grep -qF "require('./rust-conversation-import.cjs')" "$PWD/server/index.cjs" 2>/dev/null && conversation_import_core_owner=rust
grep -qx 'rust-conversation-import' <<<"$rust_features" && conversation_import_front_owner=rust
if [ "$conversation_import_core_owner" != "$conversation_import_front_owner" ]; then
  echo "web-supervisor: conversation import ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# The project document upload (sbstndalton/noevia#2191 round 5: POST /api/projects/{id}/documents, on the
# front's Docling extraction pipeline): a Core that refuses it (server/rust-project-documents.cjs) needs a
# front that answers it (rust-project-documents), and such a front needs that Core. Old/old stays usable.
project_documents_core_owner=""
project_documents_front_owner=""
grep -qF "require('./rust-project-documents.cjs')" "$PWD/server/index.cjs" 2>/dev/null && project_documents_core_owner=rust
grep -qx 'rust-project-documents' <<<"$rust_features" && project_documents_front_owner=rust
if [ "$project_documents_core_owner" != "$project_documents_front_owner" ]; then
  echo "web-supervisor: project document upload ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# The public pages and the device approval page (sbstndalton/noevia#2190, server/rust-public-pages.cjs
# beside the front's rust-public-pages), and the plugin directory (server/rust-plugin-directory.cjs
# beside rust-plugin-directory), and the decision settings (server/rust-decision-settings.cjs beside
# rust-decision-settings; Rust is the decision:configuration row's single writer), and the storage
# integrations (server/rust-storage-integrations.cjs beside rust-storage-integrations; Rust owns the
# Nextcloud sign-in's flows file), and the vault-mirror preferences (server/rust-vault-mirror-preferences.cjs
# beside rust-vault-mirror-preferences; Rust writes the setting and the nudges Node polls), and the
# storage connection save (server/rust-storage-connection.cjs beside rust-storage-connection, round 4;
# Rust is the storage_connections row's only writer and saves Node's legacy WebDAV setup through the
# internal store), the provider probe (server/rust-provider-test.cjs beside rust-provider-test,
# round 4), and Sign in with ChatGPT's token broker (server/rust-chatgpt-oauth.cjs beside
# rust-chatgpt-oauth, round 5; Rust owns the device sign-in, the tokens and their refresh, and Node's
# chat asks it for access tokens through the internal store), and the provider model lists
# (server/rust-provider-models.cjs beside rust-provider-models, round 5), and the provider registry
# (server/rust-providers.cjs beside rust-providers, round 6; Rust is the only writer of providers.json
# and shared-providers.json and Node re-reads them), and its key re-seal (server/rust-providers-reseal.cjs
# beside rust-providers-reseal, round 6 review; a Core that rotates secrets through the front's internal
# store needs a front that answers it, and a front that has it needs that Core, so Node never rewrites a
# provider file the front owns), Google Drive's token authority
# (server/rust-google-drive.cjs beside rust-google-drive, round 7; Rust owns the sign-ins, the sealed refresh tokens
# and tool_policies, and Node's chat tools ask it for access tokens through the internal store), the off-site
# backup (server/rust-offsite-backup.cjs beside rust-offsite-backup, round 7), the MCP server credentials
# (server/rust-mcp-credentials.cjs beside rust-mcp-credentials, sbstndalton/noevia#2202; Rust is the broker of every
# account's OAuth sign-ins and own server keys, the only writer of their three tables, and Node's chat asks it for
# one call's access token or key headers), the close-out GETs (sbstndalton/noevia#2190, #2191): the health
# check (server/rust-health.cjs beside rust-health, which also publishes rag-status.json), the auto-roles read
# (server/rust-auto-roles.cjs beside rust-auto-roles, which publishes auto-roles-snapshot.json) and the workspace
# list (server/rust-workspace.cjs beside rust-workspace), the rest of the Diary routes
# (server/rust-diary-routes.cjs beside rust-diary-routes, sbstndalton/noevia#2206; Rust owns the connector
# credentials table and reads the running-exchange set Node publishes), the Diary local exchange
# (server/rust-diary-local-exchange.cjs beside rust-diary-local-exchange: the front relays it and holds Node's model
# throttle and inference gate through the admission lease's diaryExchange ask, which only that Core grants), since #2202 round 2 the admin MCP directory
# (server/rust-mcp-directory.cjs beside rust-mcp-directory; Rust lists a candidate server's tools itself and is the
# only writer of directory_mcp_servers, Node re-reads it), the permitted-tools view (server/rust-toolboxes-permitted.cjs
# beside rust-toolboxes-permitted) and the connectors list (server/rust-connectors.cjs beside rust-connectors), the last
# two computed by the front from the discovery snapshot Node publishes, a project's configuration and instruction skills
# (server/rust-project-config.cjs beside rust-project-config, sbstndalton/noevia#2191 round 9) and an account's
# deletion (server/rust-admin-users.cjs beside rust-admin-users, #2190: Rust deletes the rows, the folder and every
# credential, and Core can no longer delete an account), deep research (server/rust-research.cjs beside rust-research,
# #2218: the jobs run on the front, Node keeps only their admission lease and tool bridge), the Code and Browser task reads (server/rust-task-reads.cjs beside rust-task-reads, #2257: Node keeps the writes and the facts bridge), the inference budget and installed reads (server/rust-model-state-reads.cjs beside rust-model-state-reads, #2262: Node keeps the PUT and the facts bridge): each group moves as one owner. Old/old images
# remain usable for rollback; mixed owners do not.
while read -r pair_marker pair_capability pair_label; do
  pair_core_owner=""
  pair_front_owner=""
  grep -qF "require('./$pair_marker')" "$PWD/server/index.cjs" 2>/dev/null && pair_core_owner=rust
  grep -qx "$pair_capability" <<<"$rust_features" && pair_front_owner=rust
  if [ "$pair_core_owner" != "$pair_front_owner" ]; then
    echo "web-supervisor: $pair_label route ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
    exit 2
  fi
done <<'PAIRS'
rust-public-pages.cjs rust-public-pages public page
rust-plugin-directory.cjs rust-plugin-directory plugin directory
rust-decision-settings.cjs rust-decision-settings decision settings
rust-storage-integrations.cjs rust-storage-integrations storage integration
rust-vault-mirror-preferences.cjs rust-vault-mirror-preferences vault mirror preference
rust-storage-connection.cjs rust-storage-connection storage connection
rust-provider-test.cjs rust-provider-test provider test
rust-chatgpt-oauth.cjs rust-chatgpt-oauth ChatGPT sign-in
rust-provider-models.cjs rust-provider-models provider model list
rust-providers.cjs rust-providers provider registry
rust-providers-reseal.cjs rust-providers-reseal provider key reseal
rust-google-drive.cjs rust-google-drive Google Drive
rust-offsite-backup.cjs rust-offsite-backup off-site backup
rust-mcp-credentials.cjs rust-mcp-credentials MCP credential
rust-health.cjs rust-health health check
rust-auto-roles.cjs rust-auto-roles auto-roles read
rust-workspace.cjs rust-workspace workspace list
rust-chat-search.cjs rust-chat-search chat search
rust-chat-export.cjs rust-chat-export chat download
rust-diary-routes.cjs rust-diary-routes Diary connector and recovery
rust-diary-local-exchange.cjs rust-diary-local-exchange Diary local exchange
rust-mcp-directory.cjs rust-mcp-directory MCP directory
rust-toolbox-picker.cjs rust-toolbox-picker toolbox picker
rust-toolboxes-permitted.cjs rust-toolboxes-permitted permitted tools
rust-connectors.cjs rust-connectors connectors
rust-project-config.cjs rust-project-config project configuration
rust-admin-users.cjs rust-admin-users account deletion
rust-research.cjs rust-research deep research
rust-task-reads.cjs rust-task-reads task read
rust-autotune-read.cjs rust-autotune-read auto-tune status GET
rust-idle-unload-read.cjs rust-idle-unload-read idle unload read
rust-model-assignments.cjs rust-model-assignments model assignments read
rust-model-downloads-read.cjs rust-model-downloads-read model download GET
rust-preset-read.cjs rust-preset-read preset GET
rust-autotune-resume.cjs rust-autotune-resume auto-tune resume
rust-autotune-cancel.cjs rust-autotune-cancel auto-tune cancellation
rust-autotune-clear.cjs rust-autotune-clear autotune dismissal
rust-model-manager-scan.cjs rust-model-manager-scan model folder scan read
rust-calibration-cancel.cjs rust-calibration-cancel calibration cancellation
rust-autotune-untuned.cjs rust-autotune-untuned untuned discovery
rust-calibration-routes.cjs rust-calibration-routes calibration start/read
rust-autotune-settings.cjs rust-autotune-settings auto-tune settings
rust-tool-approvals.cjs rust-tool-approvals tool approval decision
rust-model-evidence-recheck.cjs rust-model-evidence-recheck model evidence recheck
rust-model-state-reads.cjs rust-model-state-reads model state read
rust-chat-framing-suggest.cjs rust-chat-framing-suggest framing suggestion
PAIRS
# Inference machines (#1638): Core's native-owner clients are marked by MACHINES_CLIENT_MARKER, exported by
# server/rust-inference-machines.cjs (noevia-core 16e260f loads it from routes/inference-machines.cjs, never
# from index.cjs), the marker release assembly pairs with the front's rust-inference-machines. Old/old
# images remain usable for rollback; mixed owners do not.
machines_core_owner="$(node -e "try { const m = require('./server/rust-inference-machines.cjs'); if (m.MACHINES_CLIENT_MARKER === 'noevia-inference-machines-client/1') process.stdout.write('rust'); } catch {}" 2>/dev/null || true)"
machines_front_owner=""
grep -qx 'rust-inference-machines' <<<"$rust_features" && machines_front_owner=rust
if [ "$machines_core_owner" != "$machines_front_owner" ]; then
  echo "web-supervisor: inference machines route ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# F1: compare the actual Core export with exact runtime capability entries.
auto_roles_core_owner() {
  [ -f "$1" ] || { echo none; return; }
  command -v node >/dev/null 2>&1 || { echo invalid; return; }
  local auto_roles_bound="timeout -k 2 10"
  command -v timeout >/dev/null 2>&1 || { echo invalid; return; }
  $auto_roles_bound node -e '
    const fs = require("node:fs"), vm = require("node:vm");
    const src = fs.readFileSync(process.argv[1], "utf8");
    let value;
    try {
      // Invocation and export access both run inside the timed evaluation.
      value = vm.runInNewContext(
        "(function () {" +
        "  const stub = new Proxy(function () {}, { get: () => stub, apply: () => stub, construct: () => stub });" +
        "  const module = { exports: {} };" +
        "  (function (require, module, exports) {" + src + "\n})(() => stub, module, module.exports);" +
        "  const v = module.exports.RUST_AUTO_ROLES_WRITE_OWNED;" +
        "  return v === undefined ? undefined : typeof v === \"string\" ? v : null;" +
        "})()", {}, { timeout: 2000 });
    } catch { process.stdout.write("invalid"); process.exit(0); }
    if (value === undefined) { process.stdout.write("invalid"); process.exit(0); }
    const markers = src.match(/["\x27]rust-auto-roles-write[^"\x27\r\n]*["\x27]/g) || [];
    process.stdout.write(value === "rust-auto-roles-write" && markers.length === 1 ? "rust" : "invalid");
  ' "$1" 2>/dev/null || echo invalid
}
auto_roles_write_owner="$(auto_roles_core_owner "$PWD/server/rust-auto-roles-write.cjs")"
auto_roles_write_front=none
while IFS= read -r marker; do
  case "$marker" in
    *rust-auto-roles-write*)
      if [ "$marker" = rust-auto-roles-write ] && [ "$auto_roles_write_front" = none ]; then auto_roles_write_front=rust
      else auto_roles_write_front=invalid; fi ;;
  esac
done <<<"$rust_features"
if [ "$auto_roles_write_owner" = invalid ] || [ "$auto_roles_write_front" = invalid ] || [ "$auto_roles_write_owner" != "$auto_roles_write_front" ]; then
  echo "web-supervisor: auto-roles write route ownership mismatch or ambiguous capability marker; update the paired image" >&2
  exit 2
fi
# The two read-only model sizing reads (sbstndalton/noevia#2189, GET /api/models/estimate and GET
# /api/models/preset/suggest): a Core that refuses them (server/rust-model-sizing.cjs) needs a front
# that answers them (rust-model-sizing), and a rust-model-sizing front needs that Core. Old/old images
# remain usable for rollback; mixed owners do not.
sizing_core_owner=""
sizing_front_owner=""
grep -qF "require('./rust-model-sizing.cjs')" "$PWD/server/index.cjs" 2>/dev/null && sizing_core_owner=rust
grep -qx 'rust-model-sizing' <<<"$rust_features" && sizing_front_owner=rust
if [ "$sizing_core_owner" != "$sizing_front_owner" ]; then
  echo "web-supervisor: model sizing route ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi

# The model maintenance routes (sbstndalton/noevia#2210: POST /api/models/presets/reload, GET
# /api/models/evidence, POST /api/models/evidence/import): a Core that refuses them
# (server/rust-model-maintenance.cjs) needs a front that answers them (rust-model-maintenance), and a
# rust-model-maintenance front needs that Core. The front is the single writer of the reload guard state
# file and of the evidence store, and Core's producers queue their records for it, so a mixed pair would
# have two writers (or none). Old/old images remain usable for rollback; mixed owners do not.
maintenance_core_owner=""
maintenance_front_owner=""
grep -qF "require('./rust-model-maintenance.cjs')" "$PWD/server/index.cjs" 2>/dev/null && maintenance_core_owner=rust
grep -qx 'rust-model-maintenance' <<<"$rust_features" && maintenance_front_owner=rust
if [ "$maintenance_core_owner" != "$maintenance_front_owner" ]; then
  echo "web-supervisor: model maintenance route ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi

# A new front beside old Core stays idle (proof 404). A new Core must have the
# native owner capability before either process is launched.
embedding_core_owner="$(node -e "try { const m = require('./server/rust-embedding-background.cjs'); if (m.RUST_EMBEDDING_OWNED === 'rust-embedding-background-v1') process.stdout.write('rust'); } catch {}" 2>/dev/null || true)"
if grep -qF "require('./rust-embedding-background.cjs')" "$PWD/server/index.cjs" 2>/dev/null && [ "$embedding_core_owner" != rust ]; then
  echo "web-supervisor: invalid embedding background ownership marker" >&2
  exit 2
fi
if [ "$embedding_core_owner" = rust ] && ! grep -qx 'rust-embedding-background-v1' <<<"$rust_features"; then
  echo "web-supervisor: embedding background requires rust-embedding-background-v1; update the paired image" >&2
  exit 2
fi

# The chat journal tail and the mirror and brain schedules (rust-chat-mirror-v1): the front reads each active
# account's change journal in process and owns the debounce, backoff, idle timers and queue; the core keeps only
# their two work executors (server/rust-chat-mirror.cjs) and nudges the front. A core that leaves the schedule to
# the front beside a front without it would leave the journal unread; a front with it beside a core that still
# tails the journal would run a second schedule. Either mix is refused before any process starts.
chat_mirror_core_owner="$(node -e "try { const m = require('./server/rust-chat-mirror.cjs'); if (m.RUST_CHAT_MIRROR_OWNED === 'rust-chat-mirror-v1') process.stdout.write('rust'); } catch {}" 2>/dev/null || true)"
if grep -qF "require('./rust-chat-mirror.cjs')" "$PWD/server/index.cjs" 2>/dev/null && [ "$chat_mirror_core_owner" != rust ]; then
  echo "web-supervisor: invalid chat mirror ownership marker" >&2
  exit 2
fi
chat_mirror_front_owner=""
grep -qx 'rust-chat-mirror-v1' <<<"$rust_features" && chat_mirror_front_owner=rust
if [ "$chat_mirror_core_owner" != "$chat_mirror_front_owner" ]; then
  echo "web-supervisor: chat mirror schedule ownership mismatch between noevia-server and noevia-core (rust-chat-mirror-v1); update the paired image" >&2
  exit 2
fi

# The source migration runs before the native project store serves. Reject either
# half-pair before launching processes so an older process cannot race the sweep.
source_startup_core=none
if [ -f "$PWD/server/rust-source-startup.cjs" ]; then
  source_startup_core="$(timeout -k 2 10 node -e '
    const fs=require("node:fs"),vm=require("node:vm");
    try {
      const src=fs.readFileSync(process.argv[1],"utf8");
      const value=vm.runInNewContext("const module={exports:{}};"+src+"\nmodule.exports.RUST_SOURCE_STARTUP_OWNED",{}, {timeout:2000});
      process.stdout.write(value === "rust-source-startup-v1" ? "v1" : "invalid");
    } catch { process.stdout.write("invalid"); }
  ' "$PWD/server/rust-source-startup.cjs" 2>/dev/null)" || source_startup_core=invalid
fi
source_startup_front=none
grep -qx 'rust-source-startup-v1' <<<"$rust_features" && source_startup_front=v1
if [ "$source_startup_core" = invalid ] || [ "$source_startup_core" != "$source_startup_front" ]; then
  echo "web-supervisor: source startup ownership mismatch; update the paired image" >&2
  exit 2
fi

dav_listener_core=none
if [ -f "$PWD/server/rust-dav-listener.cjs" ]; then
  dav_listener_core="$(timeout -k 2 10 node -e '
    const fs=require("node:fs"),vm=require("node:vm");
    try {
      const src=fs.readFileSync(process.argv[1],"utf8");
      const value=vm.runInNewContext("const module={exports:{}};"+src+"\nmodule.exports.RUST_DAV_LISTENER_OWNED",{}, {timeout:2000});
      process.stdout.write(value === "rust-dav-listener-v1" ? "v1" : "invalid");
    } catch { process.stdout.write("invalid"); }
  ' "$PWD/server/rust-dav-listener.cjs" 2>/dev/null)" || dav_listener_core=invalid
fi
dav_listener_front=none
grep -qx 'rust-dav-listener-v1' <<<"$rust_features" && dav_listener_front=v1
if [ "$dav_listener_core" = invalid ] || [ "$dav_listener_core" != "$dav_listener_front" ]; then
  echo "web-supervisor: DAV listener ownership mismatch; update the paired image" >&2
  exit 2
fi

# The preset reload baseline (noevia-rs model_maint/reload.rs): a Core that asks the front for it
# (server/preset-reload.cjs createBridgeReloadGuard, marker noevia-preset-baseline-bridge/1) needs a
# front that holds it (rust-preset-baseline). One direction only: such a Core falls back to its own
# guard when the front's internal listener does not answer, but a mismatched pair is refused here so
# a manually mixed install never runs that way; a rust-preset-baseline front beside an older Core is
# shared mode (the older Core writes the same file under the same lock) and starts.
preset_baseline_core=""
grep -qF "'noevia-preset-baseline-bridge/1'" "$PWD/server/preset-reload.cjs" 2>/dev/null && preset_baseline_core=bridge
if [ "$preset_baseline_core" = bridge ] && ! grep -qx 'rust-preset-baseline' <<<"$rust_features"; then
  echo "web-supervisor: this noevia-core asks the front for the preset reload baseline, but this noevia-server has no rust-preset-baseline; update the paired image" >&2
  exit 2
fi

# The three web-address GETs are a paired owner change. The front's compiled capability
# and core's exported marker must agree before either process starts; source pins alone cannot
# protect a manually mixed installed pair. Neither result comes from an inherited environment.
web_address_front_owner=""
grep -qx 'rust-web-address-read' <<<"$rust_features" && web_address_front_owner=rust
web_address_core_owner="$(node -e "try { const m = require('./server/rust-web-address.cjs'); if (m.WEB_ADDRESS_READ_OWNER === 'noevia-web-address-read-rust/1') process.stdout.write('rust'); } catch {}" 2>/dev/null || true)"
if [ "$web_address_front_owner" != "$web_address_core_owner" ]; then
  echo "web-supervisor: web-address GET ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# Both POST actions move together. A binary/core mismatch is refused before either starts.
web_write_front_owner=""
grep -qx 'rust-web-address-write' <<<"$rust_features" && web_write_front_owner=rust
web_write_core_owner="$(node -e "try { const m = require('./server/rust-web-address.cjs'); if (m.WEB_ADDRESS_WRITE_OWNER === 'noevia-web-address-write-rust/1') process.stdout.write('rust'); } catch {}" 2>/dev/null || true)"
if [ "$web_write_front_owner" != "$web_write_core_owner" ]; then
  echo "web-supervisor: web-address POST ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# Diary backup ownership is compiled into the paired artifacts, never inherited from the environment.
diary_backup_front_owner=""
grep -qx 'rust-diary-backup-worker' <<<"$rust_features" && diary_backup_front_owner=rust
diary_backup_core_owner="$(node -e "try { const m = require('./server/rust-diary.cjs'); if (m.DIARY_BACKUP_WORKER_OWNER === 'noevia-diary-backup-worker-rust/1') process.stdout.write('rust'); } catch {}" 2>/dev/null || true)"
if [ "$diary_backup_front_owner" != "$diary_backup_core_owner" ]; then
  echo "web-supervisor: diary backup worker ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi

# The inference budget watch moves with paired exported/compiled markers. Refuse mixed owners.
# Root accepts legacy rollback ignoring leftover fences: like a legacy Node restart it loses
# the in-memory quarantine. Old releases ignore the directory; its files never gate rollback.
budget_watch_front_owner=""
grep -qx 'rust-budget-watch' <<<"$rust_features" && budget_watch_front_owner=v1
grep -qx 'rust-budget-watch-v2' <<<"$rust_features" && budget_watch_front_owner=v2
grep -qx 'rust-budget-watch-v3' <<<"$rust_features" && budget_watch_front_owner=v3
budget_watch_core_owner="$(node -e "try { const m = require('./server/rust-budget-watch.cjs'); if (m.BUDGET_WATCH_OWNER === 'noevia-budget-watch-rust/1') process.stdout.write('v1'); else if (m.BUDGET_WATCH_OWNER === 'noevia-budget-watch-rust/2') process.stdout.write('v2'); else if (m.BUDGET_WATCH_OWNER === 'noevia-budget-watch-rust/3') process.stdout.write('v3'); } catch {}" 2>/dev/null || true)"
if [ "$budget_watch_front_owner" != "$budget_watch_core_owner" ]; then
  echo "web-supervisor: budget watch ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi

# The calibration job itself (sbstndalton/noevia#2303: its state file, boot recovery and maintenance hold) is
# the front's when it lists the worker and Core exports CALIBRATION_WORKER_OWNER (Core then builds no public
# calibrator and does not recover the job at boot). A mixed pair would recover one state file twice at a joint
# restart, or never. Generation 2 (rust-calibration-worker-v2, noevia-calibration-worker-rust/2) has every load
# the job asks for decided by Core first, so a generation pairs only with itself. Neither result comes from an
# inherited environment.
calibration_worker_front_owner=""
grep -qx 'rust-calibration-worker' <<<"$rust_features" && calibration_worker_front_owner=v1
grep -qx 'rust-calibration-worker-v2' <<<"$rust_features" && calibration_worker_front_owner=v2
calibration_worker_core_owner="$(node -e "try { const m = require('./server/rust-calibration-routes.cjs'); if (m.CALIBRATION_WORKER_OWNER === 'noevia-calibration-worker-rust/1') process.stdout.write('v1'); else if (m.CALIBRATION_WORKER_OWNER === 'noevia-calibration-worker-rust/2') process.stdout.write('v2'); } catch {}" 2>/dev/null || true)"
if [ "$calibration_worker_front_owner" != "$calibration_worker_core_owner" ]; then
  echo "web-supervisor: calibration worker ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# Source job journals are a paired internal-store capability: this Node client has no local
# source journal fallback. Probe the installed client export and the actual front binary before
# either process starts. The release assembler also checks their canonical source declarations.
source_client_file="$PWD/server/project-store-client.cjs"
source_client_marker="$(node -e 'const c=require(process.argv[1]); if(c.SOURCE_JOBS_CLIENT_MARKER) process.stdout.write(c.SOURCE_JOBS_CLIENT_MARKER)' "$source_client_file" 2>/dev/null || true)"
if { grep -qE 'SOURCE_JOBS_CLIENT_MARKER|sourceJobsFor\(' "$source_client_file" 2>/dev/null \
     || grep -qF 'workspace.sourceJobs' "$PWD/server/source-jobs.cjs" 2>/dev/null; } \
   && [ "$source_client_marker" != 'noevia-source-jobs-client/1' ]; then
  echo "web-supervisor: core declares a source job store client but does not export its canonical capability" >&2
  exit 2
fi
if [ -n "$source_client_marker" ] && [ "$source_client_marker" != 'noevia-source-jobs-client/1' ]; then
  echo "web-supervisor: unknown source job client capability" >&2
  exit 2
fi
source_store_reported=""
if grep -qx 'noevia-source-jobs-store/1' <<<"$rust_features"; then source_store_reported=1; fi
if [ -n "$source_client_marker" ] && [ -z "$source_store_reported" ]; then
  echo "web-supervisor: core source job client requires noevia-source-jobs-store/1 from this noevia-server" >&2
  exit 2
fi
if [ -z "$source_client_marker" ] && [ -n "$source_store_reported" ]; then
  echo "web-supervisor: noevia-server source job store requires a paired core source job client" >&2
  exit 2
fi
# The source jobs (sbstndalton/noevia#2191 round 6): the front becomes the one owning process of the
# source-job store and Node keeps no source journal client. A Core that refuses the background starts
# and the poll (server/rust-source-jobs.cjs) needs a front that answers them (rust-source-jobs), and
# such a front needs that Core. The older pair (Node's client, the front's internal store) is checked
# above; old/old stays usable.
source_jobs_core_owner=""
source_jobs_front_owner=""
grep -qF "require('./rust-source-jobs.cjs')" "$PWD/server/index.cjs" 2>/dev/null && source_jobs_core_owner=rust
grep -qx 'rust-source-jobs' <<<"$rust_features" && source_jobs_front_owner=rust
if [ "$source_jobs_core_owner" != "$source_jobs_front_owner" ]; then
  echo "web-supervisor: source job ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# The project source operations (sbstndalton/noevia#2191 round 8): the upload, the folder sync and the folder
# import's plan run in the front, with no worker call to Node. A Core that refuses them
# (server/rust-project-source-work.cjs) and reads the front's file-operation list needs a
# front that runs them (rust-project-source-work), and such a front needs that Core. Old/old stays usable.
source_work_core_owner=""
source_work_front_owner=""
grep -qF "require('./rust-project-source-work.cjs')" "$PWD/server/index.cjs" 2>/dev/null && source_work_core_owner=rust
grep -qx 'rust-project-source-work' <<<"$rust_features" && source_work_front_owner=rust
if [ "$source_work_core_owner" != "$source_work_front_owner" ]; then
  echo "web-supervisor: project source operations ownership mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# In that generation Core keeps no worker path: a Core that refuses the source operations but still ships the
# worker call (its registry, folder import, PDF reduction or the worker header) would run them a second time.
if [ "$source_work_core_owner" = rust ]; then
  for worker_file in source-work.cjs folder-import.cjs pdf-reduce.cjs; do
    if [ -e "$PWD/server/$worker_file" ]; then
      echo "web-supervisor: project source operations ownership mismatch between noevia-server and noevia-core (Core still carries server/$worker_file); update the paired image" >&2
      exit 2
    fi
  done
  if grep -qiF 'x-noevia-source-work' "$PWD/server/routes/projects.cjs" "$PWD/server/index.cjs" 2>/dev/null; then
    echo "web-supervisor: project source operations ownership mismatch between noevia-server and noevia-core (Core still answers the worker call); update the paired image" >&2
    exit 2
  fi
fi
# The large-document lock (sbstndalton/noevia#2191 round 7, #697): a core whose large-document-lock.cjs
# also takes the host-wide lock file (large-document-file-lock.cjs) needs a front that takes it too
# (rust-large-document-host-lock), and the reverse; otherwise the two could each hold a document over
# 25 MiB at once. Old/old stays usable.
large_lock_core_owner=""
large_lock_front_owner=""
grep -qF "require('./large-document-file-lock.cjs')" "$PWD/server/large-document-lock.cjs" 2>/dev/null && large_lock_core_owner=host
grep -qx 'rust-large-document-host-lock' <<<"$rust_features" && large_lock_front_owner=host
if [ "$large_lock_core_owner" != "$large_lock_front_owner" ]; then
  echo "web-supervisor: large-document lock mismatch between noevia-server and noevia-core; update the paired image" >&2
  exit 2
fi
# #2027: Node's legacy workspace prologue delegates only to the actual selected front
# when that binary advertises the filesystem-only helper. Never inherit an arbitrary path.
legacy_claim_bin=""
if grep -qx 'legacy-root-claim' <<<"$rust_features"; then
  case "$bin" in
    /*) legacy_claim_bin="$bin" ;;
    *) echo "web-supervisor: legacy-root-claim requires an absolute NOEVIA_SERVER_BIN" >&2; exit 2 ;;
  esac
fi
port="${UI_PORT:-8021}"
if ! [[ "$port" =~ ^[0-9]{1,5}$ ]] || [ "$port" -lt 1 ] || [ "$port" -gt 64535 ]; then
  echo "web-supervisor: UI_PORT '$port' leaves no room for the legacy port UI_PORT+1000" >&2
  exit 2
fi
port=$((10#$port)) # decimal, as the check read it: a leading zero is not octal (#2690); 1 to 5 digits, so
# a long number never reaches the test or the arithmetic (#3512)
legacy=$((port + 1000))

# The project store (sbstndalton/noevia#1264): permanent. Node writes projects.json and
# free-chats.json only through the front's loopback store and refuses to start without it, so it is
# always set up: at UI_PORT+2000, with a secret made here for this start and handed to both
# processes (never taken from the environment). The front lists project-store (FRONT_ROUTE_FEATURES).
store_port=$((port + 2000))
if [ "$store_port" -gt 65535 ]; then
  echo "web-supervisor: UI_PORT '$port' leaves no room for the project store port UI_PORT+2000" >&2
  exit 2
fi
# (The secret itself is made just before the two pipes are opened, below.)

# The start id (sbstndalton/noevia#1071): one random id per container start, made here and handed
# to both processes (never taken from the environment). Node writes it into a running reply's
# partial file (core chat-partial.cjs `running: { start }`), so the front can tell a reply still
# running in this start from one a crash or restart cut off; a front that reads it (--features
# start-id) refuses to start beside Node without it.
start_id="$(od -An -tx1 -N16 /dev/urandom | tr -d ' \n')"
if ! [[ "$start_id" =~ ^[0-9a-f]{32}$ ]]; then
  echo "web-supervisor: could not make the start id" >&2
  exit 2
fi

# sbstndalton/noevia#4174: Code spawn mode (CODE_HARNESS_COMMAND without CODE_HARNESS_ENDPOINT)
# runs the coding agent inside the web container alongside the store secret. Prefer socket mode
# (CODE_HARNESS_ENDPOINT) in production and refuse spawn mode unless explicitly opted in.
case "${NOEVIA_ALLOW_UNSAFE_CODE_SPAWN-}" in
  ''|0) allow_unsafe_code_spawn=0 ;;
  1) allow_unsafe_code_spawn=1 ;;
  *)
    echo "web-supervisor: NOEVIA_ALLOW_UNSAFE_CODE_SPAWN must be unset, empty, 0 or 1; refusing to start" >&2
    exit 2
    ;;
esac
if [[ "${CODE_HARNESS_COMMAND:-}" =~ [^[:space:]] ]] && ! [[ "${CODE_HARNESS_ENDPOINT:-}" =~ [^[:space:]] ]]; then
  if [ "$allow_unsafe_code_spawn" = 1 ]; then
    echo "web-supervisor: WARNING: NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1 allows Code spawn mode (CODE_HARNESS_COMMAND) inside the web container; use CODE_HARNESS_ENDPOINT (socket mode) in production" >&2
  else
    echo "web-supervisor: CODE_HARNESS_COMMAND without CODE_HARNESS_ENDPOINT runs Code mode in spawn mode inside the web container alongside the store secret; configure CODE_HARNESS_ENDPOINT (socket mode) for production, or set NOEVIA_ALLOW_UNSAFE_CODE_SPAWN=1 for local development only" >&2
    exit 2
  fi
fi

# A native sharing pair binds DAV in the front using the original environment.
# Only rollback pairs with the old listener need Node on UI_HOST; the native
# pair keeps the legacy listener loopback-only even with sharing configured.
node_host="127.0.0.1"
if [ "$dav_listener_core" != v1 ] && [ -n "${COWORK_DAV_PORT:-}" ] && [ "${COWORK_DAV_PORT}" != 0 ]; then
  node_host="${UI_HOST:-0.0.0.0}"
  echo "web-supervisor: COWORK_DAV_PORT is set; Node's legacy port $legacy listens on $node_host, not loopback only" >&2
fi

# Serialize coherent pair lifetimes, including rollback to an older Core. Keep
# the fd inherited by both children: a replacement cannot start before both exit.
# Never unlink this inode, including after an unclean shutdown.
pair_data="${UI_DATA_DIR:-$PWD/server/ui-data}"
mkdir -p "$pair_data" || exit 2
exec 9>"$pair_data/embedding-pair.lock" || exit 2
if ! flock -n 9; then
  echo "web-supervisor: previous Core/front pair is not quiescent" >&2
  exit 2
fi

node_pid="" front_pid="" signalled=0 stopping=0
stop() {
  [ "$stopping" = 1 ] && return 0
  stopping=1
  # Required rollback order: stop/join the native owner before stopping Core.
  # Revoking the proof cannot retract a previously admitted native batch.
  if [ -n "$front_pid" ]; then
    kill -TERM "$front_pid" 2>/dev/null || true
    # Reserve Core's 3s shutdown-hook budget inside Docker's default 10s stop.
    # Force a stuck front to exit before signalling Core; never overlap owners.
    # sbstndalton/noevia#2362: the front drains for 5 s itself, so it gets 6 s of wall time
    # (EPOCHREALTIME, microseconds; SECONDS counts whole seconds, so a +5 deadline could fire at 4 s).
    # EPOCHREALTIME formats with LC_NUMERIC's decimal separator; pin LC_ALL=C so ${EPOCHREALTIME/./} stays an integer.
    local LC_ALL=C
    local front_deadline_us=$(( ${EPOCHREALTIME/./} + 6000000 ))
    while kill -0 "$front_pid" 2>/dev/null; do
      if [ "${EPOCHREALTIME/./}" -ge "$front_deadline_us" ]; then
        echo "web-supervisor: front stop deadline reached; killing the front before stopping Core" >&2
        kill -KILL "$front_pid" 2>/dev/null || true
        break
      fi
      sleep 0.05
    done
    wait "$front_pid" 2>/dev/null || true
  fi
  [ -n "$node_pid" ] && kill -TERM "$node_pid" 2>/dev/null
  return 0
}
trap 'signalled=1; stop' TERM INT

# sbstndalton/noevia#4174: pass the per-start store secret over a private read-only kernel pipe fd
# (here-string, zero temp files on bash >= 5.1 and unlinked 0600 fd on older bash) instead of an
# environment variable, so /proc/<pid>/environ never contains it. Each child gets its own pipe as fd 7.
# sbstndalton/noevia#4204: both pipes are written up front (fd 7 for Core, fd 8 for the front) and the
# variable is unset straight after, so the supervisor holds the secret in a variable only for these few
# lines and never exports it. Each child is started with the other child's pipe closed (`8<&-` for Core;
# `7<&8 8<&-` for the front, which finds its own pipe as fd 7), and the supervisor closes both copies
# once both children are running. (bash cannot zeroize or become non-dumpable: see the note above.)
store_token="$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')"
if [ "${#store_token}" -ne 64 ]; then
  unset store_token
  echo "web-supervisor: could not make the project store secret" >&2
  exit 2
fi
open_secret_fds() {
  exec 7<<<"$store_token" && exec 8<<<"$store_token"
}
if ! open_secret_fds; then
  unset store_token
  exec 7<&- 8<&-
  echo "web-supervisor: could not prepare the project store secret fd" >&2
  exit 2
fi
unset store_token
UI_HOST="$node_host" UI_PORT="$legacy" \
  NOEVIA_FRONT_CLIENT_IP="$client_ip_confirmed" \
  NOEVIA_LEGACY_CLAIM_BIN="$legacy_claim_bin" \
  NOEVIA_PROJECT_STORE_PORT="$store_port" NOEVIA_PROJECT_STORE_TOKEN_FD=7 \
  NOEVIA_START_ID="$start_id" \
  node "${node_args[@]}" 8<&- &
node_pid=$!

NOEVIA_PROJECT_STORE_PORT="$store_port" NOEVIA_PROJECT_STORE_TOKEN_FD=7 \
  NOEVIA_START_ID="$start_id" NOEVIA_LEGACY_UPSTREAM="http://127.0.0.1:$legacy" "$bin" 7<&8 8<&- &
front_pid=$!
exec 7<&- 8<&-

# Whichever exits first (or a signal) ends the wait.
wait -n "$node_pid" "$front_pid"
code=$?
if [ "$signalled" = 0 ]; then
  if kill -0 "$node_pid" 2>/dev/null; then which=noevia-server; else which=node; fi
  echo "web-supervisor: $which exited ($code); stopping the other" >&2
fi
stop
wait "$node_pid" 2>/dev/null
wait "$front_pid" 2>/dev/null
# docker stop: a clean exit. Anything else: non-zero, even when the process that left said 0.
[ "$signalled" = 1 ] && exit 0
[ "$code" = 0 ] && code=1
exit "$code"
