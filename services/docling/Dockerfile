# Native Docling HTTP/worker supervision (#1322). Engine layers below remain unchanged.
FROM rust:1.99-slim-bookworm@sha256:2c3a22f0a5533ea2dd5a16627bc841228151faa2d4de2644ac9987e4a2f1f2fa AS native-docling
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
 && mkdir /out \
 && cargo build --release --locked -p noevia-docling --features native-docling \
 && cp target/release/noevia-docling /out/noevia-docling \
 && cargo build --release --locked -p noevia-docling \
 && cp target/release/noevia-docling /out/noevia-docling-omission
COPY tests/native_image.rs /build/native_image.rs
RUN rustc --edition=2021 /build/native_image.rs -o /out/native-image-probe

# CI-only target: the native HTTP server and the actual worker with a synthetic engine. No model or
# extraction dependencies are installed. This does not qualify the production engine.
FROM python:3.12-slim-bookworm@sha256:44cf1793efa7c7a476bb0f2cff81443f4a072c90c1cb127e2924933daa3e8c64 AS native-contract
WORKDIR /app
COPY --from=native-docling /out/noevia-docling /usr/local/bin/noevia-docling
COPY --from=native-docling /out/native-image-probe /usr/local/bin/native-image-probe
COPY isolated_worker.py fake_converter.py ./
COPY tests/fixtures/native_engine.py ./engine.py
# noevia#1071: the native server is the only owner; the Python HTTP server is retired and gone.
# The pinned noevia-docling still reads the retired selector (unset meant Python), so the image fixes
# it to the native value. A binary built after the retirement ignores it and only warns about any
# other value, so an older .env cannot bring the Python server back.
ENV NOEVIA_DOCLING_IMPL=rust PYTHONDONTWRITEBYTECODE=1
USER 65534:65534
# The health probe, the #700 fixtures and the self test are noevia-docling's own commands (no Python
# outside the engine): a binary older than them would start the server instead (it never exits 2), so
# the build requires the usage answers only those commands give and refuses anything else (fail closed).
RUN set -eu; mkdir /tmp/native-capability; \
    timeout 10 noevia-docling synthetic-pdfs /tmp/native-capability; \
    test -s /tmp/native-capability/synthetic-picture-text.pdf; rm -rf /tmp/native-capability; \
    for usage in "healthcheck usage-check extra" "selftest"; do \
      rc=0; timeout 10 noevia-docling $usage 2>/dev/null >/dev/null || rc=$?; test "$rc" -eq 2; \
    done
HEALTHCHECK --interval=1s --timeout=6s --start-period=1s --retries=3 \
  CMD ["noevia-docling", "healthcheck"]
CMD ["noevia-docling"]

FROM native-contract AS omission-contract
COPY --from=native-docling /out/noevia-docling-omission /usr/local/bin/noevia-docling

FROM python:3.12-slim-bookworm@sha256:44cf1793efa7c7a476bb0f2cff81443f4a072c90c1cb127e2924933daa3e8c64 AS production

RUN apt-get update && apt-get install -y --no-install-recommends \
      tesseract-ocr tesseract-ocr-eng tesseract-ocr-deu \
    && rm -rf /var/lib/apt/lists/*

# Reproducible build (#890). Every Python dependency is pinned by version and sha256, so a layer
# cache miss rebuilds the same image instead of re-resolving the newest torch and transitive
# dependencies. `pip install --no-deps --require-hashes` forbids pip from resolving anything.
# Normal docling releases do not rebuild at all: they ship as an app-only overlay FROM the previous
# cowork-docling image (docs/deployment.md, "Docling release path"). Rebuild this file only to
# change a dependency, and then regenerate the lock files first (headers say how).
COPY requirements.txt requirements-torch-cpu.txt download_models.py /build/

# CPU-only torch, explicitly. On Linux, `pip install torch` from PyPI resolves
# to the CUDA build and drags in the nvidia-* wheels — multiple GB of CUDA
# runtime that this image will never execute, on a host whose GPU is committed
# to llama.cpp. The CPU index is the difference between a ~1 GB layer and a
# ~4 GB one. torch and torchvision are locked in requirements-torch-cpu.txt.
RUN pip install --no-cache-dir --no-deps --require-hashes \
      --index-url https://download.pytorch.org/whl/cpu -r /build/requirements-torch-cpu.txt

# Everything else, from requirements.txt (generated from requirements.in):
#   docling-slim[convert-core,models-local,format-pdf,format-office,format-opendocument,
#                format-html,feat-ocr-tesserocr]==2.129.0 — narrow extras rather than `docling[all]`:
#     convert-core / models-local  — the layout + TableFormer pipeline
#     format-*                     — PDF, Office, OpenDocument, HTML
#     feat-ocr-tesserocr           — Tesseract OCR via tesserocr (its wheel bundles libtesseract;
#                                    the tesseract-ocr packages above provide the CLI and the data)
#   Deliberately absent: feat-ocr-easyocr (~13 s/page on CPU) and models-vlm-inline (the 2B chart
#   model). Charts are a separate decision.
#   opencv-python-headless — TableFormer imports cv2 at construction time (docling_ibm_models'
#   tf_predictor) and none of the extras pull OpenCV in; without it the converter raises
#   ModuleNotFoundError the moment do_table_structure is on, which is the feature this service
#   exists for. Headless: the GUI build wants libGL and X libraries absent from the slim base.
RUN pip install --no-cache-dir --no-deps --require-hashes -r /build/requirements.txt

# Fetch the models at BUILD time, into the image. The running container then
# never reaches HuggingFace — which matters because this host is meant to work
# without outbound access, and because a first upload should not stall behind a
# 1.6 GB download. Also means the image is a fixed, auditable artefact.
ENV HF_HUB_OFFLINE=1 \
    DOCLING_ARTIFACTS_PATH=/opt/docling-models \
    OMP_THREAD_LIMIT=1 \
    OMP_NUM_THREADS=2
# Only `layout` and `tableformer` are fetched, and pinned to exact Hugging Face commits by
# download_models.py. `docling-tools models download` with no arguments resolves its whole default
# set, which includes the PP-OCR/rapidocr recognizers — and rapidocr is not installed here, so
# resolution raises ImportError and the build dies. Even with the two names it resolves the layout
# model at the floating revision "main", which is why this does not call it. OCR goes through the
# Tesseract CLI, which needs no downloaded model at all. Measured 669 MB, not the ~1.6 GB first
# assumed.
RUN HF_HUB_OFFLINE=0 python /build/download_models.py /opt/docling-models \
    && chmod -R a+rX /opt/docling-models && rm -rf /build

COPY --from=native-docling /out/noevia-docling /usr/local/bin/noevia-docling
# noevia#1071: the native server is the only owner; the Python HTTP server is retired and gone.
# The pinned noevia-docling still reads the retired selector (unset meant Python), so the image fixes
# it to the native value. A binary built after the retirement ignores it and only warns about any
# other value, so an older .env cannot bring the Python server back.
ENV NOEVIA_DOCLING_IMPL=rust
WORKDIR /app
# isolated_worker.py runs each conversion in a child process the native server (noevia-docling)
# kills on a deadline or client disconnect (#854, #1322); conversions cannot start without it.
# engine.py is the engine half (Docling calls only); the extraction policy is native. The #700
# fixtures and the self test are `noevia-docling synthetic-pdfs DIR` and `noevia-docling selftest FILE`.
COPY engine.py isolated_worker.py ./
USER 65534:65534
# The health probe, the #700 fixtures and the self test are noevia-docling's own commands (no Python
# outside the engine): a binary older than them would start the server instead (it never exits 2), so
# the build requires the usage answers only those commands give and refuses anything else (fail closed).
RUN set -eu; mkdir /tmp/native-capability; \
    timeout 10 noevia-docling synthetic-pdfs /tmp/native-capability; \
    test -s /tmp/native-capability/synthetic-picture-text.pdf; rm -rf /tmp/native-capability; \
    for usage in "healthcheck usage-check extra" "selftest"; do \
      rc=0; timeout 10 noevia-docling $usage 2>/dev/null >/dev/null || rc=$?; test "$rc" -eq 2; \
    done
EXPOSE 8031
HEALTHCHECK --interval=30s --timeout=6s --start-period=120s --retries=3 \
  CMD ["noevia-docling", "healthcheck"]
CMD ["noevia-docling"]
