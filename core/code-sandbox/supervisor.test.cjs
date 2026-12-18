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
const { createSupervisor, sweepOrphans, validateReaper } = require('./supervisor.cjs');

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
  const { spawn } = require('node:child_process');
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

  const reaperScript = path.join(__dirname, 'session-reaper.py');
  const supervisorScript = path.join(__dirname, 'supervisor.cjs');
  const guardian = spawn('/usr/bin/python3', [
    '-I', '-S', reaperScript, '--supervise-node', process.execPath, supervisorScript,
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
    await new Promise((r) => guardian.once('close', r));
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
