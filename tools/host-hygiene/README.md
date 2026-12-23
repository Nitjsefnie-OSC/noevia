# host-hygiene

Keeps private network details out of this public repository. One dependency-free Python script
(`scan.py`, Python 3 standard library only) runs in three places: the `pre-commit` hook, the
`pre-push` hook and CI. It looks at the lines a change **adds**, at new file names, at pushed
ref names and tag messages, and at commit messages. Removing a bad line is always allowed, but
a commit that added and later removed it is still blocked, because history is public.

## What it blocks

| rule id | blocks |
| --- | --- |
| `private-ipv4` | RFC1918 private IPv4 addresses, also zero-padded and IPv4-mapped IPv6 forms |
| `cgnat-tailnet` | the carrier-grade NAT / tailnet IPv4 range (the 100.64 block, /10) |
| `link-local-ula` | IPv4 link-local, IPv6 link-local and IPv6 unique-local addresses |
| `local-hostname` | names ending in `.local`, `.lan`, `.home`, `.internal`, `.home.arpa`, `.ts.net` |
| `home-path` | home directories of a real user (`/home/<name>/`, `/Users/<name>/`, `C:\Users\<name>\`) |
| `denylist` | any name in the **private denylist** (below) |
| `bad-allow-marker` | an allow marker with no reason, an unknown rule id, or one that tries to allow `denylist` |

Only generic stand-ins pass as a user name (`<user>`, `$USER`, `user`, `username`, `you`,
`runner`, `root`, `example`, `ubuntu`, `www-data`, `shared`). Documentation ranges and loopback
pass. Every file type is scanned, including lock files, source maps and binary content; very long
lines are scanned in chunks; a file that cannot be inspected is an error, never a pass.
Out of scope: single-number address forms (a whole address as one decimal, hex or octal integer) and
short dotted forms such as three-part addresses (version strings look the same). The marker check is
a single-line lexer: a waiver-shaped comment inside a multi-line string or template literal is not
recognised as a string, so keep waivers reviewable in the diff. `--tree` reads the HEAD commit's
blobs, not the work tree.

New file names are checked (added, copied or renamed files, empty ones included), not every edit
to an old path. Known false positives are release strings such as `v1.2.3.4` with a private first
octet and code that looks like a host (`config` plus a `.local` suffix); use a marker with a reason.

Findings and locations are **masked** (`file:line: rule: ***.lan`, and a file name that contains a
match is masked too), because CI logs of a public repository are public. `--reveal` shows full
matches but only locally, never for a denylist match, and is refused when `CI` or
`GITHUB_ACTIONS` is set. Errors never echo input or a traceback.

## Install the hooks (once per clone)

    sh tools/host-hygiene/install-hook.sh

It copies the scanner next to the hooks (so an older branch cannot make the hook pass), puts its
block at the **top** of an existing hook (a later `exit 0` cannot skip it), saves and replays the
ref lines for pre-push, and is idempotent. A missing scanner fails the hook. Re-run the script to
update the scanner copy. Do not use `git commit --no-verify`: the pre-push hook and CI scan the
same lines again. Commit messages are checked at pre-push and in CI (not at pre-commit).

Pre-push asks the address you push to which branches it has now (`git ls-remote`) and leaves out only commits those
branches already hold. Local tracking refs don't count. If the address doesn't answer, nothing is left out. If main
moved on since your last fetch, its lines may be reported: run `git fetch` and push again.

## The private denylist

The specific machine names of the owner's own network live in a file **outside every repo**:
`~/.config/noevia/private-hosts.txt` (one name per line of plain printable ASCII, at least 3 characters, `#` comments, matched
case-insensitively as whole words). Nothing in this repo contains those names, not even tests.
Lookup order: `--denylist-file`, `$HOST_DENYLIST_FILE`, the default path above, then the
`HOST_DENYLIST` environment variable (newline separated). An explicitly configured file that is
missing, or any file or variable with no usable entries, is an error. A local run with no
denylist at all prints a warning and applies the generic rules; set `HOST_HYGIENE_REQUIRE=1` in
your shell (or pass `--require-denylist`) to make that an error too. CI always requires it.
To rotate: edit the file on each machine and update the repository secret `HOST_DENYLIST`.
The `denylist` rule can never be allow-listed.

## CI (pull requests and pushes)

The workflow triggers on `pull_request` and `push` only, never `pull_request_target`. For a pull
request the scanner is read out of the git object database at the **base** commit (not from a
directory of the work tree), so the change under review cannot swap out the code that receives
the denylist; the change itself is only read as data. The first pull request that introduces the
scanner has no base copy: it runs its own copy with generic rules only and says so in a warning.
The secret is written to a mode-600 temp file, every name in it is masked in log output, nothing
is echoed, and the file is removed at the end. **No secret means the check fails** with a clear
message. That includes pull requests from forks, which cannot read secrets: a maintainer pushes
the reviewed branch to this repository so the check can run with the secret. A push to main whose
previous tip cannot be verified (force push) also fails instead of passing. Unit tests run in a
separate job that never sees the secret.

Accepted property: anyone with write access to this repository can already read repository
secrets through a workflow on their own branch (that is how GitHub secrets work). The guard
protects the denylist from outsiders and forks and keeps the scanner from being swapped inside
a pull request; it is not a defence against a malicious collaborator with write access. To add
a human gate, put the secret in a protected environment with required reviewers.

## Allowing a documented fixture

Prefer an inline comment marker on the same line, with a rule id and a reason (both required):

    ip = "192.168.1.10"  # host-hygiene: allow private-ipv4 -- fixture for the parser test

`allow-next-line` covers the next line. Comment leaders `#`, `//`, `/*`, `<!--`, `--`, `;`, `%` and
`{#` work; the same text inside a string is **not** a waiver. A marker for one rule never allows
another. For files that cannot carry comments (json, lock files) add
`path-glob rule-id reason` to `tools/host-hygiene/allowlist.txt`; the glob must start with a
directory prefix (`fixtures/*.json`, not `*.json`), and a line without a reason makes the scanner
exit with an error. The policy is read per scanned commit (the index for the pre-commit hook), so a
waiver added in a later commit does not excuse an earlier one, and every marker and allowlist line is visible in the diff, so a reviewer
decides each exception.

## Modes

    python3 tools/host-hygiene/scan.py --staged            # what the pre-commit hook runs
    python3 tools/host-hygiene/scan.py --push <remote> --push-url <url>   # pre-push: reads ref lines on stdin
    python3 tools/host-hygiene/scan.py --diff A..B         # every commit and message in a range
    python3 tools/host-hygiene/scan.py --tree              # every tracked file and path
    python3 tools/host-hygiene/scan.py --history           # report: every line ever added

Exit codes: 0 clean, 1 findings, 2 configuration or cannot-inspect error. Run the tests with
`python3 tools/host-hygiene/test_scan.py`.
