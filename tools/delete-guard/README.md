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
| unclear targets | an unresolvable `$VAR`, `{a,b}` braces, `~user`, a relative path whose directory is unknown, and top-level paths: `/`, `/mnt`, `/mnt/<pool>`, `/mnt/<disk>`, `/mnt/remotes/<x>`, `/mnt/disks/<x>`, `/srv`, `/home`, `/etc`, ... A leading `//` is collapsed first (`//mnt` is `/mnt`) |
| where it runs | a command is judged on the machine it runs on. `ssh other rm ...` is checked statically (so any guarded path is refused) unless that machine is `--host` or a `--host-alias`; then it is probed there |

What it looks for in a command string: `rm`, `unlink`, `rmdir`, `shred`, `find -delete` / `-exec[dir] rm`, `xargs rm`, `rsync --delete*` / `--del` /
`--remove-source-files`, `mv` out of a directory (also `-t`, `--target-directory`), `tar --remove-files`, `git clean -f`, `truncate`, `dd of=`,
`python` / `perl` / `node` / `ruby` code that deletes (`-c`, `-e`, combined flags such as `-Ic`, and heredoc bodies), and (always refused,
they cannot be mapped to host paths) any delete inside `docker|podman exec|run`, `compose exec|run`, `docker volume rm/prune`,
`compose down -v`. Wrappers and their options are skipped (`sudo -g docker rm`, `timeout 600 rm`, `env -i rm`), and so are shell keywords,
loops, functions, backticks and `$(...)`, unquoted `ssh host rm ...` and nested `ssh a "ssh b '...'"`.

**The fail-closed backstop.** The parser is a tripwire: shell can spell a delete in more ways than any parser follows. So `check-command` and the
hook ALSO look at the raw command text (after joining `\`-newlines), independent of the parser, and refuse when:
- a delete word (`rm`, `rmdir`, `shred`, `unlink`, `rimraf`, `truncate`, `-delete`, `--del*`, `--remove-files`, `--remove-source-files`, `rclone`, `rmtree`,
  `rmSync`, `unlinkSync` and the other python / node / ruby delete calls) appears ANYWHERE, even inside quotes, a heredoc or a here-string, AND a guarded
  root (`ai-models`, `/mnt`, ... or whatever is in the protected-paths file) or `ssh` appears anywhere. **That is all: the parser can only make this
  stricter, never exempt** (round 7 removed the "the parser found at least as many deletes" exception, which a multi-source `rsync --remove-source-files`
  or a script run twice could satisfy with one word). A real, safe delete next to `/mnt` or `ssh` is therefore refused too
  (`rm -rf build && ls /mnt/user`, `find . -name '*.pyc' -exec rm {} +; ls /mnt`, `ssh n5 docker rm x`, `docker compose rm`): run the delete on its own,
  or use the one approved route below. A word is text, and not counted, in exactly three shapes:
  inside the PATTERN argument of `grep`/`egrep`/`fgrep`/`rg`/`ag` (`rg 'rmSync|rmtree' dir`, `grep -e unlink dir`; not when the pattern holds `$(` or a
  backtick, and never when the command carries an option that RUNS a command: `rg --pre CMD`, `--pre-glob`, `--hostname-bin`, `ag --pager`; such a
  command is judged as a delete of the paths it searches), the `rm` of `git [-C D] rm --cached ...` (index only; a `-c` alias or config on that git
  disqualifies it, and `--cached` after `--` is a path), and the word `rclone` when its arguments only read or copy (`rclone sync /mnt/user/appdata remote:bk`,
  `rclone --config F copy ...`; `purge`, `move`, `--remove-source-files` and `--delete-*` with a local path still count; `:local:/mnt/x` and
  `:local,links:/mnt/x` ARE local paths, and a risky rclone whose remote-looking argument names a guarded root, such as `purge loc:/mnt/user/ai-models`
  for a `type = local` remote, is refused);
- the quotes do not balance (so the command cannot be read) and the text holds a delete word, `ssh`, a shell or an interpreter.

**The one approved route.** The hook lets exactly ONE bare command through although it holds a delete word and a guarded path:
`delete-guard rm --approved LIST PATH...` (also `python3 /path/to/delete_guard.py rm ...`, with optional `--host H` and `--json`). It must be the whole
command: no `;`, `&&`, `|`, `$(...)`, backtick, redirection, comment, variable assignment or any other option (`--allowed-signers`, `--protected`,
`--root`, ... are refused), and the script must be this very file (a copy elsewhere does not count). The CLI then checks every path against the signed
or root-owned list and the live bind sources, re-checks right before the delete, and deletes only if all pass. Anything else that names a delete word
next to a guarded path or `ssh` is refused, whatever the list says.

**Workarounds for the common false positives.**
- Containers: `docker compose -f FILE up -d --force-recreate` instead of `rm` then `up`; `docker --context n5 rm x` (the context, not `ssh`) or
  `docker rm x` on its own line with no `/mnt` path in it.
- Searching: plain `grep -r PATTERN DIR` or `rg PATTERN DIR` (also `grep -rl --include='*.py' rmtree DIR`, `rg -l -t py rmtree DIR`) from the repo;
  `git grep` from the repo cwd. A search behind `ssh`, `find -exec`, `xargs` or `sudo` is not a bare grep: pipe inside the quotes
  (`ssh n5 "cat f | grep unlink"`), or run the search locally.
- Deletes on another machine: `delete-guard --host n5 rm PATH`; a safe local delete next to `/mnt` or `ssh`: two tool calls.

**Accepted false positive.** A commit or PR message, a `grep`, an `echo` or a heredoc that names BOTH a delete word and a guarded path (or `ssh`) is
refused, e.g. `git commit -m "docs: rm -rf /mnt/user/ai-models is blocked"`. Rephrase it, or put the text in a file and pass `git commit -F msg.txt` /
`gh pr create --body-file body.md` (write the file with the editor tool, not with a heredoc that names both).

**Relative paths, `~`, variables.** The hook reads the payload's `cwd`. `env -C DIR` (also `-iC DIR`, `-vC DIR`, `-CDIR`), `env --chdir`, `sudo|doas -D DIR`
(also `-DDIR`), `systemd-run --working-directory` / `-p WorkingDirectory=`, and `nsenter --wd` run their command in DIR; a wrapper option that sets a
directory and cannot be read makes the directory unknown, so a relative target is refused. **No `cd` is trusted** (it may have failed, been in a subshell,
been `cd -`, or been followed by `;`, `||` or a newline): the payload `cwd` stays one candidate and every place a `cd`, `pushd` or `popd` earlier in the
command may have gone is another, and a relative target is judged in all of them; one guarded (or unknown) candidate refuses it. So after any `cd` in the
command, `rm -rf build` from a guarded cwd is refused even when the `cd` goes somewhere harmless (`cd /tmp/x && rm -rf build`). A later `cd` is not
looked ahead for (a delete in a loop body above its own `cd`). `rm -rf build`, `find . -delete` and `git rm` are otherwise judged as the absolute paths they are
(and refused if that directory is guarded or bind-mounted). `~`, `$HOME`,
`$TMPDIR` (or `${TMPDIR:-/tmp}`) and `$PWD` are this user's own (the hook runs as them). `for d in a b; do rm "$d"` and `x=/abs; rm $x` are
expanded. Any other `$VAR` in a delete target is refused; in an `mv` source it is skipped. With no `cwd` (the payload has none and no `--cwd`) a
relative delete is refused. `git rm` without `--cached` deletes tracked files and is judged like `rm`; `rclone` is read past its global flags and their values
(`--config FILE purge ...`), and a local guarded SOURCE that is only read (`sync SRC remote:`) is not a delete, but `move`, `moveto` and `--remove-source-files` delete it.

**Text is not a command.** Words are re-read as shell only for commands that run text: `sh|bash -c` (also `-lc`), `eval`, `ssh`, `su -c`, `xargs`,
`watch`, `docker exec`, a pipe into a shell, `sh <<< "..."`, `$(...)` and backticks, and heredoc bodies when a shell, `ssh` or an interpreter on that line
reads them. A command that only names a delete word as text passes (`echo rm`, `git rm --cached`, a commit message about `rm -rf build`) UNLESS it also
names a guarded path or `ssh` (see the backstop and its accepted false positive above).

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
  "hooks": [ { "type": "command", "timeout": 300,
               "command": "python3 /path/to/tools/delete-guard/delete_guard.py hook --approved /path/to/approved.tsv" } ] } ] } }
```

**Always set `"timeout"`.** Claude Code runs the command when a hook times out, so a slow check would be a bypass. The guard has its own
deadline (`DELETE_GUARD_DEADLINE` seconds, default 240, accepted range 1-299) after which it stops, prints `deadline ... exceeded` and exits 2
(blocks); keep the settings `timeout` longer than that deadline (300 above). Every probe (`docker inspect`, each ssh read) has a shorter timeout of its own.

**Where to install it.** Install the hook only on machines where Docker always runs: a stopped Docker daemon makes the guard refuse every
absolute or relative delete (`docker_unavailable`), which on a laptop with Docker Desktop closed blocks even `rm -rf build`. On other machines
use the CLI (`delete-guard rm`) and the signed list instead.

**Other machines' data roots.** Static mode only knows `/mnt`, `/srv` and the guarded names (see `protected-paths.example.txt`). The Unraid servers
(N5 and others) keeps its data under `/mnt`, so it is covered; any machine whose data lives elsewhere (`/volume1`, `/data`, `/opt/...`) is NOT, until you
add its roots to the protected-paths file (`--protected /path/to/protected-paths.txt`) or run the hook with `--host n5` (plus `--host-alias`) so
that machine's bind sources are read. Do one of the two before agents with the hook may `ssh` to it.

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
- Not seen (these destroy one file's content, not a directory tree): overwriting by redirect (`: > file`, `> file`, `cat /dev/null > file`), `cp /dev/null`,
  `install /dev/null`, `ln -sf` over a file, `tee file < /dev/null`, `sed -i d`, and rclone forms that write over a guarded file (`rclone copyto SRC FILE`,
  `rclone copy SRC GUARDED_DIR`, `rclone check A B --combined FILE`, `rclone cat`/`rcat` into one, `rclone rc ...`). A delete through a symlink made earlier in the same command
  (`ln -s /mnt/x l && rm -rf l/f`) is not followed: the symlink does not exist yet when the guard looks.
- Not seen yet (follow-ups): `ln -sfn` over a guarded directory, an
  `mv` whose source is an unresolvable `$VAR`, a delete in a script file or a `python script.py`, and a `docker exec` into a container that
  mounts a guarded directory when the command is not a delete verb.
- Static mode only knows `/mnt`, `/srv` and the guarded names. A remote path outside them (`ssh n5 rm -rf /opt/llama/models`) is not refused; run
  the guard with `--host n5` to have that machine's bind sources read, or add its data roots to the protected-paths file (see "Other machines' data roots").
- Redirections (`2>&1`, `> log`, `| tail`) and `# comments` after a command are ignored for target purposes, and a heredoc that only feeds
  `cat` (Claude Code's `git commit -m "$(cat <<'EOF' ... EOF)"`) is text; a heredoc fed to a shell, ssh or an interpreter is still scanned.
- A `$'...'` string with an escaped quote (`printf $'it\'s'; rm ...`) desynchronises the quote tracking; the backstop then refuses any command that holds
  a delete word, `ssh`, a shell or an interpreter (follow-up R4-4: read `$'...'` properly). A heredoc body is matched to a script that is written and run
  in the same command line by the file's base name (`cat <<EOF > x.sh`, then `bash x.sh`, `./x.sh`, `bash < x.sh`, `ssh h bash -s < x.sh`); a copy or a
  generated name is caught only by the backstop. A heredoc or here-string is read as a script only when its own command (or the next pipeline stage)
  reads stdin as one: a shell, `source` / `.` with `/dev/stdin`, `sudo -s`, `su`, ssh to a shell or with no command, an interpreter without `-c`.
- rclone remotes are resolved by its config, not by this guard: a `local`, `alias`, `union` or `crypt` remote that points at a guarded disk (`rclone purge
  models:b`, with no guarded word in the text) is judged as a remote. A `type = local` remote written with a guarded path in the command is refused.
- Obfuscation built only to defeat a checker (`os.system('r'+'m ...')`, `base64 -d | bash`, `printf 'r%sm ...' '' | sh`) is not seen: this is a tripwire for
  accidents. Follow-ups (not done): a decoy literal that is not run, `compose --entrypoint`, `env -S`, `flock -c` as parsed deletes (the backstop covers
  them), and one batched ssh read per command instead of one per target.
- Docker installed but not running (Docker Desktop stopped) refuses every absolute delete (`docker_unavailable`): the guard cannot tell what
  would be mounted when it starts. Start Docker, or do not install the hook on a machine where that is not wanted.
- When the hook runs as root (an Unraid ssh session), a root-owned approval list proves nothing: pass `--allowed-signers`.
- Put `README.PROTECTED` files on data that must survive (needs a write on the host, so it is a per-change decision).
- Tests: `python3 tools/delete-guard/test_delete_guard.py` (includes the exact 2026-12-11 command, static and with probes).
