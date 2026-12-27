'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { execFileSync, spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const { runBatch, verifyTree } = require('./batch-run.cjs');
const CLI = path.join(__dirname, 'batch-run.cjs');

function git(cwd, args) {
  return execFileSync('git', args, {
    cwd,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();
}

function makeTempRepo(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'batch-run-test-'));
  t.after(() => {
    fs.rmSync(dir, { recursive: true, force: true });
  });
  git(dir, ['init', '-b', 'main']);
  git(dir, ['config', 'user.name', 'Test User']);
  git(dir, ['config', 'user.email', 'test@example.invalid']);
  fs.writeFileSync(path.join(dir, 'README.md'), 'base\n', 'utf8');
  fs.writeFileSync(path.join(dir, 'check.js'), [
    "'use strict';",
    "const fs = require('node:fs');",
    "const files = fs.readdirSync('.').filter((f) => f.endsWith('.txt'));",
    "for (const f of files) {",
    "  const body = fs.readFileSync(f, 'utf8');",
    "  if (body.includes('FAIL')) {",
    "    console.error('planted fault in ' + f);",
    "    process.exit(1);",
    "  }",
    "}",
    "process.exit(0);",
    '',
  ].join('\n'), 'utf8');
  git(dir, ['add', '.']);
  git(dir, ['commit', '-m', 'base']);
  return dir;
}

function addBranch(repo, branchName, files) {
  git(repo, ['checkout', '-q', '-b', branchName, 'main']);
  for (const [name, content] of Object.entries(files)) {
    fs.writeFileSync(path.join(repo, name), content, 'utf8');
  }
  git(repo, ['add', '.']);
  git(repo, ['commit', '-q', '-m', `commit ${branchName}`]);
  const sha = git(repo, ['rev-parse', 'HEAD']);
  git(repo, ['checkout', '-q', 'main']);
  return sha;
}

function worktreeCount(repo) {
  const out = git(repo, ['worktree', 'list', '--porcelain']);
  return out.split('\n').filter((line) => line.startsWith('worktree ')).length;
}

function isPidAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err && err.code === 'EPERM';
  }
}

test('batches 3 clean candidates in 1 run and verifies exact tree SHA', async (t) => {
  const repo = makeTempRepo(t);
  const sha1 = addBranch(repo, 'feat/one', { 'one.txt': 'ok one\n' });
  const sha2 = addBranch(repo, 'feat/two', { 'two.txt': 'ok two\n' });
  const sha3 = addBranch(repo, 'feat/three', { 'three.txt': 'ok three\n' });
  const counterFile = path.join(repo, '.git', 'run-count.log');

  const baseBefore = git(repo, ['rev-parse', 'main']);
  const wtBefore = worktreeCount(repo);

  const receipt = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/one', 'feat/two', 'feat/three'],
    cmd: `echo run >> "${counterFile}" && node check.js`,
  });

  assert.equal(receipt.ok, true);
  assert.equal(receipt.status, 'pass');
  assert.equal(receipt.runs, 1);
  assert.equal(receipt.baseSha, baseBefore);
  assert.match(receipt.joinedTree, /^[0-9a-f]{40}$/);
  assert.deepEqual(receipt.passed, ['feat/one', 'feat/two', 'feat/three']);
  assert.deepEqual(receipt.culprits, []);
  assert.deepEqual(receipt.candidates.map((c) => c.sha), [sha1, sha2, sha3]);
  assert.equal(receipt.worktreeRemoved, true);
  assert.equal(worktreeCount(repo), wtBefore);
  assert.equal(git(repo, ['rev-parse', 'main']), baseBefore);

  const invocations = fs.readFileSync(counterFile, 'utf8').trim().split('\n').length;
  assert.equal(invocations, 1);

  // Merge all 3 into main and confirm verify-tree passes.
  git(repo, ['merge', '--no-edit', '--no-ff', 'feat/one', 'feat/two', 'feat/three']);
  const match = verifyTree({ repo, testedTree: receipt.joinedTree, target: 'main' });
  assert.equal(match.ok, true);
  assert.equal(match.status, 'match');
  assert.equal(match.targetTree, receipt.joinedTree);

  // Diverge main by 1 byte and confirm verify-tree fails.
  fs.writeFileSync(path.join(repo, 'one.txt'), 'ok one!\n', 'utf8');
  git(repo, ['add', 'one.txt']);
  git(repo, ['commit', '-q', '-m', 'one-byte drift']);
  const mismatch = verifyTree({ repo, testedTree: receipt.joinedTree, target: 'main' });
  assert.equal(mismatch.ok, false);
  assert.equal(mismatch.status, 'mismatch');
  assert.notEqual(mismatch.targetTree, receipt.joinedTree);
});

test('bisects planted fault in candidate #2 of 4 and proves #1, #3, #4 pass', async (t) => {
  const repo = makeTempRepo(t);
  addBranch(repo, 'feat/cand-1', { 'c1.txt': 'clean\n' });
  addBranch(repo, 'feat/cand-2', { 'c2.txt': 'FAIL\n' });
  addBranch(repo, 'feat/cand-3', { 'c3.txt': 'clean\n' });
  addBranch(repo, 'feat/cand-4', { 'c4.txt': 'clean\n' });
  const wtBefore = worktreeCount(repo);

  const receipt = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/cand-1', 'feat/cand-2', 'feat/cand-3', 'feat/cand-4'],
    cmd: 'node check.js',
  });

  assert.equal(receipt.ok, false);
  assert.equal(receipt.status, 'fail');
  assert.deepEqual(receipt.culprits, ['feat/cand-2']);
  assert.deepEqual(receipt.passed, ['feat/cand-1', 'feat/cand-3', 'feat/cand-4']);
  assert.equal(receipt.baseFailed, false);
  assert.equal(receipt.runs, 5);
  assert.equal(receipt.bisectSteps.length, 4);
  assert.equal(worktreeCount(repo), wtBefore);

  const byRef = Object.fromEntries(receipt.candidates.map((c) => [c.ref, c.status]));
  assert.deepEqual(byRef, {
    'feat/cand-1': 'pass',
    'feat/cand-2': 'culprit',
    'feat/cand-3': 'pass',
    'feat/cand-4': 'pass',
  });
});

test('bisects 8 candidates in fewer runs than testing each solo', async (t) => {
  const repo = makeTempRepo(t);
  const refs = [];
  for (let i = 1; i <= 8; i += 1) {
    const ref = `feat/n-${i}`;
    refs.push(ref);
    addBranch(repo, ref, { [`n${i}.txt`]: i === 3 ? 'FAIL\n' : 'clean\n' });
  }

  const receipt = await runBatch({
    repo,
    base: 'main',
    refs,
    cmd: 'node check.js',
  });

  assert.equal(receipt.ok, false);
  assert.deepEqual(receipt.culprits, ['feat/n-3']);
  assert.equal(receipt.passed.length, 7);
  assert.equal(receipt.runs, 7); // Fewer than N+1=9.
});

test('reports merge conflict cleanly and removes temp worktree', async (t) => {
  const repo = makeTempRepo(t);
  addBranch(repo, 'feat/conflict-a', { 'README.md': 'version A\n' });
  addBranch(repo, 'feat/conflict-b', { 'README.md': 'version B\n' });
  addBranch(repo, 'feat/clean-c', { 'c.txt': 'clean\n' });
  const wtBefore = worktreeCount(repo);

  const receipt = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/conflict-a', 'feat/conflict-b', 'feat/clean-c'],
    cmd: 'node check.js',
  });

  assert.equal(receipt.ok, false);
  assert.equal(receipt.status, 'conflict');
  assert.equal(receipt.runs, 0);
  assert.equal(receipt.conflicts.length, 1);
  assert.equal(receipt.conflicts[0].ref, 'feat/conflict-b');
  assert.deepEqual(receipt.conflicts[0].conflictFiles, ['README.md']);
  assert.equal(receipt.worktreeRemoved, true);
  assert.equal(worktreeCount(repo), wtBefore);

  // With --skip-conflicts, the clean candidates still merge and pass.
  const skippedReceipt = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/conflict-a', 'feat/conflict-b', 'feat/clean-c'],
    cmd: 'node check.js',
    skipConflicts: true,
  });

  assert.equal(skippedReceipt.ok, true);
  assert.equal(skippedReceipt.runs, 1);
  assert.deepEqual(skippedReceipt.includedRefs, ['feat/conflict-a', 'feat/clean-c']);
  assert.deepEqual(skippedReceipt.conflicts.map((c) => c.ref), ['feat/conflict-b']);
  assert.equal(worktreeCount(repo), wtBefore);
});

test('batch size 1 behaves like a solo run (way back)', async (t) => {
  const repo = makeTempRepo(t);
  addBranch(repo, 'feat/solo-ok', { 'solo.txt': 'ok\n' });
  addBranch(repo, 'feat/solo-bad', { 'solo.txt': 'FAIL\n' });

  const passRes = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/solo-ok'],
    cmd: 'node check.js',
  });
  assert.equal(passRes.ok, true);
  assert.equal(passRes.runs, 1);
  assert.deepEqual(passRes.passed, ['feat/solo-ok']);
  assert.equal(verifyTree({ repo, testedTree: passRes.joinedTree, target: 'feat/solo-ok' }).ok, true);

  const failRes = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/solo-bad'],
    cmd: 'node check.js',
  });
  assert.equal(failRes.ok, false);
  assert.equal(failRes.runs, 1);
  assert.deepEqual(failRes.culprits, ['feat/solo-bad']);
  assert.equal(failRes.bisectSteps.length, 0);
});

test('times out hung command and reaps spawned child process group', async (t) => {
  const repo = makeTempRepo(t);
  addBranch(repo, 'feat/hang', { 'hang.txt': 'ok\n' });
  const pidFile = path.join(repo, '.git', 'hung-child.pid');
  const wtBefore = worktreeCount(repo);

  const cmd = `sleep 60 & echo $! > "${pidFile}"; wait`;
  const receipt = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/hang'],
    cmd,
    timeout: 1,
  });

  assert.equal(receipt.ok, false);
  assert.equal(receipt.status, 'timeout');
  assert.equal(receipt.batchRun.timedOut, true);
  assert.equal(receipt.worktreeRemoved, true);
  assert.equal(worktreeCount(repo), wtBefore);

  const childPid = Number(fs.readFileSync(pidFile, 'utf8').trim());
  assert.ok(Number.isInteger(childPid) && childPid > 0, `expected valid pid, got ${childPid}`);
  // Give the OS a brief moment to reap the SIGKILLed process.
  await new Promise((r) => setTimeout(r, 150));
  assert.equal(isPidAlive(childPid), false, `expected child pid ${childPid} to be reaped`);
});

test('detects interaction failure when halves pass solo but fail combined', async (t) => {
  const repo = makeTempRepo(t);
  addBranch(repo, 'feat/pair-a', { 'a.txt': 'present\n' });
  addBranch(repo, 'feat/pair-b', { 'b.txt': 'present\n' });

  const cmd = `node -e "const fs=require('fs'); process.exit(fs.existsSync('a.txt') && fs.existsSync('b.txt') ? 1 : 0);"`;
  const receipt = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/pair-a', 'feat/pair-b'],
    cmd,
  });

  assert.equal(receipt.ok, false);
  assert.equal(receipt.status, 'interaction');
  assert.deepEqual(receipt.culprits, []);
  assert.deepEqual(receipt.passed, []);
  assert.deepEqual(receipt.interactions, [{ refs: ['feat/pair-a', 'feat/pair-b'] }]);
  assert.equal(receipt.runs, 3);
  const byRef = Object.fromEntries(receipt.candidates.map((c) => [c.ref, c.status]));
  assert.deepEqual(byRef, { 'feat/pair-a': 'interaction', 'feat/pair-b': 'interaction' });
});

test('marks base-fail without blaming candidates when base itself fails', async (t) => {
  const repo = makeTempRepo(t);
  fs.writeFileSync(path.join(repo, 'broken-base.txt'), 'FAIL\n', 'utf8');
  git(repo, ['add', 'broken-base.txt']);
  git(repo, ['commit', '-q', '-m', 'break base']);
  addBranch(repo, 'feat/innocent-1', { 'i1.txt': 'ok\n' });
  addBranch(repo, 'feat/innocent-2', { 'i2.txt': 'ok\n' });

  const receipt = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/innocent-1', 'feat/innocent-2'],
    cmd: 'node check.js',
  });

  assert.equal(receipt.ok, false);
  assert.equal(receipt.status, 'base-fail');
  assert.equal(receipt.baseFailed, true);
  assert.deepEqual(receipt.culprits, []);
  assert.deepEqual(receipt.passed, []);
  const byRef = Object.fromEntries(receipt.candidates.map((c) => [c.ref, c.status]));
  assert.deepEqual(byRef, { 'feat/innocent-1': 'base-fail', 'feat/innocent-2': 'base-fail' });
});

test('verify-tree returns mismatch (exit 1 + valid JSON) for missing cross-machine/post-GC tree SHA', async (t) => {
  const repo = makeTempRepo(t);
  const absentTreeSha = 'deadbeef'.repeat(5);

  const apiRes = verifyTree({ repo, testedTree: absentTreeSha, target: 'main' });
  assert.equal(apiRes.ok, false);
  assert.equal(apiRes.status, 'mismatch');
  assert.equal(apiRes.testedTree, absentTreeSha);

  const cliRes = spawnSync(
    process.execPath,
    [CLI, '--verify-tree', '--repo', repo, '--tested-tree', absentTreeSha, '--target', 'main', '--json'],
    { encoding: 'utf8' }
  );
  assert.equal(cliRes.status, 1, cliRes.stderr);
  const parsed = JSON.parse(cliRes.stdout);
  assert.equal(parsed.ok, false);
  assert.equal(parsed.status, 'mismatch');
  assert.equal(parsed.testedTree, absentTreeSha);
});

test('detaches signal handlers cleanly across repeated programmatic runs', async (t) => {
  const repo = makeTempRepo(t);
  addBranch(repo, 'feat/sig-1', { 's1.txt': 'ok\n' });
  const beforeSigint = process.listenerCount('SIGINT');
  const beforeSigterm = process.listenerCount('SIGTERM');

  const r1 = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/sig-1'],
    cmd: 'node check.js',
    installSignals: true,
  });
  const r2 = await runBatch({
    repo,
    base: 'main',
    refs: ['feat/sig-1'],
    cmd: 'node check.js',
    installSignals: true,
  });
  assert.equal(r1.ok, true);
  assert.equal(r2.ok, true);
  assert.equal(process.listenerCount('SIGINT'), beforeSigint);
  assert.equal(process.listenerCount('SIGTERM'), beforeSigterm);
});

test('CLI emits valid JSON and expected exit codes', async (t) => {
  const repo = makeTempRepo(t);
  addBranch(repo, 'feat/cli-1', { 'one.txt': 'ok\n' });
  addBranch(repo, 'feat/cli-2', { 'two.txt': 'ok\n' });

  const passCli = spawnSync(
    process.execPath,
    [CLI, '--repo', repo, '--base', 'main', '--refs', 'feat/cli-1,feat/cli-2', '--cmd', 'node check.js', '--json'],
    { encoding: 'utf8' }
  );
  assert.equal(passCli.status, 0, passCli.stderr);
  const parsed = JSON.parse(passCli.stdout);
  assert.equal(parsed.ok, true);
  assert.equal(parsed.runs, 1);

  git(repo, ['merge', '--no-edit', '--no-ff', 'feat/cli-1', 'feat/cli-2']);
  const verifyOk = spawnSync(
    process.execPath,
    [CLI, '--verify-tree', '--repo', repo, '--tested-tree', parsed.joinedTree, '--target', 'main', '--json'],
    { encoding: 'utf8' }
  );
  assert.equal(verifyOk.status, 0, verifyOk.stderr);
  assert.equal(JSON.parse(verifyOk.stdout).ok, true);

  fs.writeFileSync(path.join(repo, 'one.txt'), 'ok!\n', 'utf8');
  git(repo, ['add', 'one.txt']);
  git(repo, ['commit', '-q', '-m', 'drift']);
  const verifyBad = spawnSync(
    process.execPath,
    [CLI, '--verify-tree', '--repo', repo, '--tested-tree', parsed.joinedTree, '--target', 'main', '--json'],
    { encoding: 'utf8' }
  );
  assert.equal(verifyBad.status, 1);
  assert.equal(JSON.parse(verifyBad.stdout).ok, false);

  const badArgs = spawnSync(process.execPath, [CLI, '--repo', repo], { encoding: 'utf8' });
  assert.equal(badArgs.status, 2);
});
