'use strict';
// Settings layout on phones and long names, and the contrast of the status colours. jsdom through Vite SSR checks the
// structure (every page reachable, the name row truncates with a title); the visual result was checked in real Chrome
// at 1280 and 390 px, dark and light. jsdom has no layout, so it cannot prove overlap by itself.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

// WCAG contrast of the amber "Switched off" label (and the other status words) on every surface it can sit on.
const css = fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', 'tokens.css'), 'utf8');
const lum = (hex) => {
  const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((v) => (v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
};
const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
function blocks() {
  const out = [];
  const re = /(\[data-theme="(light|dark)"\][^{]*|:root[^{]*)\{([^}]*)\}/g;
  let m;
  while ((m = re.exec(css))) out.push({ sel: m[1].trim(), vars: Object.fromEntries([...m[3].matchAll(/--([\w-]+):\s*(#[0-9a-fA-F]{6})\b/g)].map((x) => [x[1], x[2]])) });
  return out;
}

test('the warning, danger and muted text colours keep 4.5:1 on every surface, in every theme', () => {
  const themes = blocks().filter((b) => b.vars.surface && b.vars.bg);
  assert.ok(themes.length >= 20, `found ${themes.length} theme blocks`);
  const base = { dark: themes.find((b) => b.sel.includes('"dark"') && b.vars.warning), light: themes.find((b) => b.sel.includes('"light"') && b.vars.warning) };
  for (const t of themes) {
    const mode = t.sel.includes('"light"') ? 'light' : 'dark';
    const vars = { ...base[mode].vars, ...t.vars };
    for (const name of ['warning', 'danger', 'text-muted', 'text-subtle']) {
      for (const on of ['bg', 'surface', 'elevated']) {
        if (!vars[name] || !vars[on]) continue;
        assert.ok(ratio(vars[name], vars[on]) >= 4.5, `${t.sel}: ${name} on ${on} is ${ratio(vars[name], vars[on]).toFixed(2)}`);
      }
    }
  }
});

const phone = (d) => { d.w.matchMedia = (query) => ({ matches: /max-width:\s*767px/.test(query), media: query, addEventListener() {}, removeEventListener() {} }); };
async function mountPage(d) {
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(Host));
  await d.settle();
}

test('the Settings page offers every page in a labelled list; on a phone that list is its own screen, and choosing a page opens it with a way back', async () => {
  // Wide: the list sits beside the page, the open page is marked, and the page has its own heading.
  await withDom(server, { hash: '#/settings/appearance', role: 'admin', handler: () => json({}, 404) }, async (d) => {
    await mountPage(d);
    const wide = d.qa('nav[aria-label="Settings pages"] [data-settings-page-btn]').map((b) => b.getAttribute('data-settings-page-btn'));
    assert.deepEqual(wide, ['appearance', 'layout', 'mods'], 'the open group lists its pages');
    assert.equal(d.qa('nav[aria-label="Settings pages"] [data-settings-group-btn]').length, 6);
    assert.equal(d.q('nav[aria-label="Settings pages"] [aria-current="page"]').getAttribute('data-settings-page-btn'), 'appearance');
    assert.equal(d.q('[data-settings-page] h1').textContent, 'Appearance');
    assert.equal(d.q('[data-settings-back]'), null, 'no back control beside the list');
    assert.equal(d.q('select[aria-label="Settings page"]'), null, 'the old phone <select> is gone');
    assert.doesNotMatch(d.q('nav[aria-label="Settings pages"]').className, /overflow-x/);
  });
  // Phone: #/settings is the list alone; a page replaces it and a back control returns.
  await withDom(server, { hash: '#/settings', role: 'admin', handler: () => json({}, 404) }, async (d) => {
    phone(d);
    await mountPage(d);
    const ids = d.qa('nav[aria-label="Settings pages"] [data-settings-group-btn]').map((b) => b.getAttribute('data-settings-group-btn'));
    assert.deepEqual(ids, ['accounts-ai', 'chat-assistant', 'appearance', 'agents-automation', 'privacy-data', 'system'], 'the 6 consolidated groups');
    assert.equal(d.q('.sbody'), null, 'only the list is on screen');
    assert.equal(d.q('nav[aria-label="Settings pages"] [aria-current="page"]'), null, 'no page is open yet');
    await d.click(d.q('[data-settings-group-btn="system"]'));
    await d.settle();
    assert.equal(d.w.location.hash, '#/settings/system');
    assert.equal(d.q('[data-settings-page] h1').textContent, 'System');
    assert.ok(d.q('[data-settings-section="members"]'), 'admin sees Members inside System');
    for (const gone of ['features', 'advanced']) assert.equal(d.q(`[data-settings-section="${gone}"]`), null, `${gone} is no page any more`);
    assert.equal(d.q('nav[aria-label="Settings pages"]'), null, 'the list gives way to the page');
    await d.click(d.q('[data-settings-back]'));
    await d.settle();
    assert.equal(d.w.location.hash, '#/settings');
    assert.ok(d.q('nav[aria-label="Settings pages"]'), 'back shows the list again');
  });
});

test('a member sees no administrator sections inside System on phone either', async () => {
  await withDom(server, { role: 'member', hash: '#/settings', handler: () => json({}, 404) }, async (d) => {
    phone(d);
    await mountPage(d);
    await d.click(d.q('[data-settings-group-btn="system"]'));
    await d.settle();
    for (const slug of ['members', 'features', 'web-address', 'advanced']) {
      assert.equal(d.q(`[data-settings-section="${slug}"]`), null, `member does not see ${slug}`);
    }
    assert.ok(d.q('[data-settings-section="devices"]') && d.q('[data-settings-section="about"]'));
  });
});

test('a long name stays on one line with the full name in a tooltip, and the badges are not inside the name', async () => {
  const LONG = { id: 'u9', username: 'long-name-person', displayName: 'Maximilian Alexander Featherstonehaugh-Cholmondeley the Third', role: 'member', disabled: true };
  const handler = (rel) => (rel === '/api/admin/users' ? { users: [{ id: 'u1', username: 'someone', displayName: 'Someone', role: 'admin', disabled: false }, LONG] } : undefined);
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { MembersPane } = await d.ssr('/src/v2/shell/AdminPanes.tsx');
    await d.mount(d.React.createElement(MembersPane));
    await d.settle();
    const row = d.qa('ul[aria-label="People"] > li').find((li) => li.textContent.includes('Featherstonehaugh'));
    const name = row.children[0].children[0];
    assert.equal(name.getAttribute('title'), LONG.displayName);
    assert.match(name.className, /truncate/);
    assert.match(row.children[0].className, /min-w-0/);
    assert.ok(!name.querySelector('[data-slot="badge"]'), 'no badge inside the name');
    assert.match(row.className, /flex-wrap/, 'the actions can drop to their own line');
    assert.match(row.children[1].className, /flex-wrap/);
    assert.ok(row.children[1].textContent.includes('Switched off'));
  });
});
