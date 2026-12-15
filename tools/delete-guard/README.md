# delete-guard

A shared guard for every agent tool that deletes files. Python 3 standard library only; `delete_guard.py` is both
the library and the command line. Written after the 2026-12-11 incident, where a cleanup agent ran `rm -rf <share>/*`
behind a check that read `docker ps` mount names (which never show bind sources) and wiped a model archive that a
running container had mounted and that held the only copies of several models.

## What it refuses

| check | refused when |
|---|---|
| bind sources | the target is, contains or sits inside a bind source of ANY container (running or stopped), read with `docker inspect`. If Docker cannot be read the answer is refuse (`--allow-no-docker` only off a Docker host) |
| aliases | every check runs on the path, its `realpath`, its device:inode and, for `/mnt/user/<x>`, `/mnt/user0/<x>`, every `/mnt/<pool>/<x>` and `/mnt/diskN/<x>` that holds it |
| `README.PROTECTED` | a marker is in the target, in any parent, or anywhere up to four levels below it (so `rm -rf` of a parent is refused too) |
| guarded roots | the target is under (or above) a root in `protected-paths.txt` (default `ai-models`, `noevia-backups`, `backups`, `archive`) and the owner-approved file does not list that exact path with its size, `sole_copy=no`, and a current size no bigger (+5 %) than the owner was shown |
| globs | each glob match is checked separately; one refusal refuses the whole command, nothing is deleted. In `--static` mode (no machine to look at) a glob over a guarded path is refused outright |
| unclear targets | `$VAR`/backtick targets, `xargs rm`, relative paths and top-level paths (`/`, `/mnt`, `/mnt/user`, ...) |

Paths outside the guarded roots and outside any mount or marker pass untouched, so ordinary temp cleanup is not slowed.

## Use

```sh
# check only (exit 1 = refused, reasons on stderr; --json for tools)
python3 tools/delete-guard/delete_guard.py check --approved approved.tsv '/mnt/user/ai-models/*'
# check, then delete (rm -rf --one-file-system) only if every target passes
python3 tools/delete-guard/delete_guard.py rm --approved approved.tsv /mnt/user/ai-models/old-model
# against another host: the probes (stat, readlink, du, find, docker inspect) run there over ssh, read-only
python3 tools/delete-guard/delete_guard.py check --host <ssh-target> --approved approved.tsv '/mnt/user/ai-models/*'
# scan a whole shell command (finds rm/unlink/rmdir/shred, find -delete, xargs rm, also inside ssh '...' and sh -c)
python3 tools/delete-guard/delete_guard.py check-command --approved approved.tsv "$COMMAND"
```

### As an agent hook

`hook` reads a Claude Code PreToolUse payload on stdin and exits 2 (the command is NOT run) when a delete is refused:

```json
{ "hooks": { "PreToolUse": [ { "matcher": "Bash",
  "hooks": [ { "type": "command", "command": "python3 /path/to/tools/delete-guard/delete_guard.py hook --approved /path/to/approved.tsv" } ] } ] } }
```

A nested remote command (`ssh a "ssh b '... rm -rf /mnt/user/x/*'"`) cannot be probed from the first hop; the hook then
runs without a machine (static) and refuses any glob over a guarded path and any unlisted guarded path. Use `--host`
for real checks, or run the guard on the machine that does the deleting.

## The owner-approved list

TSV, see `approved.example.tsv`. A `# approved-by:` header is required; a list without one is refused. The guard
cannot prove the owner approved it, so the rule for agents is: show the owner each path with its size and whether
it is the only copy, and write the list from their answer. "Delete all backups" is not an approval of a folder
the owner was never shown.

## Limits (be honest)

- It is a tripwire and a safe `rm`, not a sandbox. A shell command built at runtime, a script file that deletes, or a
  tool that is not `rm`/`unlink`/`rmdir`/`shred`/`find -delete` is not seen; the safe path is `delete-guard rm`.
- Put `README.PROTECTED` files on data that must survive (needs a write on the host, so it is a per-change decision).
- Tests: `python3 tools/delete-guard/test_delete_guard.py` (includes the exact 2026-12-11 command, static and with probes).
