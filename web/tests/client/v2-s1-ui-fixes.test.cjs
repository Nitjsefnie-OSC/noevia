'use strict';
// S1-UI P0 fixes (#247, #248, #249, #250, #251, #252):
// - 1.1 Composer toolbar: @container, flex-nowrap left cluster, collapsed 2-item Mode menu below breakpoint, ModelPicker max-w + truncate
// - 1.2 Models tab: Chat models vs collapsed Helper models with plain badges, no StatusDot/RolePicker on helpers, kind/chatCapable/servable filter, Failed to load row with reason
// - 1.3 Machine labels: real machine names from host/where (new) or name/address (old), no "This machine"/"This server", single merged card when local and added share address, no assignNote, plain idle/status copy, no false T3 comment
// - 1.4 Telemetry strip: "<host> · Engine up" from machines data, "Engine process memory", "GPU: not measured yet" + tooltip when gpuPercent is null
// - 1.5 Cloud routing: shared account model list hook, "Not offered on this account — pick another" in WhoAnswers & Settings > Privacy, "else: <local model> on <machine>" under every cloud row
// - Nextcloud (#252): legacy Nextcloud card removed from ConnectorsSection
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const ROOT = path.join(__dirname, '..', '..');
const read = (...p) => fs.readFileSync(path.join(ROOT, ...p), 'utf8');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function resetCaches(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
}

// ── 1.1 Composer toolbar (#247) ─────────────────────────────────────────────────────────────

test('1.1 (#247): Composer uses @container, flex-nowrap left cluster, ModelPicker max-w + truncate, and ModeToggle collapses to a 2-item icon menu below breakpoint', async () => {
  const composerSrc = read('src', 'v2', 'components', 'Composer.tsx');
  const modeSrc = read('src', 'v2', 'components', 'ModeSwitch.tsx');
  const pickerSrc = read('src', 'v2', 'components', 'ModelPicker.tsx');

  assert.match(composerSrc, /@container\b/, 'Composer card establishes a CSS container');
  assert.match(composerSrc, /flex min-w-0 flex-1 flex-nowrap items-center/, 'left cluster uses flex-nowrap');
  assert.doesNotMatch(composerSrc, /flex min-w-0 flex-1 flex-wrap/, 'left cluster no longer wraps');
  assert.match(pickerSrc, /max-w-/, 'ModelPicker trigger has a max-w cap');
  assert.match(pickerSrc, /truncate/, 'ModelPicker trigger truncates long names');
  assert.match(modeSrc, /DropdownMenu/, 'ModeToggle provides a 2-item dropdown menu below the container breakpoint');
  assert.match(modeSrc, /@lg:inline-flex|@\[/, 'ModeToggle switches from menu to segmented control at the measured container breakpoint');

  await withDom(server, { role: 'admin', hash: '#/chat' }, async (d) => {
    const { ModeToggle } = await d.ssr('/src/v2/components/ModeSwitch.tsx');
    const chosen = [];
    const access = { harnessEnabled: true, canUseCode: true, repositories: ['repo-a'], offered: true, known: true };
    await d.mount(d.React.createElement(ModeToggle, { mode: 'chat', access, projectId: 'p1', disabled: false, onChoose: (m) => chosen.push(m) }));
    await d.settle();
    assert.ok(d.q('[role="radiogroup"]'), 'segmented control renders above the container breakpoint');
    assert.ok(d.q('button[data-mode-trigger]'), 'collapsed icon menu trigger renders below the container breakpoint');
  });
});

// ── 1.2 Models tab split, picker filter & failed models (#248) ──────────────────────────────

test('1.2 (#248): model classification separates chat-kind (isChatKindRow) from runtime servable (isChatModelRow), and keeps auto-roles aligned', async () => {
  const mk = await server.ssrLoadModule('/src/shared/model-kind.ts');
  const ar = await server.ssrLoadModule('/src/v2/lib/auto-roles.ts');
  assert.equal(typeof mk.isChatKindRow, 'function', 'isChatKindRow helper exported');
  assert.equal(typeof mk.isChatModelRow, 'function', 'isChatModelRow helper exported');
  assert.equal(typeof mk.helperKindOf, 'function', 'helperKindOf helper exported');

  // New server: explicit kind wins
  assert.equal(mk.isChatKindRow({ name: 'alpha-27b', kind: 'chat', chatCapable: true, servable: true, labels: [] }), true);
  assert.equal(mk.isChatModelRow({ name: 'alpha-27b', kind: 'chat', chatCapable: true, servable: true, labels: [] }), true);
  assert.equal(mk.isChatModelRow({ name: 'vision-12b', kind: 'vision', chatCapable: true, servable: true, labels: ['vision'] }), true);
  assert.equal(mk.isChatModelRow({ name: 'embed-named-chat', kind: 'chat', chatCapable: true, servable: true, labels: [] }), true, 'explicit kind=chat overrides name regex');
  for (const kind of ['drafter', 'embedding', 'reranker', 'decision', 'projector', 'control', 'system']) {
    assert.equal(mk.isChatKindRow({ name: `model-${kind}`, kind, labels: [] }), false, `kind=${kind} is not a chat-kind model`);
    assert.equal(mk.isChatModelRow({ name: `model-${kind}`, kind, labels: [] }), false, `kind=${kind} is not a listable chat model`);
    assert.equal(mk.helperKindOf({ name: `model-${kind}`, kind, labels: [] }), kind);
  }

  // Real server shape for failed / unsupported chat models: chatCapable:true, servable:false
  const failedChat = { name: 'broken-mini', sizeGB: 4.1, loaded: false, failed: true, chatCapable: true, servable: false, kind: 'chat', labels: [], maxContext: 32768, suggested: false };
  const unsupportedChat = { name: 'unsupported-mamba', sizeGB: 6.2, loaded: false, failed: false, loadProblem: 'engine_unsupported', loadProblemReason: "This model's type ('mamba2') isn't supported by the current engine yet.", chatCapable: true, servable: false, kind: 'chat', labels: [], maxContext: 65536, suggested: false };
  const failedNoKind = { name: 'failed-no-kind', sizeGB: 4.1, loaded: false, failed: true, chatCapable: true, servable: false, labels: [], maxContext: 32768, suggested: false };
  for (const row of [failedChat, unsupportedChat, failedNoKind]) {
    assert.equal(mk.isChatKindRow(row), true, `${row.name} stays classified as chat kind despite servable:false`);
    assert.equal(mk.isChatModelRow(row), false, `${row.name} is excluded from chat pickers because servable:false`);
    assert.equal(ar.isChatModel(row), true, `${row.name} remains a chat model in auto-roles`);
    assert.equal(ar.canHoldRole(row), true, `${row.name} canHoldRole remains true`);
    assert.equal(ar.offeredForRole(row), false, `${row.name} is not offeredForRole while servable:false`);
  }

  // Server without kind, with chatCapable/servable flags
  assert.equal(mk.isChatKindRow({ name: 'dspark-alpha', chatCapable: false, servable: false, labels: [] }), false);
  assert.equal(mk.isChatModelRow({ name: 'dspark-alpha', chatCapable: false, servable: false, labels: [] }), false);
  assert.equal(mk.isChatModelRow({ name: 'sidecar-only', chatCapable: true, servable: false, labels: [] }), false);
  assert.equal(mk.isChatModelRow({ name: 'embed-flagged-chat', chatCapable: true, servable: true, labels: [] }), true, 'explicit flags present: regex not applied');

  // Old server without kind or chatCapable: fallback to name/label regex
  assert.equal(mk.isChatKindRow({ name: 'text-embed-v2', labels: [] }), false);
  assert.equal(mk.isChatKindRow({ name: 'bge-rerank-v2', labels: [] }), false);
  assert.equal(mk.isChatKindRow({ name: 'plain-chat-9b', labels: [] }), true);
  assert.equal(mk.isChatModelRow({ name: 'plain-chat-9b', servable: false, labels: [] }), false);
});

test('1.2 (#248): Models tab keeps failed & unsupported (servable:false) chat models in Chat models with failure shown, excludes them from ModelPicker/tunableModels, and keeps helpers collapsed', async () => {
  const models = [
    { name: 'alpha-27b', sizeGB: 15.2, loaded: true, labels: ['vision'], maxContext: 131072, suggested: false, kind: 'chat', chatCapable: true, servable: true },
    { name: 'broken-mini', sizeGB: 4.1, loaded: false, failed: true, exitCode: 1, failedReason: 'router exit_code 1: out of memory', labels: [], maxContext: 32768, suggested: false, kind: 'chat', chatCapable: true, servable: false },
    { name: 'unsupported-chat', sizeGB: 6.2, loaded: false, failed: false, loadProblem: 'engine_unsupported', loadProblemReason: "This model's type ('mamba2') isn't supported by the current engine yet.", labels: [], maxContext: 65536, suggested: false, kind: 'chat', chatCapable: true, servable: false },
    { name: 'projector-mismatch-chat', sizeGB: 8.0, loaded: false, failed: false, loadProblem: 'projector_mismatch', loadProblemReason: null, labels: ['vision'], maxContext: 32768, suggested: false, kind: 'vision', chatCapable: true, servable: false },
    { name: 'dspark-alpha-27b', sizeGB: 0.9, loaded: false, labels: [], maxContext: 8192, suggested: false, kind: 'drafter', targetModel: 'alpha-27b', chatCapable: false, servable: false },
    { name: 'vec-index-v2', sizeGB: 0.6, loaded: true, labels: ['embedding'], maxContext: 8192, suggested: false, kind: 'embedding', chatCapable: false, servable: false, sidecarProtected: true },
    { name: 'bge-reranker-v2', sizeGB: 0.5, loaded: true, labels: ['reranker'], maxContext: 4096, suggested: false, kind: 'reranker', chatCapable: false, servable: false },
    { name: 's1-router', sizeGB: 1.1, loaded: true, labels: [], maxContext: 8192, suggested: false, kind: 'decision', system: true, chatCapable: false, servable: false },
  ];
  const handler = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/installed') return models;
    if (p === '/api/auto-roles') return { configured: true, roles: { fast: 'alpha-27b', smart: 'alpha-27b' } };
    if (p === '/api/stats') return { up: true, tokensPerSecond: null, requestCount: 0, gpuPercent: null, vramGb: null, memoryGb: 9.7 };
    if (p === '/api/models/machines') return { machines: [{ id: 'm1', builtIn: true, name: 'EngineBox', address: '10.250.0.133', services: ['chatSmart'] }], services: [{ id: 'chatSmart', mode: 'chat', machine: 'm1', host: 'm1' }] };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    await resetCaches(d);
    const { EngineSurface, tunableModels } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    assert.deepEqual(tunableModels(models).map((m) => m.name), ['alpha-27b'], 'tunableModels excludes helpers and unservable/failed/unsupported chat models');
    await d.mount(d.React.createElement(EngineSurface));
    await d.settle(150);

    // Chat models section shows healthy, failed, and unsupported chat models (and NOT helpers)
    assert.ok(d.q('[data-model="alpha-27b"]'), 'chat model visible');
    const brokenEl = d.q('[data-model="broken-mini"]');
    const unsupEl = d.q('[data-model="unsupported-chat"]');
    const projEl = d.q('[data-model="projector-mismatch-chat"]');
    assert.ok(brokenEl && brokenEl.getAttribute('data-helper') === null, 'failed chat model (servable:false) stays in Chat models');
    assert.ok(unsupEl && unsupEl.getAttribute('data-helper') === null, 'engine_unsupported chat model (servable:false) stays in Chat models');
    assert.ok(projEl && projEl.getAttribute('data-helper') === null, 'projector_mismatch vision model (servable:false) stays in Chat models');
    assert.equal(d.q('[data-model="dspark-alpha-27b"]'), null, 'helpers collapsed by default');
    assert.equal(d.q('[data-model="vec-index-v2"]'), null, 'embedding helper collapsed by default');

    // Failed and unsupported chat models show "Failed to load" and reason on the row itself
    assert.match(brokenEl.textContent, /Failed to load/i);
    assert.match(brokenEl.textContent, /out of memory/i);
    assert.match(unsupEl.textContent, /Failed to load/i);
    assert.match(unsupEl.textContent, /isn't supported by the current engine yet/i);
    assert.match(projEl.textContent, /Failed to load/i);
    assert.match(projEl.textContent, /vision projector does not match/i);

    // Expand Helper models group
    const toggle = d.q('button[aria-controls="v2-models-helpers-list"]');
    assert.ok(toggle, 'Helper models toggle button exists');
    assert.equal(toggle.getAttribute('aria-expanded'), 'false');
    await d.click(toggle);
    assert.equal(toggle.getAttribute('aria-expanded'), 'true');

    // Plain badges, no StatusDot, no RolePicker when expanded
    assert.match(d.q('[data-model="dspark-alpha-27b"]').textContent, /Speeds up alpha-27b/);
    assert.match(d.q('[data-model="vec-index-v2"]').textContent, /Search index/);
    assert.match(d.q('[data-model="bge-reranker-v2"]').textContent, /Reranker/);
    assert.match(d.q('[data-model="s1-router"]').textContent, /Decisions/);

    for (const hName of ['dspark-alpha-27b', 'vec-index-v2', 'bge-reranker-v2', 's1-router']) {
      const li = d.q(`[data-model="${hName}"]`);
      assert.equal(li.querySelector('[data-slot="status-dot"], [aria-label="running"], [aria-label="idle"], [aria-label="busy"], [aria-label="disconnected"]'), null, `${hName} has no StatusDot`);
      await d.click(li.querySelector(':scope > button'));
      await d.settle(50);
      assert.doesNotMatch(li.textContent, /Use it for|Set role/, `${hName} has no RolePicker`);
    }
  });

  // ModelPicker (useChatModels) still excludes unservable failed/unsupported chat models and helpers
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await resetCaches(d);
    const { useChatModels } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    let seen = null;
    const Probe = () => { seen = useChatModels(); return null; };
    await d.mount(d.React.createElement(Probe));
    await d.settle(150);
    assert.deepEqual(seen.models.map((m) => m.name), ['alpha-27b'], 'ModelPicker lists only servable chat models');
  });
});

// ── 1.3 Machine labels & critique #1/#2 (#249) ──────────────────────────────────────────────

test('1.3 (#249): deleted strings absent from all 9 languages, no false T3 comment, merged single card when addresses match, new & old server shapes', async () => {
  const locales = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];
  for (const loc of locales) {
    const src = read('src', 'v2', 'i18n', 'engine', `${loc}.ts`);
    assert.doesNotMatch(src, /"engine\.mach\.thisMachine"/, `${loc} deleted engine.mach.thisMachine`);
    assert.doesNotMatch(src, /"engine\.who\.thisServer"/, `${loc} deleted engine.who.thisServer`);
    assert.doesNotMatch(src, /"engine\.mach\.assignNote"/, `${loc} deleted engine.mach.assignNote`);
  }
  const connSrc = read('src', 'v2', 'surfaces', 'EngineConnections.tsx');
  assert.doesNotMatch(connSrc, /T3 Code pattern/i, 'false T3 Code pattern comment removed');

  // Duplicate merge test: built-in local machine + added EngineBox sharing address 10.250.0.133 -> SINGLE merged card
  const dupMachines = {
    machines: [
      { id: 'local', builtIn: true, name: null, address: '10.250.0.133', services: ['chatFast', 'chatSmart'] },
      { id: 'm-eng', name: 'EngineBox', address: '10.250.0.133', services: ['embedding', 'decision'] },
    ],
    services: [
      { id: 'chatFast', mode: 'chat', machine: 'local', model: 'alpha-9b' },
      { id: 'chatSmart', mode: 'chat', machine: 'local', model: 'alpha-27b' },
      { id: 'embedding', mode: 'reindex', machine: 'm-eng', model: 'vec-index-v2' },
      { id: 'decision', mode: 'runtime', machine: 'm-eng', model: 's1-router' },
    ],
    health: { services: {}, machines: { local: 'up', 'm-eng': 'up' } },
  };
  const handlerDup = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/machines') return dupMachines;
    if (p === '/api/providers') return { providers: [] };
    if (p === '/api/routing-mode') return { enabled: true, mode: 'local', cloud: { providerId: '', fast: '', smart: '', code: '' } };
    if (p === '/api/features') return { flags: { chatgptOAuth: false } };
    return undefined;
  };
  const installed = [
    { name: 'alpha-9b', sizeGB: 5.4, loaded: false, labels: [], maxContext: 65536, suggested: false },
    { name: 'alpha-27b', sizeGB: 15.2, loaded: true, labels: [], maxContext: 131072, suggested: false },
  ];
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: handlerDup }, async (d) => {
    await resetCaches(d);
    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: installed, roles: { fast: 'alpha-9b', smart: 'alpha-27b' } }));
    await d.settle(150);

    const machSec = d.q('section[aria-labelledby="v2-conn-machines"]');
    const whoSec = d.q('section[aria-labelledby="v2-conn-who"]');
    const cards = [...machSec.querySelectorAll('li')];
    assert.equal(cards.length, 1, 'built-in local and added machine sharing engine address merge into ONE card');
    assert.match(cards[0].textContent, /EngineBox/);
    assert.match(cards[0].textContent, /Fast chat/);
    assert.match(cards[0].textContent, /Search index/);
    assert.doesNotMatch(machSec.textContent, /This machine|This server|not on this page yet/i);
    assert.doesNotMatch(whoSec.textContent, /This machine|This server/i);
    assert.match(cards[0].textContent, /Status:\s*reachable/i, 'machine health status is clearly labeled');
    assert.doesNotMatch(cards[0].textContent, /\bAnswering\b/, 'unlabeled Answering copy replaced');

    assert.match(whoSec.querySelector('tr[data-service="chatSmart"]').textContent, /EngineBox/);
    assert.match(whoSec.querySelector('tr[data-service="embedding"]').textContent, /EngineBox/);
  });

  // New server shape with explicit host/where on services
  const newMachines = {
    machines: [
      { id: 'web', builtIn: true, name: 'WebHost', address: '10.250.0.10', roles: ['web'], services: ['reranker'] },
      { id: 'engine', builtIn: true, name: 'GpuNode', address: '10.250.0.133', roles: ['engine'], services: ['chatSmart'] },
    ],
    services: [
      { id: 'chatSmart', mode: 'chat', machine: 'engine', host: 'engine', where: '10.250.0.133', model: 'alpha-27b' },
      { id: 'reranker', mode: 'runtime', machine: 'web', host: 'web', where: '10.250.0.10', model: 'bge-reranker-v2' },
    ],
    health: { services: {}, machines: { web: 'up', engine: 'up' } },
  };
  const handlerNew = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/machines') return newMachines;
    if (p === '/api/providers') return { providers: [] };
    if (p === '/api/routing-mode') return { enabled: true, mode: 'local', cloud: { providerId: '', fast: '', smart: '', code: '' } };
    if (p === '/api/features') return { flags: { chatgptOAuth: false } };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: handlerNew }, async (d) => {
    await resetCaches(d);
    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: installed, roles: { fast: 'alpha-9b', smart: 'alpha-27b' } }));
    await d.settle(150);
    const machSec = d.q('section[aria-labelledby="v2-conn-machines"]');
    const whoSec = d.q('section[aria-labelledby="v2-conn-who"]');
    assert.match(whoSec.querySelector('tr[data-service="chatSmart"]').textContent, /GpuNode/);
    assert.match(whoSec.querySelector('tr[data-service="reranker"]').textContent, /WebHost/);
    assert.doesNotMatch(machSec.textContent, /This machine|This server/i);
    assert.doesNotMatch(whoSec.textContent, /This machine|This server/i);
  });
});

// ── 1.4 Telemetry strip (#250) ──────────────────────────────────────────────────────────────

test('1.4 (#250): TelemetryStrip prefixes engine host from machines data, renames RAM to Engine process memory, replaces — with GPU: not measured yet + tooltip, and labels idle clearly', async () => {
  const handler = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/installed') return [{ name: 'alpha-27b', sizeGB: 15.2, loaded: true, labels: [], maxContext: 131072, suggested: false }];
    if (p === '/api/auto-roles') return { configured: true, roles: { fast: 'alpha-27b', smart: 'alpha-27b' } };
    if (p === '/api/stats') return { up: true, tokensPerSecond: null, timeToFirstToken: null, requestCount: 0, cpuPercent: null, gpuPercent: null, vramGb: null, memoryGb: 9.7 };
    if (p === '/api/models/machines') return {
      machines: [{ id: 'm-gpu', builtIn: true, name: 'NodeBeta', address: '10.250.0.133', roles: ['engine'], services: ['chatSmart'] }],
      services: [{ id: 'chatSmart', mode: 'chat', machine: 'm-gpu', host: 'm-gpu' }],
    };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    await resetCaches(d);
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface));
    await d.settle(150);

    const text = d.text();
    assert.match(text, /NodeBeta · Engine up/, 'prefixed with dynamic engine host name from machines data');
    assert.match(text, /Engine process memory/, 'RAM cell renamed to Engine process memory');
    assert.match(text, /RAM 9\.7 GB/);
    assert.match(text, /GPU: not measured yet/, 'bare dash replaced with plain text');
    assert.match(text, /No active reply/, 'bare idle badge replaced with plain label');
    const gpuTip = d.qa('[title]').find((el) => /GPU: not measured yet/.test(el.textContent));
    assert.ok(gpuTip && gpuTip.getAttribute('title').length > 10, 'GPU not measured cell carries an explanatory tooltip');
  });
});

// ── 1.5 Cloud routing warning + local fallback (#251) ───────────────────────────────────────

test('1.5 (#251): WhoAnswers and Settings > Privacy warn when routed cloud model is not offered on the connected account, and WhoAnswers shows local fallback under every cloud row', async () => {
  const providers = [{ id: 'p-gpt', label: 'ChatGPT', baseUrl: 'https://chatgpt.invalid', kind: 'chatgpt-oauth' }];
  const routing = { enabled: true, mode: 'hybrid', storedMode: 'hybrid', whenSensitive: 'ask', allowed: ['local', 'hybrid', 'cloud'], cloud: { providerId: 'p-gpt', fast: 'qa-gpt-a', smart: 'gpt-missing-model', code: '' } };
  const machines = {
    machines: [{ id: 'engine', builtIn: true, name: 'NodeBeta', address: '10.250.0.133', roles: ['engine'], services: ['chatFast', 'chatSmart'] }],
    services: [
      { id: 'chatFast', mode: 'chat', machine: 'engine', host: 'engine', model: 'alpha-9b' },
      { id: 'chatSmart', mode: 'chat', machine: 'engine', host: 'engine', model: 'alpha-27b' },
    ],
    health: { services: {}, machines: { engine: 'up' } },
  };
  const handler = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { chatgptOAuth: true } };
    if (p === '/api/providers') return { providers };
    if (p === '/api/providers/chatgpt') return { state: 'connected', account: { email: 'tester@example.com', plan: 'Plus' } };
    if (p === '/api/providers/chatgpt/models') return { models: ['qa-gpt-a', 'qa-gpt-b'] };
    if (p === '/api/routing-mode') return routing;
    if (p === '/api/models/machines') return machines;
    if (p === '/api/chat-framing/preferences') return { autoAccept: false, keepReasoningTraces: false };
    if (p === '/api/chat-vault-mirror') return { available: false, enabled: false };
    return undefined;
  };

  // WhoAnswers check
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler }, async (d) => {
    await resetCaches(d);
    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: [], roles: { fast: 'alpha-9b', smart: 'alpha-27b' } }));
    await d.settle(150);

    const smartRow = d.q('tr[data-service="chatSmart"]').textContent;
    const fastRow = d.q('tr[data-service="chatFast"]').textContent;
    assert.match(smartRow, /gpt-missing-model/);
    assert.match(smartRow, /Not offered on this account — pick another/);
    assert.match(smartRow, /else:\s*alpha-27b on NodeBeta/);

    assert.match(fastRow, /qa-gpt-a/);
    assert.doesNotMatch(fastRow, /Not offered on this account/);
    assert.match(fastRow, /else:\s*alpha-9b on NodeBeta/);
  });

  // Settings > Privacy check
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await resetCaches(d);
    const { PrivacyPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
    await d.mount(d.React.createElement(PrivacyPane));
    await d.settle(150);

    assert.match(d.text(), /gpt-missing-model/);
    assert.match(d.text(), /Not offered on this account — pick another/);
  });
});

// ── Nextcloud (#252) ────────────────────────────────────────────────────────────────────────

test('Nextcloud (#252): legacy Nextcloud card is removed from ConnectorsSection while Google Drive stays', async () => {
  const handler = (rel) => {
    if (rel === '/api/connectors') {
      return {
        connectors: [
          { id: 'gdrive', state: 'disconnected', email: null, tools: [], backup: null },
          { id: 'nextcloud', state: 'not-configured', account: null, baseUrl: null, boxes: [], tools: [] },
        ],
      };
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await resetCaches(d);
    const { ConnectorsSection } = await d.ssr('/src/v2/shell/ConnectorsSection.tsx');
    await d.mount(d.React.createElement(ConnectorsSection));
    await d.settle(120);

    assert.ok(d.q('[data-connector="gdrive"]'), 'Google Drive card remains');
    assert.equal(d.q('[data-connector="nextcloud"]'), null, 'legacy Nextcloud card is gone');
    assert.doesNotMatch(d.text(), /Nextcloud/);
  });
});

// ── R1: ChatGPT transient fetch failure & non-admin PrivacyPane guard ───────────────────────

test('R1 (#251): transient /api/providers/chatgpt/models failure leaves models unknown (no false warning) and non-admin PrivacyPane never probes ChatGPT routes', async () => {
  const providers = [{ id: 'p-gpt', label: 'ChatGPT', baseUrl: 'https://chatgpt.invalid', kind: 'chatgpt-oauth' }];
  const routing = { enabled: true, mode: 'hybrid', storedMode: 'hybrid', whenSensitive: 'ask', allowed: ['local', 'hybrid', 'cloud'], cloud: { providerId: 'p-gpt', fast: 'qa-gpt-a', smart: 'qa-gpt-b', code: '' } };
  const machines = {
    machines: [{ id: 'engine', builtIn: true, name: 'NodeBeta', address: '10.250.0.133', roles: ['engine'], services: ['chatFast', 'chatSmart'] }],
    services: [
      { id: 'chatFast', mode: 'chat', machine: 'engine', host: 'engine', model: 'alpha-9b' },
      { id: 'chatSmart', mode: 'chat', machine: 'engine', host: 'engine', model: 'alpha-27b' },
    ],
    health: { services: {}, machines: { engine: 'up' } },
  };
  const failingModelsHandler = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { chatgptOAuth: true } };
    if (p === '/api/providers') return { providers };
    if (p === '/api/providers/chatgpt') return { state: 'connected', account: { email: 'tester@example.com', plan: 'Plus' } };
    if (p === '/api/providers/chatgpt/models') return json({ error: 'transient upstream failure' }, 500);
    if (p === '/api/routing-mode') return routing;
    if (p === '/api/models/machines') return machines;
    if (p === '/api/chat-framing/preferences') return { autoAccept: false, keepReasoningTraces: false };
    if (p === '/api/chat-vault-mirror') return { available: false, enabled: false };
    return undefined;
  };

  // Admin: transient 500 on /api/providers/chatgpt/models -> models stays null (no false warning in WhoAnswers or PrivacyPane)
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: failingModelsHandler }, async (d) => {
    await resetCaches(d);
    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: [], roles: { fast: 'alpha-9b', smart: 'alpha-27b' } }));
    await d.settle(150);
    assert.doesNotMatch(d.text(), /Not offered on this account/, 'WhoAnswers shows no false warning on transient fetch error');
  });

  await withDom(server, { role: 'admin', hash: '#/chat', handler: failingModelsHandler }, async (d) => {
    await resetCaches(d);
    const { PrivacyPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
    await d.mount(d.React.createElement(PrivacyPane));
    await d.settle(150);
    assert.doesNotMatch(d.text(), /Not offered on this account/, 'PrivacyPane shows no false warning on transient fetch error');
  });

  // Member: PrivacyPane never calls /api/providers or /api/providers/chatgpt*
  await withDom(server, { role: 'member', hash: '#/chat', handler: failingModelsHandler }, async (d) => {
    await resetCaches(d);
    const { PrivacyPane } = await d.ssr('/src/v2/shell/SettingsPanes.tsx');
    await d.mount(d.React.createElement(PrivacyPane));
    await d.settle(150);
    const paths = d.requests.map((r) => r.url.split('?')[0]);
    assert.equal(paths.some((p) => p.startsWith('/api/providers')), false, `member PrivacyPane must not probe provider/chatgpt routes (got ${paths.join(', ')})`);
  });
});

// ── R2: EngineLive merges duplicate machines and uses machineDisplayName ────────────────────

test('R2 (#249): EngineLive merges duplicate built-in/added machines and names cards with machineDisplayName', async () => {
  const models = [
    { name: 'alpha-27b', sizeGB: 15.2, loaded: true, labels: [], maxContext: 131072, suggested: false },
  ];
  const dupMachines = {
    machines: [
      { id: 'local', builtIn: true, name: null, address: '10.250.0.133', services: ['chatSmart'] },
      { id: 'm-gpu', name: 'GpuNode', address: '10.250.0.133', services: ['embedding'] },
    ],
    services: [
      { id: 'chatSmart', mode: 'chat', machine: 'local', model: 'alpha-27b' },
      { id: 'embedding', mode: 'reindex', machine: 'm-gpu', model: 'vec-index-v2' },
    ],
    health: { services: {}, machines: { local: 'up', 'm-gpu': 'up' } },
  };
  const mkHandler = (mach) => (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/models/installed') return models;
    if (p === '/api/auto-roles') return { configured: true, roles: { fast: 'alpha-27b', smart: 'alpha-27b' } };
    if (p === '/api/stats') return { up: true, tokensPerSecond: null, requestCount: 1, gpuPercent: null, vramGb: 16.0, memoryGb: 18.0 };
    if (p === '/api/models/machines') return mach;
    if (p === '/api/models/inference-budget') return { budgetGib: 24, source: 'deployment', defaultGib: 24, minGib: 4, maxGib: 96 };
    if (p === '/api/models/assignments') return { admin: true, services: [] };
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: mkHandler(dupMachines) }, async (d) => {
    await resetCaches(d);
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models }));
    await d.settle(150);

    const cards = d.qa('[data-machine]');
    assert.equal(cards.length, 1, 'EngineLive merges duplicate built-in and added machines sharing an address into 1 card');
    assert.match(cards[0].textContent, /GpuNode/, 'merged card uses the named machine display name');
    assert.match(cards[0].textContent, /alpha-27b/);
    assert.match(cards[0].textContent, /vec-index-v2/);
    assert.ok(cards[0].querySelector('[role="img"][aria-label^="Memory on GpuNode"]'), 'merged built-in card retains memory bar under GpuNode');
  });

  // Unnamed built-in machine with an address uses host from address via machineDisplayName
  const addrOnly = {
    machines: [{ id: 'local', builtIn: true, name: null, address: '10.250.0.133', services: ['chatSmart'] }],
    services: [{ id: 'chatSmart', mode: 'chat', machine: 'local', model: 'alpha-27b' }],
    health: { services: {}, machines: { local: 'up' } },
  };
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: mkHandler(addrOnly) }, async (d) => {
    await resetCaches(d);
    const { EngineLive } = await d.ssr('/src/v2/surfaces/EngineLive.tsx');
    await d.mount(d.React.createElement(EngineLive, { isAdmin: true, models }));
    await d.settle(150);

    const cards = d.qa('[data-machine]');
    assert.equal(cards.length, 1);
    assert.match(cards[0].textContent, /10\.250\.0\.133/, 'MachineCard falls back to host from address via machineDisplayName');
  });
});
