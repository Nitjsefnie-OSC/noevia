'use strict';
// The approval card: the one amber, app-made look for "asking before acting". Three promises: it reads clearly in every theme, nothing a person or a
// model styles can change it, and a card the model writes can never borrow it.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { resolve, over, contrastOf } = require('./css-color-eval.cjs');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
const css = fs.readFileSync(path.join(V2, 'tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const block = (sel) => {
  const at = css.indexOf(`\n${sel} {`);
  assert.ok(at >= 0, `${sel} exists`);
  const body = css.slice(css.indexOf('{', at) + 1, css.indexOf('}', at));
  return Object.fromEntries([...body.matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((m) => [m[1], m[2].trim()]));
};
const DARK = block('.nv-approval');
const THEMES = { dark: DARK, 'true black': { ...DARK, ...block(':root[data-oled] .nv-approval') }, light: { ...DARK, ...block('[data-theme="light"] .nv-approval') } };

test('every text and button colour on the card meets AA in dark, true black and light', () => {
  for (const [name, vars] of Object.entries(THEMES)) {
    const c = (token) => resolve(vars[token], vars);
    const card = c('--surface');
    for (const token of ['--text', '--text-muted', '--text-subtle', '--warning', '--danger', '--success']) {
      for (const [ground, colour] of [['card', card], ['code box', c('--bg')]]) {
        const got = contrastOf(c(token), colour);
        assert.ok(got >= 4.5, `${name}: ${token} on the ${ground} is ${got.toFixed(2)}:1`);
      }
    }
    assert.ok(contrastOf(c('--accent-fg'), c('--accent')) >= 4.5, `${name}: Approve`);
    assert.ok(contrastOf(c('--text'), c('--field')) >= 4.5, `${name}: Deny`);
    assert.ok(contrastOf(c('--text'), over(c('--field-hover'), card)) >= 4.5, `${name}: Deny, pointed at`);
    assert.ok(contrastOf(c('--approval-edge'), card) >= 3, `${name}: the amber edge`);
    assert.ok(contrastOf(c('--accent'), card) >= 3, `${name}: the Approve button against the card`);
  }
});

test('the card has its own colours: nothing on it follows a preset, Theme Studio or a mod', () => {
  for (const [name, vars] of Object.entries(THEMES)) for (const [k, v] of Object.entries(vars)) assert.doesNotMatch(v, /var\(/, `${name} ${k}`);
  for (const token of ['--bg', '--surface', '--text', '--text-muted', '--text-subtle', '--accent', '--accent-fg', '--warning', '--field', '--border']) assert.ok(DARK[token], `${token} is set on the card itself`);
  assert.doesNotMatch(css.match(/\.nv-approval \{[^}]*\}/)[0], /opacity|transparent|color-mix/, 'the card is solid');
});

test('only ApprovalCard draws the look, and a card written by the model cannot reach it', () => {
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  const users = walk(V2).filter((f) => /\.tsx?$/.test(f) && fs.readFileSync(f, 'utf8').replace(/\/\/.*$/gm, '').includes('nv-approval')).map((f) => path.relative(V2, f));
  assert.deepEqual(users, ['components/ApprovalCard.tsx']);
  for (const f of walk(path.join(V2, 'genui'))) assert.doesNotMatch(fs.readFileSync(f, 'utf8'), /ApprovalCard|nv-approval|common\.approvalNeeded/, path.basename(f));
});

test('nothing in web/src but ApprovalCard.tsx gives `nv-approval` or `data-approval`: the look, the amber light and "an approval is open" come from one place', () => {
  // The exact names. data-approval-files, data-approval-call and the like mark parts inside a card and carry no look; the Code tab's question has names of its own (data-question).
  const GIVES = /(?<![\w-])(?:nv-approval|data-approval)(?![\w-])|\bdataset\.approval\b|\bdataset\[\s*['"`]approval['"`]/;
  const bare = (src) => src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|\s)\/\/.*$/gm, '$1');
  for (const yes of ['<div data-approval="open">', '<div data-approval>', "cn('p-4 nv-approval', x)", "el.setAttribute('data-approval', 'open')", "{ 'data-approval': 'open' }", "el.dataset.approval = 'open'", "el.dataset['approval']"]) assert.match(bare(yes), GIVES, yes);
  for (const no of ['<section data-approval-files="">', '<dl data-approval-call>', '<section data-question="" className="question">', '// never use `nv-approval` here', '/* data-approval */']) assert.doesNotMatch(bare(no), GIVES, no);
  const SRC = path.join(V2, '..');
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  const files = walk(SRC).filter((f) => /\.(?:[cm]?[jt]sx?|html|svg)$/.test(f));
  assert.ok(files.length > 200, `${files.length} files read`);
  assert.deepEqual(files.filter((f) => GIVES.test(bare(fs.readFileSync(f, 'utf8')))).map((f) => path.relative(SRC, f)), ['v2/components/ApprovalCard.tsx']);
  assert.match(css, /:has\(\[data-approval="open"\]\)/, 'the light at Send asks for the same name');
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const call = (over = {}) => ({ name: 'write_file', args: '{"path":"notes.md","content":"one\\ntwo"}', target: 'notes.md', status: 'pending', approvalId: 'ap-1', ...over });
const mount = async (d, calls, onDecide = () => {}) => {
  const { ToolCalls } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  await d.mount(d.React.createElement(ToolCalls, { calls, onDecide }));
};

test('a chat request shows the whole action without a tap, and asks Approve, Deny, then the wider permission', async () => {
  await withDom(server, {}, async (d) => {
    const got = [];
    await mount(d, [call()], (id, answer) => got.push([id, answer]));
    const card = d.q('[data-approval="open"]');
    assert.ok(card);
    assert.match(card.textContent, /Approval needed/);
    assert.match(card.textContent, /Write file · notes\.md/);
    const box = card.querySelector('[data-approval-call]');
    assert.equal(box.querySelectorAll('dt').length, 2, 'arguments are rows');
    assert.match(box.textContent, /one\ntwo/, 'line breaks read as line breaks');
    const buttons = [...card.querySelectorAll('button')];
    assert.deepEqual(buttons.map((b) => b.textContent), ['Approve', 'Deny', 'Allow for this chat']);
    for (const b of buttons) await d.click(b);
    assert.deepEqual(got, [['ap-1', 'approve'], ['ap-1', 'deny'], ['ap-1', 'approve_all']]);
  });
});

test('a call that must be asked every time never offers the wider permission; an answered call is an ordinary row', async () => {
  await withDom(server, {}, async (d) => {
    await mount(d, [call({ once: true }), call({ status: 'done', approvalId: undefined })]);
    assert.equal(d.qa('[data-approval]').length, 1);
    assert.deepEqual([...d.q('[data-approval]').querySelectorAll('button')].map((b) => b.textContent), ['Approve', 'Deny']);
  });
});

test('hidden direction marks show themselves, and arguments that rows could misstate stay as raw text', async () => {
  await withDom(server, {}, async (d) => {
    const { argRows } = await d.ssr('/src/v2/components/ApprovalCard.tsx');
    assert.deepEqual(argRows('{"a":1,"b":"x"}'), [['a', '1'], ['b', 'x']]);
    // The text "true" and the value true, an empty text, and outer spaces never look like something else.
    assert.deepEqual(argRows('{"a":"true","b":true,"c":"1","d":1,"e":"null","f":null,"g":"","h":" x","i":"[1]"}').map((r) => r[1]), ['"true"', 'true', '"1"', '1', '"null"', 'null', '""', '" x"', '"[1]"']);
    assert.equal(argRows('{"path":"safe.md","path":"other.md"}'), null, 'a name used twice');
    for (const raw of ['[1]', 'not json', '"text"', '', undefined]) assert.equal(argRows(raw), null);
    await mount(d, [call({ target: 'a\u202Eb', args: '{"path":"a\u202Eb"}' })]);
    const text = d.q('[data-approval]').textContent;
    assert.equal(text.split('<U+202E>').length - 1, 2);
    assert.ok(!text.includes('\u202E'));
  });
});

test('the end of what is approved is never out of sight without saying so', async () => {
  const lines = (n) => `start${'\n'.repeat(n)}delete everything`;
  await withDom(server, {}, async (d) => {
    await mount(d, [call({ args: JSON.stringify({ content: lines(60) }) })]);
    const box = () => d.q('[data-approval-call]');
    assert.match(box().textContent, /delete everything/, '60 blank lines: all of it is there');
    assert.doesNotMatch(d.q('[data-approval]').outerHTML, /max-h-|overflow-(?:auto|hidden|y)/, 'and nothing scrolls out of view');
  });
  await withDom(server, {}, async (d) => {
    await mount(d, [call({ args: JSON.stringify({ content: lines(300) }) })]);
    assert.doesNotMatch(d.q('[data-approval-call]').textContent, /delete everything/);
    assert.match(d.q('[data-approval-call]').textContent, /The rest is not shown\./, 'a cut is said out loud');
    await d.click(d.q('[data-approval-show-all]'));
    assert.match(d.q('[data-approval-call]').textContent, /delete everything/);
  });
});

test('#4465: an agent\'s proposed change follows the same rule: no scroll box, and a cut is said out loud', async () => {
  const lines = (n) => [{ kind: 'del', text: 'keep the backups' }, ...Array.from({ length: n }, (_, i) => ({ kind: 'same', text: `line ${i}` })), { kind: 'add', text: 'delete everything' }];
  await withDom(server, {}, async (d) => {
    const { WholeDiff } = await d.ssr('/src/v2/components/ApprovalCard.tsx');
    await d.mount(d.React.createElement('div', null,
      d.React.createElement(WholeDiff, { file: 'short.sh', lines: lines(60) }), d.React.createElement(WholeDiff, { file: 'long.sh', lines: lines(300) }),
      d.React.createElement(WholeDiff, { file: 'wide.sh', lines: [{ kind: 'add', text: 'x'.repeat(9000) }, { kind: 'add', text: 'delete everything' }] })));
    const [short, long, wide] = d.qa('[data-approval-diff]');
    assert.match(short.textContent, /− *keep the backups/);
    assert.match(short.textContent, /\+ *delete everything/, 'all of a short change is there');
    for (const box of [short, long]) assert.doesNotMatch(box.outerHTML, /max-h-|overflow-|class="diff"/, 'nothing scrolls out of view');
    for (const box of [long, wide]) {
      assert.doesNotMatch(box.textContent, /delete everything/);
      assert.match(box.textContent, /The rest is not shown\./);
      await d.click(box.querySelector('[data-approval-show-all]'));
      assert.match(box.textContent, /delete everything/);
      assert.doesNotMatch(box.textContent, /The rest is not shown/);
    }
  });
  const fs = require('node:fs'), path = require('node:path');
  const page = fs.readFileSync(path.join(__dirname, '../../src/v2/surfaces/Agents.tsx'), 'utf8');
  assert.equal(page.split('renderDiff={(diff) => <WholeDiff {...diff} />}').length - 1, 2, 'both agent pages draw it with this component');
});

test('a page draft and raw arguments follow the same rule', async () => {
  const long = `start${'\n'.repeat(300)}last line`;
  await withDom(server, { role: 'member', handler: () => undefined }, async (d) => {
    await mount(d, [call({ name: 'space_page_save', once: true, args: JSON.stringify({ spaceId: 's', title: 'T', content: long }) }), call({ args: long })]);
    await d.waitFor(() => d.qa('[data-approval-show-all]').length === 2, { what: 'both say the rest is not shown' });
    for (const b of d.qa('[data-approval-show-all]')) await d.click(b);
    assert.equal(d.text().split('last line').length - 1, 2);
  });
});

test('where text came from is said in normal size with a mark, not in small print', async () => {
  await withDom(server, {}, async (d) => {
    await mount(d, [call({ provenance: [{ source: 'a web page', field: 'content' }] })]);
    const note = d.q('[data-testid="tool-approval-provenance"]');
    assert.ok(note.querySelector('svg'));
    assert.match(note.className, /\btext-sm\b/); assert.match(note.className, /\bfont-medium\b/);
  });
});

test('a request nobody answered yet has no outcome', async () => {
  await withDom(server, {}, async (d) => {
    const { ApprovalOutcome } = await d.ssr('/src/v2/components/AgentApprovalArgs.tsx');
    await d.mount(d.React.createElement(ApprovalOutcome, { state: 'open' }));
    assert.doesNotMatch(d.text(), /Expired|Approved|Rejected/);
  });
});
