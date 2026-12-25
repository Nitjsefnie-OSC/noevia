'use strict';
// What a tab, a shared link and the app on the home screen are called; and a small iPhone with its keyboard open (iPhone SE, iOS 27.2 simulator: 287 of the page's 549 stay in view).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const root = path.join(__dirname, '../..'); const read = (p) => fs.readFileSync(path.join(root, p), 'utf8');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('a page is called by its name and Noevia, and nothing is called a preview', async () => {
  await withDom(server, {}, async (d) => {
    const { pageTitle } = await d.ssr('/src/v2/lib/page-title.ts');
    assert.equal(pageTitle('Code'), 'Code · Noevia');
    for (const none of [undefined, '', '  ', 'Noevia', d.React.createElement('b')]) assert.equal(pageTitle(none), 'Noevia');
    const { SurfaceLayout } = await d.ssr('/src/v2/shell/SurfaceLayout.tsx');
    await d.mount(d.React.createElement(SurfaceLayout, { title: 'Make' }, 'x'));
    assert.equal(d.w.document.title, 'Make · Noevia');
  });
  assert.match(read('src/v2/shell/SettingsDialog.tsx'), /document\.title = pageTitle\(title\)/);
  for (const f of ['src/v2/shell/SettingsDialog.tsx', 'src/v2/shell/SurfaceLayout.tsx', 'ui-v2.html']) assert.doesNotMatch(read(f), /v2 preview/);
  for (const logo of fs.readdirSync(path.join(root, 'public/v2-assets/logo'))) {
    const file = `public/v2-assets/logo/${logo}/manifest.webmanifest`; if (!fs.existsSync(path.join(root, file))) continue;
    const m = JSON.parse(read(file)); assert.deepEqual([m.name, m.short_name], ['Noevia', 'Noevia'], logo);
  }
});

test('little room: a small phone while its keyboard is open, not a larger one, and not without the keyboard', async () => {
  await withDom(server, {}, async (d) => {
    const heard = { resize: new Set(), scroll: new Set() }; const now = { page: 549 };
    const vv = { height: 549, scale: 1, addEventListener: (n, f) => heard[n]?.add(f), removeEventListener: (n, f) => heard[n]?.delete(f) };
    Object.defineProperty(d.w, 'visualViewport', { configurable: true, value: vv });
    Object.defineProperty(d.w.document.documentElement, 'clientHeight', { configurable: true, get: () => now.page });
    const { useKeyboardOpen, useLittleRoom } = await d.ssr('/src/v2/lib/use-keyboard-open.ts');
    const Probe = () => d.React.createElement('output', null, `${useKeyboardOpen()} ${useLittleRoom()}`);
    await d.mount(d.React.createElement(Probe));
    const at = async (page, seen) => { now.page = page; vv.height = seen; await d.act(async () => { heard.resize.forEach((f) => f()); }); await d.settle(60); return d.q('output').textContent; };
    assert.equal(await at(549, 549), 'false false');
    assert.equal(await at(549, 287), 'true true', 'iPhone SE');
    assert.equal(await at(549, 549), 'false false', 'closed again: all of it is back');
    assert.equal(await at(699, 369), 'true false', 'iPhone 17e');
    assert.equal(await at(300, 300), 'false false', 'a low page without a keyboard');
  });
  const css = read('src/v2/tokens.css');
  assert.match(css, /\[data-little-room\] :is\(\[data-active-tasks\], \[data-reply-actions\]\) \{ display: none \}/);
  assert.match(read('src/v2/shell/AppShell.tsx'), /data-little-room=\{isMobile && littleRoom \? '' : undefined\}/);
  assert.match(read('src/v2/components/WaitingLine.tsx'), /<div role="status" data-active-tasks=""/); assert.match(read('src/v2/surfaces/Chat.tsx'), /data-reply-actions=""/);
});

test('the home indicator\'s room is left out where the keyboard lies over it', () => {
  const rule = /@utility pb-safe \{ padding-bottom: (.+?); \}/.exec(read('src/v2/tokens.css'))[1];
  const room = ({ page, seen, top = 0, inset = 34 }) => {
    const sum = rule.replaceAll('env(safe-area-inset-bottom, 0px)', `${inset}`).replaceAll('var(--visible-viewport-top, 0px)', `${top}`).replaceAll('var(--visible-viewport-height, 100dvh)', `${seen ?? page}`)
      .replaceAll('100dvh', `${page}`).replaceAll('px', '').replaceAll('calc', '').replaceAll('max', 'Math.max');
    assert.match(sum, /^[\d\s.,()\-+]*Math\.max[\d\s.,()\-+]*$/);
    return Function(`return ${sum}`)();
  };
  assert.equal(room({ page: 797, seen: 401 }), 0, 'the app on an iPhone 17e, keyboard open');
  assert.equal(room({ page: 797, seen: 797 }), 34); assert.equal(room({ page: 797 }), 34, 'before public/viewport.js has run');
  assert.equal(room({ page: 699, seen: 699, inset: 0 }), 0, 'a Safari tab');
});
