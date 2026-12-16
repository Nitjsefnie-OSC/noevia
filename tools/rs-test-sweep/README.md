# rs-test-sweep

CI builds no `rs/` code and runs none of its tests (builds stay on the build host). This runs them there, every night
(noevia#4015).

From a checkout under the `pcrun` work root:

    python3 tools/rs-test-sweep/sweep.py [--inbox <file>]

| step | what |
| --- | --- |
| build | `cargo build --tests --workspace --locked --keep-going` through `pcrun`; a target behind a feature is built on its own with it. `rs/vendor/ae-plan` builds with its own lock file |
| run | each test binary on its own, under `--target-timeout` (600 s); its process group is killed afterwards. Doc tests are one target |
| resume | a run that reaches the `pcrun` time limit is continued by the next one; refusals are waited out (`--wait`, 2 h) |
| report | a table of pass / fail / timeout / build-fail under `~/noevia-work/logs/rs-test-sweep/`, and with `--inbox` one `rs-sweep ->` line |

Exit: `0` no regressions, `1` a failure that `known-failures.txt` does not list, `2` the sweep did not finish.

## known-failures.txt

One `<package>:<kind>:<name>` per line, optionally followed by one test name (`#` starts a comment). Without a test
name the whole target is covered. It should be empty; add a line only with an issue number beside it. The report names
listed targets that pass again.

## Nightly run

A systemd user timer on the host that holds the checkouts (it has no cron), 05:30 UTC, from a worktree of its own set
to `origin/main`, so only merged code runs:

```ini
# ~/.config/systemd/user/rs-test-sweep.service
[Unit]
Description=Nightly rs/ test sweep
[Service]
Type=oneshot
ExecStart=/bin/bash -lc 'cd %h/noevia-work/wt/rs-sweep && git fetch -q origin && git checkout -q --detach origin/main || { echo "$$(date -u +%%Y-%%m-%%dT%%H:%%MZ) rs-sweep -> could not update the checkout" >> %h/noevia-work/agents/inbox.md; exit 1; }; [ -f tools/rs-test-sweep/sweep.py ] || exit 0; exec python3 tools/rs-test-sweep/sweep.py --inbox %h/noevia-work/agents/inbox.md'
# 1 is a regression and 2 an unfinished sweep: both are in the inbox line.
SuccessExitStatus=1 2

# ~/.config/systemd/user/rs-test-sweep.timer
[Unit]
Description=Nightly rs/ test sweep, 05:30 UTC
[Timer]
OnCalendar=*-*-* 05:30:00 UTC
[Install]
WantedBy=timers.target
```

## Tests

`python3 tools/rs-test-sweep/test_sweep.py` (a fake cargo and a fake pcrun; CI runs it).
