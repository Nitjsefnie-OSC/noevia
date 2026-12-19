#!/bin/bash
# check-code-worktree-helper.sh [--expected-uid <uid>] [--expected-gid <gid>] <container> (#4317):
# Read-only release-kit check verifying the sealed `code-worktree-helper` sidecar:
#   1. Config.User must be exact `0:<expected_gid>` (default `0:10001`).
#   2. Config.Env must set WORKTREE_HELPER_PEER_UID=<expected_uid> (default `10001`).
#   3. HostConfig.NetworkMode must be `none`.
#   4. HostConfig.ReadonlyRootfs must be `true`.
#   5. HostConfig.CapDrop must contain exact `ALL`.
#   6. HostConfig.CapAdd must be EXACTLY `{CHOWN, DAC_OVERRIDE, FOWNER}`.
#   7. HostConfig.SecurityOpt must include `no-new-privileges` (or `:true`/`=true`) and MUST NOT
#      include any `no-new-privileges:false`/`=false` override.
#   8. HostConfig.PortBindings must be empty (no published ports).
#   9. Mounts allowlist with type checks:
#      - `/workspaces` (type `volume`)
#      - `/run/code-worktree-helper` (type `volume`)
#      - `/run/code-worktree-helper-secrets/token` (type `bind`, RW=false)
#      - optional `/tmp` tmpfs
#      Explicitly rejects `docker.sock`, `diary`, `noevia-diary`, `noevia_diary`, `diary_ro`,
#      `diary-reader`, `state/diary`, `backup-src/diary`, `ui-data`, `/state/`, `offsite`, `.env`.
#  10. `/proc/1/status` inside the container must show CapEff=CapPrm=CapBnd=000000000000000b,
#      CapAmb=0000000000000000, and NoNewPrivs: 1.
# Exit 0 on pass, 1 on check failure, 64 on usage error. Never prints secrets.
set -euo pipefail

expected_uid="${NOEVIA_WEB_UID:-10001}"
expected_gid="${NOEVIA_WEB_GID:-10001}"
while [ $# -gt 0 ]; do
  case "$1" in
    --expected-uid) [ $# -ge 2 ] || { echo "helper_check_error=usage" >&2; exit 64; }; expected_uid=$2; shift 2 ;;
    --expected-gid) [ $# -ge 2 ] || { echo "helper_check_error=usage" >&2; exit 64; }; expected_gid=$2; shift 2 ;;
    --) shift; break ;;
    -*) echo "helper_check_error=usage" >&2; exit 64 ;;
    *) break ;;
  esac
done

container="${1:-}"
[ -n "$container" ] && [ $# -eq 1 ] || { echo "helper_check_error=usage" >&2; exit 64; }
if [[ ! "$expected_uid" =~ ^[1-9][0-9]*$ ]]; then
  echo "helper_check_error=invalid_expected_uid:$expected_uid" >&2
  exit 64
fi
if [[ ! "$expected_gid" =~ ^[1-9][0-9]*$ ]]; then
  echo "helper_check_error=invalid_expected_gid:$expected_gid" >&2
  exit 64
fi

fail() {
  echo "helper_check_fail=$1" >&2
  exit 1
}

ctr_user="$(docker inspect --format '{{.Config.User}}' "$container" 2>/dev/null)" || fail inspect_failed
ctr_user="${ctr_user%$'\r'}"
[ "$ctr_user" = "0:${expected_gid}" ] || fail "user_mismatch:${ctr_user}:expected_0_${expected_gid}"

ctr_env="$(docker inspect --format '{{range .Config.Env}}{{.}}{{"\n"}}{{end}}' "$container" 2>/dev/null)" || fail inspect_failed
peer_uid_ok=0
peer_uid_seen=""
while IFS= read -r entry; do
  entry="${entry%$'\r'}"
  case "$entry" in
    WORKTREE_HELPER_PEER_UID=*)
      peer_uid_seen="${entry#WORKTREE_HELPER_PEER_UID=}"
      if [ "$peer_uid_seen" = "$expected_uid" ]; then
        peer_uid_ok=1
      else
        fail "peer_uid_env_mismatch:${peer_uid_seen}:expected_${expected_uid}"
      fi ;;
  esac
done <<<"$ctr_env"
[ "$peer_uid_ok" = 1 ] || fail "peer_uid_env_missing"

net_mode="$(docker inspect --format '{{.HostConfig.NetworkMode}}' "$container" 2>/dev/null)" || fail inspect_failed
net_mode="${net_mode%$'\r'}"
[ "$net_mode" = "none" ] || fail "network_mode:${net_mode}"

ro_root="$(docker inspect --format '{{.HostConfig.ReadonlyRootfs}}' "$container" 2>/dev/null)" || fail inspect_failed
ro_root="${ro_root%$'\r'}"
[ "$ro_root" = "true" ] || fail "readonly_rootfs:${ro_root}"

cap_drop="$(docker inspect --format '{{range .HostConfig.CapDrop}}{{.}} {{end}}' "$container" 2>/dev/null)" || fail inspect_failed
cap_drop_ok=0
for c in $cap_drop; do
  if [ "$c" = "ALL" ] || [ "$c" = "all" ]; then cap_drop_ok=1; fi
done
[ "$cap_drop_ok" = 1 ] || fail "cap_drop_missing_ALL"

cap_add="$(docker inspect --format '{{range .HostConfig.CapAdd}}{{.}} {{end}}' "$container" 2>/dev/null)" || fail inspect_failed
# L2 (#4325): quote expansion and uppercase BEFORE stripping CAP_ prefix.
norm_caps="$(printf '%s\n' "$cap_add" | tr '[:space:]' '\n' | sed '/^$/d' | tr '[:lower:]' '[:upper:]' | sed 's/^CAP_//' | sort -u | tr '\n' ' ')"
[ "$norm_caps" = "CHOWN DAC_OVERRIDE FOWNER " ] || fail "cap_add_unexpected:${norm_caps% }"

sec_opt="$(docker inspect --format '{{range .HostConfig.SecurityOpt}}{{.}} {{end}}' "$container" 2>/dev/null)" || fail inspect_failed
nnp_ok=0
for s in $sec_opt; do
  case "$s" in
    no-new-privileges:false|no-new-privileges=false) fail "security_opt_disables_no_new_privileges" ;;
    no-new-privileges|no-new-privileges:true|no-new-privileges=true) nnp_ok=1 ;;
  esac
done
[ "$nnp_ok" = 1 ] || fail "security_opt_missing_no_new_privileges"

ports="$(docker inspect --format '{{range $k,$v := .HostConfig.PortBindings}}{{$k}} {{end}}' "$container" 2>/dev/null)" || fail inspect_failed
ports="${ports%$'\r'}"
[ -z "$(printf '%s' "$ports" | tr -d '[:space:]')" ] || fail "published_ports_forbidden"

mounts="$(docker inspect --format '{{range .Mounts}}{{.Type}}|{{.Destination}}|{{.RW}}|{{.Source}}{{"\n"}}{{end}}' "$container" 2>/dev/null)" || fail inspect_failed
saw_ws=0
saw_sock=0
saw_tok=0
while IFS='|' read -r mtype dst rw src; do
  [ -n "${dst:-}" ] || continue
  mtype="${mtype%$'\r'}"; dst="${dst%$'\r'}"; rw="${rw%$'\r'}"; src="${src%$'\r'}"
  low_src="$(printf '%s' "$src" | tr '[:upper:]' '[:lower:]')"
  case "$low_src" in
    *docker.sock*|*noevia-diary*|*noevia_diary*|*diary_ro*|*diary-reader*|*/state/diary*|*/backup-src/diary*|*/diary*|*ui-data*|*/state/*|*offsite*|*.env*)
      fail "forbidden_mount_source:${dst}" ;;
  esac
  case "$dst" in
    /workspaces)
      [ "$mtype" = "volume" ] || fail "mount_type_not_volume:${dst}:${mtype}"
      saw_ws=1 ;;
    /run/code-worktree-helper)
      [ "$mtype" = "volume" ] || fail "mount_type_not_volume:${dst}:${mtype}"
      saw_sock=1 ;;
    /run/code-worktree-helper-secrets/token)
      [ "$mtype" = "bind" ] || fail "mount_type_not_bind:${dst}:${mtype}"
      [ "$rw" = "false" ] || fail "token_mount_writable"
      saw_tok=1 ;;
    /tmp) ;;
    *) fail "unexpected_mount_dest:${dst}" ;;
  esac
done <<<"$mounts"
[ "$saw_ws" = 1 ] || fail "missing_mount:/workspaces"
[ "$saw_sock" = 1 ] || fail "missing_mount:/run/code-worktree-helper"
[ "$saw_tok" = 1 ] || fail "missing_mount:/run/code-worktree-helper-secrets/token"

proc1="$(docker exec "$container" cat /proc/1/status 2>/dev/null)" || fail proc1_read_failed
get_field() {
  printf '%s\n' "$proc1" | awk -v k="$1:" '$1 == k { print $2; exit }' | tr -d '\r'
}
eff="$(get_field CapEff)"
prm="$(get_field CapPrm)"
bnd="$(get_field CapBnd)"
amb="$(get_field CapAmb)"
nnp="$(get_field NoNewPrivs)"
if [ "$eff" != "000000000000000b" ] || [ "$prm" != "000000000000000b" ] \
  || [ "$bnd" != "000000000000000b" ] || [ "$amb" != "0000000000000000" ] \
  || [ "$nnp" != "1" ]; then
  fail "proc1_caps:eff=${eff}:prm=${prm}:bnd=${bnd}:amb=${amb}:nnp=${nnp}"
fi

echo "code_worktree_helper_check=ok user=0:${expected_gid} peer_uid=${expected_uid} caps=0x0b network=none readonly=true"
