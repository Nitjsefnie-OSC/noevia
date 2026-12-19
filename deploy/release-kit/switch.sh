#!/bin/bash
# switch.sh KEY NEW OLD [--pair KEY2 NEW2 OLD2 ...] : one web port switch (or an atomic paired set of switches) on the
# live web unit in ONE recreate. Runs ON THE SERVER as root, from the release kit directory (deploy/release-kit/ copied
# beside its kit.conf; see README.md). Replaces the hand-made per-release flips-pb*/switch.sh and rollback-<KEY>.sh files.
#   Flip:         switch.sh NOEVIA_RUST_RETRIEVAL shadow -        (DRY=1 first, then CONFIRM_DRY=<digest> after reading it)
#   Paired flip:  switch.sh NOEVIA_RUST_CODE_RELAY 1 - --pair CODE_ENGINE_RELAY_PORT 8095 -
#   Rollback:     ROLLBACK=1 switch.sh NOEVIA_RUST_RETRIEVAL - shadow   (or rollback-switch.sh KEY [KEY2 ...])
#   Step back:    a forward run, with its DRY: switch.sh NOEVIA_RUST_RETRIEVAL shadow on
#   Capability:   switch.sh --supports-pair  (read-only, prints pair_mode=supported and exits 0)
# NEW/OLD: a value, or '-' for absent; allowed keys and values are in web-switches.txt.
# The web environment is an explicit Compose list (no env_file), so a key in .env alone never reaches the container:
# this edits exactly ONE .env line per key (temp file, same owner/mode, mv) and, only when a key goes absent<->set,
# exactly ONE line `KEY: ${KEY:-}` per key in the override's web environment (after the anchor line). Back to '-' leaves
# both files byte-identical to before the flip. Recreates web ONCE with the release's up.sh call (same image; --no-build
# --pull never --no-deps), verifies every key, and on a failed check of web after the edit puts both files back and
# recreates web again.
# Forward runs are bound to the live release (WEB_VERSION/WEB_IMAGE in kit.conf) and need a read DRY run (#2632).
# A rollback only removes switches (every NEW must be '-'): it runs on whatever image and version are live (after a web
# image rollback too, so a switch line can always be removed), also while web is not running, needs no DRY and verifies
# that the image did not change. #2807: a rollback NEVER puts its files back (they hold the switch it removes): a failed
# check after its edit prints `rollback=committed checks_failed=<reason>` (switch removed, health not confirmed) and
# exits 1. Facts about other containers (the egress, the rest of the Compose project) are read before the edit and
# compared after it; a change there is a WARN on both kinds of run, never a restore: the run then ends with
# `switch=verified_with_warnings` and exit 3 (the switch is in place; read the WARN lines). Never touches SQLite, other
# containers, the key directory or models. Prints no env value except the flipped keys' own. Every time it prints comes
# from the clock.
# No `set -E`: a failure inside a $(...) check must not run the restore in that subshell (it runs once, from the check).
set -euo pipefail; umask 077; trap '' HUP PIPE
if [ "${1:-}" = --supports-pair ]; then echo pair_mode=supported; exit 0; fi
HERE=$(cd -- "$(dirname -- "$0")" && pwd); . "$HERE/lib.sh"; KIT_PREFIX=switch
KEY=${1:?KEY}; NEW=${2:?NEW or -}; OLD=${3:?OLD or -}; shift 3; R=${ROLLBACK:-0}
KEYS=("$KEY"); NEWS=("$NEW"); OLDS=("$OLD")
while [ $# -gt 0 ]; do
  [ "$1" = --pair ] && [ $# -ge 4 ] || { echo switch_error=usage_pair; exit 64; }
  KEYS+=("$2"); NEWS+=("$3"); OLDS+=("$4"); shift 4
done
NKEYS=${#KEYS[@]}
seen_k=" "
for k in "${KEYS[@]}"; do
  case "$seen_k" in *" $k "*) echo switch_error=duplicate_key_refused; exit 64 ;; esac
  seen_k="$seen_k$k "
done
kit_conf "${KIT_CONF:-$HERE/kit.conf}" || exit 1
A=${CONF_APPDATA:-/mnt/docker/appdata/cowork}; C=${CONF_COMPOSE_DIR:-/boot/config/plugins/compose.manager/projects/Cowork}
V=${CONF_WEB_VERSION:-}; NID=${CONF_WEB_IMAGE:-}; GATE=${CONF_GATE:-}; F=${CONF_FLIPS_DIR:-$A/release-prep/flips}
WEB=${CONF_WEB:-cowork-web-1}; EG=${CONF_EGRESS:-cowork-egress-rs-1}; URL=${CONF_WEB_URL:-http://127.0.0.1:8021}; PROJ=${CONF_PROJECT:-cowork}
[[ "$V" =~ ^[0-9a-f]{40}$ && "$NID" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo switch_error=conf_release_binding; exit 64; }
[ -n "$GATE" ] && [ -f "$GATE" ] || { echo switch_error=conf_gate_missing; exit 64; }
ENV=$A/config/.env; UP=$A/tools/preflight/up.sh; KD=$A/egress-control; BASE=$C/docker-compose.yml; OVR=$C/docker-compose.override.yml
AK=${CONF_WEB_ANCHOR_KEY:-NOEVIA_RUST_STATS}; ANCHOR_RE="^      $AK: "
# #2903: the anchor key is used in a regular expression (awk, grep -E): a kit.conf value may hold '.' or '+', which would
# anchor on another line (A.B on AXB). Only a plain environment key name is accepted.
[[ "$AK" =~ ^[A-Z][A-Z0-9_]*$ ]] || { echo switch_error=conf_web_anchor_key; exit 64; }
# #3231: an unreadable .env fails closed with env_unreadable (never echoes contents).
kit_env_readable "$ENV" || { echo "switch_error=env_unreadable (the live .env cannot be read; nothing changed)"; exit 64; }
# #3200: a held switch (held-switches.txt) is never SET by a forward run; removing one stays possible (ROLLBACK=1).
if [ "$R" != 1 ]; then
  kit_held_keys "$HERE/held-switches.txt" >/dev/null || { echo switch_error=held_table_unreadable; exit 64; }
  for k in "${KEYS[@]}"; do
    ! kit_is_held "$k" "$HERE/held-switches.txt" || { echo switch_error=held_switch_refused; exit 64; }
  done
fi
valid_re() { [ "$1" = - ] || [[ "$1" =~ $2 ]]; }
# #3208: a forward run only sets a value its row allows. A rollback only removes, and must be able to remove a line whose
# value is NOT one the row allows (a typo that was refused or never read, e.g. 0 or true): its OLD is any plain token.
# #3213: a rollback label is the line's value as env_roll_old reads it (<empty>, <dash>, quotes and blanks taken off): any non-empty label.
validold_re() { valid_re "$1" "$2" || { [ "$R" = 1 ] && [ -n "$1" ]; }; }
CLINES=()
for ((i = 0; i < NKEYS; i++)); do
  k=${KEYS[$i]}; n=${NEWS[$i]}; o=${OLDS[$i]}
  # #2903: a key is a plain environment key name (it is also used in grep and awk); web-switches.txt is shape-checked only in CI.
  [[ "$k" =~ ^[A-Z][A-Z0-9_]*$ ]] || { echo switch_error=key_refused; exit 64; }
  re=$(awk -v k="$k" '$1 == k { print $2; exit }' "$HERE/web-switches.txt")
  [ -n "$re" ] || { echo switch_error=key_refused; exit 64; }
  valid_re "$n" "$re" && validold_re "$o" "$re" && [ "$n" != "$o" ] || { echo switch_error=value_refused; exit 64; }
  # A forward run never removes a key; a rollback only removes one (it skips the DRY, the 08:00-09:30Z window and the
  # release binding, so it may never set or change a value).
  if [ "$R" = 1 ]; then [ "$n" = - ] || { echo "switch_error=rollback_only_removes (to step back to a value run a forward flip with its DRY)"; exit 64; }
  else [ "$n" != - ] || { echo switch_error=removal_needs_rollback; exit 64; }; fi
  CLINES+=("$(ovr_line "$k")")
done
STAMP=$(kit_stamp); B=$F/bak/$KEY-$STAMP
mkdir -p -m 0700 "$F/bak"; exec </dev/null > >(tee -p -a "$F/switch-$KEY-$STAMP.log") 2>&1
# One lock for every web flip, web rollback and Diary flip: .env and override edits never overlap.
exec 8>>"$F/.switch.lock"; flock -n 8 || { echo switch_error=locked; exit 1; }
die() { echo "switch_error=$1"; exit 1; }; insp() { timeout 15 docker inspect --format "$2" "$1"; }
# Identity of the release's Compose project only (label, or a /cowork-* name): disposable sandboxes elsewhere on the
# host start and stop at any time. A container removed between ps and inspect does not fail the listing.
ids() { { docker ps -aq | xargs -r docker inspect --format '{{.Name}} {{.Id}} {{.Image}} {{.State.StartedAt}} {{.State.Status}} {{.RestartCount}} {{index .Config.Labels "com.docker.compose.project"}}' 2>/dev/null || true; } | awk -v p="$PROJ" '$7 == p || $1 ~ "^/" p "-"' | cut -d' ' -f1-6 | sort; }
idcmp() { awk -v w="/$WEB" 'NR==FNR{if($1!=w)b[$1]=$2" "$3" "$4" "$5" "$6;next} $1!=w{a[$1]=$2" "$3" "$4" "$5" "$6} END{for(k in b)if(!(k in a))print "removed:"k; else if(a[k]!=b[k])print "changed:"k; for(k in a)if(!(k in b))print "added:"k}' "$1" "$2"; }
khash() { sha256sum "$KD/current.key" | cut -d' ' -f1; }
cenv_of() { docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$WEB" | awk -v k="$1" 'index($0,k"=")==1{v=substr($0,length(k)+2);f=1} END{if(!f||v=="")print "-"; else print v}'; }
cenv() { cenv_of "$KEY"; }
desc=""
for ((i = 0; i < NKEYS; i++)); do
  desc="${desc:+$desc, }${KEYS[$i]}: [${OLDS[$i]}] -> [${NEWS[$i]}]"
done
echo "switch $desc dry=${DRY:-0} rollback=$R start $(kit_now)"
kit_clock "$([ "$R" = 1 ] && echo rollback || echo forward)" || exit 1
[ "$(kit_running cutover.sh cutover-diary.sh rollback-web.sh rollback-diary.sh backup-diary.sh)" = 0 ] || die release_step_running
IMG0=$(insp "$WEB" '{{.Image}}'); EV=$(env_get "$ENV" COWORK_VERSION)
if [ "$R" != 1 ]; then
  [ "$IMG0" = "$NID" ] || die "live_image_not_${V:0:7}"
  [ "$EV" = "$V" ] || die env_version
else
  [ "$IMG0" = "$NID" ] && [ "$EV" = "$V" ] || echo "rollback on the live image ${IMG0:7:12} (not this kit's release ${V:0:7}): allowed for a rollback"
fi
WS=$(insp "$WEB" '{{.State.Status}}')
if [ "$R" != 1 ]; then [ "$WS" = running ] || die web_not_running
else [ "$WS" = running ] || echo "rollback while web is $WS: allowed for a rollback (#2807)"; fi
# #3213: a rollback never refuses on the shape of the files it edits: the removals below are awk line filters, which also
# cope with a missing final newline; and the container may not show what the .env line says (a quoted or blank-padded value).
if [ "$R" != 1 ]; then [ -z "$(tail -c1 "$ENV")" ] && [ -z "$(tail -c1 "$OVR")" ] || die file_without_final_newline
else [ -z "$(tail -c1 "$ENV")" ] && [ -z "$(tail -c1 "$OVR")" ] || echo "NOTE a file has no final newline: allowed for a rollback"; fi
# #3200: no forward flip while the live .env already carries a held switch (#3214: or the shell, or the Compose files, carry one) (it would reach the container at this very recreate).
if [ "$R" != 1 ]; then held=$(kit_env_held "$ENV" "$HERE/held-switches.txt" "$BASE" "$OVR") || die held_table_unreadable; [ -z "$held" ] || die "env_carries_held_switch:${held% }"; fi
[ "$(ovr_block "$OVR" web | grep -cE -- "$ANCHOR_RE" || true)" = 1 ] || die override_anchor
OCS=()
for ((i = 0; i < NKEYS; i++)); do
  k=${KEYS[$i]}; n=${NEWS[$i]}; o=${OLDS[$i]}; cl=${CLINES[$i]}
  oc=$(ovr_block "$OVR" web | grep -cxF -- "$cl" || true); OCS+=("$oc")
  [ "$(grep -cxF -- "$cl" "$OVR" || true)" = "$oc" ] || die override_line_outside_web
  if [ "$R" != 1 ]; then
    [ "$(cenv_of "$k")" = "$o" ] || die container_value_not_old
    [ "$(env_get "$ENV" "$k")" = "$o" ] || die env_value_not_old
    if [ "$o" = - ]; then [ "$oc" = 0 ] || die override_line_present; else [ "$oc" = 1 ] || die override_line_missing; fi
  else
    if [ "$o" = "<override-only>" ]; then
      [ -z "$(env_roll_old "$ENV" "$k" || true)" ] && [ "$oc" -ge 1 ] || die env_value_not_old
      echo "NOTE $k is absent from .env and present in override ($oc line(s)): removing override line(s) for rollback"
    else
      [ "$(env_roll_old "$ENV" "$k" || true)" = "$o" ] || die env_value_not_old
      [ "$(cenv_of "$k")" = "$o" ] || echo "NOTE the container's value of $k differs from the .env line's: allowed for a rollback"
    fi
    [ "$oc" = 1 ] || echo "NOTE the override has $oc line(s) for $k (expected 1): allowed for a rollback"
  fi
  # #3230: switch.sh only edits .env and override.yml; if the key is in base docker-compose.yml, see README.md manual undo.
  [ "$(grep -cF -- "$k" "$BASE" || true)" = 0 ] || die key_in_base_compose  # -F: the key is text, not a pattern (#2903)
done
# #3208: no forward flip while another switch in the live .env holds a value its row does not allow (0, true, on, " 1"): the
# next recreate would hand it to a front that refuses to start on it. KEY's own value is OLD, checked above. Names only.
if [ "$R" != 1 ]; then bad=$(kit_env_bad_values "$ENV" "$HERE/web-switches.txt" "$BASE" "$OVR") || die switch_table_unreadable; [ -z "$bad" ] || die "env_switch_value_not_strict:$bad"; fi
# PB23/PB24: no forward flip that leaves a switch on without the one it depends on (lib.sh kit_switch_requires), judged on the .env as the entire flip (single or paired) would leave it. Names only.
if [ "$R" != 1 ]; then
  dep_args=(); for ((i = 0; i < NKEYS; i++)); do dep_args+=("${KEYS[$i]}" "${NEWS[$i]}"); done
  dep=$(kit_env_dep_gaps "$ENV" "${dep_args[@]}") || die dependency_table_unreadable
  [ -z "$dep" ] || die "env_dependency_missing:$dep"
fi
if [ "$R" != 1 ]; then GATE_SKIP_SWITCHES=1 timeout 90 bash "$GATE" || die idle_gate
else GATE_SKIP_SWITCHES=1 timeout 90 bash "$GATE" || echo gate_not_idle_rollback_proceeds; fi
# #2807: the egress is read BEFORE the edit; after it only a change from this is reported (its RestartCount adds up over
# the container's life, so it is compared, never required to be 0). A forward flip needs a running egress.
EG0=$(insp "$EG" '{{.Id}} {{.RestartCount}} {{.State.StartedAt}} {{.State.Status}}' 2>/dev/null) || EG0="absent - - absent"
if [ "${EG0##* }" != running ]; then [ "$R" = 1 ] || die "egress_not_running_before:$EG"; echo "NOTE $EG is ${EG0##* } before the edit (a rollback proceeds)"; fi
install -d -m 0700 "$B"; cp -p "$ENV" "$B/.env"; cp -p "$OVR" "$B/override.yml"; cp "$BASE" "$B/base.yml"; ids >"$B/identity-before.txt"
khash >"$B/key-before.sha256"; insp "$WEB" '{{.Id}} restarts={{.RestartCount}} started={{.State.StartedAt}}' >"$B/web-before.txt"; echo "$EG0" >"$B/egress-before.txt"
(cd "$B" && sha256sum .env override.yml base.yml >SHA256SUMS); echo "backup=$B"
# ---- edits (temp files beside the targets, then mv; all keys in the pair edited before ONE recreate) ----
T=; TS=; TO=; TOS=
cleanup_temps() { rm -f "${T:-}" "${TS:-}" "${TO:-}" "${TOS:-}"; }
trap 'cleanup_temps' EXIT
T=$(mktemp "$A/config/.sw.XXXXXX"); cp -p "$B/.env" "$T"
for ((i = 0; i < NKEYS; i++)); do
  k=${KEYS[$i]}; n=${NEWS[$i]}; o=${OLDS[$i]}
  TS=$(mktemp "$A/config/.sws.XXXXXX")
  if [ "$R" = 1 ]; then env_drop "$T" "$k" >"$TS"; else env_put "$T" "$k" "$n" >"$TS"; fi
  mv -f "$TS" "$T"; TS=
done
chmod --reference="$ENV" "$T"; chown --reference="$ENV" "$T"
dl=$(diff "$B/.env" "$T" | grep '^[<>]' || true)
if [ "$R" = 1 ]; then  # only removals, every removed line one of our KEY lines (in any form), and none left
  nk_tot=0; matched_tot=0
  for ((i = 0; i < NKEYS; i++)); do
    k=${KEYS[$i]}
    nk=$(env_key_count "$B/.env" "$k"); nk_tot=$((nk_tot + nk))
    [ "$(env_key_count "$T" "$k")" = 0 ] || { rm -f "$T"; die env_edit_not_only_key_lines; }
    if [ "$nk" -gt 0 ]; then
      m=$(sed 's/^< //' <<<"$dl" | env_key_count - "$k")
      [ "$m" = "$nk" ] || { rm -f "$T"; die env_edit_not_only_key_lines; }
      matched_tot=$((matched_tot + m))
    fi
  done
  nd=$(grep -c '^<' <<<"$dl" || true)
  if [ "$nk_tot" -gt 0 ]; then
    { [ -n "$dl" ] && ! grep -q '^>' <<<"$dl" && [ "$nd" = "$nk_tot" ] && [ "$matched_tot" = "$nk_tot" ]; } || { rm -f "$T"; die env_edit_not_only_key_lines; }
  else
    [ -z "$dl" ] || { rm -f "$T"; die env_edit_not_only_key_lines; }
  fi
else
  kre=$(IFS='|'; printf '%s' "${KEYS[*]}")
  { [ -n "$dl" ] && [ -z "$(grep -Ev "^[<>] ($kre)=" <<<"$dl" || true)" ]; } || { rm -f "$T"; die env_edit_not_one_key; }
  for ((i = 0; i < NKEYS; i++)); do
    grep -qxF "> ${KEYS[$i]}=${NEWS[$i]}" <<<"$dl" || { rm -f "$T"; die env_edit_not_one_key; }
  done
fi
TO=$(mktemp "$C/.sw.XXXXXX"); cp -p "$B/override.yml" "$TO"; want_tot=0
for ((i = 0; i < NKEYS; i++)); do
  k=${KEYS[$i]}; n=${NEWS[$i]}; o=${OLDS[$i]}; cl=${CLINES[$i]}; oc=${OCS[$i]}
  TOS=$(mktemp "$C/.sws.XXXXXX")
  if [ "$R" = 1 ]; then
    ovr_drop "$TO" web "$k" >"$TOS"; want_tot=$((want_tot + oc))
  elif [ "$o" = - ]; then
    awk -v re="$ANCHOR_RE" -v l="$cl" '/^  [A-Za-z0-9_-]+:/{s=$1} {print} s=="web:" && $0~re{print l}' "$TO" >"$TOS"; want_tot=$((want_tot + 1))
  elif [ "$n" = - ]; then
    ovr_drop "$TO" web "$k" >"$TOS"; want_tot=$((want_tot + 1))
  else
    cp -p "$TO" "$TOS"
  fi
  mv -f "$TOS" "$TO"; TOS=
done
chmod --reference="$OVR" "$TO"; chown --reference="$OVR" "$TO"
ol=$(diff "$B/override.yml" "$TO" | grep -c '^[<>]' || true)
[ "$ol" = "$want_tot" ] || { rm -f "$T" "$TO"; die override_edit_not_one_line; }
# The edited pair must resolve to exactly the new value(s) for web, and nothing else may change in any service.
cfg() { (cd "$C" && docker compose --env-file "$1" -f "$BASE" -f "$2" --profile code config --format json 2>/dev/null); }
cfg_before=$(cfg "$ENV" "$OVR") || { rm -f "$T" "$TO"; die compose_config_before_failed; }
cfg_after=$(cfg "$T" "$TO") || { rm -f "$T" "$TO"; die compose_config_after_failed; }
cv_summary=""
for ((i = 0; i < NKEYS; i++)); do
  k=${KEYS[$i]}; n=${NEWS[$i]}
  cv=$(jq -r --arg k "$k" '.services.web.environment[$k] // "" | if . == "" then "-" else . end' <<<"$cfg_after") || cv=ERR
  [ "$cv" = "$n" ] || { rm -f "$T" "$TO"; die "compose_config_value_$cv"; }
  cv_summary="${cv_summary:+$cv_summary }$k=[$cv]"
done
keys_json=$(printf '%s\n' "${KEYS[@]}" | jq -R . | jq -s .)
cmp -s \
  <(jq -S --argjson ks "$keys_json" 'reduce $ks[] as $k (.; del(.services.web.environment[$k]))' <<<"$cfg_before") \
  <(jq -S --argjson ks "$keys_json" 'reduce $ks[] as $k (.; del(.services.web.environment[$k]))' <<<"$cfg_after") \
  || { rm -f "$T" "$TO"; die compose_config_changes_beyond_key; }
if [ "$NKEYS" = 1 ]; then
  dg_hdr="switch $KEY $NEW $OLD $R"
else
  dg_hdr="switch-pair"
  for ((i = 0; i < NKEYS; i++)); do dg_hdr="$dg_hdr ${KEYS[$i]}=${NEWS[$i]}:${OLDS[$i]}"; done
  dg_hdr="$dg_hdr $R"
fi
DG=$(printf '%s\n' "$dg_hdr" | cat - "$B/.env" "$B/override.yml" "$T" "$TO" | kit_digest)
if [ "${DRY:-0}" = 1 ]; then
  echo "DRY: env diff:"; diff "$B/.env" "$T" | grep '^[<>]' || true; echo "DRY: override diff:"; diff "$B/override.yml" "$TO" || true
  echo "DRY: would-be sha256 env=$(sha256sum <"$T" | cut -c1-16) override=$(sha256sum <"$TO" | cut -c1-16) (live now env=$(sha256sum <"$ENV" | cut -c1-16) override=$(sha256sum <"$OVR" | cut -c1-16))"
  echo "DRY: compose resolves web $cv_summary, everything else identical; nothing committed, web not recreated"
  rm -f "$T" "$TO"; rm -rf "$B"; [ "$R" = 1 ] || kit_dry_record "$F" "switch-$KEY" "$DG"; exit 0
fi
if [ "$R" != 1 ]; then kit_dry_check "$F" "switch-$KEY" "$DG" || { rm -f "$T" "$TO"; rm -rf "$B"; exit 1; }; fi
UPC=(--env-file "$ENV" --project-directory "$C" -f "$BASE" -f "$OVR" --profile code -- -d --no-build --pull never --no-deps --wait --wait-timeout 150 web)
restore() { local why=$1 i all_ok=1 vals=""; trap - ERR; set +e; echo "RESTORE reason=$why"; docker logs --tail 300 "$WEB" 2>&1 | sed -E 's/((token|secret|passw(or)?d|api[_-]?key|authorization|bearer)[A-Za-z0-9_]*[=: ]+)[^ "'\'',;]+/\1<redacted>/Ig; s/nvs_[A-Za-z0-9_-]{8,}/nvs_<redacted>/g' >"$B/web-failed.log"; docker inspect --format '{{json .State}}' "$WEB" >"$B/web-failed-state.json" 2>&1
  cp -p "$B/.env" "$ENV"; cp -p "$B/override.yml" "$OVR"; cmp -s "$B/.env" "$ENV" && cmp -s "$B/override.yml" "$OVR" && echo files_restored=1
  timeout 300 bash "$UP" "${UPC[@]}" >"$B/up-restore.out" 2>&1
  local urc=$?
  for ((i = 0; i < NKEYS; i++)); do
    local v; v=$(cenv_of "${KEYS[$i]}")
    vals="${vals:+$vals }${KEYS[$i]}=[$v]"
    [ "$v" = "${OLDS[$i]}" ] || all_ok=0
  done
  local hl; hl=$(insp "$WEB" '{{.State.Health.Status}}')
  echo "restore_up_rc=$urc image=$(insp "$WEB" '{{.Image}}' | cut -c8-19) health=$hl value=$vals"
  [ "$all_ok" = 1 ] && [ "$hl" = healthy ] && echo automatic_restore=complete || echo "automatic_restore=FAILED manual_recovery_required=1"; exit 1; }
# A rollback's failed check (#2807): the files are never put back. Say what is on disk and in web, and exit 1.
kept() { local why=$1 i all_gone=1 ev oc vals="" st=""; trap - ERR TERM INT; set +e; echo "CHECK_FAILED reason=$why"; docker logs --tail 300 "$WEB" >"$B/web-failed.log" 2>&1
  for ((i = 0; i < NKEYS; i++)); do
    local k=${KEYS[$i]}
    ev=$(env_roll_old "$ENV" "$k" || echo -); oc=$(grep -cxF -- "${CLINES[$i]}" "$OVR")
    vals="${vals:+$vals }$k=[$(cenv_of "$k")]"
    st="${st:+$st, }$k(.env=[$ev], override=$oc)"
    [ "$ev" = - ] && [ "$oc" = 0 ] || all_gone=0
  done
  echo "web now: image=$(insp "$WEB" '{{.Image}}' | cut -c8-19) status=$(insp "$WEB" '{{.State.Status}}') health=$(insp "$WEB" '{{.State.Health.Status}}') value=$vals"
  if [ "$all_gone" = 1 ]; then echo "rollback=committed checks_failed=$why (${KEYS[*]} removed from .env and the override; web health NOT confirmed; no automatic restore: it would put the switch back on. Read $B/web-failed.log, then fix forward or roll the web image back) $(kit_now)"
  else echo "rollback=incomplete checks_failed=$why ($st; nothing was put back) $(kit_now)"; fi; exit 1; }
fail() { if [ "$R" = 1 ]; then kept "$1"; else restore "$1"; fi; }
WARN=; warn() { echo "WARN $1 (another container: reported only, the switch is kept)"; WARN="$WARN$1 "; }
trap 'fail err_line_$LINENO' ERR; trap 'fail signal_TERM' TERM; trap 'fail signal_INT' INT
mv -Tf "$T" "$ENV"; T=; mv -Tf "$TO" "$OVR"; TO=
echo "files committed (env $NKEYS key(s), override $want_tot line(s)); compose resolved $cv_summary; web up $(kit_now)"
timeout 300 bash "$UP" "${UPC[@]}" >"$B/up-web.out" 2>&1 || fail web_up_failed
[ "$(insp "$WEB" '{{.Image}}')" = "$IMG0" ] || fail image_changed
[ "$(insp "$WEB" '{{.State.Health.Status}}')" = healthy ] || fail not_healthy
if [ "${CHECK_WEB_NONROOT:-1}" = 0 ]; then
  echo "WARN web_nonroot_check_skipped: CHECK_WEB_NONROOT=0 explicitly set (bypassing non-root check for $WEB)" >&2
  warn "web_nonroot_check_skipped"
else
  [ -f "$HERE/check-web-nonroot.sh" ] || fail web_nonroot_check_missing
  bash "$HERE/check-web-nonroot.sh" --mode "${CONF_WEB_HARDENING_MODE:-unprivileged}" --expected-uid "${CONF_NOEVIA_WEB_UID:-10001}" "$IMG0" "$WEB" >/dev/null || fail web_running_as_root
fi
for ((i = 0; i < NKEYS; i++)); do
  [ "$(cenv_of "${KEYS[$i]}")" = "${NEWS[$i]}" ] || fail container_value
done
sleep 15; [ "$(insp "$WEB" '{{.RestartCount}}')" = 0 ] && [ "$(insp "$WEB" '{{.State.Status}}')" = running ] || fail "restarting_$WEB"
ok=0; for _ in $(seq 1 45); do L=$(docker logs -t "$WEB" 2>&1) || L=; read -r ta tb < <(awk '/"event":"egress.issuer_started"/{a=$1;b=""} /"event":"egress.control_ready"/&&a!=""&&b==""{b=$1} END{print a" "b}' <<<"$L"); [ -n "${tb:-}" ] && { ok=1; break; }; sleep 2; done; [ $ok = 1 ] || fail no_control_ready
DL=$(docker logs "$WEB" 2>&1) || DL=
[ "$(awk '/"event":"egress.issuer_started"/{n++; k=/"key":"kept"/} END{print n+0":"k+0}' <<<"$DL")" = 1:1 ] || fail issuer_not_kept_once
[ "$(grep -cE '"event":"egress\.(control_rekeyed|issuer_unavailable|key_superseded|control_rekey_refused)"' <<<"$DL" || true)" = 0 ] || fail issuer_refusal_or_rekey
[ "$(khash)" = "$(cat "$B/key-before.sha256")" ] || fail key_changed
[ "$R" = 1 ] && rv=$EV || rv=$V
jq -e --arg v "$rv" '.ready==true and .version==$v' <<<"$(curl -sS --max-time 5 "$URL/api/ready")" >/dev/null || fail ready_version
[ "$(curl -sS --max-time 5 -o /dev/null -w '%{http_code}' "$URL/api/projects")" = 401 ] || fail auth_not_denied
ref=$(grep -cE 'must be (off, shadow or on|node, native)|needs account ids|switch.*refus' <<<"$DL" || true); [ "$ref" = 0 ] || fail switch_refused
ids >"$B/identity-after.txt"; ch=$(idcmp "$B/identity-before.txt" "$B/identity-after.txt" | paste -sd, -); [ -z "$ch" ] || warn "other_container_changed:$ch"
EG1=$(insp "$EG" '{{.Id}} {{.RestartCount}} {{.State.StartedAt}} {{.State.Status}}' 2>/dev/null) || EG1="absent - - absent"
read -r _ r0 _ s0 <<<"$EG0"; read -r _ r1 _ s1 <<<"$EG1"
[ "$EG1" = "$EG0" ] || warn "egress_changed_during_check:$EG(restarts=$r0->$r1,status=$s0->$s1)"
if [ "$R" = 1 ]; then
  rem_dep=$(kit_env_dep_gaps "$ENV" 2>/dev/null || true)
  if [ -n "$rem_dep" ]; then
    # #3364: the removal stands (rollbacks are never blocked); the run ends verified_with_warnings, exit 3, and names the dependent key to roll back next.
    echo "WARN remaining_dependency_gap:$rem_dep (dependent key still set in .env; use paired rollback-switch.sh)"
    WARN="${WARN}remaining_dependency_gap:$rem_dep "
  fi
fi
trap - ERR TERM INT
val_summary=""
for ((i = 0; i < NKEYS; i++)); do val_summary="${val_summary:+$val_summary }${KEYS[$i]}=[${NEWS[$i]}]"; done
[ -z "$WARN" ] || st=verified_with_warnings; echo "switch=${st:-verified} $val_summary web=$(insp "$WEB" '{{.Id}}' | cut -c1-12) image=${IMG0:7:12} restarts=0 healthy key=kept_no_rotation ready=$rv warnings=[$WARN] backup=$B $(kit_now)"
[ -z "$WARN" ] || exit 3
