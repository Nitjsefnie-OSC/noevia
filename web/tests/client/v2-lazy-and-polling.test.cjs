'use strict';
// Performance pass: the heavy screens are fetched on first use (one chunk each), the first paint carries only the sign-in or the chat home, and
// nothing polls while the tab is hidden or after the screen is closed. jsdom through Vite SSR; chunk sizes are measured by `npm run build`.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const read = (...p) => fs.readFileSync(path.join(V2, ...p), 'utf8');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('main.tsx fetches only the sign-in up front: the signed-in app, the setup steps and the /device page are lazy', () => {
  const main = read('main.tsx');
  for (const [name, file] of [['SignedInApp', './shell/SignedIn'], ['SetupWizard', './shell/SetupWizard'], ['PasskeyOffer', './shell/SetupWizard'], ['DeviceApprovalPage', './shell/DeviceApprovalPage']]) {
    assert.match(main, new RegExp(`const ${name} = lazyNamed\\(\\(\\) => import\\('${file.replace(/[./]/g, '\\$&')}'\\), '${name}'\\)`), name);
  }
  assert.doesNotMatch(main, /^import \{[^}]*\} from '\.\/shell\/(AppShell|SetupWizard|DeviceApprovalPage)'/m, 'no static import of them');
});

test('the shell keeps Chat in the first chunk and fetches every other surface and the Settings dialog when first opened', () => {
  const shell = read('shell', 'AppShell.tsx');
  assert.match(shell, /^import \{ ChatSurface \} from '\.\.\/surfaces\/Chat';$/m);
  for (const [name, file] of [['AgentsSurface', 'Agents'], ['ProjectsSurface', 'Projects'], ['DiarySurface', 'Diary'], ['EngineSurface', 'Engine'], ['SpacesSurface', 'Spaces'], ['AssistantsSurface', 'Assistants']]) {
    assert.match(shell, new RegExp(`const ${name} = lazyNamed\\(\\(\\) => import\\('\\.\\./surfaces/${file}'\\), '${name}'\\)`), name);
    assert.doesNotMatch(shell, new RegExp(`^import \\{[^}]*\\} from '\\.\\./surfaces/${file}';`, 'm'), `${file} is not imported statically`);
  }
  assert.match(shell, /const SettingsPage = lazyNamed\(\(\) => import\('\.\/SettingsPage'\), 'SettingsPage'\)/);
  assert.match(shell, /surface === 'settings' && \(\s*<Later [^>]*><SettingsPage key="settings"/, 'the Settings code is only rendered (so fetched) when its route is open, inside the lazy boundary');
  const tabs = read('surfaces', 'ProjectTabs.tsx');
  for (const [name, file] of [['ResearchTab', 'ProjectResearch'], ['BrowserTab', 'ProjectBrowser'], ['CodeTab', 'ProjectCode']]) assert.match(tabs, new RegExp(`const ${name} = lazyNamed\\(\\(\\) => import\\('\\./${file}'\\), '${name}'\\)`), name);
});

test('a lazy surface shows a short Loading note and then the screen', async () => {
  await withDom(server, { role: 'member', hash: '#/chat', handler: () => undefined }, async (d) => {
    const { Later, lazyNamed } = await d.ssr('/src/v2/shell/lazy.tsx');
    const Lazy = lazyNamed(() => new Promise((resolve) => setTimeout(() => resolve({ Hello: () => d.React.createElement('p', { id: 'hello' }, 'Hello') }), 40)), 'Hello');
    await d.mount(d.React.createElement(Later, null, d.React.createElement(Lazy)));
    const { renderToString } = require('react-dom/server');
    const Pending = lazyNamed(() => new Promise(() => {}), 'Hello');
    assert.match(renderToString(d.React.createElement(Later, null, d.React.createElement(Pending))), /Loading…/, 'while the code is on its way (server render of the fallback)');
    assert.equal(d.q('#hello')?.textContent, 'Hello');
  });
});

// ── polling ──────────────────────────────────────────────────────────────────────────────

function setVisibility(w, state) {
  Object.defineProperty(w.document, 'visibilityState', { configurable: true, get: () => state });
  w.document.dispatchEvent(new w.Event('visibilitychange'));
}

test('useVisibleInterval reads on its interval while visible, not while hidden, once on coming back, and never after it stops', async () => {
  await withDom(server, { role: 'member', handler: () => undefined }, async (d) => {
    const { useVisibleInterval } = await d.ssr('/src/v2/lib/poll.ts');
    const reads = { n: 0 };
    const h = d.React.createElement;
    function Probe({ active }) { useVisibleInterval(active, () => { reads.n += 1; }, 20); return h('p', null, 'probe'); }
    await d.mount(h(Probe, { active: true }));
    await d.settle(110);
    const visibleReads = reads.n;
    assert.ok(visibleReads >= 3, `reads while visible: ${visibleReads}`);

    setVisibility(d.w, 'hidden');
    const atHide = reads.n;
    await d.settle(110);
    assert.equal(reads.n, atHide, 'a hidden tab asks nothing');

    setVisibility(d.w, 'visible');
    await d.settle(5);
    assert.ok(reads.n >= atHide + 1, 'coming back reads straight away');

    await d.mount(h(Probe, { active: false }));
    await d.settle(30);
    const atStop = reads.n;
    await d.settle(110);
    assert.equal(reads.n, atStop, 'inactive: nothing runs');

    await d.mount(h(Probe, { active: true }));
    await d.settle(60);
    await d.mount(h('p', null, 'gone'));
    await d.settle(30);
    const atUnmount = reads.n;
    await d.settle(110);
    assert.equal(reads.n, atUnmount, 'closed screen: nothing runs');
  });
});

test('the Drive, backup and setup waits use it, and no other timer in the Settings panes polls a hidden tab', () => {
  for (const file of [['shell', 'ConnectorsSection.tsx'], ['shell', 'SetupSteps.tsx'], ['shell', 'BackupsPane.tsx']]) {
    const src = read(...file);
    assert.match(src, /useVisibleInterval\(/, file.join('/'));
    assert.doesNotMatch(src, /setInterval/, `${file.join('/')} has no bare interval`);
  }
  const poll = read('data', 'poll.ts');
  assert.match(poll, /document\.visibilityState === 'hidden' && started/, 'the Engine polls skip a hidden tab');
});
