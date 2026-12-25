# Vendored code (cli-runner sidecar)

| | |
|---|---|
| Upstream | the open-source T3 Code repository (github.com/pingdotgg/t3code), MIT |
| Pinned commit | `92ef2e37` ("fix(mobile): taps land and text fits in Android split screen on One UI (#45230)") |
| Copied | `packages/effect-acp` and `packages/effect-codex-app-server`, `src/` only (the generated schema files are untouched) |
| Not copied | tests, generator scripts, `provider-acp`, `provider-core`, `contracts`, `shared`, every `apps/server` provider and auth file |
| Licence | MIT, copyright line kept in `vendor/LICENSE`; see `THIRD-PARTY.md` |

This is an unofficial derivative; it is not affiliated with or endorsed by the upstream authors.

## Why only these two packages
They depend on nothing but `effect`: the ACP wire protocol (`effect-acp`, used for Antigravity) and the Codex
`app-server` JSON-RPC protocol (`effect-codex-app-server`). They read no files, no tokens and make no network calls
of their own; they speak over the child process's stdio. The Claude path uses the Claude Agent SDK directly, and the
sidecar glue is our own code (not vendored).

## Local changes (every one)
1. `package.json` of both packages: renamed to `noevia-vendor-*`, scripts and dev dependencies removed, `effect` pinned to `4.1.6` (the version upstream uses at that commit).
2. Two brand mentions in comments (`effect-codex-app-server/src/replay.ts`, `protocol.ts`) reworded.
3. `tsconfig.json`, `scripts/` and `test/` dropped.
4. Our own `package.json` + `package-lock.json` (`effect` 4.1.6 and the Claude Agent SDK); the image installs with `npm ci --ignore-scripts`.

Nothing else differs from upstream; `VENDOR.sha256` lists the hash of every vendored file and `check-vendor.sh`
(CI) verifies it. To update: re-copy from a new pinned commit, redo the three changes above, regenerate the hashes,
and have the security reviewer read the diff.

## Rules the guard enforces (`check-vendor.sh`)
- the upstream copyright line is still in `vendor/LICENSE`, and `VENDOR.md` names the pinned commit;
- no file hash differs from `VENDOR.sha256` (so a change must be a deliberate, reviewed one);
- no upstream brand name, logo name, domain or scope anywhere under `sidecar/` except the attribution lines in
  `vendor/LICENSE`, `VENDOR.md` and `THIRD-PARTY.md`;
- no token, credential, usage or "reset credits" reader: no file named like `*Usage*`, `*Credential*`,
  `*TokenBroker*`, `*ChatGpt*`, and no use of `homedir`, `.credentials`, `auth.json`, `keychain`;
- only imports from relative paths, `effect`, `effect/*` and `node:util`; no `require`/dynamic `import`/`eval`/`new Function`, no `process.*`/`globalThis`, no fs/net/http/dns/os/tls/child_process modules; no `._*` or `.DS_Store` files;
- every `package.json` has no scripts and only `effect` 4.1.6 (ours also the Claude Agent SDK, exact version), and `package-lock.json` exists;
- `.github/CODEOWNERS` makes a reviewer own `vendor/`, `VENDOR.sha256` and the guard;
- no telemetry or update check: no `fetch(`, `XMLHttpRequest`, `http.request`, `https.request`, `net.connect`,
  `dns.` or `checkForUpdate` in non-generated vendored code.

## Our own glue (not vendored): `src/`, `test/`
- `src/turn-claude.mjs`: one Claude turn through the official Claude Agent SDK (npm `@anthropic-ai/claude-agent-sdk` 0.3.358, integrity-pinned in `package-lock.json`, installed with `npm ci --ignore-scripts`; it is the release made for the pinned Claude Code 2.1.358, and both are raised together. The image leaves out the SDK's own copy of Claude Code: the unmodified binary is the one `../pins.env` names). The CLI's environment is a fixed list built in `turnEnv` (nothing inherited, no API key), every built-in tool is off, settings files are not read, only the one per-turn read-only MCP config file is used (passed by path with `--mcp-config`; the token is in that 0600 file, never in argv or environment), telemetry and update checks are off, no session is written. Events out are text, tool names and counts; CLI error text is replaced by fixed sentences. `POST /turn` takes the one-turn slot before reading the body, checks the MCP config content (one http server named noevia on loopback or a `SIDECAR_MCP_HOSTS` host, no command/args/env), allows exactly the caller's read-only `allowedTools` (never a Diary tool), refuses a turn when `SIDECAR_PROXY` is unset (test flag `SIDECAR_ALLOW_NO_PROXY=1`) and sets `NO_PROXY` for the MCP host.
- `src/server.mjs`: the local API on a unix socket in the account's own directory (0600): `GET /health`, `GET /login/status` (passive `claude auth status`), `POST /turn` (NDJSON), `POST /turn/cancel`. One turn at a time; the token file is deleted when the turn ends.
- `test/`: a stub CLI that records argv, the whole environment, the MCP config and every stdin line (L8's wire-level canary). Run: `npm ci --ignore-scripts && node --test "test/*.test.mjs"`. `claude-turn-pinned.test.mjs` runs the real binary against a stand-in for the API and is skipped without it: `../check-claude-turns-pin.sh`.
- Not here yet: the runner starting this process per account under that account's uid with read-only rootfs and the egress allowlist (slice 1b), login (`claude auth login` stays with the runner's terminal flow), the Rust server's client for this API, per-turn brain/Diary stripping on the Rust side (the canary asserts what reaches the CLI, not what the Rust side sends).
