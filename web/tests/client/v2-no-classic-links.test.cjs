// The grep gate for deleting the classic screen: no string in src/v2 points a person at a classic address or promotes
// the retired screen. Classic now names a mode within v2. v2's own "Open Noevia" buttons on the /device page point at "/" and are the one allowed link
// (the server serves v2 there once classic is gone).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const V2 = path.resolve(__dirname, '../../src/v2');

function walk(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name.startsWith('.')) continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full, out);
    else if (/\.(ts|tsx)$/.test(entry.name)) out.push(full);
  }
  return out;
}

/** The code of a file without its comments, so a comment that explains "the same as classic" does not count. */
function code(text) {
  return text.replace(/\/\*[\s\S]*?\*\//g, '').split('\n').map((line) => line.replace(/(^|[^:'"`])\/\/.*$/, '$1')).join('\n');
}

const files = walk(V2).map((file) => ({ rel: path.relative(V2, file), text: code(fs.readFileSync(file, 'utf8')) }));

const FORBIDDEN = [
  [/href=\{?["'`]\/models/, 'a link to /models'],
  [/href=\{?["'`]\/settings/, 'a link to a classic /settings page'],
  [/(?:location\.(?:href|assign|replace)\s*(?:=|\())\s*["'`]\/(?:models|settings|\?|["'`])/, 'a jump to a classic page'],
  [/ui=classic/, 'the classic switch'],
];

test('the scan sees v2', () => {
  assert.ok(files.length > 100);
});

for (const [pattern, what] of FORBIDDEN) {
  test(`src/v2 holds no ${what}`, () => {
    const hits = files.filter((f) => pattern.test(f.text)).map((f) => f.rel);
    assert.deepEqual(hits, []);
  });
}

test('Classic only names the in-app mode, never the retired screen', () => {
  // Scope the exception to the label and the mode identifiers. URL checks above scan the entire file.
  const hits = files.filter(({ rel, text }) => {
    // The mode label, and the Agent rail entry that opens the classic list (it names the same in-app mode).
    if (rel.startsWith('i18n/shell/')) text = text.replace(/"shell[.]mode[.]classic": "[^"]+"/, '').replace(/"rail[.]agent[.]more": "[^"]+"/, '');
    // Settings > Layout names the locked Agent rail rows by their own labels, so it repeats that entry's name.
    if (rel.startsWith('i18n/settings/')) text = text.replace(/"settings[.]agentRail[.]locked": "[^"]+"/, '').replace(/"settings[.]type[.]classic": "[^"]+"/, ''); // and one of the font sets is called Classic
    if (rel === 'shell/ModeSwitch.tsx' || rel === 'shell/mode-intent.ts') text = text.replace(/'shell[.]mode[.]classic'|'classic'|"classic"/g, '');
    if (rel === 'shell/AppearancePage.tsx') text = text.replace(/'settings[.]type[.]classic'|'classic'|\bclassic: /g, '');
    // Searching for that font set by its name finds the Fonts group.
    if (rel === 'lib/settings-search.ts') text = text.replace(/\bsans classic inter\b/, 'sans inter');
    // The slim menu's tables are keyed by the same mode names.
    if (rel === 'shell/SlimMenu.tsx') text = text.replace(/\bclassic: /g, '');
    return /["'`>][^"'`<\n]*\b[Cc]lassic\b[^"'`<\n]*["'`<]/.test(text);
  }).map((f) => f.rel);
  assert.deepEqual(hits, []);
});

test('the only href="/" in v2 is the Open Noevia button of the device approval page', () => {
  const hits = files.filter((f) => /href=["'{`]+\/["'}`]/.test(f.text)).map((f) => f.rel);
  assert.deepEqual(hits, ['shell/DeviceApprovalPage.tsx']);
});
