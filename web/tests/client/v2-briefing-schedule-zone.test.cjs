'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function mountAgents(d) {
  if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { this.x = x; this.y = y; this.width = w; this.height = h; this.top = y; this.left = x; this.right = x + w; this.bottom = y + h; } }; }
  if (!globalThis.ResizeObserver) { globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} }; }
  if (!d.w.ResizeObserver) d.w.ResizeObserver = globalThis.ResizeObserver;
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const h = d.React.createElement;
  const session = { user: { id: 'admin-1', username: 'qaadmin', role: 'admin', displayName: 'QA Admin' }, authenticated: true };
  const shell = { setInspectorOpen() {}, inspectorOpen: true, layout: { preset: 'standard', agentMode: 'briefing', rail: [], agentRail: [] } };
  await d.mount(
    h(SessionContext.Provider, { value: session },
      h(UnfinishedProvider, null,
        h(WorkspaceProvider, null,
          h(ActiveTasksProvider, null,
            h(ShellContext.Provider, { value: shell },
              h(AgentsSurface, null))))))
  );
  await d.settle();
}


const baseHandler = (schedule, puts) => (rel, method, body) => {
  if (rel === '/api/features') return { flags: { agents: true }, features: [] };
  if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: null } };
  if (rel.startsWith('/api/agents/runs')) return { runs: [] };
  if (rel.startsWith('/api/agents/feed')) return { items: [] };
  if (rel.startsWith('/api/agents/settings')) return { paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
  if (rel.startsWith('/api/agents/outputs')) return { outputs: [] };
  if (rel.startsWith('/api/agents/briefing/schedule') && method === 'PUT') { puts.push(body); Object.assign(schedule, body); return { schedule }; }
  if (rel.startsWith('/api/agents/briefing/schedule')) return { schedule };
  if (rel.startsWith('/api/code/active')) return { tasks: [] };
  return {};
};

test('#3902: the card shows the saved zone (UTC included), previews the next run there, and saves the edited zone', async () => {
  const schedule = { enabled: true, hour: 8, minute: 0, days: [0, 1, 2, 3, 4, 5, 6], timezone: 'America/New_York' };
  const puts = [];
  await withDom(server, { hash: '#/agents', handler: baseHandler(schedule, puts) }, async (d) => {
    await mountAgents(d);
    await d.waitFor(() => d.q('[data-briefing-schedule]'), { what: 'briefing schedule card' });
    const zone = await d.waitFor(() => { const e = d.q('[data-briefing-timezone]'); return e && e.value === 'America/New_York' ? e : null; }, { what: 'zone loaded from the server' });
    assert.equal(zone.value, 'America/New_York');
    const next = await d.waitFor(() => d.q('[data-briefing-next]'), { what: 'next-run preview' });
    assert.match(next.textContent, /E[SD]T/, 'preview is in the schedule zone, not UTC');
    assert.doesNotMatch(d.q('[data-briefing-schedule]').textContent, /\(UTC\)/, 'the hour is no longer labelled UTC');
    await d.setValue(zone, 'Europe/Paris');
    await d.waitFor(() => /CES?T/.test(d.q('[data-briefing-next]')?.textContent || ''), { what: 'preview follows the zone' });
    await d.click(d.q('[data-briefing-save]'));
    await d.waitFor(() => d.q('[data-briefing-status="ok"]'), { what: 'saved' });
    assert.equal(puts.at(-1).timezone, 'Europe/Paris');
  });
  // A server that holds UTC shows UTC (it used to show the browser zone instead).
  const utc = { enabled: true, hour: 8, minute: 0, timezone: 'UTC' };
  await withDom(server, { hash: '#/agents', handler: baseHandler(utc, []) }, async (d) => {
    await mountAgents(d);
    const zone = await d.waitFor(() => d.q('[data-briefing-timezone]'), { what: 'zone field' });
    await d.waitFor(() => d.q('[data-briefing-timezone]').value === 'UTC', { what: 'UTC shown as saved' });
    assert.equal(zone.value, 'UTC');
  });
});

test('#3902: a time zone that does not exist is flagged and is not sent', async () => {
  const schedule = { enabled: true, hour: 8, minute: 0, timezone: 'America/New_York' };
  const puts = [];
  await withDom(server, { hash: '#/agents', handler: baseHandler(schedule, puts) }, async (d) => {
    await mountAgents(d);
    const zone = await d.waitFor(() => { const e = d.q('[data-briefing-timezone]'); return e && e.value === 'America/New_York' ? e : null; }, { what: 'zone loaded' });
    await d.setValue(zone, 'Mars/Olympus');
    await d.waitFor(() => d.q('[data-briefing-zone-error]'), { what: 'bad zone message' });
    assert.equal(d.q('[data-briefing-next]'), null, 'no preview for a bad zone');
    await d.click(d.q('[data-briefing-save]'));
    await d.waitFor(() => d.q('[data-briefing-status="err"]'), { what: 'refused locally' });
    assert.equal(puts.length, 0, 'nothing sent');
  });
});
