# Account sign-in: release gate

Live proof that must be attached before `NOEVIA_FEATURE_CLI_SIGN_IN` is
switched on (the kit row in `deploy/release-kit/switch-code.txt`). Every row
is run on the release host after the runner and its proxy are up and before
the flag is turned on, except where a row says otherwise. The owner signs in;
nobody else types or sees a code, a token or a password.

`R` below means `docker compose -p <project> exec -T`; `<runner>` and
`<egress>` are the `cli-runner` and `cli-egress` services.

Before installing a runner that writes `=host` grants, qualify the selected `CLI_EGRESS_IMAGE` for exact-host
matching and install it on `cli-egress`. Keep the runner and proxy paired during rollout and rollback.
`release-hooks.sh start` recreates the CLI proxy after the runner writes the new grants.

## Rows

| Row | How | Pass |
|---|---|---|
| R-START | Right after the runner's first start in the real container: `docker logs <runner>` and `R <runner> sh -c 'ls -l /proc/$(pgrep -o -f "cli-runner$")/fd'` | the log has `cli-runner: listening`, no `refusing to start` and no `an inherited descriptor would reach the CLI` (the setuid wrapper's own check, which no test covers); the runner holds no descriptor it did not open itself. The runner refuses to start while it holds an inherited descriptor without close-on-exec (Docker, tini or a wrapper could pass one), and says which (`inherited descriptor N -> target`): fix the start, never the check |
| R-CRED | CI credential guard + canary at the release head | guard rc 0; canary test passes |
| R-CLAUDE-PIN | The pinned claude against the sidecar's tests for it: CI job **Codex pin** at the release head, or `bash deploy/cli-runner/check-claude-turns-pin.sh` on a Linux x86_64 build host | all pass. Required on every bump of `CLAUDE_VERSION` or the Agent SDK: an alias that means another model, a new tool or a new host fails here, not in production |
| R-CLAUDE-HOME | The pinned claude against the test for what a turn leaves behind: CI job **Codex pin** at the release head, or `bash deploy/cli-runner/check-claude-pin.sh` on a Linux x86_64 build host | all pass: nothing of a chat stays in the account's home. Required on every bump of `CLAUDE_VERSION` or the Agent SDK, and before `NOEVIA_FEATURE_SIGN_IN_HISTORY` is switched on: earlier messages go along with each turn, and they must not outlive an edit or a delete here |
| R-CODEX-PIN | The pinned codex against the runner's tests for it: CI job **Codex pin** at the release head, or `bash deploy/cli-runner/check-codex-pin.sh` on a Linux x86_64 build host | all pass. Required on every `CODEX_VERSION` bump: a renamed feature or changed default fails here, not in production |
| R-FRESH | Owner, fresh account state: open the page, press **Sign in** on Claude Code | the terminal opens with the CLI's own login already running; zero setup |
| R-LOGIN-claude | Owner completes Anthropic's own page and pastes the code into the terminal | row shows "Signed in" with the plan; `docker logs <runner>` has no `an inherited descriptor would reach the CLI` (each login goes through the setuid wrapper) |
| R-LOGIN-agy | Owner completes Google's own page and pastes the **real** code with a normal paste (the browser sends it as a bracketed paste: `ESC[200~code ESC[201~`) | row shows "Signed in". A bracketed paste of the real code must be accepted; that is the case the input filter was changed for. `docker logs <runner>` has no `an inherited descriptor would reach the CLI` |
| R-AGY-EXIT | Right after the agy row turns "Signed in": if agy has not exited by itself, end the login terminal (close it, which cancels the login). Then `R <runner> ps -o user,args` | no agy process left for the account; any non-code input sent before that was refused with 400. Record whether agy exits by itself: if not, the runner should end the PTY on auth success (follow-up) |
| G1 R-AGY-HOSTS | During R-LOGIN-agy and R-LOGIN-claude: `docker logs <egress>` | no refused host for `cli-agy` / `cli-claude`. `www.googleapis.com` was trimmed from the agy list after the first live sign-in (no refusal, `oauth2.googleapis.com` only). On the first image with the trim, sign agy out and in again. If it fails, restore the host in `rs/bins/cli-runner/src/egress.rs` by a reviewed change and note why |
| G2 R-PROXY-AUTH | During both logins: `docker logs <egress>` shows `CONNECT` lines for the task with an accepted grant | both official CLIs honour `HTTPS_PROXY=http://cli:<token>@…` (Basic auth). A CLI that ignores it fails closed: sign-in fails, nothing leaves. That is a fail, not a workaround: do not add a direct route |
| G3 R-DNS | `R <runner> getent hosts example.com` and `R <runner> getent hosts cli-egress` | the first fails (no external DNS inside the runner); the second resolves |
| R-ISO | QA account B: `R -u 20002 <runner> ls /homes/20001` | permission denied |
| R-PERSIST | Recreate cli-runner, then web (kit) | both rows still signed in |
| R-WIPE | QA account B presses **Sign in** on Claude Code (creates its uid and home), cancels; an admin deletes account B | B's home is gone (runner wipe); `cli-wipe-pending` is empty |
| R-TURN-claude | `NOEVIA_FEATURE_CLI_TURNS` on; the owner picks Claude (your subscription) in a chat in a project that is not Diary, and sends one message | the answer streams back; the picker says each message starts fresh; `docker logs <egress>` shows no refused host for `cli-claude` |
| R-TURN-codex | Same switch, on a runner pinned at or after Codex turns: the owner picks ChatGPT via Codex and sends one message | the answer streams back; `docker logs <egress>` shows no refused host for `cli-codex`, and the hosts it **allowed** for `cli-codex` are recorded: `chatgpt.com`, plus `auth.openai.com` when codex renews the sign-in, and no other name. The grant uses exact-host rules. Afterwards `R <runner> ls -A` on the account's Codex home lists only `auth.json` and `installation_id` |
| R-TURN-agy | One owner-started turn | BLOCKED until agy turns are built (ACP). The page says plainly that use comes next |

## Known limits (accepted for the first release)

- **Connection cap is per CLI, not per account.** The proxy's per-task limit
  (`CODE_EGRESS_MAX_CONNECTIONS_PER_TASK`, default 64) and its log lines are
  keyed by the CLI (`cli-claude`, `cli-agy`, `cli-codex`). One account's CLI can hold all
  64 tunnels and starve every other account's copy of the same CLI, and a
  refusal in the log cannot be traced to an account. Fine for one household;
  per-account grants are the fix if it is ever shared more widely.
- **Grant env is inherited.** Once a CLI runs tools (turns), every process it
  spawns sees `HTTPS_PROXY` with the grant token. Same uid, same allowlist, so
  no new reach; recorded for the turns permission design.
