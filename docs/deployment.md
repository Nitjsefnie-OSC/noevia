# Deployment and release operations

This public guide describes the release process. It is not an inventory of any running
installation. Keep host addresses, accounts, filesystem layouts, Compose Manager copies,
backup locations, credentials, and deployment receipts in an operator-owned local runbook.
`deploy/private/` is ignored by this repository; verify that local records remain untracked
before committing. Do not place them in a cloud-synced folder or attach them to an issue.

## Releasing after the repo split (#952)

The integration repository contains Compose definitions, deployment helpers, documentation,
and `release/versions.lock`. The client, core, services, and Rust workspace live in separate
repositories. An archive of this repository alone is not a complete application release.

1. Select reviewed commits with green CI. Record the exact integration commit and component
   refs. Preserve the current release and rollback configuration locally.
2. Assemble the pinned source with `deploy/tools/assemble-release.sh <commit> <output-dir>`.
   Verify the archive and recorded checksums. Use the supported build flow described by
   [DEPLOY.md](../DEPLOY.md), the helper usage, and the selected release's contracts.
3. Build and qualify the candidate before changing the active release. Keep disposable test
   state separate from production mounts. No test may read or modify a real Diary corpus.
   Build release images on the dedicated build host rather than on an inference or production
   host (see [Building release images on a dedicated build host](#building-release-images-on-a-dedicated-build-host)).
4. Validate the installation's effective Compose configuration and writable mounts. Generic
   repository Compose files do not automatically synchronize with an operator's saved copies.
5. Back up configuration and application state with the installation's approved procedure;
   verify the backup and recovery inputs before cutover.
6. Check idle jobs, model activity, and the installation's backup/maintenance windows. Recreate
   only the services covered by the approved release, through the required preflight wrapper.
7. Verify readiness, selected image identities, native capabilities, scoped state integrity,
   and logs. Record what passed, what was skipped, and the rollback decision locally.

### Building release images on a dedicated build host

Keep image builds off inference and production hosts. Configure the dedicated build host (running
rootless Docker + Buildx) as the default in the release operator environment:

```sh
export NOEVIA_BUILD_HOST_SSH="<user>@<build-host>"
export NOEVIA_BUILD_HOST_SSH_OPTS="-p <port>"        # optional
export NOEVIA_BUILD_HOST_REMOTE_DIR="<staging-dir>"  # optional, default /tmp
bash deploy/tools/build-web-release.sh "$SHA" "$TREE"
```

`build-web-release.sh` streams the assembled release tree to the build host, builds `cowork-web:<sha>`
with the required `COWORK_VERSION`, `REQUIRE_RELEASE_VERSION=1`, and OCI labels, verifies
`/app/dist/version.json`, and removes the temporary remote build context on exit.

- **Explicit local fallback:** To fall back to building on the local Docker host (for example when
  the dedicated build host is unavailable or for a pre-consolidation tree that mounts `gh_read`),
  pass `--local-build` explicitly (or set `NOEVIA_LOCAL_BUILD=1`), which overrides
  `NOEVIA_BUILD_HOST_SSH`:
  ```sh
  bash deploy/tools/build-web-release.sh --local-build "$SHA" "$TREE"
  ```
- **Transferring the image to the deployment host:** Stream the built image directly from the build
  host to the deployment host without writing tarballs onto an intermediate inference host:
  ```sh
  ssh $NOEVIA_BUILD_HOST_SSH_OPTS "$NOEVIA_BUILD_HOST_SSH" \
    "PATH=\$HOME/.local/bin:\$PATH docker save cowork-web:$SHA" \
    | ssh "<deploy-host>" "docker load"
  ```
  Verify the loaded image digest, `/app/dist/version.json`, OCI labels, and `/app/server/wasm/dav-parse.wasm`
  before rendering or staging the release kit.

Keep `cowork`-prefixed environment variables, image names, container identities, cookies,
state paths, and storage keys compatible. Documentation cleanup does not migrate them.
Preserve configured remote inference endpoints and intentionally stopped model containers.
Do not start a model, benchmark, or deployment simply to check this guide.

## Settings and native-service compatibility

Model execution may use a self-hosted inference service, external providers, or an optional
local runtime. Retain the service-role boundaries, authentication, tenant isolation, write
approvals, and endpoint validation whichever execution path is configured.

At a native-image boundary, review the exact release contract before removing retired selector
keys. Keep the old image, its configuration, and its selector values together for rollback.
Do not copy historical selector lists into a newer release without checking current support.
`NOEVIA_RUST_PROJECT_WRITES` is retired: chat-context routes are always native, so do not set it for
a current image; the supervisor warns and ignores it. Set it only to roll back to an older image that
still reads it.

Native model-manager startup requires its configured roots and publisher lists to validate.
For an image transition requiring a publisher-data seed, use
`deploy/tools/seed-search-trusted.sh` against a verified compatible predecessor image. Preserve
an existing administrator-owned file and validate it; a missing or malformed publisher set
must refuse startup. The source image, output path, and release boundary are local runbook
inputs. The production image is not a source for data it no longer ships.

Filesystem ownership guards remain enforced. Inspect the actual candidate mounts rather
than recursively changing permissions or weakening validation. Retain the exact timezone,
trusted-set, startup, writer-lease, shutdown, and process-ownership requirements of the release.

## Native egress is a release prerequisite (#2226)

A current Core has no in-process egress proxy. With `CODE_EGRESS_PORT` set, the native egress profile must be deployed
beside it. Preflight refuses an installation without the profile, so a release from an older image must add it in the same cutover:

- Build `deploy/egress-proxy`, target `native-control`, from the release tree and tag it through `EGRESS_RS_VERSION`.
- Prepare a new control key directory as `deploy/examples/code-egress-rust.override.yml` describes.
- Add the `egress-rs` service and the web settings to the operator's Compose files. Publish no ports. Keep web's
  `egress` alias on the code network: the model relay and the code-network refusal still use it.
- Qualify with `CANDIDATE_EGRESS_IMAGE=<image> deploy/tools/candidate-boot.sh <sha>`. Also boot with the installation's
  effective configuration, using synthetic state and secrets.

Every later release checks whether the egress image is still current: `deploy/tools/check-egress-ref.sh
<EGRESS_RS_VERSION> <candidate sha>` exits 3 when the running image (its tag: the noevia commit it was built from, or
the Rust commit as today) does not match the candidate's `deploy/egress-proxy` (#2597). Then build and tag the egress
image in the same release, or record in the release gate why it stays.

The installed preflight refuses `CODE_EGRESS_PORT` without this profile. `CODE_EGRESS_PORT` unset or `0` boots but
removes network access for Code and Browser tasks, so it is a decision, not a fix.

Behaviour to plan for. Web and `egress-rs` can start in either order and either can restart. While `egress-rs` is away,
new Code and Browser network grants are refused, the Code and Browser panels report no network and web logs
`egress.control_unavailable`. Web retries with a backoff of at most 15 s, then logs `egress.control_ready` with
`recovered: true`. A task that was running keeps its old token, which no new session accepts: it stays without network
until it ends. If `egress-rs` holds a session web cannot name (a Ready whose reply was lost), web logs
`egress.control_conflict`, and after 25 s of signed refusals it writes a new key over its own and logs
`egress.control_rekeyed`. `egress.control_rekey_refused` means that write did not happen, for example a bad file mode
or a failed write: web stays without network grants and tries again, so fix the cause and it recovers.
`egress.key_superseded` means the key file holds another web's key: this web never writes the file again and stays
without network grants until it is restarted.

Web itself stops at startup only for bad syntax (port, host, ids, implementation) or a key directory or file that fails
the ownership checks. A valid but wrong port or host, or a missing service, boots into the outage above, so read the log
after a change. Rolling back to an image older than this requirement
must restore that image's Compose files, environment file and preflight `check.php`, and remove `egress-rs`.

## Diary model settings gate (#2105)

A Diary that runs the strict model selection refuses every answer when its configured chat or aux id is not
served by the chat router and no explicit fallback is set. Set the Diary's model settings (or
`LLM_CHAT_FALLBACK_MODEL` / `LLM_AUX_FALLBACK_MODEL`, which the deployed Compose files must map into the
Diary service) to served ids in the operator-owned environment file before the cutover. Both overlay scripts
run `diary-models-check.sh` from the installed preflight directory before anything changes. It resolves the
deployed Compose project with that environment file, reads the Diary service's effective environment, and
compares it with the router's model list using one read-only request. It never wakes a model, and it refuses
on an unserved id, a fallback that the Diary service does not receive, a missing key, an unreachable router or
a Compose configuration that does not resolve. It is stricter than the Diary itself. See
[deploy/preflight/README.md](../deploy/preflight/README.md).

## Release idle gate: Coding jobs (#1391)

Use `deploy/tools/release-idle-jobs.sh` and its companion against the selected application
image. A malformed, unreadable, or symlinked job store, a missing strict-mode implementation,
a timeout, or a failed container command refuses cutover. An absent job directory alone may
count as no jobs. The gate must not mutate job state or print account identifiers.
A task that waits for a person's answer with no program behind it does not block a release: a restart leaves
it as it is, and the gate only counts it (`asleep=<n>`). A question whose program still runs is busy.

## Overlay releases

An overlay is appropriate only when the existing image and the candidate's dependency and
runtime contracts permit it. Read `deploy/examples/overlay-release.sh` and
`deploy/examples/diary-overlay.sh` before selecting this flow; inspect their actual service
scope. An overlay is not automatically web-only. Qualify the resulting image before activating
it, and do not use an overlay to bypass required native binaries or changed dependencies.

### Diary overlay

`deploy/examples/diary-overlay.sh` starts from the Diary image that is currently running and replaces
only the `agent/` code (the companion-overlay rule: a Diary companion ships `agent/` from the running image).
The system prompt, `config.yaml` and the helper scripts are never replaced:

Diary overlay directories replaced: `agent/`

Diary overlay directories preserved: `config/`, `scripts/`

Before anything is built, stopped or changed the script reads the release's own Diary `Dockerfile` and
refuses when its `COPY <dir>/ ./<dir>/` lines name a set of directories other than those two lists together (it
names the one it would leave out). Every `COPY` and `ADD` of the final stage counts: besides `COPY requirements.txt .` (or
`COPY requirements.txt constraints.txt ./`, noevia#2523) and the
binaries taken from the Rust stage, any other copying line (a file, `--chown`, a hyphenated directory, `ADD`,
JSON form) stops the overlay, because it would put content in the image that the overlay does not ship. It also
refuses when the release's `requirements.txt`, `constraints.txt` (when the release has one or its `Dockerfile` copies one), `config/` or `scripts/` differ from the ones in the running image
(read without network access): a changed prompt, config or script needs an image rebuild, not this overlay, so new
agent code never runs silently against the old files. The comparison is an inventory of every entry (directories,
regular files with their sha256, and symbolic links by their target, never followed). Every variable field is written as
the hex of its bytes (`D <hex path>`, `F <hex path> <sha256>`, `L <hex path> <hex target>`), so no name or target can imitate a
separator, and a link target is read exactly, trailing newlines included (`readlink -n` with a sentinel). The scan that rejects
paths containing a newline skips `__pycache__` exactly as the inventory does. a link repointed at another
identical file, a link added or removed, or a file replaced by a link is a difference. An inventory that cannot be
completed on either side (an unreadable directory or file, a failing `find`, `sort`, `sha256sum` or `readlink`, a
FIFO or other special file, a name with a newline, or output without its end marker) refuses the overlay; it is never
treated as equal. An empty directory on both sides is a valid, equal inventory. The same inventory proves the
candidate's `agent/` equals the release's and its `config/` and `scripts/` equal the running image's. The one exception is
`scripts/smoke_diary_leaves.py`, the release's smoke for the native leaves: it is run from the release tree by a
read-only bind mount over `/app/scripts/smoke_diary_leaves.py` in the smoke container only, and is never copied into the
image. After the build the script compares `agent/` in the candidate with the release tree (file names and sha256) and
refuses on any difference, so a file the release dropped does not survive, and it proves that the candidate's `config/`
and `scripts/` are still exactly the running image's. A change to
`requirements.txt` or to any other part of the `Dockerfile` (apart from the noevia-rs pin, whose binaries the
script builds) needs a rebuild, not this overlay. A test
(`OverlayDirsInSync` in `deploy/tests/test_overlay_scripts.py`) keeps these lines, the script's lists and the
fixture `Dockerfile` the same; with `NOEVIA_SERVICES_DIR` set to a noevia-services checkout it compares the
real `diary/Dockerfile` too.

Native Diary binaries. When the release's Diary `Dockerfile` pins noevia-rs and the release ships
`scripts/smoke_diary_leaves.py`, the overlay also builds the Diary Rust leaves and the Rust Diary server
`noevia-diary` (D4–D5) from that pin into `/usr/local/bin/` and runs the smoke in the candidate. A release
that ships the server forwarder (`agent/rust_forward.py`) must have `noevia-diary`, `tenant-assertion` and
`diary-workspace-export` executable in the candidate (the paths `DIARY_RUST_SERVER_BIN`, `TENANT_ASSERTION_BIN`
and `DIARY_WORKSPACE_EXPORT_BIN` default to); otherwise the overlay stops before anything is stopped. The
assembler refuses the same pairing earlier: a services Diary with the forwarder over a noevia-rs pin without
`bins/noevia-diary`, `bins/tenant-assertion` or `crates/diary-workspace-export`, or a Diary `Dockerfile` that
does not build and bundle `noevia-diary`. Shipping the binary changes no behaviour: the server is started only
when `DIARY_RUST_ROUTES` names a route or `DIARY_RUST_WRITES` a tenant, both empty by default and set by the
owner in the Diary `.env`, never by the overlay. When the release pins noevia-rs, the overlay first removes every native Diary binary the running image already has (`tenant-assertion`, `workspace-restore-verify`, every leaf and `noevia-diary`) and then installs the bundle built from that pin, so a binary from an earlier release is never kept: a pin that lacks a crate leaves its binary absent, and its selector must stay `python`. The assembler also holds the services Diary `Dockerfile` to an allow-list: its Rust build stage, final `FROM` and install line must equal `deploy/tools/diary-dockerfile.template` instruction for instruction (only comments, line continuations and whitespace are normalized; `@NOEVIA_RS_REF@` and `@NOEVIA_RS_SHA256@` are the only placeholders and must equal `release/versions.lock`). The final stage's `USER`, `WORKDIR`, `HEALTHCHECK`, `CMD` and `ENTRYPOINT` instructions must be the template's, in order, and no others; its `ENV` may never set the pin, a `*_IMPL` selector, `DIARY_RUST_ROUTES`, `DIARY_RUST_WRITES`, `PATH`, `LD_*`, `PYTHONPATH`, a `PIP_*` setting, `HOME`, `XDG_CONFIG_*`, a proxy or CA setting or a `*_BIN` other than the three fixed values (names are compared unquoted); only `LABEL`, `EXPOSE` and the template's exact `RUN`/`COPY` lines are otherwise allowed; `ONBUILD`, `ADD`, an extra `COPY`, `rm`, `ARG`, `SHELL`, heredocs, any leading `# key=value` parser directive (in any case) and a third stage fail closed; a line continues only when it ends in an odd number of backslashes (an even number of two or more is refused), and the backslash-newline is removed with nothing inserted, as Docker does, in the template and the `Dockerfile` alike. The `Dockerfile` may contain only printable ASCII, tab and LF/CRLF line endings, comments included: a lone CR, VT, FF, NUL, DEL, NBSP or any other non-ASCII byte is refused; `ENV` names may contain no quote or backslash. Changing the Diary `Dockerfile` therefore means changing the template in the same release. The real assurance is on the built image: the overlay runs `deploy/tools/check-diary-image-native.sh` on the candidate (`--network none`, no data), which requires every native binary present and executable, `noevia-diary --version` to print exactly one line, `noevia-diary <version> noevia-rs <pinned ref>`, and the self-tests to answer `ok` (each container has a unique name and a `noevia.diary-prov=<run-id>` label and a 120 s deadline `CHECK_DIARY_TIMEOUT`; every docker call has its own 10 s deadline; on exit, a deadline or a signal the script sweeps the run label with `docker ps -aq --filter label=…` and `docker rm -f`, repeating over about 10 s after an abnormal end so a pending create is caught, and exits non-zero naming any container that remains); run the same script by hand on an image built from the `Dockerfile`.
`NOEVIA_RS_REF` and `NOEVIA_RS_SHA256` together in `release/versions.lock`, `deploy/egress-proxy/Dockerfile` and
every noevia-services Dockerfile (`bin/repin-services.sh` does the services side); CI fails if one differs.

### Document extraction app-only overlay

Use this flow only when the document extraction service's Python app files changed and its native binary, dependency locks and downloaded models did not. The overlay starts from the document extraction image that is currently running and replaces exactly the app files that the production image copies into `/app/`. The whole overlay is these two lines:

```Dockerfile
FROM <running-document-extraction-image>
COPY engine.py isolated_worker.py /app/
```

The file list must match the final `COPY <files> ./` in the production stage of the document extraction service's `Dockerfile` in the noevia-services repository. Since #1071 the Python HTTP server (`server.py`) and its supervisor (`isolation.py`) are no longer in that list: the native server in the image is the only owner. Since the extraction policy moved to the native server, `engine.py` (the engine calls only) replaced `extract.py`, and `selftest.py` and `synthetic_pdfs.py` became `noevia-docling selftest` and `noevia-docling synthetic-pdfs`: the new binary asks for `engine:raw`, so it needs `engine.py`, which arrives with the image rebuild that brings that binary. Overlaying the new list onto an image with an older binary is harmless: that binary still asks for `extract.py`, which the overlay does not delete. An overlay does not delete files, so an image overlaid from one that still carries them keeps two unused files; nothing starts them. The native binary itself changes only with a rebuild, not with this overlay. A services test, `test_overlay_docs_list_exactly_the_files_the_dockerfile_copies_to_app` in `docling/test_requirements_pinned.py`, enforces that this line lists the same files, so a change to that Dockerfile line must update this one in the same change. Qualify the resulting image before activating it, as for any overlay.

## The deploy

The operator's local runbook supplies the SSH target, application origin, release root,
environment file, saved Compose project, preflight installation path, and previous release.
Use explicitly configured values, not addresses copied from historical public notes. Keep
secrets out of URLs, command output, issue bodies, commit messages, and screenshots.

When Compose Manager is used, confirm the files the manager actually reads. Back up each
operator-owned copy before a scoped change. Always use the installed preflight entry point;
launching directly from a GUI may bypass mount and idle checks.

## Verification and rollback

Passing unit tests is not proof of a live user workflow. Distinguish local tests, CI, packaged
candidate checks, deployment readiness, authenticated UI verification, and model inference.
Use synthetic accounts and data for functional checks. Live tests need their own authorization.

Retain the previous assembled release, image identities, environment, and Compose files.
Rollback must restore the matching configuration and scoped services. Do not overwrite live
SQLite files or restore application data merely to revert an image. Recovery involving data
requires its own verified backup and migration plan. Preserve old releases until the operator's
retention policy permits removal.

Keep exact backup paths, host/service inventories, recovery manifests, and deployment evidence
outside version control. Public release notes should describe software behavior and validation
limits rather than the private state of an installation.

## Operator invitation (#2582)

An install that already has accounts gets a new one without an administrator's session by running `noevia-server --operator-invitation <member|admin>` inside the web container (`docker exec`, as the container's application user so SQLite's side files keep its owner); it reads `UI_DATA_DIR`, is safe while the server runs, and refuses an empty store (use first-run setup) or a store with no active administrator.
It prints one single-use invitation token (valid 24 hours) on stdout and nothing else; the audit log records `invite.create` with no actor and `"via":"operator-invitation"`. Treat the token as a password.
The account is made by accepting the invitation on the sign-in page as usual; the command never creates an account, session or password, and has no network or environment-switch equivalent.

## Inference gate (#2115)

The chat router holds one model at a time. Before this gate, a request for another model unloaded
the one in use, even while it was answering another chat. The gate sits in front of the router and
admits one chat model at a time:

- A turn for another model waits in the gate's queue, and web shows that it is waiting.
- The gate unloads the previous model only once nothing is using it.
- An unload of a model that is answering a request is refused. An administrator can force it with
  the gate's admin token.

It ships in the model manager image (`noevia-inference-gate`) and runs as its own service, so a
model-manager restart never touches it. Its contract is in the pinned Rust
`bins/noevia-inference-gate` crate.

**Layout.**

- *One host.* `compose.llamacpp.yaml` (and `deploy/examples/unraid-llamacpp.override.yml`)
  run `inference-gate` beside `llama`.
  - Web and Diary use `http://inference-gate:8080`.
  - The router is on the `models` network only. The gate reaches it there, and so does the model
    manager (see "Known limitations" below for what the model manager sends it).
  - Install: recreate `llama` by name (`up -d --no-deps llama`) while chat is idle, so it drops its
    host port, then start `inference-gate` by name. Recreating `llama` cuts every stream.
  - In the Unraid one-host layout, set `INFERENCE_BASE_URL` and `MODEL_MANAGER_BASE_URL` to the gate
    (`.env.example`). If `AUX_INFERENCE_BASE_URL` names the router directly, point it at the gate
    too: the router is no longer on Diary's network.
  - Both web inference addresses, `INFERENCE_BASE_URL` and `MODEL_MANAGER_BASE_URL`, must name the
    same gate. Web sends the lease header only to the origin of `MODEL_MANAGER_BASE_URL`.
- *Separate inference machine.* Add `deploy/examples/inference-gate.override.yml` to that
  machine's Compose files.
  - The gate takes over the address and port that web and Diary already use for the router
    (`INFERENCE_GATE_PUBLISH`, required), so nothing changes on the web host.
  - The router's host port is removed (`ports: !reset []`, Compose 2.24 or later).
  - The web host's addresses stay unchanged: `INFERENCE_BASE_URL`, `MODEL_MANAGER_BASE_URL` and,
    when it is set, `AUX_INFERENCE_BASE_URL`. Do not add the one-host gate service on the web host.
  - The inference machine's environment file needs `MODEL_MANAGER_VERSION`,
    `INFERENCE_GATE_PUBLISH` and `INFERENCE_GATE_ADMIN_TOKEN` (names only here), plus any `GATE_*`
    limits.
  - The gate uses `pull_policy: never`: load the release-built model manager image onto the
    inference machine before applying.
  - Apply order on the inference machine: recreate `llama` first, then `inference-gate`, each by
    name with `--no-deps`. This frees the shared address before the gate binds it and leaves
    intentionally stopped services alone.

**Configuration.** Use key names only; the values belong in the operator's environment file.

- `INFERENCE_GATE_ADMIN_TOKEN` is one secret, read by the gate (as `GATE_ADMIN_TOKEN`) and by
  web. Give the same value on both hosts. Blank means nobody can unload a model that is answering.
  That includes the memory watchdog (#697): without the token it falls back to a plain unload,
  which the gate refuses for a busy model. Set `INFERENCE_GATE_ADMIN_TOKEN` on both hosts.
- `GATE_AGENT_STATUS_FILE` (optional, an absolute path inside the gate container) turns on
  `GET /gate/v1/agent-status`, which web proxies as `GET /api/agent/status` for administrators (the
  Agent pane). Point it at the always-online agent's status file, mounted read-only. Unset, the route
  does not exist and the pane says it is not available. Both sides rebuild the file down to counts
  and fixed-shape codes; no free text is passed on.
- Every `GATE_*` limit is optional (`.env.example` lists them with their defaults). An invalid
  value stops the gate before it listens, and the error names the variable, never its value.

**Scheduled wake.** `POST /gate/v1/scheduled-wake` with `{"purpose": "sleep-hour"}` lets a planned task
wake or load one fixed chat model on an idle engine. Off unless all three settings are given:
`INFERENCE_GATE_SCHEDULED_WAKE_TOKEN` (its own secret, sent as `X-Noevia-Wake-Token`),
`INFERENCE_GATE_SCHEDULED_WAKE_MODEL`, and `INFERENCE_GATE_SCHEDULED_WAKE_CLAIMS_FILE`: a file mounted
read-only that says `none` or `open`, a space and the time in Unix seconds, written every minute.

- It never replaces anything. A chat model that is awake is the answer (200, whichever it is); one that
  is asleep, work in progress, a maintenance hold or an open claim refuse the wake (409, code in
  `error.code`). A claims file that is missing or older than five minutes refuses it too.
- It waits up to five minutes for the model (504 `wake_timeout`). It starts no owner hold.
- `{"purpose": "round"}` is for an agent that starts a round of its own when it chooses to. Same rules, and
  at most one wake every five minutes (429 `too_soon` with `Retry-After`). A model that is already awake and
  a refused wake do not count; the planned task has no such limit.

**Clearing kept chats.** The engine keeps read chats in memory until newer ones push them out.
`POST /gate/v1/clear-kept` with the same `X-Noevia-Wake-Token` puts all of them out: the gate unloads the
chat model once nobody needs it, waits until it is gone, and loads it again. No body, no setting of its own.

- The answer comes at once: `202 {"state": "noted", "asked_at": …, "done_at": null, "reload": "none"}` (Unix seconds). Asking
  again while it is open changes nothing. `GET` says `noted`, `done` with `done_at`, or `none`.
- `none` after a request means that the gate was restarted in between: ask again.
- `reload` beside it says whether the model came back: `loading`, `loaded`, `failed`, `skipped` (somebody
  claimed the GPU in between) or `none` (there was nothing to load). `done` speaks of the kept chats alone;
  after `failed` and `skipped` the next request or wake loads the model.
- It never cuts an answer. It waits for a minute without chat work (after half an hour, for any idle
  moment), for the end of a maintenance hold and of a claim on the GPU. Messages that come meanwhile wait
  for the model, about as long as it takes to load.
- It clears everybody's kept chats: the next message in each is read from the start once.

**Live status.** `INFERENCE_GATE_LIVE_STATUS=1` (off otherwise) lets a client follow its own request:
`GET /gate/v1/events` with the request's ticket (`X-Noevia-Ticket`) and the credential of its lane
(`X-Noevia-Class-Token`) is an event stream: waiting, loading, reading, writing, and how it ended.
`?once=1` answers with one JSON object. `GET /gate/v1/state` is the engine as a whole, for any credential.

- Why much of a chat is read again (`read.why`) is `slept` or `unknown`, unless the engine says more (`why` in its
  `prompt_progress`): then also `pushed_out` or `no_match`. Any other word of the engine is dropped.
- Numbers and codes only: no text, no model names, nothing about whose the other work is. The admin token
  opens no feed. A wrong ticket, a wrong credential and a request that never came are all
  `404 no_such_ticket` after ten seconds (at once with `once=1`).
- `wait.behind` is `null` (and `position` 0) while a request only arrives, and `null` in line when no other
  chat, no background work, no load and no hold is the reason.
- Limits: 32 feeds at once (`503 feeds_full`), 1024 tickets, one event a second unless the state changes.
- A followed streamed request is sent to the engine with `return_progress`. The gate takes those events out
  of the answer again, unless the client asked for them itself. The engine gets no extra request.
- While it is on, the log lines carry no `ticket`: a ticket then opens a feed.

**Active-model alias.** `INFERENCE_GATE_ACTIVE_MODEL_ALIAS` (off when unset) is a model name that
always means the chat model that is loaded now, so a client's default never has to name one.

- It never loads or swaps a model. With none loaded the answer is `409 automated_load_denied`.
- A chat on the `user` lane waits for a slot like one that names the model. If the model is
  switched meanwhile, it runs on the new one. It may wake a model that is asleep.
- Any other caller is refused while the engine is busy or the model is asleep.
- `INFERENCE_GATE_NON_CHAT_MODELS` is required with it: the embedding and reranking models it must
  never mean. The router's listing often does not tell them apart. The list changes nothing else;
  in particular it is not `GATE_EXEMPT_MODELS`.
- The name must not be a real model's. If the router lists a model with that name, the name means
  that model and the gate logs `gate.active_alias_is_a_model`.

**Client auth headers.**

Interactive clients talking directly to the inference gate must identify their lane using the
gate's class headers (source: `rs/bins/noevia-inference-gate/src/queue.rs`):

- `X-Noevia-Class: user`
- `X-Noevia-Class-Token: <token>`

Sending `Authorization: Bearer <token>` alone does **not** select a gate lane. Without a valid
`X-Noevia-Class-Token`, the gate treats the caller as unproven and classes it as `background`,
which returns `409 automated_load_denied` when `INFERENCE_GATE_AUTOMATED_NO_LOAD` blocks automated
loads (for example, when interactive load is present or a requested model is unloaded/sleeping).

Configured lane tokens and ceilings:

- `INFERENCE_GATE_USER_TOKEN` — allows up to `user` (interactive).
- `INFERENCE_GATE_HERMES_AGENT_TOKEN` — allows up to `agent` (treated as interactive unless the
  caller explicitly sends `X-Noevia-Class: background`).
- `INFERENCE_GATE_AGENT_TOKEN` — allows up to `agent` (restricted as automated by
  `INFERENCE_GATE_AUTOMATED_NO_LOAD`).
- Missing, invalid, or duplicate `X-Noevia-Class` / `X-Noevia-Class-Token` headers fall back to
  `background`.

Generic client configuration example (placeholders only):

```json
{
  "base_url": "http://<gate-address>:<gate-port>/v1",
  "headers": {
    "Authorization": "Bearer <api-key-placeholder>",
    "X-Noevia-Class": "user",
    "X-Noevia-Class-Token": "<inference-gate-user-token-placeholder>"
  }
}
```

Use an equivalent HTTP header block for CLI or ACP clients that configure an OpenAI-compatible
provider directly against the gate.

**Release.**

- Release the core gate client (noevia-core), the model manager image that ships the gate
  (noevia-services) and this Compose change together. The core release deletes the old eviction
  code, so there is no shadow mode.
- The web interface change can ship with them or before them.
- Check model activity first, as for any release.
- On one host, `deploy/examples/overlay-release.sh` starts `inference-gate` by name, with
  `--no-deps`, before the Diary model check and the web cutover. The split layout's release is
  unchanged: the gate runs on the inference machine.
- A project-wide `up -d` after a `MODEL_MANAGER_VERSION` bump also recreates the gate, which cuts
  open streams. Recreate services by name instead.
- Add the gate's port to the host's model-port firewall script as part of the release (see "Host
  firewall" below).

**Read-only verification.**

- `GET /gate/v1/health` answers 200 from the gate's address.
- `GET /gate/v1/status` lists the resident model and any leases.
- The router answers only on the Compose network.
- A chat turn shows the waiting line while another chat's model answers, then answers.
- Do not send loads, unloads or generations to a live router to check this.

**Rollback.** Restore the previous Compose files and the previous web image (core pin) together:

- the router publishes its port again;
- `inference-gate` is stopped and removed;
- web goes back to the release that still has its own eviction.

Two half-states lose protection, so avoid both:

- New web without the gate keeps working, but nothing stops one chat unloading another's model.
  Its client treats a missing gate as no gate and logs it once.
- Old web behind the gate gets refusals instead of eviction for a model in use.

The model manager image can stay, since its default command is unchanged.

**Known limitations.**

- After a model download finishes, the router can reload its presets on its own at the next
  request. The gate does not see this reload, so it cannot protect a model in use from it. Expect
  that request to wait on the reload, and the resident model may be unloaded. Run downloads while
  chat is idle.
- The model manager still reaches the router directly, outside the gate, for more than presets:
  its backend restart (which restarts the router and cuts every stream), its backend test (a chat
  completion) and its benchmark runner (loads and completions). These are admin-only paths. Use
  them only while the engine is idle. Routing them through the gate is tracked in
  sbstndalton/noevia#2138.

**Host firewall (#2122). Release step: add the gate's port to the host's model-port firewall script.**

- The gate's published port is the router's old one: 18000 by default on the inference host, and
  configurable through `INFERENCE_GATE_PUBLISH`. Use the port you set wherever 18000 appears below.
  Without a rule it is reachable from every host that could reach the router before.
- **Never publish the gate on all interfaces (`0.0.0.0`)** (#4178): binding all interfaces exposes
  the gate on every secondary interface (such as VPN/tailnet links) and bypasses per-destination
  `DOCKER-USER` firewall rules. Bind `INFERENCE_GATE_PUBLISH` explicitly to the web host's link
  address (adding a separate loopback publish only when host-local services require loopback) and
  restrict it on the host firewall to the real peers only. Release preflight gate: run
  `docker compose -f <files> -f deploy/examples/inference-gate.override.yml config --format json | python3 deploy/tools/check-inference-gate-publish.py`
  (and `deploy/preflight/check.php` via `up.sh`) to refuse any bare port or wildcard bind before
  starting, alongside the `DOCKER-USER` firewall rule.
- Unpublishing the router closes the router's direct port. It does not restrict the gate's port.
- The gate always enforces a strict client path allow-list (`403 path_not_allowed` for `/slots*`,
  `POST /props`, body-less `POST /models`, `/v1/stream`, `/completion`, and any non-allow-listed
  path) and validates `POST /models` downloads strictly (`^[\w.-]+/[\w.-]+(?::[\w.-]+)?$`, `model`
  key only). Once every caller carries a lane token, set `INFERENCE_GATE_REQUIRE_TOKEN=1` to
  require a valid lane token (or admin token) for model inference/leases/unloads/reloads and the
  admin token only for model downloads (`POST /models`, `GET /models/sse`) (`401`).
- **Strict persistence/prefix flags:** `INFERENCE_GATE_EMIT_NO_PERSIST`,
  `INFERENCE_GATE_LANE_SLOT_AFFINITY`, `INFERENCE_GATE_RESERVE_USER_SLOT`, and
  `INFERENCE_GATE_LOG_CACHE_STATS` accept **only exact `1`** (ON), or unset/empty/`0` (OFF). Any
  other value (including whitespace such as `"1 "` or `"1\r"`, legacy words such as `true`/`yes`/`on`
  or `false`/`no`/`off`, or non-UTF-8 bytes) stops startup with exit code `2` before binding the
  port and logs a content-free line naming the flag, reason, and byte length (never the raw value).
  `gate.start` always logs the resolved state of all four flags, and configuring
  `INFERENCE_GATE_LANE_SLOT_MAP` while affinity is OFF logs
  `noevia-inference-gate: lane_slot_map_ignored_affinity_off`.
  **Operator note — how to recover:** set the named flag to exactly `1` or `0` (with no trailing
  spaces, quotes, or CRLF) and restart the gate. After restarting, verify `GET /gate/v1/health`
  returns `200`, and retain the previous gate image tag/digest during rolls for rollback (see
  `docs/design-notes/prefill-slot-affinity-and-no-persist.md` §5).
- As part of this release, add port 18000 to the host's model-port firewall script, beside the
  other model ports it already restricts. The rule is a `DOCKER-USER` rule that rejects new
  connections to that published address and port from any source but the web host. For example,
  with operator-local values:

  ```sh
  rule=(-p tcp -m conntrack --ctstate NEW --ctorigdst "$INFERENCE_ADDRESS" --ctorigdstport 18000 \
        ! -s "$WEB_HOST_ADDRESS" -j REJECT --reject-with tcp-reset)
  iptables -C DOCKER-USER "${rule[@]}" 2>/dev/null || iptables -I DOCKER-USER 1 "${rule[@]}"
  ```

- Keep the rule in that script, so it survives restarts, not in a one-off shell.
- Verify after applying:
  - from a LAN host that should be refused, `curl -sS -m 5 http://$INFERENCE_ADDRESS:18000/gate/v1/health`
    fails with a refused or reset connection;
  - from the allowed peer (the web host), the same request answers 200.

## Services on other Inference machines (#1843)

Services assigned to another inference machine are not counted against this host's budget.
The remote inference model is outside this budget too. Account for each role's residency on
its own machine; do not restart retained local sidecars merely because the selected role runs
elsewhere. This describes resource accounting, not any installation's current assignments.

Host preflight and restart-notification tooling reads an explicit `NOEVIA_REMOTE_SERVICES`
list because it cannot depend on web administrator credentials or settings while web is stopped.
The accepted role names and compatibility aliases are:

| Role | Earlier service name |
| --- | --- |
| `decision` | `kev` |
| `sensitivity` | `laya` |
| `embedding` | `embed` |
| `reranker` | `rerank` |

For each selected role, configure `NOEVIA_REMOTE_<ROLE>_HEALTH_URL` and an optional
`NOEVIA_REMOTE_<ROLE>_MACHINE` label using operator-local values. Role-named variables take
precedence over their earlier service-name aliases. An unset or empty role list leaves the
host helper inert. `NOEVIA_REMOTE_ENV_FILE` may name an operator-owned configuration file;
the helper reads only `NOEVIA_REMOTE_*` assignments as data, never executes the file, and
preserves values already present in the environment.

Health probes are bounded, advisory, restricted to accepted private/overlay destinations,
and do not follow redirects. URLs must contain no credentials. A 2xx response is healthy.
Without an authentication file, HTTP 401 (needs auth) or 403 means the endpoint is reachable
and requests authentication; a rejection after configured authentication is unhealthy.

`NOEVIA_REMOTE_<ROLE>_AUTH_FILE` optionally supplies complete header lines. The helper checks
the opened file's ownership, regular-file type, mode 0600 or stricter, bounded size, and safe
header syntax. Symlinks are refused; ancestors must not be writable by another user unless
protected by the sticky bit. A configured but unusable file reports
`NOEVIA_REMOTE_<ROLE>_AUTH_FILE unusable` and sends no request. It must not be interpreted as
healthy, unauthenticated, or recovered. Credential contents and paths are never logged.

Keep actual assignments, hosts, endpoints, labels, and authentication-file locations in the
local operator runbook or ignored configuration. These generic interfaces do not authorize
probing a machine, changing its assignments, or starting model inference.
