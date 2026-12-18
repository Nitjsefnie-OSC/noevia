'use strict';
// Settings sweep (v2 shell): failed loads show an error state instead of defaults or "No loaded model", and a stale
// error clears once a later read succeeds. Static source checks, like the other v2 shell tests. (The sweep's
// translation checks are covered by tests/client/v2-i18n.test.cjs, which scans every v2 file for English.)
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const V2_SHELL = path.join(__dirname, '..', '..', 'src', 'v2', 'shell');
const panes = fs.readFileSync(path.join(V2_SHELL, 'SettingsPanes.tsx'), 'utf8');

test('a read that succeeds after a failed one clears the error', () => {
  assert.match(panes, /load\(\)\.then\(\(v\) => \{ if \(live\) \{ setValue\(v\); setError\(''\); \} \}\)/);
});

test('failed Engine and Privacy loads show an error state, not false defaults or "No loaded model"', () => {
  for (const name of ['routingError', 'reasoningError', 'samplingError', 'modelsError', 'framingError', 'mirrorError']) {
    assert.match(panes, new RegExp(`const \\[[^\\]]*, ${name}\\]|, ${name}\\] = useLoad`), `${name} must be captured from useLoad`);
  }
  assert.match(panes, /function LoadFailed\(\)/);
  assert.match(panes, /\{modelsError \? <LoadFailed \/> : mtpModels\.length === 0/, 'No loaded model text only renders when the model list loaded');
  assert.match(panes, /\{routingError \? <LoadFailed \/> : \(?\s*<Choice/);
  assert.match(panes, /\{reasoningError \? <LoadFailed \/> : \(?\s*(?:<>\s*)?<Choice/);
  assert.match(panes, /\{samplingError \? <LoadFailed \/> : \(?\s*<Row/);
  assert.match(panes, /\{framingError \|\| mirrorError/);
});

test('dates in Settings go through the language formatter, not the browser default', () => {
  assert.doesNotMatch(panes, /toLocaleString\(undefined/);
  assert.match(panes, /const when = \(ms: number\) => formatDateTime\(ms\);/);
});
