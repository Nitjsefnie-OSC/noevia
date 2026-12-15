# delete-guard

A shared guard for every agent tool that deletes files. Python 3 standard library only; `delete_guard.py` is both
the library and the command line. Written after the 2026-12-11 incident, where a cleanup agent ran `rm -rf <share>/*`
behind a check that read `docker ps` mount names (which never show bind sources) and wiped a model archive that a
running container had mounted and that held the only copies of several models.

## What it refuses

| check | refused when |
|---|---|
| bind sources | the target is, contains or sits inside a bind source of ANY container (running or stopped, plus named volumes bound to a host directory), read with `docker inspect`. Docker installed but unreadable = refuse; a host with no Docker binary has no containers |
| aliases | every check runs on the path, the realpath of the RAW argument (so `..` resolves through symlinks), its device:inode and, for `/mnt/user/<x>`, `/mnt/user0/<x>`, every `/mnt/<pool>/<x>` and `/mnt/diskN/<x>` that holds it |
| `README.PROTECTED` | a marker is in the target, in any parent, or anywhere up to eight levels below it (so `rm -rf` of a parent is refused too) |
| guarded roots | the target is under (or above) a root in `protected-paths.txt` (default `ai-models`, `noevia-backups`, `backups`, `archive`, and everything under `/mnt` and `/srv`) and the owner-approved list does not list that exact path (see below) |
| globs | each glob match is checked separately; one refusal refuses the whole command, nothing is deleted. In `--static` mode (no machine to look at) every glob, every `..` and every guarded path is refused |
| unclear targets | `$VAR`, backticks, `{a,b}` braces, `~`, relative paths (for `rm`/`find -delete`), and top-level paths: `/`, `/mnt`, `/mnt/<pool>`, `/mnt/<disk>`, `/mnt/remotes/<x>`, `/mnt/disks/<x>`, `/srv`, `/home`, `/etc`, ... |
| where it runs | a command is judged on the machine it runs on. `ssh other rm ...` is checked statically (so any guarded path is refused) unless that machine is `--host` or a `--host-alias`; then it is probed there |

What it looks for in a command string: `rm`, `unlink`, `rmdir`, `shred`, `find -delete` / `-exec rm`, `xargs rm`, `rsync --delete`, `mv` out of a
directory, `truncate`, `dd of=`, `python -c` with `rmtree`/`remove`, and (always refused, they cannot be mapped to host paths)
`docker exec ... rm`, `docker volume rm/prune`, `compose down -v`. It looks at every word position, so `sudo -u root rm`, `timeout 600 rm`,
`if ...; then rm ...; fi`, `{ rm ...; }`, loops, unquoted `ssh host rm ...` and nested `ssh a "ssh b '...'"` are all seen.
Harmless uses (`git rm f`, `docker rm web`, `mv a b`, `docker run --rm`) pass because relative words are not judged.

### The owner-approved list

TSV, see `approved.example.tsv`. Headers `# approved-by:`, `# host:`, `# expires:` are required; a list without them, or past its expiry, is
refused. The list must be **signed** (`ssh-keygen -Y sign -n delete-guard <list>`, then `--allowed-signers <file>` or
`DELETE_GUARD_ALLOWED_SIGNERS`, principal `owner`) or **owned by root and not group/world-writable (with its directory)**; an agent can write
any file but can do neither. Per path: bytes shown to the owner (a hard cap, no slack), `sole_copy=no`, optional `mount_ack` and a file-count
cap. A size that cannot be measured (unreadable directory, du failure) is a refusal. Which owner key signs is the owner's decision.

## Use

```sh
# check only (exit 1 = refused, reasons on stderr; --json for tools)
python3 tools/delete-guard/delete_guard.py check --approved approved.tsv '/mnt/user/ai-models/*'
# check, then delete (rm -rf --one-file-system) only if every target passes
python3 tools/delete-guard/delete_guard.py rm --approved approved.tsv /mnt/user/ai-models/old-model
# against another host: the probes (stat, readlink, du, find, docker inspect) run there over ssh, read-only;
# `rm` then deletes over the SAME ssh options, with --one-file-system, and re-checks the bind sources right before
python3 tools/delete-guard/delete_guard.py check --host <ssh-target> --ssh-opt=-oHostKeyAlias=<pin> --approved approved.tsv '/mnt/user/ai-models/*'
# scan a whole shell command (finds rm/unlink/rmdir/shred, find -delete, xargs rm, also inside ssh '...' and sh -c)
python3 tools/delete-guard/delete_guard.py check-command --approved approved.tsv "$COMMAND"
```

### As an agent hook

`hook` reads a Claude Code PreToolUse payload on stdin and exits 2 (the command is NOT run) when a delete is refused **and on every
other failure** (unreadable payload, missing files, failed ssh probe, any exception): a hook that fails with exit 1 lets the command run.

```json
{ "hooks": { "PreToolUse": [ { "matcher": "Bash",
  "hooks": [ { "type": "command", "command": "python3 /path/to/tools/delete-guard/delete_guard.py hook --approved /path/to/approved.tsv" } ] } ] } }
```

A command for a machine the hook was not told about (`ssh a "ssh b '... rm -rf /mnt/user/x/*'"`) is judged statically: globs and
anything under a guarded root are refused. Give the hook `--host <target> --host-alias <name>` to have that machine probed, or run
the guard on the machine that does the deleting.

## The owner-approved list

TSV, see `approved.example.tsv`. A `# approved-by:` header is required; a list without one is refused. The guard
cannot prove the owner approved it, so the rule for agents is: show the owner each path with its size and whether
it is the only copy, and write the list from their answer. "Delete all backups" is not an approval of a folder
the owner was never shown.

## Limits (be honest)

- It is a tripwire and a safe `rm`, not a sandbox. A shell command built at runtime, a script file that deletes, or a
  tool that is not in the list above is not seen; the safe path is `delete-guard rm`. An agent that runs the CLI itself can pass any
  flag, so the protection that matters is the hook (flags fixed in settings the agent cannot edit) plus the signed or root-owned list.
- Put `README.PROTECTED` files on data that must survive (needs a write on the host, so it is a per-change decision).
- Tests: `python3 tools/delete-guard/test_delete_guard.py` (includes the exact 2026-12-11 command, static and with probes).
