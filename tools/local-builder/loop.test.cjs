'use strict';

const assert = require('node:assert/strict');
const { mkdtemp, rm } = require('node:fs/promises');
const { createServer } = require('node:http');
const { tmpdir } = require('node:os');
const { resolve, join } = require('node:path');
const { once } = require('node:events');
const { test } = require('node:test');
const { runBuilder } = require('./loop.cjs');
const { createGateClient } = require('./lib/clients.cjs');

const modelId = 'fixture-' + 4;
const z = (...fields) => fields.join('\0') + '\0';
const changed = path => ({ paths: [path], nameStatus: z('M', path),
  rawMode: z(':100644 100644 abcd efab M', path), lines: 1, text: '+fixture change' });
const task = { kind: 'fix', text: 'Fix the synthetic fixture', paths: ['src/widget.cjs'], files: [],
  failingTest: 'expected true', tree: 'src/widget.cjs' };

function fixture(overrides = {}) {
  const route = [], prompts = [], files = new Map();
  let now = 1, tests = 0, diff = overrides.diff ?? changed('src/widget.cjs');
  const gate = createGateClient('http://127.0.0.1:1/v1', async url => {
    const path = new URL(url).pathname;
    route.push(path);
    if (path === '/v1/models') return Response.json({ object: 'list',
      data: (overrides.models ?? ['home', modelId]).map(id => ({ id, object: 'model', owned_by: 'home',
        context_length: 8192, meta: { n_ctx: 8192 }, status: { value: overrides.status?.(now) ?? 'loaded' } })) });
    assert.equal(path, '/activity');
    return Response.json({ window_s: 900, ...(overrides.activity?.(now) ??
      { others_active: false, seconds_since: 901 }) });
  });
  const config = { role: 'builder', roles: { builder: modelId }, baseUrl: 'http://127.0.0.1:1/v1',
    minIdleSeconds: overrides.minIdleSeconds, modelAlias: overrides.modelAlias, maxCompletions: overrides.maxCompletions };
  const deps = {
    gate,
    clock: { now: () => now, wait: async ms => { now += ms; }, timeout: () => new AbortController().signal },
    pi: {
      kill: async () => {},
      configure: async spec => assert.equal(spec.modelId, modelId),
      prompt: async (prompt, options) => {
        prompts.push(prompt);
        return overrides.prompt?.(prompts.length, options) ?? { edited: true };
      },
    },
    fs: {
      read: async name => files.get(name),
      write: async (name, content) => files.set(name, content),
      diff: async () => diff,
      lstat: async () => ({ isSymbolicLink: () => false }),
    },
    runTest: async () => { tests++; return overrides.test ?? { code: 0 }; },
  };
  deps.stateFiles = { read: deps.fs.read, write: deps.fs.write };
  return { run: input => runBuilder(config, input ?? task, deps), deps, route, prompts, files,
    now: () => now, tests: () => tests, setNow: value => { now = value; }, setDiff: value => { diff = value; } };
}

test('default owner-idle rule waits ten minutes and saves resumable state', async () => {
  const f = fixture({ activity: () => ({ others_active: false, seconds_since: 100 }) });
  assert.equal(await f.run(), 2);
  assert.equal(f.now(), 600_001);
  assert.equal(f.route.filter(path => path === '/activity').length, 21);
  assert.equal(f.prompts.length, 0);
  assert.equal(JSON.parse(f.files.get('STATE.json')).steps, 0);
});

test('owner-idle override still yields to others and polls each step', async () => {
  const f = fixture({ minIdleSeconds: 0,
    activity: now => ({ others_active: now === 1, seconds_since: null }) });
  assert.equal(await f.run(), 0);
  assert.equal(f.now(), 30_001);
  assert.equal(f.tests(), 1);
  assert.deepEqual(f.route, ['/v1/models', '/activity', '/activity']);
});

test('mid-step pause retries without a red round', async () => {
  const f = fixture({ prompt: n => {
    if (n === 1) throw Object.assign(Error('pause'), { status: 503 });
    return { edited: true };
  } });
  assert.equal(await f.run(), 0);
  assert.equal(f.tests(), 1);
  assert.equal(f.prompts.length, 2);
  assert.equal(f.now(), 30_001);
  assert.deepEqual(f.route, ['/v1/models', '/activity', '/activity']);
  assert.equal(JSON.parse(f.files.get('STATE.json')).rounds, 0);
});

test('three red edits produce the synthetic handback with the latest plan and test tail', async () => {
  const f = fixture({ test: { code: 1, output: 'failure tail' } });
  f.files.set('PLAN.md', 'Keep the fixture plan');
  f.files.set('NOTES.md', 'Reuse these notes');
  assert.equal(await f.run(), 3);
  assert.equal(f.tests(), 3);
  assert.match(f.prompts[0], /Keep the fixture plan[\s\S]*Reuse these notes/);
  assert.match(f.prompts[1], /failure tail/);
  assert.match(f.files.get('HANDBACK.md'), /Fix the synthetic fixture[\s\S]*Keep the fixture plan[\s\S]*failure tail[\s\S]*\+fixture change/);
});

test('denied pack and changed paths stop before invoking any tests', async () => {
  const initial = fixture();
  assert.equal(await initial.run({ ...task, files: [{ path: 'src/auth.cjs', content: 'fixture' }] }), 4);
  assert.deepEqual(initial.route, []);
  const variants = [changed('deploy/fixture.sh'),
    { nameStatus: z('R100', 'src/before', 'SECURITY.md'),
      rawMode: z(':100644 100644 abcd abcd R100', 'src/before', 'SECURITY.md') },
    { nameStatus: z('A', 'src/link'), rawMode: z(':000000 120000 0000 abcd A', 'src/link') }];
  for (const diff of variants) {
    const f = fixture({ diff: { paths: [], nameStatus: '', rawMode: '', lines: 0 }, prompt() {
      f.setDiff({ paths: [], lines: 1, ...diff });
      return { edited: true };
    } });
    assert.equal(await f.run(), 4);
    assert.equal(f.prompts.length, 1);
    assert.equal(f.tests(), 0);
  }
});

test('wrong or additional models refuse, and the gate alias can accompany the held model', async () => {
  for (const models of [[], ['wrong-' + 7], [modelId, 'other-' + 8], ['home', modelId, 'other-' + 8]]) {
    const f = fixture({ models });
    assert.equal(await f.run(), 1);
    assert.deepEqual(f.route, ['/v1/models']);
    assert.equal(f.prompts.length, 0);
  }
  const f = fixture({ models: ['home', modelId] });
  assert.equal(await f.run(), 0);
  const withAlias = fixture({ modelAlias: 'selected', models: ['selected', modelId] });
  assert.equal(await withAlias.run(), 0);
});

test('corrections consume steps and the prompt timeout never exceeds 420 seconds', async () => {
  const f = fixture({ prompt: async (_n, { reserveCorrection }) => {
    await reserveCorrection();
    await reserveCorrection();
    return { edited: false };
  } });
  const limits = [];
  f.deps.clock.timeout = ms => { limits.push(ms); return new AbortController().signal; };
  assert.equal(await f.run(), 2);
  assert.ok(limits.every(ms => ms <= 420_000));
  assert.equal(f.prompts.length, 4);
  assert.equal(JSON.parse(f.files.get('STATE.json')).steps, 12);
  const reported = fixture({ prompt: () => ({ edited: false, retries: 2 }) });
  assert.equal(await reported.run(), 2);
  assert.equal(reported.prompts.length, 4);
});

test('a timed-out prompt joins cancellation cleanup before retrying', async () => {
  let timeout, cleaned = false;
  const f = fixture({ prompt: (step, { signal }) => {
    if (step !== 1) {
      assert.ok(cleaned);
      return { edited: true };
    }
    const result = new Promise(resolve => signal.addEventListener('abort', () => {
      setImmediate(() => { cleaned = true; resolve({ edited: false }); });
    }));
    queueMicrotask(() => timeout.abort());
    return result;
  } });
  f.deps.clock.timeout = ms => {
    assert.ok(ms <= 420_000);
    timeout = new AbortController();
    return timeout.signal;
  };
  assert.equal(await f.run(), 0);
  assert.equal(f.tests(), 1);
  assert.equal(JSON.parse(f.files.get('STATE.json')).steps, 2);
});

test('every operation sees the deadline and a late read cannot start a scratchpad write', async () => {
  const f = fixture();
  const seen = [];
  f.deps.stateFiles.read = async (_name, options) => { seen.push(options); };
  f.deps.fs.read = async (name, options) => {
    seen.push(options);
    if (name === 'PLAN.md') f.setNow(2_400_001);
  };
  f.deps.fs.write = async () => assert.fail('late worktree write');
  f.deps.stateFiles.write = async (name, content, options) => {
    seen.push(options);
    assert.equal(name, 'STATE.json');
    f.files.set(name, content);
  };
  assert.equal(await f.run(), 2);
  assert.equal(f.prompts.length, 0);
  for (const options of seen) {
    assert.equal(options.deadline, 2_400_001);
    assert.ok(options.timeoutMs > 0 && options.timeoutMs <= 420_000);
    assert.ok(options.signal instanceof AbortSignal);
  }
});

test('null seconds_since requires continuous quiet polls and resets on owner activity', async () => {
  for (const interrupted of [undefined, true, false]) {
    const f = fixture({ activity: now => {
      if (interrupted !== undefined && now === 300_001) {
        return { others_active: interrupted, seconds_since: 0 };
      }
      return { others_active: false, seconds_since: null };
    } });
    assert.equal(await f.run(), 0);
    assert.equal(f.now(), interrupted === undefined ? 900_001 : 1_230_001);
  }
});

test('direct Unix gate transport only calls the two read endpoints', async () => {
  const temp = await mkdtemp(join(tmpdir(), 'loop-'));
  const socket = resolve(temp, 'gate');
  const calls = [];
  const server = createServer((req, res) => {
    calls.push(req.url);
    res.end('{}');
  });
  try {
    server.listen(socket);
    await once(server, 'listening');
    const gate = createGateClient(socket);
    await gate.models();
    await gate.activity();
    assert.deepEqual(calls, ['/v1/models', '/activity']);
  } finally {
    await new Promise(done => server.close(done));
    await rm(temp, { recursive: true, force: true });
  }
});

test('an unjoined adapter consumes only the bounded cleanup window', async () => {
  let timeout, joining = false;
  const f = fixture({ prompt: () => {
    joining = true;
    queueMicrotask(() => timeout.abort());
    return new Promise(() => {});
  } });
  const limits = [];
  f.deps.clock.timeout = ms => {
    limits.push(ms);
    timeout = new AbortController();
    if (joining && ms === 2000) {
      joining = false;
      const cleanup = timeout;
      queueMicrotask(() => cleanup.abort());
    }
    if (ms === 5000) queueMicrotask(() => timeout.abort());
    return timeout.signal;
  };
  let kills = 0;
  for (const [name, operation] of Object.entries(f.deps.fs)) {
    f.deps.fs[name] = (...args) => { assert.equal(kills, 0, name); return operation(...args); };
  }
  f.deps.pi.kill = async ({ signal }) => {
    assert.ok(signal instanceof AbortSignal);
    kills++;
    return new Promise(() => {});
  };
  assert.equal(await f.run(), 5);
  assert.equal(kills, 1);
  assert.equal(f.prompts.length, 1);
  assert.ok(limits.includes(2000) && limits.includes(5000));
});

test('unsampled or failed gate polls reset the quiet clock', async () => {
  for (const condition of ['sleeping', 'restart']) {
    const f = fixture({ activity(now) {
      if (condition === 'restart' && now === 300_001) throw new Error('connection reset');
      return { others_active: false, seconds_since: null };
    }, status: now => condition === 'sleeping' && now === 300_001 ? 'sleeping' : 'loaded' });
    assert.equal(await f.run(), 0);
    assert.equal(f.now(), 1_230_001);
  }
});

test('completion receipts reach the separate handback before another step starts', async () => {
  const state = new Map();
  const f = fixture({ maxCompletions: 2, prompt: () => ({ edited: false, completions: 2, retries: 0 }) });
  f.deps.stateFiles = { read: async key => state.get(key), write: async (key, data) => state.set(key, data) };
  assert.equal(await f.run(), 3);
  assert.equal(f.prompts.length, 1);
  assert.match(state.get('HANDBACK.md'), /completion limit/i);
  assert.equal(f.files.has('HANDBACK.md') || f.files.has('STATE.json'), false);
});

test('owner hold blocks idle even when seconds_since is null and model is loaded', async () => {
  for (const payload of [
    { others_active: false, seconds_since: null, owner_hold: true },
    { others_active: false, seconds_since: null, ownerHold: true },
    { others_active: false, seconds_since: null, queue: { ownerHold: true } },
    { others_active: false, seconds_since: null, queue: { owner_hold: true } },
  ]) {
    const f = fixture({ activity: () => payload });
    assert.equal(await f.run(), 2);
    assert.equal(f.now(), 600_001);
    assert.equal(f.prompts.length, 0);
  }
});

test('owner hold mid-quiet window resets quiet clock before proceeding', async () => {
  const f = fixture({
    activity: now => ({
      others_active: false,
      seconds_since: null,
      owner_hold: now === 300_001,
    }),
  });
  assert.equal(await f.run(), 0);
  assert.equal(f.now(), 1_230_001);
  assert.equal(f.prompts.length, 1);
});

test('repeated emptyStop failures inject recovery hint and hand back early instead of burning all 12 steps', async () => {
  const state = new Map();
  let calls = 0;
  const f = fixture({
    prompt() {
      calls++;
      throw Object.assign(Error('empty completion'), { code: 'TRANSIENT', emptyStop: true, completions: 1, retries: 0 });
    },
  });
  f.deps.stateFiles = { read: async key => state.get(key), write: async (key, data) => state.set(key, data) };
  assert.equal(await f.run(), 3);
  assert.equal(calls, 3, 'should stop after 3 consecutive empty stops, not burn 12 steps');
  assert.ok(!/Recovery note/.test(f.prompts[0]), 'first prompt has no recovery note');
  assert.match(f.prompts[1], /Recovery note \(empty completion #1\)/);
  assert.match(f.prompts[2], /Recovery note \(empty completion #2\)/);
  assert.match(state.get('HANDBACK.md'), /empty_stop/i);
});

test('a successful step resets consecutiveEmptyStops and clears the recovery hint', async () => {
  let calls = 0;
  const f = fixture({
    prompt() {
      calls++;
      if (calls === 1 || calls === 2) {
        throw Object.assign(Error('empty completion'), { code: 'TRANSIENT', emptyStop: true, completions: 1, retries: 0 });
      }
      if (calls === 3) return { edited: false, completions: 1, retries: 0 };
      f.files.set('app.js', 'fixed\n');
      return { edited: true, completions: 1, retries: 0 };
    },
  });
  assert.equal(await f.run(), 0);
  assert.equal(calls, 4);
  assert.match(f.prompts[2], /Recovery note \(empty completion #2\)/);
  assert.ok(!/Recovery note/.test(f.prompts[3]), 'hint cleared after non-empty step');
});
