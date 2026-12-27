'use strict';
// Sweep (misc), on the production line's v2 language layer (src/v2/i18n): the model picker says when its
// lists could not be read instead of swallowing the failure, and the generative UI's last English strings
// (the select placeholder, the locked choice) are keyed. The rendering checks that nothing English is left on
// the sign-in, composer, quick toggles, generative UI and Diary are in tests/client/v2-i18n.test.cjs, which
// scans every v2 file and renders the screens in German and Norwegian.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.join(__dirname, '..', '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');
const LOCALES = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];

test('the model picker reports a failed model list and a failed effort read (checked in source: they render only when open)', () => {
  const picker = read('src/v2/components/ModelPicker.tsx');
  assert.doesNotMatch(picker, /fetchReasoningSettings\([^)]*\)\.then\([\s\S]{0,200}?\}\)\.catch\(\(\) => undefined\)/, 'effort load failures are not swallowed');
  assert.match(picker, /\.catch\(\(\) => \{ if \(live\) setState\((?:\(prev\) => \(prev\.models \? prev : )?\{ models: \[\], failed: true \}\)?\); \}\)/);
  assert.match(picker, /role="alert"[^>]*>\{t\('chat\.model\.loadError'\)\}/);
  assert.match(picker, /role="alert"[^>]*>\{t\('chat\.model\.effortLoadError'\)\}/);
});

test('the generative UI select placeholder and the answered line are keyed', () => {
  const genui = read('src/v2/genui/Renderer.tsx');
  assert.doesNotMatch(genui, />Select…</);
  assert.doesNotMatch(genui, /You chose: \{/);
  assert.match(genui, /t\('chat\.genui\.select'\)/);
  assert.match(genui, /t\('chat\.genui\.answered', \{ answer:/);
});

test('every key the sweep added is in all nine catalogues of its area', () => {
  const keys = { chat: ['chat.model.loadError', 'chat.model.effortLoadError', 'chat.genui.select', 'chat.genui.answered', 'chat.approval.sendFailed', 'chat.routing.decideError'], shell: ['shell.workspace.listsNotLoaded', 'shell.signOutFailed', 'rail.searchChatsFailed'], engine: ['engine.tel.failed'], agents: ['agents.tools.stillPreparing', 'agents.harness.start'] };
  for (const [area, list] of Object.entries(keys)) {
    for (const loc of LOCALES) {
      const src = read(`src/v2/i18n/${area}/${loc}.ts`);
      for (const key of list) assert.ok(src.includes(`"${key}":`), `${area}/${loc} has ${key}`);
    }
  }
});
