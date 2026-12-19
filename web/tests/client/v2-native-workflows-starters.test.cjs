'use strict';
// The four ready-made workflows: what gets saved, and that every language fits the server's limits.
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('adding a starter saves an ordinary workflow with the right steps', async () => {
  const saved = [];
  const handler = (rel, method, body) => {
    const path = rel.split('?')[0];
    if (path === '/api/flows' && method === 'GET') return { flows: [] };
    if (path === '/api/flows/review') return { definition: body.definition, schedule: null, outbound: [], digest: 'reviewed' };
    if (path === '/api/flows' && method === 'POST') { saved.push(body.definition); return json({ id: 'a'.repeat(32) }, 201); }
    if (path === '/api/flows/runs') return { runs: [] };
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { NativeWorkflowsSurface } = await d.ssr('/src/v2/surfaces/NativeWorkflows.tsx');
    await d.mount(d.React.createElement(NativeWorkflowsSurface));
    for (const id of ['health', 'ask', 'morning', 'summarize']) {
      await d.waitFor(() => d.q('[data-flows-starters-open]') && !d.q('[data-flows-starters-open]').disabled, { what: 'the button' });
      await d.click(d.q('[data-flows-starters-open]'));
      await d.waitFor(() => d.q(`[data-flow-starter-add="${id}"]`), { what: 'the list' });
      const before = saved.length;
      await d.click(d.q(`[data-flow-starter-add="${id}"]`));
      await d.waitFor(() => saved.length === before + 1 && !d.q('[data-flows-starters]'), { what: `${id} saved` });
    }
    assert.match(d.q('[data-flows-notice]').textContent, /Added Summarise a web page\./);
  });
  // Every field of every step. After changing a starter on purpose, write the file again with
  // NOEVIA_WRITE_STARTERS=../contracts/flow-starters.json; the server's check reads the same file.
  if (process.env.NOEVIA_WRITE_STARTERS) fs.writeFileSync(process.env.NOEVIA_WRITE_STARTERS, `${JSON.stringify(saved, null, 2)}\n`);
  assert.deepStrictEqual(saved, JSON.parse(fs.readFileSync(path.join(__dirname, '../../contracts/flow-starters.json'), 'utf8')));
});

test('a refused starter says why and the list stays open; added ones are marked', async () => {
  const flows = [];
  let refuse = true;
  const handler = (rel, method, body) => {
    const route = rel.split('?')[0];
    if (route === '/api/flows' && method === 'GET') return { flows };
    if (route === '/api/flows/review') return { definition: body.definition, schedule: null, outbound: [], digest: 'reviewed' };
    if (route === '/api/flows' && method === 'POST') {
      if (refuse) return json({ error: 'You already have the most workflows allowed.' }, 409);
      flows.push({ id: 'b'.repeat(32), name: body.definition.name, description: '', enabled: true, inputs: [], steps: [], lastRun: null, schedule: null, hasHook: false });
      return json({ id: 'b'.repeat(32) }, 201);
    }
    if (route === '/api/flows/runs') return { runs: [] };
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { NativeWorkflowsSurface } = await d.ssr('/src/v2/surfaces/NativeWorkflows.tsx');
    await d.mount(d.React.createElement(NativeWorkflowsSurface));
    const open = async () => {
      await d.waitFor(() => d.q('[data-flows-starters-open]') && !d.q('[data-flows-starters-open]').disabled, { what: 'the button' });
      await d.click(d.q('[data-flows-starters-open]'));
      await d.waitFor(() => d.q('[data-flow-starter-add="health"]'), { what: 'the list' });
    };
    await open();
    await d.click(d.q('[data-flow-starter-add="health"]'));
    await d.waitFor(() => d.q('[data-flows-starter-error]'), { what: 'the refusal' });
    assert.equal(d.q('[data-flows-starter-error]').textContent, 'You already have the most workflows allowed.');
    assert.ok(d.q('[data-flows-starters]'), 'the list stays open');
    assert.equal(d.q('[data-flow-starter-add="health"]').disabled, false);
    assert.equal(d.q('[data-flows-notice]'), null);
    assert.equal(d.q('[data-flow-starter-have]'), null);
    refuse = false;
    await d.click(d.q('[data-flow-starter-add="health"]'));
    await d.waitFor(() => !d.q('[data-flows-starters]'), { what: 'saved' });
    await open();
    await d.waitFor(() => d.q('[data-flow-starter="health"] [data-flow-starter-have]'), { what: 'the mark' });
    assert.equal(d.q('[data-flow-starter="ask"] [data-flow-starter-have]'), null);
  });
});

test('every language fits the limits the server checks', async () => {
  for (const locale of ['en-GB', 'en-US', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const module = await server.ssrLoadModule(`/src/v2/i18n/agents/${locale}.ts`);
    const words = Object.values(module).find((v) => v && typeof v === 'object');
    for (const [key, value] of Object.entries(words)) {
      if (!key.startsWith('agents.flows.starter.')) continue;
      // Workflow, input and step names all stop at 80.
      const named = /\.(name|label|check|step|write|note|fetch|text|summary)$/.test(key);
      const limit = key.endsWith('.description') ? 400 : named ? 80 : 8000;
      assert.ok([...value].length <= limit, `${locale} ${key} is over ${limit}`);
    }
  }
});
