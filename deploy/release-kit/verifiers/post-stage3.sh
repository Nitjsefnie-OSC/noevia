#!/usr/bin/env bash
# Stage-3 Post-Cutover Verification Script (unprivileged web 10001:10001 + sealed sidecars).
#
#   - NEVER touches <APP_DATA_DIR>/state/diary or any sealed Diary store.
#   - Verifies egress-control dir/key at Stage-3 10001:1006 (0750/0440) with SHA-256 unchanged.
#   - Verifies ALL Stage-3 containers (web, code-worktree-helper, cli-runner, tick-executor,
#     code-verify, code-sandbox, egress-rs) and confirms cowork-diary-1 is untouched.
#   - Applies the Stage-3 one-shot code-verify exemption: cowork-code-verify-1 may be running
#     with RestartCount=0, or restarting with ExitCode=0.
#   - Verifies web-only secret files (10001:10001 0400) and shared tokens (0:10001 0440) via
#     metadata only. Never prints secrets or key material.
#   - Verifies web/cowork.db integrity, schema hash, and table row counts ONLY:
#       * Append-only / live-growing tables (default: audit_events, audit, run_events,
#         agent_decision_events, agent_feed_messages, runs, run_steps; override via
#         POST_STAGE3_GROWING_TABLES or --growing-tables) are checked as count >= before.
#       * All other (static) tables are checked as count == before.
#
# Usage:
#   post-stage3.sh [options] <PRE_STAGE3_BACKUP_DIR>
#
# Required (via flag or env):
#   --app-data-dir DIR       APP_DATA_DIR
#   --web-version SHA        STAGE3_WEB_VERSION
#   --web-image-id ID        STAGE3_WEB_IMAGE_ID
#   --cli-runner-tag TAG     STAGE3_CLI_RUNNER_TAG
#   --helper-tag TAG         STAGE3_HELPER_TAG
#   --sandbox-tag TAG        STAGE3_SANDBOX_TAG
#   --egress-image-id ID     STAGE3_EGRESS_IMAGE_ID
#   --diary-image-id ID      STAGE3_DIARY_IMAGE_ID
#
# Optional (via flag or env):
#   --release-prep-dir DIR   STAGE3_RELEASE_PREP_DIR (default: <APP_DATA_DIR>/release-prep/<short-sha>)
#   --kit-dir DIR            STAGE3_KIT_DIR (default: script directory)
#   --web-port PORT          STAGE3_WEB_PORT (default: 8021)
#   --dav-port PORT          STAGE3_DAV_PORT (default: 8031)
#   --hardening-mode MODE    WEB_HARDENING_MODE (default: unprivileged)
#   --expect-rust-supervisor {0,1,auto}  EXPECT_RUST_SUPERVISOR (default: auto)
#   --growing-tables CSV     POST_STAGE3_GROWING_TABLES
#   --min-tables N           POST_STAGE3_MIN_TABLES (default: 9)
#   -h, --help               Show this help and exit
set -u

usage() {
  sed -n "2,40p" "$0" | sed "s/^# \{0,1\}//"
}

A="${APP_DATA_DIR:-}"
SCRIPT_DIR="$(cd -- "$(dirname -- "$0")" && pwd)"
STAGE="${STAGE3_KIT_DIR:-$SCRIPT_DIR}"
K="${STAGE3_RELEASE_PREP_DIR:-}"
V="${STAGE3_WEB_VERSION:-}"
WANT_WEB_IMAGE="${STAGE3_WEB_IMAGE_ID:-}"
WANT_CLI_TAG="${STAGE3_CLI_RUNNER_TAG:-}"
WANT_HELPER_TAG="${STAGE3_HELPER_TAG:-}"
WANT_SANDBOX_TAG="${STAGE3_SANDBOX_TAG:-}"
WANT_EGRESS_ID="${STAGE3_EGRESS_IMAGE_ID:-}"
WANT_DIARY_ID="${STAGE3_DIARY_IMAGE_ID:-}"
WEB_PORT="${STAGE3_WEB_PORT:-8021}"
DAV_PORT="${STAGE3_DAV_PORT:-8031}"
HARDENING_MODE="${WEB_HARDENING_MODE:-unprivileged}"
EXPECT_RUST_SUPERVISOR="${EXPECT_RUST_SUPERVISOR:-auto}"
GROWING_TABLES="${POST_STAGE3_GROWING_TABLES:-audit_events,audit,run_events,agent_decision_events,agent_feed_messages,runs,run_steps}"
MIN_TABLES="${POST_STAGE3_MIN_TABLES:-9}"
B=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --app-data-dir) A="${2:?missing value for $1}"; shift 2 ;;
    --release-prep-dir) K="${2:?missing value for $1}"; shift 2 ;;
    --kit-dir) STAGE="${2:?missing value for $1}"; shift 2 ;;
    --web-version) V="${2:?missing value for $1}"; shift 2 ;;
    --web-image-id) WANT_WEB_IMAGE="${2:?missing value for $1}"; shift 2 ;;
    --cli-runner-tag) WANT_CLI_TAG="${2:?missing value for $1}"; shift 2 ;;
    --helper-tag) WANT_HELPER_TAG="${2:?missing value for $1}"; shift 2 ;;
    --sandbox-tag) WANT_SANDBOX_TAG="${2:?missing value for $1}"; shift 2 ;;
    --egress-image-id) WANT_EGRESS_ID="${2:?missing value for $1}"; shift 2 ;;
    --diary-image-id) WANT_DIARY_ID="${2:?missing value for $1}"; shift 2 ;;
    --web-port) WEB_PORT="${2:?missing value for $1}"; shift 2 ;;
    --dav-port) DAV_PORT="${2:?missing value for $1}"; shift 2 ;;
    --hardening-mode) HARDENING_MODE="${2:?missing value for $1}"; shift 2 ;;
    --expect-rust-supervisor) EXPECT_RUST_SUPERVISOR="${2:?missing value for $1}"; shift 2 ;;
    --growing-tables) GROWING_TABLES="${2:?missing value for $1}"; shift 2 ;;
    --min-tables) MIN_TABLES="${2:?missing value for $1}"; shift 2 ;;
    --) shift; break ;;
    -*) echo "error: unknown option: $1" >&2; usage >&2; exit 2 ;;
    *)
      if [ -z "$B" ]; then
        B="$1"; shift
      else
        echo "error: unexpected positional argument: $1" >&2; usage >&2; exit 2
      fi
      ;;
  esac
done

if [ -z "$B" ] && [ "$#" -gt 0 ]; then
  B="$1"; shift
fi

missing=""
for pair in \
  "PRE_STAGE3_BACKUP_DIR:$B" \
  "APP_DATA_DIR:$A" \
  "STAGE3_WEB_VERSION:$V" \
  "STAGE3_WEB_IMAGE_ID:$WANT_WEB_IMAGE" \
  "STAGE3_CLI_RUNNER_TAG:$WANT_CLI_TAG" \
  "STAGE3_HELPER_TAG:$WANT_HELPER_TAG" \
  "STAGE3_SANDBOX_TAG:$WANT_SANDBOX_TAG" \
  "STAGE3_EGRESS_IMAGE_ID:$WANT_EGRESS_ID" \
  "STAGE3_DIARY_IMAGE_ID:$WANT_DIARY_ID"; do
  name="${pair%%:*}"
  val="${pair#*:}"
  if [ -z "$val" ]; then
    missing="${missing} ${name}"
  fi
done
if [ -n "$missing" ]; then
  echo "error: missing required argument(s)/env:${missing}" >&2
  usage >&2
  exit 2
fi
case "$EXPECT_RUST_SUPERVISOR" in
  0|1|auto) ;;
  *)
    echo "error: --expect-rust-supervisor must be 0, 1, or auto" >&2
    exit 2
    ;;
esac

A="${A%/}"
SHORT_V="${V:0:8}"
K="${K:-$A/release-prep/$SHORT_V}"
KD="$A/egress-control"
CLI_VER="${WANT_CLI_TAG##*:}"
HELPER_VER="${WANT_HELPER_TAG##*:}"
SANDBOX_VER="${WANT_SANDBOX_TAG##*:}"

is_growing_table() {
  local needle="$1"
  local IFS=,
  local item
  for item in $GROWING_TABLES; do
    item="${item#"${item%%[![:space:]]*}"}"
    item="${item%"${item##*[![:space:]]}"}"
    [ "$item" = "$needle" ] && return 0
  done
  return 1
}

F=0
fail() { echo "POST_STAGE3_FAIL $*"; F=1; }
ok() { echo "ok $*"; }

date -u

# 1. Pre-cutover backup artifacts present (never includes Diary)
for f in "$B/key-before.sha256" "$B/keydir-before.stat" "$B/egress-control-dir.tar.gz" "$B/state-web.pre-stage3.tar.gz" "$B/before-web.schema" "$B/before-web.counts"; do
  [ -s "$f" ] && [ -r "$f" ] && ok "backup_present $(basename "$f")" || fail "missing_backup_input $f"
done

# 2. cowork-web-1 state, image, hardening gate
WEB_CFG_IMG="$(docker inspect -f '{{.Config.Image}}' cowork-web-1 2>/dev/null || true)"
WEB_IMG_ID="$(docker inspect -f '{{.Image}}' cowork-web-1 2>/dev/null || true)"
WEB_STATE="$(docker inspect -f '{{.State.Status}} {{.State.Health.Status}} {{.RestartCount}}' cowork-web-1 2>/dev/null || true)"
[ "$WEB_CFG_IMG" = "cowork-web:$V" ] && ok web_tag || fail "web_tag got=${WEB_CFG_IMG:-none}"
[ "$WEB_IMG_ID" = "$WANT_WEB_IMAGE" ] && ok web_image_id || fail "web_image_id got=${WEB_IMG_ID:-none}"
[ "$WEB_STATE" = "running healthy 0" ] && ok web_running_healthy_rc0 || fail "web_state got=${WEB_STATE:-none}"

if bash "$STAGE/check-web-nonroot.sh" --mode "$HARDENING_MODE" "$WEB_CFG_IMG" cowork-web-1 >/dev/null 2>&1; then
  ok "check_web_nonroot_${HARDENING_MODE}"
else
  fail "check_web_nonroot_${HARDENING_MODE}"
fi

VWS=""
for cand in "$SCRIPT_DIR/verify-web-supervisor.sh" "$STAGE/verifiers/verify-web-supervisor.sh" "$STAGE/verify-web-supervisor.sh"; do
  if [ -f "$cand" ]; then
    VWS="$cand"
    break
  fi
done
if [ -z "$VWS" ]; then
  fail "verify_web_supervisor_missing"
elif bash "$VWS" --container cowork-web-1 --expect-active "$EXPECT_RUST_SUPERVISOR" "$WEB_CFG_IMG" >/dev/null 2>&1; then
  ok "verify_web_supervisor_${EXPECT_RUST_SUPERVISOR}"
else
  fail "verify_web_supervisor_${EXPECT_RUST_SUPERVISOR}"
fi

# 3. Sealed sidecars & Stage-3 containers (explicitly allows Stage-3 recreates; checks diary untouched)
if bash "$STAGE/check-code-worktree-helper.sh" --expected-uid 10001 --expected-gid 10001 cowork-code-worktree-helper-1 >/dev/null 2>&1; then
  ok check_code_worktree_helper
else
  fail check_code_worktree_helper
fi
[ "$(docker inspect -f '{{.Config.Image}}' cowork-code-worktree-helper-1 2>/dev/null || true)" = "$WANT_HELPER_TAG" ] \
  && ok helper_tag || fail helper_tag

CLI_STATE="$(docker inspect -f '{{.State.Status}} {{.RestartCount}}' cowork-cli-runner-1 2>/dev/null || true)"
CLI_IMG="$(docker inspect -f '{{.Config.Image}}' cowork-cli-runner-1 2>/dev/null || true)"
[ "$CLI_IMG" = "$WANT_CLI_TAG" ] && ok "cli_runner_tag $CLI_IMG" || fail "cli_runner_tag got=${CLI_IMG:-none}"
[ "$CLI_STATE" = "running 0" ] && ok cli_runner_running_rc0 || fail "cli_runner_state got=${CLI_STATE:-none}"
CLI_ERRS="$(docker logs cowork-cli-runner-1 2>&1 | grep -Eci 'Operation not permitted|EPERM|EACCES|could not start' || true)"
[ "${CLI_ERRS:-0}" -eq 0 ] && ok cli_runner_zero_eperm || fail "cli_runner_eperm_lines=$CLI_ERRS"
if docker exec cowork-web-1 sh -c 'test -r /run/noevia-cli/cap.key && test -S /run/noevia-cli/runner.sock' >/dev/null 2>&1; then
  ok web_sees_cli_runner_key_and_sock
else
  fail web_cannot_access_cli_runner
fi

TICK_STATE="$(docker inspect -f '{{.State.Status}} {{.RestartCount}}' cowork-tick-executor-1 2>/dev/null || true)"
[ "$TICK_STATE" = "running 0" ] && ok tick_executor_running_rc0 || fail "tick_executor_state got=${TICK_STATE:-none}"
TICK_ERRS="$(docker logs cowork-tick-executor-1 2>&1 | grep -Eci 'Operation not permitted|EPERM|EACCES|Permission denied|startup refused|Traceback|FATAL' || true)"
[ "${TICK_ERRS:-0}" -eq 0 ] && ok tick_executor_zero_errors || fail "tick_executor_error_lines=$TICK_ERRS"
if docker exec cowork-web-1 sh -c 'test -r /run/tick-executor-secrets/token && test -S /run/tick-executor/tick.sock' >/dev/null 2>&1; then
  ok web_sees_tick_executor_token_and_sock
else
  fail web_cannot_access_tick_executor
fi

for svc in cowork-code-sandbox-1 cowork-code-verify-1 cowork-egress-rs-1; do
  if [ "$svc" = "cowork-code-verify-1" ]; then
    # Stage-3 one-shot code-verify exemption: accept running with rc=0, or restarting after clean exit 0.
    st="$(docker inspect -f '{{.State.Status}} {{.RestartCount}} {{.State.ExitCode}}' "$svc" 2>/dev/null || true)"
    read -r v_status v_rc v_exit <<<"$st"
    if { [ "${v_status:-}" = "running" ] || [ "${v_status:-}" = "restarting" ]; } \
       && [[ "${v_rc:-}" =~ ^[0-9]+$ ]] \
       && { [ "$v_rc" -eq 0 ] || [ "${v_exit:-}" = "0" ]; }; then
      ok "${svc}_state_ok status=${v_status} rc=${v_rc} exit=${v_exit}"
    else
      fail "${svc}_state got=${st:-none}"
    fi
  else
    st="$(docker inspect -f '{{.State.Status}} {{.RestartCount}}' "$svc" 2>/dev/null || true)"
    [ "$st" = "running 0" ] && ok "${svc}_running_rc0" || fail "${svc}_state got=${st:-none}"
  fi
done
[ "$(docker inspect -f '{{.Config.Image}}' cowork-code-sandbox-1 2>/dev/null || true)" = "$WANT_SANDBOX_TAG" ] && ok sandbox_tag || fail sandbox_tag
[ "$(docker inspect -f '{{.Config.Image}}' cowork-code-verify-1 2>/dev/null || true)" = "$WANT_SANDBOX_TAG" ] && ok verify_tag || fail verify_tag
[ "$(docker inspect -f '{{.Image}}' cowork-egress-rs-1 2>/dev/null || true)" = "$WANT_EGRESS_ID" ] && ok egress_retained || fail egress_image
[ "$(docker inspect -f '{{.Image}}' cowork-diary-1 2>/dev/null || true)" = "$WANT_DIARY_ID" ] && ok diary_retained_untouched || fail diary_image

# 4. Live web assets match image
docker exec cowork-web-1 sh -c 'cd /app/dist && find . -type f | LC_ALL=C sort | xargs sha256sum' > "$K/live-assets.stage3.sha256" || fail live_assets
docker run --rm --network none --pull never --entrypoint sh "cowork-web:$V" -c 'cd /app/dist && find . -type f | LC_ALL=C sort | xargs sha256sum' > "$K/image-assets.stage3.sha256" || fail image_assets
[ -s "$K/live-assets.stage3.sha256" ] && cmp -s "$K/live-assets.stage3.sha256" "$K/image-assets.stage3.sha256" \
  && ok "assets_match_image files=$(wc -l < "$K/live-assets.stage3.sha256")" || fail assets_mismatch

# 5. Readiness + fail-closed signed-out probes
curl -s --max-time 5 "http://127.0.0.1:${WEB_PORT}/api/ready" | jq -e --arg v "$V" '.ready==true and .version==$v' >/dev/null && ok ready_version || fail ready_version
[ "$(curl -s --max-time 5 -o /dev/null -w '%{http_code}' "http://127.0.0.1:${WEB_PORT}/api/health")" = 401 ] && ok health_requires_auth_401 || fail health_not_401
# While any account's Diary key is locked, the app refuses signed-out callers with this fixed 403 instead of 401 (still a
# refusal). It counts only when a lock file is there (counted, never read) and the answer is exactly this text.
LOCKS="$(find "$A/state/web/users" -mindepth 2 -maxdepth 2 -type f -name hermes-diary-tainted.json 2>/dev/null | wc -l)"
LOCK_REFUSAL='{"code":"diary_tainted_external_refused","error":"diary_tainted_external_refused"}403'
refused() { [[ "$1" == *401 ]] || { [ "$LOCKS" -ge 1 ] && [ "$1" = "$LOCK_REFUSAL" ]; }; } # $1 = body, then the code
[ "$LOCKS" = 0 ] || ok "diary_locks=$LOCKS (signed-out refusals may be the fixed 403)"
c="$(curl -s --max-time 5 -w '%{http_code}' "http://127.0.0.1:${WEB_PORT}/api/projects")"
refused "$c" && ok "projects_refused ${c: -3}" || fail projects_not_401
O="$(awk -F= '$1=="PUBLIC_ORIGIN"{print $2}' "$A/config/.env")"
for mp in POST:/api/admin/secrets/rotate PUT:/api/models/idle-unload PUT:/api/models/preset GET:/api/model-manager/settings PUT:/api/routing-default GET:/api/reasoning-settings GET:/api/models/reranker PUT:/api/models/reranker DELETE:/api/models/reranker PUT:/api/auto-roles GET:/api/models/calibration POST:/api/models/reranker GET:/api/models/qa-no-such-model GET:/api/specialists GET:/api/spaces POST:/api/specialists POST:/api/spaces GET:/api/specialists/qa-none/events POST:/api/models/prune-missing POST:/api/chat POST:/api/tool-approvals/ap-qa-none POST:/api/diary/local-exchange POST:/api/models/autotune; do
  c="$(curl -s --max-time 5 -w '%{http_code}' -X "${mp%%:*}" -H "Origin: $O" -H 'content-type: application/json' --data-binary '{}' "http://127.0.0.1:${WEB_PORT}${mp#*:}")"
  refused "$c" && ok "signed_out_refused $mp ${c: -3}" || fail "signed_out $mp=${c: -3}"
done

# 6. Web logs + egress control handshake & Stage-3 10001:1006 key shape (hash unchanged)
L="$(docker logs cowork-web-1 2>&1)"
[ "$(grep -cF '"event":"egress.control_ready"' <<<"$L")" -ge 1 ] && ok control_ready || fail control_ready_missing
[ "$(grep -c 'readiness or initialisation failed' <<<"$L")" = 0 ] && ok no_init_failure || fail init_failed
[ "$(awk '/"event":"egress.issuer_started"/{n++; k=/"key":"kept"/} END{print n+0":"k+0}' <<<"$L")" = 1:1 ] && ok issuer_kept_once || fail issuer_not_kept_once
[ "$(grep -cF '"event":"egress.control_rekeyed"' <<<"$L")" = 0 ] && ok no_rekey || fail "rekeyed=$(grep -cF '"event":"egress.control_rekeyed"' <<<"$L")"
[ "$(grep -cE '"event":"egress\.(issuer_unavailable|key_superseded|control_rekey_refused)"' <<<"$L")" = 0 ] && ok issuer_no_refusal || fail issuer_refusal_logged
[ "$(grep -cE 'EPERM|EACCES|Permission denied|EROFS|FATAL' <<<"$L")" = 0 ] && ok web_zero_perm_fatal_errors || fail web_perm_fatal_logged

[ "$(sha256sum "$KD/current.key" | cut -d' ' -f1)" = "$(cat "$B/key-before.sha256")" ] && ok key_unchanged || fail key_changed
[ "$(stat -c '%u:%g:%a:%h:%F' "$KD/current.key")" = '10001:1006:440:1:regular file' ] && ok key_shape_10001_1006_440 || fail "key_shape got=$(stat -c '%u:%g:%a:%h:%F' "$KD/current.key")"
[ "$(stat -c '%u:%g:%a:%F' "$KD")" = '10001:1006:750:directory' ] && ok keydir_shape_10001_1006_750 || fail "keydir_shape got=$(stat -c '%u:%g:%a:%F' "$KD")"
[ "$(stat -c '%u:%a:%F' "$KD/issuer")" = '10001:700:directory' ] && ok issuer_dir_10001_700 || fail "issuer_dir got=$(stat -c '%u:%a:%F' "$KD/issuer")"
[ "$(stat -c '%u:%a:%h:%F' "$KD/issuer/code-egress-issuer.json")" = '10001:600:1:regular file' ] && ok issuer_state_10001_600 || fail "issuer_state got=$(stat -c '%u:%a:%h:%F' "$KD/issuer/code-egress-issuer.json")"

# 7. Secret-file Stage-3 ownership & mode metadata check (NEVER prints contents)
for wf in "$A/config/offsite-backup.key" "$A/config/hermes-dashboard.token"; do
  if [ -e "$wf" ]; then
    st="$(stat -c '%u:%g:%a:%F' "$wf" 2>/dev/null || true)"
    [ "$st" = "10001:10001:400:regular file" ] && ok "web_only_secret $(basename "$wf") $st" || fail "web_only_secret $(basename "$wf") got=$st"
  fi
done
# n8n-owner-login.json is optional when n8n is retired and unmounted from cowork-web-1;
# only enforce ownership/mode when /run/n8n/owner-login.json is actually mounted.
n8n_login_wf="$A/config/n8n-owner-login.json"
if docker inspect -f '{{range .Mounts}}{{.Destination}}{{"\n"}}{{end}}' cowork-web-1 2>/dev/null | grep -qxF '/run/n8n/owner-login.json'; then
  if [ -e "$n8n_login_wf" ]; then
    st="$(stat -c '%u:%g:%a:%F' "$n8n_login_wf" 2>/dev/null || true)"
    [ "$st" = "10001:10001:400:regular file" ] && ok "web_only_secret $(basename "$n8n_login_wf") $st" || fail "web_only_secret $(basename "$n8n_login_wf") got=$st"
  else
    fail "web_only_secret $(basename "$n8n_login_wf") missing_while_mounted"
  fi
else
  ok "web_only_secret $(basename "$n8n_login_wf") skipped_unmounted"
fi
SHARED_MODE=440
[ "$HARDENING_MODE" = "reduced-root" ] && SHARED_MODE=640
for sf in "$A/secrets/code-worktree-helper.token" "$A/secrets/tick-executor.token"; do
  if [ -e "$sf" ]; then
    st="$(stat -c '%u:%g:%a:%F' "$sf" 2>/dev/null || true)"
    [ "$st" = "0:10001:${SHARED_MODE}:regular file" ] && ok "shared_secret $(basename "$sf") $st" || fail "shared_secret $(basename "$sf") got=$st want=0:10001:${SHARED_MODE}:regular file"
  fi
done

# 8. Native owners + DAV listener + background jobs
grep -qF 'Diary file sharing listener on port' <<<"$L" && ok dav_listener_started || fail dav_listener_not_started
c="$(curl -s --max-time 5 -o /dev/null -w '%{http_code}' -X PROPFIND -H 'Host: qa-wrong-authority.invalid' "http://127.0.0.1:${DAV_PORT}/dav/qa-probe/")"
[ "$c" = 421 ] && ok dav_listener_answers_421 || fail "dav_listener $c"
! grep -qF 'embedding background idle' <<<"$L" && ok embedding_background_running || fail embedding_background_idle
! grep -qF 'chat mirror schedule idle' <<<"$L" && ok chat_mirror_running || fail chat_mirror_idle

# 9. SQLite integrity & row counts for web/cowork.db ONLY (NEVER touches sealed Diary stores)
r="$(timeout 180 sqlite3 -readonly "$A/state/web/cowork.db" 'PRAGMA integrity_check;')"
[ "$r" = ok ] && ok "integrity web/cowork.db" || fail "integrity web/cowork.db: $r"
sqlite3 -readonly "$A/state/web/cowork.db" 'SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY 1,2;' \
  | sha256sum | cut -d' ' -f1 | cmp -s - "$B/before-web.schema" && ok web_schema_same || fail web_schema_changed
nc=0
while IFS=$'\t' read -r t n; do
  [ -n "${t:-}" ] || continue
  nc=$((nc + 1))
  m="$(sqlite3 -readonly "$A/state/web/cowork.db" "select count(*) from \"$t\"")" || { fail "count_query $t"; continue; }
  if is_growing_table "$t"; then
    # Append-only / live-growing table: rows may accumulate during cutover verification.
    if [[ "$m" =~ ^[0-9]+$ ]] && [[ "$n" =~ ^[0-9]+$ ]] && [ "$m" -ge "$n" ]; then
      ok "count_ge $t $n->$m"
    else
      fail "count_shrunk $t $n->$m"
    fi
  else
    # Static table across cutover: exact equality required.
    [ "$m" = "$n" ] && ok "count_eq $t $m" || fail "count_changed $t $n->$m"
  fi
done < "$B/before-web.counts"
[ "$nc" -ge "$MIN_TABLES" ] && [ "$nc" = "$(wc -l < "$B/before-web.counts")" ] && ok "counts_checked=$nc" || fail "counts_checked=$nc"

# 10. Stage-3 config & version pins
[ "$(readlink -e "$A/current")" = "$A/releases/$V" ] && ok current_link || fail current_link
[ "$(awk -F= '$1=="COWORK_VERSION"{print $2}' "$A/config/.env")" = "$V" ] && ok env_web_version || fail env_web_version
[ "$(awk -F= '$1=="NOEVIA_WEB_UID"{print $2}' "$A/config/.env")" = 10001 ] && ok env_web_uid_10001 || fail env_web_uid
[ "$(awk -F= '$1=="CLI_RUNNER_VERSION"{print $2}' "$A/config/.env")" = "$CLI_VER" ] && ok env_cli_runner_version || fail env_cli_runner_version
[ "$(awk -F= '$1=="CODE_SANDBOX_VERSION"{print $2}' "$A/config/.env")" = "$SANDBOX_VER" ] && ok env_code_sandbox_version || fail env_code_sandbox_version
[ "$(awk -F= '$1=="CODE_WORKTREE_HELPER_VERSION"{print $2}' "$A/config/.env")" = "$HELPER_VER" ] && ok env_helper_version || fail env_helper_version
[ "$(awk -F= '$1=="WEB_HARDENING_MODE"{print $2}' "$K/kit.conf")" = "$HARDENING_MODE" ] && ok "kit_conf_${HARDENING_MODE}" || fail kit_conf_mode

if [ "$F" = 0 ]; then
  echo "post_stage3=verified release=$V"
  exit 0
else
  echo "post_stage3=FAILED release=$V"
  exit 1
fi
