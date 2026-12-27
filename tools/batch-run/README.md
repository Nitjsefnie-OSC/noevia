# batch-run

Zero-dependency Node.js batching and merge-train harness for running one full
test pass across several candidate branches instead of one full run per branch.

## How it works

1. Creates an isolated detached worktree from `--base` in a temporary directory.
   The caller's checkout and branches are never modified, and `git stash` or
   force-push are never used.
2. Merges each candidate ref (`--refs ref1,ref2,...`) in order with
   `git merge --no-edit --no-ff`.
3. Runs `--cmd` once against the joined tree inside its own detached process
   group with a hard timeout (`--timeout`, default 600 s). On timeout or exit,
   the entire process group receives `SIGKILL` so no orphan child process is
   left behind.
4. Emits a plain-English summary (or machine-readable JSON with `--json`) with
   the base SHA, joined tree SHA, every candidate SHA, wall time, run count, and
   pass/fail status.
5. Cleans up the temporary worktree in `finally` unless `--keep-worktree` is set.

## Tree-SHA verification

After a batch passes, record its `joinedTree` SHA. When those same changes land
on the target branch, verify that the target branch has the exact same tree
before releasing:

```sh
node tools/batch-run/batch-run.cjs \
  --verify-tree \
  --repo /path/to/repo \
  --tested-tree <joined-tree-sha> \
  --target main \
  --json
```

If the target tree matches bit-for-bit, exit code is `0`. If the target diverges
by even a single byte, exit code is `1`.

## Automatic bisect on red

When a batch of two or more candidates fails, binary-search bisect runs
automatically (`--bisect-on-fail`, enabled by default; pass `--no-bisect` to
disable):

- Splits the failing set in half and tests each half (with memoization so no
  subset runs twice).
- Recurses into failing halves to pinpoint one or more culprits.
- Marks every candidate in a passing half as `pass` without blaming good work.
- Reports `interaction` when both halves pass alone but fail combined.
- Checks the base commit itself only when every included candidate fails solo.

## Merge conflicts

By default, the first merge conflict aborts cleanly, skips running tests,
records the exact conflicting ref and files, cleans up the worktree, and exits
`1`. Pass `--skip-conflicts` to record conflicting refs and continue testing the
remaining clean candidates.

## Way back

To disable batching for a run, pass a single ref (`--refs <single-ref>`), which
is equivalent to testing one branch solo, or call your test command directly.

## Usage

```sh
node tools/batch-run/batch-run.cjs \
  --repo /path/to/repo \
  --base origin/main \
  --refs feat/a,feat/b,feat/c \
  --cmd "npm test" \
  --timeout 600 \
  --json
```

## Exit codes

- `0`: batch passed, or `--verify-tree` matched.
- `1`: batch failed, merge conflict, timeout, or `--verify-tree` mismatch.
- `2`: invalid arguments or unreadable git ref.

## Tests

```sh
node --test tools/batch-run/batch-run.test.cjs
```
