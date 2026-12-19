#!/usr/bin/env bash
# Alert when a Noevia container restarts or is replaced outside a known deploy.
# Compares Id, State.StartedAt, RestartCount and Config.Image of every container
# whose name starts with the prefix against a line-based TSV state file.
#   sidecar-restart-alert.sh [--ack] [--dry-run] [--strict] [--prefix P] [--state FILE]
#                            [--oneshot NAME]... [--oneshot-max N]
# --oneshot NAME: containers whose name contains NAME restart by design after every run (default
# "code-verify"; env NOEVIA_ONESHOT_SERVICES is a comma list). A restart of one with the same
# container and image, exit code 0 and at most N (default 10) restarts since the last run is expected
# and silent; a non-zero exit, a replaced container/image or a burst above N still alerts (crash loop).
# --ack rewrites state without alerting (run right after an intentional deploy).
# --prefix P: only containers named P*; state lines of another prefix (after a change of P) are dropped,
# never reported as gone (#2915). Counters and N are decimal: a leading zero is not octal (#2915).
# Remote services (#1843): with NOEVIA_REMOTE_SERVICES set (decision, sensitivity, embedding, reranker on
# another Inference machine) each is health-probed through remote-services.sh (see that file for the
# NOEVIA_REMOTE_<ROLE>_HEALTH_URL and optional _AUTH_FILE variables; LAN/Tailscale only, bounded). A service
# that fails NOEVIA_REMOTE_FAIL_THRESHOLD (default 2) consecutive runs alerts once; its recovery sends one
# notice. State: "<state file>.remote". No web admin credential is used or needed. Unset: nothing runs.
# Exit status: 0 ok, 2 docker failure or invalid/unmatched --prefix (#3530), 64 usage error. Notify failures leave the
# old state line in place so the next run retries the alert.
set -uo pipefail

prefix="cowork-"
state="/mnt/docker/appdata/cowork/state/sidecar-restart-alert.tsv"
ack=false
dry_run=false
strict=false
oneshot_max=10
oneshot_names=()
IFS=',' read -r -a oneshot_names <<< "${NOEVIA_ONESHOT_SERVICES-code-verify}"

usage() { sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; }

# dec N: N as a decimal number (a leading zero is not octal), or empty when N is not 1 to 18 digits (#2915).
dec() { [[ "$1" =~ ^[0-9]{1,18}$ ]] && printf '%s' "$((10#$1))"; }
# tsv_split LINE: its tab-separated fields into the array F. Not `IFS=$'\t' read`: a tab is IFS whitespace, so an
# empty field there would merge with the next separator and move every later field one place left (#2915).
tsv_split() {
  local rest="$1" sep=$'\t'
  F=()
  while [[ "$rest" == *"$sep"* ]]; do F+=("${rest%%"$sep"*}"); rest="${rest#*"$sep"}"; done
  F+=("$rest")
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --ack) ack=true ;;
    --dry-run) dry_run=true ;;
    --strict) strict=true ;;
    --prefix) [[ $# -ge 2 ]] || { usage >&2; exit 64; }; prefix="$2"; shift ;;
    --oneshot) [[ $# -ge 2 ]] || { usage >&2; exit 64; }; oneshot_names+=("$2"); shift ;;
    --oneshot-max) [[ $# -ge 2 ]] && oneshot_max="$(dec "$2")" && [[ -n "$oneshot_max" ]] || { usage >&2; exit 64; }; shift ;;
    --prefix=*) prefix="${1#*=}" ;;
    --state) [[ $# -ge 2 ]] || { usage >&2; exit 64; }; state="$2"; shift ;;
    --state=*) state="${1#*=}" ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown option: $1" >&2; usage >&2; exit 64 ;;
  esac
  shift
done

if [[ -z "$prefix" || ! "$prefix" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]*$ ]]; then
  echo "error: invalid --prefix '$prefix' (must be non-empty and match [A-Za-z0-9][A-Za-z0-9_.-]*)" >&2
  exit 2
fi

if command -v notify >/dev/null 2>&1; then
  notify_bin="notify"
else
  notify_bin="/usr/local/emhttp/webGui/scripts/notify"
fi

send() { # level subject description
  if [[ "$dry_run" == true ]]; then
    printf '[dry-run] notify -e Noevia -i %s -s %s\n%s\n\n' "$1" "$2" "$3"
    return 0
  fi
  "$notify_bin" -e "Noevia" -s "$2" -d "$3" -i "$1" >/dev/null
}

# --- remote services (#1843): inert unless NOEVIA_REMOTE_SERVICES is set ---------------------------
here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
remote_check() {
  [[ -n "${NOEVIA_REMOTE_SERVICES-}" || -n "${NOEVIA_REMOTE_ENV_FILE-}" ]] || return 0
  local lib="" c
  for c in "${REMOTE_SERVICES_SCRIPT-}" "$here/remote-services.sh" "$here/preflight/../remote-services.sh"; do
    if [[ -n "$c" && -f "$c" ]]; then lib="$c"; break; fi
  done
  if [[ -z "$lib" ]]; then echo "warning: NOEVIA_REMOTE_SERVICES set but remote-services.sh not found next to this script" >&2; return 0; fi
  # shellcheck source=remote-services.sh
  source "$lib"
  remote_load_env
  [[ -n "${NOEVIA_REMOTE_SERVICES-}" ]] || return 0
  local threshold="${NOEVIA_REMOTE_FAIL_THRESHOLD-2}"
  [[ "$threshold" =~ ^[1-9][0-9]*$ ]] || threshold=2
  local rstate="$state.remote" t=$'\t' old="" new="" svc res st detail line pstate pfails palerted fails alerted machine
  local legacy legacy_line
  [[ -f "$rstate" ]] && old="$(cat "$rstate")"
  while IFS= read -r svc; do
    [[ -n "$svc" ]] || continue
    res="$(remote_probe "$svc")"; st="${res%%|*}"; detail="${res#*|}"
    machine="$(remote_machine "$svc")"
    pfails=0; palerted=0; line=""; legacy_line=""
    legacy="$(remote_legacy_name "$svc")"
    local l
    # #1980: a state file written before the role names keys the line by the earlier name; carry it over once.
    while IFS= read -r l; do
      [[ "${l%%"$t"*}" == "$svc" ]] && line="$l"
      [[ -n "$legacy" && "${l%%"$t"*}" == "$legacy" ]] && legacy_line="$l"
    done <<< "$old"
    [[ -n "$line" ]] || line="$legacy_line"
    if [[ -n "$line" ]]; then tsv_split "$line"; pstate="${F[1]-}"; pfails="${F[2]-}"; palerted="${F[3]-}"; fi
    pfails="$(dec "$pfails")"; [[ -n "$pfails" ]] || pfails=0
    [[ "$palerted" == 1 ]] || palerted=0
    case "$st" in
      healthy|unconfigured)
        fails=0; alerted=0
        if [[ "$palerted" == 1 && "$st" == healthy ]]; then
          send normal "$svc recovered on $machine" "Remote service $svc on machine $machine answers its health check again ($detail)." \
            || { fails=$pfails; alerted=1; }
        fi ;;
      *)
        fails=$((pfails + 1)); alerted=$palerted
        if [[ "$fails" -ge "$threshold" && "$palerted" != 1 && ( "$ack" != true && "$first_run_remote" != true ) ]]; then
          send alert "$svc down on $machine" "Remote service $svc on machine $machine is $st ($detail) after $fails consecutive checks." && alerted=1
        elif [[ "$fails" -ge "$threshold" && ( "$ack" == true || "$first_run_remote" == true ) ]]; then
          alerted=1 # baseline or acknowledged: already down now, recovery will still be reported
        fi ;;
    esac
    new+="${svc}${t}${st}${t}${fails}${t}${alerted}"$'\n'
  done < <(remote_services)
  if [[ "$dry_run" == true ]]; then return 0; fi
  mkdir -p "$(dirname "$rstate")" || return 0
  printf '%s' "$new" > "$rstate.tmp.$$" && mv -f "$rstate.tmp.$$" "$rstate"
  return 0
}
first_run_remote=false
[[ ( -n "${NOEVIA_REMOTE_SERVICES-}" || -n "${NOEVIA_REMOTE_ENV_FILE-}" ) && ! -f "$state.remote" ]] && first_run_remote=true

names="$(docker ps -a --format '{{.Names}}')" || { echo "docker ps failed" >&2; remote_check; exit 2; }

tab=$'\t'
current=""
while IFS= read -r name; do
  [[ -n "$name" && "$name" == "$prefix"* ]] || continue
  line="$(docker inspect --format "{{.Name}}${tab}{{.Id}}${tab}{{.State.StartedAt}}${tab}{{.RestartCount}}${tab}{{.Config.Image}}${tab}{{.State.ExitCode}}${tab}{{.State.Status}}" "$name")" \
    || { echo "docker inspect $name failed" >&2; exit 2; }
  current+="${line#/}"$'\n'
done <<< "$names"
current="$(printf '%s' "$current" | sort)"

old=""
[[ -f "$state" ]] && old="$(cat "$state")"
first_run=false
[[ -f "$state" ]] || first_run=true

# #3530: refuse a --prefix that matches no live container and no existing state entry
# when the state file already tracks other containers (likely a typo in --prefix).
if [[ -z "$current" && -n "$old" ]]; then
  old_has_prefix=false
  while IFS= read -r l; do
    [[ -n "$l" ]] || continue
    if [[ "${l%%"$tab"*}" == "$prefix"* ]]; then
      old_has_prefix=true
      break
    fi
  done <<< "$old"
  if [[ "$old_has_prefix" == false ]]; then
    echo "error: --prefix '$prefix' matches no containers and none of the existing state entries in $state; refusing to drop old state" >&2
    exit 2
  fi
fi

lookup() { # name text -> matching line
  local n
  while IFS= read -r l; do
    n="${l%%"$tab"*}"
    [[ "$n" == "$1" ]] && { printf '%s' "$l"; return 0; }
  done <<< "$2"
  return 1
}

new_state=""
keep() { new_state+="$1"$'\n'; }

if [[ "$ack" == true || "$first_run" == true ]]; then
  [[ -n "$current" ]] && new_state="$current"$'\n'
else
  while IFS= read -r cur; do
    [[ -n "$cur" ]] || continue
    tsv_split "$cur"; name="${F[0]-}" id="${F[1]-}" started="${F[2]-}" count="${F[3]-}" image="${F[4]-}" exitcode="${F[5]-}" status="${F[6]-}"
    if ! prev="$(lookup "$name" "$old")"; then
      if [[ "$strict" == true ]]; then
        if ! send warning "$name appeared" "New container $name (image $image, started $started, status $status)."; then
          echo "notify failed for $name" >&2; continue
        fi
      else
        echo "info: new container $name ($image, started $started)" >&2
      fi
      keep "$cur"; continue
    fi
    tsv_split "$prev"; pid="${F[1]-}" pstarted="${F[2]-}" pcount="${F[3]-}" pimage="${F[4]-}" pstatus="${F[6]-}"
    # Counters as decimal numbers (empty: not a number): a hand-edited 08 is 8, never an arithmetic error (#2915).
    dcount="$(dec "$count")"; dpcount="$(dec "$pcount")"
    same_count=false
    if [[ -n "$dcount" && -n "$dpcount" ]]; then [[ "$dcount" == "$dpcount" ]] && same_count=true; else [[ "$pcount" == "$count" ]] && same_count=true; fi
    if [[ "$pid" == "$id" && "$pstarted" == "$started" && "$same_count" == true && "$pimage" == "$image" ]]; then
      # Same run: only a running -> not-running transition is news (stop/death).
      if [[ "$pstatus" == running && "$status" != running ]]; then
        logs="$(docker logs --tail 3 "$name" 2>&1 | cut -c1-200 | awk 'NR>1{printf " | "} {printf "%s", $0}')"
        if ! send alert "$name stopped" "Status running -> ${status}; exit code ${exitcode}; image ${image}; started ${started}; last log lines: ${logs}"; then
          echo "notify failed for $name; will retry next run" >&2; keep "$prev"; continue
        fi
      fi
      keep "$cur"; continue
    fi
    expected=false
    if [[ "$pid" == "$id" && "$pimage" == "$image" && "$exitcode" == 0 && -n "$dcount" && -n "$dpcount" \
          && "$dcount" -ge "$dpcount" && $((dcount - dpcount)) -le "$oneshot_max" ]]; then
      for o in ${oneshot_names[@]+"${oneshot_names[@]}"}; do
        [[ -n "$o" && "$name" == *"$o"* ]] && expected=true
      done
    fi
    if [[ "$expected" == true ]]; then keep "$cur"; continue; fi
    level=warning
    if [[ -n "$dcount" && -n "$dpcount" && "$dcount" -gt "$dpcount" ]] || [[ "$exitcode" != 0 ]]; then
      level=alert
    fi
    logs="$(docker logs --tail 3 "$name" 2>&1 | cut -c1-200 | awk 'NR>1{printf " | "} {printf "%s", $0}')"
    idnote="same container"
    [[ "$pid" != "$id" ]] && idnote="container replaced ${pid:0:12} -> ${id:0:12}"
    details="StartedAt ${pstarted} -> ${started}; ${idnote}; image ${pimage} -> ${image}; RestartCount ${pcount} -> ${count}; exit code ${exitcode}; status ${status}; last log lines: ${logs}"
    if send "$level" "$name restarted" "$details"; then
      keep "$cur"
    else
      echo "notify failed for $name; will retry next run" >&2; keep "$prev"
    fi
  done <<< "$current"
  while IFS= read -r prev; do
    [[ -n "$prev" ]] || continue
    name="${prev%%"$tab"*}"
    # #2915: a line of another prefix (the prefix changed) is not this run's container: dropped, not "gone".
    [[ "$name" == "$prefix"* ]] || continue
    lookup "$name" "$current" >/dev/null && continue
    tsv_split "$prev"; pid="${F[1]-}" pstarted="${F[2]-}" pimage="${F[4]-}"
    if ! send alert "$name gone" "Container $name (${pid:0:12}, image $pimage, started $pstarted) no longer exists."; then
      echo "notify failed for $name; will retry next run" >&2; keep "$prev"
    fi
  done <<< "$old"
fi

remote_check
if [[ "$dry_run" == true ]]; then
  exit 0 # dry-run never moves the baseline
fi
mkdir -p "$(dirname "$state")" || exit 1
tmp="$state.tmp.$$"
printf '%s' "$new_state" > "$tmp" && mv -f "$tmp" "$state"
