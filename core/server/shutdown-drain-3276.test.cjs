'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { execFileSync, spawn } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const SERVER_DIR = __dirname;
const runFresh = (script) => JSON.parse(execFileSync(process.execPath, ['-e', script], {
  cwd: SERVER_DIR,
  encoding: 'utf8',
  timeout: 10000,
}).trim());

test('shutdown-hooks default timeout is strictly below the 2.5 s node absence settle time and clamps > 2000 ms', () => {
  const res = runFresh(`
    const { EventEmitter } = require("node:events");
    const mod = require("./shutdown-hooks.cjs");
    const proc = Object.assign(new EventEmitter(), { pid: 1, killed: [], kill(p, s) { this.killed.push([p, s]); } });
    const h = mod.createShutdownHooks({ proc, timeoutMs: 3000 });
    h.add(() => new Promise(() => {}));
    const start = Date.now();
    h.run().then(() => {
      console.log(JSON.stringify({
        absenceSettleMs: mod.ABSENCE_SETTLE_MS,
        defaultTimeoutMs: mod.DEFAULT_TIMEOUT_MS,
        maxTimeoutMs: mod.MAX_TIMEOUT_MS,
        elapsedMs: Date.now() - start,
      }));
    });
  `);
  assert.equal(res.absenceSettleMs, 2500);
  assert.ok(typeof res.defaultTimeoutMs === 'number' && res.defaultTimeoutMs > 0 && res.defaultTimeoutMs < 2500,
    `defaultTimeoutMs=${res.defaultTimeoutMs}`);
  assert.ok(typeof res.maxTimeoutMs === 'number' && res.maxTimeoutMs <= 2000,
    `maxTimeoutMs=${res.maxTimeoutMs}`);
  assert.ok(res.elapsedMs < 2500, `clamped 3000 ms shutdown took ${res.elapsedMs} ms`);
});

test('tool-write-fence beginShutdown closes active leases, aborts signal, and blocks new sends and renewals', () => {
  const res = runFresh(`
    const fence = require("./tool-write-fence.cjs");
    let capturedLease = null;
    let capturedSignal = null;
    let renewCalls = 0;
    const outer = { open: () => true, renew: async () => { renewCalls += 1; return true; } };
    fence.run(outer, () => fence.send((lease, sig) => {
      capturedLease = lease;
      capturedSignal = sig;
      return new Promise(() => {});
    }));
    const openBefore = fence.leaseOpen(capturedLease);
    const leasesBefore = fence.leases();
    const renewPromise = fence.leaseRenew(capturedLease);
    fence.beginShutdown();
    const openAfter = fence.leaseOpen(capturedLease);
    const leasesAfter = fence.leases();
    const abortedAfter = !!(capturedSignal && capturedSignal.aborted);
    let sendCode = null;
    try { fence.send(() => "should-not-run"); } catch (e) { sendCode = e && e.code; }
    renewPromise.then(async (renewAfter) => {
      const renewPost = await fence.leaseRenew(capturedLease);
      console.log(JSON.stringify({
        openBefore, leasesBefore, openAfter, leasesAfter, abortedAfter,
        shuttingDown: fence.isShuttingDown(), sendCode, renewAfter, renewPost, renewCalls,
      }));
      process.exit(0);
    });
  `);
  assert.equal(res.openBefore, true);
  assert.equal(res.leasesBefore, 1);
  assert.equal(res.openAfter, false);
  assert.equal(res.leasesAfter, 0);
  assert.equal(res.abortedAfter, true);
  assert.equal(res.shuttingDown, true);
  assert.equal(res.sendCode, 'APPROVAL_REVOKED');
  assert.equal(res.renewAfter, false);
  assert.equal(res.renewPost, false);
});

test('gdrive-broker aborts in-flight writes on beginShutdown and never sends a 401 retry after shutdown', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-drain-3276-'));
  try {
    fs.writeFileSync(path.join(dir, 'gdrive-connections.json'), JSON.stringify({
      version: 1,
      backup: { usable: false, state: 'none' },
      personal: { u1: 'connected' },
    }));
    const abortRes = runFresh(`
      const fence = require("./tool-write-fence.cjs");
      const { createDriveAccounts } = require("./gdrive-broker.cjs");
      let fetchCalls = 0;
      let aborted = false;
      const accounts = createDriveAccounts({
        dataDir: ${JSON.stringify(dir)},
        broker: {
          gdriveSession: async () => ({ ok: true, session: { accessToken: "tok", expiresAt: Date.now() + 60000, generation: "g1" } }),
          gdriveReject: async () => {},
          gdriveDisconnect: async () => {},
        },
        apiBase: "http://127.0.0.1:9/drive/v3",
        fetchImpl: async (_url, init) => {
          fetchCalls += 1;
          return new Promise((_resolve, reject) => {
            if (init && init.signal) {
              init.signal.addEventListener("abort", () => {
                aborted = true;
                reject(init.signal.reason || new Error("aborted"));
              }, { once: true });
            }
            setTimeout(() => {
              if (typeof fence.beginShutdown === "function") fence.beginShutdown();
              if (!aborted) reject(new Error("not-aborted"));
            }, 15);
          });
        },
      });
      accounts.forUser({ id: "u1", role: "member" }).drive.request("http://127.0.0.1:9/drive/v3/files", { method: "POST" })
        .then(() => console.log(JSON.stringify({ fetchCalls, aborted, code: null })))
        .catch((e) => console.log(JSON.stringify({ fetchCalls, aborted, code: e && e.code || e.message })));
    `);
    assert.equal(abortRes.aborted, true, 'in-flight Drive write must abort on shutdown');
    assert.equal(abortRes.fetchCalls, 1);
    assert.equal(abortRes.code, 'APPROVAL_REVOKED');

    const retryRes = runFresh(`
      const fence = require("./tool-write-fence.cjs");
      const { createDriveAccounts } = require("./gdrive-broker.cjs");
      let fetchCalls = 0;
      const accounts = createDriveAccounts({
        dataDir: ${JSON.stringify(dir)},
        broker: {
          gdriveSession: async () => ({ ok: true, session: { accessToken: "tok-" + fetchCalls, expiresAt: Date.now() + 60000, generation: "g1" } }),
          gdriveReject: async () => {},
          gdriveDisconnect: async () => {},
        },
        apiBase: "http://127.0.0.1:9/drive/v3",
        fetchImpl: async () => {
          fetchCalls += 1;
          if (typeof fence.beginShutdown === "function") fence.beginShutdown();
          return { status: 401, ok: false, body: { cancel: async () => {} } };
        },
      });
      accounts.forUser({ id: "u1", role: "member" }).drive.request("http://127.0.0.1:9/drive/v3/files", { method: "POST" })
        .then(() => console.log(JSON.stringify({ fetchCalls, code: null })))
        .catch((e) => console.log(JSON.stringify({ fetchCalls, code: e && e.code || e.message })));
    `);
    assert.equal(retryRes.fetchCalls, 1, 'no 401 retry write may start after shutdown');
    assert.equal(retryRes.code, 'APPROVAL_REVOKED');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('mcp-wiring aborts in-flight write tool calls on beginShutdown and refuses 401 retry', () => {
  const abortRes = runFresh(`
    const { AsyncLocalStorage } = require("node:async_hooks");
    const fence = require("./tool-write-fence.cjs");
    const { createMcpWiring } = require("./mcp-wiring.cjs");
    const scope = new AsyncLocalStorage();
    let calls = 0;
    let aborted = false;
    const transport = {
      async listTools() { return [{ name: "write_doc", inputSchema: {} }]; },
      async connect() { return { session: "s1" }; },
      async disconnect() {},
      async callTool(_url, _s, _n, _a, _h, _t, signal) {
        calls += 1;
        return new Promise((_resolve, reject) => {
          if (signal) {
            signal.addEventListener("abort", () => {
              aborted = true;
              reject(signal.reason || new Error("aborted"));
            }, { once: true });
          }
          setTimeout(() => {
            if (typeof fence.beginShutdown === "function") fence.beginShutdown();
            if (!aborted) reject(new Error("not-aborted"));
          }, 15);
        });
      },
    };
    const wiring = createMcpWiring({
      servers: [{ id: "oauth", url: "http://127.0.0.1:9/mcp", auth: "oauth" }],
      scope,
      storageFor: () => null,
      isWriteTool: () => true,
      mcp: transport,
      discovery: {
        discover: async () => ({
          unchanged: false,
          generation: 1,
          incarnation: "inc-1",
          servers: [{ id: "oauth", url: "http://127.0.0.1:9/mcp", auth: "oauth", error: null, discoveredAt: Date.now(), toolCount: 1 }],
          offers: [{ name: "write_doc", server: "oauth", readOnly: false, tool: { type: "function", function: { name: "write_doc", description: "w", parameters: { type: "object", properties: {} } } } }],
          boxes: [],
          error: null,
          discoveredAt: Date.now(),
          failedAt: 0,
          remoteFailStreak: 0,
        }),
      },
      directoryMcp: { signal: () => 0, asServers: () => [], boxFor: () => null, headersFor: () => ({}) },
      directoryUrlAllowed: async () => true,
      credentialOriginAllowed: () => true,
      reduceToolResult: (text) => ({ text, reduced: false }),
      mcpOAuth: {
        connected: () => true,
        tokenFor: async () => "t1",
        session: async () => ({ accessToken: "t2", generation: "g2" }),
      },
      logger: { log() {}, warn() {}, error() {} },
    });
    (async () => {
      await wiring.warmMcpTools();
      let code = null;
      try { await scope.run({ authn: { user: { id: "u1" } } }, () => wiring.executeMcpToolCall("write_doc", {}, undefined, "oauth")); }
      catch (e) { code = e && e.code || e.message; }
      console.log(JSON.stringify({ calls, aborted, code }));
    })();
  `);
  assert.equal(abortRes.aborted, true, 'in-flight MCP write must abort on shutdown');
  assert.equal(abortRes.calls, 1);
  assert.equal(abortRes.code, 'APPROVAL_REVOKED');

  const retryRes = runFresh(`
    const { AsyncLocalStorage } = require("node:async_hooks");
    const fence = require("./tool-write-fence.cjs");
    const { createMcpWiring } = require("./mcp-wiring.cjs");
    const scope = new AsyncLocalStorage();
    let calls = 0;
    const transport = {
      async listTools() { return [{ name: "write_doc", inputSchema: {} }]; },
      async connect() { return { session: "s1" }; },
      async disconnect() {},
      async callTool() {
        calls += 1;
        if (typeof fence.beginShutdown === "function") fence.beginShutdown();
        throw Object.assign(new Error("401"), { httpStatus: 401 });
      },
    };
    const wiring = createMcpWiring({
      servers: [{ id: "oauth", url: "http://127.0.0.1:9/mcp", auth: "oauth" }],
      scope,
      storageFor: () => null,
      isWriteTool: () => true,
      mcp: transport,
      discovery: {
        discover: async () => ({
          unchanged: false,
          generation: 1,
          incarnation: "inc-1",
          servers: [{ id: "oauth", url: "http://127.0.0.1:9/mcp", auth: "oauth", error: null, discoveredAt: Date.now(), toolCount: 1 }],
          offers: [{ name: "write_doc", server: "oauth", readOnly: false, tool: { type: "function", function: { name: "write_doc", description: "w", parameters: { type: "object", properties: {} } } } }],
          boxes: [],
          error: null,
          discoveredAt: Date.now(),
          failedAt: 0,
          remoteFailStreak: 0,
        }),
      },
      directoryMcp: { signal: () => 0, asServers: () => [], boxFor: () => null, headersFor: () => ({}) },
      directoryUrlAllowed: async () => true,
      credentialOriginAllowed: () => true,
      reduceToolResult: (text) => ({ text, reduced: false }),
      mcpOAuth: {
        connected: () => true,
        tokenFor: async () => "t1",
        session: (() => { let n = 0; return async () => ({ accessToken: "t-" + (++n), generation: "g" + n }); })(),
      },
      logger: { log() {}, warn() {}, error() {} },
    });
    (async () => {
      await wiring.warmMcpTools();
      let code = null;
      try { await scope.run({ authn: { user: { id: "u1" } } }, () => wiring.executeMcpToolCall("write_doc", {}, undefined, "oauth")); }
      catch (e) { code = e && e.code || e.message; }
      console.log(JSON.stringify({ calls, code }));
    })();
  `);
  assert.equal(retryRes.calls, 1, 'no retry write may start after shutdown');
  assert.equal(retryRes.code, 'APPROVAL_REVOKED');
});

test('index.cjs wires writeFences.beginShutdown, bounded release hooks, and listener close into shutdownHooks', () => {
  const src = fs.readFileSync(path.join(SERVER_DIR, 'index.cjs'), 'utf8');
  assert.match(src, /shutdownHooks\.add\(\(\) => writeFences\.beginShutdown\(\)\)/);
  assert.match(src, /releaseLeases\(\{ timeoutMs: 1500 \}\)/);
  assert.match(src, /releaseMaintenanceHold\(\{ timeoutMs: 1500 \}\)/);
  assert.match(src, /shutdownHooks\.add\(closeServer\(server\)\)/);
  assert.match(src, /shutdownHooks\.add\(closeServer\(internalServer\)\)/);
});

test('process receiving SIGTERM with a hung write hook exits strictly within the 2.5 s settle window', async () => {
  const script = `
    const { createShutdownHooks } = require("./shutdown-hooks.cjs");
    const writeFences = require("./tool-write-fence.cjs");
    const hooks = createShutdownHooks();
    hooks.add(() => { if (typeof writeFences.beginShutdown === "function") writeFences.beginShutdown(); });
    hooks.add(() => new Promise(() => {}));
    hooks.install();
    console.log("READY");
    setInterval(() => {}, 10000);
  `;
  const child = spawn(process.execPath, ['-e', script], { cwd: SERVER_DIR, stdio: ['ignore', 'pipe', 'pipe'] });
  await new Promise((resolve, reject) => {
    let out = '';
    child.stdout.on('data', (chunk) => {
      out += chunk.toString();
      if (out.includes('READY')) resolve();
    });
    child.once('error', reject);
    child.once('exit', (code, sig) => reject(new Error(`exited early: code=${code} sig=${sig}`)));
  });
  const start = Date.now();
  child.kill('SIGTERM');
  const [code, signal] = await new Promise((resolve) => child.once('exit', (c, s) => resolve([c, s])));
  const elapsedMs = Date.now() - start;
  assert.equal(code, null);
  assert.equal(signal, 'SIGTERM');
  assert.ok(elapsedMs < 2500, `child shutdown took ${elapsedMs} ms, exceeding 2500 ms settle window`);
});
