# The coding sandbox: an ACP harness, and nothing else.
#
# Deliberately not the web image. That one carries noevia's server, its state directory and its
# credentials, and a coding agent has no business near any of them. This image holds a harness,
# a supervisor and a Node runtime.
#
# The harness is pinned. An agent that updates itself under you is a supply-chain change you did
# not review, in the one container allowed to run arbitrary commands.
# sandbox-bridge.wasm (#999): the Rust/WebAssembly port of the bridge's framing, toolCallFor, start
# line and containment decision, used only with SANDBOX_BRIDGE_IMPL=rust. sandbox-bridge.lock pins the
# noevia-rs ref, its snapshot's sha256 and the module sha256; the snapshot is checked before anything is
# built and the module after (the same recipe as the web image's dav-parse.wasm). Every noevia-rs
# snapshot below comes from this repo's own history, never from GitHub: deploy/tools/stage-rs-pins.sh
# (assemble-release.sh runs it for every release tree) writes `git archive --prefix=noevia-rs-<ref>/ <ref>`
# of each pinned commit to rs-pins/<ref>.tar in this build context. No token, secret or download.
FROM node:22-bookworm-slim AS sandbox-bridge-src
COPY sandbox-bridge.lock /lock
RUN --mount=type=bind,source=rs-pins,target=/pins set -e; eval "$(grep -E '^(NOEVIA_RS_REF|NOEVIA_RS_SHA256)=[0-9a-f]+$' /lock)"; \
    echo "$NOEVIA_RS_SHA256  /pins/$NOEVIA_RS_REF.tar" | sha256sum -c -; \
    mkdir /rs && tar -xf "/pins/$NOEVIA_RS_REF.tar" --strip-components=1 -C /rs

FROM rust:1.99-slim-bookworm AS sandbox-bridge
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never
COPY --from=sandbox-bridge-src /rs /src
COPY sandbox-bridge.lock /lock
WORKDIR /src
RUN set -e; rustup target add wasm32-unknown-unknown; \
    tools/build-sandbox-bridge-wasm.sh /out/sandbox-bridge.wasm; \
    echo "$(sed -n 's/^SANDBOX_BRIDGE_WASM_SHA256=//p' /lock)  /out/sandbox-bridge.wasm" | sha256sum -c -

# Draft native supervisor source pin (#1071). This is deliberately separate
# from sandbox-bridge.lock until the reviewed native source and image qualify
# together. A release must reconcile the two refs through the normal pin gate.
FROM node:22-bookworm-slim AS native-supervisor-src
ARG NATIVE_SUPERVISOR_RS_REF=120533acc5362a81a2c24483320534873d402f9d
ARG NATIVE_SUPERVISOR_RS_SHA256=cb46b3e15adcdd315ca4b42181db54ac56e9aa82a29563841c1254739d7911d6
RUN --mount=type=bind,source=rs-pins,target=/pins set -eu; \
    printf '%s\n' "$NATIVE_SUPERVISOR_RS_REF" | grep -Eq '^[0-9a-f]{40}$'; \
    printf '%s\n' "$NATIVE_SUPERVISOR_RS_SHA256" | grep -Eq '^[0-9a-f]{64}$'; \
    echo "$NATIVE_SUPERVISOR_RS_SHA256  /pins/$NATIVE_SUPERVISOR_RS_REF.tar" | sha256sum -c -; \
    mkdir /native-rs && tar -xf "/pins/$NATIVE_SUPERVISOR_RS_REF.tar" --strip-components=1 -C /native-rs

FROM rust:1.99-slim-bookworm AS native-supervisor
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never
COPY --from=native-supervisor-src /native-rs /src
WORKDIR /src
RUN cargo build --locked --release -p code-sandbox-supervisor --bins \
 && test -x target/release/code-sandbox-supervisor \
 && test -x target/release/code-sandbox-session-exec

# The verifier source pin is a canonical Git-export content digest. It is
# independent of tar owner/time and compression; the bounded validator checks every
# path/type/executable bit/content of the staged rs-pins/<ref>.tar before extracting any build input.
FROM python:3.12-slim-bookworm AS native-verifier-src
ARG NATIVE_VERIFIER_RS_REF=a00ea77579f6f88ee231a34d2a234b6d474449b8
ARG NATIVE_VERIFIER_RS_SUBTREE=rs
ARG NATIVE_VERIFIER_SOURCE_SHA256=464f019d331391260da3aeed4cefbea32d05c5a7c6fca6d779bdd93f9dfe6655
COPY verify-native-source.py /verify-native-source.py
RUN --mount=type=bind,source=rs-pins,target=/pins set -eu; \
    printf '%s\n' "$NATIVE_VERIFIER_RS_REF" | grep -Eq '^[0-9a-f]{40}$'; \
    printf '%s\n' "$NATIVE_VERIFIER_SOURCE_SHA256" | grep -Eq '^[0-9a-f]{64}$'; \
    python3 /verify-native-source.py extract "/pins/$NATIVE_VERIFIER_RS_REF.tar" "noevia-rs-$NATIVE_VERIFIER_RS_REF" "$NATIVE_VERIFIER_SOURCE_SHA256" /verifier-rs

FROM rust:1.99-slim-bookworm AS native-verifier
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2
COPY --from=native-verifier-src /verifier-rs /src
WORKDIR /src
RUN cargo build --locked --release -p code-verify-native --bin code-verify-native \
 && test -x target/release/code-verify-native \
 && target/release/code-verify-native --capabilities > /verifier-capabilities.json
# This static probe binds the artifact family only; namespace readiness and
# actual helper/cleanup behavior require the isolated Linux qualification.

# Qualification artifact only; never copied into the shipped runtime image.
# Compiled against the same Debian family, then executed only in an owned
# restricted verifier namespace by the mandatory Linux job.
FROM native-verifier AS native-verifier-fixtures
COPY tests/native-verifier-clone.c /native-verifier-clone.c
RUN cc -O2 -Wall -Wextra -Werror /native-verifier-clone.c -o /native-verifier-clone

# Tiny N-API addon compiled against the same Debian bookworm glibc so the Node
# supervisor sets PR_SET_DUMPABLE=0 inside its own process after execve() (#4195).
FROM native-verifier AS nondumpable-addon
COPY nondumpable.c /nondumpable.c
RUN cc -shared -fPIC -O2 -Wall -Wextra -Werror -Wl,--build-id=none -Wl,-z,relro,-z,now -Wl,-z,noexecstack /nondumpable.c -o /nondumpable.node

FROM node:22-bookworm-slim

ARG HARNESS_PACKAGE=opencode-ai
ARG HARNESS_VERSION=1.18.31
# python3 (#3498): Debian's interpreter and standard library only. No pip, no ensurepip, no dev headers:
# with no network a task cannot install packages anyway, and node and bash already run arbitrary
# code as the agent user, so this adds no new kind of capability. Without it every approved
# `python3 ...` command a task asks for exits 127.
RUN apt-get update \
 && apt-get install -y --no-install-recommends git ca-certificates python3 \
 && rm -rf /var/lib/apt/lists/* \
 && if [ "$HARNESS_PACKAGE" = "@earendil-works/pi-coding-agent" ]; then \
      npm install -g --ignore-scripts --no-fund --no-audit "${HARNESS_PACKAGE}@${HARNESS_VERSION}"; \
    else \
      npm install -g --no-fund --no-audit "${HARNESS_PACKAGE}@${HARNESS_VERSION}"; \
    fi \
 && npm cache clean --force

WORKDIR /srv
# pi-acp-bridge.cjs: noevia's own ACP bridge for pi (routes pi's approvals to noevia). Used only
# when the image installs pi (HARNESS_PACKAGE=@earendil-works/pi-coding-agent) and runs with
# CODE_HARNESS_COMMAND=node CODE_HARNESS_ARGS=/srv/pi-acp-bridge.cjs and CODE_HARNESS_NAME=pi on web.
# The verifier is native-only. Its frozen Node reference stays in tests/oracles and
# is never installed as a production fallback.
COPY supervisor.cjs pi-acp-bridge.cjs ./
COPY --chmod=0555 session-reaper.py /srv/session-reaper.py
COPY --from=nondumpable-addon --chmod=0555 /nondumpable.node /srv/nondumpable.node
RUN node -e 'const s=require("/srv/supervisor.cjs");if(s.enableNonDumpable("/srv/nondumpable.node")!==true)process.exit(1)'
# SANDBOX_BRIDGE_IMPL=rust (#999; default js): the loader, its lock and the checked module. Read-only
# like everything else here; the loader re-checks the module's sha256 against the lock at startup.
COPY sandbox-bridge-wasm.cjs sandbox-bridge.lock ./
COPY --from=sandbox-bridge /out/sandbox-bridge.wasm ./wasm/sandbox-bridge.wasm
# The reviewed Rust supervisor and session helper are siblings: the supervisor
# resolves the helper beside its own executable before binding a listener.
COPY --from=native-supervisor --chmod=0555 /src/target/release/code-sandbox-supervisor /usr/local/libexec/noevia/code-sandbox-supervisor
COPY --from=native-supervisor --chmod=0555 /src/target/release/code-sandbox-session-exec /usr/local/libexec/noevia/code-sandbox-session-exec
COPY --from=native-verifier --chmod=0555 /src/target/release/code-verify-native /usr/local/libexec/noevia/code-verify-native
RUN /usr/local/libexec/noevia/code-verify-native --capabilities | node -e 'let s="";process.stdin.on("data",b=>s+=b);process.stdin.on("end",()=>{const c=JSON.parse(s);if(c.probe!=="source-capability"||c.nativeVerifier!==true||c.oneShot!==true||c.readiness!=="requires-isolated-namespace-init"||c.requestMaxBytes!==65536||!c.capabilities.includes("noevia-code-verify/1"))process.exit(1)})'
COPY --chmod=0555 native-supervisor-entrypoint.sh /srv/native-supervisor-entrypoint.sh
# The verifier's socket directory: root's, 0770, so a fresh named volume inherits that owner and
# neither the agent (1000), git (1002) nor the test command (1003) can enter it. Web connects as
# root. Mount points for the verifier's tmpfs copies exist in the read-only root.
RUN mkdir -p /run/noevia-verify /verify/copy /verify/run && chown 0:0 /run/noevia-verify && chmod 0770 /run/noevia-verify

# `node` (uid 1000) already exists in this image. Nothing here runs as root.
USER node
ENV PORT=8030 \
    WORKSPACE_ROOT=/workspaces \
    CODE_HARNESS_COMMAND=opencode \
    CODE_HARNESS_ARGS=acp \
    CODE_SANDBOX_SUPERVISOR_IMPL=node \
    HARNESS_VERSION=${HARNESS_VERSION}
ARG OCI_REVISION=""
ARG OCI_SOURCE="https://github.com/sbstndalton/noevia"
ARG OCI_VERSION=""
ARG OCI_CREATED=""
LABEL org.opencontainers.image.revision="${OCI_REVISION}" \
      org.opencontainers.image.source="${OCI_SOURCE}" \
      org.opencontainers.image.version="${OCI_VERSION}" \
      org.opencontainers.image.created="${OCI_CREATED}"
EXPOSE 8030

# No health check on purpose: a connection to this port starts an agent, so probing it would
# start one every thirty seconds. Compose watches the process instead.
CMD ["/srv/native-supervisor-entrypoint.sh"]
