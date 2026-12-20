'use strict';
const { describe, it } = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { EventEmitter } = require('node:events');

const ownerLoop = require('./owner-loop.cjs');
const { createTurnBridge } = require('./rust-chat-turn.cjs');

const ED25519_PKCS8_PREFIX = Buffer.from('302e020100300506032b657004220420', 'hex');
const TEST_SEED_HEX = '11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff';
const OTHER_SEED_HEX = '99887766554433221100ffeeddccbbaa99887766554433221100ffeeddccbbaa';
const VALID_STORE_SECRET = 'f0e1d2c3b4a5968778695a4b3c2d1e0ff0e1d2c3b4a5968778695a4b3c2d1e0f';
const TEST_START_ID = '0123456789abcdef0123456789abcdef';
const OTHER_START_ID = 'fedcba9876543210fedcba9876543210';

const VALID_BODY = {
  v: 1,
  run: 'run-20261217-01',
  phase: 'private',
  prompt: 'Summarise open tasks.',
  model: 'local-test-model',
};

function makeEd25519Pair(seedHex = TEST_SEED_HEX) {
  const seed = Buffer.from(seedHex, 'hex');
  const privateKey = crypto.createPrivateKey({
    key: Buffer.concat([ED25519_PKCS8_PREFIX, seed]),
    format: 'der',
    type: 'pkcs8',
  });
  const publicKey = crypto.createPublicKey(privateKey);
  const spkiDer = publicKey.export({ format: 'der', type: 'spki' });
  const verifyKeyHex = spkiDer.subarray(spkiDer.length - 32).toString('hex');
  return { seedHex, privateKey, publicKey, verifyKeyHex };
}

const KEY = makeEd25519Pair(TEST_SEED_HEX);
const OTHER_KEY = makeEd25519Pair(OTHER_SEED_HEX);

function mintCap(body, {
  privateKey = KEY.privateKey,
  startId = TEST_START_ID,
  iatMs = Date.now(),
  expMs = iatMs + 30_000,
  jtiHex = crypto.randomBytes(16).toString('hex'),
  bodySha256Hex = null,
  domain = ownerLoop.CAP_DOMAIN,
  method = 'POST',
  reqPath = ownerLoop.PATH,
  version = 'v1',
} = {}) {
  const rawBuf = body === null
    ? Buffer.alloc(0)
    : Buffer.isBuffer(body)
      ? body
      : Buffer.from(typeof body === 'string' ? body : JSON.stringify(body), 'utf8');
  const sha = bodySha256Hex || crypto.createHash('sha256').update(rawBuf).digest('hex');
  const canonical = Buffer.from(
    [domain, startId, method, reqPath, String(iatMs), String(expMs), jtiHex, sha].join('\n'),
    'utf8',
  );
  const sigHex = crypto.sign(null, canonical, privateKey).toString('hex');
  return `${version}.${iatMs}.${expMs}.${jtiHex}.${sha}.${sigHex}`;
}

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

function serializePayload(body) {
  if (body === null) return null;
  if (Buffer.isBuffer(body)) return body;
  return Buffer.from(typeof body === 'string' ? body : JSON.stringify(body), 'utf8');
}

function sendRaw(port, { method = 'POST', reqPath = ownerLoop.PATH, headers = {}, body = null }) {
  return new Promise((resolve, reject) => {
    const payload = serializePayload(body);
    const reqHeaders = { ...headers };
    if (payload !== null && !('content-length' in reqHeaders) && !('Content-Length' in reqHeaders)) {
      reqHeaders['Content-Length'] = payload.length;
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

function sendRawHttpWire(port, rawRequest) {
  return new Promise((resolve, reject) => {
    const sock = net.connect(port, '127.0.0.1', () => {
      sock.write(rawRequest);
    });
    const chunks = [];
    sock.on('data', (c) => chunks.push(c));
    sock.on('end', () => {
      const text = Buffer.concat(chunks).toString('utf8');
      const statusMatch = /^HTTP\/1\.[01] ([0-9]{3})/.exec(text);
      const bodyIdx = text.indexOf('\r\n\r\n');
      const bodyText = bodyIdx >= 0 ? text.slice(bodyIdx + 4) : '';
      let json = null;
      try { json = JSON.parse(bodyText); } catch { /* raw */ }
      resolve({ status: statusMatch ? Number(statusMatch[1]) : 0, text, json });
    });
    sock.on('error', reject);
  });
}

describe('Owner-account loop Option (c) C1 — reason codes & schema (Spec §8, §9)', () => {
  it('exports a frozen closed reason-code enum containing all Slice 1 codes', () => {
    assert.ok(Object.isFrozen(ownerLoop.REASON_CODES));
    for (const code of [
      'disabled',
      'not-enabled',
      'off',
      'secret',
      'account',
      'untrusted-process',
      'bad-request',
      'config',
      'internal',
      'not-implemented',
      'ledger',
      'max-per-day',
      'min-spacing',
    ]) {
      assert.ok(ownerLoop.REASON_CODE_SET.has(code), `missing reason code ${code}`);
    }
    for (const r of ownerLoop.AUTO_OFF_REASONS) {
      assert.ok(ownerLoop.REASON_CODE_SET.has(r), `auto-off reason ${r} not in enum`);
    }
  });

  it('rejects unknown keys, missing keys, bad types, oversized prompts and returns 501 not-implemented on valid signed request', async () => {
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
        verifyKey: KEY.publicKey,
        startId: TEST_START_ID,
        log: (entry) => logs.push(entry),
      });
      try {
        const hdrs = (body) => ({
          Host: `127.0.0.1:${srv.port}`,
          'Content-Type': 'application/json',
          [ownerLoop.CAP_HEADER]: mintCap(body),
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
          const r = await sendRaw(srv.port, { headers: hdrs(bad), body: bad });
          assert.equal(r.status, 400, `expected 400 for ${JSON.stringify(bad).slice(0, 80)}`);
          assert.equal(r.json?.reason, 'bad-request');
        }

        const badJson = await sendRaw(srv.port, { headers: hdrs('{not json'), body: '{not json' });
        assert.equal(badJson.status, 400);
        assert.equal(badJson.json?.reason, 'bad-request');

        const hugeBody = 'x'.repeat(ownerLoop.MAX_BODY_BYTES + 10);
        const huge = await sendRaw(srv.port, { headers: hdrs(hugeBody), body: hugeBody });
        assert.equal(huge.status, 400);
        assert.equal(huge.json?.reason, 'bad-request');
        assert.equal(huge.headers.connection, 'close');

        const ok = await sendRaw(srv.port, { headers: hdrs(VALID_BODY), body: VALID_BODY });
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

describe('AT-1: Marker/capability headers give zero power and are deleted on /internal/chat/turn', () => {
  it('deletes every x-noevia-owner-loop* header including x-noevia-owner-loop-cap on /internal/chat/turn', () => {
    const replies = [];
    const bridge = createTurnBridge({
      secret: VALID_STORE_SECRET,
      json: (_res, status, payload) => replies.push({ status, payload }),
    });
    const req = {
      method: 'POST',
      url: '/internal/chat/turn',
      socket: { remoteAddress: '127.0.0.1', localPort: 19021 },
      headers: {
        host: '127.0.0.1:19021',
        'x-noevia-store-token': VALID_STORE_SECRET,
        'x-noevia-chat-user': 'u-owner',
        'x-noevia-owner-loop': '1',
        [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY),
        'x-noevia-owner-loop-run': 'run-123',
        'X-Noevia-Owner-Loop-Phase': 'private',
        'x-keep': 'yes',
      },
    };
    const outcome = bridge.accept(req, {});
    assert.equal(outcome, 'turn');
    assert.equal(replies.length, 0);
    for (const key of Object.keys(req.headers)) {
      assert.ok(!key.toLowerCase().startsWith('x-noevia-owner-loop'), `header leaked: ${key}`);
    }
    assert.equal(req.headers['x-keep'], 'yes');
  });

  it('refuses unauthenticated, client-ip, xff, GET, ?query, duplicate cap header, wrong key, wrong startId, and expired/future windows with 404 and zero seenJti writes', async () => {
    const tmp = mkTmp();
    try {
      writeEnableMarker(tmp.stateDir);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const logs = [];
      const seenJti = new Map();
      const fixedNow = 1_766_000_000_000;
      const srv = await startRouteServer({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        verifyKey: KEY.publicKey,
        startId: TEST_START_ID,
        seenJti,
        now: () => fixedNow,
        log: (e) => logs.push(e),
      });
      try {
        const cap = (opts = {}) => mintCap(VALID_BODY, { iatMs: fixedNow, expMs: fixedNow + 30_000, ...opts });

        const checks = [
          { headers: { Host: `127.0.0.1:${srv.port}`, 'x-noevia-owner-loop': '1' } },
          { headers: { Host: `127.0.0.1:${srv.port}`, 'x-noevia-client-ip': '203.0.113.10', [ownerLoop.CAP_HEADER]: cap() } },
          { headers: { Host: `127.0.0.1:${srv.port}`, 'x-forwarded-for': '203.0.113.10', [ownerLoop.CAP_HEADER]: cap() } },
          { method: 'GET', headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap() } },
          { reqPath: `${ownerLoop.PATH}?extra=1`, headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap() } },
          { headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap({ privateKey: OTHER_KEY.privateKey }) } },
          { headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap({ startId: OTHER_START_ID }) } },
          { headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap({ domain: 'wrong-domain' }) } },
          { headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap({ version: 'v2' }) } },
          { headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap({ iatMs: fixedNow, expMs: fixedNow }) } },
          { headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap({ iatMs: fixedNow, expMs: fixedNow + 30_001 }) } },
          { headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap({ iatMs: fixedNow - 30_001, expMs: fixedNow - 1 }) } },
          { headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap({ iatMs: fixedNow + 2_001, expMs: fixedNow + 32_001 }) } },
          { headers: { Host: `127.0.0.1:${srv.port}`, 'x-noevia-store-token': VALID_STORE_SECRET, 'x-noevia-chat-user': 'u-owner', 'x-noevia-owner-loop': '1' } },
          { headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: KEY.verifyKeyHex } },
        ];
        for (const c of checks) {
          const r = await sendRaw(srv.port, { method: c.method || 'POST', reqPath: c.reqPath || ownerLoop.PATH, headers: c.headers, body: VALID_BODY });
          assert.equal(r.status, 404, `expected 404 for ${JSON.stringify(c)}`);
        }

        // Nit 1: duplicate x-noevia-owner-loop-cap headers over a real HTTP socket MUST be refused with 404.
        const bodyStr = JSON.stringify(VALID_BODY);
        const rawDup = [
          `POST ${ownerLoop.PATH} HTTP/1.1`,
          `Host: 127.0.0.1:${srv.port}`,
          `Content-Type: application/json`,
          `Content-Length: ${Buffer.byteLength(bodyStr)}`,
          `Connection: close`,
          `${ownerLoop.CAP_HEADER}: ${cap()}`,
          `${ownerLoop.CAP_HEADER}: ${cap()}`,
          '',
          bodyStr,
        ].join('\r\n');
        const dupRes = await sendRawHttpWire(srv.port, rawDup);
        assert.equal(dupRes.status, 404, `duplicate cap header must return 404: ${dupRes.text}`);

        // Bad-signature flood MUST NOT grow seenJti or trip sticky off.
        for (let i = 0; i < 64; i += 1) {
          const bad = await sendRaw(srv.port, {
            headers: {
              Host: `127.0.0.1:${srv.port}`,
              [ownerLoop.CAP_HEADER]: cap({ privateKey: OTHER_KEY.privateKey }),
            },
            body: VALID_BODY,
          });
          assert.equal(bad.status, 404);
        }

        assert.equal(seenJti.size, 0);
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

describe('Option (c) C1: replay protection, body binding, capacity overflow, clock jumps, and body timeout', () => {
  it('refuses valid-sig replay and tampered body byte with 403 secret and trips sticky off', async () => {
    const tmp = mkTmp();
    try {
      writeEnableMarker(tmp.stateDir);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const srv = await startRouteServer({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        verifyKey: KEY.publicKey,
        startId: TEST_START_ID,
      });
      try {
        // 1. Replay of a valid capability -> 403 secret + sticky off.
        const cap1 = mintCap(VALID_BODY);
        const first = await sendRaw(srv.port, {
          headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap1 },
          body: VALID_BODY,
        });
        assert.equal(first.status, 501);
        const replay = await sendRaw(srv.port, {
          headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap1 },
          body: VALID_BODY,
        });
        assert.equal(replay.status, 403);
        assert.equal(replay.json?.reason, 'secret');
        assert.deepEqual(ownerLoop.checkStickyOff(tmp.stateDir), { off: true, reason: 'secret' });

        // 2. Single-byte body tamper under a fresh valid capability -> 403 secret + sticky off.
        fs.unlinkSync(path.join(tmp.stateDir, 'off'));
        const origRaw = JSON.stringify(VALID_BODY);
        const tamperedRaw = origRaw.replace('open', 'opem');
        const cap2 = mintCap(origRaw);
        const tampered = await sendRaw(srv.port, {
          headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: cap2 },
          body: tamperedRaw,
        });
        assert.equal(tampered.status, 403);
        assert.equal(tampered.json?.reason, 'secret');
        assert.deepEqual(ownerLoop.checkStickyOff(tmp.stateDir), { off: true, reason: 'secret' });
      } finally {
        await srv.close();
      }
    } finally {
      tmp.cleanup();
    }
  });

  it('fails closed and trips sticky off at seenJti capacity (1024 unexpired entries) and survives forward/backward wall-clock jumps', async () => {
    const tmp = mkTmp();
    try {
      writeEnableMarker(tmp.stateDir);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      let nowMs = 1_766_000_000_000;
      let monoMs = 10_000;
      const seenJti = new Map();
      const srv = await startRouteServer({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        verifyKey: KEY.publicKey,
        startId: TEST_START_ID,
        seenJti,
        now: () => nowMs,
        mono: () => monoMs,
      });
      try {
        // Fill table with 1024 unexpired entries.
        for (let i = 0; i < ownerLoop.MAX_SEEN_JTI; i += 1) {
          seenJti.set(i.toString(16).padStart(32, '0'), {
            wallExpMs: nowMs + 30_000,
            monoExpMs: monoMs + 32_000,
          });
        }
        const overflow = await sendRaw(srv.port, {
          headers: {
            Host: `127.0.0.1:${srv.port}`,
            [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY, { iatMs: nowMs, expMs: nowMs + 30_000 }),
          },
          body: VALID_BODY,
        });
        assert.equal(overflow.status, 403);
        assert.equal(overflow.json?.reason, 'secret');
        assert.equal(seenJti.size, ownerLoop.MAX_SEEN_JTI, 'must never evict unexpired entries');
        assert.deepEqual(ownerLoop.checkStickyOff(tmp.stateDir), { off: true, reason: 'secret' });

        // Reset and test dual wall+monotonic clock-jump safety.
        fs.unlinkSync(path.join(tmp.stateDir, 'off'));
        seenJti.clear();
        const jti = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
        const cap = mintCap(VALID_BODY, { iatMs: nowMs, expMs: nowMs + 30_000, jtiHex: jti });
        const mkReq = () => ({
          method: 'POST',
          socket: { remoteAddress: '127.0.0.1', localPort: 9021 },
          headers: { host: '127.0.0.1:9021', [ownerLoop.CAP_HEADER]: cap },
          rawHeaders: ['Host', '127.0.0.1:9021', ownerLoop.CAP_HEADER, cap],
        });
        assert.equal(ownerLoop.verifyLoopCapability(mkReq(), { verifyKey: KEY.publicKey, startId: TEST_START_ID, seenJti, nowMs, monoMs }).ok, true);

        // Forward wall-clock jump (+1 hour) while monoMs barely moved (+1 s): entry MUST NOT prune!
        ownerLoop.verifyLoopCapability(
          {
            method: 'POST',
            socket: { remoteAddress: '127.0.0.1', localPort: 9021 },
            headers: {
              host: '127.0.0.1:9021',
              [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY, { iatMs: nowMs + 3_600_000, expMs: nowMs + 3_630_000 }),
            },
          },
          { verifyKey: KEY.publicKey, startId: TEST_START_ID, seenJti, nowMs: nowMs + 3_600_000, monoMs: monoMs + 1_000 },
        );
        assert.ok(seenJti.has(jti), 'forward wall-clock jump must not prune before monoExpMs');

        // Backward wall-clock jump (wall back in validity window, mono far past monoExpMs): entry MUST NOT prune!
        const replayAfterJump = ownerLoop.verifyLoopCapability(mkReq(), {
          verifyKey: KEY.publicKey,
          startId: TEST_START_ID,
          seenJti,
          nowMs: nowMs + 5_000,
          monoMs: monoMs + 600_000,
        });
        assert.equal(replayAfterJump.ok, false);
        assert.equal(replayAfterJump.status, 403);
        assert.equal(replayAfterJump.reason, 'secret');

        // Once BOTH wallExpMs AND monoExpMs have elapsed, the entry prunes.
        const freshRes = ownerLoop.verifyLoopCapability(
          {
            method: 'POST',
            socket: { remoteAddress: '127.0.0.1', localPort: 9021 },
            headers: {
              host: '127.0.0.1:9021',
              [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY, { iatMs: nowMs + 31_000, expMs: nowMs + 61_000 }),
            },
          },
          { verifyKey: KEY.publicKey, startId: TEST_START_ID, seenJti, nowMs: nowMs + 31_000, monoMs: monoMs + 33_000 },
        );
        assert.equal(freshRes.ok, true);
        assert.equal(seenJti.has(jti), false);
      } finally {
        await srv.close();
      }
    } finally {
      tmp.cleanup();
    }
  });

  it('handles body-read timeout and premature abort cleanly', async () => {
    const tmp = mkTmp();
    try {
      writeEnableMarker(tmp.stateDir);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const handler = ownerLoop.createOwnerLoopRoute({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        verifyKey: KEY.publicKey,
        startId: TEST_START_ID,
        bodyTimeoutMs: 50,
      });

      // 1. Timeout destroys request and returns 400 with Connection: close.
      const req1 = new EventEmitter();
      req1.method = 'POST';
      req1.url = ownerLoop.PATH;
      req1.socket = { remoteAddress: '127.0.0.1', localPort: 9021 };
      req1.headers = { host: '127.0.0.1:9021', [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY) };
      let destroyed = false;
      req1.destroy = () => { destroyed = true; };
      const hdrs1 = {};
      let reply1 = null;
      const res1 = {
        setHeader: (k, v) => { hdrs1[k.toLowerCase()] = v; },
        writeHead: (s) => { reply1 = { status: s }; },
        end: (b) => { reply1.body = JSON.parse(b); },
      };
      const keepAlive = setTimeout(() => {}, 250);
      try {
        await handler(req1, res1);
      } finally {
        clearTimeout(keepAlive);
      }
      assert.equal(destroyed, true);
      assert.equal(hdrs1.connection, 'close');
      assert.equal(reply1.status, 400);
      assert.equal(reply1.body.reason, 'bad-request');

      // 2. Premature abort resolves cleanly with 400.
      const req2 = new EventEmitter();
      req2.method = 'POST';
      req2.url = ownerLoop.PATH;
      req2.socket = { remoteAddress: '127.0.0.1', localPort: 9021 };
      req2.headers = { host: '127.0.0.1:9021', [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY) };
      let reply2 = null;
      const res2 = {
        setHeader: () => {},
        writeHead: (s) => { reply2 = { status: s }; },
        end: (b) => { reply2.body = JSON.parse(b); },
      };
      const p2 = handler(req2, res2);
      setImmediate(() => req2.emit('aborted'));
      await p2;
      assert.equal(reply2.status, 400);
      assert.equal(reply2.body.reason, 'bad-request');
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
        verifyKey: KEY.publicKey,
        startId: TEST_START_ID,
      });
      try {
        const call = () => sendRaw(srv.port, {
          headers: {
            Host: `127.0.0.1:${srv.port}`,
            'Content-Type': 'application/json',
            [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY),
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

describe('AT-3 / B1 / C5: Core verify key is pipe-only, rejects weak/non-canonical points, and closes sibling FDs', () => {
  it('rejects all 8 EIGHT_TORSION weak points and non-canonical encodings at boot', () => {
    const badPoints = [
      '0000000000000000000000000000000000000000000000000000000000000000',
      '0000000000000000000000000000000000000000000000000000000000000080',
      '0100000000000000000000000000000000000000000000000000000000000000',
      '0100000000000000000000000000000000000000000000000000000000000080',
      '26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05',
      '26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85',
      'c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a',
      'c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa',
      'ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f',
      'ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff',
      'edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f', // y = p
      'eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f', // y = p + 1
      'ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f', // y = 2^255 - 1
      'edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff', // y = p, sign = 1
    ];
    for (const hex of badPoints) {
      assert.equal(ownerLoop.parseVerifyKeyHex(hex), null, `must reject weak/non-canonical point ${hex}`);
    }
    assert.ok(ownerLoop.parseVerifyKeyHex(KEY.verifyKeyHex) !== null);
  });

  it('consumes NOEVIA_OWNER_LOOP_VERIFY_KEY_FD once, closes FD, scrubs all 9 env vars, and closes sibling FDs on forbidden env refusal', () => {
    const script = `
      const fs = require('node:fs');
      const { takeLoopVerifyKeyFromEnv } = require(${JSON.stringify(path.join(__dirname, 'owner-loop.cjs'))});
      const vfd = process.env.NOEVIA_OWNER_LOOP_VERIFY_KEY_FD ? Number(process.env.NOEVIA_OWNER_LOOP_VERIFY_KEY_FD) : null;
      const sfd = process.env.NOEVIA_OWNER_LOOP_SIGNING_KEY_FD ? Number(process.env.NOEVIA_OWNER_LOOP_SIGNING_KEY_FD) : null;
      const readLink = (fd) => {
        if (fd === null) return null;
        try { return fs.readlinkSync('/proc/self/fd/' + fd); } catch { return null; }
      };
      const vfdBefore = readLink(vfd);
      const sfdBefore = readLink(sfd);
      const keyObj = takeLoopVerifyKeyFromEnv(process.env);
      const isClosed = (fd, before) => {
        if (fd === null) return null;
        try { fs.fstatSync(fd); } catch (e) { if (e.code === 'EBADF') return true; }
        const after = readLink(fd);
        return before !== null && after !== before;
      };
      const allKeys = [
        'NOEVIA_OWNER_LOOP_VERIFY_KEY_FD', 'NOEVIA_OWNER_LOOP_VERIFY_KEY', 'NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE',
        'NOEVIA_OWNER_LOOP_SIGNING_KEY_FD', 'NOEVIA_OWNER_LOOP_SIGNING_KEY', 'NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE',
        'NOEVIA_OWNER_LOOP_SECRET_FD', 'NOEVIA_OWNER_LOOP_SECRET', 'NOEVIA_OWNER_LOOP_SECRET_FILE',
      ];
      process.stdout.write(JSON.stringify({
        loaded: keyObj !== null && keyObj.asymmetricKeyType === 'ed25519',
        vfdClosed: isClosed(vfd, vfdBefore),
        sfdClosed: isClosed(sfd, sfdBefore),
        allScrubbed: allKeys.every((k) => process.env[k] === undefined),
      }));
    `;

    // Clean pipe -> loads Ed25519 verifying key, closes FD, scrubs env.
    const rClean = spawnSync('bash', ['-c', `exec 6< <(printf '%s' '${KEY.verifyKeyHex}'); NOEVIA_OWNER_LOOP_VERIFY_KEY_FD=6 node -e "$1"`, '--', script], { encoding: 'utf8' });
    assert.equal(rClean.status, 0, rClean.stderr);
    assert.deepEqual(JSON.parse(rClean.stdout), { loaded: true, vfdClosed: true, sfdClosed: null, allScrubbed: true });

    // Forbidden sibling FD (SIGNING_KEY_FD) + valid VERIFY_KEY_FD -> refuses AND closes BOTH FDs!
    const rCross = spawnSync('bash', ['-c', `exec 6< <(printf '%s' '${KEY.verifyKeyHex}'); exec 7< <(printf '%s' '${TEST_SEED_HEX}'); NOEVIA_OWNER_LOOP_VERIFY_KEY_FD=6 NOEVIA_OWNER_LOOP_SIGNING_KEY_FD=7 node -e "$1"`, '--', script], { encoding: 'utf8' });
    assert.equal(rCross.status, 0, rCross.stderr);
    assert.deepEqual(JSON.parse(rCross.stdout), { loaded: false, vfdClosed: true, sfdClosed: true, allScrubbed: true });
    assert.ok(rCross.stderr.includes('reason=secret'), rCross.stderr);
    assert.ok(!rCross.stderr.includes(TEST_SEED_HEX));

    // Other forbidden env/file vars refuse and close verify FD.
    for (const [k, v] of [
      ['NOEVIA_OWNER_LOOP_VERIFY_KEY', KEY.verifyKeyHex],
      ['NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE', '/tmp/forbidden-verify-file'],
      ['NOEVIA_OWNER_LOOP_SIGNING_KEY', TEST_SEED_HEX],
      ['NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE', '/tmp/forbidden-signing-file'],
      ['NOEVIA_OWNER_LOOP_SECRET', TEST_SEED_HEX],
      ['NOEVIA_OWNER_LOOP_SECRET_FILE', '/tmp/forbidden-secret-file'],
    ]) {
      const rBad = spawnSync('bash', ['-c', `exec 6< <(printf '%s' '${KEY.verifyKeyHex}'); NOEVIA_OWNER_LOOP_VERIFY_KEY_FD=6 ${k}='${v}' node -e "$1"`, '--', script], { encoding: 'utf8' });
      assert.equal(rBad.status, 0, rBad.stderr);
      assert.deepEqual(JSON.parse(rBad.stdout), { loaded: false, vfdClosed: true, sfdClosed: null, allScrubbed: true });
      assert.ok(rBad.stderr.includes('reason=secret'));
      assert.ok(!rBad.stderr.includes(v));
    }

    // Weak point delivered via pipe -> refused and closed.
    const weakHex = '0100000000000000000000000000000000000000000000000000000000000000';
    const rWeak = spawnSync('bash', ['-c', `exec 6< <(printf '%s' '${weakHex}'); NOEVIA_OWNER_LOOP_VERIFY_KEY_FD=6 node -e "$1"`, '--', script], { encoding: 'utf8' });
    assert.equal(rWeak.status, 0, rWeak.stderr);
    assert.deepEqual(JSON.parse(rWeak.stdout), { loaded: false, vfdClosed: true, sfdClosed: null, allScrubbed: true });
    assert.ok(rWeak.stderr.includes('reason=secret'));
  });

  it('C5: refuses non-pipe verify-key FDs (regular file, unix socket, /dev/null) with reason=secret and closes FD', () => {
    const tmp = mkTmp();
    try {
      const keyFile = path.join(tmp.base, 'reg-verify-key');
      fs.writeFileSync(keyFile, KEY.verifyKeyHex, { mode: 0o600 });
      const nodeScript = `
        const fs = require('node:fs');
        const { takeLoopVerifyKeyFromEnv } = require(${JSON.stringify(path.join(__dirname, 'owner-loop.cjs'))});
        const fdNum = Number(process.env.NOEVIA_OWNER_LOOP_VERIFY_KEY_FD);
        const keyObj = takeLoopVerifyKeyFromEnv(process.env);
        let fdClosed = false;
        try { fs.fstatSync(fdNum); } catch (e) { fdClosed = (e.code === 'EBADF'); }
        process.stdout.write(JSON.stringify({ loaded: keyObj !== null, fdClosed }));
      `;
      for (const target of [keyFile, '/dev/null']) {
        const r = spawnSync('bash', ['-c', `exec 6<"$2"; NOEVIA_OWNER_LOOP_VERIFY_KEY_FD=6 node -e "$1"`, '--', nodeScript, target], { encoding: 'utf8' });
        assert.equal(r.status, 0, r.stderr);
        assert.deepEqual(JSON.parse(r.stdout), { loaded: false, fdClosed: true });
        assert.ok(r.stderr.includes('reason=secret'));
      }
      // Unix socket FD.
      const rSock = spawnSync('python3', ['-c', `
import os, socket, subprocess, sys
s1, s2 = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
s2.sendall(sys.argv[2].encode())
s2.close()
os.set_inheritable(s1.fileno(), True)
env = os.environ.copy()
env["NOEVIA_OWNER_LOOP_VERIFY_KEY_FD"] = str(s1.fileno())
p = subprocess.run(["node", "-e", sys.argv[1]], env=env, pass_fds=(s1.fileno(),), capture_output=True, text=True)
s1.close()
sys.stdout.write(p.stdout)
sys.stderr.write(p.stderr)
sys.exit(p.returncode)
`, nodeScript, KEY.verifyKeyHex], { encoding: 'utf8' });
      assert.equal(rSock.status, 0, rSock.stderr);
      assert.deepEqual(JSON.parse(rSock.stdout), { loaded: false, fdClosed: true });
      assert.ok(rSock.stderr.includes('reason=secret'));
    } finally {
      tmp.cleanup();
    }
  });
});

describe('AT-31: Sticky off-flag survives restart and fails closed on symlinks/errors', () => {
  it('persists across fresh route instances and refuses even when front/core switches & marker are on', async () => {
    const tmp = mkTmp();
    try {
      writeEnableMarker(tmp.stateDir);
      assert.equal(ownerLoop.setStickyOff(tmp.stateDir, 'account'), true);
      const users = new Map([['u-owner', { role: 'admin', disabled_at: null }]]);
      const srv = await startRouteServer({
        env: {
          NOEVIA_OWNER_LOOP: '1',
          NOEVIA_OWNER_LOOP_USER: 'u-owner',
          NOEVIA_OWNER_LOOP_STATE_DIR: tmp.stateDir,
        },
        dataDir: tmp.dataDir,
        authService: makeFakeAuth(users),
        verifyKey: KEY.publicKey,
        startId: TEST_START_ID,
      });
      try {
        const r = await sendRaw(srv.port, {
          headers: { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY) },
          body: VALID_BODY,
        });
        assert.equal(r.status, 403);
        assert.equal(r.json?.reason, 'off');
      } finally {
        await srv.close();
      }
      fs.unlinkSync(path.join(tmp.stateDir, 'off'));
      fs.symlinkSync(path.join(tmp.base, 'missing-target'), path.join(tmp.stateDir, 'off'));
      assert.deepEqual(ownerLoop.checkStickyOff(tmp.stateDir), { off: true, reason: 'off' });
    } finally {
      tmp.cleanup();
    }
  });
});

describe('AT-44: Positive enable marker outside UI_DATA_DIR / backups', () => {
  it('stays off on fresh install, restored UI_DATA_DIR backup, or state dir inside UI_DATA_DIR', () => {
    const tmp = mkTmp();
    try {
      assert.equal(ownerLoop.resolveStateDir({ NOEVIA_OWNER_LOOP_STATE_DIR: '' }, tmp.dataDir), null);
      assert.equal(ownerLoop.resolveStateDir({ NOEVIA_OWNER_LOOP_STATE_DIR: tmp.dataDir }, tmp.dataDir), null);
      assert.equal(ownerLoop.resolveStateDir({ NOEVIA_OWNER_LOOP_STATE_DIR: path.join(tmp.dataDir, 'loop') }, tmp.dataDir), null);
      assert.equal(ownerLoop.checkEnableMarker(tmp.stateDir).enabled, false);
      writeEnableMarker(tmp.stateDir, 0o644);
      assert.equal(ownerLoop.checkEnableMarker(tmp.stateDir).enabled, false);
      writeEnableMarker(tmp.stateDir, 0o600);
      assert.equal(ownerLoop.checkEnableMarker(tmp.stateDir).enabled, true);
    } finally {
      tmp.cleanup();
    }
  });
});

describe('AT-45: Forged Host: 127.0.0.1:<corePort> is refused with 404 and zero side effects', () => {
  it('refuses forged Host header with client-ip/xff, wrong host port, or bare Host', async () => {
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
        verifyKey: KEY.publicKey,
        startId: TEST_START_ID,
        log: (e) => logs.push(e),
      });
      try {
        for (const h of [
          { Host: `127.0.0.1:${srv.port}`, 'x-noevia-client-ip': '203.0.113.9', [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY) },
          { Host: 'noevia.example.com', [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY) },
          { Host: `127.0.0.1:${srv.port + 1}`, [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY) },
          { Host: '127.0.0.1', [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY) },
          { Host: 'localhost', [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY) },
          { Host: '[::1]', [ownerLoop.CAP_HEADER]: mintCap(VALID_BODY) },
          { Host: `127.0.0.1:${srv.port}`, [ownerLoop.CAP_HEADER]: VALID_STORE_SECRET },
        ]) {
          const r = await sendRaw(srv.port, { headers: h, body: VALID_BODY });
          assert.equal(r.status, 404);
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

describe('Slice 3a: limit reason codes, unparsable verify-key fd, sticky-off on a FIFO', () => {
  it('has the ledger / max-per-day / min-spacing codes; only ledger trips the sticky off-flag (config never does)', () => {
    for (const code of ['ledger', 'max-per-day', 'min-spacing', 'quiet-window']) {
      assert.ok(ownerLoop.REASON_CODE_SET.has(code), `missing reason code ${code}`);
    }
    assert.ok(ownerLoop.AUTO_OFF_REASONS.has('ledger'));
    for (const code of ['max-per-day', 'min-spacing', 'quiet-window', 'config', 'budget']) {
      assert.ok(!ownerLoop.AUTO_OFF_REASONS.has(code), `${code} must not trip the off-flag`);
    }
  });

  it('logs reason=secret (code only, never the value) when the fd value cannot be parsed', () => {
    for (const bad of ['abc', '0', '1', '2', '-3', '3.5', ' 7', '7 ', '0x9', '99999999999999999999']) {
      const logs = [];
      const env = { NOEVIA_OWNER_LOOP_VERIFY_KEY_FD: bad };
      assert.equal(ownerLoop.takeLoopVerifyKeyFromEnv(env, (l) => logs.push(l)), null, `fd ${JSON.stringify(bad)}`);
      assert.equal(env.NOEVIA_OWNER_LOOP_VERIFY_KEY_FD, undefined, 'the key is scrubbed');
      assert.equal(logs.length, 1, `fd ${JSON.stringify(bad)} logs once`);
      assert.ok(logs[0].includes('reason=secret'));
      assert.ok(!logs[0].includes(bad.trim()) || bad.trim().length < 3, 'no value in the log line');
    }
    for (const env of [{}, { NOEVIA_OWNER_LOOP_VERIFY_KEY_FD: '' }]) {
      const logs = [];
      assert.equal(ownerLoop.takeLoopVerifyKeyFromEnv(env, (l) => logs.push(l)), null);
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
