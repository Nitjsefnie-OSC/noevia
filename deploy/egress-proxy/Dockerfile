# syntax=docker/dockerfile:1.7
# noevia code-task egress proxy, Rust (#926): `egress-proxy` from the noevia-rs tree (rs/), pinned to
# the rs/ subtree of one commit of this repo's origin/main (CI's "Rust pins are in this repo's history") and staged
# into rs-pins/ by deploy/tools/stage-rs-pins.sh (assemble-release.sh does it for a release tree) as a
# tar whose sha256 is checked before anything is built. No token, secret or download is involved.
# Dark: used only with CODE_EGRESS_IMPL=rust and deploy/examples/code-egress-rust.override.yml.
# See docs/egress-grant-contract.md.
FROM rust:1.99-slim-bookworm@sha256:2c3a22f0a5533ea2dd5a16627bc841228151faa2d4de2644ac9987e4a2f1f2fa AS build
ARG NOEVIA_RS_REF=15ca67acef5f1cacbd37e921e8bb272ffa899de0
ARG NOEVIA_RS_SUBTREE=rs
ARG NOEVIA_RS_SHA256=fde7c7b8b46237d9a991200f7ca2cc3c40fb189cfb004d066ca71ee36b6cf594
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=2
WORKDIR /src
# The noevia-rs snapshot comes from this repo's own history, never from GitHub: deploy/tools/stage-rs-pins.sh
# (assemble-release.sh runs it for every release tree) writes `git archive --prefix=noevia-rs-<ref>/ <ref>:rs` at
# that commit's time to rs-pins/<ref>.tar in this build context; NOEVIA_RS_SHA256 is that tar's sha256, checked before
# anything is built. No token or secret is involved.
RUN --mount=type=bind,source=rs-pins,target=/pins \
    echo "${NOEVIA_RS_SHA256}  /pins/${NOEVIA_RS_REF}.tar" | sha256sum -c - \
 && tar -xf "/pins/${NOEVIA_RS_REF}.tar" --strip-components=1 \
 && cargo build --release --locked -p egress-proxy \
 && (./target/release/egress-proxy --help 2>&1 || true) | grep -q usage

FROM debian:bookworm-slim AS runtime
COPY --from=build /src/target/release/egress-proxy /usr/local/bin/egress-proxy
# No shell tools are needed at run time; the proxy runs unprivileged and reads only the grant key
# file from its read-only mount.
ARG OCI_REVISION=""
ARG OCI_SOURCE="https://github.com/sbstndalton/noevia"
ARG OCI_VERSION=""
ARG OCI_CREATED=""
LABEL org.opencontainers.image.revision="${OCI_REVISION}" \
      org.opencontainers.image.source="${OCI_SOURCE}" \
      org.opencontainers.image.version="${OCI_VERSION}" \
      org.opencontainers.image.created="${OCI_CREATED}"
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
