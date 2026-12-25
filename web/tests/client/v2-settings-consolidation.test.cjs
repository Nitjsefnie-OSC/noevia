'use strict';
// Settings consolidation & redesign (PR 1 + T2 fixes + visual polish):
// - 6 consolidated groups with Accounts & AI landing page default
// - All 25 legacy `#/settings/<old-slug>` hashes redirect in DOM and land on their target section (0 settings lost)
// - `#section` deep links (`#/settings/accounts-ai#engine`, `#/settings/appearance#layout`)
// - First-run banner waits until flags + providers settle (no false flash while loading)
// - Quick sign-in buttons show an inline reason when not installed / checking instead of silently doing nothing
// - Distinct monogram marks (C, G, GPT), one primary action per state (never Sign in + Sign out together),
//   aria-labels naming the provider, Freebuff moved to quiet Other tools row
// - Local engine summary only says "running" when health says so, never "running · 0 models"
// - API provider count excludes built-in default & chatgpt-oauth
// - Phone search inside a group page renders results above content
// - Single archive list inside Privacy & Data
// - Non-admin hides all 5 admin sections, admin hashes land without admin content, and sends no admin-only requests
// - Ai.tsx live-status link card handles loading state, Freebuff-only list, and removes duplicate sign-in UI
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
  { cli: 'agy', title: 'Gemini', via: 'Antigravity', installed: true, version: '1.4.2', state: 'unknown', plan: null, email: null, checkedAt: null, canSignIn: true, loginId: null },
  { cli: 'codex', title: 'ChatGPT', via: 'Codex', installed: false, version: null, state: 'not_installed', plan: null, email: null, checkedAt: null, canSignIn: false, loginId: null },
  { cli: 'freebuff', title: 'Freebuff', via: 'terminal only', installed: false, version: null, state: 'not_installed', plan: null, email: null, checkedAt: null, canSignIn: false, loginId: null },
];

const CLI_MIXED = [
  { ...CLI_SIGNED_OUT[0], state: 'signed_in', plan: 'Max', email: 'u…@example.com' },
  { ...CLI_SIGNED_OUT[1], state: 'signed_out' },
  { ...CLI_SIGNED_OUT[2], installed: true, state: 'signed_out', canSignIn: true },
];

function makeHandler({
  cliProviders = CLI_SIGNED_OUT,
  models = [
    { name: 'qwen-32b', labels: [], loaded: true },
    { name: 'gemma-12b', labels: [], loaded: false },
    { name: 'llama-8b', labels: [], loaded: false },
  ],
  machineHealth = 'up',
  providers = [
    { id: 'builtin-local', label: 'Local', baseUrl: 'http://127.0.0.1:8000/v1', enabled: true, isDefault: true },
    { id: 'chatgpt-oauth', label: 'ChatGPT', baseUrl: '', kind: 'chatgpt-oauth', enabled: true },
    { id: 'p1', label: 'OpenAI', baseUrl: 'https://api.openai.com/v1', enabled: true },
    { id: 'p2', label: 'Anthropic', baseUrl: 'https://api.anthropic.com/v1', enabled: true },
    { id: 'p3', label: 'Switched off', baseUrl: 'https://off.example/v1', enabled: false },
  ],
  onCliFetch = null,
} = {}) {
  return (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, cliSignIn: true, codeHarness: true, workspaceHermes: true, workspaceN8n: true } };
    if (rel === '/api/cli-providers') return onCliFetch ? onCliFetch() : { providers: cliProviders };
    if (rel === '/api/providers') return { providers };
    if (rel.startsWith('/api/providers/status')) return { providers: [] };
    if (rel === '/api/providers/drivers') return { drivers: [] };
    if (rel === '/api/models/installed') return models;
    if (rel.startsWith('/api/models/machines')) {
      return machineHealth === null
        ? { machines: [], health: { machines: {} } }
        : { machines: [{ id: 'm1', name: 'gpu-1', engineHost: true, kind: 'engine', services: [] }], health: { machines: { m1: machineHealth } } };
    }
    if (rel === '/api/integrations/storage') return { kind: 'nextcloud', baseUrl: 'https://cloud.example', username: 'qa', corpusRoot: '/' };
    if (rel === '/api/code/harnesses') return { harnesses: [{ id: 'h1', label: 'Coder', available: true, signedIn: true, localEndpoint: false, authModes: ['cli_login'], reason: null }] };
    if (rel === '/api/admin/service-tokens') return { tokens: [{ id: 't1', label: 'n8n', scopes: ['chat'], ownerClass: false, createdAt: 1, lastUsedAt: 1, expiresAt: 9999999999000 }] };
    if (rel === '/api/profile') return { user: { id: 'u1', username: 'qa', displayName: 'QA', role: 'admin', diaryEnabled: true }, sessions: [], passkeys: [] };
    return json({}, 404);
  };
}

const primaryButtons = (d, cli) => [...d.q(`[data-cli-card="${cli}"]`).querySelectorAll('button')]
  .filter((b) => /(^|\s)bg-brand(\s|$)/.test(b.className)).map((b) => b.textContent.trim());

/** jsdom has no layout: the wanted section is given one position and every other section another, and each jump is recorded. */
function recordJumps(d, wanted) {
  const proto = d.w.Element.prototype;
  const rect = proto.getBoundingClientRect;
  const scrollTop = Object.getOwnPropertyDescriptor(proto, 'scrollTop');
  const intoView = d.w.HTMLElement.prototype.scrollIntoView;
  const jumps = [];
  const top = (el) => {
    const section = el.getAttribute('data-settings-section');
    return section === null ? 0 : section === wanted() ? (aligned ? 0 : 500) : 900;
  };
  proto.getBoundingClientRect = function () {
    const y = top(this);
    return y ? { top: y, bottom: y + 100, left: 0, right: 0, width: 0, height: 100, x: 0, y } : rect.call(this);
  };
  Object.defineProperty(proto, 'scrollTop', { configurable: true, get: () => 0, set(value) { if (value) { jumps.push({ el: this, value }); if (value === 500) aligned = true; } } });
  let intoViewCalls = 0;
  let aligned = false; // once the pane has scrolled to it, the wanted section sits at the top until something pushes it down
  d.w.HTMLElement.prototype.scrollIntoView = () => { intoViewCalls += 1; };
  return {
    jumps,
    intoViewCalls: () => intoViewCalls,
    pushDown() { aligned = false; },
    restore() {
      proto.getBoundingClientRect = rect;
      if (scrollTop) Object.defineProperty(proto, 'scrollTop', scrollTop); else delete proto.scrollTop;
      d.w.HTMLElement.prototype.scrollIntoView = intoView;
    },
  };
}

async function mountSettings(d) {
  // The six groups and the collapsible Accounts & AI page are a phone's Settings; a wide screen is v2-settings-sidebar.test.cjs.
  d.w.matchMedia = (q) => ({ matches: /max-width:\s*767px/.test(q), media: q, addEventListener() {}, removeEventListener() {} });
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(Host));
  await d.settle(120);
}

test('on a phone, #/settings is the list of 6 consolidated groups with Accounts & AI first', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings', handler: makeHandler() }, async (d) => {
    await mountSettings(d);
    const ids = d.qa('[data-settings-group-btn]').map((b) => b.getAttribute('data-settings-group-btn'));
    assert.deepEqual(ids, ['accounts-ai', 'chat-assistant', 'appearance', 'agents-automation', 'privacy-data', 'system']);
  });
});

test('Accounts & AI: 3 subscription cards, distinct marks, one primary action per state, Other tools, quick-signin reason, filtered API count, honest local engine status', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: CLI_SIGNED_OUT }) }, async (d) => {
    await mountSettings(d);
    await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 subscription cards' });

    // All 3 subscription cards at top with distinct monogram marks; Freebuff moved to quiet Other tools
    assert.deepEqual(d.qa('[data-cli-card]').map((c) => c.getAttribute('data-cli-card')), ['claude', 'agy', 'codex']);
    assert.deepEqual(d.qa('[data-cli-mark]').map((m) => m.textContent.trim()), ['C', 'G', 'GPT']);
    assert.ok(d.q('[data-cli-other-tools] [data-cli-row="freebuff"]'), 'Freebuff sits in Other tools below');

    // One primary action per state (never Sign in + Sign out together) + provider-named aria-labels
    assert.ok(d.q('[data-cli-card="claude"] [data-cli-signin]'));
    assert.equal(d.q('[data-cli-card="claude"] [data-cli-signout]'), null);
    assert.match(d.q('[data-cli-card="claude"] [data-cli-signin]').getAttribute('aria-label'), /Claude/);
    // Unknown state (Gemini): Sign in is the one primary action, compact refresh stays beside it, and Sign out is hidden (#4200)
    assert.equal(d.q('[data-cli-card="agy"] [data-cli-status]').textContent, 'Not checked yet');
    assert.deepEqual(primaryButtons(d, 'agy'), ['Sign in']);
    assert.ok(d.q('[data-cli-card="agy"] [data-cli-refresh]'));
    assert.equal(d.q('[data-cli-card="agy"] [data-cli-signout]'), null, 'an unchecked/unknown account must not offer Sign out');
    // ChatGPT not installed: shows Not installed, no Sign in/Sign out
    assert.equal(d.q('[data-cli-card="codex"] [data-cli-status]').textContent, 'Not installed');

    // Compact first-run banner when none are signed in; clicking a not-installed quick button shows inline reason
    const banner = d.q('[data-accounts-empty-banner]');
    assert.ok(banner, 'first-run banner renders when none signed in');
    assert.match(banner.textContent, /Sign in to use your Claude, Gemini or ChatGPT subscription/);
    await d.click(d.q('[data-quick-signin="codex"]'));
    await d.settle(40);
    assert.match(d.q('[data-quick-signin-note]')?.textContent ?? '', /ChatGPT is not installed/);

    // Collapsible sections in exact order with Account LAST
    const sectionIds = d.qa('[data-collapsible-section]').map((el) => el.getAttribute('data-collapsible-section'));
    assert.deepEqual(sectionIds, ['engine', 'api-providers', 'integrations', 'agent-providers', 'hermes-app', 'service-tokens', 'account']);
    for (const id of sectionIds) {
      assert.equal(d.q(`[data-section-toggle="${id}"]`).getAttribute('aria-expanded'), 'false');
    }

    await d.waitFor(() => /3 models/.test(d.q('[data-section-summary="engine"]')?.textContent ?? ''), { what: 'engine summary' })
      .catch((e) => { throw new Error(`${e.message}; summary="${d.q('[data-section-summary="engine"]')?.textContent}" requests=${d.requests.map((r) => r.url).join(' ')}`); });
    assert.match(d.q('[data-section-summary="engine"]').textContent, /Local engine: running · 3 models/);
    // Built-in default, chatgpt-oauth and the switched-off row are excluded -> count is 2, not 5
    assert.match(d.q('[data-section-summary="api-providers"]').textContent, /API providers: 2 connected/);
    assert.match(d.q('[data-section-summary="integrations"]').textContent, /Storage connected/);
    await d.waitFor(() => /1/.test(d.q('[data-section-summary="service-tokens"]')?.textContent ?? ''), { what: 'service tokens summary' });
    // #4054: the coding agents are counted only once their section has been opened.
    assert.ok(!d.requests.some((r) => r.url.startsWith('/api/code/harnesses')));
    await d.click(d.q('[data-section-toggle="agent-providers"]'));
    await d.waitFor(() => /Agent providers: 1 ready/.test(d.q('[data-section-summary="agent-providers"]')?.textContent ?? ''), { what: 'agent providers summary' });
    assert.match(d.q('[data-section-summary="account"]').textContent, /Signed in as/);

    // Clicking a collapsible header opens it
    await d.click(d.q('[data-section-toggle="account"]'));
    await d.settle(80);
    assert.equal(d.q('[data-section-toggle="account"]').getAttribute('aria-expanded'), 'true');
  });

  // Local engine running with 0 models -> NEVER says "running · 0 models"; down -> "not running"; unknown -> "status unknown"
  for (const [health, models, expected] of [
    ['up', [], 'Local engine: running'],
    ['down', [], 'Local engine: not running'],
    [null, [{ name: 'qwen', labels: [], loaded: false }], 'Local engine: status unknown'],
  ]) {
    await withDom(server, { role: 'admin', hash: '#/settings/accounts-ai', handler: makeHandler({ machineHealth: health, models }) }, async (d) => {
      await mountSettings(d);
      await d.waitFor(() => d.q('[data-section-summary="engine"]')?.textContent === expected, { what: `engine summary "${expected}"` });
      assert.doesNotMatch(d.q('[data-section-summary="engine"]').textContent, /running · 0 models/);
    });
  }

  // Signed-in hides first-run banner and shows "Signed in as …" + Sign out (no Sign in)
  await withDom(server, { role: 'admin', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: CLI_MIXED }) }, async (d) => {
    await mountSettings(d);
    await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 sign-in cards' });
    assert.equal(d.q('[data-accounts-empty-banner]'), null, 'first-run banner hides once an account is signed in');
    assert.equal(d.q('[data-cli-card="claude"] [data-cli-status]').textContent, 'Signed in as u…@example.com');
    assert.equal(d.q('[data-cli-card="claude"] [data-cli-signin]'), null);
    assert.ok(d.q('[data-cli-card="claude"] [data-cli-signout]'));
  });
});

test('the three subscription cards survive an empty provider list, and a not-installed card offers a labelled Check again', async () => {
  await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: [] }) }, async (d) => {
    await mountSettings(d);
    await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 cards from an empty list' });
    assert.equal(d.q('[data-cli-card="codex"] [data-cli-status]').textContent, 'Not installed');
    const button = d.q('[data-cli-card="codex"] button');
    assert.equal(button.disabled, true, 'a row the server did not send cannot be acted on');
    const reason = d.q('[data-cli-card="codex"] [data-cli-unreported]');
    assert.match(reason.textContent, /does not report this program/);
    assert.equal(button.getAttribute('aria-describedby'), reason.id, 'and says why');
  });
  await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: CLI_SIGNED_OUT }) }, async (d) => {
    await mountSettings(d);
    await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 cards' });
    const buttons = [...d.q('[data-cli-card="codex"]').querySelectorAll('button')];
    assert.equal(buttons.length, 1);
    assert.equal(buttons[0].textContent.trim(), 'Check again');
    assert.equal(buttons[0].querySelector('.sr-only, .sm\\:sr-only'), null, 'label is visible, not icon-only');
  });
});

test('a used deep link does not reopen its section on a later visit', async () => {
  await withDom(server, { role: 'member', hash: '#/settings/accounts-ai#engine', handler: makeHandler() }, async (d) => {
    await mountSettings(d);
    await d.waitFor(() => d.q('[data-section-toggle="engine"]')?.getAttribute('aria-expanded') === 'true', { what: 'engine expanded' });
    await d.settle(120);
    d.w.location.hash = '#/settings/appearance';
    await d.waitFor(() => d.q('[data-settings-section="appearance"]'), { what: 'appearance shown' });
    d.w.location.hash = '#/settings/accounts-ai';
    await d.waitFor(() => d.q('[data-section-toggle="engine"]'), { what: 'accounts again' });
    assert.equal(d.q('[data-section-toggle="engine"]').getAttribute('aria-expanded'), 'false');
  });
});

test('first-run banner does not flash while CLI providers are still loading', async () => {
  let resolveProviders;
  const pending = new Promise((r) => { resolveProviders = r; });
  await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler({ onCliFetch: () => pending }) }, async (d) => {
    await mountSettings(d);
    assert.ok(d.q('[data-accounts-signin-loading]'), 'loading indicator shown while providers are pending');
    assert.equal(d.q('[data-accounts-empty-banner]'), null, 'no false first-run banner while loading');
    assert.equal(d.q('[data-accounts-signin-disabled]'), null, 'no false disabled message while loading');
    resolveProviders({ providers: CLI_MIXED });
    await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: 'cards settle after load' });
    assert.equal(d.q('[data-accounts-empty-banner]'), null, 'settled signed-in user never saw the banner');
  });
});

test('#section deep links: parseHash, resolveSettingsRoute, accounts-ai#engine and appearance#layout', async () => {
  const { parseHash, parseHashFragment } = await server.ssrLoadModule('/src/v2/shell/routes.ts');
  const { resolveSettingsRoute } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');

  assert.deepEqual(parseHash('#/settings/accounts-ai#engine'), { head: 'settings', known: true, surface: 'settings', rest: ['accounts-ai'] });
  assert.equal(parseHashFragment('#/settings/accounts-ai#engine'), 'engine');
  assert.deepEqual(resolveSettingsRoute('accounts-ai#engine', false), { groupId: 'accounts-ai', sectionId: 'engine', redirected: false });
  assert.deepEqual(resolveSettingsRoute('appearance#layout', false), { groupId: 'appearance', sectionId: 'layout', redirected: false });
  assert.deepEqual(resolveSettingsRoute('accounts-ai#service-tokens', false), { groupId: 'accounts-ai', sectionId: null, redirected: false });
  assert.deepEqual(resolveSettingsRoute('accounts-ai#service-tokens', true), { groupId: 'accounts-ai', sectionId: 'service-tokens', redirected: false });

  // DOM: #/settings/accounts-ai#engine opens Accounts & AI and expands Local engine & models
  await withDom(server, { role: 'admin', hash: '#/settings/accounts-ai#engine', handler: makeHandler() }, async (d) => {
    await mountSettings(d);
    await d.waitFor(() => d.q('[data-section-toggle="engine"]')?.getAttribute('aria-expanded') === 'true', { what: 'engine expanded via #engine fragment' });
    assert.ok(d.q('[data-section-body="engine"]'));
  });

  // DOM: #/settings/appearance#layout opens Appearance and scrolls the pane that holds the section, and only that pane (scrollIntoView would
  // also move the app shell).
  await withDom(server, { role: 'member', hash: '#/settings/appearance#layout', handler: makeHandler() }, async (d) => {
    const rec = recordJumps(d, () => 'layout');
    try {
      await mountSettings(d);
      await d.waitFor(() => rec.jumps.length > 0, { what: 'scrolled to layout section' });
      await d.settle(80);
      assert.equal(rec.jumps.length, 1, 'one box is scrolled');
      assert.equal(rec.jumps[0].value, 500, 'by the distance from the pane to the section');
      assert.match(d.w.getComputedStyle(rec.jumps[0].el).overflowY, /auto|scroll/, 'and that box is a scrolling pane');
      assert.ok(rec.jumps[0].el.querySelector('[data-settings-section="layout"]'), 'which holds the section');
      assert.equal(rec.intoViewCalls(), 0, 'scrollIntoView is not used: it would move every box above the pane');
      assert.equal(d.q('[data-settings-page] h1').textContent.trim(), 'Layout', 'a page of its own on a phone too');
    } finally {
      rec.restore();
    }
  });
});

test('every legacy hash jumps to its own section, not to the top of its group', async () => {
  const { SETTINGS_PAGE_LIST, resolveSettingsRoute } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  let checked = 0;
  for (const page of SETTINGS_PAGE_LIST) {
    const slug = page.toLowerCase().replace(/ /g, '-');
    const { groupId, redirected } = resolveSettingsRoute(slug, true);
    if (!redirected) continue; // the slug is a group's own address: it opens at the top
    checked += 1;
    await withDom(server, { role: 'admin', hash: `#/settings/${slug}`, handler: makeHandler() }, async (d) => {
      const rec = recordJumps(d, () => slug);
      try {
        await mountSettings(d);
        await d.waitFor(() => rec.jumps.length > 0, { what: `a jump for #/settings/${slug}` });
        await d.settle(150);
        assert.equal(d.w.location.hash, `#/settings/${groupId}#${slug}`);
        assert.deepEqual([...new Set(rec.jumps.map((j) => j.value))], [500], `#/settings/${slug} lands on ${slug}`);
      } finally {
        rec.restore();
      }
    });
  }
  assert.equal(checked, 22, 'all but "appearance", which is its group');
});

test('content that grows above the section after the jump is corrected, until the person takes over', async () => {
  await withDom(server, { role: 'member', hash: '#/settings/appearance#mods', handler: makeHandler() }, async (d) => {
    const rec = recordJumps(d, () => 'mods');
    try {
      await mountSettings(d);
      await d.waitFor(() => rec.jumps.length === 1, { what: 'the first jump' });
      rec.pushDown();
      await d.waitFor(() => rec.jumps.length === 2, { what: 'the section is brought back after a pane above it grew' });
      await d.act(() => { d.w.dispatchEvent(new d.w.Event('wheel')); });
      rec.pushDown();
      await d.settle(400);
      assert.equal(rec.jumps.length, 2, 'after a wheel turn the page is left alone');
    } finally {
      rec.restore();
    }
  });
});

test('a search hit on a section of another group lands on that section', async () => {
  for (const [word, slug] of [['layout', 'layout'], ['mods', 'mods']]) {
    await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler() }, async (d) => {
      const rec = recordJumps(d, () => slug);
      try {
        await mountSettings(d);
        await d.setValue(d.q('[data-settings-search]'), word);
        await d.act(async () => { d.q('[data-settings-search]').dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); });
        await d.waitFor(() => rec.jumps.length > 0, { what: `a jump for the search "${word}"` });
        await d.settle(150);
        assert.equal(d.w.location.hash, `#/settings/appearance#${slug}`);
        assert.equal(rec.jumps.at(-1).value, 500, `searching "${word}" lands on ${slug}`);
      } finally {
        rec.restore();
      }
    });
  }
});

test('a stuck account can still be signed out, while an unchecked (unknown) account does not offer Sign out (#4200)', async () => {
  for (const cli of ['claude', 'agy', 'codex']) {
    // needs_attention: still offers Sign out with confirm dialog
    const stuckRows = CLI_MIXED.map((p) => ({ ...p, state: p.cli === cli ? 'needs_attention' : 'signed_out', email: null, plan: null }));
    await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: stuckRows }) }, async (d) => {
      await mountSettings(d);
      await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 cards' });
      assert.ok(primaryButtons(d, cli).length === 1, `${cli} needs_attention: one primary action (${primaryButtons(d, cli)})`);
      const out = d.q(`[data-cli-card="${cli}"] [data-cli-signout]`);
      assert.ok(out, `${cli} needs_attention: Sign out is offered`);
      await d.click(out);
      await d.waitFor(() => d.q('[data-cli-signout-confirm]'), { what: `${cli} needs_attention: the confirm` });
    });

    // unknown + checkedAt == null ("Not checked yet"): no Sign out button, compact refresh matching signed_out
    const uncheckedRows = CLI_MIXED.map((p) => ({ ...p, state: p.cli === cli ? 'unknown' : 'signed_out', email: null, plan: null, checkedAt: null, installed: true, canSignIn: true }));
    await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: uncheckedRows }) }, async (d) => {
      await mountSettings(d);
      await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 cards' });
      assert.equal(d.q(`[data-cli-card="${cli}"] [data-cli-status]`).textContent, 'Not checked yet');
      assert.deepEqual(primaryButtons(d, cli), ['Sign in'], `${cli} unknown (unchecked): Sign in is the single primary action`);
      assert.equal(d.q(`[data-cli-card="${cli}"] [data-cli-signout]`), null, `${cli} unknown (unchecked): Sign out is hidden`);
      const refreshSpan = d.q(`[data-cli-card="${cli}"] [data-cli-refresh] span`);
      assert.ok(refreshSpan && refreshSpan.className.includes('sm:sr-only'), `${cli} unknown (unchecked): refresh label is compact (sm:sr-only) when Sign in is shown`);
    });

    // unknown + checkedAt != null (checked, unreadable): keeps Sign out (R-WIPE) labelled like needs_attention
    const unreadableRows = CLI_MIXED.map((p) => ({ ...p, state: p.cli === cli ? 'unknown' : 'signed_out', email: null, plan: null, checkedAt: 1700000000000, installed: true, canSignIn: true }));
    await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: unreadableRows }) }, async (d) => {
      await mountSettings(d);
      await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 cards' });
      assert.equal(d.q(`[data-cli-card="${cli}"] [data-cli-status]`).textContent, 'Sign-in checked at last use');
      assert.deepEqual(primaryButtons(d, cli), ['Sign in'], `${cli} unknown (checked): Sign in is the single primary action`);
      const out = d.q(`[data-cli-card="${cli}"] [data-cli-signout]`);
      assert.ok(out, `${cli} unknown (checked): Sign out is kept for R-WIPE`);
      assert.equal(out.textContent, 'Sign out');
      assert.match(out.getAttribute('aria-label') || '', /^Sign out of /);
      await d.click(out);
      await d.waitFor(() => d.q('[data-cli-signout-confirm]'), { what: `${cli} unknown (checked): sign-out confirm dialog` });
    });

    // signed_in: offers Sign out with confirm dialog
    const signedInRows = CLI_MIXED.map((p) => ({ ...p, state: p.cli === cli ? 'signed_in' : 'signed_out', email: null, plan: null, installed: true, canSignIn: true }));
    await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler({ cliProviders: signedInRows }) }, async (d) => {
      await mountSettings(d);
      await d.waitFor(() => d.qa('[data-cli-card]').length === 3, { what: '3 cards' });
      const out = d.q(`[data-cli-card="${cli}"] [data-cli-signout]`);
      assert.ok(out, `${cli} signed_in: Sign out is offered`);
      assert.equal(d.q(`[data-cli-card="${cli}"] [data-cli-signin]`), null, `${cli} signed_in: Sign in is hidden`);
    });
  }
});

test('all 23 legacy category hashes redirect in DOM and land on their target section (0 settings lost) + single archive list', async () => {
  const { SETTINGS_PAGE_LIST, resolveSettingsRoute } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  assert.equal(SETTINGS_PAGE_LIST.length, 23, 'all 23 settings categories accounted for (Features, Advanced and Chat moved: v2-feature-places.test.cjs)');

  for (const page of SETTINGS_PAGE_LIST) {
    const slug = page.toLowerCase().replace(/ /g, '-');
    const resolved = resolveSettingsRoute(slug, true);
    assert.ok(resolved.groupId, `admin resolves ${slug} -> ${resolved.groupId}`);
    assert.equal(resolved.sectionId, resolved.redirected ? slug : null, `admin preserves target section ${slug}`);
    await withDom(server, { role: 'admin', hash: `#/settings/${slug}`, handler: makeHandler() }, async (d) => {
      await mountSettings(d);
      const target = slug === resolved.groupId ? `#/settings/${slug}` : `#/settings/${resolved.groupId}#${slug}`;
      await d.waitFor(() => d.w.location.hash === target, { what: `redirect ${slug} -> ${target}` });
      await d.waitFor(() => d.q(`[data-settings-section="${slug}"]`), { what: `section ${slug} rendered` });
      if (slug === 'archive') {
        assert.equal(d.qa('[data-settings-section="archive"]').length, 1, 'Privacy & Data renders only ONE archive list');
      }
      const toggle = d.q(`[data-section-toggle="${slug}"]`);
      if (toggle) assert.equal(toggle.getAttribute('aria-expanded'), 'true', `deep link #/settings/${slug} opens ${slug}`);
    });
  }
});

test('non-admin role check: hides all 5 admin sections, admin legacy hashes land without admin content, and sends ZERO /api/admin/* requests', async () => {
  const { SETTINGS_ADMIN_ONLY, resolveSettingsRoute } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  const adminSlugs = SETTINGS_ADMIN_ONLY.map((p) => p.toLowerCase().replace(/ /g, '-'));
  assert.equal(adminSlugs.length, 5);

  for (const slug of adminSlugs) {
    const expectedGroup = resolveSettingsRoute(slug, false).groupId;
    assert.equal(resolveSettingsRoute(slug, false).sectionId, null);
    await withDom(server, { role: 'member', hash: `#/settings/${slug}`, handler: makeHandler() }, async (d) => {
      await mountSettings(d);
      await d.waitFor(() => d.w.location.hash === `#/settings/${expectedGroup}`, { what: `member redirect ${slug} -> ${expectedGroup}` });
      assert.equal(d.q(`[data-settings-section="${slug}"]`), null, `member does NOT see admin section "${slug}"`);
      assert.equal(d.q(`[data-section-toggle="${slug}"]`), null, `member does NOT see collapsible admin header "${slug}"`);
      assert.deepEqual(d.requests.filter((r) => /^\/api\/(admin\/|models\/machines)/.test(r.url)), [], `member sends no admin request for ${slug}`);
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

test('search box finds sign in, login, claude, gemini, chatgpt, codex, account and typing does not leave collapsible sections open', async () => {
  const { searchConsolidatedSettings } = await server.ssrLoadModule('/src/v2/lib/settings-search.ts');
  const groupLabel = (id) => ({ 'accounts-ai': 'Accounts & AI', 'chat-assistant': 'Chat & Assistant', 'agents-automation': 'Agents & Automation', appearance: 'Appearance', 'privacy-data': 'Privacy & Data', system: 'System' }[id]);
  const pageLabel = (p) => (p === 'Assistant' ? 'Response style' : p);

  for (const kw of ['sign in', 'login', 'claude', 'gemini', 'chatgpt', 'codex', 'account']) {
    const hits = searchConsolidatedSettings(false, kw, groupLabel, pageLabel);
    assert.ok(hits.some((h) => h.groupId === 'accounts-ai'), `keyword "${kw}" finds Accounts & AI`);
  }

  // Typing "account" does not leave the Account collapsible section stuck open
  await withDom(server, { role: 'member', hash: '#/settings/accounts-ai', handler: makeHandler() }, async (d) => {
    await mountSettings(d);
    await d.setValue(d.q('[data-settings-search]'), 'account');
    await d.settle(60);
    assert.equal(d.q('[data-section-toggle="account"]').getAttribute('aria-expanded'), 'false', 'typing in search does not auto-open collapsible sections');
  });
});

test('Ai.tsx shows loading state, live sign-in status summary card, Freebuff-only fallback, and no duplicate CLI sign-in UI', async () => {
  // Mixed providers
  await withDom(server, { role: 'member', hash: '#/ai', handler: makeHandler({ cliProviders: CLI_MIXED }) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
    await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiSurface)));
    await d.waitFor(() => d.q('[data-ai-accounts-summary]') && /Claude:/.test(d.q('[data-ai-accounts-summary]').textContent), { what: 'AI accounts summary' });
    const summary = d.q('[data-ai-accounts-summary]').textContent;
    assert.match(summary, /Claude: Signed in, no models in chats yet/);
    assert.match(summary, /Gemini: Not signed in/);
    assert.match(summary, /ChatGPT: Not signed in/);
    assert.equal(d.qa('[data-cli-row]').length, 0, 'no duplicate CLI sign-in rows on Ai.tsx');
    await d.click(d.q('[data-ai-accounts-manage]'));
    await d.settle(50);
    assert.equal(d.w.location.hash, '#/settings/accounts-ai');
  });

  // Freebuff-only list does not render an empty summary
  await withDom(server, { role: 'member', hash: '#/ai', handler: makeHandler({ cliProviders: [CLI_SIGNED_OUT[3]] }) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
    await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiSurface)));
    await d.waitFor(() => d.q('[data-ai-accounts-summary]'), { what: 'AI accounts summary' });
    assert.match(d.q('[data-ai-accounts-summary]').textContent, /Sign in to use your Claude, Gemini or ChatGPT subscription/);
  });
});

test('phone layout shows 6-group list, detail view with Back button, and search results while inside a group page', async () => {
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

    // Typing in the top search bar while on a group page on phone displays results above content
    await d.setValue(d.q('[data-settings-search]'), 'memory');
    await d.settle(50);
    assert.ok(d.q('[data-settings-search-results]'), 'phone search results visible on group page');
    await d.click(d.q('[data-settings-search-hit="chat-assistant"]'));
    await d.settle(80);
    assert.equal(d.w.location.hash, '#/settings/chat-assistant');
    assert.equal(d.q('[data-settings-search]').value, '', 'picking a phone search hit clears query');

    await d.click(d.q('[data-settings-back]'));
    await d.settle(60);
    assert.equal(d.w.location.hash, '#/settings');
    assert.ok(d.q('[data-settings-page] nav.snav-list'));
  });
});

test("canSignOut follows real stored status API state across every CliState (#4200)", async () => {
  const { canSignOut } = await server.ssrLoadModule("/src/v2/lib/cli-provider-status.ts");
  const base = { cli: "agy", title: "Gemini", via: "Antigravity", installed: true, version: "1.4.2", plan: null, email: null, checkedAt: null, canSignIn: true, enabled: true, loginId: null };
  assert.equal(canSignOut({ ...base, state: "signed_in" }), true);
  assert.equal(canSignOut({ ...base, state: "needs_attention" }), true);
  assert.equal(canSignOut({ ...base, state: "unknown", checkedAt: null }), false, "unknown + checkedAt == null (Not checked yet) must not offer Sign out");
  assert.equal(canSignOut({ ...base, state: "unknown", checkedAt: 1700000000000 }), true, "unknown + checkedAt != null (checked, unreadable) must keep Sign out (R-WIPE)");
  assert.equal(canSignOut({ ...base, installed: false, state: "unknown", checkedAt: 1700000000000 }), false);
  assert.equal(canSignOut({ ...base, state: "signed_out" }), false);
  assert.equal(canSignOut({ ...base, state: "checking" }), false);
  assert.equal(canSignOut({ ...base, state: "not_installed", installed: false }), false);
  assert.equal(canSignOut({ ...base, state: "unavailable" }), false);
  assert.equal(canSignOut({ ...base, cli: "freebuff", state: "signed_in" }), false);
  assert.equal(canSignOut({ ...base, installed: false, state: "signed_in" }), false);
});
