'use strict';
// A reply from one of the person's own sign-ins: signed with its model instead of the app's name, without the home model's memory figures, and with a line that it
// does not know earlier messages. jsdom through Vite SSR with a fetch stub that streams server events.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const METER = { historyCount: 2, model: 'Synth', limit: 32768, limitSource: 'Configured backend context', used: 56, reserve: 1000, safety: 500, threshold: 8000, parts: [{ name: 'Tools', tokens: 56 }], compactedAt: null, covered: 0, updatedAt: 5 };
const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Dinners', updatedAt: 1, createdAt: 1 }], createdAt: 1, updatedAt: 1 };
const sse = (...evs) => new Response(evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join(''), { status: 200, headers: { 'content-type': 'text/event-stream' } });
const claude = (model) => ({ kind: 'account', label: 'Claude', provider: 'claude-cli', ...(model ? { model } : {}) });
const USAGE = { type: 'usage', promptTokens: 50, completionTokens: 6, totalTokens: 56, tokensPerSecond: 12 };

function world({ events = [], saved = [], project = {}, posted = [] } = {}) {
  return (rel, method, body) => {
    if (rel === '/api/workspace') return { projects: [{ ...PROJECT, ...project }], freeChats: [] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: saved, revision: 'r1' };
    if (rel === '/api/chats/c1/history') { posted.push(body); return { ok: true, revision: 'r2' }; }
    if (rel === '/api/chat') return sse(...events, { type: 'done', model: 'm' });
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context-window')) return { meter: METER };
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
}
async function mountChat(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
}
const turn = (reply) => [{ role: 'user', content: 'Hi' }, { role: 'assistant', content: 'Hello.', stats: { promptTokens: 50, completionTokens: 6, totalTokens: 56, tokensPerSecond: 12 }, ...reply }];
const signed = (d) => d.qa('.msg-by').map((e) => e.textContent);

test('names: the reported model in words, the account alone when none was reported', async () => {
  const { accountReplyName } = await server.ssrLoadModule('/src/v2/lib/account-reply.ts');
  const name = (label, model) => accountReplyName({ kind: 'account', label, provider: 'x-cli', ...(model ? { model } : {}) });
  assert.equal(name('Claude', 'claude-opus-5-5'), 'Claude Opus 5.5');
  assert.equal(name('Claude', 'claude-haiku-5-5-20261001'), 'Claude Haiku 5.5');
  assert.equal(name('Claude', 'claude-sonnet-5[1m]'), 'Claude Sonnet 5');
  assert.equal(name('ChatGPT', 'gpt-6.3-astra'), 'ChatGPT · GPT-6.3-Astra');
  assert.equal(name('Gemini', 'Gemini 3.1 Pro'), 'Gemini 3.1 Pro');
  assert.equal(name('Claude'), 'Claude');
  assert.equal(name('Claude', 'claude-cli'), 'Claude', 'the row is not a model');
});

test('a streamed reply is signed with its model, shows no memory figures, says it starts fresh, and is saved with its name', async () => {
  const posted = [];
  const events = [{ type: 'meta', model: 'opus', answeredBy: claude() }, { type: 'answered_by', answeredBy: claude('claude-opus-5-5') }, { type: 'delta', text: 'Hello.' }, USAGE];
  await withDom(server, { hash: '#/chat/c1', handler: world({ events, posted }) }, async (d) => {
    await mountChat(d);
    await d.setValue(d.qa('textarea[aria-label="Message"]')[0], 'hi');
    await d.click(d.qa('button[aria-label="Send"]')[0]);
    await d.waitFor(() => d.q('[data-account-fresh]'), { what: 'the line at the reply' });
    assert.match(signed(d).join('|'), /Claude Opus 5\.5$/);
    assert.equal(d.q('[data-account-fresh]').textContent, 'Claude doesn’t see earlier messages. Every message starts fresh.');
    assert.equal(d.q('[data-context-meter]'), null, 'no "Chat memory"');
    const stats = d.q('[data-testid="turn-engine-metrics"]').textContent;
    assert.match(stats, /12/);
    assert.doesNotMatch(stats, /Context|32,768|opus/);
    await d.settle(400);
    assert.match(JSON.stringify(posted), /"answeredBy":\{"kind":"account","label":"Claude","provider":"claude-cli","model":"claude-opus-5-5"\}/);
  });
});

test('after a reload the name is still there; a reply saved before names says the account; only the newest has the line', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: world({ saved: [...turn({ model: 'claude-cli' }), ...turn({ model: 'gpt-6.3-astra', answeredBy: { kind: 'account', label: 'ChatGPT', provider: 'codex-cli', model: 'gpt-6.3-astra' } })] }) }, async (d) => {
    await mountChat(d);
    assert.deepEqual(signed(d).map((s) => s.replace(/^[A-Z]{2}/, '')), ['Claude', 'ChatGPT · GPT-6.3-Astra']);
    assert.equal(d.qa('[data-account-fresh]').length, 1);
    assert.match(d.q('[data-account-fresh]').textContent, /^ChatGPT /);
    assert.equal(d.q('[data-context-meter]'), null);
  });
});

test('the home model keeps its signature, its memory gauge and its figures', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: world({ saved: turn({ model: 'Synth' }) }) }, async (d) => {
    await mountChat(d);
    assert.equal(d.q('[data-account-reply]'), null);
    assert.equal(d.q('[data-account-fresh]'), null);
    assert.ok(d.q('[data-context-meter]'));
    assert.match(d.q('[data-testid="turn-engine-metrics"]').textContent, /Context 56 \/ 32,768/);
    // The line is cut at the end of the column: a press shows all of it.
    const whole = d.q('[data-testid="turn-engine-metrics"]').textContent;
    await d.click(d.q('button[data-reply-line]'));
    await d.waitFor(() => d.q('[data-slot="popover-content"]'), { what: 'the whole line' });
    assert.equal(d.q('[data-slot="popover-content"]').textContent, whole);
  });
});

test('the gauge goes as soon as a sign-in is picked, and comes back with the home model', async () => {
  const { answersElsewhere } = await server.ssrLoadModule('/src/v2/lib/account-reply.ts');
  const home = [{ id: 'a', role: 'assistant', content: 'x', senderLabel: 'Synth' }];
  const mine = [{ id: 'b', role: 'assistant', content: 'x', answeredBy: claude() }];
  const pick = { routing: 'manual', source: 'cli:claude-cli', model: 'opus' };
  assert.equal(answersElsewhere(home, pick, null), true);
  assert.equal(answersElsewhere(home, null, { provider: 'claude-cli' }), true);
  assert.equal(answersElsewhere(home, { routing: 'manual', model: 'Synth' }, { provider: 'claude-cli' }), false, 'the chat’s own pick wins');
  assert.equal(answersElsewhere(mine, null, null), true, 'the newest measure would be of that reply');
  assert.equal(answersElsewhere([...mine, ...home], null, null), false);
});

test('Regenerate keeps the name with the stored answer; a cloud chip is not taken over', async () => {
  const { answerOf, answerFields } = await server.ssrLoadModule('/src/shared/transcript-variants.ts');
  const m = { id: 'a', role: 'assistant', content: 'x' };
  assert.deepEqual(answerFields(answerOf({ ...m, answeredBy: claude('claude-opus-5-5') })).answeredBy, claude('claude-opus-5-5'));
  assert.equal(answerFields(answerOf({ ...m, answeredBy: { kind: 'cloud', label: 'X' } })).answeredBy, undefined);
  const { parseAnsweredBy } = await server.ssrLoadModule('/src/shared/answered-by.ts');
  assert.equal(parseAnsweredBy({ kind: 'account', label: 'Claude' }), null, 'no row, no account');
  assert.equal(parseAnsweredBy({ kind: 'account', label: 'Claude', provider: 'https://x' }), null);
});
