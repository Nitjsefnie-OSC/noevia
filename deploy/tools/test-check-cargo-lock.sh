#!/usr/bin/env bash
# Tests for deploy/tools/check-cargo-lock.sh using a temporary offline git repo and real cargo.
set -euo pipefail

here="$(cd -- "$(dirname -- "$0")" && pwd)"
chk="$here/check-cargo-lock.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/check-cargo-lock-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT

pass=0
fail=0
ok()  { echo "PASS: $1"; pass=$((pass + 1)); }
bad() { echo "FAIL: $1" >&2; fail=$((fail + 1)); }

repo="$work/repo"
mkdir -p "$repo/rs/crates/a/src" "$repo/rs/crates/b/src"

cat > "$repo/rs/Cargo.toml" <<'TOML'
[workspace]
resolver = "2"
members = ["crates/a", "crates/b"]
TOML

cat > "$repo/rs/crates/a/Cargo.toml" <<'TOML'
[package]
name = "crate-a"
version = "0.1.0"
edition = "2021"
TOML
echo "pub fn a() -> u32 { 1 }" > "$repo/rs/crates/a/src/lib.rs"

cat > "$repo/rs/crates/b/Cargo.toml" <<'TOML'
[package]
name = "crate-b"
version = "0.1.0"
edition = "2021"
TOML
echo "pub fn b() -> u32 { 2 }" > "$repo/rs/crates/b/src/lib.rs"

echo "initial" > "$repo/README.md"

# Generate initial consistent lockfile offline.
cargo metadata --manifest-path "$repo/rs/Cargo.toml" --format-version 1 --offline >/dev/null

git -C "$repo" init -q -b main
git -C "$repo" config user.email "test@example.invalid"
git -C "$repo" config user.name "Test"
git -C "$repo" add .
git -C "$repo" commit -q -m "base"

# 1. Dependency change in Cargo.toml WITHOUT updating Cargo.lock must FAIL.
git -C "$repo" checkout -q -b stale-dep main
cat >> "$repo/rs/crates/a/Cargo.toml" <<'TOML'

[dependencies]
crate-b = { path = "../b" }
TOML
git -C "$repo" add rs/crates/a/Cargo.toml
git -C "$repo" commit -q -m "add crate-b dep without lock update"

out=$("$chk" --repo "$repo" --diff main..HEAD 2>&1) && rc=0 || rc=$?
if [ "$rc" -ne 0 ] && printf '%s' "$out" | grep -q "out of sync with its Cargo.lock"; then
  ok "Cargo.toml dep change without Cargo.lock update fails with clear message"
else
  bad "expected failure for stale Cargo.lock (rc=$rc): $out"
fi

# 2. Updating Cargo.lock consistently must PASS.
cargo metadata --manifest-path "$repo/rs/Cargo.toml" --format-version 1 --offline >/dev/null
git -C "$repo" add rs/Cargo.lock
git -C "$repo" commit -q -m "update Cargo.lock"

out=$("$chk" --repo "$repo" --diff main..HEAD 2>&1) && rc=0 || rc=$?
if [ "$rc" -eq 0 ] && printf '%s' "$out" | grep -q "check-cargo-lock: ok"; then
  ok "consistent Cargo.toml + Cargo.lock update passes"
else
  bad "expected pass for consistent Cargo.lock (rc=$rc): $out"
fi

# 3. Unrelated change skips check cleanly.
git -C "$repo" checkout -q -b docs-only main
echo "docs change" >> "$repo/README.md"
git -C "$repo" add README.md
git -C "$repo" commit -q -m "docs only"

out=$("$chk" --repo "$repo" --diff main..HEAD 2>&1) && rc=0 || rc=$?
if [ "$rc" -eq 0 ] && printf '%s' "$out" | grep -q "skip"; then
  ok "diff with no Cargo.toml/Cargo.lock changes skips cleanly"
else
  bad "expected skip for docs-only diff (rc=$rc): $out"
fi

# 4. Version bump in Cargo.toml without Cargo.lock update must FAIL.
git -C "$repo" checkout -q -b stale-ver main
sed -i 's/version = "0.1.0"/version = "0.2.0"/' "$repo/rs/crates/b/Cargo.toml"
git -C "$repo" add rs/crates/b/Cargo.toml
git -C "$repo" commit -q -m "bump crate-b version without lock update"

out=$("$chk" --repo "$repo" --diff main..HEAD 2>&1) && rc=0 || rc=$?
if [ "$rc" -ne 0 ] && printf '%s' "$out" | grep -q "Cargo.lock"; then
  ok "Cargo.toml version bump without Cargo.lock update fails"
else
  bad "expected failure for stale version bump (rc=$rc): $out"
fi

echo "=== test-check-cargo-lock: $pass passed, $fail failed ==="
[ "$fail" -eq 0 ]
