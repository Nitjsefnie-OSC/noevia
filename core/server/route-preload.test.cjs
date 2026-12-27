'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { startPreload, pinnedBrainModel } = require('./route-preload.cjs');

function fakeManager(states) {
  const loads = [];
  const unloads = [];
  const manager = {
    kind: 'llamacpp',
    async listModels() {
      return {
        ok: true,
        status: 200,
        body: {
          data: Object.entries(states).map(([id, value]) => ({
            id,
            loaded: value === 'loaded',
            status: { value },
          })),
        },
      };
    },
    async load(model) {
      loads.push(model);
      states[model] = 'loaded';
      return { ok: true, status: 200, body: { success: true } };
    },
    async unload(model) {
      unloads.push(model);
      states[model] = 'unloaded';
      return { ok: true, status: 200, body: { success: true } };
    },
  };
  return { manager, loads, unloads };
}

function withPinnedEnv(t, value) {
  const prev = process.env.NOEVIA_PINNED_BRAIN_MODEL;
  if (value === undefined) delete process.env.NOEVIA_PINNED_BRAIN_MODEL;
  else process.env.NOEVIA_PINNED_BRAIN_MODEL = value;
  t.after(() => {
    if (prev === undefined) delete process.env.NOEVIA_PINNED_BRAIN_MODEL;
    else process.env.NOEVIA_PINNED_BRAIN_MODEL = prev;
  });
}

test('pinnedBrainModel returns empty string when unset or blank, and trims values', () => {
  assert.equal(pinnedBrainModel({}), '');
  assert.equal(pinnedBrainModel({ NOEVIA_PINNED_BRAIN_MODEL: '' }), '');
  assert.equal(pinnedBrainModel({ NOEVIA_PINNED_BRAIN_MODEL: '   \t ' }), '');
  assert.equal(
    pinnedBrainModel({ NOEVIA_PINNED_BRAIN_MODEL: '  synthetic-brain-35b  ' }),
    'synthetic-brain-35b',
  );
});

test('releaseIfUnused baseline: unset NOEVIA_PINNED_BRAIN_MODEL unloads unused preloaded model', async (t) => {
  withPinnedEnv(t, undefined);
  const { manager, loads, unloads } = fakeManager({ 'synthetic-brain': 'unloaded' });
  const preload = await startPreload({ manager, model: 'synthetic-brain' });
  assert.ok(preload);
  assert.equal(await preload.settled, true);
  assert.deepEqual(loads, ['synthetic-brain']);

  const released = await preload.releaseIfUnused({
    idle: () => true,
    sleep: async () => {},
    settleMs: 0,
  });
  assert.equal(released, true);
  assert.deepEqual(unloads, ['synthetic-brain']);
});

test('releaseIfUnused skips unloading when model matches NOEVIA_PINNED_BRAIN_MODEL (trimmed)', async (t) => {
  withPinnedEnv(t, '  synthetic-brain  ');
  const logs = [];
  const states = { 'synthetic-brain': 'unloaded' };
  const { manager, loads, unloads } = fakeManager(states);
  const preload = await startPreload({
    manager,
    model: 'synthetic-brain',
    log: (m) => logs.push(m),
  });
  assert.ok(preload);
  assert.equal(await preload.settled, true);
  assert.deepEqual(loads, ['synthetic-brain']);

  const released = await preload.releaseIfUnused({
    idle: () => true,
    sleep: async () => {},
    settleMs: 0,
  });
  assert.equal(released, false);
  assert.deepEqual(unloads, []);
  assert.equal(states['synthetic-brain'], 'loaded');
  assert.ok(logs.some((line) => line.includes('pinned brain, skipping unused unload')));
});

test('releaseIfUnused still unloads a non-pinned model when NOEVIA_PINNED_BRAIN_MODEL names another model', async (t) => {
  withPinnedEnv(t, 'synthetic-brain');
  const states = { 'synthetic-other': 'unloaded' };
  const { manager, unloads } = fakeManager(states);
  const preload = await startPreload({ manager, model: 'synthetic-other' });
  assert.ok(preload);
  assert.equal(await preload.settled, true);

  const released = await preload.releaseIfUnused({
    idle: () => true,
    sleep: async () => {},
    settleMs: 0,
  });
  assert.equal(released, true);
  assert.deepEqual(unloads, ['synthetic-other']);
  assert.equal(states['synthetic-other'], 'unloaded');
});
