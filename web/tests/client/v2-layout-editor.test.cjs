'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const MODEL_PATH = path.resolve(__dirname, '../../src/v2/shell/layout-model.ts');
const model = () => require(MODEL_PATH);

test('normalizeLayout migrates old saved layouts safely and maps cozy density', () => {
  const { normalizeLayout, DEFAULT_LAYOUT } = model();
  const legacy = {
    rail: [{ id: 'quick', visible: false }],
    density: 'cozy',
    agentRecent: 'hide',
  };
  const migrated = normalizeLayout(legacy);
  assert.equal(migrated.density, 'comfortable');
  assert.equal(migrated.preset, DEFAULT_LAYOUT.preset);
  assert.equal(migrated.homeView, DEFAULT_LAYOUT.homeView);
  assert.equal(migrated.pin, DEFAULT_LAYOUT.pin);
  assert.deepEqual(migrated.status, []);
  assert.equal(migrated.agentRecent, 'hide');

  const withStatus = normalizeLayout({
    preset: 'pro',
    home: 'machines',
    pin: 'brain',
    status: ['engine', 'bogus', 'quota', 'engine'],
  });
  assert.equal(withStatus.preset, 'pro');
  assert.equal(withStatus.homeView, 'machines');
  assert.equal(withStatus.pin, 'brain');
  assert.deepEqual(withStatus.status, ['engine', 'quota']);
});

test('named saves normalise, upsert by name case-insensitively, and delete', () => {
  const { DEFAULT_LAYOUT, normalizeSavedLayouts, saveNamedLayout, deleteNamedLayout } = model();
  let list = normalizeSavedLayouts([
    null,
    { id: 'bad', name: '   ', layout: {} },
    { id: 's1', name: 'Desk', layout: { density: 'compact', pin: 'files' } },
  ]);
  assert.equal(list.length, 1);
  assert.equal(list[0].name, 'Desk');
  assert.equal(list[0].layout.density, 'compact');
  assert.equal(list[0].layout.pin, 'files');

  list = saveNamedLayout(list, 'desk', { ...DEFAULT_LAYOUT, density: 'comfortable', pin: 'brain' });
  assert.equal(list.length, 1);
  assert.equal(list[0].name, 'desk');
  assert.equal(list[0].layout.pin, 'brain');

  list = saveNamedLayout(list, 'Evening', { ...DEFAULT_LAYOUT, preset: 'simple' });
  assert.equal(list.length, 2);

  list = deleteNamedLayout(list, list[0].id);
  assert.equal(list.length, 1);
});

test('exportLayoutJson and importLayoutJson round-trip and enforce strict allowlist', () => {
  const { DEFAULT_LAYOUT, exportLayoutJson, importLayoutJson } = model();
  const custom = {
    ...DEFAULT_LAYOUT,
    preset: 'pro',
    homeView: 'tasks',
    density: 'compact',
    pin: 'inference',
    status: ['engine', 'approvals'],
    agentRecent: 'hide',
    agentRail: [
      { id: 'activity', visible: true },
      { id: 'tasks', visible: true },
      { id: 'workflows', visible: false },
      { id: 'machines', visible: true },
    ],
  };

  const json = exportLayoutJson(custom, 'Workstation');
  const ok = importLayoutJson(json, DEFAULT_LAYOUT);
  assert.equal(ok.ok, true);
  assert.equal(ok.name, 'Workstation');
  assert.equal(ok.layout.preset, 'pro');
  assert.equal(ok.layout.homeView, 'tasks');
  assert.equal(ok.layout.density, 'compact');
  assert.equal(ok.layout.pin, 'inference');
  assert.deepEqual(ok.layout.status, ['engine', 'approvals']);
  assert.equal(ok.layout.agentRecent, 'hide');
  assert.deepEqual(
    ok.layout.agentRail.map((e) => [e.id, e.visible]),
    [
      ['activity', true],
      ['tasks', true],
      ['workflows', false],
      ['machines', true],
    ],
  );

  const badKeys = importLayoutJson(
    JSON.stringify({
      name: 'Sneaky',
      layout: { preset: 'standard', nav: [['tasks', 1]], approvals: 'auto', diary: 'open' },
    }),
    DEFAULT_LAYOUT,
  );
  assert.equal(badKeys.ok, false);
  assert.equal(badKeys.error, 'keys');
  assert.deepEqual(badKeys.badKeys, ['approvals', 'diary']);

  const badTop = importLayoutJson(
    JSON.stringify({ name: 'Sneaky', role: 'admin', layout: { nav: [['tasks', 1]] } }),
    DEFAULT_LAYOUT,
  );
  assert.equal(badTop.ok, false);
  assert.equal(badTop.error, 'keys');
  assert.deepEqual(badTop.badKeys, ['role']);

  const badNav = importLayoutJson(
    JSON.stringify({ layout: { nav: [['unknown_surface', 1]] } }),
    DEFAULT_LAYOUT,
  );
  assert.equal(badNav.ok, false);
  assert.equal(badNav.error, 'shape');

  const badJson = importLayoutJson('{not json', DEFAULT_LAYOUT);
  assert.equal(badJson.ok, false);
  assert.equal(badJson.error, 'json');
});

test('layout undo/redo history tracks changes and restores snapshots', () => {
  const { DEFAULT_LAYOUT, EMPTY_HISTORY, pushHistory, undoHistory, redoHistory } = model();
  const s1 = { ...DEFAULT_LAYOUT, density: 'compact' };
  const s2 = { ...s1, pin: 'brain' };

  let hist = pushHistory(EMPTY_HISTORY, DEFAULT_LAYOUT);
  hist = pushHistory(hist, s1);

  const u1 = undoHistory(hist, s2);
  assert.ok(u1);
  assert.equal(u1.next.density, 'compact');
  assert.equal(u1.next.pin, 'none');

  const u2 = undoHistory(u1.hist, u1.next);
  assert.ok(u2);
  assert.equal(u2.next.density, 'comfortable');

  const r1 = redoHistory(u2.hist, u2.next);
  assert.ok(r1);
  assert.equal(r1.next.density, 'compact');
});
