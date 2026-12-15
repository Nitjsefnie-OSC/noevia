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

async function mountChooser(d, { onStart = () => {} } = {}) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { HarnessChooser } = await d.ssr('/src/v2/surfaces/AgentHarnesses.tsx');
  const E = d.React.createElement;
  function Host() {
    const [value, setValue] = d.React.useState('');
    return E('div', { 'data-host': '', 'data-value': value }, E(HarnessChooser, { task: 'Tidy the notes', value, onChange: (id) => setValue(id), onStart, onCancel() {} }));
  }
  await d.mount(E(Host));
  await d.settle(80);
}
const row = (d, id) => d.qa(`[data-harness="${id}"]`)[0];
const radio = (d, id) => row(d, id).querySelector('[role="radio"]');
const startButton = (d) => d.qa('button').find((b) => /Start/.test(b.textContent));

test('the chooser lists the harnesses the server returns, with their labels, and preselects the first one that can run', async () => {
  await withDom(server, { handler: makeHandler() }, async (d) => {
    await mountChooser(d);
    await d.waitFor(() => d.qa('[data-harness]').length === 5, { what: 'five harness rows' });
    assert.deepEqual(d.qa('[data-harness]').map((r) => r.getAttribute('data-harness')), ['h-a', 'h-b', 'h-c', 'h-d', 'h-e'], 'the server order');
    for (const h of HARNESSES) assert.match(row(d, h.id).textContent, new RegExp(h.label), `${h.id} shows its server label`);
    assert.ok(d.requests.some((r) => r.url === '/api/code/harnesses' && r.method === 'GET'));
    await d.waitFor(() => d.qa('[data-host]')[0].getAttribute('data-value') === 'h-a', { what: 'the first available harness to be chosen' });
    assert.equal(radio(d, 'h-a').getAttribute('aria-checked'), 'true');
    assert.equal(startButton(d).disabled, false);
    await d.click(radio(d, 'h-c'));
    assert.equal(d.qa('[data-host]')[0].getAttribute('data-value'), 'h-c');
  });
});

test('unavailable harnesses say why in plain words, are not selectable, and a reason code is never shown', async () => {
  await withDom(server, { handler: makeHandler() }, async (d) => {
    await mountChooser(d);
    await d.waitFor(() => row(d, 'h-d'), { what: 'the unavailable row' });
    assert.equal(row(d, 'h-d').getAttribute('data-available'), 'false');
    assert.match(row(d, 'h-d').querySelector('[data-harness-reason]').textContent, /Its permissions cannot be locked down yet, so it is switched off\./);
    assert.match(row(d, 'h-e').querySelector('[data-harness-reason]').textContent, /It cannot be used on this server right now\./, 'an unknown code gets the generic sentence');
    assert.ok(radio(d, 'h-d').disabled && radio(d, 'h-e').disabled, 'unavailable radios are off');
    const text = d.qa('[data-host]')[0].textContent;
    assert.ok(!/cannot_pin|some_future_code/.test(text), 'no raw reason code on screen');
    assert.equal(row(d, 'h-a').querySelector('[data-harness-reason]'), null);
  });
});

test('sign-in state: signed in, uses this server, or not signed in with a disabled "Sign in in terminal" that says why', async () => {
  await withDom(server, { handler: makeHandler() }, async (d) => {
    await mountChooser(d);
    await d.waitFor(() => row(d, 'h-b'), { what: 'the rows' });
    assert.equal(row(d, 'h-c').querySelector('[data-harness-signin]').textContent, 'Signed in');
    assert.equal(row(d, 'h-a').querySelector('[data-harness-signin]').textContent, "Uses this server's models");
    assert.equal(row(d, 'h-b').querySelector('[data-harness-signin]').textContent, 'Not signed in');
    const action = row(d, 'h-b').querySelector('[data-harness-signin-action]');
    assert.ok(action, 'a CLI-login harness that is signed out offers the terminal sign-in');
    assert.match(action.textContent, /Sign in in terminal/);
    assert.equal(action.disabled, true, 'no terminal flow in the web app yet: shown off, not faked');
    assert.match(d.qa(`#${action.getAttribute('aria-describedby')}`)[0].textContent, /Signing in runs in a terminal, which the web app does not have yet\./);
    assert.equal(row(d, 'h-c').querySelector('[data-harness-signin-action]'), null, 'signed in: no sign-in action');
    assert.equal(row(d, 'h-a').querySelector('[data-harness-signin-action]'), null, 'no CLI login mode: no sign-in action');
    // §3.2: nothing about token files reaches the screen.
    assert.ok(!/auth\.json|credentials|oauth|token/i.test(d.qa('[data-host]')[0].textContent));
  });
});

test('a 404 (or the switch off) shows "not available on this server": no crash, no fake list, Start off', async () => {
  await withDom(server, { handler: makeHandler({ harnesses: () => json({ error: 'not found' }, 404) }) }, async (d) => {
    await mountChooser(d);
    await d.waitFor(() => d.qa('[data-harness-missing]').length, { what: 'the not-available note' });
    assert.match(d.qa('[data-harness-missing]')[0].textContent, /Coding agents are not available on this server\./);
    assert.equal(d.qa('[data-harness]').length, 0, 'no list');
    assert.equal(startButton(d).disabled, true);
    assert.equal(d.qa('[data-harness-policy]').length, 0, 'no policy editor without harnesses');
  });
  await withDom(server, { handler: makeHandler({ flags: { codeHarness: false } }) }, async (d) => {
    await mountChooser(d);
    await d.waitFor(() => d.qa('[data-harness-missing]').length, { what: 'the not-available note' });
    assert.equal(d.requests.filter((r) => r.url === '/api/code/harnesses').length, 0, 'switch off: nothing is asked');
    assert.equal(d.qa('[data-harness]').length, 0);
  });
});

async function openPolicy(d) {
  await mountChooser(d);
  await d.waitFor(() => d.qa('[data-harness-policy] > button')[0], { what: 'the policy disclosure' });
  await d.click(d.qa('[data-harness-policy] > button')[0]);
}

test('policy: "Always" is off for every write category, with "Writes always ask"; reads may be Always', async () => {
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
    for (const c of ['read_workspace', 'network', 'read_outside_workspace', 'mcp_tools']) {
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

test('the mock harness list is gone, and the chooser code names no vendor or model', () => {
  assert.ok(!fs.existsSync(path.join(__dirname, '..', '..', 'src', 'v2', 'data', 'mock.ts')), 'the sample data file is gone');
  const agents = read('src', 'v2', 'surfaces', 'Agents.tsx');
  assert.doesNotMatch(agents, /\bHARNESSES\b|\bMODELS\b/);
  for (const file of [['src', 'v2', 'surfaces', 'AgentHarnesses.tsx'], ['src', 'shared', 'harnesses-api.ts'], ['src', 'shared', 'answered-by.ts']]) {
    assert.doesNotMatch(read(...file), /claude|gemini|codex|openai|chatgpt|qwen|goose|opencode|deepseek|anthropic|google|hermes|llama|mistral/i, `${file.join('/')} names no vendor or model`);
    assert.doesNotMatch(read(...file), /auth\.json|\.credentials|oauth_creds|google_accounts|\.codex\/auth|\.gemini\/oauth/, `${file.join('/')} names no token file`);
  }
});
