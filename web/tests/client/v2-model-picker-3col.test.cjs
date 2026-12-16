'use strict';
// Compact 3-column chat model picker (desktop popover + mobile bottom sheet):
// rail filter (favourites, providers, local, + settings), search, keyboard navigation & ⌘1..⌘9 shortcuts,
// contextual thinking-level column showing/hiding per model, per-chat vs every-chat scope,
// unavailable models with reasons, and i18n coverage (9 locales + en-US overrides, no retired paths).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const LOCAL_MODELS = [
  { name: 'Synth-Think-35B', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: true, capabilities: ['tools', 'reasoning'] },
  { name: 'Synth-Plain-8B', sizeGB: 4.8, loaded: false, labels: [], maxContext: 32768, suggested: false, capabilities: ['tools'] },
  { name: 'Synth-Broken-7B', sizeGB: 4.0, loaded: false, labels: [], maxContext: 32768, suggested: false, failed: true, failedReason: 'Out of memory on card' },
];

const PROVIDERS = [
  { id: 'default', label: 'Local engine', driver: 'noevia-engine', enabled: true, isDefault: true, managed: true },
  { id: 'prov-alpha', label: 'Alpha Cloud', driver: 'cloud', enabled: true, capabilities: { reasoningEffortParam: true, reasoningEffortModels: ['alpha-think'] } },
  { id: 'prov-gamma', label: 'Gamma Cloud', driver: 'cloud', enabled: true },
  { id: 'prov-beta', label: 'Beta Down', driver: 'cloud', enabled: true },
  { id: 'prov-off', label: 'Disabled Cloud', driver: 'cloud', enabled: false },
];

const PROVIDER_STATUS = [
  { id: 'default', status: 'ready', checkedAt: 1, models: [] },
  {
    id: 'prov-alpha',
    status: 'ready',
    checkedAt: 1,
    models: [
      { id: 'alpha-think', kind: 'chat' },
      { id: 'alpha-fast', kind: 'chat' },
      { id: 'alpha-failed', kind: 'chat', failed: true, failedReason: 'Quota exceeded' },
    ],
  },
  { id: 'prov-gamma', status: 'ready', checkedAt: 1, models: [{ id: 'gamma-chat', kind: 'chat' }] },
  { id: 'prov-beta', status: 'error', checkedAt: 1, error: 'Authentication expired', models: [] },
];

function world(over = {}) {
  const puts = [];
  const project = over.project ?? null;
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/workspace') return { projects: project ? [project] : [], freeChats: [] };
    if (p === '/api/models/installed') return over.models ?? LOCAL_MODELS;
    if (p === '/api/providers') return { providers: over.providers ?? PROVIDERS };
    if (p === '/api/providers/status') return { providers: over.status ?? PROVIDER_STATUS };
    if (p === '/api/auto-roles') return over.roles ?? { configured: false, roles: {}, machineModels: [] };
    if (p === '/api/reasoning-settings' && method === 'PUT') { puts.push(body); return { default: body.default }; }
    if (p === '/api/reasoning-settings') return over.reasoning ?? { default: 'low', effort: 'low', mode: 'real', admin: over.admin ?? true };
    if (/^\/api\/projects\/[^/]+\/config$/.test(p) && method === 'POST') { puts.push(body); return { ok: true }; }
    if (p === '/api/machines') return { machines: [] };
    if (p === '/api/cli-providers') return { providers: over.cliProviders ?? [] };
    return method === 'GET' ? undefined : { ok: true };
  };
  return { handler, puts };
}

async function openPicker(d, { project = null, choice = null, onChoose = () => {}, onClear, pane = true, mobile = false } = {}) {
  if (mobile) {
    d.w.matchMedia = (q) => ({ matches: /max-width: 767px/.test(q), addEventListener() {}, removeEventListener() {} });
  }
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { AiAvailabilityOverride } = await d.ssr('/src/v2/data/ai-availability.tsx');
  const props = project
    ? { project, chatModel: onChoose ? { choice, onChoose, onClear } : undefined }
    : { chatModel: { choice, onChoose } };
  const inner = d.React.createElement(ModelPicker, props);
  await d.mount(
    d.React.createElement(
      WorkspaceProvider,
      null,
      pane ? d.React.createElement(AiAvailabilityOverride, { value: { available: true, settled: true } }, inner) : inner,
    ),
  );
  await d.settle(200);
  await d.click(d.q('button[aria-label^="Model "]'));
  await d.waitFor(() => d.q(mobile ? '[data-slot="drawer-content"]' : '[data-slot="popover-content"]'), { what: 'picker surface' });
  await d.settle(200);
}

test('pure helpers: favourites, rail entries, unavailable reasons, and modelSupportsEffort', async () => {
  const s = await server.ssrLoadModule('/src/v2/lib/model-picker-state.ts');
  assert.deepEqual(s.toggleFavoriteModel([], 'm1'), ['m1']);
  assert.deepEqual(s.toggleFavoriteModel(['m1', 'm2'], 'm1'), ['m2']);
  assert.equal(s.monogramFor('Alpha Cloud'), 'AC');
  assert.equal(s.monogramFor('Local'), 'LO');

  assert.equal(s.modelSupportsEffort({ source: 'local', selectedModelId: 'Synth-Think-35B', models: LOCAL_MODELS, providers: PROVIDERS, reasoningMode: 'real' }), true);
  assert.equal(s.modelSupportsEffort({ source: 'local', selectedModelId: 'Synth-Plain-8B', models: LOCAL_MODELS, providers: PROVIDERS, reasoningMode: 'real' }), false);
  assert.equal(s.modelSupportsEffort({ source: 'local', selectedModelId: 'provider:prov-alpha/alpha-think', models: LOCAL_MODELS, providers: PROVIDERS, reasoningMode: 'real' }), true);
  assert.equal(s.modelSupportsEffort({ source: 'local', selectedModelId: 'provider:prov-alpha/alpha-fast', models: LOCAL_MODELS, providers: PROVIDERS, reasoningMode: 'real' }), false);
  assert.equal(s.modelSupportsEffort({ source: 'claude', selectedModelId: null, models: LOCAL_MODELS, providers: PROVIDERS, reasoningMode: 'real' }), false);

  const unavail = s.collectUnavailableModels({
    allInstalled: LOCAL_MODELS,
    providers: PROVIDERS,
    providerStatus: PROVIDER_STATUS,
    includeCloud: true,
    localLabel: 'Local',
    labels: { failed: 'Failed', missing: 'Missing', notServable: 'Not servable', providerUnavailable: 'Not ready' },
  });
  assert.deepEqual(unavail.map((u) => [u.name, u.reason]), [
    ['Synth-Broken-7B', 'Out of memory on card'],
    ['alpha-failed', 'Quota exceeded'],
    ['Beta Down', 'Authentication expired'],
  ]);
});

test('rail filter: favourites first, only active account providers + Local, + opens Accounts & AI, filtering & starring work', async () => {
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { onChoose: (c) => picks.push(c) });
    const railItems = d.qa('[data-provider-rail] [data-rail-item]').map((b) => b.getAttribute('data-rail-item'));
    assert.equal(railItems[0], 'favorites', 'Favourites (star) is first in the rail');
    assert.ok(railItems.includes('prov-alpha'), 'ready cloud provider is in rail');
    assert.ok(railItems.includes('prov-beta'), 'enabled unavailable provider is in rail');
    assert.ok(!railItems.includes('prov-off'), 'disabled provider is omitted from rail');
    assert.equal(railItems.at(-1), 'local', 'Local is last before +');

    // Filter to Alpha Cloud
    await d.click(d.q('[data-rail-item="prov-alpha"]'));
    await d.settle(50);
    assert.equal(d.q('[data-rail-item="prov-alpha"]').getAttribute('aria-pressed'), 'true');
    const alphaRows = d.qa('[role="menuitemradio"]').map((r) => r.querySelector('span span').textContent.trim());
    assert.deepEqual(alphaRows, ['alpha-think', 'alpha-fast']);

    // Filter to Local
    await d.click(d.q('[data-rail-item="local"]'));
    await d.settle(50);
    const localRows = d.qa('[role="menuitemradio"]').map((r) => r.querySelector('span span').textContent.trim());
    assert.deepEqual(localRows, ['Auto', 'Synth-Think-35B', 'Synth-Plain-8B']);

    // Toggle Local off -> back to all
    await d.click(d.q('[data-rail-item="local"]'));
    await d.settle(50);
    const allRows = d.qa('[role="menuitemradio"]').map((r) => r.querySelector('span span').textContent.trim());
    assert.deepEqual(allRows, ['Auto', 'Synth-Think-35B', 'Synth-Plain-8B', 'alpha-think', 'alpha-fast', 'gamma-chat']);
    // Filter to Gamma Cloud isolates Gamma from Alpha
    await d.click(d.q('[data-rail-item="prov-gamma"]'));
    await d.settle(50);
    assert.deepEqual(d.qa('[role="menuitemradio"]').map((r) => r.querySelector('span span').textContent.trim()), ['gamma-chat']);
    await d.click(d.q('[data-rail-item="prov-gamma"]'));
    await d.settle(50);

    // Star a local and a cloud model, then filter to Favourites
    await d.click(d.q('[data-star-toggle="Synth-Think-35B"]'));
    await d.click(d.q('[data-star-toggle="provider:prov-alpha/alpha-think"]'));
    await d.click(d.q('[data-rail-item="favorites"]'));
    await d.settle(50);
    const favRows = d.qa('[role="menuitemradio"]').map((r) => r.querySelector('span span').textContent.trim());
    assert.deepEqual(favRows, ['Synth-Think-35B', 'alpha-think']);

    // Clicking '+' closes the picker and navigates to Settings -> Accounts & AI
    await d.click(d.q('[data-rail-add]'));
    await d.settle(150);
    assert.equal(d.q('[data-slot="popover-content"]'), null, '+ closes the popover');
    assert.equal(d.w.location.hash, '#/settings/accounts-ai', '+ opens Settings -> Accounts & AI');
  });
});

test('search and keyboard navigation: autofocus, live filter, ArrowDown/Up/Enter, and ⌘1..⌘9 shortcuts', async () => {
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { onChoose: (c) => picks.push(c) });
    const search = d.q('[data-slot="popover-content"] input[type="search"]');
    assert.ok(search, 'search field present');
    assert.equal(d.w.document.activeElement, search, 'search input is autofocused on desktop');
    assert.equal(search.getAttribute('placeholder'), 'Search models…');

    // Shortcut hints ⌘1..⌘4 on the 4 models
    const hints = d.qa('[data-shortcut-hint]').map((k) => k.textContent.trim());
    assert.deepEqual(hints, ['Alt+1', 'Alt+2', 'Alt+3', 'Alt+4', 'Alt+5']);

    // Search filters both local and cloud models
    await d.setValue(search, 'alpha-fast');
    await d.settle(50);
    const matched = d.qa('[role="menuitemradio"]').map((r) => r.querySelector('span span').textContent.trim());
    assert.deepEqual(matched, ['alpha-fast']);

    // Pressing Enter in search picks the first match
    await d.act(async () => {
      search.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    await d.settle(150);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'provider:prov-alpha/alpha-fast' });
  });

  // Meta+2 shortcut picks the 2nd visible model immediately
  const picks2 = [];
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { onChoose: (c) => picks2.push(c) });
    const grid = d.q('[data-slot="popover-content"] .model-picker-grid');
    // Meta+2 must NOT hijack browser tab switching
    const beforeMeta = picks.length;
    await d.act(async () => {
      grid.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: '2', code: 'Digit2', metaKey: true, bubbles: true, cancelable: true }));
    });
    assert.equal(picks.length, beforeMeta, 'Meta+2 does not hijack browser tab shortcut');
    await d.act(async () => {
      grid.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: '™', code: 'Digit2', altKey: true, bubbles: true, cancelable: true }));
    });
    await d.settle(150);
    assert.deepEqual(picks2.at(-1), { routing: 'manual', model: 'Synth-Plain-8B' });
  });
});

test('contextual thinking-level column shows for reasoning models and hides for models without effort', async () => {
  // Reasoning-capable local model -> effort column visible with check on active level
  const w1 = world({ reasoning: { default: 'high', effort: 'high', mode: 'real', admin: true } });
  await withDom(server, { hash: '#/chat', handler: w1.handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' } });
    const col = d.q('[data-effort-column]');
    assert.ok(col, 'effort column shown for reasoning-capable local model');
    assert.equal(col.querySelector('[data-effort-option="high"]').getAttribute('aria-pressed'), 'true');
    assert.ok(col.querySelector('[data-effort-option="high"] svg'), 'current level carries check');
    await d.click(col.querySelector('[data-effort-option="low"]'));
    await d.settle(150);
    assert.deepEqual(w1.puts, [{ default: 'low' }]);
  });

  // Non-reasoning local model -> effort column hidden
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Plain-8B' } });
    assert.equal(d.q('[data-effort-column]'), null, 'effort column hidden for local model without reasoning capability');
  });

  // Cloud model with reasoningEffortParam -> effort column shown; cloud model without -> hidden
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'provider:prov-alpha/alpha-think' } });
    assert.ok(d.q('[data-effort-column]'), 'effort column shown for cloud model listed in reasoningEffortModels');
  });
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'provider:prov-alpha/alpha-fast' } });
    assert.equal(d.q('[data-effort-column]'), null, 'effort column hidden for cloud model not in reasoningEffortModels');
  });
});

test('per-chat versus every-chat scope labels and non-admin effort lock (#4093 parity)', async () => {
  await withDom(server, { hash: '#/chat', handler: world({ admin: false }).handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' } });
    const pop = d.q('[data-slot="popover-content"]');
    const headings = [...pop.querySelectorAll('h3')].map((h) => h.textContent.trim());
    assert.deepEqual(headings, ['This chat', 'Every chat']);
    assert.match(pop.textContent, /Default effort\. Changing it affects every chat\./);
    assert.match(pop.textContent, /Only an administrator can change the default effort\./);
    const effortButtons = [...pop.querySelectorAll('[data-effort-option]')];
    assert.equal(effortButtons.length, 3);
    assert.ok(effortButtons.every((b) => b.disabled), 'effort options disabled for non-admin in free chat');
  });
});

test('unavailable local and cloud models render disabled with their reasons', async () => {
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d);
    const rows = d.qa('[data-model-unavailable]');
    assert.equal(rows.length, 3, 'failed local model, failed cloud model, and down provider all shown');
    assert.ok(rows.every((r) => r.getAttribute('role') === 'note' && r.getAttribute('aria-disabled') === null));
    const text = rows.map((r) => r.textContent).join(' | ');
    assert.match(text, /Synth-Broken-7B/);
    assert.match(text, /Out of memory on card/);
    assert.match(text, /alpha-failed/);
    assert.match(text, /Quota exceeded/);
    assert.match(text, /Beta Down/);
    assert.match(text, /Authentication expired/);
    // Unavailable rows are not selectable menuitemradios
    assert.ok(rows.every((r) => r.getAttribute('role') !== 'menuitemradio'));
  });
});

test('mobile bottom sheet stacks provider chips, search, list, and effort row cleanly', async () => {
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' }, mobile: true });
    const sheet = d.q('[data-slot="drawer-content"][data-model-picker="mobile"]');
    assert.ok(sheet, 'mobile bottom sheet renders');
    assert.ok(sheet.querySelector('[data-provider-rail] [data-rail-item="all"]'), 'All chip on mobile');
    assert.ok(sheet.querySelector('[data-provider-rail] [data-rail-item="favorites"]'), 'Favourites chip on mobile');
    assert.ok(sheet.querySelector('[data-provider-rail] [data-rail-add]'), '+ chip on mobile');
    assert.ok(sheet.querySelector('input[type="search"]'), 'search input on mobile');
    assert.ok(sheet.querySelector('[data-effort-column]'), 'effort row stacked at bottom on mobile');
    const items = [...sheet.querySelectorAll('[role="menuitemradio"]')];
    assert.ok(items.length >= 4 && items.every((r) => /min-h-11/.test(r.className)), '44px touch targets on mobile rows');
  });
});

test('i18n: all 9 locales + en-US overrides present, translated, no retired paths, no vendor names in new code', () => {
  const root = path.join(__dirname, '..', '..');
  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  const keys = [
    'chat.model.sectionEveryChat',
    'chat.model.thinkingLevel',
    'chat.model.favorites',
    'chat.model.railAll',
    'chat.model.railLocal',
    'chat.model.railAdd',
    'chat.model.railAria',
    'chat.model.starAdd',
    'chat.model.starRemove',
    'chat.model.favoritesEmpty',
    'chat.model.showAll',
    'chat.model.unavailable',
    'chat.model.unavailableFailed',
    'chat.model.unavailableMissing',
    'chat.model.unavailableNotServable',
    'chat.model.unavailableProvider',
    'chat.model.searchPlaceholder',
    'chat.model.projectChatsOnly',
  ];
  const RETIRED = /\b(?:Settings\s*[›>]\s*(?:Features|Security|Devices|Integrations)|under Integrations)\b/i;
  for (const loc of locales) {
    const src = fs.readFileSync(path.join(root, `src/v2/i18n/chat/${loc}.ts`), 'utf8');
    for (const k of keys) {
      const m = new RegExp(`"${k.replace(/\./g, '\\.')}":\\s*"([^"]+)"`).exec(src);
      assert.ok(m && m[1].trim(), `${loc}: missing ${k}`);
      assert.equal(RETIRED.test(m[1]), false, `${loc} ${k} must not name retired settings paths`);
    }
  }
  const us = fs.readFileSync(path.join(root, 'src/v2/i18n/chat/en-US.ts'), 'utf8');
  assert.match(us, /"chat\.model\.favorites":\s*"Favorites"/);
  assert.match(us, /"chat\.model\.starAdd":\s*"Add \{name\} to favorites"/);
  assert.match(us, /"chat\.model\.starRemove":\s*"Remove \{name\} from favorites"/);
  assert.match(us, /"chat\.model\.favoritesEmpty":\s*"No favorite models yet\."/);

  const stateSrc = fs.readFileSync(path.join(root, 'src/v2/lib/model-picker-state.ts'), 'utf8');
  assert.doesNotMatch(stateSrc, /\b(?:qwen|llama|gemma|mistral|deepseek|nemotron|openai|anthropic|google|gemini)\b/i);
});

test('#4074 plainChat contract: subscription row with plainChat:true is pickable with short chip name and fresh-turn note; absent/false stays disabled', async () => {
  const subProviders = [
    { id: 'default', label: 'Local engine', driver: 'noevia-engine', enabled: true, isDefault: true, managed: true },
    { id: 'claude-cli', label: 'Claude', kind: 'claude-cli', enabled: true, plainChat: true },
    { id: 'codex-cli', label: 'ChatGPT', kind: 'codex-cli', enabled: true },
  ];
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world({ providers: subProviders, status: [{ id: 'default', status: 'ready', checkedAt: 1, models: [] }] }).handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'provider:claude-cli/claude-cli' }, onChoose: (c) => picks.push(c) });
    assert.equal(d.q('button[aria-label^="Model "]').getAttribute('aria-label'), 'Model Claude', 'chip shows short account name, not wire id');
    assert.equal(d.q('[data-effort-column]'), null, 'subscription row hides effort column');
    assert.ok(d.q('[data-cli-note="claude"]'), 'subscription shows fresh-message note');
    const row = d.q('[data-model-cloud-row="provider:claude-cli/claude-cli"]');
    assert.ok(row, 'plainChat:true subscription row is pickable');
    await d.click(row);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'provider:claude-cli/claude-cli' });
  });
  await withDom(server, { hash: '#/chat', handler: world({ providers: subProviders, status: [{ id: 'default', status: 'ready', checkedAt: 1, models: [] }] }).handler }, async (d) => {
    await openPicker(d);
    assert.equal(d.q('[data-model-cloud-row="provider:codex-cli/codex-cli"]'), null, 'subscription without plainChat:true is not pickable');
    assert.ok(d.q('[data-model-unavailable="provider-project-only:codex-cli"]'), 'subscription without plainChat:true is shown disabled with reason');
  });
});

test('all provider kinds: API-key, custom-endpoint, signed-in subscriptions (Claude, ChatGPT, Gemini), and Local appear in rail and obey #4074 plainChat flag', async () => {
  const allProviders = [
    { id: 'default', label: 'Local engine', driver: 'noevia-engine', enabled: true, isDefault: true, managed: true },
    { id: 'api-key-1', label: 'Key Provider', driver: 'cloud', enabled: true },
    { id: 'custom-ep-1', label: 'Custom Endpoint', driver: 'server', enabled: true, baseUrl: 'https://endpoint.invalid/v1', defaultModel: 'custom-70b' },
    { id: 'custom-ep-ready', label: 'Ready Custom', driver: 'server', enabled: true, baseUrl: 'https://ready.invalid/v1', defaultModel: 'ready-70b', plainChat: true },
    { id: 'chatgpt-acct', label: 'ChatGPT Account', kind: 'chatgpt-oauth', enabled: true },
  ];
  const allStatus = [
    { id: 'default', status: 'ready', checkedAt: 1, models: [] },
    { id: 'api-key-1', status: 'ready', checkedAt: 1, models: [{ id: 'api-live', kind: 'chat', plainChat: true }, { id: 'api-gated', kind: 'chat', plainChat: false }] },
    { id: 'custom-ep-1', status: 'ready', checkedAt: 1, models: [] },
    { id: 'custom-ep-ready', status: 'ready', checkedAt: 1, models: [] },
  ];
  const allCli = [
    { cli: 'claude', title: 'Claude', via: 'cli', installed: true, version: '2.1', state: 'signed_in', plan: 'Max', email: null, checkedAt: 1, canSignIn: false, loginId: null },
    { cli: 'codex', title: 'ChatGPT', via: 'cli', installed: true, version: '0.177', state: 'signed_in', plan: 'Plus', email: null, checkedAt: 1, canSignIn: false, loginId: null },
    { cli: 'agy', title: 'Gemini', via: 'cli', installed: true, version: '1.0', state: 'signed_in', plan: 'Ultra', email: null, checkedAt: 1, canSignIn: false, loginId: null },
  ];
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world({ providers: allProviders, status: allStatus, cliProviders: allCli }).handler }, async (d) => {
    await openPicker(d, { onChoose: (c) => picks.push(c) });
    const rail = d.qa('[data-provider-rail] [data-rail-item]').map((b) => b.getAttribute('data-rail-item'));
    for (const id of ['favorites', 'api-key-1', 'custom-ep-1', 'custom-ep-ready', 'chatgpt-acct', 'claude-cli', 'codex-cli', 'agy-cli', 'local']) {
      assert.ok(rail.includes(id), `rail includes ${id} (got ${rail.join(',')})`);
    }
    // Ready API-key model & plainChat:true custom endpoint are selectable directly in plain chat
    assert.ok(d.q('[data-model-cloud-row="provider:api-key-1/api-live"]'), 'ready API-key model is selectable');
    const customReadyRow = d.q('[data-model-cloud-row="provider:custom-ep-ready/ready-70b"]');
    assert.ok(customReadyRow, 'custom endpoint with plainChat:true is selectable with no UI change');
    // Gated models & subscriptions without plainChat:true show disabled with "Coming to plain chats"
    for (const uid of ['provider-plain-off:api-key-1/api-gated', 'provider-project-only:custom-ep-1', 'provider-project-only:chatgpt-acct', 'provider-project-only:claude-cli', 'provider-project-only:codex-cli', 'provider-project-only:agy-cli']) {
      const el = d.q(`[data-model-unavailable="${uid}"]`);
      assert.ok(el, `disabled row present for ${uid}`);
      assert.equal(el.getAttribute('role'), 'note');
      assert.equal(el.getAttribute('aria-disabled'), null, 'role=note must not carry aria-disabled');
      assert.match(el.textContent, /Coming to plain chats/);
    }
    await d.click(customReadyRow);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'provider:custom-ep-ready/ready-70b' });
  });
});

test('signed-in CLI subscriptions from /api/cli-providers appear in plain-chat rail with "Coming to plain chats"', async () => {
  const cliProviders = [
    { cli: 'claude', title: 'Claude', via: 'cli', installed: true, version: '1.0', state: 'signed_in', plan: 'Max', email: null, checkedAt: 1, canSignIn: false, loginId: null },
    { cli: 'codex', title: 'ChatGPT', via: 'cli', installed: true, version: '1.0', state: 'signed_out', plan: null, email: null, checkedAt: 1, canSignIn: true, loginId: null },
  ];
  await withDom(server, { hash: '#/chat', handler: world({ providers: [PROVIDERS[0]], status: [PROVIDER_STATUS[0]], cliProviders }).handler }, async (d) => {
    await openPicker(d);
    assert.ok(d.q('[data-rail-item="claude-cli"]'), 'signed-in subscription appears in rail');
    assert.equal(d.q('[data-rail-item="codex-cli"]'), null, 'signed-out subscription is omitted from rail');
    await d.click(d.q('[data-rail-item="claude-cli"]'));
    await d.settle(50);
    const row = d.q('[data-model-unavailable="provider-project-only:claude-cli"]');
    assert.ok(row, 'subscription without plainChat:true is shown disabled with reason');
    assert.match(row.textContent, /Coming to plain chats/);
  });
});

test('keyboard starring via ArrowRight/ArrowLeft and S/F shortcut, and UnavailableRows outside role=menu', async () => {
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d);
    const menu = d.q('[role="menu"]');
    assert.ok(menu, 'menu container exists');
    assert.equal(menu.querySelector('[role="note"]'), null, 'UnavailableRows (role=note) must not be nested inside role=menu');
    assert.ok(d.q('[data-model-unavailable-group] [role="note"]'), 'UnavailableRows still renders inside popover outside role=menu');

    const firstModelRow = d.q('[role="menuitemradio"][data-fav-id="Synth-Think-35B"]');
    assert.ok(firstModelRow, 'local model row exposes data-fav-id');
    firstModelRow.focus();
    await d.act(async () => {
      firstModelRow.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true }));
    });
    const starBtn = d.q('[data-star-toggle="Synth-Think-35B"]');
    assert.equal(d.w.document.activeElement, starBtn, 'ArrowRight moves focus to the star button');
    await d.act(async () => {
      starBtn.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true, cancelable: true }));
    });
    assert.equal(d.w.document.activeElement, firstModelRow, 'ArrowLeft returns focus to the model row');
    await d.act(async () => {
      firstModelRow.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 's', bubbles: true, cancelable: true }));
    });
    await d.settle(50);
    assert.equal(d.q('[data-star-toggle="Synth-Think-35B"]').getAttribute('data-starred'), 'true', 'S key stars focused model row');
    await d.act(async () => {
      firstModelRow.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'f', bubbles: true, cancelable: true }));
    });
    await d.settle(50);
    assert.equal(d.q('[data-star-toggle="Synth-Think-35B"]').getAttribute('data-starred'), 'false', 'F key unstars focused model row');
  });
});

test('mobile bottom sheet gives >=44px tap targets to chips, +, search, and visible stars', async () => {
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { mobile: true });
    const railBtns = d.qa('[data-provider-rail] button');
    assert.ok(railBtns.length >= 4, 'mobile rail buttons rendered');
    for (const btn of railBtns) {
      assert.equal(btn.getAttribute('data-tap'), null, 'mobile rail button does not opt out of 44px tap target');
      assert.match(btn.className, /(?:min-h-11|size-11)/, `mobile rail button has 44px sizing (${btn.className})`);
    }
    const star = d.q('[data-star-toggle="Synth-Think-35B"]');
    assert.ok(star, 'mobile star toggle rendered');
    assert.equal(star.getAttribute('data-tap'), null, 'mobile star does not opt out of 44px tap target');
    assert.match(star.className, /size-11/, 'mobile star is 44x44');
    assert.match(star.className, /opacity-100/, 'mobile star is always visible on touch');
    const search = d.q('[data-slot="drawer-content"] input[type="search"]');
    assert.match(search.className, /min-h-11/, 'mobile search input is at least 44px');
  });
});

test('project chat override mode: clicking cloud rail filters This chat instead of emptying it', async () => {
  const proj = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  const picks = [];
  await withDom(server, { hash: '#/chat/pc1', handler: world({ project: proj }).handler }, async (d) => {
    await openPicker(d, { project: proj, choice: null, onChoose: (c) => picks.push(c), onClear: () => {} });
    const alphaRail = d.q('[data-rail-item="prov-alpha"]');
    assert.ok(alphaRail, 'cloud provider appears in override rail');
    await d.click(alphaRail);
    await d.settle(50);
    assert.equal(d.q('[role="status"]'), null, 'clicking cloud provider in override mode must not empty This chat');
    const cloudRow = d.q('[data-model-cloud-row="provider:prov-alpha/alpha-think"]');
    assert.ok(cloudRow, 'cloud provider model appears in This chat rows');
    await d.click(cloudRow);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'provider:prov-alpha/alpha-think' });
  });
});

test('project home flat rail filters without mutating config and saves provider+model on pick', async () => {
  const projCloud = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'alpha-think', provider: 'prov-alpha', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  const w = world({ project: projCloud });
  await withDom(server, { hash: '#/projects/p1', handler: w.handler }, async (d) => {
    await openPicker(d, { project: projCloud, onChoose: null });
    await d.click(d.q('[data-rail-item="prov-alpha"]'));
    await d.settle(50);
    assert.equal(d.q('[data-rail-item="prov-alpha"]').getAttribute('aria-pressed'), 'true', 'clicked rail item is active filter');
    assert.equal(w.puts.length, 0, 'browsing rail does not prematurely save');
    await d.click(d.q('[data-rail-item="local"]'));
    await d.settle(50);
    assert.equal(w.puts.length, 0, 'filtering to Local does not save until a model is picked');
    const localBtn = d.qa('[data-model-row]').find((b) => b.textContent.includes('Synth-Think-35B'));
    await d.click(localBtn);
    await d.settle(100);
    assert.equal(w.puts.length, 1, 'picking a local model switches provider back to local and sets model');
    assert.deepEqual(w.puts[0], { provider: 'default', routing: 'manual', model: 'Synth-Think-35B' });
  });
});

test('project thinking level uses project.reasoningEffort ?? default instead of global effort', async () => {
  const projUnset = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  const w = world({ project: projUnset, reasoning: { default: 'high', effort: 'high', mode: 'real', admin: true } });
  await withDom(server, { hash: '#/projects/p1', handler: w.handler }, async (d) => {
    await openPicker(d, { project: projUnset, onChoose: null });
    assert.equal(d.q('[data-effort-option="default"]').getAttribute('aria-pressed'), 'true', 'unset project shows Auto even when global effort is high');
    assert.equal(d.q('[data-effort-option="high"]').getAttribute('aria-pressed'), 'false', 'global high effort does not override unset project Auto');
  });
});

test('flat picker: project chat uses single scope toggle (no stacked sections), Alt+1..5 match single list', async () => {
  const proj = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  const picks = [];
  const w = world({ project: proj });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await openPicker(d, { project: proj, choice: null, onChoose: (c) => picks.push(c), onClear: () => {} });
    assert.equal(d.qa('[data-slot="popover-content"] section').length, 0, 'no stacked duplicate sections');
    assert.equal(d.q('select[aria-label="Where the model runs"]'), null, 'no nested Where the model runs select');
    assert.ok(d.q('[data-picker-scope] [data-scope="chat"]'), 'This chat scope toggle present');
    assert.ok(d.q('[data-picker-scope] [data-scope="project"]'), 'Set as project default scope toggle present');
    const hints = d.qa('[data-shortcut-hint]').map((el) => el.textContent.trim());
    assert.deepEqual(hints, ['Alt+1', 'Alt+2', 'Alt+3', 'Alt+4', 'Alt+5'], 'single flat list gets Alt+1..5 hints');
    const cloudHint = d.q('[data-model-cloud-row="provider:prov-alpha/alpha-think"] [data-shortcut-hint]');
    assert.equal(cloudHint?.textContent.trim(), 'Alt+3', 'cloud row gets Alt+3 hint');
    const grid = d.q('.model-picker-grid');
    await d.act(async () => {
      grid.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: '3', code: 'Digit3', altKey: true, bubbles: true, cancelable: true }));
    });
    await d.settle(50);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'provider:prov-alpha/alpha-think' });
    assert.equal(w.puts.length, 0, 'Alt+3 in This chat scope does not mutate project config');
  });
});

test('MED-2: role=menu contains valid ARIA children (StarToggle is menuitemcheckbox with aria-checked, notes/wrappers are role=none)', async () => {
  const subProviders = [
    ...PROVIDERS,
    { id: 'claude-cli', label: 'Claude', kind: 'claude-cli', enabled: true, plainChat: true },
  ];
  await withDom(server, { hash: '#/chat', handler: world({ providers: subProviders }).handler }, async (d) => {
    await openPicker(d);
    const menu = d.q('[role="menu"]');
    assert.ok(menu, 'menu exists');
    const stars = [...menu.querySelectorAll('[data-star-toggle]')];
    assert.ok(stars.length >= 3, 'star toggles rendered inside menu');
    for (const s of stars) {
      assert.equal(s.getAttribute('role'), 'menuitemcheckbox', 'StarToggle inside menu uses role=menuitemcheckbox');
      assert.ok(s.getAttribute('aria-checked') === 'true' || s.getAttribute('aria-checked') === 'false', 'StarToggle uses aria-checked');
      assert.equal(s.getAttribute('aria-pressed'), null, 'StarToggle inside menu omits aria-pressed');
    }
    const cloudNote = menu.querySelector('[data-cloud-note]');
    const cliNote = menu.querySelector('[data-cli-note="claude"]');
    assert.equal(cloudNote?.getAttribute('role'), 'none', 'cloud note uses role=none inside menu group');
    assert.ok(cliNote, 'CLI fresh-turn note renders inside subscription row');
    // Every direct child of role="menu" must be role=none, role=group, or a valid menuitem* role
    for (const child of [...menu.children]) {
      const r = child.getAttribute('role');
      assert.ok(['none', 'presentation', 'group', 'menuitem', 'menuitemradio', 'menuitemcheckbox'].includes(r), `direct menu child has valid role (got ${r})`);
    }
  });
});

test('LOW-1, LOW-2, LOW-3, LOW-4, LOW-5: override effort source/scope, noevia-engine local id, project-home CLI hiding, search ArrowDown/Enter, Use-project group guard', async () => {
  // LOW-2: local provider identified by driver="noevia-engine" (not isDefault/managed)
  const engineProviders = [
    { id: 'local-eng', label: 'Local engine', driver: 'noevia-engine', enabled: true },
    { id: 'prov-alpha', label: 'Alpha Cloud', driver: 'cloud', enabled: true },
  ];
  const projCloud = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'alpha-think', provider: 'prov-alpha', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  const cli = [{ cli: 'agy', title: 'Gemini', via: 'cli', installed: true, version: '1.0', state: 'signed_in', plan: 'Ultra', email: null, checkedAt: 1, canSignIn: false, loginId: null }];
  const wEngine = world({ project: projCloud, providers: engineProviders, cliProviders: cli });
  await withDom(server, { hash: '#/projects/p1', handler: wEngine.handler }, async (d) => {
    await openPicker(d, { project: projCloud, onChoose: null });
    // LOW-3: CLI with no row in providers is omitted on project home
    assert.equal(d.q('[data-rail-item="agy-cli"]'), null, 'CLI without provider row is hidden on project home');
    const { modelSource } = await d.ssr('/src/v2/lib/model-pick.ts');
    assert.equal(modelSource({ id: 'local-eng', label: 'Local engine', driver: 'noevia-engine' }), 'local', 'r3 LOW-2: modelSource treats driver=noevia-engine as local');
    await d.click(d.q('[data-rail-item="local"]'));
    await d.settle(50);
    await d.click(d.qa('[data-model-row]').find((b) => b.textContent.includes('Synth-Think-35B')));
    await d.settle(100);
    assert.equal(wEngine.puts.at(-1)?.provider, 'local-eng', 'Picking a local model saves driver=noevia-engine provider id');
  });

  // LOW-4: ArrowDown & Enter from search work on project home plain buttons
  const projLocal = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  const wHome = world({ project: projLocal });
  await withDom(server, { hash: '#/projects/p1', handler: wHome.handler }, async (d) => {
    await openPicker(d, { project: projLocal, onChoose: null });
    const search = d.q('[data-slot="popover-content"] input[type="search"]');
    await d.setValue(search, 'Synth-Plain-8B');
    await d.settle(50);
    await d.act(async () => {
      search.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }));
    });
    assert.ok(d.w.document.activeElement?.hasAttribute('data-model-row'), 'ArrowDown from search focuses project-home model row');
    await d.act(async () => {
      search.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    await d.settle(100);
    assert.equal(wHome.puts.at(-1)?.model, 'Synth-Plain-8B', 'Enter from search selects project-home model row');
  });

  // LOW-1 & LOW-5: override on a CLI project choosing a local reasoning model shows effort + project scope, and Use project is wrapped in data-model-row-group
  const cliProviders = [
    ...PROVIDERS,
    { id: 'claude-cli', label: 'Claude', kind: 'claude-cli', enabled: true },
  ];
  const projCli = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'claude-cli', provider: 'claude-cli', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  await withDom(server, { hash: '#/chat/pc1', handler: world({ project: projCli, providers: cliProviders }).handler }, async (d) => {
    await openPicker(d, { project: projCli, choice: { routing: 'manual', model: 'Synth-Think-35B' }, onChoose: () => {}, onClear: () => {} });
    const effortCol = d.q('[data-effort-column]');
    assert.ok(effortCol, 'effort column shows when overriding a CLI project with a local reasoning model');
    assert.match(effortCol.textContent, /Kitchen/, 'effort header reflects project scope');
    assert.match(effortCol.textContent, /Project default/, 'effort caption reflects project scope');
    const useProj = d.q('[role="menuitem"]');
    assert.ok(useProj?.closest('[data-model-row-group]'), 'Use project button is wrapped in data-model-row-group');
  });
});

test('#4074 final API shape: chatSource & pickable send {source, model, effort} omitting routing, and Auto clears source+model', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/chat-model-choice.ts');
  const claudePick = m.sourceChoice('cli:claude-cli', 'claude-cli');
  assert.deepEqual(m.requestFields(claudePick), { source: 'cli:claude-cli', model: 'claude-cli' }, 'non-local source omits routing on POST /api/chat');
  assert.deepEqual(m.metaFields(claudePick, undefined), { source: 'cli:claude-cli', model: 'claude-cli' }, 'saved chat echoes source + model');
  assert.deepEqual(m.choiceOf({ source: 'cli:claude-cli', model: 'claude-cli' }), { routing: 'manual', source: 'cli:claude-cli', model: 'claude-cli' });
  assert.deepEqual(m.metaFields(m.AUTO_CHOICE, { source: 'cli:claude-cli', model: 'claude-cli' }), { routing: 'auto', model: null, source: null }, 'Auto clears prior source and model');
  assert.deepEqual(m.metaFields(m.modelChoice('Synth-Think-35B'), { source: 'cli:claude-cli', model: 'claude-cli' }), { routing: 'manual', model: 'Synth-Think-35B', source: null }, 'switching back to local clears prior source');
  assert.deepEqual(m.requestFields(m.sourceChoice('provider:prov-alpha', 'alpha-think', 'high')), { source: 'provider:prov-alpha', model: 'alpha-think', effort: 'high' });

  // End-to-end picker: Claude subscription with chatSource is pickable in 2 clicks from composer (Click 1 open chip, Click 2 click Claude directly!)
  const providers4074 = [
    { id: 'default', label: 'Local engine', driver: 'noevia-engine', enabled: true, isDefault: true, managed: true },
    { id: 'claude-cli', label: 'Claude', kind: 'claude-cli', enabled: true, chatSource: 'cli:claude-cli' },
    { id: 'codex-cli', label: 'ChatGPT', kind: 'codex-cli', enabled: true, chatSource: 'cli:codex-cli' },
    { id: 'prov-alpha', label: 'Alpha Cloud', driver: 'cloud', enabled: true, chatSource: 'provider:prov-alpha' },
  ];
  const status4074 = [
    { id: 'default', status: 'ready', checkedAt: 1, models: [] },
    { id: 'prov-alpha', status: 'ready', checkedAt: 1, chatSource: 'provider:prov-alpha', models: [{ id: 'alpha-live', kind: 'chat', pickable: true }, { id: 'alpha-off', kind: 'chat', pickable: false }] },
  ];
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world({ providers: providers4074, status: status4074 }).handler }, async (d) => {
    await openPicker(d, { onChoose: (c) => picks.push(c) });
    const claudeRow = d.q('[data-subscription-row="claude-cli"]');
    assert.ok(claudeRow, 'Claude subscription is immediately visible without rail hunting');
    assert.match(claudeRow.textContent, /Claude/);
    assert.ok(d.q('[data-model-cloud-row="provider:prov-alpha/alpha-live"]'), 'pickable:true model is selectable');
    assert.equal(d.q('[data-model-cloud-row="provider:prov-alpha/alpha-off"]'), null, 'pickable:false model is not selectable');
    assert.ok(d.q('[data-model-unavailable="provider-plain-off:prov-alpha/alpha-off"]'), 'pickable:false model shows unavailable with reason');
    await d.click(claudeRow);
    assert.deepEqual(picks.at(-1), { routing: 'manual', source: 'cli:claude-cli', model: 'claude-cli' });
  });
});

test('r3 LOW-3: search Enter in project chat selects matched model directly with no stacked fallback', async () => {
  const proj = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  const picks = [];
  const w = world({ project: proj });
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    await openPicker(d, { project: proj, choice: null, onChoose: (c) => picks.push(c), onClear: () => {} });
    const search = d.q('[data-slot="popover-content"] input[type="search"]');
    await d.setValue(search, 'Synth-Plain-8B');
    await d.settle(50);
    await d.act(async () => {
      search.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    await d.settle(50);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'Synth-Plain-8B' }, 'Enter selects matched model for This chat');
    assert.equal(w.puts.length, 0, 'Enter never falls through to project config save');
  });
});

test('copy audit: zero chat.model.provider or "Where the model runs" references remain in src/, and ai.cli.useInProject updated in all 9 locales', () => {
  const srcRoot = path.join(__dirname, '../../src');
  function walk(dir) {
    let out = [];
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, e.name);
      if (e.isDirectory()) out = out.concat(walk(full));
      else if (/\.(ts|tsx|css)$/.test(e.name)) out.push(full);
    }
    return out;
  }
  for (const file of walk(srcRoot)) {
    const text = fs.readFileSync(file, 'utf8');
    assert.doesNotMatch(text, /chat\.model\.provider|Where the model runs|\bProviderChoice\b/, `${path.relative(srcRoot, file)} must not reference retired provider dropdown`);
  }
  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  const enText = fs.readFileSync(path.join(srcRoot, 'v2/i18n/engine/en-GB.ts'), 'utf8').match(/"ai\.cli\.useInProject": "([^"]+)"/)?.[1];
  assert.equal(enText, "You're signed in. Pick {account} from the model button in any chat.");
  for (const loc of locales) {
    const body = fs.readFileSync(path.join(srcRoot, `v2/i18n/engine/${loc}.ts`), 'utf8');
    const val = body.match(/"ai\.cli\.useInProject": "([^"]+)"/)?.[1];
    assert.ok(val && val.includes('{account}') && !val.includes('{where}'), `engine/${loc}.ts ai.cli.useInProject updated without {where}`);
    if (loc !== 'en-GB') assert.notEqual(val, enText, `engine/${loc}.ts ai.cli.useInProject is translated`);
  }
});
