#!/bin/bash
# Tests deploy/release-kit/prep-web-nonroot.sh apply/restore (#4317 Phase 3 M1/M2) using synthetic temp files only.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
PREP="$HERE/../prep-web-nonroot.sh"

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

# 1. Happy path: children-before-parents ordering + O_NOFOLLOW fchmod + full restore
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

# Verify restore rolls everything back
run_t "M1: restore rolls back applied rows" 0 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R1" --restore-sha256 "$R1_SHA" --allow-root "$T/root"
if [ "$(stat -c '%04a' "$T/root/dir/sub/f1.txt")" = "0644" ] && [ "$(stat -c '%04a' "$T/root/dir")" = "0750" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M1: restore did not restore original modes" >&2
  FAIL=$((FAIL + 1))
fi

# 2. Mid-Phase-2 failure triggers automatic journaled rollback of row 0!
J2="$T/j2.tsv"
run_t "M1: mid-Phase-2 failure exits 1 and auto-rolls back earlier row" 1 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 PREP_WEB_NONROOT_TEST_FAIL_AT=1 bash "$PREP" apply --plan "$P1" --plan-sha256 "$P1_SHA" --restore "$R1" --allow-root "$T/root" --journal "$J2"
if [ "$(stat -c '%04a' "$T/root/dir/sub/f1.txt")" = "0644" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M1: auto-rollback did not restore row 0 after mid-Phase-2 failure" >&2
  FAIL=$((FAIL + 1))
fi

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

# --allow-partial still rejects unexpected third mode (0600)
chmod 0600 "$T/root/dir/sub/f1.txt"
run_t "M1: restore --allow-partial rejects unexpected third state (0600)" 1 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R1" --restore-sha256 "$R1_SHA" --allow-root "$T/root" --allow-partial
chmod 0644 "$T/root/dir/sub/f1.txt"

# 4. M2: Reject setuid (4755) and setgid (2755) in apply and restore
P_SUID="$T/p_suid.tsv"; R_SUID="$T/r_suid.tsv"
P_SUID_SHA="$(make_pair "$P_SUID" "$R_SUID" \
  "$(printf 'CHOWN_CHMOD\ttest\t%s:%s\t0644\t%s:%s\t4755\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_SUID_SHA="$(sha256sum "$R_SUID" | awk '{print $1}')"
run_t "M2: apply rejects setuid mode 4755" 1 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_SUID" --plan-sha256 "$P_SUID_SHA" --restore "$R_SUID" --allow-root "$T/root"

P_SGID="$T/p_sgid.tsv"; R_SGID="$T/r_sgid.tsv"
P_SGID_SHA="$(make_pair "$P_SGID" "$R_SGID" \
  "$(printf 'CHOWN_CHMOD\ttest\t%s:%s\t2755\t%s:%s\t0644\t%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_SGID_SHA="$(sha256sum "$R_SGID" | awk '{print $1}')"
run_t "M2: restore rejects setgid old mode 2755" 1 \
  env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_SGID" --restore-sha256 "$R_SGID_SHA" --allow-root "$T/root"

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


# 7. M1: restore --journal validates header plan_sha256 and row parity
P_JOK="$T/p_jok.tsv"; R_JOK="$T/r_jok.tsv"; J_OK="$T/j_ok.tsv"; J_BADSHA="$T/j_badsha.tsv"; J_BADROW="$T/j_badrow.tsv"
P_JOK_SHA="$(make_pair "$P_JOK" "$R_JOK"   "$(printf 'CHOWN_CHMOD	state_web	%s:%s	0644	%s:%s	0440	%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/f2.txt")")"
R_JOK_SHA="$(sha256sum "$R_JOK" | awk '{print $1}')"
run_t "M1: apply creates journal for restore --journal test" 0   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_JOK" --plan-sha256 "$P_JOK_SHA" --restore "$R_JOK" --allow-root "$T/root" --journal "$J_OK"
cp "$J_OK" "$J_BADSHA"
sed -i 's/plan_sha256=[0-9a-f]\{64\}/plan_sha256=0000000000000000000000000000000000000000000000000000000000000000/' "$J_BADSHA"
run_t "M1: restore --journal rejects mismatched plan_sha256" 1   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_BADSHA"
cp "$J_OK" "$J_BADROW"
sed -i 's/	0440	/	0400	/' "$J_BADROW"
run_t "M1: restore --journal rejects mismatched APPLIED row" 1   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_BADROW"
run_t "M1: restore --journal accepts matching journal and restores mode" 0   env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" restore --restore "$R_JOK" --restore-sha256 "$R_JOK_SHA" --allow-root "$T/root" --journal "$J_OK"
if [ "$(stat -c '%04a' "$T/root/dir/f2.txt")" = "0644" ]; then
  PASS=$((PASS + 1))
else
  echo "FAIL - M1: restore --journal did not restore 0644" >&2
  FAIL=$((FAIL + 1))
fi

# 8. M1: O_NONBLOCK prevents hanging on a FIFO leaf and rejects it as unsupported file type
mkfifo -m 0644 "$T/root/dir/fifo_leaf"
P_FIFO="$T/p_fifo.tsv"; R_FIFO="$T/r_fifo.tsv"
P_FIFO_SHA="$(make_pair "$P_FIFO" "$R_FIFO"   "$(printf 'CHOWN_CHMOD	test	%s:%s	0644	%s:%s	0440	%s' "$MY_UID" "$MY_GID" "$MY_UID" "$MY_GID" "$T/root/dir/fifo_leaf")")"
run_t "M1: apply rejects FIFO leaf without blocking" 1   timeout 5 env PREP_WEB_NONROOT_TEST_SKIP_CHOWN=1 bash "$PREP" apply --plan "$P_FIFO" --plan-sha256 "$P_FIFO_SHA" --restore "$R_FIFO" --allow-root "$T/root"

echo "test-prep-web-nonroot-apply: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
