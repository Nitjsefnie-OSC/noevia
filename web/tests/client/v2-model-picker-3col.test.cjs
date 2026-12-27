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
    if (p === '/api/reasoning-settings') {
      // As the server says it: "off" at Auto, whatever the model can do.
      const said = over.reasoning ?? { default: 'low', effort: 'low', mode: 'real', admin: over.admin ?? true };
      return { ...said, mode: said.effort === 'default' ? 'off' : said.mode };
    }
    if (/^\/api\/projects\/[^/]+\/config$/.test(p) && method === 'POST') { puts.push(body); return { ok: true }; }
    if (p === '/api/machines') return { machines: [] };
    if (p === '/api/cli-providers') return { providers: over.cliProviders ?? [] };
    return method === 'GET' ? undefined : { ok: true };
  };
  return { handler, puts };
}

async function openPicker(d, { project = null, choice = null, onChoose = () => {}, onClear, pane = true, mobile = false, userId = null, role = 'admin' } = {}) {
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
    : (onChoose ? { chatModel: { choice, onChoose } } : {});
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const rawInner = d.React.createElement(ModelPicker, props);
  const inner = userId
    ? d.React.createElement(
        SessionContext.Provider,
        {
          value: {
            user: { id: userId, username: userId, displayName: userId, role, diaryEnabled: false },
            logout: async () => {},
            setDiaryEnabled: () => {},
          },
        },
        rawInner,
      )
    : rawInner;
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

/** The thinking slider: where it stands, what may be chosen, and a choice with the keyboard. */
const LEVELS = ['default', 'low', 'high'];
const levelNow = (slider) => LEVELS[Number(slider.getAttribute('aria-valuenow'))];
const mayPick = (slider, id) => slider.getAttribute('aria-disabled') === null && !slider.querySelector(`[data-step="${id}"]`).hasAttribute('data-barred');
async function pickLevel(d, id) {
  const press = (key) => d.act(async () => { d.q('[data-step-slider]').dispatchEvent(new d.w.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); });
  await press('Home');
  for (let i = 0; i < LEVELS.length && levelNow(d.q('[data-step-slider]')) !== id; i += 1) await press('ArrowRight');
  await d.settle(550);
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

    // Clicking Add closes the picker and navigates directly to the Add a model service form
    assert.equal(d.q('[data-rail-add]'), null, 'one Add per size: the wide picker names it in the footer, so its rail has no second, unnamed +');
    await d.click(d.q('[data-picker-add-service]'));
    await d.settle(150);
    assert.equal(d.q('[data-slot="popover-content"]'), null, 'Add closes the popover');
    assert.equal(d.w.location.hash, '#/engine/add-service', 'Add opens Add a model service directly');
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
    await d.act(async () => {
      grid.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: '2', code: 'Digit2', metaKey: true, bubbles: true, cancelable: true }));
    });
    assert.equal(picks2.length, 0, 'Meta+2 does not hijack browser tab shortcut');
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
    assert.equal(levelNow(col.querySelector('[data-step-slider]')), 'high');
    assert.deepEqual([...col.querySelectorAll('[data-step]')].map((e) => e.dataset.step).sort(), [...LEVELS].sort(), 'a dot for each level, Auto first');
    assert.ok(col.querySelector('.step-apart'), 'and apart: it is no amount between Low and High');
    assert.ok(col.querySelector('[data-step="default"] svg') && !col.querySelector('[data-step="low"] svg'), 'with the sign of the Auto row, the others are dots');
    assert.match(col.querySelector('[data-effort-level]').textContent, /High/, 'the level in words beside the slider');
    await pickLevel(d, 'low');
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

test('no helper prose and non-admin effort lock (#4093 parity)', async () => {
  await withDom(server, { hash: '#/chat', handler: world({ admin: false }).handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' } });
    const pop = d.q('[data-slot="popover-content"]');
    assert.doesNotMatch(pop.textContent, /This choice applies to this chat only\./, 'no per-chat helper prose');
    assert.doesNotMatch(pop.textContent, /Default effort\. Changing it affects every chat\./, 'no effort helper prose');
    // #4202: members get per-chat Thinking level in plain chat (capped by maxEffort, default high)
    assert.ok(pop.querySelector('[data-this-chat-effort-tag]'), 'member plain chat shows This chat effort tag');
    assert.doesNotMatch(pop.textContent, /Only an administrator can change the default effort\./);
    const slider = pop.querySelector('[data-step-slider]');
    assert.ok(LEVELS.every((id) => mayPick(slider, id)), 'effort options enabled for member in plain chat when uncapped');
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

test('mobile bottom sheet uses vertical left icon rail, docked Options card, and bottom Find a model search pill', async () => {
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' }, mobile: true });
    const sheet = d.q('[data-slot="drawer-content"][data-model-picker="mobile"]');
    assert.ok(sheet, 'mobile bottom sheet renders');
    assert.equal(sheet.querySelector('[data-provider-rail] [data-rail-item="all"]'), null, 'no horizontal All pill on mobile');
    assert.ok(sheet.querySelector('[data-provider-rail] [data-rail-item="favorites"]'), 'Favourites icon on vertical mobile rail');
    assert.ok(sheet.querySelector('[data-provider-rail] [data-rail-item="local"]'), 'Local icon on vertical mobile rail');
    assert.ok(sheet.querySelector('[data-provider-rail] [data-rail-add]'), '+ icon on vertical mobile rail');
    assert.equal(sheet.querySelector('[data-picker-add-service]'), null, 'and no second Add under the options');
    const search = sheet.querySelector('input[type="search"]');
    assert.ok(search, 'bottom search pill on mobile');
    assert.equal(search.getAttribute('placeholder'), 'Find a model', 'mobile search pill says Find a model');
    const opts = sheet.querySelector('[data-mobile-options]');
    assert.ok(opts, 'docked Options card renders on mobile');
    assert.equal(opts.querySelector('[data-mobile-scope-trigger]'), null, 'project scope switch omitted outside project chats');
    const effTrigger = opts.querySelector('[data-mobile-effort-trigger]');
    assert.ok(effTrigger, 'Thinking level trigger renders inside Options card');
    assert.equal(opts.querySelectorAll('[data-step]').length, 3, '3 effort options are immediately visible on mobile open (<=2 taps from composer)');
    await d.click(effTrigger);
    await d.settle(50);
    assert.equal(opts.querySelectorAll('[data-step]').length, 0, 'tapping Thinking level collapses options');
    await d.click(effTrigger);
    await d.settle(50);
    assert.equal(opts.querySelectorAll('[data-step]').length, 3, 'tapping Thinking level again re-opens 3 effort options');
    const items = [...sheet.querySelectorAll('[role="menuitemradio"]')];
    assert.ok(items.length >= 4 && items.every((r) => /min-h-11/.test(r.className)), '44px touch targets on mobile rows');
  });
});

test('the phone sheet has a visible way out: Close shuts it and changes nothing', async () => {
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' }, mobile: true });
    const close = d.q('[data-model-picker="mobile"] [data-picker-close]');
    assert.equal(close?.getAttribute('aria-label'), 'Close');
    const before = d.requests.filter((r) => r.method !== 'GET').length;
    await d.click(close);
    await d.waitFor(() => { const s = d.q('[data-model-picker="mobile"]'); return !s || s.getAttribute('data-state') === 'closed'; }, { what: 'the sheet closed' });
    assert.equal(d.requests.filter((r) => r.method !== 'GET').length, before, 'nothing was chosen or saved');
  });
});

test('the short Add keeps its word in the name a screen reader says, in every language', async () => {
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    const { addName } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    assert.equal(addName('Add', 'Add a model service'), 'Add a model service');
    assert.equal(addName('Neu', 'Modelldienst hinzufügen'), 'Neu: Modelldienst hinzufügen');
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
    'chat.model.railAddShort',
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
    'chat.model.freshShort',
    'chat.model.freshNote',
    'chat.model.freshMore',
    'chat.model.knowsShort',
    'chat.model.knowsNote',
    'chat.model.knowsMore',
    'chat.model.accountsNever',
    'chat.model.scopeAria',
    'chat.model.scopeProjectDefault',
    'chat.model.subscriptions',
    'chat.model.signInRow',
    'chat.model.signInAction',
    'chat.model.signInOr',
    'chat.model.showProviderModels',
    'chat.model.findPlaceholder',
    'chat.model.defaultBadge',
    'chat.model.options',
    'chat.model.scope',
    'chat.model.allModels',
  ];
  const RETIRED = /\b(?:Settings\s*[›>]\s*(?:Features|Security|Devices|Integrations)|under Integrations)\b/i;
  for (const loc of locales) {
    const src = fs.readFileSync(path.join(root, `src/v2/i18n/chat/${loc}.ts`), 'utf8');
    for (const k of keys) {
      const m = new RegExp(`"${k.replace(/\./g, '\\.')}":\\s*"([^"]+)"`).exec(src);
      assert.ok(m && m[1].trim(), `${loc}: missing ${k}`);
      assert.equal(RETIRED.test(m[1]), false, `${loc} ${k} must not name retired settings paths`);
      if (k === 'chat.model.signInRow') assert.match(m[1], /\{names\}/, `${loc} chat.model.signInRow keeps {names} placeholder`);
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
    for (const id of ['favorites', 'api-key-1', 'custom-ep-1', 'custom-ep-ready', 'chatgpt-acct', 'claude-cli', 'codex-cli', 'gemini-cli', 'local']) {
      assert.ok(rail.includes(id), `rail includes ${id} (got ${rail.join(',')})`);
    }
    // Ready API-key model & plainChat:true custom endpoint are selectable directly in plain chat
    assert.ok(d.q('[data-model-cloud-row="provider:api-key-1/api-live"]'), 'ready API-key model is selectable');
    const customReadyRow = d.q('[data-model-cloud-row="provider:custom-ep-ready/ready-70b"]');
    assert.ok(customReadyRow, 'custom endpoint with plainChat:true is selectable with no UI change');
    // Gated models & subscriptions without plainChat:true show disabled with "Only as a project's own model"
    for (const uid of ['provider-plain-off:api-key-1/api-gated', 'provider-project-only:custom-ep-1', 'provider-project-only:chatgpt-acct', 'signin-none:claude-cli', 'signin-none:codex-cli', 'signin-none:gemini-cli']) {
      const el = d.q(`[data-model-unavailable="${uid}"]`);
      assert.ok(el, `disabled row present for ${uid}`);
      assert.equal(el.getAttribute('role'), 'note');
      assert.equal(el.getAttribute('aria-disabled'), null, 'role=note must not carry aria-disabled');
      assert.match(el.textContent, uid.startsWith('signin-none') ? /no models in chats yet/ : /Only as a project's own model/);
    }
    await d.click(customReadyRow);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'provider:custom-ep-ready/ready-70b' });
  });
});

test('signed-in CLI subscriptions from /api/cli-providers but not listed by the server say "no models in chats yet"', async () => {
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
    const row = d.q('[data-model-unavailable="signin-none:claude-cli"]');
    assert.ok(row, 'an account the server does not list is shown disabled with what is known');
    assert.match(row.textContent, /Signed in, no models in chats yet\./);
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
    assert.equal(levelNow(d.q('[data-step-slider]')), 'default', 'unset project shows Auto even when global effort is high');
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
    assert.equal(effortCol.querySelector('[data-effort-level]').textContent, 'Auto', 'the heading says the level, not a cut model name (2-2)');
    assert.ok(LEVELS.every((id) => mayPick(effortCol.querySelector('[data-step-slider]'), id)), 'effort options active in project chat');
    const useProj = d.q('[role="menuitem"]');
    assert.ok(useProj?.closest('[data-model-row-group]'), 'Use project button is wrapped in data-model-row-group');
  });
});

test('#4074 final API shape: chatSource & pickable send {source, model, effort} omitting routing, and Auto clears source+model', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/chat-model-choice.ts');
  const claudePick = m.sourceChoice('cli:claude-cli', 'claude-cli');
  assert.deepEqual(m.requestFields(claudePick), { source: 'cli:claude-cli', model: 'claude-cli' }, 'non-local source omits routing on POST /api/chat');
  assert.deepEqual(m.metaFields(claudePick, undefined), { routing: 'manual', source: 'cli:claude-cli', model: 'claude-cli' }, 'saved chat sends routing:manual with source + model');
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
    { id: 'prov-unpickable', label: 'No Source', driver: 'cloud', enabled: true },
  ];
  const status4074 = [
    { id: 'default', status: 'ready', checkedAt: 1, models: [] },
    { id: 'prov-alpha', status: 'ready', checkedAt: 1, chatSource: 'provider:prov-alpha', models: [{ id: 'alpha-live', kind: 'chat', pickable: true }, { id: 'alpha-off', kind: 'chat' }] },
    { id: 'prov-unpickable', status: 'ready', checkedAt: 1, models: [{ id: 'hidden-legacy', kind: 'chat' }] },
  ];
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world({ providers: providers4074, status: status4074 }).handler }, async (d) => {
    await openPicker(d, { onChoose: (c) => picks.push(c) });
    const claudeRow = d.q('[data-subscription-row="claude-cli"]');
    assert.ok(claudeRow, 'Claude subscription is immediately visible without rail hunting');
    assert.match(claudeRow.textContent, /Claude/);
    assert.ok(d.q('[data-model-cloud-row="provider:prov-alpha/alpha-live"]'), 'pickable:true model is selectable');
    assert.equal(d.q('[data-model-cloud-row="provider:prov-alpha/alpha-off"]'), null, 'model with omitted pickable on #4074 server is not selectable');
    assert.ok(d.q('[data-model-unavailable="provider-plain-off:prov-alpha/alpha-off"]'), 'model with omitted pickable shows unavailable with reason');
    assert.equal(d.q('[data-model-cloud-row="provider:prov-unpickable/hidden-legacy"]'), null, 'row missing chatSource on #4074 server does not fall back to legacy id');
    assert.ok(d.q('[data-model-unavailable="provider-plain-off:prov-unpickable/hidden-legacy"]'), 'row missing chatSource on #4074 server shows unavailable with reason');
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
  assert.equal(enText, "You're signed in. Open a project and pick {account} from the model button.");
  for (const loc of locales) {
    const body = fs.readFileSync(path.join(srcRoot, `v2/i18n/engine/${loc}.ts`), 'utf8');
    const val = body.match(/"ai\.cli\.useInProject": "([^"]+)"/)?.[1];
    assert.ok(val && val.includes('{account}') && !val.includes('{where}'), `engine/${loc}.ts ai.cli.useInProject updated without {where}`);
    if (loc !== 'en-GB') assert.notEqual(val, enText, `engine/${loc}.ts ai.cli.useInProject is translated`);
  }
});


test('T2 HIGH-3: generic *-cli seam supports gemini-cli across rail, plain chat, project default, effort hide, and chip', async () => {
  const mp = await server.ssrLoadModule('/src/v2/lib/model-pick.ts');
  const cm = await server.ssrLoadModule('/src/v2/lib/cloud-models.ts');
  const st = await server.ssrLoadModule('/src/v2/lib/model-picker-state.ts');
  const gemRow = { id: 'gemini-cli', kind: 'gemini-cli', label: 'Gemini (your subscription)', enabled: true, chatSource: 'cli:gemini-cli' };
  assert.equal(mp.modelSource(gemRow), 'cli');
  assert.equal(mp.isCliSource(mp.modelSource(gemRow)), true);
  assert.equal(mp.cliName('gemini-cli'), 'Gemini');
  assert.equal(st.isSubscriptionProviderRow(gemRow), true);
  assert.deepEqual(mp.providerPatch([gemRow], 'gemini-cli', 'local'), { provider: 'gemini-cli', routing: 'manual', model: 'gemini-cli' });
  assert.equal(cm.cloudChipName('gemini-cli', 'cli:gemini-cli'), 'Gemini');

  const providers = [
    { id: 'default', label: 'Local', driver: 'noevia-engine', isDefault: true, managed: true, enabled: true },
    gemRow,
  ];
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world({ providers }).handler }, async (d) => {
    await openPicker(d, { onChoose: (c) => picks.push(c) });
    const row = d.q('[data-subscription-row="gemini-cli"]');
    assert.ok(row, 'gemini-cli appears in subscription list');
    assert.match(row.textContent, /Gemini/);
    assert.match(row.textContent, /Starts fresh with every message/);
    await d.click(row);
    assert.deepEqual(picks.at(-1), { routing: 'manual', source: 'cli:gemini-cli', model: 'gemini-cli' });
  });

  // Project home on gemini-cli: onChoose:null enters real project home (no scope bar), clicking gemini-cli rail shows no HostedModel and no Thinking level
  const gemProj = { id: 'p-gem', name: 'GemProj', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'gemini-cli', provider: 'gemini-cli', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  await withDom(server, { hash: '#/projects/p-gem', handler: world({ providers, project: gemProj }).handler }, async (d) => {
    await openPicker(d, { project: gemProj, onChoose: null });
    assert.equal(d.q('[data-picker-scope]'), null, 'project home has no scope bar');
    const chip = d.q('button[aria-label^="Model "]');
    assert.match(chip.textContent, /Gemini/);
    await d.click(d.q('[data-rail-item="gemini-cli"]'));
    await d.settle(50);
    assert.equal(d.q('[data-slot="popover-content"] form input[placeholder="gpt-5.4"]'), null, 'no HostedModel input on gemini-cli');
    assert.equal(d.q('[data-effort-column]'), null, 'Thinking level hidden on gemini-cli');
  });
});

test('T2 HIGH-4: scope radiogroup uses roving tabIndex and arrow keys', async () => {
  const proj = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  await withDom(server, { hash: '#/chat/pc1', handler: world({ project: proj }).handler }, async (d) => {
    await openPicker(d, { project: proj, choice: null, onChoose: () => {}, onClear: () => {} });
    const group = d.q('[data-picker-scope] [role="radiogroup"]');
    const chatRadio = group.querySelector('[data-scope="chat"]');
    const projRadio = group.querySelector('[data-scope="project"]');
    assert.equal(chatRadio.getAttribute('tabindex'), '0');
    assert.equal(projRadio.getAttribute('tabindex'), '-1');
    chatRadio.focus();
    await d.act(async () => {
      group.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true }));
    });
    await d.settle(50);
    assert.equal(projRadio.getAttribute('aria-checked'), 'true');
    assert.equal(projRadio.getAttribute('tabindex'), '0');
    assert.equal(chatRadio.getAttribute('tabindex'), '-1');
    assert.equal(d.w.document.activeElement, projRadio, 'focus moves to project radio on ArrowRight');
    await d.act(async () => {
      group.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true, cancelable: true }));
    });
    await d.settle(50);
    assert.equal(chatRadio.getAttribute('aria-checked'), 'true');
    assert.equal(chatRadio.getAttribute('tabindex'), '0');
    assert.equal(d.w.document.activeElement, chatRadio, 'focus moves back to chat radio on ArrowLeft');
  });
});

test('T2 MED-5 & LOW-11: This chat scope isolates effort & context from project defaults, and project scope follows project model', async () => {
  const longModels = [
    ...LOCAL_MODELS,
    { name: 'Synth-Long-35B', sizeGB: 20, loaded: true, labels: [], capabilities: ['reasoning'], longVariant: 'Synth-Long-35B-256k' },
  ];
  const proj = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'Synth-Long-35B', provider: 'default', reasoningEffort: 'low', contextProfile: 'low', createdAt: 1, updatedAt: 1 };
  const w = world({ project: proj, models: longModels });
  const picks = [];
  await withDom(server, { hash: '#/chat/pc1', handler: w.handler }, async (d) => {
    // Chat overrides to non-reasoning Synth-Plain-8B while project uses reasoning Synth-Long-35B
    await openPicker(d, { project: proj, choice: { routing: 'manual', model: 'Synth-Plain-8B' }, onChoose: (c) => picks.push(c), onClear: () => {} });
    // In "This chat" scope: ContextChoice must be hidden, and effort hidden because override Synth-Plain-8B lacks reasoning
    assert.equal(d.q('[data-slot="popover-content"] [aria-label="How much it can remember"]'), null, 'ContextChoice hidden in This chat scope');
    assert.equal(d.q('[data-effort-column]'), null, 'effort hidden for non-reasoning override in This chat scope');
    // Switch to "Set as project default": effort column follows project model (Synth-Long-35B -> shown!) and ContextChoice appears
    await d.click(d.q('[data-scope="project"]'));
    await d.settle(50);
    assert.ok(d.q('[data-effort-column]'), 'LOW-11: project scope shows effort for reasoning project model despite non-reasoning override');
    assert.equal(levelNow(d.q('[data-step-slider]')), 'low');
    assert.ok(d.q('[data-slot="popover-content"] [aria-label="How much it can remember"]'), 'ContextChoice visible in project scope');
  });

  // In "This chat" scope on a reasoning model: picking effort writes per-chat effort via onChoose and NEVER calls saveProjectConfig
  const w2 = world({ project: proj, models: longModels });
  const picks2 = [];
  await withDom(server, { hash: '#/chat/pc1', handler: w2.handler }, async (d) => {
    await openPicker(d, { project: proj, choice: { routing: 'manual', model: 'Synth-Think-35B' }, onChoose: (c) => picks2.push(c), onClear: () => {} });
    await pickLevel(d, 'high');
    await d.settle(100);
    assert.equal(w2.puts.length, 0, 'MED-5: picking effort in This chat scope does not mutate project config');
    assert.deepEqual(picks2.at(-1), { routing: 'manual', model: 'Synth-Think-35B', effort: 'high' });
  });
});

test('T2 MED-6, MED-7, MED-8, LOW-12, LOW-14: disabled leak, ChatGPT plain chat, sameModel effort, loadProblemReason, composer chip', async () => {
  const st = await server.ssrLoadModule('/src/v2/lib/model-picker-state.ts');
  const cm = await server.ssrLoadModule('/src/v2/lib/cloud-models.ts');
  const mc = await server.ssrLoadModule('/src/v2/lib/chat-model-choice.ts');

  // MED-6: disabled CLI provider row must NOT leak back via cliProviders
  const disabledProvs = [
    { id: 'default', label: 'Local', driver: 'noevia-engine', isDefault: true, managed: true, enabled: true },
    { id: 'claude-cli', label: 'Claude', kind: 'claude-cli', enabled: false },
  ];
  const cliSignedIn = [{ cli: 'claude', title: 'Claude', state: 'signed_in' }];
  const rail = st.buildRailProviders({ localModels: LOCAL_MODELS, machineModels: [], providers: disabledProvs, providerStatus: [], cliProviders: cliSignedIn, cloud: [], includeCloud: true, localLabel: 'Local' });
  assert.equal(rail.some((r) => r.id === 'claude-cli'), false, 'disabled claude-cli does not leak from cliProviders into rail');
  const unavail = st.collectUnavailableModels({
    allInstalled: [{ name: 'Broken-1', failed: true, loadProblemReason: 'VRAM full', failedReason: 'fallback', error: 'err' }],
    providers: disabledProvs,
    providerStatus: [],
    cliProviders: cliSignedIn,
    includeCloud: true,
    localLabel: 'Local',
    labels: { failed: 'Failed', missing: 'Missing', notServable: 'Not servable', providerUnavailable: 'Unavailable', projectOnly: 'Project only' },
  });
  assert.equal(unavail.some((u) => u.providerId === 'claude-cli'), false, 'disabled claude-cli does not leak from cliProviders into unavailable');
  // LOW-12: loadProblemReason wins over failedReason and error
  assert.equal(unavail.find((u) => u.id === 'Broken-1')?.reason, 'VRAM full');

  // MED-7: chatgpt-oauth does not synthesize wireModel: p.id in cloudGroups, and AccountModels renders in plain chat
  const gptProvs = [
    { id: 'default', label: 'Local', driver: 'noevia-engine', isDefault: true, managed: true, enabled: true },
    { id: 'gpt-acct', label: 'ChatGPT Account', kind: 'chatgpt-oauth', enabled: true, chatSource: 'provider:gpt-acct' },
  ];
  assert.equal(cm.cloudGroups(gptProvs, [], { projectDefault: false }).length, 0, 'chatgpt-oauth does not synthesize wireModel=p.id');
  const picksGpt = [];
  const baseW = world({ providers: gptProvs, status: [] });
  const gptHandler = (rel, method, body) => {
    if (rel.split('?')[0] === '/api/providers/chatgpt/models') return { models: ['o3-synth', 'gpt-5-synth'] };
    return baseW.handler(rel, method, body);
  };
  await withDom(server, { hash: '#/chat', handler: gptHandler }, async (d) => {
    await openPicker(d, { onChoose: (c) => picksGpt.push(c) });
    await d.click(d.q('[data-rail-item="gpt-acct"]'));
    await d.settle(200);
    const modelBtn = d.qa('[data-slot="popover-content"] button').find((b) => b.textContent.includes('o3-synth'));
    assert.ok(modelBtn, 'AccountModels renders in plain chat without project');
    await d.click(modelBtn);
    assert.deepEqual(picksGpt.at(-1), { routing: 'manual', source: 'provider:gpt-acct', model: 'o3-synth' });
  });

  // MED-8: sameModel compares effort
  assert.equal(mc.sameModel({ routing: 'manual', model: 'a', effort: 'low' }, { routing: 'manual', model: 'a', effort: 'high' }), false);
  assert.equal(mc.sameModel({ routing: 'manual', model: 'a', effort: 'high' }, { routing: 'manual', model: 'a', effort: 'high' }), true);

  // LOW-14: Composer chip detects legacy provider:claude-cli/... and prefers per-chat effort over project effort
  const projHigh = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'Synth-Think-35B', provider: 'default', reasoningEffort: 'high', createdAt: 1, updatedAt: 1 };
  await withDom(server, { hash: '#/chat/pc1', handler: world({ project: projHigh }).handler }, async (d) => {
    const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    await d.mount(d.React.createElement(ModelPicker, { project: projHigh, chatModel: { choice: { routing: 'manual', model: 'provider:claude-cli/claude-cli' }, onChoose: () => {} } }));
    await d.settle(50);
    const chipText = d.q('button[aria-label^="Model "]').textContent;
    assert.match(chipText, /Claude/, 'legacy provider:claude-cli/... renders Claude on chip');
    assert.doesNotMatch(chipText, /High/, 'legacy CLI override suppresses project effort on chip');
  });
  await withDom(server, { hash: '#/chat/pc1', handler: world({ project: projHigh }).handler }, async (d) => {
    const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    await d.mount(d.React.createElement(ModelPicker, { project: projHigh, chatModel: { choice: { routing: 'manual', model: 'Synth-Think-35B', effort: 'low' }, onChoose: () => {} } }));
    await d.settle(50);
    const chipText = d.q('button[aria-label^="Model "]').textContent;
    assert.match(chipText, /Low/, 'per-chat effort Low takes precedence over project effort High');
    assert.doesNotMatch(chipText, /High/);
  });
});

test('T2 MED-10: useProjectIsLocal allows non-local project when server has chatSource or when all external providers are off', async () => {
  const { useProjectIsLocal } = await server.ssrLoadModule('/src/v2/data/chat-model-choice.ts');
  const probe = async (providers, projectProvider) => {
    let val = null;
    await withDom(server, { hash: '#/chat', handler: world({ providers }).handler }, async (d) => {
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
      function Probe() {
        val = useProjectIsLocal({ provider: projectProvider });
        return d.React.createElement('span', null, String(val));
      }
      await d.mount(d.React.createElement(Probe));
      await d.settle(200);
    });
    return val;
  };
  // Missing project provider (!p) on a #4074 server still allows This chat
  assert.equal(await probe([
    { id: 'default', label: 'Local', isDefault: true, managed: true },
    { id: 'prov-alpha', label: 'Alpha', enabled: true, chatSource: 'provider:prov-alpha' },
  ], 'gone-provider'), true, '!p allowed when server advertises chatSource');
  // All external providers disabled -> This chat is NOT hidden
  assert.equal(await probe([
    { id: 'default', label: 'Local', isDefault: true, managed: true },
    { id: 'hosted1', label: 'Hosted', enabled: false },
  ], 'hosted1'), true, 'This chat stays available when all external providers are disabled');
});


test('T2 r3 H1, M3, L4: my-proxy-cli hosted provider, connected-only gpt1 pre-#4074 guard, no defaultModel fallthrough', async () => {
  const mp = await server.ssrLoadModule('/src/v2/lib/model-pick.ts');
  const cm = await server.ssrLoadModule('/src/v2/lib/cloud-models.ts');
  const st = await server.ssrLoadModule('/src/v2/lib/model-picker-state.ts');
  const { useProjectIsLocal } = await server.ssrLoadModule('/src/v2/data/chat-model-choice.ts');

  // H1: hosted provider whose id ends in -cli with chatSource provider:my-proxy-cli stays a normal hosted provider
  const proxyRow = {
    id: 'my-proxy-cli',
    label: 'My Proxy',
    driver: 'cloud',
    enabled: true,
    chatSource: 'provider:my-proxy-cli',
    capabilities: { reasoningEffortParam: true },
  };
  assert.equal(mp.isCliProviderRow(proxyRow), false, 'provider:my-proxy-cli is not a CLI subscription');
  assert.equal(mp.modelSource(proxyRow), 'hosted');
  assert.equal(st.isSubscriptionProviderRow(proxyRow), false);
  assert.equal(cm.cloudChipName('proxy-chat-cli', 'provider:my-proxy-cli'), 'proxy-chat-cli', 'cloudChipName does not rewrite non-CLI -cli model name');
  assert.equal(cm.cloudChipName('provider:my-proxy-cli/proxy-chat-cli'), 'proxy-chat-cli');
  assert.equal(cm.cloudChipName('provider:claude-cli/claude-cli'), 'Claude');
  assert.equal(cm.cloudChipName('provider:claude-cli/other-model'), 'other-model');

  const proxyProviders = [
    { id: 'default', label: 'Local', driver: 'noevia-engine', isDefault: true, managed: true, enabled: true },
    proxyRow,
  ];
  const proxyStatus = [
    { id: 'default', status: 'ready', checkedAt: 1, models: [] },
    { id: 'my-proxy-cli', status: 'ready', checkedAt: 1, chatSource: 'provider:my-proxy-cli', models: [{ id: 'proxy-chat-cli', kind: 'chat', pickable: true }] },
  ];
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world({ providers: proxyProviders, status: proxyStatus }).handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', source: 'provider:my-proxy-cli', model: 'proxy-chat-cli' }, onChoose: (c) => picks.push(c) });
    assert.equal(d.q('[data-subscription-row="my-proxy-cli"]'), null, 'my-proxy-cli is not rendered as a subscription row');
    const row = d.q('[data-model-cloud-row="provider:my-proxy-cli/proxy-chat-cli"]');
    assert.ok(row, 'my-proxy-cli lists its real chat model');
    assert.ok(d.q('[data-effort-column]'), 'Thinking level column shown for my-proxy-cli with reasoningEffortParam');
    const chip = d.q('button[aria-label^="Model "]');
    assert.match(chip.textContent, /proxy-chat-cli/, 'chip keeps raw model name for provider:my-proxy-cli');
    await d.click(row);
    assert.deepEqual(picks.at(-1), { routing: 'manual', source: 'provider:my-proxy-cli', model: 'proxy-chat-cli' });
  });

  // L4: do not fall through to defaultModel when s.models lists chat models that are all failed or unpickable
  const allUnpickableProviders = [
    { id: 'default', label: 'Local', isDefault: true, managed: true, enabled: true },
    { id: 'prov-listed', label: 'Listed', driver: 'cloud', enabled: true, defaultModel: 'should-not-appear', chatSource: 'provider:prov-listed' },
  ];
  const allUnpickableStatus = [
    { id: 'prov-listed', status: 'ready', checkedAt: 1, chatSource: 'provider:prov-listed', models: [{ id: 'm-failed', kind: 'chat', failed: true }, { id: 'm-off', kind: 'chat' }] },
  ];
  assert.equal(cm.cloudGroups(allUnpickableProviders, allUnpickableStatus, { projectDefault: false }).length, 0, 'L4: no defaultModel fallback when listed chat models are all failed/unpickable');
  const allFailedStatus = [
    { id: 'prov-listed', status: 'ready', checkedAt: 1, chatSource: 'provider:prov-listed', models: [{ id: 'm-failed', kind: 'chat', failed: true }] },
  ];
  assert.equal(cm.cloudGroups(allUnpickableProviders, allFailedStatus, { projectDefault: true }).length, 0, 'L4: no defaultModel fallback in projectDefault when all listed chat models failed');

  // M3: pre-#4074 server with ONLY default + connected gpt1 (no chatSource) hides This chat on gpt1 project
  const probe = async (providers, projectProvider) => {
    let val = null;
    await withDom(server, { hash: '#/chat', handler: world({ providers }).handler }, async (d) => {
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
      function Probe() {
        val = useProjectIsLocal({ provider: projectProvider });
        return d.React.createElement('span', null, String(val));
      }
      await d.mount(d.React.createElement(Probe));
      await d.settle(200);
    });
    return val;
  };
  assert.equal(await probe([
    { id: 'default', label: 'Local', isDefault: true, managed: true },
    { id: 'gpt1', label: 'ChatGPT', kind: 'chatgpt-oauth', enabled: true, connection: 'connected' },
  ], 'gpt1'), false, 'M3: connected gpt1 without chatSource keeps pre-#4074 R1 guard');
  assert.equal(await probe([
    { id: 'default', label: 'Local', isDefault: true, managed: true },
    { id: 'gpt1', label: 'ChatGPT', kind: 'chatgpt-oauth', enabled: true, connection: 'disconnected' },
  ], 'gpt1'), true, 'M3: disconnected gpt1 does not hide This chat');
});


test('#4137: unsigned subscriptions show compact sign-in row under Auto, open Providers, hide when all 3 signed in, and search filters machines & provider names', async () => {
  const st = await server.ssrLoadModule('/src/v2/lib/model-picker-state.ts');
  assert.deepEqual(st.unsignedSubscriptionIds({ providers: [], cliProviders: [] }), ['claude-cli', 'codex-cli', 'gemini-cli']);
  assert.deepEqual(st.unsignedSubscriptionIds({
    providers: [{ id: 'claude-cli', kind: 'claude-cli', label: 'Claude', enabled: true }],
    cliProviders: [{ cli: 'codex', state: 'signed_in' }, { cli: 'agy', state: 'signed_in' }],
  }), [], 'empty when all three are signed in');

  // 1. Fresh unsigned chat (even when readOnlyFree / perChatModel off): sign-in row visible, live, matches "claude"/"gemini"/"chatgpt", opens #/settings/providers
  const freshProviders = [{ id: 'default', label: 'Local engine', driver: 'noevia-engine', isDefault: true, managed: true, enabled: true }];
  await withDom(server, { hash: '#/chat', handler: world({ providers: freshProviders, status: [], cliProviders: [] }).handler }, async (d) => {
    await openPicker(d, { project: null, onChoose: null });
    const signInRow = d.q('[data-subscription-signin]');
    assert.ok(signInRow, 'compact sign-in row appears under Auto before sign-in');
    assert.equal(signInRow.disabled, false, 'sign-in row is clickable even on read-only free chat');
    assert.match(signInRow.textContent, /Use your Claude, ChatGPT or Gemini subscription/);
    assert.match(signInRow.textContent, /Sign in/);

    // Typing "claude", "gemini", "chatgpt" matches the sign-in row and NEVER shows "No models match"
    const search = d.q('[data-slot="popover-content"] input[type="search"]');
    for (const term of ['claude', 'gemini', 'chatgpt']) {
      await d.setValue(search, term);
      await d.settle(50);
      assert.ok(d.q('[data-subscription-signin]'), `searching "${term}" matches the sign-in row`);
      assert.equal(d.q('[data-slot="popover-content"] [role="status"]'), null, `searching "${term}" does not dead-end in No models match`);
    }

    // Clicking sign-in row navigates via settings route helper to Providers (#/settings/providers)
    await d.click(d.q('[data-subscription-signin]'));
    await d.settle(100);
    assert.equal(d.w.location.hash, '#/settings/providers', 'sign-in row opens Settings at Providers page');
  });

  // 2. When all three subscriptions are signed in, the sign-in row is hidden
  const allThreeProviders = [
    { id: 'default', label: 'Local engine', driver: 'noevia-engine', isDefault: true, managed: true, enabled: true },
    { id: 'claude-cli', kind: 'claude-cli', label: 'Claude (your subscription)', enabled: true, chatSource: 'cli:claude-cli' },
    { id: 'codex-cli', kind: 'codex-cli', label: 'ChatGPT via Codex (your subscription)', enabled: true, chatSource: 'cli:codex-cli' },
    { id: 'gemini-cli', kind: 'gemini-cli', label: 'Gemini (your subscription)', enabled: true, chatSource: 'cli:gemini-cli' },
  ];
  await withDom(server, { hash: '#/chat', handler: world({ providers: allThreeProviders, status: [] }).handler }, async (d) => {
    await openPicker(d, { onChoose: () => {} });
    assert.equal(d.q('[data-subscription-signin]'), null, 'sign-in row hides when all three subscriptions are signed in');
    // Searching "gemini" or "chatgpt" matches the signed-in provider rows
    const search = d.q('[data-slot="popover-content"] input[type="search"]');
    await d.setValue(search, 'gemini');
    await d.settle(50);
    assert.ok(d.q('[data-subscription-row="gemini-cli"]'), 'searching "gemini" matches Gemini subscription row');
    await d.setValue(search, 'chatgpt');
    await d.settle(50);
    assert.ok(d.q('[data-subscription-row="codex-cli"]'), 'searching "chatgpt" matches ChatGPT subscription row');
  });

  // 3. "On another machine" section respects search (project-default scope)
  const proj = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  const rolesWithRemote = {
    configured: false,
    roles: {},
    machineModels: [
      { model: 'Synthetic-70B-Remote', machine: { id: 'm2', name: 'Studio Box' } },
      { model: 'Synthetic-8B-Lab', machine: { id: 'm3', name: 'Lab Mini' } },
    ],
  };
  await withDom(server, { hash: '#/projects/p1', handler: world({ project: proj, providers: freshProviders, status: [], roles: rolesWithRemote }).handler }, async (d) => {
    await openPicker(d, { project: proj, onChoose: null });
    assert.equal(d.qa('[data-machine-model]').length, 2, 'both remote machine models shown initially');
    const search = d.q('[data-slot="popover-content"] input[type="search"]');
    await d.setValue(search, 'claude');
    await d.settle(50);
    assert.equal(d.q('[data-machine-model]'), null, '"On another machine" is filtered out when searching "claude"');
    assert.ok(d.q('[data-subscription-signin]'), 'sign-in row stays matched when searching "claude"');
    await d.setValue(search, 'Studio Box');
    await d.settle(50);
    const matched = d.qa('[data-machine-model]');
    assert.equal(matched.length, 1, 'searching remote machine name filters to only the matching machine row');
    assert.match(matched[0].textContent || '', /Synthetic-70B-Remote/, 'matching remote model stays visible');
  });

  // 4. All 9 engine locales carry both ai.cli.useInProject (project route) and ai.cli.useInAnyChat (#4133 route)
  const root = path.join(__dirname, '..', '..');
  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  for (const loc of locales) {
    const src = fs.readFileSync(path.join(root, `src/v2/i18n/engine/${loc}.ts`), 'utf8');
    for (const k of ['ai.cli.useInProject', 'ai.cli.useInAnyChat']) {
      const m = new RegExp(`"${k.replace(/\./g, '\\.')}":\\s*"([^"]+)"`).exec(src);
      assert.ok(m && m[1].includes('{account}'), `engine/${loc}.ts missing ${k} with {account}`);
    }
  }
});


test('T3 picker: duplicate Gemini bug fixed (providers gemini-cli + cliProviders agy -> one entry) and disabled subscriptions omitted from sign-in row', async () => {
  const { buildRailProviders, collectUnavailableModels, unsignedSubscriptionIds, cliProviderRowId } = await server.ssrLoadModule('/src/v2/lib/model-picker-state.ts');
  assert.equal(cliProviderRowId('agy'), 'gemini-cli', 'agy maps to canonical gemini-cli id');

  const providersWithGemini = [
    { id: 'default', label: 'Local', isDefault: true, managed: true, driver: 'noevia-engine', enabled: true },
    { id: 'gemini-cli', kind: 'gemini-cli', label: 'Gemini (your subscription)', enabled: true },
  ];
  const cliWithAgy = [
    { cli: 'agy', title: 'Gemini (your Google account)', via: 'via Google Antigravity', installed: true, version: '1.4', state: 'signed_in', plan: null, email: null, checkedAt: 1, canSignIn: false, loginId: null },
  ];

  // Rail has ONE Gemini entry (never both gemini-cli and agy-cli)
  const rail = buildRailProviders({
    localModels: LOCAL_MODELS,
    machineModels: [],
    providers: providersWithGemini,
    providerStatus: [],
    cliProviders: cliWithAgy,
    cloud: [],
    includeCloud: true,
    localLabel: 'Local',
  });
  const geminiRail = rail.filter((r) => /gemini|agy/i.test(`${r.id} ${r.label}`));
  assert.equal(geminiRail.length, 1, `expected exactly 1 Gemini rail entry, got ${JSON.stringify(geminiRail)}`);
  assert.equal(geminiRail[0].id, 'gemini-cli');
  assert.equal(geminiRail[0].icon, 'subscription');

  // Unavailable list has ONE Gemini entry (never duplicated by agy)
  const unavail = collectUnavailableModels({
    allInstalled: LOCAL_MODELS,
    providers: providersWithGemini,
    providerStatus: [],
    cliProviders: cliWithAgy,
    includeCloud: true,
    projectDefault: false,
    localLabel: 'Local',
    labels: { failed: 'Failed', missing: 'Missing', notServable: 'Not servable', providerUnavailable: 'Unavailable', projectOnly: "Only as a project's own model" },
  });
  const geminiUnavail = unavail.filter((u) => /gemini|agy/i.test(`${u.id} ${u.name}`));
  assert.equal(geminiUnavail.length, 1, `expected exactly 1 Gemini unavailable row, got ${JSON.stringify(geminiUnavail)}`);

  // Rendered picker confirms single Gemini rail icon on both desktop and mobile
  await withDom(server, { hash: '#/chat', handler: world({ providers: providersWithGemini, status: [], cliProviders: cliWithAgy }).handler }, async (d) => {
    await openPicker(d, { mobile: true, onChoose: () => {} });
    const railItems = d.qa('[data-provider-rail] [data-rail-item]').map((b) => b.getAttribute('data-rail-item'));
    assert.equal(railItems.filter((id) => /gemini|agy/i.test(id)).length, 1, `mobile rail deduplicates Gemini (${railItems.join(',')})`);
  });

  // #4147 LOW: subscription row explicitly disabled (enabled: false) is treated as deliberately turned off and omitted from sign-in prompt
  const disabledClaude = [
    { id: 'default', label: 'Local', isDefault: true, managed: true, driver: 'noevia-engine', enabled: true },
    { id: 'claude-cli', kind: 'claude-cli', label: 'Claude (your subscription)', enabled: false },
  ];
  const remaining = unsignedSubscriptionIds({ providers: disabledClaude, cliProviders: [] });
  assert.deepEqual(remaining, ['codex-cli', 'gemini-cli'], 'disabled Claude subscription omitted from sign-in prompt');
});

test('T3 picker: per-account favorites persistence and mobile project-chat Scope row inside docked Options card', async () => {
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    const { readFavoriteModels, writeFavoriteModels, favoriteModelsKey } = await d.ssr('/src/v2/lib/model-picker-state.ts');
    assert.equal(favoriteModelsKey('acct-1'), 'noevia.v2.favoriteModels:acct-1');
    writeFavoriteModels(['Synth-Think-35B'], 'acct-1');
    writeFavoriteModels(['Synth-Plain-8B'], 'acct-2');
    assert.deepEqual(readFavoriteModels('acct-1'), ['Synth-Think-35B'], 'account 1 keeps its own favorites');
    assert.deepEqual(readFavoriteModels('acct-2'), ['Synth-Plain-8B'], 'account 2 keeps its own favorites');
  });

  // Mobile project chat: Scope switch appears inside docked Options card and toggles chat <-> project default
  const proj = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'Synth-Think-35B', provider: 'default', reasoningEffort: 'low', createdAt: 1, updatedAt: 1 };
  await withDom(server, { hash: '#/chat/pc1', handler: world({ project: proj }).handler }, async (d) => {
    await openPicker(d, { project: proj, choice: null, onChoose: () => {}, onClear: () => {}, mobile: true });
    const sheet = d.q('[data-slot="drawer-content"][data-model-picker="mobile"]');
    const opts = sheet.querySelector('[data-mobile-options]');
    assert.ok(opts, 'Options card renders on mobile project chat');
    const scopeBtn = opts.querySelector('[data-mobile-scope-trigger]');
    assert.ok(scopeBtn, 'Scope switch appears inside Options card for project chats');
    assert.match(scopeBtn.textContent, /This chat/);
    await d.click(scopeBtn);
    await d.settle(50);
    assert.match(scopeBtn.textContent, /Set as project default/);
    assert.ok(sheet.querySelector('[data-default-badge]'), 'Default pill renders on project default model');
  });
});


test('r2 HIGH #1: per-account favorites isolation on one browser, one-shot owner migration, clearDeviceState, stale-tab guard, no unsigned write', async () => {
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    const fav = await d.ssr('/src/shared/favorite-models.ts');
    const dev = await d.ssr('/src/shared/account-device-state.ts');
    const lastView = await d.ssr('/src/shared/last-view.ts');
    const sessionMod = await d.ssr('/src/shared/account-session.ts');

    // Unsigned writes are rejected and unsigned reads return []
    fav.writeFavoriteModels(['Synth-Think-35B'], '');
    fav.writeFavoriteModels(['Synth-Think-35B'], null);
    assert.equal(d.w.localStorage.getItem(fav.FAVORITE_MODELS_KEY), null, 'no global key written without userId');
    assert.deepEqual(fav.readFavoriteModels(''), [], 'unsigned read returns empty');

    // Legacy unscoped key is NOT read directly without migration
    d.w.localStorage.setItem(fav.FAVORITE_MODELS_KEY, JSON.stringify(['Synth-Think-35B']));
    assert.deepEqual(fav.readFavoriteModels('acct-a'), [], 'readFavoriteModels never falls back to unscoped legacy key');

    // One-shot migration ONLY when previous browser owner matches userId, then delete legacy key
    lastView.writeLastPlace({ user: 'acct-a', view: { kind: 'chat', chatId: 'chat-a', projectId: null }, settings: null });
    dev.claimDeviceState('acct-a');
    assert.equal(d.w.localStorage.getItem(fav.FAVORITE_MODELS_KEY), null, 'legacy key deleted after migration');
    assert.deepEqual(fav.readFavoriteModels('acct-a'), ['Synth-Think-35B'], 'migrated to matching owner acct-a');

    // DOM test: account A sees migrated favorite, stars a second model, and persists across remount
    await openPicker(d, { userId: 'acct-a' });
    assert.equal(d.q('[data-star-toggle="Synth-Think-35B"]').getAttribute('data-starred'), 'true');
    await d.click(d.q('[data-star-toggle="Synth-Plain-8B"]'));
    await d.settle(50);
    // Unmount and remount for acct-a -> both favorites persist
    await d.mount(null);
    await d.settle(50);
    await openPicker(d, { userId: 'acct-a' });
    assert.equal(d.q('[data-star-toggle="Synth-Think-35B"]').getAttribute('data-starred'), 'true', 'favorite persists across remount');
    assert.equal(d.q('[data-star-toggle="Synth-Plain-8B"]').getAttribute('data-starred'), 'true', 'newly starred favorite persists across remount');

    // Account B signs in on the same browser: zero leak from Account A, and legacy key belonging to A is dropped without migrating
    d.w.localStorage.setItem(fav.FAVORITE_MODELS_KEY, JSON.stringify(['Synth-Think-35B']));
    dev.claimDeviceState('acct-b');
    assert.equal(d.w.localStorage.getItem(fav.FAVORITE_MODELS_KEY), null, 'legacy key deleted on account switch');
    assert.deepEqual(fav.readFavoriteModels('acct-b'), [], 'account B sees zero favorites from account A');
    await d.mount(null);
    await d.settle(50);
    await openPicker(d, { userId: 'acct-b' });
    assert.equal(d.q('[data-star-toggle="Synth-Think-35B"]').getAttribute('data-starred'), 'false', 'DOM confirms zero cross-account leak');

    // Cross-tab stale account guard: when another tab replaces the marker, writes are blocked
    sessionMod.bindTabAccount('acct-b');
    d.w.localStorage.setItem('noevia:session-account', 'acct-c');
    fav.writeFavoriteModels(['Synth-Plain-8B'], 'acct-b');
    assert.deepEqual(fav.readFavoriteModels('acct-b'), [], 'write blocked after accountChangedElsewhere()');

    // clearDeviceState removes legacy, owner, and all per-account favorite keys
    sessionMod.releaseTabAccount();
    dev.claimDeviceState('acct-c');
    fav.writeFavoriteModels(['Synth-Think-35B'], 'acct-c');
    dev.clearDeviceState();
    assert.equal(d.w.localStorage.getItem(fav.FAVORITE_MODELS_KEY), null);
    assert.equal(d.w.localStorage.getItem(fav.FAVORITE_MODELS_OWNER_KEY), null);
    assert.deepEqual(fav.readFavoriteModels('acct-c'), [], 'clearDeviceState clears account favorites');
  });
});

test('r2 HIGH #2 + LOW #12: pickEffort sends Content-Type, checks r.ok, sends null for project default, guards non-local fallback', async () => {
  // 1. Free chat PUT /api/reasoning-settings sends Content-Type and keeps local state on !r.ok
  const seenHeaders = [];
  let failPut = false;
  const baseW = world({ reasoning: { default: 'low', effort: 'low', mode: 'real', admin: true } });
  await withDom(server, { hash: '#/chat', handler: baseW.handler }, async (d) => {
    const origFetch = globalThis.fetch;
    globalThis.fetch = async (url, init) => {
      if (String(url).includes('/api/reasoning-settings') && (init?.method || 'GET').toUpperCase() === 'PUT') {
        seenHeaders.push(init?.headers);
        if (failPut) return new Response(JSON.stringify({ error: 'Forbidden' }), { status: 403, headers: { 'content-type': 'application/json' } });
      }
      return origFetch(url, init);
    };
    try {
      await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' } });
      await pickLevel(d, 'high');
      await d.settle(150);
      const hdr = seenHeaders.at(-1);
      const ct = hdr && (hdr['Content-Type'] || hdr['content-type'] || (typeof hdr.get === 'function' && hdr.get('content-type')));
      assert.equal(ct, 'application/json', 'PUT /api/reasoning-settings sends Content-Type: application/json');
      assert.equal(levelNow(d.q('[data-step-slider]')), 'high');

      // Now fail the PUT -> local state stays 'high' and alert displays
      failPut = true;
      await pickLevel(d, 'low');
      await d.settle(150);
      assert.equal(levelNow(d.q('[data-step-slider]')), 'high', 'failed PUT does not mutate local effort state');
      assert.ok(d.q('[data-slot="popover-content"] [role="alert"]'), 'failed PUT displays inline error alert');
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  // 2. Project default scope sends reasoningEffort: null for "default" (not string "default")
  const proj = { id: 'p-eff', name: 'Eff', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'Synth-Think-35B', provider: 'default', reasoningEffort: 'high', createdAt: 1, updatedAt: 1 };
  const wProj = world({ project: proj });
  await withDom(server, { hash: '#/projects/p-eff', handler: wProj.handler }, async (d) => {
    await openPicker(d, { project: proj, onChoose: null });
    await pickLevel(d, 'default');
    await d.settle(150);
    assert.deepEqual(wProj.puts.at(-1), { reasoningEffort: null }, 'project scope sends null for default, not "default"');
  });

  // 3. Project chat scope non-local fallback respects routing==="manual" && project.model guard
  const picks = [];
  const nonLocalAutoProj = { id: 'p-nl-auto', name: 'NL', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'prov-alpha', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  const statusWithSource = PROVIDER_STATUS.map((s) => (s.id === 'prov-alpha' ? { ...s, chatSource: 'provider:prov-alpha' } : s));
  const provsWithSource = PROVIDERS.map((p) => (p.id === 'prov-alpha' ? { ...p, chatSource: 'provider:prov-alpha' } : p));
  await withDom(server, { hash: '#/chat/pc-nl', handler: world({ project: nonLocalAutoProj, providers: provsWithSource, status: statusWithSource }).handler }, async (d) => {
    await openPicker(d, { project: nonLocalAutoProj, choice: null, onChoose: (c) => picks.push(c), onClear: () => {} });
    if (d.q('[data-step-slider]')) {
      await pickLevel(d, 'high');
      await d.settle(100);
      assert.deepEqual(picks.at(-1), { routing: 'auto', effort: 'high' }, 'non-local auto project falls back to routing:auto without fabricating a model id');
    }
  });
});

test('r2 HIGH #3: buildRailProviders and collectUnavailableModels dedup by id so 2 chatgpt-oauth accounts both show and disabled row never poisons enabled one', async () => {
  const { buildRailProviders, collectUnavailableModels } = await server.ssrLoadModule('/src/v2/lib/model-picker-state.ts');
  const twoOauth = [
    { id: 'default', label: 'Local', isDefault: true, managed: true, driver: 'noevia-engine', enabled: true },
    { id: 'chatgpt-off', kind: 'chatgpt-oauth', label: 'ChatGPT Disabled', enabled: false, connection: 'connected' },
    { id: 'chatgpt-work', kind: 'chatgpt-oauth', label: 'ChatGPT Work', enabled: true, connection: 'connected' },
    { id: 'chatgpt-home', kind: 'chatgpt-oauth', label: 'ChatGPT Home', enabled: true, connection: 'connected' },
  ];
  const rail = buildRailProviders({
    localModels: LOCAL_MODELS,
    machineModels: [],
    providers: twoOauth,
    providerStatus: [],
    cliProviders: [{ cli: 'codex', title: 'ChatGPT', via: '', installed: true, version: '1', state: 'signed_in', plan: null, email: null, checkedAt: 1, canSignIn: false, loginId: null }],
    cloud: [],
    includeCloud: true,
    localLabel: 'Local',
  });
  const ids = rail.map((r) => r.id);
  assert.ok(!ids.includes('chatgpt-off'), 'disabled chatgpt-oauth row omitted');
  assert.ok(ids.includes('chatgpt-work'), 'first enabled chatgpt-oauth row not poisoned by disabled row');
  assert.ok(ids.includes('chatgpt-home'), 'second distinct chatgpt-oauth row appears in rail');
  assert.ok(ids.includes('codex-cli'), 'the new sign-in is never hidden by an old connection');

  const unavail = collectUnavailableModels({
    allInstalled: LOCAL_MODELS,
    providers: twoOauth,
    providerStatus: [],
    cliProviders: [],
    includeCloud: true,
    projectDefault: false,
    localLabel: 'Local',
    labels: { failed: 'Failed', missing: 'Missing', notServable: 'Not servable', providerUnavailable: 'Unavailable', projectOnly: "Only as a project's own model" },
  });
  const unavailIds = unavail.map((u) => u.providerId);
  assert.ok(unavailIds.includes('chatgpt-work') && unavailIds.includes('chatgpt-home'), 'both enabled chatgpt-oauth rows collected when not plain-chat enabled');
});

test('r2 MED #5-#10 + LOW #11-#12: disclosures, single Default badge on non-local project, ARIA roles, rail labels, vision badge, and keyboard nav', async () => {
  // 1. Free chat: "Every chat" tag on Thinking level (desktop & mobile) + visible CLI note (not sr-only) + neutral monogram
  const providersWithClaude = [
    ...PROVIDERS,
    { id: 'claude-cli', kind: 'claude-cli', label: 'Claude (your subscription)', enabled: true, chatSource: 'cli:claude-cli' },
  ];
  const statusWithClaude = [
    ...PROVIDER_STATUS,
    { id: 'claude-cli', label: 'Claude (your subscription)', status: 'ready', chatSource: 'cli:claude-cli', models: [] },
  ];
  await withDom(server, { hash: '#/chat', handler: world({ providers: providersWithClaude, status: statusWithClaude }).handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' } });
    const everyChat = d.q('[data-every-chat-tag]');
    assert.ok(everyChat, 'desktop free-chat Thinking level shows Every chat tag');
    assert.match(everyChat.textContent, /Every chat/);

    const cliNote = d.q('[data-cli-note="claude"]');
    assert.ok(cliNote, 'CLI subscription note renders');
    assert.ok(!cliNote.className.includes('sr-only'), 'CLI subscription note is visible (not sr-only)');
    assert.equal(cliNote.textContent, 'Starts fresh with every message');
    const note = () => d.q('[data-accounts-note]');
    assert.equal(note().textContent, 'Your accounts see only the message you type now.', 'one line, always in view');
    assert.equal(note().getAttribute('aria-expanded'), 'false');
    await d.click(note());
    assert.equal(note().textContent, 'Your accounts see only the message you type now. Earlier messages, files, project instructions and memories are not sent to them. Each account uses its own plan.');
    assert.equal(note().getAttribute('aria-expanded'), 'true');
    assert.ok(d.q('[data-slot="popover-content"]'), 'and the menu stays open');
    assert.ok(!/truncate/.test(cliNote.className + d.q('[data-accounts-note]').className), 'said whole');

    // Every rail button has aria-label
    for (const btn of d.qa('[data-provider-rail] button')) {
      assert.ok((btn.getAttribute('aria-label') || '').trim().length > 0, 'every rail icon button has aria-label');
    }

    // Keyboard nav: ArrowDown -> Home/End -> printable char redirects back to search -> Escape closes & returns focus
    const search = d.q('[data-slot="popover-content"] input[type="search"]');
    await d.act(async () => {
      search.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }));
    });
    const firstRow = d.w.document.activeElement;
    assert.equal(firstRow.getAttribute('role'), 'menuitemradio', 'ArrowDown from search moves focus into menu');
    await d.act(async () => {
      firstRow.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'End', bubbles: true, cancelable: true }));
    });
    const lastRow = d.w.document.activeElement;
    assert.notEqual(lastRow, firstRow, 'End moves focus to last row');
    await d.act(async () => {
      lastRow.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Home', bubbles: true, cancelable: true }));
    });
    assert.equal(d.w.document.activeElement, firstRow, 'Home returns focus to first row');
    // Printable character redirects focus back to search and appends query
    await d.act(async () => {
      firstRow.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'q', bubbles: true, cancelable: true }));
    });
    await d.settle(50);
    assert.equal(d.w.document.activeElement, search, 'typing printable character in list returns focus to search');
    assert.equal(search.value, 'q', 'typed character is appended to search query');
    // Escape closes the popover and returns focus to the Model trigger chip
    const chipBtn = d.q('button[aria-label^="Model "]');
    await d.act(async () => {
      search.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    await d.settle(150);
    assert.equal(d.q('[data-slot="popover-content"]'), null, 'Escape closes desktop popover');
    assert.equal(d.w.document.activeElement, chipBtn, 'Escape returns focus to Model trigger button');
  });

  // 2. Non-local project: ONLY ONE Default pill renders (on Claude, NOT on Auto), and project scope uses role="listbox" + role="option"
  const claudeProj = { id: 'p-cl', name: 'Cl', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'claude-cli', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  await withDom(server, { hash: '#/projects/p-cl', handler: world({ project: claudeProj, providers: providersWithClaude, status: statusWithClaude }).handler }, async (d) => {
    await openPicker(d, { project: claudeProj, onChoose: null });
    const defaults = d.qa('[data-slot="popover-content"] [data-default-badge]');
    assert.equal(defaults.length, 1, `non-local project shows exactly 1 Default pill, got ${defaults.length}`);
    assert.ok(defaults[0].closest('[data-subscription-row="claude-cli"]'), 'Default pill sits on the Claude subscription row, not Auto');
    const listbox = d.q('[data-slot="popover-content"] [role="listbox"]');
    assert.ok(listbox, 'project-default scope uses role="listbox" instead of role-less div');
    const opts = listbox.querySelectorAll('[role="option"]');
    assert.ok(opts.length >= 2, 'listbox rows use role="option"');
    for (const o of opts) assert.ok(o.hasAttribute('aria-selected'), 'option rows expose aria-selected');
  });

  // 3. Mobile: free-chat Every chat tag, mobile search ArrowDown + Enter, and mobile Scope aria-pressed
  await withDom(server, { hash: '#/chat', handler: world({ providers: providersWithClaude, status: statusWithClaude }).handler }, async (d) => {
    const picks = [];
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' }, onChoose: (c) => picks.push(c), mobile: true });
    assert.ok(d.q('[data-slot="drawer-content"] [data-every-chat-tag]'), 'mobile free-chat Thinking level shows Every chat tag');
    const search = d.q('[data-slot="drawer-content"] input[type="search"]');
    await d.act(async () => {
      search.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }));
    });
    assert.equal(d.w.document.activeElement.getAttribute('role'), 'menuitemradio', 'mobile search ArrowDown focuses first row');
    await d.setValue(search, 'Synth-Plain-8B');
    await d.settle(50);
    await d.act(async () => {
      search.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    await d.settle(100);
    assert.deepEqual(picks.at(-1), { routing: 'manual', model: 'Synth-Plain-8B' }, 'mobile search Enter selects first match');
  });

  // Mobile project chat: Scope toggle exposes aria-pressed
  const pScope = { id: 'p-sc', name: 'Sc', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'Synth-Think-35B', provider: 'default', reasoningEffort: 'low', createdAt: 1, updatedAt: 1 };
  await withDom(server, { hash: '#/chat/pc-sc', handler: world({ project: pScope }).handler }, async (d) => {
    await openPicker(d, { project: pScope, choice: null, onChoose: () => {}, onClear: () => {}, mobile: true });
    const scopeBtn = d.q('[data-mobile-scope-trigger]');
    assert.equal(scopeBtn.getAttribute('aria-pressed'), 'false', 'mobile Scope toggle starts aria-pressed=false in chat scope');
    await d.click(scopeBtn);
    await d.settle(50);
    assert.equal(scopeBtn.getAttribute('aria-pressed'), 'true', 'mobile Scope toggle sets aria-pressed=true in project scope');
  });

  // 4. LOW #11: useChatModels filters out failed & missingFile; vision icon uses tierModel(m).badges
  const visionModels = [
    { name: 'Synth-Vision-12B', sizeGB: 7.2, loaded: true, labels: [], capabilities: ['tools', 'vision'], maxContext: 65536 },
    { name: 'Synth-Missing-7B', sizeGB: 4.0, loaded: false, labels: [], missingFile: true, maxContext: 32768 },
    { name: 'Synth-Failed-7B', sizeGB: 4.0, loaded: false, labels: [], failed: true, maxContext: 32768 },
  ];
  await withDom(server, { hash: '#/chat', handler: world({ models: visionModels }).handler }, async (d) => {
    await openPicker(d);
    const visRow = d.q('[data-fav-id="Synth-Vision-12B"]');
    assert.ok(visRow && visRow.getAttribute('title').includes('Vision'), 'tierModel(m).badges.includes(vision) drives vision indicator');
    assert.equal(d.q('[data-fav-id="Synth-Missing-7B"]'), null, 'missingFile model excluded from pickable list');
    assert.equal(d.q('[data-fav-id="Synth-Failed-7B"]'), null, 'failed model excluded from pickable list');
  });
});


test('follow-up polish: rail tooltip pointer-events-none/disableHoverableContent, :root Radix vars use initial, listbox stars are aria-hidden non-interactive with S/F shortcut', async () => {
  // 1. :root Radix popper fallback vars use initial (do not leak picker defaults globally)
  const css = fs.readFileSync(path.resolve(__dirname, '../../src/v2/tokens.css'), 'utf8');
  assert.match(css, /--radix-popover-content-available-height:\s*initial;/);
  assert.match(css, /--radix-popover-content-transform-origin:\s*initial;/);

  // 2. Rail TooltipProvider sets disableHoverableContent and TooltipContent uses pointer-events-none + side="left"
  const pickerSrc = fs.readFileSync(path.resolve(__dirname, '../../src/v2/components/ModelPicker.tsx'), 'utf8');
  assert.match(pickerSrc, /<TooltipProvider[^>]*disableHoverableContent/);
  assert.match(pickerSrc, /<TooltipContent[^>]*side="left"[^>]*data-rail-tooltip=""[^>]*className="pointer-events-none"/);

  // 3. In role="listbox" (project-default scope), StarToggle is aria-hidden non-interactive span, never a button inside listbox, and S/F on the option row still toggles favourite
  const proj = { id: 'p-lb', name: 'LB', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'Synth-Think-35B', provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  await withDom(server, { hash: '#/projects/p-lb', handler: world({ project: proj }).handler }, async (d) => {
    await openPicker(d, { project: proj, onChoose: null, userId: 'acct-lb' });
    const listbox = d.q('[data-slot="popover-content"] [role="listbox"]');
    assert.ok(listbox, 'project-default scope renders role="listbox"');
    const starBtnsInsideListbox = listbox.querySelectorAll('button[data-star-toggle]');
    assert.equal(starBtnsInsideListbox.length, 0, 'no nested star buttons inside role="listbox"');
    const starSpan = listbox.querySelector('span[data-star-toggle="Synth-Think-35B"]');
    assert.ok(starSpan, 'visual star indicator renders as span inside listbox');
    assert.equal(starSpan.getAttribute('aria-hidden'), 'true', 'listbox star indicator is aria-hidden');
    assert.equal(starSpan.getAttribute('tabindex'), null, 'listbox star indicator is not focusable');
    // S key on the focused option row still toggles favourite
    const opt = listbox.querySelector('[role="option"][data-fav-id="Synth-Think-35B"]');
    opt.focus();
    await d.act(async () => {
      opt.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 's', bubbles: true, cancelable: true }));
    });
    await d.settle(50);
    assert.equal(listbox.querySelector('[data-star-toggle="Synth-Think-35B"]').getAttribute('data-starred'), 'true', 'S key toggles favourite in listbox scope');
  });
});

test('#4202: member plain-chat Thinking level is per-chat and capped by admin maxEffort (desktop & mobile)', async () => {
  const picks = [];
  const wCapAuto = world({ reasoning: { default: 'default', maxEffort: 'default', effort: 'default', mode: 'real', admin: false } });
  await withDom(server, { role: 'member', hash: '#/chat', handler: wCapAuto.handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' }, onChoose: (c) => picks.push(c) });
    const col = d.q('[data-effort-column]');
    assert.ok(col.querySelector('[data-this-chat-effort-tag]'), 'This chat tag shown for member');
    assert.equal(mayPick(col.querySelector('[data-step-slider]'), 'low'), true, 'Low allowed when maxEffort=default');
    assert.equal(mayPick(col.querySelector('[data-step-slider]'), 'default'), true, 'Auto allowed when maxEffort=default');
    assert.equal(mayPick(col.querySelector('[data-step-slider]'), 'high'), false, 'High disabled when maxEffort=default');
    assert.match(col.querySelector('[data-effort-cap-note]')?.textContent ?? '', /Up to Auto/);
    await d.act(async () => { col.querySelector('[data-step-slider]').dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'End', bubbles: true, cancelable: true })); });
    await d.settle(550);
    assert.equal(col.querySelector('[data-step="high"]').hasAttribute('data-barred'), true, 'the closed level stays in sight');
    await d.settle(80);
    assert.deepEqual(picks, [{ routing: 'manual', model: 'Synth-Think-35B', effort: 'low' }], 'End goes to the last level that is allowed, and that updates the per-chat choice');
    assert.equal(wCapAuto.puts.length, 0, 'member pick never calls PUT /api/reasoning-settings');
  });

  // Phone: <=2 taps from composer (open picker -> tap Low directly, no extra accordion click)
  const mobilePicks = [];
  await withDom(server, { role: 'member', hash: '#/chat', handler: wCapAuto.handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' }, onChoose: (c) => mobilePicks.push(c), mobile: true });
    const col = d.q('[data-mobile-options] [data-effort-column]');
    assert.ok(col.querySelector('[data-this-chat-effort-tag]'), 'phone shows This chat tag for member');
    assert.equal(mayPick(col.querySelector('[data-step-slider]'), 'low'), true, 'phone Low immediately enabled on open');
    assert.equal(mayPick(col.querySelector('[data-step-slider]'), 'default'), true, 'phone Auto immediately enabled on open');
    assert.equal(mayPick(col.querySelector('[data-step-slider]'), 'high'), false, 'phone High disabled when capped at Auto');
    await pickLevel(d, 'low');
    await d.settle(80);
    assert.deepEqual(mobilePicks, [{ routing: 'manual', model: 'Synth-Think-35B', effort: 'low' }], 'phone member sets per-chat effort in 2 taps');
    assert.equal(wCapAuto.puts.length, 0, 'phone member pick never calls PUT /api/reasoning-settings');
  });

  // Phone disabled state (!canEffort): starts collapsed with current value visible and 0 option buttons
  await withDom(server, { role: 'member', hash: '#/chat', handler: wCapAuto.handler }, async (d) => {
    await openPicker(d, { choice: null, onChoose: null, mobile: true });
    const col = d.q('[data-mobile-options] [data-effort-column]');
    const trig = col.querySelector('[data-mobile-effort-trigger]');
    assert.ok(trig, 'phone disabled effort trigger renders');
    assert.equal(trig.disabled, true, 'phone disabled effort trigger is disabled');
    assert.equal(trig.getAttribute('aria-expanded'), 'false', 'phone disabled effort starts collapsed');
    assert.match(trig.textContent ?? '', /Auto/, 'phone collapsed disabled effort shows current value');
    assert.equal(col.querySelectorAll('[data-step]').length, 0, 'phone collapsed disabled effort hides option buttons');
  });

  const wCapLow = world({ reasoning: { default: 'high', maxEffort: 'low', effort: 'low', mode: 'real', admin: false } });
  await withDom(server, { role: 'member', hash: '#/chat', handler: wCapLow.handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' }, onChoose: (c) => picks.push(c) });
    const col = d.q('[data-effort-column]');
    assert.equal(mayPick(col.querySelector('[data-step-slider]'), 'low'), true, 'Low allowed when maxEffort=low');
    assert.equal(mayPick(col.querySelector('[data-step-slider]'), 'default'), false, 'Auto disabled when maxEffort=low');
    assert.equal(mayPick(col.querySelector('[data-step-slider]'), 'high'), false, 'High disabled when maxEffort=low');
    assert.equal(levelNow(col.querySelector('[data-step-slider]')), 'low', 'displayed value clamped to Low');
    assert.match(col.querySelector('[data-effort-cap-note]')?.textContent ?? '', /Up to Low/);
  });

  // Pure helper checks
  await withDom(server, { hash: '#/chat', handler: wCapLow.handler }, async (d) => {
    const st = await d.ssr('/src/v2/lib/model-picker-state.ts');
    assert.equal(st.effortAllowed('low', 'low'), true);
    assert.equal(st.effortAllowed('default', 'low'), false);
    assert.equal(st.effortAllowed('high', 'default'), false);
    assert.equal(st.effortAllowed('default', 'default'), true);
    assert.equal(st.clampEffort('high', 'default'), 'default');
    assert.equal(st.clampEffort('high', 'low'), 'low');
    assert.equal(st.clampEffort('low', 'high'), 'low');
  });
});

test('the thinking slider: a level chosen with the keys is not lost when the menu closes at once', async () => {
  const w = world({ reasoning: { default: 'default', effort: 'default', mode: 'real', admin: true } });
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' } });
    const press = (el, key) => d.act(async () => { el.dispatchEvent(new d.w.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); });
    await press(d.q('[data-step-slider]'), 'End');
    assert.deepEqual(w.puts, [], 'not before the short wait');
    await press(d.q('[data-step-slider]'), 'Escape');
    await d.waitFor(() => !d.q('[data-step-slider]'), { what: 'the menu closed' });
    await d.settle(600);
    assert.deepEqual(w.puts, [{ default: 'high' }], 'set, and only once');
  });
});

test('2-1: another model keeps the thinking level he set for the chat, and back on Auto it is still his', async () => {
  const reasoning = { default: 'low', maxEffort: 'high', effort: 'low', mode: 'real', admin: false };
  // Every way to choose: a role, a model by name, one from an outside service, and Auto.
  for (const [from, name, want] of [
    [{ routing: 'auto', effort: 'high' }, 'Synth-Plain-8B', { routing: 'manual', model: 'Synth-Plain-8B', effort: 'high' }],
    [{ routing: 'manual', model: 'Synth-Plain-8B', effort: 'high' }, 'Auto', { routing: 'auto', effort: 'high' }],
    [{ routing: 'auto', effort: 'high' }, 'alpha-fast', { routing: 'manual', model: 'provider:prov-alpha/alpha-fast', effort: 'high' }],
    [{ routing: 'auto' }, 'Synth-Plain-8B', { routing: 'manual', model: 'Synth-Plain-8B' }],
  ]) {
    const picks = [];
    await withDom(server, { role: 'member', hash: '#/chat', handler: world({ reasoning }).handler }, async (d) => {
      await openPicker(d, { choice: from, onChoose: (c) => picks.push(c) });
      const row = d.qa('[role="menuitemradio"]').find((r) => r.textContent.trim().startsWith(name));
      assert.ok(row, `${name} is offered`);
      await d.click(row);
      assert.deepEqual(picks, [want], `${JSON.stringify(from)} -> ${name}`);
    });
  }
  const { roleChoice, withLevelOf } = await server.ssrLoadModule('/src/v2/lib/chat-model-choice.ts');
  assert.deepEqual(withLevelOf(roleChoice('smart', 'm'), { routing: 'auto', effort: 'high' }), { routing: 'manual', model: 'm', role: 'smart', effort: 'high' });
  // A model without levels: no slider, and the menu says that his level stays.
  await withDom(server, { role: 'member', hash: '#/chat', handler: world({ reasoning }).handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Plain-8B', effort: 'high' } });
    assert.ok(!d.q('[data-step-slider]'));
    assert.equal(d.q('[data-effort-kept]').textContent, 'This model has no thinking levels of its own. Yours stays: High.');
  });
});

test('2-4: a project chat without a choice of its own ticks the row the project answers with', async () => {
  const project = (more) => ({ id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1, ...more });
  const ticked = async (proj, choice) => {
    let names;
    await withDom(server, { hash: '#/chat/pc1', handler: world({ project: proj }).handler }, async (d) => {
      await openPicker(d, { project: proj, choice, onChoose: () => {}, onClear: () => {} });
      assert.equal(d.q('[data-scope="chat"]')?.getAttribute('aria-checked') ?? 'true', 'true');
      names = d.qa('[role="menuitemradio"][aria-checked="true"]').map((r) => r.querySelector('span span').textContent.trim());
    });
    return names;
  };
  assert.deepEqual(await ticked(project(), null), ['Auto']);
  assert.deepEqual(await ticked(project({ routing: 'manual', model: 'Synth-Plain-8B' }), null), ['Synth-Plain-8B']);
  assert.deepEqual(await ticked(project({ routing: 'manual', model: 'Synth-Plain-8B' }), { routing: 'auto' }), ['Auto'], 'its own choice counts before the project');
});

test('2-5: every word of the search counts by itself, in any order', async () => {
  const { everyWord } = await server.ssrLoadModule('/src/v2/lib/model-tiers.ts');
  for (const [q, want] of [['qwen4 unbound', true], ['unbound qwen4', true], ['  QWEN4   35b ', true], ['qwen4 bound3', false], ['', true]]) assert.equal(everyWord('Qwen4-35B-A3B-Unbound-v1.4', q), want, q);
  await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
    await openPicker(d);
    await d.setValue(d.q('[data-slot="popover-content"] input[type="search"]'), '35b synth');
    await d.settle(100);
    const names = d.qa('[data-slot="popover-content"] [role="menuitemradio"]').map((r) => r.textContent);
    assert.ok(names.some((n) => n.includes('Synth-Think-35B')) && names.every((n) => !n.includes('Synth-Plain-8B')), names.join(' | '));
    await d.setValue(d.q('[data-slot="popover-content"] input[type="search"]'), 'think alpha');
    await d.settle(100);
    assert.ok(d.qa('[data-slot="popover-content"] [role="menuitemradio"]').some((n) => n.textContent.includes('alpha-think')), 'outside models too');
  });
});

test('a level that could not be saved: plain words, never the browser\'s own, and "only an administrator" only when that is why', async () => {
  for (const [answer, want] of [
    [() => { throw new TypeError('Failed to fetch'); }, 'Could not change the effort.'],
    [() => new Response('{}', { status: 503 }), 'Could not change the effort.'],
    [() => new Response('{}', { status: 403 }), 'Only an administrator can change the default effort.'],
  ]) {
    await withDom(server, { hash: '#/chat', handler: world().handler }, async (d) => {
      const before = globalThis.fetch;
      globalThis.fetch = async (url, init) => (String(url).includes('/api/reasoning-settings') && (init?.method || 'GET').toUpperCase() === 'PUT' ? answer() : before(url, init));
      try {
        await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' } });
        await pickLevel(d, 'high');
        await d.waitFor(() => d.q('[data-slot="popover-content"] [role="alert"]'), { what: 'the words' });
        assert.equal(d.q('[data-slot="popover-content"] [role="alert"]').textContent, want);
      } finally { globalThis.fetch = before; }
    });
  }
});

test('"Sign in" is not offered while the accounts are still being read, only when they are there and one is missing', async () => {
  const w = world();
  let answer;
  const lists = new Promise((r) => { answer = r; });
  const handler = async (p, method, body) => { if (p === '/api/cli-providers' && method === 'GET') await lists; return w.handler(p, method, body); };
  await withDom(server, { hash: '#/chat', handler }, async (d) => {
    await openPicker(d);
    assert.ok(d.qa('[role="menuitemradio"]').length > 0, 'the menu is there');
    assert.ok(!d.q('[data-subscription-signin]'), 'nobody knows yet whether he is signed in');
    answer();
    await d.waitFor(() => d.q('[data-subscription-signin]'), { what: 'the row, now that it is true' });
  });
});

test('a thinking slider that is not his to change is seen and does not move', async () => {
  const w = world({ reasoning: { default: 'low', maxEffort: 'high', effort: 'low', mode: 'real', admin: false } });
  await withDom(server, { role: 'member', hash: '#/chat', handler: w.handler }, async (d) => {
    await openPicker(d, { onChoose: null });
    const slider = d.q('[data-effort-column] [data-step-slider]');
    assert.equal(slider.getAttribute('aria-disabled'), 'true');
    assert.equal(levelNow(slider), 'low');
    await d.act(async () => { slider.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'End', bubbles: true, cancelable: true })); });
    await d.settle(550);
    assert.equal(levelNow(d.q('[data-step-slider]')), 'low', 'the keys change nothing');
    assert.deepEqual(w.puts, []);
  });
});

test('a level chosen with the keys and a model right after it: both count, and the model from before does not come back', async () => {
  const reasoning = { default: 'low', maxEffort: 'high', effort: 'low', mode: 'real', admin: false };
  for (const way of ['press', 'alt']) {
    const picks = [];
    await withDom(server, { role: 'member', hash: '#/chat', handler: world({ reasoning }).handler }, async (d) => {
      await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B', effort: 'low' }, onChoose: (c) => picks.push(c) });
      const slider = d.q('[data-step-slider]');
      await d.act(async () => { slider.focus(); slider.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'End', bubbles: true, cancelable: true })); });
      const row = d.qa('[role="menuitemradio"]').find((r) => r.textContent.includes('Synth-Plain-8B'));
      if (way === 'press') await d.act(async () => { row.focus(); row.click(); });
      else {
        const n = d.qa('[data-shortcut-hint]').find((k) => row.contains(k)).dataset.shortcutHint;
        await d.act(async () => { slider.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: n, code: `Digit${n}`, altKey: true, bubbles: true, cancelable: true })); });
      }
      await d.settle(700);
      if (way === 'press') assert.deepEqual(picks[0], { routing: 'manual', model: 'Synth-Think-35B', effort: 'high' }, 'the level is settled before the next thing he does');
      const last = picks.at(-1);
      assert.deepEqual(last, { routing: 'manual', model: 'Synth-Plain-8B', effort: 'high' }, `${way}: ${JSON.stringify(picks)}`);
    });
  }
});

test('"Yours stays" names no more than the maximum allows', async () => {
  for (const [maxEffort, want] of [['high', /Yours stays: High\./], ['low', /Yours stays: Low\./], ['default', null]]) {
    await withDom(server, { role: 'member', hash: '#/chat', handler: world({ reasoning: { default: 'default', maxEffort, effort: 'default', mode: 'real', admin: false } }).handler }, async (d) => {
      await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Plain-8B', effort: 'high' } });
      const note = d.q('[data-effort-kept]');
      if (want) assert.match(note.textContent, want, maxEffort); else assert.ok(!note, 'nothing of his is left to name');
    });
  }
});

test('an administrator in a plain chat: an old level of the chat goes with the next model, and with the next level', async () => {
  const old = { routing: 'manual', model: 'Synth-Think-35B', effort: 'high' };
  const w = world({ reasoning: { default: 'low', effort: 'low', mode: 'real', admin: true } });
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await openPicker(d, { choice: old, onChoose: (c) => picks.push(c) });
    await d.click(d.qa('[role="menuitemradio"]').find((r) => r.textContent.includes('Synth-Plain-8B')));
    assert.deepEqual(picks, [{ routing: 'manual', model: 'Synth-Plain-8B' }]);
  });
  picks.length = 0;
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await openPicker(d, { choice: old, onChoose: (c) => picks.push(c) });
    await pickLevel(d, 'default');
    assert.deepEqual(w.puts, [{ default: 'default' }]);
    assert.deepEqual(picks, [{ routing: 'manual', model: 'Synth-Think-35B' }], 'what the slider shows is what is sent');
  });
});

test('on Auto the thinking level stays in the menu, on every size and in every kind of chat, or nobody gets away from Auto', async () => {
  // The live server's list says nothing of what a model can do.
  const models = LOCAL_MODELS.filter((m) => !m.failed).map(({ capabilities: _, ...m }) => m);
  const project = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'auto', model: null, provider: 'default', reasoningEffort: null, createdAt: 1, updatedAt: 1 };
  for (const mobile of [false, true]) for (const admin of [true, false]) for (const [what, open] of [
    ['a new chat', { choice: null }], ['a chat on Auto', { choice: { routing: 'auto' } }], ['a chat with a model', { choice: { routing: 'manual', model: 'Synth-Think-35B' } }],
    ['a project chat', { project, choice: null, onClear: () => {} }], ['the project itself', { project, onChoose: null }],
  ]) {
    const w = world({ models, project: open.project, reasoning: { default: 'default', maxEffort: 'high', effort: 'default', mode: 'real', admin } });
    await withDom(server, { role: admin ? 'admin' : 'member', hash: '#/chat', handler: w.handler }, async (d) => {
      await openPicker(d, { mobile, ...open });
      const slider = d.q(`${mobile ? '[data-mobile-options] ' : ''}[data-effort-column] [data-step-slider]`);
      assert.ok(slider, `${mobile ? 'phone' : 'computer'}, ${admin ? 'administrator' : 'member'}, ${what}`);
      assert.equal(levelNow(slider), 'default');
    });
  }
  // Where the list says that a model can't think there is still no slider, on Auto and on High.
  for (const mobile of [false, true]) for (const effort of ['default', 'high']) for (const [models, choice] of [
    [LOCAL_MODELS, { routing: 'manual', model: 'Synth-Plain-8B' }], [[LOCAL_MODELS[1]], { routing: 'auto' }],
  ]) await withDom(server, { hash: '#/chat', handler: world({ models, reasoning: { default: effort, effort, mode: 'real', admin: true } }).handler }, async (d) => {
    await openPicker(d, { mobile, choice });
    assert.ok(!d.q('[data-step-slider]'), `${mobile ? 'phone' : 'computer'}, ${effort}, ${JSON.stringify(choice)}`);
  });
});

test('a project\'s default: a level with the keys and a press on a model right after it are both saved, in that order', async () => {
  const project = { id: 'p1', name: 'Desk', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'Synth-Think-35B', provider: 'default', reasoningEffort: 'low', createdAt: 1, updatedAt: 1 };
  const w = world({ project });
  let letGo;
  const held = new Promise((r) => { letGo = r; });
  const handler = async (p, method, body) => { const out = w.handler(p, method, body); if (method === 'POST' && body?.reasoningEffort) await held; return out; };
  await withDom(server, { hash: '#/projects/p1', handler }, async (d) => {
    await openPicker(d, { project, onChoose: null });
    const slider = d.q('[data-step-slider]');
    await d.act(async () => { slider.focus(); slider.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'End', bubbles: true, cancelable: true })); });
    const row = d.qa('[role="option"]').find((r) => r.textContent.includes('Synth-Plain-8B'));
    await d.act(async () => { row.focus(); });
    assert.equal(row.disabled, false, 'the level on its way locks no row');
    await d.act(async () => { row.click(); });
    assert.deepEqual(w.puts, [{ reasoningEffort: 'high' }], 'one after the other');
    await d.act(async () => { letGo(); });
    await d.waitFor(() => w.puts.length === 2, { what: 'the model' });
    assert.deepEqual(w.puts[1], { routing: 'manual', model: 'Synth-Plain-8B' });
  });
});

test('small things of the menu: a touch that is taken away leaves the level as it was, and Firefox\'s own words are no message', async () => {
  const { plainError } = await server.ssrLoadModule('/src/v2/lib/errors.ts');
  assert.equal(plainError(new TypeError('NetworkError when attempting to fetch resource.'), 'Plain.'), 'Plain.');
  const w = world();
  await withDom(server, { hash: '#/chat', handler: w.handler }, async (d) => {
    await openPicker(d, { choice: { routing: 'manual', model: 'Synth-Think-35B' } });
    const slider = d.q('[data-step-slider]');
    const fire = (type, init) => d.act(async () => { slider.dispatchEvent(new d.w.MouseEvent(type, { bubbles: true, cancelable: true, button: 0, ...init })); });
    await d.act(async () => { slider.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'End', bubbles: true, cancelable: true })); });
    assert.equal(levelNow(slider), 'high');
    await fire('pointerdown'); await fire('pointercancel');
    await d.settle(600);
    assert.equal(levelNow(d.q('[data-step-slider]')), 'low', 'what is set');
    assert.deepEqual(w.puts, []);
  });
});
