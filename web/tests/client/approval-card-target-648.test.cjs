const srcPath = require('./src-path.cjs');
// #648 review: the approval card's resolved file path. The Diary builds its pending card the same
// way chat does, so it carries the path too; and invisible Unicode direction controls in a name,
// path or argument are shown as visible escapes, so what the card displays is what the edit does.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');

const load = (file) => {
  const exports = {};
  vm.runInNewContext(ts.transpileModule(fs.readFileSync(srcPath(file), 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS } }).outputText, { exports, require: () => ({}) });
  return exports;
};

const CONTROLS = ['‎', '‏', '‪', '‫', '‬', '‭', '‮', '⁦', '⁧', '⁨', '⁩'];

test('every bidi embedding, override, isolate and direction mark becomes a visible escape', () => {
  const { showDirectionControls } = load('visible-controls.ts');
  for (const c of CONTROLS) {
    const code = c.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0');
    assert.equal(showDirectionControls(`a${c}b`), `a<U+${code}>b`);
  }
  // A name that would display as "notes.md" but ends in "exe" read left to right.
  assert.equal(showDirectionControls('noevia projects/Trip/Text/‮dm.exe'), 'noevia projects/Trip/Text/<U+202E>dm.exe');
  // Ordinary text, including accents and right-to-left letters themselves, is untouched.
  for (const s of ['notes.md', 'résumé.md', 'ملاحظات.md', 'noevia projects/QA 648/Text/qa.md', '']) assert.equal(showDirectionControls(s), s);
  // Signs that cannot be seen: shown, too, except where they are part of the writing.
  for (const c of ['\u200B', '\u200C', '\u200D', '\u2060', '\uFEFF', '\u00AD', '\u061C', '\u3164', '\u{E0061}', '\u0000', '\u0008', '\u001B', '\u007F', '\u009B', '\u2028', '\u2800', '\uFE00', '\uFE0E', '\uFE0F', '\u{E0100}']) {
    assert.equal(showDirectionControls(`a${c}b`), `a<U+${c.codePointAt(0).toString(16).toUpperCase().padStart(4, '0')}>b`);
  }
  for (const s of ['\u{1F469}\u200D\u{1F4BB} done', '\u{1F469}\u{1F3FD}\u200D\u{1F4BB}', '\u2764\uFE0F\u200D\u{1F525}', '\u0645\u06CC\u200C\u062E\u0648\u0627\u0647\u0645', '\u{1F600}', '\u2764\uFE0F', '1\uFE0F\u20E3', '\u845B\u{E0100}', 'a\tb\nc']) assert.equal(showDirectionControls(s), s);
  const all = showDirectionControls(CONTROLS.join(''));
  assert.doesNotMatch(all, /[‎‏‪-‮⁦-⁩]/);
});

async function withSsr(run) {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({
    configFile: false, root: path.resolve(__dirname, '../..'), server: { middlewareMode: true }, appType: 'custom',
    plugins: [(await import('@vitejs/plugin-react')).default()],
  });
  global.window = { matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }), addEventListener() {}, removeEventListener() {} };
  global.document = { documentElement: { dataset: {} } };
  global.localStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  global.navigator = { language: 'en-GB', languages: ['en-GB'] };
  try { await run(server); } finally {
    delete global.window; delete global.document; delete global.localStorage; delete global.navigator;
    await server.close();
  }
}
