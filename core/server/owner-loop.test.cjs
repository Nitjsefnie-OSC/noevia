'use strict';
const { describe, it } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const ownerLoop = require('./owner-loop.cjs');
const { createTurnBridge } = require('./rust-chat-turn.cjs');

const VALID_LOOP_SECRET = 'a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90';
const VALID_STORE_SECRET = 'f0e1d2c3b4a5968778695a4b3c2d1e0ff0e1d2c3b4a5968778695a4b3c2d1e0f';

const VALID_BODY = {
  v: 1,
  run: 'run-20261217-01',
  phase: 'private',
  prompt: 'Summarise open tasks.',
  model: 'local-test-model',
};

function mkTmp() {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-owner-loop-test-'));
  const dataDir = path.join(base, 'ui-data');
  const stateDir = path.join(base, 'owner-loop-state');
  fs.mkdirSync(dataDir, { recursive: true });
  fs.mkdirSync(stateDir, { recursive: true, mode: 0o700 });
  return { base, dataDir, stateDir, cleanup: () => fs.rmSync(base, { recursive: true, force: true }) };
}

function writeEnableMarker(stateDir, mode = 0o600) {
  const p = path.join(stateDir, 'enabled');
  fs.writeFileSync(p, JSON.stringify({ v: 1, enabledAt: Date.now(), enabledBy: 'u-admin' }) + '\n', { mode });
  fs.chmodSync(p, mode);
  return p;
}

function makeFakeAuth(usersMap) {
  return {
    db: {
      prepare(sql) {
        assert.match(sql, /SELECT id, role, disabled_at FROM users WHERE id/i);
        return {
          get(id) {
            return usersMap.get(id) || undefined;
          },
        };
      },
    },
  };
}

function startRouteServer(routeOpts) {
  const handler = ownerLoop.createOwnerLoopRoute(routeOpts);
  const server = http.createServer(async (req, res) => {
    const handled = await handler(req, res);
    if (!handled) {
      res.writeHead(404, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: 'Unhandled' }));
    }
  });
  return new Promise((resolve, reject) => {
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      resolve({
        port,
        close: () => new Promise((r) => { server.close(r); if (server.closeAllConnections) server.closeAllConnections(); }),
      });
    });
  });
}

function sendRaw(port, { method = 'POST', reqPath = ownerLoop.PATH, headers = {}, body = null }) {
  return new Promise((resolve, reject) => {
    const payload = body === null ? null : (typeof body === 'string' ? body : JSON.stringify(body));
    const reqHeaders = { ...headers };
    if (payload !== null && !('content-length' in reqHeaders) && !('Content-Length' in reqHeaders)) {
      reqHeaders['Content-Length'] = Buffer.byteLength(payload);
    }
    const req = http.request({ host: '127.0.0.1', port, method, path: reqPath, headers: reqHeaders }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let json = null;
        try { json = JSON.parse(text); } catch { /* raw */ }
        resolve({ status: res.statusCode, headers: res.headers, text, json });
      });
    });
    req.on('error', reject);
    if (payload !== null) req.write(payload);
    req.end();
  });
}

describe('Owner-account loop Slice 1 — reason codes & schema (Spec §8, §9)', () => {
  it('exports a frozen closed reason-code enum containing all Slice 1 codes', () => {
    assert.ok(Object.isFrozen(ownerLoop.REASON_CODES));
    for (const code of [
      'disabled',
      'not-enabled',
      'off',
      'secret',
      'account',
      'untrusted-process',
      'not-local',
      'mark',
      'name-collision',
      'bad-request',
      'config',
      'internal',
      'not-implemented',
    ]) {
      assert.ok(ownerLoop.REASON_CODE_SET.has(code), `missing reason code ${code}`);
    }
    for (const r of ownerLoop.AUTO_OFF_REASONS) {
      assert.ok(ownerLoop.REASON_CODE_SET.has(r), `auto-off reason ${r} not in enum`);
    }
  });

  it('rejects unknown keys, missing keys, bad types, oversized prompts and returns 501 not-implemented on valid request', async () => {
    const tmp = mkTmp();
    try {
      writeEnableMarker(tmp.stateDir);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const logs = [];
      const srv = await startRouteServer({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
          CODE_HARNESS_ENDPOINT: 'code-sandbox:8030',
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        secret: VALID_LOOP_SECRET,
        log: (entry) => logs.push(entry),
      });
      try {
        const hdrs = () => ({
          Host: `127.0.0.1:${srv.port}`,
          'Content-Type': 'application/json',
          [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
        });

        const badBodies = [
          { ...VALID_BODY, extra: 'nope' },
          { v: 2, run: 'r1', phase: 'private', prompt: 'hi', model: 'm1' },
          { v: 1, run: '../evil', phase: 'private', prompt: 'hi', model: 'm1' },
          { v: 1, run: 'r1', phase: 'admin', prompt: 'hi', model: 'm1' },
          { v: 1, run: 'r1', phase: 'private', prompt: '   ', model: 'm1' },
          { v: 1, run: 'r1', phase: 'private', prompt: 'a'.repeat(ownerLoop.MAX_PROMPT_BYTES + 1), model: 'm1' },
          { v: 1, run: 'r1', phase: 'private', prompt: 'hi', model: '' },
          { v: 1, run: 'r1', phase: 'private', prompt: 'hi' },
        ];
        for (const bad of badBodies) {
          const r = await sendRaw(srv.port, { headers: hdrs(), body: bad });
          assert.equal(r.status, 400, `expected 400 for ${JSON.stringify(bad).slice(0, 80)}`);
          assert.equal(r.json?.reason, 'bad-request');
        }

        const badJson = await sendRaw(srv.port, { headers: hdrs(), body: '{not json' });
        assert.equal(badJson.status, 400);
        assert.equal(badJson.json?.reason, 'bad-request');

        const huge = await sendRaw(srv.port, { headers: hdrs(), body: 'x'.repeat(ownerLoop.MAX_BODY_BYTES + 10) });
        assert.equal(huge.status, 400);
        assert.equal(huge.json?.reason, 'bad-request');

        const ok = await sendRaw(srv.port, { headers: hdrs(), body: VALID_BODY });
        assert.equal(ok.status, 501);
        assert.deepEqual(ok.json, {
          ok: false,
          reason: 'not-implemented',
          v: 1,
          run: VALID_BODY.run,
          phase: VALID_BODY.phase,
        });
        assert.ok(logs.some((e) => e.event === 'owner_loop.skeleton' && e.reason === 'not-implemented'));
      } finally {
        await srv.close();
      }
    } finally {
      tmp.cleanup();
    }
  });
});

describe('AT-1: Marker header gives zero power and is deleted on /internal/chat/turn', () => {
  it('deletes every x-noevia-owner-loop* header on /internal/chat/turn', () => {
    const replies = [];
    const bridge = createTurnBridge({
      secret: VALID_STORE_SECRET,
      json: (_res, status, payload) => replies.push({ status, payload }),
    });
    const port = 19021;
    const req = {
      method: 'POST',
      url: '/internal/chat/turn',
      socket: { remoteAddress: '127.0.0.1', localPort: port },
      headers: {
        host: `127.0.0.1:${port}`,
        'x-noevia-store-token': VALID_STORE_SECRET,
        'x-noevia-chat-user': 'u-owner',
        'x-noevia-owner-loop': '1',
        'x-noevia-owner-loop-secret': VALID_LOOP_SECRET,
        'x-noevia-owner-loop-run': 'forged-run',
        'X-Noevia-Owner-Loop-Phase': 'private',
        'x-unrelated': 'keep',
      },
    };
    const outcome = bridge.accept(req, {});
    assert.equal(outcome, 'turn');
    assert.equal(replies.length, 0);
    for (const key of Object.keys(req.headers)) {
      assert.ok(!key.toLowerCase().startsWith('x-noevia-owner-loop'), `header leaked: ${key}`);
    }
    assert.equal(req.headers['x-unrelated'], 'keep');
  });

  it('refuses unauthenticated, client-ip, xff, GET, and real relayed-owner/relayed-member calls to /internal/owner-loop/turn with 404 and zero side effects', async () => {
    const tmp = mkTmp();
    try {
      writeEnableMarker(tmp.stateDir);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const logs = [];
      const srv = await startRouteServer({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        secret: VALID_LOOP_SECRET,
        log: (e) => logs.push(e),
      });
      try {
        const r1 = await sendRaw(srv.port, {
          headers: { Host: `127.0.0.1:${srv.port}`, 'x-noevia-owner-loop': '1' },
          body: VALID_BODY,
        });
        assert.equal(r1.status, 404);
        assert.equal(r1.json?.error, 'Not found');

        const r2 = await sendRaw(srv.port, {
          headers: {
            Host: `127.0.0.1:${srv.port}`,
            'x-noevia-client-ip': '198.51.100.50',
            [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
            'x-noevia-owner-loop': '1',
          },
          body: VALID_BODY,
        });
        assert.equal(r2.status, 404);

        const r3 = await sendRaw(srv.port, {
          headers: {
            Host: `127.0.0.1:${srv.port}`,
            'x-forwarded-for': '203.0.113.4',
            [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
          },
          body: VALID_BODY,
        });
        assert.equal(r3.status, 404);

        const r4 = await sendRaw(srv.port, {
          method: 'GET',
          headers: {
            Host: `127.0.0.1:${srv.port}`,
            [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
          },
        });
        assert.equal(r4.status, 404);

        // Real chat-relay headers (store token + chat user) aimed at /internal/owner-loop/turn
        // for both owner and member accounts -> 404, zero side effects.
        for (const relayedUserId of ['u-owner', 'u-member']) {
          const rRelayed = await sendRaw(srv.port, {
            headers: {
              Host: `127.0.0.1:${srv.port}`,
              'x-noevia-store-token': VALID_STORE_SECRET,
              'x-noevia-chat-user': relayedUserId,
              'x-noevia-owner-loop': '1',
            },
            body: VALID_BODY,
          });
          assert.equal(rRelayed.status, 404);
        }

        assert.equal(logs.length, 0);
        assert.equal(fs.existsSync(path.join(tmp.stateDir, 'off')), false);
      } finally {
        await srv.close();
      }
    } finally {
      tmp.cleanup();
    }
  });
});

describe('AT-2: Switches, enable marker, sticky off-flag, and live active-admin owner check', () => {
  it('refuses when Core switch is off or invalid, when marker is missing, or when owner is unset/demoted/disabled', async () => {
    const tmp = mkTmp();
    try {
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const env = {
        NOEVIA_OWNER_LOOP: '0',
        NOEVIA_OWNER_LOOP_USER: 'u-owner',
        NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
      };
      const srv = await startRouteServer({
        env,
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        secret: VALID_LOOP_SECRET,
      });
      try {
        const call = () => sendRaw(srv.port, {
          headers: {
            Host: `127.0.0.1:${srv.port}`,
            'Content-Type': 'application/json',
            [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
          },
          body: VALID_BODY,
        });

        const rDisabled = await call();
        assert.equal(rDisabled.status, 403);
        assert.equal(rDisabled.json?.reason, 'disabled');

        env.NOEVIA_OWNER_LOOP = 'true';
        assert.equal((await call()).json?.reason, 'disabled');

        env.NOEVIA_OWNER_LOOP = '1';
        const rNoMarker = await call();
        assert.equal(rNoMarker.status, 403);
        assert.equal(rNoMarker.json?.reason, 'not-enabled');

        writeEnableMarker(tmp.stateDir);
        assert.equal((await call()).status, 501);

        env.NOEVIA_OWNER_LOOP_USER = '';
        const rUnset = await call();
        assert.equal(rUnset.status, 403);
        assert.equal(rUnset.json?.reason, 'account');
        assert.equal(ownerLoop.checkStickyOff(tmp.stateDir).off, true);

        fs.unlinkSync(path.join(tmp.stateDir, 'off'));
        env.NOEVIA_OWNER_LOOP_USER = 'u-owner';
        assert.equal((await call()).status, 501);

        users.set('u-owner', { role: 'member', disabled_at: null });
        const rDemoted = await call();
        assert.equal(rDemoted.status, 403);
        assert.equal(rDemoted.json?.reason, 'account');
        assert.equal(ownerLoop.checkStickyOff(tmp.stateDir).off, true);

        fs.unlinkSync(path.join(tmp.stateDir, 'off'));
        users.set('u-owner', { role: 'admin', disabled_at: Date.now() });
        const rDisabledUser = await call();
        assert.equal(rDisabledUser.status, 403);
        assert.equal(rDisabledUser.json?.reason, 'account');
        assert.equal(ownerLoop.checkStickyOff(tmp.stateDir).off, true);

        fs.unlinkSync(path.join(tmp.stateDir, 'off'));
        users.set('u-owner', { role: 'admin', disabled_at: null });
        env.CODE_HARNESS_COMMAND = 'opencode';
        const rSpawn = await call();
        assert.equal(rSpawn.status, 403);
        assert.equal(rSpawn.json?.reason, 'untrusted-process');
        assert.equal(ownerLoop.checkStickyOff(tmp.stateDir).off, true);
      } finally {
        await srv.close();
      }
    } finally {
      tmp.cleanup();
    }
  });
});

describe('AT-3 / B1: Core secret is pipe-only, closed immediately, refuses _SECRET and _SECRET_FILE', () => {
  it('consumes NOEVIA_OWNER_LOOP_SECRET_FD once, closes FD, scrubs env, and refuses if _SECRET or _SECRET_FILE is set (B1)', () => {
    // 1. B1: NOEVIA_OWNER_LOOP_SECRET alone refuses (returns ''), logs code only (no value), scrubs env.
    const logs1 = [];
    const envSecretOnly = { NOEVIA_OWNER_LOOP_SECRET: VALID_LOOP_SECRET };
    assert.equal(ownerLoop.takeLoopSecretFromEnv(envSecretOnly, (l) => logs1.push(l)), '');
    assert.equal(envSecretOnly.NOEVIA_OWNER_LOOP_SECRET, undefined);
    assert.equal(logs1.length, 1);
    assert.ok(logs1[0].includes('reason=secret'));
    assert.ok(!logs1[0].includes(VALID_LOOP_SECRET));

    // 2. B1: NOEVIA_OWNER_LOOP_SECRET_FILE alone refuses (returns ''), logs code only (no path), scrubs env.
    const logs2 = [];
    const envFileOnly = { NOEVIA_OWNER_LOOP_SECRET_FILE: '/tmp/secret-path-never-logged' };
    assert.equal(ownerLoop.takeLoopSecretFromEnv(envFileOnly, (l) => logs2.push(l)), '');
    assert.equal(envFileOnly.NOEVIA_OWNER_LOOP_SECRET_FILE, undefined);
    assert.equal(logs2.length, 1);
    assert.ok(logs2[0].includes('reason=secret'));
    assert.ok(!logs2[0].includes('/tmp/secret-path-never-logged'));

    // 3. Clean pipe FD only -> loads secret, closes FD (EBADF), scrubs env.
    const script = `
      const fs = require('node:fs');
      const { takeLoopSecretFromEnv } = require(${JSON.stringify(path.join(__dirname, 'owner-loop.cjs'))});
      const fdNum = Number(process.env.NOEVIA_OWNER_LOOP_SECRET_FD);
      const secret = takeLoopSecretFromEnv(process.env);
      let fdClosed = false;
      try { fs.fstatSync(fdNum); } catch (e) { fdClosed = (e.code === 'EBADF'); }
      process.stdout.write(JSON.stringify({
        matched: secret === ${JSON.stringify(VALID_LOOP_SECRET)},
        empty: secret === '',
        fdClosed,
        fdEnvRemoved: process.env.NOEVIA_OWNER_LOOP_SECRET_FD === undefined,
        secretEnvRemoved: process.env.NOEVIA_OWNER_LOOP_SECRET === undefined,
        fileEnvRemoved: process.env.NOEVIA_OWNER_LOOP_SECRET_FILE === undefined,
      }));
    `;
    const rClean = spawnSync('bash', ['-c', `exec 6< <(printf '%s' '${VALID_LOOP_SECRET}'); NOEVIA_OWNER_LOOP_SECRET_FD=6 node -e "$1"`, '--', script], {
      encoding: 'utf8',
    });
    assert.equal(rClean.status, 0, rClean.stderr);
    assert.deepEqual(JSON.parse(rClean.stdout), {
      matched: true,
      empty: false,
      fdClosed: true,
      fdEnvRemoved: true,
      secretEnvRemoved: true,
      fileEnvRemoved: true,
    });

    // 4. B1: Valid pipe FD PLUS NOEVIA_OWNER_LOOP_SECRET or _SECRET_FILE STILL refuses (empty secret),
    //    closes FD (EBADF), and logs only reason=secret without leaking secret/path.
    for (const [k, v] of [
      ['NOEVIA_OWNER_LOOP_SECRET', VALID_LOOP_SECRET],
      ['NOEVIA_OWNER_LOOP_SECRET_FILE', '/tmp/forbidden-secret-file'],
    ]) {
      const rBad = spawnSync('bash', ['-c', `exec 6< <(printf '%s' '${VALID_LOOP_SECRET}'); NOEVIA_OWNER_LOOP_SECRET_FD=6 ${k}='${v}' node -e "$1"`, '--', script], {
        encoding: 'utf8',
      });
      assert.equal(rBad.status, 0, rBad.stderr);
      assert.deepEqual(JSON.parse(rBad.stdout), {
        matched: false,
        empty: true,
        fdClosed: true,
        fdEnvRemoved: true,
        secretEnvRemoved: true,
        fileEnvRemoved: true,
      });
      assert.ok(rBad.stderr.includes('reason=secret'), `expected reason=secret in stderr: ${rBad.stderr}`);
      assert.ok(!rBad.stderr.includes(v), `stderr leaked ${k} value: ${rBad.stderr}`);
    }
  });

  it('C5: refuses non-pipe loop secret FDs (regular file, socket, tty/char device) with reason=secret and closes FD', () => {
    const tmp = mkTmp();
    try {
      const secretFile = path.join(tmp.base, 'reg-secret');
      fs.writeFileSync(secretFile, `${VALID_LOOP_SECRET}\n`, { mode: 0o600 });

      const nodeScript = `
        const fs = require('node:fs');
        const { takeLoopSecretFromEnv } = require(${JSON.stringify(path.join(__dirname, 'owner-loop.cjs'))});
        const fdNum = Number(process.env.NOEVIA_OWNER_LOOP_SECRET_FD);
        const secret = takeLoopSecretFromEnv(process.env);
        let fdClosed = false;
        try { fs.fstatSync(fdNum); } catch (e) { fdClosed = (e.code === 'EBADF'); }
        process.stdout.write(JSON.stringify({
          empty: secret === '',
          fdClosed,
          fdEnvRemoved: process.env.NOEVIA_OWNER_LOOP_SECRET_FD === undefined,
        }));
      `;

      // Use python3 to hand Node an exact inherited FD for each non-pipe type:
      // regular file (S_IFREG), Unix socket (S_IFSOCK), char device /dev/null (S_IFCHR), and real pty slave (S_IFCHR + isatty).
      const pyHarness = `
import os, pty, socket, subprocess, sys, json

node_script = sys.argv[1]
secret = sys.argv[2]
secret_file = sys.argv[3]
results = {}

def run_case(name, fd):
    env = dict(os.environ)
    env["NOEVIA_OWNER_LOOP_SECRET_FD"] = str(fd)
    p = subprocess.run(
        ["node", "-e", node_script],
        env=env,
        pass_fds=(fd,),
        capture_output=True,
        text=True,
    )
    results[name] = {"rc": p.returncode, "stdout": p.stdout, "stderr": p.stderr}

# 1. Regular file (S_IFREG)
reg_fd = os.open(secret_file, os.O_RDONLY)
try:
    run_case("regular_file", reg_fd)
finally:
    os.close(reg_fd)

# 2. Unix socket (S_IFSOCK)
s1, s2 = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
try:
    s2.sendall(secret.encode("utf-8"))
    s2.shutdown(socket.SHUT_WR)
    run_case("socket", s1.fileno())
finally:
    s1.close()
    s2.close()

# 3. Char device /dev/null (S_IFCHR)
null_fd = os.open("/dev/null", os.O_RDONLY)
try:
    run_case("char_device", null_fd)
finally:
    os.close(null_fd)

# 4. Real PTY slave (S_IFCHR + isatty) when /dev/ptmx is available
try:
    master_fd, slave_fd = pty.openpty()
    try:
        os.write(master_fd, (secret + chr(10)).encode("utf-8"))
        run_case("tty", slave_fd)
    finally:
        os.close(master_fd)
        os.close(slave_fd)
except OSError:
    pass

print(json.dumps(results))
`;
      const py = spawnSync('python3', ['-c', pyHarness, nodeScript, VALID_LOOP_SECRET, secretFile], {
        encoding: 'utf8',
      });
      assert.equal(py.status, 0, py.stderr);
      const cases = JSON.parse(py.stdout);
      for (const required of ['regular_file', 'socket', 'char_device']) {
        assert.ok(cases[required], `missing C5 test case ${required}`);
      }
      for (const [kind, res] of Object.entries(cases)) {
        assert.equal(res.rc, 0, `C5 ${kind} exited ${res.rc}: ${res.stderr}`);
        assert.deepEqual(JSON.parse(res.stdout), {
          empty: true,
          fdClosed: true,
          fdEnvRemoved: true,
        }, `C5 ${kind} failed: ${res.stdout}`);
        assert.ok(res.stderr.includes('reason=secret'), `C5 ${kind} missing reason=secret: ${res.stderr}`);
        assert.ok(!res.stderr.includes(VALID_LOOP_SECRET), `C5 ${kind} leaked secret in stderr`);
      }

      // Confirm Core gate returns reason: 'secret' when the rejected FD yielded ''
      writeEnableMarker(tmp.stateDir);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const gate = ownerLoop.checkTurnGates({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
        },
        dataDir: tmp.dataDir,
        secret: '',
        authService: makeFakeAuth(users),
      });
      assert.deepEqual(gate, { ok: false, status: 403, reason: 'secret' });
    } finally {
      tmp.cleanup();
    }
  });
});

describe('AT-31: Sticky off-flag survives restart (recreate = L0 deploy check) and fails closed on symlinks/errors', () => {
  it('persists across fresh route instances and refuses even when front/core switches & marker are on', async () => {
    const tmp = mkTmp();
    try {
      writeEnableMarker(tmp.stateDir);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const baseEnv = {
        NOEVIA_OWNER_LOOP: '1',
        NOEVIA_OWNER_LOOP_USER: 'u-owner',
        NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
      };

      assert.equal(ownerLoop.setStickyOff(tmp.stateDir, 'account'), true);
      const offStat = fs.lstatSync(path.join(tmp.stateDir, 'off'));
      assert.equal(offStat.mode & 0o777, 0o600);
      const offJson = JSON.parse(fs.readFileSync(path.join(tmp.stateDir, 'off'), 'utf8'));
      assert.equal(offJson.v, 1);
      assert.equal(offJson.reason, 'account');
      assert.equal(typeof offJson.at, 'number');
      assert.deepEqual(ownerLoop.checkStickyOff(tmp.stateDir), { off: true, reason: 'account' });
      // Arbitrary free text in `off` maps to closed enum 'off' (never echoed).
      fs.writeFileSync(path.join(tmp.stateDir, 'off'), 'arbitrary free text\n', { mode: 0o600 });
      assert.deepEqual(ownerLoop.checkStickyOff(tmp.stateDir), { off: true, reason: 'off' });

      const srv = await startRouteServer({
        env: { ...baseEnv },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        secret: VALID_LOOP_SECRET,
      });
      try {
        const hdrs = {
          Host: `127.0.0.1:${srv.port}`,
          'Content-Type': 'application/json',
          [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
        };
        const rOff = await sendRaw(srv.port, { headers: hdrs, body: VALID_BODY });
        assert.equal(rOff.status, 403);
        assert.equal(rOff.json?.reason, 'off');

        fs.unlinkSync(path.join(tmp.stateDir, 'off'));
        const decoy = path.join(tmp.base, 'decoy');
        fs.writeFileSync(decoy, '');
        fs.symlinkSync(decoy, path.join(tmp.stateDir, 'off'));
        const rSym = await sendRaw(srv.port, { headers: hdrs, body: VALID_BODY });
        assert.equal(rSym.status, 403);
        assert.equal(rSym.json?.reason, 'off');

        fs.unlinkSync(path.join(tmp.stateDir, 'off'));
        const rClear = await sendRaw(srv.port, { headers: hdrs, body: VALID_BODY });
        assert.equal(rClear.status, 501);
        assert.equal(rClear.json?.reason, 'not-implemented');
      } finally {
        await srv.close();
      }
    } finally {
      tmp.cleanup();
    }
  });
});

describe('AT-44: Positive enable marker outside UI_DATA_DIR / backups', () => {
  it('stays off on fresh install, restored UI_DATA_DIR backup, dropped state dir, or state dir inside UI_DATA_DIR', async () => {
    const tmp = mkTmp();
    try {
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);

      const freshState = path.join(tmp.base, 'fresh-state');
      const gateFresh = ownerLoop.checkTurnGates({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: freshState,
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        secret: VALID_LOOP_SECRET,
        autoSetOff: false,
      });
      assert.equal(gateFresh.ok, false);
      assert.equal(gateFresh.reason, 'not-enabled');

      writeEnableMarker(tmp.stateDir);
      fs.writeFileSync(path.join(tmp.dataDir, 'cowork.db'), 'synthetic-db');
      const restoredDataDir = path.join(tmp.base, 'restored-ui-data');
      const restoredStateDir = path.join(tmp.base, 'restored-state');
      fs.cpSync(tmp.dataDir, restoredDataDir, { recursive: true });
      fs.mkdirSync(restoredStateDir, { recursive: true, mode: 0o700 });
      assert.equal(fs.existsSync(path.join(restoredDataDir, 'enabled')), false);
      const gateRestored = ownerLoop.checkTurnGates({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: restoredStateDir,
        },
        dataDir: restoredDataDir,
        authService: makeFakeAuth(users),
        secret: VALID_LOOP_SECRET,
        autoSetOff: false,
      });
      assert.equal(gateRestored.ok, false);
      assert.equal(gateRestored.reason, 'not-enabled');

      fs.rmSync(tmp.stateDir, { recursive: true, force: true });
      const gateDropped = ownerLoop.checkTurnGates({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        secret: VALID_LOOP_SECRET,
        autoSetOff: false,
      });
      assert.equal(gateDropped.ok, false);
      assert.equal(gateDropped.reason, 'not-enabled');

      const insideDataDir = path.join(tmp.dataDir, 'owner-loop');
      fs.mkdirSync(insideDataDir, { recursive: true, mode: 0o700 });
      writeEnableMarker(insideDataDir);
      assert.equal(
        ownerLoop.resolveStateDir({ NOEVIA_OWNER_LOOP_STATE_DIR: tmp.dataDir }, tmp.dataDir),
        null
      );
      assert.equal(
        ownerLoop.resolveStateDir({ NOEVIA_OWNER_LOOP_STATE_DIR: insideDataDir }, tmp.dataDir),
        null
      );
      // F1: NOEVIA_OWNER_LOOP_STATE_DIR unset has NO default -> fails closed with 'config'.
      assert.equal(ownerLoop.resolveStateDir({}, tmp.dataDir), null);
      const gateNoStateDir = ownerLoop.checkTurnGates({
        env: { NOEVIA_OWNER_LOOP: '1', NOEVIA_OWNER_LOOP_USER: 'u-owner' },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        secret: VALID_LOOP_SECRET,
        autoSetOff: false,
      });
      assert.equal(gateNoStateDir.ok, false);
      assert.equal(gateNoStateDir.reason, 'config');
      // Nit: not-yet-created subdir under a symlink pointing into UI_DATA_DIR is rejected.
      const symParent = path.join(tmp.base, 'sym-to-data');
      fs.symlinkSync(tmp.dataDir, symParent);
      assert.equal(
        ownerLoop.resolveStateDir(
          { NOEVIA_OWNER_LOOP_STATE_DIR: path.join(symParent, 'not-created-yet') },
          tmp.dataDir
        ),
        null
      );

      fs.mkdirSync(tmp.stateDir, { recursive: true, mode: 0o700 });
      writeEnableMarker(tmp.stateDir, 0o644);
      assert.equal(ownerLoop.checkEnableMarker(tmp.stateDir).enabled, false);
      fs.unlinkSync(path.join(tmp.stateDir, 'enabled'));
      const externalMarker = path.join(tmp.base, 'ext-enabled');
      fs.writeFileSync(externalMarker, '{"v":1}\n', { mode: 0o600 });
      fs.symlinkSync(externalMarker, path.join(tmp.stateDir, 'enabled'));
      assert.equal(ownerLoop.checkEnableMarker(tmp.stateDir).enabled, false);
    } finally {
      tmp.cleanup();
    }
  });
});

describe('AT-45: Forged Host: 127.0.0.1:<corePort> is refused with 404 and zero side effects', () => {
  it('refuses forged Host header with client-ip/xff, wrong host port, or store secret instead of loop secret', async () => {
    const tmp = mkTmp();
    try {
      writeEnableMarker(tmp.stateDir);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const logs = [];
      const srv = await startRouteServer({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        secret: VALID_LOOP_SECRET,
        log: (e) => logs.push(e),
      });
      try {
        const rForgedProxied = await sendRaw(srv.port, {
          headers: {
            Host: `127.0.0.1:${srv.port}`,
            'x-noevia-client-ip': '203.0.113.9',
            [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
          },
          body: VALID_BODY,
        });
        assert.equal(rForgedProxied.status, 404);

        const rWrongHost = await sendRaw(srv.port, {
          headers: {
            Host: 'noevia.example.com',
            [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
          },
          body: VALID_BODY,
        });
        assert.equal(rWrongHost.status, 404);

        const rWrongPort = await sendRaw(srv.port, {
          headers: {
            Host: `127.0.0.1:${srv.port + 1}`,
            [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
          },
          body: VALID_BODY,
        });
        assert.equal(rWrongPort.status, 404);

        // Bare Host with no explicit port -> refused 404 (Spec §1.2 item 2).
        for (const bareHost of ['127.0.0.1', 'localhost', '[::1]']) {
          const rNoPort = await sendRaw(srv.port, {
            headers: {
              Host: bareHost,
              [ownerLoop.SECRET_HEADER]: VALID_LOOP_SECRET,
            },
            body: VALID_BODY,
          });
          assert.equal(rNoPort.status, 404, `bare Host ${bareHost} must be refused`);
        }

        const rStoreSecret = await sendRaw(srv.port, {
          headers: {
            Host: `127.0.0.1:${srv.port}`,
            [ownerLoop.SECRET_HEADER]: VALID_STORE_SECRET,
          },
          body: VALID_BODY,
        });
        assert.equal(rStoreSecret.status, 404);

        assert.equal(logs.length, 0);
        assert.equal(fs.existsSync(path.join(tmp.stateDir, 'off')), false);
      } finally {
        await srv.close();
      }
    } finally {
      tmp.cleanup();
    }
  });
});

describe('Slice 3a: limit reason codes, unparsable secret fd, sticky-off on a FIFO', () => {
  it('has the ledger / max-per-day / min-spacing codes; only ledger trips the sticky off-flag (config never does)', () => {
    for (const code of ['ledger', 'max-per-day', 'min-spacing', 'quiet-window']) {
      assert.ok(ownerLoop.REASON_CODE_SET.has(code), `missing reason code ${code}`);
    }
    assert.ok(ownerLoop.AUTO_OFF_REASONS.has('ledger'));
    for (const code of ['max-per-day', 'min-spacing', 'quiet-window', 'config', 'budget']) {
      assert.ok(!ownerLoop.AUTO_OFF_REASONS.has(code), `${code} must not trip the off-flag`);
    }
  });

  it('logs reason=secret (code only, never the value) when the fd value cannot be parsed, like the front', () => {
    for (const bad of ['abc', '0', '1', '2', '-3', '3.5', ' 7', '7 ', '0x9', '99999999999999999999']) {
      const logs = [];
      const env = { NOEVIA_OWNER_LOOP_SECRET_FD: bad };
      assert.equal(ownerLoop.takeLoopSecretFromEnv(env, (l) => logs.push(l)), '', `fd ${JSON.stringify(bad)}`);
      assert.equal(env.NOEVIA_OWNER_LOOP_SECRET_FD, undefined, 'the key is scrubbed');
      assert.equal(logs.length, 1, `fd ${JSON.stringify(bad)} logs once`);
      assert.ok(logs[0].includes('reason=secret'));
      assert.ok(!logs[0].includes(bad.trim()) || bad.trim().length < 3, 'no value in the log line');
    }
    // No key, or an empty one: nothing was handed over, nothing to refuse by name.
    for (const env of [{}, { NOEVIA_OWNER_LOOP_SECRET_FD: '' }]) {
      const logs = [];
      assert.equal(ownerLoop.takeLoopSecretFromEnv(env, (l) => logs.push(l)), '');
      assert.deepEqual(logs, []);
    }
  });

  it('checkStickyOff: no state dir is off; a FIFO at the off marker is off and does not block', () => {
    assert.deepEqual(ownerLoop.checkStickyOff(undefined), { off: true, reason: 'off' });
    assert.deepEqual(ownerLoop.checkStickyOff(''), { off: true, reason: 'off' });
    const tmp = mkTmp();
    try {
      const made = spawnSync('mkfifo', [path.join(tmp.stateDir, 'off')]);
      assert.equal(made.status, 0);
      assert.deepEqual(ownerLoop.checkStickyOff(tmp.stateDir), { off: true, reason: 'off' });
    } finally {
      tmp.cleanup();
    }
  });
});
