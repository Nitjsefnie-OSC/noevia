'use strict';
// What a signed-in account gives, and where (owner, Dec 24): one source for the card, the lists and the picker. The state these start from is a real
// one: the old ChatGPT connection connected, three new sign-ins listed by the server, projects still on the old one. All names are made up.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const account = (cli, over = {}) => ({ cli, title: cli, via: '', installed: true, version: '1', state: 'signed_in', plan: null, email: 's…@example.invalid', checkedAt: 1, canSignIn: true, enabled: true, loginId: null, ...over });
const row = (id, chat = true) => ({ id, label: id, kind: id, external: true, ...(chat ? { chatSource: `cli:${id}` } : {}) });
const HOME = { id: 'default', label: 'Home', driver: 'noevia-engine', isDefault: true, managed: true };
const OLD = { id: 'prov-old', label: 'ChatGPT', kind: 'chatgpt-oauth', connection: 'connected', chatSource: 'provider:prov-old' };
const LISTED = [HOME, OLD, row('claude-cli'), row('codex-cli'), row('gemini-cli')];
const project = (id, over = {}) => ({ id, name: `Project ${id}`, goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1, provider: 'prov-old', routing: 'manual', model: 'synth-one', ...over });
const say = (s, d) => Object.assign((k, p) => `${k}${p?.where ? ` ${p.where}` : ''}`, { plural: (k, n, p) => `${n} ${k} ${p.where}` });

function world(st) {
  st.puts = [];
  return (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { aiPane: true, aiProviders: true, cliSignIn: true, perChatModel: true, chatgptOAuth: true, codeHarness: !!st.harnesses, ...st.flags } };
    if (p === '/api/workspace' && st.failWorkspace) return json({ error: 'boom' }, 500);
    if (p === '/api/workspace') return { projects: st.projects ?? [], freeChats: st.freeChats ?? [] };
    if (p === '/api/models/installed') return [{ name: 'Synth-Home-8B', sizeGB: 4, loaded: true, labels: [] }];
    if (p === '/api/providers') return st.fail ? json({ error: 'boom' }, 500) : { providers: st.rows ?? LISTED };
    if (p === '/api/providers/status') return { providers: [{ id: 'prov-old', status: 'ready', checkedAt: 1, models: [], chatSource: 'provider:prov-old' }] };
    if (p === '/api/providers/drivers') return { drivers: [] };
    if (p === '/api/cli-providers' && st.failAccounts) return json({ error: 'boom' }, 502);
    if (p === '/api/cli-providers') return { providers: st.accounts ?? [account('claude'), account('agy'), account('codex')] };
    if (p === '/api/code/harnesses') return { harnesses: st.harnesses ?? [] };
    if (p === '/api/routing-mode' && method === 'PUT') {
      // As the server: cloud needs a provider and a model; a mode an administrator did not allow is refused.
      if (st.refuseRouting || (body.mode === 'cloud' && !body.cloud.providerId)) return json({ error: 'An administrator has not allowed this routing mode.' }, 403);
      (st.saved ??= []).push(body); st.routing = { ...st.routing, ...body, storedMode: body.mode }; return st.routing;
    }
    if (p === '/api/routing-mode') return st.routing ?? { enabled: true, mode: 'local' };
    if (p === '/api/providers/chatgpt' && method === 'DELETE') { st.removed = true; st.rows = (st.rows ?? LISTED).filter((r) => r.id !== 'prov-old'); return { ok: true }; }
    const m = /^\/api\/projects\/([^/]+)\/config$/.exec(p);
    if (m && method === 'POST') {
      if (st.refuse === m[1]) return json({ error: 'no' }, 500);
      st.puts.push([m[1], body]); Object.assign(st.projects.find((x) => x.id === m[1]), body); return { ok: true };
    }
    return method === 'GET' ? undefined : { ok: true };
  };
}

async function fresh(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const h = await d.ssr('/src/shared/harnesses-api.ts'); h.resetHarnessesProbe();
}
async function inside(d, node, ai = { available: true, settled: true }) {
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { AiAvailabilityOverride } = await d.ssr('/src/v2/data/ai-availability.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(AiAvailabilityOverride, { value: ai }, node)));
  await d.settle(200);
}
async function cards(d, until = '[data-cli-card="claude"]') {
  await fresh(d);
  const { CliProviderCards, useCliProviders } = await d.ssr('/src/v2/surfaces/CliProviders.tsx');
  function Page() {
    const cli = useCliProviders(true);
    return cli.providers.length ? d.React.createElement(CliProviderCards, { providers: cli.providers, gives: cli.gives, onProvider: cli.update, reload: cli.reload, onGone: () => {} }) : null;
  }
  await inside(d, d.React.createElement(Page));
  await d.waitFor(() => d.q(until), { what: 'the cards' });
}
async function picker(d, props, ai) {
  await fresh(d);
  const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
  await inside(d, d.React.createElement(ModelPicker, props), ai);
  await d.click(d.q('button[aria-label^="Model "]'));
  await d.waitFor(() => d.q('[data-slot="popover-content"]'), { what: 'the picker' });
  await d.settle(200);
}
const line = (d, cli) => d.q(`[data-cli-card="${cli}"] [data-cli-gives]`)?.textContent;
const dot = (d, cli) => d.q(`[data-cli-card="${cli}"] [data-status-dot]`)?.getAttribute('data-status-dot');

test('the verdict comes from answers, never from the sign-in alone', async () => {
  const { signInGives, givesLine, reasonWords } = await server.ssrLoadModule('/src/v2/lib/sign-in-gives.ts');
  const a = account('claude');
  const t = say();
  assert.equal(signInGives(account('claude', { state: 'signed_out' }), LISTED, null), null);
  assert.equal(signInGives(account('claude', { enabled: false }), LISTED, null), null);
  assert.equal(signInGives(account('freebuff'), LISTED, null), null);
  assert.equal(signInGives(a, 'loading', 'loading').verdict, 'checking');
  assert.equal(signInGives(a, 'failed', null).verdict, 'failed');
  assert.equal(signInGives(a, [HOME], null).verdict, 'none');
  assert.deepEqual([signInGives(a, LISTED, null).verdict, signInGives(a, LISTED, null).chat], ['gives', 'any']);
  assert.equal(signInGives(a, [HOME, row('claude-cli', false)], null).chat, 'project');
  assert.equal(signInGives(a, LISTED, null, false).chat, 'project', 'chats leave accounts out: only a project can have it');
  assert.equal(signInGives(a, LISTED, null, null).verdict, 'checking', 'not known yet whether chats offer accounts');
  assert.equal(signInGives(a, [{ ...row('claude-cli'), enabled: false }], null).verdict, 'none');
  // Code: only the assistant this server runs, signed in.
  const harness = (over) => [{ id: 'claude-code', label: 'x', available: true, reason: null, authModes: [], signedIn: true, localEndpoint: true, version: '1', ...over }];
  assert.equal(signInGives(a, [HOME], harness()).verdict, 'gives');
  assert.equal(givesLine(t, signInGives(a, [HOME], harness())), 'ai.cli.gives.standard ai.cli.gives.inCode');
  const not = signInGives(a, LISTED, harness({ available: false, reason: 'not_installed' }));
  assert.deepEqual([not.code, not.codeReason], ['no', 'not_installed']);
  assert.equal(signInGives(account('agy'), LISTED, harness()).code, null, 'no assistant signs in with it: nothing is said');
  // Numbers, reasons and Novie only from the server.
  assert.equal(signInGives(a, LISTED, null).models, null);
  assert.equal(signInGives(a, LISTED, null).novie, null);
  const said = account('claude', { models: [{ id: 'm1', name: 'M 1' }, { id: 'm2', name: 'M 2' }], uses: { chat: { ok: false, reason: 'runner_old' }, novie: { ok: false, reason: null } } });
  assert.equal(givesLine(t, signInGives(said, LISTED, null)), '2 ai.cli.gives.models ai.cli.gives.inChat');
  assert.equal(signInGives(said, LISTED, null).chatReason, null, 'usable: no reason to give');
  assert.equal(signInGives(said, [HOME], null).chatReason, 'runner_old');
  assert.equal(signInGives(said, LISTED, null).novie, false);
  assert.equal(reasonWords(t, 'something_new'), '', 'an unknown code is not dressed up as a reason');
  assert.equal(reasonWords(t, 'constructor'), '');
});

test('the new fields are read strictly, and an older server gives none', async () => {
  const { parseCliProvider } = await server.ssrLoadModule('/src/shared/cli-providers-api.ts');
  const plain = parseCliProvider(account('claude'));
  assert.equal('models' in plain, false); assert.equal('uses' in plain, false);
  const p = parseCliProvider(account('claude', { models: [{ id: 'a', name: 'A' }, { id: 'a' }, { id: 'b' }, null, { name: 'x' }], uses: { chat: { ok: false, reason: 'turns_off' }, code: { ok: 'yes' }, novie: { ok: true, reason: 'x' } } }));
  assert.deepEqual(p.models, [{ id: 'a', name: 'A' }, { id: 'b', name: 'b' }]);
  assert.deepEqual(p.uses, { chat: { ok: false, reason: 'turns_off' }, novie: { ok: true, reason: null } });
  assert.equal('models' in parseCliProvider(account('claude', { models: null })), false);
});

test('the card and the picker name exactly the same models', async () => {
  const models = [{ id: 'synth-large', name: 'Synth Large' }, { id: 'synth-small', name: 'Synth Small' }];
  const st = { accounts: [account('claude', { models }), account('agy'), account('codex')] };
  await withDom(server, { hash: '#/settings', handler: world(st) }, async (d) => {
    await cards(d);
    await d.waitFor(() => /2 models: in Chat/.test(line(d, 'claude') ?? ''), { what: 'the number' });
    assert.equal(dot(d, 'claude'), 'ok');
    await d.click(d.q('[data-cli-card="claude"] [data-cli-gives] button'));
    assert.deepEqual(d.qa('[data-cli-models] li').map((e) => e.textContent), ['Synth Large', 'Synth Small']);
    assert.equal(line(d, 'agy'), 'Its standard model: in Chat', 'no list from the server: no number');
    assert.doesNotMatch(d.text(), /Novie/);
  });
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world(st) }, async (d) => {
    await picker(d, { chatModel: { choice: null, onChoose: (c) => picks.push(c) } });
    const rows = d.qa('[data-subscription-row="claude-cli"]');
    assert.deepEqual(rows.map((r) => r.querySelector('.font-medium').textContent), ['Claude, its standard model', 'Synth Large', 'Synth Small']);
    assert.equal(d.q('[data-program-models="claude-cli"]').textContent, 'Claude Code lists these models. Your plan decides which of them answer.');
    assert.equal(d.qa('[data-program-models]').length, 1, 'no heading where nothing is listed');
    assert.match(d.q('[data-subscription-row="gemini-cli"]').textContent, /Gemini, its standard model/);
    await d.click(rows[2]);
    assert.deepEqual(picks, [{ routing: 'manual', source: 'cli:claude-cli', model: 'synth-small' }]);
  });
});

test('ChatGPT stands once in the picker; the old connection only where this project or chat is still set to it', async () => {
  const rail = (d) => d.qa('[data-provider-rail] [data-rail-item]').map((b) => b.getAttribute('data-rail-item'));
  await withDom(server, { hash: '#/chat', handler: world({}) }, async (d) => {
    await picker(d, { chatModel: { choice: null, onChoose() {} } });
    assert.equal(rail(d).includes('prov-old'), false);
    assert.equal(rail(d).filter((id) => id === 'codex-cli').length, 1);
    assert.match(d.q('[data-subscription-row="codex-cli"]').textContent, /ChatGPT, its standard model/);
  });
  const pr = project('p1');
  await withDom(server, { hash: '#/chat', handler: world({ projects: [pr] }) }, async (d) => {
    await picker(d, { project: pr });
    assert.ok(rail(d).includes('prov-old') && rail(d).includes('codex-cli'));
    assert.match(d.q('[data-rail-item="prov-old"]').getAttribute('aria-label') ?? '', /old connection/);
  });
  // Without the new sign-in the old one stays what it was.
  await withDom(server, { hash: '#/chat', handler: world({ rows: [HOME, OLD], accounts: [] }) }, async (d) => {
    await picker(d, { chatModel: { choice: null, onChoose() {} } });
    assert.ok(rail(d).includes('prov-old'));
  });
});

test('with earlier messages switched on, an account whose models the server does not know says so and looks quieter; not where it lists none at all, and not while the switch is off', async () => {
  const models = [{ id: 'm1', name: 'M 1' }];
  const oneUnknown = [account('claude', { models }), account('codex', { models }), account('agy', { models: null })];
  for (const [accounts, on, want] of [[oneUnknown, true, ['gemini-cli']], [oneUnknown, false, []], [[account('claude'), account('codex'), account('agy')], true, []]]) {
    await withDom(server, { hash: '#/chat', handler: world({ accounts, flags: on ? { signInHistory: true } : {} }) }, async (d) => {
      await picker(d, { chatModel: { choice: null, onChoose() {} } });
      const quiet = d.qa('[data-subscription-row]').filter((r) => r.querySelector('[data-models-unknown]'));
      assert.deepEqual(quiet.map((r) => r.getAttribute('data-subscription-row')), want);
      for (const r of quiet) { assert.match(r.textContent, /Its models aren’t known yet/); assert.equal(r.disabled, false, 'it can still be picked'); }
    });
  }
});

test('a failed request is a failed request, with Try again, on the card and in the picker', async () => {
  const st = { fail: true };
  await withDom(server, { hash: '#/settings', handler: world(st) }, async (d) => {
    await cards(d);
    await d.waitFor(() => line(d, 'claude') === 'Signed in. Could not check what it gives.', { what: 'the failure' });
    assert.equal(dot(d, 'claude'), 'idle');
  });
  await withDom(server, { hash: '#/chat', handler: world(st) }, async (d) => {
    await picker(d, { chatModel: { choice: { routing: 'manual', source: 'cli:claude-cli', model: 'claude-cli' }, onChoose() {} } });
    assert.ok(d.q('[data-accounts-failed]'));
    assert.equal(d.q('[data-model-gone]'), null, 'a failed list does not say a model is gone');
    assert.equal(d.q('[data-model-unavailable^="signin-none"]'), null, 'nor that an account gives none');
    st.fail = false;
    await d.click(d.q('[data-accounts-failed] button'));
    await d.waitFor(() => d.q('[data-subscription-row="claude-cli"]'), { what: 'the models after Try again' });
    assert.equal(d.q('[data-accounts-failed]'), null);
  });
});

test('while nothing about the accounts could be read, the picker does not ask to sign in; once it could, it does for the one that is not', async () => {
  const st = { fail: true, failAccounts: true, rows: [HOME, row('claude-cli'), row('codex-cli')], accounts: [account('claude'), account('codex'), account('agy', { state: 'signed_out' })] };
  await withDom(server, { hash: '#/chat', handler: world(st) }, async (d) => {
    await picker(d, { chatModel: { choice: null, onChoose() {} } });
    assert.ok(d.q('[data-accounts-failed]'));
    // Counted, not compared: a failure would print the whole element and run out of memory before it is named.
    assert.equal(d.qa('[data-subscription-signin]').length, 0, 'nobody knows who is signed in');
    st.fail = st.failAccounts = false;
    await d.click(d.q('[data-accounts-failed] button'));
    await d.waitFor(() => d.q('[data-subscription-signin]'), { what: 'the row for Gemini' });
    assert.match(d.q('[data-subscription-signin]').textContent, /Gemini/);
    assert.doesNotMatch(d.q('[data-subscription-signin]').textContent, /Claude|ChatGPT/);
  });
});

test('where the server leaves accounts out of chats altogether, the picker says so', async () => {
  await withDom(server, { hash: '#/chat', handler: world({}) }, async (d) => {
    await picker(d, {});
    assert.match(d.q('[data-accounts-why]').textContent, /can only answer in a project/);
  });
  await withDom(server, { hash: '#/chat', handler: world({}) }, async (d) => {
    await picker(d, { chatModel: { choice: null, onChoose() {} } }, { available: false, settled: true });
    assert.match(d.q('[data-accounts-why]').textContent, /switched off or gives no answer/);
  });
});

test('a choice whose account is gone says so and is not changed by itself', async () => {
  const picks = [];
  await withDom(server, { hash: '#/chat', handler: world({ rows: LISTED.filter((r) => r.id !== 'prov-old') }) }, async (d) => {
    await picker(d, { chatModel: { choice: { routing: 'manual', source: 'provider:prov-old', model: 'synth-one' }, onChoose: (c) => picks.push(c) } });
    assert.equal(d.q('[data-model-gone]').textContent, 'synth-one is not available here any more. Choose another model.');
    assert.ok(d.q('[data-subscription-row="codex-cli"]'), 'others are offered');
    assert.deepEqual(picks, []);
  });
});

test('old connection: names the projects, moves them on one press, each to the same model, and only then can be removed', async () => {
  const models = [{ id: 'synth-one', name: 'Synth One' }, { id: 'synth-two', name: 'Synth Two' }];
  const st = { accounts: [account('claude'), account('agy'), account('codex', { models })], projects: [project('p1'), project('p2'), project('p3', { provider: 'default' })], freeChats: [{ id: 'c1', title: 'x', updatedAt: 1, source: 'provider:prov-old', model: 'synth-one' }] };
  await withDom(server, { hash: '#/settings', handler: world(st) }, async (d) => {
    await cards(d);
    await d.waitFor(() => d.q('[data-old-used]'), { what: 'the old connection' });
    assert.equal(d.qa('[data-old-chatgpt]').length, 1);
    assert.ok(d.q('[data-cli-card="codex"] [data-old-chatgpt]'), 'a line on the ChatGPT card, not a card');
    assert.equal(d.q('[data-old-used]').textContent, '2 projects use the old connection.');
    assert.deepEqual(d.qa('[data-old-project]').map((e) => e.getAttribute('data-old-project')), ['p1', 'p2']);
    assert.equal(d.q('[data-old-remove]'), null);
    assert.deepEqual(st.puts, [], 'nothing moves by itself');
    // What moving takes away stands right above the button, before he presses.
    const loses = d.q('[data-old-loses]');
    assert.equal(loses.nextElementSibling, d.q('[data-old-move]'));
    assert.equal(loses.textContent, "In these projects ChatGPT will then see only the message you type now, not what was said before, and not the project's files and instructions. The old connection sends the whole conversation.");
    assert.equal(d.q('[data-old-chatgpt] [class*="warning"]'), null, 'both ways work: nothing pushes');
    st.refuse = 'p2';
    await d.click(d.q('[data-old-move]'));
    await d.waitFor(() => d.q('[data-old-error]'), { what: 'the one that did not move' });
    assert.match(d.q('[data-old-error]').textContent, /Project p2/);
    assert.deepEqual(d.qa('[data-old-project]').map((e) => e.getAttribute('data-old-project')), ['p2']);
    assert.equal(d.q('[data-old-remove]'), null);
    st.refuse = '';
    await d.click(d.q('[data-old-move]'));
    await d.waitFor(() => d.q('[data-old-remove]'), { what: 'Remove once nothing uses it' });
    assert.deepEqual(st.puts, [['p1', { provider: 'codex-cli', routing: 'manual', model: 'synth-one' }], ['p2', { provider: 'codex-cli', routing: 'manual', model: 'synth-one' }]]);
    await d.click(d.q('[data-old-remove]'));
    assert.equal(st.removed, undefined, 'removing asks first');
    await d.waitFor(() => d.q('[data-old-remove-yes]'), { what: 'the question' });
    assert.match(d.text(), /1 chat was set to it: you can still read it/);
    await d.click(d.q('[data-old-remove-yes]'));
    await d.waitFor(() => st.removed && !d.q('[data-old-chatgpt]'), { what: 'the line gone' });
  });
});

test('old connection: a model the new sign-in does not have is chosen by the person; without names it is the standard model', async () => {
  const lib = await server.ssrLoadModule('/src/v2/lib/old-chatgpt.ts');
  const two = [{ id: 'a', name: 'A' }, { id: 'b', name: 'B' }];
  assert.equal(lib.targetFor({ model: 'a' }, two), 'a');
  assert.equal(lib.targetFor({ model: 'gone' }, two), '');
  assert.equal(lib.targetFor({}, two), '');
  assert.deepEqual(lib.newModels(null, 'Std'), [{ id: 'codex-cli', name: 'Std' }]);
  assert.deepEqual(lib.newModels(two, 'Std').map((m) => m.id), ['codex-cli', 'a', 'b']);
  assert.equal(lib.targetFor({ model: 'gone' }, lib.newModels(null, 'Std')), 'codex-cli');
  await withDom(server, { hash: '#/settings', handler: world({ accounts: [account('codex', { models: two })], projects: [project('p1')] }) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    assert.equal(d.q('[data-old-move]').disabled, true, 'no choice yet: nothing to press');
  });
  await withDom(server, { hash: '#/settings', handler: world({ accounts: [account('codex')], projects: [project('p1')] }) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    assert.match(d.q('[data-old-chatgpt]').textContent, /Until it does, these projects get ChatGPT's standard model\./);
    assert.equal(d.q('[data-old-move]').disabled, false);
  });
  await withDom(server, { hash: '#/settings', handler: world({ accounts: [account('codex', { state: 'signed_out' })], rows: [HOME, OLD], projects: [project('p1')] }) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    assert.equal(d.q('[data-old-move]'), null, 'nowhere to move to');
  });
});

test('the answer of the server part (noevia#4663) reads as it is meant', async () => {
  const { parseCliProvider } = await server.ssrLoadModule('/src/shared/cli-providers-api.ts');
  const { signInGives } = await server.ssrLoadModule('/src/v2/lib/sign-in-gives.ts');
  const no = (reason) => ({ ok: false, reason });
  const yes = { ok: true, reason: null };
  const harnesses = [{ id: 'claude-code', label: 'Claude Code', available: false, reason: 'not_installed', authModes: [], signedIn: true, localEndpoint: true, version: '' }, { id: 'codex', label: 'Codex', available: false, reason: 'cannot_pin', authModes: [], signedIn: true, localEndpoint: true, version: '' }];
  const read = (cli, over) => signInGives(parseCliProvider(account(cli, over)), LISTED, harnesses);
  const claude = read('claude', { uses: { chat: yes, code: no('not_installed') }, models: [{ id: 'opus', name: 'Opus' }] });
  assert.deepEqual([claude.verdict, claude.chat, claude.code, claude.codeReason, claude.models.length], ['gives', 'any', 'no', 'not_installed', 1]);
  assert.equal(read('codex', { uses: { chat: yes, code: no('cannot_pin') }, models: null }).codeReason, 'cannot_pin');
  const agy = read('agy', { uses: { chat: yes, code: no('not_installed') }, models: null });
  assert.deepEqual([agy.code, agy.codeReason, agy.models], ['no', 'not_installed', null]);
  // Code itself off: the server says not_installed, the page has no Code to speak of.
  assert.equal(signInGives(parseCliProvider(account('claude', { uses: { chat: yes, code: no('not_installed') } })), LISTED, null).code, null);
  const old = signInGives(parseCliProvider(account('codex', { uses: { chat: no('runner_old'), code: no('cannot_pin') }, models: null })), [HOME], harnesses);
  assert.deepEqual([old.verdict, old.chatReason], ['none', 'runner_old']);
  assert.equal(signInGives(parseCliProvider(account('claude', { state: 'signed_out', uses: { chat: no(null), code: no(null) }, models: null })), [HOME], harnesses), null, 'not signed in: the state says it');
});

test('a named model in a project is saved, shown and checked by its name; one the program does not list is said', async () => {
  const models = [{ id: 'gpt-6-sol', name: 'GPT-6-Sol' }];
  const accounts = [account('codex', { models })];
  const pr = project('p1', { provider: 'default', routing: 'auto', model: undefined });
  const st = { accounts, projects: [pr] };
  await withDom(server, { hash: '#/chat', handler: world(st) }, async (d) => {
    await picker(d, { project: pr });
    const named = d.qa('[data-subscription-row="codex-cli"]').find((r) => /GPT-6-Sol/.test(r.textContent));
    await d.click(named);
    assert.deepEqual(st.puts, [['p1', { provider: 'codex-cli', routing: 'manual', model: 'gpt-6-sol' }]]);
  });
  for (const [model, chip, on, gone] of [['gpt-6-sol', 'GPT-6-Sol', 'GPT-6-Sol', null], ['codex-cli', 'ChatGPT', 'ChatGPT, its standard model', null], ['gpt-4-old', 'GPT-4-Old', null, 'GPT-4-Old is not available here any more. Choose another model.']]) {
    const at = project('p1', { provider: 'codex-cli', model });
    await withDom(server, { hash: '#/chat', handler: world({ accounts, projects: [at] }) }, async (d) => {
      await picker(d, { project: at });
      assert.match(d.q('button[aria-label^="Model "]').textContent, new RegExp(`^${chip}`));
      assert.deepEqual(d.qa('[data-subscription-row][aria-selected="true"] .font-medium').map((e) => e.textContent), on ? [on] : []);
      assert.equal(d.q('[data-model-gone]')?.textContent ?? null, gone);
    });
  }
});

const routing = (mode, over = {}) => ({ enabled: true, mode, storedMode: mode, whenSensitive: 'local', allowed: ['local', 'cloud', 'hybrid'], cloud: { providerId: 'prov-old', fast: 'synth-one', smart: 'synth-one', code: '' }, ...over });
const HOME_NOW = { mode: 'local', whenSensitive: 'local', cloud: { providerId: '', fast: '', smart: '', code: '' } };

test('old connection: with only the default left there is a way out, from Hybrid, Cloud and Local to removed', async () => {
  for (const [mode, says] of [['hybrid', /Auto sends the whole conversation/], ['cloud', /Auto answers with your models at home\./], ['local', /answers with your models at home already, so nothing changes/]]) {
    const st = { accounts: [account('codex')], routing: routing(mode) };
    await withDom(server, { hash: '#/settings', handler: world(st) }, async (d) => {
      await cards(d, '[data-old-chatgpt]');
      await d.waitFor(() => d.q('[data-old-clear]'), { what: `the way out in ${mode}` });
      assert.equal(d.q('[data-old-used]').textContent, 'Your default for cloud models uses the old connection.');
      assert.match(d.q('[data-old-default]').textContent, says, 'what happens is said before he presses');
      assert.equal(d.q('[data-old-remove]'), null);
      assert.equal(st.saved, undefined, 'nothing is cleared by itself');
      await d.click(d.q('[data-old-clear]'));
      await d.waitFor(() => d.q('[data-old-remove]'), { what: 'Remove' });
      assert.deepEqual(st.saved, [HOME_NOW]);
      await d.click(d.q('[data-old-remove]'));
      await d.waitFor(() => d.q('[data-old-remove-yes]'), { what: 'the question' });
      await d.click(d.q('[data-old-remove-yes]'));
      await d.waitFor(() => st.removed && !d.q('[data-old-chatgpt]'), { what: 'the line gone' });
    });
  }
});

test('old connection: the default and projects are both named, and each has its own way', async () => {
  const st = { accounts: [account('codex')], routing: routing('hybrid'), projects: [project('p1'), project('p2'), project('p3', { provider: undefined, routing: 'auto', model: undefined, routingMode: { mode: 'cloud', whenSensitive: 'ask' } })] };
  await withDom(server, { hash: '#/settings', handler: world(st) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    await d.waitFor(() => d.q('[data-old-clear]'), { what: 'the default' });
    assert.equal(d.q('[data-old-used]').textContent, '2 projects and your default for cloud models use the old connection.');
    assert.match(d.q('[data-old-cloud-only]').textContent, /Project p3/, 'a project that answers only through the cloud is named first');
    await d.click(d.q('[data-old-move]'));
    await d.waitFor(() => !d.q('[data-old-project]'), { what: 'the projects moved' });
    assert.equal(st.saved, undefined, 'the default is his own press');
    assert.equal(d.q('[data-old-remove]'), null);
    assert.equal(d.q('[data-old-used]').textContent, 'Your default for cloud models uses the old connection.');
    await d.click(d.q('[data-old-clear]'));
    await d.waitFor(() => d.q('[data-old-remove]'), { what: 'Remove' });
  });
});

test('old connection: a refused default stays, with the reason, and can be tried again; where home is not allowed no mode is asked for', async () => {
  const st = { accounts: [account('codex')], routing: routing('hybrid', { allowed: ['hybrid'] }), refuseRouting: true };
  await withDom(server, { hash: '#/settings', handler: world(st) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    await d.waitFor(() => d.q('[data-old-clear]'), { what: 'the default' });
    await d.click(d.q('[data-old-clear]'));
    await d.waitFor(() => d.q('[data-old-error]'), { what: 'the refusal' });
    assert.match(d.q('[data-old-error]').textContent, /An administrator has not allowed this routing mode/);
    assert.ok(d.q('[data-old-clear]')); assert.equal(d.q('[data-old-remove]'), null);
    st.refuseRouting = false;
    await d.click(d.q('[data-old-clear]'));
    await d.waitFor(() => d.q('[data-old-remove]'), { what: 'Remove' });
    assert.equal(st.saved[0].mode, null);
    assert.equal(d.q('[data-old-error]'), null);
  });
});

test('old connection: Remove looks once more first, a failed read says so, and without a new sign-in the question does not promise one', async () => {
  const st = { accounts: [account('codex')], projects: [project('p1', { provider: 'default' })] };
  await withDom(server, { hash: '#/settings', handler: world(st) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    await d.waitFor(() => d.q('[data-old-remove]'), { what: 'Remove' });
    st.projects = [project('p1')]; // set on another device meanwhile
    await d.click(d.q('[data-old-remove]'));
    await d.waitFor(() => d.q('[data-old-project="p1"]'), { what: 'the project that uses it again' });
    assert.equal(d.q('[data-old-remove-yes]'), null, 'no question while something uses it');
    await d.click(d.q('[data-old-move]'));
    await d.waitFor(() => d.q('[data-old-remove]'), { what: 'Remove again' });
    assert.equal(d.q('[data-old-remove-yes]'), null, 'and it does not open by itself');
    st.failWorkspace = true;
    await d.click(d.q('[data-old-remove]'));
    await d.waitFor(() => d.q('[data-old-check-failed]'), { what: 'the failed read' });
    assert.equal(d.q('[data-old-remove]'), null);
    st.failWorkspace = false;
    await d.click(d.q('[data-old-check-failed] button'));
    await d.waitFor(() => d.q('[data-old-remove]'), { what: 'Remove after Try again' });
  });
  await withDom(server, { hash: '#/settings', handler: world({ accounts: [account('codex', { state: 'signed_out' })], rows: [HOME, OLD] }) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    await d.waitFor(() => d.q('[data-old-remove]'), { what: 'Remove' });
    await d.click(d.q('[data-old-remove]'));
    await d.waitFor(() => d.q('[data-old-remove-yes]'), { what: 'the question' });
    assert.match(d.text(), /ChatGPT is not signed in here any more after that/);
    assert.doesNotMatch(d.text(), /The new sign-in stays as it is/);
  });
});

test('with earlier messages switched on, the words before a move also say what is seen after it', async () => {
  const st = { flags: { signInHistory: true }, projects: [project('p1')], accounts: [account('codex')] };
  await withDom(server, { hash: '#/settings', handler: world(st) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    const loses = await d.waitFor(() => d.q('[data-old-loses]'), { what: 'the words above the button' });
    assert.equal(loses.textContent, "In these projects ChatGPT then won't see what was said before, or the project's files and instructions. The old connection sends the whole conversation. After the move, it can see earlier questions your accounts answered in the same chat.");
  });
});

test('what moving takes away is said in all nine languages, and no language says "still"', async () => {
  const seen = new Set();
  for (const [locale, still] of [['en-GB', /\bstill\b/], ['de-DE', /\bnoch\b/], ['es-ES', /\baún\b/], ['fr-FR', /\bencore\b/], ['it-IT', /\bancora\b/], ['nb-NO', /\bfortsatt\b/], ['nl-NL', /\bnog\b/], ['pt-BR', /\bainda\b/], ['sv-SE', /\bfortfarande\b/]]) {
    const words = Object.values(await server.ssrLoadModule(`/src/v2/i18n/engine/${locale}.ts`)).find((v) => v && typeof v === 'object' && 'ai.cli.old.moveLoses' in v);
    assert.ok(words, locale);
    assert.match(words['ai.cli.old.moveLoses'], /ChatGPT/); seen.add(words['ai.cli.old.moveLoses']);
    for (const k of ['projects.one', 'projects.other', 'both.one', 'both.other', 'defaultOnly']) assert.doesNotMatch(words[`ai.cli.old.${k}`], still, `${locale} ${k}`);
  }
  assert.equal(seen.size, 9);
  const then = new Set();
  for (const locale of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) then.add(Object.values(await server.ssrLoadModule(`/src/v2/i18n/engine/${locale}.ts`)).find((v) => v && typeof v === 'object' && 'ai.cli.old.moveLoses' in v)['ai.cli.old.moveThen']);
  assert.ok(then.size === 9 && !then.has(undefined));
  const before = new Set();
  for (const locale of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) before.add(Object.values(await server.ssrLoadModule(`/src/v2/i18n/engine/${locale}.ts`)).find((v) => v && typeof v === 'object' && 'ai.cli.old.moveLoses' in v)['ai.cli.old.moveLosesBefore']);
  assert.ok(before.size === 9 && !before.has(undefined));
});

test('old connection: while the account is on Local, Auto Hybrid and Cloud projects are named before clearing the default', async () => {
  const { hybridProjects } = await server.ssrLoadModule('/src/v2/lib/old-chatgpt.ts');
  const autoHybrid = (id) => project(id, { provider: undefined, routing: 'auto', model: undefined, routingMode: { mode: 'hybrid', whenSensitive: 'ask' } });
  const manualHybrid = (id) => project(id, { provider: 'default', routing: 'manual', model: 'synth-one', routingMode: { mode: 'hybrid', whenSensitive: 'ask' } });
  const autoCloud = (id) => project(id, { provider: undefined, routing: 'auto', model: undefined, routingMode: { mode: 'cloud', whenSensitive: 'ask' } });
  const autoLocal = (id) => project(id, { provider: undefined, routing: 'auto', model: undefined, routingMode: { mode: 'local', whenSensitive: 'ask' } });
  assert.deepEqual(
    hybridProjects([
      autoHybrid('p1'),
      project('p2', { provider: undefined, routing: undefined, model: undefined, routingMode: { mode: 'hybrid', whenSensitive: 'ask' } }),
      manualHybrid('p3'),
      autoCloud('p4'),
      autoLocal('p5'),
    ]).map((p) => p.id),
    ['p1', 'p2'],
  );

  const single = { accounts: [account('codex')], routing: routing('local'), projects: [autoHybrid('p1'), manualHybrid('p2')] };
  await withDom(server, { hash: '#/settings', handler: world(single) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    await d.waitFor(() => d.q('[data-old-clear]'), { what: 'the default on Local with one Auto Hybrid project' });
    const note = d.q('[data-old-default]').textContent;
    assert.doesNotMatch(note, /nothing changes/);
    assert.match(note, /Other chats answer with your models at home already\./);
    const hybrid = d.q('[data-old-hybrid]');
    assert.ok(hybrid);
    assert.match(hybrid.textContent, /This project uses Hybrid/);
    assert.match(hybrid.textContent, /Project p1/);
    assert.doesNotMatch(hybrid.textContent, /Project p2/);
    await d.click(d.q('[data-old-clear]'));
    await d.waitFor(() => d.q('[data-old-remove]'), { what: 'Remove after clearing' });
    assert.deepEqual(single.saved, [HOME_NOW]);
  });

  const both = { accounts: [account('codex')], routing: routing('local'), projects: [autoHybrid('p1'), autoHybrid('p2'), autoCloud('p3')] };
  await withDom(server, { hash: '#/settings', handler: world(both) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    await d.waitFor(() => d.q('[data-old-clear]'), { what: 'the default on Local with Hybrid and Cloud projects' });
    assert.doesNotMatch(d.q('[data-old-default]').textContent, /nothing changes/);
    const hybrid = d.q('[data-old-hybrid]').textContent;
    assert.match(hybrid, /These projects use Hybrid/);
    assert.match(hybrid, /Project p1, Project p2/);
    assert.match(d.q('[data-old-cloud-only]').textContent, /Project p3/);
  });

  const onHybrid = { accounts: [account('codex')], routing: routing('hybrid'), projects: [autoHybrid('p1')] };
  await withDom(server, { hash: '#/settings', handler: world(onHybrid) }, async (d) => {
    await cards(d, '[data-old-chatgpt]');
    await d.waitFor(() => d.q('[data-old-clear]'), { what: 'the default on Hybrid' });
    assert.match(d.q('[data-old-default]').textContent, /Auto sends the whole conversation/);
    assert.equal(d.q('[data-old-hybrid]'), null);
  });

  const keys = ['ai.cli.old.defaultIdleExcept', 'ai.cli.old.hybrid.one', 'ai.cli.old.hybrid.other'];
  const seen = Object.fromEntries(keys.map((k) => [k, new Set()]));
  for (const locale of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const words = Object.values(await server.ssrLoadModule(`/src/v2/i18n/engine/${locale}.ts`)).find((v) => v && typeof v === 'object' && 'ai.cli.old.defaultIdleExcept' in v);
    assert.ok(words, locale);
    for (const k of keys) {
      assert.equal(typeof words[k], 'string', `${locale} ${k}`);
      seen[k].add(words[k]);
    }
    assert.match(words['ai.cli.old.hybrid.one'], /\{names\}/, `${locale} hybrid.one`);
    assert.match(words['ai.cli.old.hybrid.other'], /\{names\}/, `${locale} hybrid.other`);
  }
  for (const k of keys) assert.equal(seen[k].size, 9, k);
});
