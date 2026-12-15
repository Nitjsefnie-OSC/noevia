'use strict';
// L38 PR 5 follow-up: "Weekdays" and "Weekends" are judged in the VIEWER's week. A Monday-to-Friday brief at 02:00 UTC fires Sunday to Thursday evening in
// New York, so an Eastern viewer must read "Sun–Thu", never "Weekdays". The viewer is put in New York for this whole file (TZ is set before anything runs).
process.env.TZ = 'America/New_York';
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const now = Date.now();
const SUMMARY = { needsYou: 0, unread: 0, running: 0, since: now - 3600000, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia agent', status: 'idle', last: now - 5000 } };

function handlerFor(schedule) {
  return (rel) => {
    if (rel === '/api/features') return { flags: { agents: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return SUMMARY;
    if (rel.startsWith('/api/agents/feed')) return { items: [], next: null };
    if (rel.startsWith('/api/agents/briefing/schedule')) return { schedule };
    if (rel.startsWith('/api/agents/runs')) return { runs: [] };
    if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 0, usedToday: 0, runTokenCap: 50000, maxRunSecs: 300 };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel.startsWith('/api/code/harnesses')) return { harnesses: [] };
    return undefined;
  };
}

async function lineFor(schedule) {
  let text = '';
  await withDom(server, { role: 'admin', hash: '#/agents', handler: handlerFor(schedule) }, async (d) => {
    d.w.location.hash = '#/agents';
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
    const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
    const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
    const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
    const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
    const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: DEFAULT_LAYOUT, setLayout() {} };
    const E = d.React.createElement;
    await d.mount(E(ShellContext.Provider, { value: shell }, E(TooltipProvider, null, E(UnfinishedProvider, null, E(AreasProvider, null, E(ActiveTasksProvider, null, E(AgentsSurface)))))));
    text = (await d.waitFor(() => d.q('[data-briefing-line]'), { what: 'the schedule line' })).textContent;
  });
  return text;
}

test('the viewer here is in New York (the file sets it)', () => {
  assert.equal(new Intl.DateTimeFormat('en-US', { timeZoneName: 'short' }).resolvedOptions().timeZone, 'America/New_York');
});

test('Mon-Fri 02:00 UTC reads "Sun–Thu" for an Eastern viewer, not "Weekdays"', async () => {
  const text = await lineFor({ enabled: true, hour: 2, minute: 0, timezone: 'UTC', days: [1, 2, 3, 4, 5] });
  assert.match(text, /^Sun–Thu · /, text);
  assert.ok(!/Weekdays/.test(text), text);
  assert.ok(/ your time$/.test(text));
});

test('Mon-Fri 14:00 UTC is still the working week for an Eastern viewer: "Weekdays"', async () => {
  const text = await lineFor({ enabled: true, hour: 14, minute: 0, timezone: 'UTC', days: [1, 2, 3, 4, 5] });
  assert.match(text, /^Weekdays · /, text);
});

test('Sat+Sun 02:00 UTC is Friday+Saturday evening in New York: listed, not "Weekends"', async () => {
  const text = await lineFor({ enabled: true, hour: 2, minute: 0, timezone: 'UTC', days: [6, 0] });
  assert.match(text, /^Fri.*Sat · /, text);
  assert.ok(!/Weekends/.test(text), text);
});

test('the day maths in the library, with the viewer zone given', async () => {
  await withDom(server, { role: 'admin', hash: '#/agents', handler: handlerFor({}) }, async (d) => {
    const { viewerBriefDays, describeDays } = await d.ssr('/src/v2/lib/briefing-schedule.ts');
    const sched = { hour: 2, minute: 0, timezone: 'UTC', days: [1, 2, 3, 4, 5] };
    const tokyo = viewerBriefDays(sched, new Date('2026-12-15T12:00:00Z'), 'Asia/Tokyo').map((x) => x.day).sort();
    assert.deepEqual(tokyo, [1, 2, 3, 4, 5], '02:00 UTC is 11:00 in Tokyo, the same day');
    const ny = viewerBriefDays(sched, new Date('2026-12-15T12:00:00Z'), 'America/New_York').map((x) => x.day).sort();
    assert.deepEqual(ny, [0, 1, 2, 3, 4], '02:00 UTC is 21:00 the evening before in New York');
    assert.deepEqual(describeDays(ny), { kind: 'range', first: 0, last: 4 });
    assert.deepEqual(describeDays(tokyo), { kind: 'weekdays' });
    assert.deepEqual(describeDays([1, 3]), { kind: 'some', days: [1, 3] });
    assert.deepEqual(describeDays([5, 6, 0, 1]), { kind: 'range', first: 5, last: 1 });
  });
});

// A clock change inside the week must not move some days by one offset and others by another: ONE shift, read from the instant the line shows.
const MON_FRI_2330 = { hour: 23, minute: 30, timezone: 'UTC', days: [1, 2, 3, 4, 5] };
async function kindFor(schedule, now, viewerZone) {
  let out;
  await withDom(server, { role: 'admin', hash: '#/agents', handler: handlerFor({}) }, async (d) => {
    const { viewerBriefDays, describeDays } = await d.ssr('/src/v2/lib/briefing-schedule.ts');
    out = describeDays(viewerBriefDays(schedule, now, viewerZone).map((x) => x.day));
  });
  return out;
}

test('London, 23:30 UTC Mon-Fri: the week BST starts (Thu 26 Mar 2026) still reads Weekdays; from Mon 30 Mar it is Tue-Sat', async () => {
  assert.deepEqual(await kindFor(MON_FRI_2330, new Date('2026-03-26T12:00:00Z'), 'Europe/London'), { kind: 'weekdays' });
  assert.deepEqual(await kindFor(MON_FRI_2330, new Date('2026-03-30T12:00:00Z'), 'Europe/London'), { kind: 'range', first: 2, last: 6 });
  assert.deepEqual(await kindFor(MON_FRI_2330, new Date('2026-03-10T12:00:00Z'), 'Europe/London'), { kind: 'weekdays' });
});

test('Sydney, 13:30 UTC Mon-Fri: the weeks around the AEDT changes each read as one consistent label', async () => {
  const sched = { hour: 13, minute: 30, timezone: 'UTC', days: [1, 2, 3, 4, 5] };
  assert.deepEqual(await kindFor(sched, new Date('2026-04-02T12:00:00Z'), 'Australia/Sydney'), { kind: 'range', first: 2, last: 6 });
  assert.deepEqual(await kindFor(sched, new Date('2026-04-07T12:00:00Z'), 'Australia/Sydney'), { kind: 'weekdays' });
  // AEDT starts Sun 4 Oct 2026: the week before it is still Weekdays at 23:30, the week after is Tue-Sat, each as one consistent label.
  assert.deepEqual(await kindFor(sched, new Date('2026-10-01T12:00:00Z'), 'Australia/Sydney'), { kind: 'weekdays' });
  assert.deepEqual(await kindFor(sched, new Date('2026-10-06T12:00:00Z'), 'Australia/Sydney'), { kind: 'range', first: 2, last: 6 });
});

test('the answer does not change with the browser zone of the process (the viewer zone is the one given)', async () => {
  const cases = [
    [MON_FRI_2330, '2026-03-26T12:00:00Z', 'Europe/London'],
    [MON_FRI_2330, '2026-03-30T12:00:00Z', 'Europe/London'],
    [{ hour: 13, minute: 30, timezone: 'UTC', days: [1, 2, 3, 4, 5] }, '2026-04-02T12:00:00Z', 'Australia/Sydney'],
    [{ hour: 2, minute: 0, timezone: 'UTC', days: [1, 2, 3, 4, 5] }, '2026-12-15T12:00:00Z', 'America/New_York'],
  ];
  const before = process.env.TZ;
  try {
    const answers = [];
    for (const zone of ['America/New_York', 'Australia/Sydney', 'Asia/Kolkata', 'Pacific/Auckland']) {
      process.env.TZ = zone;
      answers.push(JSON.stringify(await Promise.all(cases.map(([s, now, v]) => kindFor(s, new Date(now), v)))));
    }
    assert.equal(new Set(answers).size, 1, answers.join('\n'));
  } finally { process.env.TZ = before; }
});
