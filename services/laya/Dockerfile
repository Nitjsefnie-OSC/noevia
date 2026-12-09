# syntax=docker/dockerfile:1.7
# This global argument remains visible to the final production FROM.
ARG RUNTIME_IMAGE=python:3.12-slim@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016
FROM rust:1.99-slim-bookworm@sha256:2c3a22f0a5533ea2dd5a16627bc841228151faa2d4de2644ac9987e4a2f1f2fa AS native-builder
ARG NOEVIA_RS_REF=e4d9ab873d38781e5acd7750154c6cb7aac64d6a
ARG NOEVIA_RS_SHA256=5dc0b99b030b43d7fdaefe2846ce9c1582c21373b79d1536d315293f1721b8e1
ENV RUSTUP_TOOLCHAIN=1.99.0 CARGO_TERM_COLOR=never
WORKDIR /src
# The noevia-rs snapshot comes from this repo's own history, never from GitHub: deploy/tools/stage-rs-pins.sh
# (assemble-release.sh runs it for every release tree) writes `git archive --prefix=noevia-rs-<ref>/ <ref>` of
# NOEVIA_RS_REF to rs-pins/<ref>.tar in this build context; NOEVIA_RS_SHA256 is that tar's sha256, checked before
# anything is built. No token or secret is involved.
RUN --mount=type=bind,source=rs-pins,target=/pins \
    echo "${NOEVIA_RS_SHA256}  /pins/${NOEVIA_RS_REF}.tar" | sha256sum -c - \
 && tar -xf "/pins/${NOEVIA_RS_REF}.tar" --strip-components=1 \
 && CARGO_TARGET_DIR=/native cargo build --release --locked -p noevia-laya --features native-laya \
 && CARGO_TARGET_DIR=/featureless cargo build --release --locked -p noevia-laya
COPY qualification/Cargo.toml qualification/Cargo.lock /qualification/
COPY qualification/src /qualification/src
RUN cargo build --release --locked --manifest-path /qualification/Cargo.toml --target-dir /probe

# CI builds only these lightweight targets: no engine pip layer or model assets.
FROM python:3.12-slim@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016 AS synthetic-base
WORKDIR /service
COPY server.py /service/server.py
COPY --from=native-builder /probe/release/laya-image-probe /usr/local/bin/laya-image-probe
ENV USE_TF=0 HF_HUB_OFFLINE=1 TRANSFORMERS_OFFLINE=1 TOKENIZERS_PARALLELISM=false OMP_NUM_THREADS=2 MKL_NUM_THREADS=2 PYTHONDONTWRITEBYTECODE=1
USER 1000:1000
HEALTHCHECK --interval=30s --timeout=5s --start-period=90s CMD ["laya-image-probe", "health"]
FROM synthetic-base AS synthetic
COPY --from=native-builder /native/release/noevia-laya /usr/local/bin/noevia-laya
# CI builds this target: the same probe guard as production, so a stale launcher pin fails here first.
RUN rc=0; timeout 10 noevia-laya healthcheck usage-check extra 2>/dev/null || rc=$?; test "$rc" -eq 2
ENTRYPOINT ["noevia-laya"]
FROM synthetic-base AS synthetic-featureless
COPY --from=native-builder /featureless/release/noevia-laya /usr/local/bin/noevia-laya
ENTRYPOINT ["noevia-laya"]

# Production engine installation instructions below are byte-frozen from4f3.
# CI must never build/start this target; model provisioning is a separate action.
FROM ${RUNTIME_IMAGE}
USER root
ARG REUSE_CPU_RUNTIME=false
RUN if [ "$REUSE_CPU_RUNTIME" != true ]; then pip install --no-cache-dir torch==2.14.0 --index-url https://download.pytorch.org/whl/cpu && pip install --no-cache-dir transformers==5.17.0 huggingface_hub==1.32.0 safetensors==0.8.0 numpy==2.5.2; fi
RUN pip install --no-cache-dir --no-deps laya==0.3.5
WORKDIR /service
COPY server.py /service/server.py
COPY --from=native-builder /native/release/noevia-laya /usr/local/bin/noevia-laya
ENV USE_TF=0 HF_HUB_OFFLINE=1 TRANSFORMERS_OFFLINE=1 TOKENIZERS_PARALLELISM=false OMP_NUM_THREADS=2 MKL_NUM_THREADS=2 PYTHONDONTWRITEBYTECODE=1
USER 1000:1000
# The health probe is noevia-laya's own `healthcheck` (the old Python probe's rules, natively): a binary
# older than it would start the server instead (exit 1 or a timeout), so the build requires the usage
# answer only the probe gives (exit 2, no connection, no engine) and refuses anything else (fail closed).
RUN rc=0; timeout 10 noevia-laya healthcheck usage-check extra 2>/dev/null || rc=$?; test "$rc" -eq 2
ENTRYPOINT ["noevia-laya"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=90s CMD ["noevia-laya", "healthcheck"]
