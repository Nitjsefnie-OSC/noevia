#!/usr/bin/env bash
# Installs the pinned harness CLIs the opt-in real-harness test runs (tests/real_harness.rs).
#   install.sh <dir> <id>...        e.g. install.sh /tmp/rh opencode pi
# Each harness has its own package.json and package-lock.json here. `npm ci` installs exactly the
# lockfile and checks every tarball against the sha512 integrity recorded in it, so a changed or
# tampered package fails the install. Afterwards the installed version is compared with the pin.
# The only network use is the npm registry.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
dest=${1:?usage: install.sh <dir> <id>...}; shift
[ $# -gt 0 ] || { echo "install.sh: name at least one harness" >&2; exit 2; }
mkdir -p "$dest"
for id in "$@"; do
  src="$here/$id"
  [ -f "$src/package-lock.json" ] || { echo "install.sh: no lockfile for '$id'" >&2; exit 2; }
  # Every package in the lockfile must carry an integrity hash, or `npm ci` would not check it.
  node -e '
    const lock = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
    const bare = Object.entries(lock.packages).filter(([k, v]) => k && !v.link && !v.integrity).map(([k]) => k);
    if (bare.length) { console.error("install.sh: no integrity in the lockfile for " + bare.join(", ")); process.exit(2); }
  ' "$src/package-lock.json"
  rm -rf "$dest/$id"; mkdir -p "$dest/$id"
  cp "$src/package.json" "$src/package-lock.json" "$dest/$id/"
  # pi is installed without install scripts, as the sandbox image installs it.
  scripts=(); [ "$id" = pi ] && scripts=(--ignore-scripts)
  (cd "$dest/$id" && npm ci "${scripts[@]}" --no-audit --no-fund --loglevel=error)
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
