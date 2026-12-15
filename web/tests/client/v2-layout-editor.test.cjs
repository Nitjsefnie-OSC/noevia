'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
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
    agentRail: [{ id: 'workflows', visible: false }],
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
    [['workflows', false]],
  );
  // A layout shared from before the one-rail change may still name the rows it had; they are read and ignored, not refused.
  const old = importLayoutJson(JSON.stringify({ name: 'Old', layout: { nav: [['tasks', 1], ['workflows', 1], ['machines', 0], ['activity', 1], ['recent', 1]] } }), DEFAULT_LAYOUT);
  assert.equal(old.ok, true);
  assert.deepEqual(old.layout.agentRail.map((e) => [e.id, e.visible]), [['workflows', true]]);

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

test('layout editor offers no editable controls for remaining non-live schema fields (homeView, pin, status)', () => {
  const editorSrc = fs.readFileSync(path.resolve(__dirname, '../../src/v2/shell/LayoutEditor.tsx'), 'utf8');
  const dialogSrc = fs.readFileSync(path.resolve(__dirname, '../../src/v2/shell/SettingsPage.tsx'), 'utf8');
  const combined = editorSrc + '\n' + dialogSrc;

  for (const forbidden of [
    'LayoutSchemaControls',
    'LAYOUT_HOMES',
    'LAYOUT_PINS',
    'LAYOUT_STATUS_ITEMS',
    'toggleLayoutStatus',

    'data-layout-home',
    'data-layout-pin',
    'data-layout-status',
    'data-preview-pin',
    'data-preview-status',
  ]) {
    assert.equal(combined.includes(forbidden), false, `unexpected non-live control token: ${forbidden}`);
  }
  assert.equal(/\bset\(\s*['"](?:preset|homeView|pin|status)['"]/.test(combined), false, 'editor must not expose setters for non-live fields');
});

test('imported non-live schema fields are preserved in named saves and re-export', () => {
  const { DEFAULT_LAYOUT, importLayoutJson, exportLayoutJson, saveNamedLayout } = model();
  const res = importLayoutJson(
    JSON.stringify({
      name: 'Forward',
      layout: { preset: 'pro', nav: [['tasks', 1]], home: 'machines', density: 'compact', pin: 'files', status: ['quota'] },
    }),
    DEFAULT_LAYOUT,
  );
  assert.equal(res.ok, true);
  const saved = saveNamedLayout([], 'Forward', res.layout);
  assert.equal(saved.length, 1);
  assert.equal(saved[0].layout.preset, 'pro');
  assert.equal(saved[0].layout.homeView, 'machines');
  assert.equal(saved[0].layout.pin, 'files');
  assert.deepEqual(saved[0].layout.status, ['quota']);

  const roundTrip = JSON.parse(exportLayoutJson(saved[0].layout));
  assert.equal(roundTrip.layout.preset, 'pro');
  assert.equal(roundTrip.layout['home'], 'machines');
  assert.equal(roundTrip.layout.pin, 'files');
  assert.deepEqual(roundTrip.layout.status, ['quota']);
});
