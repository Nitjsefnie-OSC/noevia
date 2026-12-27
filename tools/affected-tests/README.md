# Affected Test Selector (`tools/affected-tests/`)

While working on a branch, this tool picks only the tests that your changed files can affect. It uses zero external dependencies and fails safe: whenever a change touches shared config, security/auth code, an unknown path, or release mode, it forces the full suite.

## Usage

```bash
# Compare a branch against origin/main (human summary)
node tools/affected-tests/select.cjs --base origin/main

# Machine-readable JSON output for scripts
node tools/affected-tests/select.cjs --base origin/main --head HEAD --json

# Explicit file list (deterministic dry run)
node tools/affected-tests/select.cjs --files rs/crates/gguf/src/lib.rs --json

# Release judging (ALWAYS forces full suite)
node tools/affected-tests/select.cjs --base origin/main --mode release
```

## How it decides

### Targeted selection (`--mode working`, default)

- **Web (`web/src/**`, `web/tests/client/**`, `web/qa/**`, `web/scripts/**`):**
  - A changed test file (`web/tests/client/*.test.cjs`) or page room (`web/qa/*.cjs`) selects itself.
  - A changed `web/src/**/*.ts*` file always enables `web.typecheck`.
  - Reverse imports across `web/src/**` (comments stripped) trace impacted modules up to app-wide shell/lazy barriers (`main.tsx`, `App.tsx`, `AppShell.tsx`, `Shell.tsx`, `lazy.tsx`, `session.tsx`, `shell-context.tsx`).
  - Client tests (`web/tests/client/*.test.cjs`) and helpers (`web/tests/client/*.cjs`) are matched by direct `src/` path references, explicit filename references, and non-generic basename tokens.
  - Browser rooms (`web/qa/v2-*.cjs`) are matched by module basename and kebab-case feature tokens.
  - **Subsystem escalation:** if a core entry (`main.tsx`, `App.tsx`, `api.ts`, `store*`, `i18n*`, `router*`, `web/src/*/i18n/**`, top-level `web/src/v2/*.css`), `web/scripts/**`, an unmatched test helper, or more than **80** client tests are affected, it escalates to full `web:client` plus the base 4 page rooms (`v2-code-tab`, `v2-approval-card`, `v2-novie-home`, `v2-appearance-page`).
- **Core Node server (`core/server/**`, `core/tests/server/**`):**
  - A changed test file selects itself.
  - A changed module traces direct and transitive `require(...)` importers (stopping at `index.cjs`, `app.cjs`, `db.cjs`) plus sibling `<name>.test.cjs` files.
  - **Subsystem escalation:** if `index.cjs`, `app.cjs`, `db.cjs`, `auth*`, `storage*`, or more than **60** server tests are affected, it escalates to full `core:server`.
- **Rust (`rs/crates/<crate>/**`, `rs/bins/<bin>/**`, `rs/tools/replay/**`):**
  - Parses `[package] name` and all path dependencies (`[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, and `[target.*.dependencies]`) directly from workspace `Cargo.toml` files without calling `cargo`.
  - Selects every changed crate **plus all transitive reverse-dependent crates**, outputting exact `-p <pkg>` flags for `cargo nextest run --locked`.
- **Services (`services/<svc>/**`):**
  - Maps known services (`diary`, `docling`, `laya`, `model-manager`, `ocr`) to their service suite.
  - `services/diary/**` also forces full `core:server`.
  - `services/model-manager/**` also selects the model-manager Rust crates and their transitive reverse dependents.
- **Empty diff (in `--mode working`):** returns `fullRun: false`, `reason: "no_changes"`, and no commands.

## What ALWAYS forces a full run (`fullRun: true`)

| Trigger | Reason code | Scope |
|---|---|---|
| `--mode release` | `mode_release` | Always, even on an empty diff |
| `package.json`, `package-lock.json`, `Cargo.toml`, `Cargo.lock` | `shared_config` | Root build/lock files |
| `rs/Cargo.toml`, `rs/Cargo.lock`, `rs/rust-toolchain.toml` | `shared_config` | Rust workspace config/locks |
| `build/web.Dockerfile`, `compose*.yaml`, `release/versions.lock` | `shared_config` | Packaging, compose, pinned versions |
| `web/package.json`, `web/package-lock.json`, `web/tsconfig.json`, `web/vite*.ts` | `shared_config` | Web build/typecheck config |
| `core/server/package*.json`, `core/server/dav-parse.lock` | `shared_config` | Server dependencies/locks |
| `core/contracts/**`, `rs/contracts/**`, `web/contracts/**` | `shared_config` | Shared wire/API contracts |
| `web/tests/hermetic-network.cjs`, `core/tests/hermetic-network.cjs` | `shared_config` | Shared test network guard |
| `web/qa/ports.cjs`, `web/qa/v2-stub-server.cjs`, `web/qa/run.cjs`, `web/scripts/qa-ci/run.cjs`, `web/scripts/run-page-rooms.cjs`, `web/qa/ci-buildhost.sh` | `shared_config` | Shared QA/CI harnesses |
| `deploy/tools/**`, `deploy/release-kit/**` | `shared_config` | Deploy and release tooling |
| `**/auth*`, `**/oauth*`, `**/webauthn*`, `**/passkey*`, `**/signin*`, `**/sign-in*`, `**/session*`, `**/cookie*`, `**/security*`, `**/csrf*` | `sensitive_path` | Auth, sign-in, session, security paths (camelCase-aware & boundary-matched so unrelated words like `authority` do not false-trigger) |
| Any other unknown or unmapped path | `unmapped_path` | Fail-safe default: never silently drop coverage |

## The way back

To bypass narrowing at any time, pass `--mode release` or run the normal full commands directly:

```bash
cd web && npm run typecheck && npm run test:client && npm run build && node scripts/run-page-rooms.cjs -- v2-code-tab v2-approval-card v2-novie-home v2-appearance-page
cd core && node --require ./tests/hermetic-network.cjs --test --test-concurrency=1 --test-timeout=120000 server/*.test.cjs server/routes/*.test.cjs server/decision/*.test.cjs tests/server/*.test.cjs
cd rs && cargo nextest run --workspace --locked
```

## Self-test

```bash
node --test tools/affected-tests/select.test.cjs
```
