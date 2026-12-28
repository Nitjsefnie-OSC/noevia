# Build-host memory guard

Three pieces that stop one runaway test from starving the shared build host (incident 2026-12-09: a test process
reached 38 GB resident for 20+ minutes and blocked every `pcrun` job for hours).

| piece | what | where it runs |
| --- | --- | --- |
| `memcap.sh` | hard per-job memory cap: systemd user scope `MemoryMax=12G`, `MemorySwapMax=0` | wraps every `pcrun` job on the build host |
| `proc-watchdog.py` | SIGKILLs a single test process over 16 GB RSS for 60 s, logs it, queues one inbox line | cron, every 2 minutes, on the build host |
| `pull-outbox.sh` | moves the queued inbox lines to the agent host's `inbox.md` | systemd user timer on the agent host |

## memcap

`memcap.sh [--max SIZE] -- <command...>`. Cap = `PCRUN_MEM_MAX` (default `12G`). A job that legitimately needs more
sets `PCRUN_MEM_MAX=20G pcrun ...` (pcrun forwards it); `PCRUN_MEM_MAX=0` turns the cap off for that job (say why in the
brief). A job killed by the cap exits 137. Mode 1 is a transient systemd user scope (cgroup v2, needs the user manager);
if that is missing it falls back to `prlimit --as` = cap x `PCRUN_VMEM_FACTOR` (default 4) of address space and says so on
stderr. It refuses to run uncapped unless the cap was disabled explicitly.

pcrun change (the wrapper is not in this repo): the remote command ends in
`t=$1; shift; exec timeout -k 15 "$t" "$HOME/bin/memcap" -- "$@"` and `PCRUN_MEM_MAX` is passed as an argument.
the CI script `qa/ci-<host>.sh` (see web/docs/qa) runs all its test steps through pcrun, so it is covered by the same wrapper.

## proc-watchdog

Candidate = node, cargo / nextest, a cargo test binary under `target/*/deps/`, playwright / vitest / jest, headless
chrome. Never killed: llama and other inference servers, the GitHub runner agent (`Runner.*`, dotnet), pcrun
wrappers, cron, ssh, systemd, docker, shells, `timeout`/`flock`, itself and its ancestors. Over `THRESH_MB` (16384) at two
looks `WINDOW_S` (60) seconds apart means SIGKILL of that one pid. `--dry` only reports. Log: `watchdog.log` (pid, RSS, cwd,
first 200 chars of the command). The build host cannot connect out to the agent host, so the inbox line
(`<UTC> <label> -> Overseer: killed <proc> <GB> GB cwd <dir>`) is queued in `inbox-outbox.txt` and `pull-outbox.sh` on
the agent host delivers it. Cron line:
`*/2 * * * * WATCHDOG_LOGDIR=$HOME/autoprune WATCHDOG_LABEL="<host> watchdog" python3 $HOME/autoprune/proc-watchdog.py`.

## Tests

`test-buildhost.sh` allocates at most 600 MB: a capped allocator dies, a small job passes, the fallback mode stops a
2 GB allocation, and the watchdog (with `THRESH_MB=200`) kills a 300 MB sleeper but not a 50 MB one nor a process named
like an inference server, logs it once and queues exactly one inbox line.

## autoprune.sh (top-level tgt-* directories)

The disk pruner (`autoprune.sh`, cron every 10 minutes) also deletes whole top-level `/cache/tgt-*` cargo target
directories when the disk is above its threshold (80%), oldest first, until below the low mark. Each must be a real
directory (not a symlink) directly under `/cache`, not in `PROTECT` (`--protect PATH`; `tgt-ngs-bench` is protected while a
nextest run is active), unused by any process (cmdline, environ such as `CARGO_TARGET_DIR`, cwd, exe, open files, maps)
and unchanged for 60 minutes. Every deletion is logged with its size; `--dry-run` lists what would go. `--tgt-glob`
replaces the pattern for tests. Nothing else under `/cache` is touched. Tested on throwaway `tgt-test-*` dirs: the
backdated one is pruned; the busy, the fresh, the protected one and a symlink are kept.

## sccache-slot.sh (shared compile cache with cap, never a shared Cargo target dir)

`sccache-slot.sh [--cache-dir DIR] [--max-size SIZE] [--target-root DIR] [--lock-dir DIR] [--slots N] [--disable] -- <command...>`

Runs Rust builds and tests with a shared, size-limited `sccache` cache (default `/cache/sccache`, cap `32G`) and an
exclusive, freshly wiped per-slot `CARGO_TARGET_DIR` (`slot-1` .. `slot-3`). The target directory is deleted before
the command starts and again on `EXIT` (including failures), so two builds never share a Cargo target folder and old
source mtimes can never produce stale binaries. Starting the shared `sccache` server before opening the slot `flock`
prevents the daemon from holding the slot lock, and enforcing `--max-size` keeps the cache bounded on disk.

Way back: pass `--disable` or set `NOEVIA_SCCACHE_SLOT=0` to unset `RUSTC_WRAPPER` and use a unique wiped target dir.
Self-test: `bash tools/buildhost/test-sccache-slot.sh`.
