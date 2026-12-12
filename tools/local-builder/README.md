# Local builder

The local builder sends one coding step at a time to pi in the code sandbox. Pi sends chat requests to the loopback shim, which calls a dedicated model gate through its Unix socket.

Run the shim in the sandbox with `node tools/local-builder/shim.cjs --port "$SHIM_PORT" --upstream "$GATE_SOCKET"`. An HTTP origin also works for an upstream. The equivalent environment variables are `BUILDER_SHIM_PORT` and `BUILDER_GATE`. Set a lower output limit with `--cap` or `BUILDER_TOKEN_CAP`. The ceiling is 2048 tokens. Thinking defaults to off. The shim replays complete responses as SSE. With a step budget attached it can request two JSON corrections per completion.

The gate routes to a held model. The shim forwards only chat completions, model listings and activity. It has no model switch or slot control. Logs contain timestamp, response status, token counts and correction count.

Context packs use a 6000-token default budget at 2.5 characters per token. Tree listings and then target files are dropped before the task. Protected paths are listed in `lib/deny.json`. They include the builder's own folder, the host-hygiene kit, `.githooks/`, `.husky/` and hook install scripts: the model never edits its own guard or the security tooling. A hook-install name match is deliberately broad; a false refusal hands the task back, it never lets one through. T0 scope covers tests, pins, lint, documentation accompanying code and small non-security fixes.

Run the synthetic checks with `node --test tools/local-builder/shim.test.cjs`.

## Step loop

Use Node 22 or later. Run the loop with operator-owned inputs:

```sh
node tools/local-builder/loop.cjs --config "$CONFIG_JSON" --task "$TASK_JSON" --driver "$BUILDER_DRIVER"
```

- Config fields are `role`, `roles` (a map from role to held model ID), and `baseUrl` (the sandbox shim's loopback URL ending in `/v1`). Set stateDir to a private absolute directory outside the task worktree. Optional fields are maxCompletions (default 60), `gateSocket` for direct model and activity checks from the host-side loop, `maxTokens` for the pack budget and `contextWindow` for pi's model metadata. The listed IDs must include the selected ID and may include the configured modelAlias (default home).
- Task fields are `kind` (`test`, `pin`, `lint`, `docs-with-code`, or `fix`), `text`, `paths`, `files` (up to three `{path, content}` entries), and optional `failingTest` and `tree`. A fix must stay below 150 changed lines. Use synthetic inputs only.
- The trusted driver is a CommonJS module exporting an async function that receives config. It returns the sandbox pi client, filesystem adapter, and test runner. Every operation receives options with the task deadline (clock milliseconds), remaining timeout, and abort signal. On abort, finish cleaning up before settling the operation.
- The pi client configures the selected ID and runs one sandboxed prompt per step. Wire reserveCorrection and reserveCompletion to the shim. Report the totals from x-local-builder-retries and x-local-builder-completions on results and errors. The shim accepts corrections only against a reserved step and reports the count on successes and refusals.
- The driver supplies fs.read(name, options), atomic fs.write(name, text, options), and fs.diff(options). The diff contains nameStatus and rawMode from NUL-delimited Git diff with rename detection, plus lines and text. Include untracked additions in both streams with their actual modes. The loop checks both rename paths and refuses symlinks from either raw mode. The pack checks paths and ancestors through the driver's lstat(path, options). Omit scratch files from the diff. The loop writes state and handback under stateDir. The driver supplies runTest(options) outside the agent sandbox, returning code and output with 75 for a retryable runner refusal.
- Before each step the loop polls activity every 30 seconds and waits up to 10 minutes while blocked by activity. A null activity timestamp starts quiet polling only when the same round lists the configured model with status.value loaded. A failed poll, non-loaded model, or recent activity resets the in-memory monotonic timer. Use --min-idle-seconds 0 only for tests. It still yields to active users.
- Each prompt starts fresh with the context pack, `PLAN.md` and `NOTES.md`. There are 12 step attempts including corrections, 40 minutes wall time, up to 20 minutes of model time per round, a default limit of 60 completions, and a 420-second request ceiling. A timed-out prompt can retry after cancellation joins. After two seconds of unjoined cleanup, the loop calls pi.kill and waits up to five seconds. Closing the shim's upstream connection cannot confirm cancellation while the real gate waits for a non-streamed answer. The 420-second request ceiling and the gate's own pause cut bound that wait. Busy, cut, rate-limit, and connection failures do not count as failed rounds. Resume the same task with the same inputs and preserved state while its budget remains.

| Exit | Meaning |
| --- | --- |
| 0 | Targeted test passed on an allowed diff. |
| 1 | Held-model mismatch, invalid inputs, or adapter error. |
| 2 | Activity wait or a task limit elapsed, or the gate is temporarily unavailable. State is saved. |
| 3 | Three red edit rounds or the completion budget reached. See `HANDBACK.md`. |
| 4 | Protected path or oversized fix. |
| 5 | An operation remained unjoined after the kill window. State is separate from the worktree. |

## pi RPC transport

The command uses the bundled pi client unless the driver supplies its own. The driver provides `setModels(models, options)` to write the rendered pi provider template and `open(options)` to start pi 0.87 in the code sandbox with the supplied args. Open returns writable input, readable output, and async `close(options)` to stop and join the process. Give the sandbox the mounted gate socket and a credential-free environment. Provide `kill(options)` to terminate the sandbox and join its exit even if open has not finished. Wire `reserveCorrection`, `reserveCompletion` and `onChatResponse` from `open(options)` into the shim. The client reads the completion and retry counts from those response headers and reports the total when the prompt settles or fails.

## Dedicated gate installer

Pass the two effective pause flags and the same watchdog heartbeat that the existing gate reads. The reviewed source, router origin, separate socket, daily cap, and unprivileged builder account are supplied by the operator. An upstream credential, if needed, comes from an existing root-only file.

```sh
bash tools/local-builder/install-builder-gate.sh check \
  --gate-src "$GATE_SRC" --gate-sha256 "$GATE_SHA256" \
  --socket "$GATE_SOCKET" --upstream "$ROUTER_ORIGIN" --daily-cap "$DAILY_REQUESTS" \
  --pause-file "$PAUSE_FILE" --window-pause-file "$WINDOW_PAUSE_FILE" \
  --heartbeat-file "$HEARTBEAT_FILE" --builder-user "$BUILDER_USER"
```

Preview prints the generated unit and the group membership command for the owner. With approval, run the same command with `sudo bash` and mode apply. The socket sits directly inside `/run/local-builder-gate` with mode `0660`. It is owned by the dedicated service user and group. Add only the builder's user to that group using the printed command.

Run `sudo bash tools/local-builder/install-builder-gate.sh rollback` to remove this installation. The receipt records creation intent, file hashes, owners, groups, modes, and identity details. Apply and rollback serialize on a persistent installer.lock. A matching group can be removed if it has only supplementary members, which are listed with their gpasswd commands. Rollback preserves replacements and exits nonzero if it finds any. The shared pause files and optional upstream credential remain in place.

Run the synthetic suite with `node --test tools/local-builder/*.test.cjs`. Fake systemd simulates startup and socket creation without executing the unit. The fixture verifies all `ExecStart` and `ExecStartPre` path arguments against the preview.

## Pause files and the heartbeat

The installer takes one `--pause-file`, one `--window-pause-file` and one `--heartbeat-file`, and passes the first two to the gate as `GATE_PAUSE_FILES`. Point them at the same files the agent gate uses. The host's yield watcher copies every pause source into the window file: the release pause, the offline flag, the gate-pause flag, and the daily no-work window. So all of those pauses are honoured through that one file, and the owner's own pause through the other.

The gate only reads the heartbeat file's modification time (`stat`) and never writes it, so the unit needs no `ReadWritePaths` for it. The watcher keeps it fresh; if the watcher stops, the gate refuses work, which is the intended fail-closed behaviour. The builder gate therefore depends on that watcher running.

## Context sizing, empty-stop recovery, and bwrap Node runtime

- Default `contextWindow` is `65536` (`pi/models.example.json` and `run-trial.sh --context-window`), sized for real multi-file task packs (`5.2K`–`60.2K` estimated tokens; observed peak `21,032` prompt tokens).
- `shim.cjs` rejects empty `stop` and empty `length` completions (no `tool_calls` and blank `content`) with HTTP `502` and header `x-local-builder-empty-stop: 1` while still recording token usage. `loop.cjs` perturbs the next prompt with a bounded-read recovery hint and fails fast into `HANDBACK.md` (exit `3`) after `maxEmptyStops` (default `3`) consecutive empty completions rather than burning all 12 steps in a deterministic `--no-session` replay loop.
- `lib/driver.cjs` (`buildBwrapRuntimeBinds`) binds non-`/usr` Node runtimes (including symlinked `node` binaries) and bare `pi` commands resolved via `PATH` without ever exposing broad shared directories (`$HOME`, `~/.local`, `/opt`) inside the `bwrap` sandbox.
