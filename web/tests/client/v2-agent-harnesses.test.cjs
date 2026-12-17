'use strict';
// UI PR4 (plan 2026-12-03-9slot-autorouter §3.1 and §3.3): the Agents run chooser lists the server's harnesses from GET /api/code/harnesses,
// words unavailability and sign-in state plainly (a reason code is never printed), falls back to "not available on this server" on a 404
// or with the switch off (no fake list), and the Always / Ask / Never policy keeps "Always" off for writes ("Writes always ask") and saves.
// Fixtures use neutral labels only (no vendor or model names). jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const ROOT = path.join(__dirname, '..', '..');
const read = (...p) => fs.readFileSync(path.join(ROOT, ...p), 'utf8');

const HARNESSES = [
  { id: 'h-a', label: 'Harness A', available: true, reason: null, authModes: ['local'], signedIn: false, localEndpoint: true, version: '1.0.0' },
  { id: 'h-b', label: 'Harness B', available: true, reason: null, authModes: ['api_key', 'cli_login'], signedIn: false, localEndpoint: false, version: '2.0.0' },
  { id: 'h-c', label: 'Harness C', available: true, reason: null, authModes: ['cli_login'], signedIn: true, localEndpoint: false, version: '3.0.0' },
  { id: 'h-d', label: 'Harness D', available: false, reason: 'cannot_pin', authModes: ['cli_login'], signedIn: false, localEndpoint: true, version: '4.0.0' },
  { id: 'h-e', label: 'Harness E', available: false, reason: 'some_future_code', authModes: [], signedIn: false, localEndpoint: false, version: '5.0.0' },
];
const ASK_ALL = { read_workspace: 'ask', edit_workspace: 'ask', shell: 'ask', network: 'ask', read_outside_workspace: 'ask', mcp_tools: 'ask', os_actions: 'ask' };

function makeHandler({ flags = { codeHarness: true }, harnesses = () => ({ harnesses: HARNESSES }), policy = () => ({ policy: ASK_ALL }), put } = {}) {
  return (rel, method, body) => {
    if (rel === '/api/features') return { flags };
    if (rel === '/api/code/harnesses') return harnesses();
    if (rel === '/api/code/policy' && method === 'PUT') return put ? put(body) : { policy: body.policy };
    if (rel === '/api/code/policy') return policy();
    return undefined;
  };
}

async function mountPolicy(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { HarnessPolicy } = await d.ssr('/src/v2/surfaces/AgentHarnesses.tsx');
  await d.mount(d.React.createElement(HarnessPolicy, {}));
  await d.settle(80);
}
const row = (d, id) => d.qa(`[data-harness="${id}"]`)[0];

async function openPolicy(d) {
  await mountPolicy(d);
  await d.waitFor(() => d.qa('[data-harness-policy] > button')[0], { what: 'the policy disclosure' });
  await d.click(d.qa('[data-harness-policy] > button')[0]);
}

test('policy: "Always" is off for every write category, with "Writes always ask", and for network and connected tools; only the two reads may be Always', async () => {
  await withDom(server, { handler: makeHandler() }, async (d) => {
    await openPolicy(d);
    await d.waitFor(() => d.qa('[data-policy-row]').length === 7, { what: 'seven policy rows' });
    assert.deepEqual(d.qa('[data-policy-row]').map((r) => r.getAttribute('data-policy-row')), ['read_workspace', 'edit_workspace', 'shell', 'network', 'read_outside_workspace', 'mcp_tools', 'os_actions']);
    const always = (c) => d.qa(`[data-policy-row="${c}"] [data-policy-mode="always"]`)[0];
    // #291: the shell row says "Commands always ask"; edit and OS actions keep the write wording, on the row and on the off Always button.
    for (const [c, why] of [['edit_workspace', 'Writes always ask'], ['shell', 'Commands always ask'], ['os_actions', 'Writes always ask']]) {
      assert.equal(always(c).disabled, true, `${c}: Always is off`);
      assert.equal(d.qa(`[data-policy-row="${c}"] [data-policy-writes]`)[0].textContent, why, `${c}: says why`);
      assert.equal(always(c).getAttribute('title'), why, `${c}: the off Always button says why`);
      assert.equal(d.qa(`[data-policy-row="${c}"] [data-policy-mode="ask"]`)[0].disabled, false);
      assert.equal(d.qa(`[data-policy-row="${c}"] [data-policy-mode="never"]`)[0].disabled, false);
    }
    for (const c of ['network', 'mcp_tools']) {
      assert.equal(always(c).disabled, true, `${c}: Always is off for now`);
      assert.equal(d.qa(`[data-policy-row="${c}"] [data-policy-writes]`)[0].textContent, 'Always asks first, for now', `${c}: says why`);
      assert.equal(d.qa(`[data-policy-row="${c}"] [data-policy-mode="never"]`)[0].disabled, false);
    }
    for (const c of ['read_workspace', 'read_outside_workspace']) {
      assert.equal(always(c).disabled, false, `${c}: Always can be chosen`);
      assert.equal(d.qa(`[data-policy-row="${c}"] [data-policy-writes]`).length, 0);
    }
    assert.ok(!/read_workspace|edit_workspace|os_actions/.test(d.qa('[data-harness-policy]')[0].textContent), 'category codes are not shown');
  });
});

test('policy: choosing a mode saves the whole profile and shows Saved; a stored Always for a write is read back as Ask', async () => {
  const stored = { ...ASK_ALL, edit_workspace: 'always', network: 'never' };
  await withDom(server, { handler: makeHandler({ policy: () => ({ policy: stored }) }) }, async (d) => {
    await openPolicy(d);
    await d.waitFor(() => d.qa('[data-policy-row]').length === 7, { what: 'the rows' });
    const mode = (c, m) => d.qa(`[data-policy-row="${c}"] [data-policy-mode="${m}"]`)[0];
    assert.equal(mode('edit_workspace', 'ask').getAttribute('aria-checked'), 'true', 'a write is never shown as Always');
    assert.equal(mode('network', 'never').getAttribute('aria-checked'), 'true');
    await d.click(mode('read_workspace', 'always'));
    await d.waitFor(() => d.requests.some((r) => r.method === 'PUT'), { what: 'the PUT' });
    const puts = d.requests.filter((r) => r.method === 'PUT');
    assert.equal(puts.length, 1);
    assert.equal(puts[0].url, '/api/code/policy');
    assert.deepEqual(puts[0].body, { policy: { ...ASK_ALL, read_workspace: 'always', network: 'never' } });
    await d.waitFor(() => d.qa('[data-policy-note="saved"]').length, { what: 'Saved' });
    assert.equal(mode('read_workspace', 'always').getAttribute('aria-checked'), 'true');
    // Clicking the disabled Always on a write sends nothing.
    await d.click(mode('shell', 'always'));
    await d.settle(80);
    assert.equal(d.requests.filter((r) => r.method === 'PUT').length, 1);
  });
});

test('policy: a refused save puts the old choice back and says so; a 404 says the policy is not available here', async () => {
  await withDom(server, { handler: makeHandler({ put: () => json({ error: 'no' }, 500) }) }, async (d) => {
    await openPolicy(d);
    await d.waitFor(() => d.qa('[data-policy-row]').length === 7, { what: 'the rows' });
    await d.click(d.qa('[data-policy-row="network"] [data-policy-mode="never"]')[0]);
    await d.waitFor(() => d.qa('[data-policy-note="failed"]').length, { what: 'the failure note' });
    assert.match(d.qa('[data-policy-note="failed"]')[0].textContent, /That change did not save\. Try again\./);
    assert.equal(d.qa('[data-policy-row="network"] [data-policy-mode="ask"]')[0].getAttribute('aria-checked'), 'true');
  });
  await withDom(server, { handler: makeHandler({ policy: () => json({ error: 'not found' }, 404) }) }, async (d) => {
    await openPolicy(d);
    await d.waitFor(() => d.qa('[data-policy-missing]').length, { what: 'the not-available note' });
    assert.match(d.qa('[data-policy-missing]')[0].textContent, /Permission settings are not available on this server\./);
    assert.equal(d.qa('[data-policy-row]').length, 0);
  });
});

test('the mock harness list is gone, and the harness code names no vendor or model', () => {
  assert.ok(!fs.existsSync(path.join(__dirname, '..', '..', 'src', 'v2', 'data', 'mock.ts')), 'the sample data file is gone');
  const agents = read('src', 'v2', 'surfaces', 'Agents.tsx');
  assert.doesNotMatch(agents, /\bHARNESSES\b|\bMODELS\b/);
  for (const file of [['src', 'v2', 'surfaces', 'AgentHarnesses.tsx'], ['src', 'shared', 'harnesses-api.ts'], ['src', 'shared', 'answered-by.ts']]) {
    assert.doesNotMatch(read(...file), /claude|gemini|codex|openai|chatgpt|qwen|goose|opencode|deepseek|anthropic|google|hermes|llama|mistral/i, `${file.join('/')} names no vendor or model`);
    assert.doesNotMatch(read(...file), /auth\.json|\.credentials|oauth_creds|google_accounts|\.codex\/auth|\.gemini\/oauth/, `${file.join('/')} names no token file`);
  }
});
