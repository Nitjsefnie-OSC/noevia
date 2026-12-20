#!/bin/bash
# rollback-web.sh <backup-dir> [--drop-unsupported] : rolls the web release back to the previous version. Runs ON THE
# SERVER as root from the release kit directory (kit.conf beside it; see README.md). Replaces the per-release
# release-prep/<id>/rollback-web.sh. Recreates ONLY web on the old image; never touches SQLite, egress, the published
# key (current.key) or the issuer state.
#
# .env (#2633): only the keys the release changed (RELEASE_KEYS in kit.conf, default COWORK_VERSION) go back to their
# pre-cutover values from the pre-cutover .env: <backup-dir>/.env in a backup made before noevia#3586, else (#3586:
# the backup holds no .env, only env.sha256 and release-keys.env) the SSD copy $A/config/.env.bak.before-<RELEASE_ID>,
# used only when it hashes to env.sha256 and holds the release-keys.env values. Both formats are read for good. Every other difference from that backup (a
# switch flipped or a Diary key set after the cutover) is KEPT and its key name printed, never a value. With no other
# difference the result is byte-identical to the backup (asserted).
# Switches (#2638, #2639): every web switch (web-switches.txt) still set after that must be one the target release can
# run: the code lines of the side(s) web-switches.txt names for it (front, core or both; comments, Rust test modules,
# test files and other binaries do not count, #2686) read the key, and switch-code.txt's rows hold. Otherwise the
# rollback refuses and names the key; with --drop-unsupported it removes that key's .env line and its web override line
# in the same edit (the switch is then off on the old image: say so in LIVE-SWITCHES.md). A web override line whose .env line is gone is named as stale.
# The preflight files listed in PREFLIGHT_FILES come back from <tools/preflight>.bak.before-<RELEASE_ID>; `current` points
# at the old release. DRY=1 prints what it would change (key names only) and changes nothing.
# Refuses inside 04:00-04:30 America/New_York, while a flip, cutover or Diary step runs (shared lock), or when the live
# .env does not name the release. Resumable: once the files are committed it records that in FLIPS_DIR; if anything
# after that fails (the recreate, a check, a dropped session: HUP is ignored and the run is logged in FLIPS_DIR), the
# same command run again finds the committed files unchanged and finishes the recreate and the checks.
# #3586: the pre-rollback copies of the live .env and override go to $A/config/ on the SSD (0600), never into the backup
# folder (it holds only ciphertext and name/hash records); a resume still finds one an older run left in the backup.
# Every time it prints comes from the clock.
# #3081/#3085: with KIT_CUTOVER_PID, accepts the parent cutover.sh's held shared lock on its fd 7 without inheriting
# lock fds (fds 7/8 must be closed) and allows exactly that one cutover.sh to run. Every runtime call is bounded by
# kit_bound, and a post-commit failure prints rollback_state beside the resume instruction.
# #3094: TERM/INT stops and joins any active bounded call (kit_bound_stop) before exiting; nothing is written until the
# web service is quiescent in the daemon (lib.sh kit_quiet: KIT_QUIET_SINCE from cutover, else this run's start).
# #3095: egress identity observations require a successful docker inspect with a 64-hex id and non-zero start time on
# both sides of the operation (fail closed; two failed inspections never compare equal).
# #3415 (PB24 patches 16-18): standalone runs wait on .switch.lock (flock -w 960; DRY=1 still refuses at once), reconcile
# and verify the web allow-list on every exit via kit_fw_exit (including the already_rolled_back=yes fast path before
# printing success), remove unstarted <12hex>_<web> recreate leftovers once quiescent with bounded retries (gone only on
# No such object/container), assert only <web> remains after up, and drop cutover-added web override lines for release
# keys (RELEASE_KEYS minus COWORK_VERSION) returning to absent when the backup override did not have them.
set -euo pipefail; umask 077; trap '' HUP PIPE
HERE=$(cd -- "$(dirname -- "$0")" && pwd); . "$HERE/lib.sh"; KIT_PREFIX=rollback
B=${1:?backup dir}; DROP=0; [ "${2:-}" = --drop-unsupported ] && DROP=1; [ -z "${2:-}" ] || [ $DROP = 1 ] || { echo "rollback_error=unknown_option"; exit 64; }
kit_conf "${KIT_CONF:-$HERE/kit.conf}" || exit 1
A=${CONF_APPDATA:-/mnt/docker/appdata/cowork}; C=${CONF_COMPOSE_DIR:-/boot/config/plugins/compose.manager/projects/Cowork}
F=${CONF_FLIPS_DIR:-$A/release-prep/flips}; WEB=${CONF_WEB:-cowork-web-1}; EG=${CONF_EGRESS:-cowork-egress-rs-1}
KID=${CONF_RELEASE_ID:-}; V=${CONF_RELEASE_VERSION:-}; OV=${CONF_ROLLBACK_VERSION:-}; OID=${CONF_ROLLBACK_IMAGE:-}
[[ "$KID" =~ ^[0-9a-f]{7,40}$ && "$V" =~ ^[0-9a-f]{40}$ && "$OV" =~ ^[0-9a-f]{40}$ && "$OID" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo rollback_error=conf_release_binding; exit 64; }
RKEYS=${CONF_RELEASE_KEYS:-COWORK_VERSION}; PFILES=${CONF_PREFLIGHT_FILES-check.php,diary-models-check.sh}; TT=${CONF_TARGET_TREE:-$A/releases/$OV}
[[ ",$RKEYS," == *,COWORK_VERSION,* ]] || { echo rollback_error=release_keys_without_cowork_version; exit 64; }
ENV=$A/config/.env; PF=$A/tools/preflight; KD=$A/egress-control; BASE=$C/docker-compose.yml; OVR=$C/docker-compose.override.yml
PROJ=${CONF_PROJECT:-cowork}; FWH=${CONF_FW_HOOK:-}; QT0=$(kit_epoch); FWX=0
if [ -n "${CONF_FW_LIST_FILE:-}" ]; then FWL=(cat "$CONF_FW_LIST_FILE"); else FWL=(iptables -w -S NOEVIA_MS02_WEB); fi
# _rb_bound <seconds> <cmd...>: runs <cmd> under kit_bound; KIT_ROLLBACK_BOUND_CAP may only tighten (never raise/disable) a deadline.
_rb_bound() { local d=$1 c=${KIT_ROLLBACK_BOUND_CAP:-}; shift; [[ "$c" =~ ^[1-9][0-9]*$ ]] && [ "$c" -lt "$d" ] && d=$c; kit_bound "$d" "$@"; }
die() { echo "rollback_error=$1"; exit 1; }
# #3095: an egress observation counts only when docker inspect succeeded and printed "<64-hex id> <non-zero start time>";
# three attempts 2 s apart, else the caller fails closed (two failed inspections never compare equal).
eg_obs() {
  local o i
  for i in 1 2 3; do
    o=$(_rb_bound 15 docker inspect --format '{{.Id}} {{.State.StartedAt}}' "$EG" 2>/dev/null)       && [[ "$o" =~ ^[0-9a-f]{64}\ [0-9][0-9T:.Z+-]+$ ]] && [[ "$o" != *" 0001-01-01T00:00:00Z" ]]       && { printf '%s\n' "$o"; return 0; }
    [ "$i" = 3 ] || sleep 2
  done
  echo "egress_observation_failed container=$EG attempts=3" >&2
  return 1
}
install -d -m 0700 "$F"; exec </dev/null > >(tee -p -a "$F/rollback-web-$KID-$(kit_stamp).log") 2>&1; exec 5>&1
# Set only once fd 5 exists (an exec onto a missing fd would end the handler before its cleanup).
trap 'trap "" TERM INT; exec >&5 2>&5; set +e; kit_bound_stop; QS=$(kit_epoch); exit 143' TERM
trap 'trap "" TERM INT; exec >&5 2>&5; set +e; kit_bound_stop; QS=$(kit_epoch); exit 130' INT
echo "rollback-web $KID -> ${OV:0:7} dry=${DRY:-0} drop_unsupported=$DROP start $(kit_now)"
kit_clock rollback || exit 1
if [ -n "${KIT_CUTOVER_PID:-}" ]; then
  # Automatic rollback of a failed cutover (#3081): the cutover (this script's parent) holds the shared lock on its fd 7
  # for the whole rollback, so no flip can start between the two. Accepted only from that parent, whose script is cutover.sh.
  # #3085: this process never holds the lock (kit_bound closed fds 7/8; refused if inherited), so nothing here that outlives
  # KILL can keep the lock once the cutover has ended.
  [ "$KIT_CUTOVER_PID" = "$PPID" ] && [ "$(kit_proc_script "$PPID")" = cutover.sh ] || die cutover_parent_mismatch
  [ ! -e /proc/self/fd/7 ] && [ ! -e /proc/self/fd/8 ] || die cutover_lock_inherited
  [ /proc/$PPID/fd/7 -ef "$F/.switch.lock" ] && grep -qE '^lock:.*FLOCK +ADVISORY +WRITE ' /proc/$PPID/fdinfo/7 || die cutover_lock_not_held
  NCUT=1; echo "lock=held_by_the_cutover pid=$PPID (not inherited)"
else
  exec 8>>"$F/.switch.lock"
  if [ "${DRY:-0}" = 1 ]; then flock -n 8 || die locked_by_a_flip; else flock -w 960 8 || die locked_by_a_flip; fi
  NCUT=0
fi
[ $NCUT = 1 ] || [ "${DRY:-0}" = 1 ] || FWX=1
MARK=$F/rollback-web-$KID.committed; committed=0
after_commit() {
  local rc=$1
  [ "$committed" = 1 ] && [ "$rc" != 0 ]     && echo "rollback_error=after_commit (the files are committed, see $MARK; run the same command again: it resumes with the recreate and the checks; after a recovery by hand delete $MARK*)"     && echo "rollback_state env_COWORK_VERSION=$(env_get "$ENV" COWORK_VERSION) current=$(readlink "$A/current" || true) web_image=$(_rb_bound 10 docker inspect --format '{{.Image}}' "$WEB" 2>/dev/null || echo unknown) $(kit_now)"
  return 0
}
trap 'XRC=$?; after_commit $XRC; kit_fw_exit $XRC || XRC=$?; [ -z "${W:-}" ] || rm -rf "$W"; rm -f "${KIT_BOUND_LEFT:-}"; exit $XRC' EXIT
[ "$(kit_running cutover.sh)" = "$NCUT" ] && [ "$(kit_running cutover-diary.sh rollback-diary.sh backup-diary.sh)" = 0 ] || die release_step_running
[ "$(_rb_bound 15 docker image inspect --format '{{.Id}}' "cowork-web:$OV")" = "$OID" ] || die old_image
(cd "$B" && sha256sum -c --quiet SHA256SUMS) || die backup_checksums
[ -f "$ENV.bak.before-$KID" ] || die missing_bak
# #3586: two backup formats. Old: <B>/.env, byte-identical to the SSD .env.bak.before-<id>. New: <B>/env.sha256 (the hash
# of that .env) and <B>/release-keys.env (the RELEASE_KEYS values it held); the SSD copy is then the pre-cutover .env.
if [ -f "$B/.env" ]; then
  BFMT=env_copy; BENV=$B/.env; cmp -s "$ENV.bak.before-$KID" "$B/.env" || die env_bak_mismatch
elif [ -f "$B/env.sha256" ] && [ -f "$B/release-keys.env" ]; then
  BFMT=env_hash; BENV=$ENV.bak.before-$KID
  [ "$(sha256sum <"$BENV" | cut -c1-64)" = "$(cut -c1-64 "$B/env.sha256")" ] || die env_bak_mismatch
  while IFS= read -r l || [ -n "$l" ]; do
    [[ "$l" =~ ^([A-Z][A-Z0-9_]*)=(.*)$ ]] || die release_keys_unreadable
    [ "$(env_get "$BENV" "${BASH_REMATCH[1]}")" = "${BASH_REMATCH[2]}" ] || die "release_keys_mismatch:${BASH_REMATCH[1]}"
  done <"$B/release-keys.env"
else die backup_has_no_env_record; fi
echo "backup_format=$BFMT"
if [ "${DRY:-0}" != 1 ] && [ ! -f "$MARK" ] && [ "$NCUT" = 0 ]; then
  ar=1; for k in ${RKEYS//,/ }; do
    [ "$(env_get "$ENV" "$k")" = "$(env_get "$BENV" "$k")" ] || ar=0
    [ "$k" = COWORK_VERSION ] || [ "$(env_get "$BENV" "$k")" != - ] || [ ! -f "$B/override.yml" ] || [ "$(ovr_block "$OVR" web | grep -cxF -- "$(ovr_line "$k")" || true)" = 0 ] || [ "$(ovr_block "$B/override.yml" web | grep -cxF -- "$(ovr_line "$k")" || true)" != 0 ] || ar=0
  done
  if [ $ar = 1 ] && [ "$(env_get "$ENV" COWORK_VERSION)" = "$OV" ] && [ "$(readlink -e "$A/current")" = "$(readlink -e "$A/releases/$OV")" ] \
     && [ "$(_rb_bound 15 docker inspect --format '{{.Image}}' "$WEB" 2>/dev/null)" = "$OID" ] && [ "$(_rb_bound 15 docker inspect --format '{{.State.Health.Status}}' "$WEB" 2>/dev/null)" = healthy ] \
     && [ "$(_rb_bound 15 docker ps -a --filter "label=com.docker.compose.project=$PROJ" --filter label=com.docker.compose.service=web --format '{{.Names}}' 2>/dev/null)" = "$WEB" ]; then
    # Reconcile/verify the allow-list BEFORE the success line is printed.
    if [ "$FWX" = 1 ]; then FWX=0; kit_fwr "$FWH" "$WEB" "${FWL[@]}" || { echo "rollback_error=allow_list_not_reconciled (already rolled back, but the allow-list is not)"; exit 1; }; fi
    echo "rollback=verified already_rolled_back=yes image=${OID:7:12} (a rollback finished first; nothing rewritten) $(kit_now)"; exit 0
  fi
fi
PRE=$A/config/.env.pre-rollback-$KID; PREO=$A/config/override.pre-rollback-$KID.yml
for f in ${PFILES//,/ }; do [[ "$f" =~ ^[A-Za-z0-9_.-]+$ ]] && [ -f "$PF.bak.before-$KID/$f" ] || die "missing_pf_bak:$f"; done
# A run that committed its files and then stopped: the same command resumes when the files are still the committed ones.
RESUME=0
if [ -f "$MARK" ] && [ "$(env_get "$ENV" COWORK_VERSION)" = "$OV" ]; then
  [ "$(sed -n 1p "$MARK")" = "$(kit_digest "$ENV")" ] || die "committed_env_changed_since_the_interrupted_run (compare with $PRE (or $B/.env.pre-rollback from an older run) by hand; after a recovery by hand delete $MARK*)"
  if [ "$(sed -n 2p "$MARK")" != "$(kit_digest "$OVR")" ]; then
    # Interrupted between the two moves: the override is still the pre-rollback one; its move is finished below.
    po=$PREO; [ -f "$po" ] || po=$B/override.pre-rollback.yml
    cmp -s "$OVR" "$po" && [ -f "$MARK.ovr" ] && [ "$(kit_digest "$MARK.ovr")" = "$(sed -n 2p "$MARK")" ] \
      || die "committed_override_changed_since_the_interrupted_run (compare with $po by hand)"
    RESUME=2
  else RESUME=1; fi
  if [ "${DRY:-0}" = 1 ]; then echo "DRY: would resume the rollback committed earlier ($MARK): $([ $RESUME = 2 ] && echo "finish the override edit, ")preflight files, current, recreate and checks; nothing changed $(kit_now)"; exit 0; fi
  echo "resuming the rollback committed earlier ($MARK): $([ $RESUME = 2 ] && echo "finishing the override edit, ")recreate and checks"
fi
[ $RESUME != 0 ] || [ "$(env_get "$ENV" COWORK_VERSION)" = "$V" ] || die live_env_not_release_${V:0:7}
[ -d "$TT/rs" ] && [ -d "$TT/core/server" ] || die "target_tree_unreadable:$TT"
[ -z "$(tail -c1 "$ENV")" ] && [ -z "$(tail -c1 "$OVR")" ] || die file_without_final_newline

# #3094: before removing leftovers or making any write, wait until the web service is quiescent in the daemon
# (from KIT_QUIET_SINCE under a cutover, else this run's start).
if [ "${DRY:-0}" != 1 ]; then
  qs=$QT0; [ "$NCUT" = 1 ] && [[ "${KIT_QUIET_SINCE:-}" =~ ^[0-9]{9,11}$ ]] && [ "$KIT_QUIET_SINCE" -le "$QT0" ] && qs=$KIT_QUIET_SINCE
  kit_quiet "$PROJ" web "$qs" 180 || die forward_not_quiescent
fi
# #3415 (PB24 patch18): an interrupted Compose recreate can leave its never-started replacement (<12 hex>_<web>, state
# created) beside the named web; a later up may keep that one under the temporary name and remove the named web. Removed
# here (exact name, once quiescent, before any other write); any other extra container of the service is refused.
WL=$(_rb_bound 15 docker ps -a --no-trunc --filter "label=com.docker.compose.project=$PROJ" --filter label=com.docker.compose.service=web --format '{{.Names}} {{.State}}') || die web_service_list_failed
while read -r n s; do [ -n "$n" ] && [ "$n" != "$WEB" ] || continue
  [[ "$n" =~ ^[0-9a-f]{12}_${WEB}$ && "$s" = created ]] || die "web_service_unexpected_container:$n:$s"
  lrc=0; sa=$(_rb_bound 15 docker inspect --format '{{.State.StartedAt}}' "$n" 2>&1) || lrc=$?
  if [ $lrc != 0 ]; then
    if grep -qiE 'No such (object|container)' <<<"$sa"; then echo "leftover_already_gone=$n (listed, then removed by the interrupted recreate itself) $(kit_now)"; continue; fi
    if [ "${DRY:-0}" = 1 ]; then die "web_service_unexpected_container:$n:inspect_failed"; fi
  elif [ "$sa" != 0001-01-01T00:00:00Z ]; then die "web_service_unexpected_container:$n:$s"; fi
  if [ "${DRY:-0}" = 1 ]; then echo "DRY: would remove the unstarted recreate leftover $n"
  else
    l_checked=$([ $lrc = 0 ] && echo 1 || echo 0)
    for rmi in 1 2 3 4 5 6; do
      if [ "$l_checked" = 0 ]; then
        lrc=0; sa=$(_rb_bound 10 docker inspect --format '{{.State.StartedAt}}' "$n" 2>&1) || lrc=$?
        if [ $lrc != 0 ]; then
          grep -qiE 'No such (object|container)' <<<"$sa" && { echo "leftover_already_gone=$n (the interrupted recreate removed it itself) $(kit_now)"; break; }
          [ "$rmi" != 6 ] || die "web_service_unexpected_container:$n:inspect_failed"; sleep 3; continue
        fi
        [ "$sa" = 0001-01-01T00:00:00Z ] || die "web_service_unexpected_container:$n:$s"
        l_checked=1; [ "$rmi" != 6 ] || die "leftover_remove_failed:$n"; continue
      fi
      lrc=0; lo=$(_rb_bound 10 docker inspect --format '{{.Id}}' "$n" 2>&1) || lrc=$?
      if [ $lrc != 0 ] && grep -qiE 'No such (object|container)' <<<"$lo"; then echo "leftover_already_gone=$n (the interrupted recreate removed it itself) $(kit_now)"; break; fi
      if [ $lrc = 0 ] && _rb_bound 15 docker rm "$n" >/dev/null 2>&1; then echo "removed_unstarted_recreate_leftover=$n try=$rmi $(kit_now)"; break; fi
      [ "$rmi" != 6 ] || die "leftover_remove_failed:$n"; sleep 3
    done
  fi
done <<<"$WL"

if [ $RESUME = 0 ]; then
# ---- the new .env: the live one with the release keys put back ----
W=$(mktemp -d)
cp "$ENV" "$W/env"
for k in ${RKEYS//,/ }; do [[ "$k" =~ ^[A-Z][A-Z0-9_]*$ ]] || die release_key_unreadable; env_put "$W/env" "$k" "$(env_get "$BENV" "$k")" >"$W/env.n"; mv "$W/env.n" "$W/env"; done
later=$(env_keys_differing "$BENV" "$W/env" | tr '\n' ' ')
[ -z "$later" ] || echo "rollback_env_keeps_later_changes=[$later] (set or changed after the cutover; kept as live)"
[ -n "$later" ] || cmp -s "$W/env" "$BENV" || die env_differs_from_backup

# ---- switches the target cannot run ----
# The side(s) web-switches.txt names read the key in the target's code lines, and its switch-code.txt rows hold (lib.sh).
unsup=; stale=; pre=
cp "$OVR" "$W/ovr"
# #3415 (PB24 batch): a release key (RELEASE_KEYS, not COWORK_VERSION) that goes back to ABSENT also loses its web
# override line IF the cutover added it (a line the backup already had stays: exact restore). Absent line = nothing to do.
relo=
for k in ${RKEYS//,/ }; do [ "$k" != COWORK_VERSION ] || continue
  if [ "$(env_get "$W/env" "$k")" = - ] && [ -f "$B/override.yml" ] && [ "$(ovr_block "$W/ovr" web | grep -cxF -- "$(ovr_line "$k")" || true)" != 0 ] && [ "$(ovr_block "$B/override.yml" web | grep -cxF -- "$(ovr_line "$k")" || true)" = 0 ]; then
    ovr_drop "$W/ovr" web "$k" >"$W/ovr.n"; mv "$W/ovr.n" "$W/ovr"; relo="$relo$k "; fi
done
[ -z "$relo" ] || echo "rollback_removes_release_override_lines=[$relo]"
while read -r k _ side _ || [ -n "$k" ]; do
  case "$k" in '' | '#'*) continue ;; esac
  v=$(env_get "$W/env" "$k")
  if [ "$v" = - ] || [ -z "$v" ]; then
    [ "$(ovr_block "$W/ovr" web | grep -cxF -- "$(ovr_line "$k")" || true)" != 0 ] && stale="$stale$k "
    continue
  fi
  # noevia#3173: a key the pre-cutover .env already held with this value ran on the target before the cutover; putting the
  # pre-cutover state back cannot make it unsupported (the live 4097695 web ran NOEVIA_RUST_USAGE_WRITES=1).
  kit_reads "$TT" "$k" "${side:-}" && kit_row_holds "$TT" "$HERE/switch-code.txt" "$k" && continue
  if [ "$(env_get "$BENV" "$k")" = "$v" ]; then pre="$pre$k "; continue; fi
  unsup="$unsup$k "
  if [ $DROP = 1 ]; then env_put "$W/env" "$k" - >"$W/env.n"; mv "$W/env.n" "$W/env"; ovr_drop "$W/ovr" web "$k" >"$W/ovr.n"; mv "$W/ovr.n" "$W/ovr"; fi
done <"$HERE/web-switches.txt"
# #3208: a kept switch with a value its row does not allow is named (the new front refuses to start on it; the target front may
# read it as off). Only a warning here: a rollback must not be blocked by it. Remove the line with rollback-switch.sh.
nonstrict=$(kit_env_bad_values "$W/env" "$HERE/web-switches.txt" 2>/dev/null || true)
[ -z "$nonstrict" ] || echo "rollback_warns_non_strict_switch_values=[$nonstrict] (kept as live; not 1/empty or the row's value: remove them with rollback-switch.sh)"
[ -z "$pre" ] || echo "rollback_keeps_pre_cutover_switches=[$pre] (same value as before the cutover: the target ran with them)"
[ -z "$stale" ] || echo "stale_override_lines=[$stale] (no .env line: they resolve to empty = off; rollback-switch.sh cannot remove them, edit by hand only with the owner)"
if [ -n "$unsup" ]; then
  if [ $DROP = 1 ]; then echo "rollback_drops_unsupported_switches=[$unsup] (.env line and web override line removed: off on ${OV:0:7}; update LIVE-SWITCHES.md)"
  else die "target_cannot_run_switches=[$unsup] (the target ${OV:0:7} has no code for them: roll them back first with rollback-switch.sh, or pass --drop-unsupported)"; fi
fi
# Only the release keys and the dropped switches may differ from the live .env; the override only by the dropped lines.
for k in $(env_keys_differing "$ENV" "$W/env"); do [[ ",$RKEYS," == *",$k,"* || " $unsup" == *" $k "* ]] || die "env_edit_beyond_release_keys:$k"; done
[ "$(diff "$OVR" "$W/ovr" | grep -c '^[<>]' || true)" = "$(diff "$OVR" "$W/ovr" | grep -c '^< ' || true)" ] || die override_edit_adds_lines
if [ "${DRY:-0}" = 1 ]; then
  echo "DRY: .env keys that would change: [$(env_keys_differing "$ENV" "$W/env" | tr '\n' ' ')]; override lines removed: $(diff "$OVR" "$W/ovr" | grep -c '^< ' || true); preflight files: [${PFILES//,/ }]; current -> releases/$OV"
  echo "DRY: nothing changed, web not recreated $(kit_now)"; exit 0
fi

# ---- commit (the marker first, with the bytes about to be written, so an interrupted run can be resumed) ----
ego=$(eg_obs) || die egress_inspect_failed_before_commit
cp -p "$ENV" "$PRE"; cp -p "$OVR" "$PREO"; chmod 0600 "$PRE" "$PREO"
printf '%s\n' "$ego" >"$MARK.egress"
printf '%s\n' "$later" >"$MARK.later"; [ $DROP = 1 ] && printf '%s\n' "$unsup" >"$MARK.dropped" || : >"$MARK.dropped"; cp "$W/ovr" "$MARK.ovr"
{ kit_digest "$W/env"; kit_digest "$W/ovr"; } >"$MARK"
T=$(mktemp "$A/config/.rb.XXXXXX"); cp "$W/env" "$T"; chmod --reference="$ENV" "$T"; chown --reference="$ENV" "$T"; mv -Tf "$T" "$ENV"; committed=1
if ! cmp -s "$OVR" "$W/ovr"; then TO=$(mktemp "$C/.rb.XXXXXX"); cp "$W/ovr" "$TO"; chmod --reference="$OVR" "$TO"; chown --reference="$OVR" "$TO"; mv -Tf "$TO" "$OVR"; fi
eg_before=$(cat "$MARK.egress")
else
  committed=1; later=$(cat "$MARK.later" 2>/dev/null || true); unsup=$(cat "$MARK.dropped" 2>/dev/null || true)
  if [ $RESUME = 2 ]; then TO=$(mktemp "$C/.rb.XXXXXX"); cp "$MARK.ovr" "$TO"; chmod --reference="$OVR" "$TO"; chown --reference="$OVR" "$TO"; mv -Tf "$TO" "$OVR"; echo "override edit finished"; fi
  # The egress container may have restarted since the interruption (a host reboot): name it, and check from now on (#3095: fail closed).
  eg_before=$(eg_obs) || die egress_inspect_failed_on_resume
  [ "$eg_before" = "$(cat "$MARK.egress" 2>/dev/null)" ] || echo "NOTE: $EG restarted or changed since the interrupted run (before this resume; not by it)"
fi
for f in ${PFILES//,/ }; do cp -p "$PF.bak.before-$KID/$f" "$PF/$f"; done
ln -sfnT "$A/releases/$OV" "$A/current.new.$$"; mv -Tf "$A/current.new.$$" "$A/current"
echo "files committed $(kit_now); web up"
_rb_bound 300 bash "$PF/up.sh" --env-file "$ENV" --project-directory "$C" -f "$BASE" -f "$OVR" --profile code -- -d --no-build --pull never --no-deps --wait --wait-timeout 150 web
[ "$(_rb_bound 15 docker inspect --format '{{.Image}}' "$WEB")" = "$OID" ] || die not_old_image
[ "$(_rb_bound 15 docker ps -a --filter "label=com.docker.compose.project=$PROJ" --filter label=com.docker.compose.service=web --format '{{.Names}}')" = "$WEB" ] || die web_service_not_only_the_named_web
[ "$(_rb_bound 15 docker inspect --format '{{.State.Health.Status}}' "$WEB")" = healthy ] || die not_healthy
WS=$(_rb_bound 15 docker inspect --format '{{.State.StartedAt}}' "$WEB") && [[ "$WS" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:.]+Z$ ]] || die web_start_time_unreadable
rd=$(_rb_bound 15 docker exec "$WEB" node -e 'fetch("http://127.0.0.1:8021/api/ready",{signal:AbortSignal.timeout(5000)}).then(r=>r.text()).then(t=>console.log(t))') || rd=
grep -qF "\"version\":\"$OV\"" <<<"$rd" || die ready_version
[[ "$eg_before" =~ ^[0-9a-f]{64}\ [0-9][0-9T:.Z+-]+$ ]] && [[ "$eg_before" != *" 0001-01-01T00:00:00Z" ]] || die egress_baseline_missing
eg_now=$(eg_obs) || die egress_inspect_failed_after_up
[ "$eg_now" = "$eg_before" ] || die egress_changed
# The old image over the same key directory: its native issuer kept the state and reached the proxy (#3085: 90 s wall-clock bound).
ok=0; t0=$(kit_epoch); while [ $(( $(kit_epoch) - t0 )) -lt 90 ]; do L=$(_rb_bound 15 docker logs --since "$WS" "$WEB" 2>&1) || L=; grep -qF '"event":"egress.control_ready"' <<<"$L" && { ok=1; break; }; sleep 2; done; [ $ok = 1 ] || die old_image_no_control_ready
[ "$(stat -c '%u:%g:%a:%h:%F' "$KD/current.key")" = "$(stat -c '%u:%g' "$KD"):440:1:regular file" ] || die key_shape_after_old_image
[ -d "$KD/issuer" ] && [ -f "$KD/issuer/code-egress-issuer.json" ] || die issuer_state_missing
OL=$(_rb_bound 30 docker logs --since "$WS" "$WEB" 2>&1) || OL=
[ "$(grep -F '"event":"egress.issuer_started"' <<<"$OL" | grep -c '"key":"kept"')" = 1 ] || die old_issuer_not_kept
[ "$(grep -cE '"event":"egress\.(issuer_unavailable|key_superseded|control_rekey_refused|control_rekeyed)"' <<<"$OL" || true)" = 0 ] || die old_issuer_refusal_or_rekey
if [ -s "$B/key-before.sha256" ]; then [ "$(sha256sum "$KD/current.key" | cut -d' ' -f1)" = "$(cat "$B/key-before.sha256")" ] || die key_changed; fi
dropped=$(cat "$MARK.dropped" 2>/dev/null || true)
kept=$(for k in $later; do [[ " $dropped" == *" $k "* ]] || printf '%s ' "$k"; done)
# #3415 (PB24 patch17): standalone, the allow-list holds the running old web BEFORE the marker goes and success is printed.
if [ "$FWX" = 1 ]; then kit_fwr "$FWH" "$WEB" "${FWL[@]}" || { FWX=0; die "allow_list_not_reconciled (the old web runs; the allow-list does not hold its addresses: fix that, then run the same command again)"; }; FWX=0; fi
committed=0; rm -f "$MARK" "$MARK.later" "$MARK.dropped" "$MARK.egress" "$MARK.ovr"
echo "rollback=verified image=${OID:7:12} egress_untouched=$EG old_control_ready=yes issuer=kept sqlite_restore=not_performed kept_later_keys=[$kept] dropped_switches=[$(echo $dropped)${dropped:+ }] $(kit_now)"
