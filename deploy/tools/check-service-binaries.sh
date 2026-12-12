#!/usr/bin/env bash
# Fail-closed release gate: verify that a built service image's compiled binaries match the kit commit.
#
# Usage:
#   check-service-binaries.sh --service model-manager --kit-commit <sha> \
#       [--image <image> | --pin-only] [--repo <dir>] [--dockerfile <path>] [--skip-oci-revision]
#
# Checks (all fail-closed):
#   1. Dockerfile ARG NOEVIA_RS_REF is a 40-hex commit in --repo and an ancestor of --kit-commit;
#      when ARG NOEVIA_RS_SUBTREE=rs, derives the built packages from the Dockerfile's gguf-meta
#      stage (`cargo build ... -p <pkg>`) and walks all transitive workspace path dependencies
#      from Cargo.toml at --kit-commit. Fails closed if any built package or path dependency
#      cannot be resolved, or if any resolved crate path drifted between NOEVIA_RS_REF and --kit-commit.
#   2. (Unless --pin-only or --skip-oci-revision) Image OCI label org.opencontainers.image.revision
#      equals --kit-commit.
#   3. (Unless --pin-only) Image build stamp /usr/local/share/noevia/model-manager.rs-ref equals
#      Dockerfile NOEVIA_RS_REF.
#   4. (Unless --pin-only) Actual compiled binaries inside the image match the kit commit contract:
#      - /usr/local/bin/noevia-inference-gate contains every /gate/v1/* and /internal/* route literal
#        and every GATE_* / INFERENCE_GATE_* env key declared in rs/bins/noevia-inference-gate/src/
#        at --kit-commit.
#      - /usr/local/bin/noevia-model-manager reports native-routing via --features.
set -euo pipefail

usage() {
  echo "usage: $0 --service model-manager --kit-commit <sha> [--image <image> | --pin-only] [--repo <dir>] [--dockerfile <path>] [--skip-oci-revision]" >&2
  exit 2
}

service=""
image=""
kit_commit=""
repo="."
dockerfile=""
skip_oci_revision=0
pin_only=0

while [ $# -gt 0 ]; do
  case "$1" in
    --service) service="${2:-}"; shift 2 ;;
    --image) image="${2:-}"; shift 2 ;;
    --kit-commit) kit_commit="${2:-}"; shift 2 ;;
    --repo) repo="${2:-}"; shift 2 ;;
    --dockerfile) dockerfile="${2:-}"; shift 2 ;;
    --skip-oci-revision) skip_oci_revision=1; shift ;;
    --pin-only) pin_only=1; shift ;;
    -h|--help) usage ;;
    *) echo "error: unknown argument: $1" >&2; usage ;;
  esac
done

[ -n "$service" ] && [ -n "$kit_commit" ] || usage
if [ "$pin_only" = "0" ] && [ -z "$image" ]; then
  usage
fi
if [ "$service" != "model-manager" ]; then
  echo "error: unsupported --service '$service' (supported: model-manager)" >&2
  exit 2
fi

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

git -C "$repo" rev-parse --git-dir >/dev/null 2>&1 || fail "not a git repository: $repo"
kit_full="$(git -C "$repo" rev-parse --verify "${kit_commit}^{commit}" 2>/dev/null)" \
  || fail "kit commit '$kit_commit' not found in $repo"

if [ -z "$dockerfile" ]; then
  dockerfile="$repo/services/model-manager/Dockerfile"
fi
[ -f "$dockerfile" ] || fail "Dockerfile not found: $dockerfile"

ref_count="$(grep -c "^ARG NOEVIA_RS_REF=" "$dockerfile" || true)"
[ "$ref_count" = "1" ] || fail "$dockerfile must declare exactly one ARG NOEVIA_RS_REF= line (found $ref_count)"
rs_ref="$(sed -n "s/^ARG NOEVIA_RS_REF=//p" "$dockerfile")"
[[ "$rs_ref" =~ ^[0-9a-f]{40}$ ]] || fail "$dockerfile ARG NOEVIA_RS_REF='$rs_ref' is not a 40-hex commit"

rs_subtree="$(sed -n "s/^ARG NOEVIA_RS_SUBTREE=//p" "$dockerfile" | head -1)"
git -C "$repo" rev-parse --verify "${rs_ref}^{commit}" >/dev/null 2>&1 \
  || fail "Dockerfile NOEVIA_RS_REF=$rs_ref is not a commit in $repo"
git -C "$repo" merge-base --is-ancestor "$rs_ref" "$kit_full" 2>/dev/null \
  || fail "Dockerfile NOEVIA_RS_REF=$rs_ref is not an ancestor of kit commit $kit_full"

# Gate 1: derive built packages from Dockerfile and transitive workspace path deps from Cargo.toml at kit_full.
if [ "$rs_subtree" = "rs" ]; then
  python3 - "$repo" "$rs_ref" "$kit_full" "$dockerfile" <<'PY'
import posixpath
import re
import shlex
import subprocess
import sys
import tomllib
from pathlib import Path

repo, rs_ref, kit_full, dockerfile_path = sys.argv[1:5]

def git_out(*args):
    return subprocess.check_output(["git", "-C", repo, *args], text=True)

# 1. Extract packages built in the gguf-meta stage of the Dockerfile.
df_lines = Path(dockerfile_path).read_text().splitlines()
in_stage = False
stage_lines = []
for line in df_lines:
    if re.match(r"^\s*FROM\s+", line, re.I):
        if re.search(r"\bAS\s+gguf-meta\b", line, re.I):
            in_stage = True
            continue
        elif in_stage:
            break
    if in_stage:
        stage_lines.append(line)

# Collapse Dockerfile line continuations.
collapsed = []
buf = ""
for line in stage_lines:
    stripped = line.rstrip()
    if stripped.lstrip().startswith("#"):
        continue
    if stripped.endswith("\\"):
        buf += stripped[:-1] + " "
    else:
        buf += stripped
        collapsed.append(buf)
        buf = ""
if buf:
    collapsed.append(buf)

built_pkgs = []
for line in collapsed:
    for seg in re.split(r"&&|\|\||;|\|", line):
        seg = seg.strip()
        if "cargo build" not in seg:
            continue
        try:
            tokens = shlex.split(seg)
        except ValueError:
            tokens = seg.split()
        i = 0
        while i < len(tokens):
            tok = tokens[i]
            if tok in ("-p", "--package") and i + 1 < len(tokens):
                built_pkgs.append(tokens[i + 1])
                i += 2
                continue
            if tok.startswith("--package="):
                built_pkgs.append(tok.split("=", 1)[1])
            i += 1

built_pkgs = sorted(set(built_pkgs))
if not built_pkgs:
    print(f"FAIL: no `cargo build -p <pkg>` packages found in gguf-meta stage of {dockerfile_path}", file=sys.stderr)
    sys.exit(1)

# 2. Index every Cargo.toml under rs/ at kit_full.
tree_files = git_out("ls-tree", "-r", "--name-only", kit_full, "rs").splitlines()
cargo_files = [f for f in tree_files if f.endswith("/Cargo.toml") or f == "rs/Cargo.toml"]
if "rs/Cargo.toml" not in cargo_files:
    print(f"FAIL: rs/Cargo.toml missing at {kit_full}", file=sys.stderr)
    sys.exit(1)

root_toml = tomllib.loads(git_out("show", f"{kit_full}:rs/Cargo.toml"))
ws_deps = root_toml.get("workspace", {}).get("dependencies", {})

pkg_to_dir = {}
dir_to_toml = {}
for cf in cargo_files:
    if cf == "rs/Cargo.toml":
        continue
    try:
        parsed = tomllib.loads(git_out("show", f"{kit_full}:{cf}"))
    except Exception as exc:
        print(f"FAIL: could not parse {cf} at {kit_full}: {exc}", file=sys.stderr)
        sys.exit(1)
    pkg_dir = posixpath.dirname(cf)
    dir_to_toml[pkg_dir] = parsed
    name = parsed.get("package", {}).get("name")
    if name:
        pkg_to_dir[name] = pkg_dir

# 3. Walk all built packages and their transitive workspace path dependencies.
resolved_dirs = set()
queue = []
for pkg in built_pkgs:
    if pkg not in pkg_to_dir:
        print(f"FAIL: Dockerfile builds package {pkg!r} which was not found in rs/ workspace at {kit_full}", file=sys.stderr)
        sys.exit(1)
    queue.append(pkg_to_dir[pkg])

def iter_dep_tables(doc):
    for key in ("dependencies", "build-dependencies"):
        if isinstance(doc.get(key), dict):
            yield doc[key]
    targets = doc.get("target")
    if isinstance(targets, dict):
        for tdoc in targets.values():
            if isinstance(tdoc, dict):
                for key in ("dependencies", "build-dependencies"):
                    if isinstance(tdoc.get(key), dict):
                        yield tdoc[key]

while queue:
    cur_dir = queue.pop()
    if cur_dir in resolved_dirs:
        continue
    if cur_dir not in dir_to_toml:
        print(f"FAIL: path dependency directory {cur_dir!r} has no Cargo.toml at {kit_full}", file=sys.stderr)
        sys.exit(1)
    resolved_dirs.add(cur_dir)
    doc = dir_to_toml[cur_dir]
    for dep_table in iter_dep_tables(doc):
        for dep_name, spec in dep_table.items():
            if not isinstance(spec, dict):
                continue
            rel_path = spec.get("path")
            if rel_path is None and spec.get("workspace") is True:
                ws_spec = ws_deps.get(dep_name)
                if isinstance(ws_spec, dict) and "path" in ws_spec:
                    dep_dir = posixpath.normpath(posixpath.join("rs", ws_spec["path"]))
                    if dep_dir not in dir_to_toml:
                        print(f"FAIL: workspace path dependency {dep_name!r} -> {dep_dir!r} not covered in {kit_full}", file=sys.stderr)
                        sys.exit(1)
                    if dep_dir not in resolved_dirs:
                        queue.append(dep_dir)
                continue
            if rel_path is not None:
                dep_dir = posixpath.normpath(posixpath.join(cur_dir, rel_path))
                if dep_dir not in dir_to_toml:
                    print(f"FAIL: path dependency {dep_name!r} ({rel_path!r}) from {cur_dir} -> {dep_dir!r} not covered in {kit_full}", file=sys.stderr)
                    sys.exit(1)
                if dep_dir not in resolved_dirs:
                    queue.append(dep_dir)

watched = sorted(resolved_dirs)
drifted = git_out("diff", "--name-only", rs_ref, kit_full, "--", *watched).splitlines()
if drifted:
    print(f"FAIL: {dockerfile_path} NOEVIA_RS_REF ({rs_ref}) is stale vs kit commit {kit_full}; service Rust sources changed:", file=sys.stderr)
    for f in drifted:
        print(f"  {f}", file=sys.stderr)
    print(f"FAIL: bump ARG NOEVIA_RS_REF and ARG NOEVIA_RS_SHA256 in {dockerfile_path} before releasing", file=sys.stderr)
    sys.exit(1)

print(f"ok: pin fresh ({rs_ref[:8]} vs {kit_full[:8]}; {len(built_pkgs)} built pkgs, {len(watched)} workspace crate dirs checked)")
PY
fi

if [ "$pin_only" = "1" ]; then
  exit 0
fi

# Gate 2: verify OCI revision label against kit commit.
if [ "$skip_oci_revision" = "0" ]; then
  oci_rev="$(docker inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$image" 2>/dev/null || true)"
  [ "$oci_rev" = "$kit_full" ] \
    || fail "$image OCI org.opencontainers.image.revision='${oci_rev:-<missing>}' != kit commit $kit_full"
fi

# Gate 3: verify compiled rs-ref stamp inside image matches Dockerfile NOEVIA_RS_REF.
img_rs_ref="$(docker run --rm --pull never --network none --entrypoint cat "$image" /usr/local/share/noevia/model-manager.rs-ref 2>/dev/null | tr -d '\r\n' || true)"
[ "$img_rs_ref" = "$rs_ref" ] \
  || fail "$image /usr/local/share/noevia/model-manager.rs-ref='${img_rs_ref:-<missing>}' != Dockerfile NOEVIA_RS_REF=$rs_ref (stale image or pre-stamp build)"

# Gate 4a: verify noevia-model-manager binary runs and reports native-routing.
mm_features="$(docker run --rm --pull never --network none --entrypoint /usr/local/bin/noevia-model-manager "$image" --features 2>/dev/null || true)"
printf '%s\n' "$mm_features" | grep -Fx "native-routing" >/dev/null \
  || fail "$image /usr/local/bin/noevia-model-manager --features missing native-routing"

# Gate 4b: extract /usr/local/bin/noevia-inference-gate and verify every route & env key from kit commit is baked in.
tmpdir="$(mktemp -d "${TMPDIR:-/tmp}/check-service-binaries.XXXXXX")"
cid=""
cleanup() {
  if [ -n "${cid:-}" ]; then
    docker rm -f "$cid" >/dev/null 2>&1 || true
  fi
  rm -rf "$tmpdir"
}
trap cleanup EXIT

cid="$(docker create --pull never "$image" 2>/dev/null)" \
  || fail "docker create failed for $image"
docker cp "$cid:/usr/local/bin/noevia-inference-gate" "$tmpdir/noevia-inference-gate" 2>/dev/null \
  || fail "$image missing /usr/local/bin/noevia-inference-gate"

python3 - "$repo" "$kit_full" "$tmpdir/noevia-inference-gate" <<'PY'
import re
import subprocess
import sys
from pathlib import Path

repo, kit_full, bin_path = sys.argv[1], sys.argv[2], Path(sys.argv[3])
data = bin_path.read_bytes()
if len(data) == 0:
    print("FAIL: /usr/local/bin/noevia-inference-gate is empty", file=sys.stderr)
    sys.exit(1)

def git_show_files(prefix):
    out = subprocess.check_output(
        ["git", "-C", repo, "ls-tree", "-r", "--name-only", kit_full, prefix],
        text=True,
    )
    texts = []
    for rel in out.splitlines():
        if rel.endswith(".rs"):
            texts.append(
                subprocess.check_output(
                    ["git", "-C", repo, "show", f"{kit_full}:{rel}"],
                    text=True,
                )
            )
    return "\n".join(texts)

src_all = git_show_files("rs/bins/noevia-inference-gate/src")
if not src_all:
    print(f"FAIL: no Rust sources under rs/bins/noevia-inference-gate/src at {kit_full}", file=sys.stderr)
    sys.exit(1)

routes = sorted(set(re.findall(r"\"(/(?:gate/v1(?:/[a-z0-9_-]+)*|internal/[a-z0-9_-]+))\"", src_all)))
env_src = subprocess.check_output(
    ["git", "-C", repo, "show", f"{kit_full}:rs/bins/noevia-inference-gate/src/env.rs"],
    text=True,
)
env_keys = sorted(set(re.findall(r"\"((?:GATE|INFERENCE_GATE)_[A-Z0-9_]+)\"", env_src)))

if not routes:
    print(f"FAIL: extracted 0 gate routes from {kit_full}", file=sys.stderr)
    sys.exit(1)
if not env_keys:
    print(f"FAIL: extracted 0 gate env keys from {kit_full}", file=sys.stderr)
    sys.exit(1)

def route_present(route, blob):
    if route.encode("utf-8") in blob:
        return True
    # LLVM release builds may split common route prefixes (e.g. "/gate/v1/agent-s" + "/v1/agent-status").
    leaf = route.rsplit("/", 1)[-1]
    return bool(leaf) and (("/" + leaf).encode("utf-8") in blob or leaf.encode("utf-8") in blob)

missing_routes = [r for r in routes if not route_present(r, data)]
missing_envs = [k for k in env_keys if k.encode("utf-8") not in data]

if missing_routes or missing_envs:
    if missing_routes:
        print(f"FAIL: /usr/local/bin/noevia-inference-gate missing routes from {kit_full}: {missing_routes}", file=sys.stderr)
    if missing_envs:
        print(f"FAIL: /usr/local/bin/noevia-inference-gate missing env keys from {kit_full}: {missing_envs}", file=sys.stderr)
    sys.exit(1)

print(
    f"ok: model-manager image binaries verified against kit {kit_full[:8]} "
    f"(routes={len(routes)}, env_keys={len(env_keys)}, bin_bytes={len(data)})"
)
PY
