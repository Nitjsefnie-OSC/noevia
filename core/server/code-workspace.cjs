'use strict';
// One writer per workspace (spec-agent-execution §3, "Workspace isolation").
//
// A coding task never runs in the repository's own working tree. It gets a git worktree of its
// own on its own branch, and that worktree is the only place it may write. Two things follow:
// the user's tree is never left dirty or half-patched by a task, and containment becomes a
// question about one directory rather than about everything the harness process can reach.
//
// Containment is resolved with realpath, because the ACP spike escalated exactly here: the
// agent behaved differently once the workspace was reached through a symlink. A path that does
// not exist yet (a file about to be created) is judged by its nearest existing ancestor, so a
// symlinked parent cannot smuggle a write out of the worktree.
//
// Two shapes, because the sandbox changes what is possible:
//
//   * `worktree` (default) — a git worktree of the repository. Cheap, and right when the harness
//     runs as the same user as noevia.
//   * `clone` — a `git clone --shared`, used when the harness runs as a DIFFERENT user in its own
//     container. A worktree keeps its objects and refs in the source repository's `.git`, so a
//     harness that cannot write there can read, edit and run tests but **cannot commit**; proven
//     on Apphost, where `git commit` failed on a handed-over worktree. A shared clone gives the
//     task a repository it fully owns, leaves the source read-only to it, and still copies no
//     objects (120 KB for a clone of the scratch fixture). noevia fetches the branch back when
//     the task is released, so the work survives and the source's history stays noevia's.
//
// This module decides and records ownership. It is NOT the sandbox: the harness still runs
// unprivileged, in a container, with no credentials and no egress unless granted.
const fs = require('node:fs'), path = require('node:path'), { execFileSync } = require('node:child_process');
const { requireProc, at, openDir, openChild } = require('./dir-fd.cjs');

const TASK_ID = /^[0-9a-f-]{36}$/;
// A clone has no committer identity of its own, and the harness's is not noevia's to claim.
const COMMITTER = Object.freeze({ name: 'noevia', email: 'noevia@localhost' });
// A harness keeps state wherever HOME points, and some also drop it in the working directory.
// None of it is the task's work, and a real run committed thousands of such files — a sqlite
// database and a nested git repository among them — into the branch.
const HARNESS_LEAVINGS = ['.cache/', '.config/', '.local/', '.opencode/', '.claude/', '.codex/', '.qwen/', '.pi/', '.dsh/',
  'opencode.json', 'opencode.jsonc', '.aider*', 'node_modules/.cache/',
  '__pycache__/', '*.py[cod]', '.pytest_cache/', '.mypy_cache/', '.ruff_cache/',
  '.tox/', '.nox/', '.hypothesis/', '.coverage', '*.egg-info/',
  '.eslintcache', '*.tsbuildinfo', '.parcel-cache/', '.turbo/', '.DS_Store'];
const BRANCH_PREFIX = 'noevia/task-';
const BRANCH_NAME_OK = (name) => /^[\w./-]+$/.test(name) && !name.includes('..') && !name.startsWith('-');
const FULL_SHA = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;

/** Say what git actually refused. "Not a git repository" for anything else is a lie. */
function gitReason(error) {
  const text = String(error?.stderr || error?.message || '');
  if (/dubious ownership/i.test(text)) return 'That repository is owned by another user and git refused to read it.';
  if (/not a git repository/i.test(text)) return 'Not a git repository';
  return `git could not read that repository: ${text.split('\n')[0].slice(0, 200) || 'unknown error'}`;
}

// A tree the harness has held is hostile input. Its `.git/config`, `.git/hooks` and
// `.gitattributes` are the harness's to write, and git runs commands named there: an fsmonitor,
// hooks (`--no-verify` skips only pre-commit and commit-msg; post-commit still runs), clean
// filters, a signing program, auto-maintenance. Running git on it as noevia would hand the
// harness noevia's user, which is exactly the boundary the separate harness user exists to keep.
// So: every git call on such a tree switches those off from the command line, and a clone whose
// config reaches for them anyway is refused outright rather than trusted to the switches alone.
const HOSTILE_OFF = ['-c', 'core.fsmonitor=false', '-c', 'core.hooksPath=/dev/null', '-c', 'core.attributesFile=/dev/null',
  '-c', 'commit.gpgSign=false', '-c', 'tag.gpgSign=false'];
// The release's own status, add and commit in the clone (#2528): no auto-maintenance or gc (a
// commit starts one, and it reads the clone's config), and no recursion into submodules.
const CLONE_OFF = [...HOSTILE_OFF, '-c', 'gc.auto=0', '-c', 'maintenance.auto=false', '-c', 'diff.ignoreSubmodules=all',
  '-c', 'submodule.recurse=false', '-c', 'protocol.ext.allow=never'];
// Every key git-config(1) documents as naming a program, a hook, a file of more configuration or
// another repository, whether or not status, add, commit or fetch read it today: a key that is
// harmless now is one git release away from not being.
const HOSTILE_KEYS = [
  /^filter\./, /^diff\..*\.(command|textconv)$/, /^merge\..*\.driver$/, /^core\.fsmonitor/, /^core\.hookspath$/,
  /^core\.sshcommand$/, /^core\.gitproxy$/, /^core\.worktree$/, /^core\.askpass$/, /^core\.editor$/, /^core\.pager$/,
  /^credential\.(.*\.)?helper$/, /^alias\./, /^include\./, /^includeif\./, /^uploadpack\./, /^receive\./,
  /^sendemail\./,
  // #2528: signing runs gpg.program (or gpg.<format>.program, gpg.ssh.defaultKeyCommand) on commit.
  /^gpg\./, /^(commit|tag|push)\.gpgsign$/, /^tag\.forcesignannotated$/,
  // #2528: with this set git also reads .git/config.worktree, which nothing here reads.
  /^extensions\.worktreeconfig$/,
  /^core\.alternaterefs(command|prefixes)$/, /^fsmonitor\./, /^sequence\.editor$/, /^diff\.(external|tool|guitool)$/,
  /^merge\.(tool|guitool)$/, /^(difftool|mergetool|guitool)\./, /^interactive\.difffilter$/, /^pager\./,
  /^(browser|man|instaweb|gitcvs|trailer|maintenance|submodule|url|protocol)\./, /^(web|help)\.browser$/,
  /^gc\.(recentobjectshook|repackfilter|repackfilterto)$/, /^remote\..*\.(uploadpack|receivepack|proxy|vcs)$/,
];
const DOT_GIT = Buffer.from('.git'), GITATTRIBUTES = Buffer.from('.gitattributes');

/** Why a released clone must not be touched by git, or null when it looks inert. */
function hostileReason(tree, run, env) {
  const gitDir = path.join(tree, '.git');
  let st;
  try { st = fs.lstatSync(gitDir); } catch { return 'the clone has no .git directory'; }
  // A `.git` file or symlink would point git at a directory the check below never read.
  if (!st.isDirectory()) return 'the clone’s .git is not a plain directory';
  // #2528: either file makes git read configuration the key check below never sees: the
  // per-worktree config, or the config of whatever common directory `commondir` names.
  for (const name of ['config.worktree', 'commondir']) {
    let there = true;
    try { fs.lstatSync(path.join(gitDir, name)); } catch { there = false; }
    if (there) return `the clone has a .git/${name}, which would make git read configuration noevia did not check`;
  }
  try { if (!fs.lstatSync(path.join(gitDir, 'config')).isFile()) return 'the clone’s .git/config is not a plain file'; }
  catch { return 'the clone has no .git/config'; }
  let listing = '';
  try { listing = run([...HOSTILE_OFF, 'config', '--file', path.join(gitDir, 'config'), '--name-only', '--list'], tree, env); }
  catch (e) { return `its .git/config could not be read: ${String(e.message).split('\n')[0]}`; }
  const bad = listing.split('\n').map((k) => k.trim().toLowerCase()).filter((k) => k && HOSTILE_KEYS.some((re) => re.test(k)));
  if (bad.length) return `its .git/config sets ${[...new Set(bad)].slice(0, 5).join(', ')}, which would make git run a command`;
  const hooks = path.join(gitDir, 'hooks');
  let names = [];
  try { names = fs.readdirSync(hooks); } catch { /* no hooks directory is fine */ }
  // Advisory only: every git call here also runs with core.hooksPath=/dev/null (HOSTILE_OFF).
  for (const name of names) {
    if (name.endsWith('.sample')) continue;
    try {
      const h = fs.statSync(path.join(hooks, name));
      if (h.isFile() && (h.mode & 0o111)) return `.git/hooks/${name} is an executable hook`;
    } catch { /* a dangling link runs nothing */ }
  }
  // Names are walked as bytes: a directory whose name is not valid UTF-8 has no string spelling,
  // and skipping it hid a `.gitattributes` (#2528). Anything the walk cannot finish is refused.
  const attrFiles = [Buffer.from(path.join(gitDir, 'info', 'attributes'))];
  let problem = null;
  const walk = (dir, shown, depth) => {
    if (problem) return;
    if (depth > 64) { problem = `${shown} is nested too deeply to check`; return; }
    let entries;
    try { entries = fs.readdirSync(dir, { withFileTypes: true, encoding: 'buffer' }); }
    catch (e) { problem = `${shown || 'the tree'} could not be read (${e.code || 'error'})`; return; }
    for (const e of entries) {
      const full = Buffer.concat([dir, Buffer.from(path.sep), e.name]);
      const name = path.join(shown, e.name.toString());
      if (e.name.equals(DOT_GIT)) {
        // A repository inside the tree has a config of its own, and `git add` runs its filters.
        if (depth > 0) { problem = `${name} is a nested repository, whose own configuration git would read`; return; }
        continue;
      }
      if (e.isDirectory()) walk(full, name, depth + 1);
      else if (e.name.equals(GITATTRIBUTES)) attrFiles.push(full);
    }
  };
  walk(Buffer.from(tree), '', 0);
  if (problem) return problem;
  // Attributes only name drivers, and every driver lives in configuration refused above (and the
  // global attributes file is /dev/null), so this is a second line, not the only one.
  for (const file of attrFiles) {
    let body;
    try { body = fs.readFileSync(file, 'utf8'); } catch { continue; }
    if (/(^|\s)filter=/m.test(body)) return `${path.relative(tree, file.toString())} names a filter driver`;
  }
  return null;
}

/**
 * Replace the clone's `.git/config` with a copy only noevia has open (#2528). A harness process
 * that opened the old file for writing before the tree was taken back keeps only the old inode,
 * so the configuration checked next is the one git reads. The tree is sealed by then (see
 * `defaultChown`), so nothing can put another file in its place.
 */
function freezeConfig(tree) {
  const file = path.join(tree, '.git', 'config');
  if (!fs.lstatSync(file).isFile()) throw Error('the clone’s .git/config is not a plain file');
  const body = fs.readFileSync(file);
  const copy = path.join(tree, '.git', `config.noevia-${process.pid}`);
  try { fs.unlinkSync(copy); } catch { /* not there */ }
  const { O_WRONLY, O_CREAT, O_EXCL, O_NOFOLLOW } = fs.constants;
  const fd = fs.openSync(copy, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, 0o644);
  try { fs.writeFileSync(fd, body); } finally { fs.closeSync(fd); }
  fs.renameSync(copy, file);
}

/** Relative, plain paths only: they are handed to git and joined onto the tree. */
function pinnedPaths(list) {
  return (Array.isArray(list) ? list : []).map(String)
    .filter((p) => p && !path.isAbsolute(p) && !p.split(/[\\/]/).includes('..') && /^[\w./-]+$/.test(p));
}

// A diff read for review may be larger than execFileSync's 1 MiB default; the reviewer's own
// projection bounds what is sent on.
const CHANGE_MAX_BUFFER = 16 * 1024 * 1024;

// #1916: git gets what it needs to run, not the server's environment (its secrets: provider keys,
// the project-store secret). The caller's own GIT_* settings are added on top.
const GIT_ENV_KEYS = ['PATH', 'HOME', 'LANG', 'LC_ALL', 'LC_CTYPE', 'TZ', 'TMPDIR', 'USER', 'LOGNAME'];
function gitEnv(env = {}, base = process.env) {
  const out = {};
  for (const key of GIT_ENV_KEYS) if (typeof base[key] === 'string') out[key] = base[key];
  return { ...out, ...env };
}

/** `options.maxBuffer` overrides the default; `options.raw` keeps the output untrimmed. */
function defaultRun(args, cwd, env = {}, { maxBuffer, raw = false } = {}) {
  const out = execFileSync('git', args, { cwd, env: gitEnv(env), encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'], timeout: 120_000, ...(maxBuffer ? { maxBuffer } : {}) });
  return raw ? out : out.trim();
}

/**
 * @param {{dir: string, treeRoot?: string|null, owner?: {uid: number, gid: number}|null,
 *          run?: (args: string[], cwd?: string) => string, now?: () => number, epoch?: string,
 *          chown?: (target: string, uid: number, gid: number) => void}} deps
 *
 * `treeRoot` puts the worktrees somewhere other than the tenant's own directory. That matters
 * for the sandbox: the harness runs in a different container and must see the worktree at the
 * SAME absolute path, which means a shared volume mounted identically in both. The ownership
 * records stay tenant-side either way — only the working trees move.
 *
 * `owner` hands each new worktree to the uid the sandbox runs as. noevia runs as root and the
 * sandbox deliberately does not, so without this the harness cannot write the tree it was
 * given. `epoch` identifies this process: claims from an earlier one are reported as
 * interrupted rather than silently reused.
 */
function createCodeWorkspaces({ dir, treeRoot = null, owner = null, run = defaultRun,
  now = Date.now, epoch = String(process.pid), chown = defaultChown, mode = owner ? 'clone' : 'worktree',
  rm = removeTree, changeMaxBuffer = CHANGE_MAX_BUFFER } = {}) {
  const root = path.join(dir, 'code-workspaces');
  // git refuses to read a repository owned by another user, and that refusal is only liftable
  // from a config FILE — not `-c safe.directory`, not GIT_CONFIG_*. On a shared volume the
  // registered repository is owned by the harness user (the sandbox has to read it) while
  // noevia runs as root, so without this every task fails at `rev-parse` — and reported
  // "Not a git repository", which is not what happened. Only repositories the operator
  // registered are ever named in this file, one line each, appended as they are first used.
  const trustFile = path.join(root, 'trusted-repositories.gitconfig');
  const gitEnv = () => ({ GIT_CONFIG_GLOBAL: trustFile, GIT_CONFIG_SYSTEM: '/dev/null' });
  function trust(...paths) {
    fs.mkdirSync(root, { recursive: true, mode: 0o700 });
    let current = '';
    try { current = fs.readFileSync(trustFile, 'utf8'); } catch { /* first use */ }
    // The work tree AND its git directory: a clone resolves the source as its `.git`, and git
    // checks ownership of whichever path it is about to open.
    const lines = paths.filter(Boolean).map((p) => `\tdirectory = ${p}\n`).filter((l) => !current.includes(l));
    if (!lines.length) return;
    fs.writeFileSync(trustFile, (current || '[safe]\n') + lines.join(''), { mode: 0o600 });
  }
  const trees = treeRoot || root;
  const recordFile = (taskId) => path.join(root, taskId + '.json');
  const treeDir = (taskId) => path.join(trees, taskId);

  const checkId = (taskId) => {
    if (!TASK_ID.test(String(taskId || ''))) throw Object.assign(Error('Invalid task id'), { status: 400 });
    return String(taskId);
  };
  function read(taskId) {
    try { return JSON.parse(fs.readFileSync(recordFile(checkId(taskId)), 'utf8')); }
    catch (e) { if (e.status) throw e; return null; }
  }
  function write(record) {
    fs.mkdirSync(root, { recursive: true, mode: 0o700 });
    fs.writeFileSync(recordFile(record.taskId), JSON.stringify(record), { mode: 0o600 });
    return record;
  }
  function list() {
    try {
      return fs.readdirSync(root).filter((n) => n.endsWith('.json'))
        .map((n) => read(n.slice(0, -5))).filter(Boolean).sort((a, b) => b.claimedAt - a.claimedAt);
    } catch { return []; }
  }

  /**
   * Take the workspace for one task. Refuses a second live claim on the same repository and
   * branch — that is the "one writer" rule — and refuses to reuse a task id.
   */
  function claim({ taskId, repoPath, branch = null, capabilities = [], domains = [], pinned = [] }) {
    const id = checkId(taskId);
    if (read(id)) throw Object.assign(Error('This task already has a workspace'), { status: 409 });
    let repo;
    try { repo = fs.realpathSync(String(repoPath || '')); }
    catch { throw Object.assign(Error('No such repository'), { status: 400 }); }
    trust(repo, path.join(repo, '.git'));
    try { trust(run(['rev-parse', '--absolute-git-dir'], repo, gitEnv())); }
    catch (error) { throw Object.assign(Error(gitReason(error)), { status: 400 }); }

    // The whole task id, not a prefix: two tasks must never derive the same branch.
    const name = branch ? String(branch) : BRANCH_PREFIX + id;
    if (!/^[\w./-]+$/.test(name) || name.includes('..') || name.startsWith('-')) {
      throw Object.assign(Error('Invalid branch name'), { status: 400 });
    }
    // Anything that has not cleanly released still owns the branch — a stuck worktree and an
    // interrupted claim both keep it checked out, so both keep blocking until someone looks.
    const held = list().find((r) => r.status !== 'released' && r.repo === repo && r.branch === name);
    if (held) throw Object.assign(Error(`Another task already writes ${name} in this repository (${held.status})`), { status: 409 });

    const tree = treeDir(id);
    // The harness's own state directory, beside the workspace and never inside it. With HOME
    // pointing into the repository, one real run committed OpenCode's entire cache, database and
    // a nested git repo onto the task's branch.
    const home = path.join(trees, '.harness-home', id);
    makeDirs(home);
    // Before git 2.42 (the web image ships 2.39.5), `git worktree add -B` refuses an unborn
    // HEAD (a repository with no commits yet). Claim an unborn source in clone mode (`clone
    // --shared` + `checkout -B`), which works on git 2.39+ and keeps Node/Rust parity (#3126).
    let claimMode = mode;
    if (claimMode === 'worktree') {
      let unborn = false;
      try { run([...HOSTILE_OFF, 'rev-parse', '--verify', '--quiet', 'HEAD^{commit}'], repo, gitEnv()); }
      catch { unborn = true; }
      if (unborn) claimMode = 'clone';
    }
    if (claimMode === 'clone') {
      // --shared: the clone reads the source's objects instead of copying them, so this costs
      // kilobytes. The source must therefore outlive the task, which it does.
      run(['clone', '--quiet', '--shared', repo, tree], undefined, gitEnv());
      try {
        run(['checkout', '--quiet', '-B', name], tree, gitEnv());
      } catch (error) {
        try { rm(tree); } catch { /* best effort */ }
        throw error;
      }
    } else {
      // -B so a branch left behind by an earlier, released task does not block a new one; the
      // worktree path itself must be new, which `git worktree add` enforces.
      run(['worktree', 'add', '-B', name, tree], repo, gitEnv());
    }
    // The commit the task's branch forked from, before the agent (or noevia's own pinned
    // config) touches the tree. An empty repository has no HEAD yet; that is recorded as
    // `null`, not treated as a failure of the claim.
    let baseSha = null;
    try { baseSha = run([...HOSTILE_OFF, 'rev-parse', 'HEAD'], tree, gitEnv()) || null; } catch { /* no commits yet */ }
    // Which branch of the source that commit was the tip of, for a verified merge (#705). Read
    // from the SOURCE repository, which is noevia's own; a detached HEAD records `null`.
    let baseBranch = null;
    try { baseBranch = run([...HOSTILE_OFF, 'symbolic-ref', '--quiet', '--short', 'HEAD'], repo, gitEnv()) || null; } catch { /* detached */ }
    const pins = prepareTree({ repo, tree, home, pinned, treeMode: claimMode });
    return write({ taskId: id, repo, branch: name, path: fs.realpathSync(tree), home, status: 'held', mode: claimMode, baseSha,
      ...(baseBranch && BRANCH_NAME_OK(baseBranch) ? { baseBranch } : {}),
      // Who to hand the clone BACK to before reading from it: git refuses to read a repository
      // owned by someone else ("dubious ownership"), and that check ignores `-c` and the
      // GIT_CONFIG_* environment on purpose, so it cannot be worked around from the outside.
      owner: owner ? { ...owner } : null,
      noevia: typeof process.getuid === 'function' ? { uid: process.getuid(), gid: process.getgid() } : null,
      capabilities: [...capabilities], domains: [...domains], pinned: pins, epoch, claimedAt: now() });
  }

  function makeDirs(home) {
    fs.mkdirSync(root, { recursive: true, mode: 0o700 });
    if (trees !== root) fs.mkdirSync(trees, { recursive: true, mode: 0o755 });
    // The shared parent must be traversable by the harness user; only the task's own directory
    // inside it is private. Creating the whole path at 0700 left `.harness-home` root-owned and
    // unenterable, and the agent died with EACCES before it did anything.
    fs.mkdirSync(path.dirname(home), { recursive: true, mode: 0o755 });
    // `mkdir` leaves an existing directory's mode alone, so a volume created by an earlier
    // version keeps its 0700 and the harness still cannot enter. Correct it every time.
    try { fs.chmodSync(path.dirname(home), 0o755); } catch { /* not ours to fix; the claim still works */ }
    fs.mkdirSync(home, { recursive: true, mode: 0o700 });
  }

  /**
   * Everything a new tree needs before a harness may have it: the pinned paths refused if the
   * repository tracks them, the harness's leavings excluded from git, and the tree handed to the
   * harness user. Anything that fails takes the half-made workspace with it. Returns the pins.
   */
  function prepareTree({ repo, tree, home, pinned, treeMode = mode }) {
    const undo = () => {
      if (treeMode === 'clone') { try { rm(tree); } catch { /* the refusal is what matters */ } }
      else {
        try { run([...HOSTILE_OFF, 'worktree', 'remove', '--force', tree], repo, gitEnv()); } catch { try { rm(tree); } catch { /* likewise */ } }
        try { run([...HOSTILE_OFF, 'worktree', 'prune'], repo, gitEnv()); } catch { /* best effort */ }
      }
      try { rm(home); } catch { /* likewise */ }
    };
    const pins = pinnedPaths(pinned);
    // The harness configuration noevia writes into the tree carries the engine key. A repository
    // that already tracks one of those paths would have it overwritten and then committed (by
    // the agent, or by the release below), so such a repository is refused up front.
    if (pins.length) {
      let tracked = '';
      try { tracked = run([...HOSTILE_OFF, 'ls-files', '-z', '--', ...pins], tree, gitEnv()); }
      catch (error) { undo(); throw Object.assign(Error(gitReason(error)), { status: 400 }); }
      const names = tracked.split('\0').filter(Boolean);
      if (names.length) {
        undo();
        throw Object.assign(Error(`This repository tracks ${names.slice(0, 3).join(', ')}, which noevia writes the harness configuration (and its key) into. Remove it from the repository to run this harness.`), { status: 409 });
      }
    }
    // Harness state and the pinned configuration are ignored rather than committed. A worktree's
    // `.git` is a FILE, so the exclude file is wherever git says it is, not `<tree>/.git/info`;
    // for a worktree that is the repository's own (shared) exclude. Not being able to write it
    // means an agent's `git add -A` would commit the key, so the claim fails instead.
    try {
      const where = run([...HOSTILE_OFF, 'rev-parse', '--git-path', 'info/exclude'], tree, gitEnv());
      if (!where) throw Error('git did not say where its exclude file is');
      const excludeFile = path.resolve(tree, where);
      const lines = [...HARNESS_LEAVINGS, ...pins.map((p) => '/' + p)];
      let current = '';
      try { current = fs.readFileSync(excludeFile, 'utf8'); } catch { /* first use */ }
      const missing = lines.filter((l) => !current.split('\n').includes(l));
      if (missing.length) {
        fs.mkdirSync(path.dirname(excludeFile), { recursive: true });
        fs.appendFileSync(excludeFile, `\n# noevia: harness state, not the task's work\n${missing.join('\n')}\n`);
      }
    } catch (e) {
      undo();
      throw Object.assign(Error(`Could not keep the harness configuration out of git: ${String(e.message).split('\n')[0]}`), { status: 500 });
    }
    // Hand it to whoever runs the harness. Done after the tree exists so git's own files are
    // covered. A deployment whose harness runs as noevia has nothing to hand over.
    if (owner) {
      try { chown(tree, owner.uid, owner.gid); chown(home, owner.uid, owner.gid); }
      catch (e) {
        // Better to refuse than to start a harness that cannot write the tree it was given.
        undo();
        throw Object.assign(Error(`Could not hand the workspace to the harness user: ${e.message}`), { status: 500 });
      }
    }
    return pins;
  }

  /** Delete the pinned config files from a released tree, never following a link.
   *
   *  Not just the file itself: every directory between the tree and it is checked too (#864).
   *  The harness owns the tree, so it can replace `.claude` with a link to any directory, and
   *  noevia (root) unlinking `.claude/settings.local.json` through it would delete a file of that
   *  name wherever the link points. A link on the way down is refused — the same rule
   *  writePinned (code-harness-config.cjs) applies when the file is written — and the error says
   *  so (`link: true`), so the release keeps the tree for inspection and marks the claim stuck. */
  function dropPinned(record) {
    const base = path.resolve(record.path);
    for (const rel of pinnedPaths(record.pinned || [])) {
      const target = path.join(base, rel);
      if (!target.startsWith(base + path.sep)) continue;
      let dir = base, reachable = true;
      for (const part of path.relative(base, target).split(path.sep).slice(0, -1)) {
        dir = path.join(dir, part);
        let st; try { st = fs.lstatSync(dir); } catch { reachable = false; break; }
        if (st.isSymbolicLink()) throw Object.assign(Error(`${path.relative(base, dir)} is a symbolic link`), { link: true });
        // A file where a directory should be: nothing can sit under it.
        if (!st.isDirectory()) { reachable = false; break; }
      }
      if (!reachable) continue;
      let st; try { st = fs.lstatSync(target); } catch { continue; }
      if (st.isDirectory()) throw Error(`${rel} is a directory`);
      fs.unlinkSync(target);
    }
  }

  /**
   * The current commit at the head of the task's own branch, read from the worktree the code
   * already holds open — no new host access, just the same sandboxed `git` this module already
   * runs against that tree. `null` when the task holds no live workspace, the tree has no
   * commits yet, or (below) the tree is one noevia does not fully control.
   */
  function headSha(taskId) {
    const record = read(taskId);
    if (!record || record.status !== 'held') return null;
    // A tree handed to the harness user (`owner`, the sandbox case — clone mode by default, see
    // `mode` above) is never read live, and is never trusted to lift git's "dubious ownership"
    // refusal either: that refusal is exactly what stops root's own git from following whatever
    // an agent put in that tree. `trust()`-ing it would let an agent point `.git/HEAD` at a ref
    // that is a symlink to a file only root can read, and have `rev-parse` hand its contents
    // back here as a "commit sha" — a real information leak (other tenants' files, secrets),
    // not a hypothetical one. The authoritative head for an owned tree comes ONLY from
    // `branchHead()` below, read from the source repository once `release()` has reclaimed
    // ownership; a task still running under a harness user simply reports no live head.
    if (record.owner) return null;
    try { return run([...HOSTILE_OFF, 'rev-parse', 'HEAD'], record.path, gitEnv()) || null; }
    catch { return null; }
  }

  /**
   * Is this path inside the task's worktree? `null` when the task holds no workspace, so a
   * caller cannot mistake "unknown" for "yes".
   */
  function contains(taskId, candidate) {
    const record = read(taskId);
    if (!record || record.status !== 'held') return null;
    if (typeof candidate !== 'string' || !candidate) return false;
    // Relative paths are resolved against the worktree, as ACP paths are absolute by spec and
    // anything else is the harness deviating from it.
    const target = path.resolve(record.path, candidate);
    let resolvedRoot;
    try { resolvedRoot = fs.realpathSync(record.path); } catch { return false; }
    // A symlink whose target is missing cannot be realpath'd, and falling back to its parent
    // would judge the link, not where a write through it lands. Refuse it.
    try { if (fs.lstatSync(target).isSymbolicLink() && !fs.existsSync(target)) return false; } catch { /* absent: fine */ }
    let probe = target, unresolved = 0;
    for (;;) {
      try { probe = fs.realpathSync(probe); break; }
      catch {
        // Only a path that is not there yet is judged by its parent. One that exists but has no
        // realpath (a link to a directory whose name is not valid UTF-8, a loop) cannot be placed,
        // so it is outside (#2529); falling back to the link's parent said "inside" for it.
        let there = true;
        try { fs.lstatSync(probe); } catch (e) { there = !(e.code === 'ENOENT' || e.code === 'ENOTDIR'); }
        if (there) return false;
        const parent = path.dirname(probe);
        // A path whose every ancestor is missing cannot be inside anything that exists.
        if (parent === probe || ++unresolved > 64) return false;
        probe = parent;
      }
    }
    // The resolved ancestor must be the root or under it, and the unresolved remainder must not
    // climb back out with `..`.
    const rest = path.relative(probe, target);
    if (rest.split(path.sep).includes('..')) return false;
    const rel = path.relative(resolvedRoot, probe);
    return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
  }

  /**
   * Give the workspace back. The branch survives by default: the work is the point.
   *
   * For a clone that means fetching the branch into the source repository FIRST — the commits
   * live only in the clone until then, so removing it first would throw the work away. A fetch
   * that fails keeps the tree and marks the claim stuck, because a task's work is not ours to
   * discard quietly.
   */
  // The branch's own tip, read from the SOURCE repository — never the task's worktree or clone,
  // which may still be owned by the harness user or (for a clone) may not exist at all once
  // removed. `record.repo` is always noevia's own, so this never needs "dubious ownership"
  // cooperation, and reading it after any release-time auto-commit and fetch is what makes it
  // trustworthy: it is the commit the branch actually ends at, not a snapshot taken mid-task.
  // `null` when the branch never got a commit (nothing was ever fetched or committed to it).
  function branchHead(record) {
    try { return run([...HOSTILE_OFF, 'rev-parse', '--verify', record.branch], record.repo, gitEnv()) || null; }
    catch { return null; }
  }

  function release({ taskId, removeBranch = false } = {}) {
    const record = read(taskId);
    if (!record) return null;
    // Idempotent (#146): a released record has nothing left on disk, so a second release must
    // not chown or inspect a deleted path and flip it to stuck.
    if (record.status === 'released') return record;
    let removed = true, error = null;
    if ((record.mode || 'worktree') === 'clone') {
      // Take the clone back first. git refuses to read a repository owned by another user, and
      // that refusal cannot be lifted with `-c safe.directory` or GIT_CONFIG_* — only from a
      // config file — so ownership, not a git escape hatch, is the right lever. Found by running
      // a real harness: without this the fetch fails and every task's work is stranded.
      // Sealed as it is taken (#2529): owned by noevia and writable by nobody else, so a harness
      // process still running cannot change what is checked below before git reads it, and the
      // config is a fresh copy no such process holds open.
      if (record.owner && record.noevia) {
        try { chown(record.path, record.noevia.uid, record.noevia.gid, { seal: true }); freezeConfig(record.path); }
        catch (e) {
          return write({ ...record, status: 'stuck', releasedAt: now(), headSha: branchHead(record),
            error: `Could not take the workspace back from the harness user: ${e.message}` });
        }
      }
      // Most harnesses edit files and never commit — OpenCode edited `median.js` through
      // noevia's own file API and stopped there. Since only commits can be fetched back, an
      // uncommitted change would be deleted with the clone, which is the opposite of the point.
      // So noevia commits whatever is left, in its own name, clearly labelled.
      const hostile = hostileReason(record.path, run, gitEnv());
      if (hostile) {
        // Kept, not deleted: whoever looks at it decides whether the work is worth saving.
        return write({ ...record, status: 'stuck', releasedAt: now(), headSha: branchHead(record),
          error: `Refused to release the workspace: ${hostile}. It was left in place for inspection.` });
      }
      // The pinned configuration holds the engine key and is never the task's work. Removed
      // before anything is staged, so the auto-commit below cannot carry it even if the
      // harness un-ignored or force-added it.
      try { dropPinned(record); }
      catch (e) {
        return write({ ...record, status: 'stuck', releasedAt: now(), headSha: branchHead(record),
          error: `Could not remove the harness configuration before saving: ${e.message}` });
      }
      try {
        if (run([...CLONE_OFF, 'status', '--porcelain'], record.path, gitEnv())) {
          run([...CLONE_OFF, 'add', '--all'], record.path, gitEnv());
          run([...CLONE_OFF, '-c', `user.name=${COMMITTER.name}`, '-c', `user.email=${COMMITTER.email}`,
            'commit', '--quiet', '--no-verify', '-m',
            `noevia: work in progress from task ${record.taskId}\n\nCommitted by noevia when the task ended, because the harness left it uncommitted.`,
          ], record.path, gitEnv());
        }
      } catch (e) {
        return write({ ...record, status: 'stuck', releasedAt: now(), headSha: branchHead(record),
          error: `Could not save the task\u2019s uncommitted changes: ${e.message}` });
      }
      try {
        // Never forced: a branch that would not fast-forward is a conflict for a human, not
        // something to overwrite. Nothing is fetched if the task never committed.
        run([...HOSTILE_OFF, '-c', 'protocol.ext.allow=never', 'fetch', '--quiet', record.path, `${record.branch}:${record.branch}`], record.repo, gitEnv());
      } catch (e) {
        // "Couldn't find remote ref" simply means the task made no commits — not a failure.
        if (!/couldn't find remote ref|not found in upstream/i.test(String(e.message))) {
          return write({ ...record, status: 'stuck', releasedAt: now(), headSha: branchHead(record), error: `Could not save the task’s branch: ${e.message}` });
        }
      }
      try { rm(record.path); } catch (e) { removed = false; error = e.message; }
      if (record.home) { try { rm(record.home); } catch { /* nothing of the task's is in there */ } }
      if (removed && removeBranch) { try { run([...HOSTILE_OFF, 'branch', '-D', record.branch], record.repo, gitEnv()); } catch { /* keep going */ } }
    } else {
      try { dropPinned(record); }
      catch (e) {
        // A link where the pinned config's directory should be means the tree was tampered with:
        // kept for inspection, like a hostile clone, rather than removed (#864). Anything else
        // goes with the tree, which is removed next either way.
        if (e && e.link) {
          return write({ ...record, status: 'stuck', releasedAt: now(), headSha: branchHead(record),
            error: `Refused to release the workspace: ${e.message}. It was left in place for inspection.` });
        }
      }
      try { run([...HOSTILE_OFF, 'worktree', 'remove', '--force', record.path], record.repo, gitEnv()); }
      catch (e) { removed = false; error = e.message; }
      try { run([...HOSTILE_OFF, 'worktree', 'prune'], record.repo, gitEnv()); } catch { /* best effort */ }
      if (removed && removeBranch) { try { run(['branch', '-D', record.branch], record.repo, gitEnv()); } catch { /* keep going */ } }
    }
    // An unremovable tree is recorded, not hidden: it may still hold the branch, so the next
    // claim on it must keep failing until someone looks.
    return write({ ...record, status: removed ? 'released' : 'stuck', releasedAt: now(), headSha: branchHead(record), error });
  }

  /**
   * After a restart, claims made by an earlier process are interrupted: the harness that held
   * them is gone. They are reported, never reused, and never cleaned up automatically — the
   * worktree may hold work nobody has read yet.
   */
  function recover() {
    return list().filter((r) => r.status === 'held' && r.epoch !== epoch)
      .map((r) => {
        const interrupted = { ...r, status: 'interrupted', interruptedAt: now() };
        // Hand the tree back to noevia before touching it, the same way release() does for a
        // clone — otherwise git (and dropPinned's own unlink) can refuse a tree the harness user
        // still owns. A seal that fails leaves the tree with the harness user, whose process may
        // still be running, and dropPinned works by path: it would unlink through whatever that
        // process swaps in (#2561). So, as release() marks such a claim stuck, nothing is removed
        // and the record says why.
        if (interrupted.owner && interrupted.noevia) {
          try { chown(interrupted.path, interrupted.noevia.uid, interrupted.noevia.gid, { seal: true }); }
          catch (e) {
            interrupted.pinnedDropped = false;
            interrupted.pinnedDropError = `Could not take the workspace back from the harness user: ${e.message}`;
            return write(interrupted);
          }
        }
        // The pinned config holds the engine key and has no expiry otherwise — an interrupted
        // claim must not leave it on disk indefinitely. The tree itself is kept for inspection;
        // only the pinned files are removed.
        try { dropPinned(interrupted); interrupted.pinnedDropped = true; }
        catch (e) { interrupted.pinnedDropped = false; interrupted.pinnedDropError = e.message; }
        return write(interrupted);
      });
  }

  /**
   * What a released task changed, for the Planner review (#519): `git diff base..head` read from the
   * SOURCE repository, exactly as `branchHead()` is — never the harness's tree, which may be gone
   * or hostile. Only a cleanly released claim is diffed (a stuck one is for a human to inspect),
   * both ends must be real commit ids noevia recorded itself, and every diff driver, textconv and
   * external diff is switched off, so content fetched from the harness never runs anything.
   * Returns `{ baseSha, headSha, files: [{ path, patch }] }`; throws with a plain reason
   * otherwise. The caller bounds what it sends on (role-context.cjs `capChange`).
   */
  function change(taskId, { maxFiles = 200 } = {}) {
    const record = read(taskId);
    if (!record) throw Object.assign(Error('The task holds no workspace record.'), { code: 'no_workspace' });
    if (record.status !== 'released') throw Object.assign(Error('The workspace was not released cleanly, so its change was not read.'), { code: 'not_released' });
    const sha = /^[0-9a-f]{7,64}$/;
    if (!sha.test(String(record.baseSha || ''))) throw Object.assign(Error('The repository had no base commit to compare against.'), { code: 'no_base' });
    if (!sha.test(String(record.headSha || ''))) throw Object.assign(Error('The task branch has no commit to review.'), { code: 'no_head' });
    if (record.baseSha === record.headSha) throw Object.assign(Error('The task made no commits, so there is nothing to review.'), { code: 'no_change' });
    const DIFF = [...HOSTILE_OFF, 'diff', '--no-ext-diff', '--no-textconv', '--no-color', '--no-renames'];
    // Its own buffer: the default 1 MiB would turn a large change into a raw ENOBUFS on the card.
    // What is sent on is bounded later (capChange); this only has to hold what git prints.
    const opts = { maxBuffer: changeMaxBuffer, raw: true };
    const git = (args) => {
      try { return String(run(args, record.repo, gitEnv(), opts) ?? ''); }
      catch (error) {
        // Plain reasons only: the command line and git's own words never reach the card.
        if (error?.code === 'ENOBUFS' || /ENOBUFS|maxBuffer/i.test(String(error?.message || ''))) {
          throw Object.assign(Error('The change is too large to review.'), { code: 'too_large' });
        }
        throw Object.assign(Error('The change could not be read.'), { code: 'unreadable' });
      }
    };
    // Names come from git's own NUL-separated list, never from a patch body: a content line of
    // `+++ b/decoy.js`, or a quoted name that a regex falls through, would let the agent choose
    // the path the card shows. Both commands see the same trees with the same flags, so git lists
    // the files in the same order as the patches it prints.
    const names = git([...DIFF, '--name-only', '-z', record.baseSha, record.headSha, '--']).split('\0').filter(Boolean);
    const text = git([...DIFF, '--unified=3', record.baseSha, record.headSha, '--']);
    // A hunk line always starts with ' ', '+', '-', '\' or '@', and git quotes a newline in a
    // name, so only a real file header starts a line with `diff --git `.
    const chunks = text.split(/^(?=diff --git )/m).filter((c) => c.startsWith('diff --git '));
    if (chunks.length !== names.length) throw Object.assign(Error('The change could not be read.'), { code: 'unreadable' });
    const files = chunks.slice(0, maxFiles).map((chunk, i) => ({ path: names[i], patch: chunk.replace(/\n$/, '') }));
    return { baseSha: record.baseSha, headSha: record.headSha, files, truncated: names.length > maxFiles };
  }

  /**
   * Take a released task's workspace again, on the SAME branch, for the pipeline's next revision
   * (#705: changes requested or tests failed). The branch keeps every commit the earlier rounds
   * made; the record keeps the original `baseSha` and `baseBranch`, so a later diff and a later
   * merge are judged against where the task first forked, not against its own last round.
   * Only a cleanly released claim can be taken again: a stuck or interrupted one is for a human.
   */
  function reclaim({ taskId, pinned = [] }) {
    const id = checkId(taskId);
    const record = read(id);
    if (!record) throw Object.assign(Error('This task holds no workspace to take again'), { status: 404 });
    if (record.status !== 'released') throw Object.assign(Error(`This task's workspace is ${record.status}, so it cannot be taken again`), { status: 409 });
    const held = list().find((r) => r.taskId !== id && r.status !== 'released' && r.repo === record.repo && r.branch === record.branch);
    if (held) throw Object.assign(Error(`Another task already writes ${record.branch} in this repository (${held.status})`), { status: 409 });
    const tree = treeDir(id);
    const home = record.home || path.join(trees, '.harness-home', id);
    makeDirs(home);
    if ((record.mode || 'worktree') === 'clone') {
      // The branch lives in the source once released (fetched back); a round that never committed
      // left none, and starts again from the base.
      const start = branchHead(record) || record.baseSha;
      if (!/^[0-9a-f]{7,64}$/.test(String(start || ''))) throw Object.assign(Error('The task branch has no commit to continue from'), { status: 409 });
      run(['clone', '--quiet', '--shared', record.repo, tree], undefined, gitEnv());
      run([...HOSTILE_OFF, 'checkout', '--quiet', '-B', record.branch, start], tree, gitEnv());
    } else {
      // No -B: the branch exists and carries the earlier rounds' work; resetting it would lose it.
      run(['worktree', 'add', tree, record.branch], record.repo, gitEnv());
    }
    const reclaimMode = (record.mode || 'worktree') === 'clone' ? 'clone' : 'worktree';
    const pins = prepareTree({ repo: record.repo, tree, home, pinned, treeMode: reclaimMode });
    const { releasedAt: _r, headSha: _h, error: _e, ...kept } = record;
    return write({ ...kept, path: fs.realpathSync(tree), home, status: 'held', pinned: pins, epoch, claimedAt: now(),
      rounds: (Number.isInteger(record.rounds) ? record.rounds : 1) + 1 });
  }

  /**
   * What the Planner may see of the repository before any work (#705 plan stage): a bounded list
   * of tracked file names and the README, both read from the SOURCE repository at the task's base
   * commit — never from a tree a harness has held. Every diff driver and textconv is off.
   */
  function projectSnapshot(taskId, { maxFiles = 400, maxReadmeBytes = 8 * 1024 } = {}) {
    const record = read(taskId);
    if (!record || !/^[0-9a-f]{7,64}$/.test(String(record.baseSha || ''))) return { files: [], truncated: false, readme: null };
    let names = [];
    try {
      names = String(run([...HOSTILE_OFF, 'ls-tree', '-r', '--name-only', '-z', record.baseSha], record.repo, gitEnv(), { raw: true, maxBuffer: CHANGE_MAX_BUFFER }) ?? '')
        .split('\0').filter(Boolean);
    } catch { names = []; }
    let readme = null;
    const top = names.find((n) => /^readme(\.(md|markdown|txt|rst))?$/i.test(n));
    if (top) {
      try {
        const text = String(run([...HOSTILE_OFF, 'cat-file', 'blob', `${record.baseSha}:${top}`], record.repo, gitEnv(), { raw: true }) ?? '');
        readme = { path: top, text: Buffer.byteLength(text) > maxReadmeBytes ? Buffer.from(text).subarray(0, maxReadmeBytes).toString('utf8').replace(/\uFFFD$/, '') : text };
      } catch { readme = null; }
    }
    return { files: names.slice(0, maxFiles), truncated: names.length > maxFiles, readme };
  }

  /**
   * Fast-forward the branch the task forked from to the reviewed head (#705, features.codeMerge).
   * Refuses — never forces, never merges with a commit, never touches a working tree — unless ALL
   * of these hold at this moment:
   *   * the claim is cleanly released (no agent holds the tree);
   *   * the task branch's tip in the source is exactly `headSha`, the head that was verified and
   *     reviewed (a branch that moved since is a different change);
   *   * the base branch's tip is still exactly the task's `baseSha` (a base that moved needs a new
   *     review against what is there now);
   *   * `baseSha` is an ancestor of `headSha` (a fast-forward exists);
   *   * the base branch is checked out in NO worktree, the registered repository's own included.
   *     Moving a checked-out branch would rewrite files someone is working in — including ignored
   *     ones a task's commit happens to track — so that case is the owner's to merge by hand.
   * The ref is moved only with a compare-and-swap (`update-ref <base> <reviewed> <baseSha>`), so a
   * concurrent push loses. `mergePreflight` runs every check without moving anything.
   * Returns `{ ok: true, baseBranch, from, to, recordFailed? }` or `{ ok: false, code, reason }`;
   * never throws. `recordFailed` means the branch DID move but noevia's own record of it did not
   * save.
   */
  function mergeChecks(taskId, reviewed) {
    const no = (code, reason) => ({ ok: false, code, reason });
    let record;
    try { record = read(taskId); } catch { return no('invalid', 'Invalid task id.'); }
    if (!record) return no('no_workspace', 'The task holds no workspace record.');
    if (record.status !== 'released') return no('not_released', `The workspace is ${record.status}, so nothing is merged.`);
    if (!FULL_SHA.test(String(reviewed || ''))) return no('bad_sha', 'A merge needs the full reviewed commit id.');
    if (!FULL_SHA.test(String(record.baseSha || ''))) return no('no_base', 'The task recorded no base commit.');
    const base = record.baseBranch;
    if (typeof base !== 'string' || !BRANCH_NAME_OK(base)) return no('no_base_branch', 'The task did not fork from a named branch, so there is nothing to fast-forward.');
    if (base === record.branch) return no('no_base_branch', 'The task branch is its own base.');
    const git = (args) => run([...HOSTILE_OFF, ...args], record.repo, gitEnv());
    const tip = (ref) => { try { return git(['rev-parse', '--verify', '--quiet', `refs/heads/${ref}^{commit}`]) || null; } catch { return null; } };
    if (tip(record.branch) !== reviewed) return no('head_moved', 'The task branch is no longer at the reviewed commit, so it was not merged.');
    if (tip(base) !== record.baseSha) return no('base_moved', `${base} has moved since the task forked from it, so the change was not merged. Review it again against the new base.`);
    try { git(['merge-base', '--is-ancestor', record.baseSha, reviewed]); }
    catch { return no('not_fast_forward', 'The reviewed head does not build on the base, so it cannot be fast-forwarded.'); }
    const checkedOut = [];
    try {
      let at = null;
      for (const line of git(['worktree', 'list', '--porcelain']).split('\n')) {
        if (line.startsWith('worktree ')) at = line.slice(9);
        else if (line === `branch refs/heads/${base}` && at) checkedOut.push(at);
      }
    } catch { return no('unreadable', 'The repository could not say where its branches are checked out.'); }
    if (checkedOut.length) {
      return no('checked_out', `${base} is checked out in ${checkedOut[0]}, so noevia did not move it: that would rewrite files in a working tree. `
        + `To merge it yourself, run there: git merge --ff-only ${reviewed} (the reviewed commit on ${record.branch}).`);
    }
    return { ok: true, record, base, git, tip };
  }

  function mergePreflight(taskId, { headSha: reviewed } = {}) {
    const checked = mergeChecks(taskId, reviewed);
    return checked.ok ? { ok: true, baseBranch: checked.base } : checked;
  }

  function mergeVerified(taskId, { headSha: reviewed } = {}) {
    const checked = mergeChecks(taskId, reviewed);
    if (!checked.ok) return checked;
    const { record, base, git, tip } = checked;
    try { git(['update-ref', '-m', `noevia: fast-forward to reviewed task ${record.taskId}`, `refs/heads/${base}`, reviewed, record.baseSha]); }
    catch { return { ok: false, code: tip(base) === record.baseSha ? 'refused' : 'base_moved', reason: `git refused to fast-forward ${base}; nothing was merged.` }; }
    if (tip(base) !== reviewed) return { ok: false, code: 'refused', reason: `${base} did not end at the reviewed commit.` };
    const merged = { ok: true, baseBranch: base, from: record.baseSha, to: reviewed };
    // The branch has moved: that is the fact. Failing to note it in our own record is reported, not
    // turned into "not merged".
    try { write({ ...record, merged: { baseBranch: base, from: record.baseSha, to: reviewed, at: now() } }); }
    catch { return { ...merged, recordFailed: true }; }
    return merged;
  }

  /**
   * What the verifier (#703, services/code-sandbox/verifier.cjs) should copy for this task: the
   * SOURCE repository and the commit, which must be the task branch's current tip there — never
   * the harness's own tree. Nothing is created here; the verifier makes its own hash-checked copy
   * in its own container from the read-only volume.
   *
   * Refused while the workspace is `held` (an agent turn may still be writing the branch) and for
   * any status but a clean release. Returns `{ source, headSha, branch }`; throws with a `code`:
   * no_workspace, bad_sha, held, not_verifiable, stale_sha.
   */
  function verifyCheckout(taskId, sha) {
    const record = read(taskId);
    if (!record) throw Object.assign(Error('The task holds no workspace record.'), { code: 'no_workspace' });
    const commit = String(sha || '');
    if (!/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(commit)) throw Object.assign(Error('Verification needs a full commit id.'), { code: 'bad_sha' });
    if (record.status === 'held') throw Object.assign(Error('An agent still holds this workspace; release it before verifying.'), { code: 'held' });
    if (record.status !== 'released') {
      throw Object.assign(Error(`The workspace is ${record.status}, so its branch is not verified.`), { code: 'not_verifiable' });
    }
    if (branchHead(record) !== commit) throw Object.assign(Error('That commit is not the current head of the task branch.'), { code: 'stale_sha' });
    return { source: record.repo, headSha: commit, branch: record.branch };
  }

  /** The task branch's tip in the SOURCE repository now (#705 stale-revision check), or null. */
  function branchTip(taskId) {
    let record;
    try { record = read(taskId); } catch { return null; }
    return record ? branchHead(record) : null;
  }

  // `owner` is public so anything else noevia writes into a workspace (the harness's own
  // config file) can be handed over the same way the worktree is.
  return { claim, reclaim, release, recover, contains, headSha, change, projectSnapshot, mergePreflight, mergeVerified, branchTip, verifyCheckout, get: read, list, root, owner, BRANCH_PREFIX };
}

/**
 * Recursive chown, so the harness owns the tree and git's own files inside it; with `seal`, so
 * noevia owns it again and nobody else can change it while noevia reads and commits it.
 *
 * Walked through directory descriptors (dir-fd.cjs), never by path and never through a link,
 * because the harness may still be running (#2529): a directory swapped for a link, or for
 * another directory, between the look and the open is refused, and the walk stops. Handing over,
 * a directory is given away only after everything in it, so nothing can be planted ahead of the
 * walk in a tree noevia made. Taking back (`seal`), a directory is taken and loses group and
 * other write before it is read, so nothing can be added behind the walk; its regular files lose
 * them too. A regular file with a second link is left as it is: the other name may be anywhere.
 */
function defaultChown(target, uid, gid, { seal = false } = {}) {
  requireProc();
  const { O_RDONLY, O_NOFOLLOW, O_NONBLOCK } = fs.constants;
  // Group and other write go, and so do setuid, setgid and sticky: the kernel clears setuid and
  // setgid on chown, and putting them back on a file that is now noevia's would make a root-owned
  // setuid program out of whatever the harness wrote.
  const strip = (mode) => mode & 0o0755;
  const walk = (fd, shown, depth) => {
    if (depth > 256) throw Error(`${shown} is nested too deeply to hand over`);
    const take = () => { fs.fchownSync(fd, uid, gid); if (seal) fs.fchmodSync(fd, strip(fs.fstatSync(fd).mode)); };
    if (seal) take();
    for (const name of fs.readdirSync(at(fd), { encoding: 'buffer' })) {
      const entry = at(fd, name), where = path.join(shown, name.toString());
      const st = fs.lstatSync(entry);
      if (st.isDirectory()) {
        let child;
        try { child = openChild(fd, name, st); }
        catch (e) { throw e.swapped ? Error(`${where}: ${e.message}`) : e; }
        try { walk(child, where, depth + 1); } finally { fs.closeSync(child); }
      } else if (st.isFile()) {
        if (st.nlink > 1) continue;
        // O_NONBLOCK: an entry swapped for a fifo must not hang the walk; it fails the check below.
        const file = fs.openSync(entry, O_RDONLY | O_NOFOLLOW | O_NONBLOCK);
        try {
          const now = fs.fstatSync(file);
          if (now.isFile() && now.dev === st.dev && now.ino === st.ino && now.nlink === 1) {
            fs.fchownSync(file, uid, gid);
            if (seal) fs.fchmodSync(file, strip(now.mode));
          }
        } finally { fs.closeSync(file); }
      } else {
        // A link, fifo or socket: the entry itself, never what it names.
        fs.lchownSync(entry, uid, gid);
      }
    }
    if (!seal) take();
  };
  const top = openDir(target);
  try { walk(top, path.basename(target), 0); } finally { fs.closeSync(top); }
}

/**
 * Remove a tree the harness may still be changing (#2529). `fs.rmSync` re-reads every directory
 * by path, so a directory swapped for a link while it runs is followed and the files behind the
 * link are deleted. This unlinks only entries of directories it holds open, reached without a
 * link. Without /proc (not Linux) only a same-user deployment is possible, which has no other
 * user to race, and `fs.rmSync` is used as before.
 */
function removeTree(target) {
  try { requireProc(); } catch { fs.rmSync(target, { recursive: true, force: true }); return; }
  let top;
  try { top = openDir(target); }
  catch (e) {
    if (e.code === 'ENOENT') return;
    // A file or a link at the top: remove the entry itself.
    if (e.code === 'ENOTDIR' || e.code === 'ELOOP') { fs.unlinkSync(target); return; }
    throw e;
  }
  const empty = (fd, depth) => {
    if (depth > 256) throw Error('the tree is nested too deeply to remove');
    for (const name of fs.readdirSync(at(fd), { encoding: 'buffer' })) {
      const entry = at(fd, name);
      let st; try { st = fs.lstatSync(entry); } catch { continue; }
      if (!st.isDirectory()) { try { fs.unlinkSync(entry); } catch (e) { if (e.code !== 'ENOENT') throw e; } continue; }
      const child = openChild(fd, name, st);
      try { empty(child, depth + 1); } finally { fs.closeSync(child); }
      fs.rmdirSync(entry);
    }
  };
  try { empty(top, 0); } finally { fs.closeSync(top); }
  fs.rmdirSync(target);
}

module.exports = { gitEnv, createCodeWorkspaces, defaultChown, removeTree, BRANCH_PREFIX };
