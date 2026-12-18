'use strict';
// Process-tree teardown tests for core/code-sandbox/supervisor.cjs (#4195).
// Proves that stopping a task kills setsid children and double-forked daemons
// without leaking processes or harming concurrent sibling tasks.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { spawn, spawnSync } = require('node:child_process');
const { createSupervisor, sweepOrphans, validateReaper, notifyGuardianOrSweep, enableNonDumpable } = require('./supervisor.cjs');

const isLinux = process.platform === 'linux';
const temps = [];
const supervisors = [];
const leakedPids = new Set();

function tempDir(prefix = 'noevia-sbx-4195-') {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  temps.push(dir);
  return dir;
}

function alive(pid) {
  if (!pid || pid <= 1) return false;
  if (isLinux) {
    // Treat zombies (state Z) as alive so tests prove descendants/orphans are
    // both killed AND reaped rather than leaked as permanent zombies (#4293 R66).
    return fs.existsSync(`/proc/${pid}`);
  }
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function waitFor(fn, ms = 3000) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    if (fn()) return true;
    await new Promise((r) => setTimeout(r, 15));
  }
  return fn();
}

async function readPidFile(file, ms = 3000) {
  const ok = await waitFor(() => {
    try {
      const raw = fs.readFileSync(file, 'utf8');
      return raw.endsWith('\n') && /^\d+$/.test(raw.trim());
    } catch {
      return false;
    }
  }, ms);
  assert.ok(ok, `timed out waiting for pid file ${file}`);
  const pid = Number(fs.readFileSync(file, 'utf8').trim());
  leakedPids.add(pid);
  return pid;
}

async function startSandbox(script, opts = {}) {
  const root = tempDir('noevia-sbx-root-');
  const work = path.join(root, 'task');
  fs.mkdirSync(work);
  const logs = [];
  const sup = createSupervisor({
    command: '/bin/sh',
    args: ['-c', script],
    root,
    graceMs: opts.graceMs ?? 80,
    maxConnections: opts.maxConnections ?? 2,
    maxWallMs: opts.maxWallMs ?? 10000,
    log: (line) => logs.push(line),
    ...(opts.reaperPath !== undefined ? { reaperPath: opts.reaperPath } : {}),
  });
  supervisors.push(sup);
  const { port } = await sup.listen(0, '127.0.0.1');
  const connect = (extraAfterStart = '', envOverride = {}) => {
    const socket = net.connect(port, '127.0.0.1');
    let data = '';
    socket.setEncoding('utf8');
    socket.on('data', (chunk) => { data += chunk; });
    socket.on('error', () => {});
    const closed = new Promise((r) => socket.on('close', r));
    socket.on('connect', () => {
      socket.write(
        JSON.stringify({ noevia: 'start', cwd: work, env: { PATH: '/usr/bin:/bin', ...envOverride } }) + '\n' + extraAfterStart,
      );
    });
    return { socket, closed, data: () => data };
  };
  return { sup, root, work, logs, connect };
}

test.after(async () => {
  for (const s of supervisors) {
    try { await s.close(); } catch { /* already closed */ }
  }
  for (const pid of leakedPids) {
    try { process.kill(pid, 'SIGKILL'); } catch { /* already dead */ }
  }
  for (const d of temps) {
    fs.rmSync(d, { recursive: true, force: true });
  }
});

test('#4195: stopping a task kills a setsid sleep child', { skip: !isLinux }, async () => {
  const dir = tempDir();
  const pidFile = path.join(dir, 'setsid.pid');
  const script = `setsid /bin/sh -c 'echo $$ > "${pidFile}"; exec sleep 600' </dev/null >/dev/null 2>&1 & echo ready; sleep 600`;
  const { sup, logs, connect } = await startSandbox(script);
  const conn = connect();
  assert.ok(await waitFor(() => conn.data().includes('ready')), `harness became ready: ${logs.join("; ")}`);
  const setsidPid = await readPidFile(pidFile);
  assert.ok(alive(setsidPid), 'setsid sleep is running before stop');

  // Stopping the task closes the TCP socket.
  conn.socket.destroy();
  await conn.closed;

  assert.ok(await waitFor(() => !alive(setsidPid), 3000), `setsid sleep (pid ${setsidPid}) survived task stop`);
  leakedPids.delete(setsidPid);
  await sup.close();
});

test('#4195: stopping a task kills a double-forked daemon child', { skip: !isLinux }, async () => {
  const dir = tempDir();
  const pidFile = path.join(dir, 'daemon.pid');
  const pyHelper = path.join(dir, 'double-fork.py');
  fs.writeFileSync(pyHelper, [
    'import os, pathlib, sys, time',
    'pid_file = sys.argv[1]',
    'if os.fork() == 0:',
    '    os.setsid()',
    '    if os.fork() == 0:',
    '        devnull = os.open(os.devnull, os.O_RDWR)',
    '        for fd in (0, 1, 2): os.dup2(devnull, fd)',
    '        if devnull > 2: os.close(devnull)',
    '        pathlib.Path(pid_file).write_text(f"{os.getpid()}\\n")',
    '        os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    '    os._exit(0)',
    'print("ready", flush=True)',
    'time.sleep(600)',
  ].join('\n') + '\n');

  const { sup, logs, connect } = await startSandbox(`exec /usr/bin/python3 "${pyHelper}" "${pidFile}"`);
  const conn = connect();
  assert.ok(await waitFor(() => conn.data().includes('ready')), `harness became ready: ${logs.join("; ")}`);
  const daemonPid = await readPidFile(pidFile);
  assert.ok(alive(daemonPid), 'double-forked daemon is running before stop');

  conn.socket.destroy();
  await conn.closed;

  assert.ok(await waitFor(() => !alive(daemonPid), 3000), `double-forked daemon (pid ${daemonPid}) survived task stop`);
  leakedPids.delete(daemonPid);
  await sup.close();
});

test('#4195: SIGTERM-ignoring setsid and double-fork children are killed after grace', { skip: !isLinux }, async () => {
  const dir = tempDir();
  const setsidPidFile = path.join(dir, 'ignore-setsid.pid');
  const daemonPidFile = path.join(dir, 'ignore-daemon.pid');
  const survivedMarker = path.join(dir, 'survived');
  const pyHelper = path.join(dir, 'ignore-term.py');
  fs.writeFileSync(pyHelper, [
    'import os, pathlib, signal, sys, time',
    's_file, d_file, marker = sys.argv[1], sys.argv[2], sys.argv[3]',
    'if os.fork() == 0:',
    '    os.setsid()',
    '    signal.signal(signal.SIGTERM, signal.SIG_IGN)',
    '    pathlib.Path(s_file).write_text(f"{os.getpid()}\\n")',
    '    time.sleep(0.5)',
    '    pathlib.Path(marker).write_text("setsid-survived")',
    '    os._exit(0)',
    'if os.fork() == 0:',
    '    os.setsid()',
    '    if os.fork() == 0:',
    '        signal.signal(signal.SIGTERM, signal.SIG_IGN)',
    '        pathlib.Path(d_file).write_text(f"{os.getpid()}\\n")',
    '        time.sleep(0.5)',
    '        pathlib.Path(marker).write_text("daemon-survived")',
    '        os._exit(0)',
    '    os._exit(0)',
    'print("ready", flush=True)',
    'time.sleep(600)',
  ].join('\n') + '\n');

  const { sup, logs, connect } = await startSandbox(`exec /usr/bin/python3 "${pyHelper}" "${setsidPidFile}" "${daemonPidFile}" "${survivedMarker}"`, { graceMs: 60 });
  const conn = connect();
  assert.ok(await waitFor(() => conn.data().includes('ready')), `harness became ready: ${logs.join("; ")}`);
  const sPid = await readPidFile(setsidPidFile);
  const dPid = await readPidFile(daemonPidFile);
  assert.ok(alive(sPid) && alive(dPid));

  conn.socket.destroy();
  await conn.closed;

  assert.ok(await waitFor(() => !alive(sPid) && !alive(dPid), 3000), 'both SIGTERM-ignoring children must be SIGKILLed');
  await new Promise((r) => setTimeout(r, 600));
  assert.equal(fs.existsSync(survivedMarker), false, 'neither descendant may run past teardown');
  leakedPids.delete(sPid);
  leakedPids.delete(dPid);
  await sup.close();
});

test('#4195: stopping one task kills its setsid/double-fork tree without touching a concurrent sibling task', { skip: !isLinux }, async () => {
  const dir = tempDir();
  const script = `read tag; setsid /bin/sh -c 'echo $$ > "$1"; exec sleep 600' _ "${dir}/$tag.pid" </dev/null >/dev/null 2>&1 & echo "ok:$tag"; sleep 600`;
  const { sup, logs, connect } = await startSandbox(script, { maxConnections: 2, graceMs: 60 });

  const c1 = connect('task1\n');
  const c2 = connect('task2\n');
  assert.ok(await waitFor(() => c1.data().includes('ok:task1') && c2.data().includes('ok:task2')), `both ready: ${logs.join("; ")}`);
  const pid1 = await readPidFile(path.join(dir, 'task1.pid'));
  const pid2 = await readPidFile(path.join(dir, 'task2.pid'));
  assert.ok(alive(pid1) && alive(pid2));

  // Stop task 1 only.
  c1.socket.destroy();
  await c1.closed;

  assert.ok(await waitFor(() => !alive(pid1), 3000), 'task 1 setsid child must die');
  leakedPids.delete(pid1);
  assert.ok(alive(pid2), 'task 2 setsid child must remain alive while task 2 runs');

  // Now stop task 2 and verify cleanup.
  c2.socket.destroy();
  await c2.closed;
  assert.ok(await waitFor(() => !alive(pid2), 3000), 'task 2 setsid child must die when task 2 stops');
  leakedPids.delete(pid2);
  await sup.close();
});

test('#4195: missing or symlinked session-reaper fails closed', { skip: !isLinux }, async () => {
  const dir = tempDir();
  const missing = path.join(dir, 'does-not-exist.py');
  assert.equal(validateReaper(missing, '/usr/bin/python3'), false);

  const link = path.join(dir, 'link.py');
  fs.symlinkSync(path.join(__dirname, 'session-reaper.py'), link);
  assert.equal(validateReaper(link, '/usr/bin/python3'), false);

  const { sup, connect } = await startSandbox('echo SHOULD_NOT_RUN', { reaperPath: missing });
  const conn = connect();
  await conn.closed;
  assert.match(conn.data(), /session reaper is unavailable/);
  assert.doesNotMatch(conn.data(), /SHOULD_NOT_RUN/);
  await sup.close();
});

test('#4195: sweepOrphans spares active reapers and targets non-active direct children', { skip: !isLinux }, async () => {
  const { spawn, spawnSync } = require('node:child_process');
  const orphan = spawn('/bin/sleep', ['600'], { stdio: 'ignore', detached: true });
  const active = spawn('/bin/sleep', ['600'], { stdio: 'ignore', detached: true });
  orphan.unref();
  active.unref();
  leakedPids.add(orphan.pid);
  leakedPids.add(active.pid);
  try {
    const killed = sweepOrphans(process.pid, new Set([active.pid]));
    assert.ok(killed.includes(orphan.pid), 'non-active child must be swept');
    assert.ok(!killed.includes(active.pid), 'active reaper must be spared');
    assert.ok(await waitFor(() => !alive(orphan.pid), 2000), 'orphan process must be dead');
    assert.ok(alive(active.pid), 'active sibling must still be alive');
    leakedPids.delete(orphan.pid);
  } finally {
    try { process.kill(active.pid, 'SIGKILL'); } catch { /* gone */ }
    leakedPids.delete(active.pid);
  }
});

test('#4195: normal leader exit kills lingering setsid and double-fork children', { skip: !isLinux }, async () => {
  const dir = tempDir();
  const sFile = path.join(dir, 'exit-setsid.pid');
  const dFile = path.join(dir, 'exit-daemon.pid');
  const pyHelper = path.join(dir, 'exit-fast.py');
  fs.writeFileSync(pyHelper, [
    'import os, pathlib, sys',
    's_file, d_file = sys.argv[1], sys.argv[2]',
    'if os.fork() == 0:',
    '    os.setsid()',
    '    pathlib.Path(s_file).write_text(f"{os.getpid()}\\n")',
    '    os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    'if os.fork() == 0:',
    '    os.setsid()',
    '    if os.fork() == 0:',
    '        pathlib.Path(d_file).write_text(f"{os.getpid()}\\n")',
    '        os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    '    os._exit(0)',
    'import time',
    'while not (pathlib.Path(s_file).exists() and pathlib.Path(d_file).exists()):',
    '    time.sleep(0.01)',
    'print("done", flush=True)',
  ].join('\n') + '\n');

  const { sup, connect } = await startSandbox(`exec /usr/bin/python3 "${pyHelper}" "${sFile}" "${dFile}"`, { graceMs: 60 });
  const conn = connect();
  await conn.closed;
  assert.match(conn.data(), /done/);
  const sPid = await readPidFile(sFile);
  const dPid = await readPidFile(dFile);
  assert.ok(await waitFor(() => !alive(sPid) && !alive(dPid), 3000), 'both descendants must be dead after leader exit');
  leakedPids.delete(sPid);
  leakedPids.delete(dPid);
  await sup.close();
});

test('#4195: wall-clock limit kills setsid sleep child', { skip: !isLinux }, async () => {
  const dir = tempDir();
  const pidFile = path.join(dir, 'wall-setsid.pid');
  const script = `setsid /bin/sh -c 'echo $$ > "${pidFile}"; exec /bin/sleep 600' </dev/null >/dev/null 2>&1 & echo ready; exec /bin/sleep 600`;
  const { sup, connect } = await startSandbox(script, { maxWallMs: 250, graceMs: 60 });
  const conn = connect();
  const sPid = await readPidFile(pidFile);
  await conn.closed;
  assert.match(conn.data(), /time limit/);
  assert.ok(await waitFor(() => !alive(sPid), 3000), 'setsid sleep must die on wall timeout');
  leakedPids.delete(sPid);
  await sup.close();
});

test('#4195: Python reaper runs isolated (-I -S) and ignores usercustomize.py and .pth under writable HOME', { skip: !isLinux }, async () => {
  const { execFileSync } = require('node:child_process');
  const pyVer = execFileSync('/usr/bin/python3', ['-I', '-S', '-c', 'import sys; print(f"{sys.version_info[0]}.{sys.version_info[1]}")'], {
    encoding: 'utf8',
  }).trim();
  const fakeHome = tempDir('noevia-home-4195-');
  const userSite = path.join(fakeHome, '.local', 'lib', `python${pyVer}`, 'site-packages');
  fs.mkdirSync(userSite, { recursive: true });
  const ucMarker = path.join(fakeHome, 'usercustomize-ran');
  const pthMarker = path.join(fakeHome, 'pth-ran');
  const cwdMarker = path.join(fakeHome, 'cwd-site-ran');

  fs.writeFileSync(
    path.join(userSite, 'usercustomize.py'),
    `import pathlib; pathlib.Path(${JSON.stringify(ucMarker)}).write_text("pwned")\n`,
  );
  fs.writeFileSync(
    path.join(userSite, 'evil.pth'),
    `import pathlib; pathlib.Path(${JSON.stringify(pthMarker)}).write_text("pwned")\n`,
  );

  const { sup, work, connect } = await startSandbox('echo isolated-ok', { graceMs: 60 });
  fs.writeFileSync(
    path.join(work, 'usercustomize.py'),
    `import pathlib; pathlib.Path(${JSON.stringify(cwdMarker)}).write_text("pwned")\n`,
  );

  const conn = connect('', { HOME: fakeHome });
  await conn.closed;
  assert.match(conn.data(), /isolated-ok/);
  assert.equal(fs.existsSync(ucMarker), false, 'usercustomize.py in writable HOME must never execute in reaper');
  assert.equal(fs.existsSync(pthMarker), false, '.pth in writable HOME must never execute in reaper');
  assert.equal(fs.existsSync(cwdMarker), false, 'usercustomize.py in workspace cwd must never execute in reaper');
  await sup.close();
});

function compileNonDumpableAddon(dir) {
  const src = path.join(__dirname, 'nondumpable.c');
  const out = path.join(dir, 'nondumpable.node');
  const cc = spawnSync('cc', ['-shared', '-fPIC', '-O2', '-Wall', '-Wextra', '-Werror', '-Wl,--build-id=none', '-Wl,-z,relro,-z,now', '-Wl,-z,noexecstack', src, '-o', out], {
    encoding: 'utf8',
    timeout: 15000,
  });
  assert.equal(cc.status, 0, `cc failed compiling nondumpable.c: ${cc.stderr}`);
  fs.chmodSync(out, 0o555);
  return out;
}

test('#4195: notifyGuardianOrSweep signals PID 1 guardian and refuses fallback sweep on mismatch', () => {
  const signaled = [];
  let swept = 0;
  const r1 = notifyGuardianOrSweep({
    env: { NOEVIA_SUPERVISOR_GUARDIAN: '1', NOEVIA_SUPERVISOR_GUARDIAN_PID: '1' },
    ppid: 1,
    killFn: (pid, sig) => signaled.push([pid, sig]),
    sweepFn: () => { swept++; },
  });
  assert.equal(r1, 'guardian');
  assert.deepEqual(signaled, [[1, 'SIGUSR1']]);
  assert.equal(swept, 0);

  const r2 = notifyGuardianOrSweep({
    env: { NOEVIA_SUPERVISOR_GUARDIAN: '1', NOEVIA_SUPERVISOR_GUARDIAN_PID: '1' },
    ppid: 99,
    killFn: (pid, sig) => signaled.push([pid, sig]),
    sweepFn: () => { swept++; },
  });
  assert.equal(r2, 'mismatch');
  assert.equal(swept, 0, 'must never fall back to unsynchronized sweep when guardian PID mismatches');

  const r3 = notifyGuardianOrSweep({
    env: {},
    ppid: 1,
    killFn: () => { throw new Error('unexpected kill'); },
    sweepFn: () => { swept++; },
  });
  assert.equal(r3, 'sync-sweep');
  assert.equal(swept, 1);
});

test('#4195: hostile reaper SIGKILL under --supervise-node kills and reaps orphans (zero zombies) without harming sibling task', { skip: !isLinux }, async () => {
  const { spawn } = require('node:child_process');
  const dir = tempDir('noevia-guardian-4195-');
  const root = path.join(dir, 'workspaces');
  const work = path.join(root, 'task');
  fs.mkdirSync(work, { recursive: true });

  const hostileSetsidFile = path.join(dir, 'hostile-setsid.pid');
  const hostileDaemonFile = path.join(dir, 'hostile-daemon.pid');
  const siblingSetsidFile = path.join(dir, 'sibling-setsid.pid');
  const pyHelper = path.join(dir, 'hostile-or-sibling.py');
  fs.writeFileSync(pyHelper, [
    'import os, pathlib, signal, sys, time',
    'mode = sys.stdin.readline().strip()',
    'if mode == "hostile":',
    '    s_file, d_file = sys.argv[1], sys.argv[2]',
    '    if os.fork() == 0:',
    '        os.setsid()',
    '        devnull = os.open(os.devnull, os.O_RDWR)',
    '        for fd in (0, 1, 2): os.dup2(devnull, fd)',
    '        if devnull > 2: os.close(devnull)',
    '        pathlib.Path(s_file).write_text(f"{os.getpid()}\\n")',
    '        os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    '    if os.fork() == 0:',
    '        os.setsid()',
    '        if os.fork() == 0:',
    '            devnull = os.open(os.devnull, os.O_RDWR)',
    '            for fd in (0, 1, 2): os.dup2(devnull, fd)',
    '            if devnull > 2: os.close(devnull)',
    '            pathlib.Path(d_file).write_text(f"{os.getpid()}\\n")',
    '            os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    '        os._exit(0)',
    '    while not (pathlib.Path(s_file).exists() and pathlib.Path(d_file).exists()):',
    '        time.sleep(0.01)',
    '    print("ok", flush=True)',
    '    os.kill(os.getppid(), signal.SIGKILL)',
    '    time.sleep(600)',
    'else:',
    '    sib_file = sys.argv[3]',
    '    if os.fork() == 0:',
    '        os.setsid()',
    '        devnull = os.open(os.devnull, os.O_RDWR)',
    '        for fd in (0, 1, 2): os.dup2(devnull, fd)',
    '        if devnull > 2: os.close(devnull)',
    '        pathlib.Path(sib_file).write_text(f"{os.getpid()}\\n")',
    '        os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    '    while not pathlib.Path(sib_file).exists():',
    '        time.sleep(0.01)',
    '    print("ok", flush=True)',
    '    time.sleep(600)',
  ].join('\n') + '\n');

  const addonPath = compileNonDumpableAddon(dir);
  const reaperScript = path.join(__dirname, 'session-reaper.py');
  const supervisorScript = path.join(__dirname, 'supervisor.cjs');
  const guardian = spawn('/usr/bin/python3', [
    '-I', '-S', reaperScript, '--supervise-node', process.execPath, supervisorScript,
    '--nondumpable-addon', addonPath,
  ], {
    env: {
      PATH: '/usr/bin:/bin',
      HOME: dir,
      PORT: '0',
      WORKSPACE_ROOT: root,
      CODE_HARNESS_COMMAND: '/usr/bin/python3',
      CODE_HARNESS_ARGS: `${pyHelper} ${hostileSetsidFile} ${hostileDaemonFile} ${siblingSetsidFile}`,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  let listenOut = '';
  guardian.stdout.setEncoding('utf8');
  guardian.stdout.on('data', (chunk) => { listenOut += chunk; });
  let errOut = '';
  guardian.stderr.setEncoding('utf8');
  guardian.stderr.on('data', (chunk) => { errOut += chunk; });

  const dial = (port, line) => {
    const socket = net.connect(port, '127.0.0.1');
    let data = '';
    socket.setEncoding('utf8');
    socket.on('data', (c) => { data += c; });
    socket.on('error', () => {});
    const closed = new Promise((r) => socket.on('close', r));
    socket.on('connect', () => {
      socket.write(JSON.stringify({ noevia: 'start', cwd: work, env: { PATH: '/usr/bin:/bin' } }) + '\n' + line + '\n');
    });
    return { socket, closed, data: () => data };
  };

  const conns = [];
  try {
    assert.ok(await waitFor(() => /listening on [^:]+:\d+/.test(listenOut), 4000), `guardian started (${errOut})`);
    const port = Number(listenOut.match(/listening on [^:]+:(\d+)/)[1]);

    const sibConn = dial(port, 'sibling');
    conns.push(sibConn);
    assert.ok(await waitFor(() => sibConn.data().includes('ok'), 3000), 'sibling started');
    const sibPid = await readPidFile(siblingSetsidFile);
    assert.ok(alive(sibPid), 'sibling setsid sleep is running');

    const hosConn = dial(port, 'hostile');
    conns.push(hosConn);
    const hosSetsidPid = await readPidFile(hostileSetsidFile);
    const hosDaemonPid = await readPidFile(hostileDaemonFile);

    // Wait for guardian to kill AND reap both hostile orphans (no /proc/<pid> zombie left!).
    assert.ok(await waitFor(() => !alive(hosSetsidPid), 4000), `hostile setsid orphan (${hosSetsidPid}) must be dead and reaped`);
    assert.ok(await waitFor(() => !alive(hosDaemonPid), 4000), `hostile double-fork orphan (${hosDaemonPid}) must be dead and reaped`);
    leakedPids.delete(hosSetsidPid);
    leakedPids.delete(hosDaemonPid);

    assert.ok(alive(sibPid), 'healthy sibling setsid child must remain alive during guardian sweep');

    hosConn.socket.destroy();
    sibConn.socket.destroy();
    await sibConn.closed;
    assert.ok(await waitFor(() => !alive(sibPid), 3000), 'sibling setsid child dies and is reaped on stop');
    leakedPids.delete(sibPid);
  } finally {
    for (const c of conns) { try { c.socket.destroy(); } catch {} }
    try { guardian.kill('SIGTERM'); } catch { /* gone */ }
    if (guardian.exitCode === null && guardian.signalCode === null) await new Promise((r) => guardian.once('close', r));
  }
});

test('#4195: tight 2-process fork relay cannot escape SIGSTOP/SIGKILL teardown', { skip: !isLinux }, async () => {
  const dir = tempDir('noevia-relay-4195-');
  const marker = `NOEVIA_RELAY_${process.pid}_${Date.now()}`;
  const pyRelay = path.join(dir, 'relay.py');
  fs.writeFileSync(pyRelay, [
    'import os, sys, time',
    'tag = sys.argv[1]',
    'if os.fork() == 0:',
    '    os.setsid()',
    '    # Tight 2-process fork relay: each generation spawns its successor and exits immediately.',
    '    for _ in range(10000):',
    '        pid = os.fork()',
    '        if pid > 0:',
    '            os._exit(0)',
    '        time.sleep(0.002)',
    '    os._exit(0)',
    'print("ready", flush=True)',
    'time.sleep(600)',
  ].join('\n') + '\n');

  const countRelayProcs = () => {
    let count = 0;
    for (const name of fs.readdirSync('/proc')) {
      if (!/^\d+$/.test(name)) continue;
      try {
        const cmdline = fs.readFileSync(`/proc/${name}/cmdline`, 'utf8');
        if (cmdline.includes(marker)) count++;
      } catch { /* exited */ }
    }
    return count;
  };

  const { sup, connect } = await startSandbox(`exec /usr/bin/python3 "${pyRelay}" "${marker}"`, { graceMs: 40 });
  const conn = connect();
  assert.ok(await waitFor(() => conn.data().includes('ready'), 3000));
  assert.ok(countRelayProcs() >= 1, 'fork relay is active before stop');

  conn.socket.destroy();
  await conn.closed;

  assert.ok(await waitFor(() => countRelayProcs() === 0, 4000), 'zero fork-relay processes may survive teardown');
  await sup.close();
});

test('#4195: supervisor.cjs sets PR_SET_DUMPABLE=0 after execve (EACCES on /proc/<node>/fd and environ) and fails closed', { skip: !isLinux || (typeof process.geteuid === 'function' && process.geteuid() === 0) }, async () => {
  const dir = tempDir('noevia-dumpable-4195-');
  const root = path.join(dir, 'workspaces');
  const work = path.join(root, 'task');
  fs.mkdirSync(work, { recursive: true });
  const supervisorScript = path.join(__dirname, 'supervisor.cjs');
  const reaperScript = path.join(__dirname, 'session-reaper.py');

  // 1. Fail closed when addon is missing
  const missing = spawnSync(process.execPath, [supervisorScript, '--nondumpable-addon', path.join(dir, 'missing.node')], {
    encoding: 'utf8',
    timeout: 5000,
    env: {
      PATH: '/usr/bin:/bin',
      PORT: '0',
      WORKSPACE_ROOT: root,
      CODE_HARNESS_COMMAND: '/bin/true',
    },
  });
  assert.equal(missing.status, 2, `expected exit 2 on missing addon, got ${missing.status}`);
  assert.match(missing.stderr, /PR_SET_DUMPABLE=0/);

  // 2. With compiled addon, a same-UID task receives EACCES on /proc/<node>/fd and /proc/<node>/environ
  const addonPath = compileNonDumpableAddon(dir);
  const probePy = path.join(dir, 'probe-proc.py');
  fs.writeFileSync(probePy, [
    'import errno, json, os, sys',
    'def find_node_supervisor():',
    '    cur = os.getpid()',
    '    for _ in range(8):',
    '        with open(f"/proc/{cur}/stat", "rb") as f:',
    '            data = f.read()',
    '        ppid = int(data[data.rfind(b")") + 2:].split()[1])',
    '        try:',
    '            cmd = open(f"/proc/{ppid}/cmdline", "rb").read()',
    '        except OSError:',
    '            cmd = b""',
    '        if b"supervisor.cjs" in cmd:',
    '            return ppid',
    '        if ppid <= 1:',
    '            break',
    '        cur = ppid',
    '    return 0',
    'node_pid = find_node_supervisor()',
    'res = {"node_pid": node_pid, "fd_err": None, "env_err": None}',
    'try:',
    '    os.listdir(f"/proc/{node_pid}/fd")',
    '    res["fd_err"] = "OPENED"',
    'except OSError as e:',
    '    res["fd_err"] = errno.errorcode.get(e.errno, str(e.errno))',
    'try:',
    '    with open(f"/proc/{node_pid}/environ", "rb") as f:',
    '        f.read(16)',
    '    res["env_err"] = "OPENED"',
    'except OSError as e:',
    '    res["env_err"] = errno.errorcode.get(e.errno, str(e.errno))',
    'print(json.dumps(res), flush=True)',
  ].join('\n') + '\n');

  const guardian = spawn('/usr/bin/python3', [
    '-I', '-S', reaperScript, '--supervise-node', process.execPath, supervisorScript,
    '--nondumpable-addon', addonPath,
  ], {
    env: {
      PATH: '/usr/bin:/bin',
      HOME: dir,
      PORT: '0',
      WORKSPACE_ROOT: root,
      CODE_HARNESS_COMMAND: '/usr/bin/python3',
      CODE_HARNESS_ARGS: probePy,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  let listenOut = '';
  let errOut = '';
  guardian.stdout.setEncoding('utf8');
  guardian.stdout.on('data', (c) => { listenOut += c; });
  guardian.stderr.setEncoding('utf8');
  guardian.stderr.on('data', (c) => { errOut += c; });

  try {
    assert.ok(await waitFor(() => /listening on [^:]+:\d+/.test(listenOut), 4000), `guardian started (${errOut})`);
    const port = Number(listenOut.match(/listening on [^:]+:(\d+)/)[1]);
    const out = await new Promise((resolve, reject) => {
      const sock = net.connect(port, '127.0.0.1');
      let buf = '';
      sock.setEncoding('utf8');
      sock.on('data', (c) => { buf += c; });
      sock.on('error', reject);
      sock.on('close', () => resolve(buf.trim()));
      sock.on('connect', () => {
        sock.write(JSON.stringify({ noevia: 'start', cwd: work, env: { PATH: '/usr/bin:/bin' } }) + '\n');
      });
    });
    const parsed = JSON.parse(out);
    assert.ok(parsed.node_pid > 1, `expected to locate node supervisor pid, got ${out}`);
    assert.equal(parsed.fd_err, 'EACCES', `expected EACCES on /proc/<node>/fd, got ${out}`);
    assert.equal(parsed.env_err, 'EACCES', `expected EACCES on /proc/<node>/environ, got ${out}`);
  } finally {
    try { guardian.kill('SIGTERM'); } catch {}
    if (guardian.exitCode === null && guardian.signalCode === null) await new Promise((r) => guardian.once('close', r));
  }
});

test('#4195: guardian as ACTUAL PID 1 in Linux PID namespace sweeps & reaps hostile orphans while sibling survives', { skip: !isLinux }, async (t) => {
  const bwrapBaseBinds = [
    '--proc', '/proc', '--dev', '/dev',
    '--ro-bind', '/usr', '/usr', '--ro-bind', '/bin', '/bin',
    '--ro-bind', '/lib', '/lib', '--ro-bind', '/etc', '/etc',
  ];
  for (const optDir of ['/lib64', '/opt', '/home']) {
    if (fs.existsSync(optDir)) bwrapBaseBinds.push('--ro-bind', optDir, optDir);
  }
  let bwrapFlags = ['--as-pid-1', '--unshare-pid'];
  let bwrapProbe = spawnSync('bwrap', [
    ...bwrapFlags, ...bwrapBaseBinds, '--tmpfs', '/tmp',
    '/usr/bin/python3', '-IS', '-c', 'import os; print(os.getpid())',
  ], { encoding: 'utf8', timeout: 5000 });
  if (bwrapProbe.status !== 0) {
    bwrapFlags = ['--as-pid-1', '--unshare-user', '--unshare-pid'];
    bwrapProbe = spawnSync('bwrap', [
      ...bwrapFlags, ...bwrapBaseBinds, '--tmpfs', '/tmp',
      '/usr/bin/python3', '-IS', '-c', 'import os; print(os.getpid())',
    ], { encoding: 'utf8', timeout: 5000 });
  }
  const unshareProbe = bwrapProbe.status === 0 ? null : spawnSync('unshare', [
    '--user', '--map-root-user', '--pid', '--fork', '--mount-proc',
    '/usr/bin/python3', '-IS', '-c', 'import os; print(os.getpid())',
  ], { encoding: 'utf8', timeout: 5000 });

  const mode = (bwrapProbe.status === 0 && bwrapProbe.stdout.trim() === '1')
    ? 'bwrap'
    : (unshareProbe && unshareProbe.status === 0 && unshareProbe.stdout.trim() === '1')
      ? 'unshare'
      : null;
  if (!mode) {
    t.skip('neither bwrap --as-pid-1 nor unprivileged unshare --pid is available');
    return;
  }

  const dir = tempDir('noevia-pid1-4195-');
  const root = path.join(dir, 'workspaces');
  const work = path.join(root, 'task');
  fs.mkdirSync(work, { recursive: true });
  const addonPath = compileNonDumpableAddon(dir);

  const hostileSetsidFile = path.join(dir, 'hostile-setsid.pid');
  const hostileDaemonFile = path.join(dir, 'hostile-daemon.pid');
  const siblingSetsidFile = path.join(dir, 'sibling-setsid.pid');
  const nsCheckFile = path.join(dir, 'ns-check.json');
  const pyHelper = path.join(dir, 'pid1-helper.py');
  fs.writeFileSync(pyHelper, [
    'import json, os, pathlib, signal, sys, time',
    'mode_line = sys.stdin.readline().strip()',
    'if mode_line == "hostile":',
    '    s_file, d_file = sys.argv[1], sys.argv[2]',
    '    if os.fork() == 0:',
    '        os.setsid()',
    '        devnull = os.open(os.devnull, os.O_RDWR)',
    '        for fd in (0, 1, 2): os.dup2(devnull, fd)',
    '        if devnull > 2: os.close(devnull)',
    '        pathlib.Path(s_file).write_text(f"{os.getpid()}\\n")',
    '        os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    '    if os.fork() == 0:',
    '        os.setsid()',
    '        if os.fork() == 0:',
    '            devnull = os.open(os.devnull, os.O_RDWR)',
    '            for fd in (0, 1, 2): os.dup2(devnull, fd)',
    '            if devnull > 2: os.close(devnull)',
    '            pathlib.Path(d_file).write_text(f"{os.getpid()}\\n")',
    '            os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    '        os._exit(0)',
    '    while not (pathlib.Path(s_file).exists() and pathlib.Path(d_file).exists()):',
    '        time.sleep(0.01)',
    '    print("ok", flush=True)',
    '    os.kill(os.getppid(), signal.SIGKILL)',
    '    time.sleep(600)',
    'else:',
    '    sib_file, check_file = sys.argv[3], sys.argv[4]',
    '    pid1_cmd = open("/proc/1/cmdline", "rb").read().decode("utf-8", "replace")',
    '    cur = os.getpid()',
    '    node_ppid = -1',
    '    for _ in range(8):',
    '        data = open(f"/proc/{cur}/stat", "rb").read()',
    '        ppid = int(data[data.rfind(b")") + 2:].split()[1])',
    '        cmd = open(f"/proc/{ppid}/cmdline", "rb").read() if os.path.exists(f"/proc/{ppid}/cmdline") else b""',
    '        if b"supervisor.cjs" in cmd:',
    '            ndata = open(f"/proc/{ppid}/stat", "rb").read()',
    '            node_ppid = int(ndata[ndata.rfind(b")") + 2:].split()[1])',
    '            break',
    '        if ppid <= 1: break',
    '        cur = ppid',
    '    pathlib.Path(check_file).write_text(json.dumps({"pid1_cmd": pid1_cmd, "node_ppid": node_ppid}))',
    '    if os.fork() == 0:',
    '        os.setsid()',
    '        devnull = os.open(os.devnull, os.O_RDWR)',
    '        for fd in (0, 1, 2): os.dup2(devnull, fd)',
    '        if devnull > 2: os.close(devnull)',
    '        pathlib.Path(sib_file).write_text(f"{os.getpid()}\\n")',
    '        os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    '    while not pathlib.Path(sib_file).exists():',
    '        time.sleep(0.01)',
    '    print("ok", flush=True)',
    '    for line in sys.stdin:',
    '        parts = line.strip().split()',
    '        if parts and parts[0] == "check":',
    '            status = {p: os.path.exists(f"/proc/{p}") for p in parts[1:]}',
    '            print("STATUS:" + json.dumps(status), flush=True)',
  ].join('\n') + '\n');

  const reaperScript = path.join(__dirname, 'session-reaper.py');
  const supervisorScript = path.join(__dirname, 'supervisor.cjs');
  const innerCmd = [
    '/usr/bin/python3', '-I', '-S', reaperScript, '--supervise-node',
    process.execPath, supervisorScript, '--nondumpable-addon', addonPath,
  ];
  const launchCmd = mode === 'bwrap'
    ? [
        'bwrap', ...bwrapFlags, '--die-with-parent', ...bwrapBaseBinds,
        '--bind', dir, dir,
        ...innerCmd,
      ]
    : ['unshare', '--user', '--map-root-user', '--pid', '--fork', '--mount-proc', ...innerCmd];

  const guardian = spawn(launchCmd[0], launchCmd.slice(1), {
    detached: true,
    env: {
      PATH: '/usr/bin:/bin',
      HOME: dir,
      PORT: '0',
      WORKSPACE_ROOT: root,
      CODE_HARNESS_COMMAND: '/usr/bin/python3',
      CODE_HARNESS_ARGS: `${pyHelper} ${hostileSetsidFile} ${hostileDaemonFile} ${siblingSetsidFile} ${nsCheckFile}`,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  let listenOut = '';
  let errOut = '';
  guardian.stdout.setEncoding('utf8');
  guardian.stdout.on('data', (c) => { listenOut += c; });
  guardian.stderr.setEncoding('utf8');
  guardian.stderr.on('data', (c) => { errOut += c; });

  const dial = (port, line) => {
    const socket = net.connect(port, '127.0.0.1');
    let data = '';
    socket.setEncoding('utf8');
    socket.on('data', (c) => { data += c; });
    socket.on('error', () => {});
    const closed = new Promise((r) => socket.on('close', r));
    socket.on('connect', () => {
      socket.write(JSON.stringify({ noevia: 'start', cwd: work, env: { PATH: '/usr/bin:/bin' } }) + '\n' + line + '\n');
    });
    return { socket, closed, data: () => data };
  };

  const conns = [];
  try {
    assert.ok(await waitFor(() => /listening on [^:]+:\d+/.test(listenOut), 5000), `PID 1 guardian started (${errOut})`);
    const port = Number(listenOut.match(/listening on [^:]+:(\d+)/)[1]);

    const sibConn = dial(port, 'sibling');
    conns.push(sibConn);
    assert.ok(await waitFor(() => sibConn.data().includes('ok'), 4000), `sibling started (${errOut})`);
    const nsInfo = JSON.parse(fs.readFileSync(nsCheckFile, 'utf8'));
    assert.equal(nsInfo.node_ppid, 1, `Node supervisor must have ppid === 1 inside PID namespace, got ${JSON.stringify(nsInfo)}`);
    assert.match(nsInfo.pid1_cmd, /--supervise-node/);

    const readNsPid = async (file) => {
      const ok = await waitFor(() => fs.existsSync(file) && /^\d+$/.test(fs.readFileSync(file, 'utf8').trim()), 3000);
      assert.ok(ok, `namespace pid file ${file} was not written`);
      return Number(fs.readFileSync(file, 'utf8').trim());
    };
    const sibPid = await readNsPid(siblingSetsidFile);
    const hosConn = dial(port, 'hostile');
    conns.push(hosConn);
    const hosSetsidPid = await readNsPid(hostileSetsidFile);
    const hosDaemonPid = await readNsPid(hostileDaemonFile);

    const bothDeadAndReaped = await waitFor(() => {
      sibConn.socket.write(`check ${hosSetsidPid} ${hosDaemonPid} ${sibPid}\n`);
      const lines = sibConn.data().split('\n').filter((l) => l.startsWith('STATUS:'));
      if (!lines.length) return false;
      const last = JSON.parse(lines[lines.length - 1].slice('STATUS:'.length));
      return last[String(hosSetsidPid)] === false
        && last[String(hosDaemonPid)] === false
        && last[String(sibPid)] === true;
    }, 4000);
    assert.ok(bothDeadAndReaped, `PID 1 guardian must kill AND reap hostile setsid (${hosSetsidPid}) and double-fork (${hosDaemonPid}) orphans while sibling (${sibPid}) stays alive; output=${sibConn.data()} err=${errOut}`);

    hosConn.socket.destroy();
    sibConn.socket.destroy();
    await sibConn.closed;
  } finally {
    for (const c of conns) { try { c.socket.destroy(); } catch {} }
    try { process.kill(-guardian.pid, 'SIGKILL'); } catch {}
    try { guardian.kill('SIGKILL'); } catch {}
    if (guardian.exitCode === null && guardian.signalCode === null) await new Promise((r) => guardian.once('close', r));
  }
});

test('#4195: enableNonDumpable fails closed on NULL return, napi_throw_error, dumpable != 0, and writable addon', { skip: !isLinux || (typeof process.geteuid === 'function' && process.geteuid() === 0) }, () => {
  const dir = tempDir('noevia-nd-fail-4195-');
  const root = path.join(dir, 'workspaces');
  fs.mkdirSync(root, { recursive: true });
  const supervisorScript = path.join(__dirname, 'supervisor.cjs');

  const compileStub = (name, code) => {
    const cPath = path.join(dir, `${name}.c`);
    const outPath = path.join(dir, `${name}.node`);
    fs.writeFileSync(cPath, code);
    const cc = spawnSync('cc', ['-shared', '-fPIC', '-O2', '-Wall', '-Wextra', '-Werror', cPath, '-o', outPath], {
      encoding: 'utf8',
      timeout: 15000,
    });
    assert.equal(cc.status, 0, `cc failed on ${name}: ${cc.stderr}`);
    fs.chmodSync(outPath, 0o555);
    return outPath;
  };

  // Stub 1: returns NULL without napi_throw_error (Node returns {} from require()) -> MUST fail closed!
  const nullReturnStub = compileStub('null-ret', `
    typedef struct napi_env__* napi_env;
    typedef struct napi_value__* napi_value;
    __attribute__((visibility("default")))
    napi_value napi_register_module_v1(napi_env env, napi_value exports) {
      (void)env; (void)exports;
      return (napi_value)0;
    }
  `);

  // Stub 2: calls napi_throw_error simulating prctl(PR_SET_DUMPABLE, 0) failure -> MUST fail closed!
  const throwStub = compileStub('throw-err', `
    typedef struct napi_env__* napi_env;
    typedef struct napi_value__* napi_value;
    typedef int napi_status;
    extern napi_status napi_throw_error(napi_env env, const char* code, const char* msg);
    __attribute__((visibility("default")))
    napi_value napi_register_module_v1(napi_env env, napi_value exports) {
      (void)exports;
      (void)napi_throw_error(env, "ENONDUMPABLE", "simulated prctl failure");
      return (napi_value)0;
    }
  `);

  // Stub 3: exports { dumpable: 1 } -> MUST fail closed!
  const wrongValStub = compileStub('wrong-val', `
    #include <stdint.h>
    typedef struct napi_env__* napi_env;
    typedef struct napi_value__* napi_value;
    typedef int napi_status;
    extern napi_status napi_create_int32(napi_env env, int32_t value, napi_value* result);
    extern napi_status napi_set_named_property(napi_env env, napi_value object, const char* utf8name, napi_value value);
    __attribute__((visibility("default")))
    napi_value napi_register_module_v1(napi_env env, napi_value exports) {
      napi_value v = (napi_value)0;
      (void)napi_create_int32(env, 1, &v);
      (void)napi_set_named_property(env, exports, "dumpable", v);
      return exports;
    }
  `);

  // Stub 4: real addon with writable permissions (0o755) -> MUST be rejected!
  const writableAddon = compileNonDumpableAddon(dir);
  fs.chmodSync(writableAddon, 0o755);

  for (const [label, addonPath] of [
    ['null-return', nullReturnStub],
    ['napi-throw', throwStub],
    ['dumpable-1', wrongValStub],
    ['writable-addon', writableAddon],
  ]) {
    const run = spawnSync(process.execPath, [supervisorScript, '--nondumpable-addon', addonPath], {
      encoding: 'utf8',
      timeout: 5000,
      env: {
        PATH: '/usr/bin:/bin',
        PORT: '0',
        WORKSPACE_ROOT: root,
        CODE_HARNESS_COMMAND: '/bin/true',
      },
    });
    assert.equal(run.status, 2, `${label}: expected exit 2, got ${run.status} (stderr=${run.stderr})`);
    assert.match(run.stderr, /PR_SET_DUMPABLE=0/, `${label}: stderr=${run.stderr}`);
  }
});

test('#4195: batched pidfd_open with FD reserve kills all 35 SIGTERM-ignoring setsid orphans under RLIMIT_NOFILE=32 (no killpg rescue) and shebang -IS works', { skip: !isLinux }, async () => {
  const dir = tempDir('noevia-emfile-4195-');
  const pidsFile = path.join(dir, 'children.pids');
  const reaperScript = path.join(__dirname, 'session-reaper.py');

  // 1. Direct shebang invocation (`#!/usr/bin/python3 -IS`) must work without option error
  const shebangCheck = spawnSync(reaperScript, ['--sweep', '--root-pid', '99999999'], {
    encoding: 'utf8',
    timeout: 5000,
  });
  assert.equal(shebangCheck.status, 0, `direct shebang failed: ${shebangCheck.stderr}`);
  assert.equal(shebangCheck.stdout.trim(), '[]');

  // 2. Spawn 35 SIGTERM-ignoring setsid orphans under RLIMIT_NOFILE=32, then exit the leader
  // immediately so killpg(harness_pid) CANNOT rescue any child (exposes any 0-free-FD fixed point!).
  const spawnerPy = path.join(dir, 'spawn35-escaped.py');
  fs.writeFileSync(spawnerPy, [
    'import os, pathlib, signal, sys',
    'pids = []',
    'for _ in range(35):',
    '    pid = os.fork()',
    '    if pid == 0:',
    '        signal.signal(signal.SIGTERM, signal.SIG_IGN)',
    '        os.setsid()',
    '        devnull = os.open(os.devnull, os.O_RDWR)',
    '        for fd in (0, 1, 2): os.dup2(devnull, fd)',
    '        if devnull > 2: os.close(devnull)',
    '        os.execv("/bin/sleep", ["/bin/sleep", "600"])',
    '    pids.append(str(pid))',
    'pathlib.Path(sys.argv[1]).write_text("\\n".join(pids) + "\\n")',
    'print("ready", flush=True)',
    'os._exit(0)',
  ].join('\n') + '\n');

  const wrapperPy = path.join(dir, 'rlimit-wrapper.py');
  fs.writeFileSync(wrapperPy, [
    'import os, resource, sys',
    'resource.setrlimit(resource.RLIMIT_NOFILE, (32, 32))',
    'os.execv("/usr/bin/python3", ["/usr/bin/python3", "-I", "-S"] + sys.argv[1:])',
  ].join('\n') + '\n');

  const reaper = spawn('/usr/bin/python3', [
    '-I', '-S', wrapperPy, reaperScript, '--grace-ms', '40', '--', '/usr/bin/python3', spawnerPy, pidsFile,
  ], { stdio: ['ignore', 'pipe', 'pipe'] });

  let out = '';
  let err = '';
  reaper.stdout.setEncoding('utf8');
  reaper.stdout.on('data', (c) => { out += c; });
  reaper.stderr.setEncoding('utf8');
  reaper.stderr.on('data', (c) => { err += c; });

  const childPids = [];
  try {
    assert.ok(await waitFor(() => out.includes('ready'), 4000), `spawner ready (${err})`);
    for (const line of fs.readFileSync(pidsFile, 'utf8').trim().split('\n')) {
      const n = Number(line.trim());
      if (Number.isInteger(n) && n > 1) {
        childPids.push(n);
        leakedPids.add(n);
      }
    }
    assert.equal(childPids.length, 35);
    const exitInfo = await new Promise((r) => reaper.once('close', (code, signal) => r({ code, signal })));
    assert.equal(exitInfo.signal, null, `reaper must exit cleanly without SIGABRT under EMFILE reserve: ${JSON.stringify(exitInfo)} stderr=${err}`);
    assert.equal(exitInfo.code, 0, `expected exit 0, got ${JSON.stringify(exitInfo)} stderr=${err}`);
    assert.ok(await waitFor(() => childPids.every((pid) => !alive(pid)), 4000), `all 35 SIGTERM-ignoring setsid orphans must be dead and reaped; stderr=${err}`);
    for (const pid of childPids) leakedPids.delete(pid);
  } finally {
    try { reaper.kill('SIGKILL'); } catch {}
  }
});

test('#4195: killTimer waits for reaper exit before notifying guardian (no premature swept=true before reparenting)', async () => {
  const { EventEmitter } = require('node:events');
  const { PassThrough } = require('node:stream');
  const dir = tempDir('noevia-killtimer-4195-');
  const root = path.join(dir, 'workspaces');
  const work = path.join(root, 'task');
  fs.mkdirSync(work, { recursive: true });

  const fakePid = 54321;
  let fakeChild = null;
  const signals = [];
  let sweepCalls = 0;

  const sup = createSupervisor({
    command: '/bin/true',
    root,
    useReaper: true,
    graceMs: 10,
    reaperEscalationSlackMs: 25,
    spawnFn: () => {
      const child = new EventEmitter();
      child.pid = fakePid;
      child.stdin = new PassThrough();
      child.stdout = new PassThrough();
      child.stderr = new PassThrough();
      fakeChild = child;
      return child;
    },
    kill: (target, sig) => { signals.push([target, sig]); },
    onOrphanSweep: () => { sweepCalls++; },
  });
  supervisors.push(sup);
  const { port } = await sup.listen(0, '127.0.0.1');

  const socket = net.connect(port, '127.0.0.1');
  await new Promise((r) => socket.once('connect', r));
  socket.write(JSON.stringify({ noevia: 'start', cwd: work, env: { PATH: '/usr/bin:/bin' } }) + '\n');
  assert.ok(await waitFor(() => fakeChild !== null, 2000), 'mock reaper spawned');

  // Disconnect to trigger stopAgent -> SIGTERM -> killTimer -> SIGKILL.
  socket.destroy();
  assert.ok(
    await waitFor(() => signals.some(([p, s]) => p === fakePid && s === 'SIGKILL'), 2000),
    `killTimer must escalate to SIGKILL; signals=${JSON.stringify(signals)}`
  );

  // Reaper has NOT emitted 'exit' yet (not yet reparented): sweep MUST NOT have fired prematurely!
  assert.equal(sweepCalls, 0, 'must not trigger orphan sweep or set swept=true before reaper actually exits');

  // Now simulate kernel terminating and reparenting the reaper's children -> child.on('exit') fires.
  fakeChild.emit('exit', null, 'SIGKILL');
  assert.equal(sweepCalls, 1, 'orphan sweep must fire once after reaper exits with SIGKILL');
  await sup.close();
});

test('#4195: session-reaper --supervise-node scrubs GCONV_PATH, OPENSSL_*, NODE_*, PYTHON*, LD_* from child env', { skip: !isLinux }, () => {
  const reaperScript = path.join(__dirname, 'session-reaper.py');
  const hostileVars = {
    GCONV_PATH: '/tmp/evil-gconv',
    LOCPATH: '/tmp/evil-loc',
    NLSPATH: '/tmp/evil-nls',
    HOSTALIASES: '/tmp/evil-hosts',
    RES_OPTIONS: 'debug',
    GETCONF_DIR: '/tmp/evil-getconf',
    OPENSSL_CONF: '/tmp/evil-openssl.cnf',
    OPENSSL_MODULES: '/tmp/evil-ossl-mods',
    SSL_CERT_FILE: '/tmp/evil-ca.pem',
    NODE_OPTIONS: '--require=/tmp/evil.js',
    NODE_PATH: '/tmp/evil-node',
    NODE_EXTRA_CA_CERTS: '/tmp/evil-ca.pem',
    PYTHONSTARTUP: '/tmp/evil-py.py',
    PYTHONPATH: '/tmp/evil-py',
    LD_PRELOAD: '/tmp/evil.so',
    LD_AUDIT: '/tmp/evil-audit.so',
    LD_LIBRARY_PATH: '/tmp/evil-lib',
  };
  const run = spawnSync('/usr/bin/python3', [
    '-I', '-S', reaperScript, '--supervise-node',
    '/usr/bin/python3', '-I', '-S', '-c', 'import json, os; print(json.dumps(dict(os.environ)))',
  ], {
    encoding: 'utf8',
    timeout: 5000,
    env: {
      PATH: '/usr/bin:/bin',
      HOME: '/tmp/noevia-home-keep',
      TZ: 'UTC',
      NOEVIA_KEEP_ME: 'preserved',
      ...hostileVars,
    },
  });
  assert.equal(run.status, 0, run.stderr);
  const childEnv = JSON.parse(run.stdout.trim());
  assert.equal(childEnv['HOME'], '/tmp/noevia-home-keep');
  assert.equal(childEnv.TZ, 'UTC');
  assert.equal(childEnv.NOEVIA_KEEP_ME, 'preserved');
  assert.equal(childEnv.NOEVIA_SUPERVISOR_GUARDIAN, '1');
  for (const key of Object.keys(hostileVars)) {
    assert.equal(childEnv[key], undefined, `expected ${key} to be scrubbed from guardian child env`);
  }
});
