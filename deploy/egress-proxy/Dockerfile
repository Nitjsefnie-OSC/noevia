# syntax=docker/dockerfile:1.7
# noevia code-task egress proxy, Rust (#926): `egress-proxy` from the noevia-rs tree (rs/), pinned to
# one noevia-rs commit of this repo's history (CI's "Rust pins are in this repo's history") and staged
# into rs-pins/ by deploy/tools/stage-rs-pins.sh (assemble-release.sh does it for a release tree) as a
# tar whose sha256 is checked before anything is built. No token, secret or download is involved.
# Dark: used only with CODE_EGRESS_IMPL=rust and deploy/examples/code-egress-rust.override.yml.
# See docs/egress-grant-contract.md.
FROM rust:1.99-slim-bookworm@sha256:2c3a22f0a5533ea2dd5a16627bc841228151faa2d4de2644ac9987e4a2f1f2fa AS build
ARG NOEVIA_RS_REF=70d51bf14d117bb541c1a1ca3f194e90dca5943e
ARG NOEVIA_RS_SHA256=53f984670ec24117ef8c92843e2cd19dad42ef07b35bc59e469a53924f4cc489
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2
WORKDIR /src
# The noevia-rs snapshot comes from this repo's own history, never from GitHub: deploy/tools/stage-rs-pins.sh
# (assemble-release.sh runs it for every release tree) writes `git archive --prefix=noevia-rs-<ref>/ <ref>` of
# NOEVIA_RS_REF to rs-pins/<ref>.tar in this build context; NOEVIA_RS_SHA256 is that tar's sha256, checked before
# anything is built. No token or secret is involved.
RUN --mount=type=bind,source=rs-pins,target=/pins \
    echo "${NOEVIA_RS_SHA256}  /pins/${NOEVIA_RS_REF}.tar" | sha256sum -c - \
 && tar -xf "/pins/${NOEVIA_RS_REF}.tar" --strip-components=1 \
 && cargo build --release --locked -p egress-proxy \
 && (./target/release/egress-proxy --help 2>&1 || true) | grep -q usage

FROM debian:bookworm-slim@sha256:7c7b2c966bc9ee8cedfeef67e0e279108992c77681fa595db4a9d65c06ccc587 AS runtime
COPY --from=build /src/target/release/egress-proxy /usr/local/bin/egress-proxy
# No shell tools are needed at run time; the proxy runs unprivileged and reads only the grant key
# file from its read-only mount.
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/egress-proxy"]

# Explicit native profile: an older globally selected pin must fail the image build rather
# than silently start a legacy grant listener. Metadata is only a source-compatibility gate.
FROM runtime AS native-control
RUN probe="$(/usr/local/bin/egress-proxy --capabilities)" \
 && printf '%s\n' "$probe" | grep -F '"nativeControl":true' \
 && printf '%s\n' "$probe" | grep -F '"noevia-code-egress-control/1"' \
 && printf '%s\n' "$probe" | grep -F '"readiness":"requires-authenticated-ready"'

# Keep the selected release's existing default image and pin smoke check unchanged.
FROM runtime AS release
