'use strict';
// The four ready-made workflows: what gets saved, and that every language fits the server's limits.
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
  assert.deepEqual(saved.map((w) => w.steps.map((s) => s.kind)), [['system_check'], ['model'], ['model', 'notify'], ['http', 'transform', 'model']]);
  assert.match(saved[2].steps[0].prompt, /Today is \{\{today\}\}\./);
  assert.equal(saved[3].steps[0].url, '{{input.url}}');
  assert.match(saved[3].steps[2].prompt, /\n\n\{\{steps\.text\}\}$/);
  assert.equal(saved[1].inputs[0].name, 'question');
  // The same definitions feed the manual run against a real model (flows.rs, ignored test).
  if (process.env.NOEVIA_WRITE_STARTERS) require('node:fs').writeFileSync(process.env.NOEVIA_WRITE_STARTERS, JSON.stringify(saved, null, 2));
});

test('every language fits the limits the server checks', async () => {
  for (const locale of ['en-GB', 'en-US', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const module = await server.ssrLoadModule(`/src/v2/i18n/agents/${locale}.ts`);
    const words = Object.values(module).find((v) => v && typeof v === 'object');
    for (const [key, value] of Object.entries(words)) {
      if (!key.startsWith('agents.flows.starter.')) continue;
      const limit = key.endsWith('.description') ? 400 : key.endsWith('.name') || key.endsWith('.label') ? 80 : 8000;
      assert.ok([...value].length <= limit, `${locale} ${key} is over ${limit}`);
    }
  }
});
