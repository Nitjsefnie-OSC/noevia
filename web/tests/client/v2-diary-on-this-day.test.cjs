'use strict';
// The Diary's "On this day" cards (GET /api/diary/on-this-day): the pure rules for reading the server's answer, and the rendered
// cards in jsdom through Vite SSR against an in-memory Diary stub: year label, how long ago, short excerpt, a link that opens that
// day, the plain empty state, and an error state that offers to try again and is never shown as "nothing yet". Synthetic text only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { world } = require('./v2-diary-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const model = () => server.ssrLoadModule('/src/v2/lib/diary-on-this-day.ts');

const THIS_YEAR = new Date().getFullYear();
const LEAK = /\/api\/|HTTP \d|\bboom\b|diaryUnavailable|TypeError|undefined/;
const card = (year, excerpt) => ({ year, day: `${year}-12-14`, excerpt });

async function open(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { DiarySurface } = await d.ssr('/src/v2/surfaces/Diary.tsx');
  await d.mount(d.React.createElement(DiarySurface));
  await d.settle();
}
const section = (d) => d.q('[data-diary-on-this-day]');

// ── 1. Pure rules ──────────────────────────────────────────────────────────────────────────

test('the answer is read card by card: newest first, only whole cards from an earlier year, and an unreadable answer is null', async () => {
  const m = await model();
  const answer = { entries: [
    card(THIS_YEAR - 3, '  Old synthetic walk. '),
    card(THIS_YEAR - 1, 'Last year.'),
    { year: THIS_YEAR, day: `${THIS_YEAR}-12-14`, excerpt: 'This year is not an earlier year.' },
    { year: 2020, day: '2020-02-30', excerpt: 'Not a real day.' },
    { year: 2020, day: '2020-12-14', excerpt: '   ' },
    { year: 2020, day: '2020-12-14' },
    null, 'x', 5,
  ] };
  const cards = m.readOnThisDay(answer, THIS_YEAR);
  assert.deepEqual(cards.map((c) => c.day), [`${THIS_YEAR - 1}-12-14`, `${THIS_YEAR - 3}-12-14`]);
  assert.equal(cards[1].excerpt, 'Old synthetic walk.', 'the excerpt is trimmed');
  assert.deepEqual(m.readOnThisDay({ entries: [] }, THIS_YEAR), [], 'an empty list is a real answer: nothing from this day');
  for (const bad of [null, undefined, {}, { entries: 'x' }, 'x', 7]) assert.equal(m.readOnThisDay(bad, THIS_YEAR), null, JSON.stringify(bad));
  assert.equal(m.yearsAgo(card(THIS_YEAR - 3, 'x'), THIS_YEAR), 3);
  assert.equal(m.yearsAgo(card(THIS_YEAR, 'x'), THIS_YEAR), 1, 'never "0 years ago"');
});

// ── 2. The screen ──────────────────────────────────────────────────────────────────────────

test('cards show the year, how long ago, a short excerpt and an open link, in the order the server sent (newest year first)', async () => {
  const w = world({ onThisDay: [card(THIS_YEAR - 1, 'A synthetic walk by the harbour.'), card(THIS_YEAR - 3, 'A synthetic quiet evening.')] });
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler }, async (d) => {
    await open(d);
    const s = section(d);
    assert.match(s.querySelector('h2').textContent, /^On this day$/);
    const cards = [...s.querySelectorAll('[data-otd-card]')];
    assert.equal(cards.length, 2);
    assert.deepEqual(cards.map((c) => c.querySelector('[data-otd-year]').textContent), [String(THIS_YEAR - 1), String(THIS_YEAR - 3)]);
    assert.match(cards[0].textContent, /1 year ago/);
    assert.match(cards[1].textContent, /3 years ago/);
    assert.match(cards[0].textContent, /A synthetic walk by the harbour\./);
    const link = cards[0].querySelector('a');
    assert.equal(link.textContent, 'Open entry');
    assert.match(link.getAttribute('aria-label'), new RegExp(`^Open the entry from .*${THIS_YEAR - 1}`));
    assert.doesNotMatch(s.textContent, /Nothing from this day yet/, 'no empty state next to cards');
    assert.equal(s.querySelector('[role=alert]'), null);
    // The date is the browser's own: its time zone goes with the one read.
    assert.equal(w.st.onThisDayCalls.length, 1);
    assert.match(w.st.onThisDayCalls[0], /^\/api\/diary\/on-this-day\?tz=[A-Za-z_%0-9+\-]+/);
  });
});

test('the open link goes to that day in the Diary and does not leave the page', async () => {
  const day = `${THIS_YEAR - 1}-12-14`;
  const w = world({ onThisDay: [card(THIS_YEAR - 1, 'A synthetic walk by the harbour.')] });
  w.st.files[`Entries/${day}.md`] = { content: `# ${day}\n\nA synthetic walk by the harbour.\n`, version: 'v1' };
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler }, async (d) => {
    await open(d);
    const link = section(d).querySelector('a');
    const click = new d.w.MouseEvent('click', { bubbles: true, cancelable: true });
    await d.act(async () => { link.dispatchEvent(click); });
    await d.settle();
    assert.equal(click.defaultPrevented, true, 'the page does not reload or jump');
    assert.equal(d.q('.journal-filename').textContent, `${day}.md`, 'that day is open');
    assert.match(d.q('[data-diary-notes]').textContent, /A synthetic walk by the harbour\./, 'the day\u2019s text is on the page');
  });
});

test('nothing from this day says so honestly, without an error and without a placeholder card', async () => {
  const w = world({ onThisDay: [] });
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler }, async (d) => {
    await open(d);
    const s = section(d);
    assert.match(s.textContent, /Nothing from this day yet/);
    assert.equal(s.querySelectorAll('[data-otd-card]').length, 0);
    assert.equal(s.querySelector('[role=alert]'), null, 'an empty answer is not an error');
    assert.doesNotMatch(s.textContent, LEAK);
  });
});

test('a failed read is an error that offers Try again, never "nothing yet", and recovers', async () => {
  const w = world({ onThisDayFails: true });
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler }, async (d) => {
    await open(d);
    const s = section(d);
    const alert = s.querySelector('[role=alert]');
    assert.ok(alert, 'an error is shown');
    assert.match(alert.textContent, /Diary is unavailable right now|Could not load entries from this day/);
    assert.doesNotMatch(alert.textContent, LEAK, 'no route, status line or code');
    assert.doesNotMatch(s.textContent, /Nothing from this day yet/, 'a failure is not an empty Diary');
    assert.ok(d.q('textarea[aria-label="Diary entry"]'), 'the writing box is still there');
    w.st.onThisDayFails = false;
    w.st.onThisDay = [card(THIS_YEAR - 2, 'A synthetic note.')];
    await d.click([...s.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Try again'));
    await d.settle();
    assert.equal(section(d).querySelector('[role=alert]'), null);
    assert.equal(section(d).querySelectorAll('[data-otd-card]').length, 1);
  });
});

test('an answer that is not a list is an error too', async () => {
  const w = world();
  const handler = (rel, method, body, requests) => rel.startsWith('/api/diary/on-this-day') ? { entries: 'boom' } : w.handler(rel, method, body, requests);
  await withDom(server, { role: 'member', hash: '#/diary', handler }, async (d) => {
    await open(d);
    const alert = section(d).querySelector('[role=alert]');
    assert.ok(alert);
    assert.match(alert.textContent, /Could not load entries from this day/);
    assert.doesNotMatch(alert.textContent, LEAK);
  });
});

test('it reads in the person’s language', async () => {
  const w = world({ onThisDay: [card(THIS_YEAR - 2, 'Synthetischer Eintrag.')] });
  await withDom(server, { role: 'member', hash: '#/diary', handler: w.handler, language: 'de-DE' }, async (d) => {
    await open(d);
    await d.waitFor(() => /An diesem Tag/.test(section(d)?.querySelector('h2')?.textContent ?? ''), { what: 'the German words, which load on their own (#4462)' });
    const s = section(d);
    assert.match(s.querySelector('h2').textContent, /An diesem Tag/);
    assert.match(s.textContent, /vor 2 Jahren/);
    assert.equal(s.querySelector('a').textContent, 'Eintrag öffnen');
  });
});
