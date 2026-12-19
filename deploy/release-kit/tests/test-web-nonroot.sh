#!/bin/bash
# Tests deploy/release-kit/check-web-nonroot.sh (#4317) using a stubbed docker binary.
set -euo pipefail

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
KIT=$(cd -- "$HERE/.." && pwd)
CHK="$KIT/check-web-nonroot.sh"

T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
mkdir -p "$T/bin"

cat >"$T/bin/docker" <<'STUB'
#!/bin/bash
case "$1" in
  image)
    if [ "${2:-}" = inspect ]; then
      printf '%s\n' "${STUB_IMG_USER-10001:10001}"
      exit "${STUB_IMG_RC:-0}"
    fi
    exit 1
    ;;
  inspect)
    printf '%s\n' "${STUB_CTR_USER-10001:10001}"
    exit "${STUB_CTR_RC:-0}"
    ;;
  run)
    if [[ "$*" == *"getent group noevia"* ]]; then
      printf '%s\n' "${STUB_GROUP-noevia:x:10001:}"
      exit "${STUB_GROUP_RC:-0}"
    fi
    printf '%s\n' "${STUB_PASSWD-noevia:x:10001:10001::/srv/noevia-home:/usr/sbin/nologin}"
    exit "${STUB_PASSWD_RC:-0}"
    ;;
  exec)
    printf '%b' "${STUB_PS-1 0 0 0 0 docker-init\n10 10001 10001 10001 10001 noevia-server\n11 10001 10001 10001 10001 node\n}"
    exit "${STUB_PS_RC:-0}"
    ;;
  *) exit 1 ;;
esac
STUB
chmod +x "$T/bin/docker"

PASS=0; FAIL=0
run_chk() {
  local desc="$1" want_rc="$2"; shift 2
  local out rc=0
  out=$(PATH="$T/bin:$PATH" "$@" 2>&1) || rc=$?
  if [ "$rc" = "$want_rc" ]; then
    echo "ok - $desc"
    PASS=$((PASS + 1))
  else
    echo "FAIL - $desc (got rc=$rc, want $want_rc): $out" >&2
    FAIL=$((FAIL + 1))
  fi
}

# 1. Passing image-only and image+container checks (default NOEVIA_WEB_UID=10001)
run_chk "image 10001:10001 passes" 0 bash "$CHK" cowork-web:test
run_chk "image+container 10001:10001 with pid1 docker-init + 10001:10001 procs passes" 0 bash "$CHK" cowork-web:test cowork-web-1

# 2. H3: Strict Config.User allowlist rejects empty, root, GID 0, :uid, Root, +0, whitespace, extra fields
for bad in "" "0" "0:0" "root" "Root" "root:root" "+0" "00" ":10001" "10001:" "10001:0" "10001:00" "10001:root" "10001:10001:extra" "100 01:10001" " 10001:10001" "10001" "noevia:0" "noevia:root" "<no value>"; do
  run_chk "image Config.User='$bad' fails" 1 env STUB_IMG_USER="$bad" bash "$CHK" cowork-web:test
  run_chk "container Config.User='$bad' fails" 1 env STUB_CTR_USER="$bad" bash "$CHK" cowork-web:test cowork-web-1
done

# 3. H3 & L1: Symbolic 'noevia' / 'noevia:noevia' verified against /etc/passwd and /etc/group
run_chk "noevia passes when passwd maps 10001:10001" 0 env STUB_IMG_USER="noevia" bash "$CHK" cowork-web:test
run_chk "noevia:noevia passes when passwd and group map 10001" 0 env STUB_IMG_USER="noevia:noevia" bash "$CHK" cowork-web:test
run_chk "noevia:noevia fails when /etc/group maps noevia to gid 0 (L1)" 1 env STUB_IMG_USER="noevia:noevia" STUB_GROUP="noevia:x:0:" bash "$CHK" cowork-web:test
run_chk "noevia fails when passwd maps 0:0" 1 env STUB_IMG_USER="noevia" STUB_PASSWD="noevia:x:0:0::/:/bin/sh" bash "$CHK" cowork-web:test
run_chk "noevia fails when passwd maps 10001:0" 1 env STUB_IMG_USER="noevia" STUB_PASSWD="noevia:x:10001:0::/:/bin/sh" bash "$CHK" cowork-web:test
run_chk "noevia fails when expected-uid is 10002" 1 env STUB_IMG_USER="noevia" bash "$CHK" --expected-uid 10002 cowork-web:test

# 4. M1: ps checks PID 1 for docker-init, uid/ruid/suid/gid, and requires >= 1 expected_uid process
run_chk "ps with root node fails" 1 env STUB_PS='1 0 0 0 0 docker-init\n10 0 0 0 0 node\n11 10001 10001 10001 10001 noevia-server\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps with spoofed docker-init at pid 42 fails" 1 env STUB_PS='42 0 0 0 0 docker-init\n11 10001 10001 10001 10001 noevia-server\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps with ruid=0 fails" 1 env STUB_PS='1 0 0 0 0 docker-init\n11 10001 0 10001 10001 noevia-server\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps with suid=0 fails" 1 env STUB_PS='1 0 0 0 0 docker-init\n11 10001 10001 0 10001 noevia-server\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps with gid=0 fails" 1 env STUB_PS='1 0 0 0 0 docker-init\n11 10001 10001 10001 0 noevia-server\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps with wrong uid 1000 fails" 1 env STUB_PS='1 0 0 0 0 docker-init\n11 1000 1000 1000 1000 node\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps with ONLY pid1 docker-init (no expected_uid proc) fails" 1 env STUB_PS='1 0 0 0 0 docker-init\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "empty ps output fails" 1 env STUB_PS='' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps exec error fails" 1 env STUB_PS_RC=1 bash "$CHK" cowork-web:test cowork-web-1

# 5. H1 & M2: --conf with NOEVIA_WEB_UID=10002 is actually honored (not lost in subshell); missing/bad fails closed
printf 'NOEVIA_WEB_UID=10002\n' > "$T/uid10002.conf"
run_chk "H1: --conf NOEVIA_WEB_UID=10002 rejects 10001:10001" 1 env STUB_IMG_USER=10001:10001 bash "$CHK" --conf "$T/uid10002.conf" cowork-web:test
run_chk "H1: --conf NOEVIA_WEB_UID=10002 accepts 10002:10002" 0 env STUB_IMG_USER=10002:10002 bash "$CHK" --conf "$T/uid10002.conf" cowork-web:test
run_chk "explicit missing --conf fails closed (64)" 64 bash "$CHK" --conf "$T/no-such.conf" cowork-web:test
run_chk "explicit missing KIT_CONF fails closed (64)" 64 env KIT_CONF="$T/no-such.conf" bash "$CHK" cowork-web:test
printf 'UNKNOWN_KEY=1\n' > "$T/bad.conf"
bad_out=$(PATH="$T/bin:$PATH" bash "$CHK" --conf "$T/bad.conf" cowork-web:test 2>&1) || bad_rc=$?
if [ "${bad_rc:-0}" = 1 ] && grep -q 'kit_error=conf_key_unknown:UNKNOWN_KEY' <<<"$bad_out"; then
  echo "ok - invalid --conf fails and prints kit_conf error"
  PASS=$((PASS + 1))
else
  echo "FAIL - invalid --conf did not print kit_conf error (rc=${bad_rc:-0}): $bad_out" >&2
  FAIL=$((FAIL + 1))
fi

# 6. UID mismatch or invalid expected UID fails
run_chk "UID mismatch (10002 vs default 10001) fails" 1 env STUB_IMG_USER=10002:10002 bash "$CHK" cowork-web:test
run_chk "expected-uid=0 refused (usage 64)" 64 bash "$CHK" --expected-uid 0 cowork-web:test

# 7. kit.conf.example sets NOEVIA_WEB_UID=10001
if grep -qx 'NOEVIA_WEB_UID=10001' "$KIT/kit.conf.example"; then
  echo "ok - kit.conf.example sets NOEVIA_WEB_UID=10001"
  PASS=$((PASS + 1))
else
  echo "FAIL - kit.conf.example missing NOEVIA_WEB_UID=10001" >&2
  FAIL=$((FAIL + 1))
fi

echo "test-web-nonroot: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
