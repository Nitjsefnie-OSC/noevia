#!/usr/bin/env bash
# Tests for deploy/tools/check-service-binaries.sh (synthetic git repo + fake docker shim).
set -euo pipefail

here="$(cd -- "$(dirname -- "$0")" && pwd)"
chk="$here/check-service-binaries.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/check-service-binaries-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT

# Create a synthetic git repo with a Cargo workspace and an extra transitive path crate (rs/crates/extra-helper)
# outside any hand-maintained list.
repo="$work/repo"
mkdir -p \
  "$repo/services/model-manager" \
  "$repo/rs/bins/noevia-inference-gate/src" \
  "$repo/rs/bins/noevia-model-manager/src" \
  "$repo/rs/crates/extra-helper/src"

git -C "$repo" init -q
git -C "$repo" config user.email "test@example.invalid"
git -C "$repo" config user.name "Test"

cat <<'TOML' > "$repo/rs/Cargo.toml"
[workspace]
members = ["bins/*", "crates/*"]
TOML

cat <<'TOML' > "$repo/rs/crates/extra-helper/Cargo.toml"
[package]
name = "extra-helper"
version = "0.1.0"
edition = "2021"
TOML
echo "pub fn v() -> u32 { 1 }" > "$repo/rs/crates/extra-helper/src/lib.rs"

cat <<'TOML' > "$repo/rs/bins/noevia-inference-gate/Cargo.toml"
[package]
name = "noevia-inference-gate"
version = "0.1.0"
edition = "2021"
[dependencies]
extra-helper = { path = "../../crates/extra-helper" }
TOML
cat <<'RS' > "$repo/rs/bins/noevia-inference-gate/src/lib.rs"
pub const HEALTH: &str = "/gate/v1/health";
pub const QUEUE: &str = "/internal/queue";
RS
cat <<'RS' > "$repo/rs/bins/noevia-inference-gate/src/env.rs"
pub const UPSTREAM: &str = "GATE_UPSTREAM";
pub const AGENT_TOK: &str = "INFERENCE_GATE_AGENT_TOKEN";
RS

cat <<'TOML' > "$repo/rs/bins/noevia-model-manager/Cargo.toml"
[package]
name = "noevia-model-manager"
version = "0.1.0"
edition = "2021"
TOML
echo "fn main() {}" > "$repo/rs/bins/noevia-model-manager/src/main.rs"

git -C "$repo" add .
git -C "$repo" commit -q -m "c1: initial"
C1="$(git -C "$repo" rev-parse HEAD)"

# C2 adds /gate/v1/agent-status + GATE_AGENT_STATUS_FILE without bumping Dockerfile NOEVIA_RS_REF.
cat <<'RS' > "$repo/rs/bins/noevia-inference-gate/src/agent_status.rs"
pub const PATH: &str = "/gate/v1/agent-status";
RS
cat <<'RS' >> "$repo/rs/bins/noevia-inference-gate/src/env.rs"
pub const STATUS_FILE: &str = "GATE_AGENT_STATUS_FILE";
RS
cat <<DF > "$repo/services/model-manager/Dockerfile"
FROM rust:1.99-slim-bookworm AS gguf-meta
ARG NOEVIA_RS_REF=$C1
ARG NOEVIA_RS_SHA256=$(printf "a%.0s" $(seq 64))
ARG NOEVIA_RS_SUBTREE=rs
RUN cargo build --release --locked -p noevia-model-manager \\
 && cargo build --release --locked -p noevia-inference-gate
DF
git -C "$repo" add .
git -C "$repo" commit -q -m "c2: add agent-status without bumping pin"
C2="$(git -C "$repo" rev-parse HEAD)"

# C3 bumps NOEVIA_RS_REF to C2 (fresh pin).
cat <<DF > "$repo/services/model-manager/Dockerfile"
FROM rust:1.99-slim-bookworm AS gguf-meta
ARG NOEVIA_RS_REF=$C2
ARG NOEVIA_RS_SHA256=$(printf "b%.0s" $(seq 64))
ARG NOEVIA_RS_SUBTREE=rs
RUN cargo build --release --locked -p noevia-model-manager \\
 && cargo build --release --locked -p noevia-inference-gate
DF
git -C "$repo" add .
git -C "$repo" commit -q -m "c3: bump NOEVIA_RS_REF to C2"
C3="$(git -C "$repo" rev-parse HEAD)"

# C4 modifies ONLY rs/crates/extra-helper (a transitive path dep outside any static hand list) without bumping pin.
echo "pub fn v() -> u32 { 2 }" > "$repo/rs/crates/extra-helper/src/lib.rs"
git -C "$repo" add .
git -C "$repo" commit -q -m "c4: drift extra-helper transitive path dep"
C4="$(git -C "$repo" rev-parse HEAD)"

# C5 adds a broken/uncovered path dep to noevia-inference-gate/Cargo.toml.
printf 'missing-crate = { path = "../../crates/does-not-exist" }\n' >> "$repo/rs/bins/noevia-inference-gate/Cargo.toml"
git -C "$repo" add .
git -C "$repo" commit -q -m "c5: broken path dep"
C5="$(git -C "$repo" rev-parse HEAD)"

git -C "$repo" checkout -q "$C3"

# Fake docker shim controlled via env vars.
fakebin="$work/bin"
mkdir -p "$fakebin"
cat <<'SH' > "$fakebin/docker"
#!/usr/bin/env bash
set -euo pipefail
case "${1:-}" in
  inspect)
    printf "%s\n" "${FAKE_OCI_REV:-}"
    ;;
  run)
    if printf "%s\n" "$@" | grep -q "model-manager.rs-ref"; then
      [ -n "${FAKE_RS_REF_STAMP:-}" ] || exit 1
      printf "%s\n" "$FAKE_RS_REF_STAMP"
    elif printf "%s\n" "$@" | grep -q -- "--features"; then
      printf "%s\n" "${FAKE_MM_FEATURES:-}"
    else
      exit 1
    fi
    ;;
  create)
    echo "fake-cid-123"
    ;;
  cp)
    dest="${3:?}"
    [ -f "${FAKE_GATE_BIN:-}" ] || exit 1
    cp "$FAKE_GATE_BIN" "$dest"
    ;;
  rm)
    ;;
  *)
    exit 1
    ;;
esac
SH
chmod +x "$fakebin/docker"

# Fake gate binaries: fresh (includes LLVM-split /v1/agent-status form) vs stale (missing agent-status & env key).
printf "ELF /gate/v1/health /internal/queue /v1/agent-status GATE_UPSTREAM INFERENCE_GATE_AGENT_TOKEN GATE_AGENT_STATUS_FILE\n" > "$work/gate-fresh"
printf "ELF /gate/v1/health /internal/queue GATE_UPSTREAM INFERENCE_GATE_AGENT_TOKEN\n" > "$work/gate-stale"

passes=0
fails=0
run_case() {
  local name="$1" want="$2" grep_re="$3"; shift 3
  local out rc
  set +e
  out="$(PATH="$fakebin:$PATH" bash "$chk" "$@" 2>&1)"
  rc=$?
  set -e
  if { [ "$want" = "0" ] && [ "$rc" -eq 0 ]; } || { [ "$want" = "1" ] && [ "$rc" -ne 0 ] && grep -Eq "$grep_re" <<<"$out"; }; then
    passes=$((passes + 1))
    echo "ok - $name"
  else
    fails=$((fails + 1))
    echo "FAIL - $name (rc=$rc, want=$want): $out" >&2
  fi
}

# 1. Happy path: C3 has fresh pin (C2), matching OCI rev, matching stamp, fresh binary.
FAKE_OCI_REV="$C3" FAKE_RS_REF_STAMP="$C2" FAKE_MM_FEATURES="native-routing" FAKE_GATE_BIN="$work/gate-fresh" \
  run_case "fresh pin + matching stamp + full binary passes" 0 - \
  --service model-manager --image fake:fresh --kit-commit "$C3" --repo "$repo"

# 2. --pin-only passes on C3.
run_case "--pin-only passes on fresh pin" 0 - \
  --pin-only --service model-manager --kit-commit "$C3" --repo "$repo"

# 3. Stale Dockerfile pin on C2 (changed gate src without bumping NOEVIA_RS_REF from C1).
git -C "$repo" checkout -q "$C2"
FAKE_OCI_REV="$C2" FAKE_RS_REF_STAMP="$C1" FAKE_MM_FEATURES="native-routing" FAKE_GATE_BIN="$work/gate-fresh" \
  run_case "stale NOEVIA_RS_REF pin fails closed" 1 "NOEVIA_RS_REF.*is stale" \
  --service model-manager --image fake:stalepin --kit-commit "$C2" --repo "$repo"

# 4. Drifted transitive path dep outside any static hand list (C4 changed rs/crates/extra-helper).
git -C "$repo" checkout -q "$C4"
run_case "drifted transitive path dep (extra-helper) fails closed" 1 "rs/crates/extra-helper/src/lib.rs" \
  --pin-only --service model-manager --kit-commit "$C4" --repo "$repo"

# 5. Uncovered/missing path dependency fails closed (C5).
git -C "$repo" checkout -q "$C5"
run_case "uncovered path dependency fails closed" 1 "not covered" \
  --pin-only --service model-manager --kit-commit "$C5" --repo "$repo"

git -C "$repo" checkout -q "$C3"

# 6. Stale gate binary (missing /gate/v1/agent-status and GATE_AGENT_STATUS_FILE).
FAKE_OCI_REV="$C3" FAKE_RS_REF_STAMP="$C2" FAKE_MM_FEATURES="native-routing" FAKE_GATE_BIN="$work/gate-stale" \
  run_case "stale gate binary missing route/env fails closed" 1 "missing routes.*agent-status" \
  --service model-manager --image fake:stalebin --kit-commit "$C3" --repo "$repo"

# 7. Missing rs-ref stamp inside image.
FAKE_OCI_REV="$C3" FAKE_RS_REF_STAMP="" FAKE_MM_FEATURES="native-routing" FAKE_GATE_BIN="$work/gate-fresh" \
  run_case "missing model-manager.rs-ref stamp fails closed" 1 "model-manager.rs-ref" \
  --service model-manager --image fake:nostamp --kit-commit "$C3" --repo "$repo"

# 8. Mismatched OCI revision.
FAKE_OCI_REV="$C1" FAKE_RS_REF_STAMP="$C2" FAKE_MM_FEATURES="native-routing" FAKE_GATE_BIN="$work/gate-fresh" \
  run_case "mismatched OCI revision fails closed" 1 "org.opencontainers.image.revision" \
  --service model-manager --image fake:badoci --kit-commit "$C3" --repo "$repo"

# 9. Missing native-routing feature on model-manager.
FAKE_OCI_REV="$C3" FAKE_RS_REF_STAMP="$C2" FAKE_MM_FEATURES="native-logs" FAKE_GATE_BIN="$work/gate-fresh" \
  run_case "missing native-routing feature fails closed" 1 "missing native-routing" \
  --service model-manager --image fake:nomm --kit-commit "$C3" --repo "$repo"

echo "$passes passed, $fails failed"
[ "$fails" -eq 0 ]
