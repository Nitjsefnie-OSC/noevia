#!/usr/bin/env bash
# memcap: run a command under a hard memory cap, so one runaway test cannot starve the whole build host.
#
# Usage: memcap [--max SIZE] [--] <command...>
#   SIZE: PCRUN_MEM_MAX from the environment, default 12G (K/M/G/T suffix, bytes without one).
#   PCRUN_ID: optional run identifier; sets --unit=pcrun-$PCRUN_ID on the systemd scope so journalctl OOM checks match.
#   Set PCRUN_MEM_MAX=0 (or "off") only for a job that legitimately needs more and say why in the job's brief.
#
# Mode 1 (preferred): a transient systemd user scope with MemoryMax=SIZE and MemorySwapMax=0 (cgroup v2). The kernel
#   OOM-kills inside the scope when the cap is hit; the rest of the host never notices. Needs the user manager (a user
#   session) and the memory controller; the script probes both first.
# Mode 2 (fallback, user manager or controller missing): `prlimit --as` = SIZE * PCRUN_VMEM_FACTOR (default 4) of
#   ADDRESS SPACE, because RSS cannot be limited without a cgroup. Looser: it stops runaway allocation, not resident
#   growth below the factor.
# The command is exec'd, so its pid (and process group, which pcrun's stop logic signals) are unchanged. Exit status
# is the command's; a cap kill is 137 (SIGKILL). One line on stderr says which mode is active.
set -uo pipefail

size=${PCRUN_MEM_MAX:-12G}
while [ $# -gt 0 ]; do
  case "$1" in
    --max) [ $# -ge 2 ] || { echo "memcap: --max needs a size" >&2; exit 2; }; size=$2; shift 2 ;;
    --) shift; break ;;
    -h|--help) sed -n '2,16p' "$0"; exit 0 ;;
    *) break ;;
  esac
done
[ $# -gt 0 ] || { echo "memcap: no command given" >&2; exit 2; }

case "$size" in 0|off|none|OFF) echo "memcap: cap disabled (PCRUN_MEM_MAX=$size)" >&2; exec "$@" ;; esac
[[ "$size" =~ ^[0-9]+[KMGTkmgt]?$ ]] || { echo "memcap: bad size '$size' (use e.g. 12G, 4096M)" >&2; exit 2; }

to_bytes() { # 12G -> bytes
  local n=${1%[KMGTkmgt]} u=${1: -1}
  case "$u" in K|k) echo $((n*1024)) ;; M|m) echo $((n*1024*1024)) ;; G|g) echo $((n*1024*1024*1024)) ;; T|t) echo $((n*1024*1024*1024*1024)) ;; *) echo "$1" ;; esac
}
bytes=$(to_bytes "$size")

# A non-interactive ssh has no user-session variables; point at the user manager if its socket exists.
uid=$(id -u)
: "${XDG_RUNTIME_DIR:=/run/user/$uid}"; export XDG_RUNTIME_DIR
if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ] && [ -S "$XDG_RUNTIME_DIR/bus" ]; then
  export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
fi

unit_args=()
unit_name=""
if [ -n "${PCRUN_ID:-}" ]; then
  [[ "$PCRUN_ID" =~ ^[A-Za-z0-9._-]+$ ]] || { echo "memcap: bad PCRUN_ID '$PCRUN_ID' (use letters, digits, '.', '_', or '-')" >&2; exit 2; }
  stripped_id="${PCRUN_ID%.scope}"
  [ -n "$stripped_id" ] || { echo "memcap: bad PCRUN_ID '$PCRUN_ID' (use letters, digits, '.', '_', or '-')" >&2; exit 2; }
  unit_name="pcrun-${stripped_id}"
  unit_args=(--unit="$unit_name")
fi

if [ "${MEMCAP_FORCE_FALLBACK:-0}" != 1 ] && command -v systemd-run >/dev/null 2>&1 \
   && timeout 10 systemd-run --user --scope --quiet -p "MemoryMax=$bytes" -p MemorySwapMax=0 true >/dev/null 2>&1; then
  if [ -n "$unit_name" ]; then
    echo "memcap: MemoryMax=$size MemorySwapMax=0 (systemd user scope ${unit_name}.scope)" >&2
  else
    echo "memcap: MemoryMax=$size MemorySwapMax=0 (systemd user scope)" >&2
  fi
  exec systemd-run --user --scope --quiet --collect ${unit_args[@]+"${unit_args[@]}"} -p "MemoryMax=$bytes" -p MemorySwapMax=0 -- "$@"
fi

factor=${PCRUN_VMEM_FACTOR:-4}
[[ "$factor" =~ ^[0-9]+$ ]] || factor=4
vm=$((bytes * factor))
if command -v prlimit >/dev/null 2>&1; then
  echo "memcap: FALLBACK address-space limit $((vm/1024/1024)) MiB (= $size x $factor; no systemd user scope available)" >&2
  exec prlimit --as="$vm" -- "$@"
fi
echo "memcap: FALLBACK ulimit -v $((vm/1024)) KiB (no systemd user scope, no prlimit)" >&2
ulimit -v "$((vm/1024))" && exec "$@"
echo "memcap: could not apply any memory limit; refusing to run uncapped (set PCRUN_MEM_MAX=0 to opt out)" >&2
exit 2
