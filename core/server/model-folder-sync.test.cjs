'use strict';
const test = require('node:test'), assert = require('node:assert/strict'), fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { createFolderSync } = require('./model-folder-sync.cjs');

const fail = (status, message = 'no') => Object.assign(Error(message), { status });

test('new files are registered once and the engine is reloaded once', async () => {
  const registered = [], logs = []; let reloads = 0, stems = ['new-a', 'new-b'];
  const sync = createFolderSync({ listUnregistered: async () => stems, register: async (s) => { registered.push(s); }, reloadPresets: async () => { reloads++; return { ok: true }; }, log: (m) => logs.push(m) });
  await sync.run();
  assert.deepEqual(registered, ['new-a', 'new-b']);
  assert.equal(reloads, 1);
  assert.match(logs[0], /set up 2 new models.*new-a, new-b/);
  stems = [];
  await sync.run();
  assert.equal(reloads, 1, 'nothing new, no reload');
});

test('a file the manager refuses is never retried, across restarts', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'folder-sync-'));
  const file = path.join(dir, 'skip.json');
  try {
    let attempts = 0;
    const make = () => createFolderSync({ stateFile: file, listUnregistered: async () => ['mtp-head'], register: async () => { attempts++; throw fail(400, 'draft heads are not registered on their own'); }, reloadPresets: async () => ({ ok: true }) });
    const first = make();
    await first.run(); await first.run();
    assert.equal(attempts, 1);
    assert.deepEqual(first.skipped(), ['mtp-head']);
    await make().run();
    assert.equal(attempts, 1, 'the skip list survives a restart');
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('a transient failure is retried next time, and a busy engine is reported not fatal', async () => {
  let attempts = 0; const logs = [];
  const sync = createFolderSync({ listUnregistered: async () => ['later'], register: async () => { if (++attempts === 1) throw fail(502, 'model manager unreachable'); }, reloadPresets: async () => ({ ok: false, status: 409 }), log: (m) => logs.push(m) });
  await sync.run();
  assert.equal(attempts, 1);
  await sync.run();
  assert.equal(attempts, 2);
  assert.match(logs.at(-1), /after its next reload/);
});

test('a failing scan is logged and never throws', async () => {
  const logs = [];
  const sync = createFolderSync({ listUnregistered: async () => { throw Error('offline'); }, register: async () => {}, reloadPresets: async () => ({ ok: true }), log: (m) => logs.push(m) });
  const out = await sync.run();
  assert.equal(out.error, 'offline');
  assert.match(logs[0], /folder scan failed: offline/);
});

test('scans repeat on a timer and stop cleanly', async () => {
  const timers = []; let runs = 0;
  const sync = createFolderSync({ listUnregistered: async () => { runs++; return []; }, register: async () => {}, reloadPresets: async () => ({ ok: true }),
    setTimer: (fn) => { timers.push(fn); return { id: timers.length, unref() {} }; }, clearTimer: () => {} });
  sync.start(); sync.start();
  assert.equal(timers.length, 1, 'start twice, one timer');
  await timers[0]();
  assert.equal(runs, 1);
  assert.equal(timers.length, 2, 'reschedules itself');
  sync.stop();
});

test('#872 no models.ini write while calibration or auto-tune runs; the next tick registers', async () => {
  const registered = []; let busy = true, listed = 0, reloads = 0;
  const sync = createFolderSync({ busy: () => busy, listUnregistered: async () => { listed++; return ['new-a', 'new-b']; },
    register: async (s) => { registered.push(s); if (registered.length === 1) busy = true; }, reloadPresets: async () => { reloads++; return { ok: true }; } });
  const skipped = await sync.run();
  assert.equal(skipped.deferred, true);
  assert.equal(listed, 0); assert.deepEqual(registered, []); assert.equal(reloads, 0);
  // A tune that starts mid-scan stops the remaining registrations.
  busy = false;
  const partial = await sync.run();
  assert.deepEqual(registered, ['new-a']); assert.equal(partial.deferred, true); assert.equal(reloads, 1);
  busy = false;
  const rest = await sync.run();
  assert.equal(rest.deferred, undefined);
  assert.deepEqual(registered, ['new-a', 'new-a', 'new-b']);
  // A busy check that throws counts as busy.
  const failing = createFolderSync({ busy: () => { throw Error('no manager'); }, listUnregistered: async () => ['x'], register: async () => { throw Error('must not run'); }, reloadPresets: async () => ({ ok: true }) });
  assert.equal((await failing.run()).deferred, true);
});

test('#2276 a chat starting during the scan defers registration without permanently skipping files', async () => {
  const { createMaintenanceGate } = require('./inference-maintenance.cjs');
  const gate = createMaintenanceGate();
  const added = []; let endChat;
  const sync = createFolderSync({
    listUnregistered: async () => { endChat = gate.enter(); return ['later']; },
    register: async s => added.push(s),
    writePresets: async (write, reloadIf) => {
      let release;
      try { release = await gate.hold(); } catch (e) { throw Object.assign(e, { holdRefused: true }); }
      try { const written = await write(); return { written, reload: reloadIf(written) ? { ok: true } : null }; }
      finally { release(); }
    },
  });
  assert.equal((await sync.run()).deferred, true);
  assert.deepEqual(added, []);
  assert.deepEqual(sync.skipped(), []);
  endChat();
});

test('#2276 folder registration and its single reload keep the hold across the entire batch', async () => {
  const { createMaintenanceGate } = require('./inference-maintenance.cjs');
  const gate = createMaintenanceGate();
  const added = []; let reloads = 0, refused = true;
  const sync = createFolderSync({
    busy: () => gate.held(), listUnregistered: async () => ['one', 'two'],
    register: async s => { assert.throws(() => gate.enter(), e => e.status === 503); added.push(s); },
    writePresets: async (write, reloadIf) => {
      if (refused) throw Object.assign(Error('busy'), { status: 409, holdRefused: true });
      const release = await gate.hold();
      try {
        const written = await write();
        assert.equal(reloadIf(written), true);
        assert.throws(() => gate.enter(), e => e.status === 503);
        reloads++; return { written, reload: { ok: true } };
      } finally { release(); }
    },
  });
  assert.equal((await sync.run()).deferred, true);
  assert.deepEqual(sync.skipped(), []);
  refused = false;
  assert.deepEqual((await sync.run()).added, ['one', 'two']);
  assert.deepEqual(added, ['one', 'two']);
  assert.equal(reloads, 1);
  const exit = gate.enter(); exit();
});

// Execute the real index wiring: a configured loader must not read the manager in its TDZ.
test('#2305 configured loader wires the gated folder writer after manager creation', async () => {
  const vm = require('node:vm');
  const source = fs.readFileSync(path.join(__dirname, 'index.cjs'), 'utf8');
  const from = source.indexOf('// User-created projects;');
  const to = source.indexOf('// noevia#2115: leases still held', from);
  assert.ok(from >= 0 && to > from);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'folder-sync-boot-'));
  let held = false, writes = 0, reloads = 0;
  const manager = {
    tuningActive: () => false,
    async writePresets(write, reloadIf) {
      assert.equal(this, manager); held = true; writes++;
      try { const written = await write(); assert.equal(reloadIf(written), true); reloads++; return { reload: { ok: true } }; }
      finally { held = false; }
    },
    reloadPresets: () => { throw Error('reload must stay inside the writer'); },
  };
  const context = {
    process: { env: { MODEL_LOADER_URL: 'http://synthetic-loader.invalid', LLAMACPP_AUTOCONFIG_MEMORY_GIB: '8' } },
    path, DATA_DIR: dir, MODEL_MANAGER_KIND: 'llamacpp', MODEL_MANAGER_BASE: 'http://synthetic-router.invalid', INFERENCE_KEY: 'synthetic',
    require, console, inferenceBudget: {}, fetchJson: () => { throw Error('no network during construction'); },
    // The front's store client (index.cjs PROJECT_STORE); none here, so the manager keeps the local preset reload guard.
    PROJECT_STORE: null,
    // Row J: no store secret here, so the lease authority client answers unavailable (and never reaches the network).
    FRONT_SECRET: '',
    createModelManager: () => manager,
    modelService: { async managerFetch(route, method) {
      if (route === 'models') return { ok: true, body: { unregistered: ['synthetic'] } };
      assert.equal(route, 'sections/synthetic/safe-defaults'); assert.equal(method, 'POST'); assert.equal(held, true);
      return { ok: true };
    } },
  };
  try {
    vm.runInNewContext(source.slice(from, to) + '\n;globalThis.sync = folderSync;', context, { timeout: 1000 });
    assert.deepEqual((await context.sync.run()).added, ['synthetic']);
    assert.equal(writes, 1); assert.equal(reloads, 1); assert.equal(held, false);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('#2841 stop() while a scan runs keeps the schedule stopped', async () => {
  const timers = []; let release; let runs = 0;
  const gate = new Promise((r) => { release = r; });
  const sync = createFolderSync({ listUnregistered: async () => { runs++; await gate; return []; }, register: async () => {}, reloadPresets: async () => ({ ok: true }),
    setTimer: (fn) => { timers.push(fn); return { unref() {} }; }, clearTimer: () => {} });
  sync.start();
  const tick = timers[0]();
  while (runs === 0) await new Promise((r) => setImmediate(r));
  sync.stop();
  release();
  await tick;
  assert.equal(timers.length, 1, 'a stopped sync does not arm another scan');
  sync.start();
  assert.equal(timers.length, 2, 'start() after stop() arms the schedule again');
});

test('#2841 a stem listed twice is registered once and is not put on the never-retry list', async () => {
  const registered = [];
  const sync = createFolderSync({ listUnregistered: async () => ['dup', 'dup'],
    register: async (s) => { if (registered.includes(s)) throw fail(409, 'name taken'); registered.push(s); }, reloadPresets: async () => ({ ok: true }) });
  const out = await sync.run();
  assert.deepEqual(registered, ['dup']);
  assert.deepEqual(out.added, ['dup']);
  assert.deepEqual(sync.skipped(), [], 'the registered stem is not remembered as refused');
});

test('#3506 holding a model keeps its file on disk, skips registration across ticks/restarts, and unholding lets it register again', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'folder-sync-held-'));
  const modelsDir = path.join(dir, 'models');
  fs.mkdirSync(modelsDir);
  const gguf = path.join(modelsDir, 'parked-Q4_K_M.gguf');
  fs.writeFileSync(gguf, 'synthetic-gguf-bytes');
  const file = path.join(dir, 'model-folder-sync.json');
  try {
    const registered = [], logs = [];
    let reloads = 0;
    const make = () => createFolderSync({
      stateFile: file,
      listUnregistered: async () => ['parked-Q4_K_M', 'active-Q4_K_M'],
      register: async (s) => { registered.push(s); },
      reloadPresets: async () => { reloads++; return { ok: true }; },
      log: (m) => logs.push(m),
    });
    const sync = make();
    assert.equal(sync.hold('parked-Q4_K_M'), true);
    assert.deepEqual(sync.held(), ['parked-Q4_K_M']);
    const first = await sync.run();
    const second = await sync.run();
    assert.deepEqual(registered, ['active-Q4_K_M', 'active-Q4_K_M']);
    assert.deepEqual(first.held, ['parked-Q4_K_M']);
    assert.deepEqual(second.held, ['parked-Q4_K_M']);
    assert.deepEqual(sync.skipped(), [], 'held models stay out of the permanent skip list');
    assert.equal(fs.readFileSync(gguf, 'utf8'), 'synthetic-gguf-bytes', 'GGUF file stays untouched on disk');

    // Restart preserves both held and skip lists.
    const restarted = make();
    assert.deepEqual(restarted.held(), ['parked-Q4_K_M']);
    const third = await restarted.run();
    assert.deepEqual(third.added, ['active-Q4_K_M']);
    assert.deepEqual(third.held, ['parked-Q4_K_M']);

    // Unhold lets the next tick register it again without touching the file.
    assert.equal(restarted.unhold('parked-Q4_K_M'), true);
    assert.equal(restarted.unhold('parked-Q4_K_M'), false);
    assert.deepEqual(restarted.held(), []);
    const afterUnhold = await restarted.run();
    assert.deepEqual(afterUnhold.added, ['parked-Q4_K_M', 'active-Q4_K_M']);
    assert.deepEqual(afterUnhold.held, []);
    assert.equal(fs.existsSync(gguf), true);
    assert.ok(reloads >= 4);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('#3506 invalid and malformed held-list entries fail safely without crashing sync', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'folder-sync-bad-held-'));
  const file = path.join(dir, 'model-folder-sync.json');
  try {
    const logs = [], registered = [];
    // Corrupt JSON on startup.
    fs.writeFileSync(file, '{not valid json');
    const corrupt = createFolderSync({
      stateFile: file,
      listUnregistered: async () => ['ok-model'],
      register: async (s) => { registered.push(s); },
      reloadPresets: async () => ({ ok: true }),
      log: (m) => logs.push(m),
    });
    assert.deepEqual(corrupt.held(), []);
    assert.deepEqual((await corrupt.run()).added, ['ok-model']);

    // Invalid hold/unhold arguments are refused safely without mutating state.
    for (const bad of ['', '   ', ' pad', 'pad ', '.', '..', '../escape', 'a/b', 'a\\b', 'bad\0name', 'bad\nname', 42, null, undefined, {}, 'a'.repeat(256)]) {
      assert.equal(corrupt.hold(bad), false, `hold must reject ${JSON.stringify(bad)}`);
      assert.equal(corrupt.unhold(bad), false, `unhold must reject ${JSON.stringify(bad)}`);
    }

    // Mixed valid + malformed entries in held array: valid ones stay held, bad ones are ignored.
    registered.length = 0;
    fs.writeFileSync(file, JSON.stringify({
      skip: ['refused-head', 99, ''],
      held: ['kept-model', '', '   ', '../escape', 'sub/path', 123, null, 'bad\nname', { a: 1 }],
    }));
    const mixed = createFolderSync({
      stateFile: file,
      listUnregistered: async () => ['kept-model', 'refused-head', 'fresh-model'],
      register: async (s) => { registered.push(s); },
      reloadPresets: async () => ({ ok: true }),
      log: (m) => logs.push(m),
    });
    assert.deepEqual(mixed.held(), ['kept-model']);
    assert.deepEqual(mixed.skipped(), ['refused-head']);
    const out = await mixed.run();
    assert.deepEqual(registered, ['fresh-model']);
    assert.deepEqual(out.held, ['kept-model']);
    assert.ok(logs.some((m) => /ignored invalid held-model/.test(m)));

    // Mid-run corrupt state file keeps last-known-good held list (does not accidentally register held model).
    registered.length = 0;
    fs.writeFileSync(file, '{corrupt again');
    const afterCorrupt = await mixed.run();
    assert.deepEqual(registered, ['fresh-model']);
    assert.deepEqual(afterCorrupt.held, ['kept-model']);

    // Mid-run non-array held field keeps last-known-good held list.
    registered.length = 0;
    fs.writeFileSync(file, JSON.stringify({ skip: ['refused-head'], held: 'not-an-array' }));
    const afterBadType = await mixed.run();
    assert.deepEqual(registered, ['fresh-model']);
    assert.deepEqual(afterBadType.held, ['kept-model']);

    // Valid edit on disk removing held entry allows registration on next tick.
    registered.length = 0;
    fs.writeFileSync(file, JSON.stringify({ skip: ['refused-head'], held: [] }));
    const afterEdit = await mixed.run();
    assert.deepEqual(registered, ['kept-model', 'fresh-model']);
    assert.deepEqual(afterEdit.held, []);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('#3506 a 409 held or operator_removed refusal from the loader is not poisoned into the permanent skip list', async () => {
  const registered = [], logs = [];
  let heldInLoader = true, removedInLoader = true;
  const sync = createFolderSync({
    listUnregistered: async () => ['held-in-ini', 'removed-by-op', 'draft-head'],
    register: async (s) => {
      if (s === 'held-in-ini' && heldInLoader) throw fail(409, 'section is held in models.held.ini');
      if (s === 'removed-by-op' && removedInLoader) throw Object.assign(fail(409, 'section was removed by an operator'), { code: 'operator_removed' });
      if (s === 'draft-head') throw fail(400, 'draft heads are not registered on their own');
      registered.push(s);
    },
    reloadPresets: async () => ({ ok: true }),
    log: (m) => logs.push(m),
  });
  const first = await sync.run();
  assert.deepEqual(first.added, []);
  assert.deepEqual(first.skipped, ['draft-head'], 'only permanent 400 refusal enters skip');
  assert.deepEqual(first.held, ['held-in-ini', 'removed-by-op']);

  // Once unheld in the loader, the next tick registers it cleanly.
  heldInLoader = false;
  removedInLoader = false;
  const second = await sync.run();
  assert.deepEqual(second.added, ['held-in-ini', 'removed-by-op']);
  assert.deepEqual(second.skipped, ['draft-head']);
  assert.deepEqual(second.held, []);
  assert.deepEqual(registered, ['held-in-ini', 'removed-by-op']);
});

test('#3506 index.cjs folderSync forwards loader detail and code on 409 refusal', async () => {
  const vm = require('node:vm');
  const source = fs.readFileSync(path.join(__dirname, 'index.cjs'), 'utf8');
  const from = source.indexOf('// User-created projects;');
  const to = source.indexOf('// noevia#2115: leases still held', from);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'folder-sync-idx-3506-'));
  let heldInLoader = true;
  const manager = { tuningActive: () => false, reloadPresets: async () => ({ ok: true }) };
  const context = {
    process: { env: { MODEL_LOADER_URL: 'http://synthetic-loader.invalid', LLAMACPP_AUTOCONFIG_MEMORY_GIB: '8' } },
    path, DATA_DIR: dir, MODEL_MANAGER_KIND: 'llamacpp', MODEL_MANAGER_BASE: 'http://synthetic-router.invalid', INFERENCE_KEY: 'synthetic',
    require, console, inferenceBudget: {}, fetchJson: () => { throw Error('no network'); },
    PROJECT_STORE: null, FRONT_SECRET: '',
    createModelManager: () => manager,
    modelService: { async managerFetch(route, method) {
      if (route === 'models') return { ok: true, body: { unregistered: ['parked'] } };
      assert.equal(route, 'sections/parked/safe-defaults'); assert.equal(method, 'POST');
      if (heldInLoader) return { ok: false, status: 409, body: { detail: 'section is held in models.held.ini' } };
      return { ok: true };
    } },
  };
  try {
    vm.runInNewContext(source.slice(from, to) + '\n;globalThis.sync = folderSync;', context, { timeout: 1000 });
    const first = await context.sync.run();
    assert.deepEqual(first.added, []);
    assert.deepEqual(first.skipped, []);
    assert.deepEqual(first.held, ['parked']);
    heldInLoader = false;
    const second = await context.sync.run();
    assert.deepEqual(second.added, ['parked']);
    assert.deepEqual(second.held, []);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('#3506 hold() during listUnregistered prevents registration in the same tick', async () => {
  const registered = [];
  let sync;
  sync = createFolderSync({
    listUnregistered: async () => { sync.hold('late-hold'); return ['late-hold', 'ok']; },
    register: async (s) => { registered.push(s); },
    reloadPresets: async () => ({ ok: true }),
  });
  const out = await sync.run();
  assert.deepEqual(registered, ['ok']);
  assert.deepEqual(out.added, ['ok']);
  assert.deepEqual(out.held, ['late-hold']);
});
