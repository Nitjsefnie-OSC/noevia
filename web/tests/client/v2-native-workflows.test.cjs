'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.resolve(__dirname, '../..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');

test('flows-api calls the server routes and keeps the server’s own error sentence', () => {
  const api = read('src/v2/data/flows-api.ts');
  assert.match(api, /'\/api\/flows'\)/);
  assert.match(api, /\/api\/flows\/runs\?/);
  assert.match(api, /`\/api\/flows\/\$\{encodeURIComponent\(id\)\}`/);
  assert.match(api, /\$\{one\(id\)\}\/run`, 'POST', \{ input, timezone \}/);
  assert.match(api, /\$\{oneRun\(runId\)\}\/cancel`/);
  assert.match(api, /typeof body\?\.error === 'string' \? body\.error/);
});

test('the native page lists, runs, stops, shows steps, edits and asks before deleting', () => {
  const src = read('src/v2/surfaces/NativeWorkflows.tsx');
  for (const marker of [/data-flows-surface/, /data-flow-run=/, /data-flow-run-stop=/, /data-flow-steps=/, /data-flows-editor/, /data-flows-delete-confirm/, /data-flows-empty/, /data-flows-error=/]) {
    assert.match(src, marker);
  }
  assert.doesNotMatch(src, /window\.(confirm|alert|prompt)/);
  assert.doesNotMatch(src, /dangerouslySetInnerHTML/, 'step output is shown as text');
});

test('the Workflows route shows the native page only behind its switch', () => {
  const agents = read('src/v2/surfaces/Agents.tsx');
  assert.match(agents, /const nativeWorkflows = flags\.nativeWorkflows === true;/);
  assert.match(agents, /nativeWorkflows \? \(flagsSettled \? <NativeWorkflowsSurface \/> : null\) : <WorkflowsSurface \/>/);
  assert.match(read('src/shared/features/api.ts'), /'nativeWorkflows'/);
});

test('#/workflows is the native page with the switch on and the explanation otherwise', () => {
  const shell = read('src/v2/shell/AppShell.tsx');
  assert.match(shell, /case 'workflows': return <WorkflowsRoute \/>;/);
  assert.match(shell, /if \(!settled\) return null;\n  return flags\.nativeWorkflows === true \? <NativeWorkflowsPage \/> : <WorkflowsRouteOff \/>;/);
});
