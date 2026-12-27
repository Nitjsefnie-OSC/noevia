'use strict';
// Settings on a wide screen: one sidebar entry per page under its group heading, one page on screen, and every older
// address still lands somewhere that holds what it named.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const handler = () => json({}, 404);
const lib = () => server.ssrLoadModule('/src/v2/lib/settings-search.ts');
const slugOf = (page) => page.toLowerCase().replace(/ /g, '-');

async function mount(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Host)));
  await d.settle(150);
}
const entries = (d) => d.qa('[data-settings-page-btn]').map((b) => b.getAttribute('data-settings-page-btn'));
const current = (d) => d.q('nav[aria-label="Settings pages"] [aria-current="page"]')?.getAttribute('data-settings-page-btn');
const adminCalls = (d) => d.requests.filter((r) => /^\/api\/(admin\/|models\/machines)/.test(r.url)).map((r) => r.url);

test('six groups, the open one with its pages under it: an administrator reaches every page once, a member no administrator page', async () => {
  const { SETTINGS_GROUPS, SETTINGS_PAGE_LIST, SETTINGS_ADMIN_ONLY, SETTINGS_OFFERED_PAGES } = await lib();
  for (const role of ['admin', 'member']) {
    await withDom(server, { role, hash: '#/settings', handler }, async (d) => {
      await mount(d);
      // Pages the server has to offer first (Mail) are not there: v2-mail-page.test.cjs has them.
      const allowed = (p) => !SETTINGS_OFFERED_PAGES.includes(p) && (role === 'admin' || !SETTINGS_ADMIN_ONLY.includes(p));
      const groups = () => d.qa('[data-settings-group-btn]');
      assert.deepEqual(groups().map((b) => b.getAttribute('data-settings-group-btn')), SETTINGS_GROUPS.map((g) => g.id));
      assert.equal(current(d), 'providers', 'no page named: Providers, where signing in starts');
      assert.equal(d.w.location.hash, '#/settings', 'and the address is left alone');
      const seen = [];
      for (const g of SETTINGS_GROUPS) {
        const btn = d.q(`[data-settings-group-btn="${g.id}"]`);
        await d.click(btn);
        await d.waitFor(() => d.q(`[data-settings-group-btn="${g.id}"]`).getAttribute('aria-expanded') === 'true', { what: `${g.id} open` });
        assert.equal(d.qa('[data-settings-group-btn][aria-expanded="true"]').length, 1, 'one group is open at a time');
        assert.deepEqual(entries(d), g.pages.filter(allowed).map(slugOf), g.id);
        assert.equal(current(d), entries(d)[0], 'opening a group shows its first page');
        seen.push(...entries(d));
      }
      assert.deepEqual([...seen].sort(), SETTINGS_PAGE_LIST.filter(allowed).map(slugOf).sort(), 'no page is left out, none is there twice');
    });
  }
});

test('each group says what it is set to; a value that cannot be read is left out', async () => {
  const answers = {
    '/api/features': { flags: { cliSignIn: true } },
    '/api/account/instructions': { instructions: '', style: 'concise' },
    '/api/auth/devices': { devices: [{ id: 'a' }, { id: 'b' }] },
  };
  await withDom(server, { role: 'member', hash: '#/settings', handler: (rel) => answers[rel] ?? json({}, 404) }, async (d) => {
    await mount(d);
    const value = (g) => d.q(`[data-settings-value="${g}"]`)?.textContent ?? null;
    await d.waitFor(() => value('system'), { what: 'the values' });
    assert.equal(value('system'), '2 devices');
    assert.equal(value('chat-assistant'), 'Concise');
    assert.ok(value('appearance'));
    assert.equal(value('accounts-ai'), null, 'the sign-ins did not answer');
    assert.equal(value('privacy-data'), null);
    assert.equal(value('agents-automation'), null, 'a member is not told about the agent');
    assert.deepEqual(adminCalls(d), []);
  });
});

test('Privacy & Data names the Auto setting the server confirms, and never says everything is local', async () => {
  const cases = [
    [{ enabled: true, mode: 'local', storedMode: 'local' }, 'Auto: Local'],
    [{ enabled: true, mode: 'hybrid', storedMode: 'hybrid' }, 'Auto: Hybrid'],
    [{ enabled: true, mode: 'local', storedMode: 'cloud' }, 'Auto: Local'], // an administrator does not allow the saved choice: the one in force
    [{ enabled: true, mode: null, storedMode: null }, null],
    [{ enabled: false }, null], // switched off, while a chat may still use a cloud model picked by hand
    [{ enabled: false, mode: 'local', storedMode: 'local' }, null],
    [{}, null],
  ];
  const cloudChat = { id: 'c1', title: 'Hand-picked', routing: 'manual', source: 'openai', model: 'cloud-model' };
  for (const [routing, shown] of cases) {
    const answers = { '/api/routing-mode': routing, '/api/workspace': { projects: [], freeChats: [cloudChat] }, '/api/auth/devices': { devices: [{ id: 'a' }] } };
    await withDom(server, { role: 'member', hash: '#/settings', handler: (rel) => answers[rel] ?? json({}, 404) }, async (d) => {
      await mount(d);
      const value = (g) => d.q(`[data-settings-value="${g}"]`)?.textContent ?? null;
      await d.waitFor(() => value('system') && (shown === null || value('privacy-data')), { what: 'the values' });
      await d.settle(50);
      assert.equal(value('privacy-data'), shown, JSON.stringify(routing));
      assert.doesNotMatch(d.q('[data-settings-page]').textContent, /Local only/);
    });
  }
});

test('a value follows a save made beside it; it is blank while the new one is read, and stays blank when that fails', async () => {
  let routing = { enabled: true, mode: 'local', storedMode: 'local', whenSensitive: 'ask', allowed: ['local', 'hybrid', 'cloud'], cloud: { providerId: 'p', fast: 'a', smart: 'b', code: '' } };
  let gate = null; let broken = false;
  const handler = async (rel, method, body) => {
    if (rel !== '/api/routing-mode') return json({}, 404);
    if (method === 'PUT') { routing = { ...routing, mode: body.mode, storedMode: body.mode }; return routing; }
    const now = routing; // what the server held when it was asked
    if (gate) await gate;
    return broken ? json({}, 500) : now;
  };
  await withDom(server, { role: 'member', hash: '#/settings/privacy', handler }, async (d) => {
    await mount(d);
    const value = () => d.q('[data-settings-value="privacy-data"]')?.textContent ?? null;
    const pick = (name) => d.click(d.qa('[role="radio"]').find((b) => b.textContent.trim() === name));
    await d.waitFor(() => value() === 'Auto: Local' && d.qa('[role="radio"]').length > 2, { what: 'the first value and the page' });
    let open; gate = new Promise((r) => { open = r; });
    await pick('Cloud');
    await d.waitFor(() => value() === null, { what: 'no old value after the save' });
    open(); gate = null;
    await d.waitFor(() => value() === 'Auto: Cloud', { what: 'the new value' });
    await pick('Hybrid');
    await d.waitFor(() => value() === 'Auto: Hybrid', { what: 'the next one' });
    broken = true;
    await pick('Local');
    await d.settle(100);
    assert.equal(value(), null, 'a read that fails shows nothing, never the old value');
  });
});

// Page id: [name before Dec 22, 2026, name now], in every language.
const RENAMED = {
  'en-GB': { Appearance: ['Appearance', 'Appearance'], Keybindings: ['Keybindings', 'Keyboard shortcuts'], Constitution: ['Constitution', 'Workspace rules'], Integrations: ['Integrations', 'Connected apps'], Environments: ['Environments', 'Computers'], 'Service tokens': ['Service tokens', 'App access keys'], Archive: ['Archive', 'Archived chats'] },
  'de-DE': { Appearance: ['Darstellung', 'Darstellung'], Keybindings: ['Tastenkürzel', 'Tastenkürzel'], Constitution: ['Verfassung', 'Arbeitsbereich-Regeln'], Integrations: ['Integrationen', 'Verbundene Apps'], Environments: ['Umgebungen', 'Computer'], 'Service tokens': ['Dienst-Tokens', 'App-Schlüssel'], Archive: ['Archiv', 'Archivierte Chats'] },
  'es-ES': { Appearance: ['Apariencia', 'Apariencia'], Keybindings: ['Atajos de teclado', 'Atajos de teclado'], Constitution: ['Constitución', 'Reglas del espacio'], Integrations: ['Integraciones', 'Apps conectadas'], Environments: ['Entornos', 'Equipos'], 'Service tokens': ['Tokens de servicio', 'Claves para apps'], Archive: ['Archivo', 'Chats archivados'] },
  'fr-FR': { Appearance: ['Apparence', 'Apparence'], Keybindings: ['Raccourcis clavier', 'Raccourcis clavier'], Constitution: ['Constitution', 'Règles de l’espace'], Integrations: ['Intégrations', 'Apps connectées'], Environments: ['Environnements', 'Ordinateurs'], 'Service tokens': ['Jetons de service', 'Clés pour les apps'], Archive: ['Archives', 'Discussions archivées'] },
  'it-IT': { Appearance: ['Aspetto', 'Aspetto'], Keybindings: ['Scorciatoie da tastiera', 'Scorciatoie da tastiera'], Constitution: ['Costituzione', 'Regole dello spazio'], Integrations: ['Integrazioni', 'App collegate'], Environments: ['Ambienti', 'Computer'], 'Service tokens': ['Token di servizio', 'Chiavi per le app'], Archive: ['Archivio', 'Chat archiviate'] },
  'nb-NO': { Appearance: ['Utseende', 'Utseende'], Keybindings: ['Hurtigtaster', 'Hurtigtaster'], Constitution: ['Grunnlov', 'Regler for området'], Integrations: ['Integrasjoner', 'Tilkoblede apper'], Environments: ['Miljøer', 'Datamaskiner'], 'Service tokens': ['Tjenestetokener', 'Appnøkler'], Archive: ['Arkiv', 'Arkiverte chatter'] },
  'nl-NL': { Appearance: ['Weergave', 'Weergave'], Keybindings: ['Sneltoetsen', 'Sneltoetsen'], Constitution: ['Grondwet', 'Werkruimteregels'], Integrations: ['Integraties', 'Gekoppelde apps'], Environments: ['Omgevingen', 'Computers'], 'Service tokens': ['Servicetokens', 'App-sleutels'], Archive: ['Archief', 'Gearchiveerde chats'] },
  'pt-BR': { Appearance: ['Aparência', 'Aparência'], Keybindings: ['Atalhos de teclado', 'Atalhos de teclado'], Constitution: ['Constituição', 'Regras do espaço'], Integrations: ['Integrações', 'Apps conectados'], Environments: ['Ambientes', 'Computadores'], 'Service tokens': ['Tokens de serviço', 'Chaves para apps'], Archive: ['Arquivo', 'Chats arquivados'] },
  'sv-SE': { Appearance: ['Utseende', 'Utseende'], Keybindings: ['Kortkommandon', 'Kortkommandon'], Constitution: ['Konstitution', 'Regler för arbetsytan'], Integrations: ['Integrationer', 'Anslutna appar'], Environments: ['Miljöer', 'Datorer'], 'Service tokens': ['Tjänstetokens', 'Appnycklar'], Archive: ['Arkiv', 'Arkiverade chattar'] },
};
test('a page that got a plainer name is found by its whole old name and its new one, in all nine languages, and says which word matched', async () => {
  const { searchSettingsPages, searchConsolidatedSettings, SETTINGS_PAGE_LIST } = await lib();
  const { destinationHits } = await server.ssrLoadModule('/src/v2/lib/rail-search.ts');
  const { SETTINGS_PAGES } = await server.ssrLoadModule('/src/v2/lib/entry-routes.ts'); // the pages the sidebar search offers; Environments and Archive are not among them
  assert.equal(Object.keys(RENAMED).length, 9);
  for (const [lang, names] of Object.entries(RENAMED)) {
    const label = (page) => names[page]?.[1] ?? page;
    for (const [page, [was, now]] of Object.entries(names)) {
      const hit = (word) => searchSettingsPages(SETTINGS_PAGE_LIST, word, label).find((m) => m.page === page);
      assert.equal(hit(now)?.via, null, `${lang}: "${now}" finds ${page} by the name on screen`);
      for (const word of [was, page]) {
        assert.ok(hit(word), `${lang}: "${word}" finds ${page}`);
        if (!now.toLowerCase().includes(word.toLowerCase())) assert.equal(hit(word).via, word, `${lang}: "${word}" is named in the result`);
        const slug = page.toLowerCase().replace(/ /g, '-');
        assert.ok(searchConsolidatedSettings(true, word, (id) => id, label).some((m) => m.sectionId === slug || m.groupId === slug), `${lang}: "${word}" finds ${page} on a phone`);
        if (Object.values(SETTINGS_PAGES).includes(page)) assert.ok(destinationHits(word, [], SETTINGS_PAGE_LIST, { place: (id) => id, settings: label, page: label }).some((m) => m.id === page), `${lang}: "${word}" finds ${page} from the sidebar search`);
      }
    }
  }
});

test('every page opens from its own address with its own content', async () => {
  const { SETTINGS_PAGE_LIST } = await lib();
  for (const page of SETTINGS_PAGE_LIST) {
    const slug = slugOf(page);
    await withDom(server, { role: 'admin', hash: `#/settings/${slug}`, handler }, async (d) => {
      await mount(d);
      const section = () => d.q(`[data-settings-section="${slug}"]`);
      await d.waitFor(() => section()?.textContent.trim(), { what: `the content of ${slug}` });
      assert.equal(current(d), slug);
      assert.equal(d.w.location.hash, `#/settings/${slug}`);
      assert.ok(d.q('[data-settings-page] h1').textContent.trim(), `${slug} has a heading`);
    });
  }
});

test('a member who follows an administrator address gets a page of their own and no administrator request', async () => {
  const { SETTINGS_ADMIN_ONLY } = await lib();
  for (const page of SETTINGS_ADMIN_ONLY) {
    const slug = slugOf(page);
    await withDom(server, { role: 'member', hash: `#/settings/${slug}`, handler }, async (d) => {
      await mount(d);
      await d.waitFor(() => d.w.location.hash !== `#/settings/${slug}`, { what: `${slug} rewritten` });
      await d.settle(100);
      assert.equal(d.w.location.hash, `#/settings/${current(d)}`, 'the address names the page on screen, so a reload stays there');
      assert.equal(d.q(`[data-settings-section="${slug}"]`), null, slug);
      assert.ok(current(d) && current(d) !== slug, `${slug} -> ${current(d)}`);
      assert.deepEqual(adminCalls(d), [], slug);
    });
  }
});

test('the Hermes phone app section is on Devices, for an administrator with the workspace on', async () => {
  const flags = (on) => (rel) => (rel === '/api/features' ? { flags: { workspaceHermes: on } } : json({}, 404));
  for (const [role, on, shown] of [['admin', true, true], ['admin', false, false], ['member', true, false]]) {
    await withDom(server, { role, hash: '#/settings/devices', handler: flags(on) }, async (d) => {
      await mount(d);
      const section = () => d.q('[data-collapsible-section="hermes-app"]');
      if (shown) {
        await d.waitFor(() => section()?.querySelector('[data-hermes-app-create]'), { what: 'the section' });
        assert.equal(d.q('[data-section-toggle="hermes-app"]').getAttribute('aria-expanded'), 'true');
      } else {
        await d.settle(150);
        assert.equal(section(), null, `${role} ${on}`);
      }
    });
  }
});

/** Every section title found under the place called `name`: a group, or a page inside one, by the words on screen. */
async function titlesUnder(d, name, phone) {
  const text = (el) => el?.textContent.trim();
  const titles = (root) => [...root.querySelectorAll('h3')].map(text);
  const groupName = (b) => text(b.querySelector(phone ? '.font-medium' : '[id^="settings-group-"]'));
  const found = [];
  const home = async () => {
    if (!phone) return;
    await d.act(async () => { d.w.location.hash = '#/settings'; d.w.dispatchEvent(new d.w.Event('hashchange')); });
    await d.waitFor(() => d.q('[data-settings-group="consolidated"]'), { what: 'the list of groups' });
  };
  await home();
  for (const id of d.qa('[data-settings-group-btn]').map((b) => b.getAttribute('data-settings-group-btn'))) {
    await home();
    const group = d.q(`[data-settings-group-btn="${id}"]`);
    const named = groupName(group) === name;
    if (group.getAttribute('aria-expanded') !== 'true') await d.click(group);
    await d.settle(150);
    if (phone) {
      for (const toggle of d.qa('[data-section-toggle][aria-expanded="false"]')) await d.click(toggle);
      await d.settle(200);
      const box = d.q('.sbody');
      if (named) found.push(...titles(box));
      else for (const s of box.querySelectorAll('[data-settings-section]')) if (text(s.querySelector('h2')) === name) found.push(...titles(s));
    } else {
      for (const page of entries(d)) {
        const button = d.q(`[data-settings-page-btn="${page}"]`);
        if (!named && text(button) !== name) continue;
        await d.click(button);
        await d.settle(200);
        found.push(...titles(d.q('.sbody')));
      }
    }
  }
  return found;
}

test('the advice for a lost device names the places that really hold its passkey, app password and app', async () => {
  const now = Date.now();
  const session = (id, more) => ({ id, createdAt: now, lastSeenAt: now, expiresAt: now + 1e9, userAgent: 'Synthetic', ...more });
  for (const role of ['admin', 'member']) for (const phone of [false, true]) {
    const who = `${role}, ${phone ? 'phone' : 'computer'}`;
    const answer = (rel) => ({
      '/api/features': { flags: { nativeClientAuth: true } },
      '/api/auth/devices': { devices: [] },
      '/api/profile/app-passwords': { appPasswords: [] },
      '/api/profile': { user: { id: 'u1', username: 'sam', displayName: 'Sam', role, disabled: false, diaryEnabled: true }, passkeys: [], sessions: [session('a', { current: true }), session('b')] },
    }[rel] ?? json({}, 404));
    await withDom(server, { role, hash: '#/settings/account', handler: answer }, async (d) => {
      if (phone) d.w.matchMedia = (q) => ({ matches: /max-width:\s*767px/.test(q), media: q, addEventListener() {}, removeEventListener() {} });
      await mount(d);
      const button = await d.waitFor(() => d.q('[data-sign-out-others]'), { what: `${who}: the button` }).then(() => d.q('[data-sign-out-others]'));
      await d.click(button);
      await d.settle();
      const said = d.q('[role="alertdialog"]').textContent;
      const named = /Lost a device\? Remove its passkey in (.+), and its app password or app in (.+?)\./.exec(said);
      assert.ok(named, `${who}: ${said}`);
      assert.ok(!/app (access )?key/i.test(named[0]), `${who}: a member has no app keys, so the advice leaves them out`);
      await d.click([...d.qa('[role="alertdialog"] button')].find((b) => b.textContent === 'Cancel'));
      await d.settle();
      const first = await titlesUnder(d, named[1], phone);
      assert.ok(first.includes('Passkeys'), `${who}: ${named[1]} has ${first.join(', ')}`);
      const second = await titlesUnder(d, named[2], phone);
      for (const title of ['App passwords', 'Signed-in apps']) assert.ok(second.includes(title), `${who}: ${named[2]} has ${second.join(', ')}`);
    });
  }
});

test('older group and section addresses land on the page that holds what they named', async () => {
  const { resolveSettingsPage } = await lib();
  const cases = [
    ['accounts-ai', '', true, 'providers', null],
    ['chat-assistant', '', true, 'general', null],
    ['agents-automation', '', true, 'agent', null],
    ['agents-automation', '', false, 'environments', null],
    ['privacy-data', '', true, 'privacy', null],
    ['system', '', false, 'devices', null],
    ['accounts-ai', 'engine', true, 'engine', null],
    ['accounts-ai', 'integrations', false, 'integrations', null],
    ['accounts-ai', 'account', false, 'account', null],
    ['accounts-ai', 'service-tokens', true, 'service-tokens', null],
    ['accounts-ai', 'service-tokens', false, 'providers', null],
    ['accounts-ai', 'api-providers', false, 'providers', 'api-providers'],
    ['accounts-ai', 'agent-providers', false, 'providers', 'agent-providers'],
    ['agents-automation', 'workspaces', false, 'environments', 'workspaces'],
    ['appearance', 'layout', false, 'layout', null],
    ['appearance', 'mods', false, 'mods', null],
    ['tokens', '', true, 'service-tokens', null],
  ];
  for (const [slug, fragment, isAdmin, page, sectionId] of cases) {
    const got = resolveSettingsPage(slug, isAdmin, fragment);
    const at = `${slug}#${fragment} admin=${isAdmin}`;
    assert.equal(slugOf(got.page), page, at);
    assert.equal(got.sectionId, sectionId, at);
    assert.equal(got.canonical, `#/settings/${page}${sectionId ? `#${sectionId}` : ''}`, at);
    // The rewritten address is stable.
    assert.equal(resolveSettingsPage(`${page}`, isAdmin, sectionId ?? '').canonical, null, `${at}: no second rewrite`);
  }
  assert.deepEqual(resolveSettingsPage('', false), { page: 'Providers', sectionId: null, canonical: null });
  assert.deepEqual(resolveSettingsPage('no-such-page', false), { page: 'Providers', sectionId: null, canonical: '#/settings' });

  await withDom(server, { role: 'member', hash: '#/settings/accounts-ai#engine', handler }, async (d) => {
    await mount(d);
    await d.waitFor(() => d.w.location.hash === '#/settings/engine', { what: 'the Engine page' });
    assert.equal(current(d), 'engine');
  });
});

test('search narrows the sidebar, keeps the page while it still matches, and Enter opens the best match', async () => {
  await withDom(server, { role: 'member', hash: '#/settings/appearance', handler }, async (d) => {
    await mount(d);
    const rest = entries(d);
    const box = () => d.q('[data-settings-search]');
    await d.setValue(box(), 'theme');
    assert.ok(entries(d).includes('appearance') && d.qa('[data-settings-group-btn]').length === 0, entries(d).join());
    assert.equal(current(d), 'appearance', 'the open page matches, so it stays');
    await d.setValue(box(), 'memory');
    await d.waitFor(() => current(d) === 'memory', { what: 'the page named by the search' });
    await d.act(async () => { box().dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
    assert.equal(d.w.location.hash, '#/settings/memory');
    await d.setValue(box(), 'service tokens');
    assert.deepEqual(entries(d), [], 'a member never finds an administrator page');
    assert.ok(d.q('[data-testid="settings-no-match"]'));
    await d.click(d.byText('[data-testid="settings-no-match"] button', 'Clear search'));
    assert.equal(d.qa('[data-settings-group-btn]').length, 6, 'the six groups are back');
    assert.ok(entries(d).length > 0 && rest.length > 0);
    assert.deepEqual(adminCalls(d), []);
  });
});

// #4140 review: the words the six groups used to answer to still find their pages.
test('the old group words find the pages that hold those things now', async () => {
  await withDom(server, { hash: '#/chat' }, async (d) => {
    const { SETTINGS_PAGE_LIST, searchSettingsPages } = await d.ssr('/src/v2/lib/settings-search.ts');
    const found = (q) => searchSettingsPages(SETTINGS_PAGE_LIST, q, (p) => p).map((m) => m.page);
    for (const page of ['Providers', 'Engine']) assert.ok(found('ai').includes(page), `"ai" finds ${page}`);
    for (const word of ['workspaces', 'automation', 'hermes', 'n8n']) assert.ok(found(word).includes('Environments'), `"${word}" finds Environments`);
  });
});

test('clearing a search brings the open page back into view in the list', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/about', handler }, async (d) => {
    await mount(d);
    const nav = d.q('nav[aria-label="Settings pages"]');
    let top = 0;
    Object.defineProperty(nav, 'scrollTop', { configurable: true, get: () => top, set: (v) => { top = v; } });
    // jsdom has no layout: the list is 100 high and the open page's entry lies below its edge.
    d.w.HTMLElement.prototype.getBoundingClientRect = function () {
      if (this === nav) return { top: 0, bottom: 100, height: 100 };
      return this.getAttribute('aria-current') === 'page' ? { top: 500, bottom: 532, height: 32 } : { top: 0, bottom: 0, height: 0 };
    };
    const box = d.q('[data-settings-search]');
    await d.setValue(box, 'about');
    top = 0;
    await d.setValue(box, '');
    assert.ok(top > 0, 'the list scrolled to the open page again');
  });
});

test('#4127: adding an AI service is one click from the top of Providers', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler }, async (d) => {
    await mount(d);
    const add = await d.waitFor(() => d.q('[data-add-service]'), { what: 'the button at the top' });
    assert.equal(d.q('[data-add-wizard]'), null);
    await d.click(add);
    const first = await d.waitFor(() => d.q('[data-add-wizard] [data-wizard-tile]'), { what: 'the first step of Add provider' });
    await d.waitFor(() => d.q('[data-add-wizard]').contains(d.w.document.activeElement), { what: 'the cursor in the steps' });
    assert.equal(d.w.document.activeElement, first, 'on the first tile');
  });
});
