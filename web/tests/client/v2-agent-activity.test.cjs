'use strict';
// Activity heatmap + offline Share PNG on #/agents/feed (aggregate counts/date cells only, zero user text/identity/network).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('buildActivitySummary computes dense 12-week grid, active days, streaks, and peak day', async () => {
  await withDom(server, {}, async (d) => {
    const { buildActivitySummary } = await d.ssr('/src/v2/lib/agent-activity-model.ts');
    const now = Date.UTC(2026, 11, 13, 12, 0, 0);
    const dayMs = 86400000;
    const summary = buildActivitySummary([now, now - 3600000, now - dayMs, now - 3 * dayMs], now, 12);
    assert.equal(summary.days.length, 84);
    assert.equal(summary.totalEvents, 4);
    assert.equal(summary.activeDays, 3);
    assert.equal(summary.currentStreak, 2);
    assert.equal(summary.longestStreak, 2);
    assert.equal(summary.peakDay?.count, 2);
  });
});

test('AgentActivityCard shows intentional empty state when no items loaded', async () => {
  await withDom(server, {}, async (d) => {
    const { AgentActivityCard } = await d.ssr('/src/v2/surfaces/AgentActivityCard.tsx');
    await d.mount(d.React.createElement(AgentActivityCard, { feed: [], runs: [] }));
    assert.ok(d.w.document.querySelector('[data-agent-activity-empty]'), 'empty state shown');
    assert.equal(d.w.document.querySelector('[data-activity-share-open]'), null, 'share hidden when empty');
  });
});

test('AgentActivityCard renders heatmap and opens offline Share PNG dialog without user text', async () => {
  await withDom(server, {}, async (d) => {
    const { AgentActivityCard } = await d.ssr('/src/v2/surfaces/AgentActivityCard.tsx');
    const now = Date.now();
    const feed = [{ id: 'f1', title: 'SECRET_USER_TITLE', createdAt: now }];
    const runs = [{ id: 'r1', title: 'PRIVATE_RUN_NAME', createdAt: now - 86400000 }];
    await d.mount(d.React.createElement(AgentActivityCard, { feed, runs }));
    assert.ok(d.w.document.querySelector('[data-agent-activity-grid]'), 'heatmap rendered');
    const text = d.w.document.body.textContent || '';
    assert.ok(!text.includes('SECRET_USER_TITLE'), 'no user feed title leaked');
    assert.ok(!text.includes('PRIVATE_RUN_NAME'), 'no user run title leaked');

    await d.click(d.w.document.querySelector('[data-activity-share-open]'));
    await d.waitFor(() => d.w.document.querySelector('[data-activity-share-dialog]'));
    assert.ok(d.w.document.querySelector('[data-activity-share-canvas]'), 'canvas rendered');
    assert.ok(d.w.document.querySelector('[data-activity-share-download]'), 'download button rendered');
  });
});
