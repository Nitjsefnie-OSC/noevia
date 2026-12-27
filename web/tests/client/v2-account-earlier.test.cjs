'use strict';
// What a picked sign-in reads of a chat: said at the message box before anything is sent and at the reply afterwards, always in the server's numbers. jsdom through
// Vite SSR with a fetch stub; the numbers have the shape cli_provider_routes.rs `in_numbers` gives.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const some = { state: 'ok', sent: 3, total: 5, tooOld: 0, unproven: 2, from: ['claude', 'codex'] };
const all = { state: 'ok', sent: 1, total: 1, tooOld: 0, unproven: 0, from: ['claude'] };
const alone = { state: 'alone', sent: 0, total: 0, tooOld: 0, unproven: 0, from: [] };
const claude = (extra) => ({ kind: 'account', label: 'Claude', provider: 'claude-cli', model: 'claude-opus-5-5', ...extra });
const HISTORY = [{ role: 'user', content: 'Hi' }, { role: 'assistant', content: 'Hello.', model: 'opus', answeredBy: claude() }];

function world({ earlier = some, on = true, history = HISTORY, chat = { source: 'cli:claude-cli', model: 'opus' }, status = 200 } = {}) {
  const w = { asked: 0 };
  w.handler = (rel, method) => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { perChatModel: true, cliSignIn: true, aiPane: true, ...(on ? { signInHistory: true } : {}) } };
    if (p === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', title: 'Dinners', updatedAt: 1, createdAt: 1, ...chat }] };
    if (p === '/api/chats/c1/history' && method === 'GET') return { history, revision: 'r1' };
    if (p === '/api/cli-providers/earlier/c1') { w.asked++; return status === 200 ? earlier : json({ error: 'x' }, status); }
    if (p.startsWith('/api/tool-approvals')) return { pending: [] };
    if (p.includes('/context-window')) return { meter: null };
    if (p.includes('/context')) return { project: null };
    return method === 'GET' ? undefined : { ok: true };
  };
  return w;
}
async function mountChat(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(900); // the first look waits half a second for the chat to be saved
}
const line = (d) => d.q('[data-account-earlier]')?.textContent ?? null;

test('the numbers are read as a whole or not at all', async () => {
  const { parseEarlier } = await server.ssrLoadModule('/src/shared/cli-earlier.ts');
  assert.deepEqual(parseEarlier({ ...some, from: ['claude', 'codex', 'moon', 7, 'constructor'] }), { ...some, from: ['Claude', 'ChatGPT', 'other'] }, 'one without a name is not left out');
  assert.deepEqual(parseEarlier({ ...some, from: ['Claude', 'ChatGPT', 'other'] }).from, ['Claude', 'ChatGPT', 'other'], 'as a saved reply holds them');
  for (const bad of [null, {}, { ...some, sent: -1 }, { ...some, sent: 6 }, { ...some, total: '5' }, { ...some, state: 'maybe' }]) assert.equal(parseEarlier(bad), null);
});

test('part of the chat goes along: how much, and on a press what stays and to whom answers go', async () => {
  const w = world();
  await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => line(d), { what: 'the line at the box' });
    assert.equal(line(d), 'Claude reads 3 of your 5 earlier questions here, with their answers.');
    assert.equal(d.q('[data-account-earlier] button').getAttribute('aria-expanded'), 'false');
    await d.click(d.q('[data-account-earlier] button'));
    await d.waitFor(() => d.q('[data-slot="popover-content"]'), { what: 'the details' });
    const said = d.q('[data-slot="popover-content"]').textContent;
    // The server counts them together, so every way it can happen is named and none is claimed for one answer: a stopped one was written with his sign-in.
    assert.match(said, /the answer came from another model, was stopped or changed, or can’t be checked: 2/);
    assert.doesNotMatch(said, /not written with your sign-ins|not from your accounts/i);
    assert.match(said, /Answers from ChatGPT in this chat go to Claude too\./);
    assert.doesNotMatch(said, /long/, 'nothing was left out for its length');
  });
});

test('an account without a name here is said, never left out', async () => {
  await withDom(server, { hash: '#/chat/c1', handler: world({ earlier: { ...some, unproven: 0, sent: 5, from: ['claude', 'moon', 'codex'] } }).handler }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => line(d), { what: 'the line' });
    await d.click(d.q('[data-account-earlier] button'));
    await d.waitFor(() => d.q('[data-slot="popover-content"]'), { what: 'the details' });
    assert.match(d.q('[data-slot="popover-content"]').textContent, /Answers from another account, ChatGPT in this chat go to Claude too\./);
  });
});

test('the whole chat, only the new message, a Diary chat and one that could not be checked each have their own sentence', async () => {
  for (const [earlier, want, button] of [
    [all, 'Claude reads this chat so far.', false],
    [alone, 'Only this message goes along. Claude won’t know what was said before.', true],
    [{ ...some, sent: 0, unproven: 5, from: [] }, 'Only this message goes along. Claude won’t know what was said before.', true],
    [{ ...alone, state: 'diary' }, 'This chat has used your Diary, so it stays here. Claude can’t answer in it.', true],
    // Not looked at is not "has used your Diary".
    [{ ...alone, state: 'unchecked' }, 'This chat couldn’t be checked just now, so nothing from it goes to Claude.', true],
  ]) {
    await withDom(server, { hash: '#/chat/c1', handler: world({ earlier }).handler }, async (d) => {
      await mountChat(d);
      await d.waitFor(() => line(d), { what: want });
      assert.equal(line(d).replace('New chat with Claude', ''), want);
      assert.equal(/New chat with Claude/.test(line(d)), button, want);
    });
  }
});

test('no line without the switch, without a picked sign-in, or without numbers', async () => {
  for (const [what, opts, asks] of [
    ['switch off', { on: false }, false], ['home model', { chat: {} , history: [{ role: 'user', content: 'Hi' }, { role: 'assistant', content: 'x', model: 'Synth' }] }, false],
    ['refused', { status: 500 }, true], ['unreadable', { earlier: { state: 'ok' } }, true], ['an empty chat', { history: [] }, false],
  ]) {
    const w = world(opts);
    await withDom(server, { hash: '#/chat/c1', handler: w.handler }, async (d) => {
      await mountChat(d);
      assert.equal(line(d), null, what);
      assert.equal(w.asked > 0, asks, what);
    });
  }
});

test('"New chat" takes the account and what is typed along, sends nothing, and leaves the text here', async () => {
  const w = world({ earlier: alone });
  const calls = [];
  await withDom(server, { hash: '#/chat/c1', handler: (rel, method, body) => { if (method !== 'GET') calls.push(rel); return w.handler(rel, method, body); } }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => line(d), { what: 'the line' });
    const drafts = await d.ssr('/src/shared/chat-drafts.ts');
    drafts.writeDraft('new-chat', 'waiting there');
    await d.setValue(d.qa('textarea[aria-label="Message"]')[0], 'half a thought');
    await d.click(d.qa('[data-account-earlier] button').find((b) => /New chat/.test(b.textContent)));
    await d.settle(400);
    assert.equal(d.qa('textarea[aria-label="Message"]')[0].value, 'waiting there\n\nhalf a thought', 'nothing typed is lost');
    assert.match(d.q('button[aria-label^="Model "]').getAttribute('aria-label'), /opus/i);
    assert.equal(drafts.readDraft('c1'), 'half a thought');
    assert.deepEqual(calls.filter((c) => /\/api\/chat$/.test(c)), []);
  });
});

test('"New chat with Claude": the first message goes to Claude, in a project and outside one, also where the project answers with another model', async () => {
  for (const projectId of [null, 'p1']) {
    const sent = [];
    const project = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], provider: 'default', routing: 'manual', model: 'Synth-Home-8B', createdAt: 1, updatedAt: 1, chats: [] };
    const chat = { id: 'c1', title: 'Dinners', updatedAt: 1, createdAt: 1, source: 'cli:claude-cli', model: 'opus' };
    const base = world({ earlier: alone }).handler;
    const handler = (rel, method, body) => {
      const p = rel.split('?')[0];
      if (p === '/api/workspace') return projectId ? { projects: [{ ...project, chats: [chat] }], freeChats: [] } : { projects: [project], freeChats: [chat] };
      if (p === '/api/providers') return { providers: ROWS }; // a project may hold a chat's own pick only where the server lists such sources
      if (p === '/api/chat') { sent.push(body); return new Response('data: {"type":"delta","text":"ok"}\n\ndata: {"type":"done","model":"m"}\n\n', { status: 200, headers: { 'content-type': 'text/event-stream' } }); }
      return base(rel, method, body);
    };
    await withDom(server, { hash: '#/chat/c1', handler }, async (d) => {
      const where = projectId ? 'in a project' : 'outside';
      await mountChat(d);
      await d.waitFor(() => line(d), { what: `the line, ${where}` });
      await d.setValue(d.qa('textarea[aria-label="Message"]')[0], 'carry me');
      await d.click(d.qa('[data-account-earlier] button').find((b) => /New chat with Claude/.test(b.textContent)));
      await d.waitFor(() => /opus/i.test(d.q('button[aria-label^="Model "]')?.getAttribute('aria-label') ?? ''), { what: `the pick in the new chat, ${where}` });
      assert.deepEqual(sent, [], 'nothing is sent by itself');
      await d.click(d.qa('button[aria-label="Send"]')[0]);
      await d.waitFor(() => sent.length, { what: `the first message, ${where}` });
      assert.deepEqual([sent[0].message, sent[0].source, sent[0].model, sent[0].projectId ?? null], ['carry me', 'cli:claude-cli', 'opus', projectId], where);
      assert.notEqual(sent[0].chatId, 'c1');
    });
  }
});

test('stepping to another answer asks anew: the old number is gone at once and the new one comes', async () => {
  const { shownKey } = await server.ssrLoadModule('/src/v2/data/earlier.ts');
  const m = (content) => [{ id: 'a', content: 'Hi' }, { id: 'b', content }];
  assert.notEqual(shownKey(m('one')), shownKey(m('two')), 'as many messages, another text');
  assert.equal(shownKey(m('one')), shownKey(m('one')));
  const answers = [{ content: 'Home answer.', senderLabel: 'Synth' }, { content: 'Hello.', senderLabel: 'opus', answeredBy: claude() }];
  const history = [{ role: 'user', content: 'Hi', answers, answer: 1 }, HISTORY[1]];
  const w = world({ history });
  let now = all;
  await withDom(server, { hash: '#/chat/c1', handler: (rel, method, body) => (rel.startsWith('/api/cli-providers/earlier/') ? now : w.handler(rel, method, body)) }, async (d) => {
    await mountChat(d);
    await d.waitFor(() => line(d) === 'Claude reads this chat so far.', { what: 'the first number' });
    now = { ...some, sent: 0, total: 1, unproven: 1, from: [] };
    const reply = d.qa('[data-role="assistant"]').at(-1);
    const back = [...reply.querySelectorAll('button')].find((b) => /previous/i.test(b.getAttribute('aria-label') ?? ''));
    assert.ok(back, 'the stepper');
    await d.click(back);
    assert.match(d.text(), /Home answer\./);
    assert.equal(line(d), null, 'a number for another chat is not left standing');
    await d.waitFor(() => /^Only this message goes along\./.test(line(d) ?? ''), { what: 'the number for what is shown now' });
  });
});

test('after an answer the old line stands until the new number is here, and goes at once when what was there changed', async () => {
  let now = some;
  await withDom(server, { hash: '#/chat/c1', handler: (rel) => {
    if (rel.startsWith('/api/features')) return { flags: { signInHistory: true } };
    if (rel.startsWith('/api/cli-providers/earlier/')) return now;
    return undefined;
  } }, async (d) => {
    const { useEarlier } = await d.ssr('/src/v2/data/earlier.ts');
    const said = [];
    const Probe = ({ chat = 'c1', active = true, messages, streaming = false }) => {
      const e = useEarlier(chat, active, messages, streaming);
      said.push(e ? `${e.sent} of ${e.total}` : null);
      return null;
    };
    const show = (props) => d.mount(d.React.createElement(Probe, props));
    const upTo = (sent) => d.waitFor(() => said.at(-1) === sent, { what: sent });
    const m = (...texts) => texts.map((content, i) => ({ id: `m${i}`, role: i % 2 ? 'assistant' : 'user', content }));
    await show({ messages: m('Hi', 'Hello.') });
    await upTo('3 of 5');
    // A question and its answer are added: not one drawing without the line, then the new number.
    now = { ...some, sent: 4, total: 6 };
    said.length = 0;
    await show({ messages: m('Hi', 'Hello.', 'More'), streaming: true });
    await show({ messages: m('Hi', 'Hello.', 'More', 'Yes.') });
    assert.deepEqual([...new Set(said)], ['3 of 5']);
    await upTo('4 of 6');
    assert.deepEqual([...new Set(said)], ['3 of 5', '4 of 6']);
    // What was there changed, with as many messages, with more and with fewer: the old number is wrong.
    for (const messages of [m('Hi', 'Hello.', 'More', 'No.'), m('Hi', 'Good day.', 'More', 'No.', 'And?', 'Fine.'), m('Hi', 'Good day.')]) {
      await show({ messages });
      assert.equal(said.at(-1), null, `${messages.length} messages`);
      await upTo('4 of 6');
    }
    // Another model answered in between, and another chat.
    await show({ messages: m('Hi', 'Good day.', 'You?', 'From home.'), active: false });
    await show({ messages: m('Hi', 'Good day.', 'You?', 'From home.') });
    assert.equal(said.at(-1), null, 'after a time without the sign-in');
    await upTo('4 of 6');
    await show({ chat: 'c2', messages: m('Hi', 'Good day.', 'You?', 'From home.') });
    assert.equal(said.at(-1), null, 'another chat');
  });
});

test('at the reply: what went along with it, in its own numbers; nothing when all of it did', async () => {
  for (const [earlier, want] of [
    [some, 'Claude read 3 of your 5 earlier questions here.'], [alone, 'Claude saw only this message.'], [all, null],
    [undefined, 'Claude doesn’t see earlier messages. Every message starts fresh.'],
  ]) {
    const history = [HISTORY[0], { ...HISTORY[1], answeredBy: claude(earlier ? { earlier } : {}) }];
    await withDom(server, { hash: '#/chat/c1', handler: world({ history, on: !!earlier }).handler }, async (d) => {
      await mountChat(d);
      assert.equal(d.q('[data-account-fresh]')?.textContent ?? null, want);
    });
  }
});

const NOTES = {
  on: { short: 'Can read earlier answers from your accounts', first: 'Your accounts see the message you type now and can see earlier questions your accounts answered in the same chat.', more: 'Other answers, files, project instructions and memories are not sent to them. Each account uses its own plan.' },
  off: { short: 'Starts fresh with every message', first: 'Your accounts see only the message you type now.', more: 'Earlier messages, files, project instructions and memories are not sent to them. Each account uses its own plan.' },
  // The server has not said how it is switched: only what holds either way.
  unknown: { short: null, first: 'Files, project instructions and memories are not sent to your accounts. Each account uses its own plan.', more: null },
};
const ROWS = [{ id: 'default', label: 'This server', isDefault: true, managed: true }, { id: 'claude-cli', kind: 'claude-cli', label: 'Claude (your subscription)', chatSource: 'cli:claude-cli', external: true }];
const menuWorld = (state) => (rel, method) => {
  const p = rel.split('?')[0];
  if (p === '/api/features') return state === 'unknown' ? json({ error: 'x' }, 503) : { flags: { aiPane: true, cliSignIn: true, perChatModel: true, ...(state === 'on' ? { signInHistory: true } : {}) } };
  if (p === '/api/providers') return { providers: ROWS };
  if (p === '/api/providers/status') return { providers: [] };
  if (p === '/api/cli-providers') return { providers: [{ cli: 'claude', title: 'Claude', via: '', installed: true, version: '1', state: 'signed_in', plan: null, email: null, checkedAt: 1, canSignIn: true, enabled: true, loginId: null, models: [{ id: 'opus', name: 'Opus 5.6' }] }] };
  if (p === '/api/models/installed') return [];
  if (p === '/api/workspace') return { projects: [], freeChats: [] };
  return method === 'GET' ? undefined : { ok: true };
};

test('the model menu tells the truth about earlier messages, switch on, off, and not known: the note, its rest, a project\'s menu and every row\'s title', async () => {
  for (const [state, want] of Object.entries(NOTES)) {
    const whole = [want.first, want.more].filter(Boolean).join(' ');
    for (const inProject of [false, true]) {
      await withDom(server, { hash: '#/chat', handler: menuWorld(state) }, async (d) => {
        (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
        (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
        const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
        const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
        const { AiAvailabilityOverride } = await d.ssr('/src/v2/data/ai-availability.tsx');
        const props = inProject ? { project: { id: 'p1', name: 'Synthetic', provider: 'claude-cli', routing: 'manual', model: 'claude-cli', files: [] } } : { chatModel: { choice: null, onChoose() {} } };
        await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(AiAvailabilityOverride, { value: { available: true, settled: true } }, d.React.createElement(ModelPicker, props))));
        await d.settle(200);
        await d.click(d.q('button[aria-label^="Model "]'));
        const what = `${state}, ${inProject ? 'project' : 'chat'}`;
        const note = await d.waitFor(() => d.q('[data-accounts-note]'), { what });
        const pressed = note.tagName === 'BUTTON';
        assert.equal(note.textContent, pressed ? want.first : whole, what);
        if (pressed) { await d.click(note); assert.equal(d.q('[data-accounts-note]').textContent, whole, `${what}: opened`); }
        const rows = d.qa('[data-subscription-row]');
        assert.equal(rows.length, 2, what);
        for (const r of rows) assert.ok(r.getAttribute('title').endsWith(` — ${whole}`), `${what}: ${r.getAttribute('title')}`);
        assert.equal(d.q('[data-cli-note]')?.textContent ?? null, want.short, what);
      });
    }
  }
});

test('all nine languages have words of their own for each state', async () => {
  for (const l of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
    const words = Object.values(await server.ssrLoadModule(`/src/v2/i18n/chat/${l}.ts`)).find((v) => v && typeof v === 'object' && 'chat.earlier.unchecked' in v);
    assert.doesNotMatch(words['chat.earlier.unchecked'], /di[aá]r|tagebuch|journal|dagb/i, `${l}: not a word about the Diary`);
    assert.match(words['chat.earlier.diary'], /di[aá]r|tagebuch|journal|dagb/i, l);
  }
  for (const key of ['knowsShort', 'knowsNote', 'knowsMore', 'accountsNever', 'freshShort', 'freshNote', 'freshMore']) {
    const seen = new Set();
    for (const l of ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE']) {
      const words = Object.values(await server.ssrLoadModule(`/src/v2/i18n/chat/${l}.ts`)).find((v) => v && typeof v === 'object' && 'chat.model.freshNote' in v);
      assert.ok(words[`chat.model.${key}`], `${l} ${key}`);
      seen.add(words[`chat.model.${key}`]);
      if (key === 'knowsNote') assert.doesNotMatch(words['chat.model.knowsNote'], /\b(only|nur|solo|seulement|bare|alleen|apenas|só|bara)\b/i, `${l}: not "only the message"`);
    }
    assert.equal(seen.size, 9, key);
  }
});

test('a reply without numbers saw only its own message; that every message starts fresh is said only while the switch is off', async () => {
  for (const [state, want] of [['on', 'Claude saw only this message.'], ['off', 'Claude doesn’t see earlier messages. Every message starts fresh.'], ['unknown', 'Claude saw only this message.']]) {
    const base = world({ on: state === 'on' }).handler;
    await withDom(server, { hash: '#/chat/c1', handler: (rel, method, body) => (state === 'unknown' && rel.startsWith('/api/features') ? json({ error: 'x' }, 503) : base(rel, method, body)) }, async (d) => {
      await mountChat(d);
      assert.equal(d.q('[data-account-fresh]').textContent, want, state);
    });
  }
});
