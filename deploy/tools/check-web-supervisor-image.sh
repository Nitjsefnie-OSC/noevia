#!/usr/bin/env bash
# Verify that a built web image ships the release-built Rust web supervisor
# (/usr/local/bin/noevia-web-supervisor, sbstndalton/noevia#4205):
#   1. WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 /usr/local/bin/noevia-web-supervisor --check
#      must exit 0 (proves the test-only `tests` feature hook is absent from the shipped binary).
#   2. `--check` stdout must contain `web-supervisor: pair ok` and `RLIMIT_CORE=0/0 dumpable=0`.
#   3. NOEVIA_WEB_SUPERVISOR_RUST=1 bash /app/web-supervisor.sh --check must exec the binary
#      and produce the same passing check, and an invalid switch value must refuse (exit 2)
#      without echoing the value.
#
# Usage: check-web-supervisor-image.sh <image>
set -euo pipefail

image="${1:-}"
if [ -z "$image" ]; then
  echo "usage: check-web-supervisor-image.sh <image>" >&2
  exit 2
fi

run_base=(
  docker run --rm --pull never --network none --read-only
  --cap-drop ALL --security-opt no-new-privileges
  --user 10001:10001
)

# 1 & 2: Direct binary check with the test-only hook env var set.
out="$(
  "${run_base[@]}" \
    -e WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 \
    --entrypoint /usr/local/bin/noevia-web-supervisor \
    "$image" --check
)" || {
  echo "error: $image: WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 noevia-web-supervisor --check failed" >&2
  exit 1
}

if ! grep -qF "web-supervisor: pair ok" <<<"$out"; then
  echo "error: $image: noevia-web-supervisor --check did not print 'web-supervisor: pair ok'" >&2
  printf '%s\n' "$out" >&2
  exit 1
fi
if ! grep -qF "RLIMIT_CORE=0/0 dumpable=0" <<<"$out"; then
  echo "error: $image: noevia-web-supervisor --check did not print 'RLIMIT_CORE=0/0 dumpable=0'" >&2
  printf '%s\n' "$out" >&2
  exit 1
fi

# 3: Verify the opt-in switch path in /app/web-supervisor.sh execs the Rust binary cleanly
#    and fails closed on invalid values without echoing them.
sw_out="$(
  "${run_base[@]}" \
    -e NOEVIA_WEB_SUPERVISOR_RUST=1 \
    -e WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 \
    --entrypoint bash \
    "$image" /app/web-supervisor.sh --check
)" || {
  echo "error: $image: NOEVIA_WEB_SUPERVISOR_RUST=1 /app/web-supervisor.sh --check failed" >&2
  exit 1
}
if ! grep -qF "RLIMIT_CORE=0/0 dumpable=0" <<<"$sw_out"; then
  echo "error: $image: NOEVIA_WEB_SUPERVISOR_RUST=1 /app/web-supervisor.sh --check did not print 'RLIMIT_CORE=0/0 dumpable=0'" >&2
  printf '%s\n' "$sw_out" >&2
  exit 1
fi

set +e
bad_err="$(
  "${run_base[@]}" \
    -e NOEVIA_WEB_SUPERVISOR_RUST=SECRET_INVALID_SENTINEL \
    --entrypoint bash \
    "$image" /app/web-supervisor.sh 2>&1
)"
bad_rc=$?
set -e
if [ "$bad_rc" -ne 2 ]; then
  echo "error: $image: invalid NOEVIA_WEB_SUPERVISOR_RUST expected exit 2, got $bad_rc" >&2
  printf '%s\n' "$bad_err" >&2
  exit 1
fi
if grep -qF "SECRET_INVALID_SENTINEL" <<<"$bad_err"; then
  echo "error: $image: invalid NOEVIA_WEB_SUPERVISOR_RUST echoed its value" >&2
  exit 1
fi

# 4 (#4250 L2): NOEVIA_WEB_SUPERVISOR_BIN and NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE must be unset in
#    the image's default Config.Env AND NOEVIA_WEB_SUPERVISOR_BIN must be refused at runtime
#    (even if NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE=1 is passed), because the shipped binary is present.
img_env="$(docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$image")" || {
  echo "error: $image: docker image inspect failed" >&2
  exit 1
}
for forbidden_env in NOEVIA_WEB_SUPERVISOR_BIN NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE; do
  if grep -q "^${forbidden_env}=" <<<"$img_env"; then
    echo "error: $image: image Config.Env must not set ${forbidden_env}" >&2
    exit 1
  fi
done
for extra_flag in "" "1"; do
  set +e
  if [ -n "$extra_flag" ]; then
    bin_err="$(
      "${run_base[@]}"         -e NOEVIA_WEB_SUPERVISOR_RUST=1         -e NOEVIA_WEB_SUPERVISOR_BIN=/bin/true         -e NOEVIA_WEB_SUPERVISOR_TEST_BIN_OVERRIDE=1         --entrypoint bash         "$image" /app/web-supervisor.sh --check 2>&1
    )"
  else
    bin_err="$(
      "${run_base[@]}"         -e NOEVIA_WEB_SUPERVISOR_RUST=1         -e NOEVIA_WEB_SUPERVISOR_BIN=/bin/true         --entrypoint bash         "$image" /app/web-supervisor.sh --check 2>&1
    )"
  fi
  bin_rc=$?
  set -e
  if [ "$bin_rc" -ne 2 ]; then
    echo "error: $image: NOEVIA_WEB_SUPERVISOR_BIN override (marker='${extra_flag}') expected exit 2, got $bin_rc" >&2
    printf '%s\n' "$bin_err" >&2
    exit 1
  fi
  if grep -qF "/bin/true" <<<"$bin_err"; then
    echo "error: $image: NOEVIA_WEB_SUPERVISOR_BIN refusal echoed its value" >&2
    exit 1
  fi
done

mem_line="$(grep -m1 "RLIMIT_CORE=0/0 dumpable=0" <<<"$out")"
echo "ok: $image Rust web-supervisor verified ($mem_line; test hook absent; NOEVIA_WEB_SUPERVISOR_RUST switch & bin-override guard ok)"
