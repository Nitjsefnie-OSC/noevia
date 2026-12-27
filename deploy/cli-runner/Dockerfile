# syntax=docker/dockerfile:1.7
# noevia CLI runner (subscription sign-in slice 1): `cli-runner` from the noevia-rs tree, pinned to one
# noevia-rs commit of this repo's history and staged into rs-pins/ by deploy/tools/stage-rs-pins.sh (sha256
# checked before anything is built), plus the official CLIs staged into cli-pins/ by stage-cli-pins.sh from
# pins.env (each file's sha256/sha512 checked again here). Nothing is downloaded at run time: no npx, no
# installer, auto-update off (the runner also sets DISABLE_AUTOUPDATER and AGY_CLI_DISABLE_AUTO_UPDATE, and gives codex
# check_for_update_on_startup=false).
# A CLI whose pin is empty is simply not in the image (its row reads "Not installed").
FROM rust:1.99-slim-bookworm@sha256:2c3a22f0a5533ea2dd5a16627bc841228151faa2d4de2644ac9987e4a2f1f2fa AS build
# The rs/ subtree of one commit of this repo (Codex and Gemini turns, #4063/#4150), staged by stage-rs-pins.sh as
# `git archive --prefix=noevia-rs-<ref>/ <ref>:rs` at that commit's time; NOEVIA_RS_SHA256 is that tar's sha256.
ARG NOEVIA_RS_REF=9b9580af33d51a40ae938f03dc73c84cd17aca26
ARG NOEVIA_RS_SUBTREE=rs
ARG NOEVIA_RS_SHA256=f19f93764b71f06b6378ae5d4552036dbe372cdcc02237ed1d8c947074952f3e
ARG CARGO_BUILD_JOBS=2
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}
WORKDIR /src
RUN --mount=type=bind,source=rs-pins,target=/pins \
    --mount=type=cache,id=noevia-clirunner-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    echo "${NOEVIA_RS_SHA256}  /pins/${NOEVIA_RS_REF}.tar" | sha256sum -c - \
 && tar -xf "/pins/${NOEVIA_RS_REF}.tar" --strip-components=1 \
 && cargo build --release --locked -p cli-runner

FROM debian:bookworm-slim@sha256:7c7b2c966bc9ee8cedfeef67e0e279108992c77681fa595db4a9d65c06ccc587 AS clis
WORKDIR /stage
# pins.env and the staged files: every file named there must be present and match its digest.
COPY pins.env /stage/pins.env
RUN --mount=type=bind,source=cli-pins,target=/cli-pins \
    set -eu; . /stage/pins.env; mkdir -p /opt/noevia-cli/bin /opt/noevia-cli/agy; \
    if [ -n "${CLAUDE_VERSION}" ]; then \
      echo "${CLAUDE_SHA256}  /cli-pins/claude-${CLAUDE_VERSION}" | sha256sum -c -; \
      install -m 0755 "/cli-pins/claude-${CLAUDE_VERSION}" /opt/noevia-cli/bin/claude; fi; \
    if [ -n "${AGY_VERSION}" ]; then \
      echo "${AGY_SHA512}  /cli-pins/agy-${AGY_VERSION}.tar.gz" | sha512sum -c -; \
      tar -xzf "/cli-pins/agy-${AGY_VERSION}.tar.gz" -C /opt/noevia-cli/agy; \
      ln -s "../agy/$(cd /opt/noevia-cli/agy && find . -type f -name antigravity -perm -u+x | head -n 1)" /opt/noevia-cli/bin/agy; \
      test -x /opt/noevia-cli/bin/agy; fi; \
    if [ -n "${CODEX_VERSION}" ]; then \
      echo "${CODEX_SHA256}  /cli-pins/codex-${CODEX_VERSION}.tar.gz" | sha256sum -c -; \
      mkdir -p /tmp/codex && tar -xzf "/cli-pins/codex-${CODEX_VERSION}.tar.gz" -C /tmp/codex codex-x86_64-unknown-linux-musl; \
      install -m 0755 /tmp/codex/codex-x86_64-unknown-linux-musl /opt/noevia-cli/bin/codex; rm -rf /tmp/codex; fi; \
    if [ -n "${FREEBUFF_VERSION}" ]; then \
      echo "${FREEBUFF_SHA256}  /cli-pins/freebuff-${FREEBUFF_VERSION}" | sha256sum -c -; \
      install -m 0755 "/cli-pins/freebuff-${FREEBUFF_VERSION}" /opt/noevia-cli/bin/freebuff; fi

# The turn sidecar (sign-in slice 3a/3c, deploy/cli-runner/sidecar): Node 22.24.0 and the glue with its locked
# dependencies (`npm ci --ignore-scripts`: every package by integrity from package-lock.json, nothing runs at install;
# the same install CI's sidecar canary runs). Only src/ is copied: vendor/ is checked by check-vendor.sh and not used
# yet. The runner starts it per account (config.rs: /opt/noevia-cli/node/bin/node, /opt/noevia-cli/sidecar/src/
# server.mjs); without it a turn is refused as not installed. Turns stay off until `cliTurns`.
FROM node:22-bookworm-slim@sha256:bb1bfa8eeb0ecbb463fc52f1b689d147b73f53cc57ab6cf0d22eb27504e27070 AS sidecar
WORKDIR /opt/noevia-cli/sidecar
COPY sidecar/package.json sidecar/package-lock.json ./
# --omit=optional: the SDK's optional per-platform packages are its own bundled copies of Claude Code (about 460 MB);
# the sidecar runs only the pinned /opt/noevia-cli/bin/claude (pathToClaudeCodeExecutable), so none of them is installed.
# Then the build fails if any copy of Claude Code is in node_modules anyway (a future SDK moving one out of its optional
# packages), and node_modules/.bin (package helper links, never on PATH) is removed.
RUN --mount=type=cache,id=noevia-clirunner-npm,target=/root/.npm,sharing=locked \
    npm ci --ignore-scripts --omit=dev --omit=optional --no-audit --no-fund \
 && stray="$(find node_modules \( -path 'node_modules/@anthropic-ai/claude-agent-sdk-*' -o -type f -name claude -o -path 'node_modules/@anthropic-ai/*' -name cli.js \) -print)" \
 && if [ -n "$stray" ]; then echo "stray Claude Code in the sidecar: $stray" >&2; exit 1; fi \
 && rm -rf node_modules/.bin
COPY sidecar/src ./src

FROM debian:bookworm-slim@sha256:7c7b2c966bc9ee8cedfeef67e0e279108992c77681fa595db4a9d65c06ccc587 AS runtime
# libstdc++6: the Node binary links it.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libstdc++6 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/cli-runner /usr/local/bin/cli-runner
COPY --from=clis /opt/noevia-cli /opt/noevia-cli
COPY --from=sidecar /usr/local/bin/node /opt/noevia-cli/node/bin/node
COPY --from=sidecar /opt/noevia-cli/sidecar /opt/noevia-cli/sidecar
# Root with only the capabilities compose.cli-runner.yaml adds; every CLI runs as its account's uid.
USER 0:0
ENTRYPOINT ["/usr/local/bin/cli-runner"]
