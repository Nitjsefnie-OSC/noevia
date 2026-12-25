'use strict';
const srcPath = require('./src-path.cjs');
// #791: unsent drafts (keyed by chat id only) and the last place (which names a chat) are this
// account's. Sign-out removes them; a sign-in by anyone else drops them before the app renders.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path'), vm = require('node:vm'), ts = require('typescript');

function fakeLocalStorage() {
  const store = new Map();
  return {
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => { store.set(key, String(value)); },
    removeItem: (key) => { store.delete(key); },
    keys: () => [...store.keys()],
    get length() { return store.size; },
    key: (i) => [...store.keys()][i] ?? null,
  };
}

const src = (name) => srcPath(name);
const { safeStorageModule } = require('./src-path.cjs');
function load(name, requireMap, extra = {}) {
  const exports_ = {};
  const code = ts.transpileModule(fs.readFileSync(src(name), 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const globals = { localStorage: global.localStorage, ...extra };
  vm.runInNewContext(code, { exports: exports_, require: (id) => (id === './safe-storage' ? safeStorageModule(globals) : id === './legacy-wire-names' && !(id in requireMap) ? load('legacy-wire-names.ts', {}) : requireMap[id]), ...globals, JSON, Date, Object });
  return exports_;
}
// #905: sign-in and sign-out also claim and clear the cached account preferences.
const session = () => load('account-session.ts', { './request-cache': { clearRequestCache() {} } }, { window: { dispatchEvent() {}, location: { reload() {} }, addEventListener() {}, removeEventListener() {} }, sessionStorage: { removeItem() {} }, Event: class { constructor(type) { this.type = type; } } });
const preferences = () => load('user-preferences.ts', { react: { useEffect() {}, useSyncExternalStore() {} }, './account-session': { accountChangedElsewhere: () => false }, './api': { apiFetch() {} } });
function fresh() {
  global.localStorage = fakeLocalStorage();
  const drafts = load('chat-drafts.ts', {});
  const lastView = load('last-view.ts', {});
  const pageDrafts = load('page-drafts.ts', {});
  const favoriteModels = load('favorite-models.ts', {});
  const device = load('account-device-state.ts', { './account-session': session(), './chat-drafts': drafts, './last-view': lastView, './user-preferences': preferences(), './page-drafts': pageDrafts, './favorite-models': favoriteModels, './novie-hints': load('novie-hints.ts', {}), './project-drafts': load('project-drafts.ts', {}) });
  return { drafts, lastView, device, pageDrafts, storage: global.localStorage };
}
const place = (user, chatId = 'chat-of-a') => ({ user, view: { kind: 'chat', chatId, projectId: null }, settings: null });

test('sign-out removes every draft and the last place from the device', () => {
  const { drafts, lastView, device, storage } = fresh();
  device.claimDeviceState('user-a');
  drafts.writeDraft('chat-of-a', 'synthetic unsent text');
  lastView.writeLastPlace(place('user-a'));
  device.clearDeviceState();
  assert.equal(storage.getItem('noevia:chat-drafts'), null);
  assert.equal(storage.getItem('noevia:chat-drafts-owner'), null);
  assert.equal(storage.getItem('noevia:last-view'), null);
  assert.equal(drafts.readDraft('chat-of-a'), '');
});

test('another account signing in never sees the previous account\'s drafts or last chat', () => {
  const { drafts, lastView, device, storage } = fresh();
  device.claimDeviceState('user-a');
  drafts.writeDraft('chat-of-a', 'synthetic unsent text');
  lastView.writeLastPlace(place('user-a'));
  // Session expired (no sign-out click), then B signs in on the same browser.
  device.claimDeviceState('user-b');
  assert.equal(drafts.readDraft('chat-of-a'), '');
  assert.equal(storage.getItem('noevia:chat-drafts'), null, 'A\'s text is not kept in storage either');
  assert.equal(lastView.readLastPlace(), null, 'B does not start on A\'s last chat');
  assert.equal(storage.getItem('noevia:chat-drafts-owner'), 'user-b');
  // B's own drafts then work as before.
  drafts.writeDraft('chat-of-b', 'b text');
  assert.equal(drafts.readDraft('chat-of-b'), 'b text');
});

test('the same account signing in again keeps its drafts and its last place', () => {
  const { drafts, lastView, device } = fresh();
  device.claimDeviceState('user-a');
  drafts.writeDraft('chat-of-a', 'synthetic unsent text');
  lastView.writeLastPlace(place('user-a'));
  device.claimDeviceState('user-a');
  assert.equal(drafts.readDraft('chat-of-a'), 'synthetic unsent text');
  assert.equal(lastView.readLastPlace().view.chatId, 'chat-of-a');
});

test('drafts saved before owners were recorded are kept only for the account the last place names', () => {
  let s = fresh();
  s.drafts.writeDraft('chat-of-a', 'legacy text');
  s.lastView.writeLastPlace(place('user-a'));
  s.device.claimDeviceState('user-a');
  assert.equal(s.drafts.readDraft('chat-of-a'), 'legacy text', 'the owner\'s own legacy drafts survive the upgrade');

  s = fresh();
  s.drafts.writeDraft('chat-of-a', 'legacy text');
  s.lastView.writeLastPlace(place('user-a'));
  s.device.claimDeviceState('user-b');
  assert.equal(s.drafts.readDraft('chat-of-a'), '');

  s = fresh();
  s.drafts.writeDraft('chat-of-a', 'legacy text');
  s.device.claimDeviceState('user-b');
  assert.equal(s.drafts.readDraft('chat-of-a'), '', 'unknown owner: dropped');

  s = fresh();
  s.storage.setItem('noevia:last-view', JSON.stringify(place(null)));
  s.device.claimDeviceState('user-b');
  assert.equal(s.lastView.readLastPlace(), null, 'a place with no recorded account is not reopened for anyone');
});

test('storage being unavailable never throws out of sign-in or sign-out', () => {
  global.localStorage = { getItem: () => { throw Error('blocked'); }, setItem: () => { throw Error('blocked'); }, removeItem: () => { throw Error('blocked'); } };
  const drafts = load('chat-drafts.ts', {}), lastView = load('last-view.ts', {});
  const device = load('account-device-state.ts', { './account-session': session(), './chat-drafts': drafts, './last-view': lastView, './user-preferences': preferences(), './page-drafts': load('page-drafts.ts', {}), './favorite-models': load('favorite-models.ts', {}), './novie-hints': load('novie-hints.ts', {}), './project-drafts': load('project-drafts.ts', {}) });
  assert.doesNotThrow(() => device.claimDeviceState('user-a'));
  assert.doesNotThrow(() => device.clearDeviceState());
});

test('sign-out also removes the unsaved text of Space pages (#2446)', () => {
  const { pageDrafts, device, storage } = fresh();
  device.claimDeviceState('user-a');
  pageDrafts.writePageDraft('space-1', 'page-1', { title: 'QA-2446 page', content: 'synthetic unsaved page text', baseVersion: 'v1', savedAt: 1 });
  assert.equal(storage.keys().some((k) => k.startsWith('noevia:space-page-draft:')), true);
  device.clearDeviceState();
  assert.deepEqual(storage.keys().filter((k) => k.startsWith('noevia:space-page-draft:')), [], 'nothing of the page text stays on the device');
});

test('the ticks on checklist cards go at sign-out and when another account signs in, and stay for the same account', () => {
  const { device, storage } = fresh();
  const KEY = 'noevia.v2.card-ticks';
  const signedInWithTicks = () => { device.claimDeviceState('user-a'); storage.setItem(KEY, '[["ui_x:0","101"]]'); };
  signedInWithTicks();
  device.claimDeviceState('user-a');
  assert.equal(storage.getItem(KEY), '[["ui_x:0","101"]]');
  device.claimDeviceState('user-b');
  assert.equal(storage.getItem(KEY), null, 'the next person finds none');
  signedInWithTicks();
  device.clearDeviceState();
  assert.equal(storage.getItem(KEY), null);
  storage.setItem(KEY, '[["ui_x:0","101"]]');
  device.claimDeviceState('user-a');
  assert.equal(storage.getItem(KEY), null, 'ticks nobody owns are nobody\'s');
});
