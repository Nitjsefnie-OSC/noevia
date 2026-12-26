'use strict';
// A browser whose storage is full (#4869): the notice that another account has signed in still reaches every tab, and no tab sends anything under another account's cookie.
// Two tabs of one browser: two windows over one shared localStorage with a limit. Made-up accounts and words only.
const test = require('node:test'), assert = require('node:assert/strict'), path = require('node:path'), { buildSync } = require('esbuild'), { JSDOM, VirtualConsole } = require('jsdom');
const ROOT = path.resolve(__dirname, '../..');
const code = buildSync({ stdin: { contents: `export {bindTabAccount, accountChangedElsewhere} from './src/shared/account-session'; export {claimDeviceState, announceSignIn} from './src/shared/account-device-state'; export {apiFetch} from './src/shared/api'; export {safeLocal, safeSession} from './src/shared/safe-storage';`, resolveDir: ROOT, loader: 'ts' },
  bundle: true, write: false, format: 'iife', globalName: 'X', platform: 'browser', define: { 'process.env.NODE_ENV': '"test"' }, logLevel: 'silent' }).outputFiles[0].text;
const MARK = 'noevia:session-account';
function browser() {
  const shared = new Map(), state = { limit: Infinity, cookie: 'account-a', sent: [] };
  const size = (m) => [...m].reduce((n, [k, v]) => n + k.length + v.length, 0);
  const local = { getItem: (k) => shared.get(k) ?? null, removeItem: (k) => { shared.delete(k); }, key: (i) => [...shared.keys()][i] ?? null, get length() { return shared.size; },
    setItem: (k, v) => { const next = new Map(shared).set(k, String(v)); if (size(next) > state.limit) throw new Error('QuotaExceededError'); shared.set(k, String(v)); } };
  const tab = () => {
    const w = new JSDOM('', { url: 'http://localhost/', runScripts: 'outside-only', virtualConsole: new VirtualConsole() }).window;
    Object.defineProperty(w, 'localStorage', { value: local, configurable: true });
    for (const k of ['Headers', 'Response', 'Request']) w[k] = globalThis[k];
    w.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
    w.fetch = async (url, init = {}) => { state.sent.push({ url: String(url), as: state.cookie, body: init.body }); return new w.Response('{}', { status: 200 }); };
    w.eval(code); return w;
  };
  return { shared, state, tab, fill: () => { state.limit = size(shared); } };
}
test('S3 the mark another tab writes is seen, also after a refused write of this tab', () => {
  const b = browser(), one = b.tab();
  one.X.bindTabAccount('account-a'); assert.equal(one.X.accountChangedElsewhere(), false);
  b.state.limit = 0; one.X.bindTabAccount('account-a'); b.state.limit = Infinity;
  b.shared.set(MARK, 'account-b');
  assert.equal(one.X.accountChangedElsewhere(), true);
});
for (const room of ['none at all', 'a cache']) test(`the storage is full (what can make room: ${room}): from the credential on, the other tab sends nothing under the new account`, async () => {
  const b = browser(), one = b.tab(), two = b.tab();
  one.X.claimDeviceState('account-a');
  if (room === 'a cache') b.shared.set('noevia:feature-flags', JSON.stringify({ agents: true, note: 'x'.repeat(200) }));
  b.fill();
  const send = async () => { try { await one.X.apiFetch('/api/chat', { method: 'POST', body: 'A made-up diary line of A.' }); } catch { /* refused in this tab */ } };
  await send(); assert.equal(b.state.sent.length, 1, 'while A is signed in it goes out');
  two.X.announceSignIn(); // before the credential goes out
  await send(); b.state.cookie = 'account-b'; await send();
  two.X.claimDeviceState('account-b');
  assert.equal(b.shared.get(MARK), 'account-b', 'the new name stands there');
  await send(); await new Promise((r) => setTimeout(r, 20)); await send();
  assert.deepEqual(b.state.sent.filter((x) => x.as === 'account-b' && x.body), [], 'nothing of A under B');
  assert.equal(two.X.accountChangedElsewhere(), false, 'and the tab of B works');
});
test('the storage is full and a tab is loaded as B, without a sign-in there: the old name does not stay, and the tab of A sends nothing', async () => {
  const b = browser(), one = b.tab();
  one.X.claimDeviceState('account-a'); b.fill(); b.state.cookie = 'account-b'; // B signed in where nothing could be written
  const longer = 'account-b-with-a-longer-name'; // doesn't fit in the old one's place
  const two = b.tab(); two.X.claimDeviceState(longer); // what a loaded page does with the session it finds
  assert.notEqual(b.shared.get(MARK), 'account-a', 'the new name, or none: never the old one');
  try { await one.X.apiFetch('/api/chat', { method: 'POST', body: 'A made-up diary line of A.' }); } catch { /* refused in this tab */ }
  assert.deepEqual(b.state.sent.filter((x) => x.body), []);
  assert.equal(two.X.accountChangedElsewhere(), false);
});
test('the tab\'s own storage: after a refused write the newest words are the ones in memory, and removing them removes both', () => {
  const b = browser(), one = b.tab(), { safeSession, safeLocal } = one.X, real = one.Storage.prototype.setItem;
  safeSession.set('k', 'old'); one.Storage.prototype.setItem = () => { throw new Error('full'); }; safeSession.set('k', 'new'); one.Storage.prototype.setItem = real;
  assert.equal(safeSession.get('k'), 'new'); safeSession.remove('k'); assert.equal(safeSession.get('k'), null);
  safeLocal.set('l', 'old'); b.state.limit = 0; safeLocal.set('l', 'new'); assert.equal(safeLocal.get('l'), 'old', 'what all tabs share is what is stored');
});
