'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.resolve(__dirname, '../..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');

test('workflows-api uses exact server routes without inventing fields', () => {
  const api = read('src/v2/data/workflows-api.ts');
  assert.match(api, /\/api\/workflows'\)/);
  assert.match(api, /\/api\/workflows\/executions\?/);
  assert.match(api, /\/api\/workflows\/\$\{encodeURIComponent\(id\)\}\/active/);
  assert.match(api, /\/api\/workflows\/\$\{encodeURIComponent\(id\)\}\/run/);
  assert.match(api, /export class WorkflowsApiError/);
});

test('Workflows surface implements list, toggle, manual run, executions, error/denial states, and n8n editor hand-off', () => {
  const src = read('src/v2/surfaces/Workflows.tsx');
  assert.match(src, /data-workflows-surface/);
  assert.match(src, /data-workflow-toggle=/);
  assert.match(src, /role="switch"/);
  assert.match(src, /data-workflow-run=/);
  assert.match(src, /data-workflow-open-n8n=/);
  assert.match(src, /RUN_UNAVAILABLE/);
  assert.match(src, /WORKFLOW_INACTIVE/);
  assert.match(src, /N8N_KEY_MISSING/);
  assert.match(src, /data-workflows-key-missing/);
  assert.match(src, /data-workflows-setup-open/);
  assert.match(src, /data-workflows-executions/);
  assert.match(src, /data-execution-error=/);
  assert.match(src, /data-workflows-editor-link/);
  assert.match(src, /data-workflows-unauth/);
  assert.match(src, /data-workflows-forbidden/);
  assert.match(src, /data-workflows-unconfigured/);
  assert.match(src, /data-workflows-error/);
  assert.match(src, /data-workflows-retry/);
  assert.doesNotMatch(src, /<iframe/i, 'Workflows surface must not be an iframe escape hatch');
});

test('Agents, Rail, and AppShell route Workflows to #/agents/workflows while preserving workspace switcher', () => {
  const agents = read('src/v2/surfaces/Agents.tsx');
  const rail = read('src/v2/shell/Rail.tsx');
  const shell = read('src/v2/shell/AppShell.tsx');
  assert.match(agents, /sub === 'workflows'/);
  assert.match(agents, /<WorkflowsSurface \/>/);
  assert.match(rail, /nav\('agents', 'workflows'\)/);
  assert.doesNotMatch(shell, /go\('agents', 'workflows'\)/, 'the phone bar has no Workflows tab any more (L38 PR 4): the drawer draws the Agents list that has the row');
});
