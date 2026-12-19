# Design Note: Decoupling Code-Mode Root Operations So `web` Runs Fully as UID 10001

- **Related:** sbstndalton/noevia#4183, #4317
- **Status:** Design only (Phase 2c; no runtime changes in this PR)
- **Goal:** Eliminate the last 3 Linux capabilities (`CHOWN`, `DAC_OVERRIDE`, `FOWNER` — `WEB_HARDENING_MODE=reduced-root`) required by `web` when Code mode (`NOEVIA_FEATURE_CODE_HARNESS=true`) is enabled, allowing `web` to run unconditionally as `10001:10001` with `cap_drop: [ALL]` and `no-new-privileges:true`.

---

## 1. Why `web` Currently Needs Reduced-Root (`0:0`, `CapEff=0x0b`) in Code Mode

With `USER 10001:10001` as the default image user (#4317), non-Code deployments already run `web` with zero capabilities. In Code mode, `web` still performs three privileged filesystem/socket operations that an unprivileged `10001:10001` process cannot perform:

1. **Worktree ownership hand-off to the sandbox user (`uid 1000`):** Before launching a sandbox run, `web` `chown`s the prepared worktree under `/workspaces/<run-id>` to `CODE_HARNESS_USER` (`1000:1000`) so the sandbox container can edit it, then reclaims/deletes files created by `1000:1000` afterwards.
2. **`.git` sealing and unsealing (#2529):** `web` protects `.git` metadata inside the worktree from sandbox tampering (re-owning `.git` to root / read-only modes while the sandbox runs, then restoring ownership before `web` runs `git diff` / `git status`).
3. **`verify.sock` ownership (`0:0 0660`):** The `verify` sidecar exposes its Unix domain socket as `0:0 0660`, so `10001:10001` receives `EACCES` on `connect()`.

Additionally, while `web` runs as `0:0`, the native egress control key directory (`/run/noevia-egress-control`) uses `CODE_EGRESS_KEY_UID=0` (`0:1006 0750`, `issuer/` `0:0 0700`); once `web` runs as `10001:10001`, `CODE_EGRESS_KEY_UID=10001` + `group_add: ["1006"]` (already wired in `code-egress-rust.override.yml`) handles egress with zero capabilities.

---

## 2. Proposed Architecture: Narrow `code-worktree-helper` Sidecar

Follow the same sealed-sidecar boundary pattern proven by `tick-executor` (#4315):

1. **Move `verify.sock` to group `10001` (`0:10001 0660`) + `SO_PEERCRED`:**
   - Run the `verify` sidecar with GID `10001` (or `chown 0:10001` + `0660` on `verify.sock` under a restrictive umask) and check `SO_PEERCRED` UID `== 10001` (matching `tick-executor` and `cli-runner`).
   - Mount `verify-socket` `:ro` into `web` so `web` can `connect()` without unlinking/replacing the socket.
   - Removes the `verify.sock` dependency on `web` running as root completely.

2. **Extract worktree hand-off & `.git` seal/unseal into `code-worktree-helper`:**
   - A tiny, `network_mode: none`, `read_only: true`, `cap_drop: [ALL]`, `cap_add: [CHOWN, DAC_OVERRIDE, FOWNER]`, `no-new-privileges:true` sidecar running as `0:10001` (same `0x0b` capability mask `web` holds today, but isolated from HTTP/internet/secrets/DB).
   - Mounts **only** the `code-workspaces` volume (`/workspaces`) and a dedicated Unix socket volume (`/run/code-worktree-helper`, `:ro` in `web`, socket `0:10001 0660`, `SO_PEERCRED` UID `10001`, bearer token `0640 0:10001`).
   - **Never** mounts `state/web`, `secrets`, `config/.env`, `offsite`, `state/diary`, or `docker.sock`.
   - Exposes a fixed, non-shell, 4-op JSON schema keyed strictly by validated `run_id` (`^[a-z0-9-]{8,64}$`, no `..`, `openat(..., O_NOFOLLOW | O_DIRECTORY)` root walk):
     - `hand_to_sandbox(run_id)`: re-owns `/workspaces/<run_id>` (excluding `.git`) to `1000:1000`, seals `.git` as `0:0 0555`/`0444`.
     - `reclaim_from_sandbox(run_id)`: unseals `.git` and re-owns `/workspaces/<run_id>` back to `10001:10001` so `web` can run `git` and read artifacts unprivileged.
     - `cleanup_worktree(run_id)`: removes `/workspaces/<run_id>` (including any `1000:1000` or read-only files created by the sandbox).
     - `sweep_orphans()`: removes expired/orphaned worktrees outside active runs.

3. **Cutover & Retirement of `reduced-root` Mode:**
   - **Stage 1 (current PR):** Production runs `WEB_HARDENING_MODE=reduced-root` (`0:0`, `CapEff=0x0b`, verified by `check-web-nonroot.sh --mode reduced-root`), dropping all other 38 Linux capabilities immediately while keeping Code mode operational.
   - **Stage 2:** Ship `code-worktree-helper` + `verify.sock` `0:10001` behind a default-off feature flag (`NOEVIA_CODE_WORKTREE_HELPER_SOCKET`), qualify in `candidate-boot.sh` under `unprivileged` (`10001:10001`) with live sandbox + verify + egress.
   - **Stage 3:** Run `prep-web-nonroot.sh plan` + `apply` (converting `state/web`, `offsite`, `config/` secrets, and egress control dir to `10001`), flip `CODE_EGRESS_KEY_UID=10001`, `CLI_RUNNER_PEER_UID=10001`, `NOEVIA_WEB_UID=10001`, and switch `kit.conf` to `WEB_HARDENING_MODE=unprivileged`.

---

## 3. Diary Backup Note (`/backup-src/diary`)

During Stage 3 (full `10001:10001` cutover), `/backup-src/diary` (`state/diary`, currently `0:0 0700` on host, mounted `:ro` into `web`) cannot be traversed by `10001:10001` without either:
- Decoupling Diary offsite backup from `web` (preferred — run backup inside the `diary` service or a dedicated backup helper so `web` never mounts `state/diary` at all), **or**
- Changing the host directory group/mode of `state/diary` (`0:10001 0750`) via an owner-approved change outside Diary content.

`prep-web-nonroot.sh` never lists, traverses, or modifies `state/diary`; it reports only `stat` metadata so this decision stays explicit and owner-gated.
