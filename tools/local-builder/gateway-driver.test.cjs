'use strict';

const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const net = require('node:net');
const fs = require('node:fs');
const fsp = require('node:fs/promises');
const http = require('node:http');
const { once } = require('node:events');
const { tmpdir } = require('node:os');
const path = require('node:path');
const { test } = require('node:test');

const { createShim, readTokenFile, adaptQueue } = require('./shim.cjs');
const { runBuilder } = require('./loop.cjs');
const { createGateClient } = require('./lib/clients.cjs');
const { createDriver, computeDiff, safeResolve, buildBwrapRuntimeBinds } = require('./lib/driver.cjs');

test('readTokenFile requires 0600 mode and single-line non-empty token', async () => {
  const dir = await fsp.mkdtemp(path.join(tmpdir(), 'lb-tok-'));
  try {
    const good = path.join(dir, 'good.tok');
    await fsp.writeFile(good, 'nvs_test_secret_123\n', { mode: 0o600 });
    await fsp.chmod(good, 0o600);
    assert.equal(readTokenFile(good), 'nvs_test_secret_123');

    const wide = path.join(dir, 'wide.tok');
    await fsp.writeFile(wide, 'nvs_test_secret_123\n', { mode: 0o644 });
    await fsp.chmod(wide, 0o644);
    assert.throws(() => readTokenFile(wide), /0600/);

    const empty = path.join(dir, 'empty.tok');
    await fsp.writeFile(empty, '   \n', { mode: 0o600 });
    await fsp.chmod(empty, 0o600);
    assert.throws(() => readTokenFile(empty), /single-line/);
  } finally {
    await fsp.rm(dir, { recursive: true, force: true });
  }
});

test('adaptQueue maps /api/inference/queue counts to activity shape', () => {
  assert.deepEqual(adaptQueue(JSON.stringify({ waiting: 0, userWaiting: 0, running: 0, swapping: 0 })), {
    others_active: false,
    seconds_since: null,
    queue: { waiting: 0, userWaiting: 0, running: 0, swapping: 0 },
  });
  assert.equal(adaptQueue(JSON.stringify({ waiting: 1, userWaiting: 1, running: 1, swapping: 0 })).others_active, true);
  assert.equal(adaptQueue(JSON.stringify({ waiting: 0, userWaiting: 0, running: 0, swapping: 1 })).others_active, true);
  const busy = adaptQueue(JSON.stringify({ waiting: 0, userWaiting: 0, running: 1, swapping: 0 }));
  assert.equal(busy.others_active, false);
  assert.equal(busy.seconds_since, 0);
});

test('shim sends bearer token from 0600 file and adapts /api/inference/queue', async () => {
  const dir = await fsp.mkdtemp(path.join(tmpdir(), 'lb-shim-gw-'));
  const tokFile = path.join(dir, 'svc.tok');
  await fsp.writeFile(tokFile, 'nvs_synthetic_token_abc\n', { mode: 0o600 });
  await fsp.chmod(tokFile, 0o600);

  const seen = [];
  let userWaiting = 0;
  const upstream = http.createServer((req, res) => {
    seen.push({ method: req.method, url: req.url, auth: req.headers.authorization });
    if (req.url === '/v1/models') {
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({ object: 'list', data: [{ id: 'auto' }, { id: 'smart' }, { id: 'local-1' }] }));
    }
    if (req.url === '/api/inference/queue') {
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({ waiting: userWaiting, userWaiting, running: 0, swapping: 0 }));
    }
    res.writeHead(404).end();
  });
  upstream.listen(0, '127.0.0.1');
  await once(upstream, 'listening');

  const logs = [];
  const shim = createShim({
    upstream: `http://127.0.0.1:${upstream.address().port}`,
    tokenFile: tokFile,
    queuePath: '/api/inference/queue',
    log: line => logs.push(line),
  });
  shim.listen(0, '127.0.0.1');
  await once(shim, 'listening');
  const base = `http://127.0.0.1:${shim.address().port}`;

  try {
    const mRes = await fetch(base + '/v1/models');
    assert.equal(mRes.status, 200);
    const mJson = await mRes.json();
    assert.ok(mJson.data.some(x => x.id === 'smart'));

    const aRes = await fetch(base + '/activity');
    assert.equal(aRes.status, 200);
    const aJson = await aRes.json();
    assert.equal(aJson.others_active, false);
    assert.equal(aJson.seconds_since, null);

    userWaiting = 2;
    const aRes2 = await fetch(base + '/activity');
    const aJson2 = await aRes2.json();
    assert.equal(aJson2.others_active, true);

    assert.equal(seen.length, 3);
    assert.ok(seen.every(s => s.auth === 'Bearer nvs_synthetic_token_abc'));
    assert.equal(seen[1].url, '/api/inference/queue');
    assert.ok(logs.every(l => !l.includes('nvs_synthetic_token_abc')));
  } finally {
    shim.close();
    upstream.close();
    await fsp.rm(dir, { recursive: true, force: true });
  }
});

test('loop in gateway mode accepts multi-model /v1/models containing configured role', async () => {
  const files = new Map();
  let now = 1;
  const z = (...fields) => fields.join('\0') + '\0';
  const gate = createGateClient('http://127.0.0.1:1/v1', async url => {
    const p = new URL(url).pathname;
    if (p === '/v1/models') {
      return Response.json({ object: 'list', data: [{ id: 'auto' }, { id: 'smart' }, { id: 'fast' }] });
    }
    return Response.json({ others_active: false, seconds_since: 901 });
  });
  const code = await runBuilder(
    { role: 'smart', roles: { smart: 'smart' }, gateway: true, baseUrl: 'http://127.0.0.1:1/v1', minIdleSeconds: 0 },
    { kind: 'fix', text: 'Fix synthetic widget', paths: ['src/widget.cjs'], files: [] },
    {
      gate,
      clock: { now: () => now, wait: async ms => { now += ms; }, timeout: () => new AbortController().signal },
      pi: {
        kill: async () => {},
        configure: async spec => assert.equal(spec.modelId, 'smart'),
        prompt: async () => ({ edited: true }),
      },
      fs: {
        read: async name => files.get(name),
        write: async (name, content) => files.set(name, content),
        diff: async () => ({
          nameStatus: z('M', 'src/widget.cjs'),
          rawMode: z(':100644 100644 abcd efab M', 'src/widget.cjs'),
          lines: 2,
          text: '+ok',
        }),
        lstat: async () => ({ isSymbolicLink: () => false }),
      },
      stateFiles: {
        read: async name => files.get('state:' + name),
        write: async (name, content) => files.set('state:' + name, content),
      },
      runTest: async () => ({ code: 0, output: 'ok' }),
    },
  );
  assert.equal(code, 0);
});

test('driver computes diffs, blocks traversal, and runs tests', async () => {
  const root = await fsp.mkdtemp(path.join(tmpdir(), 'lb-drv-'));
  const baseDir = path.join(root, 'base');
  const workDir = path.join(root, 'work');
  const stateDir = path.join(root, 'state');
  await fsp.mkdir(path.join(baseDir, 'src'), { recursive: true });
  await fsp.mkdir(path.join(workDir, 'src'), { recursive: true });
  await fsp.mkdir(stateDir, { recursive: true });
  await fsp.writeFile(path.join(baseDir, 'src', 'a.js'), 'const x = 1;\n');
  await fsp.writeFile(path.join(workDir, 'src', 'a.js'), 'const x = 1;\n');

  try {
    assert.throws(() => safeResolve(workDir, '../escape'), /escapes/);
    assert.throws(() => safeResolve(workDir, '/etc/passwd'), /relative/);

    const drv = await createDriver({
      baseDir,
      workDir,
      stateDir,
      testCmd: 'node -e "process.exit(0)"',
    });
    await drv.fs.write('PLAN.md', 'scratch should be ignored\n');
    await drv.fs.write('src/a.js', 'const x = 2;\n');
    const diff = await drv.fs.diff();
    assert.equal(diff.nameStatus, 'M\0src/a.js\0');
    assert.ok(diff.lines >= 1);

    const res = await drv.runTest({});
    assert.equal(res.code, 0);
  } finally {
    await fsp.rm(root, { recursive: true, force: true });
  }
});

const RUN_TRIAL_SH = path.join(__dirname, 'run-trial.sh');

function findOnPath(cmd) {
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    if (!dir) continue;
    const full = path.join(dir, cmd);
    try {
      fs.accessSync(full, fs.constants.X_OK);
      return full;
    } catch { /* keep searching */ }
  }
  return null;
}

async function makeFakeBin(dir, { fakeDate = false, fakeBwrap = false } = {}) {
  await fsp.mkdir(dir, { recursive: true });
  await fsp.symlink(process.execPath, path.join(dir, 'node'));
  for (const cmd of ['bash', 'sh', 'curl', 'seq', 'sleep', 'dirname', 'mkdir', 'rm', 'cp', 'env', 'cat']) {
    const found = findOnPath(cmd);
    if (found) await fsp.symlink(found, path.join(dir, cmd));
  }
  if (fakeDate) {
    const script = `#!${process.execPath}
'use strict';
const args = process.argv.slice(2);
const utc = args.includes('-u') || args.includes('--utc');
const fmt = args.find(a => a.startsWith('+')) || '+%H%M';
const d = process.env.FAKE_DATE_ISO ? new Date(process.env.FAKE_DATE_ISO) : new Date();
if (fmt === '+%s') {
  console.log(Math.floor(d.getTime() / 1000));
} else if (fmt === '+%H%M') {
  const tz = utc ? 'UTC' : (process.env.TZ || 'UTC');
  const parts = Object.fromEntries(
    new Intl.DateTimeFormat('en-US', {
      timeZone: tz,
      hourCycle: 'h23',
      hour: '2-digit',
      minute: '2-digit',
    }).formatToParts(d).map(p => [p.type, p.value])
  );
  console.log(parts.hour + parts.minute);
} else {
  console.log(d.toISOString().replace(/\\.\\d+Z$/, 'Z'));
}
`;
    const target = path.join(dir, 'date');
    await fsp.writeFile(target, script, { mode: 0o755 });
  } else {
    const realDate = findOnPath('date');
    if (realDate) await fsp.symlink(realDate, path.join(dir, 'date'));
  }
  if (fakeBwrap) {
    const target = path.join(dir, 'bwrap');
    await fsp.writeFile(target, '#!/usr/bin/env bash\necho "FAKE_BWRAP:$*"\nexit 0\n', { mode: 0o755 });
  }
}

function runScript(cmd, args, { env, cwd } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, { env, cwd, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', c => { stdout += c.toString('utf8'); });
    child.stderr.on('data', c => { stderr += c.toString('utf8'); });
    child.on('error', reject);
    child.on('close', code => resolve({ code: code ?? 1, stdout, stderr }));
  });
}

async function freePort() {
  const srv = net.createServer();
  srv.listen(0, '127.0.0.1');
  await once(srv, 'listening');
  const { port } = srv.address();
  await new Promise(resolve => srv.close(resolve));
  return port;
}

test('driver fs.read, fs.write, and fs.lstat block symlink escapes outside worktree', async () => {
  const root = await fsp.mkdtemp(path.join(tmpdir(), 'lb-sym-'));
  const outsideDir = path.join(root, 'outside');
  const workDir = path.join(root, 'work');
  const stateDir = path.join(root, 'state');
  await fsp.mkdir(outsideDir, { recursive: true });
  await fsp.mkdir(workDir, { recursive: true });
  await fsp.mkdir(stateDir, { recursive: true });

  const outsideFile = path.join(outsideDir, 'secret.txt');
  await fsp.writeFile(outsideFile, 'outside-secret\n');
  await fsp.symlink(outsideFile, path.join(workDir, 'link-file'));
  await fsp.symlink(outsideDir, path.join(workDir, 'link-dir'));
  await fsp.symlink(path.join(outsideDir, 'pwned.txt'), path.join(workDir, 'link-new'));

  try {
    const drv = await createDriver({ baseDir: workDir, workDir, stateDir });

    await assert.rejects(() => drv.fs.read('link-file'), err => err.code === 'DENIED');
    await assert.rejects(() => drv.fs.read('link-dir/secret.txt'), err => err.code === 'DENIED');

    await assert.rejects(() => drv.fs.write('link-dir/pwned.txt', 'evil\n'), err => err.code === 'DENIED');
    assert.equal(fs.existsSync(path.join(outsideDir, 'pwned.txt')), false);

    await assert.rejects(() => drv.fs.write('link-file', 'overwritten\n'), err => err.code === 'DENIED');
    assert.equal(await fsp.readFile(outsideFile, 'utf8'), 'outside-secret\n');
    assert.equal((await fsp.lstat(path.join(workDir, 'link-file'))).isSymbolicLink(), true);

    await assert.rejects(() => drv.fs.write('link-new', 'created-outside\n'), err => err.code === 'DENIED');
    assert.equal(fs.existsSync(path.join(outsideDir, 'pwned.txt')), false);

    await assert.rejects(() => drv.fs.lstat('link-dir/secret.txt'), err => err.code === 'DENIED');
    assert.equal((await drv.fs.lstat('link-file')).isSymbolicLink(), true);

    await drv.fs.write('nested/ok.txt', 'inside-ok\n');
    assert.equal(await drv.fs.read('nested/ok.txt'), 'inside-ok\n');
  } finally {
    await fsp.rm(root, { recursive: true, force: true });
  }
});

test('run-trial.sh defaults to bwrap and refuses when missing unless --unsandboxed-i-know, and driver defaults to bwrap', async () => {
  const root = await fsp.mkdtemp(path.join(tmpdir(), 'lb-sbx-'));
  const binNoBwrap = path.join(root, 'bin-nobwrap');
  const binWithBwrap = path.join(root, 'bin-bwrap');
  const trialDir = path.join(root, 'trial');
  const wtRoot = path.join(root, 'wt');
  const stateDir = path.join(root, 'state');
  const workDir = path.join(root, 'work');
  const tokFile = path.join(root, 'svc.tok');
  await makeFakeBin(binNoBwrap, { fakeBwrap: false });
  await makeFakeBin(binWithBwrap, { fakeBwrap: true });
  await fsp.mkdir(trialDir, { recursive: true });
  await fsp.mkdir(wtRoot, { recursive: true });
  await fsp.mkdir(stateDir, { recursive: true });
  await fsp.mkdir(workDir, { recursive: true });
  await fsp.writeFile(tokFile, 'nvs_synthetic_sbx_tok\n', { mode: 0o600 });
  await fsp.chmod(tokFile, 0o600);

  const upstream = http.createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'application/json' });
    if (req.url === '/v1/models') {
      return res.end(JSON.stringify({ object: 'list', data: [{ id: 'smart' }] }));
    }
    if (req.url === '/api/inference/queue') {
      return res.end(JSON.stringify({ waiting: 0, userWaiting: 0, running: 0, swapping: false }));
    }
    res.writeHead(404).end();
  });
  upstream.listen(0, '127.0.0.1');
  await once(upstream, 'listening');
  const gwUrl = `http://127.0.0.1:${upstream.address().port}`;
  const origPath = process.env.PATH;

  try {
    const port1 = await freePort();
    const resDefault = await runScript(path.join(binNoBwrap, 'bash'), [
      RUN_TRIAL_SH,
      '--gateway', gwUrl,
      '--token-file', tokFile,
      '--trial-dir', trialDir,
      '--worktree-root', wtRoot,
      '--shim-port', String(port1),
      '--skip-window-check',
    ], { env: { PATH: binNoBwrap, HOME: root } });
    assert.equal(resDefault.code, 75);
    assert.match(resDefault.stderr, /bwrap/i);

    const port2 = await freePort();
    const resEmpty = await runScript(path.join(binNoBwrap, 'bash'), [
      RUN_TRIAL_SH,
      '--gateway', gwUrl,
      '--token-file', tokFile,
      '--trial-dir', trialDir,
      '--worktree-root', wtRoot,
      '--shim-port', String(port2),
      '--sandbox', 'none',
      '--skip-window-check',
    ], { env: { PATH: binNoBwrap, HOME: root } });
    assert.equal(resEmpty.code, 75);
    assert.match(resEmpty.stderr, /unsandboxed-i-know/i);

    const port3 = await freePort();
    const resOverride = await runScript(path.join(binNoBwrap, 'bash'), [
      RUN_TRIAL_SH,
      '--gateway', gwUrl,
      '--token-file', tokFile,
      '--trial-dir', trialDir,
      '--worktree-root', wtRoot,
      '--shim-port', String(port3),
      '--unsandboxed-i-know',
      '--no-owner-check',
      '--skip-window-check',
    ], { env: { PATH: binNoBwrap, HOME: root } });
    assert.equal(resOverride.code, 0, resOverride.stderr);
    assert.match(resOverride.stderr, /unsandboxed-i-know/i);

    // Driver open() defaults to bwrap when config.sandbox is omitted.
    process.env.PATH = binWithBwrap;
    const drv = await createDriver({ workDir, stateDir, piCommand: 'fake-pi' });
    const proc = await drv.open({ args: ['--mode', 'rpc'] });
    let out = '';
    for await (const chunk of proc.output) out += chunk.toString('utf8');
    await proc.close();
    assert.match(out, /^FAKE_BWRAP:.*--unshare-pid.*-- fake-pi --mode rpc/m);
  } finally {
    process.env.PATH = origPath;
    upstream.close();
    await fsp.rm(root, { recursive: true, force: true });
  }
});

test('run-trial.sh computes quiet window in America/New_York for both EST and EDT', async () => {
  const root = await fsp.mkdtemp(path.join(tmpdir(), 'lb-win-'));
  const binDir = path.join(root, 'bin');
  const trialDir = path.join(root, 'trial');
  const wtRoot = path.join(root, 'wt');
  const pauseDir = path.join(root, 'pause');
  const tokFile = path.join(root, 'svc.tok');
  await makeFakeBin(binDir, { fakeDate: true, fakeBwrap: true });
  await fsp.mkdir(trialDir, { recursive: true });
  await fsp.mkdir(wtRoot, { recursive: true });
  await fsp.mkdir(pauseDir, { recursive: true });
  await fsp.writeFile(path.join(pauseDir, 'PAUSED'), 'stop-after-window\n');
  await fsp.writeFile(tokFile, 'nvs_synthetic_win_tok\n', { mode: 0o600 });
  await fsp.chmod(tokFile, 0o600);

  const checkWindow = async fakeDateIso => runScript(path.join(binDir, 'bash'), [
    RUN_TRIAL_SH,
    '--gateway', 'http://127.0.0.1:1',
    '--token-file', tokFile,
    '--trial-dir', trialDir,
    '--worktree-root', wtRoot,
    '--pause-dir', pauseDir,
  ], { env: { PATH: binDir, HOME: root, FAKE_DATE_ISO: fakeDateIso } });

  try {
    // EST (UTC-5): 07:30Z = 02:30 EST -> inside quiet window (02:20-04:30 ET)
    const estIn = await checkWindow('2026-01-15T07:30:00Z');
    assert.equal(estIn.code, 75);
    assert.match(estIn.stderr, /quiet window/i);
    assert.match(estIn.stderr, /America\/New_York/);

    // EST (UTC-5): 06:30Z = 01:30 EST -> outside quiet window (reaches pause check)
    const estOut = await checkWindow('2026-01-15T06:30:00Z');
    assert.equal(estOut.code, 75);
    assert.match(estOut.stderr, /pause file/i);

    // EDT (UTC-4): 06:30Z = 02:30 EDT -> inside quiet window (old fixed UTC 07:20-09:30 missed this)
    const edtIn = await checkWindow('2026-07-15T06:30:00Z');
    assert.equal(edtIn.code, 75);
    assert.match(edtIn.stderr, /quiet window/i);

    // EDT (UTC-4): 09:00Z = 05:00 EDT -> outside quiet window (old fixed UTC 07:20-09:30 wrongly refused)
    const edtOut = await checkWindow('2026-07-15T09:00:00Z');
    assert.equal(edtOut.code, 75);
    assert.match(edtOut.stderr, /pause file/i);

    // Leading-zero 08:00 EDT (12:00Z) must not fail bash octal arithmetic
    const edtOctal = await checkWindow('2026-07-15T12:00:00Z');
    assert.equal(edtOctal.code, 75);
    assert.match(edtOctal.stderr, /pause file/i);
  } finally {
    await fsp.rm(root, { recursive: true, force: true });
  }
});

test('run-trial.sh pre-flight refuses when queue running > 0 or waiting > 0', async () => {
  const root = await fsp.mkdtemp(path.join(tmpdir(), 'lb-pf-'));
  const binDir = path.join(root, 'bin');
  const trialDir = path.join(root, 'trial');
  const wtRoot = path.join(root, 'wt');
  const tokFile = path.join(root, 'svc.tok');
  await makeFakeBin(binDir, { fakeBwrap: true });
  await fsp.mkdir(trialDir, { recursive: true });
  await fsp.mkdir(wtRoot, { recursive: true });
  await fsp.writeFile(tokFile, 'nvs_synthetic_pf_tok\n', { mode: 0o600 });
  await fsp.chmod(tokFile, 0o600);

  let queueReply = { waiting: 0, userWaiting: 0, running: 1, swapping: false };
  const upstream = http.createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'application/json' });
    if (req.url === '/v1/models') {
      return res.end(JSON.stringify({ object: 'list', data: [{ id: 'smart' }] }));
    }
    if (req.url === '/api/inference/queue') {
      return res.end(JSON.stringify(queueReply));
    }
    res.writeHead(404).end();
  });
  upstream.listen(0, '127.0.0.1');
  await once(upstream, 'listening');
  const gwUrl = `http://127.0.0.1:${upstream.address().port}`;

  const runPreflight = async reply => {
    queueReply = reply;
    const port = await freePort();
    return runScript(path.join(binDir, 'bash'), [
      RUN_TRIAL_SH,
      '--gateway', gwUrl,
      '--token-file', tokFile,
      '--trial-dir', trialDir,
      '--worktree-root', wtRoot,
      '--shim-port', String(port),
      '--skip-window-check',
      '--no-owner-check',
    ], { env: { PATH: binDir, HOME: root } });
  };

  try {
    const busyRunning = await runPreflight({ waiting: 0, userWaiting: 0, running: 1, swapping: false });
    assert.equal(busyRunning.code, 75, busyRunning.stderr);
    assert.match(busyRunning.stderr, /running|idle/i);

    const busyWaiting = await runPreflight({ waiting: 1, userWaiting: 0, running: 0, swapping: false });
    assert.equal(busyWaiting.code, 75, busyWaiting.stderr);
    assert.match(busyWaiting.stderr, /waiting|idle/i);

    const busySwapping = await runPreflight({ waiting: 0, userWaiting: 0, running: 0, swapping: true });
    assert.equal(busySwapping.code, 75, busySwapping.stderr);

    const idle = await runPreflight({ waiting: 0, userWaiting: 0, running: 0, swapping: false });
    assert.equal(idle.code, 0, idle.stderr);
  } finally {
    upstream.close();
    await fsp.rm(root, { recursive: true, force: true });
  }
});

test('driver runTest passes minimal env (PATH, HOME=stateDir) without runner secrets', async () => {
  const root = await fsp.mkdtemp(path.join(tmpdir(), 'lb-env-'));
  const workDir = path.join(root, 'work');
  const stateDir = path.join(root, 'state');
  await fsp.mkdir(workDir, { recursive: true });
  await fsp.mkdir(stateDir, { recursive: true });

  const prevSecret = process.env.LB_RUNNER_SECRET_CANARY;
  process.env.LB_RUNNER_SECRET_CANARY = 'canary-do-not-leak';

  try {
    const drv = await createDriver({
      baseDir: workDir,
      workDir,
      stateDir,
      testCmd: 'node -e "process.stdout.write(JSON.stringify(process.env))"',
    });
    const res = await drv.runTest({});
    assert.equal(res.code, 0, res.output);
    const childEnv = JSON.parse(res.output);
    assert.equal(childEnv['HOME'], path.resolve(stateDir));
    assert.ok(typeof childEnv.PATH === 'string' && childEnv.PATH.length > 0);
    assert.equal(childEnv.LB_RUNNER_SECRET_CANARY, undefined);

    const fakeRunner = path.join(root, 'runner.sh');
    await fsp.writeFile(
      fakeRunner,
      `#!/usr/bin/env bash\n${process.execPath} -e 'process.stdout.write(JSON.stringify(process.env))'\n`,
      { mode: 0o755 },
    );
    const drvRunner = await createDriver({
      baseDir: workDir,
      workDir,
      stateDir,
      testRunner: fakeRunner,
      testCmd: 'ignored',
    });
    const resRunner = await drvRunner.runTest({});
    assert.equal(resRunner.code, 0, resRunner.output);
    const runnerEnv = JSON.parse(resRunner.output);
    assert.equal(runnerEnv['HOME'], path.resolve(stateDir));
    assert.equal(runnerEnv.LB_RUNNER_SECRET_CANARY, undefined);
  } finally {
    if (prevSecret === undefined) delete process.env.LB_RUNNER_SECRET_CANARY;
    else process.env.LB_RUNNER_SECRET_CANARY = prevSecret;
    await fsp.rm(root, { recursive: true, force: true });
  }
});


test('adaptQueue maps /gate/v1/status scheduler shape to activity shape', () => {
  const idle = adaptQueue(JSON.stringify({ scheduler: { in_flight: {}, queue: [], switch: 'idle' } }));
  assert.equal(idle.others_active, false);
  assert.equal(idle.queue.running, 0);
  assert.equal(idle.queue.waiting, 0);
  assert.equal(idle.queue.swapping, false);

  const busy = adaptQueue(JSON.stringify({ scheduler: { in_flight: { qwen: 1 }, queue: ['req1'], switch: 'loading' } }));
  assert.equal(busy.others_active, true);
  assert.equal(busy.queue.running, 1);
  assert.equal(busy.queue.waiting, 1);
  assert.equal(busy.queue.swapping, true);
});

test('shim forwards default seed, supports queueUpstream /gate/v1/status, and rejects empty stop with 502', async () => {
  const root = await fsp.mkdtemp(path.join(tmpdir(), 'lb-seed-'));
  const tokFile = path.join(root, 'tok');
  await fsp.writeFile(tokFile, 'tok-seed-test\n', { mode: 0o600 });

  let seenSeed = null;
  let sendEmpty = false;
  const gw = http.createServer(async (req, res) => {
    if (req.url === '/v1/chat/completions') {
      const chunks = [];
      for await (const c of req) chunks.push(c);
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      seenSeed = body.seed;
      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({
        id: 'cmpl-1',
        model: 'smart',
        created: 1,
        choices: [{ index: 0, finish_reason: 'stop', message: { role: 'assistant', content: sendEmpty ? '' : 'ok' } }],
        usage: { prompt_tokens: 10, completion_tokens: sendEmpty ? 1 : 2 },
      }));
      return;
    }
    res.writeHead(404).end();
  });
  const gate = http.createServer((req, res) => {
    if (req.url === '/gate/v1/status') {
      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({
        scheduler: { in_flight: {}, queue: [], switch: 'idle' },
      }));
      return;
    }
    res.writeHead(404).end();
  });

  await new Promise(r => gw.listen(0, '127.0.0.1', r));
  await new Promise(r => gate.listen(0, '127.0.0.1', r));
  const shim = createShim({
    upstream: `http://127.0.0.1:${gw.address().port}`,
    queueUpstream: `http://127.0.0.1:${gate.address().port}`,
    queuePath: '/gate/v1/status',
    tokenFile: tokFile,
    seed: 29,
    log: () => {},
  });
  await new Promise(r => shim.listen(0, '127.0.0.1', r));
  const base = `http://127.0.0.1:${shim.address().port}`;
  try {
    const act = await fetch(`${base}/activity`);
    assert.equal(act.status, 200);
    const actBody = await act.json();
    assert.equal(actBody.others_active, false);
    assert.equal(actBody.queue.running, 0);

    const ok = await fetch(`${base}/v1/chat/completions`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ model: 'smart', messages: [{ role: 'user', content: 'hi' }] }),
    });
    assert.equal(ok.status, 200);
    assert.equal(seenSeed, 29);

    sendEmpty = true;
    const empty = await fetch(`${base}/v1/chat/completions`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ model: 'smart', messages: [{ role: 'user', content: 'hi' }] }),
    });
    assert.equal(empty.status, 502);
  } finally {
    shim.close();
    gw.close();
    gate.close();
    await fsp.rm(root, { recursive: true, force: true });
  }
});


test('run-trial.sh fails closed without owner check, checks /slots is_processing (ignoring monotonic t_last), and checks wall-clock log lines', async () => {
  const root = await fsp.mkdtemp(path.join(tmpdir(), 'lb-slots-'));
  const binDir = path.join(root, 'bin');
  const trialDir = path.join(root, 'trial');
  const wtRoot = path.join(root, 'wt');
  const tokFile = path.join(root, 'tok');
  await fsp.mkdir(binDir, { recursive: true });
  await fsp.mkdir(trialDir, { recursive: true });
  await fsp.mkdir(wtRoot, { recursive: true });
  await fsp.writeFile(tokFile, 'tok-slots-test\n', { mode: 0o600 });

  for (const name of ['bash', 'cat', 'curl', 'date', 'dirname', 'mkdir', 'rm', 'cp', 'seq', 'sleep', 'kill', 'node', 'bwrap']) {
    const resolved = name === 'node' ? process.execPath
      : (require('node:child_process').spawnSync('which', [name], { encoding: 'utf8' }).stdout || '').trim();
    if (resolved) await fsp.symlink(resolved, path.join(binDir, name));
  }
  if (!fs.existsSync(path.join(binDir, 'bwrap'))) {
    await fsp.writeFile(path.join(binDir, 'bwrap'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
  }

  let slotsPayload = [{ id: 0, is_processing: false, t_last: 40819288303 }];
  const upstream = http.createServer((req, res) => {
    if (req.url === '/v1/models') {
      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ data: [{ id: 'smart' }] }));
      return;
    }
    if (req.url === '/api/inference/queue') {
      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ running: 0, waiting: 0, userWaiting: 0, swapping: false }));
      return;
    }
    if (req.url === '/slots') {
      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(slotsPayload));
      return;
    }
    res.writeHead(404).end();
  });
  await new Promise(r => upstream.listen(0, '127.0.0.1', r));
  const baseUrl = `http://127.0.0.1:${upstream.address().port}`;

  const runTrial = async (extraArgs = []) => {
    const port = await freePort();
    return runScript(path.join(binDir, 'bash'), [
      RUN_TRIAL_SH,
      '--gateway', baseUrl,
      '--token-file', tokFile,
      '--trial-dir', trialDir,
      '--worktree-root', wtRoot,
      '--shim-port', String(port),
      '--skip-window-check',
      ...extraArgs,
    ], { env: { PATH: binDir, HOME: root } });
  };

  try {
    // 1. Fail closed when neither --slots-url nor --owner-activity-cmd nor --no-owner-check is passed
    const unconfigured = await runTrial([]);
    assert.equal(unconfigured.code, 75, unconfigured.stderr);
    assert.match(unconfigured.stderr, /owner check required/);

    // 2. Busy slot (is_processing: true) -> refuse 75
    slotsPayload = [{ id: 0, is_processing: true, t_last: 40819288303 }];
    const busy = await runTrial(['--slots-url', `${baseUrl}/slots`, '--owner-idle-seconds', '900']);
    assert.equal(busy.code, 75, busy.stderr);
    assert.match(busy.stderr, /is_processing=true/);

    // 3. Idle slot with HUGE monotonic t_last (40819288303) -> MUST NOT refuse on t_last alone (exit 0)
    slotsPayload = [{ id: 0, is_processing: false, t_last: 40819288303 }];
    const hugeTLast = await runTrial(['--slots-url', `${baseUrl}/slots`, '--owner-idle-seconds', '900']);
    assert.equal(hugeTLast.code, 0, hugeTLast.stderr);

    // 4. Fake llama-1 log with recent slot-launch timestamp (30s ago < 900s) -> refuse 75
    const recentIso = new Date(Date.now() - 30_000).toISOString();
    const oldIso = new Date(Date.now() - 1_200_000).toISOString();
    const fakeLogRecent = path.join(root, 'recent.log');
    await fsp.writeFile(fakeLogRecent, `${oldIso} [1] I slot launch: id 0\n${recentIso} [1] I slot launch: id 0 | task 99\n`);
    const actBusy = await runTrial([
      '--slots-url', `${baseUrl}/slots`,
      '--owner-idle-seconds', '900',
      '--owner-activity-cmd', `cat ${fakeLogRecent}`,
    ]);
    assert.equal(actBusy.code, 75, actBusy.stderr);
    assert.match(actBusy.stderr, /recent owner activity/);

    // 5. Fake llama-1 log with only old timestamps (1200s ago > 900s) -> pass 0
    const fakeLogOld = path.join(root, 'old.log');
    await fsp.writeFile(fakeLogOld, `${oldIso} [1] I slot release: id 0 | task 98\n`);
    const actIdle = await runTrial([
      '--slots-url', `${baseUrl}/slots`,
      '--owner-idle-seconds', '900',
      '--owner-activity-cmd', `cat ${fakeLogOld}`,
    ]);
    assert.equal(actIdle.code, 0, actIdle.stderr);
  } finally {
    upstream.close();
    await fsp.rm(root, { recursive: true, force: true });
  }
});

test('adaptQueue treats owner_hold, leases, session_holds, and unknown shapes as active (fail-closed)', () => {
  assert.equal(
    adaptQueue(JSON.stringify({ waiting: 0, userWaiting: 0, running: 0, swapping: false, ownerHold: true })).others_active,
    true,
  );
  assert.equal(
    adaptQueue(JSON.stringify({ waiting: 0, userWaiting: 0, running: 0, swapping: false, ownerHoldRemainingS: 45 })).others_active,
    true,
  );
  assert.equal(
    adaptQueue(JSON.stringify({ scheduler: { in_flight: {}, queue: [], switch: 'idle', owner_hold: true, owner_hold_remaining_ms: 90_000 } })).others_active,
    true,
  );
  assert.equal(
    adaptQueue(JSON.stringify({ scheduler: { in_flight: {}, queue: [], switch: 'idle', leases: 1 } })).others_active,
    true,
  );
  assert.equal(
    adaptQueue(JSON.stringify({ scheduler: { in_flight: {}, queue: [], switch: 'idle', router_up: false } })).others_active,
    true,
  );
  assert.equal(adaptQueue('{}').others_active, true);
  assert.equal(adaptQueue('not-json').others_active, true);
});

test('shim tags empty stop and empty length completions with x-local-builder-empty-stop and logs usage', async () => {
  let finishReason = 'stop';
  const upstream = http.createServer((req, res) => {
    if (req.url === '/v1/chat/completions') {
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({
        id: 'cmpl-empty',
        model: 'smart',
        created: 1700000000,
        choices: [{ index: 0, finish_reason: finishReason, message: { role: 'assistant', content: '   ' } }],
        usage: { prompt_tokens: 15124, completion_tokens: 1 },
      }));
    }
    res.writeHead(404).end();
  });
  await new Promise(r => upstream.listen(0, '127.0.0.1', r));
  const logs = [];
  const shim = createShim({
    upstream: `http://127.0.0.1:${upstream.address().port}`,
    log: line => logs.push(JSON.parse(line)),
  });
  await new Promise(r => shim.listen(0, '127.0.0.1', r));
  const base = `http://127.0.0.1:${shim.address().port}`;
  try {
    for (const reason of ['stop', 'length']) {
      finishReason = reason;
      const res = await fetch(`${base}/v1/chat/completions`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ model: 'smart', messages: [{ role: 'user', content: 'hi' }] }),
      });
      assert.equal(res.status, 502);
      assert.equal(res.headers.get('x-local-builder-empty-stop'), '1');
      const body = await res.json();
      assert.equal(body.error.code, 'empty_stop');
    }
    assert.equal(logs.length, 2);
    assert.equal(logs[0].prompt_tokens, 15124);
    assert.equal(logs[0].completion_tokens, 1);
    assert.equal(logs[1].prompt_tokens, 15124);
    assert.equal(logs[1].completion_tokens, 1);
  } finally {
    shim.close();
    upstream.close();
  }
});

test('buildBwrapRuntimeBinds handles symlinked node, avoids leaking ~/.local, and resolves bare pi on PATH', () => {
  const home = '/srv/builder-home';
  // Case 1: symlinked ~/.local/bin/node -> ~/.local/opt/node-v22.23.3-linux-x64/bin/node
  const realMap1 = new Map([
    ['/srv/builder-home/.local/bin/node', '/srv/builder-home/.local/opt/node-v22.23.3-linux-x64/bin/node'],
    ['/srv/builder-home/.local/bin/pi', '/opt/pi-pkg/cli.js'],
  ]);
  const r1 = buildBwrapRuntimeBinds({
    execPath: '/srv/builder-home/.local/bin/node',
    piCmd: 'pi',
    envPath: '/srv/builder-home/.local/bin:/usr/bin:/bin',
    homeDir: home,
    workDir: '/tmp/wt',
    piConfigDir: '/tmp/cfg',
    realpathSync: p => realMap1.get(p) || p,
    existsSync: p => p === '/srv/builder-home/.local/bin/pi',
  });
  assert.ok(r1.extraRo.includes('/srv/builder-home/.local/opt/node-v22.23.3-linux-x64'));
  assert.ok(r1.extraRo.includes('/srv/builder-home/.local/bin/node'));
  assert.ok(r1.extraRo.includes('/srv/builder-home/.local/bin/pi'));
  assert.ok(r1.extraRo.includes('/opt/pi-pkg/cli.js'));
  assert.ok(!r1.extraRo.includes('/srv/builder-home/.local'), 'must never bind broad ~/.local');
  assert.ok(!r1.extraRo.includes('/srv/builder-home'), 'must never bind $HOME');
  assert.ok(r1.bwrapPath.startsWith('/srv/builder-home/.local/opt/node-v22.23.3-linux-x64/bin:'));

  // Case 2: non-symlink ~/.local/bin/node must bind ONLY ~/.local/bin, never ~/.local (prevents leaking ~/.local/share)
  const r2 = buildBwrapRuntimeBinds({
    execPath: '/srv/builder-home/.local/bin/node',
    piCmd: '/usr/bin/pi',
    envPath: '/usr/bin:/bin',
    homeDir: home,
    workDir: '/tmp/wt',
    piConfigDir: '/tmp/cfg',
    realpathSync: p => p,
    existsSync: () => false,
  });
  assert.deepEqual(r2.extraRo, ['--ro-bind', '/srv/builder-home/.local/bin', '/srv/builder-home/.local/bin']);
  assert.ok(!r2.extraRo.includes('/srv/builder-home/.local'));
  assert.ok(r2.bwrapPath.startsWith('/srv/builder-home/.local/bin:'));

  // Case 3: deduplicates when piCmd is inside already-bound nodePrefix
  const r3 = buildBwrapRuntimeBinds({
    execPath: '/srv/builder-home/.local/opt/node-v22/bin/node',
    piCmd: '/srv/builder-home/.local/opt/node-v22/bin/pi',
    envPath: '/usr/bin:/bin',
    homeDir: home,
    workDir: '/tmp/wt',
    piConfigDir: '/tmp/cfg',
    realpathSync: p => p,
    existsSync: () => false,
  });
  assert.deepEqual(r3.extraRo, ['--ro-bind', '/srv/builder-home/.local/opt/node-v22', '/srv/builder-home/.local/opt/node-v22']);
});
