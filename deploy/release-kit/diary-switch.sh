#!/bin/bash
# diary-switch.sh KEY NEW OLD : one Diary switch on the live Diary. Runs ON THE SERVER as root from the release kit
# directory (kit.conf beside it; see README.md). Replaces the per-release flips/diary-switch.sh and diary-switch-v2.sh
# with their flip-*.sh wrappers; rollbacks go through diary-rollback-switch.sh. NEW/OLD: a value, or '-' for absent.
# Allowed (anything else is refused):
#   DIARY_RUST_ANSWER  forward - -> shadow, shadow -> on        rollback on -> shadow, on|shadow -> -
#   DIARY_RUST_INDEX   forward - -> shadow, shadow -> on (only with DIARY_RUST_WRITES set)   rollback on -> shadow, on|shadow -> -
#   DIARY_RUST_ROUTES  forward - -> a comma list of the Rust-served GET routes (ROUTESET)      rollback <list> -> -
#   DIARY_RUST_WRITES  forward - -> exactly ONE tenant UUID (never a list, never all)            rollback <uuid> -> -
#   leaf *_IMPL keys   forward -|python -> rust                     rollback rust -> -|python (back to what it was)
#   DIARY_RUST_INDEX_SUPPORT / _WORKSPACE_OPS / _LEGACY_STORAGE (S3/S4/S5)   forward - -> 1 (a Rust Diary process must already run:
#                      DIARY_MAIN=rust, or the hybrid process of ANSWER/INDEX/ROUTES/WRITES)    rollback 1 -> -
#   DIARY_RUST_RECOVERY forward - -> on (only with DIARY_MAIN=rust, DIARY_RUST_EMBEDDING=on and a DIARY_RUST_WRITES tenant, #3254)
#   DIARY_RUST_STANDALONE (S6, read by entrypoint.sh: no Python child)   forward - -> 1 (only with DIARY_MAIN=rust, so a rollback lands
#                      on the Rust main mode, never straight on Python)                          rollback 1 -> -
# Mechanics: one .env line, plus one line `KEY: ${KEY:-}` in the override's diary environment when the key goes
# absent<->set (a key the base Compose file maps itself edits .env only); Compose must resolve exactly the new value and
# nothing else; Diary-only recreate through the release's up.sh call; verify; on a forward run, automatic restore when a
# check of the Diary fails.
# Forward runs are bound to the live Diary release (DIARY_VERSION/DIARY_IMAGE) and need a read DRY run (#2632).
# #2636: with ROLLBACK=1 the image, DIARY_VERSION and Rust-process checks are skipped, so a switch line can always be
# removed, after a Diary image rollback too; the image must stay the one that ran before. #2807: a rollback NEVER puts its
# files back (they hold the value it takes away): a failed check after its edit prints `rollback=committed
# checks_failed=<reason>` and exits 1. Another container of the project changing during the checks is a WARN on both
# kinds of run, never a restore (compared with the list read before the edit): the run then ends with
# `switch=verified_with_warnings` and exit 3; so does a rollback that leaves a Diary switch on without the one it needs
# (#3252, lib.sh diary_switch_requires: `WARN remaining_dependency_gap:<dependent>><required>`). A forward run needs a running web (its checks go through it); a rollback
# without one skips those two checks with a WARN. Prints no env value except
# KEY's own (a tenant UUID is not a secret). Every time it prints comes from the clock.
# No `set -E`: a failure inside a $(...) check must not run the restore in that subshell (it runs once, from the check).
set -euo pipefail; umask 077; trap '' HUP PIPE
HERE=$(cd -- "$(dirname -- "$0")" && pwd); . "$HERE/lib.sh"; KIT_PREFIX=switch
KEY=${1:?KEY}; NEW=${2:?NEW or -}; OLD=${3:?OLD or -}; R=${ROLLBACK:-0}
kit_conf "${KIT_CONF:-$HERE/kit.conf}" || exit 1
A=${CONF_APPDATA:-/mnt/docker/appdata/cowork}; C=${CONF_COMPOSE_DIR:-/boot/config/plugins/compose.manager/projects/Cowork}
F=${CONF_FLIPS_DIR:-$A/release-prep/flips}; DF=${CONF_DIARY_FLIPS_DIR:-$F/diary}
DI=${CONF_DIARY:-cowork-diary-1}; WEB=${CONF_WEB:-cowork-web-1}; URL=${CONF_WEB_URL:-http://127.0.0.1:8021}
V=${CONF_DIARY_VERSION:-}; CAND_ID=${CONF_DIARY_IMAGE:-}; HEALTH=${CONF_DIARY_HEALTH_URL:-http://diary:8010/api/health}
[[ "$V" =~ ^[0-9a-f]{7,40}$ && "$CAND_ID" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo switch_error=conf_diary_binding; exit 64; }
WS=${CONF_WEB_STATE:-$A/state/web}; DS=${CONF_DIARY_STATE:-$A/state/diary}
ENV=$A/config/.env; UP=$A/tools/preflight/up.sh; BASE=$C/docker-compose.yml; OVR=$C/docker-compose.override.yml
# #3255: a .env that cannot be read is said to be so (never read as "not set"); nothing is printed from it.
kit_env_readable "$ENV" || { echo "switch_error=env_unreadable (the live .env cannot be read; nothing changed)"; exit 64; }
ANCHOR_RE='^      LLM_EMBED_BASE_URL: '; CLINE=$(ovr_line "$KEY")
ROUTESET=" /api/health /api/months /api/day /api/files /api/storage-status /api/workspace-export /api/external-sources "
refuse() { echo "switch_error=value_refused"; exit 64; }
routes_ok() { local r n=0; [[ "$1" =~ ^[a-z/,-]{4,200}$ ]] || return 1
  for r in ${1//,/ }; do [[ "$ROUTESET" == *" $r "* ]] || return 1; n=$((n+1)); done; [ $n -ge 1 ]; }
uuid_ok() { [[ "$1" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]]; }
[[ " $(diary_switch_keys) " == *" $KEY "* ]] || { echo switch_error=key_refused; exit 64; }
# #3229: a rollback to absent (-) accepts any non-empty env_roll_old label (<empty>, <dash>, quotes/blanks/CR stripped)
# so a malformed switch line can always be removed. Forward flips and step-back rollbacks stay strictly validated.
if [ "$R" = 1 ] && [ "$NEW" = - ]; then
  [ -n "$OLD" ] && [ "$OLD" != - ] || refuse
else
  case "$KEY" in
    DIARY_MAIN) case "$R:$OLD/$NEW" in 0:-/rust) ;; *) refuse ;; esac ;;
    DIARY_RUST_CONFIG | DIARY_RUST_ANSWER | DIARY_RUST_INDEX) case "$R:$OLD/$NEW" in 0:-/shadow | 0:shadow/on | 1:on/shadow) ;; *) refuse ;; esac ;;
    DIARY_RUST_EMBEDDING | DIARY_RUST_RECOVERY | DIARY_RUST_EXCHANGE) case "$R:$OLD/$NEW" in 0:-/on) ;; *) refuse ;; esac ;;
    DIARY_RUST_INDEX_SUPPORT | DIARY_RUST_WORKSPACE_OPS | DIARY_RUST_LEGACY_STORAGE | DIARY_RUST_STANDALONE) case "$R:$OLD/$NEW" in 0:-/1) ;; *) refuse ;; esac ;;
    DIARY_RUST_ROUTES) [ "$R" = 0 ] && [ "$OLD" = - ] && routes_ok "$NEW" || refuse ;;
    DIARY_RUST_WRITES)
      if [ "$R" = 0 ]; then
        { [ "$OLD" = - ] && { uuid_ok "$NEW" || [ "$NEW" = '*' ]; }; } || { uuid_ok "$OLD" && [ "$NEW" = '*' ]; } || refuse
      else refuse; fi ;;
    *) [[ " $(diary_leaves) " == *" $KEY "* ]] || { echo switch_error=key_refused; exit 64; }
       case "$R:$OLD/$NEW" in 0:-/rust | 0:python/rust | 1:rust/python) ;; *) refuse ;; esac ;;
  esac
fi
STAMP=$(kit_stamp); B=$DF/bak/$KEY-$STAMP
mkdir -p -m 0700 "$DF/bak" "$DF/state"; exec </dev/null > >(tee -p -a "$DF/switch-$KEY-$STAMP.log") 2>&1
install -d -m 0700 "$F"; exec 8>>"$F/.switch.lock"; flock -n 8 || { echo switch_error=locked; exit 1; }
die() { echo "switch_error=$1"; exit 1; }; insp() { timeout 15 docker inspect --format "$2" "$1"; }
# The "no other container changed" check is scoped to the Diary's own Compose project.
PROJ=$(timeout 15 docker inspect --format '{{with index .Config.Labels "com.docker.compose.project"}}{{.}}{{end}}' "$DI")
[ -n "$PROJ" ] || die diary_not_compose_managed
ids() { { docker ps -aq --filter "label=com.docker.compose.project=$PROJ" | xargs -r docker inspect --format '{{.Name}} {{.Id}} {{.Image}} {{.State.StartedAt}} {{.State.Status}} {{.RestartCount}}' 2>/dev/null || true; } | sort; }
idcmp() { awk -v d="/$DI" 'NR==FNR{if($1!=d)b[$1]=$2" "$3" "$4" "$5" "$6;next} $1!=d{a[$1]=$2" "$3" "$4" "$5" "$6} END{for(k in b)if(!(k in a))print "removed:"k; else if(a[k]!=b[k])print "changed:"k; for(k in a)if(!(k in b))print "added:"k}' "$1" "$2"; }
cval() { docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$DI" | awk -v k="$1" 'index($0,k"=")==1{v=substr($0,length(k)+2);f=1} END{if(!f||v=="")print "-"; else print v}'; }
# The Rust process runs when DIARY_MAIN=rust or DIARY_RUST_STANDALONE=1, DIARY_RUST_ANSWER is shadow|on, DIARY_RUST_INDEX is shadow|on, or
# ROUTES/WRITES is set.
want_rust() { local a i; a=$(cval DIARY_RUST_ANSWER); i=$(cval DIARY_RUST_INDEX)
  { [ "$(cval DIARY_MAIN)" = rust ] || [ "$(cval DIARY_RUST_STANDALONE)" = 1 ] || [ "$a" != - ] || [ "$i" != - ] || [ "$(cval DIARY_RUST_ROUTES)" != - ] || [ "$(cval DIARY_RUST_WRITES)" != - ]; } && echo 1 || echo 0; }
# The same, judged on the live .env (forward dependency checks of the S3-S5 native switches).
env_rust() { { [ "$(env_get "$ENV" DIARY_MAIN)" = rust ] || [ "$(env_get "$ENV" DIARY_RUST_STANDALONE)" = 1 ] || [ "$(env_get "$ENV" DIARY_RUST_ANSWER)" != - ] || [ "$(env_get "$ENV" DIARY_RUST_INDEX)" != - ] \
  || [ "$(env_get "$ENV" DIARY_RUST_ROUTES)" != - ] || [ "$(env_get "$ENV" DIARY_RUST_WRITES)" != - ]; }; }
rust_procs() { docker top "$DI" -eo pid,args 2>/dev/null | grep -c '[n]oevia-diary' || true; }
echo "diary switch $KEY: [$OLD] -> [$NEW] dry=${DRY:-0} rollback=$R start $(kit_now)"
kit_clock "$([ "$R" = 1 ] && echo rollback || echo forward)" || exit 1
steps() { [ "$(kit_running cutover.sh cutover-diary.sh rollback-web.sh rollback-diary.sh backup-diary.sh)" = 0 ] || die release_step_running; }
steps
IMG0=$(insp "$DI" '{{.Image}}'); DV=$(env_get "$ENV" DIARY_VERSION)
if [ "$R" != 1 ]; then
  [ "$IMG0" = "$CAND_ID" ] || die "live_image_not_release_${V:0:7}"
  [ "$DV" = "$V" ] || die env_diary_version
  [ "$(insp "$DI" '{{.State.Status}}')" = running ] || die diary_not_running
  [ "$(insp "$DI" '{{.State.Health.Status}}')" = healthy ] || die diary_not_healthy
  # the checks after the edit reach the Diary through web (its token, the signed-out 401)
  [ "$(insp "$WEB" '{{.State.Status}}' 2>/dev/null || true)" = running ] || die web_not_running
else
  [ "$IMG0" = "$CAND_ID" ] && [ "$DV" = "$V" ] || echo "rollback on the live Diary image ${IMG0:7:12} (not this kit's release ${V:0:7}): image, version and Rust-process checks skipped (#2636)"
fi
# #3229: a rollback never refuses on the shape of the files it edits: the removals below are awk line filters, which also
# cope with a missing final newline; and the container may not show what the .env line says (a quoted or blank-padded value).
if [ "$R" != 1 ]; then
  [ -z "$(tail -c1 "$ENV")" ] && [ -z "$(tail -c1 "$OVR")" ] || die file_without_final_newline
  [ "$(cval "$KEY")" = "$OLD" ] || die container_value_not_old
  [ "$(env_get "$ENV" "$KEY")" = "$OLD" ] || die env_value_not_old
else
  [ -z "$(tail -c1 "$ENV")" ] && [ -z "$(tail -c1 "$OVR")" ] || echo "NOTE a file has no final newline: allowed for a rollback"
  [ "$(env_roll_old "$ENV" "$KEY" || true)" = "$OLD" ] || die env_value_not_old
  [ "$(cval "$KEY")" = "$OLD" ] || echo "NOTE the container's value of $KEY differs from the .env line's: allowed for a rollback"
fi
# Forward dependency checks for main-mode and index switches.
if [ "$R" != 1 ]; then
  case "$KEY:$NEW" in
    DIARY_RUST_CONFIG:*) [ "$(env_get "$ENV" DIARY_MAIN)" = rust ] || die config_needs_main_rust ;;
    DIARY_RUST_EMBEDDING:on) [ "$(env_get "$ENV" DIARY_MAIN)" = rust ] || die embedding_needs_main_rust ;;
    DIARY_RUST_RECOVERY:on) [ "$(env_get "$ENV" DIARY_MAIN)" = rust ] && [ "$(env_get "$ENV" DIARY_RUST_EMBEDDING)" = on ] || die recovery_needs_main_and_embedding
      # #3254: recovery writes for its tenant(s): it only works with a DIARY_RUST_WRITES tenant set
      [ "$(env_get "$ENV" DIARY_RUST_WRITES)" != - ] || die recovery_needs_writes ;;
    DIARY_RUST_EXCHANGE:on) [ "$(env_get "$ENV" DIARY_MAIN)" = rust ] && [ "$(env_get "$ENV" DIARY_RUST_RECOVERY)" = on ] || die exchange_needs_main_and_recovery ;;
    DIARY_RUST_INDEX_SUPPORT:1 | DIARY_RUST_WORKSPACE_OPS:1 | DIARY_RUST_LEGACY_STORAGE:1) env_rust || die native_switch_needs_rust_process ;;
    DIARY_RUST_STANDALONE:1) [ "$(env_get "$ENV" DIARY_MAIN)" = rust ] || die standalone_needs_main_rust
      # #3483: the standalone Diary answers a legacy (WebDAV) owner's every request with 503; refuse while one exists, and
      # when the web users directory cannot be read (never "no legacy owner" by default).
      lo=$(diary_legacy_owners "$WS/users" "$DS/users" "$(env_get_norm "$ENV" DIARY_LEGACY_USER_ID)") \
        || die "standalone_legacy_owner_unknown (the web users directory $WS/users cannot be read; set WEB_STATE in kit.conf)"
      [ "$lo" = 0 ] || die "standalone_legacy_owner_present:$lo (legacy WebDAV Diary owners are not served in standalone mode; move them to app-managed storage first)" ;;
  esac
  # #3251: a forward flip refuses a .env whose Diary switch values are not the ones their rows allow (as switch.sh for web): key names only.
  bad=$(kit_env_bad_values "$ENV" "$HERE/diary-switches.txt" "$BASE" "$OVR") || die diary_switch_table_unreadable
  [ -z "$bad" ] || die "env_diary_switch_value_not_strict:${bad// /,}"
fi
# DIARY_RUST_INDEX=on hands writer tenants' re-index to the Rust process: it needs a DIARY_RUST_WRITES tenant
[ "$KEY:$NEW" != DIARY_RUST_INDEX:on ] || [ "$(env_get "$ENV" DIARY_RUST_WRITES)" != - ] || die index_on_needs_writes
# DIARY_RUST_WRITES may not be removed while DIARY_RUST_INDEX=on (roll INDEX back to shadow first)
[ "$KEY:$NEW" != DIARY_RUST_WRITES:- ] || [ "$(env_roll_old "$ENV" DIARY_RUST_INDEX || echo -)" != on ] || die writes_needed_by_index_on
[ "$(ovr_block "$OVR" diary | grep -cE -- "$ANCHOR_RE" || true)" = 1 ] || die override_anchor
# a key the base Compose file maps itself (`KEY: ${KEY...}` in its diary block) is edited in .env only
INBASE=$(ovr_block "$BASE" diary | BK="      $KEY: \${$KEY" awk 'index($0,ENVIRON["BK"])==1 && substr($0,length($0))=="}"{n++} END{print (n==1)?1:0}')
[ "$INBASE" = 1 ] || [ "$(grep -c -- "$KEY" "$BASE" || true)" = 0 ] || die key_in_base_compose_unexpected_form
oc=$(ovr_block "$OVR" diary | grep -cxF -- "$CLINE" || true)
if [ "$R" = 1 ]; then
  if [ "$INBASE" = 0 ] && [ "$oc" != 1 ]; then echo "NOTE the override has $oc line(s) for $KEY (expected 1): allowed for a rollback"; fi
elif [ "$INBASE" = 1 ]; then [ "$oc" = 0 ] || die override_line_for_base_key
elif [ "$OLD" = - ]; then [ "$oc" = 0 ] || die override_line_present
else [ "$oc" = 1 ] || die override_line_missing; fi
[ "$(grep -cxF -- "$CLINE" "$OVR" || true)" = "$oc" ] || die override_line_outside_diary
# Diary idle (lib.sh diary_idle), retried up to 5 minutes; a rollback proceeds when not idle. The window and the
# release-step check are repeated after the wait.
t0=$(kit_epoch); until diary_idle "$DI"; do
  if [ "$R" = 1 ]; then echo gate_not_idle_rollback_proceeds; break; fi
  [ $(( $(kit_epoch) - t0 )) -lt 300 ] || die not_idle_5min; sleep 10; done
kit_clock "$([ "$R" = 1 ] && echo rollback || echo forward)" || exit 1; steps
install -d -m 0700 "$B"; cp -p "$ENV" "$B/.env"; cp -p "$OVR" "$B/override.yml"; cp "$BASE" "$B/base.yml"; ids >"$B/identity-before.txt"
insp "$DI" '{{.Id}} restarts={{.RestartCount}} started={{.State.StartedAt}}' >"$B/diary-before.txt"
(cd "$B" && sha256sum .env override.yml base.yml >SHA256SUMS); echo "backup=$B"
# ---- edits (temp files beside the targets, then mv) ----
T=$(mktemp "$A/config/.dsw.XXXXXX")
if [ "$R" = 1 ] && [ "$NEW" = - ]; then env_drop "$B/.env" "$KEY" >"$T"
elif [ "$R" = 1 ] && [ "$(env_get "$B/.env" "$KEY")" != "$OLD" ]; then { env_drop "$B/.env" "$KEY"; printf '%s=%s\n' "$KEY" "$NEW"; } >"$T"
else env_put "$B/.env" "$KEY" "$NEW" >"$T"; fi
chmod --reference="$ENV" "$T"; chown --reference="$ENV" "$T"
dl=$(diff "$B/.env" "$T" | grep '^[<>]' || true)
if [ "$R" = 1 ] && [ "$NEW" = - ]; then  # only removals, every removed line a KEY line (in any form), and none left
  nk=$(env_key_count "$B/.env" "$KEY"); nd=$(grep -c '^<' <<<"$dl" || true)
  { [ -n "$dl" ] && ! grep -q '^>' <<<"$dl" && [ "$nd" = "$nk" ] && [ "$(sed 's/^< //' <<<"$dl" | env_key_count - "$KEY")" = "$nk" ] && [ "$(env_key_count "$T" "$KEY")" = 0 ]; } || { rm -f "$T"; die env_edit_not_only_key_lines; }
elif [ "$R" = 1 ]; then
  nk=$(env_key_count "$B/.env" "$KEY"); nd=$(grep -c '^<' <<<"$dl" || true); na=$(grep -c '^>' <<<"$dl" || true)
  { [ -n "$dl" ] && [ "$nd" = "$nk" ] && [ "$na" = 1 ] && [ "$(sed -n 's/^< //p' <<<"$dl" | env_key_count - "$KEY")" = "$nk" ] && [ "$(sed -n 's/^> //p' <<<"$dl")" = "$KEY=$NEW" ]; } || { rm -f "$T"; die env_edit_not_only_key_lines; }
else
  [ -z "$(grep -v "^[<>] $KEY=" <<<"$dl")" ] && [ -n "$dl" ] || { rm -f "$T"; die env_edit_not_one_key; }
fi
TO=$(mktemp "$C/.dsw.XXXXXX")
had=$([ "$oc" -gt 0 ] && echo 1 || echo 0); need=$([ "$INBASE" = 0 ] && [ "$NEW" != - ] && echo 1 || echo 0)
if [ "$had" = 0 ] && [ "$need" = 1 ]; then awk -v re="$ANCHOR_RE" -v l="$CLINE" '/^  [A-Za-z0-9_-]+:/{s=$1} {print} s=="diary:" && $0~re{print l}' "$OVR" >"$TO"
elif [ "$had" = 1 ] && [ "$need" = 0 ]; then ovr_drop "$OVR" diary "$KEY" >"$TO"
else cp -p "$OVR" "$TO"; fi
chmod --reference="$OVR" "$TO"; chown --reference="$OVR" "$TO"
ol=$(diff "$B/override.yml" "$TO" | grep -c '^[<>]' || true)
if [ "$need" = 0 ]; then want=$oc; elif [ "$had" = 0 ]; then want=1; else want=0; fi
[ "$ol" = "$want" ] || { rm -f "$T" "$TO"; die override_edit_not_one_line; }
cfg() { (cd "$C" && docker compose --env-file "$1" -f "$BASE" -f "$2" --profile code config --format json 2>/dev/null); }
cv=$(cfg "$T" "$TO" | jq -r --arg k "$KEY" '.services.diary.environment[$k] // "" | if .=="" then "-" else . end') || cv=ERR
[ "$cv" = "$NEW" ] || { rm -f "$T" "$TO"; die "compose_config_value_$cv"; }
cmp -s <(cfg "$ENV" "$OVR" | jq -S --arg k "$KEY" 'del(.services.diary.environment[$k])') <(cfg "$T" "$TO" | jq -S --arg k "$KEY" 'del(.services.diary.environment[$k])') \
  || { rm -f "$T" "$TO"; die compose_config_changes_beyond_key; }
DG=$(printf '%s\n' "diary-switch $KEY $NEW $OLD $R" | cat - "$B/.env" "$B/override.yml" "$T" "$TO" | kit_digest)
if [ "${DRY:-0}" = 1 ]; then
  echo "DRY: env diff:"; diff "$B/.env" "$T" | grep '^[<>]' || true; echo "DRY: override diff:"; diff "$B/override.yml" "$TO" || true
  echo "DRY: compose resolves diary $KEY=[$cv], everything else identical; nothing committed, Diary not recreated"
  rm -f "$T" "$TO"; rm -rf "$B"; [ "$R" = 1 ] || kit_dry_record "$DF" "diary-$KEY" "$DG"; exit 0
fi
if [ "$R" != 1 ]; then kit_dry_check "$DF" "diary-$KEY" "$DG" || { rm -f "$T" "$TO"; rm -rf "$B"; exit 1; }; fi
UPC=(--env-file "$ENV" --project-directory "$C" -f "$BASE" -f "$OVR" --profile code -- -d --no-build --pull never --no-deps --wait --wait-timeout 180 diary)
restore() { local why=$1; trap - ERR; set +e; echo "RESTORE reason=$why"; docker logs --tail 300 "$DI" >"$B/diary-failed.log" 2>&1
  cp -p "$B/.env" "$ENV"; cp -p "$B/override.yml" "$OVR"; cmp -s "$B/.env" "$ENV" && cmp -s "$B/override.yml" "$OVR" && echo files_restored=1
  (cd "$C" && timeout 300 bash "$UP" "${UPC[@]}") >"$B/up-restore.out" 2>&1
  echo "restore_up_rc=$? image=$(insp "$DI" '{{.Image}}' | cut -c8-19) health=$(insp "$DI" '{{.State.Health.Status}}')"
  [ "$(env_get "$ENV" "$KEY")" = "$OLD" ] && [ "$(insp "$DI" '{{.State.Health.Status}}')" = healthy ] && echo automatic_restore=complete || echo "automatic_restore=FAILED manual_recovery_required=1"; exit 1; }
# A rollback's failed check (#2807): the files are never put back. Say what is on disk and in the Diary, and exit 1.
kept() { local why=$1 ev oc; trap - ERR TERM INT; set +e; echo "CHECK_FAILED reason=$why"; docker logs --tail 300 "$DI" >"$B/diary-failed.log" 2>&1
  ev=$(env_roll_old "$ENV" "$KEY" || echo -); oc=$(grep -cxF -- "$CLINE" "$OVR"); echo "diary now: image=$(insp "$DI" '{{.Image}}' | cut -c8-19) status=$(insp "$DI" '{{.State.Status}}') health=$(insp "$DI" '{{.State.Health.Status}}')"
  if [ "$ev" = "$NEW" ] && [ "$oc" = "$need" ]; then
    [[ "$KEY" != *_IMPL ]] || rm -f "$DF/state/$KEY.before"
    echo "rollback=committed checks_failed=$why ($KEY=[$NEW] in .env and the override; Diary health NOT confirmed; no automatic restore: it would put [$OLD] back. Read $B/diary-failed.log, then fix forward or roll the Diary image back) $(kit_now)"
  else echo "rollback=incomplete checks_failed=$why (.env $KEY=[$ev], override lines=$oc; nothing was put back) $(kit_now)"; fi; exit 1; }
fail() { if [ "$R" = 1 ]; then kept "$1"; else restore "$1"; fi; }
WARN=; warn() { echo "WARN $1 (another container: reported only, the switch is kept)"; WARN="$WARN$1 "; }
trap 'fail err_line_$LINENO' ERR; trap 'fail signal_TERM' TERM; trap 'fail signal_INT' INT
mv -Tf "$T" "$ENV"; mv -Tf "$TO" "$OVR"
echo "files committed (env 1 line, override $want line); compose resolved [$cv]; diary up $(kit_now)"
t_up0=$(kit_epoch)
(cd "$C" && timeout 300 bash "$UP" "${UPC[@]}") >"$B/up-diary.out" 2>&1 || fail diary_up_failed
[ "$(insp "$DI" '{{.Image}}')" = "$IMG0" ] || fail image_changed
[ "$(insp "$DI" '{{.State.Health.Status}}')" = healthy ] || fail not_healthy
[ "$(cval "$KEY")" = "$NEW" ] || fail container_value
# The two checks through web need a running web: a forward run fails without it; a rollback warns (#2807).
if [ "$(insp "$WEB" '{{.State.Status}}' 2>/dev/null || true)" = running ]; then
  docker exec "$WEB" node -e "fetch('$HEALTH',{headers:{Authorization:'Bearer '+process.env.DIARY_AUTH_TOKEN}}).then(r=>process.exit(r.ok?0:1),()=>process.exit(1))" || fail web_to_diary
  [ "$(curl -sS --max-time 5 -o /dev/null -w '%{http_code}' "$URL/api/diary/source")" = 401 ] || fail signed_out_not_401
elif [ "$R" = 1 ]; then warn "web_not_running:$WEB(web_to_diary_and_signed_out_checks_skipped)"
else fail web_not_running_for_checks; fi
sleep 15; [ "$(insp "$DI" '{{.RestartCount}}')" = 0 ] && [ "$(insp "$DI" '{{.State.Status}}')" = running ] || fail restarting
if [ "$IMG0" = "$CAND_ID" ]; then
  wr=$(want_rust); n=0; ok=0; rp=x
  while [ $n -lt 20 ]; do rp=$(rust_procs)
    if [ "$wr" = 1 ] && [ "$rp" -ge 1 ]; then ok=1; break; fi
    if [ "$wr" = 0 ] && [ "$rp" = 0 ]; then ok=1; break; fi
    n=$((n+1)); sleep 3; done
  [ $ok = 1 ] || fail "rust_process_expected_${wr}_found_${rp}"
fi
DL=$(docker logs --since "$(insp "$DI" '{{.State.StartedAt}}')" "$DI" 2>&1) || DL=
[ "$(grep -cE 'DIARY_RUST_[A-Z]+: .* is not one of|invalid DIARY_RUST_[A-Z_]+ value' <<<"$DL" || true)" = 0 ] || fail switch_value_refused_by_diary
[ "$(grep -c 'Traceback' <<<"$DL" || true)" = 0 ] || fail traceback_in_diary_log
ids >"$B/identity-after.txt"; ch=$(idcmp "$B/identity-before.txt" "$B/identity-after.txt" | paste -sd, -); [ -z "$ch" ] || warn "other_container_changed:$ch"
if [ "$R" = 1 ]; then
  # #3252: the removal stands (a rollback never refuses); a Diary switch that needs the removed one is named, and the run ends
  # verified_with_warnings (exit 3) so the dependent key is rolled back next.
  rem_dep=$(diary_env_dep_gaps "$ENV" 2>/dev/null || true)
  if [ -n "$rem_dep" ]; then
    echo "WARN remaining_dependency_gap:${rem_dep// /,} (a Diary switch still set needs the one rolled back: roll it back too with diary-rollback-switch.sh)"
    WARN="${WARN}remaining_dependency_gap:${rem_dep// /,} "
  fi
fi
trap - ERR TERM INT
# A leaf's value before its flip, for diary-rollback-switch.sh (back to what it was).
if [[ "$KEY" == *_IMPL ]]; then if [ "$R" = 1 ]; then rm -f "$DF/state/$KEY.before"; else printf '%s\n' "$OLD" >"$DF/state/$KEY.before"; fi; fi
[ -z "$WARN" ] || st=verified_with_warnings; echo "switch=${st:-verified} $KEY=[$NEW] diary=$(insp "$DI" '{{.Id}}' | cut -c1-12) image=${IMG0:7:12} restarts=0 healthy rust_process=$(rust_procs) recreate_s=$(( $(kit_epoch) - t_up0 )) warnings=[$WARN] backup=$B $(kit_now)"
[ -z "$WARN" ] || exit 3
