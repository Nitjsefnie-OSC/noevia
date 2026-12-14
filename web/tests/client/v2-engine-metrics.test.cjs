const test = require('node:test');
const assert = require('node:assert/strict');
const { createServer } = require('./vite-ssr-server.cjs');
const React = require('react');
const { renderToStaticMarkup } = require('react-dom/server');

let server;
test.before(async () => {
  server = await createServer({
    root: process.cwd(),
    server: { middlewareMode: true, hmr: false },
    appType: 'custom',
    logLevel: 'silent',
  });
});
test.after(async () => {
  await server?.close();
});

test('engineMetricsLine renders real context used/size and draft acceptance, and honest not-reported fallbacks in DOM', async () => {
  const { replyExtrasFromUsage, engineMetricsLine } = await server.ssrLoadModule('/src/v2/lib/reply-stats.ts');

  const extras = replyExtrasFromUsage({
    timeToFirstToken: 0.42,
    drafted: 20,
    accepted: 15,
    contextUsed: 1240,
    contextSize: 32768,
  });
  assert.equal(extras?.contextUsed, 1240);
  assert.equal(extras?.contextSize, 32768);
  assert.equal(extras?.mtpRate, 0.75);

  const full = engineMetricsLine({ replyExtras: extras });
  const htmlFull = renderToStaticMarkup(
    React.createElement('span', { 'data-testid': 'turn-engine-metrics' }, full),
  );
  assert.match(htmlFull, /data-testid="turn-engine-metrics"/);
  assert.match(htmlFull, /Context 1,240 \/ 32,768/);
  assert.match(htmlFull, /Draft acceptance 75%/);

  const partial = engineMetricsLine({ stats: { promptTokens: 500, completionTokens: 20 } });
  assert.match(partial, /Context 520 \/ not reported/);
  assert.match(partial, /Draft acceptance: not reported/);

  const missing = engineMetricsLine({});
  const htmlMissing = renderToStaticMarkup(
    React.createElement('span', { 'data-testid': 'turn-engine-metrics' }, missing),
  );
  assert.match(htmlMissing, /Context: not reported · Draft acceptance: not reported/);
});
