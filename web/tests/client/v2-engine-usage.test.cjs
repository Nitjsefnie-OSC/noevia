'use strict';
// Slice 13g-f12: Usage tab shows current streak, peak hour, 24h strip, by-model breakdown, tool calls, and admin all-accounts toggle.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const MINE = {
  days: [{ day: '2026-12-12', input: 1000, output: 500, replies: 4 }, { day: '2026-12-13', input: 2000, output: 900, replies: 6 }],
  allTime: { input: 3000, output: 1400, replies: 10 },
  last7: { input: 3000, output: 1400, replies: 10 },
  last30: { input: 3000, output: 1400, replies: 10 },
  activeDays: 2,
  currentStreak: 2,
  longestStreak: 5,
  models: [
    { name: 'Synthetic-Alpha', input: 2000, output: 900, replies: 6 },
    { name: 'Synthetic-Beta', input: 1000, output: 500, replies: 4 },
  ],
  tools: [{ name: 'web_search', calls: 7 }, { name: 'read_file', calls: 3 }],
  hours: Array.from({ length: 24 }, (_, h) => (h === 14 ? 5 : h === 9 ? 2 : 0)),
  peakHour: { hour: 14, replies: 5 },
  retentionDays: 365,
  timeZone: 'UTC',
};

const ALL = {
  ...MINE,
  allTime: { input: 9000, output: 4200, replies: 33 },
  aggregate: { accounts: 3, unreadableAccounts: 0, checkedAt: 1765600000000 },
};

test('Usage renders current streak, peak hour, models breakdown, tools, and admin aggregate switch', async () => {
  const hits = [];
  const handler = (rel) => {
    if (rel === '/api/usage') { hits.push(rel); return MINE; }
    if (rel === '/api/usage/aggregate') { hits.push(rel); return ALL; }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { Usage } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(Usage, { isAdmin: true }));
    await d.waitFor(() => d.w.document.body.querySelector('[data-usage-models]'));
    const txt = d.w.document.body.textContent || '';
    assert.match(txt, /Synthetic-Alpha/);
    assert.match(txt, /Synthetic-Beta/);
    assert.match(txt, /web_search/);
    assert.match(txt, /14:00/);
    assert.ok(d.w.document.body.querySelector('[data-usage-hours]'), '24h hour strip rendered');
    const allBtn = d.w.document.body.querySelector('[data-usage-scope="all"]');
    assert.ok(allBtn, 'admin sees All accounts button');
    await d.click(allBtn);
    await d.waitFor(() => (d.w.document.body.textContent || '').includes('33'));
    assert.ok(hits.includes('/api/usage/aggregate'), 'called /api/usage/aggregate');
  });
});

test('non-admin Usage hides All accounts toggle and never calls /api/usage/aggregate', async () => {
  const hits = [];
  const handler = (rel) => {
    if (rel === '/api/usage') { hits.push(rel); return MINE; }
    if (rel === '/api/usage/aggregate') { hits.push(rel); return json({ error: 'administrator required' }, 403); }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { Usage } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(Usage, { isAdmin: false }));
    await d.waitFor(() => d.w.document.body.querySelector('[data-usage-models]'));
    assert.equal(d.w.document.body.querySelector('[data-usage-scope="all"]'), null);
    assert.deepEqual(hits, ['/api/usage']);
  });
});
