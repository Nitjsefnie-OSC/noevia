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
  exec)
    printf '%b' "${STUB_PS-0 docker-init\n10001 noevia-server\n10001 node\n}"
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
run_chk "image+container 10001:10001 with docker-init + 10001 procs passes" 0 bash "$CHK" cowork-web:test cowork-web-1

# 2. Empty or root Config.User fails for both image and container
for bad in "" "0" "0:0" "root" "root:root" "00"; do
  run_chk "image Config.User='$bad' fails" 1 env STUB_IMG_USER="$bad" bash "$CHK" cowork-web:test
  run_chk "container Config.User='$bad' fails" 1 env STUB_CTR_USER="$bad" bash "$CHK" cowork-web:test cowork-web-1
done

# 3. Root process other than docker-init fails
run_chk "ps with root node fails" 1 env STUB_PS='0 docker-init\n0 node\n10001 noevia-server\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps with root noevia-server fails" 1 env STUB_PS='0 docker-init\n0 noevia-server\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps with root bash fails" 1 env STUB_PS='0 bash\n10001 node\n' bash "$CHK" cowork-web:test cowork-web-1
run_chk "empty ps output fails" 1 env STUB_PS='' bash "$CHK" cowork-web:test cowork-web-1
run_chk "ps exec error fails" 1 env STUB_PS_RC=1 bash "$CHK" cowork-web:test cowork-web-1

# 4. UID mismatch or invalid expected UID fails
run_chk "UID mismatch (10002 vs default 10001) fails" 1 env STUB_IMG_USER=10002:10002 bash "$CHK" cowork-web:test
run_chk "expected-uid=0 refused (usage 64)" 64 bash "$CHK" --expected-uid 0 cowork-web:test

# 5. kit.conf.example sets NOEVIA_WEB_UID=10001
if grep -qx 'NOEVIA_WEB_UID=10001' "$KIT/kit.conf.example"; then
  echo "ok - kit.conf.example sets NOEVIA_WEB_UID=10001"
  PASS=$((PASS + 1))
else
  echo "FAIL - kit.conf.example missing NOEVIA_WEB_UID=10001" >&2
  FAIL=$((FAIL + 1))
fi

echo "test-web-nonroot: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
