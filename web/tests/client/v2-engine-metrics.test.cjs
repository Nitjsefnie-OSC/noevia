const test = require('node:test');
const assert = require('node:assert/strict');
const { createServer } = require('./vite-ssr-server.cjs');
const React = require('react');
const { renderToStaticMarkup } = require('react-dom/server');

// Real engine capture from Qwen3.5-4B-UD-Q8_K_XL via the /v1 gateway + /props on 2026-12-14:
const CAPTURED_PROPS = { default_generation_settings: { n_ctx: 32768 } };
const CAPTURED_USAGE = {
  completion_tokens: 32,
  prompt_tokens: 19,
  total_tokens: 51,
  prompt_tokens_details: { cached_tokens: 0 },
};
const CAPTURED_TIMINGS = {
  cache_n: 0,
  prompt_n: 19,
  prompt_ms: 189.366,
  prompt_per_token_ms: 9.96663157894737,
  prompt_per_second: 100.33480138990103,
  predicted_n: 32,
  predicted_ms: 865.037,
  predicted_per_token_ms: 27.904419354838712,
  predicted_per_second: 35.83661739324445,
  draft_n: 23,
  draft_n_accepted: 23,
};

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

test('engineMetricsLine renders real captured /props n_ctx + /v1 timings and honest not-reported fallbacks in DOM', async () => {
  const { replyExtrasFromUsage, engineMetricsLine } = await server.ssrLoadModule('/src/v2/lib/reply-stats.ts');

  const extras = replyExtrasFromUsage({
    timeToFirstToken: CAPTURED_TIMINGS.prompt_ms / 1000,
    drafted: CAPTURED_TIMINGS.draft_n,
    accepted: CAPTURED_TIMINGS.draft_n_accepted,
    contextUsed: CAPTURED_USAGE.total_tokens,
    contextSize: CAPTURED_PROPS.default_generation_settings.n_ctx,
  });
  assert.equal(extras?.contextUsed, 51);
  assert.equal(extras?.contextSize, 32768);
  assert.equal(extras?.mtpRate, 1);

  const full = engineMetricsLine({ replyExtras: extras });
  const htmlFull = renderToStaticMarkup(
    React.createElement('span', { 'data-testid': 'turn-engine-metrics' }, full),
  );
  assert.match(htmlFull, /data-testid="turn-engine-metrics"/);
  assert.match(htmlFull, /Context 51 \/ 32,768/);
  assert.match(htmlFull, /Draft acceptance 100%/);

  const partial = engineMetricsLine({ stats: { promptTokens: 500, completionTokens: 20 } });
  assert.match(partial, /Context 520 \/ not reported/);
  assert.match(partial, /Draft acceptance: not reported/);

  const missing = engineMetricsLine({});
  const htmlMissing = renderToStaticMarkup(
    React.createElement('span', { 'data-testid': 'turn-engine-metrics' }, missing),
  );
  assert.match(htmlMissing, /Context: not reported · Draft acceptance: not reported/);
});
