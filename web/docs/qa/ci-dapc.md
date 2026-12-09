# CI on DaPC (`qa/ci-dapc.sh`)

GitHub Actions is not usable for the private Noevia repos (no paid minutes), so the checks in `.github/workflows/ci.yml`
(job `client`) and, on request, `.github/workflows/qa-browser.yml` run on **Buildhost**, the owner's desktop PC (WSL Ubuntu,
Node 22.23.3), through `pcrun` from MODELHOST. One command, one table.

## Run it

```
qa/ci-dapc.sh <git-ref-or-branch> [--browser]
qa/ci-dapc.sh v2-agents-s1-fixes             # the ci.yml client job
qa/ci-dapc.sh main --browser                  # plus the browser QA scripts
```

Run it from the Mac checkout (it ssh's to `modelhost`) or on MODELHOST itself (it detects `~/bin/pcrun`). The ref is fetched from
GitHub, so **push first**. Exit codes: `0` all steps passed, `1` a step failed, `2` usage/setup error, `75` Buildhost refused.
The full log is written to `scratch-v2-qa/ci-buildhost/<ref>-<timestamp>.log` (untracked).

## What it does

1. **MODELHOST, "fetch + layout" (seconds).** Shallow-fetches `noevia`, `noevia-core`, `noevia-services` at `main` and
   `noevia-web` at the ref, using the read-only token file `~/.config/noevia/github-read-token` (passed to git through the
   environment as an http extraheader; never printed, never in an argument list). Clones are cached in
   `~/noevia-work/ci-cache/noevia-web-ci/`. It then lays out the same noevia-shaped workspace as the workflow's
   "Lay out the noevia-shaped workspace" step under `~/noevia-work/wt/noevia-web-ci/ws` (plus `self/.github`, which
   `tests/workflow` reads). It touches no other directory under `wt/`.
2. **Buildhost, via `pcrun --timeout 1500`** (pcrun syncs `wt/noevia-web-ci/` to Buildhost, no `.git`): in `ws/apps/web`:
   `npm ci` (web), `npm ci` in `server/`, `node --test tests/workflow/*.test.cjs`, `npm run typecheck`,
   `npm run check:boundaries`, `npm run test:client`, `STAMP_VERSION=ci1234567 node --test tests/client/stamp-icons.test.cjs`,
   `npm run build`. All steps run even after a failure (only `npm ci` failing skips the rest), so one run shows everything.
3. **`--browser`** (second pcrun, timeout 1500): the `qa-browser.yml` steps. Driver `npm ci` in `scripts/qa-ci`,
   `playwright install --only-shell chromium` into `/cache/ms-playwright`, `npm ci`, one `npm run build -- --outDir`,
   then `scripts/qa-ci/run.cjs` with the workflow's environment (`QA_CORE_SERVER` = noevia-core's `server/`, deadline 720 s).

## Versus ci.yml / qa-browser.yml

| | Covered | Notes |
|---|---|---|
| Job `client` | all 8 steps | same commands, same order; node 22.23.3 |
| Job `web-image` | **skipped** | needs Docker; Buildhost has none and builds must not run on MODELHOST |
| qa-browser.yml | with `--browser` | see the two environment shims below |

Differences from GitHub's runner (environment, not code):
- `pcrun` syncs without `.git`, so the layout is made on MODELHOST where git exists. Tests that need git in `ws/` would differ.
- **No `install-deps` (no sudo).** WSL lacks `libasound.so.2`; the script unpacks Ubuntu's `libasound2t64` package into
  `/cache/ms-playwright/libs` and sets `LD_LIBRARY_PATH` (step "libasound (user-space, no sudo)").
- **No Google Chrome.** About 190 qa scripts hard-code `launch({channel:'chrome'})` (`/opt/google/chrome/chrome`, present
  on GitHub's image). A preload (`NODE_OPTIONS=--require chrome-shim.cjs`, written into the synced tree, not committed)
  rewrites those launches to the pinned headless shell, the browser the workflow's `QA_CHROME_PATH` scripts already use.
  No qa script is edited.
- OCR/PDF output depends on Ubuntu 26.04's tesseract/poppler, not the runner's.

## Timing (v2-agents-s1-fixes)

Layout 3-11 s; `npm ci` 5-6 s (+1-2 s server); typecheck 8 s; `test:client` 20 s; build 6 s: the client job is about 45 s
end to end. `--browser` adds the browser install (first run only, a few seconds) and the QA scripts (up to ~12 min).

## First runs (2026-11-29)

- `main` @ 7abaef9, `--browser`: every step PASS (client job about 33 s; browser QA 404 s, 447 s total).
- `v2-agents-s1-fixes` @ ecc2a8b, `--browser`: the client job passes (all 8 steps); browser QA ends 163 passed, 2 failed,
  220 skipped. The two failures are **caused by the branch**, not the environment (main passes, and neither script exists
  on main): `qa/live-proxy.cjs` (ssh's to modelhost for a live QA account) and `qa/v2-stub-server.cjs` (starts a stub server
  and never exits, so it times out at 240 s). Neither is in `scripts/qa-ci/skip.txt`, so GitHub's Browser QA would fail the
  same way; they need skip entries with reasons.

## Reading failures

The console shows `@@STEP` progress; the table at the end gives PASS/FAIL/SKIP and seconds per step. Open the log and
search `::: <step name>` for that step's output. For the browser step, each failed script is listed under the table
(`qa failure: ...`) and its output is in the log under `::group::output of failed <script>`. **To attribute a failure,
run the same command on `main`**: a step that fails on both is the baseline or the environment, not the branch.
A failing step is never reported as passing; a refusal is never reported as success.

## Known limits

- Buildhost is the owner's desktop: it may be off, paused (`/srv/noevia-build/PAUSE`) or low on memory. pcrun then exits 75 and
  this script exits 75 with a message. There is no fallback to GitHub Actions; wait and rerun, or use `n5run`.
- pcrun has no GPU and no LAN access; QA scripts needing a real backend are in `scripts/qa-ci/skip.txt` exactly as on GitHub.
- Run-time is bounded by pcrun's `--timeout 1500` per part.

## Optional: a GitHub self-hosted runner on Buildhost (not done)

A repo-level runner with label `buildhost` already exists for another repo (`scripts/buildhost-ghrunner/`, `register.sh`). To get real
PR checks from it, the owner would have to register it against `sbstndalton/noevia-web` too: `register.sh` needs **root**
(sudo password inside WSL) and a one-time **repository registration token** (GitHub, repo Settings -> Actions -> Runners ->
New self-hosted runner), read from stdin; then the workflows would use `runs-on: [self-hosted, buildhost]`. Not done here; this
script is the CI until the owner decides.
