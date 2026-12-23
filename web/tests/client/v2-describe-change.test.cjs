'use strict';
// Settings > Mods > "Describe a change": the words go to POST /api/mods/describe, the answer passes the same strict check as a pasted mod, is made readable,
// and changes nothing until Keep.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const answer = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
const SEA = { name: 'Deep sea', version: '1.0.0', theme: { bg: '#04141f', surface: '#0b2230', text: '#e6f3f7', accent: '#38b2ac', radius: 'soft' } };

test('a look is moved until everything on it can be read, and one that is readable is left alone', async () => {
  const { readableLook } = await server.ssrLoadModule('/src/v2/lib/described-look.ts');
  const { contrastIssues } = await server.ssrLoadModule('/src/v2/shell/theme.ts');
  const current = { bg: '#000000', surface: '#141414', text: '#f5f5f5', accent: '#d9738f' };
  assert.deepEqual(readableLook(SEA.theme, current), { theme: SEA.theme, adjusted: false });
  assert.deepEqual(readableLook({ radius: 'sharp' }, current), { theme: { radius: 'sharp' }, adjusted: false }, 'corners alone bring no colours along');
  const accent = readableLook({ accent: '#101010' }, current);
  assert.equal(accent.adjusted, true);
  assert.deepEqual(Object.keys(accent.theme), ['accent'], 'an accent alone stays an accent alone');
  let seed = 7;
  const next = () => { seed = (seed * 1103515245 + 12345) % 2147483648; return `#${(seed >> 7 & 0xffffff).toString(16).padStart(6, '0')}`; };
  for (let i = 0; i < 400; i++) {
    const theme = { bg: next(), surface: next(), text: next(), accent: next() };
    const out = readableLook(theme, current).theme;
    assert.deepEqual(contrastIssues(out).map((x) => `${x.label} ${x.ratio.toFixed(2)}`), [], `${JSON.stringify(theme)} became ${JSON.stringify(out)}`);
  }
});

test('a server answer is never trusted: anything off the list is refused, and each refusal has its own words', async () => {
  await withDom(server, { handler: (rel) => (rel === '/api/mods/describe' ? next() : undefined) }, async (d) => {
    const { describeLook, freeName } = await d.ssr('/src/v2/lib/described-look.ts');
    const current = { bg: '#000000', surface: '#141414', text: '#f5f5f5', accent: '#d9738f' };
    const ask = async (res) => { next = () => res; const r = await describeLook('x', current, 'My look', new AbortController().signal); return r.ok ? r.mod : r.problem; };
    assert.equal((await ask(answer({ mod: SEA }))).name, 'Deep sea');
    for (const name of [' ', 'keep', ' Keep ']) assert.equal((await ask(answer({ mod: { ...SEA, name } }))).name, 'My look');
    assert.equal((await ask(answer({ mod: { ...SEA, name: 'Keep it calm' } }))).name, 'Keep it calm');
    for (const theme of [{ bg: 'url(http://x)' }, { css: '*{}' }, { radius: 'huge' }, {}]) assert.equal(await ask(answer({ mod: { ...SEA, theme } })), 'failed', JSON.stringify(theme));
    assert.equal(await ask(new Response('<html>', { status: 200 })), 'failed');
    assert.equal(await ask(answer({ code: 'busy' }, 409)), 'busy');
    assert.equal(await ask(answer({ code: 'no_model' }, 503)), 'noModel');
    assert.equal(await ask(answer({ code: 'nothing' }, 422)), 'nothing');
    assert.equal(await ask(answer({ error: 'not found' }, 404)), 'notAvailable');
    assert.equal(await ask(answer({ code: 'constructor' }, 500)), 'failed');
    assert.deepEqual([freeName('Deep sea', []), freeName('Deep sea', ['deep SEA']), freeName('Deep sea', ['Deep sea', 'Deep sea 2'])], ['Deep sea', 'Deep sea 2', 'Deep sea 3']);
    assert.ok(freeName('x'.repeat(48), ['x'.repeat(48)]).length <= 48);
  });
});
let next = () => undefined;

async function mount(d) {
  const { ModsPane } = await d.ssr('/src/v2/shell/ModsPane.tsx');
  const { useMods } = await d.ssr('/src/v2/shell/mods.ts');
  const E = d.React.createElement;
  await d.mount(E(() => E(ModsPane, { modsState: useMods() })));
}

test('describe, look, keep, undo: nothing changes before Keep, and a kept look never replaces another', async () => {
  const bodies = [];
  await withDom(server, { handler: (rel, _m, body) => { if (rel !== '/api/mods/describe') return undefined; bodies.push(typeof body === 'string' ? JSON.parse(body) : body); return answer({ mod: SEA }); } }, async (d) => {
    await mount(d);
    const installed = () => d.qa('[data-mods-item]').map((x) => x.querySelector('.truncate').textContent);
    assert.equal(d.q('[data-mods-describe-show]').disabled, true, 'nothing to ask yet');
    for (const want of [['Deep sea'], ['Deep sea', 'Deep sea 2']]) {
      const had = installed().length;
      await d.setValue(d.q('[data-mods-describe-text]'), '  a deep sea look ');
      await d.click(d.q('[data-mods-describe-show]'));
      await d.waitFor(() => d.q('[data-mods-described]'), { what: 'the look' });
      assert.equal(installed().length, had, 'not kept yet');
      const text = d.q('[data-mods-described]').textContent;
      assert.match(text, /Deep sea/); assert.match(text, /page colour, card colour, text colour, accent colour and corners/);
      assert.equal(d.qa('[data-mods-described-adjusted]').length, 0);
      await d.click(d.q('[data-mods-described-keep]'));
      await d.waitFor(() => installed().length === had + 1, { what: 'kept' });
      assert.deepEqual(installed(), want);
      assert.equal(d.qa('[data-mods-described]').length, 0);
      assert.equal(d.q('[data-mods-describe-text]').value, '');
    }
    assert.equal(bodies[0].text, 'a deep sea look');
    assert.deepEqual(Object.keys(bodies[0]).sort(), ['current', 'mode', 'text']);
    assert.deepEqual(Object.keys(bodies[0].current).sort(), ['accent', 'bg', 'surface', 'text']);
    await d.click(d.q('[data-mods-undo-btn]'));
    await d.waitFor(() => installed().length === 1, { what: 'undone' });
    assert.deepEqual(installed(), ['Deep sea'], 'Undo takes away the last one only');
  });
});

test('a refusal is said in words, Don’t keep changes nothing, and Cancel ends the wait', async () => {
  let res = () => answer({ code: 'busy' }, 409);
  await withDom(server, { handler: (rel) => (rel === '/api/mods/describe' ? res() : undefined) }, async (d) => {
    await mount(d);
    await d.setValue(d.q('[data-mods-describe-text]'), 'darker');
    await d.click(d.q('[data-mods-describe-show]'));
    await d.waitFor(() => /busy with a reply/.test(d.q('[data-mods-describe-status]').textContent), { what: 'the busy line' });
    res = () => answer({ mod: SEA });
    await d.click(d.q('[data-mods-describe-show]'));
    await d.waitFor(() => d.q('[data-mods-described]'), { what: 'the look' });
    assert.doesNotMatch(d.q('[data-mods-describe-status]').textContent, /busy/, 'the old problem is gone');
    await d.click(d.q('[data-mods-described-drop]'));
    assert.equal(d.qa('[data-mods-described]').length, 0);
    assert.equal(d.qa('[data-mods-item]').length, 0);
    assert.equal(d.q('[data-mods-describe-text]').value, 'darker', 'the words stay, to change them');
    let release;
    res = () => new Promise((r) => { release = () => r(answer({ mod: SEA })); });
    await d.click(d.q('[data-mods-describe-show]'));
    await d.waitFor(() => d.q('[data-mods-describe-cancel]'), { what: 'Cancel' });
    await d.click(d.q('[data-mods-describe-cancel]'));
    release();
    await d.settle(50);
    assert.equal(d.qa('[data-mods-described]').length, 0, 'an answer after Cancel is not shown');
    assert.equal(d.q('[data-mods-describe-show]').disabled, false);
  });
});

test('a mod that changes the page is a palette of its own: light or dark and the quiet greys follow it', async () => {
  const { moddedColors, customRootState, studioOnScreen } = await server.ssrLoadModule('/src/v2/shell/theme.ts');
  const base = { bg: '#000000', surface: '#141414', text: '#f5f5f5', accent: '#d9738f' };
  assert.equal(moddedColors({ accent: '#00aaff', radius: 'soft' }, base), null, 'an accent or corners alone leave the theme as it is');
  assert.deepEqual(moddedColors({ bg: '#faf7ef', text: '#23201a' }, base), { ...base, bg: '#faf7ef', text: '#23201a' });
  assert.equal(moddedColors({ bg: '#faf7ef' }, null), null);
  assert.equal(customRootState(moddedColors({ bg: '#faf7ef', surface: '#efe9db', text: '#23201a' }, base), false).mode, 'light');
  const studio = { bg: '#1a2030', surface: '#242c40', text: '#e8ecf4', accent: '#7aa2ff' };
  assert.equal(studioOnScreen(studio, false), studio);
  assert.equal(studioOnScreen({ ...studio, bg: '#faf7ef', text: '#23201a' }, true).bg, '#faf7ef', 'true black is for dark pages');
  const black = moddedColors({ text: '#ffffff' }, studioOnScreen(studio, true));
  assert.equal(black.bg, '#000000', 'a mod for the text alone leaves a true black page black');
  assert.notEqual(black.surface, studio.surface);
  await withDom(server, {}, async (d) => {
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const E = d.React.createElement; const root = d.w.document.documentElement;
    let setMod;
    const Host = () => { const [mod, set] = d.React.useState(null); setMod = set; useTheme(mod); return null; };
    await d.mount(E(Host));
    const now = () => [root.dataset.theme, root.dataset.custom ?? null, root.dataset.oled ?? null, root.style.getPropertyValue('--bg')];
    const before = now();
    assert.equal(before[1], null);
    const paper = { bg: '#faf7ef', surface: '#efe9db', text: '#23201a', accent: '#8a3b12' };
    await d.act(async () => setMod(paper));
    assert.deepEqual(now(), ['light', 'on', null, '#faf7ef']);
    await d.act(async () => setMod({ ...paper, bg: '#04141f', surface: '#0b2230', text: '#e6f3f7' }));
    assert.deepEqual(now(), ['dark', 'on', null, '#04141f']);
    await d.act(async () => setMod(null));
    assert.deepEqual(now(), before, 'without the mod everything is as it was');
  });
});

test('Try again asks for the same words, and a full list keeps every mod it has', async () => {
  const asked = [];
  await withDom(server, { handler: (rel, _m, body) => { if (rel !== '/api/mods/describe') return undefined; asked.push((typeof body === 'string' ? JSON.parse(body) : body).text); return answer({ mod: SEA }); } }, async (d) => {
    const { DescribeChange } = await d.ssr('/src/v2/shell/DescribeChange.tsx');
    const kept = [];
    await d.mount(d.React.createElement(DescribeChange, { taken: Array.from({ length: 32 }, (_, i) => `mod ${i}`), onKeep: (m) => kept.push(m) }));
    await d.setValue(d.q('[data-mods-describe-text]'), 'deep sea');
    await d.click(d.q('[data-mods-describe-show]'));
    await d.waitFor(() => d.q('[data-mods-described]'), { what: 'the look' });
    assert.match(d.q('[data-mods-describe-status]').textContent, /Deep sea/, 'the status line says it is there');
    await d.setValue(d.q('[data-mods-describe-text]'), '');
    await d.click(d.q('[data-mods-described-again]'));
    await d.waitFor(() => asked.length === 2 && d.q('[data-mods-described]'), { what: 'asked again' });
    assert.deepEqual(asked, ['deep sea', 'deep sea']);
    await d.click(d.q('[data-mods-described-keep]'));
    assert.equal(kept.length, 0);
    assert.match(d.q('[data-mods-describe-status]').textContent, /32 mods already/);
    assert.ok(d.q('[data-mods-described]'), 'the look stays, to keep it after removing one');
  });
});

test('a colour the build has shortened is read like the long one', async () => {
  const { normalizeColor, parseHex } = await server.ssrLoadModule('/src/v2/shell/theme.ts');
  assert.deepEqual(['#000', '#FfF', '#1a9', '#000f', '#11223344', ' #abc '].map((c) => normalizeColor(c)), ['#000000', '#ffffff', '#11aa99', '#000000', '#112233', '#aabbcc']);
  assert.equal(normalizeColor('#0000'), null, 'nothing to see is no colour');
  for (const bad of ['#', '#1', '#12', '#12345', '#1234567', '#ggg', '000']) assert.equal(normalizeColor(bad), null, bad);
  assert.equal(normalizeColor('color-mix(in oklab, #000 80%, var(--text))', () => '#fff'), normalizeColor('color-mix(in oklab, #000000 80%, #ffffff)'));
  assert.equal(parseHex('#abc'), null, 'a colour being typed still needs its six digits');
});

test('the colours on a true black page are read, and the browser bar goes back with the mod', async () => {
  await withDom(server, {}, async (d) => {
    const { useTheme, readScreenColors } = await d.ssr('/src/v2/shell/theme.ts');
    const root = d.w.document.documentElement;
    const style = d.w.document.createElement('style');
    style.textContent = ':root { --bg: #000; --surface: #1c1c1b; --text: #f5f4ef; --accent: #3d9970; }';
    d.w.document.head.appendChild(style);
    const meta = d.w.document.createElement('meta'); meta.name = 'theme-color'; meta.content = '#123456'; d.w.document.head.appendChild(meta);
    let setMod;
    const Host = () => { const [mod, set] = d.React.useState(null); setMod = set; useTheme(mod); return null; };
    await d.mount(d.React.createElement(Host));
    assert.deepEqual(readScreenColors(), { bg: '#000000', surface: '#1c1c1b', text: '#f5f4ef', accent: '#3d9970' });
    assert.equal(meta.content, '#000000');
    await d.act(async () => setMod({ bg: '#faf8f4', surface: '#f0ece3', text: '#1f1d1a', accent: '#8c2d4a' }));
    assert.equal(meta.content, '#faf8f4');
    await d.act(async () => setMod(null));
    assert.equal(meta.content, '#000000');
    assert.equal(root.dataset.custom, undefined);
  });
});
