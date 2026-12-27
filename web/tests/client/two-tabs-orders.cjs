'use strict';
// Every order of a few actions in two tabs of one chat. Each tab is its own copy of the page's real stream and save code; the server is a small one.
// At the end nothing the person wrote or got may be missing, stand twice, or stand under another question.

const START = 1_700_000_000_000;
/** `twins`: every message has the same mark, as in a chat that was copied together or imported.
 *  The chat both tabs loaded: a question with two answers, then one that was edited once. `dated` false: written before messages had a time. */
function startChat(dated, twins) {
  const at = (n) => (dated ? { at: START + n } : {});
  return [
    { role: 'user', content: 'q1', ...at(1), answers: [{ content: 'a1' }, { content: 'a1b' }], answer: 1 },
    { role: 'assistant', content: 'a1b', ...at(2) },
    { role: 'user', content: 'q2', ...at(3), branches: [{ content: 'q2 old', tail: [{ role: 'assistant', content: 'a2 old', ...at(4) }] }, { content: 'q2', tail: [{ role: 'assistant', content: 'a2', ...at(5) }] }], branch: 1 },
    { role: 'assistant', content: 'a2', ...at(5) },
  ].map((e) => (twins && e.role === 'user' ? { ...e, mid: 'twin' } : e));
}

/** Every place in a stored chat: [question, answer] pairs, each version of each question once. */
function places(list, out = { questions: [], answers: [] }) {
  let user = null;
  for (let i = 0; i < list.length; i++) {
    const e = list[i];
    if (e.role === 'assistant') {
      if (e.content && !(user?.answers ?? []).some((v) => v.content === e.content)) out.answers.push([user?.content ?? null, e.content, user]);
      if (list[i - 1]?.role === 'assistant') out.answers.push(['two answers in a row', e.content, user]);
      continue;
    }
    user = e;
    out.questions.push([e.content, e]);
    const seen = [];
    for (const v of e.answers ?? []) if (v?.content) { out.answers.push([e.content, v.content, e]); seen.push(v.content); }
    if (e.answers && list[i + 1]?.role === 'assistant' && list[i + 1].content && seen.includes(list[i + 1].content) && e.answers[e.answer ?? 0]?.content !== list[i + 1].content) out.answers.push(['switcher names another answer', list[i + 1].content, e]);
    (e.branches ?? []).forEach((b, n) => {
      if (n === (e.branch ?? 0) || !b) return;
      places([{ role: 'user', content: b.content, ...(b.answers ? { answers: b.answers, answer: b.answer } : {}) }, ...(b.tail ?? [])], out);
    });
  }
  return out;
}

/** What is wrong with a chat, in words. `written`: each question with its answers. A screen (`whole` false) may lack something, the stored chat may not. */
function check(written, list, { where = 'stored', whole = true, revived = new Set(), misplaced = new Set(), old = new Set(), chat = list } = {}) {
  const problems = [];
  const got = places(list);
  const count = (all, x) => all.filter((y) => y === x).length;
  // A question brought back out of the archive may be there twice, in the archive and in the chat, but never not at all.
  const texts = got.questions.map(([c]) => c);
  if (whole) for (const q of revived) for (const lost of [...(texts.includes(q.text) ? [] : [q.text]), ...q.answers.filter((a) => !got.answers.some(([, c]) => c === a))]) problems.push(`${where}: "${lost}" is lost`);
  if (whole) for (const text of new Set(written.filter((q) => !revived.has(q)).map((q) => q.text))) {
    const want = written.filter((q) => q.text === text).length, is = count(got.questions.map(([c]) => c), text);
    if (is !== want) problems.push(`${where}: "${text}" stands ${is} times, not ${want}`);
  } else for (const text of new Set(got.questions.map(([c]) => c))) {
    const most = written.filter((q) => q.text === text).length, is = count(got.questions.map(([c]) => c), text);
    if (is > most) problems.push(`${where}: "${text}" stands ${is} times, not ${most}`);
  }
  const known = written.filter((q) => !(whole && revived.has(q))).flatMap((q) => q.answers.map((a) => [q, a]));
  for (const [q, a] of known) {
    const under = got.answers.filter(([, c]) => c === a);
    if (misplaced.has(a) ? whole && !under.length : whole ? under.length !== 1 : under.length > 1) problems.push(`${where}: answer "${a}" stands ${under.length} times`);
    for (const [text] of under) if (text !== q.text && !(text === null && old.has(q.text))) problems.push(`${where}: "${a}" stands under "${text}", not "${q.text}"`);
  }
  // An answered question shows an answer. `chat`: the list without its archive, which can hold an older copy of a question.
  const bare = (l) => l.forEach((e, i) => { if (e.role !== 'user') return; if ((e.answers ?? []).some((v) => v?.content) && !(l[i + 1]?.role === 'assistant' && l[i + 1].content)) problems.push(`${where}: "${e.content}" has answers and shows none`); (e.branches ?? []).forEach((b, n) => { if (b && n !== (e.branch ?? 0)) bare([{ role: 'user', content: b.content, answers: b.answers }, ...(b.tail ?? [])]); }); });
  bare(chat);
  // Two questions with the same text: their answers must not have come together under one of them.
  for (const [, e] of got.questions) {
    const mine = known.filter(([q, a]) => q.text === e.content && got.answers.some(([, c, u]) => c === a && u === e)).map(([q]) => q);
    if (new Set(mine).size > 1 && !misplaced.size) problems.push(`${where}: answers of two "${e.content}" under one`);
  }
  return problems;
}

const KEYS = { S: 'sends', O: 'sends "ok"', E: 'reply ends', R: 'regenerates', A: 'switches the first answer', V: 'switches the version', D: 'edits the last question', X: 'edits the first question', H: 'saves are held', F: 'the next save fails', L: 'the next save arrives but its answer is lost', T: 'sends a task that does not start' };
const tick = () => new Promise((resolve) => setImmediate(resolve));

/** mods: two copies of { streams, variants, regen, edit }. `net` is where the pages' fetch goes: net.handler is set here. */
async function play(mods, net, order, { dated = true, kept = false, archived = 0, byText = false, twins = false, limit = Infinity } = {}) {
  let clock = START + 1000, n = 0, inFlight = 0;
  const first = startChat(dated, twins);
  const server = { history: first.slice(archived), rev: 1, archive: first.slice(0, archived) };
  // `byText`: a server from before Dec 25, 2026 knows a kept reply's message by its text alone. Of two "ok" sent at the same time it can take the other
  // one, and the page can't tell. Nothing may be lost even then.
  const misplaced = new Set(), told = new Set();
  const written = [['q1'], ['q2 old'], ['q2']].map(([text]) => ({ text, answers: text === 'q1' ? ['a1', 'a1b'] : text === 'q2' ? ['a2'] : ['a2 old'] }));
  const tabs = mods.map((m, i) => ({ ...m, name: 'ab'[i], hold: null, fail: 0, lose: 0, stream: null, running: null, rev: 'r1', loaded: null }));
  net.now = () => ++clock; net.tabs = tabs;
  const reply = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
  net.handler = async (tab, url, init) => {
    const method = init?.method ?? 'GET';
    if (url === '/api/chat' && JSON.parse(init.body).repository) return reply({ error: 'no' }, 400); // the task does not start
    if (url === '/api/chat') {
      const { clientSentAt } = JSON.parse(init.body); tab.sent = () => clientSentAt;
      if (/"mid"/.test(init.body)) told.add('the mark of a message is sent to the model');
      const enc = new TextEncoder(); let ctrl;
      const body = new ReadableStream({ start(c) { ctrl = c; } });
      tab.stream = { push: (ev) => ctrl.enqueue(enc.encode(`data: ${JSON.stringify(ev)}\n\n`)), close: () => ctrl.close() };
      if (kept) tab.stream.push({ type: 'detach', kept: true });
      return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    }
    if (!url.startsWith('/api/chats/c/history')) return reply({ ok: true });
    if (method === 'GET') return reply({ history: server.history, revision: `r${server.rev}`, ...(server.archive.length ? { archived: server.archive.length } : {}) });
    const body = JSON.parse(init.body);
    inFlight += 1;
    try {
      while (tab.hold) await tab.hold.promise;
      if (tab.fail > 0) { tab.fail -= 1; return reply({ error: 'no' }, 500); }
      if (body.baseRevision !== `r${server.rev}`) return reply({ history: server.history, revision: `r${server.rev}` }, 409);
      // As transcript.rs does it: entries a page still sends though they are the archive's last ones are left out, and past the limit the oldest move there.
      let next = body.history;
      if (limit < Infinity && server.archive.length) {
        const text = (list) => list.map((e) => JSON.stringify(e)).join('\n');
        const k = next.findIndex((e, n) => n > 0 && text([e]) === text(server.history.slice(0, 1)) && text(server.archive.slice(-n)) === text(next.slice(0, n)));
        if (k > 0) next = next.slice(k);
      }
      if (next.length > limit) { server.archive.push(...next.slice(0, next.length - limit)); next = next.slice(-limit); }
      server.history = next; server.rev += 1;
      if (tab.lose > 0) { tab.lose -= 1; return reply({ error: 'gone' }, 502); }
      return reply({ ok: true, revision: `r${server.rev}` });
    } finally { inFlight -= 1; }
  };
  const idle = async () => { for (let calm = 0; calm < 4;) { const before = [net.calls, inFlight].join(); await tick(); calm = [net.calls, inFlight].join() === before ? calm + 1 : 0; } };
  const shown = (t) => t.streams.getChatStreamMessages('c') ?? t.loaded;
  const persist = (t, msgs) => t.streams.saveShown('c', msgs, t.rev);
  const start = (t, text, base, turn) => {
    const question = turn?.question ?? { text, answers: [] };
    if (!turn?.question) written.push(question);
    t.running = question;
    t.done = t.streams.startChatStream({ chatId: 'c', home: null, getChat: () => null, modelChoice: null, text, base, turn: turn?.turn, fallbackMessages: t.loaded, initialRevision: t.rev, getLatestInitialRevision: () => t.rev,
      initialSaveQueue: Promise.resolve(), upsertChat: async () => {}, patchChat: async () => {} });
  };
  /** Which written question a message on screen is: the marks travel with the page's own message ids, so ask by the answers under it. */
  const questionOf = (t, m, next) => written.filter((q) => q.text === m.content).find((q) => q.answers.includes(next?.content)) ?? written.filter((q) => q.text === m.content).at(-1);
  const end = async (t) => {
    const text = `answer ${++n}${'.'.repeat((n * 7) % 5)}`;
    t.running.answers.push(text);
    const asked = t.running.text;
    t.stream.push({ type: 'delta', text }); t.stream.push({ type: 'done', model: 'm' }); t.stream.close(); t.stream = null; t.running = null;
    await t.done; await idle();
    if (kept) {
      const last = server.history.at(-1);
      if (last?.role === 'user' && last.content === asked && (byText || !last.at || last.at === t.sent()) && !tabs.some((x) => x.hold)) {
        if (last.at !== t.sent()) misplaced.add(text);
        server.history = [...server.history, { role: 'assistant', content: text }]; server.rev += 1; }
      // What use-chat.ts does: read the saved copy; its reply is there, or the wait is given up.
      t.waiting = { asked, text };
    }
  };
  const unseen = [];
  /** Once a page has read the saved copy, or saved one, all of it is on its screen. */
  const seen = (t) => { const all = (list) => places(list).questions.map(([c]) => c), here = all(shown(t)); for (const text of new Set(all(server.history))) if (all(server.history).filter((c) => c === text).length > here.filter((c) => c === text).length) unseen.push(`tab ${t.name}: "${text}" is stored but not on its screen`); };
  const readKept = async (t) => {
    if (!t.waiting) return;
    const { asked, text } = t.waiting; t.waiting = null;
    const users = server.history.filter((e) => e.role === 'user');
    if (users.at(-1)?.content === asked && server.history.at(-1)?.role === 'assistant') { t.remember("c", server.history, `r${server.rev}`, server.archive.length); t.streams.takeSavedCopy ? t.streams.takeSavedCopy('c', server.history, `r${server.rev}`) : t.streams.setChatStreamRevision('c', `r${server.rev}`); seen(t); }
    else persist(t, shown(t));
    t.streams.clearKeptTurn('c'); await idle();
  };
  // Acting on a question that is archived by now brings it back into the chat, as another version of it; the archive keeps its own copy.
  const old = new Set(server.archive.filter((e) => e.role === 'user').map((e) => e.content));
  const revived = new Set();
  const touch = (m) => { if (old.has(m.content) || (m.branches ?? []).some((b) => old.has(b?.content))) for (const q of written.slice(0, 3)) if (q.text === m.content || (m.branches ?? []).some((b) => b?.content === q.text)) revived.add(q); };
  const act = {
    S: (t) => { if (t.stream || t.waiting) return false; start(t, `m${++n}`); },
    O: (t) => { if (t.stream || t.waiting) return false; start(t, 'ok'); },
    E: (t) => { if (!t.stream) return false; return end(t); },
    R: (t) => {
      const msgs = shown(t); const last = msgs.at(-1);
      if (t.stream || t.waiting || last?.role !== 'assistant' || !last.content) return false;
      const plan = t.regen.planRegenerate(msgs, last.id); if (!plan) return false; touch(msgs.at(-2));
      start(t, plan.userText, plan.base, { question: questionOf(t, msgs.at(-2), last), turn: { variantOf: { kind: 'answer', user: msgs.at(-2), reply: last } } });
    },
    A: (t) => { if (t.stream || t.waiting) return false; const msgs = shown(t); const i = msgs.findIndex((m) => m.role === 'user' && (m.answers?.length ?? 0) > 1); const next = i < 0 ? null : t.variants.selectAnswer(msgs, i, (msgs[i].answer ?? 0) === 0 ? 1 : 0); if (!next) return false; touch(msgs[i]); persist(t, next); },
    V: (t) => { if (t.stream || t.waiting) return false; const msgs = shown(t); const i = msgs.findIndex((m) => m.role === 'user' && (m.branches?.length ?? 0) > 1); const next = i < 0 ? null : t.variants.selectBranch(msgs, i, (msgs[i].branch ?? 0) === 0 ? 1 : 0, t.streams.uid); if (!next) return false; for (const m of msgs.slice(i)) if (m.role === 'user') touch(m); persist(t, next); },
    D: (t) => edit(t, (msgs) => msgs.findLastIndex((m) => m.role === 'user')),
    X: (t) => edit(t, (msgs) => msgs.findIndex((m) => m.role === 'user')),
    // A task that does not start: its card, with Retry, must stay with its own message.
    T: async (t) => {
      if (t.stream || t.waiting) return false;
      const question = { text: `task ${++n}`, answers: [] }; written.push(question); (t.tasks ??= []).push(question.text);
      await t.streams.startTaskTurn({ chatId: 'c', projectId: 'p', repository: 'repo', text: question.text, fallbackMessages: t.loaded ?? t.loaded, initialRevision: t.rev ?? t.rev, initialSaveQueue: Promise.resolve(), upsertChat: async () => {} });
    },
    H: async (t) => { if (t.hold) { t.hold.release(); t.hold = null; return; } let release; const promise = new Promise((r) => { release = r; }); t.hold = { promise, release }; },
    F: (t) => { if (t.fail) return false; t.fail = 1; },
    L: (t) => { if (t.lose) return false; t.lose = 1; },
  };
  const edit = (t, pick) => {
    const msgs = shown(t), i = pick(msgs); if (t.stream || t.waiting || i < 0) return false;
    for (const m of msgs.slice(i)) if (m.role === 'user') touch(m);
    const text = `e${++n}`;
    start(t, text, t.regen.editBase(msgs, i), { turn: { variantOf: { kind: 'branch', user: msgs[i], tail: msgs.slice(i + 1) } } });
  };
  for (const t of tabs) {
    t.streams.resetChatStreams(); t.streams.retainChatViewer('c'); net.tab = t;
    t.loaded = first.map((e, i) => t.variants.messageFromEntry(e, `m${i}`)); t.remember('c', first, 'r1');
    if (archived) t.rev = 'r0';
  }
  const by = (t) => { net.tab = t; };
  for (const step of order) {
    const t = tabs[step[0] === 'a' ? 0 : 1]; by(t);
    if (await act[step[1]](t) === false) { for (const x of tabs) { x.hold?.release(); x.hold = null; by(x); x.streams.resetChatStreams(); } await idle(); return null; }
    await idle();
  }
  for (const t of tabs) { t.hold?.release(); t.hold = null; }
  await idle();
  for (const t of tabs) { if (t.stream) { by(t); await end(t); } }
  for (const t of tabs) { by(t); await readKept(t); }
  for (const t of [tabs[0], tabs[1], tabs[0]]) { by(t); t.fail = 0; t.lose = 0; persist(t, shown(t)); await idle(); if (t === tabs[0]) seen(t); }
  for (const e of server.archive) if (e.role === 'user') old.add(e.content);
  const problems = [...told, ...unseen];
  if (limit < Infinity) {
    // The server compares whole entries, so one that changed since (another version was chosen) goes to the archive once more, and the page is not told when a
    // save archives. So here: nothing may be missing from archive and chat together, and the chat itself must be clean.
    const all = places([...server.archive, ...server.history]), there = new Set([...all.questions.map(([c]) => c), ...all.answers.map(([, c]) => c)]);
    for (const q of written) for (const text of [q.text, ...q.answers]) if (!there.has(text)) problems.push(`stored: "${text}" is lost`);
    problems.push(...check(written, server.history, { whole: false, misplaced, old }));
  } else problems.push(...check(written, [...server.archive, ...server.history], { revived, misplaced, old, chat: server.history }));
  for (const t of tabs) problems.push(...check(written, shown(t), { where: `tab ${t.name}`, whole: false, misplaced, old }));
  for (const t of tabs) shown(t).forEach((m, i, list) => { if (m.coworkRepository && list[i - 1]?.content.startsWith('task ') !== true) problems.push(`tab ${t.name}: the card of a task stands under "${list[i - 1]?.content}"`); });
  // Switching or editing builds the chat anew from what is saved; a card is not.
  for (const t of tabs) if (!order.some((x) => x[0] === t.name && 'VDXR'.includes(x[1]))) for (const text of t.tasks ?? []) { const list = shown(t), i = list.findIndex((m) => m.content === text); if (i >= 0 && !list[i + 1]?.coworkRepository) problems.push(`tab ${t.name}: the card of "${text}" is gone`); }
  for (const t of tabs) { by(t); if (t.streams.isChatTooLong('c')) problems.push(`tab ${t.name}: too long`); t.streams.resetChatStreams(); }
  return { problems: [...new Set(problems)], stored: server.history };
}

/** Every order of up to `length` actions out of `keys`; the first is always tab a's, since the tabs are alike. */
function* orders(length, keys) {
  const all = [...'ab'].flatMap((t) => [...keys].map((k) => t + k));
  const grow = function* (list) { if (list.length) yield list; if (list.length < length) for (const step of all) if (list.length || step[0] === 'a') yield* grow([...list, step]); };
  yield* grow([]);
}
const inWords = (order) => order.map((s) => `tab ${s[0]} ${KEYS[s[1]]}`).join(', ');
module.exports = { play, orders, inWords, check };
