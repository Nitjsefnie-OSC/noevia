'use strict';
// web#319: the toolbox lists a member sees (assistant settings, the Diary's extra tool sets, the Agents tool list) name each
// built-in box from the #615 catalogue by its id, never from the server's raw label, so a retired product name the server
// still sends ("Nextcloud Files") is not shown. A third party's own box keeps exactly what the server sent.
// Rendered in jsdom through Vite's SSR pipeline (tests/client/v2-dom-harness.cjs); layout is checked in real Chrome.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { catalogue, LOCALES } = require('./i18n-catalogue.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

// An older server (before #4511) still sends "Nextcloud …" labels: the page words these boxes by id.
const BOXES = [
  { id: 'nextcloud-files', label: 'Nextcloud Files', description: 'Nextcloud Files: browse and read files', source: 'mcp', inApp: true, toolCount: 4, estTokens: 400 },
  { id: 'nextcloud-sharing', label: 'Nextcloud Sharing', description: 'Nextcloud Sharing: manage shares', source: 'mcp', inApp: true, toolCount: 2, estTokens: 200 },
  { id: 'acme-crm', label: 'Acme CRM', description: 'Look up customers in Acme', source: 'mcp', toolCount: 3, estTokens: 300 },
];
const handler = (rel) => {
  if (rel === '/api/toolboxes') return { toolboxes: BOXES, mcp: { enabled: true } };
  if (rel.startsWith('/api/toolboxes/permitted')) {
    return { mode: 'chat', boxes: BOXES.map((b) => ({ id: b.id, label: b.label, description: b.description, source: b.source, inApp: b.inApp, state: 'available', reason: null, active: true, tools: [] })) };
  }
  if (rel === '/api/diary/context') {
    return { project: { id: 'diary-extras', name: 'Diary extras', goal: '', instructions: '', memories: [], routing: 'auto', toolboxes: ['core'], projectFolder: 'Noevia/Diary extras', files: [] } };
  }
  return undefined;
};
const sw = (d, label) => !!d.q(`button[role=switch][aria-label="${label}"]`);

test('assistant settings: built-in boxes are named from the catalogue, never "Nextcloud"; a third-party box keeps its server label', async () => {
  await withDom(server, { role: 'member', hash: '#/assistants', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AssistantForm } = await d.ssr('/src/v2/surfaces/AssistantForm.tsx');
    const specialist = { id: 'cw1', name: 'Writer', glyph: '✎', tint: 'primary', brief: 'Keep notes tidy.', projectId: 'pj1', chatId: 'ch1', spaces: [], defaultSpace: null, toolboxes: [], createdAt: 1, updatedAt: 1 };
    await d.mount(d.React.createElement(AssistantForm, { mode: { kind: 'edit', record: { revision: 1, specialist } }, spaces: [], onSaved() {}, onClose() {} }));
    await d.waitFor(() => sw(d, 'Acme CRM'), { timeout: 15000, what: 'the assistant toolbox list' });
    const list = d.q('button[role=switch][aria-label="Acme CRM"]').closest('ul');
    const names = [...list.querySelectorAll('li')].map((li) => li.querySelector('span span').textContent);
    assert.deepEqual(names, ['Files', 'File sharing', 'Acme CRM']);
    assert.equal(sw(d, 'Files'), true, 'the switch is named Files');
    assert.equal(sw(d, 'File sharing'), true, 'the switch is named File sharing');
    assert.equal(/Nextcloud/.test(list.textContent), false, `no Nextcloud in: ${list.textContent}`);
    assert.equal(list.textContent.includes('Look up customers in Acme'), true, 'the third-party description is the server\'s');
  });
});

test('Diary extras (the project toolbox list): built-in boxes are named from the catalogue, never "Nextcloud"', async () => {
  await withDom(server, { role: 'member', hash: '#/diary/extras', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { DiaryExtras } = await d.ssr('/src/v2/surfaces/DiaryExtras.tsx');
    await d.mount(d.React.createElement(DiaryExtras));
    await d.waitFor(() => sw(d, 'Acme CRM'), { timeout: 15000, what: 'the extras toolbox list' });
    const list = d.q('button[role=switch][aria-label="Acme CRM"]').closest('ul');
    assert.equal(sw(d, 'Files'), true);
    assert.equal(sw(d, 'File sharing'), true);
    assert.equal(/Nextcloud/.test(list.textContent), false, `no Nextcloud in: ${list.textContent}`);
    assert.equal(list.textContent.includes('Acme CRM'), true, 'a third-party box keeps its server label');
  });
});

test('Agents > Access: the live tool list names built-in boxes from the catalogue, never "Nextcloud"', async () => {
  await withDom(server, { role: 'member', hash: '#/agents', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AccessTab } = await d.ssr('/src/v2/surfaces/Agents.tsx');
    await d.mount(d.React.createElement(AccessTab, { lean: true }));
    await d.waitFor(() => d.text().includes('Acme CRM'), { timeout: 15000, what: 'the live tool list' });
    const text = d.text();
    const names = d.qa('section span.block.truncate.text-sm').map((n) => n.textContent);
    assert.deepEqual(names, ['Files', 'File sharing', 'Acme CRM']);
    assert.equal(/Nextcloud/.test(text), false, `no Nextcloud in: ${text}`);
  });
});

test('toolboxCopy: no toolbox.label.* value in any locale names Nextcloud, and the two file boxes read as plain words', async () => {
  for (const loc of LOCALES) {
    const cat = catalogue(loc);
    const labels = Object.entries(cat).filter(([k]) => k.startsWith('toolbox.label.'));
    assert.equal(labels.length > 0, true, `${loc} has toolbox labels`);
    for (const [k, v] of labels) assert.equal(/nextcloud/i.test(v), false, `${loc} ${k} = ${v}`);
    for (const id of ['nextcloud-files', 'nextcloud-sharing']) assert.equal(typeof cat[`toolbox.label.${id}`] === 'string' && cat[`toolbox.label.${id}`].length > 0, true, `${loc} words ${id}`);
  }
  const { toolboxCopy } = await server.ssrLoadModule('/src/shared/toolbox-copy.ts');
  const en = catalogue('en-GB');
  const t = (k) => en[k] ?? k;
  assert.deepEqual(BOXES.map((b) => toolboxCopy(t, b).label), ['Files', 'File sharing', 'Acme CRM']);
  assert.equal(toolboxCopy(t, { id: 'nextcloud-files', label: 'Nextcloud Files', description: 'x', source: 'mcp' }).label, 'Nextcloud Files', 'a box without the in-app mark keeps the server label exactly');
});

// #4511: what core ships and what the page shows for it, box by box.
test('no built-in toolbox is called "Nextcloud …", by the server or by the page, and no two share a name', async () => {
  const path = require('node:path');
  // core's copy of the manifest; the server's own copy is held to the same rule by mcp_manifest.rs.
  // The release image lays core/server out as web's own server/ (build/web.Dockerfile), so look there when there is no core/ beside web/.
  const inCheckout = path.join(__dirname, '../../../core/server/mcp-toolbox-manifest.cjs');
  const { buildToolboxManifest } = require(require('node:fs').existsSync(inCheckout) ? inCheckout : path.join(__dirname, '../../server/mcp-toolbox-manifest.cjs'));
  const manifest = buildToolboxManifest({ diaryMcpWrite: true, storageTools: true });
  const { toolboxCopy } = await server.ssrLoadModule('/src/shared/toolbox-copy.ts');
  for (const box of manifest) assert.equal(/nextcloud/i.test(`${box.label} ${box.description}`), false, `${box.id}: ${box.label}`);
  for (const loc of LOCALES) {
    const cat = catalogue(loc);
    const names = manifest.map((box) => toolboxCopy((k) => cat[k] ?? k, { ...box, source: 'mcp', inApp: true }).label.toLowerCase());
    for (const name of names) assert.equal(/nextcloud|toolbox\./i.test(name), false, `${loc}: ${name}`);
    assert.deepEqual(names.filter((name, i) => names.indexOf(name) !== i), [], `${loc} has two boxes with one name`);
  }
});
