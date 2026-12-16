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

test("#4033: footer uses known context ceiling and does not duplicate speculative-decoding acceptance", async () => {
  const { replyExtrasFromUsage, engineMetricsLine, replyFooterLine } = await server.ssrLoadModule("/src/v2/lib/reply-stats.ts");
  assert.equal(typeof replyFooterLine, "function", "replyFooterLine helper exported");

  const extras = replyExtrasFromUsage({
    timeToFirstToken: 22.3,
    drafted: 100,
    accepted: 41,
    totalTokens: 1320,
  });
  const msg = {
    stats: { tokensPerSecond: 50.2, completionTokens: 320, totalTokens: 1320, elapsedMs: 28800 },
    replyExtras: extras,
    contextMeter: { meter: { used: 1320, limit: 262144, threshold: 200000, parts: [] }, replyBytes: 100 },
  };

  const metricsFromMsg = engineMetricsLine(msg);
  assert.match(metricsFromMsg, /Context 1,320 \/ 262,144/);
  assert.doesNotMatch(metricsFromMsg, /not reported/);

  const metricsFromChat = engineMetricsLine({ stats: msg.stats, replyExtras: extras }, { contextLimit: 262144 });
  assert.match(metricsFromChat, /Context 1,320 \/ 262,144/);

  const line = replyFooterLine(msg, { senderLabel: "Auto (smart) · model-x", contextLimit: 262144 });
  assert.match(line, /speed-up guesses 41% right/);
  assert.doesNotMatch(line, /Draft acceptance/);
  assert.match(line, /Context 1,320 \/ 262,144/);

  const withoutDraft = replyFooterLine(
    { stats: { tokensPerSecond: 40, completionTokens: 100, totalTokens: 500, elapsedMs: 2500 } },
    { senderLabel: "model-x", contextLimit: 32768 },
  );
  assert.match(withoutDraft, /Context 500 \/ 32,768/);
  assert.match(withoutDraft, /Draft acceptance: not reported/);
  assert.doesNotMatch(withoutDraft, /speed-up guesses/);
});
