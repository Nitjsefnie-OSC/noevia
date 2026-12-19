#!/bin/bash
# Tests deploy/release-kit/prep-web-nonroot.sh apply/restore (#4317 Phase 3 H1/H2/M1-M3/L1-L4) using synthetic temp files only.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
PREP="$HERE/../prep-web-nonroot.sh"
PY_APPLY="$HERE/../prep-web-nonroot-apply.py"

PASS=0; FAIL=0
run_t() {
  local desc="$1" want_rc="$2"; shift 2
  local out rc=0
  out="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -eq "$want_rc" ]; then
    PASS=$((PASS + 1))
  else
    echo "FAIL - $desc (got rc=$rc, want $want_rc): $out" >&2
    FAIL=$((FAIL + 1))
  fi
}

run_t_match() {
  local desc="$1" want_rc="$2" want_token="$3"; shift 3
  local out rc=0
  out="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -eq "$want_rc" ] && grep -qF "$want_token" <<<"$out"; then
    PASS=$((PASS + 1))
  else
    echo "FAIL - $desc (got rc=$rc, want $want_rc + '$want_token'): $out" >&2
    FAIL=$((FAIL + 1))
  fi
}

T="$(mktemp -d)"
trap 'chmod -R u+rwx "$T" 2>/dev/null || true; rm -rf "$T"' EXIT

MY_UID="$(id -u)"
MY_GID="$(id -g)"

mkdir -p "$T/root/dir/sub" "$T/other" "$T/noevia-diary"
printf 'a\n' > "$T/root/dir/sub/f1.txt"
printf 'b\n' > "$T/root/dir/f2.txt"
printf 'd\n' > "$T/noevia-diary/secret.txt"
chmod 0750 "$T/root/dir" "$T/root/dir/sub"
chmod 0644 "$T/root/dir/sub/f1.txt" "$T/root/dir/f2.txt" "$T/noevia-diary/secret.txt"

make_pair() {
  local pfile="$1" rfile="$2"
  shift 2
  printf '# prep-web-nonroot plan\n' > "$pfile"
  local rows=("$@")
  for r in "${rows[@]}"; do
    printf '%s\n' "$r" >> "$pfile"
  done
  local psha
  psha="$(sha256sum "$pfile" | awk '{print $1}')"
  printf '# prep-web-nonroot restore manifest plan_sha256=%s total_entries=%d\n' "$psha" "${#rows[@]}" > "$rfile"
  for r in "${rows[@]}"; do
    IFS=$'\t' read -r _ _ old_ug old_m new_ug new_m path <<<"$r"
    printf 'RESTORE\t%s\t%s\t%s\t%s\t%s\n' "$old_ug" "$old_m" "$new_ug" "$new_m" "$path" >> "$rfile"
  done
  printf '%s' "$psha"
}

# 1. Happy path: children-before-parents ordering + write-ahead INTENT before APPLIED + full restore
P1="$T/p1.tsv"; R1="$T/r1.tsv"; J1="$T/j1.tsv"
P1_SHA="$(make_pair "$P1" "$R1" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0750\t%s:%s\t0700\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir")" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0644\t%s:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/sub/f1.txt")" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0644\t%s:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R1_SHA="$(sha256sum "$R1" | awk '{print $1}')"

run_t "M1: apply succeeds with O_NOFOLLOW + fchmod + journal" 0 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P1" --plan-sha256 "$P1_SHA" --restore "$R1" --allow-root "$T/root" --journal "$J1"

# Verify children-before-parents ordering in journal (sub/f1.txt applied BEFORE dir)
first_applied="$(grep '^APPLIED' "$J1" | head -n 1 | awk -F'\t' '{print $6}')"
last_applied="$(grep '^APPLIED' "$J1" | tail -n 1 | awk -F'\t' '{print $6}')"
if [ "$first_applied" = "$T/root/dir/sub/f1.txt" ] && [ "$last_applied" = "$T/root/dir" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M1: children-before-parents ordering violated (first=$first_applied last=$last_applied)" >&2
  FAIL=$((FAIL + 1))
fi

# H2: Verify INTENT precedes APPLIED for the first row
j_line2="$(sed -n '2p' "$J1" | awk -F'\t' '{print $1}')"
j_line3="$(sed -n '3p' "$J1" | awk -F'\t' '{print $1}')"
if [ "$j_line2" = "INTENT" ] && [ "$j_line3" = "APPLIED" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - H2: journal must write INTENT before APPLIED (got $j_line2 then $j_line3)" >&2
  FAIL=$((FAIL + 1))
fi

# Verify restore (with --plan parity check) rolls everything back
run_t "M1/M2: restore with --plan rolls back applied rows" 0 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R1" --restore-sha256 "$R1_SHA" --plan "$P1" --allow-root "$T/root"
if [ "$(stat -c '%04a' "$T/root/dir/sub/f1.txt")" = "0644" ] && [ "$(stat -c '%04a' "$T/root/dir")" = "0750" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M1: restore did not restore original modes" >&2
  FAIL=$((FAIL + 1))
fi

# 2. Mid-Phase-2 failure triggers automatic journaled rollback, writes ROLLED_BACK, reports rolled/total (M3)
J2="$T/j2.tsv"
run_t_match "M3: mid-Phase-2 failure auto-rolls back and reports 1/1" 1 "auto_rolled_back=1/1" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 PREP_WEB_NONROOT_TEST_FAIL_AT=1 bash "$PREP" apply --plan "$P1" --plan-sha256 "$P1_SHA" --restore "$R1" --allow-root "$T/root" --journal "$J2"
if [ "$(stat -c '%04a' "$T/root/dir/sub/f1.txt")" = "0644" ] && grep -q "^ROLLED_BACK	.*$T/root/dir/sub/f1.txt$" "$J2"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M3: auto-rollback did not restore row 0 and record ROLLED_BACK" >&2
  FAIL=$((FAIL + 1))
fi
run_t "M3: restore --journal succeeds cleanly after auto-rollback marked ROLLED_BACK" 0 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R1" --restore-sha256 "$R1_SHA" --allow-root "$T/root" --journal "$J2"

# 3. Partial recovery via restore --allow-partial (row 0 at new mode, row 1 still at old mode)
chmod 0440 "$T/root/dir/sub/f1.txt"
run_t "M1: restore without --allow-partial fails on partial state" 1 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R1" --restore-sha256 "$R1_SHA" --allow-root "$T/root"
run_t "M1: restore --allow-partial recovers partial state cleanly" 0 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R1" --restore-sha256 "$R1_SHA" --allow-root "$T/root" --allow-partial
if [ "$(stat -c '%04a' "$T/root/dir/sub/f1.txt")" = "0644" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M1: restore --allow-partial did not restore row 0" >&2
  FAIL=$((FAIL + 1))
fi

chmod 0600 "$T/root/dir/sub/f1.txt"
run_t "M1: restore --allow-partial rejects unexpected third state (0600)" 1 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R1" --restore-sha256 "$R1_SHA" --allow-root "$T/root" --allow-partial
chmod 0644 "$T/root/dir/sub/f1.txt"

# 4. M2: Reject setuid (4755), setgid (2755), world-writable (0777/0666), non-allowlisted g+w (0670), CHOWN mode change, world-readable secret
P_SUID="$T/p_suid.tsv"; R_SUID="$T/r_suid.tsv"
P_SUID_SHA="$(make_pair "$P_SUID" "$R_SUID" \
  "$(printf 'CHOWN_CHMOD\ttest\t%s:%s\t0644\t%s:%s\t4755\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
run_t_match "M2: apply rejects setuid mode 4755" 1 "suid_sgid_mode_forbidden" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_SUID" --plan-sha256 "$P_SUID_SHA" --restore "$R_SUID" --allow-root "$T/root"

P_SGID="$T/p_sgid.tsv"; R_SGID="$T/r_sgid.tsv"
P_SGID_SHA="$(make_pair "$P_SGID" "$R_SGID" \
  "$(printf 'CHOWN_CHMOD\ttest\t%s:%s\t2755\t%s:%s\t0644\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_SGID_SHA="$(sha256sum "$R_SGID" | awk '{print $1}')"
run_t_match "M2: restore rejects setgid old mode 2755" 1 "suid_sgid_mode_forbidden" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_SGID" --restore-sha256 "$R_SGID_SHA" --allow-root "$T/root"

P_WW="$T/p_ww.tsv"; R_WW="$T/r_ww.tsv"
P_WW_SHA="$(make_pair "$P_WW" "$R_WW" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0644\t%s:%s\t0777\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_WW_SHA="$(sha256sum "$R_WW" | awk '{print $1}')"
run_t_match "M2: apply rejects world-writable mode 0777" 1 "world_writable_mode_forbidden" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_WW" --plan-sha256 "$P_WW_SHA" --restore "$R_WW" --allow-root "$T/root"

P_RWW="$T/p_rww.tsv"; R_RWW="$T/r_rww.tsv"
P_RWW_SHA="$(make_pair "$P_RWW" "$R_RWW" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0666\t%s:%s\t0644\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_RWW_SHA="$(sha256sum "$R_RWW" | awk '{print $1}')"
run_t_match "M2: restore rejects world-writable old mode 0666" 1 "world_writable_mode_forbidden" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_RWW" --restore-sha256 "$R_RWW_SHA" --allow-root "$T/root"

P_CHMOD_VIA_CHOWN="$T/p_cvc.tsv"; R_CHMOD_VIA_CHOWN="$T/r_cvc.tsv"
P_CHMOD_VIA_CHOWN_SHA="$(make_pair "$P_CHMOD_VIA_CHOWN" "$R_CHMOD_VIA_CHOWN" \
  "$(printf 'CHOWN\tstate_web\t%s:%s\t0644\t%s:%s\t0600\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
run_t_match "M2: apply rejects CHOWN row that changes mode" 1 "chown_mode_change_forbidden" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_CHMOD_VIA_CHOWN" --plan-sha256 "$P_CHMOD_VIA_CHOWN_SHA" --restore "$R_CHMOD_VIA_CHOWN" --allow-root "$T/root"

P_GW="$T/p_gw.tsv"; R_GW="$T/r_gw.tsv"
P_GW_SHA="$(make_pair "$P_GW" "$R_GW" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0644\t%s:%s\t0660\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
run_t_match "M2: apply rejects CHOWN_CHMOD setting group-writable 0660" 1 "group_writable_mode_forbidden" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_GW" --plan-sha256 "$P_GW_SHA" --restore "$R_GW" --allow-root "$T/root"

P_RGW="$T/p_rgw.tsv"; R_RGW="$T/r_rgw.tsv"
P_RGW_SHA="$(make_pair "$P_RGW" "$R_RGW" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0660\t%s:%s\t0644\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_RGW_SHA="$(sha256sum "$R_RGW" | awk '{print $1}')"
run_t_match "M2: restore without --plan rejects changing mode to g+w 0660" 1 "group_writable_mode_forbidden" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_RGW" --restore-sha256 "$R_RGW_SHA" --allow-root "$T/root"

P_WSEC="$T/p_wsec.tsv"; R_WSEC="$T/r_wsec.tsv"
P_WSEC_SHA="$(make_pair "$P_WSEC" "$R_WSEC" \
  "$(printf 'CHOWN_CHMOD\toffsite_backup_key\t%s:%s\t0644\t%s:%s\t0444\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
run_t_match "M2: apply rejects world-readable secret mode 0444" 1 "world_access_secret_mode_forbidden" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_WSEC" --plan-sha256 "$P_WSEC_SHA" --restore "$R_WSEC" --allow-root "$T/root"

# 5. M2: Reject duplicate target paths in apply and restore
P_DUP="$T/p_dup.tsv"; R_DUP="$T/r_dup.tsv"
P_DUP_SHA="$(make_pair "$P_DUP" "$R_DUP" \
  "$(printf 'CHOWN_CHMOD\ttest\t%s:%s\t0644\t%s:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")" \
  "$(printf 'CHOWN_CHMOD\ttest\t%s:%s\t0644\t%s:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_DUP_SHA="$(sha256sum "$R_DUP" | awk '{print $1}')"
run_t "M2: apply rejects duplicate target paths" 1 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_DUP" --plan-sha256 "$P_DUP_SHA" --restore "$R_DUP" --allow-root "$T/root"
run_t "M2: restore rejects duplicate target paths" 1 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_DUP" --restore-sha256 "$R_DUP_SHA" --allow-root "$T/root"

# 6. Symlink attack vectors (parent symlink, trailing-slash symlink, // Diary bypass, outside allow-root)
ln -s "$T/noevia-diary" "$T/root/linkdir"
for vec in \
  "parent_symlink:$T/root/linkdir/secret.txt" \
  "trailing_slash_symlink:$T/root/linkdir/" \
  "double_slash:$T/root//dir/f2.txt" \
  "dot_slash:$T/root/./dir/f2.txt" \
  "dotdot:$T/root/dir/../dir/f2.txt" \
  "outside_root:$T/other/x"; do
  name="${vec%%:*}"; badp="${vec#*:}"
  PB="$T/pb_${name}.tsv"; RB="$T/rb_${name}.tsv"
  PB_SHA="$(make_pair "$PB" "$RB" \
    "$(printf 'CHOWN_CHMOD\ttest\t%s:%s\t0644\t%s:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$badp")")"
  run_t "M1: apply refuses ${name}" 1 \
    env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$PB" --plan-sha256 "$PB_SHA" --restore "$RB" --allow-root "$T/root"
done

# 7. M1: --journal safety (parent symlink into diary, direct diary path, collide with --plan/--restore, FIFO)
run_t_match "M1: apply refuses --journal via parent symlink into diary" 1 "symlink_or_missing_component:journal:" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P1" --plan-sha256 "$P1_SHA" --restore "$R1" --allow-root "$T/root" --journal "$T/root/linkdir/secret.txt"
if [ "$(cat "$T/noevia-diary/secret.txt")" = "d" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M1: --journal parent symlink overwrote diary file!" >&2
  FAIL=$((FAIL + 1))
fi

run_t_match "M1: apply refuses --journal in diary path" 1 "diary_path_forbidden:journal" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P1" --plan-sha256 "$P1_SHA" --restore "$R1" --allow-root "$T/root" --journal "$T/noevia-diary/secret.txt"

run_t_match "M1: apply refuses --journal colliding with --restore" 1 "journal_collides_with_input" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P1" --plan-sha256 "$P1_SHA" --restore "$R1" --allow-root "$T/root" --journal "$R1"
if [ "$(sha256sum "$R1" | awk '{print $1}')" = "$R1_SHA" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M1: --journal == --restore truncated restore manifest!" >&2
  FAIL=$((FAIL + 1))
fi

run_t_match "M1: apply refuses --journal colliding with --plan" 1 "journal_collides_with_input" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P1" --plan-sha256 "$P1_SHA" --restore "$R1" --allow-root "$T/root" --journal "$P1"

mkfifo -m 0600 "$T/j_fifo"
run_t_match "M1: apply refuses FIFO --journal without blocking" 1 "journal_open_failed:" \
  timeout 5 env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P1" --plan-sha256 "$P1_SHA" --restore "$R1" --allow-root "$T/root" --journal "$T/j_fifo"

# 8. H2: restore --journal header/row/forged-path/INTENT/truncation checks (also kills M5)
P_JOK="$T/p_jok.tsv"; R_JOK="$T/r_jok.tsv"; J_OK="$T/j_ok.tsv"; J_BADSHA="$T/j_badsha.tsv"; J_BADROW="$T/j_badrow.tsv"; J_FORGED="$T/j_forged.tsv"; J_HDRONLY="$T/j_hdronly.tsv"; J_INTENT="$T/j_intent.tsv"
P_JOK_SHA="$(make_pair "$P_JOK" "$R_JOK" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0644\t%s:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/sub/f1.txt")" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0644\t%s:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_JOK_SHA="$(sha256sum "$R_JOK" | awk '{print $1}')"
run_t "M1: apply creates journal for restore --journal tests" 0 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_JOK" --plan-sha256 "$P_JOK_SHA" --restore "$R_JOK" --allow-root "$T/root" --journal "$J_OK"

cp "$J_OK" "$J_BADSHA"
sed -i 's/plan_sha256=[0-9a-f]\{64\}/plan_sha256=0000000000000000000000000000000000000000000000000000000000000000/' "$J_BADSHA"
run_t_match "M1: restore --journal rejects mismatched plan_sha256" 1 "journal_plan_sha_mismatch" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_BADSHA"

cp "$J_OK" "$J_BADROW"
sed -i 's/\t0440\t/\t0400\t/' "$J_BADROW"
run_t_match "M1: restore --journal rejects mismatched APPLIED row" 1 "journal_row_mismatch" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_BADROW"

# Forged unknown path in journal (kills M5)
cp "$J_OK" "$J_FORGED"
printf 'APPLIED\t%s:%s\t0644\t%s:%s\t0440\t%s/root/dir/ghost.txt\n' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T" >> "$J_FORGED"
run_t_match "L1/M5: restore --journal rejects forged path not in restore manifest" 1 "journal_path_not_in_restore" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_FORGED"

# Header-only truncated journal with mutated files MUST fail loudly and restore them (H2)
head -n 1 "$J_OK" > "$J_HDRONLY"
hdr_out=""
hdr_rc=0
hdr_out="$(env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_HDRONLY" 2>&1)" || hdr_rc=$?
if [ "$hdr_rc" -eq 1 ] && grep -qF "journal_incomplete" <<<"$hdr_out" && ! grep -qF "web_nonroot_prep=ok" <<<"$hdr_out" \
   && [ "$(stat -c '%04a' "$T/root/dir/sub/f1.txt")" = "0644" ] && [ "$(stat -c '%04a' "$T/root/dir/f2.txt")" = "0644" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - H2: header-only journal must fail loudly without ok and restore mutated files (rc=$hdr_rc out=$hdr_out)" >&2
  FAIL=$((FAIL + 1))
fi

# Unmatched INTENT where row 0 is at new (0440) and row 1 is still at old (0644) -> restore row 0 cleanly
chmod 0440 "$T/root/dir/sub/f1.txt"
printf '# prep-web-nonroot apply journal plan_sha256=%s\n' "$P_JOK_SHA" > "$J_INTENT"
printf 'INTENT\t%s:%s\t0644\t%s:%s\t0440\t%s/root/dir/sub/f1.txt\n' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T" >> "$J_INTENT"
printf 'INTENT\t%s:%s\t0644\t%s:%s\t0440\t%s/root/dir/f2.txt\n' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T" >> "$J_INTENT"
run_t "H2: restore --journal handles unmatched INTENT (restores new, skips old)" 0 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_INTENT"
if [ "$(stat -c '%04a' "$T/root/dir/sub/f1.txt")" = "0644" ] && [ "$(stat -c '%04a' "$T/root/dir/f2.txt")" = "0644" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - H2: unmatched INTENT row was not restored to 0644" >&2
  FAIL=$((FAIL + 1))
fi

# Full matching journal restore check
run_t "M1: apply creates files for matching restore --journal" 0 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_JOK" --plan-sha256 "$P_JOK_SHA" --restore "$R_JOK" --allow-root "$T/root" --journal "$J_OK"
run_t "M1: restore --journal accepts matching journal and restores mode" 0 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_OK"
if [ "$(stat -c '%04a' "$T/root/dir/f2.txt")" = "0644" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M1: restore --journal did not restore 0644" >&2
  FAIL=$((FAIL + 1))
fi

# 9. M1: O_NONBLOCK prevents hanging on a FIFO leaf and rejects it as unsupported file type
mkfifo -m 0644 "$T/root/dir/fifo_leaf"
P_FIFO="$T/p_fifo.tsv"; R_FIFO="$T/r_fifo.tsv"
P_FIFO_SHA="$(make_pair "$P_FIFO" "$R_FIFO" \
  "$(printf 'CHOWN_CHMOD\ttest\t%s:%s\t0644\t%s:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/fifo_leaf")")"
run_t "M1: apply rejects FIFO leaf without blocking" 1 \
  timeout 5 env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_FIFO" --plan-sha256 "$P_FIFO_SHA" --restore "$R_FIFO" --allow-root "$T/root"

# 10. L3: reject uid/gid 4294967295 and >= 2**32
P_MAXUG="$T/p_maxug.tsv"; R_MAXUG="$T/r_maxug.tsv"
P_MAXUG_SHA="$(make_pair "$P_MAXUG" "$R_MAXUG" \
  "$(printf 'CHOWN_CHMOD\tstate_web\t%s:%s\t0644\t4294967295:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_GID" "$T/root/dir/f2.txt")")"
run_t_match "L3: apply rejects uid 4294967295 ((uid_t)-1)" 1 "uid_gid_out_of_range" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_MAXUG" --plan-sha256 "$P_MAXUG_SHA" --restore "$R_MAXUG" --allow-root "$T/root"

# 11. Targeted Python unit tests: H1 (SystemExit/ApplyFail rollback), M3 mutant killer (Phase-2 re-stat drift), L3 (restore OSError), L4 (future annotations)
if python3 - "$PY_APPLY" "$T" "$MY_UID" "$MY_GID" "$P_JOK" "$P_JOK_SHA" "$R_JOK" "$R_JOK_SHA" <<'PYTEST'
import argparse
import importlib.util
import io
import os
import stat
import sys
from contextlib import redirect_stderr

py_path, tdir, my_uid_s, my_gid_s, p_jok, p_sha, r_jok, r_sha = sys.argv[1:]
os.environ["PREP_WEB_NONROOT_TEST_SKIP_CHOWN"] = "1"

# L4 check: future annotations present
with open(py_path, "r", encoding="utf-8") as f:
    src = f.read()
assert "from __future__ import annotations" in src, "missing from __future__ import annotations"

spec = importlib.util.spec_from_file_location("prep_apply", py_path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

f1 = os.path.join(tdir, "root/dir/sub/f1.txt")
f2 = os.path.join(tdir, "root/dir/f2.txt")
os.chmod(f1, 0o644)
os.chmod(f2, 0o644)

# H1: Phase-2 open_nofollow_path raising SystemExit (e.g. symlink swap) MUST still roll back row 0
orig_open = mod.open_nofollow_path
call_n = {"exec": 0}
def swap_second_exec(p, ctx, *, raise_err=False):
    if ctx == "apply_exec":
        call_n["exec"] += 1
        if call_n["exec"] == 2:
            mod.fail(f"missing_or_symlink:{ctx}:{p}")
    return orig_open(p, ctx, raise_err=raise_err)

mod.open_nofollow_path = swap_second_exec
j_h1 = os.path.join(tdir, "j_h1.tsv")
err = io.StringIO()
try:
    with redirect_stderr(err):
        mod.cmd_apply(argparse.Namespace(plan=p_jok, plan_sha256=p_sha, restore=r_jok, allow_root=[os.path.join(tdir, "root")], journal=j_h1))
    raise AssertionError("expected SystemExit")
except SystemExit as e:
    assert e.code == 1
mod.open_nofollow_path = orig_open
assert (os.stat(f1).st_mode & 0o7777) == 0o644, "H1: row 0 not rolled back after SystemExit!"
assert "auto_rolled_back=1/1" in err.getvalue(), f"H1: unexpected stderr: {err.getvalue()}"
with open(j_h1, "r", encoding="utf-8") as jf:
    jtext = jf.read()
assert "ROLLED_BACK\t" in jtext, "H1/M3: ROLLED_BACK missing from journal"

# M3 mutant killer (apply): Phase-2 re-stat inode drift MUST trigger phase2_drift + rollback
os.chmod(f1, 0o644)
os.chmod(f2, 0o644)
drift_n = {"exec": 0}
def fake_drift_apply(p, ctx, *, raise_err=False):
    fd, st = orig_open(p, ctx, raise_err=raise_err)
    if ctx == "apply_exec":
        drift_n["exec"] += 1
        if drift_n["exec"] == 2:
            class FakeSt:
                st_dev = st.st_dev
                st_ino = st.st_ino + 999999
                st_uid = st.st_uid
                st_gid = st.st_gid
                st_mode = st.st_mode
            return fd, FakeSt()
    return fd, st

mod.open_nofollow_path = fake_drift_apply
j_dr = os.path.join(tdir, "j_dr.tsv")
err = io.StringIO()
try:
    with redirect_stderr(err):
        mod.cmd_apply(argparse.Namespace(plan=p_jok, plan_sha256=p_sha, restore=r_jok, allow_root=[os.path.join(tdir, "root")], journal=j_dr))
    raise AssertionError("expected SystemExit")
except SystemExit as e:
    assert e.code == 1
mod.open_nofollow_path = orig_open
assert "phase2_drift:" in err.getvalue(), f"M3 mutant survived (apply): {err.getvalue()}"
assert (os.stat(f1).st_mode & 0o7777) == 0o644, "M3: row 0 not rolled back on apply drift!"

# M3 mutant killer (restore): Phase-2 re-stat inode drift MUST fail with phase2_restore_drift
os.chmod(f1, 0o440)
os.chmod(f2, 0o440)
rdrift_n = {"exec": 0}
def fake_drift_restore(p, ctx, *, raise_err=False):
    fd, st = orig_open(p, ctx, raise_err=raise_err)
    if ctx == "restore_exec":
        rdrift_n["exec"] += 1
        if rdrift_n["exec"] == 1:
            class FakeSt:
                st_dev = st.st_dev
                st_ino = st.st_ino + 999999
                st_uid = st.st_uid
                st_gid = st.st_gid
                st_mode = st.st_mode
            return fd, FakeSt()
    return fd, st

mod.open_nofollow_path = fake_drift_restore
err = io.StringIO()
try:
    with redirect_stderr(err):
        mod.cmd_restore(argparse.Namespace(restore=r_jok, restore_sha256=r_sha, plan="", allow_root=[os.path.join(tdir, "root")], journal="", allow_partial=False))
    raise AssertionError("expected SystemExit")
except SystemExit as e:
    assert e.code == 1
mod.open_nofollow_path = orig_open
assert "phase2_restore_drift:" in err.getvalue(), f"M3 mutant survived (restore): {err.getvalue()}"

# L3: cmd_restore Phase-2 OSError must fail cleanly (no raw traceback)
orig_mutate = mod.mutate_fd
def fail_mutate(*a, **kw):
    raise PermissionError("simulated_eperm")
mod.mutate_fd = fail_mutate
err = io.StringIO()
try:
    with redirect_stderr(err):
        mod.cmd_restore(argparse.Namespace(restore=r_jok, restore_sha256=r_sha, plan="", allow_root=[os.path.join(tdir, "root")], journal="", allow_partial=False))
    raise AssertionError("expected SystemExit")
except SystemExit as e:
    assert e.code == 1
mod.mutate_fd = orig_mutate
assert "phase2_restore_failed:" in err.getvalue() and "restored=0/2" in err.getvalue(), f"L3: unexpected stderr: {err.getvalue()}"
os.chmod(f1, 0o644)
os.chmod(f2, 0o644)
PYTEST
then
  PASS=$((PASS + 1))
else
  echo "FAIL - Python targeted tests (H1/M3/L3/L4) failed" >&2
  FAIL=$((FAIL + 1))
fi


# 12. R2-M1: restore --plan MUST still run validate_apply_modes and keep g+w allowlist
P_R2M1="$T/p_r2m1.tsv"; R_R2M1="$T/r_r2m1.tsv"
P_R2M1_SHA="$(make_pair "$P_R2M1" "$R_R2M1"   "$(printf 'CHOWN	offsite_backup_key	%s:%s	0775	%s:%s	0644	%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_R2M1_SHA="$(sha256sum "$R_R2M1" | awk '{print $1}')"
chmod 0644 "$T/root/dir/f2.txt"
run_t_match "R2-M1: restore --plan rejects CHOWN changing mode to 0775" 1 "chown_mode_change_forbidden"   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_R2M1" --restore-sha256 "$R_R2M1_SHA" --plan "$P_R2M1" --allow-root "$T/root"
if [ "$(stat -c '%04a' "$T/root/dir/f2.txt")" = "0644" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - R2-M1: restore --plan modified f2.txt to non-0644!" >&2
  FAIL=$((FAIL + 1))
fi

P_R2M1B="$T/p_r2m1b.tsv"; R_R2M1B="$T/r_r2m1b.tsv"
P_R2M1B_SHA="$(make_pair "$P_R2M1B" "$R_R2M1B"   "$(printf 'CHOWN_CHMOD	state_web	%s:%s	0775	%s:%s	0644	%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_R2M1B_SHA="$(sha256sum "$R_R2M1B" | awk '{print $1}')"
run_t_match "R2-M1: restore --plan rejects CHOWN_CHMOD with non-allowlisted g+w file mode 0775" 1 "group_writable_mode_forbidden"   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_R2M1B" --restore-sha256 "$R_R2M1B_SHA" --plan "$P_R2M1B" --allow-root "$T/root"

# 13. R2-M2: --journal colliding with a target path or target hardlink MUST fail without overwriting target
printf 'TOP_SECRET_R2M2
' > "$T/root/dir/secret_tgt.txt"
chmod 0600 "$T/root/dir/secret_tgt.txt"
P_R2M2="$T/p_r2m2.tsv"; R_R2M2="$T/r_r2m2.tsv"
P_R2M2_SHA="$(make_pair "$P_R2M2" "$R_R2M2"   "$(printf 'CHOWN_CHMOD	offsite_backup_key	%s:%s	0600	%s:%s	0400	%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/secret_tgt.txt")")"
run_t_match "R2-M2: apply refuses --journal equal to target file" 1 "journal_collides_with_input"   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_R2M2" --plan-sha256 "$P_R2M2_SHA" --restore "$R_R2M2" --allow-root "$T/root" --journal "$T/root/dir/secret_tgt.txt"
ln "$T/root/dir/secret_tgt.txt" "$T/j_tgt_hl"
run_t_match "R2-M2: apply refuses --journal hardlinked to target file" 1 "journal_collides_with_input"   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_R2M2" --plan-sha256 "$P_R2M2_SHA" --restore "$R_R2M2" --allow-root "$T/root" --journal "$T/j_tgt_hl"
if [ "$(cat "$T/root/dir/secret_tgt.txt")" = "TOP_SECRET_R2M2" ] && [ "$(stat -c '%04a' "$T/root/dir/secret_tgt.txt")" = "0600" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - R2-M2: secret target file was overwritten or chmodded!" >&2
  FAIL=$((FAIL + 1))
fi

# Kills mutant R2-M2_skip_journal_forbidden_ids: hardlink to --restore passed as --journal
ln "$R1" "$T/j_restore_hl"
run_t_match "R2-L3/M2: apply refuses --journal hardlinked to --restore" 1 "journal_collides_with_input"   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P1" --plan-sha256 "$P1_SHA" --restore "$R1" --allow-root "$T/root" --journal "$T/j_restore_hl"
if [ "$(sha256sum "$R1" | awk '{print $1}')" = "$R1_SHA" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - R2-L3/M2: hardlinked --journal truncated --restore!" >&2
  FAIL=$((FAIL + 1))
fi

# 14. R2-L1: mid-line truncated journal without trailing newline MUST fail loudly (never ok)
J_NONL="$T/j_nonl.tsv"
printf '# prep-web-nonroot apply journal plan_sha256=%s
INTENT	%s:%s	0750	%s:%s	0750	%s/root/dir'   "$P1_SHA" "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T" > "$J_NONL"
run_t_match "R2-L1: restore --journal rejects journal missing trailing newline" 1 "journal_truncated_no_newline"   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R1" --restore-sha256 "$R1_SHA" --allow-root "$T/root" --journal "$J_NONL"

# 15. R2-L2: egress_issuer world-readable mode rejected; KeyboardInterrupt in Phase 2 triggers rollback
P_EISS="$T/p_eiss.tsv"; R_EISS="$T/r_eiss.tsv"
P_EISS_SHA="$(make_pair "$P_EISS" "$R_EISS"   "$(printf 'CHOWN_CHMOD	egress_issuer	%s:%s	0644	%s:%s	0444	%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
run_t_match "R2-L2: apply rejects world-readable egress_issuer mode 0444" 1 "world_access_secret_mode_forbidden"   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_EISS" --plan-sha256 "$P_EISS_SHA" --restore "$R_EISS" --allow-root "$T/root"

# 16. R2-L3/M3 mutant killer: ROLLED_BACK row not at old state MUST fail restore_drift
chmod 0440 "$T/root/dir/sub/f1.txt"
chmod 0644 "$T/root/dir/f2.txt"
J_RBDRIFT="$T/j_rbdrift.tsv"
printf '# prep-web-nonroot apply journal plan_sha256=%s
ROLLED_BACK	%s:%s	0644	%s:%s	0440	%s/root/dir/sub/f1.txt
'   "$P_JOK_SHA" "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T" > "$J_RBDRIFT"
run_t_match "R2-L3/M3: restore --journal fails when ROLLED_BACK row is not at old" 1 "rolled_back_not_at_old"   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_RBDRIFT"
chmod 0644 "$T/root/dir/sub/f1.txt"

# 17. R2-L3/M4 mutant killer: CHOWN preserving g+w 0660 on non-allowlisted category MUST fail
chmod 0660 "$T/root/dir/f2.txt"
P_GWCAT="$T/p_gwcat.tsv"; R_GWCAT="$T/r_gwcat.tsv"
P_GWCAT_SHA="$(make_pair "$P_GWCAT" "$R_GWCAT"   "$(printf 'CHOWN	offsite_backup_key	%s:%s	0660	%s:%s	0660	%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
run_t_match "R2-L3/M4: apply rejects g+w CHOWN on non-allowlisted category offsite_backup_key" 1 "group_writable_mode_forbidden"   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_GWCAT" --plan-sha256 "$P_GWCAT_SHA" --restore "$R_GWCAT" --allow-root "$T/root"
chmod 0644 "$T/root/dir/f2.txt"

# 18. R2-L2: KeyboardInterrupt in Phase 2 step 1 triggers auto-rollback + ROLLED_BACK
if python3 - "$PY_APPLY" "$T" "$P_JOK" "$P_JOK_SHA" "$R_JOK" <<'PYKI'
import argparse, importlib.util, io, os, sys
from contextlib import redirect_stderr
py_path, tdir, p_jok, p_sha, r_jok = sys.argv[1:]
os.environ["PREP_WEB_NONROOT_TEST_SKIP_CHOWN"] = "1"
spec = importlib.util.spec_from_file_location("prep_apply_ki", py_path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
f1 = os.path.join(tdir, "root/dir/sub/f1.txt")
f2 = os.path.join(tdir, "root/dir/f2.txt")
os.chmod(f1, 0o644)
os.chmod(f2, 0o644)
orig_open = mod.open_nofollow_path
cnt = {"exec": 0}
def ki_second(p, ctx, *, raise_err=False):
    if ctx == "apply_exec":
        cnt["exec"] += 1
        if cnt["exec"] == 2:
            raise KeyboardInterrupt("simulated_sigint")
    return orig_open(p, ctx, raise_err=raise_err)
mod.open_nofollow_path = ki_second
j_ki = os.path.join(tdir, "j_ki.tsv")
err = io.StringIO()
try:
    with redirect_stderr(err):
        mod.cmd_apply(argparse.Namespace(plan=p_jok, plan_sha256=p_sha, restore=r_jok, allow_root=[os.path.join(tdir, "root")], journal=j_ki))
    raise AssertionError("expected SystemExit")
except SystemExit as e:
    assert e.code == 1
assert (os.stat(f1).st_mode & 0o7777) == 0o644, "R2-L2: KeyboardInterrupt did not roll back row 0!"
assert "auto_rolled_back=1/1" in err.getvalue(), f"R2-L2: bad stderr: {err.getvalue()}"
with open(j_ki, "r", encoding="utf-8") as jf:
    assert "ROLLED_BACK	" in jf.read(), "R2-L2: missing ROLLED_BACK after KeyboardInterrupt"
PYKI
then
  PASS=$((PASS + 1))
else
  echo "FAIL - R2-L2: KeyboardInterrupt rollback test failed" >&2
  FAIL=$((FAIL + 1))
fi

# 19. Stage-3: WAL apply/restore round-trip for code_worktree_helper_token pinned to 0440
WT_TOK_DIR="$T/root/secrets"
WT_TOK="$WT_TOK_DIR/code-worktree-helper.token"
mkdir -p "$WT_TOK_DIR"
printf 'STAGE3_WAL_TOKEN_SENTINEL_1234567890ABCDEFGH\n' > "$WT_TOK"
chmod 0640 "$WT_TOK"

P_WT="$T/p_wt.tsv"; R_WT="$T/r_wt.tsv"; J_WT="$T/j_wt.tsv"
P_WT_SHA="$(make_pair "$P_WT" "$R_WT" \
  "$(printf 'CHOWN_CHMOD\tcode_worktree_helper_token\t%s:%s\t0640\t0:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_GID" "$WT_TOK")")"
R_WT_SHA="$(sha256sum "$R_WT" | cut -d' ' -f1)"

run_t_match "Stage-3 WAL: apply transitions code_worktree_helper_token 0640 -> 0440" 0 "web_nonroot_prep=ok mode=apply applied=1" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_WT" --plan-sha256 "$P_WT_SHA" --restore "$R_WT" --allow-root "$T/root" --journal "$J_WT"

wt_mode_after="$(stat -c '%04a' "$WT_TOK")"
if [ "$wt_mode_after" = "0440" ] \
  && grep -qF "$(printf 'INTENT\t%s:%s\t0640\t0:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_GID" "$WT_TOK")" "$J_WT" \
  && grep -qF "$(printf 'APPLIED\t%s:%s\t0640\t0:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_GID" "$WT_TOK")" "$J_WT"; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 WAL: expected mode 0440 + INTENT/APPLIED in journal (got mode=$wt_mode_after)" >&2
  FAIL=$((FAIL + 1))
fi

run_t_match "Stage-3 WAL: restore --journal restores code_worktree_helper_token 0440 -> 0640" 0 "web_nonroot_prep=ok mode=restore restored=1" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_WT" --restore-sha256 "$R_WT_SHA" --plan "$P_WT" --allow-root "$T/root" --journal "$J_WT"

wt_mode_restored="$(stat -c '%04a' "$WT_TOK")"
if [ "$wt_mode_restored" = "0640" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - Stage-3 WAL: expected restored mode 0640 (got $wt_mode_restored)" >&2
  FAIL=$((FAIL + 1))
fi

# 20. Stage-3: apply.py pins shared_root_web_gid tokens strictly to 0:<gid> 0440 (rejects 0640, 0400, 0660, 0444 and non-root owner)
for pair in \
  "0640:code_worktree_helper_token_mode_must_be_0440" \
  "0400:code_worktree_helper_token_mode_must_be_0440" \
  "0660:group_writable_mode_forbidden" \
  "0444:world_access_secret_mode_forbidden"; do
  bad_wt_m="${pair%%:*}"
  bad_wt_err="${pair#*:}"
  P_WTB="$T/p_wtb_${bad_wt_m}.tsv"; R_WTB="$T/r_wtb_${bad_wt_m}.tsv"
  P_WTB_SHA="$(make_pair "$P_WTB" "$R_WTB" \
    "$(printf 'CHOWN_CHMOD\tcode_worktree_helper_token\t%s:%s\t0640\t0:%s\t%s\t%s' "$MY_UID" "$MY_GID" "$MY_GID" "$bad_wt_m" "$WT_TOK")")"
  run_t_match "Stage-3 WAL: apply rejects non-0440 target mode ${bad_wt_m} on code_worktree_helper_token" 1 "$bad_wt_err" \
    env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_WTB" --plan-sha256 "$P_WTB_SHA" --restore "$R_WTB" --allow-root "$T/root"
done

for shared_cat in code_worktree_helper_token tick_executor_token; do
  P_SBO="$T/p_sbo_${shared_cat}.tsv"; R_SBO="$T/r_sbo_${shared_cat}.tsv"
  P_SBO_SHA="$(make_pair "$P_SBO" "$R_SBO" \
    "$(printf 'CHOWN_CHMOD\t%s\t%s:%s\t0640\t%s:%s\t0440\t%s' "$shared_cat" "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$WT_TOK")")"
  run_t_match "Stage-3 policy: apply rejects non-root owner on ${shared_cat}" 1 "${shared_cat}_owner_must_be_root_and_nonroot_gid" \
    env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_SBO" --plan-sha256 "$P_SBO_SHA" --restore "$R_SBO" --allow-root "$T/root"
done

# Legacy 0640 on tick_executor_token is check-only; apply must reject 0640.
P_TK640="$T/p_tk640.tsv"; R_TK640="$T/r_tk640.tsv"
P_TK640_SHA="$(make_pair "$P_TK640" "$R_TK640" \
  "$(printf 'CHOWN_CHMOD\ttick_executor_token\t%s:%s\t0640\t0:%s\t0640\t%s' "$MY_UID" "$MY_GID" "$MY_GID" "$WT_TOK")")"
run_t_match "Stage-3 policy: apply rejects legacy 0640 on tick_executor_token" 1 "tick_executor_token_mode_must_be_0440" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_TK640" --plan-sha256 "$P_TK640_SHA" --restore "$R_TK640" --allow-root "$T/root"

# 21. Stage-3 reader-derived policy: apply.py enforces non-root owner + 0400 on web-only secrets and round-trips restore --plan --journal
WO_DIR="$T/root/config"
mkdir -p "$WO_DIR"
for wo_cat in offsite_backup_key hermes_dashboard_token n8n_owner_login project_store_token; do
  WO_F="$WO_DIR/${wo_cat}.sec"
  printf 'synthetic-web-only-secret\n' > "$WO_F"
  chmod 0600 "$WO_F"
  for bad_wo_m in 0440 0640; do
    P_WOB="$T/p_wob_${wo_cat}_${bad_wo_m}.tsv"; R_WOB="$T/r_wob_${wo_cat}_${bad_wo_m}.tsv"
    P_WOB_SHA="$(make_pair "$P_WOB" "$R_WOB" \
      "$(printf 'CHOWN_CHMOD\t%s\t%s:%s\t0600\t%s:%s\t%s\t%s' "$wo_cat" "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$bad_wo_m" "$WO_F")")"
    run_t_match "Stage-3 policy: apply rejects ${bad_wo_m} on web-only ${wo_cat}" 1 "${wo_cat}_mode_must_be_owner_only_0400" \
      env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_WOB" --plan-sha256 "$P_WOB_SHA" --restore "$R_WOB" --allow-root "$T/root"
  done
  P_WOU="$T/p_wou_${wo_cat}.tsv"; R_WOU="$T/r_wou_${wo_cat}.tsv"
  P_WOU_SHA="$(make_pair "$P_WOU" "$R_WOU" \
    "$(printf 'CHOWN_CHMOD\t%s\t%s:%s\t0600\t0:%s\t0400\t%s' "$wo_cat" "$MY_UID" "$MY_GID" "$MY_GID" "$WO_F")")"
  run_t_match "Stage-3 policy: apply rejects root owner on web-only ${wo_cat}" 1 "${wo_cat}_owner_must_be_nonroot" \
    env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_WOU" --plan-sha256 "$P_WOU_SHA" --restore "$R_WOU" --allow-root "$T/root"
  P_WOK="$T/p_wok_${wo_cat}.tsv"; R_WOK="$T/r_wok_${wo_cat}.tsv"; J_WOK="$T/j_wok_${wo_cat}.tsv"
  P_WOK_SHA="$(make_pair "$P_WOK" "$R_WOK" \
    "$(printf 'CHOWN_CHMOD\t%s\t%s:%s\t0600\t%s:%s\t0400\t%s' "$wo_cat" "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$WO_F")")"
  R_WOK_SHA="$(sha256sum "$R_WOK" | cut -d' ' -f1)"
  run_t_match "Stage-3 policy: apply accepts 0400 on web-only ${wo_cat}" 0 "web_nonroot_prep=ok mode=apply applied=1" \
    env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_WOK" --plan-sha256 "$P_WOK_SHA" --restore "$R_WOK" --allow-root "$T/root" --journal "$J_WOK"
  run_t_match "Stage-3 policy: restore --plan --journal restores web-only ${wo_cat} 0400 -> 0600" 0 "web_nonroot_prep=ok mode=restore restored=1" \
    env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_WOK" --restore-sha256 "$R_WOK_SHA" --plan "$P_WOK" --allow-root "$T/root" --journal "$J_WOK"
  if [ "$(stat -c '%04a' "$WO_F")" = "0600" ]; then
    PASS=$((PASS + 1))
  else
    echo "FAIL - Stage-3 policy: expected restored mode 0600 on ${wo_cat}" >&2
    FAIL=$((FAIL + 1))
  fi
done

# 22. Stage-3 policy: apply.py rejects root owner on egress_control dir and current.key
EC_DIR="$T/root/egress-policy"
mkdir -p "$EC_DIR"
chmod 0750 "$EC_DIR"
EC_KEY="$EC_DIR/current.key"
printf 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n' > "$EC_KEY"
chmod 0640 "$EC_KEY"
P_ECD="$T/p_ecd.tsv"; R_ECD="$T/r_ecd.tsv"
P_ECD_SHA="$(make_pair "$P_ECD" "$R_ECD" \
  "$(printf 'CHOWN_CHMOD\tegress_control\t%s:%s\t0750\t0:%s\t0750\t%s' "$MY_UID" "$MY_GID" "$MY_GID" "$EC_DIR")")"
run_t_match "Stage-3 policy: apply rejects root owner on egress_control dir" 1 "egress_control_dir_owner_must_be_nonroot" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_ECD" --plan-sha256 "$P_ECD_SHA" --restore "$R_ECD" --allow-root "$T/root"
P_ECK="$T/p_eck.tsv"; R_ECK="$T/r_eck.tsv"
P_ECK_SHA="$(make_pair "$P_ECK" "$R_ECK" \
  "$(printf 'CHOWN_CHMOD\tegress_control\t%s:%s\t0640\t0:%s\t0440\t%s' "$MY_UID" "$MY_GID" "$MY_GID" "$EC_KEY")")"
run_t_match "Stage-3 policy: apply rejects root owner on egress_control key" 1 "egress_control_owner_must_be_nonroot" \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_ECK" --plan-sha256 "$P_ECK_SHA" --restore "$R_ECK" --allow-root "$T/root" 

echo "test-prep-web-nonroot-apply: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
