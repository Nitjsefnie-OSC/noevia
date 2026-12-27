# The web image, built from an ASSEMBLED release tree (#922, #952; deploy/tools/assemble-release.sh).
# Since the repo split cutover this is the only web image recipe: apps/web/Dockerfile is gone, and
# the last CI run proving both built the same image is linked from the cutover PR. Build context =
# the extracted tarball root (noevia/, web/, core/, release-refs), e.g.
#   docker build -f noevia/build/web.Dockerfile --build-arg COWORK_VERSION=<sha> <tree>
# Releases use deploy/tools/build-web-release.sh, which wraps exactly this.
# dav-parse.wasm (#967): the Rust/WebAssembly port of core's PROPFIND listing parser, used only with
# DAV_PARSE_IMPL=wasm. core/server/dav-parse.lock pins the noevia-rs ref and the module sha256; the
# module is checked after it is built. Since the monorepo consolidation that ref is a commit of this repo's own
# history: deploy/tools/assemble-release.sh checks it is an ancestor of the released commit and exports it with
# git archive into the tree's rs-pins/<ref>/ (the tree's .dockerignore names every other snapshot, so only this one is in the context).
# Nothing is downloaded and no read token or BuildKit secret is needed.
FROM node:22-alpine@sha256:4e5e4d771c83a7427bf92fa7706b43a3bb0e0374ff2583319a4af2e46e05e694 AS dav-parse-src
COPY core/server/dav-parse.lock /lock
COPY rs-pins/ /pins/
RUN set -e; eval "$(grep -E '^NOEVIA_RS_REF=[0-9a-f]{40}$' /lock)"; \
    test -f "/pins/$NOEVIA_RS_REF/Cargo.toml" || { echo "rs-pins/$NOEVIA_RS_REF is not in the assembled tree (deploy/tools/assemble-release.sh)" >&2; exit 1; }; \
    mv "/pins/$NOEVIA_RS_REF" /rs && rm -rf /pins

FROM rust:1.99-slim-bookworm AS dav-parse
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never
COPY --from=dav-parse-src /rs /src
COPY core/server/dav-parse.lock /lock
WORKDIR /src
RUN set -e; rustup target add wasm32-unknown-unknown; \
    tools/build-dav-parse-wasm.sh /out/dav-parse.wasm; \
    echo "$(sed -n 's/^DAV_PARSE_WASM_SHA256=//p' /lock)  /out/dav-parse.wasm" | sha256sum -c -

# The Rust front (full-Rust migration M1): bins/noevia-server, from the tree's rs/ (this repo's rs/ at the
# released commit, exported by assemble-release.sh). Used only with NOEVIA_FRONT=rust (build/web-supervisor.sh).
# An rs/ without bins/noevia-server builds an image without it; NOEVIA_FRONT=rust then refuses to start.
FROM rust:1.99-slim-bookworm AS front
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never
COPY rs/ /src/
WORKDIR /src
# Cache mounts: each Rust stage keeps its own Cargo registry and target cache so all three stages build side by side
# with no cross-stage lock wait and no shared mutable registry state. Each stage touches its own source files first, so
# Cargo reuses only third-party dependencies, never an artifact of this tree's own code. CARGO_BUILD_JOBS across the
# three stages sums to 6 (4 + 1 + 1).
RUN --mount=type=cache,id=noevia-front-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=noevia-front-target,target=/src/target \
    set -e; mkdir -p /out; \
    if [ -f bins/noevia-server/Cargo.toml ]; then \
      find /src/Cargo.toml /src/Cargo.lock /src/bins /src/crates /src/contracts -type f -exec touch {} +; \
      features=rust-reasoning-settings,rust-routing-mode; \
      if grep -qx 'rust-project-chats = \[\]' bins/noevia-server/Cargo.toml; then features="$features,rust-project-chats"; fi; \
      if grep -qx 'rust-free-chats = \[\]' bins/noevia-server/Cargo.toml; then features="$features,rust-free-chats"; fi; \
      if grep -qx 'rust-project-writes = \[\]' bins/noevia-server/Cargo.toml; then features="$features,rust-project-writes"; fi; \
      if grep -qx 'rust-routing-default = \[\]' bins/noevia-server/Cargo.toml; then features="$features,rust-routing-default"; fi; \
      if grep -qx 'rust-stats = \[\]' bins/noevia-server/Cargo.toml; then features="$features,rust-stats"; fi; \
      if grep -q '^rust-storage-reads = ' bins/noevia-server/Cargo.toml; then features="$features,rust-storage-reads"; fi; \
      if grep -q '^rust-storage-browse = ' bins/noevia-server/Cargo.toml; then features="$features,rust-storage-browse"; fi; \
      if grep -qx 'rust-export = \[\]' bins/noevia-server/Cargo.toml; then features="$features,rust-export"; fi; \
      if grep -q '^rust-chatgpt-status = ' bins/noevia-server/Cargo.toml; then features="$features,rust-chatgpt-status"; fi; \
      CARGO_BUILD_JOBS=4 cargo build --release --locked -p noevia-server --features "$features"; \
      cp target/release/noevia-server /out/noevia-server; rm -f target/release/noevia-server; \
      /out/noevia-server 2>&1 | grep -q NOEVIA_LEGACY_UPSTREAM; \
    else \
      echo "noevia-rs in this tree has no bins/noevia-server: the image ships without the Rust front"; \
    fi

# The Rust web supervisor (sbstndalton/noevia#4205): rs/bins/web-supervisor, binary noevia-web-supervisor.
# Built in its own stage with `cargo build --release --locked -p web-supervisor` and nothing else — never
# `--all-features`, `--all-targets`, or `cargo test` here, so the test-only `tests` feature (and its
# WEB_SUPERVISOR_TEST_FAIL_HARDENING hook) is never compiled into the shipped binary.
FROM rust:1.99-slim-bookworm AS web-supervisor
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never
COPY rs/ /src/
WORKDIR /src
RUN --mount=type=cache,id=noevia-web-supervisor-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=noevia-web-supervisor-target,target=/src/target \
    set -e; mkdir -p /out; \
    find /src/Cargo.toml /src/Cargo.lock /src/bins/web-supervisor -type f -exec touch {} +; \
    CARGO_BUILD_JOBS=1 cargo build --release --locked -p web-supervisor; \
    cp target/release/noevia-web-supervisor /out/noevia-web-supervisor; rm -f target/release/noevia-web-supervisor

# The autoengine planner (noevia-rs vendor/ae-plan: B50's planner, vendored unedited, checked against its
# SHA256SUMS and built alone with its own lock). Installed under /opt/autoengine (binary + rules and the
# production hardware document); the front's auto-tune runs it. An rs tree without it leaves the directory
# empty and the front falls back to its own trial runner.
FROM rust:1.99-slim-bookworm AS planner
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never
COPY rs/ /src/
WORKDIR /src
RUN --mount=type=cache,id=noevia-planner-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=noevia-planner-target,target=/src/vendor/ae-plan/target \
    set -e; mkdir -p /opt/autoengine/share; \
    find /src/vendor/ae-plan -path /src/vendor/ae-plan/target -prune -o -type f -exec touch {} +; \
    if [ -f vendor/ae-plan/Cargo.toml ]; then \
      (cd vendor/ae-plan && sha256sum -c --quiet SHA256SUMS); \
      CARGO_BUILD_JOBS=1 cargo build --release --locked --manifest-path vendor/ae-plan/Cargo.toml; \
      cp vendor/ae-plan/target/release/ae-plan /opt/autoengine/ae-plan; rm -f vendor/ae-plan/target/release/ae-plan; \
      cp vendor/ae-plan/share/rules.json vendor/ae-plan/share/planner-hw-gpu0.json /opt/autoengine/share/; \
    fi

FROM node:22-alpine@sha256:4e5e4d771c83a7427bf92fa7706b43a3bb0e0374ff2583319a4af2e46e05e694 AS build
WORKDIR /app
# COWORK_VERSION stays the noevia (integration repo) sha; it must match the assembled tree's
# release-refs NOEVIA_SHA. Optional here: the tree already names its sha.
ARG COWORK_VERSION
ARG REQUIRE_RELEASE_VERSION=0
COPY release-refs ./
RUN set -e; . ./release-refs; \
    if [ "$REQUIRE_RELEASE_VERSION" = 1 ] && { [ -z "$COWORK_VERSION" ] || [ "$COWORK_VERSION" = dev ]; }; then \
      echo "COWORK_VERSION build-arg is required for a release build" >&2; exit 1; fi; \
    if [ -n "$COWORK_VERSION" ] && [ "$COWORK_VERSION" != dev ] && [ "$COWORK_VERSION" != "$NOEVIA_SHA" ]; then \
      echo "COWORK_VERSION=$COWORK_VERSION but the assembled tree is noevia $NOEVIA_SHA" >&2; exit 1; fi
COPY web/package.json web/package-lock.json ./
# Prefer IPv4 for registry lookups: hosts with a broken IPv6 route otherwise time out.
RUN --mount=type=cache,id=noevia-web-npm,target=/root/.npm,sharing=locked \
    NODE_OPTIONS=--dns-result-order=ipv4first npm ci --no-fund --no-audit
# Lay web/ and core/ out as the old monorepo's apps/web was, so the same test gate and build command run.
COPY web/ ./
COPY core/server ./server
RUN rm -rf ./server/ui-data
# #2069: preserved JS oracles are test inputs too. Older core pins have no
# reference directory; create the empty destination so the runtime COPY works for both.
RUN mkdir -p tests/reference
COPY core/tests ./tests
# The client tests hold the settings pages against the server switch catalogue, read at its place in the repo (../../../rs from tests/client).
COPY rs/contracts/features/catalog.json /rs/contracts/features/catalog.json
COPY rs/contracts/project-memory/together.v1.json /rs/contracts/project-memory/together.v1.json
# The projects test holds the length of the instructions box against the server's own limit (#4615).
COPY rs/crates/server-projects/src/config.rs /rs/crates/server-projects/src/config.rs
# The font licence test reads it from the root of the repo (#4633); a packed release keeps the root's own files under noevia/.
COPY noevia/THIRD_PARTY_NOTICES.md /THIRD_PARTY_NOTICES.md
COPY --from=dav-parse /out/dav-parse.wasm ./server/wasm/dav-parse.wasm
# #1279: finish both Rust compiler stages before the suite and isolated timing phase.
COPY --from=front /out/ /tmp/qualified-front/
# DAV_PARSE_WASM_REQUIRED: the dav-parse differential test must run against the module, not skip.
# WEB_QUALIFY_TESTS=0 (CI only, deploy/tools/build-web-release.sh) leaves the two test runs below to the sharded CI jobs that run
# the same files in this same node image (deploy/tools/web-qualification.sh); every other build runs them here.
ARG WEB_QUALIFY_TESTS=1
ARG WEB_CLIENT_TEST_CONCURRENCY=4
RUN set -e; set -a; . ./release-refs; set +a; export STAMP_VERSION="$NOEVIA_SHA" DAV_PARSE_WASM_REQUIRED=1 WEB_CLIENT_TEST_CONCURRENCY; \
    if [ "$WEB_QUALIFY_TESTS" != 0 ]; then \
      node -e 'const fs=require("fs"),path=require("path"),{spawnSync}=require("child_process"),{pathToFileURL}=require("url");\
const ccRaw=process.env.WEB_CLIENT_TEST_CONCURRENCY||"4";\
if(!/^[1-9][0-9]*$/.test(ccRaw)){console.error("invalid WEB_CLIENT_TEST_CONCURRENCY="+ccRaw);process.exit(1);}\
const clientConcurrency=Number(ccRaw);\
const rep="/tmp/noevia-count-reporter.mjs",sum="/tmp/noevia-test-summary.json";\
fs.writeFileSync(rep,"export default async function*(src){const files=new Set();let c=null;\
for await(const e of src){const f=e.data&&e.data.file;if(f&&(e.type===\"test:summary\"||(e.type===\"test:pass\"&&e.data.name===f)))files.add(f);\
if(e.type===\"test:summary\"&&!f&&e.data&&e.data.counts)c=e.data.counts;}\
yield JSON.stringify({files:[...files].sort(),counts:c})+\"\\n\";}\n");\
const listDir=(d)=>fs.readdirSync(d,{withFileTypes:true}).filter((e)=>e.isFile()&&!e.name.startsWith(".")&&e.name.endsWith(".test.cjs")).map((e)=>path.resolve(d,e.name)).sort();\
const groups=[\
{name:"client",files:listDir("tests/client"),concurrency:clientConcurrency,timeout:120000},\
{name:"server",files:listDir("tests/server"),concurrency:1,timeout:120000},\
{name:"qualification",files:[path.resolve("tests/server/code-actions-performance.qualification.cjs")],concurrency:1,timeout:null}\
];\
const tot={files:0,expected:0,tests:0,passed:0,failed:0,skipped:0,cancelled:0,todo:0,ms:0};\
const repUrl=pathToFileURL(rep).href;\
try{for(const g of groups){\
if(g.files.length===0){console.error("TEST_GROUP "+g.name+" found 0 test files");process.exit(1);}\
if(fs.existsSync(sum))fs.unlinkSync(sum);\
const args=["--test","--test-concurrency="+g.concurrency];\
if(g.timeout!==null)args.push("--test-timeout="+g.timeout);\
args.push("--test-reporter=tap","--test-reporter-destination=stdout","--test-reporter="+repUrl,"--test-reporter-destination="+sum,...g.files);\
const t0=Date.now();\
const r=spawnSync(process.execPath,args,{stdio:"inherit"});\
const ms=Date.now()-t0;\
if(r.error){console.error("TEST_GROUP "+g.name+" spawn error:",r.error);process.exit(1);}\
if(r.status!==0||r.signal){console.error("TEST_GROUP "+g.name+" failed status="+r.status+" signal="+r.signal);process.exit(r.status||1);}\
const data=JSON.parse(fs.readFileSync(sum,"utf8"));\
const ran=new Set(data.files.map((f)=>path.resolve(f)));\
const exp=new Set(g.files);\
const missing=[...exp].filter((f)=>!ran.has(f));\
const extra=[...ran].filter((f)=>!exp.has(f));\
if(missing.length||extra.length){console.error("TEST_GROUP "+g.name+" file count mismatch expected="+exp.size+" ran="+ran.size+" missing="+missing.join(",")+" extra="+extra.join(","));process.exit(1);}\
const c=data.counts;\
if(!c||typeof c.tests!=="number"||c.tests<=0||c.passed<=0||c.failed!==0||c.cancelled!==0){console.error("TEST_GROUP "+g.name+" invalid counts="+JSON.stringify(c));process.exit(1);}\
if(g.name==="qualification"&&(c.skipped!==0||c.todo!==0)){console.error("TEST_GROUP qualification must not skip/todo skipped="+c.skipped+" todo="+c.todo);process.exit(1);}\
console.log("TEST_GROUP "+g.name+" files="+ran.size+"/"+exp.size+" tests="+c.tests+" pass="+c.passed+" fail="+c.failed+" skipped="+c.skipped+" cancelled="+c.cancelled+" todo="+c.todo+" duration_s="+(ms/1000).toFixed(2));\
tot.files+=ran.size;tot.expected+=exp.size;tot.tests+=c.tests;tot.passed+=c.passed;tot.failed+=c.failed;tot.skipped+=c.skipped;tot.cancelled+=c.cancelled;tot.todo+=c.todo;tot.ms+=ms;\
}\
console.log("TEST_TOTAL files="+tot.files+"/"+tot.expected+" tests="+tot.tests+" pass="+tot.passed+" fail="+tot.failed+" skipped="+tot.skipped+" cancelled="+tot.cancelled+" todo="+tot.todo+" duration_s="+(tot.ms/1000).toFixed(2));\
}finally{for(const f of [rep,sum])if(fs.existsSync(f))fs.unlinkSync(f);}'; \
    fi && npm run build && \
    node -e 'const fs=require("fs");const f="dist/version.json";const v=JSON.parse(fs.readFileSync(f,"utf8"));if(v.version!==process.env.STAMP_VERSION){console.error("version.json not stamped with "+process.env.STAMP_VERSION);process.exit(1)}fs.writeFileSync(f,JSON.stringify({version:v.version,web:process.env.NOEVIA_WEB_SHA,core:process.env.NOEVIA_CORE_SHA})+"\n")'

# Sanitize source independently of the test stage, which may itself create runtime state.
FROM node:22-alpine@sha256:4e5e4d771c83a7427bf92fa7706b43a3bb0e0374ff2583319a4af2e46e05e694 AS server-source
COPY core/server /server
RUN rm -rf /server/ui-data

# Runtime (glibc for sqlite-vec / better-sqlite3).
FROM node:22-bookworm@sha256:452a97b71465cc1dfb61eddf8e5f3b6f156bab7de21f37d25d8a61eaccc24844
WORKDIR /app
# tini (Debian bookworm 0.19.0-1+b3, MIT; the init behind docker run --init): PID 1 for the native supervisor
# only (NOEVIA_RUST_SUPERVISOR=1, build/web-supervisor.sh, sbstndalton/noevia#2702). The default start never runs it.
# openssh-client: the Agents tab reaches Novie's door through `ssh` (docs/novie-tab.md). The base image happens to have it; asked for by name, so a base
# without it can't turn every request there into "lost". `ssh -V` fails the build if it is not there after all.
RUN apt-get update && apt-get install -y --no-install-recommends tini=0.19.0-1+b3 openssh-client && rm -rf /var/lib/apt/lists/* && tini --version && ssh -V
# sbstndalton/noevia#4183, #4317: the unprivileged account (`USER 10001:10001` below) that web runs as by default.
# Gives uid 10001 a passwd entry (node's os.userInfo() throws for an unnamed uid, and Docker takes HOME from it).
# No shell, no login. Pre-create runtime mount points with uid/gid 10001 ownership so fresh named volumes and
# deployments without explicit tmpfs/chown overrides are writable/traversable by 10001:10001.
RUN groupadd --gid 10001 noevia && useradd --uid 10001 --gid 10001 --no-create-home --home-dir /srv/noevia-home --shell /usr/sbin/nologin noevia
RUN install -d -o 10001 -g 10001 -m 0700 /srv/noevia-home /var/lib/noevia-owner-loop  && install -d -o 10001 -g 10001 -m 0750 /app/server/ui-data  && install -d -o 0 -g 10001 -m 0750 /run/tick-executor
COPY --from=build /app/dist ./dist
# /api/ready reads dist/version.json; package.json (web's) is the fallback (#337).
COPY web/package.json ./
COPY core/server/package.json core/server/package-lock.json* ./server/
RUN --mount=type=cache,id=noevia-server-npm,target=/root/.npm,sharing=locked \
    cd server && NODE_OPTIONS=--dns-result-order=ipv4first npm ci --no-fund --no-audit
COPY --from=server-source /server ./server
COPY --from=dav-parse /out/dav-parse.wasm ./server/wasm/dav-parse.wasm
# core owns contracts/; server/ requires it as ../contracts.
COPY core/contracts ./contracts
# #1990, #2077: in-image server qualification needs the project-store stand-ins and
# synthetic account seeder from ../tests/server. Copy only these fixtures, rather
# than the rest of core/tests/server; the legacy-claim test must run without skips.
COPY core/tests/server/project-store-stub.cjs core/tests/server/project-store-server.cjs core/tests/server/seed-account.cjs ./tests/server/
# Required by differential/selector tests mounted into the shipped runtime at qualification.
COPY --from=build /app/tests/reference ./tests/reference
# noevia-server on UI_PORT and Node on loopback UI_PORT+1000 (build/web-supervisor.sh). Since
# sbstndalton/noevia#1071 that is the only front, and it owns sign-in, the project routes and the
# store with no switch; the supervisor refuses to start without it. The rs-less build leaves
# /out empty and the image without the binary, which the supervisor refuses too.
COPY --from=front /out/ /usr/local/bin/
COPY --from=web-supervisor /out/noevia-web-supervisor /usr/local/bin/noevia-web-supervisor
COPY --from=planner /opt/autoengine/ /opt/autoengine/
COPY noevia/build/web-supervisor.sh /app/web-supervisor.sh
ARG OCI_REVISION=""
ARG OCI_SOURCE="https://github.com/sbstndalton/noevia"
ARG OCI_VERSION=""
ARG OCI_CREATED=""
LABEL org.opencontainers.image.revision="${OCI_REVISION}" \
      org.opencontainers.image.source="${OCI_SOURCE}" \
      org.opencontainers.image.version="${OCI_VERSION}" \
      org.opencontainers.image.created="${OCI_CREATED}"
# sbstndalton/noevia#4317: run web unprivileged by default so Config.User is never empty or 0.
# Root-only one-shots (web-init, web-root.override.yml, web-code-root.override.yml) explicitly set user: "0:0".
USER 10001:10001
ENV UI_PORT=8021 NOEVIA_FRONT=rust NOEVIA_WEB_DIST=/app/dist
EXPOSE 8021
# The same GET /api/setup/status probe as before (node fetch, 5 s); with NOEVIA_WEB_SUPERVISOR_RUST=1, noevia-web-supervisor --health; with NOEVIA_RUST_SUPERVISOR=1 or no node, curl.
HEALTHCHECK --interval=30s --timeout=6s --start-period=30s --retries=3 CMD ["bash", "/app/web-supervisor.sh", "--health"]
CMD ["bash", "/app/web-supervisor.sh"]
