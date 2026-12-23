'use strict';
// noevia#2907: read_project_file's cuts (a file's first 8 000 units, a document's pages, an
// instruction skill's part) behind NOEVIA_INAPP_CLIP_SAFE=1. Unset (and every other value) is
// today's cut; with the switch a cut never ends on the first half of a surrogate pair and the
// offset it names starts at the pair. The Rust front's reads take the same rule (noevia-rs
// crates/document-read pair_safe_end, crates/server-projects file_read.rs).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const { pairSafeEnd, clipSafe } = require('./read-cut.cjs');
const sources = require('./document-sources.cjs');
const skills = require('./instruction-skills.cjs');
// The file read resolves names through dav-parse.wasm (project-file-names.cjs), as the other toolbox tests.
const skipWasm = !fs.existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1' && 'dav-parse.wasm not built';

const ENV = 'NOEVIA_INAPP_CLIP_SAFE';
function withSwitch(value, fn) {
  const before = process.env[ENV];
  if (value === undefined) delete process.env[ENV]; else process.env[ENV] = value;
  const restore = () => { if (before === undefined) delete process.env[ENV]; else process.env[ENV] = before; };
  let out;
  try { out = fn(); } catch (err) { restore(); throw err; }
  if (out && typeof out.then === 'function') return out.finally(restore);
  restore();
  return out;
}
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-read-cut-2907-'));
test.after(() => fs.rmSync(root, { recursive: true, force: true }));

test('the rule: only the switch value 1, only before the end, never an empty piece', () => {
  const s = 'a\u{1F600}b'; // a, high, low, b
  for (const v of [undefined, '0', 'true', ' 1', '']) withSwitch(v, () => { assert.equal(clipSafe(), false, String(v)); assert.equal(pairSafeEnd(s, 0, 2), 2); });
  withSwitch('1', () => {
    assert.equal(clipSafe(), true);
    assert.equal(pairSafeEnd(s, 0, 2), 1, 'ends before the pair');
    assert.equal(pairSafeEnd(s, 0, 3), 3, 'after the pair');
    assert.equal(pairSafeEnd(s, 1, 2), 2, 'never an empty piece');
    assert.equal(pairSafeEnd(s, 0, 4), 4, 'the end of the text');
    assert.equal(pairSafeEnd('a\ud83d', 0, 2), 2, 'a text ending on a lone half is kept');
    assert.equal(pairSafeEnd('a\ud83db', 0, 2), 1, 'any high half, as charCodeAt');
    assert.equal(pairSafeEnd(s, 0, 0), 0);
    assert.equal(pairSafeEnd(5, 0, NaN), NaN, 'a content that is not a string: today\'s cut');
    assert.equal(pairSafeEnd(['\ud83d', 'x', 'y'], 0, 2), 2);
  });
  assert.equal(pairSafeEnd(s, 0, 2, true), 1); assert.equal(pairSafeEnd(s, 0, 2, false), 2);
});

test('a page read through an emoji: today halves it, the safe read pages it whole', () => {
  const w = { dir: path.join(root, 'pages') };
  const version = 'a'.repeat(64);
  const dir = path.join(w.dir, 'project-documents', crypto.createHash('sha256').update('qa-p').digest('hex'));
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, version + '.json'), JSON.stringify({ pages: 1, pageTexts: [{ number: 1, status: 'ok', text: 'ab\u{1F600}cd' }] }));
  const f = { name: 'qa.pdf', document: { availableVersion: version } };
  // "[Page 1; ok]\n" is 13 units, "ab" 2: unit 15 is the high half.
  const read = (offset) => sources.readPages(w, 'qa-p', f, 1, 1, offset, 16);
  for (const v of [undefined, '0']) withSwitch(v, () => {
    const today = read(0);
    assert.equal(today.nextOffset, 16); assert.equal(today.text.charCodeAt(15), 0xd83d);
    assert.equal(read(16).text, '\ude00cd');
  });
  withSwitch('1', () => {
    const first = read(0), second = read(first.nextOffset);
    assert.deepEqual([first.text, first.nextOffset], ['[Page 1; ok]\nab', 15]);
    assert.deepEqual([second.text, second.nextOffset], ['\u{1F600}cd', null]);
    assert.equal(read(40).text, '', 'an offset past the end reads nothing, as today');
    assert.equal(read(40).nextOffset, null);
  });
});

test('a file read whose 8 000-unit cut halves an emoji', { skip: skipWasm }, async () => {
  const { executeToolCall } = require('./toolboxes.cjs').createToolboxes({ documentSources: sources, workspace: () => ({ dir: root }) });
  const files = [{ name: 'QA-cut.md', content: 'x'.repeat(7999) + '\u{1F600}y' }, { name: 'QA-fit.md', content: 'x'.repeat(7998) + '\u{1F600}' }];
  const call = (name) => executeToolCall({ id: 'qa-p', files }, 'read_project_file', JSON.stringify({ name }));
  const head = 'File "QA-cut.md" (8002 chars):\n\n';
  const today = await withSwitch(undefined, () => call('QA-cut.md'));
  assert.equal(today.charCodeAt(head.length + 7999), 0xd83d, "today's lone high half");
  assert.equal(await withSwitch('1', () => call('QA-cut.md')), head + 'x'.repeat(7999) + '\n…[truncated]\nContinue with offset 7999');
  const rest = await withSwitch('1', () => executeToolCall({ id: 'qa-p', files }, 'read_project_file', JSON.stringify({ name: 'QA-cut.md', offset: 7999 })));
  assert.equal(rest, 'File "QA-cut.md" (8002 chars, from offset 7999):\n\n\u{1F600}y', 'the next part starts with the whole pair');
  for (const v of [undefined, '1']) assert.equal(await withSwitch(v, () => call('QA-fit.md')), 'File "QA-fit.md" (8000 chars):\n\n' + 'x'.repeat(7998) + '\u{1F600}');
});

test("an instruction skill's part ends before a halved pair and names that offset", () => {
  const meta = 'name: Review\ndescription: Review the notes\nversion: 1';
  const head = `---\n${meta}\n---\n`;
  const skillFile = (at) => {
    let body = 'x'.repeat(600);
    if (at != null) { const i = at - head.length; body = body.slice(0, i) + '\u{1F600}' + body.slice(i + 2); }
    return { name: 'review.md', content: head + body };
  };
  const project = (file) => {
    const p = { files: [file], toolboxes: ['core'] }; skills.reconcile(p);
    p.instructionSkills = { 'review.md': { enabled: true, reviewedHash: skills.hash(file.content), reviewedAt: 1 } };
    return p;
  };
  const endOf = (out) => Number(/Continue with offset (\d+)\.$/.exec(out)[1]);
  const probe = project(skillFile(null));
  const end = endOf(skills.read(probe, probe.files[0], probe, 0, 500));
  assert.ok(end > head.length + 2 && end < head.length + 598, `the probe cut lands in the body (${end})`);
  const p = project(skillFile(end - 1)); // the high half is the last unit of the first part
  const f = p.files[0];
  withSwitch(undefined, () => {
    const out = skills.read(p, f, p, 0, 500);
    assert.equal(endOf(out), end);
    assert.match(out, /\ud83d\nSkill is not loaded in full/);
  });
  withSwitch('1', () => {
    const out = skills.read(p, f, p, 0, 500);
    assert.equal(endOf(out), end - 1);
    assert.doesNotMatch(out, /[\ud800-\udbff](?![\udc00-\udfff])/);
    const next = skills.read(p, f, p, end - 1, 500);
    assert.ok(next.includes('\n\n\u{1F600}x'), 'the next part starts with the whole pair');
  });
});
