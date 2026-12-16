'use strict';
// The model picker's capability tiers: grouping, ordering inside a tier, the collapsed System & Draft group, the badge rules, the search box that
// appears on a long list, and a scan of the new words for provider names and internal codenames. The client holds no list of model names (owner
// order, no-old-names.test.cjs): every tier and badge comes from the row or from a size rule, and these tests pin that down with the catalogue's real
// ids and file sizes. jsdom through Vite SSR with a fetch stub (not a real browser; layout is covered by the browser proof in the PR).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const row = (name, extra = {}) => ({ name, sizeGB: 4.2, loaded: false, labels: [], maxContext: 32768, suggested: false, ...extra });
// The catalogue's ids with their file sizes (GB), and the tier the size rule puts each in.
const CATALOGUE = [
  ['Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS', 88, 'frontier'],
  ['Qwen4-35B-A3B-UD-Q4_K_XL', 20.4, 'flagship'], ['Qwen4-35B-A3B-UD-Q6_K_XL', 28.6, 'flagship'], ['Qwen4-35B-A3B-Q8_0', 36.5, 'flagship'],
  ['Looped-Qwen4-35B-A3B-UD-Q4_K_XL', 20.4, 'flagship'], ['Qwen3.6-35B-A3B-UD-Q4_K_XL', 20.1, 'flagship'],
  ['Qwen3.8-27B-UD-Q4_K_XL', 17.1, 'balanced'],
  ['gemma-4-26B_q4_0-it', 15.2, 'balanced'], ['Ternary-Bonsai-2.5-27B-Q2_0', 8.4, 'balanced'], ['Inkling-2-Mini-UD-Q4_K_M', 12.3, 'balanced'],
  ['Qwen3.5-4B-UD-Q6_K_XL', 4.1, 'swift'], ['Qwen3.5-4B-UD-Q8_K_XL', 5.4, 'swift'], ['gemma-4-E4B-it-qat-UD-Q4_K_XL', 5.1, 'swift'],
  ['Dory1.0-4B-Q5_K_M', 3.2, 'swift'], ['LFM3-Omni-2B-Q8_0', 2.4, 'swift'],
  ['Qwen3.8-27B-DFlash2-BF16', 54, 'system'], ['Qwen3.8-27B-DFlash2-Q8_0', 1.2, 'system'], ['dspark-Inkling-2-Mini-Q8_0', 0.9, 'system'],
  ['DMTP-Qwen4-35B-A3B-Q8_0', 1.1, 'system'], ['embeddinggemma-2-Q8_0', 0.4, 'system'],
];

test('every id in the catalogue lands in the tier its size and role give it, with no list of names in the client', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/model-tiers.ts');
  for (const [id, sizeGB, tier] of CATALOGUE) {
    const t = m.tierModel(row(id, { sizeGB }));
    assert.equal(t.tier, tier, `${id} is ${tier}`);
    assert.notEqual(t.source, 'server');
  }
  const src = fs.readFileSync(path.join(__dirname, '..', '..', 'src/v2/lib/model-tiers.ts'), 'utf8');
  assert.equal(/qwen|gemma|inkling|lfm|bonsai|dory/i.test(src), false, 'the tier rules name no model');
});

test('tiers come out in order, rows inside a tier smaller file first, equal sizes in the server order', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/model-tiers.ts');
  const rows = CATALOGUE.filter(([id]) => !/^(Looped|DMTP|Qwen3.8-27B-DFlash2-BF16)/.test(id)).map(([id, sizeGB]) => row(id, { sizeGB })).reverse();
  const groups = m.groupModels(rows);
  assert.deepEqual(groups.map((g) => g.tier), ['frontier', 'flagship', 'balanced', 'swift', 'system']);
  const ids = (tier) => groups.find((g) => g.tier === tier).rows.map((r) => r.model.name);
  assert.deepEqual(ids('flagship'), ['Qwen3.6-35B-A3B-UD-Q4_K_XL', 'Qwen4-35B-A3B-UD-Q4_K_XL', 'Qwen4-35B-A3B-UD-Q6_K_XL', 'Qwen4-35B-A3B-Q8_0']);
  assert.deepEqual(ids('balanced'), ['Ternary-Bonsai-2.5-27B-Q2_0', 'Inkling-2-Mini-UD-Q4_K_M', 'gemma-4-26B_q4_0-it', 'Qwen3.8-27B-UD-Q4_K_XL']);
  assert.deepEqual(ids('swift'), ['LFM3-Omni-2B-Q8_0', 'Dory1.0-4B-Q5_K_M', 'Qwen3.5-4B-UD-Q6_K_XL', 'gemma-4-E4B-it-qat-UD-Q4_K_XL', 'Qwen3.5-4B-UD-Q8_K_XL']);
  assert.deepEqual(ids('system'), ['embeddinggemma-2-Q8_0', 'dspark-Inkling-2-Mini-Q8_0', 'Qwen3.8-27B-DFlash2-Q8_0']);
  const same = m.groupModels([row('Zeta-3B', { sizeGB: 2 }), row('Alpha-3B', { sizeGB: 2 }), row('Mid-3B', { sizeGB: null })]).flatMap((g) => g.rows.map((r) => r.model.name));
  assert.deepEqual(same, ['Zeta-3B', 'Alpha-3B', 'Mid-3B'], 'no size difference: the server order');
  assert.deepEqual(m.groupModels([]), []);
});

test('placement by size and role: parameter count in the id first, file size otherwise, kind and helper names make System & Draft', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/model-tiers.ts');
  const at = (r) => m.tierModel(r).tier;
  assert.equal(at(row('Brand-New-120B-Q4', { sizeGB: 70 })), 'frontier');
  assert.equal(at(row('Brand-New-32B-Q4', { sizeGB: 19 })), 'flagship');
  assert.equal(at(row('Brand-New-14B-Q4', { sizeGB: 8 })), 'balanced');
  assert.equal(at(row('Brand-New-3B-Q4', { sizeGB: 2 })), 'swift');
  assert.equal(at(row('Mystery', { sizeGB: 20 })), 'flagship', 'no size in the name: estimated from the file');
  assert.equal(at(row('Mystery', { sizeGB: 5 })), 'swift');
  assert.equal(at(row('Mystery', { sizeGB: null })), 'balanced', 'no size at all: the middle tier');
  assert.equal(at(row('Brand-New-9B', { kind: 'embedding', sizeGB: 1 })), 'system', 'the server\'s own kind wins');
  assert.equal(at(row('Odd-Helper', { kind: 'drafter' })), 'system');
  assert.equal(at(row('Whatever', { system: true })), 'system');
  assert.equal(at(row('Some-Chat-35B', { kind: 'chat', sizeGB: 20 })), 'flagship');
  assert.equal(at(row('Some-DFlash2-35B', { kind: 'chat', sizeGB: 20 })), 'system', 'a speculative-decoding helper by its id, even from a server that sends no helper kind');
  assert.equal(at(row('Some-35B-DMTPX')), 'flagship', 'the helper words count only as a whole id part');
});

test('what the server says about a row wins: a valid tier, a complete capability list; anything else is ignored', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/model-tiers.ts');
  const t = m.tierModel(row('Some-Chat-3B', { tier: 'frontier' }));
  assert.deepEqual([t.tier, t.source], ['frontier', 'server']);
  assert.equal(m.tierModel(row('Some-Chat-3B', { tier: 'platinum' })).source, 'size', 'a tier we do not know is ignored');
  assert.equal(m.tierModel(row('Some-Chat-3B', { tier: 7 })).tier, 'swift');
  assert.equal(m.tierModel(row('Odd-Helper', { kind: 'drafter', tier: 'swift' })).tier, 'system', 'a helper kind is never offered as a chat tier');
  assert.deepEqual(m.tierModel(row('Some-Chat-3B', { capabilities: ['vision', 'tools'] })).badges, ['vision', 'tools']);
  assert.deepEqual(m.tierModel(row('Some-Chat-3B', { capabilities: ['reasoning', 'multi-agent', 42] })).badges, ['reasoning', 'multiAgent']);
  assert.deepEqual(m.tierModel(row('Some-Chat-3B', { capabilities: [] })).badges, []);
  assert.deepEqual(m.tierModel(row('Some-Chat-3B', { capabilities: 'tools' })).badges, [], 'a list that is not a list is not read');
});

test('badge rules: Vision from the row, Looped Depth from the row only, the rest from the capability list, system rows none, fixed order', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/model-tiers.ts');
  const badges = (r) => m.tierModel(r).badges;
  const loop = { available: true, maxDepth: 3, defaultDepth: 1 };
  const all = ['vision', 'tools', 'reasoning', 'multi-agent'];
  assert.deepEqual(badges(row('Some-35B', { loopAdapter: loop, capabilities: all })), ['vision', 'tools', 'reasoning', 'loopedDepth', 'multiAgent']);
  assert.deepEqual(badges(row('Some-35B', { loopAdapter: loop })), ['loopedDepth'], 'no capability list: only what the row itself proves');
  assert.deepEqual(badges(row('Some-35B', { labels: ['vision'] })), ['vision'], 'a vision label from the server');
  assert.deepEqual(badges(row('Some-35B', { kind: 'vision' })), ['vision']);
  assert.deepEqual(badges(row('Some-35B')), [], 'nothing proven, nothing shown');
  assert.ok(!badges(row('Looped-Some-35B')).includes('loopedDepth'), 'a name saying "looped" is not proof; the engine\'s loopAdapter is');
  for (const bad of [undefined, null, {}, { available: false, maxDepth: 3 }, { available: 'true', maxDepth: 3 }, { available: true }, { available: true, maxDepth: 1 }, { available: true, maxDepth: 2.5 }]) {
    assert.ok(!badges(row('Some-35B', { loopAdapter: bad })).includes('loopedDepth'), `no badge for ${JSON.stringify(bad)}`);
  }
  assert.deepEqual(badges(row('embeddinggemma-2-Q8_0', { loopAdapter: loop, labels: ['vision'], capabilities: all })), [], 'System & Draft rows carry no badges');
});

test('the loop adapter is read strictly, and fetchInstalledModels keeps only a valid one', async () => {
  const la = await server.ssrLoadModule('/src/shared/loop-adapter.ts');
  assert.equal(la.LOOP_DEPTH_FIELD, 'loop_depth');
  assert.deepEqual(la.readLoopAdapter({ available: true, maxDepth: 3, defaultDepth: 1 }), { available: true, maxDepth: 3, defaultDepth: 1 });
  assert.deepEqual(la.readLoopAdapter({ available: true, maxDepth: 3, defaultDepth: 9 }), { available: true, maxDepth: 3, defaultDepth: 1 }, 'a default out of range is 1');
  assert.equal(la.readLoopAdapter({ available: true, maxDepth: 99 }).maxDepth, 6, 'capped');
  assert.equal(la.readLoopAdapter('yes'), null);
  const rows = [row('A-3B', { loopAdapter: { available: true, maxDepth: 3, defaultDepth: 1 } }), row('B-3B', { loopAdapter: { available: false, maxDepth: 3, defaultDepth: 1 } }), row('C-3B')];
  await withDom(server, { hash: '#/', handler: (rel) => (rel === '/api/models/installed' ? rows : undefined) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const got = await (await d.ssr('/src/shared/api.ts')).fetchInstalledModels();
    const by = Object.fromEntries(got.map((r) => [r.name, r]));
    assert.deepEqual(by['A-3B'].loopAdapter, { available: true, maxDepth: 3, defaultDepth: 1 });
    assert.equal('loopAdapter' in by['B-3B'], false);
    assert.equal('loopAdapter' in by['C-3B'], false);
  });
});

test('parameter hints come from the id: total, and active for a mixture-of-experts name', async () => {
  const m = await server.ssrLoadModule('/src/v2/lib/model-tiers.ts');
  assert.deepEqual(m.paramsHint('Qwen4-35B-A3B-UD-Q4_K_XL'), { total: '35B', active: '3B' });
  assert.deepEqual(m.paramsHint('gemma-4-26B_q4_0-it'), { total: '26B', active: null });
  assert.deepEqual(m.paramsHint('gemma-4-E4B-it-qat-UD-Q4_K_XL'), { total: '4B', active: null });
  assert.deepEqual(m.paramsHint('Dory1.0-4B-Q5_K_M'), { total: '4B', active: null });
  assert.deepEqual(m.paramsHint('LFM3-1.7B-Q8_0'), { total: '1.7B', active: null });
  assert.equal(m.paramsHint('Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS'), null);
  assert.equal(m.paramsHint('Inkling-2-Mini-UD-Q4_K_M'), null);
});

// ── The picker itself ────────────────────────────────────────────────────────────────────────────────────────────────────

const CAPS = ['tools', 'reasoning', 'multi-agent'];
const MIX = [
  row('Qwen3.5-4B-UD-Q6_K_XL', { sizeGB: 4.1, labels: ['vision'], capabilities: ['vision', 'tools', 'reasoning'] }),
  row('Qwen4-35B-A3B-UD-Q4_K_XL', { sizeGB: 20, maxContext: 131072, loaded: true, loopAdapter: { available: true, maxDepth: 3, defaultDepth: 1 }, capabilities: CAPS }),
  row('gemma-4-26B_q4_0-it', { sizeGB: 15 }),
  row('Qwen3.8-Flash-Next-GSQ-RCO-IQ3_XXS', { sizeGB: 90 }),
  row('Qwen3.8-27B-DFlash2-Q8_0', { sizeGB: 1 }),
];
function world(models) {
  return (rel, method) => {
    if (rel === '/api/models/installed') return models;
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    if (rel === '/api/providers') return { providers: [] };
    if (rel === '/api/auto-roles') return { configured: true, roles: {}, machineModels: [] };
    return method === 'GET' ? undefined : { ok: true };
  };
}
async function openPicker(d, picks) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ModelPicker, { chatModel: { choice: null, onChoose: (c) => picks.push(c) } })));
  await d.settle(150);
  await d.click(d.q('button[aria-label^="Model "]'));
  await d.waitFor(() => d.q('[data-slot="popover-content"] [role="menuitemradio"]'), { what: 'the model list' });
}

test('TierGroups renders tiers with headings, smaller first, badges and parameter hints; System & Draft is collapsed', async () => {
  await withDom(server, { hash: '#/', handler: world(MIX) }, async (d) => {
    const { TierGroups, ModelBadges, useParamsText } = await d.ssr('/src/v2/components/ModelTierRows.tsx');
    const { displayNamer } = await d.ssr('/src/shared/model-display-name.ts');
    const E = d.React.createElement;
    const labelFor = displayNamer(MIX.map((m) => m.name));
    const Harness = () => {
      const paramsOf = useParamsText();
      return E('div', { 'data-slot': 'popover-content' },
        E(TierGroups, {
          models: MIX,
          nameOf: labelFor,
          renderRow: (item) => E('button', { key: item.model.name, type: 'button', role: 'menuitemradio' },
            E('span', null, E('span', null, labelFor(item.model.name)), ' ', paramsOf(item.model.name), ' ', item.model.maxContext ? `${Math.round(item.model.maxContext / 1024)}K context` : ''),
            E(ModelBadges, { item }),
          ),
        }),
      );
    };
    await d.mount(E(Harness));
    const groups = d.qa('[data-slot="popover-content"] [data-tier]').map((g) => g.getAttribute('data-tier'));
    assert.deepEqual(groups, ['frontier', 'flagship', 'balanced', 'swift', 'system']);
    const headings = d.qa('[data-slot="popover-content"] [data-tier] > p').map((p) => p.textContent);
    assert.deepEqual(headings, ['Frontier', 'Flagship', 'Balanced', 'Swift']);
    const flagship = d.q('[data-tier="flagship"] [role="menuitemradio"]');
    assert.match(flagship.textContent, /Qwen4-35B-A3B/);
    assert.match(flagship.textContent, /35B · 3B active/);
    assert.match(flagship.textContent, /128K context/);
    assert.deepEqual([...flagship.querySelectorAll('[data-badge]')].map((b) => b.textContent), ['Tools', 'Reasoning', 'Looped Depth', 'Multi-Agent']);
    const swift = d.q('[data-tier="swift"] [role="menuitemradio"]');
    assert.deepEqual([...swift.querySelectorAll('[data-badge]')].map((b) => b.textContent), ['Vision', 'Tools', 'Reasoning']);
    assert.equal(d.q('[data-tier="balanced"] [data-badge]'), null, 'a row with no proof wears no badge');
    const toggle = d.q('[data-tier="system"] button');
    assert.equal(toggle.getAttribute('aria-expanded'), 'false');
    assert.match(toggle.textContent, /System & Draft · 1/);
    assert.equal(d.qa('[data-tier="system"] [role="menuitemradio"]').length, 0);
    await d.click(toggle);
    assert.equal(toggle.getAttribute('aria-expanded'), 'true');
    assert.equal(d.qa('[data-tier="system"] [role="menuitemradio"]').length, 1);
  });
});

test('picking a row chooses that model, and the arrow keys walk Auto then every compact row in order', async () => {
  const picks = [];
  await withDom(server, { hash: '#/', handler: world(MIX) }, async (d) => {
    await openPicker(d, picks);
    const items = () => d.qa('[role="menu"] [role="menuitemradio"], [role="menu"] [role="menuitem"]');
    const names = items().map((i) => i.querySelector('span span')?.textContent?.trim());
    assert.equal(names[0], 'Auto');
    assert.ok(names.includes('Qwen4-35B-A3B'));
    assert.ok(!names.some((n) => /dflash/i.test(n || '')), 'system/draft hidden until searched');
    items()[0].focus();
    const press = async (key) => d.act(async () => { d.w.document.activeElement.dispatchEvent(new d.w.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); });
    await press('ArrowDown');
    assert.equal(d.w.document.activeElement, items()[1]);
    await press('End');
    assert.equal(d.w.document.activeElement, items().at(-1));
    await press('Home');
    assert.equal(d.w.document.activeElement, items()[0]);
    const target = items().find((i) => /Qwen4-35B-A3B/.test(i.textContent));
    await d.click(target);
    assert.equal(picks.length, 1);
    assert.equal(picks[0].model, 'Qwen4-35B-A3B-UD-Q4_K_XL');
  });
});

test('the compact picker always includes the search box, finds draft models when searched, and reports no match', async () => {
  await withDom(server, { hash: '#/', handler: world(MIX) }, async (d) => {
    await openPicker(d, []);
    const box = d.q('[data-slot="popover-content"] input[type="search"]');
    assert.ok(box, 'search box is always present in the compact 3-column popover');
    assert.equal(box.getAttribute('aria-label'), 'Search models');
    await d.setValue(box, 'dflash');
    await d.settle(50);
    assert.equal(d.qa('[data-slot="popover-content"] [role="menuitemradio"]').length, 1, 'only the draft match is listed');
    await d.setValue(box, 'zzzz');
    await d.settle(50);
    assert.match(d.q('[data-slot="popover-content"]').textContent, /No models match/);
  });
});

test('the new words name no provider and no internal codename (strings, labels, tooltips and the new code)', () => {
  const BANNED = /\b(OpenAI|Anthropic|Google|Gemini|Meta|Alibaba|Microsoft|Mistral|Neon|Hydrogen|Carbon|Fable|Hermes|Claude|ChatGPT|NVIDIA|Strata)\b/i;
  const root = path.join(__dirname, '..', '..');
  for (const f of ['src/v2/lib/model-tiers.ts', 'src/v2/components/ModelTierRows.tsx', 'src/shared/loop-adapter.ts']) {
    const text = fs.readFileSync(path.join(root, f), 'utf8');
    const hit = BANNED.exec(text);
    assert.equal(hit, null, `${f} mentions ${hit && hit[0]}`);
  }
  for (const file of fs.readdirSync(path.join(root, 'src/v2/i18n/chat'))) {
    if (!file.endsWith('.ts') || file === 'index.ts') continue;
    const text = fs.readFileSync(path.join(root, 'src/v2/i18n/chat', file), 'utf8');
    for (const m of text.matchAll(/"chat\.model\.(tier|badge|paramsActive|search|noMatch)[^"]*": "([^"]*)"/g)) assert.equal(BANNED.test(m[2]), false, `${file}: "${m[2]}"`);
  }
});
