# Live Release Verifiers

Canonical, version-neutral post-cutover verification scripts for Noevia releases.
All host names, IP addresses, paths, release SHAs, and image IDs are supplied via CLI
flags or environment variables — nothing host-specific is hardcoded here. Synthetic QA
accounts are referenced only by env file path; scripts never print secrets, cookies,
or token contents, and never touch sealed Diary stores.

## Verifiers

| Script | Runtime | What it checks | Required args / env |
| --- | --- | --- | --- |
| `post-stage3.sh` | Bash (app host) | Stage-3 container health, image pins, `check-web-nonroot.sh`, `check-code-worktree-helper.sh`, egress-control key shape/SHA-256, secret metadata modes, `/api/ready` + signed-out 401 probes, DAV 421 probe, `web/cowork.db` integrity/schema/row counts, and config pins. | `<PRE_STAGE3_BACKUP_DIR>`, `--app-data-dir`/`APP_DATA_DIR`, `--web-version`/`STAGE3_WEB_VERSION`, `--web-image-id`/`STAGE3_WEB_IMAGE_ID`, `--cli-runner-tag`/`STAGE3_CLI_RUNNER_TAG`, `--helper-tag`/`STAGE3_HELPER_TAG`, `--sandbox-tag`/`STAGE3_SANDBOX_TAG`, `--egress-image-id`/`STAGE3_EGRESS_IMAGE_ID`, `--diary-image-id`/`STAGE3_DIARY_IMAGE_ID`. |
| `verify-web-supervisor.sh` | Bash (app/build host) | Verifies shipped `/usr/local/bin/noevia-web-supervisor` (`WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 --check` exits 0, `RLIMIT_CORE=0/0 dumpable=0`), `NOEVIA_WEB_SUPERVISOR_RUST` switch/override guards, and optionally live container AT-47 parent check, core limit, same-uid non-dumpable `/proc` refusal, and `--health`. | `<IMAGE>`. Optional: `--container NAME`, `--expect-active {0,1,auto}` (default `auto`). |
| `live-smoke.py` | Python 3 | `/api/ready`, `#4273` `/api/code/egress` auth + `Cache-Control: private, no-store` + no secret leak, `#4308` `/api/brain/harness/tick` auth/flag gating, `#4277` `/api/web/search` & `/api/web/fetch` bearer enforcement, `/api/workspace`, `/api/features`, and the Hermes phone app's way in (`/app/hermes/api/status` without and with a key of its own, the chat connection; the key is made for the check and revoked). | `--base-url`/`NOEVIA_BASE_URL`, `--accounts-env`/`NOEVIA_QA_ACCOUNTS_ENV`. Optional: `--expected-version`, `--expect-handover {0,1}`, `NOEVIA_SECRET_LEAK_SUBSTRINGS`. |
| `verify-never-expire.py` | Python 3 | Mints a synthetic QA-admin never-expire service token (`days: "never"`), verifies scoped access and out-of-scope 403, confirms it is hidden from devices/profile lists (no sentinel leak), revokes it, and verifies immediate 401 + cleanup. | `--base-url`/`NOEVIA_BASE_URL`, `--accounts-env`/`NOEVIA_QA_ACCOUNTS_ENV`. |
| `verify-wave4-step.py` | Python 3 | Wave 4 rollout step checks (`step1`, `step2`, `step3a`, `step3b`, `all`): `/api/brain/harness/*`, `/api/agents/memory`, `/api/agents/identity` invariants, trait-approve bearer rejection, waiting-room `npu_hook_enabled`, and `hermesDiaryBridge` flag. | `<step>`, `--base-url`/`NOEVIA_BASE_URL`, `--accounts-env`/`NOEVIA_QA_ACCOUNTS_ENV`. Optional: `--expected-version`. |
| `verify-diary-bridge.py` | Python 3 | Checks `NOEVIA_HERMES_DIARY_BRIDGE` `on`/`off` behavior using synthetic QA accounts only (zero Diary content reads): Surface A auth gating, Surface B public refusal, and Wave 4 routes staying 200. | `<on\|off>`, `--base-url`/`NOEVIA_BASE_URL`, `--accounts-env`/`NOEVIA_QA_ACCOUNTS_ENV`. |
| `verify-rhythm-tick.py` | Python 3 | Verifies `cowork-web-1` has no `docker.sock` or docker binary, `cowork-tick-executor-1` hardening, socket/token modes, zero orphan tick containers, `NOEVIA_RHYTHM_TICK_V1`, tick telemetry, waiting-room caps, and zero panics/5xx/bg GPU loads since `--since`. | `--since <ISO-UTC>`, `--expect-v1 {0,1}`, `--base-url`/`NOEVIA_BASE_URL`, `--accounts-env`/`NOEVIA_QA_ACCOUNTS_ENV`, `--ssh-target`/`NOEVIA_SSH_TARGET`, `--app-data-dir`/`NOEVIA_APP_DATA_DIR`. Optional: `--kit-conf`, `--expected-version`, `--tick-image`, `--inference-container`. |
| `live-member.cjs` | Node.js + Playwright | QA member browser checks at `1440x900` and `390x844`: feature flags, the refused route (`/api/flows` 403), home and accounts-ai renders, screenshots, zero page errors. | `--shots-dir`/`NOEVIA_SHOTS_DIR`, `--base-url`/`NOEVIA_BASE_URL`, `--accounts-env`/`NOEVIA_QA_ACCOUNTS_ENV`. Optional: `--playwright-path`, `--chrome-path`. |
| `verify-code-mode-e2e.cjs` | Node.js | QA admin scratch-repo Code-mode E2E: checks `/api/code/egress` ready, starts a sandboxed code task with domain egress, approves prompts, waits for clean completion, and requires at least one model message, one command that ran and a real change of the smoke file. | `--base-url`/`NOEVIA_BASE_URL`, `--accounts-env`/`NOEVIA_QA_ACCOUNTS_ENV`, `--project-id`/`NOEVIA_QA_PROJECT_ID`. Optional: `--repository`, `--harness`, `--domain`. |
| `verify-npu-tool-gate.cjs` | Node.js | Synthetic `NOEVIA_NPU_TOOL_GATE_V1` checks (QA member, non-project chats): `live` (live-web keeps web tools, casual narrows and asks the filter as soon as a tool is on offer, Diary/private makes zero NPU calls, a private chat gets no card, p50 latency <= 25ms) or `fallback` (stopped-NPU fallback). | `[live\|fallback]`, `--base-url`/`NOEVIA_BASE_URL`, `--accounts-env`/`NOEVIA_QA_ACCOUNTS_ENV`. Optional: `--stats-url`/`NOEVIA_NPU_STATS_URL`, `--card-in-private allowed` for an older app. |
| `n8n-browser-canary.cjs` | Node.js + Playwright | Real-browser canary for `/app/n8n/`: Vue mount/render, zero MIME console errors, asset MIME/status checks, `/app/n8n/healthz` JSON, member 403 / anon 401, and app switcher visibility (or clean skip when 404/off). | `--base-url`/`N8N_CANARY_BASE`, `--accounts-env`/`N8N_CANARY_ACCOUNTS` (unless `--nologin`). Optional: `--shot`, `--wait-s`, `--playwright-path`, `--chrome-path`, `--libs-path`. |
| `app-canary.cjs` | Node.js | Full app canary (uses `app-canary-lib.cjs`): synthetic embedding probe, thinking turn, vision best-of-3 turn, project-doc tool read turn, and rerank turn with TEI `te_request_count` delta and web rerank-warning log check. Deletes the chats it made, also when it fails halfway (`chats.left` in its line is 0). | `--base-url`/`NOEVIA_BASE_URL`, `--accounts-env`/`NOEVIA_QA_ACCOUNTS_ENV`, `--tei-url`/`NOEVIA_TEI_URL`, `--embed-url`/`NOEVIA_EMBED_URL`. Optional: `--embed-model`, `--project-name`, `--ssh-target`, `--web-container`. |
| `app-canary-lib.cjs` | Node.js (library) | Shared helper imported by `app-canary.cjs` and `verify-npu-tool-gate.cjs`: QA member login, CSRF cookie jar, SSE turn runner, synthetic red PNG builder. | Imported as a module. |

## Recommended Release Run Order

1. `post-stage3.sh` (on the app host right after Stage-3 cutover, using the quiesced pre-cutover backup dir)
2. `live-smoke.py`
3. `verify-never-expire.py`
4. `verify-wave4-step.py step3b`
5. `verify-diary-bridge.py on` (or `off`, matching the release flag)
6. `verify-rhythm-tick.py --since <T0-ISO-UTC> --expect-v1 1`
7. `live-member.cjs`
8. `verify-code-mode-e2e.cjs`
9. `verify-npu-tool-gate.cjs live`
10. `n8n-browser-canary.cjs` (when checking the n8n overlay)
11. `app-canary.cjs` (when qualifying a model/engine cutover)

## Stage-3 Notes

- **One-shot `cowork-code-verify-1` exemption:** In `post-stage3.sh`, `cowork-code-verify-1` is allowed to be either `running` with `RestartCount == 0`, or `restarting` with `ExitCode == 0`. All other sidecars (`cowork-code-sandbox-1`, `cowork-egress-rs-1`, `cowork-cli-runner-1`, `cowork-tick-executor-1`) must be `running` with `RestartCount == 0`.
- **Token file mode depends on `WEB_HARDENING_MODE`:** Both `verify-rhythm-tick.py` and `post-stage3.sh` expect shared sidecar tokens (`tick-executor.token`, `code-worktree-helper.token`) owned by `0:10001` with mode:
  - `0440` when `WEB_HARDENING_MODE=unprivileged`
  - `0640` when `WEB_HARDENING_MODE=reduced-root`
  Web-only secrets (`offsite-backup.key`, `hermes-dashboard.token`, `n8n-owner-login.json`) are always checked as `10001:10001 0400`. Scripts inspect metadata only and never print token contents.
- **Database row count checks in `post-stage3.sh`:**
  - **Append-only / live-growing tables (`>= before`):** `audit_events`, `audit`, `run_events`, `agent_decision_events`, `agent_feed_messages`, `runs`, `run_steps`. These can legitimately grow between the pre-cutover snapshot and post-cutover verification. Override or extend with `--growing-tables CSV` or `POST_STAGE3_GROWING_TABLES`.
  - **Static tables (`== before`):** All other tables in `before-web.counts` (e.g., `schema_migrations`, `settings`, `users`, `passkeys`, `invitations`, `recoveries`, `storage_connections`, `user_appearance`, `user_features`, `device_authorizations`, `device_grants`, `device_tokens`, `app_passwords`, `tool_policies`, `dav_settings`, `directory_mcp_servers`, `mcp_oauth_clients`, `mcp_oauth_tokens`, `directory_mcp_user_keys`, `chatgpt_oauth_tokens`, `diary_connectors`, `agent_admin`, `agent_settings`, `agent_channels`, `agent_memory_*`, `agent_self_beliefs`, `agent_learned_traits`).

## Testing

```bash
bash deploy/release-kit/verifiers/tests/test-verifiers.sh
```

Runs `bash -n`, `python3 -m py_compile`, `node --check`, `--help` invocation for every verifier, and a pure-function check for `post-stage3.sh` growing vs static table rules.
