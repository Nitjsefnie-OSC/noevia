'use strict';
// A53: the live line and its steps. The model (lib/live-steps.ts): only real events become steps, what each may say, the Diary rule, keys and
// folders in a command, and the reader for Novie's `step` events (made-up ones). Then the line in a real chat page, on a stream held open here.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server; let m;
test.before(async () => { server = await startServer(); m = await server.ssrLoadModule('/src/v2/lib/live-steps.ts'); });
test.after(async () => { await server.close(); });

const label = (name) => `label:${name}`;
const call = (name, args = {}, more = {}) => ({ name, args: JSON.stringify(args), status: 'done', ...more });
const step = (c) => m.replySteps({ toolCalls: [c] }, { live: true, label })[0];
const shown = (c) => { const s = step(c); return [s.kind, s.detail]; };

test('each tool is the kind it is, with a few words from its own call', () => {
  for (const [c, kind, detail] of [
    [call('tavily_search', { query: 'trains to the lake' }), 'searching', 'trains to the lake'],
    [call('wikipedia_search', { q: 'Lake' }), 'searching', 'Lake'],
    [call('nc_webdav_find_by_name', { pattern: '*.md' }), 'searching', '*.md'],
    [call('tavily_extract', { urls: ['https://www.example.org/a/private-page?x=1'] }), 'browsing', 'example.org'],
    [call('web_fetch', { url: 'javascript:alert(1)' }), 'browsing', null],
    [call('project_read_file', { path: 'Trips/2026/timetable.md' }), 'reading', 'timetable.md'],
    [call('wikipedia_read', { title: 'Lake Example' }), 'reading', 'Lake Example'],
    [call('project_create_file', { path: 'Trips/list.md', content: 'private words' }), 'writing', 'list.md'],
    [call('execute_command', { command: 'python3 route.py' }), 'terminal', 'python3 route.py'],
    [call('todo_write', { todos: [{ content: 'Book', status: 'done' }, { content: 'Saturday there', status: 'in_progress' }] }), 'planning', 'Saturday there'],
    [call('generate_image', { prompt: 'a lake' }), 'drawing', null],
    [call('nc_calendar_create_event', { title: 'Sauna' }), 'tool', 'label:nc_calendar_create_event'],
    [call('talk_mark_as_read', { id: 1 }), 'tool', 'label:talk_mark_as_read'],
    [call('nc_mail_get_message', { subject: 'private words' }), 'tool', 'label:nc_mail_get_message'],
    [call('mcp__acme__lookup_customer', { id: 7 }), 'tool', 'label:lookup_customer'],
    [{ name: 'tavily_search', args: 'not json', status: 'done' }, 'searching', null],
  ]) assert.deepEqual(shown(c), [kind, detail], c.name);
  assert.deepEqual(shown(call('project_create_file', { path: 'a.md' }, { status: 'pending', approvalId: 'x' })), ['asking', null], 'a question to the person');
  assert.equal(step(call('drive_update_file', {}, { targetKind: 'drive', target: 'Plan (id 1abc)' })).detail, null, 'an id is no file name');
});

test('keys and folders in a command never reach a step', () => {
  for (const command of ['export API_KEY=abc', 'curl -H "Authorization: Bearer x" https://a.example', 'mysql -u root --password=hunter2', 'git clone https://sam:pw@git.example/x.git',
    'deploy ghp_0123456789abcdef', 'run nvs_a1b2c3d4e5f6', 'open 9f8e7d6c5b4a39281706f5e4d3c2b1a0', 'cat cookie.txt']) assert.equal(m.plainCommand(command), null, command);
  assert.equal(m.plainCommand('cat /srv/app/private/plan.md'), 'cat plan.md');
  assert.equal(m.plainCommand('cd ~/work/site && npm test'), 'cd site && npm test');
  assert.equal(m.plainCommand('cp "C:\\data\\trips\\a.txt" ./out/b.txt'), 'cp "a.txt" b.txt');
  assert.equal(m.plainCommand('ls --out=/var/log/app/'), 'ls --out=…');
  assert.equal(m.plainCommand('npm run build'), 'npm run build');
  assert.equal(step(call('tavily_search', { query: 'what is sk-proj_12345678abcd' })).detail, null, 'a key in a search is hidden too');
});

test('a key word hides the words of every kind of step, not only of a command', () => {
  const of = (name, args) => m.replySteps({ toolCalls: [call(name, args)] }, { live: false, label })[0];
  for (const words of ['my password is hunter2', 'Bearer abc', 'api_key for the router', 'the secret of the safe', 'Passwort: Sommer', 'Mein Kennwort', 'mi contraseña es sol', 'le mot de passe du wifi', 'a senha do cofre', 'het wachtwoord', 'passordet mitt', 'lösenordet']) {
    for (const [name, args] of [['tavily_search', { query: words }], ['project_read_file', { path: `Notes/${words}.md` }], ['project_create_file', { path: `Notes/${words}.md` }], ['todo_write', { todos: [{ content: words, status: 'in_progress' }] }], ['execute_command', { command: `echo ${words}` }]]) {
      const step = of(name, args);
      assert.equal(step.detail, null, `${name}: ${words}`);
      assert.notEqual(step.kind, 'other');
    }
    assert.equal(m.latestThought(`So I should write down that ${words} for later. `, true), null, `thinking: ${words}`);
    assert.equal(m.readStep({ v: 1, event: 'step', step: 's', kind: 'searching', state: 'started', title: 'T', detail: words }).detail, null, `her step: ${words}`);
  }
  assert.equal(of('tavily_search', { query: 'passport office opening hours' }).detail, 'passport office opening hours', 'a word that only looks alike stays');
  assert.equal(of('tavily_search', { query: 'trains to the lake' }).detail, 'trains to the lake');
});

test('one plain line: no markup of direction or control, cut between words', () => {
  assert.equal(m.oneLine('a\u202Eb\u0000\n\tc'), 'ab c');
  const long = m.oneLine('word '.repeat(40));
  assert.ok(long.length <= 60 && /word…$/.test(long), long);
  assert.equal([...m.oneLine('x'.repeat(200))].length, 60);
  for (const v of [null, 3, '', ' \u200B ']) assert.equal(m.oneLine(v), null);
});

test('thinking says the latest full sentence that says something, or nothing', () => {
  const t = m.latestThought;
  assert.equal(t('Okay, the user wants a trip. The lake has no car park. Maybe the tra', false), 'The lake has no car park.');
  assert.equal(t('The lake has no car', false), null, 'half a sentence waits');
  assert.equal(t('The lake has no car', true), 'The lake has no car');
  for (const filler of ['Okay, the user wants a plan for the weekend. ', 'Let me think about this. ', 'Alright, let’s see. ', 'Hmm, wait. ', 'The user is asking about trains. ', 'I need to answer this carefully. ',
    'Okay, der Nutzer möchte einen Plan. ', 'Ich muss kurz nachdenken. ']) assert.equal(t(filler, true), null, filler);
  assert.equal(t('Okay, so the 8:12 goes straight there. ', false), 'the 8:12 goes straight there.');
  assert.equal(t('1. **Compare** the two trains\n', false), 'Compare the two trains');
  assert.ok([...t(`${'one two three '.repeat(30)}end. `, false)].length <= 120);
});

test('a stream’s events are steps in order, with times; thinking again after a tool is a new step', () => {
  let clock = 1000; const at = (ms) => { clock = ms; };
  const log = m.createStepLog(() => clock);
  const tools = [];
  log.thinking(0, 10); at(3000); log.thinking(10, 30);
  at(5000); tools[0] = call('tavily_search', { query: 'a' }, { status: 'running' }); log.tool(0); log.tool(0);
  at(9000); tools[0].status = 'done'; log.result(0);
  at(9500); log.thinking(30, 60); at(11000); log.answer();
  const reasoning = 'x'.repeat(60);
  const steps = m.replySteps({ reasoning, toolCalls: tools, steps: log.marks(tools) }, { live: true, label });
  assert.deepEqual(steps.map((s) => [s.kind, s.since, s.until, s.state]), [['thinking', 1000, 5000, 'done'], ['searching', 5000, 9000, 'done'], ['thinking', 9500, 11000, 'done']]);
  assert.deepEqual(steps.filter((s) => s.thought).map((s) => s.thought.length), [30, 30]);
  assert.equal(m.stepsSeconds(steps), 10);
  assert.equal(m.stepsSeconds([{ ...steps[0], until: 1400 }]), null, 'less than a second is not one second');
});

test('no event, no step: the waits of the engine and unknown statuses add none; pictures and shortening are their own', () => {
  const log = m.createStepLog(() => 1);
  for (const id of ['loadingModel', 'searching', 'preparing', 'constructor', undefined, 7]) assert.equal(log.status(id), false, String(id));
  assert.deepEqual(log.marks(), []);
  assert.ok(log.status('readingImages') && log.status('readingImages') && log.status('compactingOlder'));
  assert.deepEqual(log.marks().map((x) => x.type), ['looking', 'shortening']);
  assert.deepEqual(m.replySteps({ reasoning: '', toolCalls: [] }, { live: true, label }), []);
});

test('several open at once: the newest is in the line, a question goes first, and the last stays until the next begins', () => {
  const running = (n) => call(n, {}, { status: 'running' });
  const line = (calls) => m.lineStep(m.replySteps({ toolCalls: calls }, { live: true, label }))?.kind;
  assert.equal(line([running('tavily_search'), running('project_read_file')]), 'reading');
  assert.equal(line([call('x', {}, { status: 'pending' }), running('project_read_file')]), 'asking');
  assert.equal(line([running('tavily_search'), call('project_read_file')]), 'searching');
  assert.equal(line([call('tavily_search'), call('project_read_file')]), 'reading');
  assert.equal(line([]), undefined);
});

test('a saved reply: thinking in one step before the tools, and no time is claimed', () => {
  const steps = m.replySteps({ reasoning: 'Two days at the lake.', toolCalls: [call('tavily_search', { query: 'a' }), call('x', {}, { status: 'stopped' })] }, { live: false, label });
  assert.deepEqual(steps.map((s) => [s.kind, s.state]), [['thinking', 'done'], ['searching', 'done'], ['tool', 'stopped']]);
  assert.equal(m.stepsSeconds(steps), null);
});

const SECRETS = ['October', 'harbour', '2026-10', 'found 3'];
const diaryReply = (name = 'diary_read_month') => ({
  reasoning: 'The harbour was in October.',
  toolCalls: [call('tavily_search', { query: 'harbour October' }), call(name, { month: '2026-10' }, { result: 'found 3' }), call('execute_command', { command: 'grep harbour' })],
  steps: [{ id: 's1', type: 'tool', since: 1, until: 2000, call: 0 }, { id: 's2', type: 'tool', since: 2000, until: 4000, call: 1 }, { id: 's3', type: 'thinking', since: 4000, until: 5000, from: 0, to: 27 }, { id: 's4', type: 'tool', since: 5000, until: 6000, call: 2 }],
});

test('an answer that used the Diary keeps only the kinds: no words, no times, nothing to open, also before the Diary step', () => {
  for (const name of ['diary_read_month', 'diary', 'Diary-Search', 'mcp__noevia_diary__read', 'ＤＩＡＲＹ_read', '\u200Bdi\u00ADary_append', 'journal_read']) {
    const steps = m.replySteps(diaryReply(name), { live: false, label });
    assert.equal(steps[1].kind, 'diary', name);
    for (const s of SECRETS) assert.ok(!JSON.stringify(steps).includes(s), `${name}: ${s}`);
    assert.ok(steps.every((s) => s.detail === null && s.since === null && s.until === null && !s.call && !s.thought));
    assert.equal(m.stepsSeconds(steps), null);
  }
});

const diaryOf = (name, over, opts = {}) => m.replySteps({ toolCalls: [call(name, { text: 'harbour October' }, over)] }, { live: false, label, ...opts })[0];

test('a Diary step is worded by what happened: read, wrote, declined, not finished, and "used" where nothing is known', () => {
  const now = { live: true };
  for (const [name, over, opts, word] of [
    ['diary_read_month', { status: 'done' }, {}, 'read'],
    ['mcp__noevia_diary__diary_search', { status: 'done' }, {}, 'read'],
    ['diary_append', { status: 'done', applied: true }, {}, 'wrote'],
    ['diary_write', { status: 'done', applied: true }, {}, 'wrote'],
    ['diary_append', { status: 'done' }, {}, 'used'], // the server did not say that it was applied
    ['diary', { status: 'done' }, {}, 'used'],
    ['diary_read_month', { status: undefined }, {}, 'used'], // saved before calls kept a state
    ['diary_append', { status: undefined }, {}, 'used'],
    ['diary_read_month', { status: 'denied' }, {}, 'declined'],
    ['diary_append', { status: 'denied' }, {}, 'declined'],
    ['diary_append', { status: 'denied' }, { ranOut: true }, 'unfinished'], // nobody answered, so nobody declined
    ['diary_read_month', { status: 'stopped' }, {}, 'unfinished'],
    ['diary_read_month', { status: 'stopped', notRun: true }, {}, 'unfinished'],
    ['diary_append', { status: 'stopped', notRun: true }, {}, 'unfinished'],
    ['diary_read_month', { status: 'error' }, {}, 'unfinished'],
    ['diary_read_month', { status: 'running' }, {}, 'unfinished'],
    ['diary_append', { status: 'pending' }, {}, 'unfinished'],
    ['diary_read_month', { status: 'running' }, now, 'reading'],
    ['diary_append', { status: 'running' }, now, 'writing'],
    ['diary', { status: 'running' }, now, 'using'],
    ['diary_append', { status: 'pending' }, now, 'asking'],
  ]) {
    const step = diaryOf(name, over, opts);
    assert.equal(step.diary, word, `${name} ${JSON.stringify(over)} ${JSON.stringify(opts)}`);
    assert.ok(!/harbour|October/.test(JSON.stringify(step)) && !step.call && step.detail === null, 'the word brings nothing else with it');
  }
});

test('a result that is an error is no done step, also when the server sent no flag; its text goes nowhere', () => {
  const refused = 'ERROR: diary_read_month was not run: harbour October is never sent to an external provider.';
  const done = { status: 'done', result: refused };
  for (const name of ['diary_read_month', 'mcp__noevia_diary__diary_search', 'diary_append', 'diary']) {
    const step = diaryOf(name, done);
    assert.deepEqual([step.diary, step.ended], ['unfinished', 'failed'], name);
    assert.ok(!/harbour|October|ERROR/.test(JSON.stringify(step)));
  }
  assert.equal(diaryOf('diary_append', { ...done, applied: true }).diary, 'unfinished');
  // Read before a refused one: something was read, and no more is said.
  const both = m.replySteps({ toolCalls: [call('diary_read_month', {}, { result: 'x' }), call('diary_read_today', {}, done)] }, { live: false, label });
  assert.equal(m.diarySum(both), 'used');
  for (const name of ['tavily_search', 'project_search', 'fetch_url', 'project_read_file', 'project_create_file', 'execute_command', 'generate_image', 'memory_recall', 'todo_write', 'acme_thing']) {
    const [step] = m.replySteps({ toolCalls: [call(name, { query: 'trains' }, done)] }, { live: true, label });
    assert.deepEqual([step.state, step.ended], ['failed', 'failed'], name);
    assert.ok(!/external provider/.test(`${step.detail} ${step.title}`));
  }
  for (const result of ['', undefined, 'No ERROR here', 'ERRORS and how to read them', 'Error in the text']) assert.equal(diaryOf('diary_read_month', { status: 'done', result }).diary, 'read', String(result));
});

test('a whole answer has the word its Diary steps share, "used" when they differ, and never more than happened', () => {
  const sum = (...calls) => m.diarySum(m.replySteps({ toolCalls: calls.map(([n, o]) => call(n, {}, o)) }, { live: false, label }));
  const read = ['diary_read_month', { status: 'done' }]; const wrote = ['diary_append', { status: 'done', applied: true }];
  const no = ['diary_append', { status: 'denied' }]; const cut = ['diary_read_month', { status: 'stopped' }];
  assert.equal(sum(read, read), 'read'); assert.equal(sum(wrote), 'wrote'); assert.equal(sum(no, no), 'declined'); assert.equal(sum(cut), 'unfinished');
  assert.equal(sum(read, wrote), 'used'); assert.equal(sum(read, no), 'used');
  assert.equal(sum(no, cut), 'unfinished', 'nothing happened, so nothing is said to have');
});

test('every other kind: declined, stopped, failed and never run are marked as that, also in a Diary answer, and only a done step is not', () => {
  const tools = ['todo_write', 'memory_recall', 'project_read_file', 'vision', 'tavily_search', 'fetch_url', 'project_create_file', 'generate_image', 'execute_command', 'computer', 'delegate_task', 'acme_thing'];
  const kinds = new Set();
  for (const name of tools) for (const [status, ended] of [['denied', 'declined'], ['stopped', 'unfinished'], ['running', 'unfinished'], ['pending', 'unfinished'], ['error', 'failed'], ['done', undefined], [undefined, undefined]]) {
    const [step] = m.replySteps({ toolCalls: [call(name, {}, { status })] }, { live: false, label });
    assert.equal(step.ended, ended, `${name} ${status}`);
    kinds.add(step.kind);
    const [hidden] = m.replySteps({ toolCalls: [call(name, { query: 'harbour' }, { status }), call('diary_read_month')] }, { live: false, label });
    assert.equal(hidden.ended, ended, `${name} ${status} beside the Diary`);
    assert.ok(!JSON.stringify(hidden).includes('harbour'));
  }
  // What is left has no call that could be declined or fail: thinking, shortening, and the Diary, which has its own words.
  assert.deepEqual(m.STEP_KINDS.filter((k) => !kinds.has(k)), ['thinking', 'diary', 'shortening']);
});

test('the words themselves: no line says that something was done which was not', async () => {
  const { stepWord } = await server.ssrLoadModule('/src/v2/components/LiveSteps.tsx');
  const en = (await server.ssrLoadModule('/src/v2/i18n/chat/en-GB.ts')).EN_GB_CHAT;
  const word = (name, over, opts) => stepWord((k) => en[k], diaryOf(name, over, opts));
  assert.equal(word('diary_read_month', { status: 'done' }), 'Read the Diary');
  assert.equal(word('diary_append', { status: 'done', applied: true }), 'Wrote in the Diary');
  assert.equal(word('diary_append', { status: 'done' }), 'Used the Diary');
  assert.equal(word('diary_read_month', { status: 'denied' }), 'Diary: declined');
  assert.equal(word('diary_read_month', { status: 'stopped' }), 'Diary: not finished');
  assert.equal(word('diary_append', { status: 'running' }, { live: true }), 'Writing in the Diary');
  assert.equal(word('diary_append', { status: 'pending' }, { live: true }), 'Asking you');
});

test('thinking: only that there is some when the answer may use the Diary, and not even its text once the chat has', () => {
  const reply = { reasoning: 'The harbour was in October.', toolCalls: [call('tavily_search', { query: 'trains' })] };
  const [word] = m.replySteps(reply, { live: false, label, thoughts: 'word' });
  assert.deepEqual([word.detail, word.thought], [null, reply.reasoning]);
  const none = m.replySteps(reply, { live: false, label, thoughts: 'none' });
  assert.ok(!('thought' in none[0]) && none[0].detail === null);
  assert.equal(none[1].detail, 'trains', 'other steps of an answer without the Diary keep their words');
  assert.ok(m.mayUseDiary({ toolScopeBoxes: [{ id: 'web-search' }, { id: 'diary' }] }) && !m.mayUseDiary({ toolScopeBoxes: [{ id: 'web-search' }] }));
  assert.ok(m.usedDiary({ toolCalls: [{ name: 'diary_append' }] }) && !m.usedDiary({}));
});

const ev = (n, kind, state, more = {}) => ({ v: 1, id: 'a', n, event: 'step', step: `s_${n}`, kind, title: 'T', detail: null, state, since: 1000 * n, ...more });

test('Novie’s step events: the same step replaces the one before, and the end closes the open ones', () => {
  let s = [];
  s = m.applyStep(s, ev(1, 'terminal', 'started', { detail: 'pytest <b>x</b>' }), { now: 1500 });
  s = m.applyStep(s, ev(1, 'terminal', 'update', { detail: '214 of 380', since: undefined }), { now: 2000 });
  assert.deepEqual([s.length, s[0].detail, s[0].since, s[0].state], [1, '214 of 380', 1000, 'open']);
  s = m.applyStep(s, ev(1, 'terminal', 'failed'), { now: 3000 });
  s = m.applyStep(s, ev(1, 'terminal', 'update', { detail: 'late' }), { now: 3500 });
  assert.deepEqual([s[0].state, s[0].until, s[0].detail], ['failed', 3000, null], 'a late update does not open it again');
  s = m.applyStep(s, ev(4, 'thinking', 'started', { detail: 'a '.repeat(200) }), { now: 4000 });
  assert.ok(s[1].detail.length <= 120 && s[1].detail.length > 60);
  s = m.endNovieSteps(s, 9000);
  assert.deepEqual([s[1].state, s[1].until, m.stepsSeconds(s)], ['done', 9000, 8]);
  // Her Diary event says neither read nor wrote, and one without its own end claims nothing.
  for (const [state, now, after] of [['started', 'using', 'used'], ['done', 'used', 'used'], ['failed', 'unfinished', 'unfinished']]) {
    const one = m.applyStep([], ev(1, 'diary', state), { now: 1 });
    assert.equal(one[0].diary, now); assert.equal(m.endNovieSteps(one, 2)[0].diary, after);
  }
});

test('Novie’s step events: unknown kinds by their title, tool names made readable, junk refused', () => {
  assert.deepEqual(m.readStep(ev(1, 'listening', 'started', { title: 'Listening' })).title, 'Listening');
  assert.equal(m.readStep(ev(1, 'listening', 'started', { title: '' })), null);
  assert.equal(m.readStep(ev(1, 'tool', 'started', { detail: 'mcp__acme__look_up' })).detail, 'look up');
  for (const bad of [null, 'x', {}, ev(1, 'terminal', 'running'), { ...ev(1, 'terminal', 'started'), v: 2 }, { ...ev(1, 'terminal', 'started'), step: '' }, { ...ev(1, 'terminal', 'started'), event: 'tool' }]) assert.equal(m.readStep(bad), null);
  const same = []; assert.equal(m.applyStep(same, 'x'), same);
});

test('Novie’s Diary step takes the words of every step of that answer with it, also the ones before', () => {
  let s = m.applyStep([], ev(1, 'searching', 'done', { detail: 'harbour October' }), { now: 1 });
  s = m.applyStep(s, ev(2, 'diary', 'started', { detail: 'harbour October' }), { now: 2 });
  s = m.applyStep(s, ev(3, 'thinking', 'started', { detail: 'harbour October' }), { now: 3 });
  assert.ok(!/harbour|October/.test(JSON.stringify(s)), JSON.stringify(s));
  assert.equal(m.readStep(ev(1, 'diary_search', 'started', { title: 'Diary: harbour' })).kind, 'diary', 'an unknown kind that names it');
});

// ── In the chat ──

// Each world is its own chat: a reply still running in one must not reach the next test.
let chats = 0;
/** A chat whose reply is streamed by hand: `push` sends events, `end` finishes it. */
function world({ saved = [] } = {}) {
  let out; const enc = new TextEncoder(); const id = `lake${++chats}`;
  const w = { hash: `#/chat/${id}`, push: (...evs) => { for (const e of evs) out.enqueue(enc.encode(`data: ${JSON.stringify(e)}\n\n`)); }, end: () => { w.push({ type: 'done', model: 'm' }); out.close(); }, decisions: [] };
  w.handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: {} };
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id, title: 'Lake', updatedAt: 1, createdAt: 1 }] };
    if (/\/history$/.test(rel)) return method === 'GET' ? { history: saved, revision: 'r1' } : { ok: true, revision: 'r2' };
    if (rel === '/api/chat') return new Response(new ReadableStream({ start(c) { out = c; } }), { status: 200, headers: { 'content-type': 'text/event-stream' } });
    if (rel.startsWith('/api/tool-approvals/')) { w.decisions.push(body); return { ok: true }; }
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context')) return json({}, 404);
    return undefined;
  };
  return w;
}
async function mount(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const h = d.React.createElement;
  await d.mount(h(TooltipProvider, null, h(WorkspaceProvider, null, h(ChatSurface))));
  await d.settle(250);
}
async function send(d) {
  await d.setValue(d.q('textarea[aria-label="Message"]'), 'Plan the lake weekend');
  await d.click(d.q('button[aria-label="Send"]'));
  await d.settle(300);
}
const box = (d) => d.qa('[data-live-steps]').pop();
const toggle = (d) => box(d)?.querySelector('[data-steps-toggle]');
const lineIs = (d, text) => d.waitFor(() => toggle(d)?.getAttribute('aria-label') === text, { what: `the line "${text}", not "${toggle(d)?.getAttribute('aria-label')}"` });
const rows = (d) => [...box(d).querySelectorAll('li[data-step]')];

test('one line moves on with the steps, then becomes their number; the list opens, and each step’s content is behind its own tap', async () => {
  const w = world();
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d); await send(d);
    assert.equal(box(d), undefined, 'no step before the first event');
    w.push({ type: 'meta', model: 'm' }, { type: 'reasoning', text: 'Two days and no car. ' });
    await lineIs(d, 'Thinking: Two days and no car.');
    assert.equal(box(d).querySelector('[data-steps-list]').hasAttribute('inert'), true, 'folded rows cannot be reached');
    assert.ok(!d.text().includes('Waiting for'), 'never two lines');
    await d.settle(750);
    w.push({ type: 'tool', index: 0, name: 'tavily_search', args: '{"query":"trains to the lake"}' });
    await lineIs(d, 'Searching: trains to the lake');
    w.push({ type: 'tool_result', index: 0, name: 'tavily_search', text: 'The 8:12 goes there.', public: true });
    await d.settle(750);
    assert.equal(toggle(d).getAttribute('aria-label'), 'Searching: trains to the lake', 'stays until the next begins');
    w.push({ type: 'tool', index: 1, name: 'execute_command', args: '{"command":"cat /srv/app/private/route.py"}' });
    await lineIs(d, 'Running a command: cat route.py');
    assert.ok(!box(d).textContent.includes('private'));
    assert.equal(toggle(d).getAttribute('aria-expanded'), 'false');
    await d.click(toggle(d));
    assert.equal(toggle(d).getAttribute('aria-expanded'), 'true');
    assert.deepEqual(rows(d).map((r) => r.dataset.step), ['thinking', 'searching', 'terminal']);
    w.push({ type: 'tool_result', index: 1, name: 'execute_command', text: 'ok' }, { type: 'delta', text: 'Take the 8:12.' });
    await d.waitFor(() => d.text().includes('Take the 8:12.'));
    w.end();
    await d.waitFor(() => box(d).dataset.liveSteps === 'over' && /^3 steps, \d+ s$/.test(box(d).querySelector('[data-steps-sum]').textContent), { what: 'the number of steps' });
    const search = rows(d)[1];
    assert.ok(!search.textContent.includes('The 8:12 goes there.'));
    await d.click(search.querySelector('button'));
    assert.match(search.textContent, /Web search[\s\S]*trains to the lake[\s\S]*The 8:12 goes there\./);
    await d.click(rows(d)[0].querySelector('button'));
    assert.match(rows(d)[0].textContent, /Two days and no car\./);
  });
});

test('Diary: "Reading the Diary", words already shown go at once, and after it "Read the Diary" with no number, time or content', async () => {
  const w = world();
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d); await send(d);
    w.push({ type: 'tool', index: 0, name: 'project_search', args: '{"query":"harbour October"}' });
    await lineIs(d, 'Searching: harbour October');
    await d.click(toggle(d));
    w.push({ type: 'tool', index: 1, name: 'diary_read_month', args: '{"month":"2026-10"}' });
    await d.waitFor(() => !box(d).textContent.includes('harbour'), { timeout: 600, what: 'the words shown before to go' });
    assert.ok(!/harbour|2026-10/.test(box(d).outerHTML));
    await lineIs(d, 'Reading the Diary');
    w.push({ type: 'tool_result', index: 1, name: 'diary_read_month', text: 'found 3 at the harbour' }, { type: 'reasoning', text: 'The harbour was in October. ' }, { type: 'delta', text: 'On the ninth.' });
    w.end();
    await d.waitFor(() => box(d).dataset.liveSteps === 'over');
    assert.equal(box(d).querySelector('[data-steps-sum]').textContent, 'Read the Diary');
    assert.deepEqual(rows(d).map((r) => r.textContent), ['Searchingnot finished', 'Read the Diary', 'Thinking']);
    assert.equal(box(d).querySelectorAll('li button').length, 0, 'nothing to open');
    assert.ok(!/harbour|October|2026|found/.test(box(d).outerHTML), box(d).outerHTML);
  });
});

test('Diary: a write that was declined says so in the line and in the list, never "Read the Diary"', async () => {
  const w = world();
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d); await send(d);
    w.push({ type: 'tool', index: 0, name: 'project_search', args: '{"query":"trains"}' }, { type: 'tool_result', index: 0, name: 'project_search', text: 'no', notRun: true },
      { type: 'tool', index: 1, name: 'diary_append', args: '{"text":"harbour"}' }, { type: 'tool_result', index: 1, name: 'diary_append', text: 'ERROR: harbour', declined: true }, { type: 'delta', text: 'All right.' });
    w.end();
    await d.waitFor(() => box(d)?.dataset.liveSteps === 'over');
    assert.equal(box(d).querySelector('[data-steps-sum]').textContent, 'Diary: declined');
    await d.click(toggle(d));
    assert.deepEqual(rows(d).map((r) => r.textContent), ['Searchingnot finished', 'Diary: declined']);
    assert.ok(!/Read the Diary|harbour|trains/.test(box(d).outerHTML));
  });
});

test('Diary: a read that was refused without a flag never says "Read the Diary", in the line, the list or afterwards; other kinds are marked too', async () => {
  const w = world();
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d); await send(d);
    w.push({ type: 'tool', index: 0, name: 'tavily_search', args: '{"query":"trains"}' }, { type: 'tool_result', index: 0, name: 'tavily_search', text: 'ERROR: the search service is away.' });
    await d.waitFor(() => /didn’t work/.test(box(d)?.textContent ?? ''), { what: 'the failed search marked' });
    w.push({ type: 'tool', index: 1, name: 'diary_read_month', args: '{"month":"2026-10"}' }, { type: 'tool_result', index: 1, name: 'diary_read_month', text: 'ERROR: harbour was not run.' });
    await d.waitFor(() => /Diary: not finished/.test(box(d)?.textContent ?? ''), { what: 'the refused read' });
    w.push({ type: 'delta', text: 'I could not look.' }); w.end();
    await d.waitFor(() => box(d)?.dataset.liveSteps === 'over');
    assert.equal(box(d).querySelector('[data-steps-sum]').textContent, 'Diary: not finished');
    await d.click(toggle(d));
    assert.deepEqual(rows(d).map((r) => r.textContent), ['Searchingdidn’t work', 'Diary: not finished']);
    assert.ok(!/Read the Diary|harbour|2026-10|ERROR|trains/.test(box(d).outerHTML));
  });
});

test('a question stays a card outside the folded list, and the line says so', async () => {
  const w = world();
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d); await send(d);
    w.push({ type: 'tool', index: 0, name: 'project_create_file', args: '{"path":"Trips/list.md"}' }, { type: 'tool_pending', index: 0, id: 'ap1', name: 'project_create_file', args: '{"path":"Trips/list.md"}', target: 'Trips/list.md' });
    await lineIs(d, 'Asking you');
    const card = d.q('[data-approval="open"]');
    assert.ok(card && !box(d).contains(card));
    await d.click([...card.querySelectorAll('button')].find((b) => b.textContent === 'Approve'));
    await lineIs(d, 'Writing: list.md');
    assert.equal(d.q('[data-approval="open"]'), null);
    w.end();
  });
});

test('never two lines: while the answer waits for the engine between its steps, only the wait is said', async () => {
  const w = world();
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d); await send(d);
    w.push({ type: 'tool', index: 0, name: 'tavily_search', args: '{"query":"trains"}' });
    await lineIs(d, 'Searching: trains');
    w.push({ type: 'tool_result', index: 0, name: 'tavily_search', text: 'x' }, { type: 'status', id: 'loadingModel', text: 'Loading' });
    await d.waitFor(() => !box(d) && d.q('[data-wait="loadingModel"]'), { what: 'only the wait' });
    w.push({ type: 'tool', index: 1, name: 'project_read_file', args: '{"path":"a.md"}' });
    await lineIs(d, 'Reading: a.md');
    assert.equal(d.q('[data-wait]'), null);
    w.push({ type: 'tool_result', index: 1, name: 'project_read_file', text: 'x' }, { type: 'status', id: 'loadingModel', text: 'Loading' });
    await d.waitFor(() => !box(d), { what: 'the wait again' });
    w.push({ type: 'reasoning', text: 'The early train goes straight there. ' });
    await lineIs(d, 'Thinking: The early train goes straight there.');
    w.end();
  });
});

test('it stays the way he left it, for the newest reply only; many steps fold their older ones', async () => {
  const many = { role: 'assistant', content: 'Done.', toolCalls: Array.from({ length: 21 }, (_, i) => call('tavily_search', { query: `q${i}` })) };
  const w = world({ saved: [{ role: 'user', content: 'a' }, many, { role: 'user', content: 'b' }, many] });
  await withDom(server, { hash: w.hash, handler: w.handler }, async (d) => {
    await mount(d);
    assert.deepEqual(d.qa('[data-live-steps]').map((b) => b.dataset.open), ['false', 'false']);
    assert.equal(box(d).querySelector('[data-steps-sum]').textContent, '21 steps', 'no time is claimed for a saved reply');
    await d.click(toggle(d));
    assert.equal(rows(d).length, 6);
    assert.equal(rows(d)[5].textContent, 'Searching: q20');
    const earlier = box(d).querySelector('[data-steps-earlier]');
    assert.equal(earlier.textContent, '15 earlier steps');
    await d.click(earlier);
    assert.equal(rows(d).length, 21);
    await mount(d);
    assert.deepEqual(d.qa('[data-live-steps]').map((b) => b.dataset.open), ['false', 'true']);
    await d.click(toggle(d));
    await mount(d);
    assert.deepEqual(d.qa('[data-live-steps]').map((b) => b.dataset.open), ['false', 'false']);
  });
});

test('thoughts with no answer are open; a step that did not run says so; later thinking of a Diary chat cannot be opened', async () => {
  const saved = [
    { role: 'user', content: 'a' }, { role: 'assistant', content: 'x', toolCalls: [call('diary_read_today')] },
    { role: 'user', content: 'b' }, { role: 'assistant', content: 'y', reasoning: 'The harbour was in October.', toolCalls: [call('tavily_search', { query: 'trains' }, { status: 'denied' })] },
  ];
  const diary = world({ saved });
  await withDom(server, { hash: diary.hash, handler: diary.handler }, async (d) => {
    await mount(d);
    await d.click(toggle(d));
    assert.equal(rows(d)[0].textContent, 'Thinking');
    assert.equal(rows(d)[0].querySelector('button'), null);
    assert.equal(rows(d)[1].textContent, 'Searching: trainsDeclined');
    assert.ok(!d.text().includes('harbour'));
  });
  const alone = world({ saved: [{ role: 'user', content: 'a' }, { role: 'assistant', content: '', reasoning: 'Two days and no car.' }] });
  await withDom(server, { hash: alone.hash, handler: alone.handler }, async (d) => {
    await mount(d);
    assert.equal(box(d).dataset.open, 'true');
    assert.match(box(d).querySelector('[data-step-inside]').textContent, /Two days and no car\./);
  });
});

test('every language has the words, with the same places for numbers', async () => {
  const names = { 'en-GB': 'EN_GB', 'de-DE': 'DE_DE', 'es-ES': 'ES_ES', 'fr-FR': 'FR_FR', 'it-IT': 'IT_IT', 'nb-NO': 'NB_NO', 'nl-NL': 'NL_NL', 'pt-BR': 'PT_BR', 'sv-SE': 'SV_SE' };
  const cats = {};
  for (const [loc, id] of Object.entries(names)) cats[loc] = (await server.ssrLoadModule(`/src/v2/i18n/chat/${loc}.ts`))[`${id}_CHAT`];
  const keys = Object.keys(cats['en-GB']).filter((k) => k.startsWith('chat.steps.'));
  for (const k of m.STEP_KINDS) assert.ok(keys.includes(`chat.steps.kind.${k}`), k);
  for (const [loc, cat] of Object.entries(cats)) for (const k of keys) {
    assert.equal(typeof cat[k], 'string', `${loc} ${k}`);
    assert.deepEqual((cat[k].match(/\{\w+\}/g) || []).sort(), (cats['en-GB'][k].match(/\{\w+\}/g) || []).sort(), `${loc} ${k}`);
  }
});
