#!/usr/bin/env python3
"""host-hygiene: keep private network details out of public repositories.

Standard library only. Blocks, in the lines a change ADDS (and in new paths, ref names,
commit messages and commit metadata):

  private-ipv4     RFC1918 addresses (also zero-padded and IPv4-mapped IPv6 forms)
  cgnat-tailnet    the carrier-grade NAT / tailnet range
  link-local-ula   IPv4 link-local and IPv6 link-local / unique-local addresses
  local-hostname   names ending in .local .lan .home .internal .home.arpa .ts.net
  home-path        home directories of a real user (unix, mac, windows)
  denylist         every name in a PRIVATE denylist file kept outside the repo

Modes: --staged (pre-commit), --push [REMOTE] (pre-push, ref lines on stdin),
--diff A..B (every commit in the range, for CI), --tree, --history (report only).
Exit codes: 0 clean, 1 findings, 2 usage / configuration / cannot-inspect error.
Output never shows a full match: matches and locations are masked unless --reveal (local only).
Single-number address forms (decimal, hex or octal integers) are out of scope.
"""
import argparse
import fnmatch
import ipaddress
import os
import re
import subprocess
import sys
import threading

RULES = (
    "private-ipv4",
    "cgnat-tailnet",
    "link-local-ula",
    "local-hostname",
    "home-path",
    "denylist",
    "bad-allow-marker",
)
# These can never be waived: a real host name must not live in a public repo at all.
NOT_ALLOWABLE = {"denylist", "bad-allow-marker"}
ALLOWABLE = [r for r in RULES if r not in NOT_ALLOWABLE]

DEFAULT_DENYLIST = "~/.config/noevia/private-hosts.txt"
ALLOWLIST_PATH = "tools/host-hygiene/allowlist.txt"
CHUNK = 20_000
OVERLAP = 512
MAX_TREE_FILE = 256 * 1024 * 1024
GIT_TIMEOUT = 300
LS_REMOTE_TIMEOUT = 60

# History is a report, not a gate: huge media would only cost time there.
HISTORY_SKIP_GLOBS = (
    "*.png", "*.jpg", "*.jpeg", "*.gif", "*.ico", "*.webp", "*.pdf", "*.zip", "*.gz",
    "*.tgz", "*.woff", "*.woff2", "*.ttf", "*.wasm", "*.onnx", "*.gguf", "*.bin",
    "*.safetensors", "*.mp3", "*.mp4", "*.wav", "*.parquet", "*.sqlite",
)

IPV4 = re.compile(r"(?<![0-9])(?<![0-9]\.)(\d{1,4}(?:\.\d{1,4}){3})(?![0-9])(?!\.[0-9])")
IPV6 = re.compile(
    r"(?<![\w:.])((?:[0-9A-Fa-f]{0,4}:){2,7}[0-9A-Fa-f]{0,4}(?:\.\d{1,3}){0,3})(?![\w:])"
)
HOST = re.compile(
    r"(?<![\w.-])((?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+"
    r"(?:local|lan|home|internal|home\.arpa|ts\.net))(?![\w-])(?!\.\w)",
    re.I,
)
_USER = r"([A-Za-z0-9_.][^/\\\s\"'`<>${}:;,)\]*]*)"
_END = r"(?=[/\\\s\"'`,;:)\]}]|$)"
HOMEP = re.compile(
    r"(?<![\w.-])/home/" + _USER + _END
    + r"|(?<![\w.-])/Users/" + _USER + _END
    + r"|(?<![\w])[A-Za-z]:[\\/]+[Uu][Ss][Ee][Rr][Ss][\\/]+" + _USER + _END
)
# generic stand-ins only; any real account name needs an explicit, reasoned waiver
PLACEHOLDER_USERS = {
    "user", "username", "you", "yourname", "your-user", "your_user",
    "runner", "ubuntu", "root", "example", "www-data", "shared",
}

def outside_string(text, pos):
    """True if position pos is not inside a quoted string (single-line lexer)."""
    quote = None
    i = 0
    while i < pos:
        ch = text[i]
        if quote:
            if ch == "\\":
                i += 1
            elif ch == quote:
                quote = None
        elif ch in "\"'`":
            if ch == "'" and i > 0 and text[i - 1].isalnum():
                pass  # an apostrophe inside a word, not a string
            else:
                quote = ch
        i += 1
    return quote is None


MARKER = re.compile(
    r"(?:^|[\s(])(?P<lead>#|//|/\*|<!--|--|;|%|\{#)\s*host-hygiene:\s*(allow-next-line|allow)\b(.*)$"
)
MARKER_BODY = re.compile(
    r"^\s+([a-z][a-z0-9-]*(?:\s*,\s*[a-z][a-z0-9-]*)*)\s+--\s+(\S.{2,}?)"
    r"\s*(?:-->|\*/|#\}|\}\})?\s*$"
)

_PRIV4 = ("private-ipv4", ((10, 0, 8), (172, 16, 12), (192, 168, 16)))
_CGNAT = ("cgnat-tailnet", ((100, 64, 10),))
_LL4 = ("link-local-ula", ((169, 254, 16),))


def ci_env():
    return bool(os.environ.get("GITHUB_ACTIONS") or os.environ.get("CI"))


def die(msg):
    sys.stderr.write("host-hygiene: ERROR %s\n" % msg)
    sys.exit(2)


def mask(rule, tok):
    if rule == "denylist":
        return "***"
    if rule in ("private-ipv4", "cgnat-tailnet"):
        return tok.split(".")[0] + ".***"
    if rule == "link-local-ula":
        return tok[:4] + "***"
    if rule == "local-hostname":
        host = tok.lower()
        for suf in (".home.arpa", ".ts.net", ".local", ".lan", ".home", ".internal"):
            if host.endswith(suf):
                return "***" + suf
        return "***"
    if rule == "home-path":
        return "/***/"
    return "***"


def _classify_octets(octs):
    try:
        ip = ipaddress.IPv4Address(".".join(str(o) for o in octs))
    except ValueError:
        return None
    for rule, nets in (_PRIV4, _CGNAT, _LL4):
        for a, b, plen in nets:
            if ip in ipaddress.IPv4Network("%d.%d.0.0/%d" % (a, b, plen)):
                return rule
    return None


def classify_ipv4(text):
    parts = text.split(".")
    if len(parts) != 4:
        return None
    try:
        dec = [int(p, 10) for p in parts]
    except ValueError:
        return None
    found = _classify_octets(dec) if all(o <= 255 for o in dec) else None
    if found:
        return found
    if any(len(p) > 1 and p.startswith("0") for p in parts):
        try:
            octal = [int(p, 8) for p in parts]
        except ValueError:
            return None
        if all(o <= 255 for o in octal):
            return _classify_octets(octal)
    return None


def classify_ipv6(tok):
    try:
        v6 = ipaddress.IPv6Address(tok)
    except ValueError:
        return None
    if v6.ipv4_mapped is not None:
        return classify_ipv4(str(v6.ipv4_mapped))
    for head, plen in ((0xfc00, 7), (0xfe80, 10)):  # built at run time: no literal in this file
        if v6 in ipaddress.IPv6Network("%x::/%d" % (head, plen)):
            return "link-local-ula"
    return None


def load_denylist(explicit, require):
    """Return a compiled regex or None. Explicitly configured sources fail closed."""
    names = None
    cands = []
    if explicit:
        cands.append((explicit, True))
    if os.environ.get("HOST_DENYLIST_FILE"):
        cands.append((os.environ["HOST_DENYLIST_FILE"], True))
    cands.append((DEFAULT_DENYLIST, False))
    for path, must in cands:
        p = os.path.expanduser(path)
        if os.path.isfile(p):
            try:
                with open(p, encoding="utf-8") as fh:
                    lines = fh.read().splitlines()
            except (OSError, UnicodeDecodeError):
                die("cannot read the private denylist file")
            names = [s.strip() for s in lines if s.strip() and not s.strip().startswith("#")]
            if not names:
                die("the private denylist file has no usable entries")
            break
        if must:
            die("the configured private denylist file does not exist")
    if names is None and os.environ.get("HOST_DENYLIST", "").strip():
        names = [s.strip() for s in os.environ["HOST_DENYLIST"].splitlines()
                 if s.strip() and not s.strip().startswith("#")]
        if not names:
            die("the private denylist secret has no usable entries")
    if names is None:
        if require:
            die("a private denylist is required but not available (set the HOST_DENYLIST secret)")
        sys.stderr.write("host-hygiene: WARNING no private denylist found; generic rules only\n")
        return None
    for n in names:
        if len(n) < 3 or not re.fullmatch(r"[\x21-\x7e]+", n):
            die("the private denylist has an entry that is too short or not plain printable ASCII")
    names.sort(key=len, reverse=True)
    return re.compile(
        r"(?<![A-Za-z0-9_])(?:%s)(?![A-Za-z0-9_])" % "|".join(re.escape(n) for n in names),
        re.I,
    )


def parse_allowlist(text):
    entries = []
    for n, raw in enumerate(text.splitlines(), 1):
        s = raw.strip()
        if not s or s.startswith("#"):
            continue
        parts = s.split(None, 2)
        if len(parts) < 3 or not parts[2].strip():
            die("allowlist line %d needs 'path-glob rule-id reason'" % n)
        glob, rule = parts[0], parts[1]
        if rule not in ALLOWABLE:
            die("allowlist line %d: this rule cannot be allowlisted" % n)
        m = re.search(r"[*?\[]", glob)
        prefix = glob[: m.start()] if m else glob
        if m and (len(prefix) < 4 or "/" not in prefix):
            die("allowlist line %d: a wildcard glob must start with a directory prefix" % n)
        entries.append((glob, rule))
    return entries


def _kill_group(proc):
    try:
        os.killpg(proc.pid, 9)
    except (ProcessLookupError, PermissionError, OSError):
        try:
            proc.kill()
        except OSError:
            pass


def run_bounded(cmd, timeout):
    """Run cmd with a hard deadline over the whole process group; return (rc, stdout bytes)."""
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                            start_new_session=True)
    try:
        out, _ = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        _kill_group(proc)
        try:
            proc.communicate(timeout=5)
        except Exception:
            pass
        die("git timed out")
    return proc.returncode, out


class Git:
    def __init__(self, root):
        self.root = root

    def _cmd(self, args):
        return ["git", "-C", self.root, "-c", "core.quotePath=false", *args]

    def run(self, *args, timeout=GIT_TIMEOUT, check=True):
        rc, out = run_bounded(self._cmd(args), timeout)
        if check and rc != 0:
            die("git command failed")
        return type("R", (), {"returncode": rc, "stdout": out})()

    def text(self, *args, **kw):
        return self.run(*args, **kw).stdout.decode("utf-8", errors="replace")

    def show(self, spec):
        r = self.run("show", spec, check=False)
        return r.stdout.decode("utf-8", errors="replace") if r.returncode == 0 else None

    def stream(self, args, timeout=GIT_TIMEOUT):
        proc = subprocess.Popen(self._cmd(args), stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, start_new_session=True)
        state = {"timed_out": False}

        def _kill():
            state["timed_out"] = True
            _kill_group(proc)

        timer = threading.Timer(timeout, _kill)
        timer.start()
        try:
            for raw in proc.stdout:
                yield raw
            proc.wait()
        finally:
            timer.cancel()
            _kill_group(proc)  # also when the leader already exited but a child holds the pipe
            try:
                proc.stdout.close()
            except OSError:
                pass
        if state["timed_out"]:
            die("git timed out")
        if proc.returncode != 0:
            die("git command failed")


class Scanner:
    def __init__(self, deny_rx, allow_entries):
        self.deny = deny_rx
        self.allow = allow_entries

    def file_allowed(self, path, rule):
        return any(r == rule and fnmatch.fnmatch(path, g) for g, r in self.allow)

    def hits(self, line):
        out = []
        covered = []
        for m in IPV6.finditer(line):
            rule = classify_ipv6(m.group(1))
            covered.append(m.span(1))
            if rule:
                out.append((rule, m.group(1)))
        for m in IPV4.finditer(line):
            s, e = m.span(1)
            if any(a <= s and e <= b for a, b in covered):
                continue
            rule = classify_ipv4(m.group(1))
            if rule:
                out.append((rule, m.group(1)))
        for m in HOST.finditer(line):
            tok = m.group(1)
            if not tok.lower().endswith((".ts.net", ".home.arpa")):
                if line[m.end():m.end() + 1] == "(":
                    continue
            out.append(("local-hostname", tok))
        for m in HOMEP.finditer(line):
            user = next(g for g in m.groups() if g is not None)
            if user in (".", "..") or user.lower() in PLACEHOLDER_USERS or user.startswith(("<", "$", "{", "%")):
                continue
            out.append(("home-path", user))
        if self.deny is not None:
            for m in self.deny.finditer(line):
                out.append(("denylist", m.group(0)))
        return out

    def redact(self, text):
        """Mask every match inside free text (paths, ref names) for safe printing."""
        found = sorted(self.hits(text), key=lambda h: -len(h[1]))
        for rule, tok in found:
            text = re.sub(re.escape(tok), lambda _m, r=rule, t=tok: mask(r, t), text, flags=re.I)
        return text

    def scan_line(self, path, text, prev_marker, check=True):
        """Return (findings, marker_for_next_line). A finding is (rule, token).
        With check=False (a context line) only the marker state is updated."""
        chunks = [text]
        if len(text) > CHUNK:
            chunks = [text[i:i + CHUNK + OVERLAP] for i in range(0, len(text), CHUNK)]
        allowed = set()
        next_marker = None
        bad = False
        m = MARKER.search(text)
        if m and not outside_string(text, m.start("lead")):
            m = None
        if m:
            body = MARKER_BODY.match(m.group(3))
            rules = []
            if body:
                rules = [r.strip() for r in body.group(1).split(",")]
                bad = any(r not in ALLOWABLE for r in rules)
            else:
                bad = True
            if not bad:
                if m.group(2) == "allow":
                    allowed |= set(rules)
                else:
                    next_marker = set(rules)
        if not check:
            return [], next_marker
        if prev_marker:
            allowed |= prev_marker
        res = []
        seen = set()
        for chunk in chunks:
            for rule, tok in self.hits(chunk):
                if (rule, tok) in seen:
                    continue
                seen.add((rule, tok))
                if rule in allowed or self.file_allowed(path, rule):
                    continue
                res.append((rule, tok))
        if bad:
            res.append(("bad-allow-marker", "marker"))
        return res, next_marker


def repo_root(start):
    try:
        rc, out = run_bounded(["git", "-C", start, "rev-parse", "--show-toplevel"], 30)
    except OSError:
        die("git is not available")
    if rc != 0:
        die("not inside a git repository")
    return out.decode("utf-8", errors="replace").strip()


_UNQ = re.compile(r'\\(?:([0-7]{3})|(.))')
_ESC = {"n": b"\n", "t": b"\t", '"': b'"', "\\": b"\\", "a": b"\a", "b": b"\b",
        "f": b"\f", "r": b"\r", "v": b"\v"}


def unquote_path(p):
    p = p.rstrip("\t")
    if len(p) >= 2 and p.startswith('"') and p.endswith('"'):
        body = p[1:-1]
        buf = bytearray()
        i = 0
        while i < len(body):
            ch = body[i]
            if ch == "\\":
                m = _UNQ.match(body, i)
                if m:
                    buf += bytes([int(m.group(1), 8)]) if m.group(1) else _ESC.get(m.group(2), m.group(2).encode())
                    i = m.end()
                    continue
            buf += ch.encode("utf-8")
            i += 1
        return buf.decode("utf-8", errors="replace")
    return p


def strip_prefix(p):
    return p[2:] if p.startswith(("a/", "b/")) else p


def iter_diff(stream):
    """Yield events from a unified/combined diff stream (git diff or git log -p).

    ("commit", sha)                   commit header from --format=commit:%H
    ("line", path, lineno, text, is_added)   result-side line (context or added)
    A combined (merge) diff counts a line as added only if it is new relative to ALL parents.
    """
    path = None
    lineno = 0
    nparents = 1
    in_header = False
    for raw in stream:
        line = raw.decode("utf-8", errors="replace").rstrip("\n").rstrip("\r")
        if line.startswith("commit:"):
            path = None
            yield ("commit", line[7:])
            continue
        if line.startswith("diff --git ") or line.startswith("diff --cc ") or line.startswith("diff --combined "):
            path = None
            in_header = True
            continue
        if in_header:
            if line.startswith("+++ "):
                p = line[4:]
                path = None if p.strip() == "/dev/null" else strip_prefix(unquote_path(p))
            elif line.startswith("@@"):
                in_header = False
            else:
                continue
        if line.startswith("@@"):
            nparents = len(line) - len(line.lstrip("@")) - 1
            m = re.match(r"@+ (?:-\d+(?:,\d+)? )+\+(\d+)", line)
            lineno = int(m.group(1)) if m else 0
            continue
        if path is None or in_header or len(line) < nparents:
            continue
        prefix, text = line[:nparents], line[nparents:]
        if "-" in prefix or prefix.startswith("\\"):
            continue
        yield ("line", path, lineno, text, set(prefix) == {"+"})
        lineno += 1


def printable(text):
    return "".join(c if (c.isprintable() and c not in "\r\n") else "\\x%02x" % (ord(c) & 0xff) for c in text)


class Report:
    def __init__(self, reveal, scanner):
        self.reveal = reveal
        self.scanner = scanner
        self.counts = {}
        self.items = []

    def add(self, where, rule, tok, commit=None):
        self.counts[rule] = self.counts.get(rule, 0) + 1
        shown = mask(rule, tok)
        if self.scanner.deny is not None and self.scanner.deny.search(tok):
            shown = "***"
        elif self.reveal and rule != "denylist":
            deny = self.scanner.deny
            if deny is None or not deny.search(tok):
                shown = tok
        self.items.append((printable(self.scanner.redact(where)), rule, shown, commit[:8] if commit else commit))

    def total(self):
        return sum(self.counts.values())

    def print(self, with_commit=False):
        for where, rule, shown, commit in self.items:
            extra = " [%s]" % commit if (with_commit and commit) else ""
            print("%s: %s: %s%s" % (where, rule, shown, extra))
        if self.counts:
            summary = ", ".join("%s=%d" % (k, self.counts[k]) for k in sorted(self.counts))
            sys.stderr.write("host-hygiene: %d finding(s): %s\n" % (self.total(), summary))


def consume(scanner, events, report, skip_globs=(), first_seen=None, policy_for=None):
    commit = None
    marks = {}
    for ev in events:
        kind = ev[0]
        if kind == "commit":
            commit = ev[1]
            marks = {}
            if policy_for is not None:
                scanner.allow = policy_for(commit)
            continue
        _, path, lineno, text, added = ev
        if skip_globs and any(fnmatch.fnmatch(os.path.basename(path), g) for g in skip_globs):
            continue
        pm = marks.get(path)
        pm = pm[1] if pm and pm[0] == lineno - 1 else None
        found, nm = scanner.scan_line(path, text, pm, check=added)
        marks[path] = (lineno, nm)
        for rule, tok in found:
            if first_seen is not None:
                first_seen[(rule, path, lineno, tok)] = commit
            else:
                report.add("%s:%d" % (path, lineno), rule, tok, commit)


def _names(git, *args):
    out = git.run("diff-tree", "-z", "-r", "--name-only", "--no-commit-id", "--diff-filter=ACR", *args).stdout
    return {t for t in out.decode("utf-8", errors="replace").split("\0") if t}


def commit_new_paths(git, sha):
    """Paths a commit introduces (added, copied, renamed); for a merge: new relative to EVERY parent."""
    parents = git.text("rev-list", "--parents", "-n", "1", sha).split()[1:]
    if not parents:
        return _names(git, "--root", sha)
    sets = [_names(git, par, sha) for par in parents]
    return set.intersection(*sets)


def scan_new_paths(git, scanner, report, args, first_seen=None, staged=False, per_commit=True):
    """Names of new files, from NUL-delimited metadata (empty files included)."""
    tokens = []
    if staged:
        out = git.run("diff", "--cached", "--name-only", "-z", "--diff-filter=ACR").stdout
        tokens = [(None, t) for t in out.decode("utf-8", errors="replace").split("\0") if t]
    elif per_commit:
        for sha in git.text("rev-list", "--reverse", *args).split():
            for path in sorted(commit_new_paths(git, sha)):
                tokens.append((sha, path))
    else:  # history report: one pass over all refs (a path that starts with a control byte may be mis-split)
        out = git.run("log", "--no-merges", "-z", "--name-only", "--diff-filter=ACR",
                      "--format=%x01%H", *args).stdout.decode("utf-8", errors="replace")
        commit = None
        for t in out.split("\0"):
            t = t.strip("\n")
            if not t:
                continue
            if t.startswith("\x01"):
                commit, _, rest = t[1:].partition("\n")
                if rest:
                    tokens.append((commit, rest))
                continue
            tokens.append((commit, t))
    for commit, path in tokens:
        for rule, tok in scanner.hits(path):
            if scanner.file_allowed(path, rule):
                continue
            if first_seen is not None:
                first_seen[(rule, path, 0, tok)] = commit
            else:
                report.add("%s:path" % path, rule, tok, commit)


def scan_commit_metadata(git, scanner, report, log_args):
    """Check author and committer name/email for every commit in the range."""
    out = git.run(
        "log", "-z", "--format=%H%x1f%an%x1f%ae%x1f%cn%x1f%ce", *log_args
    ).stdout.decode("utf-8", errors="replace")
    for entry in out.split("\0"):
        entry = entry.strip("\n")
        if not entry:
            continue
        parts = entry.split("\x1f")
        if len(parts) != 5:
            die("cannot parse commit metadata")
        sha, an, ae, cn, ce = parts
        for label, value in (
            ("author-name", an),
            ("author-email", ae),
            ("committer-name", cn),
            ("committer-email", ce),
        ):
            for rule, tok in scanner.hits(value):
                report.add("commit %s %s" % (sha, label), rule, tok)


def scan_messages(git, scanner, report, log_args):
    out = git.run("log", "-z", "--format=%H%n%B", *log_args).stdout.decode("utf-8", errors="replace")
    for entry in out.split("\0"):
        entry = entry.strip("\n")
        if not entry:
            continue
        sha, _, body = entry.partition("\n")
        for i, line in enumerate(body.splitlines(), 1):
            found, _ = scanner.scan_line("commit-message", line, None)
            for rule, tok in found:
                report.add("commit %s message:%d" % (sha, i), rule, tok)


DIFF_FLAGS = ["--unified=1", "--no-color", "--no-ext-diff", "--no-textconv", "--text"]


def load_policy(git, rev):
    """Reviewed exception policy comes from the snapshot being scanned."""
    if rev == "INDEX":
        text = git.show(":" + ALLOWLIST_PATH)
    elif rev == "WORKTREE":
        p = os.path.join(git.root, ALLOWLIST_PATH)
        text = None
        if os.path.isfile(p):
            with open(p, encoding="utf-8") as fh:
                text = fh.read()
    else:
        text = git.show("%s:%s" % (rev, ALLOWLIST_PATH))
    return parse_allowlist(text) if text else []


def range_scan(git, deny, rng, reveal):
    """Scan every commit of a range with the policy that commit itself carries."""
    scanner = Scanner(deny, [])
    report = Report(reveal, scanner)
    cache = {}

    def policy_for(sha):
        if sha not in cache:
            cache[sha] = load_policy(git, sha)
        return cache[sha]

    consume(scanner, iter_diff(git.stream(
        ["log", "-p", "--cc", "--format=commit:%H", *DIFF_FLAGS, *rng])), report, policy_for=policy_for)
    scanner.allow = []
    scan_new_paths(git, scanner, report, rng)
    scan_messages(git, scanner, report, rng)
    scan_commit_metadata(git, scanner, report, rng)
    return report, scanner


def iter_head_blobs(git, timeout=GIT_TIMEOUT):
    """Yield (path, bytes) for every file and symlink of the HEAD tree, via one cat-file --batch."""
    listing = git.run("ls-tree", "-r", "-z", "HEAD").stdout.decode("utf-8", errors="replace")
    entries = []
    for rec in listing.split("\0"):
        if not rec:
            continue
        meta, _, path = rec.partition("\t")
        mode, kind, sha = meta.split()[:3]
        if kind == "blob" and mode != "160000":
            entries.append((path, sha))
    proc = subprocess.Popen(git._cmd(["cat-file", "--batch"]), stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, start_new_session=True)
    state = {"timed_out": False}

    def _kill():
        state["timed_out"] = True
        _kill_group(proc)

    timer = threading.Timer(timeout, _kill)
    timer.start()

    def _feed():
        try:
            for _path, sha in entries:
                proc.stdin.write((sha + "\n").encode())
            proc.stdin.close()
        except OSError:
            pass

    threading.Thread(target=_feed, daemon=True).start()
    try:
        for path, sha in entries:
            header = proc.stdout.readline().split()
            if len(header) != 3 or header[1] != b"blob":
                die("cannot read a tracked file")
            size = int(header[2])
            if size > MAX_TREE_FILE:
                die("a tracked file is too large to inspect")
            data = proc.stdout.read(size)
            proc.stdout.read(1)
            if len(data) != size:
                die("cannot read a tracked file")
            yield path, data
    finally:
        timer.cancel()
        _kill_group(proc)
        try:
            proc.stdout.close()
        except OSError:
            pass
    if state["timed_out"]:
        die("git timed out")


def valid_sha(s):
    return bool(re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", s))


def merge_reports(reports):
    first = reports[0]
    for r in reports[1:]:
        for k, v in r.counts.items():
            first.counts[k] = first.counts.get(k, 0) + v
        first.items.extend(r.items)
    return first


def on_remote_now(git, url):
    """(commits, unknown): the branch tips the push address reports right now that this clone has too, and how many it
    does not have. Local tracking refs are no proof: they can be left over, or describe another address."""
    if not url:
        return [], 0
    r = git.run("ls-remote", "--heads", "--", url, timeout=LS_REMOTE_TIMEOUT, check=False)
    if r.returncode != 0:
        sys.stderr.write("host-hygiene: the remote did not say what it has; nothing is left out\n")
        return [], 0
    tips = sorted({line.split()[0] for line in r.stdout.decode("utf-8", errors="replace").splitlines() if line.strip()})
    if not all(valid_sha(t) for t in tips):
        die("cannot read the remote's branches")
    known = [t for t in tips if git.run("cat-file", "-e", t + "^{commit}", check=False).returncode == 0]
    return known, len(tips) - len(known)


def main(argv=None):
    ap = argparse.ArgumentParser(description="Block private network details in public repos")
    g = ap.add_mutually_exclusive_group(required=True)
    g.add_argument("--staged", action="store_true", help="added lines of the index (pre-commit)")
    g.add_argument("--push", nargs="?", const="", metavar="REMOTE", help="pre-push: ref lines on stdin")
    ap.add_argument("--push-url", default="", metavar="URL",
                    help="with --push: the address pushed to; commits it already has are left out")
    g.add_argument("--diff", metavar="A..B", help="every commit in the range (CI)")
    g.add_argument("--tree", action="store_true", help="every tracked file")
    g.add_argument("--history", action="store_true", help="report: every line ever added, all refs")
    ap.add_argument("-C", dest="start", default=".", help="repository path")
    ap.add_argument("--denylist-file", help="private denylist file (default %s)" % DEFAULT_DENYLIST)
    ap.add_argument("--require-denylist", action="store_true", help="fail if no private denylist")
    ap.add_argument("--reveal", action="store_true", help="show full matches (refused in CI)")
    ap.add_argument("--timeout", type=int, default=900, help="history git timeout in seconds")
    a = ap.parse_args(argv)

    if a.reveal and ci_env():
        die("--reveal is refused in CI (logs are public)")
    require = a.require_denylist or os.environ.get("HOST_HYGIENE_REQUIRE") == "1"
    root = repo_root(a.start)
    git = Git(root)
    deny = load_denylist(a.denylist_file, require)
    report = None
    scanner = None

    if a.staged:
        scanner = Scanner(deny, load_policy(git, "INDEX"))
        report = Report(a.reveal, scanner)
        consume(scanner, iter_diff(git.stream(["diff", "--cached", *DIFF_FLAGS, "--diff-filter=ACMRT"])), report)
        scan_new_paths(git, scanner, report, [], staged=True)
    elif a.diff:
        if "..." in a.diff or ".." not in a.diff:
            die("--diff needs A..B")
        report, scanner = range_scan(git, deny, [a.diff], a.reveal)
    elif a.push is not None:
        reports = []
        n = 0
        published = None
        for raw in sys.stdin:
            parts = raw.split()
            if not parts:
                continue
            if len(parts) != 4 or not valid_sha(parts[1]) or not valid_sha(parts[3]):
                die("malformed pre-push input")
            lref, lsha, rref, rsha = parts
            zero = "0" * len(lsha)
            if lsha == zero:
                continue
            n += 1
            kind = git.text("cat-file", "-t", lsha).strip()
            tag_messages = []
            depth = 0
            while kind == "tag":
                depth += 1
                if depth > 10:
                    die("too many nested tag objects")
                body = git.text("cat-file", "tag", lsha)
                tag_messages.append(body)
                target = re.match(r"object ([0-9a-f]{40,64})\n", body)
                if not target:
                    die("cannot read a tag object")
                lsha = target.group(1)
                kind = git.text("cat-file", "-t", lsha).strip()
            if kind != "commit":
                die("cannot inspect a pushed %s object" % kind)
            # Only what this push adds is looked at: a branch that merged main brings commits the remote already has.
            if published is None:
                published, unknown = on_remote_now(git, a.push_url)
            rng = [lsha if rsha == zero else "%s..%s" % (rsha, lsha)] + (["--not", *published] if published else [])
            rep, scn = range_scan(git, deny, rng, a.reveal)
            for rule, tok in scn.hits(rref):
                rep.add("ref", rule, tok)
            for body in tag_messages:
                for i, line in enumerate(body.splitlines(), 1):
                    for rule, tok in scn.scan_line("tag-message", line, None)[0]:
                        rep.add("tag message:%d" % i, rule, tok)
            reports.append(rep)
            scanner = scn
        if not reports:
            return 0
        report = merge_reports(reports)
    elif a.tree:
        scanner = Scanner(deny, load_policy(git, "HEAD"))
        report = Report(a.reveal, scanner)
        for rel, data in iter_head_blobs(git):
            for rule, tok in scanner.hits(rel):
                report.add("%s:path" % rel, rule, tok)
            pm = None
            for i, line in enumerate(data.decode("utf-8", errors="replace").splitlines(), 1):
                found, pm = scanner.scan_line(rel, line, pm)
                for rule, tok in found:
                    report.add("%s:%d" % (rel, i), rule, tok)
    else:
        scanner = Scanner(deny, load_policy(git, "WORKTREE"))
        report = Report(a.reveal, scanner)
        first_seen = {}
        consume(scanner, iter_diff(git.stream(
            ["log", "-p", "--unified=1", "--no-color", "--no-ext-diff", "--no-textconv",
             "--format=commit:%H", "--branches", "--remotes", "--tags"], timeout=a.timeout)),
            report, HISTORY_SKIP_GLOBS, first_seen)
        scan_new_paths(git, scanner, report, ["--branches", "--remotes", "--tags"], first_seen, per_commit=False)
        for (rule, path, lineno, tok), commit in sorted(first_seen.items(), key=lambda kv: (kv[0][1], kv[0][2])):
            report.add("%s:%s" % (path, lineno if lineno else "path"), rule, tok, commit)

    report.print(with_commit=a.history)
    if report.total():
        sys.stderr.write(
            "host-hygiene: blocked. Remove the detail, or (documented fixtures only) add an inline "
            "comment marker with a reason: " + "host-" + "hygiene: allow <rule-id> -- <reason>\n"
        )
        if a.push is not None and unknown:
            sys.stderr.write("host-hygiene: %d branch(es) on the remote are newer than this clone. If a finding is not "
                             "yours, run: git fetch, then push again\n" % unknown)
        return 1
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except SystemExit:
        raise
    except BaseException as exc:  # never echo input or a traceback
        sys.stderr.write("host-hygiene: ERROR internal error (%s)\n" % type(exc).__name__)
        sys.exit(2)
