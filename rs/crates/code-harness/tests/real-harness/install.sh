#!/usr/bin/env bash
# Installs the pinned harness CLIs the opt-in real-harness test runs (tests/real_harness.rs).
#   install.sh <dir> <id>...        e.g. install.sh /tmp/rh opencode pi
# Each harness has its own package.json and package-lock.json here. `npm ci --ignore-scripts`
# installs exactly the lockfile from registry.npmjs.org and checks every tarball against the
# sha512 integrity recorded in it, without running arbitrary lifecycle scripts. Afterwards the
# installed version is compared with the pin. The only network use is the npm registry.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
dest=${1:?usage: install.sh <dir> <id>...}; shift
[ $# -gt 0 ] || { echo "install.sh: name at least one harness" >&2; exit 2; }
mkdir -p "$dest"
for id in "$@"; do
  case "$id" in
    opencode|pi|qwen-code|claude-code) ;;
    *) echo "install.sh: unknown harness '$id'" >&2; exit 2 ;;
  esac
  src="$here/$id"
  [ -f "$src/package-lock.json" ] || { echo "install.sh: no lockfile for '$id'" >&2; exit 2; }
  # Every package in the lockfile must resolve from registry.npmjs.org with a sha512 integrity hash.
  node -e '
    const lock = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
    const bad = [];
    for (const [k, v] of Object.entries(lock.packages)) {
      if (!k || v.link) continue;
      if (typeof v.resolved !== "string" || !v.resolved.startsWith("https://registry.npmjs.org/")) {
        bad.push(k + " (bad resolved URL)");
      }
      if (typeof v.integrity !== "string" || !v.integrity.startsWith("sha512-")) {
        bad.push(k + " (missing/non-sha512 integrity)");
      }
    }
    if (bad.length) { console.error("install.sh: lockfile check failed for " + bad.join(", ")); process.exit(2); }
  ' "$src/package-lock.json"
  rm -rf "$dest/$id"; mkdir -p "$dest/$id"
  cp "$src/package.json" "$src/package-lock.json" "$dest/$id/"
  # Every harness is installed with --ignore-scripts so no arbitrary lifecycle script runs.
  (cd "$dest/$id" && npm ci --ignore-scripts --no-audit --no-fund --loglevel=error)
  # opencode-ai@1.18.31 ships its CLI in the optional platform package (already verified by npm ci
  # above) and expects it at node_modules/opencode-ai/bin/opencode.exe. Place it directly instead
  # of running postinstall.mjs, which has a fallback `npm install` that could hit the network.
  if [ "$id" = opencode ]; then
    (cd "$dest/$id" && node -e '
      const fs = require("fs"), os = require("os"), path = require("path"), cp = require("child_process");
      const plat = { darwin: "darwin", linux: "linux", win32: "windows" }[os.platform()] ?? os.platform();
      const arch = { x64: "x64", arm64: "arm64", arm: "arm" }[os.arch()] ?? os.arch();
      const srcName = plat === "windows" ? "opencode.exe" : "opencode";
      const base = `opencode-${plat}-${arch}`;
      const isMusl = plat === "linux" && (fs.existsSync("/etc/alpine-release") || /musl/i.test((cp.spawnSync("ldd", ["--version"], { encoding: "utf8" }).stdout || "") + (cp.spawnSync("ldd", ["--version"], { encoding: "utf8" }).stderr || "")));
      const avx2 = arch === "x64" && plat === "linux" && /(^|\s)avx2(\s|$)/i.test(fs.readFileSync("/proc/cpuinfo", "utf8"));
      const cands = plat === "linux" && arch === "x64"
        ? (isMusl
          ? (avx2 ? [`${base}-musl`, `${base}-baseline-musl`, base, `${base}-baseline`] : [`${base}-baseline-musl`, `${base}-musl`, `${base}-baseline`, base])
          : (avx2 ? [base, `${base}-baseline`, `${base}-musl`, `${base}-baseline-musl`] : [`${base}-baseline`, base, `${base}-baseline-musl`, `${base}-musl`]))
        : [base, `${base}-musl`, `${base}-baseline`];
      const target = path.join("node_modules", "opencode-ai", "bin", "opencode.exe");
      for (const name of cands) {
        const src = path.join("node_modules", name, "bin", srcName);
        if (!fs.existsSync(src)) continue;
        fs.mkdirSync(path.dirname(target), { recursive: true });
        try { fs.unlinkSync(target); } catch {}
        try { fs.linkSync(src, target); } catch { fs.copyFileSync(src, target); }
        fs.chmodSync(target, 0o755);
        console.log("linked " + src + " -> " + target);
        process.exit(0);
      }
      throw new Error("no lockfile-installed opencode platform binary found for " + base + " (tried " + cands.join(", ") + ")");
    ')
  fi
  # The version npm installed must be the one package.json pins (no ranges allowed).
  (cd "$dest/$id" && node -e '
    const fs = require("fs"), path = require("path");
    const pkg = JSON.parse(fs.readFileSync("package.json", "utf8"));
    for (const [name, want] of Object.entries(pkg.dependencies)) {
      if (!/^\d+\.\d+\.\d+([-+][0-9A-Za-z.-]+)?$/.test(want)) throw new Error(name + ": " + want + " is not an exact version");
      const got = JSON.parse(fs.readFileSync(path.join("node_modules", name, "package.json"), "utf8")).version;
      if (got !== want) throw new Error(name + ": installed " + got + ", pinned " + want);
      console.log("installed " + name + "@" + got);
    }')
done
