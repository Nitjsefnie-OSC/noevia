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
  // The v2 Diary drafts live in sessionStorage (safe-storage safeSession); give account-device-state a real one so the clear path is observable.
  const session_ = fakeLocalStorage();
  const drafts = load('chat-drafts.ts', {});
  const lastView = load('last-view.ts', {});
  const pageDrafts = load('page-drafts.ts', {});
  const favoriteModels = load('favorite-models.ts', {});
  const newChatFiles = load('new-chat-files.ts', {});
  const device = load('account-device-state.ts', { './account-session': session(), './chat-drafts': drafts, './last-view': lastView, './user-preferences': preferences(), './page-drafts': pageDrafts, './favorite-models': favoriteModels, './novie-hints': load('novie-hints.ts', {}), './diary-draft-keys': load('diary-draft-keys.ts', {}), './new-chat-files': newChatFiles }, { sessionStorage: session_ });
  return { drafts, lastView, device, pageDrafts, newChatFiles, storage: global.localStorage, session: session_ };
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
  const device = load('account-device-state.ts', { './account-session': session(), './chat-drafts': drafts, './last-view': lastView, './user-preferences': preferences(), './page-drafts': load('page-drafts.ts', {}), './favorite-models': load('favorite-models.ts', {}), './novie-hints': load('novie-hints.ts', {}), './diary-draft-keys': load('diary-draft-keys.ts', {}), './new-chat-files': load('new-chat-files.ts', {}) });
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

test('sign-out also removes a half-written Diary note left in the compose box (v2/surfaces/DiaryEditor.tsx)', () => {
  const { device, session } = fresh();
  device.claimDeviceState('user-a');
  // What DiaryEditor's composeKey writes when a note is typed but not yet added to the day.
  session.setItem('noevia.v2.diary.compose:user-a:2026-12-25', 'synthetic half-written diary note');
  // The day draft and file draft are cleared already; the compose note must go the same way.
  session.setItem('noevia.v2.diary.draft:user-a:2026-12-25', 'synthetic day draft');
  session.setItem('noevia.v2.diary.filedraft:user-a:some.md', 'synthetic file draft');
  device.clearDeviceState();
  assert.deepEqual(session.keys().filter((k) => k.startsWith('noevia.v2.diary.')), [], 'no Diary text of any kind stays on the device after sign-out');
});

test('another account signing in (no sign-out) drops the previous account\'s Diary drafts, and the same account keeps its own', () => {
  const { device, session } = fresh();
  // Every kind the code knows, from the code: a new one is in this test by itself.
  const diaryKeys = (u) => Object.values(load('diary-draft-keys.ts', {}).DIARY_DRAFT_PREFIXES).map((p) => `${p}${u}:2026-12-25`);
  assert.ok(diaryKeys('user-a').length >= 4);
  // A signs in and leaves every kind of unsaved Diary text in this tab.
  device.claimDeviceState('user-a');
  for (const k of diaryKeys('user-a')) session.setItem(k, 'synthetic A diary text');
  // Session expired (no sign-out click); B signs in on the same browser and this tab reloads as B.
  device.claimDeviceState('user-b');
  assert.deepEqual(session.keys().filter((k) => k.startsWith('noevia.v2.diary.')), [], 'none of A\'s Diary text stays in the tab for B');
  // B's own Diary drafts, and A's again, survive a re-claim by the same account.
  for (const k of diaryKeys('user-b')) session.setItem(k, 'synthetic B diary text');
  device.claimDeviceState('user-b');
  assert.deepEqual(session.keys().filter((k) => k.startsWith('noevia.v2.diary.')).sort(), diaryKeys('user-b').sort(), 'B\'s own Diary drafts are kept when B signs in again');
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

test('files on an unsent new chat: a session that ended by itself keeps them for the same account, another account finds nothing', () => {
  const held = { chatId: 'n1', contextId: 'ctx-n1', items: [{ name: 'synthetic.txt', path: 'Chats/Text/synthetic.txt', image: false }] };
  const { device, newChatFiles, storage } = fresh();
  device.claimDeviceState('user-a');
  newChatFiles.holdChat('user-a', held);
  // The session ends: no sign-out ran. The same account comes back.
  device.claimDeviceState('user-a');
  assert.equal(newChatFiles.heldChat('user-a').chatId, 'n1');
  // It ends again, and somebody else signs in: gone from the device, not only not shown.
  device.claimDeviceState('user-b');
  assert.equal(storage.getItem('noevia:new-chat-files'), null);
  assert.equal(storage.keys().some((k) => /synthetic\.txt/.test(storage.getItem(k))), false);
  device.claimDeviceState('user-a');
  assert.equal(newChatFiles.heldChat('user-a'), null, 'and it does not come back');
});

test('files on an unsent new chat that nobody can be named for go at the next sign-in', () => {
  for (const kept of ['not json', 'null', '{}', '{"chats":[{"chatId":"n1"}]}']) {
    const { device, storage } = fresh();
    storage.setItem('noevia:new-chat-files', kept);
    device.claimDeviceState('user-a');
    assert.equal(storage.getItem('noevia:new-chat-files'), null, kept);
  }
});
