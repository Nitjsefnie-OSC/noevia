'use strict';
// Settings used to list every server switch on one page, "Features". Each is now on the page it belongs to. Held here against the server's own catalogue:
// no switch without a place, every place draws its switches (wide screen, phone, a project's Code page), one that isn't finished shows only while it is on,
// opening a page changes nothing, and the old addresses and the search lead to the new places. jsdom through Vite SSR, made-up answers.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openCode } = require('./v2-project-world.cjs');
const { codeServer } = require('./v2-code-fixtures.cjs');
const CATALOG = require('../../../rs/contracts/features/catalog.json').features;

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const lib = () => server.ssrLoadModule('/src/v2/lib/feature-places.ts');
/** What the server answers for its whole catalogue: every switch `on` or off, none fixed by the set-up unless `over` says so. */
const answer = (on, over = {}) => CATALOG.map((f) => ({ id: f.id, name: f.id, label: f.label, description: f.description, env: f.env, experimental: f.experimental, enabled: on, source: 'default', locked: false, ...over[f.id] }));

function world(features) {
  const st = { features, fail: false };
  st.handler = (rel, method, body) => {
    if (rel === '/api/admin/features') return st.fail ? json({ error: 'Stub: HTTP 500 /api/admin/features' }, 500) : { features: st.features };
    const m = /^\/api\/admin\/features\/([^/]+)$/.exec(rel);
    if (m && method === 'PUT') { const f = st.features.find((x) => x.name === m[1]); f.enabled = body.enabled; return { ...f }; }
    return json({}, 404);
  };
  return st;
}
const phone = (d) => { d.w.matchMedia = (query) => ({ matches: /max-width:\s*767px/.test(query), media: query, addEventListener() {}, removeEventListener() {} }); };
async function settings(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Host)));
  await d.settle(150);
}
const drawn = (d) => d.qa('[data-feature-switch]').map((b) => b.getAttribute('data-feature-switch')).sort();
const slugOf = (page) => page.toLowerCase().replace(/ /g, '-');
const writes = (d) => d.requests.filter((r) => r.method !== 'GET').map((r) => `${r.method} ${r.url}`);

test('every switch of the server\'s catalogue has a place and a plain sentence, and no place names a switch the server does not have', async () => {
  const { FEATURE_HOMES } = await lib();
  const { EN_GB_SETTINGS } = await server.ssrLoadModule('/src/v2/i18n/settings/en-GB.ts');
  const ids = CATALOG.map((f) => f.id).sort();
  assert.deepEqual(Object.keys(FEATURE_HOMES).sort(), ids);
  assert.deepEqual(Object.keys(EN_GB_SETTINGS).filter((k) => k.startsWith('settings.switch.')).map((k) => k.slice('settings.switch.'.length)).sort(), ids);
});

test('every place in Settings really draws its switches, on a wide screen and on a phone, and opening it changes nothing', async () => {
  const { FEATURE_HOMES } = await lib();
  const { resolveSettingsRoute } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  const at = (pages) => Object.keys(FEATURE_HOMES).filter((id) => pages.includes(FEATURE_HOMES[id].place)).sort();
  const places = [...new Set(Object.values(FEATURE_HOMES).map((h) => h.place))].filter((p) => p !== 'Code');
  const seen = [];
  for (const place of places) {
    const st = world(answer(true));
    await withDom(server, { role: 'admin', hash: `#/settings/${slugOf(place)}`, handler: st.handler }, async (d) => {
      await settings(d);
      await d.waitFor(() => drawn(d).length > 0, { what: `switches on ${place}` });
      assert.deepEqual(drawn(d), at([place]), place);
      assert.deepEqual(writes(d).filter((w) => w.includes('features')), [], `${place}: nothing is saved by opening it`);
      seen.push(...drawn(d));
    });
  }
  assert.deepEqual(seen.sort(), CATALOG.map((f) => f.id).filter((id) => FEATURE_HOMES[id].place !== 'Code').sort(), 'each of them once');

  for (const group of new Set(places.map((p) => resolveSettingsRoute(slugOf(p), true).groupId))) {
    const here = places.filter((p) => resolveSettingsRoute(slugOf(p), true).groupId === group);
    for (const place of here) {
      const st = world(answer(true));
      await withDom(server, { role: 'admin', hash: `#/settings/${slugOf(place)}`, handler: st.handler }, async (d) => {
        phone(d);
        await settings(d);
        for (const id of at([place])) await d.waitFor(() => d.q(`[data-feature-rows="${place}"] [data-feature-switch="${id}"]`), { what: `${id} on a phone` });
        assert.equal(new Set(drawn(d)).size, drawn(d).length, `${group}: none twice`);
      });
    }
  }
});

test('the switches of code tasks are on the Code page: only while they are on, for an administrator only', async () => {
  const { FEATURE_HOMES } = await lib();
  const code = Object.keys(FEATURE_HOMES).filter((id) => FEATURE_HOMES[id].place === 'Code').sort();
  assert.ok(code.length > 0 && !code.includes('codeHarness'), 'Code mode itself is not on the page it opens');
  for (const [role, on, shows] of [['admin', true, code], ['admin', false, []], ['member', true, []]]) {
    const st = world(answer(on));
    const c = codeServer({ tasks: [] });
    await openCode(server, { role, flags: { codeHarness: true }, routes: (rel, method, body, requests, w) => (rel.startsWith('/api/admin/features') ? st.handler(rel, method, body) : c.routes(rel, method, body, requests, w)) }, async (d) => {
      await d.settle(200);
      const line = role === 'admin' ? d.q('[data-choice="server"]') : null;
      assert.equal(!!line, shows.length > 0, 'a line of its own among the choices, while there is one to show');
      if (line) { await d.click(line); await d.settle(60); }
      assert.deepEqual(drawn(d), shows, `${role}, ${on ? 'on' : 'off'}`);
      if (role === 'member') { assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), []); return; }
      if (!on) return;
      await d.click(d.q('[data-feature-switch="codeMerge"]'));
      await d.settle();
      assert.equal(st.features.find((f) => f.name === 'codeMerge').enabled, false);
      assert.equal(d.q('[data-feature-switch="codeMerge"]').getAttribute('aria-checked'), 'false', 'it stays until the page is left');
    });
  }
});

test('off: a finished switch is there to switch on, an unfinished one is not; one fixed by the set-up is never shown', async () => {
  const st = world(answer(false, { kiwix: { locked: true, enabled: true } }));
  await withDom(server, { role: 'admin', hash: '#/settings/assistant', handler: st.handler }, async (d) => {
    await settings(d);
    await d.waitFor(() => drawn(d).length > 0, { what: 'switches' });
    assert.deepEqual(drawn(d), ['generativeUi', 'steerQueue']);
    assert.doesNotMatch(d.text(), /NOEVIA_FEATURE/);
  });
});

test('what the set-up holds on about your data or sign-in is said without a switch; off, or about something else, it is not', async () => {
  const { fixedFor } = await lib();
  const on = answer(true).map((f) => ({ ...f, locked: true }));
  const said = [...new Set(on.map((f) => f.name))].filter((name) => ['Assistant', 'Engine', 'Privacy', 'Memory', 'Providers', 'Devices', 'Agent', 'Code', 'Backups'].some((p) => fixedFor(p, on).some((f) => f.name === name)));
  assert.deepEqual(said.sort(), ['chatgptOAuth', 'diaryMcpWrite', 'nativeClientAuth', 'offsiteBackup', 'provenancePolicy', 'routingModes']);
  assert.deepEqual(fixedFor('Privacy', on.map((f) => ({ ...f, enabled: false }))), []);
  assert.deepEqual(fixedFor('Privacy', on.map((f) => ({ ...f, locked: false }))), [], 'one that can be changed has its switch');
  const st = world(answer(false, { diaryMcpWrite: { locked: true, enabled: true } }));
  await withDom(server, { role: 'admin', hash: '#/settings/privacy', handler: st.handler }, async (d) => {
    await settings(d);
    const row = await d.waitFor(() => d.q('[data-feature-fixed="diaryMcpWrite"]')?.closest('[data-setting-row]'), { what: 'the line about the Diary' });
    assert.match(row.textContent, /only after you approve it.*On\. Set when this server was installed\./);
    assert.equal(row.querySelectorAll('[role="switch"]').length, 0);
  });
});

test('device sign-in says what such a device can reach, in every language', () => {
  const dir = path.join(__dirname, '..', '..', 'src', 'v2', 'i18n', 'settings');
  const diary = { 'en-GB': 'Diary', 'de-DE': 'Tagebuch', 'es-ES': 'Diario', 'fr-FR': 'Journal', 'it-IT': 'Diario', 'nb-NO': 'Dagboken', 'nl-NL': 'Dagboek', 'pt-BR': 'Diário', 'sv-SE': 'Dagboken' };
  for (const [locale, word] of Object.entries(diary)) {
    const line = fs.readFileSync(path.join(dir, `${locale}.ts`), 'utf8').split('\n').find((l) => l.includes('"settings.switch.nativeClientAuth"'));
    assert.ok(line.includes(word), `${locale} names the Diary`);
  }
});

test('switching saves through the same request as before, an unfinished one can be switched off and on again, and is gone after leaving the page', async () => {
  const st = world(answer(false, { chatFraming: { enabled: true } }));
  await withDom(server, { role: 'admin', hash: '#/settings/assistant', handler: st.handler }, async (d) => {
    await settings(d);
    const sw = () => d.q('[data-feature-switch="chatFraming"]');
    await d.waitFor(sw, { what: 'the unfinished switch that is on' });
    let told = 0;
    d.w.addEventListener('noevia:features-changed', () => { told += 1; });
    await d.click(sw());
    await d.settle();
    const put = d.requests.filter((r) => r.method === 'PUT' && r.url.startsWith('/api/admin/features'));
    assert.deepEqual(put.map((r) => [r.url, r.body]), [['/api/admin/features/chatFraming', { enabled: false }]]);
    assert.equal(told, 1, 'the rest of the page hears about it');
    assert.equal(sw().getAttribute('aria-checked'), 'false');
    const said = (name) => d.q(`[data-feature-switch="${name}"]`).closest('[data-setting-row]').textContent;
    assert.match(said('chatFraming'), /once you leave this page, this switch is gone/, 'he is told while he can still change his mind');
    assert.doesNotMatch(said('steerQueue'), /this switch is gone/, 'a finished one that is off stays');
    await d.click(d.q('[data-settings-page-btn="memory"]'));
    await d.settle();
    await d.click(d.q('[data-settings-page-btn="assistant"]'));
    await d.settle();
    assert.equal(sw(), null);
    assert.ok(d.q('[data-feature-switch="steerQueue"]'), 'the finished ones are still there');
  });
});

test('a switch from a newer server is never lost: it goes to Models with the server\'s own words', async () => {
  const { switchesFor } = await lib();
  const row = { name: 'somethingNew', enabled: false };
  assert.deepEqual(switchesFor('Engine', [row]), [row]);
});

test('a list that cannot be read says so and can be asked for again', async () => {
  const st = world(answer(true));
  st.fail = true;
  await withDom(server, { role: 'admin', hash: '#/settings/privacy', handler: st.handler }, async (d) => {
    await settings(d);
    const note = await d.waitFor(() => d.q('[data-feature-rows-failed]'), { what: 'the note' });
    assert.match(note.textContent, /could not be loaded/);
    assert.doesNotMatch(note.textContent, /\/api\/|500|Stub/);
    st.fail = false;
    await d.click(note.querySelector('button'));
    await d.settle();
    assert.ok(d.q('[data-feature-switch="provenancePolicy"]'));
    assert.equal(d.q('[data-feature-rows-failed]'), null);
  });
});

test('a member sees no switch anywhere and sends no administrator request', async () => {
  const st = world(answer(true));
  for (const page of ['assistant', 'engine', 'privacy', 'memory', 'providers', 'devices', 'layout']) {
    await withDom(server, { role: 'member', hash: `#/settings/${page}`, handler: st.handler }, async (d) => {
      d.w.localStorage.setItem('noevia.v2.showUnfinished', 'true');
      await settings(d);
      assert.deepEqual(drawn(d), [], page);
      assert.equal(d.q('[data-unfinished-row]'), null, page);
      assert.deepEqual(d.requests.filter((r) => r.url.startsWith('/api/admin/')), [], page);
    });
  }
});

test('"Show unfinished features" is on Layout only while it is on, and sends nothing to the server', async () => {
  const label = 'Show unfinished features';
  for (const on of [false, true]) {
    await withDom(server, { role: 'admin', hash: '#/settings/advanced', handler: world(answer(false)).handler }, async (d) => {
      if (on) d.w.localStorage.setItem('noevia.v2.showUnfinished', 'true');
      await settings(d);
      await d.waitFor(() => d.w.location.hash === '#/settings/layout', { what: 'the old address opens Layout' });
      const sw = () => d.q(`button[role="switch"][aria-label="${label}"]`);
      assert.equal(Boolean(sw()), on);
      if (!on) return;
      assert.doesNotMatch(sw().closest('[data-setting-row]').textContent, /this switch is gone/, 'not said while it is on');
      await d.click(sw());
      assert.equal(d.w.localStorage.getItem('noevia.v2.showUnfinished'), 'false');
      assert.equal(sw().getAttribute('aria-checked'), 'false', 'it can be switched on again until the page is left');
      const said = () => sw().closest('[data-setting-row]').textContent;
      assert.match(said(), /Once you leave this page, this switch is gone\./, 'he is told while he can still change his mind');
      assert.doesNotMatch(said(), /Not finished yet|until it is/, 'nothing brings this one back, so nothing says so');
      assert.deepEqual(writes(d), []);
    });
  }
});

test('old addresses open the page their content is on now, on both screen sizes, for a member too', async () => {
  const { resolveSettingsPage, resolveSettingsRoute, SETTINGS_PAGE_LIST } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  for (const gone of ['Features', 'Advanced', 'Chat']) assert.ok(!SETTINGS_PAGE_LIST.includes(gone), gone);
  for (const admin of [true, false]) {
    for (const [slug, page, group] of [['features', 'Assistant', 'chat-assistant'], ['advanced', 'Layout', 'appearance'], ['chat', 'General', 'chat-assistant'], ['system#features', 'Assistant'], ['system#advanced', 'Layout'], ['chat-assistant#chat', 'General']]) {
      const wide = resolveSettingsPage(slug, admin);
      assert.deepEqual([wide.page, wide.canonical], [page, `#/settings/${slugOf(page)}`], `${slug} wide`);
      if (group) assert.deepEqual(resolveSettingsRoute(slug, admin), { groupId: group, sectionId: slugOf(page), redirected: true }, `${slug} phone`);
    }
  }
});

test('an address a phone wrote for a page that has moved to another group follows it there', async () => {
  const { resolveSettingsRoute } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  for (const admin of [true, false]) {
    assert.deepEqual(resolveSettingsRoute('system#features', admin), { groupId: 'chat-assistant', sectionId: 'assistant', redirected: true });
    assert.deepEqual(resolveSettingsRoute('system', admin, 'advanced'), { groupId: 'appearance', sectionId: 'layout', redirected: true });
    assert.deepEqual(resolveSettingsRoute('chat-assistant#chat', admin), { groupId: 'chat-assistant', sectionId: 'general', redirected: false }, 'still in its group');
    assert.deepEqual(resolveSettingsRoute('system#nothing', admin), { groupId: 'system', sectionId: null, redirected: false });
  }
});

test('opening a search hit on a switch goes right to the switches of that page, on both screen sizes', async () => {
  for (const wide of [true, false]) {
    await withDom(server, { role: 'admin', hash: '#/settings', handler: world(answer(true)).handler }, async (d) => {
      if (!wide) phone(d);
      await settings(d);
      const jumps = [];
      const row = () => d.q('[data-settings-section="switches-engine"]');
      const rect = d.w.HTMLElement.prototype.getBoundingClientRect;
      d.w.HTMLElement.prototype.getBoundingClientRect = function () { if (this === row()) jumps.push('switches'); return rect.call(this); };
      await d.setValue(d.q('[data-settings-search]'), 'routing modes');
      await d.click(d.q(wide ? '[data-settings-page-btn="engine"]' : '[data-settings-group-btn="accounts-ai"]'));
      await d.waitFor(() => row() && jumps.length > 0, { what: `the switches brought into view (${wide ? 'wide' : 'phone'})` });
      assert.ok(d.q('[data-feature-switch="routingModes"]'));
    });
  }
});

test('the search finds every switch on screen by its name, at its new place; a member does not', async () => {
  const { FEATURE_HOMES } = await lib();
  const find = [...CATALOG.filter((f) => FEATURE_HOMES[f.id].place !== 'Code').map((f) => [f.id, FEATURE_HOMES[f.id].place]), ['features', 'Assistant']];
  await withDom(server, { role: 'admin', hash: '#/settings/about', handler: world(answer(true)).handler }, async (d) => {
    await settings(d);
    const { switchName } = await d.ssr('/src/v2/data/server-switches.ts');
    const box = () => d.q('[data-settings-search]');
    for (const [id, place] of find) {
      const f = CATALOG.find((x) => x.id === id);
      await d.setValue(box(), f ? switchName({ ...f, name: f.id }) : id);
      assert.ok(d.q(`[data-settings-page-btn="${slugOf(place)}"]`), `${id} is found on ${place}`);
    }
  });
  await withDom(server, { role: 'member', hash: '#/settings/about', handler: world(answer(true)).handler }, async (d) => {
    await settings(d);
    await d.setValue(d.q('[data-settings-search]'), 'routing modes');
    assert.ok(d.q('[data-testid="settings-no-match"]'));
  });
});
