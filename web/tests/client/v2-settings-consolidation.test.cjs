'use strict';
// Settings consolidation & redesign (PR 1):
// 1. 6 consolidated groups with Accounts & AI first and desktop default.
// 2. All 25 legacy `#/settings/<old-slug>` hashes redirect cleanly and land on their target section content.
// 3. Non-admin role checks: non-admin never sees any of the 7 admin-only sections, and visiting all 7 old admin hashes
//    lands on the parent group WITHOUT rendering admin content.
// 4. Accounts & AI: always-expanded Claude/Gemini/ChatGPT sign-in cards at top, first-run banner + 3 buttons when none
//    are signed in, and collapsible sub-sections below with live one-line status summaries opening on click or deep link.
// 5. Top search finds "sign in", "login", "claude", "gemini", "chatgpt", "codex", "account", and sub-settings (respecting role).
// 6. Ai.tsx renders the live sign-in status summary card linking to #/settings/accounts-ai and no duplicate CLI sign-in detail.
// 7. Phone layout (390px): 6-group list -> detail view with Back button.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const phone = (d) => {
  d.w.matchMedia = (query) => ({
    matches: /max-width:\s*767px/.test(query),
    media: query,
    addEventListener() {},
    removeEventListener() {},
  });
};

const CLI_SIGNED_OUT = [
  { cli: 'claude', title: 'Claude', via: 'Claude Code', installed: true, version: '2.1.40', state: 'signed_out', plan: null, email: null, checkedAt: null, canSignIn: true, loginId: null },
  { cli: 'agy', title: 'Gemini', via: 'Antigravity', installed: true, version: '1.4.2', state: 'signed_out', plan: null, email: null, checkedAt: null, canSignIn: true, loginId: null },
  { cli: 'codex', title: 'ChatGPT', via: 'Codex', installed: true, version: '0.9.0', state: 'signed_out', plan: null, email: null, checkedAt: null, canSignIn: true, loginId: null },
];

const CLI_MIXED = [
  { ...CLI_SIGNED_OUT[0], state: 'signed_in', plan: 'Max', email: 'u…@example.com' },
  { ...CLI_SIGNED_OUT[1], state: 'signed_out' },
  { ...CLI_SIGNED_OUT[2], state: 'signed_out' },
];

function makeHandler({ cliProviders = CLI_SIGNED_OUT } = {}) {
  return (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, cliSignIn: true, codeHarness: true, workspaceHermes: true, workspaceN8n: true } };
    if (rel === '/api/cli-providers') return { providers: cliProviders };
    if (rel === '/api/providers') return { providers: [{ id: 'p1', label: 'OpenAI', baseUrl: 'https://api.openai.com/v1', enabled: true }, { id: 'p2', label: 'Local', baseUrl: 'http://127.0.0.1:8000/v1', enabled: true }] };
    if (rel.startsWith('/api/providers/status')) return { providers: [] };
    if (rel === '/api/providers/drivers') return { drivers: [] };
    if (rel === '/api/models/installed') return [{ name: 'qwen-32b', labels: [], loaded: true }, { name: 'gemma-12b', labels: [], loaded: false }, { name: 'llama-8b', labels: [], loaded: false }];
    if (rel.startsWith('/api/machines')) return { machines: [{ id: 'm1', name: 'gpu-1', engineHost: true, kind: 'engine', services: [] }], health: { machines: { m1: 'up' } } };
    if (rel === '/api/integrations/storage') return { kind: 'nextcloud', baseUrl: 'https://cloud.example', username: 'qa', corpusRoot: '/' };
    if (rel === '/api/code/harnesses') return { harnesses: [{ id: 'h1', label: 'Coder', available: true, signedIn: true, localEndpoint: false, authModes: ['cli_login'], reason: null }] };
    if (rel === '/api/service-tokens') return { tokens: [{ id: 't1', label: 'n8n', scopes: ['chat'], ownerClass: false, createdAt: 1, lastUsedAt: 1, expiresAt: 9999999999000 }] };
    if (rel === '/api/profile') return { user: { id: 'u1', username: 'qa', displayName: 'QA', role: 'admin', diaryEnabled: true }, sessions: [], passkeys: [] };
    return json({}, 404);
  };
}

async function mountSettings(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(Host));
  await d.settle(120);
}

test('6 consolidated groups render in order with Accounts & AI first and desktop default', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings', handler: makeHandler() }, async (d) => {
    await mountSettings(d);
    const ids = d.qa('[data-settings-group-btn]').map((b) => b.getAttribute('data-settings-group-btn'));
    assert.deepEqual(ids, ['accounts-ai', 'chat-assistant', 'agents-automation', 'appearance', 'privacy-data', 'system']);
    assert.equal(d.q('[data-settings-page] h1').textContent.trim(), 'Accounts & AI');
    assert.equal(d.q('[data-settings-group-btn="accounts-ai"]').getAttribute('aria-current'), 'page');
  });
});

test('Accounts & AI: always-expanded Claude/Gemini/ChatGPT cards, first-run banner with 3 buttons, and collapsible live summaries', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: CLI_SIGNED_OUT }) }, async (d) => {
    await mountSettings(d);
    await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 sign-in cards' });

    // First-run banner when none are signed in
    const banner = d.q('[data-accounts-empty-banner]');
    assert.ok(banner, 'first-run banner renders when none signed in');
    assert.match(banner.textContent, /Sign in to use your Claude, Gemini or ChatGPT subscription/);
    const quickBtns = d.qa('[data-quick-signin]').map((b) => b.getAttribute('data-quick-signin'));
    assert.deepEqual(quickBtns, ['claude', 'agy', 'codex']);

    // Big obvious cards with direct Sign in button on each
    for (const cli of ['claude', 'agy', 'codex']) {
      assert.ok(d.q(`[data-cli-card="${cli}"] [data-cli-signin]`), `${cli} card has direct Sign in button`);
    }

    // Collapsible sections in exact order with Account LAST
    const sectionIds = d.qa('[data-collapsible-section]').map((el) => el.getAttribute('data-collapsible-section'));
    assert.deepEqual(sectionIds, ['engine', 'api-providers', 'integrations', 'agent-providers', 'service-tokens', 'account']);

    // All start collapsed by default with live status summaries
    for (const id of sectionIds) {
      assert.equal(d.q(`[data-section-toggle="${id}"]`).getAttribute('aria-expanded'), 'false', `${id} starts collapsed`);
      assert.equal(d.q(`[data-section-body="${id}"]`), null, `${id} body hidden while collapsed`);
    }
    await d.waitFor(() => /3 models/.test(d.q('[data-section-summary="engine"]')?.textContent ?? ''), { what: 'engine summary' });
    assert.match(d.q('[data-section-summary="engine"]').textContent, /Local engine: running · 3 models/);
    assert.match(d.q('[data-section-summary="api-providers"]').textContent, /API providers: 2 connected/);
    assert.match(d.q('[data-section-summary="integrations"]').textContent, /Storage connected/);
    await d.waitFor(() => /Agent providers: 1 ready/.test(d.q('[data-section-summary="agent-providers"]')?.textContent ?? ''), { what: 'agent providers summary' });
    assert.match(d.q('[data-section-summary="account"]').textContent, /Signed in as/);

    // Clicking a collapsible header opens it
    await d.click(d.q('[data-section-toggle="account"]'));
    await d.settle(80);
    assert.equal(d.q('[data-section-toggle="account"]').getAttribute('aria-expanded'), 'true');
    assert.ok(d.q('[data-section-body="account"]'));
  });

  // When an account IS signed in, the first-run banner does not appear
  await withDom(server, { role: 'admin', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: CLI_MIXED }) }, async (d) => {
    await mountSettings(d);
    await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 sign-in cards' });
    assert.equal(d.q('[data-accounts-empty-banner]'), null, 'first-run banner hides once an account is signed in');
  });
});

test('all 25 legacy category hashes redirect cleanly and land on their target section content (zero settings lost)', async () => {
  const { SETTINGS_PAGE_LIST, SETTINGS_LEGACY_REDIRECTS, resolveSettingsRoute } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  assert.equal(SETTINGS_PAGE_LIST.length, 25, 'all 25 legacy categories accounted for');

  for (const page of SETTINGS_PAGE_LIST) {
    const slug = page.toLowerCase().replace(/ /g, '-');
    assert.ok(SETTINGS_LEGACY_REDIRECTS[slug], `redirect entry exists for ${slug}`);
    const resolved = resolveSettingsRoute(slug, true);
    assert.ok(resolved.groupId, `admin resolves ${slug} -> ${resolved.groupId}`);
    assert.equal(resolved.sectionId, slug, `admin preserves target section ${slug}`);
  }

  // Mount representative legacy hashes across all 6 groups and confirm hash rewrite + section rendered
  const checks = [
    ['providers', 'accounts-ai', 'providers'],
    ['account', 'accounts-ai', 'account'],
    ['service-tokens', 'accounts-ai', 'service-tokens'],
    ['memory', 'chat-assistant', 'memory'],
    ['environments', 'agents-automation', 'environments'],
    ['layout', 'appearance', 'layout'],
    ['backups', 'privacy-data', 'backups'],
    ['members', 'system', 'members'],
  ];
  for (const [oldSlug, expectedGroup, expectedSection] of checks) {
    await withDom(server, { role: 'admin', hash: `#/settings/${oldSlug}`, handler: makeHandler() }, async (d) => {
      await mountSettings(d);
      await d.waitFor(() => d.w.location.hash === `#/settings/${expectedGroup}`, { what: `redirect ${oldSlug} -> ${expectedGroup}` });
      await d.waitFor(() => d.q(`[data-settings-section="${expectedSection}"]`), { what: `section ${expectedSection} rendered` });
      // Collapsible sections inside Accounts & AI open automatically on deep link
      const toggle = d.q(`[data-section-toggle="${expectedSection}"]`);
      if (toggle) assert.equal(toggle.getAttribute('aria-expanded'), 'true', `deep link #/settings/${oldSlug} opens ${expectedSection}`);
    });
  }
});

test('non-admin role check: hides all 7 admin sections and admin legacy hashes land on group without admin content', async () => {
  const { SETTINGS_ADMIN_ONLY, resolveSettingsRoute } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  const adminSlugs = SETTINGS_ADMIN_ONLY.map((p) => p.toLowerCase().replace(/ /g, '-'));
  assert.equal(adminSlugs.length, 7);

  for (const slug of adminSlugs) {
    const r = resolveSettingsRoute(slug, false);
    assert.ok(r.groupId, `non-admin still lands on a valid group for ${slug}`);
    assert.equal(r.sectionId, null, `non-admin gets null sectionId for admin-only ${slug}`);
  }

  // Mount DOM as non-admin on every single admin-only legacy hash
  for (const slug of adminSlugs) {
    const expectedGroup = resolveSettingsRoute(slug, false).groupId;
    await withDom(server, { role: 'member', hash: `#/settings/${slug}`, handler: makeHandler() }, async (d) => {
      await mountSettings(d);
      await d.waitFor(() => d.w.location.hash === `#/settings/${expectedGroup}`, { what: `member redirect ${slug} -> ${expectedGroup}` });
      assert.equal(d.q(`[data-settings-section="${slug}"]`), null, `member does NOT see admin section "${slug}"`);
      assert.equal(d.q(`[data-section-toggle="${slug}"]`), null, `member does NOT see collapsible admin header "${slug}"`);
    });
  }

  // Search as non-admin must not match admin-only terms
  await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler() }, async (d) => {
    await mountSettings(d);
    await d.setValue(d.q('[data-settings-search]'), 'service tokens');
    await d.settle(50);
    assert.ok(d.q('[data-testid="settings-no-match"]'), 'non-admin search for "service tokens" shows no match');
  });
});

test('search box finds sign in, login, claude, gemini, chatgpt, codex and account', async () => {
  const { searchConsolidatedSettings } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  const groupLabel = (id) => ({ 'accounts-ai': 'Accounts & AI', 'chat-assistant': 'Chat & Assistant', 'agents-automation': 'Agents & Automation', appearance: 'Appearance', 'privacy-data': 'Privacy & Data', system: 'System' }[id]);
  const pageLabel = (p) => (p === 'Assistant' ? 'Response style' : p);

  for (const kw of ['sign in', 'login', 'claude', 'gemini', 'chatgpt', 'codex', 'account']) {
    const hits = searchConsolidatedSettings(false, kw, groupLabel, pageLabel);
    assert.ok(hits.some((h) => h.groupId === 'accounts-ai'), `keyword "${kw}" finds Accounts & AI`);
  }
});

test('Ai.tsx shows live sign-in status summary card linking to Accounts & AI and no duplicate CLI sign-in UI', async () => {
  await withDom(server, { role: 'member', hash: '#/ai', handler: makeHandler({ cliProviders: CLI_MIXED }) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
    await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiSurface)));
    await d.waitFor(() => d.q('[data-ai-accounts-link]'), { what: 'AI accounts link card' });
    const summary = d.q('[data-ai-accounts-summary]').textContent;
    assert.match(summary, /Claude: Signed in · Max/);
    assert.match(summary, /Gemini: Not signed in/);
    assert.match(summary, /ChatGPT: Not signed in/);
    assert.equal(d.qa('[data-cli-row]').length, 0, 'no duplicate CLI sign-in rows on Ai.tsx');
    assert.equal(d.q('[data-cli-signin]'), null, 'no duplicate Sign in button on Ai.tsx');
    await d.click(d.q('[data-ai-accounts-manage]'));
    await d.settle(50);
    assert.equal(d.w.location.hash, '#/settings/accounts-ai');
  });
});

test('phone layout shows 6-group list then detail view with Back button', async () => {
  await withDom(server, { role: 'member', hash: '#/settings', handler: makeHandler() }, async (d) => {
    phone(d);
    await mountSettings(d);
    assert.match(d.q('[data-settings-page] nav').className, /\bsnav-list\b/);
    assert.equal(d.qa('[data-settings-group-btn]').length, 6);
    assert.equal(d.q('.sbody'), null);
    await d.click(d.q('[data-settings-group-btn="accounts-ai"]'));
    await d.settle(80);
    assert.equal(d.w.location.hash, '#/settings/accounts-ai');
    assert.match(d.q('[data-settings-page] .sbody').className, /\bsbody-only\b/);
    await d.click(d.q('[data-settings-back]'));
    await d.settle(60);
    assert.equal(d.w.location.hash, '#/settings');
    assert.ok(d.q('[data-settings-page] nav.snav-list'));
  });
});
